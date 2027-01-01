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
//! How long a message may be is the server's to bound, where it reads one. How many
//! operations a connection may run, and how long each may take, the socket is told
//! ([`Socket::limit`], [`Socket::time`]). It keeps no timer: the server sleeps until
//! [`Socket::deadline`], and then says that the time has come ([`Socket::expire`]).

use std::borrow::Cow;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};

use manifold_engine::json::write_json_str;
use manifold_engine::{Request, Stop};
use manifold_plan::{OperationPlan, OperationType, Refusal, Reply, Service, Value, json};

use crate::endpoint::{Endpoint, Unplanned, Wrong};
use crate::params::{self, Unread};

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

    /// What a server closes a connection with that sends `connection_init` a second time: one
    /// that was acknowledged, which [`Socket::receive`] sees to, or one that still waits to be.
    pub fn init_twice() -> Close {
        Close::new(4429, "Too many initialisation requests")
    }

    /// What a server closes a connection with that sent a binary message: every message of
    /// the protocol is text.
    pub fn binary() -> Close {
        Close::new(4400, "a message of this protocol is text, and a binary one was sent")
    }
}

/// What a client says before its connection is acknowledged ([`Socket::hello`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hello {
    /// `connection_init`, with its payload: an object, or null if the message has none.
    /// It is what a server decides by whether it takes the connection: a member is found by
    /// its name ([`Value::get`]), as a token that a page cannot send in a header is. A
    /// connection that the server takes becomes a [`Socket`]; one that it does not is closed
    /// ([`Close::forbidden`]).
    Init(Value),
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

/// What an operation and the socket that runs it share.
#[derive(Default)]
struct Shared {
    /// Stops this operation, and no other.
    stop: Stop,
    /// An answer that the operation has left for the socket to send.
    left: Mutex<Option<Reply>>,
    /// For a subscription that has opened: what ends it between two events. From then on
    /// its time does not bound it.
    end: OnceLock<Arc<Stop>>,
}

impl Shared {
    fn is_open(&self) -> bool {
        self.end.get().is_some()
    }

    fn take(&self) -> Option<Reply> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Leaves an answer for the socket, and waits until it was taken. No waker is kept for
    /// that: the socket looks for an answer each time it has polled the operation, and polls
    /// every operation again the next time it is asked what to send.
    async fn leave(&self, reply: Reply) {
        *self.left.lock().unwrap_or_else(PoisonError::into_inner) = Some(reply);
        poll_fn(|_| if self.left.lock().unwrap_or_else(PoisonError::into_inner).is_some() { Poll::Pending } else { Poll::Ready(()) }).await;
    }
}

/// An operation for as long as it goes on. It leaves its answers with what it shares with
/// the socket, and comes to the refusal that ended it, if it was refused.
type Running<'a> = Pin<Box<dyn Future<Output = Option<Refusal>> + Send + 'a>>;

/// A message that is to be sent for the connection, and not by an operation that runs.
struct Said {
    /// The operation that it ends, if it is an `error`.
    id: Option<String>,
    text: String,
}

/// An operation that the client asked for and that has not ended.
struct Operation<'a> {
    id: String,
    running: Running<'a>,
    shared: Arc<Shared>,
    /// Whether it is a subscription: what goes on until something ends it, and has no one
    /// answer to go on to.
    stream: bool,
    /// When its time is over, if it has a time and was not stopped for it yet.
    deadline: Option<Instant>,
}

/// Runs one operation to its end: starts it, and leaves each of its answers for the socket.
///
/// The stop is the operation's own. This future keeps it and borrows it for as long as it
/// runs, which is why an operation is one future and not one for each answer: a
/// subscription that was handed out of here could not take its stop along.
async fn run(service: &Service, prepared: Result<Arc<OperationPlan>, Refusal>, variables: Option<String>, request: Request<'_>, shared: Arc<Shared>) -> Option<Refusal> {
    let plan = match prepared {
        Ok(plan) => plan,
        Err(refusal) => return Some(refusal),
    };
    let mut subscription = match service.subscribe_to(plan, variables.as_deref(), request.stop(&shared.stop)).await {
        Ok(subscription) => subscription,
        Err(refusal) => return Some(refusal),
    };
    if subscription.is_stream() {
        shared.end.get_or_init(|| subscription.end());
    }
    while let Some(reply) = subscription.next().await {
        shared.leave(reply).await;
    }
    None
}

