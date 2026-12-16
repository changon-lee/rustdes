//! The eight workloads of bench/compare.py, on dse-rs, timed in-process.
//!
//!     bench --tables bench/data/tables.txt [--only clock,bank] [--reps 7] [--warmup 1]
//!           [--warmup-ms 0] [--style wait|timeout|both] [--profile FILE]
//!
//! Prints one JSON object per workload and style:
//!     {"workload": "clock", "style": "wait", "samples_ms": [...], "result": [now, count, checksum]}
//! A sample times building the model, running it, and computing the result,
//! like the SimPy side. The "wait" style waits with `sim.wait(d)`; the
//! "timeout" style awaits `sim.timeout(d)`, an event, like SimPy's source.

use std::cell::{Cell, RefCell};
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use dse::{Container, Error, Event, PreemptiveResource, Resource, Sim, Store};

/// With `--features count-allocs`, count allocations so a sample can report them.
#[cfg(feature = "count-allocs")]
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub static ALLOCS: AtomicU64 = AtomicU64::new(0);

    pub struct Counting;

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            ALLOCS.fetch_add(1, Relaxed);
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            ALLOCS.fetch_add(1, Relaxed);
            unsafe { System.realloc(p, l, n) }
        }
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;
}

fn allocs() -> u64 {
    #[cfg(feature = "count-allocs")]
    return counting::ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "count-allocs"))]
    0
}

/// `--profile FILE`: sample the main thread's instruction pointer from a helper
/// thread (suspend, read context, resume) while the workloads run, and write
/// one relative virtual address per line. bench/profile.py symbolizes them.
#[cfg(windows)]
mod sampler {
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    type Handle = *mut c_void;

    #[repr(C, align(16))]
    struct Context([u8; 1232]);

    unsafe extern "system" {
        fn GetCurrentThread() -> Handle;
        fn GetCurrentProcess() -> Handle;
        fn DuplicateHandle(sp: Handle, s: Handle, tp: Handle, t: *mut Handle, access: u32, inherit: i32, opts: u32) -> i32;
        fn SuspendThread(h: Handle) -> u32;
        fn ResumeThread(h: Handle) -> u32;
        fn GetThreadContext(h: Handle, ctx: *mut Context) -> i32;
        fn GetModuleHandleW(name: *const u16) -> Handle;
    }

    struct Send_(Handle);
    unsafe impl Send for Send_ {}

    pub struct Sampler {
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<Vec<usize>>>,
    }

    impl Sampler {
        pub fn start(interval: Duration) -> Sampler {
            let mut h: Handle = std::ptr::null_mut();
            unsafe { DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut h, 0, 0, 2) };
            let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
            let (stop, flag) = (Arc::new(AtomicBool::new(false)), Send_(h));
            let st = stop.clone();
            let thread = std::thread::spawn(move || {
                let flag = flag;
                let mut out = Vec::new();
                let mut ctx = Box::new(Context([0; 1232]));
                while !st.load(Ordering::Relaxed) {
                    let until = Instant::now() + interval;
                    while Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    unsafe {
                        if SuspendThread(flag.0) == u32::MAX {
                            break;
                        }
                        ctx.0[0x30..0x34].copy_from_slice(&0x0010_0001u32.to_le_bytes()); // CONTEXT_CONTROL
                        if GetThreadContext(flag.0, &mut *ctx) != 0 {
                            let rip = usize::from_le_bytes(ctx.0[0xF8..0x100].try_into().unwrap());
                            out.push(rip.wrapping_sub(base));
                        }
                        ResumeThread(flag.0);
                    }
                }
                out
            });
            Sampler { stop, thread: Some(thread) }
        }

        pub fn finish(mut self) -> Vec<usize> {
            self.stop.store(true, Ordering::Relaxed);
            self.thread.take().unwrap().join().unwrap()
        }
    }
}

struct Tables {
    bank_gaps: Vec<Vec<f64>>,
    bank_service: Vec<Vec<f64>>,
    job_gaps: Vec<f64>,
    job_work: Vec<f64>,
    job_priority: Vec<f64>,
    produce_gaps: Vec<Vec<f64>>,
    consume_work: Vec<f64>,
    tank_gaps: Vec<Vec<f64>>,
    tank_amounts: Vec<Vec<f64>>,
}

