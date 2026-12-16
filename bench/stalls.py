"""Find likely store-forwarding stalls in the release bench binary.

    python bench/stalls.py [--heap] [FUNC_SUBSTRING ...]

A load that reads more bytes than an earlier, nearby store wrote to the same
stack slot cannot be forwarded from that store: it waits until the store
retires (about a dozen cycles). This disassembles every function whose
demangled name contains one of the substrings (default: dse and bench code)
and prints each wide stack load that covers a narrower store made within the
previous 40 instructions of straight-line code, with no store in between
that wrote the whole load range. It also flags a wide load, soon after a
call, from the stack slot passed to the call in %rcx: on Windows x64 a
struct over 8 bytes is returned through such a slot, and the callee fills
it field by field. --heap also checks loads and stores through other base
registers (heuristic: a write to the register forgets its stores).
"""
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
from profile import symbols, tool  # noqa: E402

EXE = os.path.join(ROOT, "target", "release", "examples", "bench.exe")
SIZE = {"b": 1, "w": 2, "l": 4, "q": 8}
WIDE = {"movups": 16, "movaps": 16, "movdqu": 16, "movdqa": 16, "movupd": 16, "movapd": 16,
        "vmovups": 16, "vmovaps": 16, "vmovdqu": 16}
MEM = re.compile(r"(-?0x[0-9a-f]+|-?\d+)?\(%rsp\)")
ANY = re.compile(r"(-?0x[0-9a-f]+|-?\d+)?\((%r[a-z0-9]+)\)")
R32 = {"%rax": "%eax", "%rbx": "%ebx", "%rcx": "%ecx", "%rdx": "%edx", "%rsi": "%esi", "%rdi": "%edi",
       "%rbp": "%ebp", **{f"%r{i}": f"%r{i}d" for i in range(8, 16)}}


def access(mn, ops):
    """(kind, offset, size) for a stack store or load, else None."""
    parts = [p.strip() for p in re.split(r",(?![^(]*\))", ops)]
    if len(parts) != 2:
        return None
    src, dst = parts
    if mn in WIDE:
        size = WIDE[mn]
    elif mn.startswith("mov") and mn[-1] in SIZE and not mn.startswith(("movz", "movs", "movabs")):
        size = SIZE[mn[-1]]
    elif mn in ("movsd", "movss"):
        size = 8 if mn == "movsd" else 4
    elif mn.startswith(("movz", "movs")) and len(mn) >= 5 and mn[4] in SIZE:
        size = SIZE[mn[4]]  # movzbl: reads a byte
        m = MEM.fullmatch(src)
        return ("load", int(m.group(1) or "0", 0), size) if m else None
    else:
        return None
    m = MEM.fullmatch(dst)
    if m:
        return ("store", int(m.group(1) or "0", 0), size)
    m = MEM.fullmatch(src)
    if m:
        return ("load", int(m.group(1) or "0", 0), size)
    return None


def heap_access(mn, ops):
    """(kind, base, offset, size) for a load or store at OFF(%reg), reg not rsp."""
    parts = [p.strip() for p in re.split(r",(?![^(]*\))", ops)]
    if len(parts) != 2:
        return None
    src, dst = parts
    if mn in WIDE:
        size = WIDE[mn]
    elif mn.startswith("mov") and mn[-1] in SIZE and not mn.startswith(("movz", "movs", "movabs")):
        size = SIZE[mn[-1]]
    elif mn in ("movsd", "movss"):
        size = 8 if mn == "movsd" else 4
    else:
        return None
    m = ANY.fullmatch(dst)
    if m and m.group(2) != "%rsp":
        return ("store", m.group(2), int(m.group(1) or "0", 0), size)
    m = ANY.fullmatch(src)
    if m and m.group(2) != "%rsp":
        return ("load", m.group(2), int(m.group(1) or "0", 0), size)
    return None


