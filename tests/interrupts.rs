mod common;

use common::{Log, at, panic_message};
use dse::{Error, Process, Sim};

fn interrupt_at<T: 'static>(sim: &Sim, proc: &Process<T>, when: f64, causes: &'static [&'static str]) {
    let p = proc.clone();
    at(sim, when, move || {
        for &c in causes {
            p.interrupt_with(c);
        }
    });
}

fn cause(e: &dse::Interrupt) -> &'static str {
    e.cause::<&str>().copied().unwrap_or("none")
}

#[test]
fn an_interrupt_cancels_a_wait() {
    let sim = Sim::new();
    let log = Log::new();
    let (s, l) = (sim.clone(), log.clone());
    let p = sim.process(async move {
        if let Err(i) = s.wait(10.0).await {
            l.push((cause(&i), s.now()));
        }
        s.wait(20.0).await?;
        l.push(("done", s.now()));
        Ok(())
    });
    interrupt_at(&sim, &p, 3.0, &["x"]);
    sim.run();
    // The cancelled wake at 10 must not end the second wait early.
    assert_eq!(log.get(), [("x", 3.0), ("done", 23.0)]);
}

#[test]
fn an_interrupt_cancels_an_event_wait() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let log = Log::new();
    let (s, e, l) = (sim.clone(), ev.clone(), log.clone());
    let p = sim.process(async move {
        if let Err(Error::Interrupted(_)) = (&e).await {
            l.push(("interrupted", s.now()));
        }
        s.wait(10.0).await?;
        l.push(("done", s.now()));
        Ok(())
    });
    interrupt_at(&sim, &p, 2.0, &["x"]);
    at(&sim, 5.0, move || ev.succeed("late"));
    sim.run();
    assert_eq!(log.get(), [("interrupted", 2.0), ("done", 12.0)]);
}

#[test]
fn an_interrupted_process_can_wait_again_on_the_same_event() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let log = Log::new();
    let (s, e, l) = (sim.clone(), ev.clone(), log.clone());
    let p = sim.process(async move {
        loop {
            match (&e).await {
                Ok(v) => {
                    l.push((v, s.now()));
                    return Ok(());
                }
                Err(Error::Interrupted(i)) => l.push((cause(&i), s.now())),
                Err(err) => return Err(err),
            }
        }
    });
    interrupt_at(&sim, &p, 2.0, &["first"]);
    interrupt_at(&sim, &p, 3.0, &["second"]);
    at(&sim, 5.0, move || ev.succeed("value"));
    sim.run();
    assert_eq!(log.get(), [("first", 2.0), ("second", 3.0), ("value", 5.0)]);
}

#[test]
fn an_interrupt_cancels_a_queued_wake_from_a_processed_event() {
    let sim = Sim::new();
    let done = sim.event::<&str>();
    done.succeed("stale");
    let log = Log::new();
    let (s, l) = (sim.clone(), log.clone());
    let p = sim.process(async move {
        s.wait(1.0).await?;
        match done.await {
            Ok(v) => l.push(v),
            Err(_) => l.push("interrupted"),
        }
        Ok(())
    });
    interrupt_at(&sim, &p, 1.0, &["x"]);
    sim.run();
    assert_eq!(log.get(), ["interrupted"]);
}

#[test]
fn an_interrupt_cancels_a_condition_wait() {
    let sim = Sim::new();
    let log = Log::new();
    let (s, l) = (sim.clone(), log.clone());
    let p = sim.process(async move {
        if s.any_of((s.timeout(5.0), s.timeout(6.0))).await.is_err() {
            l.push(("interrupted", s.now()));
        }
        s.wait(1.0).await?;
        l.push(("done", s.now()));
        Ok(())
    });
    interrupt_at(&sim, &p, 2.0, &["x"]);
    sim.run();
    assert_eq!(log.get(), [("interrupted", 2.0), ("done", 3.0)]);
}

#[test]
fn interrupts_in_the_same_step_are_all_delivered_in_order() {
    let sim = Sim::new();
    let log = Log::new();
    let (s, l) = (sim.clone(), log.clone());
    let p = sim.process::<(), _>(async move {
        loop {
            match s.wait(10.0).await {
                Ok(()) => l.push(("woke", s.now())),
                Err(i) => l.push((cause(&i), s.now())),
            }
        }
    });
    interrupt_at(&sim, &p, 1.0, &["a", "b", "c"]);
    sim.run_until(25.0);
    // Each delivery cancels the wait the previous one left behind: one wake per period.
    assert_eq!(log.get(), [("a", 1.0), ("b", 1.0), ("c", 1.0), ("woke", 11.0), ("woke", 21.0)]);
}

#[test]
fn an_interrupt_from_a_fellow_waiter_beats_the_shared_event() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let log = Log::new();
    let slot: std::rc::Rc<std::cell::RefCell<Option<Process<()>>>> = Default::default();
    let (e, sl) = (ev.clone(), slot.clone());
    sim.process(async move {
        (&e).await?;
        sl.borrow().as_ref().unwrap().interrupt_with("cut in");
        Ok(())
    });
    let (s, e, l) = (sim.clone(), ev.clone(), log.clone());
    *slot.borrow_mut() = Some(sim.process(async move {
        match (&e).await {
            Ok(v) => l.push((v, s.now())),
            Err(Error::Interrupted(i)) => l.push((cause(&i), s.now())),
            Err(err) => return Err(err),
        }
        Ok(())
    }));
    at(&sim, 3.0, move || ev.succeed("v"));
    sim.run();
    assert_eq!(log.get(), [("cut in", 3.0)]);
}

