# Benchmark history

Every table here comes from `python bench/compare.py` (7 reps per side, sides alternating) on an Intel Core i5-10400 under Windows 10, Python 3.9.2, SimPy 4.0.2, Rust 1.100.1. Times are milliseconds.

## Baseline (radix queue, first working version)

```
workload    side              median ms    min ms    max ms  vs SimPy
---------------------------------------------------------------------
clock       simpy                616.78    594.01    668.44      1.0x
clock       dse-rs wait           10.49      9.31     13.61     58.8x
clock       dse-rs timeout        15.35     15.07     16.21     40.2x
            1000 processes x 300 waits; every sample returned (now, count, checksum) = (480.0000000000025, 1000, 389910.0)

handoff     simpy                574.25    559.41    625.53      1.0x
handoff     dse-rs wait           12.08     11.45     12.25     47.5x
handoff     dse-rs timeout        14.02     13.76     16.95     40.9x
            200 pairs x 750 events; every sample returned (now, count, checksum) = (750, 200, 56175000)

conditions  simpy               1323.24   1248.90   1507.14      1.0x
conditions  dse-rs wait           26.61     25.79     29.28     49.7x
conditions  dse-rs timeout        29.16     28.68     30.18     45.4x
            500 pairs x 200 any_of races; every sample returned (now, count, checksum) = (190.45, 50000, 50000)

interrupts  simpy                890.88    866.62   1042.05      1.0x
interrupts  dse-rs wait           10.82      9.77     18.44     82.4x
interrupts  dse-rs timeout        17.03     16.47     17.94     52.3x
            500 pairs x 200 interrupts; every sample returned (now, count, checksum) = (299, 500, 100000)

bank        simpy                339.39    333.94    361.50      1.0x
bank        dse-rs wait            7.93      6.53      8.08     42.8x
bank        dse-rs timeout         7.19      6.96      8.00     47.2x
            10 branches x 2000 customers, 3 tellers; every sample returned (now, count, checksum) = (2057.404100851858, 20000, 149339.8871535348)

jobs        simpy                442.71    437.44    508.77      1.0x
jobs        dse-rs wait            7.55      6.18      7.72     58.7x
jobs        dse-rs timeout         7.09      6.87      7.15     62.4x
            20000 jobs, 3 priorities, 2 preemptive slots; every sample returned (now, count, checksum) = (20098.42711330416, 2459, 200786151.20259252)

store       simpy                237.51    232.03    284.82      1.0x
store       dse-rs wait            5.39      4.46      5.74     44.0x
store       dse-rs timeout         5.16      5.07      5.30     46.1x
            10 producers x 2000 items, 10 consumers, capacity 5; every sample returned (now, count, checksum) = (2152.2642709308266, 20000, 20926318.34258954)

tank        simpy                239.53    232.61    254.10      1.0x
tank        dse-rs wait            5.65      4.67      5.92     42.4x
tank        dse-rs timeout         5.35      5.23      5.48     44.8x
            10 + 10 pumps x 2000 amounts; every sample returned (now, count, checksum) = (2215.181048479654, 19990, 21372559.95436126)

```

## Final

After the changes below, with the 300 ms warm-up described in the README.

```text
workload    side              median ms    min ms    max ms  vs SimPy
---------------------------------------------------------------------
clock       simpy                604.93    585.57    714.11      1.0x
clock       dse-rs wait            6.22      5.89      9.53     97.3x
clock       dse-rs timeout        13.00     12.70     16.46     46.5x
            1000 processes x 300 waits; every sample returned (now, count, checksum) = (480.0000000000025, 1000, 389910.0)

handoff     simpy                564.94    558.32    611.95      1.0x
handoff     dse-rs wait            8.33      8.19      8.68     67.8x
handoff     dse-rs timeout        11.11     10.74     11.31     50.8x
            200 pairs x 750 events; every sample returned (now, count, checksum) = (750, 200, 56175000)

conditions  simpy               1284.65   1261.26   1379.86      1.0x
conditions  dse-rs wait           18.27     17.78     18.64     70.3x
conditions  dse-rs timeout        21.61     21.13     22.04     59.4x
            500 pairs x 200 any_of races; every sample returned (now, count, checksum) = (190.45, 50000, 50000)

interrupts  simpy                875.31    867.19    950.64      1.0x
interrupts  dse-rs wait            7.73      7.46      7.92    113.2x
interrupts  dse-rs timeout        14.85     14.66     15.42     58.9x
            500 pairs x 200 interrupts; every sample returned (now, count, checksum) = (299, 500, 100000)

bank        simpy                343.60    337.78    355.37      1.0x
bank        dse-rs wait            4.07      3.84      4.40     84.3x
bank        dse-rs timeout         4.75      4.62      7.13     72.4x
            10 branches x 2000 customers, 3 tellers; every sample returned (now, count, checksum) = (2057.404100851858, 20000, 149339.8871535348)

jobs        simpy                452.73    449.87    467.12      1.0x
jobs        dse-rs wait            3.95      3.84      4.04    114.7x
jobs        dse-rs timeout         4.78      4.56      4.99     94.8x
            20000 jobs, 3 priorities, 2 preemptive slots; every sample returned (now, count, checksum) = (20098.42711330416, 2459, 200786151.20259252)

store       simpy                233.67    227.37    238.51      1.0x
store       dse-rs wait            3.33      3.24      3.39     70.1x
store       dse-rs timeout         3.97      3.93      4.12     58.9x
            10 producers x 2000 items, 10 consumers, capacity 5; every sample returned (now, count, checksum) = (2152.2642709308266, 20000, 20926318.34258954)

tank        simpy                239.20    236.26    308.36      1.0x
tank        dse-rs wait            3.44      3.36      3.55     69.5x
tank        dse-rs timeout         4.38      4.06      6.40     54.7x
            10 + 10 pumps x 2000 amounts; every sample returned (now, count, checksum) = (2215.181048479654, 19990, 21372559.95436126)
```

## What was tried

Median ms, wait style, from `bench/quick.py` (Rust only, in-process, after
warm-up), so the absolute numbers sit a little below compare.py's. A dash means
the workload was not rerun for that change.

