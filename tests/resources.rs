mod common;

use common::{Boom, Log, at, panic_message};
use dse::{Error, PreemptiveResource, PriorityResource, Resource, Sim};

/// A customer that arrives, holds a slot for `hold`, and logs when it starts and ends.
fn customer<N: Clone + 'static>(
    sim: &Sim,
    request: impl Fn() -> dse::Request + 'static,
    name: N,
    arrive: f64,
    hold: f64,
    log: &Log<(N, &'static str, f64)>,
) {
    let (s, l) = (sim.clone(), log.clone());
    sim.process(async move {
        s.wait(arrive).await?;
        {
            let _slot = request().await?;
            l.push((name.clone(), "start", s.now()));
            s.wait(hold).await?;
        }
        l.push((name, "end", s.now()));
        Ok(())
    });
}

fn starts<N: Clone>(log: &Log<(N, &'static str, f64)>) -> Vec<(N, f64)> {
    log.get().into_iter().filter(|e| e.1 == "start").map(|e| (e.0, e.2)).collect()
}

#[test]
fn slots_are_granted_in_request_order_up_to_capacity() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 2);
    let log = Log::new();
    for i in 0..4 {
        let r = res.clone();
        customer(&sim, move || r.request(), i, i as f64, 5.0, &log);
    }
    sim.run();
    assert_eq!(starts(&log), [(0, 0.0), (1, 1.0), (2, 5.0), (3, 6.0)]);
    assert_eq!(sim.now(), 11.0);
    assert_eq!(res.count(), 0);
}

#[test]
fn count_and_queue_len_describe_the_resource() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 2);
    let mut reqs: Vec<_> = (0..4).map(|_| res.request()).collect();
    assert_eq!((res.capacity(), res.count(), res.queue_len()), (2, 2, 2));
    assert!(reqs[0].is_granted() && reqs[1].is_granted() && !reqs[2].is_granted());
    reqs.remove(0).release();
    assert_eq!((res.count(), res.queue_len()), (2, 1));
    assert!(reqs[1].is_granted());
}

#[test]
fn a_grant_is_processed_through_the_queue_at_the_current_time() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let seen = Log::new();
    let (s, l) = (sim.clone(), seen.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        let req = res.request();
        l.push(format!("{} {}", req.triggered(), req.processed()));
        (&req).await?;
        l.push(format!("granted at {}", s.now()));
        Ok(())
    });
    sim.run();
    assert_eq!(seen.get(), ["true false", "granted at 1"]);
}

#[test]
fn a_release_hands_the_slot_to_the_next_waiter_at_the_same_time() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let (s, r, l) = (sim.clone(), res.clone(), log.clone());
    sim.process(async move {
        let req = r.request().await?;
        s.wait(3.0).await?;
        req.release();
        l.push(("released", s.now()));
        Ok(())
    });
    let (s, l) = (sim.clone(), log.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        let _req = res.request().await?;
        l.push(("waiter", s.now()));
        Ok(())
    });
    sim.run();
    assert_eq!(log.get(), [("released", 3.0), ("waiter", 3.0)]);
}

#[test]
fn a_failing_process_releases_its_slot_before_it_fails() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let (s, r, l) = (sim.clone(), res.clone(), log.clone());
    sim.process(async move {
        let s2 = s.clone();
        let failing = s.process(async move {
            let _slot = r.request().await?;
            s2.wait(2.0).await?;
            Err::<(), _>(Error::failed(Boom("x")))
        });
        if failing.await.is_err() {
            l.push(("failed", "", s.now()));
        }
        Ok(())
    });
    let r = res.clone();
    customer(&sim, move || r.request(), "next", 1.0, 1.0, &log);
    sim.run();
    // The release inside the failing process queues next's grant before the failure.
    assert_eq!(log.get(), [("next", "start", 2.0), ("failed", "", 2.0), ("next", "end", 3.0)]);
}

#[test]
fn an_interrupt_while_holding_releases_the_slot() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let (s, r, l) = (sim.clone(), res.clone(), log.clone());
    let holder = sim.process(async move {
        let held = async {
            let _slot = r.request().await?;
            s.wait(10.0).await?;
            Ok::<(), Error>(())
        };
        if held.await.is_err() {
            l.push(("interrupted", "", s.now()));
        }
        Ok(())
    });
    at(&sim, 4.0, move || holder.interrupt());
    let r = res.clone();
    customer(&sim, move || r.request(), "next", 1.0, 1.0, &log);
    sim.run();
    assert_eq!(log.get(), [("interrupted", "", 4.0), ("next", "start", 4.0), ("next", "end", 5.0)]);
}

#[test]
fn an_interrupt_while_waiting_withdraws_the_request() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let queues = Log::new();
    let r = res.clone();
    customer(&sim, move || r.request(), "holder", 0.0, 10.0, &log);
    let (s, r, l, q) = (sim.clone(), res.clone(), log.clone(), queues.clone());
    let impatient = sim.process(async move {
        s.wait(1.0).await?;
        match r.request().await {
            Ok(_slot) => l.push(("impatient", "start", s.now())),
            Err(_) => q.push(r.queue_len()),
        }
        Ok(())
    });
    at(&sim, 2.0, move || impatient.interrupt());
    let r = res.clone();
    customer(&sim, move || r.request(), "later", 3.0, 1.0, &log);
    sim.run();
    assert_eq!(queues.get(), [0]);
    assert_eq!(starts(&log), [("holder", 0.0), ("later", 10.0)]);
}

