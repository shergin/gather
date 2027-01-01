#!/bin/sh
# run.sh [exec | pipeline]: one of the two benchmarks, exec unless it is named.
# Three rounds per allocator, one process per scenario. Writes {system,mimalloc}-{1,2,3}.tsv
# to $BENCH_DATA (default notes/measurements/local, not in git; a relative path is taken from
# the repository root), and for pipeline to the directory `pipeline` in it. Overwrites the
# samples there. Then: benches/tables.py <that directory>.
cd "$(dirname "$0")/.." || exit 1
bench="${1:-exec}"
dir="${BENCH_DATA:-notes/measurements/local}"
scenarios="flat nested-pure async-leaf async-list async-list-yield load deep-single-pure deep-single-async
staggered staggered-each mixed load-two"
case "$bench" in
    exec) ;;
    pipeline)
        dir="$dir/pipeline"
        scenarios="$scenarios arguments-written arguments-given document-fields document-fragments
document-repeated document-spreads"
        ;;
    *) echo "usage: run.sh [exec | pipeline]" >&2; exit 2 ;;
esac

# Build both variants first, so that a compile error shows and leaves old samples alone.
cargo bench --quiet -p manifold-benches --no-run --bench "$bench" || exit 1
cargo bench --quiet -p manifold-benches --no-run --bench "$bench" --features mimalloc || exit 1

mkdir -p "$dir"
status=0
for round in 1 2 3; do
    for allocator in system mimalloc; do
        features=""
        [ "$allocator" = mimalloc ] && features="--features mimalloc"
        out="$dir/$allocator-$round.tsv"
        : > "$out"
        for scenario in $scenarios; do
            # shellcheck disable=SC2086
            if ! cargo bench --quiet -p manifold-benches --bench "$bench" $features -- "$scenario" >> "$out" 2> "$out.err"; then
                echo "failed: $allocator round $round $scenario" >&2
                tail -5 "$out.err" >&2
                status=1
            fi
        done
        rm -f "$out.err"
        # Keep only the first header line.
        awk 'NR == 1 || !/^scenario\t/' "$out" > "$out.tmp" && mv "$out.tmp" "$out"
    done
done
exit $status