```text
attempt                                     clock  handoff  conditions  interrupts  bank   jobs   store  tank   verdict
baseline radix                              9.416  11.441   25.745      9.693       6.077  5.959  4.383  4.522  -
radix bucket mins + Vec bucket 0            9.107  11.697   25.716      9.562       6.057  5.741  4.372  4.382  keep (probe 14.5->13.2 ns)
inline wait path + run loop                 6.317  8.979    23.660      7.953       5.639  5.552  3.643  3.992  keep
fire keeps waiter Vec capacity              -      8.882    20.077      -           -      -      -      -      keep (allocs 51721->3474)
pool future memory (alone)                  -      -        -           -           4.290  4.159  -      -      keep
+ skip unobservable process completion      6.052  8.823    19.514      7.724       4.020  4.017  3.604  3.843  keep
inline event lifecycle fast paths           6.133  8.479    18.724      7.735       3.962  3.961  3.430  3.618  keep
radix refill in place                       -      -        -           -           -      -      -      -      drop: probe 13.5 vs 13.2 ns, no gain
sorted run (<=64) before radix              6.590  8.630    19.308      8.083       4.658  3.766  3.795  4.014  drop: radix same session 6.592 8.363 18.758 7.978 4.026 4.034 3.391 3.617
lto = "fat"                                 6.278  8.170    18.394      7.829       3.957  3.900  3.404  3.414  drop: mostly noise; user builds would not inherit it
generic EventSet::each                      -      -        18.403      -           -      -      -      -      keep (near noise, simpler)
serve put/get at once                       -      -        -           -           -      -      3.380  3.508  keep
event slot +64 bytes (probe only)           -      8.532    20.571      -           4.108  -      3.473  3.663  conditions +10%, others +1-3%
```

## Second round: every workload toward 105x

Numbers from `bench/ab.py` unless noted: the build before and after each
change, run alternately in fresh processes (10 rounds per side, 5 timed reps
per round, 300 ms warm-up), median ms over all samples. z is the rank-sum
score over per-run medians; A/A runs of one build stay within 3% and
|z| < 1.5, so smaller changes are noise.

### Sorted run for few entries, run-aware radix refills (kept)

The queue keeps its future entries in one run sorted by key (descending, so
a pop takes the last) while at most 48 wait, and in the radix buckets past
that; a refill that finds fewer than 16 sorts them back. A radix refill
moves each run of equal keys with one bucket choice. Profile before: the
radix refill was 18 to 20% of store and tank (few entries at scattered
times, a refill on nearly every pop); after: 5%.

```text
workload    before  after   delta     z
clock        6.139  5.584   -9.0%  -3.8
handoff      8.318  8.466   +1.8%  +0.8
conditions  18.399 18.395   -0.0%  +0.3
interrupts   7.851  7.401   -5.7%  -3.3
bank         3.888  3.956   +1.8%  +1.7
jobs         3.917  3.931   +0.4%  +0.2
store        3.273  3.159   -3.5%  -3.6
tank         3.433  3.429   -0.1%  +0.1
```

Tried and dropped: a run of at most 24 (bank, about 36 entries, then stays
in the buckets: +6.2%, z +3.6, against the 48 run).

### A 64-byte event slot with one inline waiter (kept)