fn load(path: &str) -> &'static Tables {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
    let mut rows_of = std::collections::HashMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let name = it.next().unwrap().to_string();
        let rows: usize = it.next().unwrap().parse().unwrap();
        let cols: usize = it.next().unwrap().parse().unwrap();
        let flat: Vec<f64> = it.map(|v| v.parse().unwrap()).collect();
        assert_eq!(flat.len(), rows * cols, "{name}");
        rows_of.insert(name, flat.chunks(cols).map(|c| c.to_vec()).collect::<Vec<_>>());
    }
    let mut take = |name: &str| rows_of.remove(name).unwrap_or_else(|| panic!("table {name} missing"));
    let one = |mut v: Vec<Vec<f64>>| v.remove(0);
    Box::leak(Box::new(Tables {
        bank_gaps: take("bank_gaps"),
        bank_service: take("bank_service"),
        job_gaps: one(take("job_gaps")),
        job_work: one(take("job_work")),
        job_priority: one(take("job_priority")),
        produce_gaps: take("produce_gaps"),
        consume_work: one(take("consume_work")),
        tank_gaps: take("tank_gaps"),
        tank_amounts: take("tank_amounts"),
    }))
}

/// (final now, a count, a checksum), as the SimPy side returns them.
type Out = (f64, u64, f64);

/// Sum in order from 0, as Python 3.9's sum() does.
fn sum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let mut s = 0.0;
    for x in xs {
        s += x;
    }
    s
}

fn cells(n: usize) -> Rc<Vec<Cell<f64>>> {
    Rc::new((0..n).map(|_| Cell::new(f64::NAN)).collect())
}

fn filled(cells: &[Cell<f64>]) -> (u64, f64) {
    let n = cells.iter().filter(|c| !c.get().is_nan()).count() as u64;
    (n, sum(cells.iter().map(Cell::get)))
}

/// Wait `d` in the workload's style, as a `Result<(), Error>`.
macro_rules! pause {
    ($timeout:expr, $sim:expr, $d:expr) => {
        if $timeout { $sim.timeout($d).await } else { $sim.wait($d).await.map_err(Error::from) }
    };
}

// --- (a) clock: independent processes waiting fixed delays ---------------------
fn clock<const T: bool>(_: &'static Tables) -> Out {
    let sim = Sim::new();
    let finish = Rc::new(RefCell::new(Vec::new()));
    for i in 0..1000u32 {
        let (s, f) = (sim.clone(), finish.clone());
        sim.process(async move {
            let d = 1.0 + (i % 7) as f64 * 0.1;
            for _ in 0..300 {
                pause!(T, s, d)?;
            }
            f.borrow_mut().push(s.now());
            Ok(())
        });
    }
    sim.run();
    let f = finish.borrow();
    (sim.now(), f.len() as u64, sum(f.iter().copied()))
}

// --- (b) handoff: a waiter receives values through fresh events ----------------
fn handoff<const T: bool>(_: &'static Tables) -> Out {
    let sim = Sim::new();
    let totals = Rc::new(RefCell::new(Vec::new()));
    for _ in 0..200 {
        let slot: Rc<RefCell<Option<Event<u64>>>> = Rc::new(RefCell::new(None));
        let (s, b, tot) = (sim.clone(), slot.clone(), totals.clone());
        sim.process(async move {
            let mut total = 0u64;
            for _ in 0..750 {
                let ev = s.event::<u64>();
                *b.borrow_mut() = Some(ev.clone());
                total += ev.await?;
            }
            tot.borrow_mut().push(total);
            Ok(())
        });
        let (s, b) = (sim.clone(), slot);
        sim.process(async move {
            for k in 0..750u64 {
                pause!(T, s, 1.0)?;
                b.borrow().as_ref().unwrap().succeed(k);
            }
            Ok(())
        });
    }
    sim.run();
    let t = totals.borrow();
    (sim.now(), t.len() as u64, t.iter().sum::<u64>() as f64)
}

// --- (c) conditions: service races patience via any_of(timeout, event) ---------
fn race_delay(i: u64, j: u64) -> f64 {
    0.5 + ((i * 31 + j * 17) % 10) as f64 * 0.1
}

fn conditions<const T: bool>(_: &'static Tables) -> Out {
    let sim = Sim::new();
    let stats = Rc::new(Cell::new((0u64, 0u64)));
    for i in 0..500u64 {
        let slot: Rc<RefCell<Option<Event<u64>>>> = Rc::new(RefCell::new(None));
        let (s, sl, st) = (sim.clone(), slot.clone(), stats.clone());
        sim.process(async move {
            for _ in 0..200 {
                let served = s.event::<u64>();
                *sl.borrow_mut() = Some(served.clone());
                let (_, got) = s.any_of((s.timeout(0.95), &served)).await?;
                let (a, b) = st.get();
                if got.is_some() {
                    st.set((a + 1, b));
                } else {
                    st.set((a, b + 1));
                    (&served).await?;
                }
            }
            Ok(())
        });
        let (s, sl) = (sim.clone(), slot);
        sim.process(async move {
            for j in 0..200u64 {
                pause!(T, s, race_delay(i, j))?;
                sl.borrow().as_ref().unwrap().succeed(j);
            }
            Ok(())
        });
    }
    sim.run();
    let (a, b) = stats.get();
    (sim.now(), a, b as f64)
}

