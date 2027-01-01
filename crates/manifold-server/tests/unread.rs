//! A request that is answered without its body. What is left of the body is read past first, and
//! kept nowhere: a connection that is closed with bytes unread is reset, and a client that still
//! sends may lose the answer with it.

mod serve_kit;
mod wire_kit;

use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use http::{Request, StatusCode, Version};
use manifold_server::{Route, Server, plain};
use serve_kit::{Door, Kit, Script, Step, Whole, asking, ms, post, posted, soon};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tower_service::Service;
use wire_kit::two;

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;
const LONG: &str = "the body of the request is longer than this server takes";
const LATE: &str = "the server could not say in time whether it takes this request";
const NOWHERE: &str = "there is nothing at this path";
const STRANGER: &str = "say who you are";

/// How much is read past at most.
const MOST: usize = 16 << 20;

/// A mebibyte of spaces.
fn mebibyte() -> &'static str {
    " ".repeat(1 << 20).leak()
}

/// A gate that refuses whom it is told to, and never answers another.
fn door() -> Door {
    Door::new().admitting(|head| {
        let [refused, late] = ["x-refused", "x-late"].map(|name| head.headers.contains_key(name));
        async move {
            if late {
                std::future::pending::<()>().await;
            }
            if refused { Err(plain(StatusCode::UNAUTHORIZED, STRANGER)) } else { Ok(serve_kit::viewer("Ada")) }
        }
    })
}

/// A handler that takes bodies of 100 bytes, and its route.
fn kit() -> (Kit, Route<Door>) {
    let kit = Kit::with(door(), |handler| handler.body(100).time(ms(200)));
    let route = Mutex::new(None);
    _ = Server::new(kit.handler.clone()).wrap(|inner| *route.lock().unwrap() = Some(inner));
    (kit, route.into_inner().unwrap().unwrap())
}

/// A header and a path that lead to an answer, or nothing where the body does.
type Way = Option<(&'static str, &'static str)>;

/// The ways to be answered before the body is read to its end, and the answers.
const WAYS: [(Way, u16, &str); 4] =
    [(Some(("x-refused", "/graphql")), 401, STRANGER), (Some(("x-late", "/graphql")), 503, LATE), (Some(("x-other", "/other")), 404, NOWHERE), (None, 413, LONG)];

fn led<B>(way: Way, mut request: Request<B>) -> Request<B> {
    if let Some((header, path)) = way {
        request.headers_mut().insert(http::HeaderName::from_bytes(header.as_bytes()).unwrap(), "yes".parse().unwrap());
        *request.uri_mut() = path.parse().unwrap();
    }
    request
}

/// Asks with a body of these steps, and counts how often it was polled.
async fn polls(route: &Route<Door>, request: Request<Script>, (status, text): (u16, &str)) -> usize {
    let polled = request.body().polled();
    Whole::of(soon(Service::call(&mut route.clone(), request)).await.unwrap()).await.says(status, text);
    polled.load(SeqCst)
}

