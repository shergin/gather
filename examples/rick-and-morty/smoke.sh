#!/bin/sh
# smoke.sh <url>: sends every document of tests/documents to a server, such as
# http://127.0.0.1:8080/graphql, and compares what it answers with tests/answers, in whatever order
# the keys are. Names each one that differs, and fails if any does. Needs curl and jq.
#
# The server may be starting still: it has about 10 seconds to give any answer at all.
set -eu
[ $# -eq 1 ] || { echo "usage: smoke.sh <url>" >&2; exit 2; }
url="$1"
cd "$(dirname "$0")/tests"

tries=10
until curl --silent --output /dev/null --max-time 1 "$url"; do
    tries=$((tries - 1))
    [ "$tries" -gt 0 ] || { echo "nothing answers at $url" >&2; exit 1; }
    sleep 1
done

count=0
differ=0
for document in documents/*.graphql; do
    [ -e "$document" ] || { echo "there are no documents" >&2; exit 1; }
    name="$(basename "$document" .graphql)"
    count=$((count + 1))
    # No answer, or one that is not JSON, is not the same either.
    jq --null-input --rawfile query "$document" '{ $query }' \
        | curl --silent --show-error --max-time 10 --header 'Content-Type: application/json' --data-binary @- "$url" \
        | jq --exit-status --slurpfile answer "answers/$name.json" '. == $answer[0]' > /dev/null \
        || { echo "differs: $name" >&2; differ=$((differ + 1)); }
done
echo "$count documents, $differ differ"
[ "$differ" -eq 0 ]
