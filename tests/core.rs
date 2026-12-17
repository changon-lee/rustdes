mod common;

use std::rc::Rc;

use common::{Boom, Log, panic_message};
use dse::{Error, Sim};

#[test]
fn wait_waits_that_long() {
    let sim = Sim::new();
    let seen = Log::new();
    let (s, l) = (sim.clone(), seen.clone());
    sim.process(async move {
        l.push(s.now());
        s.wait(1.0).await?;
        l.push(s.now());
        s.wait(2.5).await?;
        l.push(s.now());
        s.wait(0.0).await?;
        l.push(s.now());
        Ok(())
    });
    sim.run();
    assert_eq!(seen.get(), [0.0, 1.0, 3.5, 3.5]);
    assert_eq!(sim.now(), 3.5);
}

#[test]
fn a_simulation_can_start_at_any_time() {
    let sim = Sim::starting_at(10.0);
    let s = sim.clone();
    sim.process(async move { Ok(s.wait(5.0).await?) });
    sim.run();
    assert_eq!(sim.now(), 15.0);
}

#[test]
fn a_nan_start_time_panics() {
    assert!(panic_message(|| drop(Sim::starting_at(f64::NAN))).contains("nan"));
}

#[test]
fn a_process_starts_through_the_queue_not_during_the_call() {
    let sim = Sim::new();
    let seen = Log::new();
    let l = seen.clone();
    sim.process(async move {
        l.push("ran");
        Ok(())
    });
    assert!(seen.get().is_empty());
    sim.run();
    assert_eq!(seen.get(), ["ran"]);
}

#[test]
fn equal_times_run_in_scheduling_order() {
    let sim = Sim::new();
    let seen = Log::new();
    for name in ["a", "b", "c", "d", "e"] {
        let (s, l) = (sim.clone(), seen.clone());
        sim.process(async move {
            s.wait(1.0).await?;
            l.push(name);
            Ok(())
        });
    }
    sim.run();
    assert_eq!(seen.get(), ["a", "b", "c", "d", "e"]);
}

#[test]
fn the_queue_orders_by_time_then_scheduling_order() {
    let sim = Sim::new();
    let delays: Vec<f64> = (0..1000u64).map(|i| ((i * 7919) % 13) as f64 * 0.5).collect();
    let seen = Log::new();
    for (i, &d) in delays.iter().enumerate() {
        let (s, l) = (sim.clone(), seen.clone());
        sim.process(async move {
            s.wait(d).await?;
            l.push((s.now(), i));
            Ok(())
        });
    }
    sim.run();
    let mut expected: Vec<(f64, usize)> = delays.iter().copied().zip(0..).collect();
    expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(seen.get(), expected);
}

#[test]
fn awaiting_an_event_returns_its_value() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let got = Log::new();
    let (s, e, l) = (sim.clone(), ev.clone(), got.clone());
    sim.process(async move {
        let v = (&e).await?;
        l.push((v, s.now()));
        Ok(())
    });
    let s = sim.clone();
    sim.process(async move {
        s.wait(5.0).await?;
        ev.succeed("x");
        Ok(())
    });
    sim.run();
    assert_eq!(got.get(), [("x", 5.0)]);
}

#[test]
fn a_timeout_succeeds_after_its_delay_with_its_value() {
    let sim = Sim::new();
    let s = sim.clone();
    let p = sim.process(async move {
        let v = s.timeout_with(3.0, "v").await?;
        Ok((v, s.now()))
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), ("v", 3.0));
}

#[test]
fn timeouts_at_equal_times_are_processed_in_creation_order() {
    let sim = Sim::new();
    let timeouts = [sim.timeout(2.0), sim.timeout(2.0), sim.timeout(2.0)];
    let seen = Log::new();
    // Register the waiters in reverse: processing follows creation order anyway.
    for i in (0..3).rev() {
        let (t, l) = (timeouts[i].clone(), seen.clone());
        sim.process(async move {
            t.await?;
            l.push(i);
            Ok(())
        });
    }
    sim.run();
    assert_eq!(seen.get(), [0, 1, 2]);
}

