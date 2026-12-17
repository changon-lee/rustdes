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
use std::rc::Rc;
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
const START: u32 = 3; // first resume of process `idx`, if its token still equals `token`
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
    /// A resource, store or container operation. Its handle holds the
    /// resource's `Rc`, which holds the engine, so the slot takes no engine count.
    Op,
}

/// One event: 64 bytes, one cache line. A second and later waiter go to an
/// overflow list in `State::lists`, so the common single waiter costs one word.
#[repr(C, align(64))]
pub(crate) struct EventSlot {
    /// The value once triggered ok, an `Error` once failed. Typed handles read
    /// it. A condition that succeeded holds its snapshot (see `snap`) here.
    pub value: ValueBox,
    /// The first waiter, or NO_WAITER.
    waiter: u64,
    /// Count of events processed up to and including this one (set when processed).
    pub stamp: u64,
    /// Index of this event's overflow waiter list in `State::lists`, or NONE.
    more: u32,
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

/// Ask the processor to start loading the cache line at `p`.
#[inline(always)]
fn prefetch<T: ?Sized>(p: *const T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a prefetch is a hint; it never faults.
    unsafe {
        std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(p.cast())
    };
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}

/// Start loading a task's future: its first two cache lines (most futures
/// are 64 to 136 bytes). Its size would take two more dependent loads (the
/// vtable, then its size field) ahead of the prefetch.
#[inline(always)]
fn prefetch_task(t: NonNull<dyn Task>) {
    let p = t.as_ptr() as *const u8;
    prefetch(p);
    prefetch(p.wrapping_add(64));
}

/// Define a function with the System V calling convention on x86-64 (the
/// default elsewhere). For a process's poll and every function that calls
/// one: on Windows, System V leaves rdi, rsi and xmm6-xmm15 to the caller,
/// so the user's future, inlined into its poll, has nine scratch registers
/// instead of seven and saves fewer on every resume. A function with the
/// Windows convention that calls a poll must save all of those itself, so
/// the functions between the public API and a poll are System V as well,
/// and the save happens once per `run`, `step` or `run_until_event` call.
macro_rules! sysv {
    ($(#[$m:meta])* $vis:vis fn $name:ident $($rest:tt)*) => {
        #[cfg(target_arch = "x86_64")]
        $(#[$m])* $vis extern "sysv64-unwind" fn $name $($rest)*
        #[cfg(not(target_arch = "x86_64"))]
        $(#[$m])* $vis fn $name $($rest)*
    };
}

/// A spawned process: the user's future plus how to report its result.
pub(crate) trait Task {
    sysv! {
        /// Poll once; true when the process finished.
        fn poll_task(self: Pin<&mut Self>, inner: &Inner, ev: u32) -> bool;
    }
}

impl<T: 'static, F: Future<Output = Result<T, Error>>> Task for F {
    sysv! {
        /// Poll once. When the future returns, its process is retired and the
        /// future dropped and its block given back to the pool here, where its
        /// type (so its size class, and the drop of a finished async block:
        /// nothing) is known. The pool frees no memory while a simulation
        /// runs: `self` must stay allocated until this call returns.
        #[inline]
        fn poll_task(mut self: Pin<&mut Self>, inner: &Inner, ev: u32) -> bool {
            let mut cx = Context::from_waker(Waker::noop());
            match self.as_mut().poll(&mut cx) {
                Poll::Ready(r) => {
                    inner.finish(ev, r);
                    inner.retire_current();
                    // SAFETY: the slot no longer holds the task (retire_current),
                    // nothing else points to it, and it is not touched after this.
                    unsafe {
                        let p = Pin::get_unchecked_mut(self) as *mut F;
                        std::ptr::drop_in_place(p);
                        inner.st().pool.give(Layout::new::<F>(), NonNull::new_unchecked(p.cast()));
                    }
                    true
                }
                Poll::Pending => false,
            }
        }
    }
}

/// Memory for process futures: blocks carved in order from chunks, and kept
/// by size class for later spawns when their futures finish. The system
/// allocator is slow next to a simulation step (on Windows a spawn and its
/// free cost more than the rest of a short process's life), so a block costs
/// no allocator call, and a simulation's blocks are freed with a few chunks.
/// A future no class serves (over `POOL_MAX` bytes, aligned over `POOL_STEP`,
/// or zero-sized) gets its own block, kept by layout when it finishes.
/// Nothing is freed before the pool is dropped.
struct TaskPool {
    classes: Vec<Vec<NonNull<u8>>>,
    /// The unused end of the newest chunk.
    next: *mut u8,
    end: *mut u8,
    chunks: Vec<(NonNull<u8>, Layout)>,
    /// Blocks given back that no class serves, by layout: few layouts, one
    /// per future type that big or that aligned.
    big: Vec<(Layout, Vec<NonNull<u8>>)>,
}

const POOL_STEP: usize = 16;
const POOL_MAX: usize = 4096;
/// The first chunk's size; each later one doubles, up to `CHUNK_MAX`.
const CHUNK_MIN: usize = 4096;
const CHUNK_MAX: usize = 256 * 1024;

impl TaskPool {
    fn new() -> Self {
        TaskPool {
            classes: Vec::new(),
            next: std::ptr::null_mut(),
            end: std::ptr::null_mut(),
            chunks: Vec::new(),
            big: Vec::new(),
        }
    }

    /// A block for a future of `layout`.
    #[inline(always)]
    fn alloc(&mut self, layout: Layout) -> NonNull<u8> {
        match Self::class(layout) {
            Some(class) => self.take(class),
            None => self.take_big(layout),
        }
    }

    /// Give back the block of a dropped future of `layout`.
    #[inline(always)]
    fn give(&mut self, layout: Layout, block: NonNull<u8>) {
        match Self::class(layout) {
            Some(class) => self.give_class(class, block),
            None => self.give_big(layout, block),
        }
    }

    /// The class of a layout the pool serves, or None.
    #[inline(always)]
    fn class(layout: Layout) -> Option<usize> {
        (layout.size() != 0 && layout.size() <= POOL_MAX && layout.align() <= POOL_STEP)
            .then(|| layout.size().div_ceil(POOL_STEP))
    }

    #[inline]
    fn take(&mut self, class: usize) -> NonNull<u8> {
        if let Some(b) = self.classes.get_mut(class).and_then(Vec::pop) {
            return b;
        }
        let size = class * POOL_STEP;
        if (self.end as usize) - (self.next as usize) < size {
            self.new_chunk(size);
        }
        let b = self.next;
        // SAFETY: the chunk has `size` bytes left at `next`.
        self.next = unsafe { b.add(size) };
        // SAFETY: inside a live allocation, so not null.
        unsafe { NonNull::new_unchecked(b) }
    }

    #[cold]
    #[inline(never)]
    fn new_chunk(&mut self, size: usize) {
        let last = self.chunks.last().map_or(CHUNK_MIN / 2, |c| c.1.size());
        let bytes = (last * 2).min(CHUNK_MAX).max(size);
        let layout = Layout::from_size_align(bytes, POOL_STEP).unwrap();
        // SAFETY: bytes > 0.
        let p = NonNull::new(unsafe { std::alloc::alloc(layout) }).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
        self.chunks.push((p, layout));
        self.next = p.as_ptr();
        // SAFETY: one past the end of the chunk.
        self.end = unsafe { p.as_ptr().add(bytes) };
    }

    #[inline]
    fn give_class(&mut self, class: usize, block: NonNull<u8>) {
        if self.classes.len() <= class {
            self.classes.resize_with(class + 1, Vec::new);
        }
        self.classes[class].push(block);
    }

    #[cold]
    #[inline(never)]
    fn take_big(&mut self, layout: Layout) -> NonNull<u8> {
        if let Some(b) = self.big.iter_mut().find(|b| b.0 == layout).and_then(|b| b.1.pop()) {
            return b;
        }
        if layout.size() == 0 {
            // A zero-sized future needs no memory, only an aligned address.
            return NonNull::new(std::ptr::without_provenance_mut(layout.align())).unwrap();
        }
        // SAFETY: the size is not zero.
        NonNull::new(unsafe { std::alloc::alloc(layout) }).unwrap_or_else(|| std::alloc::handle_alloc_error(layout))
    }

    #[cold]
    #[inline(never)]
    fn give_big(&mut self, layout: Layout, block: NonNull<u8>) {
        if layout.size() == 0 {
            return;
        }
        match self.big.iter_mut().find(|b| b.0 == layout) {
            Some(b) => b.1.push(block),
            None => self.big.push((layout, vec![block])),
        }
    }
}

impl Drop for TaskPool {
    fn drop(&mut self) {
        for (layout, blocks) in &self.big {
            for b in blocks {
                // SAFETY: allocated by `take_big` with this layout.
                unsafe { std::alloc::dealloc(b.as_ptr(), *layout) };
            }
        }
        for &(p, layout) in &self.chunks {
            unsafe { std::alloc::dealloc(p.as_ptr(), layout) };
        }
    }
}

/// Drop a task and give its block back to the pool.
/// Runs user destructors, so the caller must hold no `&mut State`.
unsafe fn free_task(inner: &Inner, t: NonNull<dyn Task>) {
    let layout = Layout::for_value(unsafe { t.as_ref() });
    unsafe { std::ptr::drop_in_place(t.as_ptr()) };
    inner.st().pool.give(layout, t.cast());
}

struct ProcSlot {
    /// The future, in a block from `State::pool`; `None` when the slot is free.
    task: Option<NonNull<dyn Task>>,
    /// Bumped by every new wait, every cancelled one, and when the slot is
    /// freed. Queue entries and event waiters carry the token they were made
    /// with; a mismatch is stale, so a free slot never matches.
    token: u32,
    event: u32,
    id: u64,
    started: bool,
}

pub(crate) struct State {
    pub now: f64,
    /// `queue::key(now)`, kept with `now`.
    now_key: u64,
    queue: Queue,
    procs: Vec<ProcSlot>,
    free_procs: Vec<u32>,
    events: Vec<EventSlot>,
    /// The first free event slot, or NONE; a free slot's `aux` links to the next.
    free_event: u32,
    /// Overflow waiter lists (second and later waiters of an event), reused.
    lists: Vec<Vec<u64>>,
    free_lists: Vec<u32>,
    /// The process being polled, or NONE.
    pub current: u32,
    /// The interrupt being delivered to `current`; the awaited leaf takes it.
    interrupt: Option<Interrupt>,
    /// Interrupts queued for delivery, with the id of the process they target.
    pending: Vec<(u64, Option<Interrupt>)>,
    free_pending: Vec<u32>,
    pub stamp: u64,
    next_id: u64,
    pool: TaskPool,
    /// True inside `run`, `run_until` and `run_until_event`, where nothing
    /// can look between two queue entries; false for `step`.
    batch: bool,
    /// True inside `run` and `run_until` only, where an operation served at
    /// once may settle without an event (`settle_now`).
    settle: bool,
    /// The queue position of the latest operation settled at once.
    settled_at: u64,
    /// The engine's own `Rc` pointer, for the count event slots hold.
    me: *const Inner,
    /// Set when the owning `Sim` is dropped: from then on `orphan_slots`
    /// counts the live slots (but operations'), which hold one engine count
    /// while there are any.
    orphaned: bool,
    orphan_slots: u32,
}

impl State {
    /// Event slot `i`. Slots are never removed, and every index the engine
    /// hands out (to handles, queue entries, waiters, resource records) was
    /// in bounds when made, so it stays in bounds.
    #[inline(always)]
    pub(crate) fn ev(&mut self, i: u32) -> &mut EventSlot {
        debug_assert!((i as usize) < self.events.len());
        unsafe { self.events.get_unchecked_mut(i as usize) }
    }

    /// Process slot `i`; the same argument as `ev`.
    #[inline(always)]
    fn proc(&mut self, i: u32) -> &mut ProcSlot {
        debug_assert!((i as usize) < self.procs.len());
        unsafe { self.procs.get_unchecked_mut(i as usize) }
    }

    /// Start loading what the entry with `target` will touch first: the
    /// process slot and future it resumes, or the event slot it fires and
    /// the future of the process waiting on it.
    #[inline(always)]
    fn prefetch(&mut self, target: u32) {
        let idx = target & IDX_MASK;
        match target >> KIND_SHIFT {
            WAKE | START => {
                let p = self.proc(idx);
                prefetch(p as *const ProcSlot);
                if let Some(t) = p.task {
                    prefetch_task(t);
                }
            }
            FIRE => {
                let e = self.ev(idx);
                prefetch(e as *const EventSlot);
                let w = e.waiter;
                if w != NO_WAITER && w & COND_WAITER == 0 {
                    let p = self.proc(((w >> 32) as u32) & 0x7fff_ffff);
                    if let Some(t) = p.task {
                        prefetch_task(t);
                    }
                }
            }
            _ => {}
        }
    }

    /// Whether waiter `w` can no longer be resumed: its process waits for
    /// something else, or its condition was decided or freed. Stale stays stale.
    #[inline]
    fn stale(&mut self, w: u64) -> bool {
        let idx = ((w >> 32) as u32) & 0x7fff_ffff;
        let tag = w as u32;
        if w & COND_WAITER == 0 {
            self.proc(idx).token != tag
        } else {
            let c = self.ev(idx);
            c.epoch != tag || c.state != EvState::Pending
        }
    }

    /// Add waiter `w` to event `ev`, after the waiters it has. A stale first
    /// waiter with no others behind it is overwritten instead.
    #[inline(always)]
    fn add_waiter(&mut self, ev: u32, w: u64) {
        let s = self.ev(ev);
        if s.waiter == NO_WAITER && s.more == NONE {
            s.waiter = w;
        } else {
            self.add_waiter_slow(ev, w);
        }
    }

    #[inline(never)]
    fn add_waiter_slow(&mut self, ev: u32, w: u64) {
        let s = self.ev(ev);
        let (first, more) = (s.waiter, s.more);
        if more == NONE && (first == NO_WAITER || self.stale(first)) {
            self.ev(ev).waiter = w;
            return;
        }
        let list = if more != NONE {
            more
        } else {
            let l = match self.free_lists.pop() {
                Some(l) => l,
                None => {
                    self.lists.push(Vec::new());
                    self.lists.len() as u32 - 1
                }
            };
            self.ev(ev).more = l;
            l
        };
        let mut v = std::mem::take(&mut self.lists[list as usize]);
        if v.len() >= 16 && v.len().is_power_of_two() {
            // Interrupted waits leave stale registrations; drop them now and
            // then, so a long-lived event's list stays as long as its live waiters.
            v.retain(|&x| !self.stale(x));
        }
        v.push(w);
        self.lists[list as usize] = v;
    }

    /// Return event `ev`'s overflow list, emptied, for reuse.
    #[inline(never)]
    fn drop_list(&mut self, ev: u32) {
        let l = std::mem::replace(&mut self.ev(ev).more, NONE);
        self.lists[l as usize].clear();
        self.free_lists.push(l);
    }
}

pub struct Inner {
    st: UnsafeCell<State>,
}

/// The `ev` of an operation's handle that settled at once, with no event.
pub(crate) const SETTLED: u32 = NONE - 1;

/// A handle's pointer to the engine. It holds no count of its own. While the
/// owning `Sim` lives, it keeps the engine; once it is gone, the live event
/// slots (but operations', whose handles hold a resource's `Rc`) hold one
/// strong count of the engine's `Rc` among them (`State::orphan_slots`). So a
/// handle to a live slot always points to a live engine, and making, cloning,
/// dropping or freeing a handle costs no count while the simulation is used.
#[derive(Clone, Copy)]
pub(crate) struct Eng(NonNull<Inner>);

impl Eng {
    #[inline(always)]
    pub(crate) fn of(inner: &Rc<Inner>) -> Eng {
        // SAFETY: an Rc's pointer is never null.
        Eng(unsafe { NonNull::new_unchecked(Rc::as_ptr(inner).cast_mut()) })
    }

    /// Drop a handle's reference to slot `ev`. If that frees the slot, give
    /// back its engine count, outside any borrow of the engine: it may be the
    /// last count, which drops the engine.
    #[inline(always)]
    pub(crate) fn drop_handle(self, ev: u32) {
        if self.release_handle(ev) {
            // SAFETY: the freed slot's count, taken from this same pointer's Rc.
            unsafe { Rc::decrement_strong_count(self.0.as_ptr().cast_const()) }
        }
    }
}

impl std::ops::Deref for Eng {
    type Target = Inner;
    #[inline(always)]
    fn deref(&self) -> &Inner {
        // SAFETY: the handle's slot is live, so its count keeps the engine.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // No handle is left (they hold the Rc), so no task can reach the engine.
        for p in &mut self.procs {
            if let Some(t) = p.task.take() {
                let layout = Layout::for_value(unsafe { t.as_ref() });
                unsafe { std::ptr::drop_in_place(t.as_ptr()) };
                // The pool, dropped after this, frees the block.
                self.pool.give(layout, t.cast());
            }
        }
    }
}

impl Inner {
    pub(crate) fn new(start: f64) -> Self {
        assert!(!start.is_nan(), "dse: the start time must not be nan");
        Inner {
            st: UnsafeCell::new(State {
                // `time(key(t))`: -0.0 becomes 0.0, as every later time is
                // read back from its key.
                now: queue::time(queue::key(start)),
                now_key: queue::key(start),
                queue: Queue::new(queue::key(start)),
                procs: Vec::new(),
                free_procs: Vec::new(),
                events: Vec::new(),
                free_event: NONE,
                lists: Vec::new(),
                free_lists: Vec::new(),
                current: NONE,
                interrupt: None,
                pending: Vec::new(),
                free_pending: Vec::new(),
                stamp: 0,
                next_id: 0,
                pool: TaskPool::new(),
                batch: false,
                settle: false,
                settled_at: u64::MAX,
                me: std::ptr::null(),
                orphaned: false,
                orphan_slots: 0,
            }),
        }
    }

    /// Wrap the engine in its `Rc`, which event slots count.
    pub(crate) fn new_rc(start: f64) -> Rc<Inner> {
        let rc = Rc::new(Inner::new(start));
        rc.st().me = Rc::as_ptr(&rc);
        rc
    }

    /// Give back a freed slot's engine count. Only while something else
    /// holds a count, so it is never the last.
    #[inline(always)]
    pub(crate) unsafe fn unref(&self) {
        unsafe { Rc::decrement_strong_count(self.st().me) }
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
        // Most entries are at the current time: the clock moves only when
        // the key does (`now` is always `time(now_key)`).
        if e.key != st.now_key {
            st.now = queue::time(e.key);
            st.now_key = e.key;
        }
        let idx = e.target & IDX_MASK;
        // The next entry's memory is often out of L1 (every process ran since
        // it was last touched); start loading it while this one runs.
        if let Some(next) = st.queue.next_now() {
            st.prefetch(next);
        }
        match e.target >> KIND_SHIFT {
            WAKE => {
                if st.proc(idx).token == e.token {
                    self.resume(idx);
                }
            }
            FIRE => self.fire(idx),
            INTERRUPT => self.deliver_interrupt(idx, e.token),
            _ => {
                let p = st.proc(idx);
                if p.token == e.token {
                    p.started = true;
                    self.resume(idx);
                }
            }
        }
        true
    }

    sysv! {
        /// Process every entry due before `limit`.
        #[inline(never)]
        pub(crate) fn run_before(&self, limit: u64) {
            let st = self.st();
            st.batch = true;
            st.settle = true;
            while self.step_before(limit) {}
            let st = self.st();
            st.batch = false;
            st.settle = false;
            // Every entry before `limit` is done, so an operation settled at once
            // (at a time before `limit`) counts as processed from here on.
            st.queue.bump();
        }
    }

    sysv! {
        /// Process one entry, as `step` does: one entry per call, nothing in place.
        #[inline(never)]
        pub(crate) fn step_one(&self) -> bool {
            self.st().batch = false;
            self.step_before(u64::MAX)
        }
    }

    sysv! {
        /// Process entries until event `ev` is processed (`run_until_event`);
        /// false if the queue ran empty first. Entries may be processed in
        /// place, since the caller looks only between steps.
        #[inline(never)]
        pub(crate) fn run_until_processed(&self, ev: u32) -> bool {
            self.st().batch = true;
            let mut more = true;
            while more && self.state(ev) != EvState::Processed {
                more = self.step_before(u64::MAX);
            }
            self.st().batch = false;
            more || self.state(ev) == EvState::Processed
        }
    }

    pub(crate) fn peek(&self) -> f64 {
        self.st().queue.peek_key().map_or(f64::INFINITY, queue::time)
    }

    /// A run unwound, out of a poll or an unhandled failure: no process is
    /// being polled any more, and no run is going on.
    #[cold]
    pub(crate) fn unwound(&self) {
        let st = self.st();
        st.current = NONE;
        st.batch = false;
        st.settle = false;
        let interrupt = st.interrupt.take();
        drop(interrupt); // may run user code: after the last use of `st`
    }

    pub(crate) fn assert_outside_process(&self) {
        assert!(self.st().current == NONE, "dse: cannot run the simulation from inside a process");
    }

    #[inline(always)]
    fn push(st: &mut State, time: f64, kind: u32, idx: u32, token: u32) {
        st.queue.push(Entry { key: queue::key(time), target: kind << KIND_SHIFT | idx, token });
    }

    /// Push at the current time.
    #[inline(always)]
    fn push_now(st: &mut State, kind: u32, idx: u32, token: u32) {
        st.queue.push_now(Entry { key: st.now_key, target: kind << KIND_SHIFT | idx, token });
    }

    /// Set the clock (outside the run loop).
    pub(crate) fn set_now(&self, time: f64) {
        let st = self.st();
        st.now_key = queue::key(time);
        st.now = queue::time(st.now_key);
    }

    /// Poll process `pid` once. Only the run loop resumes, never a process, so
    /// no process is current before and none after.
    #[inline(always)]
    fn resume(&self, pid: u32) {
        let st = self.st();
        let p = st.proc(pid);
        let ev = p.event;
        // SAFETY: a live process (its token matched) has its task.
        let task = unsafe { p.task.unwrap_unchecked() }.as_ptr();
        st.current = pid;
        // SAFETY: the task is a leaked Box or pool block, alive until its
        // poll returns Ready (which frees it), and never polled re-entrantly.
        let _ = unsafe { Pin::new_unchecked(&mut *task) }.poll_task(self, ev);
        self.st().current = NONE;
    }

    /// Free the slot of the polled process, whose future just returned; the
    /// caller drops the future and frees its memory. No process is current
    /// afterwards (the drop may run user code).
    #[inline(never)]
    fn retire_current(&self) {
        let st = self.st();
        let pid = st.current;
        let p = st.proc(pid);
        p.task = None;
        p.token = p.token.wrapping_add(1);
        st.free_procs.push(pid);
        st.current = NONE;
    }

    /// Process a triggered event: wake its waiters in the order they came.
    #[inline(always)]
    fn fire(&self, ev: u32) {
        let st = self.st();
        st.stamp += 1;
        let stamp = st.stamp;
        let s = st.ev(ev);
        s.state = EvState::Processed;
        s.stamp = stamp;
        let ok = s.ok;
        let first = std::mem::replace(&mut s.waiter, NO_WAITER);
        let more = s.more;
        let delivered = first != NO_WAITER && self.notify(first, ev, ok);
        // Nothing adds waiters to a processed event, so `more` was already
        // set or never will be; the queue's reference keeps the slot alive.
        if more != NONE || !(ok || delivered) {
            self.fire_rest(ev, ok, delivered);
        }
        self.release(ev);
    }

    sysv! {
        /// The overflow waiters, and the check for an unhandled failure.
        #[inline(never)]
        fn fire_rest(&self, ev: u32, ok: bool, mut delivered: bool) {
            let st = self.st();
            let more = std::mem::replace(&mut st.ev(ev).more, NONE);
            if more != NONE {
                // Take the list out first: a waiter runs user code, which may
                // interrupt a later waiter here (its token goes stale, so it is
                // skipped) or reuse free lists.
                let list = std::mem::take(&mut st.lists[more as usize]);
                for &w in &list {
                    delivered |= self.notify(w, ev, ok);
                }
                let st = self.st();
                st.lists[more as usize] = list;
                st.lists[more as usize].clear();
                st.free_lists.push(more);
            }
            if !ok && !delivered {
                self.unhandled(ev);
            }
        }
    }

    /// Panic for a failed event that nothing waited for, unless it was
    /// defused. Before the panic it gives back the queue's reference, which
    /// `fire` would have, so that dropping the simulation afterwards frees it.
    #[cold]
    fn unhandled(&self, ev: u32) {
        let s = self.st().ev(ev);
        if s.defused {
            return;
        }
        let what = if s.kind == EvKind::Process { "a process" } else { "an event" };
        // A clone (no user code) to format: formatting runs the cause's
        // `Debug`, which must not run while the slot is borrowed.
        let err = unsafe { s.value.get::<Error>() }.clone();
        self.release(ev);
        panic!("dse: {what} failed and nothing waited for it: {err}");
    }

    /// Deliver a processed event to one waiter. Returns false for a stale waiter.
    #[inline(always)]
    fn notify(&self, w: u64, ev: u32, ok: bool) -> bool {
        let idx = ((w >> 32) as u32) & 0x7fff_ffff;
        let tag = w as u32;
        let st = self.st();
        if w & COND_WAITER == 0 {
            let p = st.proc(idx);
            if p.token != tag {
                return false;
            }
            self.resume(idx);
        } else {
            let c = st.ev(idx);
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
            let c = st.ev(cond);
            c.aux -= 1;
            if c.aux == 0 {
                self.trigger_condition(cond);
            }
        } else {
            let err = unsafe { st.ev(child).value.get::<Error>() }.clone();
            st.ev(cond).value.put(err);
            self.trigger(cond, false);
        }
    }

    /// Trigger a condition that succeeded. Its value is the processed-event
    /// count now: the children processed by then are the ones in its value.
    #[inline]
    pub(crate) fn trigger_condition(&self, cond: u32) {
        let st = self.st();
        let snap = st.stamp;
        st.ev(cond).value.put(snap);
        self.trigger(cond, true);
    }

    // --- events ---------------------------------------------------------------

    #[inline(always)]
    pub(crate) fn alloc_event(&self, kind: EvKind, refs: u32) -> u32 {
        let st = self.st();
        let i = st.free_event;
        if i != NONE {
            st.free_event = st.ev(i).aux;
            let s = st.ev(i);
            s.state = EvState::Pending;
            s.kind = kind;
            s.refs = refs;
            s.ok = false;
            s.defused = false;
            s.aux = 0;
            if kind != EvKind::Op && st.orphaned {
                self.count_orphan_slot();
            }
            i
        } else {
            self.grow_events(kind, refs)
        }
    }

    #[inline(never)]
    fn grow_events(&self, kind: EvKind, refs: u32) -> u32 {
        let st = self.st();
        let i = st.events.len() as u32;
        assert!(i < IDX_MASK, "dse: too many live events");
        st.events.push(EventSlot {
            value: ValueBox::EMPTY,
            waiter: NO_WAITER,
            stamp: 0,
            more: NONE,
            refs,
            epoch: 0,
            aux: 0,
            state: EvState::Pending,
            ok: false,
            defused: false,
            kind,
        });
        if kind != EvKind::Op && st.orphaned {
            self.count_orphan_slot();
        }
        i
    }

    /// A new slot made after the owning `Sim` was dropped (through a clone).
    #[cold]
    fn count_orphan_slot(&self) {
        let st = self.st();
        if st.orphan_slots == 0 {
            // SAFETY: `me` is this engine's Rc pointer.
            unsafe { Rc::increment_strong_count(st.me) };
        }
        st.orphan_slots += 1;
    }

    /// A counted slot was freed after the owning `Sim` was dropped. Returns
    /// true if it was the last, whose engine count the caller gives back.
    #[cold]
    fn uncount_orphan_slot(&self) -> bool {
        let st = self.st();
        st.orphan_slots -= 1;
        st.orphan_slots == 0
    }

    /// The owning `Sim` is being dropped (after `teardown`): the live slots
    /// take over keeping the engine, with one count among them.
    pub(crate) fn orphan(&self) {
        let st = self.st();
        st.orphaned = true;
        let live = st.events.iter().filter(|s| s.state != EvState::Free && s.kind != EvKind::Op).count();
        st.orphan_slots = live as u32;
        if live > 0 {
            // SAFETY: `me` is this engine's Rc pointer.
            unsafe { Rc::increment_strong_count(st.me) };
        }
    }

    #[inline]
    pub(crate) fn retain(&self, ev: u32) {
        self.st().ev(ev).refs += 1;
    }

    /// Drop a handle's reference, freeing the slot (out of line) at zero:
    /// small enough for a handle's drop to inline where it is dropped.
    /// Returns true if that freed the last slot holding the engine count of
    /// an orphaned engine, which the caller then gives back
    /// (`Eng::drop_handle`). An operation's slot never does, so its handle
    /// can ignore the result.
    #[inline(always)]
    pub(crate) fn release_handle(&self, ev: u32) -> bool {
        let s = self.st().ev(ev);
        s.refs -= 1;
        s.refs == 0 && self.free_event_outlined(ev)
    }

    #[inline(never)]
    fn free_event_outlined(&self, ev: u32) -> bool {
        self.free_event(ev)
    }

    /// Drop one reference; free the slot at zero. Only while something
    /// else holds an engine count (the run loop's or a resource's `Rc`).
    #[inline(always)]
    pub(crate) fn release(&self, ev: u32) {
        let s = self.st().ev(ev);
        s.refs -= 1;
        if s.refs == 0 && self.free_event(ev) {
            // SAFETY: the caller holds another count.
            unsafe { self.unref() };
        }
    }

    /// Free a slot: the plain case inline (no drop glue, no overflow list),
    /// the rest out of line. The out-of-line path moves the value out to a
    /// guard on the stack, which costs a store-forwarding stall.
    /// Returns true if it was the last slot holding an orphaned engine's
    /// count, for the caller to give back.
    #[inline(always)]
    fn free_event(&self, ev: u32) -> bool {
        let st = self.st();
        let s = st.ev(ev);
        let counted = s.kind != EvKind::Op;
        if s.value.needs_drop() || s.more != NONE {
            self.free_event_slow(ev);
        } else {
            s.value.forget_plain();
            s.state = EvState::Free;
            s.epoch = s.epoch.wrapping_add(1);
            s.waiter = NO_WAITER;
            let next = st.free_event;
            st.ev(ev).aux = next;
            st.free_event = ev;
        }
        // Read after the slow path, which may run user code.
        counted && self.st().orphaned && self.uncount_orphan_slot()
    }

    #[inline(never)]
    fn free_event_slow(&self, ev: u32) {
        let st = self.st();
        let s = st.ev(ev);
        s.state = EvState::Free;
        s.epoch = s.epoch.wrapping_add(1);
        s.waiter = NO_WAITER;
        let more = s.more;
        let value = s.value.clear();
        if more != NONE {
            st.drop_list(ev);
        }
        let next = st.free_event;
        st.ev(ev).aux = next;
        st.free_event = ev;
        drop(value); // may run user code: nothing borrowed from `st` is used after
    }

    /// Mark a pending event triggered and queue it at the current time. Its value
    /// (or `Error`) must already be stored.
    #[inline(always)]
    pub(crate) fn trigger(&self, ev: u32, ok: bool) {
        let st = self.st();
        let s = st.ev(ev);
        debug_assert_eq!(s.state, EvState::Pending);
        s.state = EvState::Triggered;
        s.ok = ok;
        s.refs += 1;
        Self::push_now(st, FIRE, ev, 0);
    }

    /// Store `v` and trigger.
    #[inline]
    pub(crate) fn succeed<T>(&self, ev: u32, v: T) {
        self.st().ev(ev).value.put(v);
        self.trigger(ev, true);
    }

    pub(crate) fn fail(&self, ev: u32, e: Error) {
        self.st().ev(ev).value.put(e);
        self.trigger(ev, false);
    }

    /// A new event that is already triggered with `v` and fires `delay` from now.
    pub(crate) fn timeout<T>(&self, delay: f64, v: T) -> u32 {
        if !(delay >= 0.0) {
            bad_delay(delay);
        }
        let ev = self.alloc_event(EvKind::Plain, 2);
        let st = self.st();
        let s = st.ev(ev);
        s.value.put(v);
        s.state = EvState::Triggered;
        s.ok = true;
        let t = st.now + delay;
        Self::push(st, t, FIRE, ev, 0);
        ev
    }

    /// A clone of the value of event `ev`, which holds a T (see `ValueBox::clone_out`).
    #[inline(always)]
    pub(crate) fn clone_value<T: Clone>(&self, ev: u32) -> T {
        let value = &raw const self.st().ev(ev).value;
        // SAFETY: typed handles call this with their T, while they keep the slot.
        unsafe { ValueBox::clone_out::<T>(value) }
    }

    #[inline]
    pub(crate) fn state(&self, ev: u32) -> EvState {
        self.st().ev(ev).state
    }

    /// The outcome of a processed (or triggered) event: Ok, or a clone of its error.
    #[inline]
    pub(crate) fn outcome(&self, ev: u32) -> Result<(), Error> {
        if self.st().ev(ev).ok { Ok(()) } else { Err(self.error_of(ev)) }
    }

    /// A clone of a failed event's error, out of line: the success path of
    /// every wait inlines `outcome`.
    #[cold]
    #[inline(never)]
    fn error_of(&self, ev: u32) -> Error {
        unsafe { self.st().ev(ev).value.get::<Error>() }.clone()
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

    /// Settle an operation served at once without an event, if its event
    /// would change nothing anyone can see: inside `run` or `run_until`, with
    /// nothing queued at the current time (its entry would come next) and
    /// no earlier operation settled this way still before the next pop (so
    /// at most one is, and `settle_late` can put it in front). Returns the
    /// queue position to keep in the operation's handle.
    #[inline(always)]
    pub(crate) fn settle_now(&self) -> Option<u64> {
        let st = self.st();
        if !st.settle {
            return None;
        }
        let pos = st.queue.position();
        if pos == st.settled_at || !st.queue.now_empty(st.now_key) {
            return None;
        }
        st.settled_at = pos;
        Some(pos)
    }

    /// Whether an operation settled at queue position `pos` counts as
    /// processed: something was popped since (its entry would have come
    /// first), or the run that settled it ended.
    #[inline]
    pub(crate) fn settled_processed(&self, pos: u64) -> bool {
        self.st().queue.position() != pos
    }

    /// Give an operation settled at `pos` the event it went without: slot
    /// `ev`, just made, with its value stored. Processed if `pos` is passed,
    /// else triggered with its entry in front of the queue, where it would be.
    #[cold]
    pub(crate) fn settle_late(&self, ev: u32, pos: u64) {
        let processed = self.settled_processed(pos);
        let st = self.st();
        let stamp = st.stamp;
        let s = st.ev(ev);
        s.ok = true;
        if processed {
            s.state = EvState::Processed;
            s.stamp = stamp;
        } else {
            s.state = EvState::Triggered;
            s.refs += 1;
            let key = st.now_key;
            st.queue.push_front_now(Entry { key, target: FIRE << KIND_SHIFT | ev, token: 0 });
        }
    }

    /// Make the current process wait for event `ev`. Returns true if the
    /// event was processed in place, so the wait is over.
    ///
    /// In place: if `ev` is triggered, nothing else waits for it, and its
    /// queue entry is the very next one, the run loop would next pop that
    /// entry, mark the event processed and resume this process, with nothing
    /// running in between. Doing that here, and letting the process go on,
    /// is the same sequence of effects without the round trip. Only inside a
    /// run (`batch`): `step` must stop between the two.
    #[inline(always)]
    pub(crate) fn wait_on(&self, ev: u32) -> bool {
        let st = self.st();
        let pid = Self::current(st);
        let p = st.proc(pid);
        p.token = p.token.wrapping_add(1);
        let token = p.token;
        let (state, alone) = {
            let s = st.ev(ev);
            (s.state, s.waiter == NO_WAITER && s.more == NONE)
        };
        match state {
            EvState::Processed => {
                // Already processed: resume through the queue at the current time.
                Self::push_now(st, WAKE, pid, token);
            }
            EvState::Triggered if st.batch && alone && st.queue.take_next_if(FIRE << KIND_SHIFT | ev) => {
                st.stamp += 1;
                let stamp = st.stamp;
                let s = st.ev(ev);
                s.state = EvState::Processed;
                s.stamp = stamp;
                // The queue's reference; the awaited handle keeps the slot.
                s.refs -= 1;
                return true;
            }
            _ => st.add_waiter(ev, waiter(false, pid, token)),
        }
        false
    }

    /// Make the current process wait `delay` time units.
    #[inline(always)]
    pub(crate) fn sleep(&self, delay: f64) {
        if !(delay >= 0.0) {
            bad_delay(delay);
        }
        let st = self.st();
        let pid = Self::current(st);
        let p = st.proc(pid);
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
        let block = self.st().pool.alloc(Layout::new::<F>()).cast::<F>();
        // SAFETY: a block of F's layout, unused.
        unsafe { block.write(future) };
        let task: NonNull<dyn Task> = block;
        let ev = self.alloc_event(EvKind::Process, 2);
        let st = self.st();
        st.next_id += 1;
        let id = st.next_id;
        let pid = match st.free_procs.pop() {
            Some(pid) => pid,
            None => {
                let pid = st.procs.len() as u32;
                assert!(pid < IDX_MASK, "dse: too many live processes");
                st.procs.push(ProcSlot { task: None, token: 0, event: 0, id: 0, started: false });
                pid
            }
        };
        let p = st.proc(pid);
        p.task = Some(task);
        p.token = p.token.wrapping_add(1);
        p.event = ev;
        p.id = id;
        p.started = false;
        let token = p.token;
        st.ev(ev).aux = pid;
        Self::push_now(st, START, pid, token);
        (ev, ProcessId(NonZeroU64::new(id).unwrap()))
    }

    /// A process's future returned: store the result and trigger its event. The
    /// running process's reference becomes the queue's.
    fn finish<T>(&self, ev: u32, r: Result<T, Error>) {
        let st = self.st();
        let s = st.ev(ev);
        if s.refs == 1 && r.is_ok() && !std::mem::needs_drop::<T>() {
            // No handle is left, so no waiter or condition can come: processing
            // the event would change nothing anyone can see. Free it now.
            debug_assert!(s.waiter == NO_WAITER && s.more == NONE);
            s.refs = 0;
            if self.free_event(ev) {
                // SAFETY: the run loop holds another count.
                unsafe { self.unref() };
            }
            return;
        }
        s.ok = r.is_ok();
        match r {
            Ok(v) => s.value.put(v),
            Err(e) => s.value.put(e),
        }
        s.state = EvState::Triggered;
        Self::push_now(st, FIRE, ev, 0);
    }

    pub(crate) fn active_process(&self) -> Option<ProcessId> {
        let st = self.st();
        (st.current != NONE).then(|| ProcessId(NonZeroU64::new(st.procs[st.current as usize].id).unwrap()))
    }

    /// The polled process as (pid, id), for requests that remember their owner.
    pub(crate) fn current_owner(&self) -> (u32, u64) {
        let st = self.st();
        if st.current == NONE { (NONE, 0) } else { (st.current, st.proc(st.current).id) }
    }

    pub(crate) fn is_alive(&self, pid: u32, id: u64) -> bool {
        let p = self.st().proc(pid);
        p.id == id && p.task.is_some()
    }

    /// Interrupt the process of event `ev` (a live process), from a handle.
    pub(crate) fn interrupt_process(&self, ev: u32, intr: Interrupt) {
        let st = self.st();
        let s = st.ev(ev);
        assert!(s.state == EvState::Pending, "dse: cannot interrupt a process that has finished");
        let pid = s.aux;
        assert!(st.current != pid, "dse: a process cannot interrupt itself");
        let id = st.proc(pid).id;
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
        Self::push_now(st, INTERRUPT, pid, slot);
    }

    /// Cancel the current wait of `pid`: its queued wakes and its registration
    /// on the awaited event go stale. A stale registration stays where it is
    /// and is skipped when the event fires (or overwritten, or compacted
    /// away, when waiters are added).
    fn detach(&self, pid: u32) {
        let p = self.st().proc(pid);
        p.token = p.token.wrapping_add(1);
    }

    sysv! {
        #[inline(never)]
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
            let p = st.proc(pid);
            if !p.started {
                // Never ran: it fails with the interrupt without running any code.
                // `detach` bumped the token, so its queued start is stale.
                let ev = p.event;
                let task = p.task.take().unwrap();
                st.free_procs.push(pid);
                let s = st.ev(ev);
                s.value.put(Error::Interrupted(intr));
                s.ok = false;
                s.state = EvState::Triggered;
                Self::push_now(st, FIRE, ev, 0);
                unsafe { free_task(self, task) };
                return;
            }
            st.interrupt = Some(intr);
            self.resume(pid);
            // Delivered while the process waited on something that never looked.
            drop(self.st().interrupt.take());
        }
    }

    // --- conditions -----------------------------------------------------------

    /// Register condition `cond` on child `child` (not yet processed).
    #[inline]
    pub(crate) fn add_cond_waiter(&self, child: u32, cond: u32) {
        let st = self.st();
        let w = waiter(true, cond, st.ev(cond).epoch);
        st.add_waiter(child, w);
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
