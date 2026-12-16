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

/// A floor for handoff: the same two async processes per pair on an engine
/// that does only what the round needs, with every shortcut handoff allows
/// and dse cannot take (all timers are now + 1, so the future is one FIFO;
/// event handles are bare indices with no reference counts; nothing checks
/// staleness, interrupts or failures).
mod floor {
    use std::cell::{Cell, UnsafeCell};
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    const FIRE: u32 = 1 << 31;

    struct Slot {
        value: u64,
        waiter: u32,
        refs: u32,
        fired: bool,
    }

    pub struct Ex {
        now_q: UnsafeCell<(Vec<u32>, usize)>,
        later_q: UnsafeCell<Vec<u32>>,
        slots: UnsafeCell<Vec<Slot>>,
        free: UnsafeCell<Vec<u32>>,
        current: Cell<u32>,
        now: Cell<f64>,
    }

    impl Ex {
        #[allow(clippy::mut_from_ref)]
        fn q(&self) -> &mut (Vec<u32>, usize) {
            unsafe { &mut *self.now_q.get() }
        }
        #[allow(clippy::mut_from_ref)]
        fn slots(&self) -> &mut Vec<Slot> {
            unsafe { &mut *self.slots.get() }
        }
        fn alloc(&self) -> u32 {
            let free = unsafe { &mut *self.free.get() };
            match free.pop() {
                Some(i) => {
                    let s = &mut self.slots()[i as usize];
                    s.waiter = u32::MAX;
                    s.fired = false;
                    s.refs = 1;
                    i
                }
                None => {
                    self.slots().push(Slot { value: 0, waiter: u32::MAX, refs: 1, fired: false });
                    self.slots().len() as u32 - 1
                }
            }
        }
        fn release(&self, i: u32) {
            unsafe { &mut *self.free.get() }.push(i);
        }
        fn succeed(&self, i: u32, v: u64) {
            self.slots()[i as usize].value = v;
            self.q().0.push(FIRE | i);
        }
    }

