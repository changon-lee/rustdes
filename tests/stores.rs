mod common;

use common::{Log, at, panic_message};
use dse::{Container, FilterStore, PriorityStore, Sim, Store};

/// Spawn a process that awaits `op` and logs (name, time, value).
macro_rules! waiting {
    ($sim:expr, $op:expr, $name:expr, $log:expr) => {{
        let (s, l, op) = ($sim.clone(), $log.clone(), $op);
        $sim.process(async move {
            let v = op.await?;
            l.push(($name, s.now(), v));
            Ok(())
        });
    }};
}

/// An item that cannot be compared, like many real payloads.
#[derive(Debug, Clone, PartialEq)]
struct Opaque(&'static str);

// --- Store -------------------------------------------------------------------

#[test]
fn gets_take_items_in_put_order() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let puts: Vec<_> = ["a", "b", "c"].into_iter().map(|i| store.put(i)).collect();
    assert_eq!(store.items(), ["a", "b", "c"]);
    let log = Log::new();
    waiting!(sim, store.get(), "get", log);
    sim.run();
    assert_eq!(log.get(), [("get", 0.0, "a")]);
    assert_eq!(store.items(), ["b", "c"]);
    drop(puts);
}

#[test]
fn puts_and_gets_are_served_at_once_and_processed_through_the_queue() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let put = store.put("x");
    let get = store.get();
    assert!(put.triggered() && !put.processed() && get.triggered() && !get.processed());
    sim.run();
    assert!(put.processed() && get.processed());
    assert_eq!(sim.run_until_event(&get).unwrap(), "x");
}

#[test]
fn a_put_served_at_once_resumes_its_putter_in_queue_order() {
    // The put is processed (and its putter resumed) after the entries queued
    // at that time before it, and before the ones queued after it.
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let log = Log::new();
    let (first, second) = (sim.event::<()>(), sim.event::<()>());
    for (name, ev) in [("waiter on first", first.clone()), ("waiter on second", second.clone())] {
        let (s, l) = (sim.clone(), log.clone());
        sim.process(async move {
            ev.await?;
            l.push((name, s.now()));
            Ok(())
        });
    }
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        first.succeed(()); // queued before the put
        st.put(1).await?;
        l.push(("putter, first put", s.now()));
        st.put(2).await?; // nothing queued before it: no wait for others
        l.push(("putter, second put", s.now()));
        second.succeed(()); // queued after the put
        Ok(())
    });
    sim.run();
    assert_eq!(
        log.get(),
        [("waiter on first", 1.0), ("putter, first put", 1.0), ("putter, second put", 1.0), ("waiter on second", 1.0)]
    );
}

#[test]
fn step_stops_between_a_put_served_at_once_and_its_putter() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let log = Log::new();
    let (st, l) = (store.clone(), log.clone());
    sim.process(async move {
        st.put(1).await?;
        l.push("resumed");
        Ok(())
    });
    assert!(sim.step()); // the process starts, puts, and waits for the put
    assert_eq!(store.len(), 1);
    assert!(log.get().is_empty());
    assert_eq!(sim.peek(), 0.0); // the put's processing is still queued
    assert!(sim.step());
    assert_eq!(log.get(), ["resumed"]);
}

#[test]
fn waiting_gets_are_served_in_call_order() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let log = Log::new();
    for i in 0..3 {
        let (s2, st, l) = (sim.clone(), store.clone(), log.clone());
        at(&sim, i as f64, move || waiting!(s2, st.get(), i, l));
    }
    for (t, item) in [(3.0, "x"), (4.0, "y"), (5.0, "z")] {
        let st = store.clone();
        at(&sim, t, move || st.put(item).cancel()); // served at once: cancel does nothing
    }
    sim.run();
    assert_eq!(log.get(), [(0, 3.0, "x"), (1, 4.0, "y"), (2, 5.0, "z")]);
}

