"""The random tables the resource workloads read, shared by both sides.

    python bench/tables.py [path]     # default: bench/data/tables.txt

Seeded exactly as dse's bench/bench.py seeds its tables, so the numbers match
the earlier dse runs. Each line is one table:

    name rows cols v v v ...

with rows*cols values in row order, written with repr() so that every float
parses back to the same double on both sides.
"""
import os
import random
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_PATH = os.path.join(HERE, "data", "tables.txt")

BANK_BRANCHES, BANK_CUSTOMERS = 10, 2000
JOBS = 20000
PRODUCERS, ITEMS_EACH = 10, 2000
TANK_PUMPS, TANK_OPS = 10, 2000


def build():
    """Return {name: list of rows}, drawn in dse's bench order."""
    rng = random.Random()

    def exp(mean, n):
        return [rng.expovariate(1 / mean) for _ in range(n)]

    t = {}
    rng.seed("bank")
    t["bank_gaps"] = [exp(1.0, BANK_CUSTOMERS) for _ in range(BANK_BRANCHES)]
    t["bank_service"] = [exp(2.7, BANK_CUSTOMERS) for _ in range(BANK_BRANCHES)]
    rng.seed("jobs")
    t["job_gaps"] = [exp(1.0, JOBS)]
    t["job_work"] = [exp(1.7, JOBS)]
    t["job_priority"] = [[rng.choice((0, 1, 1, 2, 2, 2)) for _ in range(JOBS)]]
    rng.seed("store")
    t["produce_gaps"] = [exp(1.0, ITEMS_EACH) for _ in range(PRODUCERS)]
    t["consume_work"] = [exp(0.95, PRODUCERS * ITEMS_EACH)]
    rng.seed("tank")
    t["tank_gaps"] = [exp(1.0, TANK_OPS) for _ in range(2 * TANK_PUMPS)]
    t["tank_amounts"] = [[rng.uniform(1, 19) for _ in range(TANK_OPS)] for _ in range(2 * TANK_PUMPS)]
    return t


def write(path=DEFAULT_PATH):
    tables = build()
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        for name, rows in tables.items():
            cols = len(rows[0])
            values = " ".join(repr(v) for row in rows for v in row)
            f.write(f"{name} {len(rows)} {cols} {values}\n")
    return path


def read(path=DEFAULT_PATH):
    """Return {name: list of rows}, as build() made them."""
    tables = {}
    with open(path) as f:
        for line in f:
            name, rows, cols, *values = line.split()
            rows, cols = int(rows), int(cols)
            parse = int if name == "job_priority" else float
            flat = [parse(v) for v in values]
            tables[name] = [flat[r * cols:(r + 1) * cols] for r in range(rows)]
    return tables


if __name__ == "__main__":
    print(write(sys.argv[1] if len(sys.argv) > 1 else DEFAULT_PATH))