#[test]
fn a_failed_event_reaches_its_waiter_as_an_error() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    let got = Log::new();
    let (s, e, l) = (sim.clone(), ev.clone(), got.clone());
    sim.process(async move {
        match (&e).await {
            Err(err) => l.push((err.downcast_ref::<Boom>().cloned(), s.now())),
            Ok(()) => l.push((None, s.now())),
        }
        Ok(())
    });
    let s = sim.clone();
    sim.process(async move {
        s.wait(2.0).await?;
        ev.fail(Boom("x"));
        Ok(())
    });
    sim.run();
    assert_eq!(got.get(), [(Some(Boom("x")), 2.0)]);
}

#[test]
fn a_failed_event_nothing_waits_for_makes_run_panic() {
    let sim = Sim::new();
    sim.event::<()>().fail(Boom("lost"));
    let msg = panic_message(|| sim.run());
    assert!(msg.contains("nothing waited") && msg.contains("lost"), "{msg}");
}

#[test]
fn a_panic_in_a_process_propagates_out_of_run_step_and_run_until_event() {
    fn panicking() -> Sim {
        let sim = Sim::new();
        let s = sim.clone();
        sim.process::<(), _>(async move {
            s.wait(1.0).await?;
            panic!("user code broke");
        });
        sim
    }
    assert!(panic_message(|| panicking().run()).contains("user code broke"));
    let sim = panicking();
    assert!(sim.step());
    assert!(panic_message(|| while sim.step() {}).contains("user code broke"));
    let sim = panicking();
    let never = sim.event::<()>();
    assert!(panic_message(|| drop(sim.run_until_event(&never))).contains("user code broke"));
}

#[test]
fn dropping_a_simulation_after_a_process_panicked_drops_its_processes() {
    let marker = Rc::new(());
    let sim = Sim::new();
    let (s, m) = (sim.clone(), marker.clone());
    sim.process::<(), _>(async move {
        let _keep = m;
        s.wait(10.0).await?;
        Ok(())
    });
    let s = sim.clone();
    sim.process::<(), _>(async move {
        s.wait(1.0).await?;
        panic!("user code broke");
    });
    assert!(panic_message(|| sim.run()).contains("user code broke"));
    drop(sim);
    assert_eq!(Rc::strong_count(&marker), 1);
}

#[test]
fn dropping_a_simulation_after_an_unhandled_failure_drops_the_failure() {
    #[derive(Debug)]
    struct Held(#[allow(dead_code)] Rc<()>);
    let marker = Rc::new(());
    let sim = Sim::new();
    sim.event::<()>().fail(Held(marker.clone()));
    assert!(panic_message(|| sim.run()).contains("nothing waited"));
    drop(sim);
    assert_eq!(Rc::strong_count(&marker), 1);
}

#[test]
fn a_defused_failed_event_does_not_panic() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    ev.fail(Boom("quiet"));
    ev.defuse();
    sim.run();
    assert!(ev.processed());
    assert!(ev.value().unwrap().is_err());
}

#[test]
fn a_process_succeeds_with_its_return_value() {
    let sim = Sim::new();
    let got = Log::new();
    let (s, l) = (sim.clone(), got.clone());
    sim.process(async move {
        let s2 = s.clone();
        let child = s.process(async move {
            s2.wait(1.0).await?;
            Ok(42)
        });
        l.push((child.await?, s.now()));
        Ok(())
    });
    sim.run();
    assert_eq!(got.get(), [(42, 1.0)]);
}

#[test]
fn a_process_failure_reaches_its_waiters() {
    let sim = Sim::new();
    let got = Log::new();
    let (s, l) = (sim.clone(), got.clone());
    let parent = sim.process(async move {
        let s2 = s.clone();
        let child = s.process(async move {
            s2.wait(1.0).await?;
            Err::<(), _>(Error::failed(Boom("child")))
        });
        if let Err(e) = child.await {
            l.push(e.downcast_ref::<Boom>().cloned());
        }
        Ok(())
    });
    sim.run();
    assert_eq!(got.get(), [Some(Boom("child"))]);
    assert!(parent.value().unwrap().is_ok());
}

