//! An endpoint: an HTTP request in, an HTTP response out.

use std::borrow::Cow;
use std::future::Future;
use std::sync::Arc;

use manifold_engine::json::write_json_str;
use manifold_engine::{Context, Error, Request, Stop};
use manifold_plan::{OperationPlan, OperationType, Refusal, Reply, Service, Step, Subscription, Value};

use crate::media::{self, Media, Stream};
use crate::params::{self, Params, Unread};

/// An HTTP request, as much of it as GraphQL over HTTP looks at. Whatever server received
/// the request fills this in from what it has.
#[derive(Clone, Copy, Debug)]
pub struct HttpRequest<'a> {
    /// The method, as it was sent: `GET`, `POST`.
    pub method: &'a str,
    /// The query of the URL, without its `?`, as it was sent: not decoded. Empty if the
    /// URL has none.
    pub query: &'a str,
    /// What the `Content-Type` header says, if the request has one.
    pub content_type: Option<&'a str>,
    /// What the `Accept` header says, if the request has one. If it has several, their
    /// values with commas between.
    pub accept: Option<&'a str>,
    /// The body, whole. How long one may be is for the server to bound, before it is here.
    pub body: &'a [u8],
}

/// An HTTP response: what the server is to send back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    /// For the `Content-Type` header.
    pub content_type: &'static str,
    /// For the `Allow` header, which a response with status 405 has to have: the methods
    /// that are answered.
    pub allow: Option<&'static str>,
    pub body: Vec<u8>,
}

/// A GraphQL service over HTTP, as the GraphQL over HTTP specification has it: what is
/// read of a request, which requests are answered, and with what status and media type.
///
/// It is not a server. A server receives a request, hands the endpoint the parts of it
/// that matter here ([`HttpRequest`]), and sends back what the endpoint returns
/// ([`HttpResponse`]).
///
/// - A `POST` carries its parameters in a body of JSON, a `GET` in the query of its URL. A
///   `GET` is answered for queries only.
/// - The response is in `application/graphql-response+json`, or in `application/json` for a
///   client whose `Accept` header ranks that higher. A client that takes `application/json`
///   and not the other is answered in it where the request went well, and in the other
///   where it did not, as the specification has it for clients from before its media type.
/// - A request brings its document, as the parameter `query`, or names one that the endpoint
///   is told of ([`documents`](Endpoint::documents)).
/// - The status says how far the request got: 200 if it ran and nothing failed, 294 if it
///   ran and some field failed, 400 if the body or the document could not be read, 422 if
///   the request or the document is not right, 405, 406 and 415 for a method, an `Accept`
///   and a `Content-Type` that are not served.
pub struct Endpoint {
    service: Service,
    get: bool,
    partial: u16,
    error_extensions: Option<Box<ErrorExtensions>>,
    reply_extensions: Option<Box<ReplyExtensions>>,
    documents: Option<Box<Documents>>,
    ad_hoc: bool,
}

/// The function that finds a document by its id.
type Documents = dyn Fn(&str) -> Option<Arc<str>> + Send + Sync;

/// The function that says what an error has as its `extensions`.
type ErrorExtensions = dyn Fn(&Error) -> Option<Value> + Send + Sync;

/// The function that says what a response has as its `extensions`.
type ReplyExtensions = dyn Fn(&Context, &Reply) -> Option<Value> + Send + Sync;

/// What is wrong with a request before the service is asked: the status that says so in
/// one response, and the words.
pub(crate) struct Wrong {
    status: u16,
    message: Cow<'static, str>,
    /// What a program tells this refusal from others by, where it is one that a client can do
    /// something about: the `code` in the error's `extensions`.
    code: Option<&'static str>,
    /// With status 405, the methods that are answered.
    allow: Option<&'static str>,
}

impl Wrong {
    pub(crate) fn new(status: u16, message: impl Into<Cow<'static, str>>) -> Wrong {
        Wrong { status, message: message.into(), code: None, allow: None }
    }

    fn code(self, code: &'static str) -> Wrong {
        Wrong { code: Some(code), ..self }
    }

    /// It as the JSON array that a response has as its `errors`.
    pub(crate) fn errors_json(&self) -> Vec<u8> {
        let mut json = b"[{\"message\":".to_vec();
        write_json_str(&mut json, &self.message);
        if let Some(code) = self.code {
            json.extend_from_slice(b",\"extensions\":{\"code\":");
            write_json_str(&mut json, code);
            json.push(b'}');
        }
        json.extend_from_slice(b"}]");
        json
    }

