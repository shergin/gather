//! An endpoint: an HTTP request in, an HTTP response out.

use std::future::Future;

use gather_engine::Request;
use gather_engine::json::write_json_str;
use gather_plan::{OperationType, Reply, Service, Step};

use crate::media::{self, Media};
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
/// - The status says how far the request got: 200 if it ran and nothing failed, 294 if it
///   ran and some field failed, 400 if the body or the document could not be read, 422 if
///   the request or the document is not right, 405, 406 and 415 for a method, an `Accept`
///   and a `Content-Type` that are not served.
pub struct Endpoint {
    service: Service,
    get: bool,
    partial: u16,
}

impl Endpoint {
    pub fn new(service: Service) -> Endpoint {
        Endpoint { service, get: true, partial: 294 }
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

    /// Answers one HTTP request. `request` says what the engine is told of it: its context,
    /// and what it may use.
    ///
    /// Everything that can be wrong with the request is found before this returns; the
    /// future runs the operation, if there is one to run, and holds on to nothing of `http`.
    pub fn answer<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>) -> impl Future<Output = HttpResponse> + Send + use<'a> {
        let started = self.start(http, request);
        async move {
            match started {
                Ok((media, running)) => self.respond(media, &running.await),
                Err(response) => response,
            }
        }
    }

    /// Reads the request and starts what it asks for, or says why not.
    fn start<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>) -> Result<(Media, impl Future<Output = Reply> + Send + use<'a>), HttpResponse> {
        let allow = if self.get { "GET, POST" } else { "POST" };
        let Some(media) = media::accepted(http.accept) else {
            let body = "this endpoint answers in application/graphql-response+json and in application/json, and the request accepts neither";
            return Err(HttpResponse { status: 406, content_type: media::TEXT, allow: None, body: body.into() });
        };
        let said = |status: u16, message: &str| {
            let mut body = b"{\"errors\":[{\"message\":".to_vec();
            write_json_str(&mut body, message);
            body.extend_from_slice(b"}]}");
            HttpResponse { status, content_type: media.content_type(status), allow: (status == 405).then_some(allow), body }
        };
        let params = match http.method {
            "GET" if self.get => params::from_query(http.query),
            "POST" => match http.content_type {
                Some(content_type) if media::is_json(content_type) => match std::str::from_utf8(http.body) {
                    Ok(text) => params::from_json(text),
                    Err(_) => Err(Unread::Syntax("the body of the request is not UTF-8".to_owned())),
                },
                Some(_) => return Err(said(415, "the body of a request is to be JSON, with the content type application/json")),
                None => return Err(said(415, "the request does not say what its body is: it is to have the content type application/json")),
            },
            _ => return Err(said(405, &format!("a request is to be made with {}", allow.replace(", ", " or ")))),
        };
        let Params { document, operation, variables } = match params {
            Ok(params) => params,
            Err(Unread::Syntax(wrong)) => return Err(said(400, &wrong)),
            Err(Unread::Shape(wrong)) => return Err(said(422, &wrong)),
        };
        let Some(document) = document else { return Err(said(422, "the request has no `query`, which is the document it asks for")) };
        let plan = self.service.prepare(&document, operation.as_deref()).map_err(|refusal| self.respond(media, &Reply::Refused(refusal)))?;
        if http.method == "GET" && plan.operation_type() == OperationType::Mutation {
            return Err(HttpResponse { allow: Some("POST"), ..said(405, "a mutation is to be asked for with POST") });
        }
        Ok((media, self.service.run(plan, variables.as_deref(), request)))
    }

    /// The HTTP response that carries `reply`.
    fn respond(&self, media: Media, reply: &Reply) -> HttpResponse {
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
        HttpResponse { status, content_type: media.content_type(status), allow: None, body: reply.to_json() }
    }
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("get", &self.get).field("partial", &self.partial).finish_non_exhaustive()
    }
}
