# manifold-http

GraphQL over HTTP for [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust: an
HTTP request in, an HTTP response out. Subscriptions are answered with server-sent events or over a
WebSocket.

An `Endpoint` holds a `manifold_plan::Service` and answers what an HTTP server hands it: the method,
the query of the URL, two headers and the body. It returns the status, the content type and the body
to send back. It follows the working draft of the
[GraphQL over HTTP specification](https://graphql.github.io/graphql-over-http/draft/).

It is not a server. It opens no sockets, reads no bytes from a connection, routes no URLs and
depends on no crate that does.
[`manifold-server`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-server/README.md)
is that server, on tokio and hyper. With another stack the server is yours, and so is everything
that is about HTTP and not about GraphQL: authentication, limits, timeouts, compression, CORS.

An application whose schema is written with the crate `manifold` has this crate as `manifold::http`,
with the feature `http`, and needs no dependency on it: where the examples here say `manifold_http`,
it says `manifold::http`.

## Example

A schema that is derived from Rust types, with the crate `manifold`:

```rust
use std::pin::pin;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{Object, Reply, Request, Schema, resolvers};
use manifold_http::{Endpoint, HttpRequest};

#[derive(Object)]
struct Query {
    greeting: String,
}

#[resolvers]
impl Query {
    #[graphql(cost = 1)]
    async fn hello(&self, name: &str) -> String {
        format!("{}, {name}", self.greeting)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;

    // Made once, and shared by every request.
    let service = schema.serve().query(Query { greeting: "Hello".to_owned() }).build()?;
    let endpoint = Endpoint::new(service);

    // What a server has received.
    let request = HttpRequest {
        method: "POST",
        query: "",
        content_type: Some("application/json"),
        accept: Some("application/graphql-response+json"),
        body: br#"{ "query": "{ hello(name: \"Ada\") }" }"#,
    };

    // In a server this is `endpoint.answer(request, Request::default()).await`.
    let answer = pin!(endpoint.answer(request, Request::default()));
    let Poll::Ready((response, reply)) = answer.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };

    assert_eq!(response.status, 200);
    assert_eq!(String::from_utf8(response.body)?, r#"{"data":{"hello":"Hello, Ada"}}"#);

    // What the request was charged, for a log or a bill.
    let Some(Reply::Answered(ran)) = reply else { unreachable!() };
    assert_eq!((ran.spent, ran.cut), (1, None));
    Ok(())
}
```

The same with kernels that are written by hand, for a schema that is read from SDL:

```rust
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{FieldCx, Flow, PureKernel, Request, Row, RowType, Yield};
use manifold_http::{Endpoint, HttpRequest};
use manifold_plan::{ArgumentSet, KernelMap, Service};

/// The object that queries start at.
struct Greeter {
    greeting: String,
}

/// Resolves `Query.hello`.
struct Hello;

impl PureKernel for Hello {
    fn row_type(&self) -> RowType {
        RowType::of::<Greeter>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let name = cx.args::<ArgumentSet>().get("name").and_then(|name| name.as_str()).unwrap_or("nobody");
        out.leaf(|sink| sink.str(&format!("{}, {name}", row.get::<Greeter>().greeting)))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The schema and its code.
    let mut map = KernelMap::builder(Arc::new("type Query { hello(name: String!): String }".parse()?));
    let query = map.schema().type_named("Query").unwrap();
    let (query, hello) = (query.id(), query.field("hello").unwrap().id());
    map.rows::<Greeter>(query).pure(hello, Hello);

    // Made once, and shared by every request.
    let service = Service::builder(map.build()?).query(Greeter { greeting: "Hello".to_owned() }).build()?;
    let endpoint = Endpoint::new(service);

    // What a server has received.
    let request = HttpRequest {
        method: "POST",
        query: "",
        content_type: Some("application/json"),
        accept: Some("application/graphql-response+json, application/json;q=0.9"),
        body: br#"{ "query": "query ($name: String!) { hello(name: $name) }", "variables": { "name": "Ada" } }"#,
    };

    // In a server this is `endpoint.answer(request, Request::default()).await`.
    let answer = pin!(endpoint.answer(request, Request::default()));
    let Poll::Ready((response, _)) = answer.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };

    assert_eq!(response.status, 200);
    assert_eq!(response.content_type, "application/graphql-response+json; charset=utf-8");
    assert_eq!(String::from_utf8(response.body)?, r#"{"data":{"hello":"Hello, Ada"}}"#);
    Ok(())
}
```

`answer` gives one response for each request, and is for a server that sends no streams. A server
that does calls `serve` in its place, which is described under [Subscriptions](#subscriptions).

The second argument of `answer` is the engine's `Request`: the context that kernels read, and the
budget and the stop of this request. The future is `Send` and borrows nothing of the
`HttpRequest`, so the body can go once `answer` has returned.

Beside the response is the `Reply` that it was written from, for a server that logs or bills by it.
The second example has no use for it. The reply says what became of the request:

| Reply | When | What it has |
|---|---|---|
| `Some(Reply::Answered(response))` | the operation ran | `spent`, the points it was charged; `cut`, why it was cut short, if it was; `errors`, with the values they kept |
| `Some(Reply::Refused(refusal))` | the service refused the request | `step`, and the errors found there |
| `None` | the endpoint refused it, for its method, its headers or its parameters, for a document that it does not answer, or because it asks for a subscription, which one response cannot answer | |

## In a server

On tokio and hyper, `manifold-server` does all that this section and the next tell a server to do.
What follows is for a server on another stack.

An `HttpRequest` is made of parts that every server has:

| Field | What it is |
|---|---|
| `method` | The method, in capitals as HTTP sends it. |
| `query` | What follows the `?` of the URL, still encoded. Empty if there is none. |
| `content_type` | The value of `Content-Type`, or `None`. |
| `accept` | The value of `Accept`, or `None`. If the header came several times, the values joined with commas. |
| `body` | The whole body, as bytes. |

With the request and response types of the `http` crate, once the body is collected:

```rust,ignore
async fn graphql(endpoint: &Endpoint, context: &Context, request: http::Request<Vec<u8>>) -> http::Response<Vec<u8>> {
    let header = |name| request.headers().get(name).and_then(|value| value.to_str().ok());
    let answering = endpoint.answer(
        HttpRequest {
            method: request.method().as_str(),
            query: request.uri().query().unwrap_or(""),
            content_type: header(http::header::CONTENT_TYPE),
            accept: header(http::header::ACCEPT),
            body: request.body(),
        },
        Request::new(context),
    );
    let (answer, _) = answering.await;
    let mut response = http::Response::builder().status(answer.status).header(http::header::CONTENT_TYPE, answer.content_type);
    if let Some(allow) = answer.allow {
        response = response.header(http::header::ALLOW, allow);
    }
    response.body(answer.body).expect("every part is a valid one")
}
```

`headers().get` returns the first value of a header: a server whose clients send `Accept` in several
lines joins them first. Set `Allow` whenever the response has it. HTTP requires it with status 405.

## Subscriptions

A subscription has an answer for each of its events, and no one response holds them. There are two
ways to ask for it. Either takes queries and mutations too.

### Server-sent events

Call `Endpoint::serve` where the example above calls `answer`. It gives an `Answer`:

- `Answer::Whole(response, reply)` is one response, with its reply, as `answer` gives them.
- `Answer::Events(body)` is an `EventBody`: a body to send piece by piece, with an event `next` for
  each answer and then an event `complete`. `EventBody::next` gives each piece, with the `Reply`
  that it was written from if it is an answer, and `None` when the body has ended. The response has
  status 200 and the content type `EventBody::CONTENT_TYPE`.

The stream is the distinct connections mode of the [GraphQL over
SSE](https://github.com/enisdenjo/graphql-sse/blob/master/PROTOCOL.md) protocol. Which of the two it
is goes by what the client's `Accept` header names:

| `Accept` | A subscription | Anything else |
|---|---|---|
| `text/event-stream` alone, or above the others | events | events |
| `text/event-stream`, and a JSON media type or a range like `*/*`, ranked as high or higher | events | one response |
| no `text/event-stream` | refused with 422 | one response |
| any of these, where the method or the `Content-Type` is not served: 405, 415 | one response | one response |

A document that is refused is not known to ask for a subscription, and is anything else. A 405 and a
415 are one plain response also for a client that takes events only. Everything else that is wrong
is told to such a client as an event.

- Send each piece at once, and send `Cache-Control: no-cache`. Something between you and the client
  may hold the pieces back: nginx does, unless the response has `X-Accel-Buffering: no`.
- Send `EventBody::KEEP_ALIVE` when there was nothing to send for a while, so that the connection is
  not taken for dead.
- Drop the `EventBody` when the client closes the connection. That is how it ends a subscription.
- When the server is to leave, call `EventBody::wind_down`. A subscription's body ends: after the
  whole answer to an event that is being answered, and at once if an event is waited for. What has
  one answer goes on to it, and to its `complete`. There is no `complete` for the subscription,
  which would say that it is over. It is not, it is only this server that leaves, and a client whose
  stream ends without one asks for the subscription again. Do the same with a body that `serve`
  gives after that, which it does when a subscription was opening.
- To end a stream at once, give the `Request` a `Stop` and call `now`. The body then ends with its
  `complete`, after the answer to an event that was being made, as far as it has got. A subscription
  that had not opened by then is refused, with an event `next` that has the error. A query or a
  mutation is cut short too.
- `EventBody::is_stream` says whether the events are those of a subscription that has opened. A
  server that holds its requests to a deadline holds to it what is not: a query, a mutation, a
  refusal. The deadline is also for `serve` itself, which waits until a subscription has opened.
- A panic of a resolver, or of a function for [extensions](#extensions), comes out of `serve`, or of
  `EventBody::next`. The request is over then, and the body is dropped: one that is asked again
  after a panic panics again.
- A browser's `EventSource` connects again when a response ends, and would ask again for what was
  complete. The page closes it when the event `complete` comes. It sends a `GET`, and cannot set a
  header, so a server knows who asks by a cookie, with the `Origin` header checked, or by a token in
  the URL that is good for a short while. A client that is built on `fetch` sets what headers it
  likes.

### A WebSocket

`Socket` is the server's side of the protocol
[`graphql-transport-ws`](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md), which the
client library `graphql-ws` speaks. It holds one connection's operations. It takes the text of each
message that comes, and gives the text of each that is to be sent, or the code and the reason to
close with. The handshake and the frames are the server's. With `tokio-tungstenite`, for a
connection that was accepted with the sub-protocol `Socket::PROTOCOL`:

```rust,ignore
type WebSocket = tokio_tungstenite::WebSocketStream<TcpStream>;

/// Waits for the client to start the connection, and settles who it is.
async fn start(websocket: &mut WebSocket) -> Result<Context, Close> {
    while let Some(Ok(message)) = websocket.next().await {
        let text = match message {
            Message::Text(text) => text,
            Message::Binary(_) => return Err(Close::binary()),
            _ => continue,
        };
        match Socket::hello(&text)? {
            Hello::Init(payload) => return authenticate(&payload).ok_or_else(Close::forbidden),
            Hello::Ping => _ = websocket.send(Message::text(Socket::PONG)).await,
            Hello::Pong => {}
        }
    }
    Err(Close::init_timeout())
}

/// Waits until the time of an operation is over, and for ever if none has one.
async fn over(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline.into()).await,
        None => pending().await,
    }
}

/// Speaks with a client until either side ends it. `down` turns true when the server is to leave.
async fn connection(endpoint: &Endpoint, mut websocket: WebSocket, mut down: watch::Receiver<bool>) {
    let started = timeout(Duration::from_secs(3), start(&mut websocket)).await;
    let close = match started.unwrap_or_else(|_| Err(Close::init_timeout())) {
        Err(close) => close,
        Ok(context) => {
            let request = Request::new(&context).patient();
            let mut socket = Socket::new(endpoint, request).time(Duration::from_secs(30)).limit(100);
            let (mut leaving, mut waited) = (false, None);
            loop {
                // One thing is sent before the next is read, if there is one. A client that
                // never stops sending is answered as it goes, and fills no memory.
                match waited.take().or_else(|| socket.next().now_or_never()) {
                    // Beside the frame is the reply that it was written from, for a log.
                    Some((Frame::Text(text), _)) => {
                        if websocket.send(Message::text(text)).await.is_err() {
                            return;
                        }
                    }
                    // For what the client sent, or because the server leaves and all is said.
                    Some((Frame::Close(close), _)) => break close,
                    None => {}
                }
                // After an answer that was there, which is not cut short.
                socket.expire(Instant::now());
                let deadline = socket.deadline();
                tokio::select! {
                    biased;
                    _ = down.wait_for(|down| *down), if !leaving => {
                        leaving = true;
                        socket.wind_down();
                    }
                    message = websocket.next() => match message {
                        Some(Ok(Message::Text(text))) => socket.receive(&text),
                        Some(Ok(Message::Binary(_))) => break Close::binary(),
                        Some(Ok(_)) => {}
                        // The client is gone. What it asked for ends with the `socket`.
                        _ => return,
                    },
                    said = socket.next() => waited = Some(said),
                    () = over(deadline) => {}
                }
            }
        }
    };
    let frame = CloseFrame { code: close.code.into(), reason: close.reason.into() };
    _ = websocket.close(Some(frame)).await;
}
```

`authenticate` is yours. It is given the payload of the client's `connection_init` as a
`manifold_plan::Value`, which is null if the message has none, and returns the context that the
connection's operations run with. A member of the payload is found by its name:
`payload.get("authorization").and_then(Value::as_str)`.

`Socket::time` is how long each operation may take: a query or a mutation to its answer, and a
subscription to open. The socket has no timer. `Socket::deadline` says when the first of its
operations is out of time, and `Socket::expire` stops those that are. Ask for the deadline again in
every round, since it changes as operations start and end, and look whether it is over in every
round too: where there is always a message to read, the `select!` does not get to it. An operation
that is stopped answers with what it has, and a subscription that has not opened is refused. The
others go on. Without `Socket::time` no operation is bounded by a time.

- A page of any site can open a WebSocket to your server, and a browser sends your cookies along. A
  server that goes by cookies has to check the `Origin` header of the handshake.
- Bound how long a message may be where you read it.
- Take what `Socket::next` has between the messages that you feed to `Socket::receive`, as the top
  of the loop does. What is to be sent is kept until it is taken, and is not bounded: a server that
  only reads for as long as there is something to read lets a client that never stops sending fill
  its memory.
- `Socket::limit` is how many operations may run on the connection at once. One more is answered
  with an `error`, and the others go on. Without it there is no bound.
- Every message of the protocol is text. `Close::binary` is what a connection is closed with that
  sends another.
- When the server is to leave, call `Socket::wind_down`, and go on as before. Queries and mutations
  go on to their answers, also those that are asked for afterwards. When none is left and everything
  was said, `Socket::next` gives the close, with 1001. Subscriptions are let go. An event that is
  being answered just then has its whole answer first. One that has not opened is dropped, and one
  that is asked for afterwards is not started. The client is told nothing of any of them: a
  `complete` or an `error` would say that the subscription is over, and the client would not ask for
  it again. One whose connection closes under a subscription asks for it again where it connects
  next.
- To end everything at once, give the `Request` a `Stop` and call `now`. Queries, mutations and the
  answers to events are cut short, and answer with what they have. Every operation is told that it
  is over: with a `complete`, or with an `error` for a subscription that has not opened.
- A panic of a resolver comes out of `Socket::next`, and so does one of a function for
  [extensions](#extensions) where an answer is written. A server that catches it, with
  `catch_unwind` say, may call `next` again. The operation that it came from has ended, `next` gives
  the `error` that tells its client so, and the other operations go on. If the connection winds
  down, a subscription that panics is let go without a word, as any is. The example catches none:
  there a panic ends the task of the connection.
- The example leaves out the pings that find out whether a client is still there, and a bound on how
  long a client may take to read what it is sent.
- Beside the frame, `Socket::next` gives the `Reply` that its message was written from, for a server
  that logs or bills by it. A message that was written from none, such as a `complete`, has `None`.

### When a stream or a connection ends early

A connection breaks, or a server leaves, and the subscriptions that were on it are not over. The
client libraries ask for each of them again, with the same request.

- **It starts anew.** Its source is opened as it was the first time, and nothing says that there was a
  gap, or what was missed in it: an event has no `id`, and `Last-Event-ID` is not looked at. Where
  that matters it is the application's to tell. Let an event say where it stands, with a number or a
  time, and let the field take an argument that says from where to go on. The library does not change
  that argument when it asks again, so the application turns its retries off and subscribes itself,
  with the last that it saw.
- **An event that panics breaks its stream**, which to a client of events is a connection like any
  other that broke, and it asks again. If the event panics each time, some clients ask without end: an
  `EventSource` always, and `graphql-sse` if other events come before that one, since it counts its
  tries from the last event that came. Over a WebSocket, where the server catches it, a panic is an
  `error`, and `graphql-ws` does not ask again after that.

## Requests

A `POST` carries a JSON object with `query`, the document, and optionally `operationName`,
`variables` and `extensions`. In the place of `query` it may have `documentId`, which names a
[persisted document](#persisted-documents). A `GET` carries the same in the query of its URL, with
the variables and the extensions as JSON. A `GET` runs queries only.

- `null` in a body, and an empty value in a URL, are the same as leaving the parameter out. So is an
  empty `query` in a body: `graphql-ws` sends nothing without a `query`, and has an empty one beside
  the name of a document. One of blanks or of a comment alone is a document, and cannot be read.
- A parameter given twice is an error. Parameters of other names are passed over.
- The `extensions` of a request have to be an object. They are looked at for the hash of a persisted
  document, and are not handed on.
- A body is UTF-8, and one value in it nests at most 256 levels deep. Variables have a bound of
  their own in `manifold-plan`, 128 levels.

## Persisted documents

A request brings its document, or names one that the server knows. A client that is built with its
documents registered sends a short name for a long text, and a server can answer those documents and
no others. `Endpoint::documents` is given the function that finds a document by its id:

```rust
use std::collections::HashMap;
use std::error::Error;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{Object, Request, Schema, Service};
use manifold_http::{Endpoint, HttpRequest};

#[derive(Object)]
struct Query {
    version: i32,
}

/// What the client was built with: the id of each document, which here is the SHA-256 hash of its
/// text, and the text.
const DOCUMENTS: [(&str, &str); 1] =
    [("sha256:16a9a2b617293fabfc83b21a32d1cb48d7bbbcb1888ade82705dbb5729f8b8a4", "query Version { version }")];

/// An endpoint that answers these documents. Fails if the schema has outgrown one.
fn endpoint(service: Service) -> Result<Endpoint, Box<dyn Error>> {
    for (id, document) in DOCUMENTS {
        service.prepare(document, None).map_err(|refusal| format!("{id}: {}", refusal.errors))?;
    }
    let documents: HashMap<&str, Arc<str>> = DOCUMENTS.into_iter().map(|(id, text)| (id, text.into())).collect();
    Ok(Endpoint::new(service).documents(move |id| documents.get(id).cloned()).ad_hoc(false))
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let endpoint = endpoint(b.build()?.serve().query(Query { version: 1 }).build()?)?;

    for (body, status, answer) in [
        // The two forms in which a request names its document.
        (r#"{ "documentId": "sha256:16a9a2b617293fabfc83b21a32d1cb48d7bbbcb1888ade82705dbb5729f8b8a4" }"#, 200, r#"{"data":{"version":1}}"#),
        (
            r#"{ "extensions": { "persistedQuery": { "version": 1, "sha256Hash": "16a9a2b617293fabfc83b21a32d1cb48d7bbbcb1888ade82705dbb5729f8b8a4" } } }"#,
            200,
            r#"{"data":{"version":1}}"#,
        ),
        // One that brings its own.
        (
            r#"{ "query": "{ version }" }"#,
            422,
            r#"{"errors":[{"message":"this endpoint answers the documents that it knows by an id, and the request brings one of its own"}]}"#,
        ),
    ] {
        let request = HttpRequest { method: "POST", query: "", content_type: Some("application/json"), accept: None, body: body.as_bytes() };
        let answering = pin!(endpoint.answer(request, Request::default()));
        let Poll::Ready((response, _)) = answering.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };
        assert_eq!((response.status, std::str::from_utf8(&response.body)?), (status, answer));
    }
    Ok(())
}
```

A request names its document in one of two forms, over HTTP and in the payload of a WebSocket's
`subscribe`:

- **`documentId`**, a parameter in the place of `query`. The function is given the id as the client
  sent it. One that starts with `sha256:` has the SHA-256 hash of the document after it, in
  lowercase hexadecimal digits, and one with no colon is whatever the client and the server have
  agreed on.
- **`{ "persistedQuery": { "version": 1, "sha256Hash": ".." } }`** as its `extensions`, which is how
  Apollo's clients do it. The function is given that hash with `sha256:` before it, so a document
  has one id for both forms.

The hash is a name like any other. Nothing here computes one, or checks that a document has the hash
that it is kept under.

`Endpoint::ad_hoc(false)` has the endpoint answer no other documents: a request that brings one is
refused, whatever it names beside it. Without that, a request that has a `query` is answered for its
`query`, and the function is not asked.

The text that the function gives is treated as one that the request had brought. It is checked
against the schema, and its plan is kept in the service's cache, so that the next request for it
costs a lookup of the document and one of the plan. `Endpoint::service` is the service, and
`Service::prepare` does for a document what its first request would, and runs nothing. Prepare every
document when the server starts, as the example does, and one that the schema has outgrown is found
before a client sends its id. A plan is kept for a text together with the name of the operation, so
give `prepare` the name that clients send as `operationName`, if they send one. A document with
several operations is prepared once for each, by its name. The cache has room for 1,000 plans unless
`ServiceBuilder::cache` says otherwise, and a plan that had to go is made again when it is asked
for.

What is answered for a document that is not known, where the code is the `code` in the `extensions`
of the error:

| The request has | The endpoint | Status | Message | Code |
|---|---|---|---|---|
| `documentId` | does not find it | 422 | ``this endpoint knows no document by the `documentId` of the request`` | `PERSISTED_QUERY_NOT_FOUND` |
| `documentId` | has no `documents` | 422 | ``this endpoint knows no documents by an id, and the request has a `documentId` and no `query` `` | `PERSISTED_QUERY_NOT_SUPPORTED` |
| a hash in `extensions` | does not find it | 200 | `PersistedQueryNotFound` | `PERSISTED_QUERY_NOT_FOUND` |
| a hash in `extensions` | has no `documents` | 200 | `PersistedQueryNotSupported` | `PERSISTED_QUERY_NOT_SUPPORTED` |
| `query` | `ad_hoc(false)` | 422 | `this endpoint answers the documents that it knows by an id, and the request brings one of its own` | |
| none of these | `ad_hoc(false)` | 422 | ``the request has no `documentId`, which names the document it asks for`` | |

The second form has the status and the messages that its protocol gives them, and its refusals are
in `application/json` for every client. In a stream of events a refusal is the event `next`, and
over a WebSocket it is an `error`, after which the connection goes on. There a `subscribe` that
neither brings a document nor names one is no message of the protocol, and closes the connection
with 4400.

What is left out:

- **Documents that clients register.** A request that has a `query` and its hash is answered for the
  `query`, and the document is not kept under the hash: the next request that has the hash alone is
  told that it is not known.
- **A lookup that waits.** The function is not `async`: it is asked before `answer` returns its
  future, for each request that names a document. Documents that are kept elsewhere are loaded
  before they are asked for, and loaded again when they change.

## Statuses

| Status | When |
|---|---|
| 200 | The operation ran and no field failed. For a client that is answered in `application/json`, also if one did. Also where a [document](#persisted-documents) that is named by its hash in `extensions` is not known, and nothing ran. |
| 294 | The operation ran and some field failed, whether or not any data is left. Its reason is `Partial Success`, which a server that writes a status line of HTTP/1.1 has to be told. |
| 400 | The body is not JSON, or the document cannot be parsed. |
| 405 | The method is not served, or a mutation was asked for with `GET`. `Allow` says which methods are. |
| 406 | `Accept` takes neither media type. The body is plain text. |
| 415 | The body of a `POST` is not said to be `application/json` in UTF-8. |
| 422 | The request neither brings a document nor names one that is known, or has a parameter of the wrong type, the document is not valid for the schema or is not one that the endpoint answers, the operation cannot be determined, a variable is not a value of its type, or a subscription was asked for as one response. |

What cannot be read is a 400, and what can be read and is not right is a 422, as the current draft
of GraphQL over HTTP has it. Nothing runs for a request that is answered with a status of 400 or
above. The body of every response but that of a 406 is a GraphQL response.

## Media types

A client that says nothing of what it takes, or takes anything, is answered in
`application/graphql-response+json`; one that reads `application/json` only has to say so in
`Accept`.

A response is in `application/graphql-response+json`, or in `application/json` for a client that
takes both and ranks that higher in its `Accept` header. A client that takes `application/json` and
not the other, one from before there was the other, is answered in `application/json` when the
operation ran, and in `application/graphql-response+json` when the request was refused, so that it
can tell the refusal from an error that something between the two made.

## Options

- `Endpoint::get(false)` turns `GET` off. A `GET` is then answered with 405.
- `Endpoint::partial_status(200)` changes the status of a response with errors beside its data. 294
  is what the specification recommends, and it is not a registered status. Use 200 if something
  between the client and the server does not pass 294 on as it would a 200. A status outside 200 to
  299 panics. A client that is answered in `application/json` gets 200 whatever this says.
- `Endpoint::documents(f)` finds the documents that requests name, and `Endpoint::ad_hoc(false)`
  refuses those that requests bring: [Persisted documents](#persisted-documents).
- `Endpoint::error_extensions(f)` and `Endpoint::reply_extensions(f)` say what an error and a
  response have as their `extensions`: [Extensions](#extensions).

What a document may cost is set on the `Service`, and what a request may use while it runs on the
engine's `Request`.

## Extensions

A response of GraphQL may have `extensions` in two places: in each of its errors, and beside
`errors` and `data`. What they say is the application's to choose, and an endpoint is given a
function for each. Either returns an object to write, a `Value::Object`, or `None`. Anything else
that it returns is not written.

```rust
use std::fmt;
use std::pin::pin;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{Object, Reply, Request, Schema, Service, Value, resolvers};
use manifold_http::{Endpoint, HttpRequest};

/// What a resolver fails with.
struct Denied {
    code: &'static str,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this is not yours to read")
    }
}

#[derive(Object)]
struct Query {
    version: i32,
}

#[resolvers]
impl Query {
    #[graphql(cost = 5)]
    async fn report(&self) -> Option<i32> {
        Some(7)
    }

    fn secret(&self) -> Result<Option<String>, Denied> {
        Err(Denied { code: "FORBIDDEN" })
    }
}

fn endpoint(service: Service) -> Endpoint {
    Endpoint::new(service)
        .error_extensions(|error| {
            let denied = error.source::<Denied>()?;
            Some(Value::Object(vec![("code".into(), denied.code.into())]))
        })
        .reply_extensions(|_context, reply| {
            let Reply::Answered(response) = reply else { return None };
            let spent = i64::try_from(response.spent).ok()?;
            Some(Value::Object(vec![("spent".into(), spent.into())]))
        })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let endpoint = endpoint(b.build()?.serve().query(Query { version: 1 }).build()?);

    let request = HttpRequest {
        method: "POST",
        query: "",
        content_type: Some("application/json"),
        accept: None,
        body: br#"{ "query": "{ report secret }" }"#,
    };
    let answer = pin!(endpoint.answer(request, Request::default()));
    let Poll::Ready((response, _)) = answer.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };
    assert_eq!(
        String::from_utf8(response.body)?,
        concat!(
            r#"{"errors":[{"message":"this is not yours to read","locations":[{"line":1,"column":10}],"path":["secret"],"#,
            r#""extensions":{"code":"FORBIDDEN"}}],"#,
            r#""data":{"report":7,"secret":null},"#,
            r#""extensions":{"spent":5}}"#,
        )
    );
    Ok(())
}
```

**`error_extensions`** takes the engine's `Error`. It is asked about each error that is listed for
an operation that ran, and about the one that a subscription could not be opened for. The error has
the value that the resolver failed with, as `Error::source` gives it: the `E` of the `Result` that
it returned, or what it made a `Failure` of, with `?` or with `into()`. One that failed with a text,
a `String` or a `&'static str`, has that as its message, and no value. Every other error of a
request that was refused is this library's own, and the function is not asked about it.

**`reply_extensions`** takes the `Context` of the request and the `Reply`, so it can say what the
request was charged, or the number of its trace, if the context has one. It is asked once about each
reply: that of one response, of each event of a stream, and of each `next` of a WebSocket. A request
that the service refused has a reply too, as one response or as an event. Two things have none:

- what the endpoint refuses itself, for which there is no reply;
- a refusal over a WebSocket. The payload of an `error` is a list of errors, and has no room for
  anything beside them.

## What it does not do

- The WebSocket itself: its handshake, its frames and its timers. `manifold-server` has them.
- A payload for the message `connection_ack`.
- Multipart requests, and with them file uploads.
- Several requests in one body. A JSON array is refused with 422.
- Documents that clients register, and a lookup of a document that waits: see [Persisted
  documents](#persisted-documents).
- Codes for the errors of this library, but for those of a document that is not known.
- `HEAD` and `OPTIONS`, which are answered with 405. A server that needs them, for CORS as an
  example, answers them itself.
- Any bound on the length of a body or a URL. The server has to set one before it collects the body.
- Protection against cross-site requests beyond taking only `application/json` in a `POST`. A `GET`
  needs no particular header, and runs queries only.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code. Its dependencies are the parser, the
planner and the engine of the same project, and `hifijson`, which reads the JSON of a body.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