The event slot shrank from 96 bytes to 64 (one cache line, aligned): the
waiter list became one inline waiter word plus an index into reused
overflow lists, a condition keeps its snapshot in its value buffer, and
the inline value buffer holds 16 bytes (larger values are boxed, as errors
already were). Freeing a value with no drop glue calls nothing (it called a
no-op drop function through a pointer). A stale first waiter (a decided
condition's watch) is overwritten instead of pushing the next waiter to a
list. Slot and process lookups skip bounds checks (slots are never removed,
so every index handed out stays valid). The run loop drops a redundant
liveness check (a freed process slot always has a bumped token).

```text
workload    before  after   delta     z
clock        5.635  5.450   -3.3%  -1.4
handoff      8.449  7.712   -8.7%  -3.8
conditions  18.458 15.344  -16.9%  -3.8
interrupts   7.370  7.252   -1.6%  -1.1
bank         3.886  3.849   -1.0%  -1.1
jobs         3.916  3.834   -2.1%  -1.3
store        3.170  3.005   -5.2%  -2.6
tank         3.424  3.229   -5.7%  -3.8
```

Checks on the run-aware refill, against the build above: filing a refilled
bucket entry by entry, as before, costs clock +12%, interrupts +11%,
conditions +5% (z -3.8, -3.0, -3.4 for the run-aware side); a variant
that pushes single-entry runs without the slice copy changed nothing
(within 1.4%, |z| < 1.2), so the simpler slice copy stays.

### Queue pushes write entries field by field (kept)

`Vec::push` built each 16-byte entry on the stack (an 8-byte and two 4-byte
stores) and copied it with one 16-byte load, which store-to-load forwarding
cannot serve from the smaller stores: a stall on every push (seen in the
disassembly of `Event::succeed`). The queue now writes the three fields
straight into the bucket, with the growth path out of line.

```text
workload    before  after   delta     z
clock        5.482  5.454   -0.5%  -0.4
handoff      7.548  7.249   -4.0%  -2.9
conditions  15.252 15.085   -1.1%  -1.8
interrupts   7.393  7.290   -1.4%  -0.8
bank         3.915  3.842   -1.9%  -1.1
jobs         3.809  3.774   -0.9%  -0.3
store        2.995  2.998   +0.1%  -0.3
tank         3.197  3.176   -0.7%  -0.7
```

### Process a triggered event in place when it is next and awaited alone (kept)

A put, get or request served at once is triggered (queued at the current
time) and then awaited by the process that made it. When its queue entry is
the very next one and nothing else waits for it, the run loop would pop it,
mark it processed and resume that process, with nothing in between. The
wait now does exactly that in place and the process goes on, saving the
return to the run loop, the waiter registration and the second poll. Only
inside `run`, `run_until` and `run_until_event`: `step` still stops between
the two (a new test pins it, and another pins the order against entries
queued before and after the put). Served-at-once waits done in place:
store 28108 of 40000, tank 30742 of 40000, bank 3641 of 20000 (most bank
customers queue for a teller), jobs 4472 of 24918.

```text
workload    before  after   delta     z
clock        5.524  5.479   -0.8%  -1.0
handoff      7.321  7.437   +1.6%  +0.8
conditions  14.844 14.888   +0.3%  +0.5
interrupts   7.255  7.319   +0.9%  +0.6
bank         3.839  3.844   +0.1%  -0.2
jobs         3.798  3.755   -1.1%  -1.2
store        2.996  2.725   -9.0%  -3.2
tank         3.230  2.920   -9.6%  -3.8
```

### Free a plain event slot without moving its value to the stack (kept)

`free_event` emptied the value box into an `Option<ValueBox>` guard, so a
value with drop glue is dropped only after the slot is back on the free list
(the drop may run user code). The guard was built on the stack with an 8-byte
store and copied with 16-byte loads: a store-forwarding stall on every free,
even for values with nothing to drop. The plain case (no drop glue, no
overflow waiter list) now just clears the tag inline; the rest takes the old
path out of line. Micro `ev_alloc_free` (make and drop an event): 10.5 ns to
6.1 ns. `bench/stalls.py` (new) scans the bench binary for a wide stack load
that covers a narrower recent store; after this change it finds two, both in
cold code (`main`, `grow_events`).

```text
workload    before  after   delta     z
clock        5.614  5.503   -2.0%  -2.4
handoff      7.471  7.253   -2.9%  -1.8
conditions  15.091 14.092   -6.6%  -3.7
interrupts   7.299  7.429   +1.8%  +1.4
bank         3.812  3.790   -0.6%  -0.7
jobs         3.728  3.669   -1.6%  -1.4
store        2.757  2.656   -3.7%  -3.3
tank         2.924  2.865   -2.0%  -2.2
```

### Build handles inline instead of returning them through the stack (kept)

On Windows x64 a struct over 8 bytes comes back from a call through a stack
slot the callee fills field by field; the caller then copies it with 16-byte
loads, which cannot be forwarded from the narrower stores: a stall per call.
`bench/stalls.py` now flags a wide load from the slot passed in `%rcx` soon
after a call. It found `Container::get` (tank), `Resource::request` and
`PreemptiveResource::request` (bank, jobs), `Acquire::poll` (jobs) and
`Sim::any_of` (conditions). The fix: `#[inline]` on the public handle
constructors (`event`, `timeout`, `process`, `any_of`/`all_of` forced, store,
container and resource ops), `#[inline(always)]` on `Acquire::poll`, and the
resource's out-of-line part returns `(rec, ev)` in a register while the
inline wrapper builds the `Request`. The scan then finds no flagged call in
a workload's poll.

```text
workload    before  after   delta     z
clock        5.594  5.565   -0.5%  +0.6
handoff      7.194  7.242   +0.7%  +0.9
conditions  14.178 13.797   -2.7%  -2.2
interrupts   7.564  7.361   -2.7%  -2.0
bank         3.778  3.566   -5.6%  -3.8
jobs         3.658  3.383   -7.5%  -3.8
store        2.682  2.683   +0.0%  -0.5
tank         2.879  2.702   -6.1%  -3.8
```

### Skip serve when nothing waits; inline the drop of a served op (kept)

A store or container op called `serve` after every put and get, and the
drop of every op handle called out of line to find it already served. Now
`serve` runs only if an op waits on either side (with both waitlists empty
it did nothing), and the drop of a served op is inline: check the state,
release the slot. Withdrawing a waiting op stays out of line.

```text
workload    before  after   delta     z
bank         3.579  3.520   -1.7%  -1.9
jobs         3.377  3.421   +1.3%  +0.8
store        2.664  2.625   -1.4%  -1.4
tank         2.688  2.559   -4.8%  -2.0
```

### Pop a lone next key straight from the sorted run (kept)

With few future entries (bank, jobs, store, tank keep 2 to 40) nearly every
pop finds b0 used up, and the times are scattered, so the next key is
usually held by one entry. The pop called `refill`, which cleared b0, moved
that one entry from the run into b0, and returned, and the pop then read it
back. Now the inline pop checks the run's last entry: if its key is below
the limit and the entry before it has another key, it is popped straight
from the run and b0 is left empty at the new key (a later push at that time
goes to b0, behind nothing). Ties and the radix mode still go through
`refill`. The queue model tests cover the path (pushes at the new time
right after such a pop).

```text
workload    before  after   delta     z
clock        5.595  5.578   -0.3%  +0.6
handoff      7.276  7.270   -0.1%  +0.0
conditions  13.808 13.896   +0.6%  +0.6
interrupts   7.377  7.204   -2.3%  -1.5
bank         3.545  3.371   -4.9%  -3.0
jobs         3.417  3.210   -6.1%  -3.5
store        2.628  2.417   -8.1%  -3.7
tank         2.595  2.408   -7.2%  -3.8
```

### Inline an event's succeed and handle drop (kept)

`Event::succeed` and the drop of an `Event` handle were out-of-line calls
(each saving eight registers), because the inlined queue push and slot free
made them look big. `succeed` is now `#[inline(always)]` (the engine's
`succeed`, with the push, stays out of line: forcing it inline too cost
handoff +3.1%, z +2.6), and a handle's drop calls `release_handle`, which
decrements inline and frees out of line, so the drop glue inlines.

```text
workload    before  after   delta     z
clock        5.575  5.550   -0.5%  -1.3
handoff      7.238  6.912   -4.5%  -2.6
conditions  13.947 13.766   -1.3%  -1.2
interrupts   7.250  7.488   +3.3%  +1.1
bank         3.373  3.355   -0.5%  -0.7
jobs         3.207  3.248   +1.3%  +1.7
store        2.462  2.454   -0.3%  -1.0
tank         2.400  2.392   -0.3%  -0.2
```

### Push at the current time without the general push (kept)

Most pushes are at the current time: every trigger (succeed, a served op, a
finished process), a process start, an interrupt. Each converted `now` to a
key and went through the full push (mode check, then b0 or the run's
insertion or a radix bucket), which kept the engine's `succeed` too big to
inline well. The state now keeps `now_key` next to `now` (the popped key,
or `key(time)` after `run_until`), and `push_now` appends to b0 when that
key equals the queue's `last` (where the general push puts it in either
mode); otherwise (the clock moved past `last` by `run_until`) it takes the
general push out of line. A new test pins the order of work queued at the
time `run_until` stopped at.

```text
workload    before  after   delta     z
clock        5.609  5.584   -0.4%  -0.3
handoff      6.951  6.531   -6.0%  -3.8
conditions  13.725 13.349   -2.7%  -3.4
interrupts   7.396  7.019   -5.1%  -2.9
bank         3.298  3.355   +1.7%  +1.5
jobs         3.257  3.207   -1.5%  -1.8
store        2.443  2.403   -1.6%  -2.9
tank         2.402  2.419   +0.7%  +1.4
```

### Cache the bucket of the latest push in radix mode (kept)

Processes that wake together with the same delay push the same future key
one after another (clock: the processes on one period; interrupts: the
interrupters). Each push chose its bucket again (xor, bit scan, minimum
update, mask update). The queue now keeps the key and bucket of the latest
push to a bucket and appends straight there on a repeat; a refill (which
moves `last`, and so every bucket choice), a switch to the run, and a drain
unset it.

```text
workload    before  after   delta     z
clock        5.557  5.095   -8.3%  -3.8
handoff      6.476  6.511   +0.5%  +0.4
conditions  13.302 13.133   -1.3%  -1.8
interrupts   7.194  6.714   -6.7%  -3.7
```

### The slim handle release for every handle (kept)

The `Event` drop already decremented inline and freed out of line. The
drops of `Process`, `AnyOf`/`AllOf` and store and container op handles now
do the same, so their drop glue inlines where the handle dies. bank and
jobs drop a `Process` handle per customer or job right after spawning it.

```text
workload    before  after   delta     z
clock        5.067  5.000   -1.3%  -2.0
handoff      6.449  6.421   -0.4%  -0.8
conditions  13.213 13.127   -0.6%  -0.1
interrupts   6.754  6.801   +0.7%  +0.4
bank         3.346  3.177   -5.0%  -2.8
jobs         3.239  3.146   -2.9%  -2.0
store        2.457  2.447   -0.4%  -1.3
tank         2.413  2.416   +0.1%  +0.2
```

A 32-byte process slot (the process id moved to its own table) measured
neutral (handoff -1.2% z -2.0, tank +2.5% z +1.6, the rest within noise)
and was not kept.

