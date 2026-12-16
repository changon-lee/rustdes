//! Resource, PriorityResource and PreemptiveResource: slots that processes
//! request, hold and release.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::future::{Future, IntoFuture};
use std::num::NonZeroU64;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::task::{Context, Poll};

use crate::Sim;
use crate::engine::{EvKind, Inner, NONE};
use crate::error::{Error, Interrupt, Preempted, ProcessId, ResourceId};
use crate::event::{Wait, Waitable, lifecycle, sealed};
use crate::queue;

pub(crate) fn next_resource_id() -> ResourceId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ResourceId(NonZeroU64::new(NEXT.fetch_add(1, AtomicOrdering::Relaxed)).unwrap())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OpState {
    Waiting,
    Granted,
    Released,
    Preempted,
    Cancelled,
}

struct Rec {
    epoch: u32,
    state: OpState,
    ev: u32,
    key: f64,
    seq: u64,
    owner_pid: u32,
    owner_id: u64,
    usage_since: f64,
    grant_seq: u64,
    user_idx: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fifo,
    Priority,
}

/// A waiting request in a priority waitlist, lowest (key, seq) first.
struct HeapItem {
    key: u64,
    seq: u64,
    rec: u32,
    epoch: u32,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        (self.key, self.seq) == (other.key, other.seq)
    }
}
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.key, other.seq).cmp(&(self.key, self.seq))
    }
}

struct Core {
    capacity: usize,
    kind: Kind,
    recs: Vec<Rec>,
    free: Vec<u32>,
    /// Granted requests, in no order; `Rec::user_idx` is each one's index.
    users: Vec<u32>,
    fifo: VecDeque<(u32, u32)>,
    heap: BinaryHeap<HeapItem>,
    /// Waitlist entries whose request stopped waiting in place.
    dead: usize,
    requests: u64,
    grants: u64,
}

pub(crate) struct Shared {
    inner: Rc<Inner>,
    id: ResourceId,
    core: RefCell<Core>,
}

impl Core {
    fn alloc(&mut self, mut r: Rec) -> u32 {
        match self.free.pop() {
            Some(i) => {
                r.epoch = self.recs[i as usize].epoch;
                self.recs[i as usize] = r;
                i
            }
            None => {
                self.recs.push(r);
                self.recs.len() as u32 - 1
            }
        }
    }

    fn free_rec(&mut self, i: u32) {
        let r = &mut self.recs[i as usize];
        r.epoch = r.epoch.wrapping_add(1);
        self.free.push(i);
    }

    fn waitlist_len(&self) -> usize {
        match self.kind {
            Kind::Fifo => self.fifo.len(),
            Kind::Priority => self.heap.len(),
        }
    }

    fn enqueue(&mut self, rec: u32) {
        if self.dead >= 32 && self.dead * 2 >= self.waitlist_len() {
            let recs = &self.recs;
            let live = |rec: u32, epoch: u32| recs[rec as usize].epoch == epoch && recs[rec as usize].state == OpState::Waiting;
            self.fifo.retain(|&(r, g)| live(r, g));
            self.heap.retain(|h| live(h.rec, h.epoch));
            self.dead = 0;
        }
        let r = &self.recs[rec as usize];
        match self.kind {
            Kind::Fifo => self.fifo.push_back((rec, r.epoch)),
            Kind::Priority => self.heap.push(HeapItem { key: queue::key(r.key), seq: r.seq, rec, epoch: r.epoch }),
        }
    }

    /// The first live waiting request, dropping dead entries before it.
    fn first_waiting(&mut self) -> Option<u32> {
        loop {
            let (rec, epoch) = match self.kind {
                Kind::Fifo => *self.fifo.front()?,
                Kind::Priority => self.heap.peek().map(|h| (h.rec, h.epoch))?,
            };
            let r = &self.recs[rec as usize];
            if r.epoch == epoch && r.state == OpState::Waiting {
                return Some(rec);
            }
            self.pop_first();
            self.dead -= 1;
        }
    }

    fn pop_first(&mut self) {
        match self.kind {
            Kind::Fifo => drop(self.fifo.pop_front()),
            Kind::Priority => drop(self.heap.pop()),
        }
    }

    fn grant(&mut self, rec: u32, inner: &Inner) {
        self.grants += 1;
        let r = &mut self.recs[rec as usize];
        r.state = OpState::Granted;
        r.grant_seq = self.grants;
        r.usage_since = inner.st().now;
        r.user_idx = self.users.len() as u32;
        self.users.push(rec);
        inner.trigger(r.ev, true);
    }

