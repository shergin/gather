#!/usr/bin/env python3
"""Measures how long generated crates take to compile, and what they compile to.

usage: measure.py run [--rounds R] [--work DIR] [VARIANT ...]
       measure.py report [--work DIR] [--cpu]
       measure.py list

`run` measures the variants named, or all of them, and adds what it finds to
`results.jsonl` in the work directory. `report` prints tables of everything in that file.
"""

import argparse
import collections
import datetime
import glob
import json
import os
import resource
import shutil
import statistics
import subprocess
import sys
import time

import generate
import ir

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.join(HERE, "..", "..")

VARIANTS = {f"mixed-{n}": {"kind": "mixed", "types": n} for n in (10, 100, 200, 400)}
VARIANTS |= {f"{kind}-100": {"kind": kind, "types": 100} for kind in generate.KINDS if kind != "mixed"}
VARIANTS |= {f"mixed-100-{style}": {"kind": "mixed", "types": 100, "style": style} for style in ("item", "pointer", "whole", "match")}
VARIANTS |= {f"{kind}-100-{style}": {"kind": kind, "types": 100, "style": style}
             for kind, style in [("ref", "pointer"), ("ref", "match"), ("async", "boxed"), ("batch", "boxed")]}

STEPS = ["check", "debug", "body", "async", "field", "fresh", "release"]


def output(*command):
    try:
        return subprocess.run(command, cwd=HERE, capture_output=True, text=True).stdout.strip()
    except FileNotFoundError:
        return "unknown"


def machine():
    if sys.platform == "darwin":
        cpu, memory = output("sysctl", "-n", "machdep.cpu.brand_string"), int(output("sysctl", "-n", "hw.memsize"))
    else:
        with open("/proc/cpuinfo") as f:
            cpu = next((line.split(":")[1].strip() for line in f if line.startswith("model name")), "unknown")
        memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
    return {"cpu": cpu, "cores": os.cpu_count(), "memory_gib": round(memory / 2**30), "rustc": output("rustc", "--version"), "date": datetime.date.today().isoformat()}


class Crate:
    def __init__(self, name, work):
        self.work = work
        self.options = generate.options(**VARIANTS[name], crates=os.path.join(work, "source", "crates"))
        self.path = os.path.join(work, "crates", name)
        shutil.rmtree(self.path, ignore_errors=True)
        self.write()

    def write(self, edit=None):
        return generate.write(generate.render(self.options, edit), self.path)

    def cargo(self, command, *rest, target="target", **env):
        """Runs cargo, from this directory so that the repository's toolchain is used."""
        line = ["cargo", command, "--offline", "--quiet", "--manifest-path", os.path.join(self.path, "Cargo.toml"), *rest]
        env = os.environ | {"CARGO_TARGET_DIR": os.path.join(self.work, target), "CARGO_TERM_COLOR": "never"} | env
        before, start = resource.getrusage(resource.RUSAGE_CHILDREN), time.monotonic()
        done = subprocess.run(line, cwd=HERE, env=env, capture_output=True, text=True)
        wall, after = time.monotonic() - start, resource.getrusage(resource.RUSAGE_CHILDREN)
        if done.returncode:
            sys.exit(f"{' '.join(line)}\n{done.stderr}")
        return {"wall": wall, "cpu": after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime}

    def clean(self):
        self.cargo("clean", "-p", "probe")
        self.cargo("clean", "-p", "probe", "--release")

    def edited(self, edit):
        """The time of a build after an edit, from a build without it."""
        assert self.write(edit), "the edit changes nothing"
        taken = self.cargo("build")
        self.write()
        self.cargo("build")
        return taken

    def times(self):
        """One round of every timing."""
        self.clean()
        times = {"check": self.cargo("check")}
        self.clean()
        times["debug"] = self.cargo("build")
        times["fresh"] = self.cargo("build")
        if self.options.kind != "anchor":
            times["body"] = self.edited("body")
            times["field"] = self.edited("field")
        if self.options.kind == "mixed":
            times["async"] = self.edited("async")
        times["release"] = self.cargo("build", "--release")
        return times

    def binary(self, profile):
        """Runs the program, which checks its own answer, and measures it."""
        path = os.path.join(self.work, "target", profile, "probe")
        assert subprocess.run([path], capture_output=True, text=True, check=True).stdout == "ok\n"
        stripped = path + ".stripped"
        subprocess.run(["strip", "-o", stripped, path], check=True, capture_output=True)
        return {"bytes": os.path.getsize(path), "stripped": os.path.getsize(stripped)}

    def llvm_ir(self):
        """In one codegen unit, so that there is one file."""
        self.cargo("clean", "-p", "probe", target="target-ir")
        self.cargo("rustc", "--", "--emit=llvm-ir", "-Ccodegen-units=1", target="target-ir", CARGO_INCREMENTAL="0")
        files = [path for path in glob.glob(os.path.join(self.work, "target-ir", "debug", "**", "probe*.ll"), recursive=True)]
        assert len(files) == 1, files
        return ir.summary(files[0], self.options)


