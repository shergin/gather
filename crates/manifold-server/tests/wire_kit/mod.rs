//! What the tests over real sockets share: a server on a port of its own, clients of HTTP/1.1 and
//! HTTP/2, and the client of a WebSocket.

#![allow(dead_code)]

use std::error::Error;
use std::net::SocketAddr;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{Request, Response};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use manifold_server::{Gate, Handler, Server};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, Message};
use tower_service::Service;

pub use crate::serve_kit::soon;
use crate::serve_kit::{Door, Kit, Whole, asking};

// ---- The server -------------------------------------------------------------------------

/// A server that runs until it is told to end, or is dropped with its runtime.
pub struct Served<G = Door> {
    pub address: SocketAddr,
    pub handler: Handler<G>,
    stop: Option<oneshot::Sender<()>>,
    /// Comes to its end when `serve` returns.
    pub serving: JoinHandle<()>,
}

pub async fn serve<G: Gate>(handler: &Handler<G>) -> Served<G> {
    serve_with(handler, |server| server).await
}

pub async fn serve_with<G: Gate, S, B>(handler: &Handler<G>, more: impl FnOnce(Server<G>) -> Server<G, S>) -> Served<G>
where
    S: Service<Request<Incoming>, Response = Response<B>, Future: Send + 'static, Error: Into<Box<dyn Error + Send + Sync>>> + Clone + Send + 'static,
    B: http_body::Body<Data: Send, Error: Into<Box<dyn Error + Send + Sync>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = more(Server::new(handler.clone()));
    let serving = tokio::spawn(server.serve(listener, async { _ = stopped.await }));
    Served { address, handler: handler.clone(), stop: Some(stop), serving }
}

impl<G> Served<G> {
    /// Tells the server to wind down.
    pub fn stop(&mut self) {
        self.stop.take().expect("a server is stopped once").send(()).unwrap();
    }

    /// Waits until `serve` has returned.
    pub async fn ended(self) {
        soon(self.serving).await.unwrap();
    }
}

impl Kit {
    pub async fn serve(&self) -> Served {
        serve(&self.handler).await
    }
}

// ---- HTTP -------------------------------------------------------------------------------

/// One connection of HTTP/1.1. Dropping it closes the connection.
pub struct One {
    /// The client's own.
    pub address: SocketAddr,
    sender: http1::SendRequest<Full<Bytes>>,
    connection: JoinHandle<()>,
}

