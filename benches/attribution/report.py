#!/usr/bin/env python3
"""Tables from the output of the benchmark's `attribution` mode.

  report.py allocs <allocations.txt>             each allocation of one request, by call site
  report.py steps <binary> <trace> [<trace> ...] instructions of one request, by group and by
                                                 function; medians over the traces

A trace is what step.c writes. Calls are followed from the instructions themselves, inlined
functions are taken from the debug information, so every instruction has its whole call stack.
"""
import collections, glob, os, re, statistics, struct, subprocess, sys


def ours(path):
    """The path below the repository root, for a source file of this repository."""
    m = re.search(r"(?:^|/)((?:crates/manifold[^/]*/src|benches/(?:exec|attribution))/[^/]*)$", path)
    return m and m[1]


def allocs(path):
    text = open(path).read()
    total, bytes_ = map(int, re.match(r"total\t(\d+)\t(\d+)", text).groups())
    print(f"total: {total} allocator calls, {bytes_} bytes")
    rows = collections.Counter()
    for block in text.split("\nallocation\t")[1:]:
        size = int(block.split("\n", 1)[0])
        frames = re.findall(r"^\s*\d+: (.*)\n\s+at (.*?):(\d+)(?::\d+)?$", block, re.M)
        kind = next((k for k in ("realloc", "alloc_zeroed") if any(f"GlobalAlloc>::{k}" in f for f, _, _ in frames)), "alloc")
        site = []
        for function, file, line in frames:
            file = ours(file)
            if file and "attribution" not in file and not file.endswith("exec/alloc.rs") and "__rust" not in function:
                site.append(f"{file}:{line} {short(function)}")
        std = [short(f) for f, p, _ in frames if not ours(p) and not re.search(r"backtrace|GlobalAlloc|__rust|Global>|alloc::alloc::", f)]
        rows[kind, size, " <- ".join(site[:4]), std[0] if std else ""] += 1
    assert sum(rows.values()) == total, "records and count differ"
    for (kind, size, site, std), times in rows.items():
        print(f"{times}\t{kind}\t{size}\t{site}\t[{std}]")


def short(name):
    """A mangled (v0) or plain name, reduced to its words."""
    if not name.startswith("_R"):
        return re.sub(r"\b(?:manifold_engine|core|alloc|std|exec)::", "", name)
    words, i = [], 2
    text = re.sub(r"(?<=[A-Za-z])s[0-9a-zA-Z]*_(?=[0-9A-Z])", "", name)
    text = re.sub(r"Cs[0-9a-zA-Z]+_", "C", name)
    while i < len(text):
        m = re.match(r"[1-9]\d*", text[i:])
        if m:
            k, i = int(m[0]), i + len(m[0])
            i += text[i : i + 1] == "_"
            if k < 60 and re.match(r"[A-Za-z_]\w*$", text[i : i + k]):
                words.append(text[i : i + k])
                i += k
        else:
            i += 1
    drop = {"std", "core", "alloc", "exec", "manifold_engine", "data", "Global", "manifold"}
    return "::".join([w for w in words if w not in drop][:6]) or name


def symbolize(binary, pcs, base):
    """The inlined frames at each address, innermost first: (function, file, line)."""
    debug = glob.glob(binary + ".dSYM/Contents/Resources/DWARF/*")[0]
    text = subprocess.run(["atos", "-i", "-fullPath", "-o", debug, "-l", base], input="\n".join(map(hex, pcs)), capture_output=True, text=True, check=True).stdout
    blocks = text.rstrip("\n").split("\n\n")
    if len(blocks) != len(pcs):
        # Some answers are not followed by an empty line. Ask again for fewer at a time.
        if len(pcs) == 1:
            blocks = ["\n".join(blocks)]
        else:
            half = len(pcs) // 2
            return symbolize(binary, pcs[:half], base) | symbolize(binary, pcs[half:], base)
    out = {}
    for pc, block in zip(pcs, blocks):
        frames = []
        for line in block.split("\n"):
            m = re.match(r"(.*?) \(in [^)]*\)(?: \((.*):(\d+)\)| .*)?$", line)
            frames.append((m[1], m[2] or "?", int(m[3] or 0)) if m else (line, "?", 0))
        out[pc] = frames
    return out