### Retire a finished process inside its typed poll (kept)

When a process's future returned, the run loop called `retire`, which freed
the future through its vtable: the size and alignment from the vtable for
the pool class, then an indirect call to the drop (nothing to do for a
finished async block). The typed `poll_task` now does it on `Ready`: it
retires the slot (no process is current afterwards), drops the future with
its type known (the compiler sees the finished state), and gives the block
to its pool class, a constant. A new test pins that a hand-written future
is dropped once, with no process active, and that its memory serves later
processes.

```text
workload    before  after   delta     z
clock        5.009  5.074   +1.3%  +0.8
handoff      6.431  6.465   +0.5%  +1.2
conditions  13.169 13.215   +0.4%  -0.1
interrupts   6.788  6.720   -1.0%  -0.4
bank         3.220  3.107   -3.5%  -2.2
jobs         3.145  3.014   -4.2%  -2.7
store        2.417  2.392   -1.0%  -0.7
tank         2.448  2.426   -0.9%  +0.2
```

### Build a condition in one cheap pass when no child is processed (kept)

`new_condition` walked its children twice through an out-of-line closure
that also handled already-processed and failed children (cloning an
`Error`), and `Sim::timeout` was an out-of-line call. Now the first pass
only counts the children, checks they belong to the simulation, and notes
whether any is processed; when none is (the usual case) the second pass
registers the condition on each. Anything else goes to an out-of-line
`decide_condition` with the old logic. `Sim::timeout` is
`#[inline(always)]`.

```text
workload    before  after   delta     z
clock        5.096  5.162   +1.3%  +0.2
handoff      6.507  6.482   -0.4%  -0.5
conditions  13.254 12.326   -7.0%  -3.8
```

### Link free event slots through the slots (kept)

Free event slots were a `Vec<u32>` stack: a pop and a push with length and
capacity checks around every event's life. A free slot's `aux` (unused
while free) now links to the next free slot, from `free_event` in the
state. Micro `ev_alloc_free`: 5.85 ns to 4.63 ns.

```text
workload    before  after   delta     z
clock        5.108  5.186   +1.5%  +0.8
handoff      6.520  6.437   -1.3%  -1.1
conditions  12.530 12.127   -3.2%  -2.6
interrupts   6.649  6.706   +0.9%  +0.4
bank         3.145  3.118   -0.9%  -1.1
jobs         2.983  2.943   -1.3%  -1.4
store        2.403  2.377   -1.1%  -0.5
tank         2.456  2.393   -2.5%  -2.2
```

An ablation, not kept: a put served at once with nothing queued at the
current time skipping its event entirely (correct only when awaited at
once, as the store workload does) took store from 2.447 to 2.275 ms
(-7.0%). That bounds what a cheaper served-at-once op could still win
there for puts.

### Event handles without an engine count (kept)

Every `Event`, `Process`, `AnyOf` and `AllOf` held an `Rc<Inner>`, so each
clone and drop of a handle also moved the engine's strong count. Now each
live event slot holds one engine count, taken when the slot is made and
given back when it is freed, and a handle holds a bare pointer (`Eng`): a
handle to a live slot always points to a live engine. Operation slots
(resource, store and container requests) take no count, since their
handles hold the resource's `Rc`, which holds the engine. Micro
`ev_clone_drop`: 3.10 ns to 2.65 ns. New test: handles outlive their
simulation, and the last one frees the slot's value.

First try, every slot counted (eng1, against flist):

```text
workload    before  after   delta     z
handoff      6.517  6.258   -4.0%  -2.8
conditions  12.112 11.945   -1.4%  -1.6
interrupts   6.815  6.860   +0.7%  +1.1
bank         3.137  3.210   +2.4%  +2.6
jobs         2.966  3.027   +2.0%  +2.6
```

Kept, operation slots uncounted (eng2, against flist, two runs):

```text
workload    before  after   delta     z
clock        5.095  5.058   -0.7%  -0.7
handoff      6.454  6.181   -4.2%  -3.9
conditions  12.125 12.124   -0.0%  -0.6
interrupts   6.623  6.687   +1.0%  +0.8
bank         3.122  3.088   -1.1%  -1.0
jobs         2.958  3.030   +2.5%  +2.3
store        2.339  2.415   +3.2%  +3.0
tank         2.391  2.381   -0.4%  -0.4
```

The store and jobs rises are not in the work: store's operations now skip
an engine count inc and dec, and its profile is the same function by
function (free_event_outlined compiles to the same path plus one compare).
They read as code placement; kept for handoff, the furthest from the bar.

Not kept: an intrusive free list for the task pool and process slots
(neutral to +1.4% on bank, jobs, store, tank).

### Settle an operation served at once without an event (kept)

A store or container put or get served at once still made an event, stored
its value, queued its processing at the current time and freed it after.
When nothing else is queued at that time, that processing comes next and
changes nothing anyone can see, so inside `run` and `run_until` (never in
`step` or `run_until_event`, which stop between entries) the operation now
settles with no event: its handle says `SETTLED`, keeps the queue position
it was made at, and (a get) its item. Awaiting it returns at once.