// --- (d) interrupts: a worker's long waits are cut short by an interrupter -----
fn interrupts<const T: bool>(_: &'static Tables) -> Out {
    let sim = Sim::new();
    let caught = Rc::new(RefCell::new(Vec::new()));
    for _ in 0..500 {
        let (s, c) = (sim.clone(), caught.clone());
        let worker = sim.process(async move {
            let mut n = 0u64;
            while n < 200 {
                match pause!(T, s, 100.0) {
                    Ok(()) => {}
                    Err(Error::Interrupted(_)) => n += 1,
                    Err(e) => return Err(e),
                }
            }
            c.borrow_mut().push(n);
            Ok(())
        });
        let s = sim.clone();
        sim.process(async move {
            for _ in 0..200 {
                pause!(T, s, 1.0)?;
                worker.interrupt();
            }
            Ok(())
        });
    }
    sim.run();
    let c = caught.borrow();
    (sim.now(), c.len() as u64, c.iter().sum::<u64>() as f64)
}

// --- (e) bank: customers queue for tellers, holding a Resource -----------------
fn bank<const T: bool>(t: &'static Tables) -> Out {
    let sim = Sim::new();
    let waits = cells(10 * 2000);
    for branch in 0..10 {
        let counter = Resource::new(&sim, 3);
        let (s, w) = (sim.clone(), waits.clone());
        sim.process(async move {
            let (gaps, services, base) = (&t.bank_gaps[branch], &t.bank_service[branch], branch * 2000);
            for i in 0..2000 {
                pause!(T, s, gaps[i])?;
                let (s2, c2, w2, service) = (s.clone(), counter.clone(), w.clone(), services[i]);
                s.process(async move {
                    let arrive = s2.now();
                    let _teller = c2.request().await?;
                    w2[base + i].set(s2.now() - arrive);
                    pause!(T, s2, service)?;
                    Ok(())
                });
            }
            Ok(())
        });
    }
    sim.run();
    let (n, total) = filled(&waits);
    (sim.now(), n, total)
}

// --- (f) jobs: mixed priorities on a PreemptiveResource ------------------------
fn jobs<const T: bool>(t: &'static Tables) -> Out {
    let sim = Sim::new();
    let machines = PreemptiveResource::new(&sim, 2);
    let done = cells(20000);
    let preempted = Rc::new(Cell::new(0u64));
    let (s, d, p) = (sim.clone(), done.clone(), preempted.clone());
    sim.process(async move {
        for i in 0..20000 {
            pause!(T, s, t.job_gaps[i])?;
            let (s2, m, d2, p2) = (s.clone(), machines.clone(), d.clone(), p.clone());
            s.process(async move {
                let (priority, mut remaining) = (t.job_priority[i], t.job_work[i]);
                loop {
                    let _slot = m.request(priority, priority == 0.0).await?;
                    let start = s2.now();
                    match pause!(T, s2, remaining) {
                        Ok(()) => {
                            d2[i].set(s2.now());
                            return Ok(());
                        }
                        Err(Error::Interrupted(_)) => {
                            remaining -= s2.now() - start;
                            p2.set(p2.get() + 1);
                        }
                        Err(e) => return Err(e),
                    }
                }
            });
        }
        Ok(())
    });
    sim.run();
    let (_, total) = filled(&done);
    (sim.now(), preempted.get(), total)
}

// --- (g) store: producers hand items to consumers through a bounded Store ------
fn store<const T: bool>(t: &'static Tables) -> Out {
    let sim = Sim::new();
    let shelf = Store::new(&sim, 5);
    let done = cells(10 * 2000);
    for p in 0..10 {
        let (s, sh) = (sim.clone(), shelf.clone());
        sim.process(async move {
            let gaps = &t.produce_gaps[p];
            for k in 0..2000 {
                pause!(T, s, gaps[k])?;
                sh.put(p * 2000 + k).await?;
            }
            Ok(())
        });
    }
    for _ in 0..10 {
        let (s, sh, d) = (sim.clone(), shelf.clone(), done.clone());
        sim.process::<(), _>(async move {
            loop {
                let item = sh.get().await?;
                pause!(T, s, t.consume_work[item])?;
                d[item].set(s.now());
            }
        });
    }
    sim.run();
    let (n, total) = filled(&done);
    (sim.now(), n, total)
}