#[test]
fn waiting_puts_are_served_in_call_order_once_there_is_room() {
    let sim = Sim::new();
    let store = Store::new(&sim, 2);
    let log = Log::new();
    let _a = store.put("a");
    let _b = store.put("b");
    waiting!(sim, store.put("c"), "c", log);
    let (s2, st, l) = (sim.clone(), store.clone(), log.clone());
    at(&sim, 1.0, move || waiting!(s2, st.put("d"), "d", l));
    for t in [3.0, 4.0] {
        let (s2, st) = (sim.clone(), store.clone());
        at(&sim, t, move || {
            s2.process(async move {
                st.get().await?;
                Ok(())
            });
        });
    }
    sim.run();
    assert_eq!(log.get(), [("c", 3.0, ()), ("d", 4.0, ())]);
    assert_eq!(store.items(), ["c", "d"]);
}

#[test]
fn a_store_capacity_of_zero_panics() {
    let sim = Sim::new();
    assert_eq!(Store::<i32>::unbounded(&sim).capacity(), usize::MAX);
    assert_eq!(Store::<i32>::new(&sim, 3).capacity(), 3);
    assert!(panic_message(|| drop(Store::<i32>::new(&sim, 0))).contains("capacity"));
}

#[test]
fn a_cancelled_get_leaves_the_item_for_the_next_getter() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let first = store.get();
    let second = store.get();
    first.cancel();
    let _put = store.put("x");
    assert_eq!(sim.run_until_event(&second).unwrap(), "x");
}

#[test]
fn a_cancelled_put_never_adds_its_item() {
    let sim = Sim::new();
    let store = Store::new(&sim, 1);
    let _a = store.put("a");
    let blocked = store.put("b");
    assert!(!blocked.triggered());
    blocked.cancel();
    let got = store.get();
    assert_eq!(sim.run_until_event(&got).unwrap(), "a");
    assert!(store.is_empty());
}

#[test]
fn an_interrupted_get_is_withdrawn() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let log = Log::new();
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    let consumer = sim.process(async move {
        if st.get().await.is_err() {
            l.push(s.now());
        }
        Ok(())
    });
    at(&sim, 1.0, move || consumer.interrupt());
    let st = store.clone();
    at(&sim, 2.0, move || st.put("x").cancel());
    sim.run();
    assert_eq!(log.get(), [1.0]);
    assert_eq!(store.items(), ["x"]);
}

#[test]
fn many_cancelled_gets_keep_call_order() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    let mut kept = Vec::new();
    for i in 0..200 {
        let get = store.get();
        if i % 3 == 0 {
            kept.push(get);
        }
    }
    for i in 0..kept.len() {
        store.put(i).cancel();
    }
    sim.run();
    let got: Vec<usize> = kept.iter().map(|g| sim.run_until_event(g).unwrap()).collect();
    assert_eq!(got, (0..kept.len()).collect::<Vec<_>>());
}

#[test]
fn a_gets_item_moves_out_on_first_read() {
    let sim = Sim::new();
    let store = Store::unbounded(&sim);
    store.put(String::from("only")).cancel();
    let get = store.get();
    assert_eq!(sim.run_until_event(&get).unwrap(), "only");
    assert!(panic_message(|| drop(sim.run_until_event(&get))).contains("already taken"));
}

#[test]
fn dropping_the_simulation_withdraws_blocked_ops_and_drops_their_items() {
    let marker = std::rc::Rc::new(());
    {
        let sim = Sim::new();
        let store = Store::new(&sim, 1);
        let (st, m) = (store.clone(), marker.clone());
        sim.process::<(), _>(async move {
            loop {
                st.put(m.clone()).await?;
            }
        });
        sim.run();
        assert!(std::rc::Rc::strong_count(&marker) > 1);
    }
    assert_eq!(std::rc::Rc::strong_count(&marker), 1);
}

// --- FilterStore -------------------------------------------------------------

