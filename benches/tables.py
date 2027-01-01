#!/usr/bin/python3
"""Prints Markdown tables from the samples that run.sh writes, for either benchmark.

usage: benches/tables.py <directory with system-1.tsv .. mimalloc-3.tsv>

A cell pools the samples of all rounds. p10 and p90 are the first and
last deciles of statistics.quantiles (its default, exclusive method), shown relative to
the median.
"""

import os
import statistics
import sys

ALLOCATORS = ["system", "mimalloc"]
# What each benchmark is about, and what it is measured against: exec, pipeline.
PAIRS = [("manifold", "direct-depth"), ("cached", "(engine)")]


class Cell:
    def __init__(self):
        self.samples, self.counts = [], set()

    @property
    def median(self):
        return statistics.median(self.samples)

    def __str__(self):
        median = self.median
        deciles = statistics.quantiles(self.samples, n=10) if len(self.samples) > 1 else [median]
        low, high = ((d / median - 1) * 100 if median else 0 for d in (deciles[0], deciles[-1]))
        lines = [f"{median:,.0f} ns", f"{low:+.0f}/{high:+.0f}%"]
        # More than one entry means that rounds disagreed: show all of them.
        for allocs, size in sorted(self.counts):
            lines += [f"{allocs:,} alloc{'' if allocs == 1 else 's'}", f"{size:,} B"]
        return "<br>".join(lines)


def unique(items):
    return list(dict.fromkeys(items))


def read(directory, allocator):
    """{(scenario, n, executor): Cell}, in file order."""
    cells = {}
    for round_ in (1, 2, 3):
        path = os.path.join(directory, f"{allocator}-{round_}.tsv")
        if not os.path.exists(path):
            print(f"warning: no {path}", file=sys.stderr)
            continue
        with open(path) as file:
            for line in file:
                fields = line.rstrip("\n").split("\t")
                if fields[0] == "scenario":
                    continue
                if len(fields) != 7 or not fields[6]:
                    print(f"warning: {path}: skipped {line[:60]!r}", file=sys.stderr)
                    continue
                scenario, n, executor, allocs, size, _, samples = fields
                cell = cells.setdefault((scenario, int(n), executor), Cell())
                cell.samples += map(float, samples.split())
                cell.counts.add((int(allocs), int(size)))
    counts = unique(len(c.samples) for c in cells.values())
    if len(counts) > 1:
        print(f"warning: {allocator}: cells have different sample counts: {counts}", file=sys.stderr)
    return cells


def table(header, rows, left=1):
    print("| " + " | ".join(header) + " |")
    print("|" + "---|" * left + "---:|" * (len(header) - left))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def sizes_of(cells, scenario=None):
    return sorted({n for s, n, _ in cells if scenario in (None, s)})


def size_headers(sizes):
    return [f"n = {n:,}" for n in sizes]


def ratio(cells, scenario, n, over, under):
    a, b = cells.get((scenario, n, over)), cells.get((scenario, n, under))
    return a.median / b.median if a and b else None


def results(cells):
    for scenario in unique(s for s, _, _ in cells):
        sizes = sizes_of(cells, scenario)
        print(f"### `{scenario}`\n")
        rows = []
        for executor in unique(e for s, _, e in cells if s == scenario):
            found = [cells.get((scenario, n, executor)) for n in sizes]
            rows.append([executor] + [str(c) if c else "" for c in found])
        table(["executor"] + size_headers(sizes), rows)


def to_control(data, subject, control):
    """Subject time over control time, for every allocator."""
    merged = {}
    for cells in data.values():
        merged.update(cells)
    print(f"## `{subject}` against the control\n")
    print(f"Each cell is `{subject}` time divided by `{control}` time, **{' / '.join(data)}**. Above 1, `{subject}` is slower.\n")
    sizes, rows = sizes_of(merged), []
    for scenario in unique(s for s, _, _ in merged):
        row = []
        for n in sizes:
            found = [ratio(cells, scenario, n, subject, control) for cells in data.values()]
            row.append("" if not any(found) else " / ".join(f"{r:.2f}" if r else "-" for r in found))
        # A scenario of documents has no control.
        if any(row):
            rows.append([f"`{scenario}`"] + row)
    table(["scenario"] + size_headers(sizes), rows)


def ratios(data, reference):
    """Baseline time over subject time, for every baseline and allocator."""
    merged = {}
    for cells in data.values():
        merged.update(cells)
    print(f"## Ratios to `{reference}`\n")
    print(f"Each cell is baseline time divided by `{reference}` time, **{' / '.join(data)}**. Above 1, `{reference}` is faster.\n")
    sizes, rows = sizes_of(merged), []
    for scenario in unique(s for s, _, _ in merged):
        for executor in unique(e for s, _, e in merged if s == scenario):
            if executor.startswith("(") or executor.startswith(reference):
                continue
            row = []
            for n in sizes:
                found = [ratio(cells, scenario, n, executor, reference) for cells in data.values()]
                row.append("" if not any(found) else " / ".join(f"{r:.2f}" if r else "-" for r in found))
            rows.append([f"`{scenario}`", executor] + row)
    table(["scenario", "baseline"] + size_headers(sizes), rows, left=2)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    data = {a: read(sys.argv[1], a) for a in ALLOCATORS}
    data = {a: cells for a, cells in data.items() if cells}
    if not data:
        sys.exit(f"no samples in {sys.argv[1]}")
    executors = {executor for cells in data.values() for _, _, executor in cells}
    subject, control = next((pair for pair in PAIRS if pair[0] in executors), PAIRS[0])
    to_control(data, subject, control)
    ratios(data, subject)
    for allocator, cells in data.items():
        print(f"## Results ({allocator})\n")
        results(cells)


main()
