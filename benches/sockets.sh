#!/bin/sh
# sockets.sh [options of the client]: every request of the benchmark `sockets` against the example,
# against the example without its log, and against a bare server; and the small query over HTTP/2
# as well, with the same number of requests at a time on fewer connections. Three rounds, or as
# many as $ROUNDS says. Prints the rows that the client prints, with their round, under one header.
#
# Each run has a server of its own, on $TOKIO_WORKER_THREADS threads (default 4). What the example
# logs goes to /dev/null, which leaves the cost of making a line and of writing it: the difference
# between the example and `quiet`.
cd "$(dirname "$0")/.." || exit 1
export TOKIO_WORKER_THREADS="${TOKIO_WORKER_THREADS:-4}"

cargo build --quiet --release -p manifold-example || exit 1
cargo bench --quiet -p manifold-benches --no-run --bench sockets || exit 1
example="${CARGO_TARGET_DIR:-target}/release/manifold-example"

work="$(mktemp -d)" || exit 1
server=""
stop() {
    [ -z "$server" ] || { kill "$server"; wait "$server"; } 2> /dev/null
    server=""
}
trap 'stop; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM

client() {
    cargo bench --quiet -p manifold-benches --bench sockets -- "$@"
}

# run <server> <request> [options]
run() {
    kind="$1"
    shift
    if [ "$kind" = example ]; then
        : > "$work/address"
        ADDRESS=127.0.0.1:0 "$example" > "$work/address" 2> /dev/null &
        server=$!
        # It says where it listens, as http://<address>/graphql.
        until [ -s "$work/address" ]; do
            kill -0 "$server" 2> /dev/null || { echo "the example did not start" >&2; return 1; }
            sleep 0.1
        done
        address="$(sed 's|^http://||; s|/graphql$||' "$work/address")"
        client "$@" --address "$address" > "$work/rows"
    else
        client "$@" --start "$kind" > "$work/rows"
    fi || return 1
    stop
    # A server is known by what it is, and not by the port that it happened to have.
    awk -F '\t' -v OFS='\t' -v kind="$kind" -v round="$round" -v first="$first" '
        NR == 1 { if (first) print "round", $0; next }
        { $2 = kind; print round, $0 }' "$work/rows"
    first=""
}

first=1
round=1
while [ "$round" -le "${ROUNDS:-3}" ]; do
    for kind in example quiet bare; do
        for request in query loads mutation; do
            run "$kind" "$request" "$@" || exit 1
        done
        run "$kind" query "$@" --connections 4 --streams 16 || exit 1
    done
    round=$((round + 1))
done