fn is_even(x: &i32) -> bool {
    x % 2 == 0
}

#[test]
fn a_filtered_get_takes_the_first_matching_item() {
    let sim = Sim::new();
    let store = FilterStore::unbounded(&sim);
    for i in [1, 2, 3, 4] {
        store.put(i).cancel();
    }
    let get = store.get_filtered(is_even);
    assert_eq!(store.items(), [1, 3, 4]);
    assert_eq!(sim.run_until_event(&get).unwrap(), 2);
    let any = store.get();
    assert_eq!(sim.run_until_event(&any).unwrap(), 1);
}

#[test]
fn a_getter_without_a_match_does_not_hold_back_later_getters() {
    let sim = Sim::new();
    let store = FilterStore::unbounded(&sim);
    let log = Log::new();
    waiting!(sim, store.get_filtered(|x: &i32| *x > 10), "big", log);
    waiting!(sim, store.get(), "any", log);
    let st = store.clone();
    at(&sim, 1.0, move || st.put(5).cancel());
    let st = store.clone();
    at(&sim, 2.0, move || st.put(20).cancel());
    sim.run();
    assert_eq!(log.get(), [("any", 1.0, 5), ("big", 2.0, 20)]);
}

#[test]
fn matching_getters_are_served_in_call_order() {
    let sim = Sim::new();
    let store = FilterStore::unbounded(&sim);
    let log = Log::new();
    waiting!(sim, store.get_filtered(is_even), "first", log);
    waiting!(sim, store.get_filtered(is_even), "second", log);
    for (t, item) in [(1.0, 1), (2.0, 2), (3.0, 4)] {
        let st = store.clone();
        at(&sim, t, move || st.put(item).cancel());
    }
    sim.run();
    assert_eq!(log.get(), [("first", 2.0, 2), ("second", 3.0, 4)]);
    assert_eq!(store.items(), [1]);
}

#[test]
fn filter_store_puts_wait_for_room() {
    let sim = Sim::new();
    let store = FilterStore::new(&sim, 1);
    let log = Log::new();
    store.put(1).cancel();
    let put_log = Log::new();
    waiting!(sim, store.put(2), "put", put_log);
    waiting!(sim, store.get_filtered(is_even), "even", log);
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        let v = st.get().await?;
        l.push(("any", s.now(), v));
        Ok(())
    });
    sim.run();
    // Taking 1 makes room for 2, which the waiting even-getter takes, all at t=1.
    assert_eq!(log.get(), [("any", 1.0, 1), ("even", 1.0, 2)]);
    assert_eq!(put_log.get(), [("put", 1.0, ())]);
}

#[test]
fn a_cancelled_filtered_get_takes_nothing() {
    let sim = Sim::new();
    let store = FilterStore::unbounded(&sim);
    store.get_filtered(is_even).cancel();
    store.put(2).cancel();
    sim.run();
    assert_eq!(store.items(), [2]);
}

// --- PriorityStore -----------------------------------------------------------

#[test]
fn a_priority_get_takes_the_lowest_priority_then_the_earliest_put() {
    let sim = Sim::new();
    let store = PriorityStore::unbounded(&sim);
    for (name, priority) in [("a", 2.0), ("b", 0.0), ("c", 2.0), ("d", 0.0), ("e", 1.5)] {
        store.put(Opaque(name), priority).cancel();
    }
    assert_eq!(store.items(), ["b", "d", "e", "a", "c"].map(Opaque));
    let gets: Vec<_> = (0..5).map(|_| store.get()).collect();
    let got: Vec<_> = gets.iter().map(|g| sim.run_until_event(g).unwrap().0).collect();
    assert_eq!(got, ["b", "d", "e", "a", "c"]);
}

