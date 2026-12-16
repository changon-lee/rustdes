# dse-rs

Discrete-event simulation in Rust, with processes written as `async` blocks.
It follows the semantics of `dse` (the earlier Cython library) and SimPy: same
event order, same results. On the eight benchmark workloads below it runs
108x to 164x faster than SimPy 4.0.2 (wait style), with results that match
SimPy bit for bit.

The library has no dependencies. Every example below runs as a doctest.

```text
cargo test --release      # 129 tests, plus the 9 README examples as doctests
python bench/compare.py   # SimPy vs dse-rs on eight workloads (needs simpy 4.0.2)
```

## The API by example

### Processes and time

A process is a future that returns `Result<T, dse::Error>`. `sim.wait(dt)`
waits simulated time and allocates nothing. `?` works on every wait.

```rust
use dse::Sim;

let sim = Sim::new();
let s = sim.clone(); // cheap handle for the process to capture
let car = sim.process(async move {
    let mut trips = 0;
    while s.now() < 100.0 {
        s.wait(5.0).await?; // park
        s.wait(2.0).await?; // drive
        trips += 1;
    }
    Ok(trips)
});
sim.run();
assert_eq!(sim.now(), 105.0);
assert_eq!(car.value().unwrap().unwrap(), 15);
```

A process starts at the current time, through the queue, not during
`process()`. Entries at equal times run in the order they were scheduled.

### Events

`Event<T>` succeeds with a `T` or fails. Await a handle by value
(`ev.await`) or by reference (`(&ev).await`). `sim.timeout(d)` is an event that
succeeds by itself `d` later.

```rust
use dse::Sim;

let sim = Sim::new();
let ready = sim.event::<&str>();
let (s, r) = (sim.clone(), ready.clone());
let waiter = sim.process(async move {
    let msg = r.await?;
    Ok(format!("{msg} at {}", s.now()))
});
let s = sim.clone();
sim.process(async move {
    s.wait(3.0).await?;
    ready.succeed("go");
    Ok(())
});
sim.run();
assert_eq!(waiter.value().unwrap().unwrap(), "go at 3");
```

### Conditions: `any_of` and `all_of`

A condition watches a tuple of up to eight waitables of any types, or a `Vec`
of one type. `any_of` gives `Some(value)` for each event processed by the time
it triggered; `all_of` gives every value. Elements may be borrowed. Here a
customer reneges: dropping a waiting request withdraws it.

```rust
use dse::{Resource, Sim};

let sim = Sim::new();
let counter = Resource::new(&sim, 1);
let (s, c) = (sim.clone(), counter.clone());
sim.process(async move {
    let _slot = c.request().await?; // a guard: dropping it releases the slot
    s.wait(10.0).await?;
    Ok(())
});
let (s, c) = (sim.clone(), counter.clone());
let impatient = sim.process(async move {
    let req = c.request();
    let (served, _) = s.any_of((&req, s.timeout(4.0))).await?;
    Ok(if served.is_some() { "served" } else { "reneged" })
});
sim.run();
assert_eq!(impatient.value().unwrap().unwrap(), "reneged");
assert_eq!(counter.queue_len(), 0);
```

### Interrupts

`process.interrupt()` (or `interrupt_with(cause)`) cancels what the process
waits for; that wait returns `Err`. The cancelled wait keeps its place in the
queue, so it still moves the clock, as in SimPy.

```rust
use dse::Sim;

let sim = Sim::new();
let s = sim.clone();
let worker = sim.process(async move {
    match s.wait(100.0).await {
        Ok(()) => Ok("finished".to_string()),
        Err(i) => Ok(format!("stopped at {} for {:?}", s.now(), i.cause::<&str>())),
    }
});
let (s, w) = (sim.clone(), worker.clone());
sim.process(async move {
    s.wait(30.0).await?;
    w.interrupt_with("lunch");
    Ok(())
});
sim.run();
assert_eq!(worker.value().unwrap().unwrap(), "stopped at 30 for Some(\"lunch\")");
assert_eq!(sim.now(), 100.0);
```

### Resources and preemption

