//! The event queue: entries ordered by time, and by push order among equal times.
//!
//! Interchangeable implementations, chosen at compile time for the queue
//! bakeoff: a radix heap with a sorted run for few entries (default), a plain
//! radix heap, a binary heap and a 4-ary heap. Every one pops in (time, push
//! order) order and never reorders entries of equal time.

#![allow(dead_code)] // the bakeoff variants that the features did not select

use std::collections::VecDeque;

/// A queue entry. `key` is the entry's time mapped to an order-preserving u64.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub key: u64,
    pub target: u32,
    pub token: u32,
}

/// `v.push(e)`, writing the fields one by one. A plain push builds the entry
/// on the stack and copies it with one 16-byte load, which the CPU cannot
/// forward from the three smaller stores that built it: a stall per push.
#[inline(always)]
fn put(v: &mut Vec<Entry>, e: Entry) {
    let n = v.len();
    if n == v.capacity() {
        grow(v);
    }
    // SAFETY: n < capacity.
    unsafe {
        let p = v.as_mut_ptr().add(n);
        (&raw mut (*p).key).write(e.key);
        (&raw mut (*p).target).write(e.target);
        (&raw mut (*p).token).write(e.token);
        v.set_len(n + 1);
    }
}

#[cold]
#[inline(never)]
fn grow<T>(v: &mut Vec<T>) {
    v.reserve(1);
}

/// An entry at the current key, in `Adaptive`'s bucket 0: the key is the
/// queue's `last`, so it is not stored. Half the bytes of an `Entry`, one
/// store less per push and one load less per pop.
#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct Now {
    target: u32,
    token: u32,
}

/// A `Now` as one u64, to store with one write: `target` at the lower
/// address, as `Now` lays it out, on either byte order.
#[inline(always)]
fn now_word(target: u32, token: u32) -> u64 {
    if cfg!(target_endian = "little") {
        (token as u64) << 32 | target as u64
    } else {
        (target as u64) << 32 | token as u64
    }
}

/// Append the leading entries of `es` with key `key` to bucket 0, without
/// their keys, in one pass with no capacity check per entry. Returns the rest.
#[inline(always)]
fn take_now_run<'a>(v: &mut Vec<Now>, es: &'a [Entry], key: u64) -> &'a [Entry] {
    v.reserve(es.len());
    let n = v.len();
    let mut k = 0;
    // SAFETY: capacity >= n + es.len(), and the loop writes slots n.. once each.
    unsafe {
        let p = v.as_mut_ptr().add(n) as *mut u64;
        while k < es.len() && es.get_unchecked(k).key == key {
            let e = es.get_unchecked(k);
            p.add(k).write(now_word(e.target, e.token));
            k += 1;
        }
        v.set_len(n + k);
    }
    &es[k..]
}

/// `put` for bucket 0.
#[inline(always)]
fn put_now(v: &mut Vec<Now>, target: u32, token: u32) {
    let n = v.len();
    if n == v.capacity() {
        grow(v);
    }
    // SAFETY: n < capacity.
    unsafe {
        let p = v.as_mut_ptr().add(n) as *mut u64;
        p.write(now_word(target, token));
        v.set_len(n + 1);
    }
}

/// Map a time (never nan) to a u64 that sorts like the time. -0.0 maps like 0.0.
#[inline(always)]
pub(crate) fn key(t: f64) -> u64 {
    let b = (t + 0.0).to_bits();
    if b >> 63 == 0 { b | 1 << 63 } else { !b }
}

/// Inverse of `key`.
#[inline(always)]
pub(crate) fn time(k: u64) -> f64 {
    f64::from_bits(if k >> 63 == 1 { k & !(1 << 63) } else { !k })
}

#[cfg(not(any(feature = "queue-radix", feature = "queue-binary", feature = "queue-quad")))]
pub(crate) type Queue = Adaptive;
#[cfg(all(feature = "queue-radix", not(any(feature = "queue-binary", feature = "queue-quad"))))]
pub(crate) type Queue = Radix;
#[cfg(feature = "queue-binary")]
pub(crate) type Queue = DHeap<2>;
#[cfg(all(feature = "queue-quad", not(feature = "queue-binary")))]
pub(crate) type Queue = DHeap<4>;

