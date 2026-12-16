"""SimPy 4 vs dse-rs on the eight workloads of dse's bench.

    python bench/compare.py [--reps 7] [--only clock,bank,...]

Both sides run the same model logic with the same random tables
(bench/tables.py writes them to bench/data/tables.txt; both sides read that
file). SimPy runs here, in-process; dse-rs runs as the release build of
examples/bench.rs, which times itself in-process. A sample on either side
times building the model, running it, and computing its result.

Per rep and workload, the sides alternate: SimPy once, then one fresh dse-rs
process that runs one untimed warmup rep and one timed rep per style. The
"wait" style waits with sim.wait(d); the "timeout" style awaits
sim.timeout(d), an event, as SimPy's source does. Every sample on every side
must return the same (now, count, checksum), or the script exits with an error.
"""
import gc
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import time

import simpy

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import tables  # noqa: E402

T = None  # the shared tables, loaded in main()


# --- (a) clock: independent processes waiting fixed delays -------------------
CLOCK_PROCS, CLOCK_WAITS = 1000, 300


def clock_proc(env, i, finish):
    d = 1 + (i % 7) * 0.1
    for _ in range(CLOCK_WAITS):
        yield env.timeout(d)
    finish.append(env.now)


def clock(env):
    finish = []
    for i in range(CLOCK_PROCS):
        env.process(clock_proc(env, i, finish))
    env.run()
    return env.now, len(finish), sum(finish)


# --- (b) handoff: a waiter receives values through fresh events --------------
HANDOFF_PAIRS, HANDOFF_ROUNDS = 200, 750


def handoff_waiter(env, box, totals):
    total = 0
    for _ in range(HANDOFF_ROUNDS):
        box[0] = env.event()
        total += yield box[0]
    totals.append(total)


def handoff_signaller(env, box):
    for k in range(HANDOFF_ROUNDS):
        yield env.timeout(1)
        box[0].succeed(k)


def handoff(env):
    totals = []
    for _ in range(HANDOFF_PAIRS):
        box = [None]
        env.process(handoff_waiter(env, box, totals))
        env.process(handoff_signaller(env, box))
    env.run()
    return env.now, len(totals), sum(totals)


# --- (c) conditions: service races patience via any_of(timeout, event) ------
RACE_PAIRS, RACE_ROUNDS, PATIENCE = 500, 200, 0.95


def race_delay(i, j):
    return 0.5 + ((i * 31 + j * 17) % 10) * 0.1


def race_customer(env, slot, stats):
    for _ in range(RACE_ROUNDS):
        served = env.event()
        slot[0] = served
        outcome = yield env.any_of([env.timeout(PATIENCE), served])
        if served in outcome:
            stats[0] += 1
        else:
            stats[1] += 1
            yield served


def race_server(env, i, slot):
    for j in range(RACE_ROUNDS):
        yield env.timeout(race_delay(i, j))
        slot[0].succeed(j)


def conditions(env):
    stats = [0, 0]
    for i in range(RACE_PAIRS):
        slot = [None]
        env.process(race_customer(env, slot, stats))
        env.process(race_server(env, i, slot))
    env.run()
    return env.now, stats[0], stats[1]


# --- (d) interrupts: a worker's long waits are cut short by an interrupter ---
INTERRUPT_PAIRS, INTERRUPTS = 500, 200


def interrupted(env, caught):
    n = 0
    while n < INTERRUPTS:
        try:
            yield env.timeout(100)
        except simpy.Interrupt:
            n += 1
    caught.append(n)


def interrupter(env, proc):
    for _ in range(INTERRUPTS):
        yield env.timeout(1)
        proc.interrupt()


def interrupts(env):
    caught = []
    for _ in range(INTERRUPT_PAIRS):
        proc = env.process(interrupted(env, caught))
        env.process(interrupter(env, proc))
    env.run()
    return env.now, len(caught), sum(caught)


# --- (e) bank: customers queue for tellers, holding a Resource with `with` ---
BANK_BRANCHES, BANK_CUSTOMERS, BANK_TELLERS = 10, 2000, 3


def bank_customer(env, counter, service, i, waits):
    arrive = env.now
    with counter.request() as req:
        yield req
        waits[i] = env.now - arrive
        yield env.timeout(service)