#[test]
fn a_process_failure_nothing_waits_for_makes_run_panic() {
    let sim = Sim::new();
    let s = sim.clone();
    let p = sim.process(async move {
        s.wait(1.0).await?;
        Err::<(), _>(Error::failed(Boom("child")))
    });
    let msg = panic_message(|| sim.run());
    assert!(msg.contains("process failed"), "{msg}");
    assert!(!p.is_alive());
    assert!(p.value().unwrap().unwrap_err().downcast_ref::<Boom>().is_some());
}

#[test]
fn awaiting_a_processed_event_resumes_through_the_queue() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    ev.succeed("done");
    let seen = Log::new();
    let (s, e, l) = (sim.clone(), ev.clone(), seen.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        assert!(e.processed());
        let (s2, l2) = (s.clone(), l.clone());
        s.process(async move {
            let v = e.await?;
            l2.push(("late", v));
            Ok(())
        });
        s2.process(async move {
            l.push(("other", ""));
            Ok(())
        });
        Ok(())
    });
    sim.run();
    // late's resumption is queued behind other's start, which was queued first.
    assert_eq!(seen.get(), [("other", ""), ("late", "done")]);
}

#[test]
fn awaiting_a_processed_failed_event_returns_its_error() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    ev.fail(Boom("old"));
    ev.defuse();
    sim.run();
    let s = sim.clone();
    let p = sim.process(async move {
        s.wait(1.0).await?;
        Ok(ev.await.is_err())
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), true);
}

#[test]
fn a_negative_or_nan_wait_panics() {
    for bad in [-1.0, -0.5, f64::NAN] {
        let sim = Sim::new();
        let s = sim.clone();
        sim.process(async move { Ok(s.wait(bad).await?) });
        assert!(panic_message(|| sim.run()).contains("delay"));
    }
    let sim = Sim::new();
    assert!(panic_message(|| drop(sim.timeout(-1.0))).contains("delay"));
}

#[test]
fn triggering_an_event_twice_panics() {
    let sim = Sim::new();
    let ev = sim.event::<i32>();
    ev.succeed(1);
    assert!(panic_message(|| ev.succeed(2)).contains("already triggered"));
    assert!(panic_message(|| ev.fail(Boom("x"))).contains("already triggered"));
    assert_eq!(ev.value().unwrap().unwrap(), 1);
}

#[test]
fn an_event_goes_from_pending_to_triggered_to_processed() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    assert!(!ev.triggered() && !ev.processed());
    assert!(ev.value().is_none());
    ev.succeed("v");
    assert!(ev.triggered() && !ev.processed());
    assert_eq!(ev.value().unwrap().unwrap(), "v");
    sim.run();
    assert!(ev.processed());
}

#[test]
fn waiters_resume_in_the_order_they_started_waiting() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    let seen = Log::new();
    for name in ["p1", "p2", "p3"] {
        let (e, l) = (ev.clone(), seen.clone());
        sim.process(async move {
            e.await?;
            l.push(name);
            Ok(())
        });
    }
    let s = sim.clone();
    sim.process(async move {
        s.wait(1.0).await?;
        ev.succeed(());
        Ok(())
    });
    sim.run();
    assert_eq!(seen.get(), ["p1", "p2", "p3"]);
}

#[test]
fn a_clock_set_to_negative_zero_reads_positive_zero() {
    // Every time is read back from its queue key, which maps -0.0 like 0.0.
    let sim = Sim::starting_at(-0.0);
    assert!(sim.now().is_sign_positive());
    sim.timeout(0.0);
    sim.run();
    assert!(sim.now().is_sign_positive());
    let sim = Sim::starting_at(-1.0);
    sim.run_until(-0.0);
    assert!(sim.now().is_sign_positive());
}

#[test]
fn active_process_is_the_running_one() {
    let sim = Sim::new();
    let seen = Log::new();
    let (s, l) = (sim.clone(), seen.clone());
    let p = sim.process(async move {
        l.push(s.active_process());
        s.wait(1.0).await?;
        l.push(s.active_process());
        Ok(())
    });
    assert_eq!(sim.active_process(), None);
    sim.run();
    assert_eq!(seen.get(), [Some(p.id()), Some(p.id())]);
    assert_eq!(sim.active_process(), None);
}

