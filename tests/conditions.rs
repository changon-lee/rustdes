mod common;

use common::{Boom, Log, panic_message};
use dse::{Error, Sim, Waitable};

/// Run `sim` with one process awaiting `cond`; return (outcome, time it resumed).
fn run_waiter<W>(sim: &Sim, cond: W) -> (Result<<W as Waitable>::Output, Error>, f64)
where
    W: Waitable + Unpin + 'static + std::future::IntoFuture<Output = Result<<W as Waitable>::Output, Error>>,
    <W as Waitable>::Output: Clone + 'static,
{
    let got = Log::new();
    let (s, l) = (sim.clone(), got.clone());
    sim.process(async move {
        let r = cond.await;
        l.push((r, s.now()));
        Ok(())
    });
    sim.run();
    got.get().remove(0)
}

#[test]
fn all_of_waits_for_every_event_and_keeps_the_given_order() {
    let sim = Sim::new();
    let set = (sim.timeout_with(1.0, "a"), sim.timeout_with(3.0, "b"), sim.timeout_with(2.0, "c"));
    let (value, now) = run_waiter(&sim, sim.all_of(set));
    assert_eq!(value.unwrap(), ("a", "b", "c"));
    assert_eq!(now, 3.0);
}

#[test]
fn any_of_triggers_on_the_first_event() {
    let sim = Sim::new();
    let (value, now) = run_waiter(&sim, sim.any_of((sim.timeout_with(2.0, "slow"), sim.timeout_with(1.0, "fast"))));
    assert_eq!(value.unwrap(), (None, Some("fast")));
    assert_eq!(now, 1.0);
}

#[test]
fn any_of_holds_every_event_processed_by_the_time_it_triggered() {
    let sim = Sim::new();
    let (a, b) = (sim.event::<i32>(), sim.event::<i32>());
    a.succeed(1);
    b.succeed(2);
    sim.run();
    let pending = sim.event::<i32>();
    let (value, _) = run_waiter(&sim, sim.any_of((a, pending, b)));
    assert_eq!(value.unwrap(), (Some(1), None, Some(2)));
}

#[test]
fn any_of_leaves_out_events_processed_after_it_triggered() {
    // Both timeouts are due at 1; the condition triggers on the first, and the
    // second is processed before the condition is.
    let sim = Sim::new();
    let (value, now) = run_waiter(&sim, sim.any_of((sim.timeout_with(1.0, 'x'), sim.timeout_with(1.0, 'y'))));
    assert_eq!(value.unwrap(), (Some('x'), None));
    assert_eq!(now, 1.0);
}

#[test]
fn an_empty_condition_succeeds_at_once() {
    let sim = Sim::starting_at(4.0);
    let (value, now) = run_waiter(&sim, sim.all_of(Vec::<dse::Event<()>>::new()));
    assert_eq!(value.unwrap(), Vec::<()>::new());
    assert_eq!(now, 4.0);
    let (value, now) = run_waiter(&sim, sim.any_of(Vec::<dse::Event<()>>::new()));
    assert_eq!(value.unwrap(), Vec::<Option<()>>::new());
    assert_eq!(now, 4.0);
}

#[test]
fn vec_conditions_report_each_element() {
    let sim = Sim::new();
    let events: Vec<_> = [3.0, 1.0, 2.0].iter().map(|&d| sim.timeout_with(d, d as i32)).collect();
    let (value, now) = run_waiter(&sim, sim.any_of(events.clone()));
    assert_eq!(value.unwrap(), [None, Some(1), None]);
    assert_eq!(now, 1.0);
    let (value, now) = run_waiter(&sim, sim.all_of(events));
    assert_eq!(value.unwrap(), [3, 1, 2]);
    assert_eq!(now, 3.0);
}

#[test]
fn a_failing_event_fails_the_condition_and_counts_as_handled() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    let (s, e) = (sim.clone(), ev.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        e.fail(Boom("x"));
        Ok(())
    });
    let (value, now) = run_waiter(&sim, sim.all_of((sim.timeout(5.0), ev)));
    assert_eq!(value.unwrap_err().downcast_ref::<Boom>(), Some(&Boom("x")));
    assert_eq!(now, 1.0);
}

