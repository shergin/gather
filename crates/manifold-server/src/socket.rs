//! A WebSocket: the handshake, and then the frames of one connection, carried to and from the
//! [`Socket`] that says what they mean.

use std::convert::Infallible;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{FutureExt, SinkExt, StreamExt};
use http::header::{CONNECTION, HeaderName, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE};
use http::request::Parts;
use http::{HeaderMap, Method, Request, Response, StatusCode};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use manifold_engine::{Context, Request as EngineRequest};
use manifold_http::{Close, Frame, Hello, Socket};
use manifold_plan::{Reply, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::task::unconstrained;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WebSocketError, Message};

use crate::body::Body;
use crate::gate::{Admission, Gate};
use crate::handler::{Shared, plain};
use crate::hold::{FAREWELL, at, contained, wound_down};

/// A connection that was upgraded, as frames.
type WebSocket = WebSocketStream<TokioIo<Upgraded>>;

/// The words of a header that lists them: its values, in however many lines, split at commas.
fn words<'h>(headers: &'h HeaderMap, name: &HeaderName) -> impl Iterator<Item = &'h str> {
    headers.get_all(name).iter().filter_map(|value| value.to_str().ok()).flat_map(|value| value.split(',')).map(str::trim)
}

/// Whether a request asks for its connection to become a WebSocket.
pub(crate) fn asked<B>(request: &Request<B>) -> bool {
    request.method() == Method::GET && words(request.headers(), &UPGRADE).any(|word| word.eq_ignore_ascii_case("websocket"))
}

/// Answers the handshake of a WebSocket. If it is right, the answer is 101, and a task takes
/// the connection over when that was sent.
pub(crate) fn upgrade<G: Gate, B>(shared: Arc<Shared<G>>, mut request: Request<B>) -> Response<Body> {
    let headers = request.headers();
    if !words(headers, &CONNECTION).any(|word| word.eq_ignore_ascii_case("upgrade")) {
        return plain(StatusCode::BAD_REQUEST, "a request for a WebSocket says `Connection: Upgrade`");
    }
    if headers.get(SEC_WEBSOCKET_VERSION).is_none_or(|version| version != "13") {
        let mut response = plain(StatusCode::UPGRADE_REQUIRED, "this server speaks version 13 of the WebSocket protocol");
        response.headers_mut().insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
        return response;
    }
    let Some(key) = headers.get(SEC_WEBSOCKET_KEY) else {
        return plain(StatusCode::BAD_REQUEST, "a request for a WebSocket has a `Sec-WebSocket-Key`");
    };
    if !words(headers, &SEC_WEBSOCKET_PROTOCOL).any(|word| word == Socket::PROTOCOL) {
        return plain(StatusCode::BAD_REQUEST, "this server speaks the protocol `graphql-transport-ws` over a WebSocket, which the request does not offer");
    }
    let accept = derive_accept_key(key.as_bytes());
    let upgrading = hyper::upgrade::on(&mut request);
    let (head, _) = request.into_parts();
    // Counted from here, and not from when its task first runs: a server that winds down in
    // between waits for it too.
    tokio::spawn(converse(Open::new(shared), head, upgrading));

    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(Socket::PROTOCOL));
    // The key is base64, which a header may hold.
    if let Ok(accept) = HeaderValue::from_str(&accept) {
        headers.insert(SEC_WEBSOCKET_ACCEPT, accept);
    }
    response
}

/// Counts a WebSocket as open for as long as this is held, and holds what its handler shares.
struct Open<G>(Arc<Shared<G>>);

impl<G> Open<G> {
    fn new(shared: Arc<Shared<G>>) -> Self {
        shared.sockets.send_modify(|open| *open += 1);
        Open(shared)
    }
}

impl<G> Drop for Open<G> {
    fn drop(&mut self) {
        self.0.sockets.send_modify(|open| *open -= 1);
    }
}

/// How the conversation on a connection ended.
enum End {
    /// The server closes the connection, with this.
    Close(Close),
    /// The server closes the connection, with this, for what its frames were: they are not
    /// read any more, and more of them may still be on their way.
    Broken(Close),
    /// The client closed it, and is owed the answer to its close.
    Closed,
    /// The client is gone: there is nobody to say anything to.
    Gone,
}

