//! The gate: who is let in, and what their requests run with.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use http::Response;
use http::request::Parts;
use manifold_engine::{Budget, Context, Observer};
use manifold_http::Close;
use manifold_plan::{Reply, Value};

use crate::body::Body;

/// What a [`Gate`] gives a caller that it lets in: what the caller's requests run with.
///
/// It is the part of the engine's `Request` that differs from one caller to the next. The
/// context is always the gate's to give. The budget and the time are the handler's
/// ([`HandlerBuilder`](crate::HandlerBuilder)) unless the gate says otherwise for this
/// caller.
#[derive(Clone, Default)]
pub struct Admission {
    /// What resolvers read: what every request has, and who this caller is.
    pub context: Context,
    /// What one answer to this caller may use, if that is not what the handler says.
    pub budget: Option<Budget>,
    /// How long a request of this caller may take, if that is not what the handler says.
    pub time: Option<Duration>,
    /// Who is told what this caller's requests do, if anyone is.
    pub observer: Option<Arc<dyn Observer>>,
}

impl Admission {
    /// An admission with `context`, and with the budget and the time of the handler.
    pub fn new(context: Context) -> Self {
        Admission { context, budget: None, time: None, observer: None }
    }

    /// The admission with `budget` for what one answer may use, in the place of the handler's.
    /// One that bounds only some of it begins from a budget that has the rest:
    /// `Budget { points: 1_000, ..BUDGET }` ([`BUDGET`](crate::BUDGET)).
    pub fn budget(mut self, budget: Budget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// The admission with `time` for how long a request may take, from its head to its answer.
    pub fn time(mut self, time: Duration) -> Self {
        self.time = Some(time);
        self
    }

    /// The admission with `observer`, which is told of each piece of work of the caller's
    /// requests: each operation, the effects of its fields, and the calls of its loaders. It
    /// is where a host times them, and makes spans of them for whatever traces it. The gate
    /// has the head of the request, so what the observer makes can be a part of a trace that
    /// the caller began.
    ///
    /// Over a WebSocket it is the observer of the connection: each operation that runs on it is
    /// a piece of work, and so is the answer to each event of a subscription.
    pub fn observer(mut self, observer: Arc<dyn Observer>) -> Self {
        self.observer = Some(observer);
        self
    }
}

impl std::fmt::Debug for Admission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Admission").field("budget", &self.budget).field("time", &self.time).finish_non_exhaustive()
    }
}

/// What stands between a server and whoever calls it: it says who is let in, and what their
/// requests run with. This is what an application writes to be served.
///
/// ```
/// use manifold::{Context, Resource, Value};
/// use manifold_server::http::request::Parts;
/// use manifold_server::http::{Response, StatusCode, header};
/// use manifold_server::{Admission, Body, Close, Gate, plain};
///
/// /// Who sent a request: what a resolver takes as `&Viewer`.
/// struct Viewer(String);
///
/// impl Resource for Viewer {}
///
/// struct App {
///     /// What every request has: the loaders, the stores.
///     context: Context,
/// }
///
/// impl App {
///     /// What the caller that this token names runs with, if it names one.
///     fn admission(&self, token: Option<&str>) -> Option<Admission> {
///         let name = token?.strip_prefix("Bearer ")?;
///         Some(Admission::new(self.context.clone().with(Viewer(name.to_owned()))))
///     }
/// }
///
/// impl Gate for App {
///     async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
///         let token = head.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
///         self.admission(token).ok_or_else(|| {
///             let mut refusal = plain(StatusCode::UNAUTHORIZED, "say who you are");
///             refusal.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Bearer"));
///             refusal
///         })
///     }
///
///     /// A page cannot give a WebSocket headers, so it says who it is when it starts.
///     async fn admit_socket(&self, _head: &Parts, payload: &Value) -> Result<Admission, Close> {
///         let token = payload.get("authorization").and_then(Value::as_str);
///         self.admission(token).ok_or_else(Close::forbidden)
///     }
/// }
/// ```
///
/// A [`Context`] is a gate that lets everyone in, with itself: what a server has that asks
/// nobody who they are.
pub trait Gate: Send + Sync + 'static {
    /// Says whether a request is let in, by its head: its headers, and whatever a layer
    /// before this one left in its extensions. A [`Server`](crate::Server) leaves there who
    /// the connection is from ([`Peer`](crate::Peer)). It is asked before the body is read.
    ///
    /// A request that is not let in is answered with the response that this returns, whole:
    /// a 401 with its `WWW-Authenticate`, a 429 with its `Retry-After`. [`plain`](crate::plain)
    /// makes one of a status and a sentence.
    ///
    /// This has the time of the handler to answer in, and a request that waits longer for it
    /// is answered with 503.
    fn admit(&self, head: &Parts) -> impl Future<Output = Result<Admission, Response<Body>>> + Send;

    /// Says whether a WebSocket is let in, when its client has sent `connection_init`:
    /// `payload` is what that message carries, an object, or null if it carries nothing, and
    /// `head` is the head of the request that opened the connection, with its cookies and its
    /// `Origin`. Every operation of the connection runs with what this gives.
    ///
    /// A page of any site can open a WebSocket to a server, and a browser sends the server's
    /// cookies along. A gate that goes by cookies checks `Origin` here.
    ///
    /// A connection that is not let in is closed with what this returns
    /// ([`Close::forbidden`]). Unless a gate says otherwise, a connection is let in if a
    /// request with its head is, and the payload is not looked at.
    ///
    /// This is part of what the time for `connection_init` bounds
    /// ([`HandlerBuilder::hello`](crate::HandlerBuilder::hello)).
    fn admit_socket(&self, head: &Parts, payload: &Value) -> impl Future<Output = Result<Admission, Close>> + Send {
        let _ = payload;
        async move { self.admit(head).await.map_err(|_| Close::forbidden()) }
    }

    /// Told of each reply, when it is there to be sent: the answer to a request, to each event
    /// of a subscription, to each operation of a WebSocket, and each refusal by the service.
    /// `context` is the one that the gate gave the caller, so whatever it put there can be
    /// read back: who the caller is, and whatever of the request's head a line of a log is to
    /// have. This is where a server logs what an operation came to and bills what it was
    /// charged ([`Response::spent`](manifold_engine::Response::spent)).
    ///
    /// It is told of replies, and a request that has none is not its to hear of: one that the
    /// gate refused, one that is no request of GraphQL, one whose body was too long. Those are
    /// responses of HTTP like any other, and a log of them is a layer around the handler
    /// ([`Server::wrap`](crate::Server::wrap)). Nor is it told of a request whose client went
    /// away before the answer: such a request is dropped where it is, and what it had used by
    /// then is not known to anyone.
    ///
    /// It is called where the reply is sent from, and is not to wait for anything.
    fn replied(&self, context: &Context, reply: &Reply) {
        let _ = (context, reply);
    }
}

/// Everyone is let in, with this context.
impl Gate for Context {
    async fn admit(&self, _head: &Parts) -> Result<Admission, Response<Body>> {
        Ok(Admission::new(self.clone()))
    }
}