    /// A counted handle to a slot, as `dse::Event` is.
    struct H<'a>(&'a Ex, u32);
    impl Clone for H<'_> {
        fn clone(&self) -> Self {
            self.0.slots()[self.1 as usize].refs += 1;
            H(self.0, self.1)
        }
    }
    impl Drop for H<'_> {
        fn drop(&mut self) {
            let s = &mut self.0.slots()[self.1 as usize];
            s.refs -= 1;
            if s.refs == 0 {
                self.0.release(self.1);
            }
        }
    }

    struct Sleep1<'a>(&'a Ex, bool);
    impl Future for Sleep1<'_> {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
            if self.1 {
                return Poll::Ready(());
            }
            self.1 = true;
            let ex = self.0;
            unsafe { &mut *ex.later_q.get() }.push(ex.current.get());
            Poll::Pending
        }
    }

    struct EvWait<'a>(&'a Ex, u32, bool);
    impl Future for EvWait<'_> {
        type Output = u64;
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<u64> {
            let ex = self.0;
            if self.2 {
                return Poll::Ready(ex.slots()[self.1 as usize].value);
            }
            self.2 = true;
            ex.slots()[self.1 as usize].waiter = ex.current.get();
            Poll::Pending
        }
    }

    pub fn handoff(pairs: usize, rounds: usize) -> u64 {
        let ex = Rc::new(Ex {
            now_q: UnsafeCell::new((Vec::new(), 0)),
            later_q: UnsafeCell::new(Vec::new()),
            slots: UnsafeCell::new(Vec::new()),
            free: UnsafeCell::new(Vec::new()),
            current: Cell::new(0),
            now: Cell::new(0.0),
        });
        let mut tasks: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
        let total = Rc::new(Cell::new(0u64));
        for _ in 0..pairs {
            let slot = Rc::new(Cell::new(u32::MAX));
            let (e, b, t) = (ex.clone(), slot.clone(), total.clone());
            tasks.push(Box::pin(async move {
                let mut sum = 0;
                for _ in 0..rounds {
                    let i = e.alloc();
                    b.set(i);
                    sum += EvWait(&e, i, false).await;
                    e.release(i);
                }
                t.set(t.get() + sum);
            }));
            let (e, b) = (ex.clone(), slot);
            tasks.push(Box::pin(async move {
                for k in 0..rounds as u64 {
                    Sleep1(&e, false).await;
                    e.succeed(b.get(), k);
                }
            }));
        }
        for i in 0..tasks.len() as u32 {
            ex.q().0.push(i);
        }
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            let q = ex.q();
            if q.1 == q.0.len() {
                let later = unsafe { &mut *ex.later_q.get() };
                if later.is_empty() {
                    break;
                }
                q.0.clear();
                q.1 = 0;
                std::mem::swap(&mut q.0, later);
                ex.now.set(ex.now.get() + 1.0);
            }
            let q = ex.q();
            let x = q.0[q.1];
            q.1 += 1;
            let pid = if x & FIRE != 0 {
                let s = &mut ex.slots()[(x & !FIRE) as usize];
                s.fired = true;
                s.waiter
            } else {
                x
            };
            if pid != u32::MAX {
                ex.current.set(pid);
                let _ = tasks[pid as usize].as_mut().poll(&mut cx);
            }
        }
        std::hint::black_box(total.get());
        (pairs * rounds) as u64
    }

    pub fn handoff_rc(pairs: usize, rounds: usize) -> u64 {
        let ex = Rc::new(Ex {
            now_q: UnsafeCell::new((Vec::new(), 0)),
            later_q: UnsafeCell::new(Vec::new()),
            slots: UnsafeCell::new(Vec::new()),
            free: UnsafeCell::new(Vec::new()),
            current: Cell::new(0),
            now: Cell::new(0.0),
        });
        let mut tasks: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
        let total = Rc::new(Cell::new(0u64));
        for _ in 0..pairs {
            let slot: Rc<std::cell::RefCell<Option<H<'static>>>> = Rc::new(std::cell::RefCell::new(None));
            let (e, b, t) = (ex.clone(), slot.clone(), total.clone());
            tasks.push(Box::pin(async move {
                let mut sum = 0;
                let ex: &'static Ex = unsafe { &*Rc::as_ptr(&e) };
                for _ in 0..rounds {
                    let ev = H(ex, ex.alloc());
                    *b.borrow_mut() = Some(ev.clone());
                    sum += EvWait(ex, ev.1, false).await;
                }
                t.set(t.get() + sum);
            }));
            let (e, b) = (ex.clone(), slot);
            tasks.push(Box::pin(async move {
                for k in 0..rounds as u64 {
                    Sleep1(&e, false).await;
                    let i = b.borrow().as_ref().unwrap().1;
                    e.slots()[i as usize].refs += 1;
                    e.succeed(i, k);
                }
            }));
        }
        for i in 0..tasks.len() as u32 {
            ex.q().0.push(i);
        }
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            let q = ex.q();
            if q.1 == q.0.len() {
                let later = unsafe { &mut *ex.later_q.get() };
                if later.is_empty() {
                    break;
                }
                q.0.clear();
                q.1 = 0;
                std::mem::swap(&mut q.0, later);
                ex.now.set(ex.now.get() + 1.0);
            }
            let q = ex.q();
            let x = q.0[q.1];
            q.1 += 1;
            if x & FIRE != 0 {
                let i = (x & !FIRE) as usize;
                let s = &mut ex.slots()[i];
                s.fired = true;
                let pid = s.waiter;
                if pid != u32::MAX {
                    ex.current.set(pid);
                    let _ = tasks[pid as usize].as_mut().poll(&mut cx);
                }
                let s = &mut ex.slots()[i];
                s.refs -= 1;
                if s.refs == 0 {
                    ex.release(i as u32);
                }
            } else {
                ex.current.set(x);
                let _ = tasks[x as usize].as_mut().poll(&mut cx);
            }
        }
        std::hint::black_box(total.get());
        (pairs * rounds) as u64
    }
}

/// A stand-in engine for handoff with dse's features switched on one at a
/// time, to price each against `floor_rc`: RES (waits return `Result` with
/// dse's `Error`, bodies use `?`), TOK (process tokens bumped per wait and
/// checked per wake), WIDE (16-byte entries carrying the time, the clock set
/// per pop), SLOT (64-byte event slots with a state, ok flag, value tag and
/// stamp).
mod ladder {
    use std::cell::{Cell, RefCell, UnsafeCell};
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    use dse::Error;

    const FIRE: u32 = 1 << 31;

    #[repr(C, align(64))]
    struct Slot {
        value: u64,
        tag: usize,
        waiter: u64,
        stamp: u64,
        refs: u32,
        epoch: u32,
        state: u8,
        ok: bool,
    }

    #[derive(Clone, Copy)]
    struct Entry {
        key: u64,
        target: u32,
        token: u32,
    }

    pub struct Ex {
        now_q: UnsafeCell<(Vec<Entry>, usize)>,
        later_q: UnsafeCell<Vec<Entry>>,
        slots: UnsafeCell<Vec<Slot>>,
        free: UnsafeCell<Vec<u32>>,
        tokens: UnsafeCell<Vec<u32>>,
        current: Cell<u32>,
        now: Cell<f64>,
        now_key: Cell<u64>,
        stamp: Cell<u64>,
    }