`Resource` serves requests in order, `PriorityResource` by lowest priority
value (ties in order), and `PreemptiveResource` also lets an urgent request
interrupt the holder with the worst priority. The holder's wait returns an
`Interrupt` whose `preempted()` says by whom, since when, and on which resource.
`req.await` returns the granted request as a guard; `release()` or dropping it
gives the slot back.

```rust
use dse::{PreemptiveResource, Sim};

let sim = Sim::new();
let machine = PreemptiveResource::new(&sim, 1);
let (s, m) = (sim.clone(), machine.clone());
let low = sim.process(async move {
    let _slot = m.request(1.0, false).await?;
    match s.wait(10.0).await {
        Ok(()) => Ok(None),
        Err(i) => Ok(i.preempted().map(|p| (p.usage_since, s.now(), p.resource))),
    }
});
let (s, m) = (sim.clone(), machine.clone());
let urgent = sim.process(async move {
    s.wait(3.0).await?;
    let _slot = m.request(0.0, true).await?; // lower value = more urgent
    s.wait(1.0).await?;
    Ok(())
});
sim.run();
assert_eq!(low.value().unwrap().unwrap(), Some((0.0, 3.0, machine.id())));
assert!(urgent.value().unwrap().is_ok());
```

### Containers

A `Container` holds an amount. `get(x)` waits until the level holds `x`; `put(x)`
waits until `x` fits. Each side is first come, first served.

```rust
use dse::{Container, Sim};

let sim = Sim::new();
let tank = Container::new(&sim, 100.0, 0.0);
let (s, t) = (sim.clone(), tank.clone());
let drain = sim.process(async move {
    let got = t.get(30.0).await?;
    Ok((got, s.now()))
});
let (s, t) = (sim.clone(), tank.clone());
sim.process(async move {
    for _ in 0..4 {
        s.wait(1.0).await?;
        t.put(10.0).await?;
    }
    Ok(())
});
sim.run();
assert_eq!(drain.value().unwrap().unwrap(), (30.0, 3.0));
assert_eq!(tank.level(), 10.0);
```

### Stores

`Store` is FIFO. `FilterStore::get_filtered(f)` takes the first matching item,
and a getter with no match does not hold back the getters after it.
`PriorityStore::put(item, priority)` serves the lowest priority first (ties in
put order); items need not be comparable. A get moves the item out.

```rust
use dse::{FilterStore, PriorityStore, Sim};

#[derive(Debug, Clone, PartialEq)]
struct Part(&'static str); // no Ord needed

let sim = Sim::new();
let bin = FilterStore::unbounded(&sim);
let urgent = PriorityStore::unbounded(&sim);
let (b, u) = (bin.clone(), urgent.clone());
let p = sim.process(async move {
    b.put(Part("bolt")).await?;
    b.put(Part("gear")).await?;
    let gear = b.get_filtered(|p: &Part| p.0 == "gear").await?;
    u.put(Part("later"), 5.0).await?;
    u.put(Part("now"), 1.0).await?;
    let first = u.get().await?;
    Ok((gear, first, b.len()))
});
sim.run();
assert_eq!(p.value().unwrap().unwrap(), (Part("gear"), Part("now"), 1));
```

### Failures

A process fails by returning `Err`. Its waiters get the error; `downcast_ref`
recovers what was passed to `Error::failed`. A failure that nothing waits for
makes `run` panic with the error, like an unhandled exception in SimPy, unless
the event was defused.

```rust
use dse::{Error, Sim};

#[derive(Debug)]
struct Broken;

let sim = Sim::new();
let s = sim.clone();
let parent = sim.process(async move {
    let s2 = s.clone();
    let child = s.process(async move {
        s2.wait(1.0).await?;
        Err::<(), _>(Error::failed(Broken))
    });
    match child.await {
        Err(e) if e.downcast_ref::<Broken>().is_some() => Ok("caught"),
        _ => Ok("missed"),
    }
});
sim.run();
assert_eq!(parent.value().unwrap().unwrap(), "caught");
```

### Running

`run()` runs until the queue is empty, `run_until(t)` stops before entries
at `t` and sets the clock to `t`, and `run_until_event(&ev)` returns the event's
outcome. `step()` processes one entry and `peek()` gives the next time.

