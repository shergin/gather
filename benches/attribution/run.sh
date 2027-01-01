#!/bin/sh
# Where one request spends, for one scenario and executor (macOS on arm64 only):
#   run.sh <scenario> [executor ...]     executors default to: manifold direct-depth
# Writes to $BENCH_DATA (default notes/measurements/attribution, not in git), per executor:
#   <scenario>-<executor>.allocs.tsv     every allocation of one request, by call site
#   <scenario>-<executor>.steps.txt      every instruction of one request, by group, function
#                                        and line: medians over 5 processes
# ROWS sets the number of rows (default 1). The program's own instructions are exact and repeat.
# Those inside the system allocator depend on the state of the heap and come out higher here than
# from ../icount.sh: take the allocator's share as that total less everything else.
[ $# -ge 1 ] || { sed -n '2,12s/^# \{0,1\}//p' "$0" >&2; exit 2; }
cd "$(dirname "$0")/../.." || exit 1
scenario="$1"
shift
[ $# -gt 0 ] || set -- manifold direct-depth
out="${BENCH_DATA:-notes/measurements/attribution}"
work="$(mktemp -d)" || exit 1
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

# Debug information names the inlined functions. A target directory of its own leaves the
# benchmark's build alone.
export CARGO_TARGET_DIR="$PWD/target/attribution" CARGO_PROFILE_BENCH_DEBUG=1 CARGO_PROFILE_BENCH_SPLIT_DEBUGINFO=packed
binary="$(cargo bench -p manifold-benches --bench exec --features attribution --no-run --message-format=json-render-diagnostics |
    python3 -c 'import json, sys
for line in sys.stdin:
    m = json.loads(line) if line.startswith("{") else {}
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "exec" and m.get("executable"):
        print(m["executable"])')"
[ -n "$binary" ] || exit 1
clang -O2 -Wall -dynamiclib -o "$work/step.dylib" benches/attribution/step.c || exit 1

export COUNT_N="${ROWS:-1}" STEP_REQUESTS=20 STEP_WARMUP=100000
for executor in "$@"; do
    name="$(printf '%s-%s' "$scenario" "$executor" | tr -c 'a-zA-Z0-9\n' '-')"
    ATTRIBUTE_EXECUTOR="$executor" "$binary" "$scenario" > "$work/allocs" || exit 1
    python3 benches/attribution/report.py allocs "$work/allocs" > "$out/$name.allocs.tsv" || exit 1
    for process in 1 2 3 4 5; do
        ATTRIBUTE_EXECUTOR="$executor" STEP_LIB="$work/step.dylib" STEP_OUT="$work/trace-$process" "$binary" "$scenario" || exit 1
    done
    python3 benches/attribution/report.py steps "$binary" "$work"/trace-[1-5] > "$out/$name.steps.txt" || exit 1
done