// ---- How much is read past --------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn the_rest_of_a_body_is_read_to_its_end() {
    let (_kit, route) = kit();
    for (way, status, text) in WAYS {
        let body = || [Step::Data(mebibyte()), Step::Data(""), Step::Data(mebibyte()), Step::Trailers];
        // The four of them, and the end.
        assert_eq!(polls(&route, led(way, posted(Script::new(body()))), (status, text)).await, 5, "{status}");
        assert_eq!(polls(&route, led(way, posted(Script::new(body()).saying(2 << 20))), (status, text)).await, 5, "{status}");
        // A body that breaks is no more to be read.
        assert_eq!(polls(&route, led(way, posted(Script::new([Step::Data(mebibyte()), Step::Fail, Step::Data("")]))), (status, text)).await, 2, "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_is_read_past_up_to_a_bound() {
    let (_kit, route) = kit();
    let pieces = |count: usize| (0..count).map(|_| Step::Data(mebibyte()));
    for (way, status, text) in WAYS {
        // The first piece of one that is found to be too long is not counted: it was read for itself.
        let first = usize::from(status == 413);
        assert_eq!(polls(&route, led(way, posted(Script::new(pieces(16 + first)))), (status, text)).await, 17 + first, "{status}");
        assert_eq!(polls(&route, led(way, posted(Script::new(pieces(40)))), (status, text)).await, 17 + first, "{status}");
        // One that says that it is longer is not read: that would be for nothing.
        assert_eq!(polls(&route, led(way, posted(Script::new(pieces(16)).saying(MOST as u64))), (status, text)).await, 17, "{status}");
        assert_eq!(polls(&route, led(way, posted(Script::new(pieces(17)).saying(MOST as u64 + 1))), (status, text)).await, 0, "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_is_read_past_for_a_while() {
    let (_kit, route) = kit();
    for (way, status, text) in WAYS {
        let before = if status == 503 { ms(200) } else { ms(0) };
        for steps in [vec![Step::Data(mebibyte()), Step::Never], (0..50).flat_map(|_| [Step::Wait(ms(300)), Step::Data(" ")]).collect()] {
            let (start, drips) = (Instant::now(), steps.len() > 2);
            let body = Script::new(steps).saying(4 << 20);
            polls(&route, led(way, posted(body)), (status, text)).await;
            assert_eq!(start.elapsed(), before + ms(5_000), "{status}, a little at a time: {drips}");
        }
        // And no longer than it takes.
        let start = Instant::now();
        polls(&route, led(way, posted(Script::new([Step::Wait(ms(300)), Step::Data(mebibyte())]).saying(1 << 20))), (status, text)).await;
        assert_eq!(start.elapsed(), before + ms(300), "{status}");
    }
}

/// It has sent nothing, and sends nothing if it is not asked to, which reading would do. One of which
/// a part was read has been asked.
#[tokio::test(start_paused = true)]
async fn a_client_that_asks_first_is_not_asked_for_its_body() {
    let (_kit, route) = kit();
    let expecting = |way, body: Script| {
        let mut request = led(way, posted(body));
        request.headers_mut().insert("expect", "100-continue".parse().unwrap());
        request
    };
    for (way, status, text) in WAYS {
        let body = || Script::new([Step::Data(mebibyte()), Step::Data(mebibyte())]);
        assert_eq!(polls(&route, expecting(way, body().saying(2 << 20)), (status, text)).await, 0, "{status}");
        let found = if status == 413 { 3 } else { 0 };
        assert_eq!(polls(&route, expecting(way, body()), (status, text)).await, found, "{status}");
    }
}

/// A request of HTTP/2 ends by itself, and its connection goes on.
#[tokio::test(start_paused = true)]
async fn a_body_of_http_2_is_not_read_past() {
    let (_kit, route) = kit();
    for (way, status, text) in WAYS {
        for (version, read) in [(Version::HTTP_2, 0), (Version::HTTP_11, 2), (Version::HTTP_10, 2)] {
            let mut request = led(way, posted(Script::new([Step::Data(mebibyte())]).saying(1 << 20)));
            *request.version_mut() = version;
            assert_eq!(polls(&route, request, (status, text)).await, read, "{status} {version:?}");
        }
    }
}

/// A request that is answered for what its body has is not touched by any of this.
#[tokio::test]
async fn a_body_that_is_wanted_is_read_once() {
    let (kit, route) = kit();
    let text: &'static str = asking("{ hello }").leak();
    let body = Script::new([Step::Data(text)]);
    let polled = body.polled();
    Whole::of(soon(Service::call(&mut route.clone(), posted(body))).await.unwrap()).await.is(200, HELLO);
    assert_eq!((polled.load(SeqCst), kit.replies().len()), (2, 1));
}

// ---- Over a socket ----------------------------------------------------------------------

/// Reads one response: its head, and as much as that says there is.
async fn response(stream: &mut TcpStream) -> (String, String) {
    let reading = async {
        let mut read = Vec::new();
        let end = loop {
            if let Some(end) = read.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break end + 4;
            }
            assert!(stream.read_buf(&mut read).await.expect("the connection was reset") > 0, "the connection ended: {read:?}");
        };
        let head = String::from_utf8(read[..end].to_vec()).unwrap();
        let length: usize = head.to_ascii_lowercase().split("content-length: ").nth(1).and_then(|rest| rest.split("\r\n").next()?.parse().ok()).unwrap_or_default();
        while read.len() < end + length {
            assert!(stream.read_buf(&mut read).await.expect("the connection was reset") > 0, "the connection ended: {read:?}");
        }
        (head, String::from_utf8(read[end..end + length].to_vec()).unwrap())
    };
    soon(reading).await
}

fn head((way, length): (Way, Option<usize>)) -> String {
    let (header, path) = way.unwrap_or(("x-none", "/graphql"));
    let length = length.map_or("Transfer-Encoding: chunked".to_owned(), |length| format!("Content-Length: {length}"));
    format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{header}: yes\r\n{length}\r\n")
}

/// A client that sends the whole of its body, a few megabytes, before it reads anything. Gives the
/// connection, for another request.
async fn sends_all(address: SocketAddr, way: Way, megabytes: usize, chunked: bool) -> Result<(TcpStream, String, String), std::io::Error> {
    let mut stream = soon(TcpStream::connect(address)).await?;
    let megabyte = mebibyte_bytes();
    let length = (!chunked).then_some(megabytes << 20);
    soon(async {
        stream.write_all((head((way, length)) + "\r\n").as_bytes()).await?;
        for _ in 0..megabytes {
            if chunked {
                stream.write_all(b"100000\r\n").await?;
            }
            stream.write_all(megabyte).await?;
            if chunked {
                stream.write_all(b"\r\n").await?;
            }
        }
        if chunked { stream.write_all(b"0\r\n\r\n").await } else { Ok(()) }
    })
    .await?;
    let (head, body) = response(&mut stream).await;
    Ok((stream, head, body))
}

fn mebibyte_bytes() -> &'static [u8] {
    static MEGABYTE: [u8; 1 << 20] = [b' '; 1 << 20];
    &MEGABYTE
}

/// Many times over, since what goes wrong here goes wrong now and then.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_client_that_sends_a_long_body_hears_the_answer() {
    let (kit, _route) = kit();
    let served = kit.serve().await;
    let address = served.address;
    let clients = WAYS.map(|(way, status, text)| async move {
        // The one that is late takes its time each time.
        for turn in 0..if status == 503 { 10 } else { 40 } {
            let (megabytes, chunked) = (1 + turn % 5, turn % 2 == 1);
            let of = format!("{status}, {megabytes} megabytes, in chunks: {chunked}");
            let (mut stream, head, body) = sends_all(address, way, megabytes, chunked).await.unwrap_or_else(|error| panic!("{of}: {error}"));
            assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{of}: {head}");
            assert_eq!(body, text, "{of}");
            // And the connection is there for the next request.
            let next = asking("{ hello }");
            soon(stream.write_all(format!("{}\r\n{next}", self::head((None, Some(next.len())))).as_bytes())).await.unwrap();
            let (head, body) = response(&mut stream).await;
            assert!(head.starts_with("HTTP/1.1 200 ") && body == HELLO, "{of}: {head}{body}");
        }
    });
    futures_util::future::join_all(clients).await;
}

