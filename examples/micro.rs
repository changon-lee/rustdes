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

type Probe = (&'static str, fn() -> u64);

const PROBES: [Probe; 9] = [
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