def snapshot(work):
    """Copies the library's crates, so that a change to them does not reach a run that has
    begun: a dependency would be built again in the middle of a timing."""
    source = os.path.join(work, "source")
    shutil.rmtree(source, ignore_errors=True)
    os.makedirs(source)
    shutil.copy(os.path.join(ROOT, "Cargo.toml"), source)
    shutil.copytree(os.path.join(ROOT, "crates"), os.path.join(source, "crates"), ignore=shutil.ignore_patterns("target", "tests"))


def run(args):
    names = args.variants or list(VARIANTS)
    for name in names:
        if name not in VARIANTS:
            sys.exit(f"no variant `{name}`: see `measure.py list`")
    os.makedirs(args.work, exist_ok=True)
    snapshot(args.work)
    about = machine()
    crates = {name: Crate(name, args.work) for name in names}
    first = crates[names[0]]
    for command in (["check"], ["build"], ["build", "--release"]):
        first.cargo(*command)  # The dependencies, which every variant shares.

    with open(os.path.join(args.work, "results.jsonl"), "a") as results:

        def keep(name, what, value):
            results.write(json.dumps({"variant": name, "what": what, "value": value, "load": os.getloadavg()[0], **about}) + "\n")
            results.flush()

        # Round by round, so that a busy minute does not fall on one variant alone.
        for number in range(args.rounds):
            for name, crate in crates.items():
                keep(name, "times", crate.times())
                print(f"round {number + 1} {name}", file=sys.stderr, flush=True)
                if number == 0:
                    keep(name, "debug binary", crate.binary("debug"))
                    keep(name, "release binary", crate.binary("release"))
                    keep(name, "ir", crate.llvm_ir())


def report(args):
    times, facts, about, loads = collections.defaultdict(list), {}, [], []
    with open(os.path.join(args.work, "results.jsonl")) as f:
        for line in map(json.loads, f):
            found = {key: line[key] for key in ("cpu", "cores", "memory_gib", "rustc", "date")}
            if found not in about:
                about.append(found)
            loads.append(line["load"])
            if line["what"] == "times":
                for step, taken in line["value"].items():
                    times[line["variant"], step].append(taken["cpu" if args.cpu else "wall"])
            else:
                facts[line["variant"], line["what"]] = line["value"]
    for found in about:
        print("{cpu}, {cores} cores, {memory_gib} GiB, {rustc}, {date}".format(**found))
    print(f"load average while measuring: {min(loads):.1f} to {max(loads):.1f}\n")
    names = [name for name in VARIANTS if (name, "check") in times]

    def table(head, rows):
        print("| " + " | ".join(head) + " |\n|" + "---|" * len(head))
        for row in rows:
            print("| " + " | ".join(row) + " |")
        print()

    def cell(samples):
        return f"{statistics.median(samples):.2f} ({min(samples):.2f}-{max(samples):.2f})" if samples else ""

    print(f"Seconds of {'processor' if args.cpu else 'wall'} time: median (least-most)\n")
    table(["variant", "rounds", *STEPS], [[name, str(len(times[name, "check"])), *(cell(times[name, step]) for step in STEPS)] for name in names])

    print("What is compiled\n")
    rows = []
    for name in names:
        code, debug, release = (facts.get((name, what)) for what in ("ir", "debug binary", "release binary"))
        if code and debug and release:
            sizes = [f"{size / 1000:,.0f}" for size in (debug["bytes"], debug["stripped"], release["bytes"], release["stripped"])]
            rows.append([name, f"{code['lines']:,}", f"{code['in_functions']:,}", f"{code['functions']:,}", *sizes])
    table(["variant", "IR lines", "in functions", "functions", "debug kB", "stripped", "release kB", "stripped"], rows)

    print("Lines of IR in functions, by the kind of the resolver they are for\n")
    columns = [*(kind for kind in generate.KINDS if kind not in ("mixed", "anchor")), "to object", "to list", "rows", "type", "shared"]
    # Another way to register makes other symbols, which say less of the resolver.
    plain = [name for name in names if (name, "ir") in facts and "style" not in VARIANTS[name]]
    table(["variant", *columns], [[name, *(f"{facts[name, 'ir']['by_kind'].get(column, 0):,}" for column in columns)] for name in plain])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "report", "list"):
        command = commands.add_parser(name)
        if name != "list":
            command.add_argument("--work", default=os.path.join(HERE, "work"), type=os.path.abspath, help="where the crates, the builds and the results go")
        if name == "run":
            command.add_argument("--rounds", type=int, default=5, help="how often each timing is taken")
            command.add_argument("variants", nargs="*", metavar="VARIANT")
        if name == "report":
            command.add_argument("--cpu", action="store_true", help="processor time instead of wall time")
    args = parser.parse_args()
    if args.command == "list":
        print("\n".join(VARIANTS))
    else:
        {"run": run, "report": report}[args.command](args)


if __name__ == "__main__":
    main()