#[test]
fn equal_priorities_keep_put_order() {
    let sim = Sim::new();
    let store = PriorityStore::unbounded(&sim);
    for name in ["0", "1", "2", "3", "4"] {
        store.put(Opaque(name), 0.0).cancel();
    }
    let gets: Vec<_> = (0..5).map(|_| store.get()).collect();
    let got: Vec<_> = gets.iter().map(|g| sim.run_until_event(g).unwrap().0).collect();
    assert_eq!(got, ["0", "1", "2", "3", "4"]);
}

#[test]
fn a_priority_store_hands_a_new_item_to_a_waiting_getter() {
    let sim = Sim::new();
    let store = PriorityStore::unbounded(&sim);
    let log = Log::new();
    waiting!(sim, store.get(), "get", log);
    let st = store.clone();
    at(&sim, 2.0, move || st.put("x", 7.0).cancel());
    sim.run();
    assert_eq!(log.get(), [("get", 2.0, "x")]);
}

#[test]
fn priority_store_puts_wait_in_call_order_not_priority_order() {
    let sim = Sim::new();
    let store = PriorityStore::new(&sim, 1);
    let log = Log::new();
    store.put("first", 9.0).cancel();
    waiting!(sim, store.put("late", 5.0), "late", log);
    let (s2, st, l) = (sim.clone(), store.clone(), log.clone());
    at(&sim, 1.0, move || waiting!(s2, st.put("urgent", 0.0), "urgent", l));
    let (s2, st) = (sim.clone(), store.clone());
    at(&sim, 2.0, move || {
        s2.process(async move {
            st.get().await?;
            Ok(())
        });
    });
    sim.run();
    assert_eq!(log.get(), [("late", 2.0, ())]);
    assert_eq!(store.items(), ["late"]);
}

#[test]
fn a_nan_store_priority_panics() {
    let sim = Sim::new();
    let store = PriorityStore::unbounded(&sim);
    assert!(panic_message(|| drop(store.put("x", f64::NAN))).contains("nan"));
}

// --- Container ---------------------------------------------------------------

#[test]
fn put_and_get_change_the_level_at_once() {
    let sim = Sim::new();
    let tank = Container::new(&sim, 10.0, 5.0);
    let get = tank.get(3.0);
    assert_eq!(tank.level(), 2.0);
    let put = tank.put(4.0);
    assert_eq!(tank.level(), 6.0);
    assert!(get.triggered() && !get.processed() && put.triggered());
    assert_eq!(sim.run_until_event(&get).unwrap(), 3.0);
}

#[test]
fn an_unbounded_container() {
    let sim = Sim::new();
    let tank = Container::new(&sim, f64::INFINITY, 0.0);
    assert_eq!((tank.capacity(), tank.level()), (f64::INFINITY, 0.0));
    assert!(tank.put(1e300).triggered());
}

#[test]
fn a_get_waits_until_the_level_holds_the_amount() {
    let sim = Sim::new();
    let tank = Container::new(&sim, f64::INFINITY, 0.0);
    let log = Log::new();
    waiting!(sim, tank.get(5.0), "get", log);
    for t in [1.0, 2.0, 3.0] {
        let c = tank.clone();
        at(&sim, t, move || c.put(2.0).cancel());
    }
    sim.run();
    assert_eq!(log.get(), [("get", 3.0, 5.0)]);
    assert_eq!(tank.level(), 1.0);
}

#[test]
fn a_put_waits_until_the_amount_fits() {
    let sim = Sim::new();
    let tank = Container::new(&sim, 10.0, 8.0);
    let log = Log::new();
    waiting!(sim, tank.put(5.0), "put", log);
    let c = tank.clone();
    at(&sim, 2.0, move || c.get(4.0).cancel());
    sim.run();
    assert_eq!(log.get(), [("put", 2.0, ())]);
    assert_eq!(tank.level(), 9.0);
}