    impl Ex {
        #[allow(clippy::mut_from_ref)]
        fn q(&self) -> &mut (Vec<Entry>, usize) {
            unsafe { &mut *self.now_q.get() }
        }
        #[allow(clippy::mut_from_ref)]
        fn slots(&self) -> &mut Vec<Slot> {
            unsafe { &mut *self.slots.get() }
        }
        #[allow(clippy::mut_from_ref)]
        fn tokens(&self) -> &mut Vec<u32> {
            unsafe { &mut *self.tokens.get() }
        }
        fn alloc(&self) -> u32 {
            let free = unsafe { &mut *self.free.get() };
            match free.pop() {
                Some(i) => {
                    let s = &mut self.slots()[i as usize];
                    s.waiter = u64::MAX;
                    s.state = 0;
                    s.ok = false;
                    s.refs = 1;
                    i
                }
                None => {
                    self.slots().push(Slot { value: 0, tag: 0, waiter: u64::MAX, stamp: 0, refs: 1, epoch: 0, state: 0, ok: false });
                    self.slots().len() as u32 - 1
                }
            }
        }
        fn release<const F: u32>(&self, i: u32) {
            if F & 64 != 0 {
                let s = &mut self.slots()[i as usize];
                s.tag = 0;
                s.epoch += 1;
            }
            unsafe { &mut *self.free.get() }.push(i);
        }
        fn token<const F: u32>(&self, pid: u32) -> u32 {
            if F & 2 != 0 {
                let t = &mut self.tokens()[pid as usize];
                *t = t.wrapping_add(1);
                *t
            } else {
                0
            }
        }
        fn later<const F: u32>(&self, target: u32, token: u32, delay: f64) {
            let key = if F & 4 != 0 { (self.now.get() + delay).to_bits() } else { 0 };
            unsafe { &mut *self.later_q.get() }.push(Entry { key, target, token });
        }
        fn succeed<const F: u32>(&self, i: u32, v: u64) {
            let s = &mut self.slots()[i as usize];
            if F & 8 != 0 {
                assert!(s.state == 0);
            }
            if F & 16 != 0 {
                s.state = 1;
                s.ok = true;
                s.tag = 1;
            }
            s.value = v;
            s.refs += 1;
            let key = self.now_key.get();
            self.q().0.push(Entry { key, target: FIRE | i, token: 0 });
        }
    }

