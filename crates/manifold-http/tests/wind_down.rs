//! A connection whose server is to leave and is to cut nobody's answer short
//! ([`Socket::wind_down`]): its subscriptions end, and what has one answer goes on to it.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use http_kit::{Woken, block_on};
use manifold_engine::{Cut, Request, Stop};
use manifold_http::{Frame, Socket};
use manifold_plan::{Reply, Step};
use socket_kit::*;

/// What is said for a `wait` that is answered with `number`.
fn waited(id: &str, number: i32) -> [String; 2] {
    [data(id, &format!(r#"{{"wait":{number}}}"#)), complete(id)]
}

// ---- What runs --------------------------------------------------------------------------

/// Each of them, however far it had come: one that opened ends, whether it has an event to answer
/// or not, and one that had not is refused. What they listened to is let go of.
#[test]
fn every_subscription_ends() {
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
    assert_eq!((socket.operations(), socket.is_closed()), (7, false), "until the client is told");
    let all = said(&mut socket);
    for id in ["idle", "event", "late", "between"] {
        assert_eq!(of(id, &all), [complete(id)]);
    }
    for id in ["opens", "new", "new, opens"] {
        assert_eq!(of(id, &all), [not_opened(id)]);
    }
    assert_eq!((all.len(), socket.operations(), socket.deadline(), socket.is_closed()), (7, 0, None, false));
    assert_eq!((kit.hub.all_listeners(), kit.hub.opened("f"), kit.hub.opened("g")), (0, 0, 0));
}

/// What has one answer goes on to it, whether it waits, was answered already, or was never polled,
/// and what it does is done once.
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
    assert_eq!(of("ends", &all), [complete("ends")]);
    assert_eq!(of("runs", &all), [data("runs", r#"{"add":1,"then":3}"#), complete("runs")]);
    assert_eq!(of("new", &all), [data("new", HELLO), complete("new")]);
    assert_eq!((all.len(), socket.operations(), kit.sum()), (5, 2, 3));
    // However long that takes, and with all that it waits for.
    for _ in 0..3 {
        assert_eq!(said(&mut socket), [""; 0]);
    }
    kit.hub.send("c", 1);
    assert_eq!(said(&mut socket), waited("new, waits", 1));
    kit.hub.send("a", 2);
    assert_eq!((said(&mut socket), socket.operations()), (waited("waits", 2).to_vec(), 0));
}

/// Its `complete` alone is left to say, and it says it.
#[test]
fn an_answer_that_was_sent_is_completed() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said_first(&mut socket, 1), [data("1", HELLO)]);
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations()), (vec![complete("1")], 0));
}

/// The answer to an event is a subscription's, which ends: it has what was resolved by then, as it
/// has where the request is stopped.
#[test]
fn the_answer_to_an_event_that_is_being_made() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number held(by: "b") } }"#));
    (1..3).for_each(|number| kit.hub.send("a", number));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    let (frame, reply) = block_on(socket.next_with_reply());
    let answer = format!(r#"{{"errors":{},"data":{{"listen":{{"number":1,"held":null}}}}}}"#, cut("held", 41, r#""listen","held""#));
    assert_eq!(line(frame), next("1", &answer));
    assert!(matches!(reply, Some(Reply::Answered(response)) if response.cut == Some(Cut::Stop)));
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (vec![complete("1")], 0, 0));
}