```rust
use dse::Sim;

let sim = Sim::new();
let s = sim.clone();
sim.process::<(), _>(async move {
    loop {
        s.wait(1.0).await?;
    }
});
sim.run_until(10.5);
assert_eq!(sim.now(), 10.5);
assert_eq!(sim.peek(), 11.0);
assert!(sim.step());
assert_eq!(sim.now(), 11.0);
let s = sim.clone();
let later = sim.process(async move {
    s.wait(2.0).await?;
    Ok(s.now())
});
assert_eq!(sim.run_until_event(&later).unwrap(), 13.0);
```

## Semantics and deviations

The reference behavior is dse's README and tests; these points are where Rust
makes dse-rs differ, or where the choice is worth knowing.

- Misuse panics instead of raising: triggering an event twice, a negative or
  nan delay, interrupting a finished process or yourself, `run` from inside a
  process, a capacity of zero, mixing two simulations.
- Unhandled failures panic out of `run` (and `step`), with the error in the
  message. `Event::defuse` opts out for one event.
- Waits return `Result`, so `?` works; the futures are `#[must_use]`.
  `sim.wait(d)` returns `Result<(), Interrupt>` and needs no event; awaiting
  anything else returns `Result<_, Error>`.
- Awaiting an `Event<T>` or a `Process<T>` needs `T: Clone`: several waiters
  can each get the value. A store get moves its item out instead.
- `step()` returns whether it processed an entry, instead of raising on an
  empty queue.
- Requests and store or container ops withdraw themselves when dropped while
  they wait; a granted request releases its slot when dropped.
- Only dse-rs awaitables may be awaited inside a process. A process is resumed
  by the simulation, not by a waker, so a foreign future (a channel, a tokio
  timer, I/O) would never wake it.
- Dropping the owning `Sim` (the one from `Sim::new`) drops every unfinished
  process and what it holds, so a simulation stopped early does not leak
  through reference cycles. Clones of `Sim` are plain handles.
- A `FilterStore` filter runs while the store is borrowed: calling the same
  store from inside a filter panics.
- The simulation is single-threaded (`Rc`, not `Send`). Run independent
  simulations on separate threads.

## Design

- One engine state behind an `UnsafeCell`, reached through `Rc`. The only
  re-entry is user code inside a poll or a destructor, and engine code never
  holds a borrow across such a call.
- Processes are futures polled by a custom executor with a no-op waker. A
  process lives in a slab slot (`u32` index) with a token that every new wait
  bumps; queue entries and event waiters carry the token they were made with,
  so a cancelled wait goes stale without being removed. Future memory is
  carved in order from chunks and reused by size class. A poll uses the
  System V calling convention on x86-64 (`extern "sysv64-unwind"`), as does
  every engine function between the public API and a poll: on Windows it
  leaves nine scratch registers instead of seven, so a resume saves fewer.
- Events live in a second slab with a type-erased inline value, a reference
  count, an epoch for staleness, and their waiters. Typed handles (`Event<T>`,
  `Process<T>`, requests, puts, gets) hold the index.