    fn remove_user(&mut self, rec: u32) {
        let i = self.recs[rec as usize].user_idx as usize;
        self.users.swap_remove(i);
        if let Some(&moved) = self.users.get(i) {
            self.recs[moved as usize].user_idx = i as u32;
        }
    }

    /// Grant free slots to waiting requests.
    fn grant_waiting(&mut self, inner: &Inner) {
        while self.users.len() < self.capacity {
            let Some(rec) = self.first_waiting() else { break };
            self.pop_first();
            self.grant(rec, inner);
        }
    }

    /// Take the worst user's slot for `req` if `req` has a strictly lower priority value.
    fn preempt(&mut self, req: u32, inner: &Inner, resource: ResourceId) {
        let mut worst = self.users[0];
        for &u in &self.users[1..] {
            let (a, b) = (&self.recs[u as usize], &self.recs[worst as usize]);
            if a.key > b.key || (a.key == b.key && a.grant_seq > b.grant_seq) {
                worst = u;
            }
        }
        if self.recs[req as usize].key >= self.recs[worst as usize].key {
            return;
        }
        self.remove_user(worst);
        self.recs[worst as usize].state = OpState::Preempted;
        let w = &self.recs[worst as usize];
        if w.owner_pid != NONE && inner.is_alive(w.owner_pid, w.owner_id) {
            let r = &self.recs[req as usize];
            let by = (r.owner_pid != NONE).then(|| ProcessId(NonZeroU64::new(r.owner_id).unwrap()));
            let cause = Preempted { by, usage_since: w.usage_since, resource };
            inner.interrupt(w.owner_pid, w.owner_id, Interrupt::preemption(cause));
        }
    }
}

impl Shared {
    fn new(sim: &Sim, capacity: usize, kind: Kind) -> Rc<Self> {
        assert!(capacity >= 1, "dse: a resource's capacity must be at least 1");
        Rc::new(Shared {
            inner: sim.inner.clone(),
            id: next_resource_id(),
            core: RefCell::new(Core {
                capacity,
                kind,
                recs: Vec::new(),
                free: Vec::new(),
                users: Vec::new(),
                fifo: VecDeque::new(),
                heap: BinaryHeap::new(),
                dead: 0,
                requests: 0,
                grants: 0,
            }),
        })
    }

    /// A new request's handle. Built here, inline in the caller, from the
    /// (rec, ev) pair `add_request` returns in a register: a 16-byte struct
    /// returned from an out-of-line call goes through the stack on Windows
    /// x64, filled field by field and read back whole (a forwarding stall).
    #[inline(always)]
    fn request(self: &Rc<Self>, key: f64, preempt: bool) -> Request {
        let (rec, ev) = self.add_request(key, preempt);
        Request { sh: self.clone(), rec, ev }
    }

    fn add_request(&self, key: f64, preempt: bool) -> (u32, u32) {
        assert!(!key.is_nan(), "dse: a priority must not be nan");
        let ev = self.inner.alloc_event(EvKind::Plain, 1);
        let (owner_pid, owner_id) = self.inner.current_owner();
        let mut c = self.core.borrow_mut();
        c.requests += 1;
        let seq = c.requests;
        let rec = c.alloc(Rec {
            epoch: 0,
            state: OpState::Waiting,
            ev,
            key,
            seq,
            owner_pid,
            owner_id,
            usage_since: 0.0,
            grant_seq: 0,
            user_idx: 0,
        });
        if preempt && c.users.len() >= c.capacity {
            c.preempt(rec, &self.inner, self.id);
        }
        if c.users.len() < c.capacity {
            c.grant(rec, &self.inner);
        } else {
            c.enqueue(rec);
        }
        drop(c);
        (rec, ev)
    }

    fn count(&self) -> usize {
        self.core.borrow().users.len()
    }

    fn queue_len(&self) -> usize {
        let c = self.core.borrow();
        c.waitlist_len() - c.dead
    }
}

/// A claim on one slot of a resource. It is an event that triggers when the
/// slot is granted; awaiting `&req` waits for that. `req.await` (by value)
/// waits too, and gives the request back as the guard of the slot.
///
/// Dropping a request releases its slot, or withdraws it while it waits, or
/// does nothing once it was preempted. `release()` does the same, explicitly.
#[must_use = "dropping a request releases it at once"]
pub struct Request {
    sh: Rc<Shared>,
    rec: u32,
    ev: u32,
}

impl Request {
    /// Give the slot back (or stop waiting for it).
    pub fn release(self) {}

    /// Whether it holds its slot now: granted, not released or preempted.
    pub fn is_granted(&self) -> bool {
        self.sh.core.borrow().recs[self.rec as usize].state == OpState::Granted
    }

