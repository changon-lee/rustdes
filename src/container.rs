//! Container: an amount between 0 and a capacity, put and taken by processes.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use crate::Sim;
use crate::engine::{EvKind, EvState, Inner, SETTLED};
use crate::event::{Waitable, into_future, op_lifecycle, sealed};

struct Op {
    ev: u32,
    epoch: u32,
    amount: f64,
}

/// A waitlist of puts or gets, served first come, first served. A withdrawn
/// op stays as a dead entry until it reaches the front or a compaction.
#[derive(Default)]
struct Waitlist {
    ops: VecDeque<Op>,
    dead: usize,
}

impl Waitlist {
    fn push(&mut self, op: Op, inner: &Inner) {
        if self.dead >= 32 && self.dead * 2 >= self.ops.len() {
            self.ops.retain(|op| live(inner, op.ev, op.epoch));
            self.dead = 0;
        }
        self.ops.push_back(op);
    }

    /// The amount of the first live op, dropping dead entries before it.
    fn first(&mut self, inner: &Inner) -> Option<f64> {
        loop {
            let op = self.ops.front()?;
            if live(inner, op.ev, op.epoch) {
                return Some(op.amount);
            }
            self.ops.pop_front();
            self.dead -= 1;
        }
    }

    fn pop(&mut self) -> u32 {
        self.ops.pop_front().unwrap().ev
    }
}

/// Whether event slot `ev` still belongs to the op that queued it and waits.
pub(crate) fn live(inner: &Inner, ev: u32, epoch: u32) -> bool {
    let s = inner.st().ev(ev);
    s.epoch == epoch && s.state == EvState::Pending
}

struct Core {
    level: f64,
    capacity: f64,
    puts: Waitlist,
    gets: Waitlist,
}

impl Core {
    /// Whether `serve` could move anything: an op waits on either side.
    #[inline(always)]
    fn waiting(&self) -> bool {
        !self.puts.ops.is_empty() || !self.gets.ops.is_empty()
    }

    /// Serve waiting puts and gets until neither side can move.
    fn serve(&mut self, inner: &Inner) {
        let mut took = true;
        while took {
            while let Some(amount) = self.puts.first(inner) {
                if self.level + amount > self.capacity {
                    break;
                }
                self.level += amount;
                inner.trigger(self.puts.pop(), true);
            }
            took = false;
            while let Some(amount) = self.gets.first(inner) {
                if amount > self.level {
                    break;
                }
                self.level -= amount;
                inner.trigger(self.gets.pop(), true);
                took = true;
            }
        }
    }
}

struct Shared {
    inner: Rc<Inner>,
    core: RefCell<Core>,
}

impl Shared {
    /// Make a put or get: its event, or `SETTLED` and the queue position.
    /// Inline where it is called, so the handle is built in place (a pair
    /// returned from a call goes through the stack, at a stall); the queued
    /// case is out of line and returns only the event.
    #[inline(always)]
    fn op(&self, amount: f64, get: bool) -> (u32, u64) {
        let mut c = self.core.borrow_mut();
        let c = &mut *c;
        assert!(amount > 0.0, "dse: an amount must be > 0, got {amount}");
        assert!(amount <= c.capacity, "dse: amount {amount} exceeds the capacity {}", c.capacity);
        let (side, fits) = if get {
            (&mut c.gets, amount <= c.level)
        } else {
            (&mut c.puts, c.level + amount <= c.capacity)
        };
        // Served at once, exactly as serve() would take it from the queue.
        let at_once = side.ops.is_empty() && fits;
        let settled = if at_once { self.inner.settle_now() } else { None };
        let r = match settled {
            Some(pos) => {
                c.level += if get { -amount } else { amount };
                (SETTLED, pos)
            }
            None if at_once => {
                let ev = self.inner.alloc_event(EvKind::Op, 1);
                c.level += if get { -amount } else { amount };
                self.inner.trigger(ev, true);
                (ev, 0)
            }
            None => (self.queue_op(side, amount), 0),
        };
        if c.waiting() {
            c.serve(&self.inner);
        }
        r
    }

    #[inline(never)]
    fn queue_op(&self, side: &mut Waitlist, amount: f64) -> u32 {
        let ev = self.inner.alloc_event(EvKind::Op, 1);
        let epoch = self.inner.st().ev(ev).epoch;
        side.push(Op { ev, epoch, amount }, &self.inner);
        ev
    }

    /// Withdraw op `ev` if it still waits, then release the handle's reference.
    #[inline(always)]
    fn drop_op(&self, ev: u32, get: bool) {
        if self.inner.state(ev) == EvState::Pending {
            return self.withdraw(ev, get);
        }
        // An operation's slot holds no engine count to give back.
        self.inner.release_handle(ev);
    }

    #[inline(never)]
    fn withdraw(&self, ev: u32, get: bool) {
        self.inner.st().ev(ev).state = EvState::Cancelled;
        let mut c = self.core.borrow_mut();
        if get { c.gets.dead += 1 } else { c.puts.dead += 1 }
        c.serve(&self.inner);
        drop(c);
        self.inner.release(ev);
    }
}