// --- (h) tank: fillers and drainers share a Container --------------------------
fn tank<const T: bool>(t: &'static Tables) -> Out {
    let sim = Sim::new();
    let container = Container::new(&sim, 100.0, 50.0);
    let done = Rc::new(RefCell::new(Vec::new()));
    for pump in 0..10 {
        let (s, c) = (sim.clone(), container.clone());
        sim.process(async move {
            let (gaps, amounts) = (&t.tank_gaps[pump], &t.tank_amounts[pump]);
            for k in 0..2000 {
                pause!(T, s, gaps[k])?;
                c.put(amounts[k]).await?;
            }
            Ok(())
        });
        let (s, c, d) = (sim.clone(), container.clone(), done.clone());
        sim.process(async move {
            let (gaps, amounts) = (&t.tank_gaps[10 + pump], &t.tank_amounts[10 + pump]);
            for k in 0..2000 {
                pause!(T, s, gaps[k])?;
                c.get(amounts[k]).await?;
                d.borrow_mut().push(s.now());
            }
            Ok(())
        });
    }
    sim.run();
    let d = done.borrow();
    (sim.now(), d.len() as u64, sum(d.iter().copied()) + container.level())
}

type Workload = fn(&'static Tables) -> Out;

const WORKLOADS: [(&str, Workload, Workload); 8] = [
    ("clock", clock::<false>, clock::<true>),
    ("handoff", handoff::<false>, handoff::<true>),
    ("conditions", conditions::<false>, conditions::<true>),
    ("interrupts", interrupts::<false>, interrupts::<true>),
    ("bank", bank::<false>, bank::<true>),
    ("jobs", jobs::<false>, jobs::<true>),
    ("store", store::<false>, store::<true>),
    ("tank", tank::<false>, tank::<true>),
];

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).map(|i| args[i + 1].clone())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tables = load(&arg(&args, "--tables").unwrap_or_else(|| "bench/data/tables.txt".into()));
    let reps: usize = arg(&args, "--reps").map_or(7, |v| v.parse().unwrap());
    let warmup: usize = arg(&args, "--warmup").map_or(1, |v| v.parse().unwrap());
    let warmup_ms: f64 = arg(&args, "--warmup-ms").map_or(0.0, |v| v.parse().unwrap());
    let only = arg(&args, "--only");
    let style = arg(&args, "--style").unwrap_or_else(|| "both".into());
    #[cfg(windows)]
    let profile = arg(&args, "--profile");
    #[cfg(windows)]
    let mut sampler = None;
    for (name, wait_side, timeout_side) in WORKLOADS {
        if only.as_ref().is_some_and(|o| !o.split(',').any(|w| w == name)) {
            continue;
        }
        let sides: Vec<(&str, Workload)> = match style.as_str() {
            "wait" => vec![("wait", wait_side)],
            "timeout" => vec![("timeout", timeout_side)],
            _ => vec![("wait", wait_side), ("timeout", timeout_side)],
        };
        for (side, run) in sides {
            // Warm up for `warmup` runs and at least `warmup_ms`: a fresh process
            // runs its first milliseconds at a lower CPU clock (Windows ramps it
            // up under sustained load), and SimPy's long runs do not see that.
            let warm_start = Instant::now();
            let mut warm_runs = 0;
            while warm_runs < warmup || warm_start.elapsed().as_secs_f64() * 1e3 < warmup_ms {
                black_box(run(tables));
                warm_runs += 1;
            }
            let mut samples = Vec::new();
            let mut result = None;
            let allocs_before = allocs();
            #[cfg(windows)]
            if profile.is_some() && sampler.is_none() {
                sampler = Some(sampler::Sampler::start(std::time::Duration::from_micros(20)));
            }
            for _ in 0..reps {
                let start = Instant::now();
                let out = black_box(run(tables));
                samples.push(start.elapsed().as_secs_f64() * 1e3);
                let bits = (out.0.to_bits(), out.1, out.2.to_bits());
                assert!(result.is_none_or(|r: (u64, u64, u64)| r == bits), "{name}: reps disagree");
                result = Some(bits);
            }
            let (now, count, check) = result.unwrap();
            let allocs_per_rep = (allocs() - allocs_before) / reps.max(1) as u64;
            let samples: Vec<String> = samples.iter().map(|s| format!("{s:.4}")).collect();
            println!(
                "{{\"workload\": \"{name}\", \"style\": \"{side}\", \"samples_ms\": [{}], \"result\": [{:?}, {count}, {:?}], \"allocs\": {allocs_per_rep}}}",
                samples.join(", "),
                f64::from_bits(now),
                f64::from_bits(check)
            );
        }
    }
    #[cfg(windows)]
    if let (Some(path), Some(s)) = (profile, sampler) {
        let rvas = s.finish();
        let text: String = rvas.iter().map(|r| format!("{r:x}\n")).collect();
        std::fs::write(&path, text).unwrap();
        eprintln!("{} samples written to {path}", rvas.len());
    }
}
