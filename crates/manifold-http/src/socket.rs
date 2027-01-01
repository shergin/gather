//! GraphQL over WebSocket, in the protocol `graphql-transport-ws`: what a server does with
//! the messages of one connection, with no socket in it.
//!
//! A server accepts a WebSocket with the protocol [`Socket::PROTOCOL`], and then hands
//! over the text of each message that the client sends, and sends what it is given to
//! send. Before the connection is acknowledged the server reads the client's messages
//! with [`Socket::hello`], which is where a connection is authenticated; from then on a
//! [`Socket`] takes them, runs the operations that the client asks for, and gives the
//! messages that answer them.
//!
//! How long a message may be, and how many operations one connection may run
//! ([`Socket::operations`]), is the server's to bound.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use manifold_engine::Request;
use manifold_engine::json::write_json_str;
use manifold_plan::{Refusal, Reply, Subscription};

use crate::endpoint::Endpoint;
use crate::params::{self, Params, Unread};

/// Why a connection is to be closed: the code and the reason of a WebSocket close frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Close {
    pub code: u16,
    /// In words, and short enough for a close frame, which has room for 123 bytes.
    pub reason: String,
}

impl Close {
    fn new(code: u16, reason: impl Into<String>) -> Close {
        let mut reason = reason.into();
        reason.truncate(cut(&reason, 123));
        Close { code, reason }
    }

    /// What a server closes a connection with that it does not accept: one whose
    /// `connection_init` it does not take, for what the payload has or lacks.
    pub fn forbidden() -> Close {
        Close::new(4403, "Forbidden")
    }

    /// What a server closes a connection with whose `connection_init` did not come in the
    /// time the server gives it.
    pub fn init_timeout() -> Close {
        Close::new(4408, "Connection initialisation timeout")
    }
}

/// What a client says before its connection is acknowledged ([`Socket::hello`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hello<'t> {
    /// `connection_init`, with its payload as the JSON it was given in, if it has one that
    /// is not null: what a server decides by whether it takes the connection. One that it
    /// takes becomes a [`Socket`]; one that it does not is closed ([`Close::forbidden`]).
    Init(Option<&'t str>),
    /// A `ping`: the server sends [`Socket::PONG`], and goes on waiting.
    Ping,
    /// A `pong`: nothing is to be done, and the server goes on waiting.
    Pong,
}

/// What a server is to do next for a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// Send this text as one message.
    Text(String),
    /// Close the connection, with this code and reason. Nothing follows it.
    Close(Close),
}

/// What an operation came to when it was last asked.
enum Step<'a> {
    /// An answer, and the subscription to ask again.
    Next(Subscription<'a>, Reply),
    /// The operation was refused before it ran.
    Refused(Refusal),
    Ended,
}

type Waiting<'a> = Pin<Box<dyn Future<Output = Step<'a>> + Send + 'a>>;

/// An operation that the client asked for and that has not ended: its id, and the future
/// of its next step, which owns what it is a step of.
struct Operation<'a> {
    id: String,
    waiting: Waiting<'a>,
}

/// One connection that was acknowledged: the operations that run on it, and what is to be
/// sent for them.
///
/// A server feeds it the client's messages ([`receive`](Socket::receive)) and sends what
/// it gives ([`next`](Socket::next)), each as it comes, whichever comes first. Waiting for
/// `next` may be given up at any time, to take a message say: what was being waited for is
/// kept, and the next call waits for it again. Dropping the socket ends every operation on
/// it. A server that is to end them itself, and go on to close the connection, stops the
/// request ([`Stop`](manifold_engine::Stop)): every operation then ends with the messages
/// that it has still to send, which for a subscription that has started is a `complete`.
///
/// ```
/// use manifold::{EventStream, Object, Request, Schema, resolvers};
/// use manifold_http::{Endpoint, Frame, Hello, Socket};
///
/// #[derive(Object)]
/// struct Query { version: i32 }
///
/// #[derive(Object)]
/// struct Subscription;
///
/// #[resolvers]
/// impl Subscription {
///     fn ticks(&self, to: i32) -> EventStream<i32> {
///         EventStream::of(1..=to)
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// b.register::<Subscription>();
/// let endpoint = Endpoint::new(b.build()?.serve().query(Query { version: 1 }).subscription(Subscription).build()?);
///
/// // The client speaks first, and the server decides by the payload whether it goes on.
/// let Ok(Hello::Init(payload)) = Socket::hello(r#"{ "type": "connection_init" }"#) else { unreachable!() };
/// assert_eq!(payload, None);
/// let mut socket = Socket::new(&endpoint, Request::default());
/// assert_eq!(pollster(socket.next()), Frame::Text(r#"{"type":"connection_ack"}"#.into()));
///
/// // In a server: this for each message that comes, and a message sent for each `next`.
/// socket.receive(r#"{ "id": "1", "type": "subscribe", "payload": { "query": "subscription { ticks(to: 2) }" } }"#);
/// assert_eq!(pollster(socket.next()), Frame::Text(r#"{"id":"1","type":"next","payload":{"data":{"ticks":1}}}"#.into()));
/// assert_eq!(pollster(socket.next()), Frame::Text(r#"{"id":"1","type":"next","payload":{"data":{"ticks":2}}}"#.into()));
/// assert_eq!(pollster(socket.next()), Frame::Text(r#"{"id":"1","type":"complete"}"#.into()));
///
/// socket.receive("what is this?");
/// let Frame::Close(close) = pollster(socket.next()) else { unreachable!() };
/// assert_eq!(close.code, 4400);
/// # Ok(())
/// # }
/// #
/// # fn pollster<F: std::future::Future>(future: F) -> F::Output {
/// #     let mut future = std::pin::pin!(future);
/// #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
/// #     loop {
/// #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
/// #             return value;
/// #         }
/// #     }
/// # }
/// ```
pub struct Socket<'a> {
    endpoint: &'a Endpoint,
    request: Request<'a>,
    operations: Vec<Operation<'a>>,
    /// Where the next round of asking begins: behind the operation that had something last,
    /// so that none waits behind one that always has something. It is at most the number of
    /// operations.
    turn: usize,
    outbox: VecDeque<String>,
    closed: Option<Close>,
}

