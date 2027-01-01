# An example server

A library that lends books, served as GraphQL over HTTP with
[Manifold](https://github.com/shergin/manifold). It depends on `manifold`, `manifold-http` and the
standard library. The data is in memory and is gone when the server stops.

```sh
cargo run -p manifold-example
```

It serves `http://127.0.0.1:8080/graphql`. The environment variable `ADDRESS` gives another address,
such as `127.0.0.1:3000`.

## Where to look

| File | What is in it |
|---|---|
| `src/schema.rs` | the types of the schema and their resolvers: what the example is about |
| `src/loaders.rs` | lookups by key, one call for all the objects that ask |
| `src/date.rs` | `Date`, a scalar of the schema's own |
| `src/app.rs` | the endpoint, the context of a request and what it may lack, its limits, and the codes of errors |
| `src/store.rs` | the data, each row in an `Arc` that the answers share |
| `src/server.rs` | HTTP on `std::net` and a small `block_on` |
| `tests/schema.graphql` | the schema that all this makes, held to by a test |

`src/server.rs` is there so that the example needs nothing else. It takes one request on each
connection and starts a thread for it. Use a real HTTP server in a real service. It calls
`Endpoint::answer_with_reply` as `App::answer` does here, or `Endpoint::answer` if it has no use for
what a request was charged.

`App::new` asks `Service::lacking` whether the context that requests are given has every context
value and loader that a resolver takes, and fails with the list of what it lacks. The viewer is
added for each request, so the check is made with a context that has one.

## Requests

A list, sorted by an enum. `author` is a load and `copiesOnShelf` a batch, so each is asked for once
for both books:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "{ books(first: 2, order: OLDEST_FIRST) { title published copiesOnShelf author { name } } }" }'
```

```json
{"data":{"books":[{"title":"Frankenstein","published":"1818-01-01","copiesOnShelf":2,"author":{"name":"Mary Shelley"}},{"title":"The Last Man","published":"1826-01-23","copiesOnShelf":0,"author":{"name":"Mary Shelley"}}]}}
```

A union, with a variable:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "query ($text: String!) { search(text: $text) { __typename ... on Book { title } ... on Author { name } } }", "variables": { "text": "la" } }'
```

```json
{"data":{"search":[{"__typename":"Book","title":"The Last Man"},{"__typename":"Author","name":"Ada Lovelace"}]}}
```

A mutation. It is for readers, and the header says which reader is asking. The readers are
`reader-1`, who is a librarian, `reader-2` and `reader-3`. There is no secret in this, so it is not
how to do it in a real service.

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-2' \
  -d '{ "query": "mutation ($review: NewReview!) { addReview(review: $review) { id finished book { title averageRating } } }", "variables": { "review": { "book": "book-1", "rating": 3, "finished": "2026-12-30" } } }'
```

```json
{"data":{"addReview":{"id":"review-4","finished":"2026-12-30","book":{"title":"Frankenstein","averageRating":4}}}}
```

A field that this reader may not see. The rest is answered, and the error has a code:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-2' \
  -d '{ "query": "{ node(id: \"reader-3\") { id ... on Reader { name email } } }" }'
```

```json
{"errors":[{"message":"this is not for you to see","locations":[{"line":1,"column":50}],"path":["node","email"],"extensions":{"code":"FORBIDDEN"}}],"data":{"node":{"id":"reader-3","name":"Cleo","email":null}}}
```

A document that is wrong is refused with status 422, and nothing runs:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -d '{ "query": "{ books { price } }" }'
```

```json
{"errors":[{"message":"type `Book` has no field `price`","locations":[{"line":1,"column":11}]}]}
```

A `GET` runs queries:

```sh
curl -g 'http://127.0.0.1:8080/graphql?query={me{name}}'
```

```json
{"data":{"me":null}}
```

## Limits

`Limits` in `src/app.rs` has what one request may use: 1,000 points, 10,000 objects, 1 MiB of data,
50 errors, 2 seconds, and a body of 64 KiB. `copiesOnShelf` costs 10 points for each book, and a
request that asks for more than it can pay is cut short. After 2 seconds a request answers with what
it has. In both cases the fields that are missing have an error with the code `CUT_SHORT`.

## The log

The server writes a line to standard error for each request to `/graphql` that it hands to the
endpoint: what it was charged, how many errors there were, and why it was cut short, if it was. Two
requests like the ones above, the one that is refused, a body that is not said to be JSON, and a
request for more copies than 1,000 points pay for:

```text
POST 200: points: 20, errors: 0
POST 294: points: 0, errors: 1
POST 422: refused at Validation, errors: 1
POST 415: no request of GraphQL
POST 294: points: 1000, errors: 120, cut short: Points
```

## Tests

```sh
cargo test -p manifold-example
```

`tests/http.rs` starts servers on free ports and speaks HTTP to them. `tests/service.rs` runs
requests without a connection. It counts the calls of the loaders, and checks what the server is
told of a request: its points, whether it was cut short, and why a field failed.
