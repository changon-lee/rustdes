//! Engine micro-costs, for finding what bounds the bench workloads.
//!
//!     micro [--reps 15]
//!
//! Each probe prints ns per unit (median of reps, after a 300 ms warm-up).

use std::cell::RefCell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use dse::{Event, Sim};

/// 100 processes x 3000 waits, nine of each ten of 0 and the tenth of 1: a
/// queue entry at the current time and a resume, mostly.
fn now_ping() -> u64 {
    let sim = Sim::new();
    for _ in 0..100 {
        let s = sim.clone();
        sim.process(async move {
            for k in 0..3000 {
                s.wait(if k % 10 == 9 { 1.0 } else { 0.0 }).await?;
            }
            Ok(())
        });
    }
    sim.run();
    300_000
}

/// handoff: an event per round, signalled after a wait of 1.
fn event_ping(pairs: usize) -> u64 {
    let rounds = 150_000 / pairs;
    let sim = Sim::new();
    for _ in 0..pairs {
        let slot: Rc<RefCell<Option<Event<u64>>>> = Rc::new(RefCell::new(None));
        let (s, b) = (sim.clone(), slot.clone());
        sim.process(async move {
            let mut total = 0u64;
            for _ in 0..rounds {
                let ev = s.event::<u64>();
                *b.borrow_mut() = Some(ev.clone());
                total += ev.await?;
            }
            black_box(total);
            Ok(())
        });
        let (s, b) = (sim.clone(), slot);
        sim.process(async move {
            for k in 0..rounds as u64 {
                s.wait(1.0).await?;
                b.borrow().as_ref().unwrap().succeed(k);
            }
            Ok(())
        });
    }
    sim.run();
    (rounds * pairs) as u64
}

/// 20000 processes that return at once, spawned by one process waiting 1 between.
fn spawn_only() -> u64 {
    let sim = Sim::new();
    let s = sim.clone();
    sim.process(async move {
        for i in 0..20000u64 {
            s.wait(1.0).await?;
            s.process(async move {
                black_box(i);
                Ok(())
            });
        }
        Ok(())
    });
    sim.run();
    20_000
}

/// clock's queue shape: 1000 processes, seven delays.
fn clock() -> u64 {
    let sim = Sim::new();
    for i in 0..1000u32 {
        let s = sim.clone();
        sim.process(async move {
            let d = 1.0 + (i % 7) as f64 * 0.1;
            for _ in 0..300 {
                s.wait(d).await?;
            }
            Ok(())
        });
    }
    sim.run();
    300_000
}

fn delays() -> &'static [f64] {
    use std::sync::OnceLock;
    static D: OnceLock<Vec<f64>> = OnceLock::new();
    D.get_or_init(|| {
        let mut x = 0x9E3779B97F4A7C15u64;
        (0..200_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                -(1.0 - (x >> 11) as f64 / (1u64 << 53) as f64).ln() * 5.0
            })
            .collect()
    })
}

/// `n` processes waiting random delays: store, tank and bank's queue shape.
fn scattered(n: usize) -> u64 {
    let sim = Sim::new();
    let each = 200_000 / n;
    for p in 0..n {
        let s = sim.clone();
        let d = &delays()[p * each..(p + 1) * each];
        sim.process(async move {
            for &x in d {
                s.wait(x).await?;
            }
            Ok(())
        });
    }
    sim.run();
    (each * n) as u64
}

/// A stand-in engine with nothing but a FIFO of process indices and a
/// vtable poll per wake: the floor under `now_ping`'s cost per resume.
mod bare {
    use std::cell::{Cell, RefCell};
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    pub struct Exec {
        pub queue: RefCell<std::collections::VecDeque<u32>>,
        pub current: Cell<u32>,
    }

    pub struct Yield<'a>(pub &'a Exec, pub bool);

    impl Future for Yield<'_> {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
            if self.1 {
                return Poll::Ready(());
            }
            self.1 = true;
            let ex = self.0;
            ex.queue.borrow_mut().push_back(ex.current.get());
            Poll::Pending
        }
    }

    pub fn run(n: u32, waits: u32) -> u64 {
        let ex = Rc::new(Exec { queue: RefCell::new(Default::default()), current: Cell::new(0) });
        let mut tasks: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
        for i in 0..n {
            let e = ex.clone();
            tasks.push(Box::pin(async move {
                for _ in 0..waits {
                    Yield(&e, false).await;
                }
            }));
            ex.queue.borrow_mut().push_back(i);
        }
        let mut cx = Context::from_waker(Waker::noop());
        let mut polls = 0u64;
        loop {
            let Some(i) = ex.queue.borrow_mut().pop_front() else { break };
            ex.current.set(i);
            let _ = tasks[i as usize].as_mut().poll(&mut cx);
            polls += 1;
        }
        polls
    }
}

/// An event made and dropped, outside any process.
fn ev_alloc_free() -> u64 {
    let sim = Sim::new();
    for _ in 0..300_000 {
        black_box(sim.event::<u64>());
    }
    300_000
}

/// An event handle cloned and the clone dropped.
fn ev_clone_drop() -> u64 {
    let sim = Sim::new();
    let e = sim.event::<u64>();
    for _ in 0..300_000 {
        black_box(e.clone());
    }
    300_000
}

/// An event made, triggered and processed with no waiter (succeed + run).
fn ev_succeed_fire() -> u64 {
    let sim = Sim::new();
    for k in 0..300_000u64 {
        let e = sim.event::<u64>();
        e.succeed(k);
        drop(e);
        sim.step();
    }
    300_000
}

type Probe = (&'static str, fn() -> u64);

const PROBES: [Probe; 13] = [
    ("ev_alloc_free", ev_alloc_free),
    ("ev_clone_drop", ev_clone_drop),
    ("ev_succeed_fire", ev_succeed_fire),
    ("bare_ping", || bare::run(100, 3000)),
    ("now_ping", now_ping),
    ("event_ping", || event_ping(200)),
    ("event_ping20", || event_ping(20)),
    ("event_ping2", || event_ping(2)),
    ("spawn_only", spawn_only),
    ("clock", clock),
    ("scatter4", || scattered(4)),
    ("scatter20", || scattered(20)),
    ("scatter1000", || scattered(1000)),
];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let reps: usize = args.iter().position(|a| a == "--reps").map_or(15, |i| args[i + 1].parse().unwrap());
    let only = args.iter().position(|a| a == "--only").map(|i| args[i + 1].clone());
    for (name, f) in PROBES {
        if only.as_ref().is_some_and(|o| !o.split(',').any(|w| w == name)) {
            continue;
        }
        let warm = Instant::now();
        while warm.elapsed().as_millis() < 300 {
            black_box(f());
        }
        let mut ns: Vec<f64> = (0..reps)
            .map(|_| {
                let t = Instant::now();
                let units = black_box(f());
                t.elapsed().as_nanos() as f64 / units as f64
            })
            .collect();
        ns.sort_by(f64::total_cmp);
        println!("{name:<11} {:6.2} ns/unit  (min {:6.2}, max {:6.2})", ns[reps / 2], ns[0], ns[reps - 1]);
    }
}