/// A monotone radix heap with FIFO buckets.
///
/// `last` is the key of the latest pop. Bucket 0 holds entries whose key equals
/// `last`; bucket i+1 (here `buckets[i]`) holds keys whose highest bit that
/// differs from `last` is bit i. Pushes append, and a refill moves the first
/// non-empty bucket into the (empty) lower buckets in its own order, so every
/// bucket stays in push order and bucket 0 pops FIFO without storing a sequence
/// number. Keys never go below `last`: the engine only pops at the current time
/// and only pushes at or after it.
///
/// Bucket 0 is a Vec read from `head`, and each bucket keeps its smallest key,
/// so a refill moves every entry once without scanning for the minimum first.
pub(crate) struct Radix {
    last: u64,
    b0: Vec<Entry>,
    head: usize,
    buckets: [Vec<Entry>; 64],
    mins: [u64; 64],
    mask: u64,
    len: usize,
}

impl Radix {
    pub fn new(now_key: u64) -> Self {
        Radix {
            last: now_key,
            b0: Vec::new(),
            head: 0,
            buckets: std::array::from_fn(|_| Vec::new()),
            mins: [u64::MAX; 64],
            mask: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    fn file(&mut self, e: Entry) {
        let x = e.key ^ self.last;
        if x == 0 {
            self.b0.push(e);
        } else {
            let i = (63 - x.leading_zeros()) as usize & 63;
            self.buckets[i].push(e);
            self.mins[i] = self.mins[i].min(e.key);
            self.mask |= 1 << i;
        }
    }

    #[inline(always)]
    pub fn push(&mut self, e: Entry) {
        debug_assert!(e.key >= self.last);
        self.len += 1;
        self.file(e);
    }

    #[inline(always)]
    pub fn push_now(&mut self, e: Entry) {
        self.push(e);
    }

    /// Pop the first entry if its key is below `limit`.
    #[inline(always)]
    pub fn pop_before(&mut self, limit: u64) -> Option<Entry> {
        if self.head == self.b0.len() {
            if !self.refill(limit) {
                return None;
            }
        } else if self.last >= limit {
            return None;
        }
        self.len -= 1;
        let e = self.b0[self.head];
        self.head += 1;
        Some(e)
    }

    /// Settling at once (see `Adaptive::position`) is for the default queue only.
    #[inline(always)]
    pub fn now_empty(&self, _now_key: u64) -> bool {
        false
    }

    pub fn next_now(&self) -> Option<u32> {
        None
    }

    #[inline(always)]
    pub fn position(&self) -> u64 {
        0
    }

    #[inline(always)]
    pub fn bump(&mut self) {}

    pub fn push_front_now(&mut self, _e: Entry) {
        unreachable!("dse: only the default queue settles operations at once")
    }

    /// Pop the next entry if it is at the current key and has `target`.
    #[inline(always)]
    pub fn take_next_if(&mut self, target: u32) -> bool {
        if self.head < self.b0.len() && self.b0[self.head].target == target {
            self.head += 1;
            self.len -= 1;
            true
        } else {
            false
        }
    }

    /// Move the first non-empty bucket down, if its smallest key is below `limit`.
    #[inline(never)]
    fn refill(&mut self, limit: u64) -> bool {
        self.b0.clear();
        self.head = 0;
        if self.mask == 0 {
            return false;
        }
        let i = self.mask.trailing_zeros() as usize;
        let min = self.mins[i];
        if min >= limit {
            return false;
        }
        let mut bucket = std::mem::take(&mut self.buckets[i]);
        self.mins[i] = u64::MAX;
        self.mask &= !(1 << i);
        self.last = min;
        for &e in &bucket {
            self.file(e);
        }
        bucket.clear();
        self.buckets[i] = bucket;
        true
    }

    /// Remove every entry, leaving `last` (and so the clock's floor) alone.
    pub fn drain(&mut self) -> Vec<Entry> {
        let mut all: Vec<Entry> = self.b0.drain(self.head..).collect();
        self.b0.clear();
        self.head = 0;
        for b in &mut self.buckets {
            all.append(b);
        }
        self.mins = [u64::MAX; 64];
        self.mask = 0;
        self.len = 0;
        all
    }

    pub fn peek_key(&self) -> Option<u64> {
        if self.head < self.b0.len() {
            return Some(self.last);
        }
        if self.mask == 0 {
            return None;
        }
        Some(self.mins[self.mask.trailing_zeros() as usize])
    }
}


/// The default queue: a radix heap that keeps its future entries in one
/// sorted run while they are few.
///
/// Bucket 0 (`b0`, read from `head`) holds the entries at `last`, the key of
/// the latest pop, in push order. The other entries are later. While at most
/// `SMALL_MAX` of them wait they sit in `run`, sorted by key descending so the
/// next to pop is last, and among equal keys the earlier push nearer the end:
/// a push shifts the entries that pop before it up by one, from the end, and
/// a refill moves the run's last key into b0. A push past `SMALL_MAX` files
/// the run into radix buckets (as `Radix` does), and a refill that finds
/// fewer than `SMALL_BACK` later entries sorts them back into the run.
///
/// The run makes a pop and push on a few scattered keys cheap (no bucket
/// moves, one data-dependent branch per push); the buckets keep many entries
/// cheap. A radix refill moves runs of equal keys together, so entries pushed
/// at one time (many processes on one period) cost one bucket choice per run.
pub(crate) struct Adaptive {
    last: u64,
    b0: Vec<Now>,
    head: usize,
    run: Vec<Entry>,
    radix: bool,
    buckets: [Vec<Entry>; 64],
    mins: [u64; 64],
    mask: u64,
    /// The key and bucket of the latest push to a bucket (radix mode), so a
    /// run of pushes at one future time skips the bucket choice. `u64::MAX`
    /// (no time maps to it) when unset; a refill unsets it.
    hot_key: u64,
    hot_i: usize,
    /// Bumped whenever b0 restarts (`head` back to 0), so `position` grows.
    restarts: u32,
}

const SMALL_MAX: usize = 48;
const SMALL_BACK: usize = 16;

impl Adaptive {
    pub fn new(now_key: u64) -> Self {
        Adaptive {
            last: now_key,
            b0: Vec::new(),
            head: 0,
            run: Vec::new(),
            radix: false,
            buckets: std::array::from_fn(|_| Vec::new()),
            mins: [u64::MAX; 64],
            mask: 0,
            hot_key: u64::MAX,
            hot_i: 0,
            restarts: 0,
        }
    }

    /// The number of queued entries, counted (nothing keeps a running count).
    pub fn len(&self) -> usize {
        self.b0.len() - self.head + self.run.len() + self.buckets.iter().map(Vec::len).sum::<usize>()
    }

    /// The entries in buckets, for the switch back to the run.
    fn bucket_len(&self) -> usize {
        let (mut m, mut n) = (self.mask, 0);
        while m != 0 {
            n += self.buckets[m.trailing_zeros() as usize].len();
            m &= m - 1;
        }
        n
    }

    #[inline(always)]
    fn file(&mut self, e: Entry) {
        if e.key == self.hot_key {
            return put(&mut self.buckets[self.hot_i & 63], e);
        }
        let x = e.key ^ self.last;
        if x == 0 {
            put_now(&mut self.b0, e.target, e.token);
        } else {
            let i = (63 - x.leading_zeros()) as usize & 63;
            put(&mut self.buckets[i], e);
            self.mins[i] = self.mins[i].min(e.key);
            self.mask |= 1 << i;
            self.hot_key = e.key;
            self.hot_i = i;
        }
    }

    #[inline(always)]
    pub fn push(&mut self, e: Entry) {
        debug_assert!(e.key >= self.last);
        if self.radix {
            self.file(e);
        } else if e.key == self.last {
            put_now(&mut self.b0, e.target, e.token);
        } else {
            self.insert(e);
        }
    }

    /// Push an entry at the current time (its key is that of `now`). The
    /// usual case, a key equal to `last`, appends to b0 in either mode; a
    /// later key (the clock was moved past `last` by `run_until`) takes the
    /// general path.
    #[inline(always)]
    pub fn push_now(&mut self, e: Entry) {
        if e.key == self.last {
            put_now(&mut self.b0, e.target, e.token);
        } else {
            self.push_later(e.key, e.target, e.token);
        }
    }

    /// Slow paths take an entry's fields, not the entry: a 16-byte argument
    /// goes by reference on Windows x64, and its stack copy was written on
    /// the fast path too, ahead of the branch.
    #[inline(never)]
    fn push_later(&mut self, key: u64, target: u32, token: u32) {
        self.push(Entry { key, target, token });
    }

    #[inline(always)]
    fn insert(&mut self, e: Entry) {
        let n = self.run.len();
        if n == SMALL_MAX {
            return self.to_radix(e.key, e.target, e.token);
        }
        self.run.reserve(1);
        // SAFETY: capacity > n; slots 0..n are initialized, and the loop writes
        // slot i only after reading it into slot i + 1.
        unsafe {
            let p = self.run.as_mut_ptr();
            let mut i = n;
            while i > 0 && (*p.add(i - 1)).key <= e.key {
                *p.add(i) = *p.add(i - 1);
                i -= 1;
            }
            let q = p.add(i);
            (&raw mut (*q).key).write(e.key);
            (&raw mut (*q).target).write(e.target);
            (&raw mut (*q).token).write(e.token);
            self.run.set_len(n + 1);
        }
    }

    #[cold]
    #[inline(never)]
    fn to_radix(&mut self, key: u64, target: u32, token: u32) {
        let e = Entry { key, target, token };
        self.radix = true;
        let mut run = std::mem::take(&mut self.run);
        // From the end: earliest key first, and equal keys in push order.
        for &r in run.iter().rev() {
            self.file(r);
        }
        self.file(e);
        run.clear();
        self.run = run;
    }

    #[cold]
    #[inline(never)]
    fn to_run(&mut self) {
        self.radix = false;
        self.hot_key = u64::MAX;
        let mut all = std::mem::take(&mut self.run);
        for b in &mut self.buckets {
            all.append(b);
        }
        // Equal keys share a bucket, so they arrive in push order; the stable
        // sort keeps it, and the reversal puts the earliest push last.
        all.sort_by_key(|e| e.key);
        all.reverse();
        self.run = all;
        self.mins = [u64::MAX; 64];
        self.mask = 0;
    }

    #[inline(always)]
    pub fn pop_before(&mut self, limit: u64) -> Option<Entry> {
        if self.head == self.b0.len() {
            if let Some(e) = self.pop_run_alone(limit) {
                return Some(e);
            }
            if !self.refill(limit) {
                return None;
            }
        } else if self.last >= limit {
            return None;
        }
        // SAFETY: head < b0.len(), checked above or established by refill.
        let n = unsafe { *self.b0.get_unchecked(self.head) };
        self.head += 1;
        Some(Entry { key: self.last, target: n.target, token: n.token })
    }

    /// With b0 used up and the run in use: if the run's next key is below
    /// `limit` and no other entry has it, pop that entry straight from the
    /// run, leaving b0 empty at the new key. The common case of scattered
    /// times, without a refill call and a trip through b0.
    #[inline(always)]
    fn pop_run_alone(&mut self, limit: u64) -> Option<Entry> {
        let n = self.run.len();
        if self.radix || n == 0 {
            return None;
        }
        let r = self.run.as_ptr();
        // SAFETY: n >= 1, and index n - 2 is read only when n >= 2.
        let e = unsafe { *r.add(n - 1) };
        if e.key >= limit || (n >= 2 && unsafe { (*r.add(n - 2)).key } == e.key) {
            return None;
        }
        unsafe { self.run.set_len(n - 1) };
        self.b0.clear();
        self.head = 0;
        self.restarts += 1;
        self.last = e.key;
        Some(e)
    }

    /// Whether nothing is queued at the current key `now_key`.
    #[inline(always)]
    pub fn now_empty(&self, now_key: u64) -> bool {
        self.head == self.b0.len() && self.last == now_key
    }

    /// The target of the entry the next pop returns, if it is queued at the
    /// current key.
    #[inline(always)]
    pub fn next_now(&self) -> Option<u32> {
        self.b0.get(self.head).map(|e| e.target)
    }

    /// Where the queue stands: grows with every pop, never shrinks. Two equal
    /// positions mean nothing was popped in between.
    #[inline(always)]
    pub fn position(&self) -> u64 {
        (self.restarts as u64) << 32 | self.head as u64
    }

    /// Move the position on without a pop.
    #[inline(always)]
    pub fn bump(&mut self) {
        self.restarts += 1;
    }

    /// Put an entry at the current key in front of every queued one.
    pub fn push_front_now(&mut self, e: Entry) {
        debug_assert_eq!(e.key, self.last);
        self.restarts += 1;
        let n = Now { target: e.target, token: e.token };
        if self.head > 0 {
            self.head -= 1;
            self.b0[self.head] = n;
        } else {
            self.b0.insert(0, n);
        }
    }

    /// Pop the next entry if it is at the current key and has `target`.
    #[inline(always)]
    pub fn take_next_if(&mut self, target: u32) -> bool {
        if self.head < self.b0.len() && self.b0[self.head].target == target {
            self.head += 1;
            true
        } else {
            false
        }
    }

    /// Move the next key's entries into the empty b0, if that key is below `limit`.
    #[inline(never)]
    fn refill(&mut self, limit: u64) -> bool {
        self.b0.clear();
        self.head = 0;
        self.restarts += 1;
        self.hot_key = u64::MAX;
        if self.radix && self.bucket_len() < SMALL_BACK {
            self.to_run();
        }
        if !self.radix {
            let Some(&first) = self.run.last() else { return false };
            if first.key >= limit {
                return false;
            }
            self.last = first.key;
            while let Some(&e) = self.run.last() {
                if e.key != first.key {
                    break;
                }
                self.run.pop();
                put_now(&mut self.b0, e.target, e.token);
            }
            return true;
        }
        if self.mask == 0 {
            return false;
        }
        let i = self.mask.trailing_zeros() as usize;
        let min = self.mins[i];
        if min >= limit {
            return false;
        }
        let mut bucket = std::mem::take(&mut self.buckets[i]);
        self.mins[i] = u64::MAX;
        self.mask &= !(1 << i);
        self.last = min;
        let mut rest = &bucket[..];
        while let Some(&first) = rest.first() {
            if first.key == min {
                rest = take_now_run(&mut self.b0, rest, min);
                continue;
            }
            let n = rest.iter().position(|e| e.key != first.key).unwrap_or(rest.len());
            let x = first.key ^ min;
            {
                let j = (63 - x.leading_zeros()) as usize & 63;
                self.buckets[j].extend_from_slice(&rest[..n]);
                self.mins[j] = self.mins[j].min(first.key);
                self.mask |= 1 << j;
            }
            rest = &rest[n..];
        }
        bucket.clear();
        self.buckets[i] = bucket;
        true
    }

    /// Remove every entry, leaving `last` (and so the clock's floor) alone.
    pub fn drain(&mut self) -> Vec<Entry> {
        let last = self.last;
        let mut all: Vec<Entry> =
            self.b0.drain(self.head..).map(|n| Entry { key: last, target: n.target, token: n.token }).collect();
        self.b0.clear();
        self.head = 0;
        all.append(&mut self.run);
        for b in &mut self.buckets {
            all.append(b);
        }
        self.restarts += 1;
        self.mins = [u64::MAX; 64];
        self.mask = 0;
        self.radix = false;
        self.hot_key = u64::MAX;
        all
    }

    pub fn peek_key(&self) -> Option<u64> {
        if self.head < self.b0.len() {
            return Some(self.last);
        }
        if !self.radix {
            return self.run.last().map(|e| e.key);
        }
        if self.mask == 0 {
            return None;
        }
        Some(self.mins[self.mask.trailing_zeros() as usize])
    }
}

#[derive(Clone, Copy)]
struct HEntry {
    key: u64,
    seq: u64,
    target: u32,
    token: u32,
}

impl HEntry {
    #[inline(always)]
    fn before(&self, other: &HEntry) -> bool {
        (self.key < other.key) | ((self.key == other.key) & (self.seq < other.seq))
    }
}

/// A D-ary min-heap by (key, seq) for later entries, plus a FIFO ring for
/// entries pushed at the key of the latest pop. Heap entries at that key were
/// pushed before it was reached, so they pop before the ring.
pub(crate) struct DHeap<const D: usize> {
    heap: Vec<HEntry>,
    ring: VecDeque<Entry>,
    cur: u64,
    seq: u64,
}

impl<const D: usize> DHeap<D> {
    pub fn new(now_key: u64) -> Self {
        DHeap { heap: Vec::new(), ring: VecDeque::new(), cur: now_key, seq: 0 }
    }

    pub fn len(&self) -> usize {
        self.heap.len() + self.ring.len()
    }

    #[inline(always)]
    pub fn push_now(&mut self, e: Entry) {
        self.push(e);
    }

    #[inline(always)]
    pub fn push(&mut self, e: Entry) {
        debug_assert!(e.key >= self.cur);
        if e.key == self.cur {
            self.ring.push_back(e);
            return;
        }
        self.seq += 1;
        let he = HEntry { key: e.key, seq: self.seq, target: e.target, token: e.token };
        let mut i = self.heap.len();
        self.heap.push(he);
        // The new entry has the largest seq, so it stops below any parent with key <= its own.
        while i > 0 {
            let p = (i - 1) / D;
            if self.heap[p].key <= he.key {
                break;
            }
            self.heap[i] = self.heap[p];
            i = p;
        }
        self.heap[i] = he;
    }

    #[inline(always)]
    pub fn pop_before(&mut self, limit: u64) -> Option<Entry> {
        if let Some(top) = self.heap.first() {
            if top.key == self.cur {
                return if self.cur < limit { Some(self.pop_heap()) } else { None };
            }
        }
        if !self.ring.is_empty() {
            return if self.cur < limit { self.ring.pop_front() } else { None };
        }
        match self.heap.first() {
            Some(top) if top.key < limit => {
                self.cur = top.key;
                Some(self.pop_heap())
            }
            _ => None,
        }
    }

    /// Settling at once (see `Adaptive::position`) is for the default queue only.
    #[inline(always)]
    pub fn now_empty(&self, _now_key: u64) -> bool {
        false
    }

    pub fn next_now(&self) -> Option<u32> {
        None
    }

    #[inline(always)]
    pub fn position(&self) -> u64 {
        0
    }

    #[inline(always)]
    pub fn bump(&mut self) {}

    pub fn push_front_now(&mut self, _e: Entry) {
        unreachable!("dse: only the default queue settles operations at once")
    }

    /// Pop the next entry if it is at the current key and has `target`.
    pub fn take_next_if(&mut self, target: u32) -> bool {
        if self.heap.first().is_some_and(|top| top.key == self.cur) {
            return false;
        }
        if self.ring.front().is_some_and(|e| e.target == target) {
            self.ring.pop_front();
            return true;
        }
        false
    }

    fn pop_heap(&mut self) -> Entry {
        let top = self.heap[0];
        let last = self.heap.pop().unwrap();
        let n = self.heap.len();
        if n > 0 {
            let mut i = 0;
            loop {
                let first = D * i + 1;
                if first >= n {
                    break;
                }
                let mut best = first;
                for c in first + 1..(first + D).min(n) {
                    if self.heap[c].before(&self.heap[best]) {
                        best = c;
                    }
                }
                if !self.heap[best].before(&last) {
                    break;
                }
                self.heap[i] = self.heap[best];
                i = best;
            }
            self.heap[i] = last;
        }
        Entry { key: top.key, target: top.target, token: top.token }
    }

    /// Remove every entry, leaving `cur` alone.
    pub fn drain(&mut self) -> Vec<Entry> {
        let mut all: Vec<Entry> = self.ring.drain(..).collect();
        all.extend(self.heap.drain(..).map(|h| Entry { key: h.key, target: h.target, token: h.token }));
        all
    }

    pub fn peek_key(&self) -> Option<u64> {
        match self.heap.first() {
            Some(top) if top.key == self.cur => Some(self.cur),
            _ if !self.ring.is_empty() => Some(self.cur),
            Some(top) => Some(top.key),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order<Q>(mut push: impl FnMut(&mut Q, Entry), mut pop: impl FnMut(&mut Q, u64) -> Option<Entry>, q: &mut Q) {
        // Pseudo-random times with many ties, pushed in waves as the clock advances.
        let mut expected = Vec::new();
        let mut got = Vec::new();
        let mut now = 0.0f64;
        let mut seq = 0u32;
        let mut x = 12345u64;
        for _round in 0..200 {
            for _ in 0..20 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let t = now + ((x >> 33) % 7) as f64 * 0.5;
                seq += 1;
                push(q, Entry { key: key(t), target: seq, token: 0 });
                expected.push((key(t), seq));
            }
            for _ in 0..15 {
                if let Some(e) = pop(q, u64::MAX) {
                    now = time(e.key);
                    got.push((e.key, e.target));
                }
            }
        }
        while let Some(e) = pop(q, u64::MAX) {
            got.push((e.key, e.target));
        }
        // Entries pushed later at an earlier-or-equal time than one already popped
        // cannot exist (pushes are >= now), so a global (time, seq) sort is the answer.
        expected.sort();
        assert_eq!(got, expected);
    }

    #[test]
    fn radix_pops_in_time_then_push_order() {
        let mut q = Radix::new(key(0.0));
        order(|q: &mut Radix, e| q.push(e), |q, l| q.pop_before(l), &mut q);
    }

    #[test]
    fn adaptive_pops_in_time_then_push_order() {
        let mut q = Adaptive::new(key(0.0));
        order(|q: &mut Adaptive, e| q.push(e), |q, l| q.pop_before(l), &mut q);
    }

    // The heaps are safe code, and slow to interpret: Miri checks the radix queues.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn heaps_pop_in_time_then_push_order() {
        let mut q = DHeap::<2>::new(key(0.0));
        order(|q: &mut DHeap<2>, e| q.push(e), |q, l| q.pop_before(l), &mut q);
        let mut q = DHeap::<4>::new(key(0.0));
        order(|q: &mut DHeap<4>, e| q.push(e), |q, l| q.pop_before(l), &mut q);
    }

    /// Random pushes at or after the clock, pops with random limits, peeks and
    /// drains, checked against a sorted list. Queue sizes swing from empty to
    /// a few hundred and back, with bursts at one time.
    fn model<Q>(
        mut q: Q,
        push: impl Fn(&mut Q, Entry),
        pop: impl Fn(&mut Q, u64) -> Option<Entry>,
        peek: impl Fn(&Q) -> Option<u64>,
        drain: impl Fn(&mut Q) -> Vec<Entry>,
    ) {
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut rnd = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut model: Vec<(u64, u32)> = Vec::new(); // (key, seq), kept sorted
        let mut now = 0.0f64;
        let mut seq = 0u32;
        // Miri runs two short rounds of the four phases, in which the
        // adaptive queue still outgrows its sorted run.
        let (steps, phase_len, drain_every) = if cfg!(miri) { (800, 100, 400) } else { (60_000, 3000, 20_000) };
        for step in 0..steps {
            let phase = (step / phase_len) % 4; // grow, mixed, shrink, mixed
            let pushes = match phase {
                0 => 3,
                2 => 0,
                _ => 1 + rnd(2),
            };
            let burst = rnd(500) == 0; // many at one time: fills the run from one end
            for _ in 0..if burst { 300 } else { pushes } {
                let t = match if burst { 0 } else { rnd(4) } {
                    0 => now,
                    1 => now + rnd(4) as f64 * 0.25,
                    _ => now + rnd(1000) as f64 * 0.013,
                };
                seq += 1;
                push(&mut q, Entry { key: key(t), target: seq, token: 0 });
                let pos = model.partition_point(|&(k, _)| k <= key(t));
                model.insert(pos, (key(t), seq));
            }
            assert_eq!(peek(&q), model.first().map(|m| m.0));
            let limit = if rnd(8) == 0 { key(now + rnd(3) as f64 * 0.5) } else { u64::MAX };
            let pops = if phase == 2 { 3 } else { 1 + rnd(2) };
            for _ in 0..pops {
                let want = model.first().filter(|m| m.0 < limit).copied();
                let got = pop(&mut q, limit).map(|e| (e.key, e.target));
                assert_eq!(got, want, "step {step}");
                if want.is_some() {
                    model.remove(0);
                    now = time(want.unwrap().0);
                }
            }
            if step % drain_every == drain_every - 1 {
                let mut all: Vec<(u64, u32)> = drain(&mut q).iter().map(|e| (e.key, e.target)).collect();
                all.sort();
                assert_eq!(all, model);
                model.clear();
                assert_eq!(peek(&q), None);
            }
        }
    }

    #[test]
    fn every_queue_matches_a_sorted_list() {
        model(Radix::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
        if !cfg!(miri) {
            model(DHeap::<2>::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
            model(DHeap::<4>::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
        }
        model(Adaptive::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
    }

    #[test]
    fn key_preserves_order() {
        let ts = [f64::NEG_INFINITY, -3.5, -1e-300, -0.0, 0.0, 1e-300, 1.0, 2.5, f64::INFINITY];
        for w in ts.windows(2) {
            assert!(key(w[0]) <= key(w[1]));
        }
        for &t in &ts {
            assert_eq!(time(key(t)), t + 0.0);
        }
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    use std::time::Instant;

    /// The clock workload's queue traffic alone: 1000 entries, each popped and
    /// pushed back d later, 300k times. Run with
    /// `cargo test --release --lib probe -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn clock_traffic() {
        for _ in 0..3 {
            let mut q = Queue::new(key(0.0));
            for i in 0..1000u32 {
                q.push(Entry { key: key(0.0), target: i, token: 0 });
            }
            let start = Instant::now();
            let mut n = 0u64;
            while let Some(e) = q.pop_before(u64::MAX) {
                n += 1;
                if n > 300_000 {
                    continue;
                }
                let d = 1.0 + (e.target % 7) as f64 * 0.1;
                q.push(Entry { key: key(time(e.key) + d), target: e.target, token: 0 });
            }
            let el = start.elapsed();
            println!("{} pops in {:?}: {:.1} ns/pop+push", n, el, el.as_nanos() as f64 / n as f64);
        }
    }

    /// Few entries at random times, like the store, tank and bank workloads.
    #[test]
    #[ignore]
    fn small_random_traffic() {
        for size in [4u32, 20, 40] {
            let mut rng = 0x9E3779B97F4A7C15u64;
            let mut next = move || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng >> 11) as f64 / (1u64 << 53) as f64
            };
            let delays: Vec<f64> = (0..1_000_000).map(|_| -(1.0 - next()).ln() * 5.0).collect();
            let mut q = Queue::new(key(0.0));
            for i in 0..size {
                q.push(Entry { key: key(next() * 10.0), target: i, token: 0 });
            }
            let start = Instant::now();
            let mut n = 0usize;
            while let Some(e) = q.pop_before(u64::MAX) {
                n += 1;
                if let Some(&d) = delays.get(n) {
                    q.push(Entry { key: key(time(e.key) + d), target: e.target, token: 0 });
                }
            }
            let el = start.elapsed();
            println!("size {size}: {:.1} ns/pop+push", el.as_nanos() as f64 / n as f64);
        }
    }
}