def scan_heap(name, dis):
    """Wide loads at OFF(%reg) over narrower recent stores through the same %reg."""
    recent = []  # (index, base, offset, size, text)
    found = []
    for i, line in enumerate(dis.splitlines()):
        head, _, rest = line.partition(":")
        rest = rest.strip()
        if not rest or not re.fullmatch(r"\s*[0-9a-f]+", head):
            continue
        mn, _, ops = rest.replace("\t", " ").partition(" ")
        ops = ops.split("#")[0].strip()
        if mn.startswith(("call", "ret")):
            recent = []
            continue
        if mn.startswith("j"):
            continue
        a = heap_access(mn, ops)
        if a:
            kind, base, off, size = a
            if kind == "store":
                recent = [r for r in recent if not (r[1] == base and off <= r[2] and r[2] + r[3] <= off + size)]
                recent.append((i, base, off, size, f"{head.strip()} {rest}"))
            else:
                for (j, b, so, ss, text) in recent:
                    if b == base and ss < size and so < off + size and off < so + ss and i - j < 40:
                        found.append((text, f"{head.strip()} {rest}"))
                        break
        # A write to a register ends what we know about stores through it.
        last = ops.rsplit(",", 1)[-1].strip() if "," in ops else ""
        if last.startswith("%"):
            recent = [r for r in recent if r[1] != last and R32.get(r[1]) != last]
        recent = [r for r in recent if i - r[0] < 40]
    return found


def scan(name, lo, hi):
    base = 0x140000000
    dis = subprocess.run([tool("llvm-objdump"), "-d", "--no-show-raw-insn", f"--start-address={lo + base:#x}",
                          f"--stop-address={hi + base:#x}", EXE], capture_output=True, text=True).stdout
    recent = []  # (index, offset, size, text)
    found = []
    rcx_slot = None  # (index, offset) of the latest `leaq OFF(%rsp), %rcx`
    returned = None  # (index, offset, call text) after a call with rcx_slot
    for i, line in enumerate(dis.splitlines()):
        head, _, rest = line.partition(":")
        rest = rest.strip()
        if not rest or not re.fullmatch(r"\s*[0-9a-f]+", head):
            continue
        mn, _, ops = rest.replace("\t", " ").partition(" ")
        ops = ops.split("#")[0].strip()
        if mn == "leaq" and ops.endswith(", %rcx"):
            m = MEM.fullmatch(ops[: -len(", %rcx")])
            rcx_slot = (i, int(m.group(1) or "0", 0)) if m else None
        if mn.startswith(("j", "call", "ret")):
            if mn.startswith("call") and rcx_slot and i - rcx_slot[0] < 12:
                returned = (i, rcx_slot[1], f"{head.strip()} {rest}")
            elif mn.startswith("call"):
                returned = None
            recent = [r for r in recent if i - r[0] < 40] if mn.startswith("j") else []
            continue
        a = access(mn, ops)
        if not a:
            continue
        kind, off, size = a
        if kind == "store":
            recent = [r for r in recent if not (off <= r[1] and r[1] + r[2] <= off + size)]
            recent.append((i, off, size, f"{head.strip()} {rest}"))
            recent = [r for r in recent if i - r[0] < 40]
        else:
            if returned and size >= 16 and i - returned[0] < 12 and returned[1] <= off < returned[1] + 24 \
                    and not any(r[0] > returned[0] and r[1] <= off and off + size <= r[1] + r[2] for r in recent):
                found.append((f"(returned by) {returned[2]}", f"{head.strip()} {rest}"))
                continue
            for (j, so, ss, text) in recent:
                if ss < size and off <= so and so + ss <= off + size and i - j < 40:
                    found.append((text, f"{head.strip()} {rest}"))
                    break
                if ss < size and so < off + size and off < so + ss:
                    found.append((text, f"{head.strip()} {rest}"))
                    break
    if HEAP:
        found += [(f"(heap) {a}", b) for a, b in scan_heap(name, dis)]
    if found:
        print(f"\n{name[:140]}")
        for st, ld in found:
            print(f"    store {st}\n     load {ld}")


HEAP = False


def main():
    global HEAP
    args = sys.argv[1:]
    if "--heap" in args:
        HEAP = True
        args.remove("--heap")
    pats = args or ["dse::", "bench::"]
    syms = symbols(EXE)
    for k, (lo, name) in enumerate(syms[:-1]):
        if any(p in name for p in pats):
            scan(name, lo, syms[k + 1][0])


if __name__ == "__main__":
    main()
