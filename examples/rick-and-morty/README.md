# The Rick and Morty API

[The Rick and Morty API](https://rickandmortyapi.com) rewritten with
[Manifold](https://github.com/shergin/manifold): its GraphQL schema, its data, and the answers that
it gives today. The original is JavaScript with a database, by
[Axel Fuhrmann](https://github.com/afuh/rick-and-morty-api) and others. This example is not
affiliated with it.

```sh
cargo run -p manifold-rick-and-morty
```

It serves `http://127.0.0.1:8080/graphql`, and pages of any site may ask it. The environment
variable `ADDRESS` gives another address, such as `127.0.0.1:3000`. Ctrl-C ends it. The data is
compiled in, so the program is all there is: 826 characters, 126 locations and 51 episodes.

The REST API of the original is not here, and neither are its pictures: `image` is the URL that the
original has.

## Where to look

| File | What is in it |
|---|---|
| `src/schema.rs` | the types of the schema and their resolvers: what the example is about |
| `src/archive.rs` | the data, a table for each type: a row by its number, several of them, a page |
| `src/filter.rs` | the three filters, and how they match text |
| `src/app.rs` | the handler, and what one answer may use |
| `src/main.rs` | the address, CORS, and the server until Ctrl-C |
| `data/` | the data, its license, and the script that fetches it |
| `tests/schema.graphql` | the schema that all this makes, held to by a test |
| `Dockerfile` | the program as an image, with nothing around it |
| `smoke.sh` | asks a server that runs, and compares |

A row of a data file is read as a `Character`, and the same `Character` is the object of the schema.
A resolver lends it: `origin` is a number in the row and a method that finds the location in the
archive, which it takes as a parameter.

## Requests

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "{ character(id: 1) { name status origin { name } } }" }'
```

```json
{"data":{"character":{"name":"Rick Sanchez","status":"Alive","origin":{"name":"Earth (C-137)"}}}}
```

A list comes in pages of 20, and a filter takes a part of a text in small or capital letters:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "{ characters(page: 2, filter: { name: \"rick\", status: \"alive\" }) { info { count pages next prev } results { name } } }" }'
```

```json
{"data":{"characters":{"info":{"count":29,"pages":2,"next":null,"prev":1},"results":[{"name":"Modern Rick"},{"name":"Fascist Shrimp Rick"},{"name":"Fascist Teddy Bear Rick"},{"name":"Wasp Rick"},{"name":"Rick Sanchez"},{"name":"Rick’s Disguise"},{"name":"Turkey Rick"},{"name":"Young Memory Rick"},{"name":"Rick's Garage"}]}}}
```

There are more in `tests/documents`, to be sent from this directory as they are:

```sh
jq -n --rawfile query tests/documents/characters-filter.graphql '{ $query }' \
  | curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -d @-
```

## With Docker

From the root of the repository, since the example takes `manifold` by its path:

```sh
docker build -f examples/rick-and-morty/Dockerfile -t manifold-rick-and-morty .
docker run --rm -p 8080:8080 manifold-rick-and-morty
```

The image holds the program and nothing else. The data is in the program, so there is no database to
start first. `docker stop` ends it as Ctrl-C does.

`smoke.sh` sends each of `tests/documents` to a server and compares what comes back. CI does that
with the image, and it works with any server that is there already, such as the one that `cargo run`
starts. It needs curl and jq:

```sh
examples/rick-and-morty/smoke.sh http://127.0.0.1:8080/graphql
```

## The same answers

A document that the original takes is taken here, and `data` in the answer is the same. That goes
for what one would not guess, too. A page past the last one has an `info` of nulls. A filter that
begins with `male` is looked for where the text begins, or it would find `Female`. Episode 10 has
character 663, who does not have episode 10. A character whose origin is not known has one with the
name `unknown` and no id, though location 0 has that name as well.

`tests/documents` has 35 documents, which ask what the original's own tests ask and more, and
`tests/answers` has what the original answered to each. A test compares that with the answers of
this example.

It departs from the original here. Each of these is in `tests/departures` with both answers, but for
the last, which has a test of its own:

| Asked | The original | This example | Why |
|---|---|---|---|
| `charactersByIds(ids: [])` | one character with nothing in it | none | There is none to give |
| `charactersByIds(ids: ["abc", 1])` | null, and an error | character 1 | What is not there is left out, as for a number that is not there |
| `charactersByIds(ids: ["1,2", 3])` | characters 1, 2 and 3 | character 3 | `1,2` is no id |
| `character(id: "abc")` | null, and an error | null | There is no such character |
| A filter with `gender: "male\|unknown"` | characters of both genders | none | There, what begins with `male` is a pattern, by accident. Here it is text, as any other filter is |
| The types, by introspection | `String`, for what is never null too | `String!`, and enums for `status` and `gender` | The schema says what the Rust types say. The values are the same strings |
| More than five levels of fields | refused with status 413 | answered | What an answer may use is bounded here, and not the question |
| An answer of more than 8 MiB | not bounded | `data` is null, with an error | The same |

The last one takes a document that asks a lot, such as every resident of a location that has 230,
and for each of them all 230 again. Every page is answered whole with every field, as deep as the
original lets it be asked for. The longest of these is 2.1 MB.

## The data

`data/` has a JSON file for each table, with a row on each line. It is a snapshot of the original,
taken on 2027-01-01. Where the original has the URL of another row, a file has its number, or null
if the URL is empty. Location 0 is found by its number, and is not listed or counted.

This fetches the data again, in four requests, and then asks the original for the answers that the
tests compare with, one document a second. Both scripts need curl and jq:

```sh
data/fetch.sh
tests/record.sh
```

Look at the diff, and put the date in `data/LICENSE` and here. If there are new rows, the numbers in
`tests/data.rs` and `tests/service.rs` change too.

With the data in a database, a resolver cannot lend a row that is there already. `origin` then
returns a `Load`, which is only the key, and a loader finds the locations of all the characters in
one call. `characters` becomes `async`, and the types stay as they are. `examples/server` has both.

## Tests

```sh
cargo test -p manifold-rick-and-morty
```

`tests/service.rs` compares answers with the original's, and holds the schema to
`tests/schema.graphql`. `tests/data.rs` reads the data files: how many rows there are, in order, and
that every reference leads to one. `tests/http.rs` starts the program and sends it a query, and what
a browser asks before it. None of them asks the original.
