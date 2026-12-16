//! Store, FilterStore and PriorityStore: items passed between processes.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::rc::Rc;

use crate::Sim;
use crate::container::live;
use crate::engine::{EvKind, EvState, Inner, SETTLED};
use crate::event::{Waitable, into_future, op_lifecycle, sealed};
use crate::queue;

/// An item of a PriorityStore, lowest (key, seq) first. Items are never compared.
struct PItem<T> {
    key: u64,
    seq: u64,
    item: T,
}

impl<T> PartialEq for PItem<T> {
    fn eq(&self, other: &Self) -> bool {
        (self.key, self.seq) == (other.key, other.seq)
    }
}
impl<T> Eq for PItem<T> {}
impl<T> PartialOrd for PItem<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for PItem<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.key, other.seq).cmp(&(self.key, self.seq))
    }
}

enum Items<T> {
    Fifo(VecDeque<T>),
    Filter(Vec<T>),
    Priority(BinaryHeap<PItem<T>>),
}

struct PutOp<T> {
    ev: u32,
    epoch: u32,
    key: u64,
    item: T,
}

type Filter<T> = Box<dyn Fn(&T) -> bool>;

struct GetOp<T> {
    ev: u32,
    epoch: u32,
    filter: Option<Filter<T>>,
}

struct Core<T> {
    capacity: usize,
    items: Items<T>,
    puts: VecDeque<PutOp<T>>,
    gets: VecDeque<GetOp<T>>,
    dead_puts: usize,
    dead_gets: usize,
    seq: u64,
}

impl<T: 'static> Core<T> {
    fn len(&self) -> usize {
        match &self.items {
            Items::Fifo(v) => v.len(),
            Items::Filter(v) => v.len(),
            Items::Priority(h) => h.len(),
        }
    }

    /// Add an item: the plain store's case inline, the others out of line.
    #[inline(always)]
    fn add(&mut self, item: T, key: u64) {
        self.seq += 1;
        match &mut self.items {
            Items::Fifo(v) => v.push_back(item),
            _ => self.add_other(item, key),
        }
    }

    #[inline(never)]
    fn add_other(&mut self, item: T, key: u64) {
        match &mut self.items {
            Items::Fifo(v) => v.push_back(item),
            Items::Filter(v) => v.push(item),
            Items::Priority(h) => h.push(PItem { key, seq: self.seq, item }),
        }
    }

    /// Take the next item (there is one): the plain store's case inline.
    #[inline(always)]
    fn take(&mut self) -> T {
        match &mut self.items {
            Items::Fifo(v) => v.pop_front().unwrap(),
            _ => self.take_other(),
        }
    }

    #[inline(never)]
    fn take_other(&mut self) -> T {
        match &mut self.items {
            Items::Fifo(v) => v.pop_front().unwrap(),
            Items::Filter(v) => v.remove(0),
            Items::Priority(h) => h.pop().unwrap().item,
        }
    }

    /// Whether `serve` could move anything: an op waits on either side.
    #[inline(always)]
    fn waiting(&self) -> bool {
        !self.puts.is_empty() || !self.gets.is_empty()
    }

    fn first_put_live(&mut self, inner: &Inner) -> bool {
        while let Some(op) = self.puts.front() {
            if live(inner, op.ev, op.epoch) {
                return true;
            }
            self.puts.pop_front();
            self.dead_puts -= 1;
        }
        false
    }

    fn first_get_live(&mut self, inner: &Inner) -> bool {
        while let Some(op) = self.gets.front() {
            if live(inner, op.ev, op.epoch) {
                return true;
            }
            self.gets.pop_front();
            self.dead_gets -= 1;
        }
        false
    }

    /// Serve waiting puts and gets until neither side can move.
    fn serve(&mut self, inner: &Inner) {
        loop {
            while self.len() < self.capacity && self.first_put_live(inner) {
                let op = self.puts.pop_front().unwrap();
                self.add(op.item, op.key);
                inner.trigger(op.ev, true);
            }
            if self.serve_gets(inner) == 0 {
                return;
            }
        }
    }

    /// Hand items to waiting gets. Returns how many were served.
    fn serve_gets(&mut self, inner: &Inner) -> usize {
        let mut served = 0;
        if let Items::Filter(items) = &mut self.items {
            // Each waiting get takes its first matching item; one without a
            // match does not hold back the gets after it.
            let mut i = 0;
            while i < self.gets.len() && !items.is_empty() {
                let op = &self.gets[i];
                if !live(inner, op.ev, op.epoch) {
                    self.gets.remove(i);
                    self.dead_gets -= 1;
                    continue;
                }
                let found = match &op.filter {
                    None => Some(0),
                    Some(f) => items.iter().position(|item| f(item)),
                };
                match found {
                    Some(at) => {
                        let item = items.remove(at);
                        let op = self.gets.remove(i).unwrap();
                        inner.succeed(op.ev, item);
                        served += 1;
                    }
                    None => i += 1,
                }
            }
            return served;
        }
        while self.len() > 0 && self.first_get_live(inner) {
            let op = self.gets.pop_front().unwrap();
            let item = self.take();
            inner.succeed(op.ev, item);
            served += 1;
        }
        served
    }
}