CALL = lambda i: i & 0xFC000000 == 0x94000000 or i & 0xFEFFF800 in (0xD63F0000, 0xD63F0800)
RET = lambda i: i in (0xD65F03C0, 0xD65F0BFF, 0xD65F0FFF)
# Atomic read-modify-write instructions (LSE): CAS, SWP, LDADD and the like, but not LDAPR,
# which is a load.
ATOMIC = lambda i: i & 0x3FA07C00 == 0x08A07C00 or i & 0x3F200C00 == 0x38200000 and i & 0x3FFFFC00 != 0x38BFC000

FILES = [
    ("crates/manifold-engine/src/driver.rs", "driver"),
    ("crates/manifold-engine/src/store.rs", "store"),
    ("crates/manifold-engine/src/owners.rs", "owners"),
    ("crates/manifold-engine/src/frame.rs", "frames, scopes, tasks"),
    ("crates/manifold-engine/src/scope.rs", "frames, scopes, tasks"),
    ("crates/manifold-engine/src/spawn.rs", "frames, scopes, tasks"),
    ("crates/manifold-engine/src/tasks.rs", "frames, scopes, tasks"),
    ("crates/manifold-engine/src/writer.rs", "writer and sink"),
    ("crates/manifold-engine/src/sink.rs", "writer and sink"),
    ("crates/manifold-engine/src/json.rs", "writer and sink"),
    ("crates/manifold-engine/src/plan.rs", None),
    ("crates/manifold-engine/src/row.rs", None),
    ("crates/manifold-engine/src/kernel.rs", None),
    ("crates/manifold-engine/src/ty.rs", None),
    ("crates/manifold-engine/src/exec.rs", "set-up and drop (exec.rs)"),
    ("crates/manifold/src/load.rs", "loader queue"),
    ("crates/manifold/src/", "typed resolver shims"),
    ("benches/", "resolvers and harness"),
]


def group(stack):
    """`stack`: (function, file, line, image) from the innermost frame out."""
    if any("libsystem_malloc" in image for *_, image in stack):
        return "allocator"
    if any(ours(f) == "benches/exec/alloc.rs" or "___rust_" in n and "alloc" in n for n, f, _, _ in stack):
        return "allocator" if "libsystem" in stack[0][3] else "allocator shim of the benchmark"
    for function, file, _, image in stack:
        if "libsystem_pthread" in image:
            return "mutex"
    if "libsystem" in stack[0][3]:
        return "memcpy, memset" if "platform" in stack[0][3] else "other system"
    for function, file, _, _ in stack:
        if "drop_glue" in function:
            for word, name in (("6owners6Owners", "owners"), ("6driver6Driver", "driver"), ("5scope6Shared", "frames, scopes, tasks"), ("4load5State", "loader queue")):
                if word in function:
                    return name
        path = ours(file)
        if path is None:
            if re.search(r"std/src/(sys/sync/mutex|sys/sync/once_box|sync/poison|sys/pal/unix/sync)", file):
                return "mutex"
            if re.search(r"std/src/(sys/sync/once/|sync/once)", file):
                return "OnceLock"
            if file.endswith("alloc/src/sync.rs"):
                return "Arc"
            continue
        for prefix, name in FILES:
            if path.startswith(prefix):
                if name:
                    return name
                break
    return "other"


def load(binary, trace):
    data = open(trace, "rb").read()
    pcs = struct.unpack(f"<{len(data) // 8}Q", data)
    # An interrupted step reports its address twice.
    pcs = [pc for i, pc in enumerate(pcs) if i == 0 or pc != pcs[i - 1]]
    code, image, name, base = {}, {}, {}, None
    for line in open(trace + ".sym"):
        pc, instruction, load_address, file, symbol = line.rstrip("\n").split("\t")
        pc = int(pc, 16)
        code[pc], image[pc], name[pc] = int(instruction, 16), os.path.basename(file), symbol
        if os.path.basename(file) == os.path.basename(binary):
            base = load_address
    own = sorted(pc for pc in code if image[pc] == os.path.basename(binary))
    inlined = symbolize(binary, own, base)
    frames = {pc: [(*f, image[pc]) for f in inlined[pc]] if pc in inlined else [(name[pc], "?", 0, image[pc])] for pc in code}
    return pcs, code, image, name, frames


