# Manifold

**GraphQL engine for your Rust rewrite**

Manifold is modern and built for performance at scale. It batches and deduplicates the calls to your
backends, compiles each query once, and streams the data that matters first. Federation and
extensions are part of the engine, and your schema is plain Rust.

```sh
cargo add manifold --features server
```

## What you get

- **Fewer backend calls.** Ask for a record by its key. The engine collects the keys from all over
  the query, drops the duplicates and makes one call. There is no timer to tune.
- **Less work per request.** A query is validated and compiled once, then runs from the cache. The
  response is written straight to bytes.
- **Data sooner.** `@defer` and `@stream` send what the screen needs now, and the rest as it arrives.
- **Load you can predict.** Give a request a budget and a deadline. One that costs too much stops
  there, and still answers with the data it has.
- **A rewrite without surprises.** Serve the `.graphql` files you have, move to Rust one type at a
  time, and keep your clients. A test names every change that would break one, before you ship it.
- **Federation.** Your service joins the graph as a subgraph, and the entities a router asks for are
  batched like everything else.
- **Extensions.** Authorization rules, custom directives and scalars, tracing and persisted queries
  plug into the engine.
- **A server in the box.** HTTP/1.1, HTTP/2, WebSockets, server-sent events and graceful shutdown. Or
  mount it in the axum app you have.

## Walkthrough

Start a project:

```sh
cargo new library && cd library
cargo add manifold --features server
cargo add tokio --features macros,rt-multi-thread,net,signal
```

Put this in `src/main.rs`. Structs are your types, and methods are fields that take some work:

```rust,no_run
use manifold::server::{Endpoint, Handler, Server};
use manifold::{Context, Load, Loaded, Loader, Lookup, Object, Schema, resolvers};

#[derive(Object)]
struct Query { books: Vec<Book> }

#[derive(Object)]
struct Book { title: String, #[graphql(skip)] author_id: i64 }

#[derive(Object)]
struct Author { name: String }

#[resolvers]
impl Book {
    /// Who wrote it: only a key, and the engine does the rest.
    fn author(&self, authors: Lookup<AuthorById>) -> Load<AuthorById> {
        authors.load(self.author_id)
    }
}

/// Finds authors. Your database goes here.
struct AuthorById;

impl Loader for AuthorById {
    type Key = i64;
    type Value = Author;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<Author>> {
        println!("SELECT * FROM authors WHERE id IN {ids:?}");
        let find = |id: &i64| match id {
            1 => Loaded::Found(Author { name: "Mary Shelley".into() }),
            2 => Loaded::Found(Author { name: "Jules Verne".into() }),
            _ => Loaded::Missing,
        };
        ids.iter().map(find).collect()
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut schema = Schema::builder();
    schema.register::<Query>();

    let book = |title: &str, author_id| Book { title: title.into(), author_id };
    let books = vec![book("Frankenstein", 1), book("The Last Man", 1), book("Around the Moon", 2)];
    let service = schema.build()?.serve().query(Query { books }).build()?;

    let context = Context::new().with(AuthorById);
    let handler = Handler::builder(Endpoint::new(service)).gate(context).build();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    let shutdown = async { tokio::signal::ctrl_c().await.expect("Ctrl-C can be waited for") };
    Server::new(handler).serve(listener, shutdown).await;
    Ok(())
}
```

`cargo run` it, and ask for every book with its author:

```sh
curl http://127.0.0.1:8080/graphql -H 'Content-Type: application/json' \
  -d '{ "query": "{ books { title author { name } } }" }'
```

```json
{"data":{"books":[{"title":"Frankenstein","author":{"name":"Mary Shelley"}},{"title":"The Last Man","author":{"name":"Mary Shelley"}},{"title":"Around the Moon","author":{"name":"Jules Verne"}}]}}
```

Now look at what the server printed. Three books, two authors, **one call**:

```text
SELECT * FROM authors WHERE id IN [1, 2]
```

That is how every query runs, however deep it goes, and nobody had to remember to batch.

## Where to go next

- [The guide](https://github.com/shergin/manifold/blob/HEAD/docs/guide.md): resolvers, subscriptions,
  limits, federation and observation, part by part.
- [A complete server](https://github.com/shergin/manifold/tree/HEAD/examples/server), with
  mutations, subscriptions, permissions and a schema held to its contract.
- [A public API, rewritten](https://github.com/shergin/manifold/tree/HEAD/examples/rick-and-morty):
  the Rick and Morty API, with the answers of the original.
- [A federated subgraph](https://github.com/shergin/manifold/tree/HEAD/examples/subgraph) that takes
  over from an older service.
- [The design](https://github.com/shergin/manifold/tree/HEAD/docs/principles): the rules it holds
  to, and [what they made possible](https://github.com/shergin/manifold/tree/HEAD/docs/openings).
- [The API documentation](https://docs.rs/manifold).

## License

[Apache 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE) or
[MIT](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT), at your option.

## Special thanks

Our warmest thanks go to [Faisal Arshed](https://farshed.me/), who graciously donated the crate name
`manifold` to this project. It was a kind and generous gift, and we are honored to carry the name
forward.