struct Shared<T> {
    inner: Rc<Inner>,
    core: RefCell<Core<T>>,
}

impl<T: 'static> Shared<T> {
    fn new(sim: &Sim, capacity: usize, items: Items<T>) -> Rc<Self> {
        assert!(capacity >= 1, "dse: a store's capacity must be at least 1");
        Rc::new(Shared {
            inner: sim.inner.clone(),
            core: RefCell::new(Core {
                capacity,
                items,
                puts: VecDeque::new(),
                gets: VecDeque::new(),
                dead_puts: 0,
                dead_gets: 0,
                seq: 0,
            }),
        })
    }

    /// Inline where it is called, so the handle is built in place (a handle
    /// returned from a call goes through the stack, at a stall); the queued
    /// case is out of line and returns only the event.
    #[inline(always)]
    fn put(self: &Rc<Self>, item: T, priority: f64) -> Put<T> {
        assert!(!priority.is_nan(), "dse: a priority must not be nan");
        let mut c = self.core.borrow_mut();
        if c.dead_puts >= 32 && c.dead_puts * 2 >= c.puts.len() {
            self.compact_puts(&mut c);
        }
        let key = queue::key(priority);
        // Served at once, exactly as serve() would take it from the queue.
        let at_once = c.puts.is_empty() && c.len() < c.capacity;
        let settled = if at_once { self.inner.settle_now() } else { None };
        let (ev, pos) = match settled {
            Some(pos) => {
                c.add(item, key);
                (SETTLED, pos)
            }
            None if at_once => {
                let ev = self.inner.alloc_event(EvKind::Op, 1);
                c.add(item, key);
                self.inner.trigger(ev, true);
                (ev, 0)
            }
            None => (self.queue_put(&mut c, item, key), 0),
        };
        if c.waiting() {
            c.serve(&self.inner);
        }
        drop(c);
        Put { sh: self.clone(), ev: Cell::new(ev), pos }
    }

    #[inline(never)]
    fn queue_put(&self, c: &mut Core<T>, item: T, key: u64) -> u32 {
        let ev = self.inner.alloc_event(EvKind::Op, 1);
        let epoch = self.inner.st().ev(ev).epoch;
        c.puts.push_back(PutOp { ev, epoch, key, item });
        ev
    }

    #[inline(never)]
    fn compact_puts(&self, c: &mut Core<T>) {
        let inner = &self.inner;
        c.puts.retain(|op| live(inner, op.ev, op.epoch));
        c.dead_puts = 0;
    }

    #[inline(never)]
    fn compact_gets(&self, c: &mut Core<T>) {
        let inner = &self.inner;
        c.gets.retain(|op| live(inner, op.ev, op.epoch));
        c.dead_gets = 0;
    }

    /// Inline, as `put`.
    #[inline(always)]
    fn get(self: &Rc<Self>, filter: Option<Filter<T>>) -> Get<T> {
        let mut c = self.core.borrow_mut();
        if c.dead_gets >= 32 && c.dead_gets * 2 >= c.gets.len() {
            self.compact_gets(&mut c);
        }
        // Served at once, exactly as serve() would: no waiting put can be
        // ahead of it, since puts wait only while the store is full.
        let at_once = filter.is_none() && c.gets.is_empty() && c.len() > 0 && !matches!(c.items, Items::Filter(_));
        let settled = if at_once { self.inner.settle_now() } else { None };
        let (ev, pos, item) = match settled {
            Some(pos) => (SETTLED, pos, Some(c.take())),
            None if at_once => {
                let ev = self.inner.alloc_event(EvKind::Op, 1);
                let item = c.take();
                self.inner.succeed(ev, item);
                (ev, 0, None)
            }
            None => (self.queue_get(&mut c, filter), 0, None),
        };
        if c.waiting() {
            c.serve(&self.inner);
        }
        drop(c);
        Get { sh: self.clone(), ev: Cell::new(ev), pos, item: Cell::new(item) }
    }

    #[inline(never)]
    fn queue_get(&self, c: &mut Core<T>, filter: Option<Filter<T>>) -> u32 {
        let ev = self.inner.alloc_event(EvKind::Op, 1);
        let epoch = self.inner.st().ev(ev).epoch;
        c.gets.push_back(GetOp { ev, epoch, filter });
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
        if get { c.dead_gets += 1 } else { c.dead_puts += 1 }
        c.serve(&self.inner);
        drop(c);
        self.inner.release(ev);
    }

    fn items(&self) -> Vec<T>
    where
        T: Clone,
    {
        match &self.core.borrow().items {
            Items::Fifo(v) => v.iter().cloned().collect(),
            Items::Filter(v) => v.clone(),
            Items::Priority(h) => {
                let mut all: Vec<&PItem<T>> = h.iter().collect();
                all.sort_by(|a, b| b.cmp(a));
                all.into_iter().map(|p| p.item.clone()).collect()
            }
        }
    }
}