#[test]
fn values_and_interrupt_causes_dropped_by_the_run_loop_see_no_active_process() {
    // Dropped after a waiter ran in the same step: the waiter is no longer active.
    struct Probe(Sim, Log<Option<dse::ProcessId>>);
    impl std::fmt::Debug for Probe {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Probe")
        }
    }
    impl Clone for Probe {
        fn clone(&self) -> Self {
            Probe(self.0.clone(), self.1.clone())
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.1.push(self.0.active_process());
        }
    }
    let sim = Sim::new();
    let seen = Log::new();
    let ev = sim.event::<Probe>();
    let (s, e) = (sim.clone(), ev.clone());
    let p = sim.process(async move {
        drop(e.await?); // the waiter's copy: dropped inside the process
        s.wait(1.0).await?;
        Ok(())
    });
    ev.succeed(Probe(sim.clone(), seen.clone()));
    drop(ev);
    assert!(sim.step()); // p starts and waits
    assert!(sim.step()); // ev fires: p runs, then the slot's value is dropped
    assert_eq!(seen.get(), [Some(p.id()), None]);
    assert_eq!(sim.active_process(), None);

    // An interrupt the process never looks at is dropped after its poll.
    let deaf = sim.process::<(), _>(async {
        std::future::pending::<()>().await;
        Ok(())
    });
    assert!(sim.step()); // deaf starts
    deaf.interrupt_with(Probe(sim.clone(), seen.clone()));
    assert!(sim.step()); // delivered: deaf is polled and ignores it
    assert_eq!(seen.get(), [Some(p.id()), None, None]);
    assert_eq!(sim.active_process(), None);

    let q = sim.process(async { Ok(()) });
    sim.run_until_event(&q).unwrap();
    assert_eq!(sim.active_process(), None);
    sim.run();
    assert_eq!(sim.active_process(), None);
}

fn ticker(sim: &Sim, period: f64, seen: &Log<f64>) {
    let (s, l) = (sim.clone(), seen.clone());
    sim.process::<(), _>(async move {
        loop {
            s.wait(period).await?;
            l.push(s.now());
        }
    });
}