#[test]
fn a_waiting_get_holds_back_later_gets() {
    let sim = Sim::new();
    let tank = Container::new(&sim, f64::INFINITY, 0.0);
    let log = Log::new();
    waiting!(sim, tank.get(10.0), "big", log);
    let (s2, c, l) = (sim.clone(), tank.clone(), log.clone());
    at(&sim, 1.0, move || waiting!(s2, c.get(1.0), "small", l));
    for (t, amount) in [(2.0, 5.0), (3.0, 5.0), (4.0, 1.0)] {
        let c = tank.clone();
        at(&sim, t, move || c.put(amount).cancel());
    }
    sim.run();
    assert_eq!(log.get(), [("big", 3.0, 10.0), ("small", 4.0, 1.0)]);
    assert_eq!(tank.level(), 0.0);
}

#[test]
fn a_waiting_put_holds_back_later_puts() {
    let sim = Sim::new();
    let tank = Container::new(&sim, 10.0, 10.0);
    let log = Log::new();
    waiting!(sim, tank.put(8.0), "big", log);
    let (s2, c, l) = (sim.clone(), tank.clone(), log.clone());
    at(&sim, 1.0, move || waiting!(s2, c.put(1.0), "small", l));
    for (t, amount) in [(2.0, 1.0), (3.0, 8.0)] {
        let c = tank.clone();
        at(&sim, t, move || c.get(amount).cancel());
    }
    sim.run();
    assert_eq!(log.get(), [("big", 3.0, ()), ("small", 3.0, ())]);
    assert_eq!(tank.level(), 10.0);
}

#[test]
fn cancelling_the_waiting_head_lets_the_next_one_through() {
    let sim = Sim::new();
    let tank = Container::new(&sim, f64::INFINITY, 5.0);
    let big = tank.get(10.0);
    let small = tank.get(1.0);
    assert!(!small.triggered());
    big.cancel();
    assert!(small.triggered());
    assert_eq!(tank.level(), 4.0);
}

#[test]
fn a_get_that_lost_a_race_is_withdrawn() {
    let sim = Sim::new();
    let tank = Container::new(&sim, f64::INFINITY, 0.0);
    let log = Log::new();
    let (s, c, l) = (sim.clone(), tank.clone(), log.clone());
    sim.process(async move {
        let get = c.get(5.0);
        let (got, _) = s.any_of((&get, s.timeout(2.0))).await?;
        if got.is_none() {
            get.cancel();
            l.push(s.now());
        }
        Ok(())
    });
    let c = tank.clone();
    at(&sim, 3.0, move || c.put(5.0).cancel());
    sim.run();
    assert_eq!(log.get(), [2.0]);
    assert_eq!(tank.level(), 5.0);
}

#[test]
fn container_amounts_and_bounds_are_checked() {
    let sim = Sim::new();
    let tank = Container::new(&sim, 10.0, 0.0);
    for bad in [0.0, -1.0, f64::NAN, 11.0] {
        assert!(!panic_message(|| drop(tank.put(bad))).is_empty());
        assert!(!panic_message(|| drop(tank.get(bad))).is_empty());
    }
    for (capacity, init) in [(0.0, 0.0), (-1.0, 0.0), (f64::NAN, 0.0), (10.0, -1.0), (10.0, 11.0), (10.0, f64::NAN)] {
        assert!(!panic_message(|| drop(Container::new(&sim, capacity, init))).is_empty());
    }
}

// --- Operations served at once inside a run ---------------------------------
//
// Inside `run`, an operation served at once with nothing else queued at that
// time may go without an event until something needs one. These scenarios
// look at such operations every way a user can; stepping (which never skips
// an event) must see exactly the same.

