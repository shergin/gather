//! GraphQL over WebSocket, in the protocol `graphql-transport-ws`: what a server does with
//! the messages of one connection, with no socket in it.
//!
//! A server accepts a WebSocket with the protocol [`Socket::PROTOCOL`], and then hands
//! over the text of each message that the client sends, and sends what it is given to
//! send. Before the connection is acknowledged the server reads the client's messages
//! with [`Socket::hello`], which is where a connection is authenticated; from then on a
//! [`Socket`] takes them, runs the operations that the client asks for, and gives the
//! messages that answer them.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use manifold_engine::Request;
use manifold_engine::json::write_json_str;
use manifold_plan::{Refusal, Reply, Subscription};

use crate::endpoint::Endpoint;
use crate::params::{self, Params};

/// Why a connection is to be closed: the code and the reason of a WebSocket close frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Close {
    pub code: u16,
    pub reason: String,
}

impl Close {
    fn new(code: u16, reason: impl Into<String>) -> Close {
        Close { code, reason: reason.into() }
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
/// it gives ([`next`](Socket::next)), each as it comes, whichever comes first:
///
/// ```ignore
/// loop {
///     tokio::select! {
///         message = websocket.recv() => match message {
///             Some(text) => socket.receive(&text),
///             None => break,
///         },
///         frame = socket.next() => match frame {
///             Frame::Text(text) => websocket.send(text).await,
///             Frame::Close(close) => return websocket.close(close.code, close.reason).await,
///         },
///     }
/// }
/// ```
///
/// Waiting for [`next`](Socket::next) may be given up at any time, to take a message say:
/// what was being waited for is kept, and the next call waits for it again. Dropping the
/// socket ends every operation on it.
pub struct Socket<'a> {
    endpoint: &'a Endpoint,
    request: Request<'a>,
    operations: Vec<Operation<'a>>,
    /// Which operation is asked first, so that none waits behind one that always has
    /// something.
    turn: usize,
    outbox: VecDeque<String>,
    closed: Option<Close>,
}

impl<'a> Socket<'a> {
    /// The name of the protocol, for the `Sec-WebSocket-Protocol` header of the handshake.
    pub const PROTOCOL: &'static str = "graphql-transport-ws";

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
    /// `request` is what every operation of the connection is run with: its context, and
    /// what each answer may use.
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

    fn close(&mut self, code: u16, reason: impl Into<String>) {
        // Nothing runs on a connection that is closed.
        self.operations.clear();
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
                    Some(Err(params::Unread::Syntax(wrong) | params::Unread::Shape(wrong))) => return self.close(4400, format!("in the `payload` of a `subscribe`, {wrong}")),
                    None => return self.close(4400, "a `subscribe` has no `payload`"),
                };
                let Params { document, operation, variables } = asked;
                let subscribing = self.endpoint.service().subscribe(&document.unwrap_or_default(), operation.as_deref(), variables.as_deref(), self.request);
                let waiting: Waiting<'a> = Box::pin(async move {
                    match subscribing.await {
                        Ok(subscription) => step(subscription).await,
                        Err(refusal) => Step::Refused(refusal),
                    }
                });
                self.operations.push(Operation { id: id.into_owned(), waiting });
            }
            "complete" => match message.id {
                // An id that no operation runs under is one that ended already.
                Some(id) => self.operations.retain(|operation| operation.id != *id),
                None => self.close(4400, "a `complete` has no `id`, which is a string"),
            },
            other => self.close(4400, format!("`{}` is not a message that a client sends", brief(other))),
        }
    }

    /// What is to be sent next: waits until there is something. After it says that the
    /// connection is to be closed, it says nothing else.
    pub async fn next(&mut self) -> Frame {
        std::future::poll_fn(|cx| self.poll_next(cx)).await
    }

    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Frame> {
        if let Some(close) = &self.closed {
            return Poll::Ready(Frame::Close(close.clone()));
        }
        if let Some(text) = self.outbox.pop_front() {
            return Poll::Ready(Frame::Text(text));
        }
        let running = self.operations.len();
        for offset in 0..running {
            let at = (self.turn + offset) % running;
            let Poll::Ready(step) = self.operations[at].waiting.as_mut().poll(cx) else { continue };
            let mut text = b"{\"id\":".to_vec();
            write_json_str(&mut text, &self.operations[at].id);
            match step {
                Step::Next(subscription, reply) => {
                    text.extend_from_slice(b",\"type\":\"next\",\"payload\":");
                    text.extend_from_slice(&self.endpoint.written(&reply));
                    self.operations[at].waiting = Box::pin(step_of(subscription));
                    self.turn = at + 1;
                }
                Step::Refused(refusal) => {
                    text.extend_from_slice(b",\"type\":\"error\",\"payload\":");
                    text.extend_from_slice(&refusal.errors_json());
                    self.operations.remove(at);
                    self.turn = at;
                }
                Step::Ended => {
                    text.extend_from_slice(b",\"type\":\"complete\"");
                    self.operations.remove(at);
                    self.turn = at;
                }
            }
            text.push(b'}');
            // What is written is JSON, which is UTF-8.
            return Poll::Ready(Frame::Text(String::from_utf8(text).unwrap_or_default()));
        }
        Poll::Pending
    }
}

/// Asks a subscription for its next answer.
async fn step(mut subscription: Subscription<'_>) -> Step<'_> {
    match subscription.next().await {
        Some(reply) => Step::Next(subscription, reply),
        None => Step::Ended,
    }
}

fn step_of<'a>(subscription: Subscription<'a>) -> impl Future<Output = Step<'a>> + Send + 'a {
    step(subscription)
}

/// The start of `text`, if it is long: for a reason that quotes what a client sent.
fn brief(text: &str) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(40) {
        Some((end, _)) => format!("{}...", &text[..end]).into(),
        None => text.into(),
    }
}

impl std::fmt::Debug for Socket<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket").field("operations", &self.operations.len()).field("closed", &self.closed).finish_non_exhaustive()
    }
}