    /// It as the JSON of a response.
    fn to_json(&self) -> Vec<u8> {
        [b"{\"errors\":", &*self.errors_json(), b"}"].concat()
    }
}

/// What a request asks for, with the plan of its operation.
struct Asked<'h> {
    params: Params<'h>,
    plan: Arc<OperationPlan>,
}

/// Why a request has no plan.
pub(crate) enum Unplanned {
    /// The service was not asked.
    Wrong(Wrong),
    /// The service refused its document.
    Refused(Refusal),
}

/// What an endpoint answers a request with ([`Endpoint::serve`]).
pub enum Answer<'a> {
    /// One response, whole, and the reply that it was written from, as [`Endpoint::answer`]
    /// gives them.
    Whole(HttpResponse, Option<Reply>),
    /// A response whose body is a stream of server-sent events: its status is 200, its
    /// `Content-Type` is [`EventBody::CONTENT_TYPE`], and its body is what
    /// [`EventBody::next`] gives, piece by piece, for as long as there are pieces.
    Events(EventBody<'a>),
}

/// The body of a response that is a stream of server-sent events: the answers to one
/// request, each as an event `next`, and after the last an event `complete`.
///
/// A server writes each piece as it comes, and ends the response when there are no more.
/// Dropping the body ends what it is the answers of: a subscription stops, and its source
/// is dropped. That is how a client ends a subscription, by closing the connection, which
/// the server sees and drops the body for. A server that is to end one itself stops the
/// request ([`Stop`]), and the body ends with `complete`. One that is to leave has the body
/// wind down ([`wind_down`](EventBody::wind_down)).
pub struct EventBody<'a> {
    state: Events<'a>,
    /// What the answers are written by, and the context of the request.
    endpoint: &'a Endpoint,
    context: &'a Context,
    /// If the answers are those of a subscription: what ends it between two events.
    end: Option<Arc<Stop>>,
}

/// A subscription that is asked for its next answer, and handed back with it.
type Waiting<'a> = std::pin::Pin<Box<dyn Future<Output = (Subscription<'a>, Option<Reply>)> + Send + 'a>>;

enum Events<'a> {
    /// What is to be sent is there already: the answer to a request that was refused.
    Said(Vec<u8>, Option<Reply>),
    /// Everything was answered, and it is still to be said that it was.
    Answered,
    /// A subscription that is waiting for its next answer. The future owns it, so that a
    /// caller who stops waiting loses nothing: the next call waits for the same answer.
    Live(Waiting<'a>),
    Done,
}

impl<'a> EventBody<'a> {
    /// What the `Content-Type` of the response is.
    pub const CONTENT_TYPE: &'static str = media::EVENTS;

    /// A line that says nothing, which a server may send between events to keep a
    /// connection from being taken for dead: a comment of the event stream's format.
    pub const KEEP_ALIVE: &'static [u8] = b":\n\n";

    /// The event `complete`. Its data is empty, and there: a client that is a browser's
    /// `EventSource` is not told of an event without any.
    const COMPLETE: &'static [u8] = b"event: complete\ndata: \n\n";

    fn said(endpoint: &'a Endpoint, context: &'a Context, wrong: &Wrong) -> Self {
        EventBody { state: Events::Said(Self::event(&wrong.to_json()), None), endpoint, context, end: None }
    }

    fn refused(endpoint: &'a Endpoint, context: &'a Context, refusal: Refusal) -> Self {
        let reply = Reply::Refused(refusal);
        EventBody { state: Events::Said(Self::event(&endpoint.written(context, &reply)), Some(reply)), endpoint, context, end: None }
    }

    fn live(endpoint: &'a Endpoint, context: &'a Context, subscription: Subscription<'a>) -> Self {
        let end = subscription.is_stream().then(|| subscription.end());
        EventBody { state: Events::Live(Self::waiting(subscription)), endpoint, context, end }
    }