    struct H(&'static Ex, u32);
    impl Clone for H {
        fn clone(&self) -> Self {
            self.0.slots()[self.1 as usize].refs += 1;
            H(self.0, self.1)
        }
    }
    impl Drop for H {
        fn drop(&mut self) {
            let s = &mut self.0.slots()[self.1 as usize];
            s.refs -= 1;
            if s.refs == 0 {
                self.0.release::<64>(self.1);
            }
        }
    }

    struct Sleep<const F: u32>(&'static Ex, bool);
    impl<const F: u32> Future for Sleep<F> {
        type Output = Result<(), Error>;
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            if self.1 {
                return Poll::Ready(Ok(()));
            }
            self.1 = true;
            let ex = self.0;
            let pid = ex.current.get();
            let tok = ex.token::<F>(pid);
            ex.later::<F>(pid, tok, 1.0);
            Poll::Pending
        }
    }

    struct EvWait<const F: u32>(&'static Ex, u32, bool);
    impl<const F: u32> Future for EvWait<F> {
        type Output = Result<u64, Error>;
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            let ex = self.0;
            if self.2 {
                let s = &ex.slots()[self.1 as usize];
                if F & 128 != 0 && !s.ok {
                    return Poll::Ready(Err(Error::failed(0u8)));
                }
                return Poll::Ready(Ok(s.value));
            }
            self.2 = true;
            let pid = ex.current.get();
            let tok = ex.token::<F>(pid);
            ex.slots()[self.1 as usize].waiter = (pid as u64) << 32 | tok as u64;
            Poll::Pending
        }
    }

    type Task = Pin<Box<dyn Future<Output = Result<(), Error>>>>;

    pub fn handoff<const F: u32>(pairs: usize, rounds: usize) -> u64 {
        let ex: &'static Ex = Box::leak(Box::new(Ex {
            now_q: UnsafeCell::new((Vec::new(), 0)),
            later_q: UnsafeCell::new(Vec::new()),
            slots: UnsafeCell::new(Vec::new()),
            free: UnsafeCell::new(Vec::new()),
            tokens: UnsafeCell::new(Vec::new()),
            current: Cell::new(0),
            now: Cell::new(0.0),
            now_key: Cell::new(0),
            stamp: Cell::new(0),
        }));
        let mut tasks: Vec<Task> = Vec::new();
        let total = Rc::new(Cell::new(0u64));
        for _ in 0..pairs {
            let slot: Rc<RefCell<Option<H>>> = Rc::new(RefCell::new(None));
            let (b, t) = (slot.clone(), total.clone());
            tasks.push(Box::pin(async move {
                let mut sum = 0;
                for _ in 0..rounds {
                    let ev = H(ex, ex.alloc());
                    *b.borrow_mut() = Some(ev.clone());
                    if F & 1 != 0 {
                        sum += EvWait::<F>(ex, ev.1, false).await?;
                    } else {
                        sum += EvWait::<F>(ex, ev.1, false).await.unwrap_or(0);
                    }
                }
                t.set(t.get() + sum);
                Ok(())
            }));
            let b = slot;
            tasks.push(Box::pin(async move {
                for k in 0..rounds as u64 {
                    if F & 1 != 0 {
                        Sleep::<F>(ex, false).await?;
                    } else {
                        let _ = Sleep::<F>(ex, false).await;
                    }
                    let i = b.borrow().as_ref().unwrap().1;
                    ex.succeed::<F>(i, k);
                }
                Ok(())
            }));
        }
        for i in 0..tasks.len() as u32 {
            ex.tokens().push(0);
            ex.q().0.push(Entry { key: 0, target: i, token: 0 });
        }
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            let q = ex.q();
            if q.1 == q.0.len() {
                let later = unsafe { &mut *ex.later_q.get() };
                if later.is_empty() {
                    break;
                }
                q.0.clear();
                q.1 = 0;
                std::mem::swap(&mut q.0, later);
                if F & 4 == 0 {
                    ex.now.set(ex.now.get() + 1.0);
                }
            }
            let q = ex.q();
            let e = q.0[q.1];
            q.1 += 1;
            if F & 4 != 0 {
                ex.now.set(f64::from_bits(e.key));
                ex.now_key.set(e.key);
            }
            if e.target & FIRE != 0 {
                let i = (e.target & !FIRE) as usize;
                let s = &mut ex.slots()[i];
                if F & 16 != 0 {
                    s.state = 2;
                }
                if F & 32 != 0 {
                    ex.stamp.set(ex.stamp.get() + 1);
                    s.stamp = ex.stamp.get();
                }
                let w = std::mem::replace(&mut s.waiter, u64::MAX);
                if w != u64::MAX {
                    let pid = (w >> 32) as u32;
                    if F & 2 == 0 || ex.tokens()[pid as usize] == w as u32 {
                        ex.current.set(pid);
                        let _ = tasks[pid as usize].as_mut().poll(&mut cx);
                    }
                }
                let s = &mut ex.slots()[i];
                s.refs -= 1;
                if s.refs == 0 {
                    ex.release::<F>(i as u32);
                }
            } else {
                let pid = e.target;
                if F & 2 == 0 || ex.tokens()[pid as usize] == e.token {
                    ex.current.set(pid);
                    let _ = tasks[pid as usize].as_mut().poll(&mut cx);
                }
            }
        }
        std::hint::black_box(total.get());
        (pairs * rounds) as u64
    }
}

type Probe = (&'static str, fn() -> u64);

const PROBES: [Probe; 30] = [
    ("floor_handoff", || floor::handoff(200, 750)),
    ("floor_rc", || floor::handoff_rc(200, 750)),
    ("lad_base", || ladder::handoff::<0>(200, 750)),
    ("lad_res", || ladder::handoff::<1>(200, 750)),
    ("lad_tok", || ladder::handoff::<2>(200, 750)),
    ("lad_wide", || ladder::handoff::<4>(200, 750)),
    ("lad_slot", || ladder::handoff::<248>(200, 750)),
    ("lad_assert", || ladder::handoff::<8>(200, 750)),
    ("lad_state", || ladder::handoff::<16>(200, 750)),
    ("lad_stamp", || ladder::handoff::<32>(200, 750)),
    ("lad_free", || ladder::handoff::<64>(200, 750)),
    ("lad_ok", || ladder::handoff::<144>(200, 750)),
    ("lad_nook", || ladder::handoff::<120>(200, 750)),
    ("lad_as_st", || ladder::handoff::<24>(200, 750)),
    ("lad_st_fr", || ladder::handoff::<80>(200, 750)),
    ("lad_st_sp", || ladder::handoff::<48>(200, 750)),
    ("lad_all", || ladder::handoff::<255>(200, 750)),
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
