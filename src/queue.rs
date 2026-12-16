//! The event queue: entries ordered by time, and by push order among equal times.
//!
//! Three interchangeable implementations, chosen at compile time for the queue
//! bakeoff: a radix heap (default), a binary heap and a 4-ary heap. Every one
//! pops in (time, push order) order and never reorders entries of equal time.

#![allow(dead_code)] // the bakeoff variants that the features did not select

use std::collections::VecDeque;

/// A queue entry. `key` is the entry's time mapped to an order-preserving u64.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub key: u64,
    pub target: u32,
    pub token: u32,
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

#[cfg(not(any(feature = "queue-binary", feature = "queue-quad")))]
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
        for step in 0..60_000u32 {
            let phase = (step / 3000) % 4; // grow, mixed, shrink, mixed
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
            if step % 20_000 == 19_999 {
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
        model(DHeap::<2>::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
        model(DHeap::<4>::new(key(0.0)), |q, e| q.push(e), |q, l| q.pop_before(l), |q| q.peek_key(), |q| q.drain());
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
