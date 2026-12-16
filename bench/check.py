"""Check that a build returns SimPy's results on every workload, fast.

    python bench/check.py [NAME]   # NAME: a build saved by ab.py --save; default: build now

The expected (now, count, checksum) of each workload is SimPy's, as the last
compare.py run printed it (bench/expected.json; --record FILE refreshes it
from a saved compare.py output).
compare.py stays the authority; this is the quick check between changes.
"""

import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import compare  # noqa: E402
import tables  # noqa: E402

EXPECTED = os.path.join(HERE, "expected.json")


def record(compare_output):
    """Store the result tuples from a saved compare.py output."""
    expected, name = {}, None
    for line in open(compare_output):
        parts = line.split()
        if parts and parts[1:2] == ["simpy"]:
            name = parts[0]
        if "every sample returned" in line:
            expected[name] = eval(line.split(" = ", 1)[1])  # a tuple of numbers printed by compare.py
    json.dump(expected, open(EXPECTED, "w"), indent=1)
    print(f"recorded {len(expected)} workloads")


def main():
    if "--record" in sys.argv:
        return record(sys.argv[sys.argv.index("--record") + 1])
    args = [a for a in sys.argv[1:] if not a.startswith("-")]
    exe = os.path.join(ROOT, "target", "ab", args[0] + ".exe") if args else compare.build_rust()
    expected = json.load(open(EXPECTED))
    path = tables.write()
    bad = 0
    for name, want in expected.items():
        out = subprocess.run([exe, "--tables", path, "--only", name, "--reps", "1", "--warmup", "0"],
                             cwd=ROOT, check=True, capture_output=True, text=True).stdout
        for line in out.splitlines():
            r = json.loads(line)
            ok = tuple(r["result"]) == tuple(want)
            bad += not ok
            print(f"{name:<11} {r['style']:<8} {'same' if ok else 'DIFFERENT: ' + str(r['result']) + ' vs ' + str(want)}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
