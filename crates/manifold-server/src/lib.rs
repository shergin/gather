//! A GraphQL server for Manifold, on tokio and hyper.
//!
//! The crates below this one leave time and I/O to whatever uses them: the engine has no
//! timer and runs on any executor, and `manifold-http` answers a request of HTTP without
//! opening a socket. This crate is where the sockets, the clock and the tasks are. It takes an
//! [`Endpoint`] of `manifold-http` and serves it: it accepts connections, reads requests,
//! asks who sends them, holds each to its time, writes streams of events, speaks the frames of
//! a WebSocket, contains a panic, and winds down when it is told to.
//!
//! It decides nothing of GraphQL. Which requests are answered, with what status, in what
//! media type, and what a message of a WebSocket means, is all the endpoint's.
//!
//! ```no_run
//! use manifold_server::{Endpoint, Handler, Server};
//!
//! # async fn serve(endpoint: Endpoint) -> std::io::Result<()> {
//! // What answers a request: mounted in a server that is there, or made to listen.
//! let handler = Handler::builder(endpoint).build();
//!
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
//! let shutdown = async { tokio::signal::ctrl_c().await.expect("the process can be told to end") };
//! Server::new(handler).serve(listener, shutdown).await;
//! # Ok(())
//! # }
//! ```
//!
//! What an application writes is a [`Gate`]: who is let in, and what their requests run with
//! ([`Admission`]): the context that resolvers read, and the budget and the time if they are
//! not the same for everyone.
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `handler` | an endpoint as an HTTP service: one request, from its head to its answer |
//! | `gate` | who is let in, and what their requests run with |
//! | `body` | the body of a response: whole, or a stream that its request goes on making |
//! | `socket` | a WebSocket: the handshake, and the frames of one connection |
//! | `hold` | what a future is held to: a time, and no panic out of it |
//! | `server` | a listener around a handler, and how it winds down |

/// The readme's examples, so that they are compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod body;
mod gate;
mod handler;
mod hold;
mod server;
mod socket;

pub use body::{Body, Panic};
pub use gate::{Admission, Gate};
pub use handler::{BUDGET, Handler, HandlerBuilder, plain};
/// The types that a request and a response are handed over in, and that a [`Gate`] reads
/// and answers with.
pub use http;
/// What a handler serves, and what a gate closes a WebSocket with.
pub use manifold_http::{Close, Endpoint};
pub use server::{Peer, Route, Server};
