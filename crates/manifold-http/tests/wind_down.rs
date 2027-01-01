//! A server that is to leave and is to cut nobody's answer short: what becomes of a connection
//! ([`Socket::wind_down`]) and of a stream of events ([`EventBody::wind_down`]). What has one answer
//! goes on to it. A subscription is let go, and its client is not told that it is over: it is not,
//! and a client asks for it again where it connects next.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use http_kit::{EVENTS, Woken, asking, block_on, post};
use manifold_engine::{Cut, Request, Stop};
use manifold_http::{Answer, EventBody, Frame, HttpRequest, Socket};
use manifold_plan::Reply;
use socket_kit::*;

/// What is said for a `wait` that is answered with `number`.
fn waited(id: &str, number: i32) -> [String; 2] {
    [data(id, &format!(r#"{{"wait":{number}}}"#)), complete(id)]
}

/// The same, as the last thing that a connection says.
fn waited_last(id: &str, number: i32) -> Vec<String> {
    [&waited(id, number)[..], &[AWAY.to_owned()]].concat()
}

// ---- What runs --------------------------------------------------------------------------

/// Each of them, however far it had come: whether it had opened or not, and whether it has an event
/// to answer. What they listened to is let go of, and all that is said is the close.
#[test]
fn every_subscription_is_let_go() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("idle", &listen("a")));
    socket.receive(&subscribe("event", &listen("b")));
    socket.receive(&subscribe("late", &opens("c")));
    socket.receive(&subscribe("opens", &opens("d")));
    socket.receive(&subscribe("between", &listen("e")));
    kit.hub.send("c", 0);
    kit.hub.send("e", 1);
    assert_eq!(said(&mut socket), [number("between", 1)]);
    kit.hub.send("b", 1);
    // These were never asked for anything.
    socket.receive(&subscribe("new", &listen("f")));
    socket.receive(&subscribe("new, opens", &opens("g")));
    assert_eq!(socket.operations(), 7);

    socket.wind_down();
    assert!(!socket.is_closed(), "until it was asked what it has");
    // One whose opening waits has nothing to go on to, and is gone at once.
    assert_eq!(kit.hub.listeners("d"), 0);
    let (frame, reply) = block_on(socket.next());
    assert_eq!((line(frame), reply.is_none()), (AWAY.to_owned(), true));
    assert_eq!((socket.operations(), socket.deadline(), socket.is_closed()), (0, None, true));
    assert_eq!((kit.hub.all_listeners(), kit.hub.opened("f"), kit.hub.opened("g")), (0, 0, 0));
}

/// What has one answer goes on to it, whether it waits, was answered already, or was never polled,
/// and what it does is done once. The connection is closed when the last of them has its answer.
#[test]
fn an_operation_with_one_answer_goes_on() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let mut socket = kit.connect();
    socket.receive(&subscribe("answered", "{ hello }"));
    assert_eq!(said_first(&mut socket, 1), [data("answered", HELLO)]);
    socket.receive(&subscribe("waits", &wait("a")));
    socket.receive(&subscribe("runs", "mutation { add(by: 1, turns: 9) then: add(by: 2, turns: 9) }"));
    socket.receive(&subscribe("ends", &listen("b")));
    assert_eq!(said_first(&mut socket, 1), [complete("answered")]);
    for _ in 0..3 {
        assert!(woken.poll_once(pin!(socket.next())).is_pending());
    }
    socket.receive(&subscribe("new", "{ hello }"));
    socket.receive(&subscribe("new, waits", &wait("c")));

    socket.wind_down();
    let all = said(&mut socket);
    assert_eq!(of("runs", &all), [data("runs", r#"{"add":1,"then":3}"#), complete("runs")]);
    assert_eq!(of("new", &all), [data("new", HELLO), complete("new")]);
    assert_eq!((all.len(), socket.operations(), kit.sum(), kit.hub.listeners("b")), (4, 2, 3, 0));
    // However long that takes, and with all that it waits for.
    for _ in 0..3 {
        assert_eq!((said(&mut socket), socket.is_closed()), (Vec::new(), false));
    }
    kit.hub.send("c", 1);
    assert_eq!(said(&mut socket), waited("new, waits", 1));
    kit.hub.send("a", 2);
    assert_eq!((said(&mut socket), socket.operations()), (waited_last("waits", 2), 0));
}

/// Its `complete` alone is left to say, and it says it.
#[test]
fn an_answer_that_was_sent_is_completed() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said_first(&mut socket, 1), [data("1", HELLO)]);
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations()), (vec![complete("1"), AWAY.to_owned()], 0));
}

