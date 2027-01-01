#!/bin/sh
# record.sh: asks the original every document in `documents` and in `departures`, and writes down what
# it answers, in `answers` and beside the document. Needs curl and jq. One request a second.
#
# An answer in `answers` is the whole body that the original sent. If a document has errors there,
# this stops: it is none to hold the example to.
set -eu
cd "$(dirname "$0")"

# record <document> <answer> <what jq has to let through>
record() {
    sleep 1
    jq --null-input --rawfile query "$1" '{ $query }' \
        | curl --silent --show-error --max-time 60 --user-agent snapshot-script \
            --header 'Content-Type: application/json' --data-binary @- https://rickandmortyapi.com/graphql \
        | jq --compact-output --exit-status "$3" > "$2.new" || { echo "no answer to keep: $1" >&2; exit 1; }
    mv "$2.new" "$2"
}

for document in documents/*.graphql; do
    record "$document" "answers/$(basename "$document" .graphql).json" 'select(.errors == null)'
done
for document in departures/*.graphql; do
    record "$document" "${document%.graphql}.original.json" .
done
