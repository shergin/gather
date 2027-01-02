# manifold-server

A GraphQL server for [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust, on
tokio and hyper: queries, mutations and subscriptions, over HTTP/1.1 and HTTP/2, server-sent events
and WebSockets.

An application whose schema is written with the crate `manifold` has this crate as
`manifold::server`, with the feature `server`, and needs no dependency on it: where the examples
here say `manifold_server`, it says `manifold::server`.

The crates below this one leave time and I/O to whatever uses them. This one is where the sockets,
the clock and the tasks are. A `Handler` takes an `Endpoint` of
[`manifold-http`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-http/README.md) and
serves it: it asks who sends a request, reads the body, holds the request to its time, writes
streams of events, speaks the frames of a WebSocket and contains a panic. A `Server` is a `Handler`
that listens, and winds down when it is told to.

It decides nothing of GraphQL. Which requests are answered, with what status and in what media type,
is the endpoint's to say. It is no web framework either: it has one path, and nothing of its own for
TLS, CORS, compression or a log of requests. What a request passes through on its way is for layers
of tower, which go [around the handler](#layers). A server that is more than one endpoint mounts the
handler, which is a service of tower and of hyper.

## Example

```sh
cargo add manifold manifold-server
cargo add tokio --features macros,rt-multi-thread,net,signal
```

```rust,no_run
use manifold::{Context, Object, Resource, Schema, resolvers};
use manifold_server::http::request::Parts;
use manifold_server::http::{Response, StatusCode, header};
use manifold_server::{Admission, Body, Endpoint, Gate, Handler, Server, plain};
use tokio::net::TcpListener;

#[derive(Object)]
struct Query {
    version: i32,
}

#[resolvers]
impl Query {
    /// The name of whoever asks.
    fn me(&self, viewer: &Viewer) -> String {
        viewer.0.clone()
    }
}

/// Who sent a request.
struct Viewer(String);

impl Resource for Viewer {}

/// Lets in whoever has a name. A real one would check a token.
struct App;

impl Gate for App {
    async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
        match head.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()) {
            Some(name) => Ok(Admission::new(Context::new().with(Viewer(name.to_owned())))),
            None => Err(plain(StatusCode::UNAUTHORIZED, "say who you are")),
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 1 }).build()?;

    let handler = Handler::builder(Endpoint::new(service)).gate(App).build();
    let listener = TcpListener::bind("127.0.0.1:8080").await?;
    let shutdown = async { tokio::signal::ctrl_c().await.expect("the process can be told to end") };
    Server::new(handler).serve(listener, shutdown).await;
    Ok(())
}
```

```sh
curl http://127.0.0.1:8080/graphql -H 'Authorization: Ada' -H 'Content-Type: application/json' \
  -d '{ "query": "{ version me }" }'
```

```json
{"data":{"version":1,"me":"Ada"}}
```

A schema whose resolvers take nothing from the context needs no gate. A handler that is given none
lets everyone in, with an empty context. `gate(context)` lets everyone in with that context. A
request that selects a field whose resolver takes what the context lacks panics, and its client gets
a 500. Ask `Service::lacking` when the server starts: it says what a context lacks.

`Server` answers at `/graphql`, or at the one path that `Server::path` gives it. The path has to be
the same to the letter: `/graphql/` is another. Every other path is answered with 404, and the gate
is not asked.

## Layers

`Server::wrap` puts layers of tower around the handler. It hands over the handler at its path, as a
service, and takes back the service that the server is to call instead. With `tower`, and with
`tower-http` and its features `cors`, `compression-gzip` and `trace`:

```rust,ignore
use tower::ServiceBuilder;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

let layers = ServiceBuilder::new()
    .layer(TraceLayer::new_for_http())
    // Lets a page of any site ask. Name yours instead.
    .layer(CorsLayer::permissive())
    .layer(CompressionLayer::new());
Server::new(handler).wrap(|route| layers.service(route)).serve(listener, shutdown).await;
```

Every request goes through the layers, also one for another path. So a layer sees the 404 too, and
answers what the handler would refuse: the `OPTIONS` of a browser's preflight request, which the
handler answers with 405. `Server::path` comes before `wrap`, and the other settings on either side.

Streams of events and WebSockets go through these three as they should. For any other layer, know
that:

- A WebSocket is the request that it starts as. A layer sees a response with status 101, has to let
  it pass as it is, and sees nothing of what is said after.
- The response of a stream of events is there when its head is, before the first event. So a layer
  that bounds how many requests are in flight, or how long one takes, may count a stream only until
  then: `ConcurrencyLimitLayer` of `tower` does.
- `CompressionLayer` leaves a stream of events as it is. Told to compress that too, it still sends
  each event when it is there. Another layer may hold events back: one that collects a body before
  it passes it on breaks streams.
- A `Server` leaves in the extensions of a request who it is from, and the place that a WebSocket
  has among the [connections](#settings). A layer that makes a new request of the one that it is
  given has to pass them on.
- A layer that fails, and gives no response, has the connection closed with no answer.
  `TimeoutLayer` of `tower` is one. The handler holds a request to its time without it, and answers.

The time of a request begins at the handler. How long a layer kept it waiting before is not counted.

The body of a request may be compressed too, as its `Content-Encoding` says. The handler reads no
such body, and answers with 415. `RequestDecompressionLayer` of `tower-http`, with its feature
`decompression-gzip`, is put on like the others. It reads the body on the way, and takes the header
away. The [bound on a body](#settings) is then for what comes out of the layer, and not for what was
sent, so a short body that comes out too long is answered with 413.

## In a server that is there

A `Handler` is a `tower_service::Service` and a `hyper::service::Service`, for a request with any
body. It is cheap to clone, and its clones are one handler. It runs on tokio, with the timers of the
runtime enabled. In a router of axum:

```rust,ignore
let handler = Handler::builder(endpoint).gate(app).build();
let router = axum::Router::new()
    .route("/health", axum::routing::get(async || "ok"))
    .route_service("/graphql", handler.clone())
    .layer(cors);

let ending = handler.clone();
let shutdown = async move {
    tokio::signal::ctrl_c().await.expect("the process can be told to end");
    // A subscription ends by itself only when its source does, or its client.
    ending.shutdown();
};
axum::serve(listener, router).with_graceful_shutdown(shutdown).await?;
// The WebSockets were taken out of their connections, and axum does not wait for them.
handler.idle().await;
```

With neither, `Handler::handle` takes a request and gives the response:

```rust
use manifold::{Object, Schema};
use manifold_server::http::{Request, StatusCode};
use manifold_server::{Body, Endpoint, Handler};

#[derive(Object)]
struct Query {
    version: i32,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 1 }).build()?;
    let handler = Handler::builder(Endpoint::new(service)).build();

    let request = Request::post("/graphql")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{ "query": "{ version }" }"#))?;
    let response = handler.handle(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["Content-Type"], "application/graphql-response+json; charset=utf-8");
    Ok(())
}
```

The handler does not look at the path. The response to a request for a WebSocket is a 101, and
whatever serves the connection has to let it be upgraded: in hyper, `serve_connection_with_upgrades`
or `with_upgrades`. axum does.

Dropping the future of a request, or the body of its response, ends the request. Nothing of it runs
on.

## The gate

A `Gate` is what an application writes to be served: who is let in, and what their requests run
with.

```rust
use std::net::IpAddr;
use std::time::{Duration, Instant};

use manifold::{Budget, Context, Reply, Resource, Value};
use manifold_server::http::request::Parts;
use manifold_server::http::{HeaderValue, Response, StatusCode, header};
use manifold_server::{Admission, BUDGET, Body, Close, Gate, Peer, plain};

/// Who sent a request: what a resolver takes as `&Viewer`.
struct Viewer(String);

impl Resource for Viewer {}

/// What a line of the log has of who asked, and when they were let in.
struct Arrival {
    from: Option<IpAddr>,
    at: Instant,
}

struct App {
    /// What every request has: the loaders, the stores.
    context: Context,
}

impl App {
    /// What the caller that this token names runs with, if it names one.
    fn admission(&self, head: &Parts, token: Option<&str>) -> Option<Admission> {
        let name = token?.strip_prefix("Bearer ")?;
        let arrival = Arrival { from: head.extensions.get::<Peer>().map(|peer| peer.0.ip()), at: Instant::now() };
        let context = self.context.clone().with(Viewer(name.to_owned())).with(arrival);
        let admission = Admission::new(context);
        Some(match name {
            "nightly" => admission.time(Duration::from_secs(300)),
            _ => admission.budget(Budget { points: 1_000, ..BUDGET }),
        })
    }
}

impl Gate for App {
    async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
        let token = head.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        self.admission(head, token).ok_or_else(|| {
            let mut refusal = plain(StatusCode::UNAUTHORIZED, "say who you are");
            refusal.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            refusal
        })
    }

    /// A page cannot give a WebSocket headers, so it says who it is when it starts.
    async fn admit_socket(&self, head: &Parts, payload: &Value) -> Result<Admission, Close> {
        let token = payload.get("authorization").and_then(Value::as_str);
        self.admission(head, token).ok_or_else(Close::forbidden)
    }

    fn replied(&self, context: &Context, reply: &Reply) {
        let (Some(viewer), Some(arrival)) = (context.get::<Viewer>(), context.get::<Arrival>()) else { return };
        let came_to = match reply {
            Reply::Answered(response) => format!("{} points, {} errors", response.spent, response.errors.len()),
            Reply::Refused(refusal) => format!("refused: {:?}", refusal.step),
        };
        eprintln!("{} from {:?}: {came_to}, {:?} after it was let in", viewer.0, arrival.from, arrival.at.elapsed());
    }
}
```

**`admit`** is asked about every request but one for a WebSocket, before the body is read. It has
the head of the request: the method, the URL, the headers and the extensions. It returns an
`Admission`, or the response that refuses the request, which is sent as it is.

**`admit_socket`** is asked about a WebSocket, when its client has sent `connection_init`. The
handshake has been answered with 101 by then, so a connection is refused with a `Close` and not with
a status. It has the head of the handshake and the payload of the message: an object, or null if
there is none. A gate that does not write this method has its `admit` asked instead, with the same
head, and the payload is not looked at. What it gives holds for every operation of the connection,
for as long as the connection lasts.

The client is heard while the gate is being asked. A `ping` is answered. One that asks for an
operation, and does not wait until it is let in, is closed with 4401, and one that sends
`connection_init` again with 4429. If it goes away, or is closed, the gate is not asked any more:
its future is dropped.

A page of any site can open a WebSocket to your server, and a browser sends your cookies along. A
gate that goes by cookies has to check the `Origin` header of the head in `admit_socket`.

A browser's `EventSource` cannot set a header either, and has no first message to say who it is in.
`admit` knows its caller by a cookie, and has to check `Origin` then, or by a token in the query of
the URL, `head.uri.query()`. Such a token is to be good for a short while, since a URL is written to
logs. A client that is built on `fetch` sets `Authorization` as it does for any other request.

A client library tries a connection that was refused, with a 4403 or with a 401 for a stream of
events, a few times again before its application hears of it. So a gate may be asked several times
for one caller that it does not let in.

**An `Admission`** has the context that resolvers read, and may have a budget, a time and an
[observer](#observing-requests). A budget or a time that the gate gives takes the place of the
handler's for this caller, whether it is less or more. A budget does so whole. The one in the
example begins from `BUDGET`, so that it bounds the points and keeps the bound on the errors that
are listed.

**`replied`** is told of each reply, when it is there to be sent: the answer to a request, to each
event of a subscription and to each operation of a WebSocket, and each refusal by the service.
`context` is the one that the gate gave, so what the gate put there can be read back. On a WebSocket
that is one context for the whole connection, so the time in the example is there counted from when
the connection was let in. The name of the operation and how long it took are not in the reply: an
[observer](#observing-requests) is told of them. The method is not `async`, and the reply waits for
it. It is not told of:

- a request that got no reply: one that the gate refused, one whose body was too long or late, one
  that panicked, one that the endpoint refused for its method, its headers, its parameters or a
  document that it does not answer, a subscription that was asked for as one response, and on a
  WebSocket one operation too many, and one that panicked;
- a request whose client went away before its answer was there. It is dropped where it is, and
  nobody is told what it had used by then.

**`Peer`** is the address that a connection came from. A `Server` puts it into the extensions of
every request. A resolver cannot take it as it is: a gate puts the address into a type of its own
that is a `Resource`, as `Viewer` is. Behind a proxy it is the proxy's. A server that the handler is
mounted in leaves there what it leaves: axum has `ConnectInfo`.

**`plain`** makes a response of a status and a sentence. What the handler says for itself has the
same form: it is plain text, and not a GraphQL response.

## Observing requests

An admission may have an observer, which is told of the work of the caller's requests as it is done:
each operation, each run of a resolver that is `async`, a batch or a load, and each call of a
loader. It is where a server times what a request waits for, and makes spans of it for whatever
draws its traces.

```rust
use std::sync::Arc;
use std::time::{Duration, Instant};

use manifold::{Context, Object, Observer, Schema, Span, Work, resolvers};
use manifold_server::http::request::Parts;
use manifold_server::http::{Request, Response, StatusCode};
use manifold_server::{Admission, Body, Endpoint, Gate, Handler};

/// Writes a line for each piece of work when it has ended.
struct Log;

impl Observer for Log {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let what = format!("{:?} `{}` for {}", work.kind, work.name, work.size);
        Some(Arc::new(Timed { what, start: Instant::now() }))
    }
}

/// A piece of work that goes on.
struct Timed {
    what: String,
    start: Instant,
}

impl Span for Timed {}

/// It has ended.
impl Drop for Timed {
    fn drop(&mut self) {
        eprintln!("{}: {:?}", self.what, self.start.elapsed());
    }
}

struct App;

impl Gate for App {
    async fn admit(&self, _head: &Parts) -> Result<Admission, Response<Body>> {
        Ok(Admission::new(Context::new()).observer(Arc::new(Log)))
    }
}

#[derive(Object)]
struct Query {
    version: i32,
}

#[resolvers]
impl Query {
    async fn report(&self) -> i32 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        7
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 1 }).build()?;
    let handler = Handler::builder(Endpoint::new(service)).gate(App).build();

    let request = Request::post("/graphql")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{ "query": "query Report { version report }" }"#))?;
    assert_eq!(handler.handle(request).await.status(), StatusCode::OK);
    Ok(())
}
```

```text
Effect `Query.report` for 1: 21.393541ms
Operation `query Report` for 1: 21.475292ms
```

`Observer::work` is called when a piece of work starts, and what it returns is dropped when that has
ended: when it is done, and also when the request is stopped, when its client went away, and when a
resolver panics. With `None` nothing more is heard of that piece. The README of `manifold-engine`
has [the kinds of
work](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-engine/README.md#what-an-observer-is-told),
with the name and the size of each.

Work goes on in parts: one when it starts, and one each time that what it waits for has come.
`Span::run` is called for each, and runs it. That is where a library for traces puts a span in
place, so that what a resolver does of its own, such as a query of its database, is seen as done
inside it. With `tracing`, which is not a dependency of Manifold:

```rust,ignore
struct Traced;

impl Observer for Traced {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let span = tracing::info_span!("graphql", kind = ?work.kind, name = work.name, size = work.size);
        Some(Arc::new(Entered(span)))
    }
}

struct Entered(tracing::Span);

impl Span for Entered {
    fn run(&self, part: &mut dyn FnMut()) {
        self.0.in_scope(part);
    }
}
```

The gate gives the observer because it has the head of the request: an observer that is made for one
request can go on with a trace that the caller began. Over a WebSocket there is one for the
connection, and each operation on it is a piece of work. A subscription is several, over a WebSocket
and as a stream of events: its opening is one, and so is the answer to each of its events, all with
the name of the operation.

An observer is not told of a request that is refused before it runs, nor of the time that it takes
to read, check and plan a document. Nor is it told of a resolver that waits for nothing, whose time
is in that of the operation. `work` and `run` are not to wait for anything: the request waits for
them.

## Time and the budget

`HandlerBuilder::time` is how long a request may take, counted from when its head was read. It is
for the gate, the body and the operation together.

| What is not done in time | What the client gets |
|---|---|
| the gate | 503 |
| the body | 408 |
| a query or a mutation | the answer, with what there is by then: a field that was not resolved is `null`, or what its type makes of that, with an error that says so, and the status of an answer that lacks a part |
| the opening of a subscription | a refusal: an event `next` with its errors and a `complete`, or an `error` on a WebSocket |

The gate has the time of the handler, since it is the gate that may give another. The time that it
gives counts from the same moment.

On a WebSocket each operation has the time for itself, from the message that asks for it. The gate
has what `hello` gives it.

The time does not bound:

- a subscription that has opened, nor the answer to any one of its events. It lasts for as long as
  its source has events and its client listens;
- how long a client takes to read a response;
- a resolver that does not return. A stop takes effect when the resolver waits for something, so
  work that holds its thread belongs on another one, with `tokio::task::spawn_blocking`.

`HandlerBuilder::budget` is what the engine may use for one answer: points, objects, bytes and
errors, as the section
[Limits](https://github.com/shergin/manifold/blob/HEAD/docs/guide.md#limits) of Manifold's guide has
them. Each operation of a WebSocket has the whole budget, and so has each event of a subscription.

Unless you give one it is `BUDGET`, which bounds the errors and nothing else: an answer lists 64 of
them, and says in one more how many there are besides. Without that a list of a thousand items that
all fail is answered with a thousand errors. The router of a federated graph is to have those: it
gives each to the entity that it is of, so a subgraph has `budget(Budget::UNLIMITED)`. What a point
is worth, and how much an honest answer has, is for the schema to say, so there is no other bound.
Give one to a server that is open to everyone. A budget that you give takes the place of `BUDGET`
whole, so begin from it: `budget(Budget { points: 1_000, ..BUDGET })`. With `..Budget::UNLIMITED`
every error is listed.

## Settings

Of a handler, on the `HandlerBuilder`:

| Name | Unless told otherwise | What it bounds | Beyond it |
|---|---|---|---|
| `time` | 30 seconds | a request, from its head to its answer | see [above](#time-and-the-budget) |
| `budget` | `BUDGET`: 64 errors, and no other bound | what one answer may use | the answer lacks what there was no budget for, and its errors say so. Errors that are not listed are counted |
| `body` | 1 MiB | the body of a request | 413 |
| `message` | 1 MiB | a message of a WebSocket | the connection is closed with 1009 |
| `operations` | 100 | the operations that run on one WebSocket at once | one more is answered with an `error`, and the others go on |
| `hello` | 3 seconds | a WebSocket until it is let in: its `connection_init`, and the gate | the connection is closed with 4408 |
| `keep_alive` | 15 seconds | how long a connection is silent | see [below](#streams-of-events-and-websockets) |

Of a `Server`:

| Name | Unless told otherwise | What it is |
|---|---|---|
| `path` | `/graphql` | the path that is answered at |
| `grace` | the `time` of the handler, and a second more | how long `serve` waits for what still runs, when it winds down |
| `idle` | 30 seconds | how long a connection may take to send the head of a request. One of HTTP/1.1 that is kept for another request may wait for it as long, and is then closed. A day or more is no bound |
| `connections` | no bound | how many connections are open at once, WebSockets among them. One more waits until one of them has ended |

A connection that waits for its place is in the queue that the system has for the listener, and its
client is not told. A connection has its place for as long as it is open. One of HTTP/1.1 gives it
up when it was idle for the time of `idle`. One of HTTP/2 has it for as long as its client answers
the pings of `keep_alive`, however many requests are on it or none, and a WebSocket until it is
closed or its client is gone. `Server::connections(0)` panics.

A request may be answered without its body: refused by the gate, with 503 for a gate that is late,
with 500 for one that panicked, with 415 for a body that is compressed, with 413, and with 404 at
another path. Over HTTP/1.1 the rest of the body is read first, and thrown away. A connection that
is closed while its client still sends is reset, and the client may see that and not the answer. At
most 16 MiB are read so, for at most 5 seconds. Nothing is read if `Content-Length` says that there
is more than that, nor for a client that sent `Expect: 100-continue` and was not asked for its body.
A 408, for a body that did not come in time, is sent without that, and a client that still sends may
miss it.

The requests of a connection of HTTP/2 share it. A body that is not read yet, because the gate takes
its time, takes up 256 KiB at most, and all that are on their way on one connection 4 MiB together.
So one that waits is not in the way of the others.

What is asked of a document before it runs is set on the `Service`: how long its text may be, and
the work of checking and of planning it. Whether a `GET` is answered, the status of an answer that
lacks a part, and the `extensions` of errors and of responses are set on the `Endpoint`. That status
is 294 unless the endpoint says otherwise, and has the reason `Partial Success`.

A request may name its document and not bring it, over HTTP and over a WebSocket, where the
`Endpoint` was given `Endpoint::documents`, and with `Endpoint::ad_hoc(false)` no other document is
answered. The README of `manifold-http` says [how a request names a document, and what it is
answered if that is not
known](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-http/README.md#persisted-documents).

## Streams of events and WebSockets

A subscription is asked for with `Accept: text/event-stream`, or over a WebSocket in the protocol
`graphql-transport-ws`, at the same path as everything else. Both take queries and mutations too.
The README of `manifold-http` says [which requests are answered with a
stream](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-http/README.md#server-sent-events),
and lists what a server has to do for either. This crate does it.

For a stream of events:

- Each event is sent when it is there. The next one is asked for when the client's connection takes
  more, so a client that reads slowly slows its own subscription and piles nothing up.
- The response has `Cache-Control: no-cache`, and `X-Accel-Buffering: no`, which tells nginx not to
  hold events back.
- A stream that had nothing to say for the time of `keep_alive` is sent a comment line, which a
  client passes over.
- When the client closes the connection, the subscription ends and its source is dropped.

For a WebSocket:

- The handshake is accepted if it offers the protocol `graphql-transport-ws`, and answered with 400
  if it does not. A version of WebSocket other than 13 is answered with 426.
- A ping frame is sent as often as `keep_alive` says. A client that has sent nothing since the ping
  before is taken for gone, and so is one that does not take a message in that time. The connection
  is then dropped, with everything that runs on it. What counts is a whole message or frame, so one
  message that takes longer to arrive than two `keep_alive`s is taken for silence.
- One thing is sent before the next is read. A client that sends without a pause is answered as it
  goes, and one that is sent a great deal is still heard.
- A binary message closes the connection with 4400, a message that is too long with 1009, text that
  is not UTF-8 with 1007, and a frame that breaks the protocol of WebSockets with 1002.
- A close is answered with a close, whichever side says it first, and the connection is ended when
  that is done. A client has 5 seconds to answer. After a 1002, a 1007 or a 1009 the server reads on
  for as long as that, or until the client ends the connection, so that the close is not lost.

A `Server` asks a connection of HTTP/2 as often whether it is still there.

## Shutdown

`Server::serve` runs until the future `shutdown` completes. Then the server accepts no more
connections, and:

- What has one answer goes on to it, in the time that it has: a query or a mutation, whether it is
  answered with one response, as a stream of events, or over a WebSocket.
- A subscription has no end of its own, and is let go. An event that is being answered has its whole
  answer first, and the next one is not asked for.
- A stream of a subscription's events ends, with no `complete`. One that has not opened yet opens
  first, and ends at once.
- A WebSocket is closed with 1001 when it has no query and no mutation left. Nothing is said of its
  subscriptions, neither `complete` nor `error`, also of one that has not opened. Until the close it
  takes more: a query or a mutation that is asked for is run, and a subscription is not started and
  hears nothing.

So a client sees its connection close under its subscription, and that is what it is to see. A
`complete` says that the subscription is over, and so does an `error`: a client that is told so does
not ask for it again. It is not over, it is only this server that leaves. A client whose stream or
connection ends without a word asks for the subscription again, and whatever server answers then has
it.

`serve` returns when every connection has ended, or when the time of `grace` is over. What still
runs then goes on until the runtime ends, which in a `#[tokio::main]` is when `main` returns. The
grace is the handler's `time` and a second more, unless you say otherwise: a request that used all
of its time still has its answer sent. The answer to an event has no time of its own, and one that
never comes is waited for until the grace is over. If a gate gives some callers a longer time, give
the server a longer grace too, or their requests may be cut off without an answer.

A server that the handler is mounted in stops accepting and waits for its requests itself.
`Handler::shutdown` lets the subscriptions go and has the WebSockets close, and `Handler::idle`
waits until no WebSocket is open. A handler that was shut down stays so. It goes on answering
queries and mutations. A subscription that is asked for as a stream of events ends at once with no
event, and a new WebSocket is closed.

## Panics

The engine catches no panic. The handler contains one, and the server goes on:

| Where the panic is | What the client gets |
|---|---|
| a request that is answered with one response, or its gate | 500, in plain text |
| a stream of events | the response breaks off, with no `complete` |
| an operation of a WebSocket, also where a function for `extensions` writes its answer | an `error` that says that the server failed to answer it. The others go on, and its id may be used again |
| the gate of a WebSocket, also where it is told of a reply, and the function of `Endpoint::documents` | the connection is closed with 1011, and every operation on it ends |

A subscription that panics while the server [winds down](#shutdown) is let go without an `error`, as
any subscription is then. The gate is not told of a panic. The process's panic hook is, as of any
other. A lock that was held is poisoned, as it is by a panic on a thread. A program that is built
with `panic = "abort"` ends with the first one.

## What it does not do

Some of this is a layer of tower, put on with [`Server::wrap`](#layers) or in the server that the
handler is mounted in.

- **TLS.** `Server` listens in the clear. Put a proxy that ends TLS before it, or serve the handler
  with hyper on a stream that does.
- **CORS and `OPTIONS`.** The handler answers the method with 405. A layer, `CorsLayer` of
  `tower-http`, answers the preflight requests of a browser and adds the headers. CORS does not hold
  for WebSockets, and the `Origin` of one is the gate's to check.
- **`HEAD`.** It is answered with 405 too. A layer can answer it.
- **Compression.** A layer, `CompressionLayer` of `tower-http`, or a proxy. A request that is
  compressed is answered with 415, unless a [layer](#layers) reads it.
- **HTTP/3.** A proxy.
- **WebSockets over HTTP/2.** A WebSocket is opened with HTTP/1.1, and a proxy before the server has
  to open it so too.
- **A bound on the connections from one address.** `Server::connections` bounds them in all, and a
  proxy can tell the addresses apart. A layer can bound the requests in flight. A gate can count
  requests by `Peer` and refuse with 429. Neither is asked about connections.
- **A log of HTTP.** A layer, such as `TraceLayer` of `tower-http`. `Gate::replied` is told of
  replies, and not of statuses.
- **A time for each event of a subscription.** Its budget is the bound on it, and the grace of a
  server that winds down. A resolver that may hang has to have a time of its own, with
  `tokio::time::timeout`.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code. Its dependencies, besides crates of the
same project, are `tokio`, `hyper` with `hyper-util`, `http`, `http-body`, `bytes`, `tower-service`,
and `tokio-tungstenite` with `futures-util`.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