/// The server does not wait for a body that it does not read, and asks for none.
#[tokio::test]
async fn a_client_hears_before_it_has_sent_what_is_not_read() {
    let (kit, _route) = kit();
    let served = kit.serve().await;
    for (way, status, text) in WAYS {
        for (length, more) in [(MOST + 1, ""), (1 << 20, "Expect: 100-continue\r\n")] {
            let (start, mut stream) = (std::time::Instant::now(), soon(TcpStream::connect(served.address)).await.unwrap());
            soon(stream.write_all(format!("{}{more}\r\n", head((way, Some(length)))).as_bytes())).await.unwrap();
            let (head, body) = response(&mut stream).await;
            assert!(head.starts_with(&format!("HTTP/1.1 {status} ")) && body == text, "{head}{body}");
            assert!(start.elapsed() < ms(4_000), "{status}: {:?}", start.elapsed());
        }
    }
}

/// Of its requests one is refused with its body on the way, and the others go on.
#[tokio::test]
async fn a_connection_of_http_2_goes_on_after_a_refusal() {
    let (kit, _route) = kit();
    let served = kit.serve().await;
    let two = two(served.address).await;
    for (way, status, text) in WAYS {
        for _ in 0..10 {
            let long = posted(bytes::Bytes::from_static(mebibyte_bytes()).into());
            two.ask(led(way, long)).await.says(status, text);
            // What was sent of the body and not read is in nobody's way.
            two.ask(post("{ hello }")).await.is(200, HELLO);
        }
    }
}
