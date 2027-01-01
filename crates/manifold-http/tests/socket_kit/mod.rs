//! What the tests of the WebSocket protocol share: connections to the service of `hub_kit`, and
//! the messages of the protocol as text.

#![allow(dead_code)]

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use manifold_engine::Request;
use manifold_http::{Frame, Socket};

use crate::http_kit::{Woken, asking, quoted};
pub use crate::hub_kit::Kit;

impl Kit {
    /// A connection that was acknowledged, and whose client knows.
    #[track_caller]
    pub fn connect(&self) -> Socket<'_> {
        self.connect_with(Request::default())
    }

    #[track_caller]
    pub fn connect_with<'a>(&'a self, request: Request<'a>) -> Socket<'a> {
        let mut socket = Socket::new(&self.endpoint, request);
        assert_eq!(said(&mut socket), [ACK]);
        socket
    }
}

// ---- Messages ---------------------------------------------------------------------------

pub const ACK: &str = r#"{"type":"connection_ack"}"#;
pub const PONG: &str = r#"{"type":"pong"}"#;
/// The close of a connection that wound down, as a [`line`].
pub const AWAY: &str = "1001: Going away";

/// The client asks for an operation.
pub fn subscribe(id: &str, document: &str) -> String {
    subscribe_with(id, &asking(document))
}

/// The same with the payload as JSON.
pub fn subscribe_with(id: &str, payload: &str) -> String {
    format!(r#"{{"id":{},"type":"subscribe","payload":{payload}}}"#, quoted(id))
}

/// An operation is over, as either side says it.
pub fn complete(id: &str) -> String {
    format!(r#"{{"id":{},"type":"complete"}}"#, quoted(id))
}

/// An answer, of which this is the payload.
pub fn next(id: &str, payload: &str) -> String {
    format!(r#"{{"id":{},"type":"next","payload":{payload}}}"#, quoted(id))
}

/// An answer that has data and no errors.
pub fn data(id: &str, data: &str) -> String {
    next(id, &format!(r#"{{"data":{data}}}"#))
}

/// An operation is refused, for these reasons.
pub fn error(id: &str, errors: &str) -> String {
    format!(r#"{{"id":{},"type":"error","payload":{errors}}}"#, quoted(id))
}

/// One reason to refuse an operation, at a place in the first line of its document.
pub fn reason(message: &str, column: usize) -> String {
    format!(r#"[{{"message":{},"locations":[{{"line":1,"column":{column}}}]}}]"#, quoted(message))
}

/// The error of a field that a stop left unresolved, in the first line of its document.
pub fn cut(field: &str, column: usize, path: &str) -> String {
    format!(r#"[{{"message":"field `{field}` was not resolved: the request was stopped","locations":[{{"line":1,"column":{column}}}],"path":[{path}]}}]"#)
}

/// A subscription was stopped before it had opened. Its field is where that is in every
/// document of one line that has nothing before it.
pub fn not_opened(id: &str) -> String {
    error(id, &reason("the subscription was not opened: the request was stopped", 16))
}

/// An operation is not started, for there are `most` already.
pub fn too_many(id: &str, most: usize) -> String {
    let full = match most {
        0 => "this connection runs no operations".to_owned(),
        most => format!("this connection runs as many operations at once as it may, which is {most}: it takes another when one of them has ended"),
    };
    error(id, &format!(r#"[{{"message":"{full}"}}]"#))
}

// ---- Operations that wait ---------------------------------------------------------------

pub const HOUR: Duration = Duration::from_secs(3600);

pub const HELLO: &str = r#"{"hello":"hello, world"}"#;

/// A time at which everything is over that has an hour or less.
pub fn later() -> Instant {
    Instant::now() + 2 * HOUR
}

pub fn wait(on: &str) -> String {
    format!(r#"{{ wait(on: "{on}") }}"#)
}

pub fn listen(to: &str) -> String {
    format!(r#"subscription {{ listen(to: "{to}") {{ number }} }}"#)
}

pub fn opens(to: &str) -> String {
    format!(r#"subscription {{ later(to: "{to}") }}"#)
}

pub fn number(id: &str, number: i32) -> String {
    data(id, &format!(r#"{{"listen":{{"number":{number}}}}}"#))
}

/// What is said for a `wait` that was stopped.
pub fn wait_stopped(id: &str) -> [String; 2] {
    [next(id, &format!(r#"{{"errors":{},"data":{{"wait":null}}}}"#, cut("wait", 3, r#""wait""#))), complete(id)]
}

// ---- Listening --------------------------------------------------------------------------

/// A frame as a line: the text of a message, or the code and the reason of a close.
pub fn line(frame: Frame) -> String {
    match frame {
        Frame::Text(text) => text,
        Frame::Close(close) => format!("{}: {}", close.code, close.reason),
    }
}

/// The messages of one operation, of those that were said.
pub fn of(id: &str, said: &[String]) -> Vec<String> {
    let start = format!(r#"{{"id":{},"#, quoted(id));
    said.iter().filter(|text| text.starts_with(&start)).cloned().collect()
}

/// Everything that is to be sent, until there is nothing for now or the connection is closed.
#[track_caller]
pub fn said(socket: &mut Socket<'_>) -> Vec<String> {
    let (woken, mut said) = (Arc::new(Woken::default()), Vec::new());
    while let Poll::Ready((frame, _)) = woken.poll(pin!(socket.next())) {
        let closes = matches!(frame, Frame::Close(_));
        said.push(line(frame));
        if closes {
            break;
        }
        assert!(said.len() < 1_000, "there is no end to it: {:?}", &said[..10]);
    }
    said
}

/// The next so many frames, of which each is there already.
#[track_caller]
pub fn said_first(socket: &mut Socket<'_>, count: usize) -> Vec<String> {
    let woken = Arc::new(Woken::default());
    let frame = |socket: &mut Socket<'_>| match woken.poll(pin!(socket.next())) {
        Poll::Ready((frame, _)) => line(frame),
        Poll::Pending => panic!("there is nothing to say"),
    };
    (0..count).map(|_| frame(socket)).collect()
}