impl<'a> Socket<'a> {
    /// The name of the protocol, for the `Sec-WebSocket-Protocol` header of the handshake.
    pub const PROTOCOL: &'static str = "graphql-transport-ws";

    /// The message `ping`, which a server may send at any time, to see whether the client is
    /// still there or to keep the connection from being taken for dead. It is answered with a
    /// `pong`, which [`receive`](Socket::receive) takes and makes nothing of.
    pub const PING: &'static str = r#"{"type":"ping"}"#;

    /// The message `pong`, which answers a `ping`.
    pub const PONG: &'static str = r#"{"type":"pong"}"#;

    /// Reads a message that a client sends before its connection is acknowledged. The first
    /// thing a client says is `connection_init`; anything else but a `ping` or a `pong`
    /// closes the connection, with what this returns as the error.
    ///
    /// How long a server waits for `connection_init` is the server's to say, and it closes
    /// a connection that says nothing in that time with [`Close::init_timeout`].
    pub fn hello(text: &str) -> Result<Hello<'_>, Close> {
        let message = params::message(text).map_err(|wrong| Close::new(4400, wrong))?;
        match &*message.ty {
            "connection_init" => Ok(Hello::Init(message.payload)),
            "ping" => Ok(Hello::Ping),
            "pong" => Ok(Hello::Pong),
            "subscribe" => Err(Close::new(4401, "Unauthorized")),
            other => Err(Close::new(4400, format!("`{}` is not a message to start a connection with", brief(other)))),
        }
    }

    /// A connection whose `connection_init` the server took. The first message it has to
    /// send acknowledges it: `connection_ack`.
    ///
    /// `request` is what every operation of the connection is run with: its context, which
    /// is where a server puts who the client is; its budget, which each answer has whole; and
    /// its stop, which ends them all.
    pub fn new(endpoint: &'a Endpoint, request: Request<'a>) -> Self {
        let outbox = VecDeque::from([r#"{"type":"connection_ack"}"#.to_owned()]);
        Socket { endpoint, request, operations: Vec::new(), turn: 0, outbox, closed: None }
    }

    /// How many operations are running on the connection.
    pub fn operations(&self) -> usize {
        self.operations.len()
    }

    /// Whether the connection is to be closed: [`next`](Socket::next) says with what.
    pub fn is_closed(&self) -> bool {
        self.closed.is_some()
    }

    /// Adds an operation as the last of the round, behind those that wait for their turn.
    fn start(&mut self, operation: Operation<'a>) {
        self.operations.insert(self.turn, operation);
        self.turn += 1;
    }

    /// Drops the operation of this id, if there is one, and leaves the others their turns.
    fn end(&mut self, id: &str) {
        if let Some(at) = self.operations.iter().position(|operation| operation.id == id) {
            self.operations.remove(at);
            self.turn -= usize::from(at < self.turn);
        }
    }

    fn close(&mut self, code: u16, reason: impl Into<String>) {
        // Nothing runs on a connection that is closed.
        self.operations.clear();
        self.turn = 0;
        self.outbox.clear();
        self.closed = Some(Close::new(code, reason));
    }

    /// Takes the text of one message that the client sent.
    ///
    /// - `subscribe` starts an operation, of any kind: a subscription, which is answered
    ///   with a `next` for each event and a `complete` when its source ends, or a query or
    ///   a mutation, with one `next` and a `complete`. An operation that is refused is
    ///   answered with an `error`, which has its errors, and nothing after it. An id that
    ///   an operation of the connection still runs under closes the connection.
    /// - `complete` ends the operation of that id, if there is one: nothing more is sent
    ///   for it.
    /// - `ping` is answered with `pong`.
    ///
    /// A message that is not one of the protocol's, or is not what its type has to be,
    /// closes the connection.
    pub fn receive(&mut self, text: &str) {
        if self.closed.is_some() {
            return;
        }
        let message = match params::message(text) {
            Ok(message) => message,
            Err(wrong) => return self.close(4400, wrong),
        };
        match &*message.ty {
            "connection_init" => self.close(4429, "Too many initialisation requests"),
            "ping" => self.outbox.push_back(Self::PONG.to_owned()),
            "pong" => {}
            "subscribe" => {
                let Some(id) = message.id else { return self.close(4400, "a `subscribe` has no `id`, which is a string") };
                if self.operations.iter().any(|operation| operation.id == *id) {
                    return self.close(4409, format!("Subscriber for {} already exists", brief(&id)));
                }
                let asked = match message.payload.map(params::from_json) {
                    Some(Ok(params)) if params.document.is_some() => params,
                    Some(Ok(_)) => return self.close(4400, "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
                    Some(Err(Unread::Syntax(wrong))) => return self.close(4400, format!("the `payload` {wrong}")),
                    Some(Err(Unread::Shape(wrong))) => return self.close(4400, format!("in the `payload` of a `subscribe`, {wrong}")),
                    None => return self.close(4400, "a `subscribe` has no `payload`"),
                };
                let Params { document, operation, variables } = asked;
                let subscribing = self.endpoint.service().subscribe(&document.unwrap_or_default(), operation.as_deref(), variables.as_deref(), self.request);
                let waiting: Waiting<'a> = Box::pin(async move {
                    match subscribing.await {
                        Ok(subscription) => ask(subscription).await,
                        Err(refusal) => Step::Refused(refusal),
                    }
                });
                self.start(Operation { id: id.into_owned(), waiting });
            }
            "complete" => match message.id {
                // An id that no operation runs under is one that ended already.
                Some(id) => self.end(&id),
                None => self.close(4400, "a `complete` has no `id`, which is a string"),
            },
            other => self.close(4400, format!("`{}` is not a message that a client sends", brief(other))),
        }
    }

    /// What is to be sent next: waits until there is something. After it says that the
    /// connection is to be closed, it says nothing else.
    pub async fn next(&mut self) -> Frame {
        self.next_with_reply().await.0
    }

    /// [`next`](Self::next), with the reply that the message was written from, if it was
    /// written from one, for a `next` and for an `error`: what a server logs and bills by.
    pub async fn next_with_reply(&mut self) -> (Frame, Option<Reply>) {
        std::future::poll_fn(|cx| self.poll_next(cx)).await
    }

    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<(Frame, Option<Reply>)> {
        if let Some(close) = &self.closed {
            return Poll::Ready((Frame::Close(close.clone()), None));
        }
        if let Some(text) = self.outbox.pop_front() {
            return Poll::Ready((Frame::Text(text), None));
        }
        let running = self.operations.len();
        for offset in 0..running {
            let at = (self.turn + offset) % running;
            let Poll::Ready(step) = self.operations[at].waiting.as_mut().poll(cx) else { continue };
            let mut text = b"{\"id\":".to_vec();
            write_json_str(&mut text, &self.operations[at].id);
            let reply = match step {
                Step::Next(subscription, reply) => {
                    text.extend_from_slice(b",\"type\":\"next\",\"payload\":");
                    text.extend_from_slice(&self.endpoint.written(&reply));
                    self.operations[at].waiting = Box::pin(ask(subscription));
                    self.turn = at + 1;
                    Some(reply)
                }
                Step::Refused(refusal) => {
                    text.extend_from_slice(b",\"type\":\"error\",\"payload\":");
                    text.extend_from_slice(&refusal.errors_json());
                    self.operations.remove(at);
                    self.turn = at;
                    Some(Reply::Refused(refusal))
                }
                Step::Ended => {
                    text.extend_from_slice(b",\"type\":\"complete\"");
                    self.operations.remove(at);
                    self.turn = at;
                    None
                }
            };
            text.push(b'}');
            // An engine writes strings and what kernels hand over as strings.
            let text = String::from_utf8(text).expect("a reply is UTF-8");
            return Poll::Ready((Frame::Text(text), reply));
        }
        Poll::Pending
    }
}

/// Asks a subscription for its next answer.
async fn ask(mut subscription: Subscription<'_>) -> Step<'_> {
    match subscription.next().await {
        Some(reply) => Step::Next(subscription, reply),
        None => Step::Ended,
    }
}

/// How many bytes of `text` are at most `most` and end no character in its middle.
fn cut(text: &str, most: usize) -> usize {
    (0..=most.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0)
}

/// The start of `text`, if it is long: for a reason that quotes what a client sent, and has
/// room for what it says of it.
fn brief(text: &str) -> Cow<'_, str> {
    match cut(text, 64) {
        end if end < text.len() => format!("{}...", &text[..end]).into(),
        _ => text.into(),
    }
}

impl std::fmt::Debug for Socket<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket").field("operations", &self.operations.len()).field("closed", &self.closed).finish_non_exhaustive()
    }
}