#[test]
fn reneging_with_any_of_withdraws_the_request() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let r = res.clone();
    customer(&sim, move || r.request(), "holder", 0.0, 5.0, &log);
    let (s, r, l) = (sim.clone(), res.clone(), log.clone());
    sim.process(async move {
        s.wait(0.5).await?;
        let req = r.request();
        let (got, _) = s.any_of((&req, s.timeout(2.0))).await?;
        if got.is_none() {
            req.release();
            l.push(("reneged", "", s.now()));
            assert_eq!(r.queue_len(), 1);
            return Ok(());
        }
        l.push(("served", "", s.now()));
        Ok(())
    });
    let r = res.clone();
    customer(&sim, move || r.request(), "patient", 1.0, 1.0, &log);
    sim.run();
    let others: Vec<_> = log.get().into_iter().filter(|e| e.0 != "holder").collect();
    assert_eq!(others, [("reneged", "", 2.5), ("patient", "start", 5.0), ("patient", "end", 6.0)]);
}

#[test]
fn releasing_a_request_granted_at_the_renege_time_returns_the_slot() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let log = Log::new();
    let left = Log::new();
    let r = res.clone();
    customer(&sim, move || r.request(), "holder", 0.0, 3.0, &log);
    let (s, r, l) = (sim.clone(), res.clone(), left.clone());
    sim.process(async move {
        s.wait(0.5).await?;
        let req = r.request();
        let (_, got) = s.any_of((s.timeout(2.5), &req)).await?; // the slot frees at 3 as well
        if got.is_none() {
            assert!(req.is_granted()); // granted but not yet processed
            req.release();
        }
        l.push((s.now(), r.count()));
        Ok(())
    });
    let r = res.clone();
    customer(&sim, move || r.request(), "next", 1.0, 1.0, &log);
    sim.run();
    assert_eq!(left.get(), [(3.0, 1)]);
    assert!(log.get().contains(&("next", "start", 3.0)));
}

#[test]
fn a_capacity_of_zero_panics() {
    let sim = Sim::new();
    assert!(panic_message(|| drop(Resource::new(&sim, 0))).contains("capacity"));
}

#[test]
fn many_withdrawn_requests_keep_fifo_order() {
    let sim = Sim::new();
    let res = Resource::new(&sim, 1);
    let holder = res.request();
    let mut kept = Vec::new();
    for i in 0..200 {
        let req = res.request();
        if i % 3 == 0 {
            kept.push((i, req));
        } // others drop, and so withdraw
    }
    assert_eq!(res.queue_len(), kept.len());
    holder.release();
    let mut served = Vec::new();
    while !kept.is_empty() {
        let pos = kept.iter().position(|(_, r)| r.is_granted()).expect("one is granted");
        let (i, req) = kept.remove(pos);
        served.push(i);
        req.release();
    }
    let expected: Vec<i32> = (0..200).filter(|i| i % 3 == 0).collect();
    assert_eq!(served, expected);
}

// --- PriorityResource --------------------------------------------------------

#[test]
fn a_priority_resource_serves_the_lowest_value_first_and_ties_in_request_order() {
    let sim = Sim::new();
    let res = PriorityResource::new(&sim, 1);
    let log = Log::new();
    let r = res.clone();
    customer(&sim, move || r.request(0.0), (-1, -1), 0.0, 10.0, &log);
    for (i, priority) in [2, 0, 1, 0, 2].into_iter().enumerate() {
        let r = res.clone();
        customer(&sim, move || r.request(priority as f64), (priority, i as i32), 1.0 + i as f64, 1.0, &log);
    }
    sim.run();
    let order: Vec<_> = starts(&log).into_iter().skip(1).map(|e| e.0).collect();
    assert_eq!(order, [(0, 1), (0, 3), (1, 2), (2, 0), (2, 4)]);
}

#[test]
fn a_nan_priority_panics() {
    let sim = Sim::new();
    let res = PriorityResource::new(&sim, 1);
    assert!(panic_message(|| drop(res.request(f64::NAN))).contains("nan"));
}

#[test]
fn many_withdrawn_requests_keep_priority_order() {
    let sim = Sim::new();
    let res = PriorityResource::new(&sim, 1);
    let holder = res.request(0.0);
    let mut kept = Vec::new();
    for i in 0..300 {
        let priority = ((i * 7) % 11) as f64;
        let req = res.request(priority);
        if i % 4 == 0 {
            kept.push((priority, i, req));
        }
    }
    let mut expected: Vec<(f64, i32)> = kept.iter().map(|k| (k.0, k.1)).collect();
    expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
    holder.release();
    let mut served = Vec::new();
    while !kept.is_empty() {
        let pos = kept.iter().position(|k| k.2.is_granted()).expect("one is granted");
        let (p, i, req) = kept.remove(pos);
        served.push((p, i));
        req.release();
    }
    assert_eq!(served, expected);
}