    fn waiting(mut subscription: Subscription<'a>) -> Waiting<'a> {
        Box::pin(async move {
            let reply = subscription.next().await;
            (subscription, reply)
        })
    }

    /// The event `next` with `json` as its data. A line break in the data starts another
    /// line of data, as the format has it: there is none in what is written here, but a
    /// kernel may hand over JSON that has them between its values.
    fn event(json: &[u8]) -> Vec<u8> {
        let mut bytes = b"event: next\n".to_vec();
        let mut rest = json;
        loop {
            let end = rest.iter().position(|byte| matches!(byte, b'\n' | b'\r')).unwrap_or(rest.len());
            bytes.extend_from_slice(b"data: ");
            bytes.extend_from_slice(&rest[..end]);
            bytes.push(b'\n');
            // A carriage return and the line feed after it are one line break.
            rest = match &rest[end..] {
                [b'\r', b'\n', rest @ ..] | [_, rest @ ..] => rest,
                [] => break,
            };
        }
        bytes.push(b'\n');
        bytes
    }

    /// Whether the events are the answers of a subscription, which go on for as long as its
    /// source has events, and not the one answer of a query or a mutation, or of a request
    /// that was refused. A server that holds its requests to a deadline holds to it what has
    /// one answer: a subscription that has started is stopped when the server or the client is
    /// done with it, and not by a clock.
    pub fn is_stream(&self) -> bool {
        self.end.is_some()
    }

    /// Has the body wind down, for a server that is to leave and is to cut nobody's answer
    /// short. What has one answer is not touched, and goes on to it. The body of a subscription
    /// ends: an event that is being answered has its whole answer, and then, or at once if an
    /// event is waited for, there are no more pieces, and no `complete` among them. That would
    /// say that the subscription is over. It is not, it is only this server that leaves, and a
    /// client whose stream ends without it asks for the subscription again.
    pub fn wind_down(&self) {
        if let Some(end) = &self.end {
            end.now();
        }
    }

    /// The next piece of the body, and `None` when the body has ended: the bytes of one
    /// event, `next` with an answer or `complete`, and the reply that the event was written
    /// from, if it was written from one. The reply is what a server logs and bills by, for
    /// each answer.
    ///
    /// It waits for as long as a subscription's source has no event. A caller that stops
    /// waiting, to send a [`KEEP_ALIVE`](Self::KEEP_ALIVE) say, loses nothing: the next call
    /// waits for the same answer.
    pub async fn next(&mut self) -> Option<(Vec<u8>, Option<Reply>)> {
        let ready = match &mut self.state {
            Events::Said(..) => {
                let Events::Said(bytes, reply) = std::mem::replace(&mut self.state, Events::Answered) else { unreachable!("it was just seen") };
                return Some((bytes, reply));
            }
            Events::Answered => {
                self.state = Events::Done;
                return Some((Self::COMPLETE.to_vec(), None));
            }
            Events::Done => return None,
            // The future stays where it is kept while it is waited for.
            Events::Live(waiting) => waiting.as_mut().await,
        };
        self.answered(ready)
    }

    /// What is sent for what a subscription came to: its answer, or that it has ended.
    fn answered(&mut self, (subscription, reply): (Subscription<'a>, Option<Reply>)) -> Option<(Vec<u8>, Option<Reply>)> {
        match reply {
            Some(reply) => {
                let json = self.endpoint.written(self.context, &reply);
                self.state = Events::Live(Self::waiting(subscription));
                Some((Self::event(&json), Some(reply)))
            }
            None => {
                self.state = Events::Done;
                let leaving = self.end.as_ref().is_some_and(|end| end.is_set());
                (!leaving).then(|| (Self::COMPLETE.to_vec(), None))
            }
        }
    }
}

impl std::fmt::Debug for EventBody<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match &self.state {
            Events::Said(..) => "said",
            Events::Answered => "answered",
            Events::Live(_) => "live",
            Events::Done => "done",
        };
        f.debug_struct("EventBody").field("state", &state).finish_non_exhaustive()
    }
}

impl Endpoint {
    pub fn new(service: Service) -> Endpoint {
        Endpoint { service, get: true, partial: 294, error_extensions: None, reply_extensions: None, documents: None, ad_hoc: true }
    }

    pub fn service(&self) -> &Service {
        &self.service
    }

    /// Says whether a `GET` is answered. It is unless this says not; a `POST` always is.
    pub fn get(mut self, answered: bool) -> Self {
        self.get = answered;
        self
    }