#[test]
fn a_waiter_interrupted_by_an_earlier_fellow_does_not_hold_back_later_ones() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let log = Log::new();
    let slot: std::rc::Rc<std::cell::RefCell<Option<Process<()>>>> = Default::default();
    let (e, sl, l) = (ev.clone(), slot.clone(), log.clone());
    sim.process(async move {
        let v = (&e).await?;
        l.push(("first", v));
        sl.borrow().as_ref().unwrap().interrupt_with("cut in");
        Ok(())
    });
    for name in ["second", "third"] {
        let (e, l) = (ev.clone(), log.clone());
        let p = sim.process(async move {
            match (&e).await {
                Ok(v) => l.push((name, v)),
                Err(Error::Interrupted(i)) => l.push((name, cause(&i))),
                Err(err) => return Err(err),
            }
            Ok(())
        });
        if name == "second" {
            *slot.borrow_mut() = Some(p);
        }
    }
    at(&sim, 3.0, move || ev.succeed("v"));
    sim.run();
    assert_eq!(log.get(), [("first", "v"), ("third", "v"), ("second", "cut in")]);
}

#[test]
fn a_waiter_interrupted_again_and_again_rejoins_at_the_back_each_time() {
    let sim = Sim::new();
    let ev = sim.event::<&str>();
    let log = Log::new();
    let mut procs = Vec::new();
    for name in ["A", "B", "C"] {
        let (s, e, l) = (sim.clone(), ev.clone(), log.clone());
        procs.push(sim.process(async move {
            let mut cuts = 0;
            loop {
                match (&e).await {
                    Ok(_) => {
                        l.push((name, cuts, s.now()));
                        return Ok(());
                    }
                    Err(Error::Interrupted(_)) => cuts += 1,
                    Err(err) => return Err(err),
                }
            }
        }));
    }
    for k in 1..=40 {
        interrupt_at(&sim, &procs[1], k as f64, &["cut"]);
    }
    at(&sim, 50.0, move || ev.succeed("v"));
    sim.run();
    assert_eq!(log.get(), [("A", 0, 50.0), ("C", 0, 50.0), ("B", 40, 50.0)]);
}

#[test]
fn an_unhandled_interrupt_fails_the_process() {
    let sim = Sim::new();
    let log = Log::new();
    let s = sim.clone();
    let worker = sim.process(async move { Ok(s.wait(10.0).await?) });
    let (s, w, l) = (sim.clone(), worker.clone(), log.clone());
    sim.process(async move {
        if let Err(Error::Interrupted(i)) = w.await {
            l.push((cause(&i), s.now()));
        }
        Ok(())
    });
    interrupt_at(&sim, &worker, 4.0, &["stop"]);
    sim.run();
    assert_eq!(log.get(), [("stop", 4.0)]);
    assert!(!worker.is_alive());
    assert!(worker.value().unwrap().is_err());
}

#[test]
fn an_interrupt_queued_for_a_process_that_finished_meanwhile_is_dropped() {
    let sim = Sim::new();
    let log = Log::new();
    let s = sim.clone();
    let worker = sim.process(async move { Ok(s.wait(10.0).await?) });
    let (s, w, l) = (sim.clone(), worker.clone(), log.clone());
    sim.process(async move {
        if let Err(Error::Interrupted(i)) = w.await {
            l.push((cause(&i), s.now()));
        }
        Ok(())
    });
    interrupt_at(&sim, &worker, 2.0, &["first", "second"]);
    sim.run();
    assert_eq!(log.get(), [("first", 2.0)]);
}

#[test]
fn a_process_interrupted_before_it_starts_fails_without_running() {
    let sim = Sim::new();
    let ran = Log::new();
    let (s, r) = (sim.clone(), ran.clone());
    let worker = sim.process(async move {
        r.push(true);
        Ok(s.wait(1.0).await?)
    });
    worker.interrupt_with("early");
    assert!(panic_message(|| sim.run()).contains("early"));
    assert!(ran.get().is_empty());
    assert_eq!(cause(worker.value().unwrap().unwrap_err().interrupt().unwrap()), "early");
}

#[test]
fn interrupting_a_finished_process_panics() {
    let sim = Sim::new();
    let s = sim.clone();
    let worker = sim.process(async move { Ok(s.wait(1.0).await?) });
    sim.run();
    assert!(panic_message(|| worker.interrupt()).contains("finished"));
}

#[test]
fn a_process_cannot_interrupt_itself() {
    let sim = Sim::new();
    let slot: std::rc::Rc<std::cell::RefCell<Option<Process<()>>>> = Default::default();
    let sl = slot.clone();
    *slot.borrow_mut() = Some(sim.process(async move {
        sl.borrow().as_ref().unwrap().interrupt();
        Ok(())
    }));
    assert!(panic_message(|| sim.run()).contains("cannot interrupt itself"));
}

#[test]
fn an_interrupt_carries_its_cause() {
    let sim = Sim::new();
    let s = sim.clone();
    let worker = sim.process(async move {
        match s.wait(5.0).await {
            Err(i) => Ok((i.cause::<u32>().copied(), i.cause::<&str>().is_none(), i.has_no_cause())),
            Ok(()) => Ok((None, false, false)),
        }
    });
    interrupt_at(&sim, &worker, 1.0, &[]);
    let w = worker.clone();
    at(&sim, 1.0, move || w.interrupt_with(7u32));
    sim.run();
    assert_eq!(worker.value().unwrap().unwrap(), (Some(7), true, false));
}
