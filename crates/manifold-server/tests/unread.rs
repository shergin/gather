//! A request that is answered without its body. What is left of the body is read past first, and
//! kept nowhere: a connection that is closed with bytes unread is reset, and a client that still
//! sends may lose the answer with it.

mod serve_kit;
mod wire_kit;

use std::future::ready;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use http::request::Parts;
use http::{Request, Response, StatusCode, Version};
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo};
use manifold_server::{Admission, Body, Gate, Handler, Route, Server, plain};
use serve_kit::{Door, Kit, Script, Step, Whole, asking, ms, post, posted, soon};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep};
use tower_service::Service;
use wire_kit::two;

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;
const LONG: &str = "the body of the request is longer than this server takes";
const LATE: &str = "the server could not say in time whether it takes this request";
const NOWHERE: &str = "there is nothing at this path";
const STRANGER: &str = "say who you are";
const FAILED: &str = "the server failed to answer this request";
const CODED: &str = "the body of the request is compressed, and this server does not read such a body";

/// How much is read past at most.
const MOST: usize = 16 << 20;

/// A mebibyte of spaces.
fn mebibyte() -> &'static str {
    " ".repeat(1 << 20).leak()
}

/// A gate that refuses whom it is told to, panics for another, and never answers a third.
fn door() -> Door {
    Door::new().admitting(|head| {
        let [refused, late, wrong] = ["x-refused", "x-late", "x-wrong"].map(|name| head.headers.contains_key(name));
        async move {
            assert!(!wrong, "a gate of the tests panics");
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
const WAYS: [(Way, u16, &str); 6] = [
    (Some(("x-refused: yes", "/graphql")), 401, STRANGER),
    (Some(("x-late: yes", "/graphql")), 503, LATE),
    (Some(("x-wrong: yes", "/graphql")), 500, FAILED),
    (Some(("x-other: yes", "/other")), 404, NOWHERE),
    (Some(("content-encoding: gzip", "/graphql")), 415, CODED),
    (None, 413, LONG),
];

fn led<B>(way: Way, mut request: Request<B>) -> Request<B> {
    if let Some((header, path)) = way {
        let (name, value) = header.split_once(": ").unwrap();
        request.headers_mut().insert(http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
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

/// A gate that panics where it is called, before there is a future to ask.
struct Hasty;

impl Gate for Hasty {
    fn admit(&self, head: &Parts) -> impl Future<Output = Result<Admission, Response<Body>>> + Send {
        assert!(!head.headers.contains_key("x-wrong"), "a gate of the tests panics");
        ready(Ok(Admission::default()))
    }
}

/// It is a gate that panicked as any other, and its client sends a body as any other does.
#[tokio::test]
async fn a_gate_that_panics_where_it_is_called() {
    let handler = Handler::builder(serve_kit::endpoint().0).gate(Hasty).build();
    let body = Script::new([Step::Data(mebibyte())]);
    let polled = body.polled();
    Whole::of(soon(handler.handle(led(Some(("x-wrong: yes", "/graphql")), posted(body)))).await).await.says(500, FAILED);
    assert_eq!(polled.load(SeqCst), 2);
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
    let (header, path) = way.unwrap_or(("x-none: yes", "/graphql"));
    let length = length.map_or("Transfer-Encoding: chunked".to_owned(), |length| format!("Content-Length: {length}"));
    format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{header}\r\n{length}\r\n")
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

// ---- The windows of HTTP/2 --------------------------------------------------------------

/// A client of HTTP/2 whose bodies come piece by piece, as its connection takes them.
async fn sending(address: SocketAddr) -> (http2::SendRequest<Script>, tokio::task::JoinHandle<()>) {
    let stream = soon(TcpStream::connect(address)).await.unwrap();
    let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await.unwrap();
    (sender, tokio::spawn(async move { _ = connection.await }))
}

/// How long a piece is of the bodies that are sent here.
const PIECE: usize = 32 << 10;

/// A request with a body of a mebibyte, which asks for `hello`.
fn long() -> Request<Script> {
    let (mut pieces, blank): (Vec<Step>, &'static str) = (vec![Step::Data(asking("{ hello }").leak())], " ".repeat(PIECE).leak());
    pieces.extend((0..32).map(|_| Step::Data(blank)));
    let mut request = posted(Script::new(pieces));
    *request.uri_mut() = "http://localhost/graphql".parse().unwrap();
    *request.version_mut() = Version::HTTP_2;
    request
}

/// A handler that takes long bodies, and whose gate lets those who say that they are late in when `a`
/// has a number for each.
fn slow() -> Kit {
    let (endpoint, hub) = serve_kit::endpoint();
    let asked = hub.clone();
    let door = Door::new().admitting(move |head| {
        let (late, hub) = (head.headers.contains_key("x-late"), asked.clone());
        async move {
            if late {
                hub.number("a").await;
            }
            Ok(serve_kit::viewer("Ada"))
        }
    });
    Kit { handler: Handler::builder(endpoint).gate(door).body(2 << 20).time(ms(20_000)).build(), hub }
}

/// Waits until nothing more is taken of these bodies, and gives how many bytes of each were.
async fn settled(polled: &[Arc<AtomicUsize>]) -> Vec<usize> {
    let counts = || polled.iter().map(|polled| polled.load(SeqCst) * PIECE).collect::<Vec<_>>();
    let mut before = counts();
    loop {
        sleep(ms(150)).await;
        let now = counts();
        if now == before {
            return now;
        }
        before = now;
    }
}

/// A body that nobody reads yet, since the gate takes its time, takes what its own window has, and the
/// other requests of the connection are answered. It is read to its end when the gate has answered.
#[tokio::test]
async fn a_body_that_waits_for_its_gate_stops_no_other() {
    for waiting in [1, 15] {
        let kit = slow();
        let served = kit.serve().await;
        let (sender, _connection) = sending(served.address).await;
        let ask = |mut request: Request<Script>, late: bool| {
            let mut sender = sender.clone();
            if late {
                request.headers_mut().insert("x-late", "yes".parse().unwrap());
            }
            tokio::spawn(async move {
                soon(sender.ready()).await.unwrap();
                Whole::of(soon(sender.send_request(request)).await.unwrap()).await
            })
        };
        // By then the client knows the windows.
        soon(ask(long(), false)).await.unwrap().is(200, HELLO);

        let late: Vec<_> = (0..waiting).map(|_| long()).collect();
        let polled: Vec<_> = late.iter().map(|request| request.body().polled()).collect();
        let late: Vec<_> = late.into_iter().map(|request| ask(request, true)).collect();
        kit.hub.until("a", |channel| channel.opened == waiting).await;
        for taken in settled(&polled).await {
            assert!(((256 << 10)..=(256 << 10) + 2 * PIECE).contains(&taken), "{taken} bytes of a body were taken, and {waiting} wait");
        }
        for _ in 0..3 {
            soon(ask(long(), false)).await.unwrap().is(200, HELLO);
        }
        assert!(late.iter().all(|late| !late.is_finished()));
        (0..waiting).for_each(|number| kit.hub.send("a", number as i32));
        for late in late {
            soon(late).await.unwrap().is(200, HELLO);
        }
    }
}

/// What a client is told of them when its connection begins: 256 KiB for each body, and 4 MiB for all
/// that are on their way at once.
#[tokio::test]
async fn a_client_is_told_the_windows() {
    let (kit, _route) = kit();
    let served = kit.serve().await;
    let mut stream = soon(TcpStream::connect(served.address)).await.unwrap();
    // The preface, and settings that set nothing.
    soon(stream.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0")).await.unwrap();
    // A connection begins with 65,535 bytes, which no setting changes, and is given more.
    let (mut of_stream, mut of_connection) = (None, 65_535);
    while of_stream.is_none() || of_connection == 65_535 {
        let mut head = [0; 9];
        soon(stream.read_exact(&mut head)).await.unwrap();
        let mut frame = vec![0; u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize];
        soon(stream.read_exact(&mut frame)).await.unwrap();
        let number = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().unwrap());
        match (head[3], number(&head[5..])) {
            // Settings, of which the fourth is the window that a stream begins with.
            (4, 0) => of_stream = of_stream.or(frame.chunks(6).find(|setting| setting[..2] == [0, 4]).map(|setting| number(&setting[2..]))),
            (8, 0) => of_connection += number(&frame),
            _ => {}
        }
    }
    assert_eq!((of_stream, of_connection), (Some(256 << 10), 4 << 20));
}
