//! dse: discrete-event simulation whose processes are async Rust.
//!
//! A [`Sim`] owns a clock and an event queue. Processes are futures spawned
//! with [`Sim::process`]; inside them, `sim.wait(dt).await` waits simulated
//! time and `(&event).await` waits for an event. Only dse's own awaitables may
//! be awaited inside a process: a process is resumed by the simulation, not by
//! a waker, so a foreign future (a channel, a timer, I/O) would never wake.
//!
//! See README.md for the API by example.

mod condition;
mod engine;
mod error;
mod event;
mod queue;
mod replicate;
mod value;

pub mod container;
pub mod resource;
pub mod store;

use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

pub use condition::{AllOf, AnyOf, EventSet};
pub use container::Container;
pub use error::{Error, Failure, Interrupt, Preempted, ProcessId, ResourceId};
pub use event::{Event, Process, Sleep, Wait, Waitable};
pub use replicate::replicate;
pub use resource::{PreemptiveResource, PriorityResource, Request, Resource};
pub use store::{FilterStore, PriorityStore, Store};

use engine::{Eng, Inner};

/// The README's examples, run by `cargo test` as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExamples;

/// A simulation: its clock, its event queue and its processes.
///
/// `Sim::new()` returns the owning handle. Clones are cheap handles to the same
/// simulation, for processes to capture. Dropping the owning handle drops every
/// process that has not finished (running the destructors of what they hold,
/// such as resource requests), so a simulation stopped early does not leak.
pub struct Sim {
    inner: Rc<Inner>,
    owner: bool,
}

impl Default for Sim {
    fn default() -> Self {
        Sim::new()
    }
}

impl Clone for Sim {
    #[inline]
    fn clone(&self) -> Self {
        Sim { inner: self.inner.clone(), owner: false }
    }
}

impl Drop for Sim {
    /// Inline: processes drop their clones often; only the owner's drop is work.
    #[inline]
    fn drop(&mut self) {
        if self.owner {
            self.drop_owner();
        }
    }
}

impl Sim {
    #[inline(never)]
    fn drop_owner(&self) {
        self.inner.teardown();
        self.inner.orphan();
    }
}

impl Sim {
    /// Run `f`, which polls processes. If it unwinds (a process panicked, or
    /// a failure went unhandled), the engine is put back outside any process,
    /// so that dropping the simulation still drops its processes.
    #[inline(always)]
    fn running<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Unwinding<'a>(&'a Inner);
        impl Drop for Unwinding<'_> {
            fn drop(&mut self) {
                self.0.unwound();
            }
        }
        let guard = Unwinding(&self.inner);
        let r = f();
        std::mem::forget(guard);
        r
    }
}

impl fmt::Debug for Sim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sim {{ now: {} }}", self.now())
    }
}

impl Sim {
    /// A simulation starting at time 0.
    pub fn new() -> Sim {
        Sim::starting_at(0.0)
    }

    /// A simulation starting at `time`.
    ///
    /// # Panics
    /// If `time` is nan.
    pub fn starting_at(time: f64) -> Sim {
        Sim { inner: Inner::new_rc(time), owner: true }
    }

    /// The current simulated time.
    #[inline]
    pub fn now(&self) -> f64 {
        self.inner.st().now
    }

    /// The time of the next queue entry, or infinity when the queue is empty.
    pub fn peek(&self) -> f64 {
        self.inner.peek()
    }

    /// Process one queue entry. Returns false if the queue was empty.
    ///
    /// # Panics
    /// When called from inside a process.
    pub fn step(&self) -> bool {
        self.inner.assert_outside_process();
        self.running(|| self.inner.step_one())
    }

    /// Run until the queue is empty.
    ///
    /// # Panics
    /// When called from inside a process, and when an event or process fails
    /// with nothing waiting for it (see `Event::fail`). The panic propagates
    /// out of `run`; the simulation should not be used afterwards, but may be
    /// dropped, which drops its processes.
    pub fn run(&self) {
        self.inner.assert_outside_process();
        self.running(|| self.inner.run_before(u64::MAX));
    }

