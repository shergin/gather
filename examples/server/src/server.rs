//! HTTP/1.1 on the standard library: a thread for each connection, one request on each, and
//! a body only with its `Content-Length`. It is here so that the example needs nothing else. A
//! real service has a real server.

use std::future::Future;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use manifold::{Reply, Stop};
use manifold_http::{HttpRequest, HttpResponse};

use crate::app::App;

/// How long the request line and the headers may be together, in bytes.
const HEAD: u64 = 16 << 10;
/// How long a client may keep the server waiting for its next bytes.
const PATIENCE: Duration = Duration::from_secs(5);

/// Serves `app` on `listener`, for as long as the process runs.
pub fn serve(listener: TcpListener, app: Arc<App>) {
    for stream in listener.incoming() {
        // What failed is one connection, and the next one may not.
        let Ok(stream) = stream else { continue };
        let app = app.clone();
        thread::spawn(move || {
            // The client is gone if this fails, and there is no one to tell.
            let _ = converse(stream, &app);
        });
    }
}

fn converse(stream: TcpStream, app: &App) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut reader = BufReader::new(&stream);
    let response = match receive(&mut reader, app.limits.body)? {
        Ok(received) => respond(app, &received),
        Err((status, why)) => plain(status, why),
    };
    send(&stream, &response)?;
    // A connection that is closed with bytes unread is reset, and the client may lose the
    // response with it. So what still comes is read, up to a point.
    stream.shutdown(Shutdown::Write)?;
    io::copy(&mut reader.take(1 << 20), &mut io::sink())?;
    Ok(())
}

/// A request, as much of it as matters here.
#[derive(Default)]
struct Received {
    method: String,
    path: String,
    query: String,
    content_type: Option<String>,
    accept: Option<String>,
    authorization: Option<String>,
    body: Vec<u8>,
}

/// The status and the reason that a request is refused with.
type Refused = (u16, &'static str);

fn receive(reader: &mut impl BufRead, longest: usize) -> io::Result<Result<Received, Refused>> {
    let mut head = reader.take(HEAD);
    let mut line = String::new();
    head.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) = (words.next(), words.next(), words.next(), words.next()) else {
        return Ok(Err((400, "this is not a request of HTTP/1.1")));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut received = Received { method: method.into(), path: path.into(), query: query.into(), ..Received::default() };
    let mut length = None;
    loop {
        let mut line = String::new();
        head.read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Ok(Err((431, "the headers are too long, or do not end")));
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { return Ok(Err((400, "a header has no colon"))) };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-type" => received.content_type = Some(value.into()),
            "authorization" => received.authorization = Some(value.into()),
            // It may come in several lines, which mean what one with commas does.
            "accept" => match &mut received.accept {
                Some(accept) => *accept = format!("{accept}, {value}"),
                accept => *accept = Some(value.into()),
            },
            "content-length" => match value.parse::<usize>() {
                Ok(bytes) if length.is_none_or(|length| length == bytes) => length = Some(bytes),
                _ => return Ok(Err((400, "the `Content-Length` is not a number"))),
            },
            "transfer-encoding" => return Ok(Err((501, "a body is sent with its `Content-Length` here, and not in chunks"))),
            _ => {}
        }
    }
    let length = length.unwrap_or(0);
    if length > longest {
        return Ok(Err((413, "the body is too long")));
    }
    received.body = vec![0; length];
    reader.read_exact(&mut received.body)?;
    Ok(Ok(received))
}

fn respond(app: &App, received: &Received) -> HttpResponse {
    if received.path != "/graphql" {
        return plain(404, "there is only `/graphql` here");
    }
    let viewer = match &received.authorization {
        None => None,
        Some(authorization) => match app.reader(authorization) {
            Some(reader) => Some(reader),
            None => return plain(401, "no reader is known by this `Authorization`"),
        },
    };
    let request = HttpRequest { method: &received.method, query: &received.query, content_type: received.content_type.as_deref(), accept: received.accept.as_deref(), body: &received.body };
    let (response, reply) = app.answer(request, viewer);
    eprintln!("{} {}: {}", received.method, response.status, outcome(reply.as_ref()));
    response
}

/// What came of a request, for the log.
fn outcome(reply: Option<&Reply>) -> String {
    match reply {
        Some(Reply::Answered(response)) => {
            let cut = response.cut.map(|cut| format!(", cut short: {cut:?}")).unwrap_or_default();
            format!("points: {}, errors: {}{cut}", response.spent, response.errors.len() + response.unlisted)
        }
        Some(Reply::Refused(refusal)) => format!("refused at {:?}, errors: {}", refusal.step, refusal.errors.len()),
        None => "no request of GraphQL".to_owned(),
    }
}

fn plain(status: u16, why: &str) -> HttpResponse {
    HttpResponse { status, content_type: "text/plain; charset=utf-8", allow: None, body: why.into() }
}

fn send(mut stream: &TcpStream, response: &HttpResponse) -> io::Result<()> {
    let HttpResponse { status, content_type, allow, body } = response;
    let reason = match status {
        200..300 => "OK",
        400..500 => "Refused",
        _ => "Failed",
    };
    let mut message = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    if let Some(allow) = allow {
        message += &format!("Allow: {allow}\r\n");
    }
    if *status == 401 {
        message += "WWW-Authenticate: Bearer\r\n";
    }
    message += "\r\n";
    let mut message = message.into_bytes();
    message.extend_from_slice(body);
    stream.write_all(&message)
}

/// Wakes a task by waking the thread that runs it.
struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `future` on this thread. When `time` is over it calls `stop`, and the request that
/// was given it answers with what it has.
pub fn block_on<F: Future>(future: F, time: Duration, stop: &Stop) -> F::Output {
    let deadline = Instant::now() + time;
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if stop.is_set() {
            thread::park();
        } else if left.is_zero() {
            stop.now();
        } else {
            thread::park_timeout(left);
        }
    }
}