def bank_arrivals(env, counter, branch, waits):
    gaps, services, base = T["bank_gaps"][branch], T["bank_service"][branch], branch * BANK_CUSTOMERS
    for i in range(BANK_CUSTOMERS):
        yield env.timeout(gaps[i])
        env.process(bank_customer(env, counter, services[i], base + i, waits))


def bank(env):
    waits = [None] * (BANK_BRANCHES * BANK_CUSTOMERS)
    for branch in range(BANK_BRANCHES):
        env.process(bank_arrivals(env, simpy.Resource(env, capacity=BANK_TELLERS), branch, waits))
    env.run()
    return env.now, sum(w is not None for w in waits), sum(waits)


# --- (f) jobs: mixed priorities on a PreemptiveResource ----------------------
JOBS, MACHINES = 20000, 2


def job(env, machines, i, done):
    priority, remaining = T["job_priority"][0][i], T["job_work"][0][i]
    while True:
        with machines.request(priority=priority, preempt=priority == 0) as req:
            yield req
            start = env.now
            try:
                yield env.timeout(remaining)
                done[i] = env.now
                return
            except simpy.Interrupt:
                remaining -= env.now - start
                done[JOBS] += 1


def job_arrivals(env, machines, done):
    gaps = T["job_gaps"][0]
    for i in range(JOBS):
        yield env.timeout(gaps[i])
        env.process(job(env, machines, i, done))


def jobs(env):
    machines = simpy.PreemptiveResource(env, capacity=MACHINES)
    done = [None] * JOBS + [0]  # finish times, then the preemption count
    env.process(job_arrivals(env, machines, done))
    env.run()
    return env.now, done[JOBS], sum(done[:JOBS])


# --- (g) store: producers hand items to consumers through a bounded Store ----
STORE_CAPACITY, PRODUCERS, CONSUMERS, ITEMS_EACH = 5, 10, 10, 2000


def producer(env, store, p):
    gaps = T["produce_gaps"][p]
    for k in range(ITEMS_EACH):
        yield env.timeout(gaps[k])
        yield store.put(p * ITEMS_EACH + k)


def consumer(env, store, done):
    work = T["consume_work"][0]
    while True:
        item = yield store.get()
        yield env.timeout(work[item])
        done[item] = env.now


def store(env):
    shelf = simpy.Store(env, capacity=STORE_CAPACITY)
    done = [None] * (PRODUCERS * ITEMS_EACH)
    for p in range(PRODUCERS):
        env.process(producer(env, shelf, p))
    for _ in range(CONSUMERS):
        env.process(consumer(env, shelf, done))
    env.run()
    return env.now, sum(t is not None for t in done), sum(done)


# --- (h) tank: fillers and drainers share a Container ------------------------
TANK_CAPACITY, TANK_INIT, TANK_PUMPS, TANK_OPS = 100, 50, 10, 2000


def filler(env, tank, pump):
    gaps, amounts = T["tank_gaps"][pump], T["tank_amounts"][pump]
    for k in range(TANK_OPS):
        yield env.timeout(gaps[k])
        yield tank.put(amounts[k])


def drainer(env, tank, pump, done):
    gaps, amounts = T["tank_gaps"][pump], T["tank_amounts"][pump]
    for k in range(TANK_OPS):
        yield env.timeout(gaps[k])
        yield tank.get(amounts[k])
        done.append(env.now)


def tank(env):
    container = simpy.Container(env, capacity=TANK_CAPACITY, init=TANK_INIT)
    done = []
    for pump in range(TANK_PUMPS):
        env.process(filler(env, container, pump))
        env.process(drainer(env, container, TANK_PUMPS + pump, done))
    env.run()
    return env.now, len(done), sum(done) + container.level


WORKLOADS = [
    ("clock", clock, f"{CLOCK_PROCS} processes x {CLOCK_WAITS} waits"),
    ("handoff", handoff, f"{HANDOFF_PAIRS} pairs x {HANDOFF_ROUNDS} events"),
    ("conditions", conditions, f"{RACE_PAIRS} pairs x {RACE_ROUNDS} any_of races"),
    ("interrupts", interrupts, f"{INTERRUPT_PAIRS} pairs x {INTERRUPTS} interrupts"),
    ("bank", bank, f"{BANK_BRANCHES} branches x {BANK_CUSTOMERS} customers, {BANK_TELLERS} tellers"),
    ("jobs", jobs, f"{JOBS} jobs, 3 priorities, {MACHINES} preemptive slots"),
    ("store", store, f"{PRODUCERS} producers x {ITEMS_EACH} items, {CONSUMERS} consumers, capacity {STORE_CAPACITY}"),
    ("tank", tank, f"{TANK_PUMPS} + {TANK_PUMPS} pumps x {TANK_OPS} amounts"),
]

