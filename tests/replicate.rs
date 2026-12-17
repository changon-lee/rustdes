mod common;

use std::cell::Cell;
use std::rc::Rc;

use common::panic_message;
use dse::{Resource, Sim, replicate};

/// One replication of a small bank: customers with seeded random gaps and
/// service times share two tellers. Returns (end time, customers, total wait).
fn bank(seed: usize) -> (f64, u32, f64) {
    let customers = if cfg!(miri) { 8 } else { 200 };
    let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ (seed as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let mut uniform = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) as f64 / (1u64 << 53) as f64
    };
    let draws: Vec<(f64, f64)> = (0..customers).map(|_| (uniform() * 2.0, uniform() * 3.0)).collect();
    let sim = Sim::new();
    let tellers = Resource::new(&sim, 2);
    let (served, waited) = (Rc::new(Cell::new(0u32)), Rc::new(Cell::new(0.0)));
    let (s, sv, w) = (sim.clone(), served.clone(), waited.clone());
    sim.process(async move {
        for (gap, service) in draws {
            s.wait(gap).await?;
            let (s2, t2, sv2, w2) = (s.clone(), tellers.clone(), sv.clone(), w.clone());
            s.process(async move {
                let arrive = s2.now();
                let _teller = t2.request().await?;
                w2.set(w2.get() + (s2.now() - arrive));
                s2.wait(service).await?;
                sv2.set(sv2.get() + 1);
                Ok(())
            });
        }
        Ok(())
    });
    sim.run();
    (sim.now(), served.get(), waited.get())
}

fn reps() -> usize {
    if cfg!(miri) { 6 } else { 40 }
}

#[test]
fn results_come_in_index_order() {
    // Early indices take the longest, so they finish last on a busy pool.
    let n = reps();
    let out = replicate(n, 4, |i| {
        let sim = Sim::new();
        let s = sim.clone();
        sim.process(async move {
            for _ in 0..(n - i) * 10 {
                s.wait(1.0).await?;
            }
            Ok(())
        });
        sim.run();
        (i, sim.now())
    });
    let expected: Vec<(usize, f64)> = (0..n).map(|i| (i, ((n - i) * 10) as f64)).collect();
    assert_eq!(out, expected);
}

#[test]
fn replications_match_a_serial_run_for_any_thread_count() {
    let serial: Vec<_> = (0..reps()).map(bank).collect();
    assert!(serial.windows(2).any(|w| w[0] != w[1]), "seeds should give different runs");
    for threads in [0, 1, 2, 3, 8, 100] {
        assert_eq!(replicate(reps(), threads, bank), serial, "threads = {threads}");
    }
}

#[test]
fn one_thread_runs_every_replication_on_the_calling_thread_in_order() {
    let me = std::thread::current().id();
    let order = std::sync::Mutex::new(Vec::new());
    let out = replicate(reps(), 1, |i| {
        order.lock().unwrap().push(i);
        (std::thread::current().id() == me, bank(i))
    });
    assert!(out.iter().all(|(on_caller, _)| *on_caller));
    assert_eq!(out.into_iter().map(|(_, r)| r).collect::<Vec<_>>(), (0..reps()).map(bank).collect::<Vec<_>>());
    assert_eq!(order.into_inner().unwrap(), (0..reps()).collect::<Vec<_>>());
}

#[test]
fn no_replications_give_no_results() {
    assert!(replicate(0, 4, bank).is_empty());
}

#[test]
fn a_panicking_replication_panics_with_its_index() {
    for threads in [1, 4] {
        let msg = panic_message(|| {
            replicate(reps(), threads, |i| {
                if i == 3 || i == 5 {
                    panic!("teller {i} broke");
                }
                bank(i)
            });
        });
        assert!(msg.contains("replication 3") && msg.contains("teller 3 broke"), "threads = {threads}: {msg}");
    }
}