/// One WebSocket, from the upgrade of its connection to its close.
async fn converse<G: Gate>(open: Open<G>, head: Parts, upgrading: OnUpgrade) {
    let shared = &*open.0;
    // What serves the connection does not let it be upgraded, or the client went away.
    let Ok(upgraded) = upgrading.await else { return };
    let config = WebSocketConfig::default().max_message_size(Some(shared.message)).max_frame_size(Some(shared.message));
    let mut wire = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
    let frame = |close: Close| Some(CloseFrame { code: CloseCode::from(close.code), reason: close.reason.into() });
    let (close, broken) = match contained(talk(shared, &head, &mut wire)).await {
        Ok(End::Close(close)) => (frame(close), false),
        Ok(End::Broken(close)) => (frame(close), true),
        Ok(End::Closed) => (None, false),
        Ok(End::Gone) => return,
        Err(_) => (Some(CloseFrame { code: CloseCode::Error, reason: "Internal error".into() }), false),
    };
    // A close is answered with a close, whoever says it first. The answer to the client's is
    // there already, with what frames the connection, and goes out when that is next asked
    // to send. Then what the client still sends is read, until it ends the connection: one
    // that takes too long over it is not waited for.
    let _ = timeout(FAREWELL, async {
        let said = match close {
            Some(close) => wire.close(Some(close)).await,
            None => wire.flush().await,
        };
        if said.is_ok() {
            // Until the client has answered. Then the connection is the server's to end.
            while let Some(Ok(_)) = wire.next().await {}
            // Where the frames gave up, on a message that is too long say, more of it may
            // still be on its way. A connection that is closed with bytes unread is reset,
            // and the client may lose the close with it. So the server ends its own half,
            // which is the end that a client waits for once it has heard a close, and reads
            // what still comes, as bytes, until the client ends its half or the time for all
            // this is over.
            if broken {
                let _ = wire.get_mut().shutdown().await;
                let mut rest = [0; 4096];
                while wire.get_mut().read(&mut rest).await.is_ok_and(|read| read > 0) {}
            }
        }
    })
    .await;
}

