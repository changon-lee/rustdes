"""A/B timing of two builds of the Rust bench, interleaved to share the noise.

    python bench/ab.py --save NAME                 # build, keep the exe as target/ab/NAME.exe
    python bench/ab.py A B [--rounds 6] [--reps 7] [--only clock,bank] [--style wait]

A and B name saved exes ("." builds the working tree first). Each round runs
A and B once each, in alternating order, every run a fresh process with the
300 ms warm-up. Prints per workload: medians over all samples, the change
from A to B, and the rank-sum z score over per-run medians (samples within
one process are correlated, so a run is the unit; |z| > 2 is beyond the
run-to-run noise).
Results must agree between A and B, or the script exits.
"""
import json
import os
import shutil
import statistics
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import compare  # noqa: E402
import tables  # noqa: E402

AB = os.path.join(ROOT, "target", "ab")


def opt(name, default):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default


def exe_for(name):
    if name == ".":
        return compare.build_rust()
    path = os.path.join(AB, name + ".exe")
    if not os.path.exists(path):
        sys.exit(f"no saved build {path}")
    return path


def run(exe, table_path, reps, only, style):
    cmd = [exe, "--tables", table_path, "--reps", str(reps), "--warmup", "1", "--warmup-ms", "300", "--style", style]
    if only:
        cmd += ["--only", only]
    out = {}
    for line in subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True).stdout.splitlines():
        r = json.loads(line)
        out[(r["workload"], r["style"])] = (r["samples_ms"], tuple(r["result"]))
    return out


def ranksum_z(a, b):
    """Mann-Whitney U as a z score; positive when b is larger."""
    both = sorted([(x, 0) for x in a] + [(x, 1) for x in b])
    rank_b = sum(i + 1 for i, (_, side) in enumerate(both) if side == 1)
    n1, n2 = len(a), len(b)
    u = rank_b - n2 * (n2 + 1) / 2
    mean, sd = n1 * n2 / 2, (n1 * n2 * (n1 + n2 + 1) / 12) ** 0.5
    return (u - mean) / sd if sd else 0.0


def main():
    if "--save" in sys.argv:
        name = opt("--save", None)
        os.makedirs(AB, exist_ok=True)
        shutil.copy(compare.build_rust(), os.path.join(AB, name + ".exe"))
        print(f"saved target/ab/{name}.exe")
        return
    names = [a for a in sys.argv[1:3]]
    rounds, reps = int(opt("--rounds", 10)), int(opt("--reps", 5))
    only, style = opt("--only", None), opt("--style", "wait")
    exes = [exe_for(n) for n in names]
    table_path = tables.write()
    samples = [{}, {}]
    results = {}
    for r in range(rounds):
        order = [0, 1] if r % 2 == 0 else [1, 0]
        for side in order:
            for key, (s, res) in run(exes[side], table_path, reps, only, style).items():
                samples[side].setdefault(key, []).append(s)
                results.setdefault(key, set()).add(res)
    print(f"A={names[0]} B={names[1]} rounds={rounds} reps={reps}")
    for key in samples[0]:
        if len(results[key]) != 1:
            sys.exit(f"{key}: results differ: {results[key]}")
        a, b = samples[0][key], samples[1][key]
        ma, mb = (statistics.median([x for run_ in s for x in run_]) for s in (a, b))
        z = ranksum_z([statistics.median(r) for r in a], [statistics.median(r) for r in b])
        print(f"{key[0]:<11} {key[1]:<8} A {ma:7.3f}  B {mb:7.3f}  {100 * (mb - ma) / ma:+6.1f}%  z {z:+5.1f}")


if __name__ == "__main__":
    main()