    /// Whether a better request took its slot.
    pub fn is_preempted(&self) -> bool {
        self.sh.core.borrow().recs[self.rec as usize].state == OpState::Preempted
    }

    lifecycle!(sh.inner; ev);
}

impl Drop for Request {
    fn drop(&mut self) {
        let mut c = self.sh.core.borrow_mut();
        let r = &mut c.recs[self.rec as usize];
        match r.state {
            OpState::Waiting => {
                r.state = OpState::Cancelled;
                c.dead += 1;
            }
            OpState::Granted => {
                r.state = OpState::Released;
                c.remove_user(self.rec);
                c.grant_waiting(&self.sh.inner);
            }
            OpState::Released | OpState::Preempted | OpState::Cancelled => {}
        }
        c.free_rec(self.rec);
        drop(c);
        self.sh.inner.release(self.ev);
    }
}

impl sealed::Sealed for Request {}

impl Waitable for Request {
    type Output = ();
    #[inline]
    fn engine(&self) -> &Rc<Inner> {
        &self.sh.inner
    }
    #[inline]
    fn slot(&self) -> u32 {
        self.ev
    }
    #[inline]
    fn output(&self) {}
}

impl<'a> IntoFuture for &'a Request {
    type Output = Result<(), Error>;
    type IntoFuture = Wait<&'a Request>;
    fn into_future(self) -> Self::IntoFuture {
        Wait::new(self)
    }
}

impl IntoFuture for Request {
    type Output = Result<Request, Error>;
    type IntoFuture = Acquire;
    fn into_future(self) -> Acquire {
        Acquire { req: Some(self), registered: false }
    }
}

/// The future of `req.await`: the request back once granted. If the process
/// is interrupted first, the request is withdrawn.
#[must_use = "futures do nothing unless awaited"]
pub struct Acquire {
    req: Option<Request>,
    registered: bool,
}

impl Future for Acquire {
    type Output = Result<Request, Error>;

    #[inline(always)]
    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let req = this.req.as_ref().expect("Acquire polled after completion");
        let inner = &req.sh.inner;
        if !this.registered {
            this.registered = true;
            if !inner.wait_on(req.ev) {
                return Poll::Pending;
            }
        } else if let Some(i) = inner.take_interrupt() {
            return Poll::Ready(Err(Error::Interrupted(i)));
        }
        Poll::Ready(Ok(this.req.take().unwrap()))
    }
}

macro_rules! resource_common {
    () => {
        /// The number of slots.
        pub fn capacity(&self) -> usize {
            self.0.core.borrow().capacity
        }

        /// The number of granted requests.
        pub fn count(&self) -> usize {
            self.0.count()
        }

        /// The number of requests waiting for a slot.
        pub fn queue_len(&self) -> usize {
            self.0.queue_len()
        }

        pub fn id(&self) -> ResourceId {
            self.0.id
        }
    };
}

/// `capacity` slots, granted in request order.
#[derive(Clone)]
pub struct Resource(Rc<Shared>);

impl Resource {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        Resource(Shared::new(sim, capacity, Kind::Fifo))
    }

    /// A request for one slot. It is granted at once if a slot is free.
    #[inline]
    pub fn request(&self) -> Request {
        self.0.request(0.0, false)
    }

    resource_common!();
}

/// A resource that grants waiting requests lowest priority value first, and in
/// request order among equal priorities.
#[derive(Clone)]
pub struct PriorityResource(Rc<Shared>);

impl PriorityResource {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        PriorityResource(Shared::new(sim, capacity, Kind::Priority))
    }

    /// # Panics
    /// If `priority` is nan.
    #[inline]
    pub fn request(&self, priority: f64) -> Request {
        self.0.request(priority, false)
    }

    resource_common!();
}

/// A priority resource where a request with `preempt` that finds no free slot
/// takes the slot of the worst user, if its own priority value is strictly
/// lower. The worst user has the highest priority value and, among those, was
/// granted last. The process that made the preempted request (if any, and if
/// alive) is interrupted with a [`Preempted`] cause.
#[derive(Clone)]
pub struct PreemptiveResource(Rc<Shared>);

impl PreemptiveResource {
    /// # Panics
    /// If `capacity` is 0.
    pub fn new(sim: &Sim, capacity: usize) -> Self {
        PreemptiveResource(Shared::new(sim, capacity, Kind::Priority))
    }

    /// # Panics
    /// If `priority` is nan.
    #[inline]
    pub fn request(&self, priority: f64, preempt: bool) -> Request {
        self.0.request(priority, preempt)
    }

    resource_common!();
}
