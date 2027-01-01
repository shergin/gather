//! GraphQL over HTTP for Manifold: an HTTP request in, an HTTP response out.
//!
//! An [`Endpoint`] holds a [`Service`](manifold_plan::Service) and does what the GraphQL over
//! HTTP specification asks of a server, short of being one: it reads the parameters of a
//! request from the JSON of a `POST` or the query of a `GET`, settles which media type the
//! response is in, has the service answer, and says with which status.
//!
//! It knows no HTTP server and brings none. Whatever receives requests hands over the method,
//! the query of the URL, two headers and the body ([`HttpRequest`]), and sends back the
//! status, the content type and the body it is given ([`HttpResponse`]). A subscription is
//! answered with a stream of server-sent events ([`EventBody`]), or over a WebSocket, for
//! which a [`Socket`] says what to send for the messages that come.
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `endpoint` | the endpoint: which requests are answered, and with what status |
//! | `params` | the parameters of a request, read from a body of JSON or from the query of a URL |
//! | `media` | media types: what a body is in, and what a response is to be in |
//! | `socket` | one connection of the protocol `graphql-transport-ws`: messages in, messages out |

/// The readme's example, so that it is compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod endpoint;
mod media;
mod params;
mod socket;

pub use endpoint::{Answer, Endpoint, EventBody, HttpRequest, HttpResponse};
pub use socket::{Close, Frame, Hello, Socket};