/// Sends one message. The client is gone if it could not be sent, and taken for gone if it
/// did not take the message in the time that a connection may be silent for.
async fn send(wire: &mut WebSocket, message: Message, patience: Duration) -> Result<(), End> {
    match timeout(patience, wire.send(message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(End::Gone),
    }
}

/// What one message of the client's is, as far as that is for the frames to say: its text, or
/// how the connection ends with it. Nothing for a frame that carries no message.
fn text(message: Option<Result<Message, WebSocketError>>) -> Result<Option<Message>, End> {
    match message {
        Some(Ok(message @ Message::Text(_))) => Ok(Some(message)),
        Some(Ok(Message::Binary(_))) => Err(End::Close(Close::binary())),
        Some(Ok(Message::Close(_))) => Err(End::Closed),
        // A ping is answered by what frames the connection, and a pong says only that the
        // client is there.
        Some(Ok(_)) => Ok(None),
        // What the frames themselves have a code for.
        Some(Err(WebSocketError::Capacity(_))) => Err(End::Broken(Close { code: 1009, reason: "Message too big".to_owned() })),
        Some(Err(WebSocketError::Utf8(_))) => Err(End::Broken(Close { code: 1007, reason: "Invalid frame payload data".to_owned() })),
        Some(Err(WebSocketError::Protocol(_))) => Err(End::Broken(Close { code: 1002, reason: "Protocol error".to_owned() })),
        // The connection is broken, or has ended.
        Some(Err(_)) | None => Err(End::Gone),
    }
}

/// What a connection is closed with when the server winds down.
fn going_away() -> Close {
    Close { code: 1001, reason: "Going away".to_owned() }
}

/// Speaks with the client for as long as the connection lasts, and says how it ended.
async fn talk<G: Gate>(shared: &Shared<G>, head: &Parts, wire: &mut WebSocket) -> End {
    match conversation(shared, head, wire).await {
        Err(end) => end,
        Ok(never) => match never {},
    }
}

/// The conversation, which goes on until it ends: with a close, or with the client gone.
async fn conversation<G: Gate>(shared: &Shared<G>, head: &Parts, wire: &mut WebSocket) -> Result<Infallible, End> {
    let mut down = shared.down.subscribe();
    let admission = match timeout(shared.hello, greet(shared, head, wire, &mut down)).await {
        Ok(admitted) => admitted?,
        Err(_) => return Err(End::Close(Close::init_timeout())),
    };
    let context = admission.context;
    let mut request = EngineRequest::new(&context).budget(admission.budget.unwrap_or(shared.budget)).patient();
    request.observer = admission.observer.as_deref();
    let mut socket = Socket::new(&shared.endpoint, request).time(admission.time.unwrap_or(shared.time)).limit(shared.operations);
    let mut winding_down = false;
    // Whether a ping went out that nothing has come back after.
    let mut unanswered = false;
    let mut beat = pin!(sleep(shared.keep_alive));
    loop {
        // One thing that is there to be sent goes out before anything more is read, and one
        // thing is read before the next goes out. So a client that sends without a pause is
        // answered as it goes, and what it is owed does not pile up here; and one that is sent
        // a great deal is still heard when it says that it has had enough.
        match contained(unconstrained(socket.next())).now_or_never() {
            // The operation that panicked has ended, and the next turn says so to its client.
            Some(Err(_)) => continue,
            Some(Ok(said)) => deliver(shared, &context, wire, said).await?,
            None => {}
        }
        // Looked at here, and not only waited for below: where there is always something to
        // read, nothing below it gets its turn. After what was there to be sent: an answer
        // that came in time is not cut short.
        if socket.deadline().is_some_and(|deadline| deadline <= Instant::now()) {
            socket.expire(Instant::now());
        }
        let deadline = socket.deadline().map(tokio::time::Instant::from_std);
        tokio::select! {
            biased;
            // The subscriptions are let go, and what has one answer goes on to it. Then the socket
            // says that the connection is to be closed.
            () = wound_down(&mut down), if !winding_down => {
                winding_down = true;
                socket.wind_down();
            }
            message = wire.next() => {
                unanswered = false;
                if let Some(Message::Text(text)) = text(message)? {
                    socket.receive(text.as_str());
                }
            }
            // A frame of the WebSocket, and no message of the protocol: a browser answers it
            // without its page knowing. Whoever is there has answered the one before, or has
            // said something else since. It comes after what is read, so that an answer which
            // has arrived is seen before it is missed, and before what is sent, which a
            // subscription with always another event would keep it behind for ever.
            () = &mut beat => {
                if unanswered {
                    return Err(End::Gone);
                }
                send(wire, Message::Ping(Bytes::new()), shared.keep_alive).await?;
                unanswered = true;
                beat.set(sleep(shared.keep_alive));
            }
            said = contained(unconstrained(socket.next())) => {
                // If an operation panicked, the next turn says so to its client.
                if let Ok(said) = said {
                    deliver(shared, &context, wire, said).await?;
                }
            }
            () = at(deadline) => socket.expire(Instant::now()),
        }
    }
}

/// Sends what the socket says is to be sent, and tells the gate of the reply that it carries,
/// if it carries one.
async fn deliver<G: Gate>(shared: &Shared<G>, context: &Context, wire: &mut WebSocket, (frame, reply): (Frame, Option<Reply>)) -> Result<(), End> {
    if let Some(reply) = &reply {
        shared.gate.replied(context, reply);
    }
    match frame {
        Frame::Text(text) => send(wire, Message::text(text), shared.keep_alive).await,
        Frame::Close(close) => Err(End::Close(close)),
    }
}

/// Waits for the client to start the connection, and asks the gate whether it is let in.
async fn greet<G: Gate>(shared: &Shared<G>, head: &Parts, wire: &mut WebSocket, down: &mut watch::Receiver<bool>) -> Result<Admission, End> {
    loop {
        let message = tokio::select! {
            biased;
            () = wound_down(down) => return Err(End::Close(going_away())),
            message = wire.next() => message,
        };
        let Some(Message::Text(text)) = text(message)? else { continue };
        match Socket::hello(text.as_str()).map_err(End::Close)? {
            Hello::Init(payload) => return admitted(shared, head, &payload, wire, down).await,
            // All of this has the time that a connection has to start in.
            Hello::Ping => send(wire, Message::text(Socket::PONG), shared.hello).await?,
            Hello::Pong => {}
        }
    }
}

/// Asks the gate whether the client is let in, and hears the client meanwhile: one that asks
/// for an operation before it was let in is closed for it, and for one that has gone the gate
/// has nothing more to say.
async fn admitted<G: Gate>(shared: &Shared<G>, head: &Parts, payload: &Value, wire: &mut WebSocket, down: &mut watch::Receiver<bool>) -> Result<Admission, End> {
    let mut asking = pin!(shared.gate.admit_socket(head, payload));
    loop {
        let message = tokio::select! {
            biased;
            admitted = &mut asking => return admitted.map_err(End::Close),
            () = wound_down(down) => return Err(End::Close(going_away())),
            message = wire.next() => message,
        };
        let Some(Message::Text(text)) = text(message)? else { continue };
        match Socket::hello(text.as_str()).map_err(End::Close)? {
            Hello::Init(_) => return Err(End::Close(Close::init_twice())),
            Hello::Ping => send(wire, Message::text(Socket::PONG), shared.hello).await?,
            Hello::Pong => {}
        }
    }
}