#[test]
fn run_until_a_time_stops_before_entries_at_that_time() {
    let sim = Sim::new();
    let seen = Log::new();
    ticker(&sim, 1.0, &seen);
    sim.run_until(3.0);
    assert_eq!(seen.get(), [1.0, 2.0]);
    assert_eq!(sim.now(), 3.0);
    sim.run_until(4.5);
    assert_eq!(seen.get(), [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(sim.now(), 4.5);
}

#[test]
fn run_until_a_time_in_the_past_panics() {
    let sim = Sim::new();
    sim.run_until(2.0);
    assert!(panic_message(|| sim.run_until(1.0)).contains("before now"));
    sim.run_until(2.0);
    assert_eq!(sim.now(), 2.0);
}

#[test]
fn events_triggered_after_run_until_are_ordered_correctly() {
    // run_until may stop with later entries queued; work scheduled afterwards
    // at the new now must still come first.
    let sim = Sim::new();
    let seen = Log::new();
    ticker(&sim, 10.0, &seen);
    sim.run_until(5.0);
    let (s, l) = (sim.clone(), seen.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        l.push(-s.now());
        Ok(())
    });
    sim.run_until(25.0);
    assert_eq!(seen.get(), [-6.0, 10.0, 20.0]);
}

#[test]
fn work_queued_at_the_time_run_until_stopped_at_keeps_call_order() {
    // The clock moved past every popped entry: entries queued now are later
    // than the queue's last key, and must still pop in the order queued.
    let sim = Sim::new();
    let seen = Log::new();
    ticker(&sim, 10.0, &seen);
    sim.run_until(5.0);
    let ev = sim.event::<()>();
    for name in [1.0, 2.0] {
        let (s, l) = (sim.clone(), seen.clone());
        sim.process(async move {
            l.push(name + s.now());
            Ok(())
        });
    }
    let (e, l) = (ev.clone(), seen.clone());
    sim.process(async move {
        e.await?;
        l.push(3.0 + 5.0);
        Ok(())
    });
    ev.succeed(());
    let (s, l) = (sim.clone(), seen.clone());
    sim.process(async move {
        l.push(4.0 + s.now());
        Ok(())
    });
    sim.run_until(15.0);
    // The waiter starts after the two processes; the event, triggered
    // before the last process was started, fires before that start.
    assert_eq!(seen.get(), [6.0, 7.0, 8.0, 9.0, 10.0]);
}

#[test]
fn run_until_an_event_returns_its_outcome() {
    let sim = Sim::new();
    let seen = Log::new();
    ticker(&sim, 1.0, &seen);
    let s = sim.clone();
    let worker = sim.process(async move {
        s.wait(2.5).await?;
        Ok("result")
    });
    assert_eq!(sim.run_until_event(&worker).unwrap(), "result");
    assert_eq!(sim.now(), 2.5);
    assert_eq!(seen.get(), [1.0, 2.0]);

    let s = sim.clone();
    let failing = sim.process(async move {
        s.wait(1.0).await?;
        Err::<(), _>(Error::failed(Boom("no")))
    });
    assert!(sim.run_until_event(&failing).is_err());
}

#[test]
fn run_until_an_event_that_never_happens_panics() {
    let sim = Sim::new();
    let s = sim.clone();
    sim.process(async move { Ok(s.wait(1.0).await?) });
    let never = sim.event::<()>();
    assert!(panic_message(|| drop(sim.run_until_event(&never))).contains("ran empty"));
    assert_eq!(sim.now(), 1.0);
}

#[test]
fn step_and_peek() {
    let sim = Sim::new();
    let seen = Log::new();
    ticker(&sim, 2.0, &seen);
    assert_eq!(sim.peek(), 0.0);
    assert!(sim.step()); // the process starts and schedules its first wake
    assert_eq!(sim.peek(), 2.0);
    assert!(sim.step());
    assert_eq!(seen.get(), [2.0]);
    assert_eq!(sim.now(), 2.0);
    assert_eq!(sim.peek(), 4.0);
}

#[test]
fn step_on_an_empty_queue_does_nothing() {
    let sim = Sim::new();
    assert_eq!(sim.peek(), f64::INFINITY);
    assert!(!sim.step());
}

#[test]
fn a_cancelled_wait_keeps_its_place_in_the_queue() {
    // The slow worker's wait was due at 100: run reaches that time and does nothing there.
    let sim = Sim::new();
    let s = sim.clone();
    let log = Log::new();
    let l = log.clone();
    sim.process(async move {
        let s2 = s.clone();
        let slow = s.process(async move {
            match s2.wait(100.0).await {
                Err(i) => Ok(format!("stopped at {}: {:?}", s2.now(), i.cause::<&str>())),
                Ok(()) => Ok(String::from("done")),
            }
        });
        let (_, finished) = s.any_of((s.timeout(10.0), &slow)).await?;
        if finished.is_none() {
            slow.interrupt_with("too slow");
            l.push(slow.await?);
        }
        Ok(())
    });
    sim.run();
    assert_eq!(log.get(), ["stopped at 10: Some(\"too slow\")"]);
    assert_eq!(sim.now(), 100.0);
}

#[test]
fn dropping_the_simulation_drops_its_pending_processes() {
    let marker = Rc::new(());
    {
        let sim = Sim::new();
        let (s, m) = (sim.clone(), marker.clone());
        sim.process::<(), _>(async move {
            let _keep = m;
            loop {
                s.wait(1.0).await?;
            }
        });
        sim.run_until(3.0);
        assert_eq!(Rc::strong_count(&marker), 2);
    }
    assert_eq!(Rc::strong_count(&marker), 1);
}

#[test]
fn many_live_futures_of_many_sizes_keep_their_own_state() {
    // Thousands (Miri: hundreds) of futures of 16 to 4100 bytes alive at once, some finishing
    // and their memory serving later ones: each still sees only its own data.
    fn spawn<const N: usize>(sim: &Sim, k: u64, bad: &Rc<std::cell::Cell<u32>>) {
        let (s, bad) = (sim.clone(), bad.clone());
        let mut data = [0u64; N];
        for (j, x) in data.iter_mut().enumerate() {
            *x = k * 1_000_003 + j as u64;
        }
        sim.process(async move {
            for round in 0..3 {
                s.wait(1.0 + (k % 5) as f64).await?;
                let data = std::hint::black_box(&mut data);
                for (j, x) in data.iter_mut().enumerate() {
                    if *x != k * 1_000_003 + j as u64 + round {
                        bad.set(bad.get() + 1);
                    }
                    *x += 1;
                }
            }
            Ok(())
        });
    }
    let sim = Sim::new();
    let bad = Rc::new(std::cell::Cell::new(0));
    let futures = if cfg!(miri) { 300 } else { 3000 };
    for k in 0..futures {
        match k % 6 {
            0 => spawn::<1>(&sim, k, &bad),
            1 => spawn::<5>(&sim, k, &bad),
            2 => spawn::<13>(&sim, k, &bad),
            3 => spawn::<40>(&sim, k, &bad),
            4 => spawn::<300>(&sim, k, &bad),
            _ => spawn::<513>(&sim, k, &bad), // past the pool: boxed
        }
        if k % 7 == 0 {
            sim.run_until(sim.now() + 1.5);
        }
    }
    sim.run();
    assert_eq!(bad.get(), 0);
}

#[test]
fn a_finished_process_drops_its_future_once_and_outside_any_process() {
    // A hand-written future that keeps its state after returning: finishing
    // the process drops it (once), with no process active, and its memory
    // serves later processes.
    struct Once {
        drops: Rc<std::cell::Cell<u32>>,
        sim: Sim,
        seen: Log<bool>,
    }
    impl std::future::Future for Once {
        type Output = Result<u8, Error>;
        fn poll(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
            std::task::Poll::Ready(Ok(7))
        }
    }
    impl Drop for Once {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            self.seen.push(self.sim.active_process().is_none());
        }
    }
    let sim = Sim::new();
    let drops = Rc::new(std::cell::Cell::new(0));
    let seen = Log::new();
    let first = sim.process(Once { drops: drops.clone(), sim: sim.clone(), seen: seen.clone() });
    sim.run();
    assert_eq!(drops.get(), 1);
    assert_eq!(seen.get(), [true]);
    assert_eq!(sim.run_until_event(&first).unwrap(), 7);
    for _ in 0..3 {
        sim.process(Once { drops: drops.clone(), sim: sim.clone(), seen: seen.clone() });
    }
    sim.run();
    drop(sim);
    assert_eq!(drops.get(), 4);
}

