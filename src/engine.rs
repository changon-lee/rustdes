//! The engine: clock, queue, process table, event table and the run loop.
//!
//! Everything lives in one `State` behind an `UnsafeCell`. The simulation is
//! single-threaded (`Rc`), and the only re-entry is user code running inside a
//! process poll or a value's destructor. So the rule is: a `&mut State` from
//! `st()` is never used after a call that can run user code (a poll or a drop of
//! a user value); such calls re-borrow afterwards.

use std::alloc::Layout;
use std::cell::UnsafeCell;
use std::num::NonZeroU64;
use std::pin::Pin;
use std::ptr::NonNull;
use std::task::{Context, Poll, Waker};

use crate::error::{Error, Interrupt, ProcessId};
use crate::queue::{self, Entry, Queue};
use crate::value::ValueBox;

pub(crate) const NONE: u32 = u32::MAX;

#[cold]
#[inline(never)]
fn outside_process() -> ! {
    panic!("dse: a simulation wait was awaited outside a process")
}

#[cold]
#[inline(never)]
pub(crate) fn bad_delay(delay: f64) -> ! {
    panic!("dse: a delay must be >= 0, got {delay}")
}

// Queue entry kinds, in the top two bits of `Entry::target`.
const WAKE: u32 = 0; // resume process `idx` if its token still equals `token`
const FIRE: u32 = 1; // process event `idx`: wake its waiters
const INTERRUPT: u32 = 2; // deliver queued interrupt `token` to process `idx`
const KIND_SHIFT: u32 = 30;
const IDX_MASK: u32 = (1 << KIND_SHIFT) - 1;

// A waiter is a u64: bit 63 set for a condition, then a 31-bit index, then a
// 32-bit process token or condition generation.
const COND_WAITER: u64 = 1 << 63;
const NO_WAITER: u64 = u64::MAX;