/// One connection that was acknowledged: the operations that run on it, and what is to be
/// sent for them.
///
/// A server feeds it the client's messages ([`receive`](Socket::receive)) and sends what
/// it gives ([`next`](Socket::next)), each as it comes, whichever comes first. Waiting for
/// `next` may be given up at any time, to take a message say: what was being waited for is
/// kept, and the next call waits for it again. Dropping the socket ends every operation on
/// it. A server that is to leave has the connection wind down
/// ([`wind_down`](Socket::wind_down)): its subscriptions are let go, and what has one answer
/// goes on to it. One that is to end everything at once stops the request ([`Stop`]): every operation
/// then ends with the messages that it has still to send, an answer that is cut short among
/// them.
///
/// Each operation is a request of its own to the engine, with the context and the budget of
/// the connection's and a stop of its own. So one of them can be stopped for the time it
/// took ([`time`](Socket::time)), and the others go on.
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
/// assert!(payload.is_null());
/// let mut socket = Socket::new(&endpoint, Request::default());
/// assert_eq!(pollster(socket.next()).0, Frame::Text(r#"{"type":"connection_ack"}"#.into()));
///
/// // In a server: this for each message that comes, and a frame sent for each `next`. Beside
/// // the frame is the reply that it was written from, for a log.
/// socket.receive(r#"{ "id": "1", "type": "subscribe", "payload": { "query": "subscription { ticks(to: 2) }" } }"#);
/// let (frame, reply) = pollster(socket.next());
/// assert_eq!(frame, Frame::Text(r#"{"id":"1","type":"next","payload":{"data":{"ticks":1}}}"#.into()));
/// assert!(reply.is_some());
/// assert_eq!(pollster(socket.next()).0, Frame::Text(r#"{"id":"1","type":"next","payload":{"data":{"ticks":2}}}"#.into()));
/// assert_eq!(pollster(socket.next()).0, Frame::Text(r#"{"id":"1","type":"complete"}"#.into()));
///
/// socket.receive("what is this?");
/// let (Frame::Close(close), _) = pollster(socket.next()) else { unreachable!() };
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
    outbox: VecDeque<Said>,
    /// Whether what was sent last came from the outbox: then the operations are asked
    /// first.
    spoke: bool,
    closed: Option<Close>,
    /// How long an operation may take, if that is bounded.
    time: Option<Duration>,
    /// How many operations may run at once.
    most: usize,
    /// Whether the connection winds down: a subscription is not started any more.
    leaving: bool,
    /// The operation that is being asked what it has, until what it says is written. It is one
    /// only meanwhile, so if there is one before that, a panic came out of it.
    asked: Option<usize>,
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
    pub fn hello(text: &str) -> Result<Hello, Close> {
        let message = params::message(text).map_err(|wrong| Close::new(4400, wrong))?;
        match &*message.ty {
            "connection_init" => match message.payload.map(json::parse) {
                Some(Ok(payload)) => Ok(Hello::Init(payload)),
                Some(Err(wrong)) => Err(Close::new(4400, format!("in the `payload` of `connection_init`, {wrong}"))),
                None => Ok(Hello::Init(Value::Null)),
            },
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
        let outbox = VecDeque::from([Said { id: None, text: r#"{"type":"connection_ack"}"#.to_owned() }]);
        Socket { endpoint, request, operations: Vec::new(), turn: 0, outbox, spoke: false, closed: None, time: None, most: usize::MAX, leaving: false, asked: None }
    }

    /// Says how long an operation may take: a query or a mutation to its answer, and a
    /// subscription to open. One that takes longer is stopped, as a request is that its
    /// server stops: it answers with what it has, and a subscription that has not opened is
    /// refused. A subscription that has opened is not bounded by this, nor is the answer to
    /// any of its events. Unless this is said, nothing is.
    ///
    /// The socket has no timer. It notes when an operation starts, and says when the first
    /// of them is over ([`deadline`](Socket::deadline)): the server waits until then, and
    /// calls [`expire`](Socket::expire).
    pub fn time(mut self, time: Duration) -> Self {
        self.time = Some(time);
        self
    }

    /// Says how many operations the connection may run at once. A `subscribe` that would be
    /// one more is answered with an `error`, and the others go on. Unless this is said, as
    /// many as the client asks for.
    pub fn limit(mut self, operations: usize) -> Self {
        self.most = operations;
        self
    }

    /// How many operations are running on the connection.
    pub fn operations(&self) -> usize {
        // One that a panic came out of has ended, and is there until the next call.
        self.operations.len() - usize::from(self.asked.is_some())
    }

    /// When the time of an operation is over, for the one whose time is over first: what a
    /// server sleeps until, before it calls [`expire`](Socket::expire). `None` if no
    /// operation is bounded by a time now. It changes as operations start and end, so a
    /// server asks again each time it has fed the socket or sent something for it.
    pub fn deadline(&self) -> Option<Instant> {
        let running = self.operations.iter().enumerate().filter(|(at, operation)| self.asked != Some(*at) && !operation.shared.is_open());
        running.filter_map(|(_, operation)| operation.deadline).min()
    }

    /// Stops the operations whose time was over by `now`. What comes of that is sent as
    /// anything is ([`next`](Socket::next)).
    ///
    /// An operation is stopped whether or not what it waited for has come in the meantime:
    /// the socket learns of that only when it is asked what to send. A server that has
    /// something to send and a deadline that is over at once sends first.
    pub fn expire(&mut self, now: Instant) {
        for operation in &mut self.operations {
            if operation.deadline.is_some_and(|deadline| deadline <= now) {
                operation.deadline = None;
                // A subscription that opened in the time it had goes on.
                if !operation.shared.is_open() {
                    operation.shared.stop.now();
                }
            }
        }
    }

    /// Has the connection wind down, for a server that is to leave and is to cut nobody's
    /// answer short. An operation with one answer is not touched, and one that is asked for
    /// from now on is run: each goes on to its answer, in the time that it has
    /// ([`time`](Socket::time)). When no operation is left the connection is closed with 1001,
    /// which [`next`](Socket::next) says.
    ///
    /// A subscription is let go, and its client is told nothing of it: neither `complete` nor
    /// `error`, both of which say that it is over. It is not, it is only this server that leaves,
    /// and a client whose connection closes under a subscription asks for it again where it
    /// connects next. If the answer to one of its events is being made just then, that answer is
    /// sent whole first. A subscription that is asked for from now on is not started, and is
    /// told nothing either.
    pub fn wind_down(&mut self) {
        self.bury();
        self.leaving = true;
        let mut unopened = Vec::new();
        for operation in self.operations.iter().filter(|operation| operation.stream) {
            match operation.shared.end.get() {
                Some(end) => end.now(),
                None => unopened.push(operation.id.clone()),
            }
        }
        unopened.iter().for_each(|id| self.end(id));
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

    /// Ends the operation that a panic came out of, if one did, and keeps the `error` that says
    /// so. A subscription of a connection that winds down is let go without one, as any is.
    fn bury(&mut self) {
        if let Some(at) = self.asked.take() {
            let Operation { id, stream, .. } = self.operations.remove(at);
            self.turn -= usize::from(at < self.turn);
            if stream && self.leaving {
                return;
            }
            self.turn_away(&id, &Wrong::new(500, "the server failed to answer this operation").errors_json());
        }
    }

    /// What is wrong with an operation that would be one too many.
    fn full(&self) -> Wrong {
        Wrong::new(
            422,
            match self.most {
                0 => "this connection runs no operations".to_owned(),
                most => format!("this connection runs as many operations at once as it may, which is {most}: it takes another when one of them has ended"),
            },
        )
    }

    /// Keeps the `error` that turns away the operation of this id, which was not started.
    fn turn_away(&mut self, id: &str, errors: &[u8]) {
        let mut text = b"{\"id\":".to_vec();
        write_json_str(&mut text, id);
        text.extend_from_slice(b",\"type\":\"error\",\"payload\":");
        text.extend_from_slice(errors);
        text.push(b'}');
        // An id is a string that was read, and the rest is written here.
        let text = String::from_utf8(text).expect("a message is UTF-8");
        self.outbox.push_back(Said { id: Some(id.to_owned()), text });
    }

    /// Takes the text of one message that the client sent.
    ///
    /// - `subscribe` starts an operation, of any kind: a subscription, which is answered
    ///   with a `next` for each event and a `complete` when its source ends, or a query or
    ///   a mutation, with one `next` and a `complete`. Its payload brings its document or
    ///   names it, as a request over HTTP does ([`Endpoint::documents`]). An operation that is
    ///   refused is answered with an `error`, which has its errors, and nothing after it. An id
    ///   that an operation of the connection still runs under closes the connection.
    /// - `complete` ends the operation of that id, if there is one: nothing more is sent
    ///   for it.
    /// - `ping` is answered with `pong`.
    ///
    /// A message that is not one of the protocol's, or is not what its type has to be,
    /// closes the connection.
    ///
    /// A message adds at most one to what is to be sent at once: a `pong`, the refusal of an
    /// operation too many or of a document that is not known. What is to be sent is kept until
    /// it is taken, and is not bounded. So a server takes what [`next`](Socket::next) has
    /// between the messages that it feeds: one that only reads, for as long as there is
    /// something to read, lets a client that never stops sending fill its memory.
    pub fn receive(&mut self, text: &str) {
        if self.closed.is_some() {
            return;
        }
        self.bury();
        let message = match params::message(text) {
            Ok(message) => message,
            Err(wrong) => return self.close(4400, wrong),
        };
        match &*message.ty {
            "connection_init" => {
                let Close { code, reason } = Close::init_twice();
                self.close(code, reason);
            }
            "ping" => self.outbox.push_back(Said { id: None, text: Self::PONG.to_owned() }),
            "pong" => {}
            "subscribe" => {
                let Some(id) = message.id else { return self.close(4400, "a `subscribe` has no `id`, which is a string") };
                if self.operations.iter().any(|operation| operation.id == *id) {
                    return self.close(4409, format!("Subscriber for {} already exists", brief(&id)));
                }
                let asked = match message.payload.map(params::from_json) {
                    Some(Ok(params)) if params.asks() => params,
                    Some(Ok(_)) => return self.close(4400, format!("the `payload` of a `subscribe` has no {}", self.endpoint.wants())),
                    Some(Err(Unread::Syntax(wrong))) => return self.close(4400, format!("the `payload` {wrong}")),
                    Some(Err(Unread::Shape(wrong))) => return self.close(4400, format!("in the `payload` of a `subscribe`, {wrong}")),
                    None => return self.close(4400, "a `subscribe` has no `payload`"),
                };
                let full = self.operations.len() >= self.most;
                // (A connection that winds down tells a subscription nothing, full or not, and
                // whether it is one is seen further down.)
                if full && !self.leaving {
                    return self.turn_away(&id, &self.full().errors_json());
                }
                // The document is read and planned here, and what is wrong with it is said
                // when the operation is first asked what it has. One that is not known is no
                // operation.
                let prepared = match self.endpoint.plan(&asked) {
                    Ok(plan) => Ok(plan),
                    Err(Unplanned::Refused(refusal)) => Err(refusal),
                    Err(Unplanned::Wrong(wrong)) => return self.turn_away(&id, &wrong.errors_json()),
                };
                let stream = prepared.as_ref().is_ok_and(|plan| plan.operation_type() == OperationType::Subscription);
                if stream && self.leaving {
                    // Its client asks for it again where it connects next.
                    return;
                }
                if full {
                    return self.turn_away(&id, &self.full().errors_json());
                }
                let shared = Arc::new(Shared::default());
                let running = Box::pin(run(self.endpoint.service(), prepared, asked.variables.map(Cow::into_owned), self.request, shared.clone()));
                let deadline = self.time.and_then(|time| Instant::now().checked_add(time));
                self.start(Operation { id: id.into_owned(), running, shared, stream, deadline });
            }
            "complete" => match message.id {
                // An id that no operation runs under is one that ended already. If that is still
                // to be said, nobody is waiting to hear it.
                Some(id) => {
                    self.end(&id);
                    self.outbox.retain(|said| said.id.as_deref() != Some(&*id));
                }
                None => self.close(4400, "a `complete` has no `id`, which is a string"),
            },
            other => self.close(4400, format!("`{}` is not a message that a client sends", brief(other))),
        }
    }

    /// What is to be sent next: waits until there is something. After it says that the
    /// connection is to be closed, it says nothing else.
    ///
    /// Beside the frame is the reply that its message was written from, if it was written from
    /// one: what a server logs and bills by. A `next` has the reply that it carries, and an
    /// `error` the refusal of the service. The `error` that turns an operation away because
    /// the connection runs as many as it may ([`limit`](Socket::limit)), or because its
    /// document is not one that the endpoint answers, has none: the service was not asked.
    ///
    /// If a resolver panics, the panic comes out of this, and ends the operation that it was
    /// resolving for, and no other. A server that contains panics calls this again: it then
    /// gives the `error` that says so to the client, and the other operations go on.
    pub async fn next(&mut self) -> (Frame, Option<Reply>) {
        std::future::poll_fn(|cx| self.poll_next(cx)).await
    }

    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<(Frame, Option<Reply>)> {
        if let Some(close) = &self.closed {
            return Poll::Ready((Frame::Close(close.clone()), None));
        }
        self.bury();
        // What is said for the connection, a `pong` say, and what its operations have to say
        // take turns. A client that keeps the first coming, a `ping` after every `pong`, would
        // otherwise keep every operation from being asked: none would answer, and none would
        // be stopped when its time is over.
        if !std::mem::take(&mut self.spoke) {
            if let Some(said) = self.outbox.pop_front() {
                self.spoke = true;
                return Poll::Ready((Frame::Text(said.text), None));
            }
        }
        // What stops the connection stops each of its operations, which have stops of their
        // own.
        if self.request.stop.is_some_and(|stop| stop.listen(cx.waker())) {
            for operation in self.operations.iter().filter(|operation| !operation.shared.stop.is_set()) {
                operation.shared.stop.now();
            }
        }
        'asking: loop {
            let running = self.operations.len();
            for offset in 0..running {
                let at = (self.turn + offset) % running;
                self.asked = Some(at);
                let operation = &mut self.operations[at];
                let ended = operation.running.as_mut().poll(cx);
                // An operation that has left an answer waits for it to be taken, and has not
                // ended.
                let left = operation.shared.take();
                if left.is_none() && ended.is_pending() {
                    self.asked = None;
                    continue;
                }
                // One that ends because the connection winds down is let go without a word. The
                // others are asked again, with one less among them.
                if left.is_none() && operation.shared.end.get().is_some_and(|end| end.is_set()) {
                    self.asked = None;
                    self.operations.remove(at);
                    self.turn = at;
                    continue 'asking;
                }
                let mut text = b"{\"id\":".to_vec();
                write_json_str(&mut text, &operation.id);
                let reply = match (left, ended) {
                    (Some(reply), _) => {
                        text.extend_from_slice(b",\"type\":\"next\",\"payload\":");
                        text.extend_from_slice(&self.endpoint.written(self.request.context, &reply));
                        // It has answered, or has opened: its time bounds nothing more.
                        operation.deadline = None;
                        self.turn = at + 1;
                        Some(reply)
                    }
                    (None, Poll::Ready(Some(refusal))) => {
                        text.extend_from_slice(b",\"type\":\"error\",\"payload\":");
                        text.extend_from_slice(&refusal.errors_json_with(&|error| self.endpoint.of_error(error)));
                        self.operations.remove(at);
                        self.turn = at;
                        Some(Reply::Refused(refusal))
                    }
                    (None, _) => {
                        text.extend_from_slice(b",\"type\":\"complete\"");
                        self.operations.remove(at);
                        self.turn = at;
                        None
                    }
                };
                // Until here the application's functions for extensions may have been called, and
                // one that panics ends this operation too.
                self.asked = None;
                text.push(b'}');
                // An engine writes strings and what kernels hand over as strings.
                let text = String::from_utf8(text).expect("a reply is UTF-8");
                return Poll::Ready((Frame::Text(text), reply));
            }
            break;
        }
        // No operation has anything, so the turn is the connection's again.
        if let Some(said) = self.outbox.pop_front() {
            self.spoke = true;
            return Poll::Ready((Frame::Text(said.text), None));
        }
        // Everything was said, and nothing is to come.
        if self.leaving && self.operations.is_empty() {
            self.close(1001, "Going away");
            return Poll::Ready((Frame::Close(self.closed.clone().expect("it was just closed")), None));
        }
        Poll::Pending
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