def steps(binary, traces):
    runs = [analyse(binary, trace) for trace in traces]
    for title, index in (("groups", 0), ("calls and atomic instructions per request", 1), ("self, by function (without allocator, mutex, memcpy)", 2),
                         ("inclusive, by function", 3), ("allocator instructions, by what allocates or frees", 4), ("memcpy and memset, by caller", 5), ("self, by source line", 6)):
        keys = {k for r in runs for k in r[index]}
        median = {k: statistics.median(r[index][k] for r in runs) for k in keys}
        print(f"\n== {title}")
        if index == 0:
            print(f"{statistics.median(sum(r[0].values()) for r in runs):.1f}\ttotal\t(min {min(sum(r[0].values()) for r in runs):.0f}, max {max(sum(r[0].values()) for r in runs):.0f})")
        for key, value in sorted(median.items(), key=lambda kv: -kv[1])[:90]:
            if value >= (0.4 if index == 1 else 4):
                values = [r[index][key] for r in runs]
                spread = f"\t({min(values):.0f}..{max(values):.0f})" if max(values) - min(values) > 0.5 else ""
                print(f"{value:.1f}\t{key}{spread}")


def analyse(binary, trace):
    pcs, code, image, name, frames = load(binary, trace)
    counts = collections.Counter(pcs)
    requests = int(os.environ.get("STEP_REQUESTS", 20))
    marker = next(pc for pc in pcs if counts[pc] == requests)
    starts = [i for i, pc in enumerate(pcs) if pc == marker][1:]
    n = len(starts) - 1
    groups, calls, own, inclusive, heap, copies, lines = (collections.Counter() for _ in range(7))
    stack, memo, previous = [], {}, 0
    for i in range(starts[0], starts[-1]):
        pc = pcs[i]
        if previous and RET(code[previous]):
            for depth in range(len(stack) - 1, -1, -1):
                if stack[depth] == pc - 4:
                    del stack[depth:]
                    break
        program = os.path.basename(binary)
        if previous and image[pc] != program and image[previous] == program and not RET(code[previous]):
            calls["system: " + name[pc]] += 1
        elif previous and CALL(code[previous]) and image[pc] == program and name[pc] != "?":
            calls["call " + short(name[pc])] += 1
        key = (pc, *stack)
        if key not in memo:
            full = [f for p in (pc, *reversed(stack)) for f in frames[p]]
            kind = group(full)
            site = next(((short(f), ours(p), l) for f, p, l, _ in full if ours(p) and ours(p) != "benches/exec/alloc.rs" and "___rust" not in f), ("?", "?", 0))
            # The library's own place, for costs that arise in the standard library below it.
            where = f"{site[1]}:{site[2]} {site[0]}"
            inside = {f"{short(f)}  [{ours(p) or os.path.basename(p)}]" for f, p, _, _ in full if ours(p) or "drop_glue" in f}
            glue = next((short(f) for f, p, _, _ in full if "drop_glue" in f), None) if not any(ours(p) and "alloc.rs" not in p and "___rust" not in f for f, p, _, _ in full[:6]) else None
            entry = next((f for f, _, _, im in reversed(full) if "libsystem_malloc" in im), "")
            memo[key] = [kind, where + (f"  (drop: {glue})" if glue else ""), f"{site[0]}  [{site[1]}]" + (f"  (drop: {glue})" if glue else ""), inside, entry, 0]
        memo[key][5] += 1
        if ATOMIC(code[pc]):
            calls["atomic read-modify-write, " + ("in the system libraries" if "libsystem" in image[pc] else "in the program")] += 1
        if CALL(code[pc]):
            stack.append(pc)
        previous = pc
    for kind, where, function, inside, entry, times in memo.values():
        groups[kind] += times
        for f in inside:
            inclusive[f] += times
        if kind == "allocator":
            heap[f"{entry}\t{where}"] += times
        elif kind == "memcpy, memset":
            copies[where] += times
        elif kind not in ("mutex", "allocator shim of the benchmark"):
            own[f"{function}  <{kind}>"] += times
        lines[f"{where}  <{kind}>"] += times
    return [collections.Counter({k: v / n for k, v in c.items() if v}) for c in (groups, calls, own, inclusive, heap, copies, lines)]


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "allocs":
        allocs(sys.argv[2])
    elif len(sys.argv) >= 4 and sys.argv[1] == "steps":
        steps(os.path.realpath(sys.argv[2]), sys.argv[3:])
    else:
        sys.exit(__doc__)