#[inline(always)]
fn waiter(cond: bool, idx: u32, tag: u32) -> u64 {
    (if cond { COND_WAITER } else { 0 }) | (idx as u64) << 32 | tag as u64
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EvState {
    Pending,
    Triggered,
    Processed,
    /// A put, get or request withdrawn before it was served. It never triggers.
    Cancelled,
    Free,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EvKind {
    Plain,
    Process,
    AnyOf,
    AllOf,
}

pub(crate) struct EventSlot {
    /// The value once triggered ok, an `Error` once failed. Typed handles read it.
    pub value: ValueBox,
    first: u64,
    rest: Vec<u64>,
    /// Count of events processed up to and including this one (set when processed).
    pub stamp: u64,
    /// For a condition: the processed-event count when it triggered. Its value
    /// holds the children processed by then.
    pub snap: u64,
    /// Handles, plus one while queued, plus one while its process runs.
    pub refs: u32,
    pub epoch: u32,
    /// A condition's count of children still to succeed; a process's pid.
    pub aux: u32,
    pub state: EvState,
    pub ok: bool,
    pub defused: bool,
    pub kind: EvKind,
}

/// A spawned process: the user's future plus how to report its result.
pub(crate) trait Task {
    fn poll_task(self: Pin<&mut Self>, inner: &Inner, ev: u32) -> Poll<()>;
}

impl<T: 'static, F: Future<Output = Result<T, Error>>> Task for F {
    #[inline]
    fn poll_task(self: Pin<&mut Self>, inner: &Inner, ev: u32) -> Poll<()> {
        let mut cx = Context::from_waker(Waker::noop());
        match self.poll(&mut cx) {
            Poll::Ready(r) => {
                inner.finish(ev, r);
                Poll::Ready(())
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Memory of finished process futures, by size class, for later spawns. The
/// system allocator is slow next to a simulation step (on Windows a spawn and
/// its free cost more than the rest of a short process's life).
struct TaskPool {
    classes: Vec<Vec<NonNull<u8>>>,
}

const POOL_STEP: usize = 16;
const POOL_MAX: usize = 4096;

impl TaskPool {
    /// The class of a layout the pool serves, or None.
    #[inline(always)]
    fn class(layout: Layout) -> Option<usize> {
        (layout.size() != 0 && layout.size() <= POOL_MAX && layout.align() <= POOL_STEP)
            .then(|| layout.size().div_ceil(POOL_STEP))
    }

    fn block_layout(class: usize) -> Layout {
        Layout::from_size_align(class * POOL_STEP, POOL_STEP).unwrap()
    }

    #[inline]
    fn take(&mut self, class: usize) -> NonNull<u8> {
        if let Some(b) = self.classes.get_mut(class).and_then(Vec::pop) {
            return b;
        }
        let layout = Self::block_layout(class);
        NonNull::new(unsafe { std::alloc::alloc(layout) }).unwrap_or_else(|| std::alloc::handle_alloc_error(layout))
    }

    #[inline]
    fn give(&mut self, class: usize, block: NonNull<u8>) {
        if self.classes.len() <= class {
            self.classes.resize_with(class + 1, Vec::new);
        }
        self.classes[class].push(block);
    }
}

impl Drop for TaskPool {
    fn drop(&mut self) {
        for (class, blocks) in self.classes.iter().enumerate() {
            for b in blocks {
                unsafe { std::alloc::dealloc(b.as_ptr(), Self::block_layout(class)) };
            }
        }
    }
}

/// Drop a task and return its memory: to the pool if it came from there.
/// Runs user destructors, so the caller must hold no `&mut State`.
unsafe fn free_task(inner: &Inner, t: NonNull<dyn Task>) {
    let layout = Layout::for_value(unsafe { t.as_ref() });
    match TaskPool::class(layout) {
        Some(class) => {
            unsafe { std::ptr::drop_in_place(t.as_ptr()) };
            inner.st().pool.give(class, t.cast());
        }
        None => drop(unsafe { Box::from_raw(t.as_ptr()) }),
    }
}

struct ProcSlot {
    /// A leaked `Box<dyn Task>`; `None` when the slot is free.
    task: Option<NonNull<dyn Task>>,
    /// Bumped by every new wait and every cancelled one. Queue entries and
    /// event waiters carry the token they were made with; a mismatch is stale.
    token: u32,
    event: u32,
    id: u64,
    /// The event this process is registered on, so an interrupt can unregister it.
    waiting_on: u32,
    started: bool,
}

pub(crate) struct State {
    pub now: f64,
    queue: Queue,
    procs: Vec<ProcSlot>,
    free_procs: Vec<u32>,
    pub events: Vec<EventSlot>,
    free_events: Vec<u32>,
    /// The process being polled, or NONE.
    pub current: u32,
    /// The interrupt being delivered to `current`; the awaited leaf takes it.
    interrupt: Option<Interrupt>,
    /// Interrupts queued for delivery, with the id of the process they target.
    pending: Vec<(u64, Option<Interrupt>)>,
    free_pending: Vec<u32>,
    stamp: u64,
    next_id: u64,
    pool: TaskPool,
}

pub struct Inner {
    st: UnsafeCell<State>,
}

impl Drop for State {
    fn drop(&mut self) {
        // No handle is left (they hold the Rc), so no task can reach the engine.
        for p in &mut self.procs {
            if let Some(t) = p.task.take() {
                let layout = Layout::for_value(unsafe { t.as_ref() });
                match TaskPool::class(layout) {
                    Some(class) => unsafe {
                        std::ptr::drop_in_place(t.as_ptr());
                        std::alloc::dealloc(t.as_ptr().cast(), TaskPool::block_layout(class));
                    },
                    None => drop(unsafe { Box::from_raw(t.as_ptr()) }),
                }
            }
        }
    }
}

impl Inner {
    pub(crate) fn new(start: f64) -> Self {
        assert!(!start.is_nan(), "dse: the start time must not be nan");
        Inner {
            st: UnsafeCell::new(State {
                now: start,
                queue: Queue::new(queue::key(start)),
                procs: Vec::new(),
                free_procs: Vec::new(),
                events: Vec::new(),
                free_events: Vec::new(),
                current: NONE,
                interrupt: None,
                pending: Vec::new(),
                free_pending: Vec::new(),
                stamp: 0,
                next_id: 0,
                pool: TaskPool { classes: Vec::new() },
            }),
        }
    }

    #[inline(always)]
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn st(&self) -> &mut State {
        // SAFETY: single-threaded; see the module docs for the re-entry rule.
        unsafe { &mut *self.st.get() }
    }

    // --- the run loop ---------------------------------------------------------

    /// Process the first entry if it is due before `limit`. Returns whether it did.
    #[inline(always)]
    pub(crate) fn step_before(&self, limit: u64) -> bool {
        let st = self.st();
        let Some(e) = st.queue.pop_before(limit) else { return false };
        st.now = queue::time(e.key);
        let idx = e.target & IDX_MASK;
        match e.target >> KIND_SHIFT {
            WAKE => {
                let p = &st.procs[idx as usize];
                if p.token == e.token && p.task.is_some() {
                    self.resume(idx);
                }
            }
            FIRE => self.fire(idx),
            _ => self.deliver_interrupt(idx, e.token),
        }
        true
    }

    /// Process every entry due before `limit`.
    #[inline(never)]
    pub(crate) fn run_before(&self, limit: u64) {
        while self.step_before(limit) {}
    }

    pub(crate) fn peek(&self) -> f64 {
        self.st().queue.peek_key().map_or(f64::INFINITY, queue::time)
    }

    pub(crate) fn assert_outside_process(&self) {
        assert!(self.st().current == NONE, "dse: cannot run the simulation from inside a process");
    }

    #[inline(always)]
    fn push(st: &mut State, time: f64, kind: u32, idx: u32, token: u32) {
        st.queue.push(Entry { key: queue::key(time), target: kind << KIND_SHIFT | idx, token });
    }

    /// Poll process `pid` once.
    #[inline(always)]
    fn resume(&self, pid: u32) {
        let st = self.st();
        let p = &mut st.procs[pid as usize];
        p.started = true;
        let ev = p.event;
        let task = p.task.expect("resumed a dead process").as_ptr();
        let outer = std::mem::replace(&mut st.current, pid);
        // SAFETY: the task is a leaked Box, alive until `retire`, and never polled re-entrantly.
        let ready = unsafe { Pin::new_unchecked(&mut *task) }.poll_task(self, ev).is_ready();
        let st = self.st();
        st.current = outer;
        if st.interrupt.is_some() {
            // Delivered while the process waited on something that never looked.
            drop(st.interrupt.take());
        }
        if ready {
            self.retire(pid);
        }
    }

    /// Free the slot of a finished process.
    #[inline(never)]
    fn retire(&self, pid: u32) {
        let st = self.st();
        let p = &mut st.procs[pid as usize];
        let task = p.task.take().unwrap();
        p.waiting_on = NONE;
        p.token = p.token.wrapping_add(1);
        st.free_procs.push(pid);
        unsafe { free_task(self, task) };
    }

    /// Process a triggered event: wake its waiters in the order they came.
    #[inline(never)]
    fn fire(&self, ev: u32) {
        let st = self.st();
        st.stamp += 1;
        let stamp = st.stamp;
        let s = &mut st.events[ev as usize];
        s.state = EvState::Processed;
        s.stamp = stamp;
        let ok = s.ok;
        let first = std::mem::replace(&mut s.first, NO_WAITER);
        let mut delivered = false;
        if first != NO_WAITER {
            delivered = self.notify(first, ev, ok);
            // Waiters run user code, which may grow the event table, so index
            // afresh each time. Nothing adds waiters to a processed event, and
            // the queue's reference keeps this slot alive until `release`.
            let mut i = 0;
            while let Some(&w) = self.st().events[ev as usize].rest.get(i) {
                delivered |= self.notify(w, ev, ok);
                i += 1;
            }
            self.st().events[ev as usize].rest.clear();
        }
        if !ok && !delivered {
            self.unhandled(ev);
        }
        self.release(ev);
    }

    #[cold]
    fn unhandled(&self, ev: u32) {
        let s = &self.st().events[ev as usize];
        if s.defused {
            return;
        }
        let err = unsafe { s.value.get::<Error>() };
        match s.kind {
            EvKind::Process => panic!("dse: a process failed and nothing waited for it: {err}"),
            _ => panic!("dse: an event failed and nothing waited for it: {err}"),
        }
    }

    /// Deliver a processed event to one waiter. Returns false for a stale waiter.
    #[inline(always)]
    fn notify(&self, w: u64, ev: u32, ok: bool) -> bool {
        let idx = ((w >> 32) as u32) & 0x7fff_ffff;
        let tag = w as u32;
        let st = self.st();
        if w & COND_WAITER == 0 {
            let p = &mut st.procs[idx as usize];
            if p.token != tag || p.task.is_none() {
                return false;
            }
            p.waiting_on = NONE;
            self.resume(idx);
        } else {
            let c = &st.events[idx as usize];
            if c.epoch != tag || c.state != EvState::Pending {
                return false;
            }
            self.child_done(idx, ev, ok);
        }
        true
    }

    #[inline(never)]
    fn child_done(&self, cond: u32, child: u32, ok: bool) {
        let st = self.st();
        if ok {
            let c = &mut st.events[cond as usize];
            c.aux -= 1;
            if c.aux == 0 {
                self.trigger(cond, true);
            }
        } else {
            let err = unsafe { st.events[child as usize].value.get::<Error>() }.clone();
            st.events[cond as usize].value.put(err);
            self.trigger(cond, false);
        }
    }

    // --- events ---------------------------------------------------------------

    #[inline(always)]
    pub(crate) fn alloc_event(&self, kind: EvKind, refs: u32) -> u32 {
        let st = self.st();
        if let Some(i) = st.free_events.pop() {
            let s = &mut st.events[i as usize];
            s.state = EvState::Pending;
            s.kind = kind;
            s.refs = refs;
            s.ok = false;
            s.defused = false;
            s.aux = 0;
            i
        } else {
            self.grow_events(kind, refs)
        }
    }

    #[inline(never)]
    fn grow_events(&self, kind: EvKind, refs: u32) -> u32 {
        let st = self.st();
        {
            let i = st.events.len() as u32;
            assert!(i < IDX_MASK, "dse: too many live events");
            st.events.push(EventSlot {
                value: ValueBox::EMPTY,
                first: NO_WAITER,
                rest: Vec::new(),
                stamp: 0,
                snap: 0,
                refs,
                epoch: 0,
                aux: 0,
                state: EvState::Pending,
                ok: false,
                defused: false,
                kind,
            });
            i
        }
    }

    #[inline]
    pub(crate) fn retain(&self, ev: u32) {
        self.st().events[ev as usize].refs += 1;
    }

    /// Drop one reference; free the slot at zero.
    #[inline(always)]
    pub(crate) fn release(&self, ev: u32) {
        let st = self.st();
        let s = &mut st.events[ev as usize];
        s.refs -= 1;
        if s.refs == 0 {
            self.free_event(ev);
        }
    }

    #[inline(always)]
    fn free_event(&self, ev: u32) {
        let st = self.st();
        let s = &mut st.events[ev as usize];
        s.state = EvState::Free;
        s.epoch = s.epoch.wrapping_add(1);
        s.first = NO_WAITER;
        s.rest.clear();
        let value = std::mem::replace(&mut s.value, ValueBox::EMPTY);
        st.free_events.push(ev);
        drop(value); // may run user code: nothing borrowed from `st` is used after
    }

    /// Mark a pending event triggered and queue it at the current time. Its value
    /// (or `Error`) must already be stored.
    #[inline(always)]
    pub(crate) fn trigger(&self, ev: u32, ok: bool) {
        let st = self.st();
        let snap = st.stamp;
        let s = &mut st.events[ev as usize];
        debug_assert_eq!(s.state, EvState::Pending);
        s.state = EvState::Triggered;
        s.ok = ok;
        s.snap = snap;
        s.refs += 1;
        let now = st.now;
        Self::push(st, now, FIRE, ev, 0);
    }

    /// Store `v` and trigger.
    #[inline]
    pub(crate) fn succeed<T>(&self, ev: u32, v: T) {
        self.st().events[ev as usize].value.put(v);
        self.trigger(ev, true);
    }

    pub(crate) fn fail(&self, ev: u32, e: Error) {
        self.st().events[ev as usize].value.put(e);
        self.trigger(ev, false);
    }

    /// A new event that is already triggered with `v` and fires `delay` from now.
    pub(crate) fn timeout<T>(&self, delay: f64, v: T) -> u32 {
        if !(delay >= 0.0) {
            bad_delay(delay);
        }
        let ev = self.alloc_event(EvKind::Plain, 2);
        let st = self.st();
        let snap = st.stamp;
        let s = &mut st.events[ev as usize];
        s.value.put(v);
        s.state = EvState::Triggered;
        s.ok = true;
        s.snap = snap;
        let t = st.now + delay;
        Self::push(st, t, FIRE, ev, 0);
        ev
    }

    #[inline]
    pub(crate) fn state(&self, ev: u32) -> EvState {
        self.st().events[ev as usize].state
    }

    /// The outcome of a processed (or triggered) event: Ok, or a clone of its error.
    #[inline]
    pub(crate) fn outcome(&self, ev: u32) -> Result<(), Error> {
        let s = &self.st().events[ev as usize];
        if s.ok { Ok(()) } else { Err(unsafe { s.value.get::<Error>() }.clone()) }
    }

    // --- waiting --------------------------------------------------------------

    #[inline(always)]
    fn current(st: &State) -> u32 {
        let pid = st.current;
        if pid == NONE {
            outside_process();
        }
        pid
    }

    /// Make the current process wait for event `ev`.
    #[inline(always)]
    pub(crate) fn wait_on(&self, ev: u32) {
        let st = self.st();
        let pid = Self::current(st);
        let p = &mut st.procs[pid as usize];
        p.token = p.token.wrapping_add(1);
        let token = p.token;
        let s = &mut st.events[ev as usize];
        if s.state == EvState::Processed {
            // Already processed: resume through the queue at the current time.
            let now = st.now;
            Self::push(st, now, WAKE, pid, token);
        } else {
            p.waiting_on = ev;
            let w = waiter(false, pid, token);
            if s.first == NO_WAITER && s.rest.is_empty() {
                s.first = w;
            } else {
                s.rest.push(w);
            }
        }
    }

    /// Make the current process wait `delay` time units.
    #[inline(always)]
    pub(crate) fn sleep(&self, delay: f64) {
        if !(delay >= 0.0) {
            bad_delay(delay);
        }
        let st = self.st();
        let pid = Self::current(st);
        let p = &mut st.procs[pid as usize];
        p.token = p.token.wrapping_add(1);
        let token = p.token;
        let t = st.now + delay;
        Self::push(st, t, WAKE, pid, token);
    }

    /// The interrupt being delivered to the polled process, if any.
    #[inline(always)]
    pub(crate) fn take_interrupt(&self) -> Option<Interrupt> {
        let st = self.st();
        if st.interrupt.is_none() { None } else { st.interrupt.take() }
    }

    // --- processes ------------------------------------------------------------

    /// Start a process; it first runs at the current time, through the queue.
    pub(crate) fn spawn<F: Task + 'static>(&self, future: F) -> (u32, ProcessId) {
        let task: NonNull<dyn Task> = match TaskPool::class(Layout::new::<F>()) {
            Some(class) => {
                let block = self.st().pool.take(class).cast::<F>();
                unsafe { block.write(future) };
                block
            }
            None => NonNull::from(Box::leak(Box::new(future))),
        };
        let ev = self.alloc_event(EvKind::Process, 2);
        let st = self.st();
        st.next_id += 1;
        let id = st.next_id;
        let pid = match st.free_procs.pop() {
            Some(pid) => pid,
            None => {
                let pid = st.procs.len() as u32;
                assert!(pid < IDX_MASK, "dse: too many live processes");
                st.procs.push(ProcSlot { task: None, token: 0, event: 0, id: 0, waiting_on: NONE, started: false });
                pid
            }
        };
        let p = &mut st.procs[pid as usize];
        p.task = Some(task);
        p.token = p.token.wrapping_add(1);
        p.event = ev;
        p.id = id;
        p.waiting_on = NONE;
        p.started = false;
        let token = p.token;
        st.events[ev as usize].aux = pid;
        let now = st.now;
        Self::push(st, now, WAKE, pid, token);
        (ev, ProcessId(NonZeroU64::new(id).unwrap()))
    }

    /// A process's future returned: store the result and trigger its event. The
    /// running process's reference becomes the queue's.
    fn finish<T>(&self, ev: u32, r: Result<T, Error>) {
        let st = self.st();
        let snap = st.stamp;
        let s = &mut st.events[ev as usize];
        if s.refs == 1 && r.is_ok() && !std::mem::needs_drop::<T>() {
            // No handle is left, so no waiter or condition can come: processing
            // the event would change nothing anyone can see. Free it now.
            debug_assert!(s.first == NO_WAITER && s.rest.is_empty());
            s.refs = 0;
            self.free_event(ev);
            return;
        }
        s.ok = r.is_ok();
        match r {
            Ok(v) => s.value.put(v),
            Err(e) => s.value.put(e),
        }
        s.state = EvState::Triggered;
        s.snap = snap;
        let now = st.now;
        Self::push(st, now, FIRE, ev, 0);
    }

    pub(crate) fn active_process(&self) -> Option<ProcessId> {
        let st = self.st();
        (st.current != NONE).then(|| ProcessId(NonZeroU64::new(st.procs[st.current as usize].id).unwrap()))
    }

    /// The polled process as (pid, id), for requests that remember their owner.
    pub(crate) fn current_owner(&self) -> (u32, u64) {
        let st = self.st();
        if st.current == NONE { (NONE, 0) } else { (st.current, st.procs[st.current as usize].id) }
    }

    pub(crate) fn is_alive(&self, pid: u32, id: u64) -> bool {
        let p = &self.st().procs[pid as usize];
        p.id == id && p.task.is_some()
    }

    /// Interrupt the process of event `ev` (a live process), from a handle.
    pub(crate) fn interrupt_process(&self, ev: u32, intr: Interrupt) {
        let st = self.st();
        let s = &st.events[ev as usize];
        assert!(s.state == EvState::Pending, "dse: cannot interrupt a process that has finished");
        let pid = s.aux;
        assert!(st.current != pid, "dse: a process cannot interrupt itself");
        let id = st.procs[pid as usize].id;
        self.interrupt(pid, id, intr);
    }

    /// Cancel what process `pid` waits for and queue `intr` for it at the current time.
    pub(crate) fn interrupt(&self, pid: u32, id: u64, intr: Interrupt) {
        self.detach(pid);
        let st = self.st();
        let slot = match st.free_pending.pop() {
            Some(i) => {
                st.pending[i as usize] = (id, Some(intr));
                i
            }
            None => {
                st.pending.push((id, Some(intr)));
                st.pending.len() as u32 - 1
            }
        };
        let now = st.now;
        Self::push(st, now, INTERRUPT, pid, slot);
    }

    /// Cancel the current wait of `pid`: queued wakes go stale and the awaited
    /// event forgets it.
    fn detach(&self, pid: u32) {
        let st = self.st();
        let p = &mut st.procs[pid as usize];
        p.token = p.token.wrapping_add(1);
        let ev = std::mem::replace(&mut p.waiting_on, NONE);
        if ev != NONE {
            let s = &mut st.events[ev as usize];
            let mine = |w: u64| w & COND_WAITER == 0 && ((w >> 32) as u32) == pid;
            if mine(s.first) {
                s.first = if s.rest.is_empty() { NO_WAITER } else { s.rest.remove(0) };
            } else if let Some(i) = s.rest.iter().position(|&w| mine(w)) {
                s.rest.remove(i);
            }
        }
    }

    fn deliver_interrupt(&self, pid: u32, slot: u32) {
        let st = self.st();
        let (id, intr) = &mut st.pending[slot as usize];
        let id = *id;
        let intr = intr.take().unwrap();
        st.free_pending.push(slot);
        if !self.is_alive(pid, id) {
            drop(intr);
            return;
        }
        self.detach(pid);
        let st = self.st();
        let p = &mut st.procs[pid as usize];
        if !p.started {
            // Never ran: it fails with the interrupt without running any code.
            let ev = p.event;
            let task = p.task.take().unwrap();
            st.free_procs.push(pid);
            let snap = st.stamp;
            let s = &mut st.events[ev as usize];
            s.value.put(Error::Interrupted(intr));
            s.ok = false;
            s.state = EvState::Triggered;
            s.snap = snap;
            let now = st.now;
            Self::push(st, now, FIRE, ev, 0);
            unsafe { free_task(self, task) };
            return;
        }
        st.interrupt = Some(intr);
        self.resume(pid);
    }

    // --- conditions -----------------------------------------------------------

    /// Register condition `cond` on child `child` (not yet processed).
    #[inline]
    pub(crate) fn add_cond_waiter(&self, child: u32, cond: u32) {
        let st = self.st();
        let w = waiter(true, cond, st.events[cond as usize].epoch);
        let s = &mut st.events[child as usize];
        if s.first == NO_WAITER && s.rest.is_empty() {
            s.first = w;
        } else {
            s.rest.push(w);
        }
    }

    // --- teardown -------------------------------------------------------------

    /// Drop every pending process and queue entry, so that handles captured by
    /// process futures stop keeping the engine alive.
    pub(crate) fn teardown(&self) {
        if self.st().current != NONE {
            return; // dropped from inside a process: cannot drop the running future
        }
        loop {
            let st = self.st();
            let mut tasks = Vec::new();
            for (pid, p) in st.procs.iter_mut().enumerate() {
                if let Some(t) = p.task.take() {
                    p.token = p.token.wrapping_add(1);
                    p.waiting_on = NONE;
                    st.free_procs.push(pid as u32);
                    tasks.push((t, p.event));
                }
            }
            let fired: Vec<u32> = st
                .queue
                .drain()
                .into_iter()
                .filter(|e| e.target >> KIND_SHIFT == FIRE)
                .map(|e| e.target & IDX_MASK)
                .collect();
            let pending = std::mem::take(&mut st.pending);
            st.free_pending.clear();
            if tasks.is_empty() && fired.is_empty() && pending.is_empty() {
                return;
            }
            for (t, ev) in tasks {
                unsafe { free_task(self, t) };
                self.release(ev);
            }
            for ev in fired {
                self.release(ev);
            }
            drop(pending);
        }
    }
}