    /// The status of a response that has data and errors both: an operation that ran, with
    /// a field that failed. The specification recommends 294, which is what it is unless
    /// this says otherwise, and which nothing but that specification knows: something
    /// between the client and here may treat it as it treats no other status. 200 is the
    /// other choice.
    ///
    /// A client that is answered in `application/json` gets 200 either way. Read to the
    /// letter, the specification would have 294 there too; it recommends that status only
    /// beside its own media type, which says what the status means.
    ///
    /// # Panics
    ///
    /// If `status` is not one of success, 200 to 299: an operation that ran has to be
    /// answered with one.
    #[track_caller]
    pub fn partial_status(mut self, status: u16) -> Self {
        assert!((200..300).contains(&status), "a response with data has a status of success, and {status} is none");
        self.partial = status;
        self
    }

    /// Says what an error that a resolver failed with has as its `extensions` in the response:
    /// an object of the schema's language, or nothing ([`Reply::to_json_with`]). It is asked
    /// about each error that is listed for an operation that ran, and about the one that a
    /// subscription could not be opened for. An error has the value that the resolver failed
    /// with ([`Error::source`](manifold_engine::Error::source)), for this to read a code or
    /// whatever else a client is to be told from. Without this, no such error has extensions.
    pub fn error_extensions(mut self, extensions: impl Fn(&Error) -> Option<Value> + Send + Sync + 'static) -> Self {
        self.error_extensions = Some(Box::new(extensions));
        self
    }

    /// Says what a response has as its `extensions`, beside its `errors` and its `data`: an
    /// object of the schema's language, or nothing. It is given the context of the request and
    /// the reply that the response is written from: what the request was charged, say, or the
    /// name that its trace goes by. Without this, no response has extensions.
    ///
    /// It is asked about each reply, that to each event of a subscription and that to a request
    /// that the service refused too. A response that is not written from a reply has none, and
    /// nor has a refusal over a WebSocket, whose message has room for errors and nothing else.
    pub fn reply_extensions(mut self, extensions: impl Fn(&Context, &Reply) -> Option<Value> + Send + Sync + 'static) -> Self {
        self.reply_extensions = Some(Box::new(extensions));
        self
    }

    /// Gives the endpoint what finds a document by its id, for requests that name their
    /// document and do not bring it, over HTTP or over a WebSocket: persisted documents. A
    /// client that is built with its documents registered sends a short name for a long text,
    /// and a server that is told of them can answer no others ([`ad_hoc`](Endpoint::ad_hoc)).
    ///
    /// A request names its document in one of two forms, and the function is asked for the
    /// same id for both:
    ///
    /// - With the parameter `documentId`, in the body or in the query of the URL. The id is
    ///   what the client says, as it says it: one that starts with `sha256:` has the SHA-256
    ///   hash of the document after it, in lowercase hexadecimal digits, and one with no colon
    ///   is whatever the client and the server have agreed on.
    /// - With `{ "persistedQuery": { "version": 1, "sha256Hash": ".." } }` as its
    ///   `extensions`, which is how Apollo's clients do it. The id is that hash with `sha256:`
    ///   before it.
    ///
    /// The document that is found is prepared as one that the request had brought: it is
    /// checked against the schema, and its plan is kept. The function is asked for each
    /// request, and does not wait: documents that are kept elsewhere are loaded before. A
    /// request that brings a document is answered for that one, whatever it names beside it.
    ///
    /// A request whose id is not found is refused, with the code `PERSISTED_QUERY_NOT_FOUND` in
    /// the `extensions` of its error, and with `PERSISTED_QUERY_NOT_SUPPORTED` if the endpoint
    /// was given no function: a client that has the document can send it then. The status is
    /// 422 for a `documentId`. For the other form it is 200, in `application/json`, with the
    /// messages that its clients look for. A client that offers a document together with its
    /// hash has it run, and not kept.
    ///
    /// ```
    /// use std::collections::HashMap;
    /// use std::sync::Arc;
    ///
    /// # fn told(endpoint: manifold_http::Endpoint) -> manifold_http::Endpoint {
    /// let documents: HashMap<String, Arc<str>> = HashMap::from([("version-1".into(), "{ version }".into())]);
    /// endpoint.documents(move |id| documents.get(id).cloned()).ad_hoc(false)
    /// # }
    /// ```
    pub fn documents(mut self, find: impl Fn(&str) -> Option<Arc<str>> + Send + Sync + 'static) -> Self {
        self.documents = Some(Box::new(find));
        self
    }

