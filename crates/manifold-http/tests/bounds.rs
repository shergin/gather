//! How long an operation of a WebSocket may take, and how many a connection may run at once: what
//! the socket is told of both, and that no operation takes another with it. Nothing here waits
//! for a clock: a test says what time it is.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use http_kit::{Random, Woken, asking, block_on};
use manifold_engine::{Cut, Request, Stop};
use manifold_http::{Frame, Socket};
use manifold_plan::{Reply, Step};
use socket_kit::*;

const HOUR: Duration = Duration::from_secs(3600);

const HELLO: &str = r#"{"hello":"hello, world"}"#;

/// A time at which everything is over that has an hour or less.
fn later() -> Instant {
    Instant::now() + 2 * HOUR
}

fn wait(on: &str) -> String {
    format!(r#"{{ wait(on: "{on}") }}"#)
}

fn listen(to: &str) -> String {
    format!(r#"subscription {{ listen(to: "{to}") {{ number }} }}"#)
}

fn opens(to: &str) -> String {
    format!(r#"subscription {{ later(to: "{to}") }}"#)
}

fn number(id: &str, number: i32) -> String {
    data(id, &format!(r#"{{"listen":{{"number":{number}}}}}"#))
}

/// What is said for a `wait` that was stopped.
fn wait_stopped(id: &str) -> [String; 2] {
    [next(id, &format!(r#"{{"errors":{},"data":{{"wait":null}}}}"#, cut("wait", 3, r#""wait""#))), complete(id)]
}

/// What is said for a subscription that was stopped before it opened.
fn opening_stopped(id: &str) -> String {
    error(id, &reason("field `later` was not resolved: the request was stopped", 16))
}

// ---- The deadline -----------------------------------------------------------------------

#[test]
fn without_a_time_there_is_no_deadline() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    assert_eq!(socket.deadline(), None);
    for (id, document) in [("1", wait("a")), ("2", opens("b")), ("3", listen("c"))] {
        socket.receive(&subscribe(id, &document));
        assert_eq!(socket.deadline(), None);
    }
    socket.expire(later());
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 3));
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [data("1", r#"{"wait":1}"#), complete("1")]);
}

/// From when the client asked for it, and not from when it was first polled.
#[test]
fn a_deadline_is_the_start_and_the_time() {
    let kit = Kit::new();
    for document in [wait("a"), opens("a"), "mutation { add(by: 1, turns: 3) }".to_owned()] {
        let mut socket = kit.connect().time(HOUR);
        assert_eq!(socket.deadline(), None);
        let before = Instant::now();
        socket.receive(&subscribe("1", &document));
        let after = Instant::now();
        let deadline = socket.deadline().unwrap();
        assert!(before + HOUR <= deadline && deadline <= after + HOUR, "{document}");
        let _ = Arc::new(Woken::default()).poll_once(pin!(socket.next()));
        assert_eq!(socket.deadline(), Some(deadline), "{document}");
    }
}

/// Whatever the order is that they start in and end in.
#[test]
fn a_deadline_is_the_earliest_of_several() {
    let kit = Kit::new();
    let names = ["a", "b", "c"];
    for [first, second, third] in [[1, 2, 3], [1, 3, 2], [2, 1, 3], [2, 3, 1], [3, 1, 2], [3, 2, 1]] {
        let (mut socket, begun) = (kit.connect(), Instant::now());
        let hours = [first, second, third];
        for (name, hours) in names.iter().zip(hours) {
            socket = socket.time(hours * HOUR);
            socket.receive(&subscribe(name, &wait(name)));
        }
        // The time it is told later is that of what starts later.
        let mut socket = socket.time(Duration::ZERO);
        let mut left: Vec<(u32, &str)> = hours.into_iter().zip(names).collect();
        left.sort();
        while let Some((hours, name)) = left.first().copied() {
            let deadline = socket.deadline().unwrap();
            assert!(deadline >= begun + hours * HOUR && deadline < begun + hours * HOUR + HOUR / 2, "{left:?}");
            socket.receive(&complete(name));
            left.remove(0);
        }
        assert_eq!(socket.deadline(), None);
    }
}

/// However it ended: answered, refused, by the client, with the connection.
#[test]
fn an_operation_that_ended_has_no_deadline() {
    let kit = Kit::new();
    for (document, count) in
        [("{ hello }", 2), ("mutation { add(by: 1, turns: 2) }", 2), ("{", 1), ("{ nothing }", 1), (r#"subscription { refuse(with: "no") }"#, 1), ("subscription { count(to: 1) }", 2)]
    {
        let mut socket = kit.connect().time(HOUR);
        socket.receive(&subscribe("1", document));
        assert!(socket.deadline().is_some(), "{document}");
        assert_eq!(said(&mut socket).len(), count, "{document}");
        assert_eq!(socket.deadline(), None, "{document}");
    }
    for ends in [complete("1"), "?".to_owned()] {
        let mut socket = kit.connect().time(HOUR);
        socket.receive(&subscribe("1", &wait("a")));
        assert_eq!(said(&mut socket), [""; 0]);
        socket.receive(&ends);
        assert_eq!(socket.deadline(), None, "{ends}");
        socket.expire(later());
        assert_eq!(socket.is_closed(), ends == "?");
    }
}

/// An opening that waits is bounded, and nothing that comes after it.
#[test]
fn a_subscription_that_opened_has_no_deadline() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", &listen("a")));
    assert_eq!(said(&mut socket), [""; 0]);
    assert_eq!(socket.deadline(), None);

    socket.receive(&subscribe("2", &opens("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    assert!(socket.deadline().is_some());
    kit.hub.send("b", 1);
    assert_eq!(said(&mut socket), [""; 0]);
    assert_eq!(socket.deadline(), None);
    assert_eq!(socket.operations(), 2);
    // That of a query is not hidden by them.
    socket.receive(&subscribe("3", &wait("c")));
    assert_eq!(said(&mut socket), [""; 0]);
    assert!(socket.deadline().is_some());
}

/// A time that no clock comes to is none.
#[test]
fn a_time_without_an_end() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(Duration::MAX);
    socket.receive(&subscribe("1", &wait("a")));
    assert_eq!(socket.deadline(), None);
    socket.expire(later());
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [data("1", r#"{"wait":1}"#), complete("1")]);
}

// ---- The time is over -------------------------------------------------------------------

/// Not a moment before, and then at once.
#[test]
fn an_operation_is_stopped_at_its_deadline() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", &wait("a")));
    socket.receive(&subscribe("2", &opens("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    let first = socket.deadline().unwrap();
    for early in [Instant::now(), first - Duration::from_nanos(1)] {
        socket.expire(early);
        assert_eq!((said(&mut socket), socket.deadline()), (Vec::new(), Some(first)));
    }
    socket.expire(first);
    // The second may have started in the same moment.
    while let Some(deadline) = socket.deadline() {
        assert!(deadline > first);
        socket.expire(deadline);
    }
    let said = said(&mut socket);
    assert_eq!((of("1", &said), of("2", &said), said.len()), (wait_stopped("1").to_vec(), vec![opening_stopped("2")], 3));
    assert_eq!((socket.operations(), kit.hub.all_listeners()), (0, 0));
}

#[test]
fn a_time_of_nothing_is_over_at_once() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(Duration::ZERO);
    socket.receive(&subscribe("1", &wait("a")));
    socket.receive(&subscribe("2", &opens("b")));
    socket.expire(Instant::now());
    let said = said(&mut socket);
    assert_eq!((of("1", &said), of("2", &said), said.len()), (wait_stopped("1").to_vec(), vec![opening_stopped("2")], 3));
}

/// A subscription that was not asked to open yet is refused as one is whose opening waits. What
/// it listens to is let go of.
#[test]
fn a_subscription_that_is_stopped_before_it_is_polled() {
    for document in [listen("a"), "subscription { count(to: 2) }".to_owned(), "subscription { always(say: 1) }".to_owned()] {
        for by_time in [true, false] {
            let (kit, stop) = (Kit::new(), Stop::new());
            let mut socket = kit.connect_with(Request::default().stop(&stop)).time(HOUR);
            socket.receive(&subscribe("1", &document));
            kit.hub.send("a", 1);
            if by_time {
                socket.expire(later())
            } else {
                stop.now()
            }
            let (frame, reply) = block_on(socket.next_with_reply());
            assert_eq!(line(frame), not_opened("1"), "{document}");
            assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == Step::Source), "{document}");
            assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (Vec::new(), 0, 0), "{document}");
        }
    }
}

/// The socket has no timer: what nobody calls over is not.
#[test]
fn a_time_that_passed_and_was_not_told() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(Duration::ZERO);
    socket.receive(&subscribe("1", &wait("a")));
    assert_eq!(said(&mut socket), [""; 0]);
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [data("1", r#"{"wait":1}"#), complete("1")]);
}

/// A query has what was resolved by then, and a mutation does not go on to its next field.
#[test]
fn an_operation_that_is_stopped_answers_with_what_it_has() {
    let kit = Kit::new();
    let (mut socket, woken) = (kit.connect().time(HOUR), Arc::new(Woken::default()));
    socket.receive(&subscribe("1", r#"{ hello wait(on: "a") }"#));
    socket.receive(&subscribe("2", "mutation { add(by: 1) then: add(by: 2, turns: 50) last: add(by: 4) }"));
    for _ in 0..3 {
        assert!(woken.poll_once(pin!(socket.next())).is_pending());
    }
    assert_eq!(kit.sum(), 1);
    socket.expire(later());
    let mut replies = Vec::new();
    while socket.operations() > 0 {
        let (frame, reply) = block_on(socket.next_with_reply());
        replies.push((line(frame), reply));
    }
    let said: Vec<String> = replies.iter().map(|(text, _)| text.clone()).collect();
    let hello = format!(r#"{{"errors":{},"data":{{"hello":"hello, world","wait":null}}}}"#, cut("wait", 9, r#""wait""#));
    assert_eq!(of("1", &said), [next("1", &hello), complete("1")]);
    let [sum, over] = &of("2", &said)[..] else { panic!("{said:?}") };
    assert!(sum.contains("the request was stopped") && sum.contains(r#""data":null"#) && *over == complete("2"), "{said:?}");
    assert_eq!(kit.sum(), 1);
    let cuts = replies.iter().filter_map(|(_, reply)| reply.as_ref()).map(|reply| match reply {
        Reply::Answered(response) => response.cut,
        Reply::Refused(refusal) => panic!("{refusal:?}"),
    });
    assert_eq!(cuts.collect::<Vec<_>>(), [Some(Cut::Stop); 2]);
}

/// Those go on whose time is not over, and those that have none, and answer as they would have.
#[test]
fn an_operation_that_is_stopped_takes_no_other_with_it() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("none", &wait("a")));
    let mut socket = socket.time(3 * HOUR);
    socket.receive(&subscribe("long", &wait("b")));
    socket.receive(&subscribe("open", &listen("c")));
    socket.receive(&subscribe("opens", &opens("d")));
    let mut socket = socket.time(HOUR);
    socket.receive(&subscribe("short", &wait("e")));
    socket.receive(&subscribe("short, opens", &opens("f")));
    assert_eq!(said(&mut socket), [""; 0]);
    let long = Instant::now() + 2 * HOUR;
    // Twice is as once.
    for _ in 0..2 {
        socket.expire(long);
        assert!(socket.deadline().is_some_and(|deadline| deadline > long));
    }
    let stopped = said(&mut socket);
    assert_eq!((of("short", &stopped), of("short, opens", &stopped), stopped.len()), (wait_stopped("short").to_vec(), vec![opening_stopped("short, opens")], 3));
    socket.expire(long);
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 4));
    assert_eq!(["a", "b", "c", "d", "e", "f"].map(|name| kit.hub.listeners(name)), [1, 1, 1, 1, 0, 0]);

    ["a", "b", "c", "d", "d"].iter().for_each(|name| kit.hub.send(name, 1));
    let said = said(&mut socket);
    assert_eq!(of("none", &said), [data("none", r#"{"wait":1}"#), complete("none")]);
    assert_eq!(of("long", &said), [data("long", r#"{"wait":1}"#), complete("long")]);
    assert_eq!(of("open", &said), [number("open", 1)]);
    assert_eq!(of("opens", &said), [data("opens", r#"{"later":1}"#)]);
    assert_eq!((said.len(), socket.operations()), (6, 2));
}

/// Nor is the answer to one of its events, however long that takes.
#[test]
fn a_subscription_that_opened_is_not_stopped_by_its_time() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { held(by: "b") } }"#));
    socket.receive(&subscribe("2", &opens("c")));
    kit.hub.send("c", 0);
    assert_eq!(said(&mut socket), [""; 0]);
    socket.expire(later());
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [""; 0]);
    assert_eq!(kit.hub.listeners("b"), 1);
    socket.expire(later());
    assert_eq!((said(&mut socket), socket.deadline()), (Vec::new(), None));
    kit.hub.send("b", 2);
    kit.hub.send("c", 3);
    let answers = said(&mut socket);
    assert_eq!((of("1", &answers), of("2", &answers), answers.len()), (vec![data("1", r#"{"listen":{"held":2}}"#)], vec![data("2", r#"{"later":3}"#)], 2));
    ["a", "c"].iter().for_each(|name| kit.hub.end(name));
    let ends = said(&mut socket);
    assert_eq!((of("1", &ends), of("2", &ends), ends.len()), (vec![complete("1")], vec![complete("2")], 2));
}

/// It was answered, and its `complete` is all that it has to say: its time bounds nothing more,
/// while that of another does.
#[test]
fn an_answer_that_was_sent_is_not_stopped() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", "{ hello }"));
    let first = socket.deadline().unwrap();
    socket.receive(&subscribe("2", &wait("a")));
    assert_eq!(said_first(&mut socket, 1), [data("1", HELLO)]);
    assert_eq!(socket.operations(), 2);
    let second = socket.deadline().unwrap();
    assert!(second >= first);
    socket.receive(&complete("2"));
    assert_eq!((socket.operations(), socket.deadline()), (1, None));
    socket.expire(later());
    assert_eq!((said(&mut socket), socket.operations(), socket.deadline()), (vec![complete("1")], 0, None));
}

/// An id that was stopped is free, and what runs under it then has a time of its own.
#[test]
fn an_id_after_it_was_stopped() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    for _ in 0..3 {
        socket.receive(&subscribe("1", &wait("a")));
        assert_eq!(said(&mut socket), [""; 0]);
        socket.expire(later());
        assert_eq!(socket.operations(), 1, "until the client is told");
        assert_eq!(said(&mut socket), wait_stopped("1"));
        socket.receive(&subscribe("1", "{ hello }"));
        assert!(socket.deadline().is_some());
        assert_eq!(said(&mut socket), [data("1", HELLO), complete("1")]);
    }
    // The client is done with one that was stopped before it is told.
    socket.receive(&subscribe("1", &wait("a")));
    socket.expire(later());
    socket.receive(&complete("1"));
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 0));
}

#[test]
fn nothing_expires_where_nothing_runs() {
    let kit = Kit::new();
    let mut socket = Socket::new(&kit.endpoint, Request::default()).time(Duration::ZERO);
    socket.expire(later());
    socket.receive(Socket::PING);
    assert_eq!((socket.deadline(), said(&mut socket)), (None, vec![ACK.to_owned(), PONG.to_owned()]));
    socket.receive("?");
    socket.expire(later());
    assert_eq!((said(&mut socket).len(), socket.is_closed()), (1, true));
}

// ---- The stop of the connection ---------------------------------------------------------

/// Also those that their time has no hold of any more, and with those that it stopped already.
#[test]
fn the_stop_of_the_connection_ends_every_operation() {
    for polled in [true, false] {
        let (kit, stop) = (Kit::new(), Stop::new());
        let mut socket = kit.connect_with(Request::default().stop(&stop)).time(HOUR);
        for (id, document) in [("1", wait("a")), ("2", opens("b"))] {
            socket.receive(&subscribe(id, &document));
        }
        socket.expire(later());
        let mut socket = socket.time(5 * HOUR);
        for (id, document) in [("3", wait("c")), ("4", opens("d")), ("5", listen("e")), ("6", opens("f"))] {
            socket.receive(&subscribe(id, &document));
        }
        kit.hub.send("f", 1);
        let mut all = if polled { said(&mut socket) } else { Vec::new() };
        socket.expire(later());
        stop.now();
        all.extend(said(&mut socket));
        let ends = |id: &str| of(id, &all);
        for id in ["1", "3"] {
            assert_eq!(ends(id), wait_stopped(id));
        }
        for id in ["2", "4"] {
            assert_eq!(ends(id), [opening_stopped(id)]);
        }
        // These had opened if they were asked to, and had not if they were not.
        let expected = if polled { ["5", "6"].map(complete) } else { [not_opened("5"), opening_stopped("6")] };
        assert_eq!((ends("5"), ends("6")), (vec![expected[0].clone()], vec![expected[1].clone()]));
        assert_eq!((all.len(), socket.operations(), socket.deadline(), kit.hub.all_listeners(), socket.is_closed()), (8, 0, None, 0, false));
    }
}

/// The stop of one operation is its own: that of the connection, and of another connection with
/// the same request, is not set by it.
#[test]
fn a_time_that_is_over_does_not_stop_the_connection() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut sockets = [(); 2].map(|()| kit.connect_with(Request::default().stop(&stop)));
    sockets[1].receive(&subscribe("1", &wait("b")));
    let [socket, mut other] = sockets;
    let mut socket = socket.time(HOUR);
    socket.receive(&subscribe("1", &wait("a")));
    socket.expire(later());
    assert_eq!(said(&mut socket), wait_stopped("1"));
    assert!(!stop.is_set());
    socket.receive(&subscribe("2", "{ hello }"));
    assert_eq!(said(&mut socket), [data("2", HELLO), complete("2")]);
    assert_eq!(said(&mut other), [""; 0]);
    stop.now();
    assert_eq!(said(&mut other), wait_stopped("1"));
}

/// A stop that came before the operation did, or before the connection.
#[test]
fn an_operation_that_starts_on_a_connection_that_was_stopped() {
    let (kit, stop) = (Kit::new(), Stop::new());
    stop.now();
    let mut socket = kit.connect_with(Request::default().stop(&stop));
    for id in ["1", "2"] {
        socket.receive(&subscribe(id, &wait("a")));
        assert_eq!(said(&mut socket), wait_stopped(id));
    }
}

// ---- How many at once -------------------------------------------------------------------

/// So many, and not one more; and one that was refused may be asked for when there is room.
#[test]
fn as_many_operations_as_the_limit() {
    let kit = Kit::new();
    for most in [1, 2, 5] {
        let mut socket = kit.connect().limit(most);
        let ids: Vec<String> = (0..most).map(|number| number.to_string()).collect();
        ids.iter().for_each(|id| socket.receive(&subscribe(id, &listen(id))));
        for _ in 0..2 {
            // Before the others were ever polled, and after.
            socket.receive(&subscribe("more", &wait("more")));
            assert_eq!(said(&mut socket), [too_many("more", most)]);
            assert_eq!((socket.operations(), kit.hub.opened("more")), (most, 0), "it was not started");
        }
        // For what was not started there is nothing to end.
        socket.receive(&complete("more"));
        for id in &ids {
            kit.hub.send(id, 7);
            assert_eq!(said(&mut socket), [number(id, 7)]);
        }
        socket.receive(&complete("0"));
        socket.receive(&subscribe("more", "{ hello }"));
        assert_eq!(said(&mut socket), [data("more", HELLO), complete("more")]);
        socket.receive(&subscribe("more", &listen("other")));
        socket.receive(&subscribe("0", "{ hello }"));
        assert_eq!((said(&mut socket), socket.operations()), (vec![too_many("0", most)], most));
        kit.hub.end("other");
        assert_eq!(said(&mut socket), [complete("more")]);
        drop(socket);
        kit.clear();
    }
}

/// Each way to end makes room: an answer that was told to be over, a refusal, the time.
#[test]
fn an_operation_that_ended_does_not_count() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(1).time(HOUR);
    for _ in 0..3 {
        for (document, count) in [("{ hello }", 2), ("{", 1), (r#"subscription { refuse(with: "no") }"#, 1), ("subscription { count(to: 2) }", 3)] {
            socket.receive(&subscribe("1", document));
            let answers = said(&mut socket);
            assert_eq!((answers.len(), socket.operations()), (count, 0), "{document}: {answers:?}");
        }
        socket.receive(&subscribe("1", &wait("a")));
        socket.expire(later());
        assert_eq!(said(&mut socket), wait_stopped("1"));
    }
    // Answered, and the client is not told yet that it is over.
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said_first(&mut socket, 1), [data("1", HELLO)]);
    socket.receive(&subscribe("2", "{ hello }"));
    assert_eq!(said(&mut socket), [too_many("2", 1), complete("1")]);
}

#[test]
fn a_connection_that_runs_no_operations() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(0).time(HOUR);
    for id in ["1", "1", "\"é"] {
        socket.receive(&subscribe(id, "{ hello }"));
        assert_eq!((socket.operations(), socket.deadline()), (0, None));
        let (frame, reply) = block_on(socket.next_with_reply());
        // No service was asked, so there is no reply.
        assert_eq!((line(frame), reply.is_none()), (too_many(id, 0), true));
        socket.receive(&complete(id));
    }
    socket.receive(Socket::PING);
    assert_eq!((said(&mut socket), socket.is_closed()), (vec![PONG.to_owned()], false));
}

/// What is wrong with a message is wrong with it however many operations run.
#[test]
fn a_message_that_is_wrong_closes_a_connection_that_is_full() {
    let kit = Kit::new();
    for (text, closed) in [
        (subscribe("1", "{ hello }"), "4409: Subscriber for 1 already exists"),
        (subscribe_with("2", "{}"), "4400: the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (subscribe_with("2", r#"{"query":1}"#), "4400: in the `payload` of a `subscribe`, `query` is not a string"),
        (subscribe_with("2", "null"), "4400: a `subscribe` has no `payload`"),
        (format!(r#"{{"type":"subscribe","payload":{}}}"#, asking("{ hello }")), "4400: a `subscribe` has no `id`, which is a string"),
    ] {
        let mut socket = kit.connect().limit(1);
        socket.receive(&subscribe("1", &wait("a")));
        socket.receive(&text);
        assert_eq!(said(&mut socket), [closed], "{text}");
    }
}

/// A bound that is set while more run than it allows ends none of them.
#[test]
fn a_limit_that_is_said_later() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    ["1", "2", "3"].iter().for_each(|id| socket.receive(&subscribe(id, &listen(id))));
    let mut socket = socket.limit(1);
    for id in ["1", "2"] {
        socket.receive(&subscribe("4", "{ hello }"));
        assert_eq!(said(&mut socket), [too_many("4", 1)]);
        socket.receive(&complete(id));
    }
    kit.hub.send("3", 1);
    assert_eq!(said(&mut socket), [number("3", 1)]);
    socket.receive(&complete("3"));
    socket.receive(&subscribe("4", "{ hello }"));
    assert_eq!(said(&mut socket), [data("4", HELLO), complete("4")]);
}

// ---- Replies ----------------------------------------------------------------------------

/// Those of what was stopped are there as any.
#[test]
fn the_replies_of_what_was_stopped() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", &wait("a")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.expire(later());
    let (_, reply) = block_on(socket.next_with_reply());
    assert!(matches!(reply, Some(Reply::Answered(response)) if response.cut == Some(Cut::Stop)));
    assert!(matches!(block_on(socket.next_with_reply()), (Frame::Text(text), None) if text == complete("1")));
    socket.receive(&subscribe("2", &opens("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.expire(later());
    let (frame, reply) = block_on(socket.next_with_reply());
    assert_eq!(line(frame), opening_stopped("2"));
    assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == Step::Source));
}

// ---- Every order ------------------------------------------------------------------------

/// What happens to one operation, in its order.
#[derive(Clone, Copy, Debug)]
enum Happens {
    Starts(&'static str, &'static str),
    Comes(&'static str, i32),
    Ends(&'static str),
}

/// Every way to merge these, each in its own order, of which `taken` were taken.
fn merges(scripts: &[&[Happens]], taken: &mut Vec<usize>, order: &mut Vec<Happens>, each: &mut dyn FnMut(&[Happens])) {
    let mut over = true;
    for which in 0..scripts.len() {
        if let Some(happens) = scripts[which].get(taken[which]) {
            over = false;
            order.push(*happens);
            taken[which] += 1;
            merges(scripts, taken, order, each);
            taken[which] -= 1;
            order.pop();
        }
    }
    if over {
        each(order);
    }
}

/// Operations that start, have answers and end in every order there is, with a wait that is given
/// up between some of it: each says all that it has to, once and in order.
#[test]
fn operations_in_every_order() {
    use Happens::*;
    let scripts: [&[Happens]; 3] = [
        &[Starts("1", r#"subscription { listen(to: "a") { number slow(turns: 1) } }"#), Comes("a", 1), Comes("a", 2), Ends("a")],
        &[Starts("2", r#"subscription { later(to: "b") }"#), Comes("b", 0), Comes("b", 3), Ends("b")],
        &[Starts("3", r#"{ wait(on: "c") }"#), Comes("c", 4)],
    ];
    let slow = |number: i32| data("1", &format!(r#"{{"listen":{{"number":{number},"slow":{number}}}}}"#));
    let expected = [vec![slow(1), slow(2), complete("1")], vec![data("2", r#"{"later":3}"#), complete("2")], vec![data("3", r#"{"wait":4}"#), complete("3")]];
    let (kit, woken, mut orders) = (Kit::new(), Arc::new(Woken::default()), 0);
    merges(&scripts, &mut vec![0; 3], &mut Vec::new(), &mut |order| {
        // After which of them there is a wait, as bits.
        for waits in [0, 0b11_1111_1111, 0b01_0101_0101, 0b10_1010_1010, 0b11_0011_0011] {
            let (mut socket, mut all) = (kit.connect().time(HOUR), Vec::new());
            for (at, happens) in order.iter().enumerate() {
                match *happens {
                    Starts(id, document) => socket.receive(&subscribe(id, document)),
                    Comes(name, number) => kit.hub.send(name, number),
                    Ends(name) => kit.hub.end(name),
                }
                if waits & (1 << at) != 0
                    && let Poll::Ready(frame) = woken.poll_once(pin!(socket.next()))
                {
                    all.push(line(frame));
                }
            }
            all.extend(said(&mut socket));
            for (id, expected) in ["1", "2", "3"].iter().zip(&expected) {
                assert_eq!(of(id, &all), *expected, "{order:?}, {waits:b}");
            }
            assert_eq!((all.len(), socket.operations(), socket.deadline()), (7, 0, None), "{order:?}, {waits:b}");
            drop(socket);
            assert_eq!(kit.hub.all_listeners(), 0);
            kit.clear();
        }
        orders += 1;
    });
    assert_eq!(orders, 3150);
}

/// The time may be over at any moment of an answer that is being made. Whatever was said by then
/// was said, and what follows is an end, and not two.
#[test]
fn a_time_that_is_over_at_any_moment() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let answers = |said: &[String]| said.iter().map(|text| text.contains(r#""type":"next""#)).collect::<Vec<_>>();
    let mut stopped = 0;
    for polls in 0..40 {
        let mut socket = kit.connect().time(HOUR);
        socket.receive(&subscribe("1", "mutation { add(by: 1, turns: 6) then: add(by: 1, turns: 6) }"));
        socket.receive(&subscribe("2", "subscription { count(to: 9) }"));
        socket.receive(&subscribe("3", &opens("a")));
        let mut all = Vec::new();
        for poll in 0..polls {
            if poll == 5 {
                kit.hub.send("a", 1);
            }
            if let Poll::Ready(frame) = woken.poll_once(pin!(socket.next())) {
                all.push(line(frame));
            }
        }
        socket.expire(later());
        all.extend(said(&mut socket));
        assert_eq!(answers(&of("1", &all)), [true, false], "after {polls}: {all:?}");
        stopped += usize::from(of("1", &all)[0].contains("the request was stopped"));
        // The first wait comes to it, and it opens.
        let count = of("2", &all);
        assert!(if polls == 0 { count == [not_opened("2")] } else { count.len() == 10 }, "after {polls}: {all:?}");
        let opening = of("3", &all);
        assert!(opening.is_empty() || opening == [opening_stopped("3")], "after {polls}: {all:?}");
        assert_eq!(socket.operations(), usize::from(opening.is_empty()));
        drop(socket);
        kit.clear();
    }
    assert!((5..40).contains(&stopped), "{stopped} were stopped");
}

/// Many at once, each with answers of its own, whose waits are given up and whose turns mix.
#[test]
fn many_operations_at_once() {
    for seed in 0..20 {
        let (kit, woken, mut random) = (Kit::new(), Arc::new(Woken::default()), Random(seed));
        let mut socket = kit.connect().limit(40).time(HOUR);
        let (mut all, mut expected) = (Vec::new(), Vec::new());
        while expected.len() < 200 || socket.operations() > 0 {
            if expected.len() < 200 && random.below(3) == 0 {
                let id = expected.len().to_string();
                let (to, turns) = (random.below(6), random.below(4));
                let (document, answers) = match random.below(3) {
                    0 => (format!("subscription {{ count(to: {to}) }}"), (1..=to).map(|number| data(&id, &format!(r#"{{"count":{number}}}"#))).collect()),
                    1 => (format!("mutation {{ add(by: 0, turns: {turns}) }}"), vec![data(&id, r#"{"add":0}"#)]),
                    _ => (format!("{{ hello(name: \"{id}\") }}"), vec![data(&id, &format!(r#"{{"hello":"hello, {id}"}}"#))]),
                };
                let full = socket.operations() == 40;
                socket.receive(&subscribe(&id, &document));
                expected.push((id.clone(), if full { vec![too_many(&id, 40)] } else { answers.into_iter().chain([complete(&id)]).collect() }));
            } else if let Poll::Ready(frame) = woken.poll_once(pin!(socket.next())) {
                all.push(line(frame));
            }
        }
        for (id, expected) in &expected {
            assert_eq!(of(id, &all), *expected, "with seed {seed}");
        }
        assert_eq!(all.len(), expected.iter().map(|(_, expected)| expected.len()).sum::<usize>());
        assert_eq!(socket.deadline(), None);
    }
}