#[test]
fn an_already_failed_event_fails_a_new_condition() {
    let sim = Sim::new();
    let ev = sim.event::<()>();
    ev.fail(Boom("old"));
    ev.defuse();
    sim.run();
    let s = sim.clone();
    let p = sim.process(async move {
        let r = s.any_of((s.timeout(1.0), ev)).await;
        Ok((r.unwrap_err().downcast_ref::<Boom>().cloned(), s.now()))
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), (Some(Boom("old")), 0.0));
}

#[test]
fn a_failure_after_any_of_triggered_is_not_swallowed() {
    let sim = Sim::new();
    let late = sim.event::<()>();
    let (s, l) = (sim.clone(), late.clone());
    sim.process(async move {
        s.wait(2.0).await?;
        l.fail(Boom("late"));
        Ok(())
    });
    let s = sim.clone();
    sim.process(async move {
        s.any_of((s.timeout(1.0), &late)).await?;
        Ok(())
    });
    assert!(panic_message(|| sim.run()).contains("late"));
}

#[test]
fn nested_conditions_report_the_inner_value() {
    let sim = Sim::new();
    let inner = sim.any_of((sim.timeout_with(1.0, "a"), sim.timeout_with(5.0, "b")));
    let (value, now) = run_waiter(&sim, sim.all_of((inner, sim.timeout_with(2.0, "c"))));
    assert_eq!(value.unwrap(), ((Some("a"), None), "c"));
    assert_eq!(now, 2.0);
}

#[test]
fn a_condition_over_processes_gets_their_return_values() {
    let sim = Sim::new();
    let child = |delay: f64, result: &'static str| {
        let s = sim.clone();
        sim.process(async move {
            s.wait(delay).await?;
            Ok(result)
        })
    };
    let (p, q) = (child(3.0, "p"), child(1.0, "q"));
    let (value, now) = run_waiter(&sim, sim.all_of((p, q)));
    assert_eq!(value.unwrap(), ("p", "q"));
    assert_eq!(now, 3.0);
}

#[test]
fn a_condition_may_borrow_its_events() {
    let sim = Sim::new();
    let s = sim.clone();
    let p = sim.process(async move {
        let (a, b) = (s.timeout_with(1.0, 10), s.timeout_with(2.0, 20));
        let first = s.any_of((&a, &b)).await?;
        let both = s.all_of((&a, &b)).await?;
        Ok((first, both, s.now()))
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), ((Some(10), None), (10, 20), 2.0));
}

#[test]
fn a_condition_over_another_simulations_event_panics() {
    let (sim, other) = (Sim::new(), Sim::new());
    let foreign = other.event::<()>();
    assert!(panic_message(|| drop(sim.all_of((sim.event::<()>(), foreign)))).contains("belong to its simulation"));
}

#[test]
fn waiters_on_an_event_a_decided_condition_watched_resume_in_order() {
    let sim = Sim::new();
    let early = sim.timeout(1.0);
    let later = sim.event::<u32>();
    let seen = Log::new();
    let (s, l) = (sim.clone(), seen.clone());
    let lt = later.clone();
    sim.process(async move {
        // Decided by `early`, so its watch on `later` is left behind, stale.
        s.any_of((&early, &lt)).await?;
        l.push(("cond", s.now()));
        Ok(())
    });
    for name in ["p1", "p2", "p3"] {
        let (s, l, lt) = (sim.clone(), seen.clone(), later.clone());
        sim.process(async move {
            s.wait(2.0).await?;
            lt.await?;
            l.push((name, s.now()));
            Ok(())
        });
    }
    let s = sim.clone();
    sim.process(async move {
        s.wait(3.0).await?;
        later.succeed(7);
        Ok(())
    });
    sim.run();
    assert_eq!(seen.get(), [("cond", 1.0), ("p1", 3.0), ("p2", 3.0), ("p3", 3.0)]);
}