    /// Says whether a request may bring its own document. It may unless this says not: then
    /// the documents that are run are those that [`documents`](Endpoint::documents) finds, and
    /// a request that brings one is refused, with status 422, whatever it names beside it.
    pub fn ad_hoc(mut self, answered: bool) -> Self {
        self.ad_hoc = answered;
        self
    }

    /// Answers one HTTP request with one response, for a server that sends no streams: one
    /// that does calls [`serve`](Endpoint::serve). `request` says what the engine is told of
    /// it: its context, and what it may use.
    ///
    /// Beside the response is the reply that it was written from: what a server logs and bills
    /// by. A request that ran has its response there ([`Reply::Answered`]): what it was
    /// charged, whether it was cut short, and its errors with what they kept. One that the
    /// service refused has the refusal. One that never got that far has none: for its method,
    /// its headers or its body, or because it asks for a subscription, which one response
    /// cannot answer.
    ///
    /// Everything that can be wrong with the request is found before this returns; the
    /// future runs the operation, if there is one to run, and holds on to nothing of `http`.
    pub fn answer<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>) -> impl Future<Output = (HttpResponse, Option<Reply>)> + Send + use<'a> {
        let asked = media::accepted(http.accept).map(|media| (media, self.asked(&http)));
        self.whole(asked, request)
    }

    /// Answers with one response what was asked for, in the media type that it is to be in, or
    /// says that the client takes none.
    fn whole<'a>(&'a self, asked: Option<(Media, Result<Asked<'_>, Unplanned>)>, request: Request<'a>) -> impl Future<Output = (HttpResponse, Option<Reply>)> + Send + use<'a> {
        let context = request.context;
        let started = match asked {
            // Said here, in the words of whoever sends requests: the service would say it in
            // those of whoever calls it.
            Some((media, Ok(Asked { plan, .. }))) if plan.operation_type() == OperationType::Subscription => {
                let message = "a subscription is answered with a stream of events, which one response has no room for: ask for it with `Accept: text/event-stream`, or over a WebSocket";
                Err((self.said(media, &Wrong::new(422, message)), None))
            }
            Some((media, Ok(Asked { params, plan }))) => Ok((media, self.service.run(plan, params.variables.as_deref(), request))),
            Some((media, Err(Unplanned::Refused(refusal)))) => {
                let reply = Reply::Refused(refusal);
                Err((self.respond(media, context, &reply), Some(reply)))
            }
            Some((media, Err(Unplanned::Wrong(wrong)))) => Err((self.said(media, &wrong), None)),
            None => {
                let body = "this endpoint answers in application/graphql-response+json and in application/json, and the request accepts neither";
                Err((HttpResponse { status: 406, content_type: media::TEXT, allow: None, body: body.into() }, None))
            }
        };
        async move {
            match started {
                Ok((media, running)) => {
                    let reply = running.await;
                    (self.respond(media, context, &reply), Some(reply))
                }
                Err(answered) => answered,
            }
        }
    }

    /// The methods that are answered, for an `Allow` header.
    fn allow(&self) -> &'static str {
        if self.get { "GET, POST" } else { "POST" }
    }

    /// Reads what a request asks for from where HTTP carries it, or says why that cannot be
    /// read.
    fn read<'h>(&self, http: &HttpRequest<'h>) -> Result<Params<'h>, Wrong> {
        let params = match http.method {
            "GET" if self.get => params::from_query(http.query),
            "POST" => match http.content_type {
                Some(content_type) if media::is_json(content_type) => match std::str::from_utf8(http.body) {
                    Ok(text) => params::from_json(text),
                    Err(_) => Err(Unread::Syntax("is not UTF-8".to_owned())),
                },
                Some(_) => return Err(Wrong::new(415, "the body of a request is to be JSON, with the content type application/json")),
                None => return Err(Wrong::new(415, "the request does not say what its body is: it is to have the content type application/json")),
            },
            _ => {
                let message = format!("a request is to be made with {}", self.allow().replace(", ", " or "));
                return Err(Wrong { allow: Some(self.allow()), ..Wrong::new(405, message) });
            }
        };
        params.map_err(|unread| match unread {
            Unread::Syntax(wrong) => Wrong::new(400, format!("the body of the request {wrong}")),
            Unread::Shape(message) => Wrong::new(422, message),
        })
    }

    /// Finds the plan of the operation that a request asks for: of the document that it
    /// brings, or of the one that it names.
    pub(crate) fn plan(&self, params: &Params<'_>) -> Result<Arc<OperationPlan>, Unplanned> {
        let named;
        let document = match &params.document {
            Some(document) if self.ad_hoc => &**document,
            Some(_) => return Err(Unplanned::Wrong(Wrong::new(422, "this endpoint answers the documents that it knows by an id, and the request brings one of its own"))),
            None => {
                named = self.named(params).map_err(Unplanned::Wrong)?;
                &*named
            }
        };
        self.service.prepare(document, params.operation.as_deref()).map_err(Unplanned::Refused)
    }

    /// Finds the document that a request names.
    fn named(&self, params: &Params<'_>) -> Result<Arc<str>, Wrong> {
        const NOT_FOUND: &str = "PERSISTED_QUERY_NOT_FOUND";
        const NOT_SUPPORTED: &str = "PERSISTED_QUERY_NOT_SUPPORTED";
        if let Some(id) = &params.id {
            let Some(find) = &self.documents else {
                return Err(Wrong::new(422, "this endpoint knows no documents by an id, and the request has a `documentId` and no `query`").code(NOT_SUPPORTED));
            };
            return find(id).ok_or_else(|| Wrong::new(422, "this endpoint knows no document by the `documentId` of the request").code(NOT_FOUND));
        }
        if let Some(hash) = params.hash() {
            // The status and the words are those of the protocol that this form is from: its
            // clients send the document after the one, and no more hashes after the other.
            let Some(find) = &self.documents else { return Err(Wrong::new(200, "PersistedQueryNotSupported").code(NOT_SUPPORTED)) };
            return find(&format!("sha256:{hash}")).ok_or_else(|| Wrong::new(200, "PersistedQueryNotFound").code(NOT_FOUND));
        }
        Err(Wrong::new(422, format!("the request has no {}", self.wants())))
    }

    /// What a request says which document it asks for with, as far as this endpoint takes it.
    pub(crate) fn wants(&self) -> &'static str {
        if self.ad_hoc { "`query`, which is the document it asks for" } else { "`documentId`, which names the document it asks for" }
    }

    /// Reads what a request asks for and finds the plan of its operation, or says why there
    /// is none to run.
    fn asked<'h>(&self, http: &HttpRequest<'h>) -> Result<Asked<'h>, Unplanned> {
        let params = self.read(http).map_err(Unplanned::Wrong)?;
        let plan = self.plan(&params)?;
        if http.method == "GET" && plan.operation_type() == OperationType::Mutation {
            return Err(Unplanned::Wrong(Wrong { allow: Some("POST"), ..Wrong::new(405, "a mutation is to be asked for with POST") }));
        }
        Ok(Asked { params, plan })
    }

    /// The response that says what is wrong with a request, in `media`. One with a status of
    /// success is in `application/json`: in the specification's media type there is none
    /// without data.
    fn said(&self, media: Media, wrong: &Wrong) -> HttpResponse {
        let media = if wrong.status == 200 { Media::Json } else { media };
        HttpResponse { status: wrong.status, content_type: media.content_type(wrong.status), allow: wrong.allow, body: wrong.to_json() }
    }

    /// Answers one HTTP request with one response, or with a stream of server-sent events:
    /// how a subscription is asked for over HTTP, in the way that the GraphQL over SSE
    /// protocol calls distinct connections, with one request and one stream.
    ///
    /// Which of the two it is goes by the `Accept` header. A client that names
    /// `text/event-stream` and takes no media type of a whole response, or ranks those lower,
    /// is answered with a stream whatever it asks for. One that takes either is answered with
    /// a stream when it asks for a subscription, which no one response has room for, and as
    /// [`answer`](Endpoint::answer) answers it otherwise: also where the document is refused,
    /// which is then not known to ask for one. A client that does not name
    /// `text/event-stream` is answered as `answer` does it, which refuses a subscription.
    ///
    /// The stream has an event `next` for each answer, with the answer as its data, and
    /// then an event `complete`: one answer for a query or a mutation, and one for each
    /// event of its source for a subscription, for as long as the source has events and the
    /// client listens. A request that is refused, for its document, its variables or what
    /// its subscription could not be opened for, is answered in the stream too, with its
    /// errors as the one answer: a client that reads events is told so there, and not by a
    /// status that it takes for a broken connection.
    ///
    /// What is wrong with the request as a request of HTTP is one response as ever: its
    /// method, the content type of its body, a mutation asked for with `GET`.
    ///
    /// ```
    /// use manifold::{EventStream, Object, Request, Schema, resolvers};
    /// use manifold_http::{Answer, Endpoint, EventBody, HttpRequest};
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
    /// let http = HttpRequest {
    ///     method: "POST",
    ///     query: "",
    ///     content_type: Some("application/json"),
    ///     accept: Some("text/event-stream"),
    ///     body: br#"{ "query": "subscription { ticks(to: 2) }" }"#,
    /// };
    /// // In a server: status 200, the content type, and each piece written as it comes.
    /// let Answer::Events(mut body) = pollster(endpoint.serve(http, Request::default())) else { unreachable!() };
    /// assert_eq!(EventBody::CONTENT_TYPE, "text/event-stream");
    /// let mut sent = Vec::new();
    /// while let Some((piece, _)) = pollster(body.next()) {
    ///     sent.extend(piece);
    /// }
    /// assert_eq!(
    ///     String::from_utf8(sent)?,
    ///     concat!(
    ///         "event: next\ndata: {\"data\":{\"ticks\":1}}\n\n",
    ///         "event: next\ndata: {\"data\":{\"ticks\":2}}\n\n",
    ///         "event: complete\ndata: \n\n",
    ///     )
    /// );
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
    pub fn serve<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>) -> impl Future<Output = Answer<'a>> + Send + use<'a> {
        enum Started<'a, W, S> {
            Whole(W),
            Events(S),
            Said(Answer<'a>),
        }
        let context = request.context;
        let asked = self.asked(&http);
        let streams = match media::stream(http.accept) {
            Stream::Untaken => false,
            Stream::Either => matches!(&asked, Ok(asked) if asked.plan.operation_type() == OperationType::Subscription),
            Stream::Preferred => true,
        };
        let started = match asked {
            asked if !streams => Started::Whole(self.whole(media::accepted(http.accept).map(|media| (media, asked)), request)),
            Ok(Asked { params, plan }) => Started::Events(self.service.subscribe_to(plan, params.variables.as_deref(), request)),
            Err(Unplanned::Refused(refusal)) => Started::Said(Answer::Events(EventBody::refused(self, context, refusal))),
            Err(Unplanned::Wrong(wrong)) => Started::Said(match wrong.status {
                // In the specification's media type, if the client takes no such response.
                405 | 415 => Answer::Whole(self.said(media::accepted(http.accept).unwrap_or(Media::Response), &wrong), None),
                _ => Answer::Events(EventBody::said(self, context, &wrong)),
            }),
        };
        async move {
            match started {
                Started::Whole(answering) => {
                    let (response, reply) = answering.await;
                    Answer::Whole(response, reply)
                }
                Started::Said(answer) => answer,
                Started::Events(subscribing) => Answer::Events(match subscribing.await {
                    Ok(subscription) => EventBody::live(self, context, subscription),
                    Err(refusal) => EventBody::refused(self, context, refusal),
                }),
            }
        }
    }

    /// What this endpoint gives an error as its extensions.
    pub(crate) fn of_error(&self, error: &Error) -> Option<Value> {
        self.error_extensions.as_ref().and_then(|extensions| extensions(error))
    }

    /// A reply as JSON, with what this endpoint gives it and its errors as their extensions.
    pub(crate) fn written(&self, context: &Context, reply: &Reply) -> Vec<u8> {
        let extensions = self.reply_extensions.as_ref().and_then(|extensions| extensions(context, reply));
        reply.to_json_with(&|error| self.of_error(error), extensions.as_ref())
    }

    /// The HTTP response that carries `reply`.
    fn respond(&self, media: Media, context: &Context, reply: &Reply) -> HttpResponse {
        let status = match reply {
            // What could not be read is one thing, and what was read and is not right
            // another.
            Reply::Refused(refusal) if refusal.step == Step::Syntax => 400,
            Reply::Refused(_) => 422,
            Reply::Answered(response) if response.errors.is_empty() && response.unlisted == 0 => 200,
            // The status for an operation of which a part failed means something only
            // beside the media type that defines it.
            Reply::Answered(_) if media == Media::Response => self.partial,
            Reply::Answered(_) => 200,
        };
        HttpResponse { status, content_type: media.content_type(status), allow: None, body: self.written(context, reply) }
    }
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("get", &self.get).field("partial", &self.partial).finish_non_exhaustive()
    }
}