macro_rules! store_common {
    () => {
        /// The number of items held.
        pub fn len(&self) -> usize {
            self.0.core.borrow().len()
        }

        pub fn is_empty(&self) -> bool {
            self.len() == 0
        }

        /// The capacity; `usize::MAX` when unbounded.
        pub fn capacity(&self) -> usize {
            self.0.core.borrow().capacity
        }

        /// A copy of the items, in the order gets would take them.
        pub fn items(&self) -> Vec<T>
        where
            T: Clone,
        {
            self.0.items()
        }
    };
}

/// Up to `capacity` items. `put(item)` waits for room; `get()` waits for an
/// item and takes the oldest. Waiting puts and gets are each served in call order.
pub struct Store<T>(Rc<Shared<T>>);

impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Store(self.0.clone())
    }
}

impl<T: 'static> Store<T> {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        Store(Shared::new(sim, capacity, Items::Fifo(VecDeque::new())))
    }

    pub fn unbounded(sim: &Sim) -> Self {
        Store::new(sim, usize::MAX)
    }

    /// A put that triggers once `item` is in the store.
    #[inline(always)]
    pub fn put(&self, item: T) -> Put<T> {
        self.0.put(item, 0.0)
    }

    /// A get that triggers with the item it took.
    #[inline(always)]
    pub fn get(&self) -> Get<T> {
        self.0.get(None)
    }

    store_common!();
}

/// A store whose gets may take only items that pass a filter. Waiting gets are
/// tried in call order, and a get with no matching item does not hold back the
/// gets after it.
pub struct FilterStore<T>(Rc<Shared<T>>);

impl<T> Clone for FilterStore<T> {
    fn clone(&self) -> Self {
        FilterStore(self.0.clone())
    }
}

impl<T: 'static> FilterStore<T> {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        FilterStore(Shared::new(sim, capacity, Items::Filter(Vec::new())))
    }

    pub fn unbounded(sim: &Sim) -> Self {
        FilterStore::new(sim, usize::MAX)
    }

    #[inline(always)]
    pub fn put(&self, item: T) -> Put<T> {
        self.0.put(item, 0.0)
    }

    /// A get that takes the first item.
    #[inline(always)]
    pub fn get(&self) -> Get<T> {
        self.0.get(None)
    }

    /// A get that takes the first item for which `filter` returns true. The
    /// filter must not use this store.
    pub fn get_filtered(&self, filter: impl Fn(&T) -> bool + 'static) -> Get<T> {
        self.0.get(Some(Box::new(filter)))
    }

    store_common!();
}

