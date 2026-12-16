"""Rust-only timings, for iterating on dse-rs between full compare.py runs.

    python bench/quick.py [--reps 15] [--warmup 3] [--only clock,bank] [--style wait]
                          [--features queue-binary] [--rounds 1]

Builds examples/bench.rs in release (with --features, into its own target
directory), runs it --rounds times in fresh processes, and prints the median,
min and max over all samples. The ratio column divides the SimPy median of the
last `compare.py` run (bench/data/last_compare.json) by the Rust median.
"""
import json
import os
import statistics
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import compare  # noqa: E402
import tables  # noqa: E402


def opt(name, default):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default


def build(features):
    target = os.path.join(ROOT, "target", f"quick-{features}" if features else "")
    cmd = [compare.cargo(), "build", "--release", "--quiet", "--example", "bench"]
    if features:
        cmd += ["--features", features, "--target-dir", target]
    else:
        target = os.path.join(ROOT, "target")
    subprocess.run(cmd, cwd=ROOT, check=True)
    return os.path.join(target, "release", "examples", "bench" + (".exe" if os.name == "nt" else ""))


def simpy_medians():
    path = os.path.join(HERE, "data", "last_compare.json")
    if not os.path.exists(path):
        return {}
    with open(path) as f:
        return {w["workload"]: w["rows"][0][2] for w in json.load(f)}


def run(exe, reps, warmup, only, style, rounds):
    samples, results, allocs = {}, {}, {}
    table_path = tables.write()
    for _ in range(rounds):
        cmd = [exe, "--tables", table_path, "--reps", str(reps), "--warmup", str(warmup), "--warmup-ms", "300",
               "--style", style]
        if only:
            cmd += ["--only", only]
        for line in subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True).stdout.splitlines():
            r = json.loads(line)
            key = (r["workload"], r["style"])
            samples.setdefault(key, []).extend(r["samples_ms"])
            results.setdefault(key, set()).add(tuple(r["result"]))
            allocs[key] = r.get("allocs", 0)
    return samples, results, allocs


def main():
    reps, warmup = int(opt("--reps", 15)), int(opt("--warmup", 3))
    rounds = int(opt("--rounds", 1))
    only, style, features = opt("--only", None), opt("--style", "wait"), opt("--features", None)
    exe = build(features)
    base = simpy_medians()
    samples, results, allocs = run(exe, reps, warmup, only, style, rounds)
    print(f"features={features or 'default'} reps={reps}x{rounds} warmup={warmup}")
    for (name, side), s in samples.items():
        med = statistics.median(s)
        ratio = f"{base[name] / med:7.1f}x" if name in base else ""
        flag = "" if len(results[(name, side)]) == 1 else "  RESULTS DIFFER"
        counted = f"  allocs {allocs[(name, side)]}" if allocs[(name, side)] else ""
        print(f"{name:<11} {side:<8} median {med:7.3f}  min {min(s):7.3f}  max {max(s):7.3f}  {ratio}{counted}{flag}")


if __name__ == "__main__":
    main()
