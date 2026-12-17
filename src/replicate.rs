//! Independent replications of a model, run across threads.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Run `f(0)`, `f(1)`, ..., `f(n - 1)` on up to `threads` threads and return
/// their results in index order, whatever order they finished in.
///
/// Each call of `f` is one replication: it builds its own [`Sim`](crate::Sim)
/// (typically seeding its random numbers with the index), runs it, and
/// returns what it measured. A `Sim` cannot cross threads, so `f` builds
/// it inside, and only its result `R` comes back. Since replications share
/// nothing, the results are the same for any number of threads.
///
/// `threads == 0` uses [`std::thread::available_parallelism`]. With one
/// thread (or one replication) every replication runs on the calling
/// thread, in index order. Threads take the next index as they free up, so
/// replications of uneven length keep every thread busy.
///
/// # Panics
/// If a replication panics, the others already started finish, no new one
/// starts, and `replicate` panics with the lowest index that panicked and
/// that replication's message.
///
/// ```
/// use dse::{replicate, Sim};
///
/// // Ten replications of one process that waits its index; each returns the end time.
/// let ends = replicate(10, 0, |i| {
///     let sim = Sim::new();
///     let s = sim.clone();
///     sim.process(async move { Ok(s.wait(i as f64).await?) });
///     sim.run();
///     sim.now()
/// });
/// assert_eq!(ends, (0..10).map(|i| i as f64).collect::<Vec<_>>());
/// ```
///
/// A `Sim` cannot be a result, or be sent to another thread:
///
/// ```compile_fail,E0277
/// let sims = dse::replicate(4, 2, |_| dse::Sim::new());
/// ```
///
/// ```compile_fail,E0277
/// let sim = dse::Sim::new();
/// std::thread::spawn(move || sim.run());
/// ```
pub fn replicate<R, F>(n: usize, threads: usize, f: F) -> Vec<R>
where
    R: Send,
    F: Fn(usize) -> R + Sync,
{
    let threads = match threads {
        0 => std::thread::available_parallelism().map_or(1, |t| t.get()),
        t => t,
    }
    .min(n);
    if threads <= 1 {
        return (0..n).map(|i| catch_unwind(AssertUnwindSafe(|| f(i))).unwrap_or_else(|p| failed(i, p))).collect();
    }
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    // The lowest index that panicked, with its payload.
    let panicked: Mutex<Option<(usize, Box<dyn Any + Send>)>> = Mutex::new(None);
    let worker = || {
        let mut done = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                break;
            }
            match catch_unwind(AssertUnwindSafe(|| f(i))) {
                Ok(r) => done.push((i, r)),
                Err(p) => {
                    stop.store(true, Ordering::Relaxed);
                    let mut first = panicked.lock().unwrap_or_else(|e| e.into_inner());
                    if first.as_ref().is_none_or(|(j, _)| i < *j) {
                        *first = Some((i, p));
                    }
                }
            }
        }
        done
    };
    let parts: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        handles.into_iter().map(|h| h.join().expect("dse: a replicate worker panicked outside a replication")).collect()
    });
    if let Some((i, p)) = panicked.into_inner().unwrap_or_else(|e| e.into_inner()) {
        failed(i, p);
    }
    let mut results: Vec<Option<R>> = (0..n).map(|_| None).collect();
    for (i, r) in parts.into_iter().flatten() {
        results[i] = Some(r);
    }
    results.into_iter().map(|r| r.expect("every index ran")).collect()
}

/// Panic for replication `i`, which panicked with `payload`.
#[cold]
fn failed(i: usize, payload: Box<dyn Any + Send>) -> ! {
    let msg = match payload.downcast_ref::<&str>() {
        Some(s) => *s,
        None => payload.downcast_ref::<String>().map_or("a non-string payload", String::as_str),
    };
    panic!("dse: replication {i} panicked: {msg}");
}
