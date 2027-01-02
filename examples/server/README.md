# An example server

A library that lends books, served as GraphQL over HTTP with
[Manifold](https://github.com/shergin/manifold): queries, mutations, and a subscription as
server-sent events or over a WebSocket. It depends on `manifold`, with the feature `server`, and on
no other crate of Manifold: the schema is written with `manifold`, and `manifold::server` is
everything between the schema and the network. The data is in memory and is gone when the server
stops.

```sh
cargo run -p manifold-example
```

It serves `http://127.0.0.1:8080/graphql`. The environment variable `ADDRESS` gives another address,
such as `127.0.0.1:3000`. Ctrl-C ends it: queries and mutations that run go on to their answers,
subscriptions are let go, and the process exits when every connection has ended, or after 3 seconds,
one more than a request has.

## Where to look

| File | What is in it |
|---|---|
| `src/schema.rs` | the types of the schema and their resolvers: what the example is about |
| `src/rules.rs` | who is asking, and who may read what: a loan is for the reader who has the book, and lending is for librarians |
| `src/loaders.rs` | lookups by key, one call for all the objects that ask: for one row, and for all the rows that belong to a key. The store answers in an order of its own, and the loaders put that in the order of the keys |
| `src/date.rs` | `Date`, a scalar of the schema's own. The date of a common crate [needs none of this](https://github.com/shergin/manifold/blob/HEAD/docs/guide.md#scalars) |
| `src/app.rs` | the handler: who is let in, the context of a request, what it may use, the log with its times, and the codes of errors |
| `src/store.rs` | the data, each row in an `Arc` that the answers share, and who is told of a new review |
| `src/main.rs` | the address, and the server until Ctrl-C |
| `tests/schema.graphql` | the contract: the schema that clients are written for, which tests hold the types to |
| `tests/rules.txt` | the rules that stand before each type and each field, as they were reviewed, which a test holds the schema to |

`App` in `src/app.rs` is the application as `manifold::server` sees it, a `Gate`. Its `admit` is
asked about each request before the body is read, and answers with the context that resolvers read,
with the reader who is asking in it, or with the response that refuses the request. `admit_socket`
is the same for a WebSocket. `replied` is told of each reply, and writes the log. Each request has
an observer as well, `Times` in the same file, which is told of its work and writes how long that
took.

`app::library` puts the handler together. It asks `Service::lacking` whether the context that
requests are given has every context value and loader that a resolver or a rule takes, and fails
with the list of what it lacks. The viewer is added for each request, so the check is made with a
context that has one.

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

A mutation that changes a part of something, for the reader who wrote the review. What is left out
stays as it is, and null takes the day away:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-2' \
  -d '{ "query": "mutation ($changes: ReviewChanges!) { changeReview(id: \"review-4\", changes: $changes) { rating finished } }", "variables": { "changes": { "finished": null } } }'
```

```json
{"data":{"changeReview":{"rating":3,"finished":null}}}
```

`ReviewChanges` in `src/schema.rs` has its fields as `Maybe<T>`, which tells null from what was left
out. A rating cannot be null, and `"rating": null` is refused with the code `CANNOT_BE_NULL`. Where
the two mean the same, as in `NewReview`, a field is an `Option<T>`.

A field that this reader may not see. The rest is answered, and the error has a code. `email` is a
plain member of the struct `Reader`, with a [rule](#who-may-read-what) before it. The rule fails with
a `Problem`, the example's own type, as resolvers do. What that displays is the message, and
`app::library` reads the code from the value:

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

An `Authorization` that names no reader is refused with status 401, and the body is not read:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer nobody' \
  -d '{ "query": "{ me { name } }" }'
```

```text
no reader is known by this `Authorization`
```

## Who may read what

The rules are functions in `src/rules.rs` that say yes or no. `src/schema.rs` gives them to what they
stand before:

| Rule | Asks about | Stands before |
|---|---|---|
| `own` | the reader that the field is of | `Reader.email` and `Reader.loans` |
| `borrower` | the loan | every `Loan`, in whichever way it is reached |
| `librarian` | the request | `Query.loans`, the loans of all readers |
| `@hasRole(role: ..)` | the request | each mutation, where the schema itself says who it is for |

What `reader-2` has at home, and a loan of `reader-3` by its id. `Query.node` knows nothing of rules,
and the one on `Loan` holds there too:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-2' \
  -d '{ "query": "{ me { loans { id due book { title } } } node(id: \"loan-2\") { id } }" }'
```

```json
{"errors":[{"message":"this is not for you to see","locations":[{"line":1,"column":42}],"path":["node"],"extensions":{"code":"FORBIDDEN"}}],"data":{"me":{"loans":[{"id":"loan-1","due":"2027-01-15","book":{"title":"The Last Man"}}]},"node":null}}
```

The error says that there is a `loan-2`. An id that nothing has is null without one. `Reader.loans`
has a rule of its own, though each loan has one, so that nobody hears whether a reader has any. What
it says no to is not looked up either.

Lending is for librarians. The rule is asked before the mutation runs, so nothing is lent here:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-2' \
  -d '{ "query": "mutation { lend(book: \"book-1\", reader: \"reader-2\", due: \"2027-02-01\") { id } }" }'
```

```json
{"errors":[{"message":"this is for librarians","locations":[{"line":1,"column":12}],"path":["lend"],"extensions":{"code":"FORBIDDEN"}}],"data":{"lend":null}}
```

With `Bearer reader-1`, a librarian, it is:

```json
{"data":{"lend":{"id":"loan-3"}}}
```

`tests/rules.txt` is the list of every type and field with the rules that hold for it. A field that
somebody adds without a rule is `open` there, and a test fails until the list says so too. These are
five of its lines:

```text
Reader.id: open
Reader.name: open
Reader.email: manifold_example::rules::own
Reader.loans: manifold_example::rules::own
Loan: manifold_example::rules::borrower
```

## Events

`reviewAdded` is a subscription to the reviews that are added, of one book or of any. A client that
accepts `text/event-stream` is sent an event for each. `-N` has curl print them as they come:

```sh
curl -N http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Accept: text/event-stream' \
  -d '{ "query": "subscription { reviewAdded(book: \"book-2\") { rating text reader { name } book { title averageRating } } }" }'
```

It waits. Add a review from another terminal:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -H 'Authorization: Bearer reader-3' \
  -d '{ "query": "mutation { addReview(review: { book: \"book-2\", rating: 4, text: \"Lonely.\" }) { id } }" }'
```

The first one prints:

```text
event: next
data: {"data":{"reviewAdded":{"rating":4,"text":"Lonely.","reader":{"name":"Cleo"},"book":{"title":"The Last Man","averageRating":4}}}}
```

It goes on until the client closes the connection, or the server ends. Then the stream ends with no
`complete`, which would say that the subscription is over: a client library that sees it end like
that asks again, and hears of the next review from the server that answers by then. A subscription to
a book that is not there is refused, with an event that has the error and its code, `NOT_FOUND`.

## A WebSocket

The same address takes a WebSocket with the protocol `graphql-transport-ws`, which the client
library `graphql-ws` speaks. This needs no library. Paste it into the console of a browser, or save
it as `reviews.mjs` and run it with Node 22 or later:

```js
const socket = new WebSocket("ws://127.0.0.1:8080/graphql", "graphql-transport-ws");
const send = (message) => socket.send(JSON.stringify(message));
const ask = (id, query) => send({ id, type: "subscribe", payload: { query } });
socket.onopen = () => send({ type: "connection_init", payload: { authorization: "Bearer reader-2" } });
socket.onclose = ({ code, reason }) => console.log(code, reason);
socket.onmessage = ({ data }) => {
  console.log(data);
  if (JSON.parse(data).type === "connection_ack") {
    ask("1", "subscription { reviewAdded { rating reader { name } } }");
    ask("2", 'mutation { addReview(review: { book: "book-4", rating: 5 }) { id } }');
  }
};
```

```text
{"type":"connection_ack"}
{"id":"2","type":"next","payload":{"data":{"addReview":{"id":"review-6"}}}}
{"id":"1","type":"next","payload":{"data":{"reviewAdded":{"rating":5,"reader":{"name":"Bob"}}}}}
{"id":"2","type":"complete"}
```

Operation 1 goes on, and prints each review that is added. A browser sets no headers on a WebSocket,
so a page says who it is in the payload of `connection_init`. A client that can set headers may send
`Authorization` with the handshake, and leave the payload out. If either names no reader, the
connection is closed with the code 4403.

## Limits

`app::library` says what one request may use: 1,000 points, 10,000 objects, 1 MiB of data, 50
errors, 2 seconds, and a body of 64 KiB. `copiesOnShelf` costs 10 points for each book. When a
request has not the points for what is to start, nothing more of it starts, and what has started is
waited for. After 2 seconds a request answers with what it has. In both cases the fields that are
missing have an error with the code `CUT_SHORT`.

A subscription lasts for longer than 2 seconds: the time is for it to begin. Each of its events is
answered with the whole budget.

## The log

The server writes its log to standard error, which is the terminal that `cargo run` was started in.
There is a line for each reply: who asked, what it was charged, how many errors there were, and why
it was cut short, if it was. Before it there is one for each call of a loader and one for the
operation, as each ends, with how long it took. These are the first six requests above, and one for
more copies than 1,000 points pay for:

```text
nobody: manifold_example::loaders::AuthorById, keys: 1, time: 13.9µs
nobody: query, time: 6.3ms
nobody: points: 20, errors: 0
nobody: query, time: 34.4µs
nobody: points: 0, errors: 0
reader-2: manifold_example::loaders::BookById, keys: 1, time: 11.5µs
reader-2: manifold_example::loaders::ReviewsByBook, keys: 1, time: 7.8µs
reader-2: mutation, time: 169.2µs
reader-2: points: 2, errors: 0
reader-2: mutation, time: 64.1µs
reader-2: points: 0, errors: 0
reader-2: query, time: 24.0µs
reader-2: points: 0, errors: 1
nobody: refused at Validation, errors: 1
nobody: query, time: 7.3ms
nobody: points: 1000, errors: 120, cut short: Points
```

The first query has two books of one author, and goes to the shelf, which takes 5 ms. So does the
last one, for the copies that it has the points for. An operation that has a name is called by it,
`query Books`. A document that is refused is not run, and has no time. Each event of a subscription
is a reply, and has both lines. The opening of a subscription has a line of its time before the
first event comes.

What is turned away before it gets to the schema has no line: a reader nobody knows, a body that is
not JSON. A log of every request is a layer of tower around the handler, which `Server::wrap` puts
there.

## Tests

```sh
cargo test -p manifold-example
```

`tests/http.rs` starts servers on free ports and speaks HTTP and WebSockets to them.
`tests/service.rs` runs requests without a connection. It counts the calls of the loaders, and
checks what the server is told of a request: its points, whether it was cut short, and why a field
failed. `tests/rules.rs` asks for loans as a reader who has the book, as one who has not, as a
librarian and as nobody, and holds the schema to `tests/rules.txt`.

`tests/service.rs` also compares the contract in `tests/schema.graphql` with the schema that the
types make (`Schema::changes_to`). One test fails if the types break a client of the contract, and
prints the changes that do. A server that takes the place of another needs that test, with the
schema of the other server as the contract. A second test fails if anything is different at all,
down to a description, so that the contract does not go stale.
