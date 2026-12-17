//! Throughput of `dse::replicate` by thread count, on the bank workload.
//!
//!     cargo run --release --example replicate -- [--reps 1200] [--rounds 5] [--threads 1,2,4,6,12] [--branches 10]
//!
//! One replication is the bench's bank model (10 branches x 2000 customers,
//! 3 tellers each, exponential gaps of mean 1 and service of mean 2.7), drawn
//! from a generator seeded with the replication's index. `--branches 1`
//! makes a replication a tenth of the size, small enough for a core's own
//! cache (256 KB of L2 on the i5-10400). Each round runs every
//! thread count once, in turn, after a 300 ms warm-up at that count; the table
//! gives the median round per thread count.
//!
//! A control runs the same schedule on a "replication" that only spins (a
//! chain of dependent multiplies in registers, no memory, no allocation),
//! sized to take as long as a bank replication on one thread. It shows what
//! every thread loses to the processor's clock. The chain leaves most of a
//! core idle, so it barely slows when a second hardware thread shares its
//! core; bank does slow. To see bank with one thread per core, restrict the
//! process to one hardware thread per core (on Windows with a 6-core,
//! 12-thread CPU: `start /affinity 555`; on Linux: `taskset`).
//!
//! With `--features count-allocs` it also reports a bank replication's peak
//! heap bytes and allocation count (run it with `--threads 1`).

use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use dse::{Resource, Sim, replicate};

#[cfg(feature = "count-allocs")]
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

    pub static ALLOCS: AtomicU64 = AtomicU64::new(0);
    pub static LIVE: AtomicUsize = AtomicUsize::new(0);
    pub static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub struct Counting;

    fn grew(by: usize) {
        let live = LIVE.fetch_add(by, Relaxed) + by;
        PEAK.fetch_max(live, Relaxed);
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            ALLOCS.fetch_add(1, Relaxed);
            grew(l.size());
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            LIVE.fetch_sub(l.size(), Relaxed);
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            ALLOCS.fetch_add(1, Relaxed);
            LIVE.fetch_sub(l.size(), Relaxed);
            grew(n);
            unsafe { System.realloc(p, l, n) }
        }
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;
}

/// A generator seeded per replication (xorshift64*, seeded through splitmix64).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Rng((z ^ (z >> 31)) | 1)
    }

    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn exp(&mut self, mean: f64) -> f64 {
        -mean * (1.0 - self.uniform()).ln()
    }
}

const CUSTOMERS: usize = 2000;

/// One bank replication of `branches` branches: (end time, customers served, mean wait).
fn bank(seed: usize, branches: usize) -> (f64, u64, f64) {
    let mut rng = Rng::new(seed as u64);
    let sim = Sim::new();
    let waits = Rc::new((0..branches * CUSTOMERS).map(|_| Cell::new(f64::NAN)).collect::<Vec<_>>());
    for branch in 0..branches {
        let draws: Vec<(f64, f64)> = (0..CUSTOMERS).map(|_| (rng.exp(1.0), rng.exp(2.7))).collect();
        let counter = Resource::new(&sim, 3);
        let (s, w) = (sim.clone(), waits.clone());
        sim.process(async move {
            for (i, (gap, service)) in draws.into_iter().enumerate() {
                s.wait(gap).await?;
                let (s2, c2, w2) = (s.clone(), counter.clone(), w.clone());
                s.process(async move {
                    let arrive = s2.now();
                    let _teller = c2.request().await?;
                    w2[branch * CUSTOMERS + i].set(s2.now() - arrive);
                    s2.wait(service).await?;
                    Ok(())
                });
            }
            Ok(())
        });
    }
    sim.run();
    let served = waits.iter().filter(|c| !c.get().is_nan()).count();
    let total: f64 = waits.iter().map(Cell::get).sum();
    (sim.now(), served as u64, total / served as f64)
}