What a user can still see is kept exact. `processed()` is true once the
queue moved past that position (it grows with every pop; a b0 restart or a
run's end bumps it). A condition or `run_until_event` that needs the event
makes it then: processed if the position is passed, else triggered with
its entry put in front of the queue, where it would have been. At most one
operation settles per position, so it is always the only one in front.
The other queues (features) never settle.

Measured bound before building it: a hack that skipped the event for both
puts and gets, ignoring the cases above, took store 2.413 to 2.107 ms
(-12.7%).

```text
workload    before  after   delta     z
clock        5.071  5.212   +2.8%  +2.0   rerun: 5.068 5.074 +0.1%
handoff      6.187  6.308   +2.0%  +1.6   rerun: 6.242 6.379 +2.2%
conditions  12.103 12.064   -0.3%  +0.6
interrupts   6.540  6.723   +2.8%  +1.1   rerun: 6.695 6.773 +1.2%
bank         3.063  3.131   +2.2%  +1.7   rerun: 3.117 3.139 +0.7%
jobs         3.012  2.987   -0.8%  -0.8
store        2.398  2.196   -8.4%  -3.8
tank         2.361  2.124  -10.1%  -3.0
```

New test: a scenario that looks at settled operations every way a user can
(before the wait, raced in conditions before and after the position passes,
dropped, kept past the run's end, run_until_event) gives the same log run
and stepped. Pushing the late entry at the back instead of the front, or
never counting a settled operation processed, fails it.
New lever: `bench/check.py [NAME]` checks a build's results on all eight
workloads against SimPy's (as the last compare.py printed them) in seconds.

### Build store and container handles in place (kept)

With the settled position and item, a store `Get` grew to 40 bytes and a
`Put` to 24, and `Store::get`, `Shared::get` and `Shared::op` (container)
were calls that returned them through the stack: the consumer's profile
showed 3% of samples on the first load after `Store::get` returned
(stalls.py's pattern). `Shared::put`/`get`, the container's `op` and the
public `put`/`get` are now inline, with the queued case (`queue_put`,
`queue_get`, `queue_op`) out of line returning only the event. The plain
store's `add`/`take` are inline too, the priority and filter cases out of
line.

```text
workload    before  after   delta     z     (settle1 -> sinl2)
clock        5.173  5.090   -1.6%  -1.8
handoff      6.268  6.305   +0.6%  +0.1
conditions  12.302 12.250   -0.4%  -0.3
interrupts   6.668  6.695   +0.4%  -0.3
bank         3.167  3.121   -1.4%  -0.1
jobs         2.974  3.001   +0.9%  +0.9
store        2.193  1.980   -9.7%  -3.8
tank         2.086  2.039   -2.3%  -2.5
```

On the way: inlining the container's `op` alone made tank 5% slower,
because `Container::get`/`put` (only `#[inline]`) then stayed calls that
returned the bigger handle; forcing them inline fixed it.

### Count the engine in event slots only once its owner is gone (kept)

Every counted slot took an engine strong count at alloc and gave it back
at free (1390a75). Removing those two counts outright made event_ping
1.2 ns faster per round (40.5 to 39.3 ns, min of three), the most of any
single engine feature (removing stamps, the per-wait token bump, the
interrupt check after a poll or the `started` write: under 0.3 ns each).
While the owning `Sim` lives it keeps the engine, so the slots need no
count. When it is dropped (after `teardown`) the engine is orphaned: the
live counted slots are counted once, take one engine count among them,
and from then on alloc and free keep that tally (a clone of the `Sim` can
still make events), giving the count back when it reaches zero. In normal
use alloc and free only test a flag. New test: handles made through a
clone after the owner is gone outlive the clone.

```text
workload    before  after   delta     z     rerun
clock        5.122  5.152   +0.6%  +0.8
handoff      6.462  6.189   -4.2%  -2.0     6.288 6.219 -1.1%
conditions  12.262 11.939   -2.6%  -1.4
interrupts   6.669  6.588   -1.2%  -1.2
bank         3.090  3.153   +2.0%  +2.0     3.112 3.177 +2.1%
jobs         2.994  3.105   +3.7%  +2.9     3.018 3.080 +2.0%
store        1.949  1.984   +1.8%  +2.4     1.986 1.998 +0.6%
tank         2.055  2.207   +7.4%  +3.8     2.117 2.274 +7.4%
```

The tank rise is placement, not work: the filler's poll compiles to the
same 908 instructions in both builds (only State field offsets move by 4
bytes), yet takes 14% more samples. Built both with
`-C llvm-args=-x86-branches-within-32B-boundaries` (the Skylake-family
JCC erratum: a jump that crosses or ends on a 32-byte boundary keeps its
window out of the uop cache), tank's rise drops to +1.8% and bank turns
to -3.0%, while handoff (-3.3%) and conditions (-2.1%) keep their gains:

```text
workload    before  after   delta     z     (both with 32B branch alignment)
clock        5.117  5.296   +3.5%  +2.3
handoff      6.399  6.188   -3.3%  -2.4
conditions  12.203 11.943   -2.1%  -1.7
interrupts   6.736  6.811   +1.1%  +0.6
bank         3.203  3.106   -3.0%  -3.6
jobs         3.008  3.033   +0.8%  +0.8
store        1.995  2.006   +0.6%  +0.8
tank         2.084  2.122   +1.8%  +1.3
```

So code placement alone moves a workload by up to about 7% on this CPU,
in either direction, from changes that do not touch its code. Kept for
handoff and conditions; the bar's runs need margin for placement.

### Inline a Sim clone's drop (kept)

`Sim`'s `Drop` and `Clone` were not `#[inline]`, so every process that
captured a clone paid a call to drop it (1.5% of bank's samples in
`Sim::drop`). The drop is now inline, with the owner's teardown out of line.

```text
workload    before  after   delta     z
clock        5.171  5.132   -0.8%  -1.0
bank         3.144  3.064   -2.5%  -2.3
jobs         3.087  2.939   -4.8%  -3.6
store        2.004  2.006   +0.1%  +0.9
handoff      6.213  6.385   +2.8%  +2.1   (no Sim drop per round: placement)
conditions  12.128 12.030   -0.8%  -1.1
interrupts   6.774  6.845   +1.0%  +0.2
tank         2.236  2.114   -5.4%  -2.2   (placement, back)
```

### No running length in the default queue (kept)

`Adaptive` kept `len` up to date on every push and pop (four read-modify-
writes of one word per handoff round), only to decide at a refill whether
radix mode has shrunk below 16 entries and should go back to the sorted
run. That decision now counts the buckets' lengths (one per set mask bit)
at the refill, and `len()` counts on demand. Micro: event_ping 39.5 to
38.3 ns per round, now_ping 11.8 to 10.9 ns per wait (min of three).

```text
workload    before  after   delta     z
clock        5.059  4.777   -5.6%  -3.0
handoff      6.366  6.043   -5.1%  -3.6
conditions  11.921 11.652   -2.3%  -1.6
interrupts   6.694  6.432   -3.9%  -1.7
bank         3.025  3.037   +0.4%  +0.8
jobs         2.899  2.931   +1.1%  +1.1
store        2.015  1.995   -1.0%  -1.7
tank         2.063  2.044   -0.9%  -1.2
```

### Prefetch what the next entry touches (kept)

After popping an entry, the run loop peeks at the next one in bucket 0
and prefetches its memory: for a wake, the process slot and the first and
last cache lines of its future; for a fire, the event slot and the future
of the process waiting on it. Each process runs once per step of the
clock, so with hundreds of processes their memory is out of L1 by the
time it is touched again (event_ping with 200 pairs costs 40.9 ns per
round against 36.7 ns with 2 pairs). Variants, against the last commit:

```text
variant                                   handoff  conditions  clock
event or process slot, first task line    -0.9%    -6.1%       -3.7%
+ the waiting process's future on fire    -1.7%   -10.0%       -2.6%
+ the future's last line (kept)           -2.7%   -10.9%       -2.1%   (vs previous row: handoff -2.7%, z -1.4)
+ slots two entries ahead                 +1.7%    +1.2%       -1.2%   (vs previous row; dropped)
```

Kept, 10 rounds:

```text
workload    before  after   delta     z
clock        4.705  4.589   -2.5%  -2.0
handoff      5.995  5.954   -0.7%  -0.9
conditions  11.527 10.249  -11.1%  -3.0
interrupts   6.510  6.561   +0.8%  +0.5
bank         3.047  3.032   -0.5%  -0.9
jobs         2.921  2.932   +0.4%  +0.0
store        1.978  1.984   +0.3%  -0.1
tank         2.034  2.084   +2.5%  +1.7
```

Handoff's misses are on the user's data: the shared `RefCell` and the
event slot reached through it, which no queue entry names.

### Queue slow paths take an entry's fields (kept)

`push_later` and `to_radix` took an `Entry` by value. On Windows x64 a
16-byte argument goes by reference, so the push sites built a stack copy
of the entry, and LLVM wrote it ahead of the fast-path branch: three
extra stores per push. They now take `(key, target, token)`; the
signaller's poll goes from 22 stack accesses to 10.

```text
workload    before  after   delta     z
clock        4.602  4.477   -2.7%  -1.8
handoff      5.865  5.866   +0.0%  -0.5
conditions  10.371 10.163   -2.0%  -2.5
interrupts   6.657  6.438   -3.3%  -2.3
bank         3.036  3.074   +1.3%  +1.1
jobs         2.961  2.936   -0.8%  -1.7
store        1.997  1.981   -0.8%  -0.2
tank         2.054  2.052   -0.1%  -0.3
```

### Drop per-wait bookkeeping: waiting_on, started, the post-poll interrupt check (kept)

Hacks first, each alone on handoff (6 rounds, all |z| <= 1): no
`started` write per resume -0.9%, no `current` reset -1.6%, no post-poll
interrupt check -0.7%, no stamps +0.2%, no `waiting_on` -2.2%, no
interrupt check in a resumed wait -2.2%; all together -5.4% (z -3.2).
Three of them go without changing behavior:

- `waiting_on` (the event a process waits on, written per wait and
  cleared per wake) existed so an interrupt could take the process's
  registration out of the event's waiters. The interrupt's token bump
  already makes that registration stale, and stale ones are skipped when
  the event fires, overwritten when alone, and now compacted out of an
  overflow list whenever it reaches 16, 32, 64... entries.
- `started` is set by a START entry (the fourth entry kind, pushed by a
  spawn) instead of by every resume.
- The check for an interrupt nobody took moves from every resume to the
  end of `deliver_interrupt`, the only place that sets one.

New test: a waiter interrupted 40 times among two fellows wakes last
(each re-wait joins at the back) and once; keeping only stale entries in
the compaction fails it.

```text
workload    before  after   delta     z
clock        4.373  4.460   +2.0%  +1.9
handoff      5.929  5.908   -0.3%  -1.3
conditions  10.218 10.241   +0.2%  +1.0
interrupts   6.409  6.080   -5.1%  -2.2
bank         3.042  3.009   -1.1%  -0.7
jobs         2.950  2.874   -2.6%  -2.6
store        1.997  1.968   -1.5%  -1.4
tank         2.061  2.048   -0.7%  -0.2
```

The single-hack numbers were mostly placement noise: together these
three bring handoff -0.3%.

### Clone a failed wait's error out of line (kept)

`outcome`, inlined into every wait's success path, cloned the error of a
failed event inline: a match over the error kinds with `Rc` increments,
in the middle of each process's poll. It now calls a cold function.

```text
workload    before  after   delta     z
clock        4.474  4.409   -1.5%  -1.3
handoff      5.970  5.869   -1.7%  -2.5
conditions  10.392 10.190   -1.9%  -1.7
interrupts   6.165  5.988   -2.9%  -1.5
bank         3.033  2.952   -2.6%  -1.4
jobs         2.876  2.853   -0.8%  -1.8
store        1.943  1.968   +1.3%  +1.6
tank         2.063  2.047   -0.8%  -0.4
```

A hint for what follows: cold code inlined into a poll costs even when it
never runs.

### Rejected: outlining more cold paths of push and wait_on

After the error clone, outlining looked worth trying elsewhere. Against
the error-clone build, 8 rounds:

```text
variant                                         handoff  store   jobs   tank
push_slow (new bucket, sorted insert) + wait_on_triggered   -0.1%  +4.8%  +3.3%  +3.1%
push_slow only                                  +2.4%    +4.5%  +1.6%  +2.1%
radix new-bucket filing only                    +0.8%    +0.7%  +0.0%  -0.3%
```

The sorted insert and the in-place path of `wait_on` are hot for store,
jobs and tank, and the rest gained nothing. Also measured and dropped:
the slot base from a static with the engine pointer kept (handoff +1.0%:
so slot pointers in handles, the real version of that hack, would not
pay); the engine pointer from a thread-local (5x slower: TLS is a call on
this target).

### Polls and the run loop use the System V calling convention (kept)

On Windows x64 only rax, rcx, rdx and r8-r11 are scratch registers;
rbx, rbp, rdi, rsi, r12-r15 and xmm6-xmm15 must be saved by any function
that uses them. A process's poll inlines the user's future and the engine
paths it calls, so it saved seven or eight registers (and xmm6) on every
resume. `Task::poll_task` is now `extern "sysv64-unwind"` on x86-64
(the default ABI elsewhere): rdi, rsi and xmm6-xmm15 become scratch, and
handoff's polls push five and six registers instead of seven and eight.
A Windows-convention function that calls a System V one must save all of
those itself, so every function between the public API and a poll is
System V too (`run_before`, `step_one`, `fire_rest`,
`deliver_interrupt`), and `run_until_event`'s loop moved into the engine
(`run_until_processed`): the save happens once per `run`, `step` or
`run_until_event` call. Before that, `deliver_interrupt` saved ten xmm
registers per interrupt and interrupts lost 5.6%.

The plain `sysv64` ABI is nounwind: a panic in a process (or the
unhandled-failure panic) aborted instead of leaving `run`. The `-unwind`
variant costs nothing measurable (sysv64 vs sysv64-unwind, 10 rounds: all
within 1.6%, |z| <= 1.8). New test: a panic in a process propagates out
of `run`, `step` and `run_until_event`.

```text
workload    before  after   delta     z
clock        4.373  4.271   -2.3%  -1.3
handoff      5.802  5.792   -0.2%  -0.4
conditions  10.278 10.161   -1.1%  -1.4
interrupts   5.983  5.952   -0.5%  -1.0
bank         2.982  2.921   -2.0%  -1.7
jobs         2.859  2.852   -0.3%  -0.5
store        2.001  1.999   -0.1%  -0.7
tank         2.076  2.048   -1.4%  -1.4
```

### Rejected: no reset of the current process after a poll

`resume` stored `current = NONE` after every poll. Keeping the process
current until the run loop runs user code outside a poll (a freed value's
drop, an interrupt nobody looked at, a failure's panic) or returns saved
the store, but the clears on those paths cost as much: against the System
V build, 10 rounds, handoff -0.8% and interrupts +3.2% (z +2.3). Kept from
it: a test that values and interrupt causes dropped by the run loop see no
active process, and that `step` and `run_until_event` leave none. Also
measured: taking an interrupt out of line (a cold call when one is
pending) cost interrupts 7.5% and bank 2.7%.

### Bucket 0 stores no keys (kept)

Every entry in the adaptive queue's bucket 0 has the key `last`, so b0
now holds `(target, token)` in 8 bytes, written with one store; a pop
rebuilds the entry with `last`. The stand-in engine of `examples/micro.rs`
had put 16-byte entries at +2.5 ns of the 37 ns round. A refill converts
runs into b0 one entry at a time instead of `extend_from_slice` (a
`memcpy` call per run of equal keys). Two writes (target, token) against
one packed u64 write, 10 rounds: store -1.9% (z -2.2), tank -1.6%
(z -2.0), the rest within 1%: the packed write is kept.

```text
workload    before  after   delta     z   (against the System V build, 10 rounds;
clock        4.338  4.291   -1.1%  -0.9    the two-write version; the packed one
handoff      5.767  5.576   -3.3%  -2.6    measured -2.3% handoff, -1.7%
conditions  10.190 10.097   -0.9%  -0.9    conditions, -2.1% jobs in a second run)
interrupts   5.941  5.869   -1.2%  -1.1
bank         2.919  2.947   +1.0%  +1.7
jobs         2.859  2.859   -0.0%  -0.5
store        2.003  2.004   +0.0%  +0.4
tank         2.046  2.050   +0.2%  +0.0
```

### The clock moves only when the popped key does (kept)

Every pop converted its key back to a time and stored both `now` and
`now_key`, though most entries are at the current time. The run loop now
compares the key and skips both when it is unchanged. `now` is always
`time(now_key)` now, also at the start and after `run_until`: a clock set
to -0.0 reads 0.0 at once instead of after the first entry (new test).

```text
workload    before  after   delta     z   (10 rounds)
clock        4.339  4.252   -2.0%  -1.7
handoff      5.630  5.611   -0.3%  -1.2
conditions  10.067  9.869   -2.0%  -2.3
interrupts   5.872  5.792   -1.4%  -0.8
bank         2.935  2.921   -0.5%  -0.5
jobs         2.809  2.778   -1.1%  -0.8
store        1.996  1.995   -0.0%  +0.3
tank         2.034  2.017   -0.8%  -0.2
```

### Task blocks are carved from chunks (kept)

Measured first: per rep, clock made 1188 allocator calls (1000 of them
for process futures) and handoff 768 (400), and 3-11% of their samples
fell in ntdll and msvcrt (heap calls, `memmove` of growing vectors,
committing and freeing pages). The task pool now carves blocks in order
from chunks (4 KB doubling to 256 KB) and keeps finished blocks by class
as before: no allocator call per future and a few frees per simulation.

Variants, all against the clock change, 8-10 rounds:

```text
variant                         clock  handoff   bank   tank   store
64-byte blocks (line-aligned)   +0.3%   -2.9%   -0.3%  +2.6%  +1.3%
16-byte blocks                  -3.0%   -1.3%   -3.4%  +1.2%  +0.0%
16-byte, skip to a line when a
  block would span an extra one -3.9%   -1.5%   -2.8%  -1.4%  +0.5%
```

Head to head the three are within noise (|delta| <= 1.5%, |z| <= 2.0):
the gain is the allocator calls, not alignment. Kept the plain 16-byte
carving. New test: 3000 live futures of 16 to 4100 bytes, finishing and
reusing blocks, each still sees its own data (carving 16 bytes short
crashes it).

### Rejected: pre-sized vectors, bucket memory handed between buckets

Per rep, handoff's buckets grew about 22 vectors to 4 KB each: the bucket a
run of pushes at `t+1` fills changes with the bits of `t`, and each keeps
its peak capacity. Two ways to spend less on growth, against the chunked
pool, 8-10 rounds:

```text
variant                                 clock  handoff  interrupts  bank   store  tank
capacities reserved at Sim::new         -0.6%   +1.5%      +5.7%   +5.1%  +5.5%  +5.7%
an emptied bucket's memory goes to the
  next bucket that must grow            +2.6%   +0.5%      -0.8%   +0.2%  +0.2%  -0.5%
```

Reserving 1 MB up front costs its page faults on every simulation, and
the hand-over gains nothing measurable: growth is not handoff's limiter.

### The run loop prefetches a task's first two lines (kept)

The hottest run-loop addresses for handoff sat behind the prefetch of the
next task: its size came from the vtable (two dependent loads after the
process slot) to prefetch the last line. Futures are 64 to 136 bytes, so
the loop now prefetches the first two lines, with no loads beyond the
task pointer. A third line (`+128`) measured the same on handoff and lost
clock's gain.

```text
workload    before  after   delta     z   (10 rounds)
clock        4.074  3.868   -5.1%  -3.6
handoff      5.418  5.362   -1.0%  -1.4
conditions   9.882  9.655   -2.3%  -2.1
interrupts   5.604  5.588   -0.3%  -0.4
bank         2.873  2.870   -0.1%  +0.1
jobs         2.820  2.775   -1.6%  -1.4
store        1.985  1.952   -1.7%  -0.5
tank         2.011  2.023   +0.6%  +0.2
```

### Refill writes bucket 0 in one pass (kept)

Since bucket 0 stores no keys, a radix refill converted each run of equal
keys entry by entry, with a capacity check per entry; `refill` rose from
1.2% to 3.5% of handoff's samples. It now reserves once and writes the
8-byte words in one unchecked loop.

```text
workload    before  after   delta     z   (10 rounds)
clock        3.965  3.967   +0.0%  +0.0
handoff      5.392  5.350   -0.8%  -0.9
conditions   9.568  9.374   -2.0%  -2.3
interrupts   5.597  5.588   -0.1%  -0.2
bank         2.916  2.918   +0.1%  +0.5
jobs         2.781  2.785   +0.1%  -0.2
store        1.983  1.993   +0.5%  +1.9
tank         2.040  2.049   +0.5%  +0.5
```

### Rejected: a 32-byte process slot, an inline free on handle drop, and more

Each against the refill-pass build, 10-16 rounds:

```text
change                                          handoff  others
process slot 40 -> 32 bytes (started bit
  packed into the event word)                    +0.4%   clock -2.9%, jobs +2.9% (z +2.2)
free the event inline when a handle drops it     +1.6%   conditions +1.8%, interrupts -3.0%
queue key of now + delay without the -0.0 fold   +2.8%   conditions -3.1%, bank -1.9%
  (16 rounds on handoff alone: z +3.6)
run's loop without the limit test (folded away)  +0.1%   all within 1.9%
fire's rest check as `more != NONE || !ok`       +0.5%   all within 1.2%
```

The third removes two instructions from every push and still loses 2.8%
on handoff: code placement moves handoff by about that much, so a change
is kept only when it wins across workloads.

Where handoff's remaining time goes (`--addr`, 25 reps): the two hottest
poll addresses are first touches of an event slot that left L1 during the
400 resumes since its last use: the signaller's `succeed` (4.0% of
samples) and the waiter dropping last round's event from its `RefCell`
(2.8%). 200 pairs of futures, process slots, events and `Rc` boxes are
about 90 KB, past the 32 KB L1; the engine can prefetch the next entry's
process and future, not the user data a future reaches.

### A refill copies its current-key runs in one pass (kept)

The radix refill found each run's length with one scan and copied it into
bucket 0 with a second. Runs at the new key now copy while the key
matches, in one pass; runs at other keys go to their buckets as before.

```text
workload    before  after   delta     z   (12 rounds)
clock        3.916  3.807   -2.8%  -2.1
handoff      5.426  5.352   -1.4%  -1.6
conditions   9.501  9.403   -1.0%  -1.2
interrupts   5.581  5.472   -1.9%  -0.8
bank         2.907  2.904   -0.1%  -1.0
jobs         2.812  2.814   +0.1%  +0.1
store        1.972  1.963   -0.5%  -0.8
tank         2.059  2.039   -1.0%  -2.4
```

## Final, second round

Two separate runs of `python bench/compare.py` on commit `d42e145`, the
ninth and last line of each block the workload's description. The bar was
105x for every workload's wait style in both runs.

Run 1:

```text
workload    side              median ms    min ms    max ms  vs SimPy
---------------------------------------------------------------------
clock       simpy                665.52    600.46    707.08      1.0x
clock       dse-rs wait            3.84      3.69      3.99    173.3x
clock       dse-rs timeout         7.57      7.42      8.69     87.9x
            1000 processes x 300 waits; every sample returned (now, count, checksum) = (480.0000000000025, 1000, 389910.0)

handoff     simpy                596.05    562.04    642.19      1.0x
handoff     dse-rs wait            5.39      5.28      5.54    110.6x
handoff     dse-rs timeout         7.05      7.00      7.21     84.5x
            200 pairs x 750 events; every sample returned (now, count, checksum) = (750, 200, 56175000)

conditions  simpy               1301.73   1257.11   1392.64      1.0x
conditions  dse-rs wait            9.42      9.33     10.71    138.2x
conditions  dse-rs timeout        11.01     10.68     11.50    118.2x
            500 pairs x 200 any_of races; every sample returned (now, count, checksum) = (190.45, 50000, 50000)

interrupts  simpy                893.49    879.20   1005.13      1.0x
interrupts  dse-rs wait            5.67      5.29      5.84    157.7x
interrupts  dse-rs timeout        10.48      9.91     11.44     85.3x
            500 pairs x 200 interrupts; every sample returned (now, count, checksum) = (299, 500, 100000)

bank        simpy                347.17    335.40    352.33      1.0x
bank        dse-rs wait            2.93      2.83      2.97    118.5x
bank        dse-rs timeout         3.39      3.26      4.52    102.5x
            10 branches x 2000 customers, 3 tellers; every sample returned (now, count, checksum) = (2057.404100851858, 20000, 149339.8871535348)

jobs        simpy                465.57    448.61    477.81      1.0x
jobs        dse-rs wait            2.78      2.72      2.88    167.6x
jobs        dse-rs timeout         3.25      3.15      3.36    143.0x
            20000 jobs, 3 priorities, 2 preemptive slots; every sample returned (now, count, checksum) = (20098.42711330416, 2459, 200786151.20259252)

store       simpy                238.23    232.70    245.15      1.0x
store       dse-rs wait            1.97      1.95      2.96    120.7x
store       dse-rs timeout         2.38      2.33      3.30    100.0x
            10 producers x 2000 items, 10 consumers, capacity 5; every sample returned (now, count, checksum) = (2152.2642709308266, 20000, 20926318.34258954)

tank        simpy                242.52    235.79    247.52      1.0x
tank        dse-rs wait            2.10      1.97      2.26    115.3x
tank        dse-rs timeout         2.50      2.41      2.61     97.1x
            10 + 10 pumps x 2000 amounts; every sample returned (now, count, checksum) = (2215.181048479654, 19990, 21372559.95436126)
```

Run 2 (the README's table):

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

Wait style against the first round's final table (`## Final` above):

```text
workload    before ms   x SimPy   run 1 ms  x SimPy   run 2 ms  x SimPy
clock            6.22     97.3       3.84    173.3       3.80    159.8
handoff          8.33     67.8       5.39    110.6       5.30    108.0
conditions      18.27     70.3       9.42    138.2       9.40    137.3
interrupts       7.73    113.2       5.67    157.7       5.93    151.8
bank             4.07     84.3       2.93    118.5       3.00    116.8
jobs             3.95    114.7       2.78    167.6       2.77    163.7
store            3.33     70.1       1.97    120.7       1.94    120.3
tank             3.44     69.5       2.10    115.3       2.02    117.3
```

Handoff has the least margin: its SimPy median moved between 565 and 596 ms
across this round's runs, so 5.30-5.39 ms is 105x at worst and 110x at best.


## After the Miri fixes

The fixes for what Miri found (see "Checked with Miri" in the README) leave
the run loop and the polls as they were. In clock, the hottest workload for
them, `run_before` and the process's `poll_task` compile to the same
instructions as before, except that `State`'s fields after the task pool
sit 24 bytes further on (the pool's new list of blocks no size class
serves). The default build still measures clock slower, `bench/ab.py`
with 30 rounds, base `a41156d`:

```text
workload    base   fixes   delta     z
clock      3.812   3.954   +3.7%  +4.7
handoff    5.335   5.349   +0.3%  +0.4
conditions 9.523   9.634   +1.2%  +1.8
interrupts 5.557   5.531   -0.5%  +0.0
bank       2.918   2.911   -0.2%  -0.4
jobs       2.812   2.789   -0.8%  -0.8
store      1.989   2.013   +1.2%  +1.6
tank       2.039   2.008   -1.5%  -2.5
```

That is placement. Clock against base, commit by commit (20 rounds):
+0.9%, +1.1%, +0.7% and +0.2% for the first four fixes, then +3.0% for
"Free a simulation that is dropped after a panic". Its three hottest
functions in clock (`poll_task`, `run_before`, `Adaptive::refill`) are the
same instructions as one commit earlier, moved by 16 to 432 bytes. Every
later commit keeps them the same instructions at the same addresses, and
measures +5.0% (the byte-order commit) and +3.7% (all of them). Built
both ways with `-C llvm-args=-x86-branches-within-32B-boundaries`, as in
"Count the engine in event slots only once its owner is gone" above, the
fixes cost nothing measurable:

```text
workload    base   fixes   delta     z     (both with 32B branch alignment)
clock      3.913   3.884   -0.7%  -1.4
handoff    5.505   5.442   -1.1%  -3.1
conditions 9.629   9.627   -0.0%  +0.2
interrupts 5.581   5.595   +0.3%  +1.1
bank       2.955   2.958   +0.1%  +0.9
jobs       2.860   2.798   -2.2%  -3.6
store      2.014   1.989   -1.2%  -2.5
tank       2.195   2.188   -0.3%  -0.4
```

`bench/check.py` gives the same results as `bench/expected.json` for all
sixteen workload and style pairs.