    /// Process every entry before `time`, then set the clock to `time`.
    ///
    /// # Panics
    /// If `time` is before `now()` or nan, and as `run` does.
    pub fn run_until(&self, time: f64) {
        self.inner.assert_outside_process();
        assert!(time >= self.now(), "dse: run_until({time}) is before now ({})", self.now());
        let limit = queue::key(time);
        self.running(|| self.inner.run_before(limit));
        self.inner.set_now(time);
    }

    /// Run until `event` is processed, then return its outcome. A failure is
    /// returned as `Err`, so it counts as handled.
    ///
    /// # Panics
    /// If the queue empties first, if `event` belongs to another simulation,
    /// and as `run` does.
    pub fn run_until_event<W: Waitable>(&self, event: &W) -> Result<W::Output, Error> {
        self.inner.assert_outside_process();
        assert!(std::ptr::eq(event.engine(), &*self.inner), "dse: the event belongs to another simulation");
        // run_until_event is the event's waiter: its failure is returned, not a panic.
        // `slot()` first: an operation that settled at once makes its event
        // there, which reaches the engine, so it must not run while `st()` is borrowed.
        let slot = event.slot();
        self.inner.st().ev(slot).defused = true;
        let processed = self.running(|| self.inner.run_until_processed(slot));
        assert!(processed, "dse: the queue ran empty before the event was processed");
        self.inner.outcome(slot).map(|()| event.output())
    }

    /// Start a process. It first runs at the current time, after the entries
    /// already queued for it, not during this call.
    ///
    /// Its future returns `Ok(value)` to succeed or `Err(error)` to fail; `?`
    /// on an interrupted wait fails it with that interrupt. A failed process
    /// that nothing waits for makes `run` panic.
    #[inline]
    pub fn process<T, F>(&self, future: F) -> Process<T>
    where
        T: 'static,
        F: Future<Output = Result<T, Error>> + 'static,
    {
        let (ev, id) = self.inner.spawn(future);
        Process { inner: Eng::of(&self.inner), ev, id, _t: PhantomData }
    }

    /// The process being run, if any.
    pub fn active_process(&self) -> Option<ProcessId> {
        self.inner.active_process()
    }

    /// A pending event, for `succeed` or `fail`.
    #[inline]
    pub fn event<T: 'static>(&self) -> Event<T> {
        let ev = self.inner.alloc_event(engine::EvKind::Plain, 1);
        Event { inner: Eng::of(&self.inner), ev, _t: PhantomData }
    }

    /// An event that succeeds `delay` from now.
    ///
    /// # Panics
    /// If `delay` is negative or nan.
    #[inline(always)]
    pub fn timeout(&self, delay: f64) -> Event<()> {
        self.timeout_with(delay, ())
    }

    /// An event that succeeds with `value`, `delay` from now.
    #[inline]
    pub fn timeout_with<T: 'static>(&self, delay: f64, value: T) -> Event<T> {
        let ev = self.inner.timeout(delay, value);
        Event { inner: Eng::of(&self.inner), ev, _t: PhantomData }
    }

    /// Wait `delay` time units: the fastest wait, with no event behind it.
    /// Returns `Err(Interrupt)` if the process is interrupted meanwhile.
    ///
    /// # Panics
    /// When awaited outside a process, or if `delay` is negative or nan.
    #[inline]
    pub fn wait(&self, delay: f64) -> Sleep<'_> {
        Sleep { inner: &self.inner, delay, registered: false }
    }

    /// An event that succeeds when any event of `set` succeeded.
    #[inline(always)]
    pub fn any_of<S: EventSet>(&self, set: S) -> AnyOf<S> {
        let ev = condition::new_condition(&self.inner, &set, false);
        AnyOf { inner: Eng::of(&self.inner), ev, set }
    }

    /// An event that succeeds when every event of `set` succeeded.
    #[inline(always)]
    pub fn all_of<S: EventSet>(&self, set: S) -> AllOf<S> {
        let ev = condition::new_condition(&self.inner, &set, true);
        AllOf { inner: Eng::of(&self.inner), ev, set }
    }
}
