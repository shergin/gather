//! What is said on a WebSocket, by a real client over a real socket.

mod serve_kit;
mod wire_kit;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use http::{Response, StatusCode};
use manifold::{Budget, Context, Value};
use manifold_server::{Admission, Body, Close, Gate, Handler, HandlerBuilder};
use serve_kit::{Door, Hub, Kit, Viewer, endpoint, listen, ms, viewer};
use tokio::io::AsyncWriteExt;
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use wire_kit::{ACK, Client, GONE, INIT, PING, PONG, Served, complete, connect, data, handshake, heard, open, open_with, serve, subscribe};

const HELLO: &str = r#"{"hello":"hello, world"}"#;
const BINARY: &str = "4400: a message of this protocol is text, and a binary one was sent";

// ---- The protocol -----------------------------------------------------------------------

#[tokio::test]
async fn a_subscription_has_its_events_and_its_end() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    for number in 1..=2 {
        kit.hub.send("a", number);
        assert_eq!(client.hear().await, heard("1", number));
    }
    kit.hub.end("a");
    assert_eq!(client.hear().await, complete("1"));
}

#[tokio::test]
async fn a_query_and_a_mutation_have_one_answer() {
    let served = Kit::new().serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("q", "{ hello }")).await;
    assert_eq!(client.hear_all(2).await, [data("q", HELLO), complete("q")]);
    client.say(&subscribe("m", "mutation { add(by: 4) }")).await;
    assert_eq!(client.hear_all(2).await, [data("m", r#"{"add":4}"#), complete("m")]);
}

#[tokio::test]
async fn an_operation_that_is_refused_has_an_error() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "{ nothing }")).await;
    let error = client.hear().await;
    assert!(error.starts_with(r#"{"id":"1","type":"error","payload":[{"message":"#), "{error}");
    // The id is free again, and the connection goes on.
    client.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(client.hear_all(2).await, [data("1", HELLO), complete("1")]);
}

#[tokio::test]
async fn a_client_ends_an_operation() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    client.say(&complete("1")).await;
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    // Nothing more is said of it.
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_ping_is_answered_before_and_after_the_connection_is_acknowledged() {
    let served = Kit::new().serve().await;
    let mut client = open(served.address).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
    client.say(PONG).await;
    client.say(INIT).await;
    assert_eq!(client.hear().await, ACK);
    client.say(PONG).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_ping_frame_is_answered_with_a_pong_frame() {
    let served = Kit::new().serve().await;
    let mut client = open(served.address).await;
    client.send(Message::Ping("one".into())).await;
    assert_eq!(client.frame().await.unwrap().unwrap(), Message::Pong("one".into()));
    client.say(INIT).await;
    assert_eq!(client.hear().await, ACK);
    client.send(Message::Ping("two".into())).await;
    assert_eq!(client.frame().await.unwrap().unwrap(), Message::Pong("two".into()));
}

#[tokio::test]
async fn what_is_not_of_the_protocol_closes_the_connection() {
    let served = Kit::new().serve().await;
    for (message, close) in [(INIT, "4429: Too many initialisation requests"), (r#"{"type":"stop"}"#, "4400: `stop` is not a message that a client sends")] {
        let mut client = connect(served.address).await;
        client.say(message).await;
        assert_eq!(client.hear_all(2).await, [close, GONE]);
    }
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    client.say(&subscribe("1", &listen("a"))).await;
    assert_eq!(client.hear().await, "4409: Subscriber for 1 already exists");
}

// ---- The start of a connection ----------------------------------------------------------

#[tokio::test]
async fn a_connection_that_says_nothing_is_closed() {
    let served = Kit::built(|handler| handler.hello(ms(200))).serve().await;
    let start = Instant::now();
    let mut client = open(served.address).await;
    // What is no `connection_init` does not give it more time.
    client.say(PING).await;
    assert_eq!(client.hear_all(3).await, [PONG, "4408: Connection initialisation timeout", GONE]);
    assert!(start.elapsed() >= ms(200));
}

#[tokio::test]
async fn a_gate_that_does_not_answer_a_connection_in_time_is_given_up() {
    let kit = Kit::with(Door::new().greeting(|_, _| std::future::pending()), |handler| handler.hello(ms(200)));
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    assert_eq!(client.hear().await, "4408: Connection initialisation timeout");
}

/// A gate that is asked and has not answered yet, and a client whose `connection_init` it has. The
/// gate answers when `a` has a number.
async fn being_asked(kit: &mut Option<Kit>, more: impl FnOnce(HandlerBuilder<Door>) -> HandlerBuilder<Door>) -> (Served, Client) {
    let hub = Hub::default();
    let asked = hub.clone();
    let door = Door::new().greeting(move |_, _| {
        let hub = asked.clone();
        async move {
            hub.number("a").await;
            Ok(viewer("Ada"))
        }
    });
    let kit = kit.insert(Kit { hub, ..Kit::with(door, more) });
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    (served, client)
}

/// The client is not in yet, and asks for what only one that is may ask for. It is closed for it at
/// once, and the gate is not asked any more.
#[tokio::test]
async fn a_client_that_does_not_wait_for_the_gate_is_closed() {
    for (text, close) in [
        (INIT.to_owned(), "4429: Too many initialisation requests"),
        (r#"{"type":"connection_init","payload":{"token":"another"}}"#.to_owned(), "4429: Too many initialisation requests"),
        (subscribe("1", "{ hello }"), "4401: Unauthorized"),
        (subscribe("1", &listen("b")), "4401: Unauthorized"),
        (complete("1"), "4400: `complete` is not a message to start a connection with"),
        ("{}".to_owned(), "4400: the message has no `type`, which is a string"),
    ] {
        let mut kit = None;
        let (_served, mut client) = being_asked(&mut kit, |handler| handler.hello(ms(3_600_000))).await;
        client.say(&text).await;
        assert_eq!(client.hear_all(2).await, [close, GONE], "{text}");
        let kit = kit.unwrap();
        kit.hub.until("a", |channel| channel.dropped == 1).await;
        assert_eq!((kit.hub.taken("a"), kit.replies()), (0, vec![]), "{text}");
        wire_kit::soon(kit.handler.idle()).await;
    }
    let mut kit = None;
    let (_served, mut client) = being_asked(&mut kit, |handler| handler.hello(ms(3_600_000))).await;
    client.send(Message::binary(PING)).await;
    assert_eq!(client.hear().await, BINARY);
}

/// Of either kind, and as many as it sends. They give it no more time.
#[tokio::test]
async fn a_ping_is_answered_while_the_gate_is_asked() {
    let mut kit = None;
    let (_served, mut client) = being_asked(&mut kit, |handler| handler.hello(ms(3_600_000))).await;
    for _ in 0..3 {
        client.say(PING).await;
        client.say(PONG).await;
        assert_eq!(client.hear().await, PONG);
        client.send(Message::Ping("one".into())).await;
        assert_eq!(client.frame().await.unwrap().unwrap(), Message::Pong("one".into()));
    }
    // Then it is let in, and whatever it asks for is answered.
    kit.as_ref().unwrap().hub.send("a", 1);
    assert_eq!(client.hear().await, ACK);
    client.say(&subscribe("1", "{ viewer }")).await;
    assert_eq!(client.hear_all(2).await, [data("1", r#"{"viewer":"Ada"}"#), complete("1")]);

    let mut kit = None;
    let start = Instant::now();
    let (_served, mut client) = being_asked(&mut kit, |handler| handler.hello(ms(300))).await;
    let close = loop {
        client.say(PING).await;
        let text = client.hear().await;
        if text != PONG {
            break text;
        }
        sleep(ms(20)).await;
    };
    assert_eq!((&*close, start.elapsed() >= ms(300)), ("4408: Connection initialisation timeout", true));
}

/// The gate is not left to ask its database for somebody who has gone.
#[tokio::test]
async fn a_client_that_goes_while_the_gate_is_asked_is_noticed() {
    for closes in [true, false] {
        let mut kit = None;
        let (_served, mut client) = being_asked(&mut kit, |handler| handler.hello(ms(3_600_000))).await;
        let kit = kit.unwrap();
        if closes {
            client.send(Message::Close(Some(CloseFrame { code: 1000.into(), reason: "done".into() }))).await;
            assert_eq!(client.hear().await, "1000: done");
        }
        drop(client);
        kit.hub.until("a", |channel| channel.dropped == 1).await;
        wire_kit::soon(kit.handler.idle()).await;
    }
}

#[tokio::test]
async fn a_connection_that_was_acknowledged_is_not_held_to_the_time_for_that() {
    let served = Kit::built(|handler| handler.hello(ms(400))).serve().await;
    let mut client = connect(served.address).await;
    sleep(ms(500)).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_subscribe_before_connection_init_is_not_authorized() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    assert_eq!(client.hear().await, "4401: Unauthorized");
    assert_eq!(kit.hub.opened("a"), 0);
}

#[tokio::test]
async fn a_binary_message_closes_the_connection() {
    let served = Kit::new().serve().await;
    let mut client = open(served.address).await;
    client.send(Message::binary(INIT)).await;
    assert_eq!(client.hear().await, BINARY);
    let mut client = connect(served.address).await;
    client.send(Message::binary(PING)).await;
    assert_eq!(client.hear().await, BINARY);
}

// ---- The gate ---------------------------------------------------------------------------

/// Lets nobody in, and says nothing of a WebSocket.
struct Shut;

impl Gate for Shut {
    async fn admit(&self, _head: &http::request::Parts) -> Result<Admission, Response<Body>> {
        let mut refusal = Response::new(Body::from("no"));
        *refusal.status_mut() = StatusCode::UNAUTHORIZED;
        Err(refusal)
    }
}

/// Lets in whoever says so in a header.
struct Ajar;

impl Gate for Ajar {
    async fn admit(&self, head: &http::request::Parts) -> Result<Admission, Response<Body>> {
        head.headers.get("x-name").map(|name| viewer(name.to_str().unwrap())).ok_or_else(Response::default)
    }
}

#[tokio::test]
async fn a_gate_that_lets_nobody_in_forbids_a_connection() {
    let served = serve(&Handler::builder(endpoint().0).gate(Shut).build()).await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    assert_eq!(client.hear_all(2).await, ["4403: Forbidden", GONE]);
}

#[tokio::test]
async fn a_connection_is_let_in_if_a_request_with_its_head_is() {
    let served = serve(&Handler::builder(endpoint().0).gate(Ajar).build()).await;
    let mut request = handshake();
    request.headers_mut().insert("x-name", "Ada".parse().unwrap());
    let mut client = open_with(served.address, request).await.0;
    client.say(INIT).await;
    client.say(&subscribe("1", "{ viewer }")).await;
    assert_eq!(client.hear_all(2).await, [ACK.to_owned(), data("1", r#"{"viewer":"Ada"}"#)]);
}

#[tokio::test]
async fn a_gate_closes_a_connection_with_what_it_likes() {
    let door = Door::new().greeting(|_, _| async { Err(Close { code: 4999, reason: "not today".to_owned() }) });
    let served = Kit::with(door, |handler| handler).serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    assert_eq!(client.hear().await, "4999: not today");
}

#[tokio::test]
async fn the_gate_sees_the_payload_and_the_head_of_the_handshake() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let door = Door::new().greeting({
        let seen = seen.clone();
        move |head, payload| {
            let origin = head.headers["origin"].to_str().unwrap().to_owned();
            seen.lock().unwrap().push((origin, head.uri.to_string(), payload.clone()));
            async { Ok(viewer("Ada")) }
        }
    });
    let served = Kit::with(door, |handler| handler).serve().await;
    for payload in [r#","payload":{"token": "t"}"#, r#","payload":null"#, ""] {
        let mut request = handshake();
        request.headers_mut().insert("origin", "https://example.test".parse().unwrap());
        *request.uri_mut() = "ws://localhost/graphql?from=test".parse().unwrap();
        let mut client = open_with(served.address, request).await.0;
        client.say(&format!(r#"{{"type":"connection_init"{payload}}}"#)).await;
        client.say(&subscribe("1", "{ viewer }")).await;
        assert_eq!(client.hear_all(2).await, [ACK.to_owned(), data("1", r#"{"viewer":"Ada"}"#)]);
    }
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|(origin, uri, _)| origin == "https://example.test" && uri == "/graphql?from=test"), "{seen:?}");
    assert_eq!(seen.iter().map(|(.., payload)| payload.is_null()).collect::<Vec<_>>(), [false, true, true]);
    assert_eq!(seen.iter().map(|(.., payload)| payload.get("token").and_then(Value::as_str)).collect::<Vec<_>>(), [Some("t"), None, None]);
}

#[tokio::test]
async fn the_gate_is_told_of_each_next_and_each_error() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut request = handshake();
    request.headers_mut().insert("authorization", "Ada".parse().unwrap());
    let mut client = open_with(served.address, request).await.0;
    client.say(INIT).await;
    client.say(PING).await;
    assert_eq!(client.hear_all(2).await, [ACK, PONG]);
    client.say(&subscribe("1", "subscription { count(to: 2) }")).await;
    assert_eq!(client.hear_all(3).await[2], complete("1"));
    client.say(&subscribe("2", "{ nothing }")).await;
    client.hear().await;
    let replies = kit.replies();
    assert_eq!(replies[..2], [r#"Ada: {"data":{"count":1}}"#, r#"Ada: {"data":{"count":2}}"#]);
    assert!(replies[2].starts_with(r#"Ada: {"errors":["#), "{}", replies[2]);
    assert_eq!(replies.len(), 3);
}

#[tokio::test]
async fn a_connection_has_the_budget_of_its_admission_or_the_handlers() {
    let small = Budget { bytes: 10, ..Budget::UNLIMITED };
    let free = Door::new().greeting(move |_, _| async { Ok(viewer("Ada").budget(Budget::UNLIMITED)) });
    for (door, cut) in [(Door::new(), true), (free, false)] {
        let served = Kit::with(door, |handler| handler.budget(small)).serve().await;
        let mut client = connect(served.address).await;
        client.say(&subscribe("1", "{ hello }")).await;
        let answer = client.hear().await;
        assert_eq!(answer.ends_with(r#""data":null}}"#), cut, "{answer}");
    }
}

// ---- Bounds -----------------------------------------------------------------------------

#[tokio::test]
async fn a_message_may_be_as_long_as_the_bound_and_no_longer() {
    let served = Kit::built(|handler| handler.message(200)).serve().await;
    let padded = |length: usize| PING.to_owned() + &" ".repeat(length - PING.len());
    let mut client = connect(served.address).await;
    client.say(&padded(200)).await;
    assert_eq!(client.hear().await, PONG);
    client.say(&padded(201)).await;
    assert_eq!(client.hear().await, "1009: Message too big");

    // And before the connection is acknowledged.
    let mut client = open(served.address).await;
    client.say(&padded(201)).await;
    assert_eq!(client.hear().await, "1009: Message too big");
}

#[tokio::test]
async fn a_message_in_several_frames_is_held_to_the_bound_as_one() {
    use tokio_tungstenite::tungstenite::protocol::frame::Frame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
    let served = Kit::built(|handler| handler.message(200)).serve().await;
    let mut client = connect(served.address).await;
    let mut pieces = async |second: usize| {
        client.send(Message::Frame(Frame::message(PING, OpCode::Data(Data::Text), false))).await;
        client.send(Message::Frame(Frame::message(" ".repeat(second), OpCode::Data(Data::Continue), true))).await;
        client.hear().await
    };
    assert_eq!(pieces(200 - PING.len()).await, PONG);
    assert_eq!(pieces(201 - PING.len()).await, "1009: Message too big");
}

#[tokio::test]
async fn a_message_may_be_a_mebibyte_unless_the_handler_says_otherwise() {
    let served = Kit::new().serve().await;
    let mut client = connect(served.address).await;
    client.say(&(PING.to_owned() + &" ".repeat((1 << 20) - PING.len()))).await;
    assert_eq!(client.hear().await, PONG);
    // The head of a frame that says it is a byte longer, which is as far as it is read.
    let mut head = vec![0x81, 0xff];
    head.extend(((1_u64 << 20) + 1).to_be_bytes());
    head.extend([0; 4]);
    client.0.get_mut().write_all(&head).await.unwrap();
    assert_eq!(client.hear().await, "1009: Message too big");
}

#[tokio::test]
async fn one_operation_too_many_is_refused() {
    let kit = Kit::built(|handler| handler.operations(2));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    client.say(&subscribe("2", &listen("b"))).await;
    client.say(&subscribe("3", &listen("c"))).await;
    let error = client.hear().await;
    assert!(error.starts_with(r#"{"id":"3","type":"error","payload":[{"message":"this connection runs as many operations at once as it may, which is 2"#), "{error}");
    kit.hub.send("b", 1);
    assert_eq!(client.hear().await, heard("2", 1));
    // One that ends makes room.
    client.say(&complete("1")).await;
    client.say(&subscribe("3", &listen("c"))).await;
    kit.hub.send("c", 2);
    assert_eq!(client.hear().await, heard("3", 2));
    assert_eq!((kit.hub.opened("c"), kit.hub.dropped("a")), (1, 1));
}

#[tokio::test]
async fn a_connection_runs_a_hundred_operations_unless_the_handler_says_otherwise() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    for id in 0..=100 {
        client.say(&subscribe(&id.to_string(), &listen("a"))).await;
    }
    assert!(client.hear().await.starts_with(r#"{"id":"100","type":"error""#));
    assert_eq!(kit.hub.opened("a"), 100);
}

#[tokio::test]
async fn an_operation_that_takes_too_long_is_stopped_and_the_others_go_on() {
    // No ping wakes the connection in the meantime.
    let kit = Kit::built(|handler| handler.time(ms(200)).keep_alive(ms(3_600_000)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("s", &listen("a"))).await;
    client.say(&subscribe("q", r#"{ hello wait(on: "never") }"#)).await;
    let answer = client.hear().await;
    assert!(answer.starts_with(r#"{"id":"q","type":"next","payload":{"errors":["#) && answer.ends_with(r#""data":{"hello":"hello, world","wait":null}}}"#), "{answer}");
    assert_eq!(client.hear().await, complete("q"));
    assert_eq!(kit.hub.dropped("never"), 1);
    // A subscription that does not open is refused, and one that has opened is not held to it.
    client.say(&subscribe("l", r#"subscription { later(to: "b") }"#)).await;
    assert!(client.hear().await.starts_with(r#"{"id":"l","type":"error""#));
    kit.hub.send("a", 1);
    assert_eq!(client.hear().await, heard("s", 1));
}

#[tokio::test]
async fn the_time_of_an_operation_is_that_of_the_admission_if_it_says_one() {
    let door = Door::new().greeting(|_, _| async { Ok(viewer("Ada").time(ms(100))) });
    let served = Kit::with(door, |handler| handler.time(ms(3_600_000))).serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"{ wait(on: "never") }"#)).await;
    assert!(client.hear().await.ends_with(r#""data":{"wait":null}}}"#));
}

// ---- A quiet connection, and one that ends ----------------------------------------------

#[tokio::test]
async fn a_quiet_connection_is_sent_pings() {
    let served = Kit::built(|handler| handler.keep_alive(ms(100))).serve().await;
    let mut client = connect(served.address).await;
    let start = Instant::now();
    for _ in 0..3 {
        assert_eq!(client.frame().await.unwrap().unwrap(), Message::Ping(Default::default()));
    }
    assert!(start.elapsed() >= ms(200), "{:?}", start.elapsed());
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_client_that_goes_without_a_word_ends_its_operations() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    drop(client);
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    wire_kit::soon(kit.handler.idle()).await;
}

#[tokio::test]
async fn a_client_that_closes_ends_its_operations() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    client.send(Message::Close(Some(CloseFrame { code: 1000.into(), reason: "done".into() }))).await;
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    wire_kit::soon(kit.handler.idle()).await;
}

#[tokio::test]
async fn a_client_that_closes_is_answered_with_a_close() {
    let served = Kit::new().serve().await;
    for acknowledged in [true, false] {
        let mut client = if acknowledged { connect(served.address).await } else { open(served.address).await };
        let start = Instant::now();
        client.send(Message::Close(Some(CloseFrame { code: 1000.into(), reason: "done".into() }))).await;
        assert_eq!(client.hear().await, "1000: done", "acknowledged: {acknowledged}");
        // The server ends the connection, as is its part, and does so at once.
        assert!(client.frame().await.is_none());
        assert!(start.elapsed() < ms(4_000), "{:?}", start.elapsed());
    }
}

#[tokio::test]
async fn a_client_is_heard_while_a_source_always_has_an_event() {
    let served = Kit::new().serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "subscription { always(say: 4) }")).await;
    assert_eq!(client.hear().await, data("1", r#"{"always":4}"#));
    client.say(&complete("1")).await;
    client.say(PING).await;
    let listening = async { while client.hear().await != PONG {} };
    assert!(tokio::time::timeout(ms(5_000), listening).await.is_ok(), "the client was not heard");
}

#[tokio::test]
async fn a_handler_with_a_context_for_a_gate_lets_every_connection_in() {
    let served = serve(&Handler::builder(endpoint().0).gate(Context::new().with(Viewer("everyone".to_owned()))).build()).await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "{ viewer }")).await;
    assert_eq!(client.hear().await, data("1", r#"{"viewer":"everyone"}"#));
}

#[tokio::test]
async fn a_payload_that_nests_too_deep_closes_the_connection() {
    let door = Door::new().greeting(|_, _| async { panic!("the gate is not asked") });
    let served = Kit::with(door, |handler| handler).serve().await;
    let mut client = open(served.address).await;
    let depth = Value::MAX_DEPTH + 1;
    client.say(&format!(r#"{{"type":"connection_init","payload":{{"a":{}{}}}}}"#, "[".repeat(depth), "]".repeat(depth))).await;
    let close = client.hear().await;
    assert!(close.starts_with("4400: in the `payload` of `connection_init`, "), "{close}");
}

#[tokio::test]
async fn the_gate_is_not_told_of_an_operation_too_many() {
    let kit = Kit::built(|handler| handler.operations(0));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "{ hello }")).await;
    assert!(client.hear().await.starts_with(r#"{"id":"1","type":"error""#));
    assert!(kit.replies().is_empty());
}