/// A store whose gets take the item with the lowest priority value, and the
/// earliest put among equal priorities. Items are never compared, so they need
/// not implement `Ord`. Waiting puts are served in call order.
pub struct PriorityStore<T>(Rc<Shared<T>>);

impl<T> Clone for PriorityStore<T> {
    fn clone(&self) -> Self {
        PriorityStore(self.0.clone())
    }
}

impl<T: 'static> PriorityStore<T> {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        PriorityStore(Shared::new(sim, capacity, Items::Priority(BinaryHeap::new())))
    }

    pub fn unbounded(sim: &Sim) -> Self {
        PriorityStore::new(sim, usize::MAX)
    }

    /// # Panics
    /// If `priority` is nan.
    #[inline(always)]
    pub fn put(&self, item: T, priority: f64) -> Put<T> {
        self.0.put(item, priority)
    }

    #[inline(always)]
    pub fn get(&self) -> Get<T> {
        self.0.get(None)
    }

    store_common!();
}

/// A put into a store. Dropping it while it waits withdraws it (its item is
/// dropped), as does `cancel`.
#[must_use = "dropping a waiting put withdraws it"]
pub struct Put<T: 'static> {
    sh: Rc<Shared<T>>,
    /// Its event, or `SETTLED` (served at once with no event, at queue
    /// position `pos`) until something needs an event and makes one.
    ev: Cell<u32>,
    pos: u64,
}

/// A get from a store. It succeeds with the item it took; the first read of
/// its value (awaiting it, or a condition over it) moves the item out.
/// Dropping it while it waits withdraws it, as does `cancel`.
#[must_use = "dropping a waiting get withdraws it"]
pub struct Get<T: 'static> {
    sh: Rc<Shared<T>>,
    /// As `Put::ev`; a settled get keeps its item in `item` until read.
    ev: Cell<u32>,
    pos: u64,
    item: Cell<Option<T>>,
}

impl<T: 'static> Put<T> {
    /// Withdraw the put if it still waits. Does nothing once it was served.
    pub fn cancel(self) {}

    op_lifecycle!(sh.inner);

    /// The event of a put that settled at once, made when first needed.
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

impl<T: 'static> Get<T> {
    /// Withdraw the get if it still waits. Does nothing once it was served.
    pub fn cancel(self) {}

    op_lifecycle!(sh.inner);

    /// The event of a get that settled at once, made when first needed,
    /// with the item if it was not read yet.
    #[cold]
    #[inline(never)]
    fn late_slot(&self) -> u32 {
        let inner = &self.sh.inner;
        let ev = inner.alloc_event(EvKind::Op, 1);
        if let Some(item) = self.item.take() {
            inner.st().ev(ev).value.put(item);
        }
        inner.settle_late(ev, self.pos);
        self.ev.set(ev);
        ev
    }
}

impl<T: 'static> Drop for Put<T> {
    fn drop(&mut self) {
        let ev = self.ev.get();
        if ev != SETTLED {
            self.sh.drop_op(ev, false);
        }
    }
}

impl<T: 'static> Drop for Get<T> {
    fn drop(&mut self) {
        let ev = self.ev.get();
        if ev != SETTLED {
            self.sh.drop_op(ev, true);
        }
    }
}

// Nothing pins a get's item: awaiting moves it out by value.
impl<T: 'static> Unpin for Get<T> {}

impl<T: 'static> sealed::Sealed for Put<T> {}
impl<T: 'static> sealed::Sealed for Get<T> {}

impl<T: 'static> Waitable for Put<T> {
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
    #[inline]
    fn output(&self) {}
    #[inline(always)]
    fn settled(&self) -> bool {
        self.ev.get() == SETTLED
    }
}

impl<T: 'static> Waitable for Get<T> {
    type Output = T;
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
    fn output(&self) -> T {
        if self.ev.get() == SETTLED {
            return self.item.take().expect("dse: the item of this get was already taken");
        }
        let v = &mut self.sh.inner.st().ev(self.ev.get()).value;
        assert!(v.is_set(), "dse: the item of this get was already taken");
        unsafe { v.take::<T>() }
    }
}

into_future!(impl[T: 'static] Put<T>);
into_future!(impl[T: 'static] Get<T>);
