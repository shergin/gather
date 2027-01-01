#!/bin/sh
# Instructions retired and cycles per operation, from `/usr/bin/time -l` (macOS only).
# Unlike wall-clock time, instructions/op hardly depends on binary layout or machine load.
# Each figure is (a run of <iters> iterations - a run of none) / <iters>, taking the minimum
# instructions and the median cycles of three runs of each. Ratios are to the first executor.
usage() {
    cat >&2 <<'EOF'
usage: icount.sh [-b <bench>] [-m] [-t <tree>] [-i <iters>] <scenario> <rows> [executor ...]
  -b <bench>  exec or pipeline (default: exec)
  -m          build with mimalloc (default: the system allocator)
  -t <tree>   the repository to build and run (default: the one this script is in)
  -i <iters>  iterations of the long run (default: 20,000,000 / rows, at most 2,000,000)
  executors default to: direct-depth manifold, and for pipeline to: (engine) cached uncached
CARGO_TARGET_DIR and RUSTFLAGS are passed through.
EOF
    exit 2
}
die() {
    echo "icount.sh: $*" >&2
    exit 2
}
positive() {
    case "$2" in
        '' | *[!0-9]* | 0*) die "$1 must be a positive whole number, not '$2'" ;;
    esac
}

tree="$(dirname "$0")/.."
bench="exec"
features=""
iters=""
while getopts b:mt:i: option; do
    case "$option" in
        b) bench="$OPTARG" ;;
        m) features="--features mimalloc" ;;
        t) tree="$OPTARG" ;;
        i) iters="$OPTARG"; positive "-i" "$iters" ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[ $# -ge 2 ] || usage
scenario="$1"
rows="$2"
shift 2
positive "<rows>" "$rows"
case "$bench" in
    exec) [ $# -gt 0 ] || set -- direct-depth manifold ;;
    pipeline) [ $# -gt 0 ] || set -- "(engine)" cached uncached ;;
    *) usage ;;
esac
if [ -z "$iters" ]; then
    iters=$((20000000 / rows))
    [ "$iters" -le 2000000 ] || iters=2000000
    [ "$iters" -ge 1 ] || iters=1
fi

cd "$tree" || exit 2
# An older harness would ignore COUNT_EXECUTOR and run the whole benchmark instead.
grep -q COUNT_EXECUTOR "benches/$bench/main.rs" ||
    die "$PWD/benches/$bench/main.rs has no COUNT_EXECUTOR mode; copy the current benches/ there"

# A tree outside the repository misses its rust-toolchain.toml and may get another compiler.
echo "$PWD: $(rustc --version)" >&2

# json-render-diagnostics: compiler errors still go to stderr as text.
# shellcheck disable=SC2086
messages="$(cargo bench -p manifold-benches --bench "$bench" $features --no-run --message-format=json-render-diagnostics)" || exit 1
binary="$(printf '%s\n' "$messages" | python3 -c '
import json, sys
bench, found = sys.argv[1], None
for line in sys.stdin:
    if not line.startswith("{"):
        continue
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == bench and "bench" in m["target"]["kind"]:
        found = m.get("executable") or found
if not found:
    sys.exit(f"icount.sh: cargo reported no executable for the {bench} bench")
print(found)
' "$bench")" || exit 1

exec python3 - "$binary" "$scenario" "$rows" "$iters" "$@" <<'EOF'
import os, re, statistics, subprocess, sys

binary, scenario, rows, iters, *executors = sys.argv[1:]


def run(executor, iterations):
    env = dict(os.environ, COUNT_EXECUTOR=executor, COUNT_ITERS=str(iterations), COUNT_N=rows)
    env.pop("PROFILE_EXECUTOR", None)  # It would take precedence.
    p = subprocess.run(["/usr/bin/time", "-l", binary, scenario], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    figures = [re.search(rf"^\s*(\d+)\s+{name}$", p.stderr, re.M) for name in ("instructions retired", "cycles elapsed")]
    if p.returncode or not p.stderr.startswith("counted ") or not all(figures):
        sys.stderr.write(p.stderr)
        sys.exit(f"icount.sh: {executor}, {iterations} iterations: failed with status {p.returncode}")
    return [int(f[1]) for f in figures]


def total(executor, iterations):
    instructions, cycles = zip(*(run(executor, iterations) for _ in range(3)))
    return min(instructions), statistics.median(cycles)


line = "{:<18} {:>6}  {:<22} {:>14} {:>14} {:>8} {:>8}"
print(line.format("scenario", "rows", "executor", "instr/op", "cycles/op", "instr x", "cycles x"))
first = None
for executor in executors:
    per_op = [(long - none) / int(iters) for long, none in zip(total(executor, int(iters)), total(executor, 0))]
    ratios = [f"{a / b:.3f}" for a, b in zip(per_op, first)] if first else ["", ""]
    first = first or per_op
    print(line.format(scenario, rows, executor, *(f"{v:.1f}" for v in per_op), *ratios).rstrip(), flush=True)
EOF
