//! A resolver that panics while a connection is asked what it has ([`Socket::next`]). Nothing here
//! contains the panic: it comes out, and whoever does contain it may ask again. Then the operation
//! that it came from has ended, and the client is told so, and the others go on.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use http_kit::{EVENTS, Woken, asking, block_on, post};
use manifold_engine::{Request, Stop};
use manifold_http::{Answer, HttpRequest, Socket};
use manifold_plan::Value;
use socket_kit::*;

/// What a client is told of an operation that a panic came out of.
fn failed(id: &str) -> String {
    error(id, r#"[{"message":"the server failed to answer this operation"}]"#)
}

fn panics(turns: usize) -> String {
    format!("{{ hello panics(turns: {turns}) }}")
}

/// A subscription to a channel whose number 13 is not to be heard.
fn lucky(to: &str, turns: usize) -> String {
    format!(r#"subscription {{ listen(to: "{to}") {{ lucky(turns: {turns}) }} }}"#)
}

fn luck(id: &str, number: i32) -> String {
    data(id, &format!(r#"{{"listen":{{"lucky":{number}}}}}"#))
}

/// Asks what is to be sent, for as long as it wakes itself. `None` if nothing is there, and an error
/// if it panicked.
fn asked(socket: &mut Socket<'_>) -> Result<Option<String>, ()> {
    let woken = Arc::new(Woken::default());
    match catch_unwind(AssertUnwindSafe(|| woken.poll(pin!(socket.next())))) {
        Ok(Poll::Ready((frame, _))) => Ok(Some(line(frame))),
        Ok(Poll::Pending) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Everything that is to be sent, and how many panics came out in the meantime.
#[track_caller]
fn said_through(socket: &mut Socket<'_>) -> (Vec<String>, usize) {
    let (mut said, mut panics) = (Vec::new(), 0);
    for _ in 0..1_000 {
        match asked(socket) {
            Ok(Some(text)) => said.push(text),
            Ok(None) => return (said, panics),
            Err(()) => panics += 1,
        }
        if socket.is_closed() {
            return (said, panics);
        }
    }
    panic!("there is no end to it: {:?}", &said[..10]);
}

/// A connection on which the operation `1` has just panicked, with whatever else `started` has.
fn after_a_panic<'a>(kit: &'a Kit, request: Request<'a>, started: &[(&str, &str)]) -> Socket<'a> {
    let mut socket = kit.connect_with(request).time(HOUR);
    started.iter().for_each(|(id, document)| socket.receive(&subscribe(id, document)));
    assert_eq!(asked(&mut socket), Err(()), "{started:?}");
    socket
}

// ---- Where it comes from ----------------------------------------------------------------

/// The operation has ended, with one `error` and nothing else, and no reply for a log. Whatever it
/// was, and however far it had come: as it was first asked or later, where something is waited for
/// and where not.
#[test]
fn an_operation_that_panics() {
    for document in [
        panics(0),
        panics(3),
        "{ hello broken }".to_owned(),
        "subscription { panics }".to_owned(),
        "subscription { panics(turns: 3) }".to_owned(),
        "subscription { bursts(after: 0) }".to_owned(),
    ] {
        let kit = Kit::new();
        let mut socket = kit.connect().time(HOUR);
        socket.receive(&subscribe("1", &document));
        assert_eq!(asked(&mut socket), Err(()), "{document}");
        let (frame, reply) = block_on(socket.next());
        assert_eq!((line(frame), reply.is_none()), (failed("1"), true), "{document}");
        assert_eq!((said(&mut socket), socket.operations(), socket.deadline(), socket.is_closed()), (Vec::new(), 0, None, false), "{document}");
        // The connection is as good as it was.
        socket.receive(&subscribe("1", "{ hello }"));
        assert_eq!(said(&mut socket), [data("1", HELLO), complete("1")], "{document}");
    }
}

/// The answers that it had are there, and what it listened to is let go of with the panic.
#[test]
fn a_subscription_that_panics_at_an_event() {
    for turns in [0, 3] {
        let kit = Kit::new();
        let mut socket = kit.connect();
        socket.receive(&subscribe("1", &lucky("a", turns)));
        for number in [12, 13, 14] {
            kit.hub.send("a", number);
        }
        assert_eq!(asked(&mut socket), Ok(Some(luck("1", 12))));
        assert_eq!(asked(&mut socket), Err(()));
        assert_eq!(said(&mut socket), [failed("1")]);
        assert_eq!((socket.operations(), kit.hub.all_listeners()), (0, 0));
    }
    // Its source, behind two events.
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "subscription { bursts(after: 2) }"));
    assert_eq!(said_through(&mut socket), (vec![data("1", r#"{"bursts":1}"#), data("1", r#"{"bursts":2}"#), failed("1")], 1));
}

// ---- The others -------------------------------------------------------------------------

/// Each of them goes on where it was, whichever started first: one that waits for its answer, its
/// opening or its event, one that is answering an event, and one that has an answer there.
#[test]
fn the_others_go_on() {
    let others = [
        ("waits", wait("a")),
        ("opens", opens("b")),
        ("idle", listen("c")),
        ("answers", r#"subscription { listen(to: "d") { number held(by: "e") } }"#.to_owned()),
        ("counts", "subscription { count(to: 2) }".to_owned()),
        ("adds", "mutation { add(by: 1, turns: 9) }".to_owned()),
    ];
    for place in 0..=others.len() {
        for document in [panics(0), panics(4), "subscription { panics }".to_owned(), lucky("unlucky", 0), lucky("unlucky", 4)] {
            let kit = Kit::new();
            let mut socket = kit.connect();
            let mut started: Vec<(&str, &str)> = others.iter().map(|(id, document)| (*id, &**document)).collect();
            started.insert(place, ("1", &document));
            started.iter().for_each(|(id, document)| socket.receive(&subscribe(id, document)));
            kit.hub.send("unlucky", 13);
            kit.hub.send("d", 1);
            let (all, panics) = said_through(&mut socket);
            assert_eq!((panics, of("1", &all)), (1, vec![failed("1")]), "{document} at {place}");
            assert_eq!(of("counts", &all), [1, 2].map(|number| data("counts", &format!(r#"{{"count":{number}}}"#))).into_iter().chain([complete("counts")]).collect::<Vec<_>>());
            assert_eq!(of("adds", &all), [data("adds", r#"{"add":1}"#), complete("adds")]);
            assert_eq!((all.len(), socket.operations(), kit.sum()), (6, 4, 1), "{document} at {place}: {all:?}");

            ["a", "b", "b", "c", "e"].iter().for_each(|name| kit.hub.send(name, 5));
            let (all, panics) = said_through(&mut socket);
            assert_eq!((of("waits", &all), of("opens", &all)), (vec![data("waits", r#"{"wait":5}"#), complete("waits")], vec![data("opens", r#"{"later":5}"#)]));
            assert_eq!((of("idle", &all), of("answers", &all)), (vec![number("idle", 5)], vec![data("answers", r#"{"listen":{"number":1,"held":5}}"#)]));
            assert_eq!((all.len(), panics, socket.operations()), (5, 0, 3));
        }
    }
}

/// Each ends by itself, with an `error` of its own, and nothing is said twice.
#[test]
fn two_operations_that_panic_at_once() {
    for (first, second) in [(panics(0), panics(0)), (panics(2), "subscription { panics(turns: 2) }".to_owned()), (lucky("a", 0), lucky("b", 3))] {
        let kit = Kit::new();
        let mut socket = kit.connect();
        for (id, document) in [("1", &first), ("between", &"{ hello }".to_owned()), ("2", &second), ("idle", &listen("c"))] {
            socket.receive(&subscribe(id, document));
        }
        ["a", "b"].iter().for_each(|name| kit.hub.send(name, 13));
        let (mut all, panics) = said_through(&mut socket);
        all.sort();
        let mut expected = vec![failed("1"), failed("2"), data("between", HELLO), complete("between")];
        expected.sort();
        assert_eq!((all, panics, socket.operations()), (expected, 2, 1));
        kit.hub.send("c", 1);
        assert_eq!(said(&mut socket), [number("idle", 1)]);
    }
}

/// Whose turn it is stays whose turn it is.
#[test]
fn a_panic_takes_no_turn_with_it() {
    let answer = |id: &str| data(id, &format!(r#"{{"always":{id}}}"#));
    for place in 0..3 {
        let kit = Kit::new();
        let mut socket = kit.connect();
        let (mut ids, unlucky) = (vec!["1", "2", "3"], lucky("a", 0));
        for (at, id) in ids.iter().enumerate() {
            if at == place {
                socket.receive(&subscribe("unlucky", &unlucky));
            }
            socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
        }
        assert_eq!(said_first(&mut socket, 3), ["1", "2", "3"].map(answer));
        kit.hub.send("a", 13);
        let (mut said, mut panics) = (Vec::new(), 0);
        while said.len() < 7 {
            match asked(&mut socket) {
                Ok(text) => said.extend(text),
                Err(()) => panics += 1,
            }
        }
        assert_eq!((panics, of("unlucky", &said)), (1, vec![failed("unlucky")]));
        said.retain(|text| *text != failed("unlucky"));
        ids.extend(ids.clone());
        assert_eq!(said, ids.iter().map(|id| answer(id)).collect::<Vec<_>>(), "{place}");
    }
}

// ---- Before the client is told ----------------------------------------------------------

/// A message that comes between the panic and the `error` finds the operation ended: its id is free,
/// it takes no place, and the `error` is said once, before anything of what has the id next.
#[test]
fn a_message_between_the_panic_and_the_error() {
    let kit = Kit::new();
    let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0))]).limit(1);
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(socket.operations(), 1);
    assert_eq!(said(&mut socket), [failed("1"), data("1", HELLO), complete("1")]);

    let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0)), ("2", &wait("a"))]);
    socket.receive(Socket::PING);
    assert_eq!((socket.operations(), said(&mut socket)), (1, vec![failed("1"), PONG.to_owned()]));
    // One that closes the connection closes it, and nothing more is said of the operation.
    let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0))]);
    socket.receive("?");
    let closed = said(&mut socket);
    assert!(closed.len() == 1 && closed[0].starts_with("4400: "), "{closed:?}");
    assert_eq!(socket.operations(), 0);
}

/// The client is done with an operation that it does not know to be over. It may use the id again,
/// and would take what is still said under it for the other.
#[test]
#[ignore = "`Socket::receive` keeps the `error` for a `complete` that comes before it was sent, though nothing more is to be sent for that id; so it does with the `error` of an operation too many"]
fn a_complete_between_the_panic_and_the_error() {
    let kit = Kit::new();
    let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0))]);
    socket.receive(&complete("1"));
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 0));

    let mut socket = kit.connect().limit(0);
    socket.receive(&subscribe("1", "{ hello }"));
    socket.receive(&complete("1"));
    assert_eq!(said(&mut socket), [""; 0]);
}

/// A `complete` for it changes nothing of the others.
#[test]
fn a_complete_for_what_panicked_ends_nothing_else() {
    let kit = Kit::new();
    let mut socket = after_a_panic(&kit, Request::default(), &[("0", &wait("a")), ("1", &panics(0)), ("2", &wait("b"))]);
    socket.receive(&complete("1"));
    assert_eq!(socket.operations(), 2);
    ["a", "b"].iter().for_each(|name| kit.hub.send(name, 1));
    let all = said(&mut socket);
    assert_eq!((of("0", &all), of("2", &all)), (vec![data("0", r#"{"wait":1}"#), complete("0")], vec![data("2", r#"{"wait":1}"#), complete("2")]));
}

/// As soon as the panic is out, and before the connection is asked for anything more.
#[test]
#[ignore = "an operation that panicked is taken out by the next call of `next` or `receive`, and is counted until then, with its deadline"]
fn the_count_and_the_deadline_right_after_a_panic() {
    let kit = Kit::new();
    let socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0))]);
    assert_eq!((socket.operations(), socket.deadline()), (0, None));
}

/// The deadline of another is its own, and its time is over when it is.
#[test]
fn a_panic_and_the_time_of_another() {
    let kit = Kit::new();
    for expires_at_once in [true, false] {
        let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0)), ("2", &wait("a"))]);
        if expires_at_once {
            socket.expire(later());
            assert_eq!(said(&mut socket), [&[failed("1")][..], &wait_stopped("2")].concat());
        } else {
            assert_eq!(said(&mut socket), [failed("1")]);
            assert!(socket.deadline().is_some_and(|deadline| deadline > Instant::now()));
            socket.expire(later());
            assert_eq!(said(&mut socket), wait_stopped("2"));
        }
        assert_eq!((socket.operations(), socket.deadline()), (0, None));
    }
}

/// A stop that comes in between ends the others, and the one that panicked has its `error`.
#[test]
fn a_panic_and_a_stop() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut socket = after_a_panic(&kit, Request::default().stop(&stop), &[("1", &panics(0)), ("2", &wait("a")), ("3", &listen("b"))]);
    stop.now();
    let all = said(&mut socket);
    assert_eq!((of("1", &all), of("2", &all), of("3", &all)), (vec![failed("1")], wait_stopped("2").to_vec(), vec![not_opened("3")]));
    assert_eq!((all.len(), socket.operations()), (4, 0));
}

/// A connection that winds down goes on past a panic to the answers of the others, and is closed
/// when they are there.
#[test]
fn a_panic_on_a_connection_that_winds_down() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (id, document) in [("1", r#"{ wait(on: "a") panics(turns: 9) }"#.to_owned()), ("2", wait("b")), ("3", listen("c"))] {
        socket.receive(&subscribe(id, &document));
    }
    socket.wind_down();
    assert_eq!(said_through(&mut socket), (vec![failed("1")], 1));
    kit.hub.send("b", 1);
    assert_eq!(said(&mut socket), [data("2", r#"{"wait":1}"#), complete("2"), AWAY.to_owned()]);

    let mut socket = kit.connect();
    socket.receive(&subscribe("1", &panics(0)));
    socket.wind_down();
    assert_eq!(said_through(&mut socket), (vec![failed("1"), AWAY.to_owned()], 1));
}

/// The server may be told to leave just then. What panicked is not the other's to end for.
#[test]
#[ignore = "`Socket::wind_down` takes operations out while the place of the one that panicked is noted, and not taken out yet: the note is then of another, or of none, which panics"]
fn a_connection_that_winds_down_right_after_a_panic() {
    let kit = Kit::new();
    for (started, goes_on) in [
        (vec![("1", panics(0))], None),
        (vec![("1", "subscription { panics }".to_owned())], None),
        (vec![("0", opens("a")), ("1", panics(0))], None),
        (vec![("0", opens("a")), ("1", panics(0)), ("2", wait("b"))], Some("b")),
    ] {
        let started: Vec<(&str, &str)> = started.iter().map(|(id, document)| (*id, &**document)).collect();
        let mut socket = after_a_panic(&kit, Request::default(), &started);
        socket.wind_down();
        let (mut all, mut panics) = said_through(&mut socket);
        if let Some(name) = goes_on {
            assert_eq!((&all, socket.operations()), (&vec![failed("1")], 1), "{started:?}");
            kit.hub.send(name, 1);
            let (more, again) = said_through(&mut socket);
            all.extend(more);
            panics += again;
            assert_eq!(of("2", &all), [data("2", r#"{"wait":1}"#), complete("2")]);
        }
        assert_eq!((panics, all.last().map(String::as_str), socket.operations()), (0, Some(AWAY), 0), "{started:?}");
    }
}

/// Dropping it after a panic ends the others, as it does at any time.
#[test]
fn a_connection_that_is_dropped_after_a_panic() {
    let kit = Kit::new();
    let socket = after_a_panic(&kit, Request::default(), &[("0", &listen("a")), ("1", &panics(0)), ("2", &wait("b"))]);
    assert_eq!(kit.hub.all_listeners(), 1);
    drop(socket);
    assert_eq!(kit.hub.all_listeners(), 0);
}

// ---- Outside an operation ---------------------------------------------------------------

/// What writes extensions is the server's own, and no operation of the client's.
#[test]
#[ignore = "a panic in a function that writes extensions comes out of `Socket::next` after the answer was taken, and is not noted: the next call goes on, and the client has a `complete` and never the answer"]
fn a_function_for_extensions_that_panics() {
    let kit = Kit::with(|endpoint| endpoint.reply_extensions(|_, _| panic!("a function of the tests panics")));
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(asked(&mut socket), Err(()));
    // Whatever becomes of the connection, the client is not told that it has had its answer.
    assert_ne!(asked(&mut socket), Ok(Some(complete("1"))));
}

/// A panic that comes out of one connection is nothing to another of the same endpoint.
#[test]
fn another_connection() {
    let kit = Kit::with(|endpoint| endpoint.error_extensions(|_| Some(Value::Null)));
    let mut other = kit.connect();
    other.receive(&subscribe("1", &wait("a")));
    assert_eq!(said(&mut other), [""; 0]);
    let mut socket = after_a_panic(&kit, Request::default(), &[("1", &panics(0))]);
    kit.hub.send("a", 1);
    assert_eq!(said(&mut other), [data("1", r#"{"wait":1}"#), complete("1")]);
    assert_eq!(said(&mut socket), [failed("1")]);
}

/// A response and a stream of events are over with their panic: there is one request, which failed.
/// What gives them is not asked again.
#[test]
fn a_response_and_a_stream() {
    let kit = Kit::new();
    let body = asking(&panics(3));
    let caught = |accept: Option<&str>| {
        let served = || block_on(kit.endpoint.serve(HttpRequest { accept, ..post(&body) }, Request::default()));
        catch_unwind(AssertUnwindSafe(|| match served() {
            Answer::Whole(..) => 1,
            Answer::Events(mut events) => std::iter::from_fn(|| block_on(events.next())).count(),
        }))
        .is_err()
    };
    assert_eq!([caught(None), caught(Some(EVENTS))], [true; 2]);

    let body = asking(&lucky("a", 0));
    let Answer::Events(mut events) = block_on(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default())) else { panic!("it is answered with events") };
    [12, 13, 14].iter().for_each(|number| kit.hub.send("a", *number));
    assert!(block_on(events.next()).is_some());
    for _ in 0..2 {
        assert!(catch_unwind(AssertUnwindSafe(|| block_on(events.next()))).is_err());
    }
    assert_eq!(kit.hub.all_listeners(), 0);
}