/// At whatever moment it comes, the events that were answered are those from the first on, each
/// once, and a mutation is whole.
#[test]
fn a_connection_that_winds_down_at_any_moment() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let mut ends = [0; 3];
    for polls in 0..40 {
        let (mut socket, mut all) = (kit.connect(), Vec::new());
        socket.receive(&subscribe("1", "mutation { add(by: 1, turns: 6) then: add(by: 1, turns: 6) }"));
        socket.receive(&subscribe("2", "subscription { count(to: 9) }"));
        let mut poll_once = |socket: &mut Socket<'_>| all.extend(ready(woken.poll_once(pin!(socket.next()))));
        (0..polls).for_each(|_| poll_once(&mut socket));
        socket.wind_down();
        (0..40).for_each(|_| poll_once(&mut socket));
        assert_eq!(of("1", &all), [data("1", r#"{"add":1,"then":2}"#), complete("1")], "after {polls}");
        let counted = of("2", &all);
        let (last, answers) = counted.split_last().unwrap();
        let expected: Vec<String> = (1..=answers.len()).map(|number| data("2", &format!(r#"{{"count":{number}}}"#))).collect();
        assert_eq!(answers, expected, "after {polls}");
        assert_eq!(*last, if polls == 0 { not_opened("2") } else { complete("2") }, "after {polls}");
        assert_eq!((socket.operations(), kit.sum()), (0, 2));
        ends[if polls == 0 {
            0
        } else if answers.len() < 9 {
            1
        } else {
            2
        }] += 1;
        drop(socket);
        kit.clear();
    }
    assert!(ends.iter().all(|count| *count > 0), "{ends:?}");
}

fn ready(polled: Poll<Frame>) -> Option<String> {
    match polled {
        Poll::Ready(frame) => Some(line(frame)),
        Poll::Pending => None,
    }
}

// ---- What is asked for afterwards -------------------------------------------------------

/// A subscription is refused, and is not asked to open. Anything else runs as ever, and what is
/// wrong with an operation is said as ever.
#[test]
fn what_is_asked_for_afterwards() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.wind_down();
    for _ in 0..2 {
        for document in [listen("a"), opens("a"), "subscription { count(to: 2) }".to_owned(), r#"subscription { refuse(with: "no") }"#.to_owned()] {
            // The id is free again each time.
            socket.receive(&subscribe("1", &document));
            let (frame, reply) = block_on(socket.next_with_reply());
            assert_eq!(line(frame), not_opened("1"), "{document}");
            assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == Step::Source), "{document}");
            assert_eq!((said(&mut socket), socket.operations(), kit.hub.opened("a")), (Vec::new(), 0, 0), "{document}");
        }
        socket.receive(&subscribe("1", "{ hello }"));
        assert_eq!(said(&mut socket), [data("1", HELLO), complete("1")]);
        socket.receive(&subscribe("1", "mutation { add(by: 0, turns: 3) }"));
        assert_eq!(said(&mut socket), [data("1", r#"{"add":0}"#), complete("1")]);
        socket.receive(&subscribe("1", "subscription { nothing }"));
        assert_eq!(said(&mut socket), [error("1", &reason("type `Subscription` has no field `nothing`", 16))]);
        socket.receive(&subscribe("1", "subscription ($to: Int!) { count(to: $to) }"));
        assert_eq!(said(&mut socket), [error("1", &reason("variable `$to` of type `Int!` is given no value", 15))]);
    }
    // It goes by the operation that is asked for, and not by what else the document has.
    let both = http_kit::quoted("subscription A { count(to: 1) } query B { hello }");
    socket.receive(&subscribe_with("a", &format!(r#"{{"query":{both},"operationName":"A"}}"#)));
    socket.receive(&subscribe_with("b", &format!(r#"{{"query":{both},"operationName":"B"}}"#)));
    assert_eq!(said(&mut socket), [error("a", &reason("the subscription was not opened: the request was stopped", 18)), data("b", HELLO), complete("b")]);
    // The protocol is what it was.
    socket.receive(Socket::PING);
    assert_eq!(said(&mut socket), [PONG]);
    socket.receive(&subscribe("1", &wait("a")));
    socket.receive(&subscribe("1", &listen("a")));
    assert_eq!(said(&mut socket), ["4409: Subscriber for 1 already exists"]);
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
    assert_eq!(said(&mut socket), [complete("1")]);
    socket.receive(&subscribe("1", &listen("a")));
    socket.wind_down();
    assert_eq!(said(&mut socket), [not_opened("1")]);
    socket.wind_down();
    kit.hub.send("b", 1);
    assert_eq!((said(&mut socket), socket.operations()), (waited("2", 1).to_vec(), 0));
}

/// Before the acknowledgement was sent, which is the first message all the same; where nothing
/// runs; and where the connection is closed, which it stays.
#[test]
fn a_connection_with_nothing_to_end() {
    let kit = Kit::new();
    let mut socket = Socket::new(&kit.endpoint, Request::default());
    socket.receive(&subscribe("1", &listen("a")));
    socket.wind_down();
    assert_eq!(said(&mut socket), [ACK.to_owned(), not_opened("1")]);
    socket.wind_down();
    assert_eq!((said(&mut socket), socket.operations(), socket.is_closed()), (Vec::new(), 0, false));
    socket.receive("?");
    let closed = said(&mut socket);
    socket.wind_down();
    assert!(socket.is_closed() && closed.len() == 1);
    assert_eq!(said(&mut socket), closed);
}

// ---- The order --------------------------------------------------------------------------

/// What is the connection's goes first, and then each operation in its turn: an end waits for its
/// turn as an answer does.
#[test]
fn the_order_of_the_ends() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2", "3"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    assert_eq!(said_first(&mut socket, 1), [data("1", r#"{"always":1}"#)]);
    socket.receive(&subscribe("4", "{ hello }"));
    socket.wind_down();
    socket.receive(Socket::PING);
    socket.receive(&subscribe("5", "subscription { always(say: 5) }"));
    // It is the second's turn. The second and the third were never polled, and the others came
    // behind the first, which had its turn.
    assert_eq!(said(&mut socket), [PONG.to_owned(), not_opened("2"), not_opened("3"), complete("1"), data("4", HELLO), not_opened("5"), complete("4")]);
}

/// The client may be done with one before it is told.
#[test]
fn a_complete_from_the_client() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for (id, document) in [("1", listen("a")), ("2", opens("b")), ("3", wait("c")), ("4", listen("d"))] {
        socket.receive(&subscribe(id, &document));
    }
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    ["1", "2", "3"].iter().for_each(|id| socket.receive(&complete(id)));
    assert_eq!((said(&mut socket), socket.operations(), kit.hub.all_listeners()), (vec![complete("4")], 0, 0));
}

// ---- Together with the rest -------------------------------------------------------------

/// The time of what goes on is over when it is, and a subscription that was ended has nothing
/// more to be stopped for.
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
    let ends = said(&mut socket);
    assert_eq!((of("2", &ends), of("3", &ends), ends.len()), (vec![not_opened("2")], vec![complete("3")], 2));
    assert_eq!((socket.deadline(), socket.operations()), (Some(deadline), 1));
    socket.receive(&subscribe("4", &wait("d")));
    socket.receive(&subscribe("5", &opens("e")));
    kit.hub.send("d", 1);
    assert_eq!(said(&mut socket).len(), 3);
    socket.expire(later());
    assert_eq!((said(&mut socket), socket.operations(), socket.deadline()), (wait_stopped("1").to_vec(), 0, None));

    // Both at once, in either order.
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
        let all = said(&mut socket);
        assert_eq!((of("1", &all), of("2", &all), of("3", &all)), (wait_stopped("1").to_vec(), vec![not_opened("2")], vec![complete("3")]));
        assert_eq!((all.len(), socket.operations()), (4, 0));
    }
}

/// An operation takes its place until the client was told of its end, whatever ends it, and also
/// one that is refused because the connection winds down. Where there is no place, that is what is
/// said.
#[test]
fn a_connection_that_winds_down_with_a_limit() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(2);
    socket.receive(&subscribe("1", &listen("a")));
    socket.receive(&subscribe("2", &wait("b")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.wind_down();
    socket.receive(&subscribe("3", "{ hello }"));
    socket.receive(&subscribe("3", &listen("c")));
    assert_eq!(said(&mut socket), [too_many("3", 2), complete("1"), too_many("3", 2)]);

    for _ in 0..3 {
        socket.receive(&subscribe("3", &listen("c")));
        assert_eq!(socket.operations(), 2);
        socket.receive(&subscribe("4", "{ hello }"));
        assert_eq!(said(&mut socket), [too_many("4", 2), not_opened("3")]);
        assert_eq!(socket.operations(), 1);
    }
    socket.receive(&subscribe("4", "{ hello }"));
    assert_eq!(said(&mut socket), [data("4", HELLO), complete("4")]);
}

/// A stop of the connection is another thing: it ends what goes on, also after the connection
/// began to wind down, and winding down is no stop of it or of another with the same request.
#[test]
fn a_connection_that_winds_down_and_is_stopped() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let [mut socket, mut other] = [(); 2].map(|()| kit.connect_with(Request::default().stop(&stop)));
    other.receive(&subscribe("1", &listen("a")));
    for (id, document) in [("1", wait("b")), ("2", listen("c"))] {
        socket.receive(&subscribe(id, &document));
    }
    assert!(said(&mut socket).is_empty() && said(&mut other).is_empty());
    socket.wind_down();
    assert!(!stop.is_set());
    assert_eq!((said(&mut socket), said(&mut other)), (vec![complete("2")], Vec::new()));
    kit.hub.send("a", 1);
    other.receive(&subscribe("2", "subscription { count(to: 0) }"));
    assert_eq!(said(&mut other), [number("1", 1), complete("2")]);

    stop.now();
    socket.receive(&subscribe("3", &listen("c")));
    let all = said(&mut socket);
    assert_eq!((of("1", &all), of("3", &all), all.len()), (wait_stopped("1").to_vec(), vec![not_opened("3")], 3));
    assert_eq!((socket.operations(), said(&mut other)), (0, vec![complete("1")]));
}

// ---- Replies ----------------------------------------------------------------------------

/// A `complete` has none, and a subscription that is refused has its refusal.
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
    while socket.operations() > 0 {
        let (frame, reply) = block_on(socket.next_with_reply());
        let kind = match reply {
            None => "none".to_owned(),
            Some(Reply::Refused(refusal)) => format!("{:?}", refusal.step),
            Some(Reply::Answered(response)) => format!("{:?}", response.cut),
        };
        found.push((line(frame), kind));
    }
    let [answer, over] = waited("3", 1);
    let expected = [(complete("1"), "none"), (not_opened("2"), "Source"), (answer, "None"), (over, "none")];
    assert_eq!(found, expected.map(|(text, kind)| (text, kind.to_owned())));
}