/// An amount, `level`, between 0 and `capacity`. `put(amount)` waits until the
/// amount fits; `get(amount)` waits until the level holds it. Each side is
/// served in call order: a waiting put holds back the puts after it, even ones
/// that would fit, and gets work the same way.
#[derive(Clone)]
pub struct Container(Rc<Shared>);

impl Container {
    /// # Panics
    /// Unless `capacity > 0` and `0 <= init <= capacity`.
    pub fn new(sim: &Sim, capacity: f64, init: f64) -> Self {
        assert!(capacity > 0.0, "dse: a container's capacity must be > 0, got {capacity}");
        assert!((0.0..=capacity).contains(&init), "dse: init must be between 0 and the capacity, got {init}");
        Container(Rc::new(Shared {
            inner: sim.inner.clone(),
            core: RefCell::new(Core { level: init, capacity, puts: Waitlist::default(), gets: Waitlist::default() }),
        }))
    }

    /// A put that triggers once `amount` was added. Served at once if it fits
    /// and no put waits before it.
    ///
    /// # Panics
    /// Unless `0 < amount <= capacity`.
    #[inline(always)]
    pub fn put(&self, amount: f64) -> Put {
        let (ev, pos) = self.0.op(amount, false);
        Put { sh: self.0.clone(), ev: Cell::new(ev), pos }
    }

    /// A get that triggers with `amount` once it was taken.
    ///
    /// # Panics
    /// Unless `0 < amount <= capacity`.
    #[inline(always)]
    pub fn get(&self, amount: f64) -> Get {
        let (ev, pos) = self.0.op(amount, true);
        Get { sh: self.0.clone(), ev: Cell::new(ev), pos, amount }
    }

    pub fn level(&self) -> f64 {
        self.0.core.borrow().level
    }

    pub fn capacity(&self) -> f64 {
        self.0.core.borrow().capacity
    }
}

/// A put into a container. Dropping it while it waits withdraws it, as does `cancel`.
#[must_use = "dropping a waiting put withdraws it"]
pub struct Put {
    sh: Rc<Shared>,
    /// Its event, or `SETTLED` (served at once with no event, at queue
    /// position `pos`) until something needs an event and makes one.
    ev: Cell<u32>,
    pos: u64,
}

/// A get from a container. Dropping it while it waits withdraws it, as does `cancel`.
#[must_use = "dropping a waiting get withdraws it"]
pub struct Get {
    sh: Rc<Shared>,
    /// As `Put::ev`.
    ev: Cell<u32>,
    pos: u64,
    amount: f64,
}

impl Put {
    /// Withdraw the put if it still waits. Does nothing once it was served.
    pub fn cancel(self) {}

    op_lifecycle!(sh.inner);

    /// The event of an operation that settled at once, made when first needed.
    #[cold]
    #[inline(never)]
    fn late_slot(&self) -> u32 {
        let inner = &self.sh.inner;
        let ev = inner.alloc_event(EvKind::Op, 1);
        inner.settle_late(ev, self.pos);
        self.ev.set(ev);
        ev
    }
}

impl Get {
    /// Withdraw the get if it still waits. Does nothing once it was served.
    pub fn cancel(self) {}

    op_lifecycle!(sh.inner);

    /// The event of an operation that settled at once, made when first needed.
    #[cold]
    #[inline(never)]
    fn late_slot(&self) -> u32 {
        let inner = &self.sh.inner;
        let ev = inner.alloc_event(EvKind::Op, 1);
        inner.settle_late(ev, self.pos);
        self.ev.set(ev);
        ev
    }
}

impl Drop for Put {
    #[inline]
    fn drop(&mut self) {
        let ev = self.ev.get();
        if ev != SETTLED {
            self.sh.drop_op(ev, false);
        }
    }
}

impl Drop for Get {
    #[inline]
    fn drop(&mut self) {
        let ev = self.ev.get();
        if ev != SETTLED {
            self.sh.drop_op(ev, true);
        }
    }
}

impl sealed::Sealed for Put {}
impl sealed::Sealed for Get {}

impl Waitable for Put {
    type Output = ();
    #[inline]
    fn engine(&self) -> &Inner {
        &self.sh.inner
    }
    #[inline]
    fn slot(&self) -> u32 {
        let ev = self.ev.get();
        if ev != SETTLED { ev } else { self.late_slot() }
    }
    #[inline(always)]
    fn settled(&self) -> bool {
        self.ev.get() == SETTLED
    }
    #[inline]
    fn output(&self) {}
}

impl Waitable for Get {
    type Output = f64;
    #[inline]
    fn engine(&self) -> &Inner {
        &self.sh.inner
    }
    #[inline]
    fn slot(&self) -> u32 {
        let ev = self.ev.get();
        if ev != SETTLED { ev } else { self.late_slot() }
    }
    #[inline(always)]
    fn settled(&self) -> bool {
        self.ev.get() == SETTLED
    }
    #[inline]
    fn output(&self) -> f64 {
        self.amount
    }
}

into_future!(impl[] Put);
into_future!(impl[] Get);