/// The control: `iters` dependent multiply-adds in registers.
fn spin(seed: usize, iters: u64) -> (f64, u64, f64) {
    let mut x = black_box(seed as u64 | 1);
    for _ in 0..iters {
        x = x.wrapping_mul(0x2545_F491_4F6C_DD1D).wrapping_add(0x9E37_79B9);
    }
    (0.0, x, 0.0)
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).map(|i| args[i + 1].clone())
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Seconds for `reps` replications of `f` on `threads` threads, after a 300 ms
/// warm-up at that thread count.
fn timed(reps: usize, threads: usize, f: &(dyn Fn(usize) -> (f64, u64, f64) + Sync)) -> (f64, Vec<(f64, u64, f64)>) {
    let warm = Instant::now();
    while warm.elapsed().as_secs_f64() < 0.3 {
        black_box(replicate(threads * 2, threads, f));
    }
    let start = Instant::now();
    let out = black_box(replicate(reps, threads, f));
    (start.elapsed().as_secs_f64(), out)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let reps: usize = arg(&args, "--reps").map_or(1200, |v| v.parse().unwrap());
    let rounds: usize = arg(&args, "--rounds").map_or(5, |v| v.parse().unwrap());
    let threads: Vec<usize> = arg(&args, "--threads")
        .unwrap_or_else(|| "1,2,4,6,12".into())
        .split(',')
        .map(|t| t.parse().unwrap())
        .collect();
    let branches: usize = arg(&args, "--branches").map_or(10, |v| v.parse().unwrap());
    let bank = move |i: usize| bank(i, branches);

    #[cfg(feature = "count-allocs")]
    {
        use counting::*;
        use std::sync::atomic::Ordering::Relaxed;
        let (allocs, live) = (ALLOCS.load(Relaxed), LIVE.load(Relaxed));
        PEAK.store(live, Relaxed);
        black_box(bank(0));
        println!(
            "one bank replication: peak {:.2} MB above the start, {} allocations",
            (PEAK.load(Relaxed) - live) as f64 / 1e6,
            ALLOCS.load(Relaxed) - allocs
        );
    }

    // Size the control to one bank replication's single-thread time.
    let bank_one = {
        let (s, _) = timed(50, 1, &bank);
        s / 50.0
    };
    let iters = {
        let probe = 20_000_000u64;
        let start = Instant::now();
        black_box(spin(0, probe));
        (probe as f64 * bank_one / start.elapsed().as_secs_f64()) as u64
    };
    let control = move |i: usize| spin(i, iters);

    let reference: Vec<_> = (0..reps.min(50)).map(bank).collect();
    let mut secs: Vec<Vec<f64>> = vec![Vec::new(); threads.len()];
    let mut control_secs: Vec<Vec<f64>> = vec![Vec::new(); threads.len()];
    for _ in 0..rounds {
        for (k, &t) in threads.iter().enumerate() {
            let (s, out) = timed(reps, t, &bank);
            assert_eq!(out[..reference.len()], reference[..], "{t} threads changed the results");
            secs[k].push(s);
            control_secs[k].push(timed(reps, t, &control).0);
        }
    }

    println!(
        "{reps} bank replications ({branches} branches) per run, {rounds} rounds; median round; control: a spin of the same length"
    );
    println!("threads   reps/s  speedup  ms/rep/thread   control speedup");
    let one = median(secs[0].clone());
    let control_one = median(control_secs[0].clone());
    for (k, &t) in threads.iter().enumerate() {
        let s = median(secs[k].clone());
        let c = median(control_secs[k].clone());
        let (lo, hi) = (secs[k].iter().cloned().fold(f64::MAX, f64::min), secs[k].iter().cloned().fold(0.0, f64::max));
        println!(
            "{t:>7} {:>8.0} {:>8.2} {:>14.3}   {:>15.2}   (runs {:.3}-{:.3} s)",
            reps as f64 / s,
            one / s,
            s * t.min(reps) as f64 / reps as f64 * 1e3,
            control_one / c,
            lo,
            hi
        );
    }
}
