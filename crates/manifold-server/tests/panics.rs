//! A panic ends the request that it happened in, and nothing else: over a WebSocket the operation,
//! if it is one's.

mod serve_kit;
mod wire_kit;

use http_body::Body as _;
use manifold_server::{Admission, Endpoint, Handler, Panic};
use serve_kit::{Door, Kit, Pieces, endpoint, events, listen, ms, next, post, soon, tick};
use wire_kit::{ACK, AWAY, Client, GONE, INIT, PANICKED, PING, PONG, complete, connect, data, heard, one, open, serve, subscribe};

const FAILED: &str = "the server failed to answer this request";
const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

#[tokio::test]
async fn a_resolver_that_panics_is_answered_with_500() {
    let kit = Kit::new();
    kit.ask(post("{ hello panics }")).await.says(500, FAILED);
    assert!(kit.replies().is_empty());
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_context_without_what_a_resolver_reads_is_answered_with_500() {
    let kit = Kit::with(Door::new().admitting(|_| async { Ok(Admission::default()) }), |handler| handler);
    kit.ask(post("{ viewer }")).await.says(500, FAILED);
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_gate_that_panics_is_answered_with_500() {
    let door = Door::new().admitting(|head| {
        let wrong = head.headers.contains_key("x-wrong");
        async move {
            assert!(!wrong, "a gate of the tests panics");
            Ok(Admission::default())
        }
    });
    let kit = Kit::with(door, |handler| handler);
    let mut request = post("{ hello }");
    request.headers_mut().insert("x-wrong", "yes".parse().unwrap());
    kit.ask(request).await.says(500, FAILED);
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_gate_that_panics_at_a_reply_is_answered_with_500() {
    let kit = Kit::with(Door::new().replying(|| panic!("a gate of the tests panics")), |handler| handler);
    kit.ask(post("{ hello }")).await.says(500, FAILED);
}

#[tokio::test]
async fn a_panic_in_the_middle_of_a_stream_breaks_it_off() {
    let kit = Kit::new();
    let mut pieces = kit.stream(r#"subscription { listen(to: "a") { lucky } }"#).await;
    for number in [12, 13, 14] {
        kit.hub.send("a", number);
    }
    assert_eq!(pieces.take().await, Ok(Some(next(r#"{"data":{"listen":{"lucky":12}}}"#))));
    assert_eq!(pieces.take().await, Err(Panic));
    // The source is dropped there and then, and not when the body is.
    assert_eq!((kit.hub.taken("a"), kit.hub.dropped("a")), (2, 1));
    assert!(pieces.0.is_end_stream());
    assert_eq!(pieces.take().await, Ok(None));
    assert_eq!(Panic.to_string(), "the request panicked");

    let mut pieces = kit.stream(&listen("b")).await;
    kit.hub.send("b", 1);
    assert_eq!(pieces.next().await, tick(1));
}

#[tokio::test]
async fn a_gate_that_panics_at_a_reply_breaks_a_stream_off() {
    let kit = Kit::with(Door::new().replying(|| panic!("a gate of the tests panics")), |handler| handler);
    let mut pieces = Pieces::of(soon(kit.handler.handle(events("subscription { count(to: 2) }"))).await);
    assert_eq!(pieces.take().await, Err(Panic));
    assert_eq!(pieces.take().await, Ok(None));
}

// ---- An operation of a WebSocket --------------------------------------------------------

/// What a client is told of an operation that panicked.
fn failed(id: &str) -> String {
    format!(r#"{{"id":"{id}","type":"error","payload":[{{"message":"the server failed to answer this operation"}}]}}"#)
}

fn hello(id: &str) -> [String; 2] {
    [data(id, r#"{"hello":"hello, world"}"#), complete(id)]
}

/// The connection is there, and has nothing more to say.
async fn is_quiet(client: &mut Client) {
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

/// Wherever it panics, when it is first asked and later: a query, the opening of a subscription, and
/// the answer to an event of one that goes on. The others of the connection go on, and its id is
/// free.
#[tokio::test]
async fn an_operation_that_panics_ends_by_itself() {
    for (document, number) in [
        ("{ hello panics }", None),
        (r#"{ hello panics(after: "p") }"#, Some(1)),
        ("subscription { panics }", None),
        (r#"subscription { panics(after: "p") }"#, Some(1)),
        (r#"subscription { listen(to: "p") { lucky } }"#, Some(13)),
    ] {
        // No ping wakes the connection in the meantime.
        let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
        let served = kit.serve().await;
        let (mut client, mut other) = (connect(served.address).await, connect(served.address).await);
        client.say(&subscribe("q", r#"{ wait(on: "q") }"#)).await;
        client.say(&subscribe("1", document)).await;
        client.say(&subscribe("s", &listen("s"))).await;
        kit.hub.until("s", |channel| channel.opened == 1).await;
        other.say(&subscribe("1", &listen("o"))).await;
        if let Some(number) = number {
            kit.hub.until("p", |channel| channel.opened == 1).await;
            kit.hub.send("p", number);
        }
        assert_eq!(client.hear().await, failed("1"), "{document}");
        // The gate has nothing to bill.
        assert_eq!(kit.replies(), [""; 0], "{document}");

        client.say(&subscribe("1", "{ hello }")).await;
        assert_eq!(client.hear_all(2).await, hello("1"), "{document}");
        for number in [1, 2] {
            kit.hub.send("s", number);
            assert_eq!(client.hear().await, heard("s", number), "{document}");
        }
        kit.hub.send("q", 3);
        assert_eq!(client.hear_all(2).await, [data("q", r#"{"wait":3}"#), complete("q")], "{document}");
        is_quiet(&mut client).await;
        kit.hub.send("o", 4);
        assert_eq!(other.hear().await, heard("1", 4), "{document}");
        assert_eq!((kit.hub.dropped("p"), kit.replies().len()), (usize::from(number.is_some()), 5), "{document}");
    }
}

#[tokio::test]
async fn the_events_before_a_panic_are_answered() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    for number in [12, 13, 14] {
        kit.hub.send("a", number);
    }
    client.say(&subscribe("1", r#"subscription { listen(to: "a") { lucky } }"#)).await;
    assert_eq!(client.hear_all(2).await, [data("1", r#"{"listen":{"lucky":12}}"#), failed("1")]);
    is_quiet(&mut client).await;
    assert_eq!((kit.hub.taken("a"), kit.hub.dropped("a")), (2, 1));
    assert_eq!(kit.replies(), [r#"nobody: {"data":{"listen":{"lucky":12}}}"#]);
}

#[tokio::test]
async fn two_operations_that_panic_at_once_end_each_by_itself() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"{ panics(after: "a") }"#)).await;
    client.say(&subscribe("2", &listen("b"))).await;
    client.say(&subscribe("3", r#"subscription { panics(after: "a") }"#)).await;
    kit.hub.until("a", |channel| channel.opened == 2).await;
    [1, 2].iter().for_each(|number| kit.hub.send("a", *number));
    let mut told = client.hear_all(2).await;
    told.sort();
    assert_eq!(told, [failed("1"), failed("3")]);
    kit.hub.send("b", 1);
    assert_eq!(client.hear().await, heard("2", 1));
    is_quiet(&mut client).await;
}

/// Again and again, beside one that always has another event, and with room for no more than two.
#[tokio::test]
async fn an_operation_that_panics_gives_its_place_up() {
    let kit = Kit::built(|handler| handler.operations(2));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "subscription { always(say: 4) }")).await;
    for id in ["2", "2", "3"] {
        client.say(&subscribe(id, "{ panics }")).await;
        let told = soon(async {
            loop {
                let text = client.hear().await;
                if text != data("1", r#"{"always":4}"#) {
                    break text;
                }
            }
        })
        .await;
        assert_eq!(told, failed(id));
    }
}

/// The time of an operation that panicked stops nobody.
#[tokio::test]
async fn an_operation_that_panicked_has_no_time_left() {
    let kit = Kit::built(|handler| handler.time(ms(150)).keep_alive(ms(3_600_000)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    client.say(&subscribe("2", r#"{ panics(after: "b") }"#)).await;
    kit.hub.until("b", |channel| channel.opened == 1).await;
    kit.hub.send("b", 1);
    assert_eq!(client.hear().await, failed("2"));
    tokio::time::sleep(ms(300)).await;
    kit.hub.send("a", 1);
    assert_eq!(client.hear().await, heard("1", 1));
}

#[tokio::test]
async fn a_websocket_that_winds_down_goes_on_past_a_panic() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
    let mut served = kit.serve().await;
    let (mut client, mut other) = (connect(served.address).await, connect(served.address).await);
    client.say(&subscribe("1", r#"{ panics(after: "a") }"#)).await;
    client.say(&subscribe("2", r#"{ wait(on: "b") }"#)).await;
    other.say(&subscribe("1", r#"{ panics(after: "c") }"#)).await;
    for name in ["a", "b", "c"] {
        kit.hub.until(name, |channel| channel.opened == 1).await;
    }
    served.stop();
    ["a", "c"].iter().for_each(|name| kit.hub.send(name, 1));
    // The last that there was to wait for.
    assert_eq!(other.hear_all(3).await, [&failed("1"), AWAY, GONE]);
    assert_eq!(client.hear().await, failed("1"));
    kit.hub.send("b", 1);
    assert_eq!(client.hear_all(4).await, [&data("2", r#"{"wait":1}"#), &complete("2"), AWAY, GONE]);
    served.ended().await;
}

// ---- What is no operation's -------------------------------------------------------------

#[tokio::test]
async fn a_gate_that_panics_closes_the_websocket() {
    let greeting = Door::new().greeting(|_, _| async { panic!("a gate of the tests panics") });
    let kit = Kit::with(greeting, |handler| handler);
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    assert_eq!(client.hear_all(2).await, [PANICKED, GONE]);
    soon(kit.handler.idle()).await;

    let replying = Door::new().greeting(|_, _| async { Ok(Admission::default()) }).replying(|| panic!("a gate of the tests panics"));
    let kit = Kit::with(replying, |handler| handler);
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    client.say(&subscribe("1", &listen("a"))).await;
    client.say(&subscribe("2", "{ hello }")).await;
    assert_eq!(client.hear_all(3).await, [ACK, PANICKED, GONE]);
    // Everything else on it ends too, and nothing else of the server.
    kit.hub.until("a", |channel| channel.dropped == channel.opened).await;
    soon(kit.handler.idle()).await;
    one(served.address).await.ask(post("{ nothing }")).await.says(500, FAILED);
}

/// A handler for an endpoint that is changed like this.
fn handler(more: impl FnOnce(Endpoint) -> Endpoint) -> Handler {
    Handler::builder(more(endpoint().0)).build()
}

/// The function that finds documents is asked where the message is read.
#[tokio::test]
async fn a_function_for_documents_that_panics_closes_the_websocket() {
    let handler = handler(|endpoint| endpoint.documents(|_| panic!("a function of the tests panics")));
    let served = serve(&handler).await;
    let mut client = connect(served.address).await;
    client.say(r#"{"id":"1","type":"subscribe","payload":{"documentId":"a"}}"#).await;
    assert_eq!(client.hear_all(2).await, [PANICKED, GONE]);
    soon(handler.idle()).await;
}

#[tokio::test]
#[ignore = "the connection goes on, and the client has a `complete` and never the answer: `Socket::next` does not say that the panic was no operation's, and the host takes every one for an operation's"]
async fn a_function_for_extensions_that_panics_closes_the_websocket() {
    let handler = handler(|endpoint| endpoint.reply_extensions(|_, _| panic!("a function of the tests panics")));
    let served = serve(&handler).await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(client.hear().await, PANICKED);
    assert_eq!(client.hear().await, GONE);
    soon(handler.idle()).await;
}

/// The same function, where the answer is a response or an event.
#[tokio::test]
async fn a_function_for_extensions_that_panics_ends_its_request() {
    let handler = handler(|endpoint| endpoint.reply_extensions(|_, _| panic!("a function of the tests panics")));
    serve_kit::Whole::of(soon(handler.handle(post("{ hello }"))).await).await.says(500, FAILED);
    let mut pieces = Pieces::of(soon(handler.handle(events("subscription { count(to: 2) }"))).await);
    assert_eq!(pieces.take().await, Err(Panic));
    assert_eq!(pieces.take().await, Ok(None));
}
