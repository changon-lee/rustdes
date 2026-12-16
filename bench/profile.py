"""Flat profile of the Rust bench, from instruction-pointer samples.

    python bench/profile.py --only bank [--style wait] [--reps 30] [--top 25] [--addr FUNC]
                            [--annotate FUNC]

Runs the release bench with --profile (Windows only: a helper thread samples
the main thread every ~20us), maps each sample to the function that contains
it with llvm-nm (rustup component llvm-tools), and prints the share of samples
per function. Inlined code counts toward the function it was inlined into.
--addr FUNC also prints the hottest addresses inside functions matching FUNC,
for reading next to `llvm-objdump -d`. --annotate FUNC prints the
disassembly of the first function matching FUNC with each instruction's
share of all samples.
"""
import bisect
import collections
import glob
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import compare  # noqa: E402
import tables  # noqa: E402


def opt(name, default):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default


def tool(name):
    pattern = os.path.join(os.path.expanduser("~"), ".rustup", "toolchains", "*", "lib", "rustlib", "*", "bin", name + ".exe")
    found = glob.glob(pattern)
    if not found:
        sys.exit(f"{name} not found: rustup component add llvm-tools")
    return found[0]


def symbols(exe):
    out = subprocess.run([tool("llvm-nm"), "--defined-only", "-C", exe], capture_output=True, text=True, check=True).stdout
    base = 0x140000000
    syms = []
    for line in out.splitlines():
        parts = line.split(" ", 2)
        if len(parts) == 3 and parts[1] in "tT":
            syms.append((int(parts[0], 16) - base, parts[2]))
    syms.sort()
    # Past the last function: other modules (ntdll, kernel) or unnamed code.
    syms.append((syms[-1][0] + 0x10000, "(outside the image)"))
    return syms


def main():
    only, style = opt("--only", "clock"), opt("--style", "wait")
    reps, top, addr = int(opt("--reps", 30)), int(opt("--top", 25)), opt("--addr", None)
    annotate = opt("--annotate", None)
    saved = opt("--exe", None)  # a build saved by ab.py --save NAME
    exe = os.path.join(ROOT, "target", "ab", saved + ".exe") if saved else compare.build_rust()
    out = os.path.join(HERE, "data", "profile.txt")
    subprocess.run([exe, "--tables", tables.write(), "--only", only, "--style", style, "--reps", str(reps),
                    "--warmup", "2", "--profile", out], cwd=ROOT, check=True, capture_output=True)
    rvas = [int(x, 16) for x in open(out).read().split()]
    syms = symbols(exe)
    starts = [a for a, _ in syms]
    per_fn, per_addr = collections.Counter(), collections.Counter()
    for r in rvas:
        i = bisect.bisect_right(starts, r) - 1
        name = syms[i][1] if i >= 0 else "?"
        per_fn[name] += 1
        if addr and addr in name:
            per_addr[(name, r + 0x140000000)] += 1
    total = len(rvas)
    print(f"{only} {style}: {total} samples")
    for name, n in per_fn.most_common(top):
        print(f"{100 * n / total:6.2f}%  {name[:150]}")
    for (name, a), n in sorted(per_addr.items(), key=lambda kv: -kv[1])[:40]:
        print(f"{100 * n / total:6.2f}%  {a:x}  {name[:80]}")
    if annotate:
        print_annotated(exe, syms, rvas, annotate, total)


def print_annotated(exe, syms, rvas, pattern, total):
    """Disassemble the hottest function matching `pattern`, with sample shares."""
    base = 0x140000000
    starts = [a for a, _ in syms]
    hits = collections.Counter()
    for r in rvas:
        i = bisect.bisect_right(starts, r) - 1
        if i >= 0 and pattern in syms[i][1]:
            hits[i] += 1
    if not hits:
        print(f"no samples in a function matching {pattern}")
        return
    i = hits.most_common(1)[0][0]
    lo, hi = syms[i][0], syms[i + 1][0]
    counts = collections.Counter(r for r in rvas if lo <= r < hi)
    dis = subprocess.run([tool("llvm-objdump"), "-d", "--no-show-raw-insn", f"--start-address={lo + base:#x}",
                          f"--stop-address={hi + base:#x}", exe], capture_output=True, text=True, check=True).stdout
    print(f"\n{syms[i][1][:150]}: {100 * hits[i] / total:.2f}% of samples")
    for line in dis.splitlines():
        head, _, rest = line.partition(":")
        try:
            a = int(head.strip(), 16) - base
        except ValueError:
            continue
        n = counts.get(a, 0)
        share = f"{100 * n / total:5.2f}" if n else "     "
        print(f"{share}  {a + base:x} {' '.join(rest.split())[:110]}")


if __name__ == "__main__":
    main()