STYLES = ["wait", "timeout"]


def cargo():
    found = shutil.which("cargo")
    if found:
        return found
    home = os.path.join(os.path.expanduser("~"), ".cargo", "bin", "cargo")
    for candidate in (home, home + ".exe"):
        if os.path.exists(candidate):
            return candidate
    sys.exit("cargo not found: put ~/.cargo/bin on PATH")


def build_rust():
    subprocess.run([cargo(), "build", "--release", "--quiet", "--example", "bench"], cwd=ROOT, check=True)
    exe = os.path.join(ROOT, "target", "release", "examples", "bench" + (".exe" if os.name == "nt" else ""))
    if not os.path.exists(exe):
        sys.exit(f"missing {exe}")
    return exe


def time_simpy(model):
    gc.collect()
    start = time.perf_counter()
    result = model(simpy.Environment())
    return time.perf_counter() - start, result


def time_rust(exe, table_path, name):
    # Warm up for at least 300 ms in the fresh process: its first runs would
    # otherwise see a CPU clock still ramping up, which SimPy's long runs do not.
    out = subprocess.run([exe, "--tables", table_path, "--only", name, "--reps", "1", "--warmup", "1", "--warmup-ms", "300"],
                         cwd=ROOT, check=True, capture_output=True, text=True).stdout
    runs = {}
    for line in out.splitlines():
        r = json.loads(line)
        runs[r["style"]] = (r["samples_ms"][0] / 1e3, tuple(r["result"]))
    return runs


def main():
    global T
    reps = int(sys.argv[sys.argv.index("--reps") + 1]) if "--reps" in sys.argv else 7
    only = sys.argv[sys.argv.index("--only") + 1].split(",") if "--only" in sys.argv else None
    table_path = tables.write()
    T = tables.read(table_path)
    exe = build_rust()
    print(f"Python {platform.python_version()}, SimPy {simpy.__version__}, {platform.processor() or platform.machine()}; "
          f"{reps} reps per side, sides alternate")
    print()
    header = f"{'workload':<11} {'side':<16} {'median ms':>10} {'min ms':>9} {'max ms':>9} {'vs SimPy':>9}"
    print(header)
    print("-" * len(header))
    report = []
    for name, model, size in WORKLOADS:
        if only and name not in only:
            continue
        sides = ["simpy"] + [f"dse-rs {s}" for s in STYLES]
        times = {side: [] for side in sides}
        results = {side: set() for side in sides}
        for rep in range(reps):
            steps = ["simpy", "rust"] if rep % 2 == 0 else ["rust", "simpy"]
            for step in steps:
                if step == "simpy":
                    elapsed, result = time_simpy(model)
                    times["simpy"].append(elapsed)
                    results["simpy"].add(result)
                else:
                    for style, (elapsed, result) in time_rust(exe, table_path, name).items():
                        times[f"dse-rs {style}"].append(elapsed)
                        results[f"dse-rs {style}"].add(result)
        distinct = set().union(*results.values())
        if len(distinct) != 1:
            sys.exit(f"{name}: results differ: {results}")
        base = statistics.median(times["simpy"])
        rows = []
        for side in sides:
            samples = times[side]
            median = statistics.median(samples)
            row = (name, side, median * 1e3, min(samples) * 1e3, max(samples) * 1e3, base / median)
            rows.append(row)
            print(f"{row[0]:<11} {row[1]:<16} {row[2]:>10.2f} {row[3]:>9.2f} {row[4]:>9.2f} {row[5]:>8.1f}x")
        print(f"{'':<11} {size}; every sample returned (now, count, checksum) = {distinct.pop()}")
        print()
        report.append({"workload": name, "size": size, "rows": rows})
    with open(os.path.join(HERE, "data", "last_compare.json"), "w") as f:
        json.dump(report, f, indent=1)


if __name__ == "__main__":
    main()
