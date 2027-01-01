# manifold-http

GraphQL over HTTP for [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust: an
HTTP request in, an HTTP response out. Subscriptions are answered with server-sent events or over a
WebSocket.

An `Endpoint` holds a `manifold_plan::Service` and answers what an HTTP server hands it: the method,
the query of the URL, two headers and the body. It returns the status, the content type and the body
to send back. It follows the working draft of the
[GraphQL over HTTP specification](https://graphql.github.io/graphql-over-http/draft/).

It is not a server. It opens no sockets, reads no bytes from a connection, routes no URLs and
depends on no crate that does. The server is yours, and so is everything that is about HTTP and not
about GraphQL: authentication, limits, timeouts, compression, CORS.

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

    // In a server this is `endpoint.answer_with_reply(request, Request::default()).await`.
    let answer = pin!(endpoint.answer_with_reply(request, Request::default()));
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
    let Poll::Ready(response) = answer.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };

    assert_eq!(response.status, 200);
    assert_eq!(response.content_type, "application/graphql-response+json; charset=utf-8");
    assert_eq!(String::from_utf8(response.body)?, r#"{"data":{"hello":"Hello, Ada"}}"#);
    Ok(())
}
```

The second argument of `answer` is the engine's `Request`: the context that kernels read, and the
budget and the deadline of this request. The future is `Send` and borrows nothing of the
`HttpRequest`, so the body can go once `answer` has returned.

`answer_with_reply` is the same, and gives the `Reply` that the response was written from beside it:

| Reply | When | What it has |
|---|---|---|
| `Some(Reply::Answered(response))` | the operation ran | `spent`, the points it was charged; `cut`, why it was cut short, if it was; `errors`, with the values they kept |
| `Some(Reply::Refused(refusal))` | the service refused the request | `step`, and the errors found there |
| `None` | the endpoint refused it, for its method, its headers or its parameters | |

## In a server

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
    let answer = endpoint.answer(
        HttpRequest {
            method: request.method().as_str(),
            query: request.uri().query().unwrap_or(""),
            content_type: header(http::header::CONTENT_TYPE),
            accept: header(http::header::ACCEPT),
            body: request.body(),
        },
        Request::new(context),
    );
    let answer = answer.await;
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

Call `Endpoint::serve` where the example above calls `answer`. It gives one response, as `answer`
does, or an `EventBody`: a body to send piece by piece, with an event `next` for each answer and then
an event `complete`. This is the distinct connections mode of the
[GraphQL over SSE](https://github.com/enisdenjo/graphql-sse/blob/master/PROTOCOL.md) protocol. Which
of the two it is goes by what the client's `Accept` header names:

| `Accept` | A subscription | Anything else |
|---|---|---|
| `text/event-stream` alone, or above the others | events | events |
| `text/event-stream`, and a JSON media type or a range like `*/*`, ranked as high or higher | events | one response |
| no `text/event-stream` | refused with 422 | one response |

A document that is refused is not known to ask for a subscription, and is anything else.

- Send each piece at once, and send `Cache-Control: no-cache`. Something between you and the client
  may hold the pieces back: nginx does, unless the response has `X-Accel-Buffering: no`.
- Send `EventBody::KEEP_ALIVE` when there was nothing to send for a while, so that the connection is
  not taken for dead.
- Drop the `EventBody` when the client closes the connection. That is how it ends a subscription.
- A browser's `EventSource` connects again when a response ends, and would ask again for what was
  complete. The page closes it when the event `complete` comes.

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
        let Message::Text(text) = message else { continue };
        match Socket::hello(&text)? {
            Hello::Init(payload) => return authenticate(payload).ok_or_else(Close::forbidden),
            Hello::Ping => _ = websocket.send(Message::text(Socket::PONG)).await,
            Hello::Pong => {}
        }
    }
    Err(Close::init_timeout())
}

async fn connection(endpoint: &Endpoint, mut websocket: WebSocket) {
    let started = tokio::time::timeout(Duration::from_secs(3), start(&mut websocket)).await;
    let close = match started.unwrap_or_else(|_| Err(Close::init_timeout())) {
        Err(close) => close,
        Ok(context) => {
            let mut socket = Socket::new(endpoint, Request::new(&context));
            loop {
                tokio::select! {
                    message = websocket.next() => match message {
                        Some(Ok(Message::Text(text))) => socket.receive(&text),
                        Some(Ok(_)) => {}
                        // The client is gone. What it asked for ends with the `socket`.
                        _ => return,
                    },
                    frame = socket.next() => match frame {
                        Frame::Text(text) => _ = websocket.send(Message::text(text)).await,
                        Frame::Close(close) => break close,
                    },
                }
            }
        }
    };
    let frame = CloseFrame { code: close.code.into(), reason: close.reason.into() };
    _ = websocket.close(Some(frame)).await;
}
```

`authenticate` is yours. It is given the payload of the client's `connection_init`, as JSON, and
returns the context that the connection's operations run with.

- A page of any site can open a WebSocket to your server, and a browser sends your cookies along. A
  server that goes by cookies has to check the `Origin` header of the handshake.
- Bound how long a message may be where you read it. `Socket::operations` says how many operations
  run on a connection, for a server that bounds that.
- To end a connection from the server's side, give the `Request` a `Stop` and call `now`. Every
  operation then ends, a subscription that has started with a `complete`. When `Socket::operations`
  is 0 the connection can be closed.
- `Socket::next_with_reply` gives the `Reply` of a message as well, for a server that logs or bills
  by it. `EventBody` has the same.

## Requests

A `POST` carries a JSON object with `query`, and optionally `operationName`, `variables` and
`extensions`. A `GET` carries the same four in the query of its URL, with the variables as JSON. A
`GET` runs queries only.

- `null` in a body, and an empty value in a URL, are the same as leaving an optional parameter out.
- A parameter given twice is an error. Parameters of other names are passed over.
- The `extensions` of a request have to be an object, and are not handed on.
- A body is UTF-8, and one value in it nests at most 256 levels deep. Variables have a bound of
  their own in `manifold-plan`, 128 levels.

## Statuses

| Status | When |
|---|---|
| 200 | The operation ran and no field failed. For a client that is answered in `application/json`, also if one did. |
| 294 | The operation ran and some field failed, whether or not any data is left. |
| 400 | The body is not JSON, or the document cannot be parsed. |
| 405 | The method is not served, or a mutation was asked for with `GET`. `Allow` says which methods are. |
| 406 | `Accept` takes neither media type. The body is plain text. |
| 415 | The body of a `POST` is not said to be `application/json` in UTF-8. |
| 422 | The request lacks `query` or has a parameter of the wrong type, the document is not valid for the schema, the operation cannot be determined, or a variable is not a value of its type. |

Nothing runs for a request that is answered with a status of 400 or above. The body of every
response but that of a 406 is a GraphQL response.

## Media types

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
- `Endpoint::extensions(f)` gives the errors of fields their `extensions`, in every answer. `f`
  takes the engine's `Error` and returns the object to write, as a `manifold_plan::Value`, or
  `None`. Without it no error has any. The errors of a request that was refused have none either
  way.

```rust
use manifold_http::Endpoint;
use manifold_plan::{Service, Value};

/// What a kernel fails with, by `manifold_engine::Failure::of`.
struct Denied {
    code: &'static str,
}

fn endpoint(service: Service) -> Endpoint {
    Endpoint::new(service).extensions(|error| {
        let denied = error.source::<Denied>()?;
        Some(Value::Object(vec![("code".into(), denied.code.into())]))
    })
}
```

What a document may cost is set on the `Service`, and what a request may use while it runs on the
engine's `Request`.

## What it does not do

- The WebSocket itself: its handshake, its frames and its timeouts.
- A payload for the message `connection_ack`.
- Multipart requests, and with them file uploads.
- Several requests in one body. A JSON array is refused with 422.
- Persisted documents: a request has to bring its document.
- `extensions` of a response as a whole, beside `data` and `errors`.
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