fn served_at_once_scenario(sim: &Sim) -> (Log<String>, std::rc::Rc<std::cell::RefCell<Vec<dse::store::Put<i32>>>>) {
    let log = Log::new();
    let kept = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let store = Store::unbounded(sim);
    let tank = Container::new(sim, 10.0, 5.0);
    // A put looked at before its wait, then raced against an event queued after it.
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    sim.process(async move {
        s.wait(1.0).await?;
        let p = st.put(1);
        l.push(format!("put: triggered {} processed {}", p.triggered(), p.processed()));
        let e = s.event::<()>();
        e.succeed(());
        let (a, b) = s.any_of((&p, &e)).await?;
        l.push(format!("race at {}: put {:?} event {:?}", s.now(), a, b));
        l.push(format!("put processed {} event processed {}", p.processed(), e.processed()));
        Ok(())
    });
    // A get that is processed by the time a condition first looks at it.
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    sim.process(async move {
        s.wait(2.0).await?;
        st.put(7).await?;
        s.wait(1.0).await?;
        let g = st.get();
        l.push(format!("get: triggered {} processed {}", g.triggered(), g.processed()));
        s.wait(1.0).await?;
        l.push(format!("get later: processed {}", g.processed()));
        let (a, b) = s.any_of((&g, s.timeout(5.0))).await?;
        l.push(format!("late race at {}: get {:?} timeout {:?}", s.now(), a, b));
        Ok(())
    });
    // Container operations, raced the same way, and one awaited after a wait.
    let (s, c, l) = (sim.clone(), tank.clone(), log.clone());
    sim.process(async move {
        s.wait(5.0).await?;
        let g = c.get(2.0);
        let p = c.put(1.0);
        let e = s.event::<()>();
        e.succeed(());
        let (a, b, d) = s.all_of((&p, &e, &g)).await?;
        l.push(format!("tank race at {}: {:?} {:?} {:?} level {}", s.now(), a, b, d, c.level()));
        s.wait(1.0).await?;
        let g = c.get(1.0);
        s.wait(1.0).await?;
        l.push(format!("tank get: processed {} got {} at {}", g.processed(), g.await?, s.now()));
        Ok(())
    });
    // A put dropped unawaited, and one kept unawaited as the last act of the run.
    let (s, st, k) = (sim.clone(), store.clone(), kept.clone());
    sim.process(async move {
        s.wait(8.0).await?;
        drop(st.put(9));
        s.wait(12.0).await?;
        k.borrow_mut().push(st.put(10));
        Ok(())
    });
    // Watch the store from another process between the steps of the first
    // ones, at times when nothing else runs (so they can settle at once).
    let (s, st, l) = (sim.clone(), store.clone(), log.clone());
    sim.process(async move {
        s.wait(0.5).await?;
        for _ in 0..12 {
            l.push(format!("t={} store {:?}", s.now(), st.items()));
            s.wait(1.0).await?;
        }
        Ok(())
    });
    (log, kept)
}

#[test]
fn operations_served_at_once_look_the_same_run_or_stepped() {
    let run = Sim::new();
    let (run_log, run_kept) = served_at_once_scenario(&run);
    run.run();
    let stepped = Sim::new();
    let (step_log, step_kept) = served_at_once_scenario(&stepped);
    while stepped.step() {}
    assert_eq!(run_log.get(), step_log.get());
    let log = run_log.get();
    assert!(log.contains(&"put: triggered true processed false".to_string()), "{log:?}");
    assert!(log.contains(&"race at 1: put Some(()) event None".to_string()), "{log:?}");
    assert!(log.contains(&"get: triggered true processed false".to_string()), "{log:?}");
    assert!(log.contains(&"get later: processed true".to_string()), "{log:?}");
    assert!(log.contains(&"late race at 4: get Some(1) timeout None".to_string()), "{log:?}");
    assert!(log.contains(&"tank get: processed true got 1 at 7".to_string()), "{log:?}");
    for (sim, kept) in [(&run, run_kept), (&stepped, step_kept)] {
        let put = kept.borrow_mut().pop().unwrap();
        assert!(put.triggered() && put.processed());
        sim.run_until_event(&put).unwrap();
        assert!(put.processed());
    }
}
