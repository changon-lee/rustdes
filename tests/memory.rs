//! Process futures that stress how the engine holds them: futures the
//! task pool does not serve.

use std::cell::RefCell;
use std::rc::Rc;

use dse::Sim;

#[test]
fn a_process_too_big_for_the_pool_runs_and_returns() {
    let sim = Sim::new();
    let s = sim.clone();
    let p = sim.process(async move {
        let mut buf = [0u8; 5000]; // held across waits: a future over 4096 bytes
        s.wait(1.0).await?;
        buf[4999] = 7;
        s.wait(1.0).await?;
        Ok(buf.iter().map(|&b| b as u32).sum::<u32>())
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), 7);
    assert_eq!(sim.now(), 2.0);
}

#[test]
fn an_unfinished_process_too_big_for_the_pool_is_dropped_with_its_simulation() {
    let dropped = Rc::new(RefCell::new(false));
    struct Flag(Rc<RefCell<bool>>);
    impl Drop for Flag {
        fn drop(&mut self) {
            *self.0.borrow_mut() = true;
        }
    }
    let sim = Sim::new();
    let (s, flag) = (sim.clone(), Flag(dropped.clone()));
    sim.process(async move {
        let _flag = flag;
        let buf = [1u8; 5000];
        s.wait(10.0).await?;
        Ok(buf[0])
    });
    sim.run_until(5.0);
    drop(sim);
    assert!(*dropped.borrow());
}

#[test]
fn an_unpin_future_too_big_for_the_pool_runs_and_returns() {
    let sim = Sim::new();
    let p = sim.process(std::future::ready(Ok::<_, dse::Error>([5u8; 5000])));
    sim.run();
    assert_eq!(p.value().unwrap().unwrap()[4999], 5);
}

/// A zero-sized future that finishes on its first poll.
struct Done;

impl std::future::Future for Done {
    type Output = Result<u8, dse::Error>;
    fn poll(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        std::task::Poll::Ready(Ok(9))
    }
}

#[test]
fn zero_sized_futures_run_as_processes() {
    let sim = Sim::new();
    let done = sim.process(Done);
    sim.process(std::future::pending::<Result<(), dse::Error>>()); // never finishes
    sim.run();
    assert_eq!(done.value().unwrap().unwrap(), 9);
    drop(sim); // drops the pending one
}

#[repr(align(64))]
#[derive(Clone, Copy)]
struct Line([u8; 64]);

#[test]
fn an_over_aligned_process_gets_aligned_memory() {
    let sim = Sim::new();
    let s = sim.clone();
    let p = sim.process(async move {
        let line = Line([3; 64]);
        s.wait(1.0).await?;
        let aligned = (&line as *const Line as usize) % 64 == 0;
        Ok((aligned, line.0[63]))
    });
    sim.run();
    assert_eq!(p.value().unwrap().unwrap(), (true, 3));
}