- A queue entry is a 16-byte `Copy` struct: the time as an order-preserving
  `u64`, a target (kind and index) and a token. The queue keeps the entries
  at the current time in a FIFO of 8-byte words (the time is the queue's),
  up to 48 later entries in a sorted run, and more in a monotone radix heap
  whose buckets keep push order, so equal times pop in FIFO order without a
  sequence number. The run loop prefetches what the next entry will touch:
  its process slot and future, or its event slot and the waiter's future.
- `any_of` and `all_of` take tuples (typed per element, so values need no
  downcast) or a `Vec`. A condition records the processed-event count when it
  triggers, which fixes its value as SimPy's does.

### Queue bakeoff

Median ms per workload (wait style), same session, each variant built with
its cargo feature:

```text
variant          clock  handoff  conditions  interrupts  bank  jobs  store  tank
radix (default)    9.4     11.4        25.7         9.7   6.1   6.0    4.4   4.5
binary heap       17.5     14.8        31.4        20.3   6.1   5.6    4.4   4.7
4-ary heap        20.1     15.7        32.6        22.1   6.3   5.7    4.3   4.4
```

These are first-version numbers; later changes sped up every variant's
surroundings, not the ranking. A fourth variant, a sorted run for up to 64
entries in front of the radix heap, lost on store, tank and bank (3.80, 4.01
and 4.66 ms against 3.39, 3.62 and 4.03) and was dropped. Rebuild any variant
with `--features queue-radix|queue-binary|queue-quad`.

## Building on Windows with the GNU toolchain

On `x86_64-pc-windows-gnu`, an older MinGW `gcc` earlier on `PATH` can be
picked up as the linker and produce binaries that fail to start. If that
happens, point Cargo at the linker that ships with the Rust toolchain in a
local `.cargo/config.toml` (not committed, since the path is per machine):

```toml
[target.x86_64-pc-windows-gnu]
linker = "<rustup home>/toolchains/stable-x86_64-pc-windows-gnu/lib/rustlib/x86_64-pc-windows-gnu/bin/self-contained/x86_64-w64-mingw32-gcc.exe"
rustflags = ["-C", "target-feature=+crt-static"]
```

## Benchmark

Intel Core i5-10400, Windows 10, Python 3.9.2, SimPy 4.0.2, Rust 1.100.1
(release, `codegen-units = 1`). Each workload runs 7 times per side, the sides
alternating. A SimPy sample times building and running the model in one
Python process. A dse-rs sample is a fresh process that warms up for 300 ms
on the same workload, then times building, running and reading out the
model once. The warm-up matters: the first runs in a fresh process ran about
25% slower because the CPU clock was still ramping up (after a 300 ms busy
spin they did not), while SimPy's runs last 230 to 1300 ms each. "wait"
waits with `sim.wait(d)`; "timeout" awaits `sim.timeout(d)`, an event, as
the SimPy code does.

```text
workload    side              median ms    min ms    max ms  vs SimPy
---------------------------------------------------------------------
clock       simpy                606.84    590.26    621.68      1.0x
clock       dse-rs wait            3.80      3.68      4.06    159.8x
clock       dse-rs timeout         7.35      7.16      7.53     82.5x
            1000 processes x 300 waits; every sample returned (now, count, checksum) = (480.0000000000025, 1000, 389910.0)

handoff     simpy                572.52    568.10    577.84      1.0x
handoff     dse-rs wait            5.30      5.16      5.58    108.0x
handoff     dse-rs timeout         6.96      6.78      7.34     82.3x
            200 pairs x 750 events; every sample returned (now, count, checksum) = (750, 200, 56175000)

conditions  simpy               1290.77   1267.63   1359.91      1.0x
conditions  dse-rs wait            9.40      9.24      9.82    137.3x
conditions  dse-rs timeout        11.09     10.73     16.09    116.4x
            500 pairs x 200 any_of races; every sample returned (now, count, checksum) = (190.45, 50000, 50000)

interrupts  simpy                901.18    876.65    960.38      1.0x
interrupts  dse-rs wait            5.93      5.48      8.82    151.8x
interrupts  dse-rs timeout        10.73     10.34     12.36     84.0x
            500 pairs x 200 interrupts; every sample returned (now, count, checksum) = (299, 500, 100000)

bank        simpy                350.05    331.96    379.99      1.0x
bank        dse-rs wait            3.00      2.90      4.17    116.8x
bank        dse-rs timeout         3.34      3.32      4.60    104.8x
            10 branches x 2000 customers, 3 tellers; every sample returned (now, count, checksum) = (2057.404100851858, 20000, 149339.8871535348)

jobs        simpy                453.13    440.29    463.74      1.0x
jobs        dse-rs wait            2.77      2.71      2.87    163.7x
jobs        dse-rs timeout         3.27      3.16      3.30    138.4x
            20000 jobs, 3 priorities, 2 preemptive slots; every sample returned (now, count, checksum) = (20098.42711330416, 2459, 200786151.20259252)

store       simpy                233.17    222.51    259.55      1.0x
store       dse-rs wait            1.94      1.93      2.04    120.3x
store       dse-rs timeout         2.41      2.33      2.48     96.6x
            10 producers x 2000 items, 10 consumers, capacity 5; every sample returned (now, count, checksum) = (2152.2642709308266, 20000, 20926318.34258954)

tank        simpy                237.22    232.75    260.87      1.0x
tank        dse-rs wait            2.02      1.96      2.24    117.3x
tank        dse-rs timeout         2.49      2.40      3.77     95.2x
            10 + 10 pumps x 2000 amounts; every sample returned (now, count, checksum) = (2215.181048479654, 19990, 21372559.95436126)
```

Every sample on both sides returned the same `(now, count, checksum)`,
compared as exact floats: the final `now` includes the clock moves of
cancelled waits, and sums run in the same order as Python's `sum`. Results are
passed through `black_box` and every repetition must agree, so no work can be
skipped.

### Where the time goes (wait style)

Every workload runs at 108x or more in the table above, and was at 105x or
more in each of two separate runs (`bench/history.md` has both). Per unit,
from the medians above, with the profile (`bench/profile.py`) behind each
limiter:

- clock, 12.7 ns per wait: one queue pop and push and one resume. Limiter:
  the run loop and the poll (35% and 45% of samples); radix refills take 7%.
- handoff, 35.3 ns per round: two resumes, two queue entries (one at the
  current time) and one event created, cloned, triggered, processed and
  freed. The closest margin. Limiter: the two resumes, and first touches of
  event slots and the user's `Rc` boxes that left L1: 200 pairs are about
  90 KB of futures, slots and boxes. A stand-in engine with dse's features
  (`examples/micro.rs`, `lad_all`) takes 37.8 ns per round and dse's own
  probe of this shape (`event_ping`) 36.1 ns; the same stand-in with counted
  handles and nothing else takes 30.1 ns, a bare one 23.2 ns.
- conditions, 94 ns per race: three events (served, timeout, condition),
  four queue entries, two or three resumes. Limiter: events per race (the
  condition's build and the timeout take 13% of samples) and memory.
- interrupts, 59 ns per interrupt: detach (a token bump), a queued delivery,
  a resume and a new wait. Limiter: the 100,000 cancelled waits stay queued
  until their time; about 20% of samples are the allocator and `memmove`
  growing radix buckets to 3.9 MB per run.
- bank, 150 ns per customer, and jobs, 139 ns per job: a spawn (a pooled
  future block, a process slot, an event), a request, two waits, a release
  and the end of the process. Limiter: the resource's bookkeeping (request,
  grant and release are 24% of bank's samples and 17% of jobs' in the
  release alone).
- store, 97 ns per item, and tank, 50 ns per amount: resumes, puts and gets
  served at once where nothing waits, and few queue entries at scattered
  times (the sorted run). Limiter: the polls (65-70% of samples) and the
  store's or container's serve (6-9%).

What did not help is recorded in `bench/history.md`, with numbers: among
others a sorted run of 64 in front of the radix heap, fat LTO, in-place
refills, pre-sized vectors, a 32-byte process slot, and a thread-local
engine pointer.

## Tools

- `bench/compare.py`: the table above. SimPy and dse-rs read the same seeded
  random tables (`bench/tables.py`), alternate per repetition, and must return
  identical `(now, count, checksum)` or the script exits.
- `bench/quick.py`: Rust-only timings against the last SimPy medians, with
  `--features` for queue variants or `count-allocs`.
- `bench/ab.py`: interleaved A/B timing of two builds (`--save NAME` keeps a
  build in `target/ab`), with a rank-sum score; every kept change in
  `bench/history.md` was measured with it.
- `bench/check.py NAME`: a saved build's results against
  `bench/expected.json`.
- `bench/profile.py`: a flat profile on Windows. A helper thread samples the
  bench's instruction pointer every ~20 us; `llvm-nm` (rustup component
  `llvm-tools`) maps samples to functions. `--addr FUNC` lists the hottest
  addresses, `--annotate FUNC` the disassembly with each instruction's share.
- `bench/stalls.py`: likely store-forwarding stalls in the bench binary.
- `examples/micro.rs`: engine micro-costs per unit, and a stand-in handoff
  engine with dse's features switched on one at a time.
- `bench/history.md`: the baseline and final tables, and every change tried
  with its numbers.