#[test]
fn running_from_inside_a_process_panics() {
    let sim = Sim::new();
    let s = sim.clone();
    sim.process(async move {
        s.run();
        Ok(())
    });
    assert!(panic_message(|| sim.run()).contains("inside a process"));
}

#[test]
fn handles_outlive_their_simulation_and_drop_its_values_last() {
    let token = Rc::new(());
    let sim = Sim::new();
    let ev = sim.event::<Rc<()>>();
    let t = sim.timeout_with(1.0, 5u64);
    let p = sim.process(async { Ok(3u64) });
    let both = sim.all_of((ev.clone(), t.clone()));
    ev.succeed(token.clone());
    sim.run();
    drop(sim);
    assert!(both.processed());
    assert_eq!(t.value().unwrap().unwrap(), 5);
    assert_eq!(p.value().unwrap().unwrap(), 3);
    let ev2 = ev.clone();
    drop(ev);
    assert!(ev2.processed());
    drop((t, p));
    drop(both); // its clone of the event goes, ev2 keeps the slot
    assert_eq!(Rc::strong_count(&token), 2);
    assert_eq!(ev2.value().unwrap().unwrap(), token);
    drop(ev2);
    assert_eq!(Rc::strong_count(&token), 1);
}

#[test]
fn handles_made_through_a_clone_after_the_owner_is_gone_outlive_the_clone() {
    let token = Rc::new(());
    let sim = Sim::new();
    let clone = sim.clone();
    let early = sim.event::<u64>();
    drop(sim); // the owner goes while `early` lives
    let ev = clone.event::<Rc<()>>();
    ev.succeed(token.clone());
    early.succeed(4);
    clone.run();
    drop(clone); // only the slots keep the simulation now
    assert!(ev.processed());
    assert_eq!(early.value().unwrap().unwrap(), 4);
    drop(early);
    assert_eq!(Rc::strong_count(&token), 2);
    drop(ev);
    assert_eq!(Rc::strong_count(&token), 1);
}