// --- PreemptiveResource ------------------------------------------------------

#[test]
fn preemption_interrupts_the_last_granted_user_of_the_worst_priority() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 2);
    let log = Log::new();
    let user = |name: &'static str, arrive: f64, priority: f64, hold: f64| {
        let (s, r, l) = (sim.clone(), res.clone(), log.clone());
        sim.process(async move {
            s.wait(arrive).await?;
            let _slot = r.request(priority, true).await?;
            match s.wait(hold).await {
                Ok(()) => l.push(format!("{name} done {}", s.now())),
                Err(i) => {
                    let p = i.preempted().unwrap();
                    l.push(format!("{name} preempted {} by={:?} since={} res={}", s.now(), p.by, p.usage_since, p.resource == r.id()));
                }
            }
            Ok(())
        })
    };
    user("u1", 0.0, 1.0, 10.0);
    user("u2", 1.0, 1.0, 10.0);
    let newcomer = user("new", 3.0, 0.0, 1.0);
    sim.run();
    assert_eq!(
        log.get(),
        [
            format!("u2 preempted 3 by={:?} since=1 res=true", Some(newcomer.id())),
            String::from("new done 4"),
            String::from("u1 done 10"),
        ]
    );
    assert_eq!(res.count(), 0);
}

#[test]
fn the_worst_user_is_the_one_with_the_highest_priority_value() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 2);
    let worse = res.request(2.0, true);
    let better = res.request(1.0, true);
    let urgent = res.request(0.0, true);
    assert!(worse.is_preempted());
    assert!(better.is_granted() && urgent.is_granted());
    worse.release(); // a no-op after preemption
    assert_eq!(res.count(), 2);
}

#[test]
fn preemption_needs_a_strictly_lower_priority_value() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    let holder = res.request(1.0, true);
    let same = res.request(1.0, true);
    assert!(holder.is_granted() && !same.is_granted());
    assert_eq!(res.queue_len(), 1);
}

#[test]
fn preempt_false_waits_but_is_served_by_priority() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    let holder = res.request(5.0, true);
    let polite = res.request(0.0, false);
    let other = res.request(3.0, false);
    assert!(holder.is_granted() && !polite.is_granted());
    holder.release();
    assert!(polite.is_granted() && !other.is_granted());
}

#[test]
fn a_preempted_process_can_request_again_and_finish_its_work() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    let log = Log::new();
    let job = |name: &'static str, arrive: f64, priority: f64, mut work: f64| {
        let (s, r, l) = (sim.clone(), res.clone(), log.clone());
        sim.process(async move {
            s.wait(arrive).await?;
            while work > 0.0 {
                let _slot = r.request(priority, true).await?;
                let start = s.now();
                match s.wait(work).await {
                    Ok(()) => work = 0.0,
                    Err(_) => {
                        work -= s.now() - start;
                        l.push((name, "preempted", s.now()));
                    }
                }
            }
            l.push((name, "done", s.now()));
            Ok(())
        });
    };
    job("low", 0.0, 1.0, 5.0);
    job("high", 2.0, 0.0, 2.0);
    sim.run();
    assert_eq!(log.get(), [("low", "preempted", 2.0), ("high", "done", 4.0), ("low", "done", 7.0)]);
}

#[test]
fn a_request_made_outside_any_process_can_be_preempted() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    let outside = res.request(1.0, true);
    let log = Log::new();
    let (s, r, l) = (sim.clone(), res.clone(), log.clone());
    sim.process(async move {
        let _slot = r.request(0.0, true).await?;
        l.push(s.now());
        Ok(())
    });
    sim.run();
    assert_eq!(log.get(), [0.0]);
    assert!(outside.is_preempted());
}

#[test]
fn preempted_by_is_none_for_a_request_made_outside_any_process() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    let causes = Log::new();
    let (s, r, c) = (sim.clone(), res.clone(), causes.clone());
    sim.process(async move {
        let _slot = r.request(1.0, true).await?;
        if let Err(i) = s.wait(10.0).await {
            c.push(*i.preempted().unwrap());
        }
        Ok(())
    });
    sim.run_until(1.0);
    let _urgent = res.request(0.0, true);
    sim.run();
    let got = causes.get();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].by, got[0].usage_since, got[0].resource), (None, 0.0, res.id()));
}

#[test]
fn dropping_the_simulation_releases_held_requests() {
    let sim = Sim::new();
    let res = PreemptiveResource::new(&sim, 1);
    for priority in [1.0, 2.0] {
        let (s, r) = (sim.clone(), res.clone());
        sim.process(async move {
            let _slot = r.request(priority, true).await?;
            s.wait(100.0).await?;
            Ok(())
        });
    }
    sim.run_until(1.0);
    assert_eq!((res.count(), res.queue_len()), (1, 1));
    drop(sim);
    assert_eq!((res.count(), res.queue_len()), (0, 0));
}