impl Drop for One {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

pub async fn one(address: SocketAddr) -> One {
    let stream = soon(TcpStream::connect(address)).await.unwrap();
    let own = stream.local_addr().unwrap();
    let (sender, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    One { address: own, sender, connection: tokio::spawn(async move { _ = connection.with_upgrades().await }) }
}

impl One {
    pub async fn send(&mut self, mut request: Request<Full<Bytes>>) -> Response<Incoming> {
        request.headers_mut().insert("host", "localhost".parse().unwrap());
        soon(self.sender.ready()).await.unwrap();
        soon(self.sender.send_request(request)).await.unwrap()
    }

    pub async fn ask(&mut self, request: Request<Full<Bytes>>) -> Whole {
        Whole::of(self.send(request).await).await
    }

    /// Sends a request that is given no response.
    pub async fn fail(&mut self, request: Request<Full<Bytes>>) {
        assert!(soon(self.sender.send_request(request)).await.is_err());
    }

    /// Waits until the server has closed the connection.
    pub async fn closed(mut self) {
        soon(&mut self.connection).await.unwrap();
    }
}

/// One connection of HTTP/2, which the client begins with what it knows the server speaks.
pub struct Two {
    /// The client's own.
    pub address: SocketAddr,
    sender: http2::SendRequest<Full<Bytes>>,
    connection: JoinHandle<()>,
}

impl Drop for Two {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

pub async fn two(address: SocketAddr) -> Two {
    let stream = soon(TcpStream::connect(address)).await.unwrap();
    let own = stream.local_addr().unwrap();
    let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await.unwrap();
    Two { address: own, sender, connection: tokio::spawn(async move { _ = connection.await }) }
}

impl Two {
    pub async fn send(&self, mut request: Request<Full<Bytes>>) -> Response<Incoming> {
        *request.uri_mut() = format!("http://localhost{}", request.uri()).parse().unwrap();
        let mut sender = self.sender.clone();
        soon(sender.ready()).await.unwrap();
        soon(sender.send_request(request)).await.unwrap()
    }

    pub async fn ask(&self, request: Request<Full<Bytes>>) -> Whole {
        Whole::of(self.send(request).await).await
    }
}

// ---- A WebSocket ------------------------------------------------------------------------

pub const INIT: &str = r#"{"type":"connection_init"}"#;
pub const ACK: &str = r#"{"type":"connection_ack"}"#;
pub const PING: &str = r#"{"type":"ping"}"#;
pub const PONG: &str = r#"{"type":"pong"}"#;
/// The close of a server that leaves.
pub const AWAY: &str = "1001: Going away";
/// The close of a connection on which something panicked that is no operation's.
pub const PANICKED: &str = "1011: Internal error";
/// What is heard of a connection that the server has closed without a close frame.
pub const GONE: &str = "gone";

/// The handshake of a WebSocket, as the RFC has it in its example.
pub fn handshake() -> Request<()> {
    Request::get("ws://localhost/graphql")
        .header("host", "localhost")
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("sec-websocket-protocol", "graphql-transport-ws")
        .body(())
        .unwrap()
}

/// The client of a WebSocket.
pub struct Client(pub WebSocketStream<TcpStream>);

/// Opens a WebSocket, and says nothing on it yet.
pub async fn open(address: SocketAddr) -> Client {
    open_with(address, handshake()).await.0
}

pub async fn open_with(address: SocketAddr, handshake: Request<()>) -> (Client, Response<Option<Vec<u8>>>) {
    let stream = soon(TcpStream::connect(address)).await.unwrap();
    let (socket, response) = soon(tokio_tungstenite::client_async(handshake, stream)).await.unwrap();
    (Client(socket), response)
}

/// Opens a WebSocket that is acknowledged.
pub async fn connect(address: SocketAddr) -> Client {
    let mut client = open(address).await;
    client.say(INIT).await;
    assert_eq!(client.hear().await, ACK);
    client
}

impl Client {
    pub async fn say(&mut self, text: &str) {
        self.send(Message::text(text)).await;
    }

    pub async fn send(&mut self, message: Message) {
        soon(self.0.send(message)).await.unwrap();
    }

    /// The next frame, or nothing when the connection is over.
    pub async fn frame(&mut self) -> Option<Result<Message, tungstenite::Error>> {
        soon(self.0.next()).await
    }

    /// The next message, or the code and the reason of a close. Pings are passed over.
    pub async fn hear(&mut self) -> String {
        let hearing = async {
            loop {
                return match self.0.next().await {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Close(Some(close)))) => format!("{}: {}", u16::from(close.code), close.reason),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(message)) => panic!("the server does not send {message:?}"),
                    Some(Err(_)) | None => GONE.to_owned(),
                };
            }
        };
        soon(hearing).await
    }

    /// The next so many messages.
    pub async fn hear_all(&mut self, count: usize) -> Vec<String> {
        let mut heard = Vec::new();
        for _ in 0..count {
            heard.push(self.hear().await);
        }
        heard
    }
}

/// The client asks for an operation.
pub fn subscribe(id: &str, document: &str) -> String {
    format!(r#"{{"id":"{id}","type":"subscribe","payload":{}}}"#, asking(document))
}

/// An operation is over, as either side says it.
pub fn complete(id: &str) -> String {
    format!(r#"{{"id":"{id}","type":"complete"}}"#)
}

/// An answer to an operation, whose data this is.
pub fn data(id: &str, data: &str) -> String {
    format!(r#"{{"id":"{id}","type":"next","payload":{{"data":{data}}}}}"#)
}

/// The answer to an event of `listen`.
pub fn heard(id: &str, number: i32) -> String {
    data(id, &format!(r#"{{"listen":{{"number":{number}}}}}"#))
}
