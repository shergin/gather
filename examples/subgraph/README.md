# An example subgraph

The reviews of a shop, as a subgraph of a federated graph with
[Manifold](https://github.com/shergin/manifold). The shop has a graph already. Its products are in
the subgraph `products`, an older server that is not written in Rust, and its customers are in
another one. This server takes the reviews over: it adds them to the products, and answers for their
rating in the place of `products`. It depends on `manifold`, with the features `server` and
`federation`, and on no other crate of Manifold. The data is in memory.

```sh
cargo run -p manifold-subgraph
```

It serves `http://127.0.0.1:8080/graphql`. The environment variable `ADDRESS` gives another address,
such as `127.0.0.1:3000`. Ctrl-C ends it. Whoever can reach it can read the whole schema and any
entity, so a server like this is for the router, and not for the clients of the graph.

## Where to look

| File | What is in it |
|---|---|
| `src/schema.rs` | the types with their directives, and the entities with their keys: what the example is about |
| `src/store.rs` | the data, and the loaders that find the entities in it |
| `src/lib.rs` | the handler, with the loaders that each request is given, and with every error in its answers |
| `src/main.rs` | the address, the server until Ctrl-C, and `sdl` |
| `tests/schema.graphql` | the contract: the schema's text, which the graph is composed from |

`products` is not here. This is what the example takes it to have:

```graphql
extend schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@key", "@shareable"])

type Product @key(fields: "id") {
  id: ID!
  name: String!
  discontinued: Boolean!
  rating: Float
  pictures: [Picture!]!
}

type Picture @shareable {
  url: String!
  alt: String
}
```

| In `src/schema.rs` | What it is there for |
|---|---|
| `entity::<ReviewById>` and `entity::<ReviewByAuthor>` | a review is this server's own. It has two keys, `id` and `product { id } author { id }`, and a loader for each |
| `extension` for `Product` | `products` has the products, and this server adds `reviews`, `rating` and `acceptsReviews` to them. One is made of what the router sends, and nothing is looked up for it |
| `reference("id")` on `Account` | the author of a review. The router asks another subgraph for more than the id |
| `external()` on `discontinued` | `products` answers for it, and it is here to be asked for |
| `requires("discontinued")` on `acceptsReviews` | the router brings that value with the product's id, and the product keeps it for the resolver |
| `shareable()` on `Picture` | `products` has the same type, for pictures of its own |
| `overrides("products")` on `rating` | the router asks for it here from now on, while `products` may still have it |

With a label a field is moved bit by bit: `overrides("products").argument("label", "percent(5)")`
takes 5 percent of the requests for it, and `products` goes on to answer the others.

An external field is to be of the type that it has in the subgraph that answers for it, and
composition refuses a nullable one where that is `Boolean!`. But the router brings the value only
where something needs it. So a `Product` keeps an `Option<bool>`, which is not in the schema, and
the field `discontinued` is a method that fails where there is none.

## What a router asks for

The schema's text, when it is asked for over HTTP. This shows where the answer begins:

```sh
curl -s http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "{ _service { sdl } }" }' | cut -c 1-91
```

```text
{"data":{"_service":{"sdl":"schema @link(url: \"https://specs.apollo.dev/federation/v2.0\",
```

Entities, by what the router knows of them. It sends a list of representations, each with the name
of a type and the fields of one of its keys:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' -d '{
  "query": "query ($representations: [_Any!]!) { _entities(representations: $representations) { ... on Product { rating acceptsReviews } ... on Review { stars text } } }",
  "variables": { "representations": [
    { "__typename": "Product", "id": "kettle", "discontinued": false },
    { "__typename": "Review", "product": { "id": "teapot" }, "author": { "id": "ada" } },
    { "__typename": "Product", "id": "teapot", "discontinued": false },
    { "__typename": "Review", "id": "review-9" },
    { "__typename": "Product", "id": "toaster", "discontinued": true }
  ] }
}'
```

```json
{"data":{"_entities":[{"rating":3.5,"acceptsReviews":true},{"stars":4,"text":"It pours."},{"rating":4,"acceptsReviews":true},null,{"rating":null,"acceptsReviews":false}]}}
```

The entities are in the order of the representations. There is no `review-9`, so that one is null. A
representation that is wrong is null too, and has an error at its place: one of a type that is no
entity here, or one without the fields of a key. However many have an error, all of them are listed,
and not the first 64, which is what a server does unless it is told otherwise: a router gives each
error to its entity, and takes one that is null without an error for one that is not there.

Each loader writes a line to standard error when it is called. These are the lines of that request.
The products themselves need none, and the reviews of all three are one call:

```text
ReviewById, keys: 1
ReviewByAuthor, keys: 1
ReviewsByProduct, keys: 3
```

## Composing a graph

A graph is composed from the texts of its subgraphs, by a tool that is not a part of Manifold. The
program prints the text of this one, without starting the server:

```sh
cargo run -p manifold-subgraph -- sdl > reviews.graphql
```

It has the types, the directives that are applied to them and the version of the federation that
they need, and no definition of what the federation itself defines. A tool reads the file, or asks
the running server for the same text. With Rover, the command `rover supergraph compose` takes a
configuration that says where each subgraph is and where its text is:

```yaml
subgraphs:
  products:
    routing_url: http://127.0.0.1:4001/graphql
    schema:
      file: products.graphql
  reviews:
    routing_url: http://127.0.0.1:8080/graphql
    schema:
      file: reviews.graphql
```

The text of `products` above and the one that the program prints have been composed with Apollo's
composition library, version 2.14.5 of `@apollo/composition`, together with a subgraph for the
accounts. This server has answered in that graph behind the Apollo Router, versions 2.16.1 and
2.19.2. Rover itself has not been tried.

## Tests

```sh
cargo test -p manifold-subgraph
```

`tests/http.rs` sends the requests of a router to a server on a free port. `tests/service.rs`
counts the calls of the loaders without a connection, and holds `tests/schema.graphql` to the text
that the types make. If that test fails, it says how the file is written anew. Whether the change
breaks the graph is for composition to say, which knows the other subgraphs.
