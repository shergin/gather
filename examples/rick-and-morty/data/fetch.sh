#!/bin/sh
# fetch.sh: writes characters.json, locations.json and episodes.json anew, as the original has them
# now. Needs curl and jq. Four requests: how many rows there are, and each table in one.
#
# A file is a JSON array with a row on each line, in the order of their numbers. Where the
# original has the URL of another row, this has the number of that row, and 0 where it has none:
# that is location 0, the place that is not known. Look at the diff before you keep it, run the
# tests, and put the date in LICENSE.
set -eu
cd "$(dirname "$0")"
api=https://rickandmortyapi.com

get() {
    sleep 1
    curl --fail --silent --show-error --max-time 60 --user-agent snapshot-script "$@"
}

counts="$(get --header 'Content-Type: application/json' \
    --data '{"query":"{ character: characters { info { count } } location: locations { info { count } } episode: episodes { info { count } } }"}' \
    "$api/graphql")"

# table <name in a URL> <first number> <file> <row, in the language of jq>
table() {
    last="$(printf '%s' "$counts" | jq --exit-status ".data.$1.info.count")"
    rows="$(get "$api/api/$1/$(seq -s , "$2" "$last" | sed 's/,$//')")"
    printf '%s' "$rows" | jq --raw-output "
        def number: if . == \"\" then 0 else split(\"/\") | last | tonumber end;
        def numbers: map(number) | sort;
        def row: $4 | with_entries(select(.value != null)) | tojson;
        \"[\\n\" + (sort_by(.id) | map(row) | join(\",\\n\")) + \"\\n]\"" > "$3.new"
    mv "$3.new" "$3"
}

table character 1 characters.json '{ id, name, status, species, type, gender, origin: (.origin.url | number),
    location: (.location.url | number), image, episode: (.episode | numbers), created }'
table location 0 locations.json '{ id, name, type, dimension, residents: (.residents | numbers), created }'
table episode 1 episodes.json '{ id, name, air_date, episode, characters: (.characters | numbers), created }'
