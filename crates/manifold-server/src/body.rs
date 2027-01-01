//! The body of a response: whole, or a stream of server-sent events that the future of its
//! request goes on making.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Poll};

use bytes::Bytes;
use http::Response;
use http_body::{Frame, SizeHint};

/// The body of a response that a [`Handler`](crate::Handler) gives: all of it at once, or the
/// events of a stream, each when it is there.
///
/// A stream lasts for as long as the request that it answers, and the body is what keeps that
/// request going: dropping it ends the request, and with it a subscription.
pub struct Body {
    kind: Kind,
}

enum Kind {
    /// One piece, until it was handed over.
    Whole(Option<Bytes>),
    /// Pieces that the request leaves in `outlet` as it goes on, for as long as it does.
    Events { running: Option<Running>, outlet: Arc<Outlet> },
}

/// A request for as long as it goes on. It comes to its response, if that is a whole one, and
/// to nothing when a stream that it made has ended.
pub(crate) type Running = Pin<Box<dyn Future<Output = Result<Option<Response<Body>>, Panic>> + Send>>;

/// What the future of a request leaves for its response.
pub(crate) enum Part {
    /// The response is a stream of events, and starts now: its head can be sent.
    Events,
    /// The bytes of one event.
    Piece(Bytes),
}

/// Where the future of a request leaves the parts of a stream, for whoever polls it to take.
///
/// A body has to own what it is made from, and the events of a stream borrow from their
/// request: its context, its stop, the endpoint. The one thing that can own values and borrow
/// from them is a future. So the request stays one future for as long as its stream lasts,
/// and hands the pieces out through here.
#[derive(Default)]
pub(crate) struct Outlet {
    left: Mutex<Option<Part>>,
}

impl Outlet {
    pub(crate) fn take(&self) -> Option<Part> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Leaves a part, and waits until it was taken. No waker is kept for that: whoever polls
    /// the future looks here right after, and polls again when it wants the next part.
    pub(crate) async fn leave(&self, part: Part) {
        *self.left.lock().unwrap_or_else(PoisonError::into_inner) = Some(part);
        std::future::poll_fn(|_| if self.left.lock().unwrap_or_else(PoisonError::into_inner).is_some() { Poll::Pending } else { Poll::Ready(()) }).await;
    }
}

impl Body {
    /// A body with nothing in it.
    pub fn empty() -> Body {
        Body { kind: Kind::Whole(None) }
    }

    /// The body of a stream that `running` goes on making.
    pub(crate) fn events(running: Running, outlet: Arc<Outlet>) -> Body {
        Body { kind: Kind::Events { running: Some(running), outlet } }
    }
}

impl Default for Body {
    fn default() -> Self {
        Body::empty()
    }
}

impl From<Bytes> for Body {
    fn from(bytes: Bytes) -> Self {
        Body { kind: Kind::Whole(Some(bytes).filter(|bytes| !bytes.is_empty())) }
    }
}

impl From<Vec<u8>> for Body {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes::from(bytes).into()
    }
}

impl From<String> for Body {
    fn from(text: String) -> Self {
        Bytes::from(text).into()
    }
}

impl From<&'static str> for Body {
    fn from(text: &'static str) -> Self {
        Bytes::from_static(text.as_bytes()).into()
    }
}

impl http_body::Body for Body {
    type Data = Bytes;
    type Error = Panic;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Result<Frame<Bytes>, Panic>>> {
        match &mut self.get_mut().kind {
            Kind::Whole(bytes) => Poll::Ready(bytes.take().map(|bytes| Ok(Frame::data(bytes)))),
            Kind::Events { running, outlet } => {
                let Some(request) = running else { return Poll::Ready(None) };
                let ended = request.as_mut().poll(cx);
                // A request that has left a piece waits for it to be taken, and has not ended.
                if let Some(Part::Piece(bytes)) = outlet.take() {
                    return Poll::Ready(Some(Ok(Frame::data(bytes))));
                }
                match ended {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(ended) => {
                        *running = None;
                        Poll::Ready(ended.err().map(Err))
                    }
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.kind {
            Kind::Whole(bytes) => bytes.is_none(),
            Kind::Events { running, .. } => running.is_none(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.kind {
            Kind::Whole(bytes) => SizeHint::with_exact(bytes.as_ref().map_or(0, |bytes| bytes.len() as u64)),
            Kind::Events { .. } => SizeHint::default(),
        }
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            Kind::Whole(bytes) => f.debug_struct("Body").field("bytes", &bytes.as_ref().map_or(0, Bytes::len)).finish(),
            Kind::Events { running, .. } => f.debug_struct("Body").field("events", &running.is_some()).finish(),
        }
    }
}

/// Why a stream of events broke off before its end: the future of its request panicked. The
/// connection is not to be ended as if the stream had: whatever carries the body drops it
/// with an error, which a client sees as a stream that broke.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panic;

impl std::fmt::Display for Panic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request panicked")
    }
}

impl std::error::Error for Panic {}