/// The answer to an event is waited for however long it takes, and is sent with every field. The
/// event behind it is there already, and is not answered.
#[test]
fn the_answer_to_an_event_that_is_being_made() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number held(by: "b") slow(turns: 9) again: held(by: "c") } }"#));
    socket.receive(&subscribe("idle", &listen("d")));
    (1..3).for_each(|number| kit.hub.send("a", number));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    for _ in 0..3 {
        assert_eq!((said(&mut socket), socket.operations(), socket.is_closed()), (Vec::new(), 1, false));
    }
    kit.hub.send("b", 7);
    assert_eq!(said(&mut socket), [""; 0]);
    kit.hub.send("c", 8);
    let (frame, reply) = block_on(socket.next());
    assert_eq!(line(frame), data("1", r#"{"listen":{"number":1,"held":7,"slow":1,"again":8}}"#));
    assert!(matches!(reply, Some(Reply::Answered(response)) if response.cut.is_none() && response.errors.is_empty()));
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (vec![AWAY.to_owned()], 0, 0));
}

/// At whatever moment it comes, the events that were answered are those from the first on, each
/// once, and a mutation is whole. A subscription is complete only if it was before.
#[test]
fn a_connection_that_winds_down_at_any_moment() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let mut ends = [0; 3];
    for polls in 0..40 {
        let mut socket = kit.connect();
        socket.receive(&subscribe("1", "mutation { add(by: 1, turns: 6) then: add(by: 1, turns: 6) }"));
        socket.receive(&subscribe("2", "subscription { count(to: 9) }"));
        let poll_once = |socket: &mut Socket<'_>| ready(woken.poll_once(pin!(socket.next())));
        let mut all: Vec<String> = (0..polls).filter_map(|_| poll_once(&mut socket)).collect();
        let was_complete = all.contains(&complete("2"));
        socket.wind_down();
        for _ in 0..40 {
            all.extend((!socket.is_closed()).then(|| poll_once(&mut socket)).flatten());
        }
        assert_eq!(all.pop().as_deref(), Some(AWAY), "after {polls}");
        assert_eq!(of("1", &all), [data("1", r#"{"add":1,"then":2}"#), complete("1")], "after {polls}");
        let mut answers = of("2", &all);
        let is_complete = answers.pop_if(|last| *last == complete("2")).is_some();
        let expected: Vec<String> = (1..=answers.len()).map(|number| data("2", &format!(r#"{{"count":{number}}}"#))).collect();
        assert_eq!(answers, expected, "after {polls}");
        assert!(is_complete == was_complete && (answers.len() == 9 || !is_complete), "after {polls}: {all:?}");
        assert_eq!((socket.operations(), kit.sum()), (0, 2));
        ends[if answers.is_empty() { 0 } else { 1 + usize::from(is_complete) }] += 1;
        drop(socket);
        kit.clear();
    }
    assert!(ends.iter().all(|count| *count > 0), "{ends:?}");
}

fn ready(polled: Poll<(Frame, Option<Reply>)>) -> Option<String> {
    match polled {
        Poll::Ready((frame, _)) => Some(line(frame)),
        Poll::Pending => None,
    }
}

// ---- What is asked for afterwards -------------------------------------------------------

/// A subscription is not asked to open, takes no place, and hears nothing. Anything else runs as
/// ever, and what is wrong with an operation is said as ever.
#[test]
fn what_is_asked_for_afterwards() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    // What keeps the connection open.
    socket.receive(&subscribe("waits", &wait("w")));
    assert_eq!(said(&mut socket), [""; 0]);
    let deadline = socket.deadline();
    socket.wind_down();
    for _ in 0..2 {
        for document in [listen("a"), opens("a"), "subscription { count(to: 2) }".to_owned(), r#"subscription { refuse(with: "no") }"#.to_owned()] {
            // The id is free again each time.
            socket.receive(&subscribe("1", &document));
            assert_eq!((socket.operations(), socket.deadline()), (1, deadline), "{document}");
            assert_eq!((said(&mut socket), kit.hub.opened("a")), (Vec::new(), 0), "{document}");
        }
        socket.receive(&subscribe("1", "{ hello }"));
        assert_eq!(said(&mut socket), [data("1", HELLO), complete("1")]);
        socket.receive(&subscribe("1", "mutation { add(by: 0, turns: 3) }"));
        assert_eq!(said(&mut socket), [data("1", r#"{"add":0}"#), complete("1")]);
        socket.receive(&subscribe("1", "subscription { nothing }"));
        assert_eq!(said(&mut socket), [error("1", &reason("type `Subscription` has no field `nothing`", 16))]);
        socket.receive(&subscribe("1", "query ($name: String!) { hello(name: $name) }"));
        assert_eq!(said(&mut socket), [error("1", &reason("variable `$name` of type `String!` is given no value", 8))]);
    }
    // It goes by the operation that is asked for, and not by what else the document has.
    let both = http_kit::quoted("subscription A { count(to: 1) } query B { hello }");
    socket.receive(&subscribe_with("a", &format!(r#"{{"query":{both},"operationName":"A"}}"#)));
    socket.receive(&subscribe_with("b", &format!(r#"{{"query":{both},"operationName":"B"}}"#)));
    assert_eq!(said(&mut socket), [data("b", HELLO), complete("b")]);
    // The protocol is what it was.
    socket.receive(Socket::PING);
    socket.receive(Socket::PONG);
    socket.receive(&complete("a"));
    assert_eq!(said(&mut socket), [PONG]);
    socket.receive(&subscribe("waits", &listen("a")));
    assert_eq!(said(&mut socket), ["4409: Subscriber for waits already exists"]);
}

#[test]
fn a_connection_that_winds_down_twice() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", &listen("a")));
    socket.receive(&subscribe("2", &wait("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
    socket.receive(&subscribe("1", &listen("a")));
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.opened("a")), (Vec::new(), 1, 1));
    socket.wind_down();
    kit.hub.send("b", 1);
    assert_eq!((said(&mut socket), socket.operations()), (waited_last("2", 1), 0));
    socket.wind_down();
    assert_eq!(said(&mut socket), [AWAY]);
}

/// Before the acknowledgement was sent, which is the first message all the same; where nothing
/// runs; and where the connection is closed, which it stays, with what it was closed with.
#[test]
fn a_connection_with_nothing_to_end() {
    let kit = Kit::new();
    let mut socket = Socket::new(&kit.endpoint, Request::default());
    socket.receive(&subscribe("1", &listen("a")));
    socket.receive(Socket::PING);
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations(), socket.is_closed()), (vec![ACK.to_owned(), PONG.to_owned(), AWAY.to_owned()], 0, true));
    // Nothing follows it, whatever the client still sends.
    for text in [Socket::PING, "?", &subscribe("2", "{ hello }"), &complete("1")] {
        socket.receive(text);
        assert_eq!((said(&mut socket), socket.operations()), (vec![AWAY.to_owned()], 0), "{text}");
    }

    let mut socket = kit.connect();
    socket.wind_down();
    assert_eq!(said(&mut socket), [AWAY]);

    let mut socket = kit.connect();
    socket.receive("?");
    let closed = said(&mut socket);
    socket.wind_down();
    assert!(socket.is_closed() && closed.len() == 1 && closed[0].starts_with("4400: "));
    assert_eq!(said(&mut socket), closed);
}

/// A connection that does not wind down is not closed for having nothing to do.
#[test]
fn a_connection_that_stays() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (document, count) in [("{ hello }", 2), ("subscription { count(to: 1) }", 2), ("{ nothing }", 1)] {
        socket.receive(&subscribe("1", document));
        assert_eq!((said(&mut socket).len(), socket.operations(), socket.is_closed()), (count, 0, false));
        assert_eq!((said(&mut socket), socket.is_closed()), (Vec::new(), false));
    }
}

// ---- The order --------------------------------------------------------------------------

/// What is the connection's goes first, and then each operation in its turn. A subscription that is
/// let go takes nobody's turn, also one that always has another event.
#[test]
fn the_order_of_the_ends() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2", "3"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    assert_eq!(said_first(&mut socket, 4)[3], data("1", r#"{"always":1}"#));
    socket.receive(&subscribe("4", "{ hello }"));
    socket.receive(&subscribe("5", &wait("a")));
    socket.receive(&subscribe("6", "mutation { add(by: 1) }"));
    socket.wind_down();
    socket.receive(Socket::PING);
    socket.receive(&subscribe("7", "subscription { always(say: 5) }"));
    let expected = [PONG.to_owned(), data("4", HELLO), data("6", r#"{"add":1}"#), complete("4"), complete("6")];
    assert_eq!((said(&mut socket), socket.operations()), (expected.to_vec(), 1));
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), waited_last("5", 1));
}

/// Whose turn it is stays whose turn it is.
#[test]
fn a_subscription_that_is_let_go_takes_no_turn_with_it() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (id, document) in [("1", wait("a")), ("2", listen("b")), ("3", wait("c"))] {
        socket.receive(&subscribe(id, &document));
    }
    assert_eq!(said(&mut socket), [""; 0]);
    ["a", "c"].iter().for_each(|name| kit.hub.send(name, 1));
    let ([first, first_over], [third, third_over]) = (waited("1", 1), waited("3", 1));
    assert_eq!(said_first(&mut socket, 1), [first]);
    socket.wind_down();
    assert_eq!(said(&mut socket), [third, first_over, third_over, AWAY.to_owned()]);
}

/// The client may be done with one before the server has left: with a query, with a subscription,
/// and with the answer to an event that is being made.
#[test]
fn a_complete_from_the_client() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (id, document) in [("1", listen("a")), ("2", opens("b")), ("3", wait("c")), ("4", r#"subscription { listen(to: "d") { held(by: "e") } }"#.to_owned())] {
        socket.receive(&subscribe(id, &document));
    }
    kit.hub.send("d", 1);
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    ["1", "2", "3"].iter().for_each(|id| socket.receive(&complete(id)));
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (Vec::new(), 1, 2));
    socket.receive(&complete("4"));
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (vec![AWAY.to_owned()], 0, 0));

    let mut socket = kit.connect();
    socket.receive(&subscribe("1", &wait("a")));
    socket.wind_down();
    assert_eq!(said(&mut socket), [""; 0]);
    socket.receive(&complete("1"));
    assert_eq!(said(&mut socket), [AWAY]);
}

// ---- Together with the rest -------------------------------------------------------------

/// The time of what goes on is over when it is, and a subscription that was let go has nothing more
/// to be stopped for.
#[test]
fn a_connection_that_winds_down_in_a_time() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    for (id, document) in [("1", wait("a")), ("2", opens("b")), ("3", listen("c"))] {
        socket.receive(&subscribe(id, &document));
    }
    assert_eq!(said(&mut socket), [""; 0]);
    let deadline = socket.deadline().unwrap();
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.deadline(), socket.operations()), (Vec::new(), Some(deadline), 1));
    socket.receive(&subscribe("4", &wait("d")));
    socket.receive(&subscribe("5", &opens("e")));
    kit.hub.send("d", 1);
    assert_eq!(said(&mut socket), waited("4", 1));
    socket.expire(later());
    assert_eq!((said(&mut socket), socket.operations(), socket.deadline()), ([&wait_stopped("1")[..], &[AWAY.to_owned()]].concat(), 0, None));

    // Both at once, in either order: one that was to be refused for its time is let go too.
    for winds_first in [true, false] {
        let mut socket = kit.connect().time(HOUR);
        for (id, document) in [("1", wait("f")), ("2", opens("g")), ("3", listen("h"))] {
            socket.receive(&subscribe(id, &document));
        }
        assert_eq!(said(&mut socket), [""; 0]);
        if winds_first {
            socket.wind_down();
        }
        socket.expire(later());
        socket.wind_down();
        assert_eq!(said(&mut socket), [&wait_stopped("1")[..], &[AWAY.to_owned()]].concat());
        assert_eq!((socket.operations(), kit.hub.all_listeners()), (0, 0));
    }
}

/// A subscription that is let go makes room, and one that is not started takes none.
#[test]
fn a_connection_that_winds_down_with_a_limit() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(2);
    socket.receive(&subscribe("1", &listen("a")));
    socket.receive(&subscribe("2", &wait("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
    for _ in 0..3 {
        socket.receive(&subscribe("3", &listen("c")));
        assert_eq!(socket.operations(), 1);
        socket.receive(&subscribe("4", "{ hello }"));
        socket.receive(&subscribe("5", "{ hello }"));
        assert_eq!(said(&mut socket), [too_many("5", 2), data("4", HELLO), complete("4")]);
    }
    kit.hub.send("b", 1);
    assert_eq!(said(&mut socket), waited_last("2", 1));
}

/// A connection that is full of queries is no reason to tell the client that a subscription is over.
/// Any other operation is one too many as ever, and what is wrong with a document is no matter then.
#[test]
fn a_subscription_that_is_asked_for_where_there_is_no_room() {
    let kit = Kit::with(|endpoint| endpoint.documents(|id| (id == "listen").then(|| listen("b").into())));
    let mut socket = kit.connect().limit(1);
    socket.receive(&subscribe("1", &wait("a")));
    // Before it winds down the client is told.
    socket.receive(&subscribe("2", &listen("b")));
    assert_eq!(said(&mut socket), [too_many("2", 1)]);
    socket.wind_down();
    for _ in 0..2 {
        socket.receive(&subscribe("2", &listen("b")));
        socket.receive(&subscribe("3", &opens("b")));
        socket.receive(&subscribe_with("4", r#"{"documentId":"listen"}"#));
        assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
        for document in ["{ hello }", "mutation { add(by: 1) }", "{ nothing }", "subscription { nothing }"] {
            socket.receive(&subscribe("2", document));
            assert_eq!(said(&mut socket), [too_many("2", 1)], "{document}");
        }
    }
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), waited_last("1", 1));
    assert_eq!((kit.hub.opened("b"), kit.sum()), (0, 0));

    // Where nothing may run at all, that is all there is to say.
    let mut socket = kit.connect().limit(0);
    socket.wind_down();
    socket.receive(&subscribe("1", &listen("b")));
    assert_eq!(said(&mut socket), [AWAY]);
}

/// A stop of the connection is another thing: it ends what goes on, also after the connection
/// began to wind down, and winding down is no stop of it or of another with the same request.
#[test]
fn a_connection_that_winds_down_and_is_stopped() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let [mut socket, mut other] = [(); 2].map(|()| kit.connect_with(Request::default().stop(&stop)));
    other.receive(&subscribe("1", &listen("a")));
    for (id, document) in [("1", wait("b")), ("2", listen("c")), ("3", r#"subscription { listen(to: "d") { number held(by: "e") } }"#.to_owned())] {
        socket.receive(&subscribe(id, &document));
    }
    (1..3).for_each(|number| kit.hub.send("d", number));
    assert!(said(&mut socket).is_empty() && said(&mut other).is_empty());
    socket.wind_down();
    assert!(!stop.is_set());
    assert_eq!((said(&mut socket), socket.operations(), said(&mut other)), (Vec::new(), 2, Vec::new()));
    kit.hub.send("a", 1);
    other.receive(&subscribe("2", "subscription { count(to: 0) }"));
    assert_eq!(said(&mut other), [number("1", 1), complete("2")]);

    stop.now();
    socket.receive(&subscribe("4", &listen("c")));
    let all = said(&mut socket);
    // The answer to the event is cut short, and the subscription is let go all the same.
    let short = format!(r#"{{"errors":{},"data":{{"listen":{{"number":1,"held":null}}}}}}"#, cut("held", 41, r#""listen","held""#));
    assert_eq!((of("1", &all), of("3", &all)), (wait_stopped("1").to_vec(), vec![next("3", &short)]));
    assert_eq!((all.len(), all.last().map(String::as_str), socket.operations()), (4, Some(AWAY), 0));
    assert_eq!((said(&mut other), other.is_closed(), kit.hub.all_listeners()), (vec![complete("1")], false, 0));
}

// ---- Replies ----------------------------------------------------------------------------

/// There is none for a subscription that is let go, and none beside the close.
#[test]
fn the_replies_of_the_ends() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (id, document) in [("1", listen("a")), ("2", opens("b")), ("3", wait("c"))] {
        socket.receive(&subscribe(id, &document));
    }
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    kit.hub.send("c", 1);
    let mut found = Vec::new();
    while !socket.is_closed() {
        let (frame, reply) = block_on(socket.next());
        let kind = match reply {
            None => "none".to_owned(),
            Some(Reply::Refused(refusal)) => format!("{:?}", refusal.step),
            Some(Reply::Answered(response)) => format!("{:?}", response.cut),
        };
        found.push((line(frame), kind));
    }
    let [answer, over] = waited("3", 1);
    let expected = [(answer, "None"), (over, "none"), (AWAY.to_owned(), "none")];
    assert_eq!(found, expected.map(|(text, kind)| (text, kind.to_owned())));
}

// ---- A stream of events -----------------------------------------------------------------

const COMPLETE: &str = "event: complete\ndata: \n\n";

fn event(json: &str) -> String {
    format!("event: next\ndata: {json}\n\n")
}

/// The answer to an event of `listen`.
fn heard(number: i32) -> String {
    event(&format!(r#"{{"data":{{"listen":{{"number":{number}}}}}}}"#))
}

#[track_caller]
fn stream<'a>(kit: &'a Kit, document: &str, request: Request<'a>) -> EventBody<'a> {
    let body = asking(document);
    match block_on(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..post(&body) }, request)) {
        Answer::Events(events) => events,
        Answer::Whole(response, _) => panic!("{document} is answered with {response:?}"),
    }
}

/// The pieces that are there, and whether the body has ended behind them.
fn pieces(body: &mut EventBody<'_>) -> (Vec<String>, bool) {
    let (woken, mut pieces) = (Arc::new(Woken::default()), Vec::new());
    loop {
        match woken.poll(pin!(body.next())) {
            Poll::Ready(Some((piece, _))) => pieces.push(String::from_utf8(piece).unwrap()),
            Poll::Ready(None) => return (pieces, true),
            Poll::Pending => return (pieces, false),
        }
        assert!(pieces.len() < 1_000, "there is no end to it");
    }
}

/// It ends without a word, whether an event is waited for or is there, and its source is dropped. An
/// end stays one.
#[test]
fn a_stream_that_waits_for_an_event() {
    for (asked, event_is_there) in [(true, false), (true, true), (false, false), (false, true)] {
        let kit = Kit::new();
        let mut body = stream(&kit, &listen("a"), Request::default());
        if asked {
            kit.hub.send("a", 1);
            assert_eq!(pieces(&mut body), (vec![heard(1)], false));
        }
        if event_is_there {
            kit.hub.send("a", 2);
        }
        body.wind_down();
        assert!(body.is_stream());
        for _ in 0..3 {
            assert_eq!((pieces(&mut body), kit.hub.all_listeners()), ((Vec::new(), true), 0), "{asked} {event_is_there}");
        }
    }
}

/// Whoever waits for the next piece when a server winds down has given the wait up to say so, and
/// what was waited for goes on where it was: with every field, and with nothing behind it.
#[test]
fn a_stream_whose_event_is_being_answered() {
    let kit = Kit::new();
    let mut body = stream(&kit, r#"subscription { listen(to: "a") { number held(by: "b") slow(turns: 9) again: held(by: "c") } }"#, Request::default());
    (1..3).for_each(|number| kit.hub.send("a", number));
    assert_eq!(pieces(&mut body), (Vec::new(), false));
    body.wind_down();
    assert_eq!(pieces(&mut body), (Vec::new(), false));
    kit.hub.send("b", 7);
    assert_eq!(pieces(&mut body), (Vec::new(), false));
    kit.hub.send("c", 8);
    let (piece, reply) = block_on(body.next()).unwrap();
    assert_eq!(String::from_utf8(piece).unwrap(), event(r#"{"data":{"listen":{"number":1,"held":7,"slow":1,"again":8}}}"#));
    assert!(matches!(reply, Some(Reply::Answered(response)) if response.cut.is_none() && response.errors.is_empty()));
    assert_eq!((pieces(&mut body), kit.hub.all_listeners()), ((Vec::new(), true), 0));
}

#[test]
fn a_stream_that_always_has_another_event() {
    let kit = Kit::new();
    let mut body = stream(&kit, "subscription { always(say: 4) }", Request::default());
    for _ in 0..3 {
        assert_eq!(block_on(body.next()).unwrap().0, event(r#"{"data":{"always":4}}"#).into_bytes());
    }
    body.wind_down();
    assert_eq!(pieces(&mut body), (Vec::new(), true));
}

/// What is there has one answer, or is a refusal, and says that it is complete. So does a
/// subscription that was before the server wound down.
#[test]
fn a_stream_with_one_answer_goes_on() {
    let kit = Kit::new();
    for (document, before, after) in [
        (wait("a"), Some("a"), vec![event(r#"{"data":{"wait":3}}"#), COMPLETE.to_owned()]),
        ("mutation { add(by: 0, turns: 9) }".to_owned(), None, vec![event(r#"{"data":{"add":0}}"#), COMPLETE.to_owned()]),
        ("{ nothing }".to_owned(), None, vec![event(&format!(r#"{{"errors":{}}}"#, reason("type `Query` has no field `nothing`", 3))), COMPLETE.to_owned()]),
        (r#"subscription { refuse(with: "no") }"#.to_owned(), None, vec![event(&format!(r#"{{"errors":{}}}"#, reason("no", 16))), COMPLETE.to_owned()]),
    ] {
        let mut body = stream(&kit, &document, Request::default());
        if let Some(name) = before {
            assert_eq!(pieces(&mut body), (Vec::new(), false));
            body.wind_down();
            assert_eq!(pieces(&mut body), (Vec::new(), false));
            kit.hub.send(name, 3);
        }
        body.wind_down();
        assert_eq!(pieces(&mut body), (after, true), "{document}");
    }
    let mut body = stream(&kit, "subscription { count(to: 1) }", Request::default());
    assert_eq!(pieces(&mut body), (vec![event(r#"{"data":{"count":1}}"#), COMPLETE.to_owned()], true));
    body.wind_down();
    assert_eq!(pieces(&mut body), (Vec::new(), true));
}

/// At whatever moment it comes, the events that were answered are those from the first on, and the
/// stream is complete only if it was before.
#[test]
fn a_stream_that_winds_down_at_any_moment() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let mut ends = [0; 3];
    for polls in 0..30 {
        let (mut body, mut all) = (stream(&kit, r#"subscription { listen(to: "a") { number slow(turns: 3) } }"#, Request::default()), Vec::new());
        (1..5).for_each(|number| kit.hub.send("a", number));
        kit.hub.end("a");
        for _ in 0..polls {
            if let Poll::Ready(Some((piece, _))) = woken.poll_once(pin!(body.next())) {
                all.push(String::from_utf8(piece).unwrap());
            }
        }
        let said = all.len();
        body.wind_down();
        let (rest, ended) = pieces(&mut body);
        assert!(ended && rest.len() <= 1 && !rest.iter().any(|piece| piece == COMPLETE), "after {polls}: {rest:?}");
        all.extend(rest);
        let is_complete = all.pop_if(|last| *last == COMPLETE).is_some();
        assert!(!is_complete || said == 5, "after {polls}");
        let expected: Vec<String> = (1..=all.len()).map(|number| event(&format!(r#"{{"data":{{"listen":{{"number":{number},"slow":{number}}}}}}}"#))).collect();
        assert_eq!(all, expected, "after {polls}");
        ends[if all.is_empty() { 0 } else { 1 + usize::from(is_complete) }] += 1;
        drop(body);
        kit.clear();
    }
    assert!(ends.iter().all(|count| *count > 0), "{ends:?}");
}

/// Twice is as once. And a stop still cuts short what the winding down lets go on, before it or
/// after. Without it a stop is told of as ever.
#[test]
fn a_stream_that_winds_down_and_is_stopped() {
    let document = r#"subscription { listen(to: "a") { number held(by: "b") } }"#;
    let short = event(&format!(r#"{{"errors":{},"data":{{"listen":{{"number":1,"held":null}}}}}}"#, cut("held", 41, r#""listen","held""#)));
    for (winds_down, stops_first) in [(true, false), (true, true), (false, true)] {
        let (kit, stop) = (Kit::new(), Stop::new());
        let mut body = stream(&kit, document, Request::default().stop(&stop));
        (1..3).for_each(|number| kit.hub.send("a", number));
        assert_eq!(pieces(&mut body), (Vec::new(), false));
        if stops_first {
            stop.now();
        }
        if winds_down {
            body.wind_down();
            body.wind_down();
        }
        if !stops_first {
            assert_eq!((pieces(&mut body), stop.is_set()), ((Vec::new(), false), false));
            stop.now();
        }
        let (piece, reply) = block_on(body.next()).unwrap();
        assert_eq!(String::from_utf8(piece).unwrap(), short);
        assert!(matches!(reply, Some(Reply::Answered(response)) if response.cut == Some(Cut::Stop)));
        let rest = if winds_down { Vec::new() } else { vec![COMPLETE.to_owned()] };
        assert_eq!((pieces(&mut body), kit.hub.all_listeners()), ((rest, true), 0));
    }
}
