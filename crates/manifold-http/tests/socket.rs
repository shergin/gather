//! The server's side of the WebSocket protocol `graphql-transport-ws`: what a connection says
//! for what its client sends. Each test holds [`Socket`] to the protocol's own text.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::collections::{BTreeMap, VecDeque};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use http_kit::{Json, Random, Woken, block_on};
use hub_kit::{Viewer, nothing_else_ran};
use manifold_engine::{Budget, Context, Error, Request, Stop};
use manifold_http::{Close, Frame, Hello, Socket};
use manifold_plan::{OperationType, Reply, Step, Value};
use socket_kit::*;

const INIT: &str = r#"{"type":"connection_init"}"#;

// ---- The start of a connection ----------------------------------------------------------

/// The payload is handed over as a value, and null if there is none.
#[test]
fn a_connection_starts_with_connection_init() {
    let object = |members: Vec<(&str, Value)>| Value::Object(members.into_iter().map(|(name, value)| (name.into(), value)).collect());
    for (text, payload) in [
        (INIT, Value::Null),
        (r#"{"type":"connection_init","payload":null}"#, Value::Null),
        (r#"{"payload":{},"type":"connection_init"}"#, object(vec![])),
        (
            " {\n\"payload\" : { \"token\":\t[1, \"}\\\"é\"] } , \"type\" : \"connection_init\" } ",
            object(vec![("token", Value::List(vec![Value::Int("1".into()), Value::String("}\"é".into())]))]),
        ),
        (r#"{"t\u0079pe":"connection\u005finit","p\u0061yload":{"\u0061":"\u0041"}}"#, object(vec![("a", Value::String("A".into()))])),
        // It is the server's to say what comes of a name that is there twice.
        (r#"{"type":"connection_init","payload":{"a":1.50,"a":null}}"#, object(vec![("a", Value::Float("1.50".into())), ("a", Value::Null)])),
        // A member that the protocol does not have is passed over.
        (r#"{"type":"connection_init","at":[{"type":"ping","payload":1}]}"#, Value::Null),
    ] {
        assert_eq!(Socket::hello(text), Ok(Hello::Init(payload)), "{text}");
    }
}

/// A value nests less deep than a message may. One that is too deep is not a payload, and any
/// other message does not look at its own.
#[test]
fn a_payload_that_nests_deep() {
    let message = |ty: &str, depth: usize| format!(r#"{{"type":"{ty}","payload":{}1{}}}"#, r#"{"a":"#.repeat(depth), "}".repeat(depth));
    for depth in [1, Value::MAX_DEPTH - 1, Value::MAX_DEPTH] {
        let Ok(Hello::Init(mut payload)) = Socket::hello(&message("connection_init", depth)) else { panic!("{depth} levels are refused") };
        for _ in 0..depth {
            payload = payload.get("a").unwrap().clone();
        }
        assert_eq!(payload, Value::Int("1".into()));
    }
    for depth in [Value::MAX_DEPTH + 1, 200] {
        let close = Socket::hello(&message("connection_init", depth)).unwrap_err();
        // The place is one of the payload.
        assert_eq!(line_of(close), "4400: in the `payload` of `connection_init`, the text nests deeper than 128 levels, at line 1, column 641");
        assert_eq!(Socket::hello(&message("ping", depth)), Ok(Hello::Ping));
    }
    // The message as a whole is looked at first.
    assert_eq!(Socket::hello(&message("connection_init", 300)).map_err(line_of), Err("4400: the message nests deeper than 256 levels".to_owned()));
}

/// Either side may send them at any time within the socket.
#[test]
fn a_ping_and_a_pong_may_come_first() {
    for payload in ["", r#","payload":null"#, r#","payload":{"at":1}"#] {
        assert_eq!(Socket::hello(&format!(r#"{{"type":"ping"{payload}}}"#)), Ok(Hello::Ping));
        assert_eq!(Socket::hello(&format!(r#"{{"type":"pong"{payload}}}"#)), Ok(Hello::Pong));
    }
    assert_eq!((Socket::hello(Socket::PING), Socket::hello(Socket::PONG)), (Ok(Hello::Ping), Ok(Hello::Pong)));
}

#[test]
fn an_operation_before_the_acknowledgement() {
    for text in [subscribe("1", "{ hello }"), subscribe("", "{"), r#"{"type":"subscribe"}"#.to_owned()] {
        assert_eq!(Socket::hello(&text).map_err(line_of), Err("4401: Unauthorized".to_owned()), "{text}");
    }
}

/// What ends an operation has none to end yet, and what a server says is not for a client to say.
#[test]
fn another_message_before_the_acknowledgement() {
    for ty in ["complete", "connection_ack", "next", "error", "Ping", "connectionInit", "start", ""] {
        let text = format!(r#"{{"id":"1","type":"{ty}"}}"#);
        assert_eq!(Socket::hello(&text).map_err(line_of), Err(format!("4400: `{ty}` is not a message to start a connection with")));
    }
}

/// Whatever the client has said by then, and whatever is there to be said.
#[test]
fn the_acknowledgement_is_the_first_message() {
    let kit = Kit::new();
    let mut socket = Socket::new(&kit.endpoint, Request::default());
    socket.receive(&subscribe("1", "{ hello }"));
    socket.receive(Socket::PING);
    socket.receive(&subscribe("2", "{"));
    let said = said(&mut socket);
    assert_eq!(said[0], r#"{"type":"connection_ack"}"#);
    assert_eq!((said.len(), said.iter().filter(|text| *text == ACK).count()), (5, 1), "{said:?}");
}

/// At any time, also before the acknowledgement was sent, which then is not.
#[test]
fn a_second_connection_init() {
    let kit = Kit::new();
    for text in [INIT, r#"{"type":"connection_init","payload":{"token":"another"}}"#] {
        for mut socket in [Socket::new(&kit.endpoint, Request::default()), kit.connect()] {
            socket.receive(text);
            assert_eq!(said(&mut socket), ["4429: Too many initialisation requests"]);
        }
    }
}

/// What a server decides for itself it says in the protocol's words.
#[test]
fn the_words_of_the_protocol() {
    assert_eq!(Socket::PROTOCOL, "graphql-transport-ws");
    assert_eq!((Socket::PING, Socket::PONG), (r#"{"type":"ping"}"#, r#"{"type":"pong"}"#));
    assert_eq!(line_of(Close::forbidden()), "4403: Forbidden");
    assert_eq!(line_of(Close::init_timeout()), "4408: Connection initialisation timeout");
    assert_eq!(line_of(Close::binary()), "4400: a message of this protocol is text, and a binary one was sent");
}

fn line_of(close: Close) -> String {
    line(Frame::Close(close))
}

// ---- Operations -------------------------------------------------------------------------

/// A message for each event, in order, and one that says it is over.
#[test]
fn a_subscription_with_events() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(r#"{ "id": "1", "type": "subscribe", "payload": { "query": "subscription { count(to: 3) }" } }"#);
    assert_eq!(
        said(&mut socket),
        [
            r#"{"id":"1","type":"next","payload":{"data":{"count":1}}}"#,
            r#"{"id":"1","type":"next","payload":{"data":{"count":2}}}"#,
            r#"{"id":"1","type":"next","payload":{"data":{"count":3}}}"#,
            r#"{"id":"1","type":"complete"}"#,
        ]
    );
    assert_eq!(socket.operations(), 0);
}

#[test]
fn a_subscription_without_events() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "subscription { count(to: 0) }"));
    assert_eq!(said(&mut socket), [complete("1")]);

    socket.receive(&subscribe("2", r#"subscription { listen(to: "a") { number } }"#));
    assert_eq!(said(&mut socket), [""; 0]);
    assert_eq!((socket.operations(), kit.hub.listeners("a")), (1, 1));
    kit.hub.end("a");
    assert_eq!(said(&mut socket), [complete("2")]);
    assert_eq!((socket.operations(), kit.hub.listeners("a")), (0, 0));
}

/// One answer, and then it is over.
#[test]
fn a_query_and_a_mutation() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("q", "{ hello }"));
    assert_eq!(said(&mut socket), [data("q", r#"{"hello":"hello, world"}"#), complete("q")]);
    socket.receive(&subscribe("m", "mutation { add(by: 2, turns: 3) again: add(by: 3) }"));
    assert_eq!(said(&mut socket), [data("m", r#"{"add":2,"again":5}"#), complete("m")]);
    assert_eq!((kit.sum(), socket.operations()), (5, 0));
}

/// A subscription may take its time to open, and is refused where that fails.
#[test]
fn a_subscription_that_opens_later() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"subscription { later(to: "a") }"#));
    socket.receive(&subscribe("2", r#"subscription { later(to: "b") }"#));
    assert_eq!(said(&mut socket), [""; 0]);
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [""; 0]);
    kit.hub.send("a", 2);
    assert_eq!(said(&mut socket), [data("1", r#"{"later":2}"#)]);
    kit.hub.end("b");
    assert_eq!(said(&mut socket), [error("2", &reason("there is nothing to hear", 16))]);
    kit.hub.end("a");
    assert_eq!(said(&mut socket), [complete("1")]);
}

/// Everything that a payload may have, and each that may be left out also as null.
#[test]
fn the_payload_of_a_subscribe() {
    let named = "query A { a: hello } query B($name: String!) { b: hello(name: $name) } subscription C($to: Int!) { count(to: $to) }";
    let (kit, named) = (Kit::new(), http_kit::quoted(named));
    for (payload, answer) in [
        (r#"{"query":"{ hello }","operationName":null,"variables":null,"extensions":null}"#.to_owned(), r#"{"hello":"hello, world"}"#),
        (r#"{"variables":{},"extensions":{},"query":"query A { hello }","operationName":"A"}"#.to_owned(), r#"{"hello":"hello, world"}"#),
        (r#"{"query":"{ hello }","extensions":{"persistedQuery":{"version":1}},"other":[1]}"#.to_owned(), r#"{"hello":"hello, world"}"#),
        (format!(r#"{{"query":{named},"operationName":"A"}}"#), r#"{"a":"hello, world"}"#),
        (format!(r#"{{"query":{named},"operationName":"B","variables":{{"name":"é\u00e9😀"}}}}"#), r#"{"b":"hello, éé😀"}"#),
        (format!(r#"{{ "query" : {named}, "operationName" : "C", "variables" : {{ "to" : 1 }} }}"#), r#"{"count":1}"#),
    ] {
        let mut socket = kit.connect();
        socket.receive(&subscribe_with("1", &payload));
        assert_eq!(said(&mut socket), [data("1", answer), complete("1")], "{payload}");
    }
}

/// An operation that is refused is answered with its errors, and with nothing after them: also
/// one that is a query, and whichever step it does not get past. Nothing ran but the one that
/// opens a subscription, whose error is the only one that the endpoint is asked about.
#[test]
fn an_operation_that_is_refused() {
    let kit = Kit::with(|endpoint| endpoint.error_extensions(nothing_else_ran("not \"today\"")));
    let mut socket = kit.connect();
    let two = "query A { hello } query B { hello }";
    for (payload, step, errors) in [
        (http_kit::asking("{ hello"), Step::Syntax, reason("expected a field, `...` or `}`, found the end of the document", 8)),
        (http_kit::asking(" "), Step::Syntax, reason("expected a definition, found the end of the document", 2)),
        (http_kit::asking("# nothing"), Step::Syntax, reason("expected a definition, found the end of the document", 10)),
        (http_kit::asking("subscription { nothing }"), Step::Validation, reason("type `Subscription` has no field `nothing`", 16)),
        (http_kit::asking(two), Step::Operation, r#"[{"message":"the document has several operations: the request has to name one"}]"#.to_owned()),
        (format!(r#"{{"query":"{two}","operationName":"C"}}"#), Step::Operation, r#"[{"message":"the document has no operation named `C`"}]"#.to_owned()),
        (http_kit::asking("subscription ($to: Int!) { count(to: $to) }"), Step::Variables, reason("variable `$to` of type `Int!` is given no value", 15)),
        (
            r#"{"query":"query ($name: String!) { hello(name: $name) }","variables":{"name":1}}"#.to_owned(),
            Step::Variables,
            reason("variable `$name`: `1` is not a value of `String!`: an integer is not a value of `String`", 8),
        ),
        (http_kit::asking(r#"subscription { refuse(with: "not \"today\"") }"#), Step::Source, reason("not \"today\"", 16)),
    ] {
        socket.receive(&subscribe_with("1", &payload));
        let (frame, reply) = block_on(socket.next());
        assert_eq!(line(frame), error("1", &errors), "{payload}");
        let Some(Reply::Refused(refusal)) = reply else { panic!("there is no refusal for {payload}") };
        assert_eq!(refusal.step, step, "{payload}");
        assert_eq!(socket.operations(), 0);
        assert_eq!(said(&mut socket), [""; 0], "{payload}");
    }
}

/// Every reason that was found is in the one message.
#[test]
fn an_operation_that_is_refused_for_several_reasons() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "{\n  nothing\n  hello(nam: 1)\n}"));
    assert_eq!(
        said(&mut socket),
        [concat!(
            r#"{"id":"1","type":"error","payload":[{"message":"type `Query` has no field `nothing`","locations":[{"line":2,"column":3}]},"#,
            r#"{"message":"field `Query.hello` has no argument `nam`","locations":[{"line":3,"column":9}]}]}"#
        )]
    );
}

/// A field that fails for one event is an error of that answer, and the subscription goes on.
#[test]
fn a_field_that_fails() {
    let code = |error: &Error| Some(Value::Object(vec![("code".into(), error.message.to_uppercase().into())]));
    let extended = [r#","extensions":{"code":"1 IS ODD"}"#, r#","extensions":{"code":"GONE"}"#];
    for (kit, extensions) in [(Kit::new(), ["", ""]), (Kit::with(|endpoint| endpoint.error_extensions(code)), extended)] {
        let [odd, gone] = extensions;
        let mut socket = kit.connect();
        socket.receive(&subscribe("1", r#"{ hello fail(with: "gone") }"#));
        let failed = format!(r#"{{"errors":[{{"message":"gone","locations":[{{"line":1,"column":9}}],"path":["fail"]{gone}}}],"data":{{"hello":"hello, world","fail":null}}}}"#);
        assert_eq!(said(&mut socket), [next("1", &failed), complete("1")]);

        // Where the field may be null, and where it takes the whole answer with it.
        for (field, null) in [("half", r#"{"listen":{"half":null}}"#), ("even", "null")] {
            kit.hub.send(field, 1);
            kit.hub.send(field, 2);
            socket.receive(&subscribe(field, &format!(r#"subscription {{ listen(to: "{field}") {{ {field} }} }}"#)));
            let failed = format!(r#"{{"errors":[{{"message":"1 is odd","locations":[{{"line":1,"column":37}}],"path":["listen","{field}"]{odd}}}],"data":{null}}}"#);
            assert_eq!(said(&mut socket), [next(field, &failed), data(field, &format!(r#"{{"listen":{{"{field}":{}}}}}"#, if field == "half" { 1 } else { 2 }))]);
        }
    }
}

/// The context of the connection is every operation's, and each answer has the whole budget.
#[test]
fn the_request_is_every_operation_s() {
    let kit = Kit::new();
    let context = Context::new().with(Viewer("ada"));
    let request = Request::new(&context).budget(Budget { errors: 1, ..Budget::UNLIMITED });
    let mut socket = kit.connect_with(request);
    socket.receive(&subscribe("1", "{ viewer }"));
    assert_eq!(said(&mut socket), [data("1", r#"{"viewer":"ada"}"#), complete("1")]);
    socket.receive(&subscribe("2", r#"subscription { listen(to: "a") { viewer half } }"#));
    (1..4).for_each(|number| kit.hub.send("a", number));
    let failed = |number: i32| {
        next(
            "2",
            &format!(r#"{{"errors":[{{"message":"{number} is odd","locations":[{{"line":1,"column":41}}],"path":["listen","half"]}}],"data":{{"listen":{{"viewer":"ada","half":null}}}}}}"#),
        )
    };
    assert_eq!(said(&mut socket), [failed(1), data("2", r#"{"listen":{"viewer":"ada","half":1}}"#), failed(3)]);
}

// ---- Ids --------------------------------------------------------------------------------

/// Whatever the operation is that has the id, and whatever the one is that wants it.
#[test]
fn an_id_that_is_in_use() {
    for running in [r#"subscription { listen(to: "a") { number } }"#, r#"{ wait(on: "a") }"#, r#"subscription { later(to: "a") }"#, "subscription { always(say: 1) }"] {
        for asked in [running, "{ hello }", "{"] {
            for polled in [false, true] {
                let kit = Kit::new();
                let mut socket = kit.connect();
                socket.receive(&subscribe("71-c", running));
                if polled {
                    let _ = Arc::new(Woken::default()).poll(pin!(socket.next()));
                }
                socket.receive(&subscribe("71-c", asked));
                assert_eq!(said(&mut socket), ["4409: Subscriber for 71-c already exists"], "{running}, then {asked}");
                assert_eq!((socket.operations(), kit.hub.listeners("a")), (0, 0));
            }
        }
    }
}

/// A query runs until the client is told that it is over, and not until it is answered.
#[test]
fn an_id_is_in_use_until_the_operation_is_over() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said_first(&mut socket, 1), [data("1", r#"{"hello":"hello, world"}"#)]);
    assert_eq!(socket.operations(), 1);
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said(&mut socket), ["4409: Subscriber for 1 already exists"]);
}

/// After a `complete` from either side, and after an `error`.
#[test]
fn an_id_that_is_free_again() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    let answered = [data("1", r#"{"hello":"hello, world"}"#), complete("1")];
    for _ in 0..3 {
        socket.receive(&subscribe("1", "{ hello }"));
        assert_eq!(said(&mut socket), answered);
        socket.receive(&subscribe("1", "{ nothing }"));
        assert_eq!(said(&mut socket).len(), 1);
        socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number } }"#));
        assert_eq!(said(&mut socket), [""; 0]);
        socket.receive(&complete("1"));
    }
    // With no wait between: what is said then is the second one's.
    socket.receive(&subscribe("1", "subscription { always(say: 1) }"));
    socket.receive(&complete("1"));
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said(&mut socket), answered);
}

/// Both sides may say at the same time that an operation is over.
#[test]
fn a_complete_for_an_id_that_nothing_runs_under() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&complete("never"));
    socket.receive(&subscribe("1", "{ hello }"));
    socket.receive(&subscribe("2", "{"));
    socket.receive(&subscribe("3", r#"subscription { listen(to: "a") { number } }"#));
    assert_eq!(said(&mut socket).len(), 3);
    for id in ["1", "2", "", "1"] {
        socket.receive(&complete(id));
    }
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [data("3", r#"{"listen":{"number":1}}"#)]);
}

/// An id is any string, and comes back as it was given.
#[test]
fn ids_of_every_kind() {
    let kit = Kit::new();
    let long = "é".repeat(50_000);
    for id in ["", " ", "é😀", "\0", "\u{7f}\u{2028}", "\"\\/", "null", "{\"id\":\"1\"}", &long] {
        let mut socket = kit.connect();
        socket.receive(&subscribe(id, r#"subscription { listen(to: "a") { number } }"#));
        kit.hub.send("a", 1);
        assert_eq!(said(&mut socket), [data(id, r#"{"listen":{"number":1}}"#)]);
        socket.receive(&subscribe("another", "{ hello }"));
        assert_eq!(said(&mut socket).len(), 2);
        socket.receive(&complete(id));
        assert_eq!((socket.operations(), kit.hub.listeners("a")), (0, 0), "{id:?}");
    }
}

/// Two ways to write one string are one id, and two that only start alike are two.
#[test]
fn ids_are_compared_whole_and_as_strings() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    let always = http_kit::asking("subscription { always(say: 1) }");
    socket.receive(&format!(r#"{{"id":"\u0041\/\ud83d\ude00","type":"subscribe","payload":{always}}}"#));
    socket.receive(&complete("A/😀"));
    assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 0));

    let [one, other] = ["1", "2"].map(|end| "a".repeat(1_000) + end);
    socket.receive(&subscribe(&one, "{ hello }"));
    socket.receive(&subscribe(&other, "{ hello }"));
    assert_eq!(socket.operations(), 2);
    socket.receive(&complete(&one));
    assert_eq!(said(&mut socket), [data(&other, r#"{"hello":"hello, world"}"#), complete(&other)]);
}

/// Nothing more is said for an operation that the client has done with, however far it got, and
/// what it listened to is let go of at once.
#[test]
fn a_complete_from_the_client() {
    for document in [r#"{ wait(on: "a") }"#, r#"subscription { listen(to: "a") { number } }"#, r#"subscription { later(to: "a") }"#, r#"subscription { listen(to: "a") { held(by: "b") } }"#]
    {
        for (polled, answering) in [(false, false), (true, false), (true, true)] {
            let kit = Kit::new();
            let mut socket = kit.connect();
            socket.receive(&subscribe("1", document));
            if polled {
                assert_eq!(said(&mut socket), [""; 0]);
                assert_eq!(kit.hub.listeners("a"), 1);
            }
            // The answer is there, or is being made.
            (0..2).for_each(|number| kit.hub.send("a", number));
            if answering && document.contains("held") {
                assert_eq!(said(&mut socket), [""; 0]);
                assert_eq!(kit.hub.listeners("b"), 1);
            }
            socket.receive(&complete("1"));
            assert_eq!((kit.hub.listeners("a"), kit.hub.listeners("b"), socket.operations()), (0, 0, 0), "{document}");
            kit.hub.send("b", 1);
            assert_eq!(said(&mut socket), [""; 0], "{document}");
            assert_eq!(kit.hub.opened("a"), usize::from(polled));
        }
    }
}

// ---- Messages that are wrong ------------------------------------------------------------

/// What a connection is closed with for `text`, before it is acknowledged and after: a text that
/// is no message is none at any time.
#[track_caller]
fn no_message(text: &str) -> String {
    let (kit, before) = (Kit::new(), Socket::hello(text).map_err(line_of));
    let mut socket = kit.connect();
    socket.receive(text);
    let after = said(&mut socket);
    assert_eq!(before, Err(after[0].clone()), "{text}");
    assert_eq!(after.len(), 1, "{text}");
    after.into_iter().next().unwrap()
}

#[test]
fn a_text_that_is_not_json() {
    for text in [
        "",
        " ",
        "ping",
        "{",
        "}",
        "nul",
        "{'type':'ping'}",
        r#"{"type":"ping""#,
        r#"{"type":"ping"}}"#,
        r#"{"type":"ping"},"#,
        r#"{"type":"ping"}{"type":"ping"}"#,
        r#"{"type":"ping",}"#,
        r#"{"type" "ping"}"#,
        r#"{"type":}"#,
        r#"{type:"ping"}"#,
        r#"{"type":"ping","payload":{"a":01}}"#,
        r#"{"type":"ping","payload":{"a":[1,]}}"#,
        r#"{"type":"ping","payload":{"a":"\x"}}"#,
        "{\"type\":\"pi\nng\"}",
        "\u{feff}{\"type\":\"ping\"}",
        r#"{"type":"\ud83d"}"#,
        r#"{"type":"pong","other":tru}"#,
    ] {
        let closed = no_message(text);
        assert!(closed.starts_with("4400: the message is not JSON: "), "{text:?}: {closed}");
    }
}

#[test]
fn a_message_of_the_wrong_shape() {
    let wrong = |text: &str, said: &str| assert_eq!(no_message(text), format!("4400: {said}"), "{text}");
    for text in ["null", "1", "\"ping\"", "[]", r#"[{"type":"ping"}]"#] {
        wrong(text, "the message is not a JSON object");
    }
    for text in ["{}", r#"{"id":"1"}"#, r#"{"Type":"ping"}"#] {
        wrong(text, "the message has no `type`, which is a string");
    }
    for value in ["null", "1", "true", "[]", r#"["ping"]"#, r#"{"type":"ping"}"#] {
        wrong(&format!(r#"{{"type":{value}}}"#), "the `type` of the message is not a string");
    }
    for id in ["null", "1", "false", r#"["1"]"#, "{}"] {
        for ty in ["subscribe", "complete"] {
            wrong(&format!(r#"{{"type":"{ty}","id":{id},"payload":{{"query":"{{ hello }}"}}}}"#), "the `id` of the message is not a string");
        }
    }
    for payload in ["1", "true", "false", r#""a""#, r#""{}""#, "[]", "[{}]"] {
        for ty in ["connection_init", "ping", "pong", "subscribe"] {
            wrong(&format!(r#"{{"id":"1","type":"{ty}","payload":{payload}}}"#), "the `payload` of the message is not an object");
        }
    }
    // Given twice it has no one value, also where the two are the same.
    wrong(r#"{"type":"ping","type":"ping"}"#, "the `type` of the message is given twice");
    wrong(r#"{"type":"complete","id":"1","\u0069d":"2"}"#, "the `id` of the message is given twice");
    wrong(r#"{"payload":null,"type":"ping","payload":{}}"#, "the `payload` of the message is given twice");
}

/// A text that nests deep is refused, and takes no more of the stack than another.
#[test]
fn a_message_that_nests_deep() {
    let nested = |depth: usize| format!(r#"{{"type":"pong","payload":{{"a":{}{}}}}}"#, "[".repeat(depth), "]".repeat(depth));
    assert_eq!(Socket::hello(&nested(100)), Ok(Hello::Pong));
    for depth in [1_000, 1_000_000] {
        assert_eq!(no_message(&nested(depth)), "4400: the message nests deeper than 256 levels");
        assert_eq!(no_message(&"[".repeat(depth)), "4400: the message nests deeper than 256 levels");
    }
}

/// On a connection that was acknowledged: messages that are JSON, and not what their type is.
#[test]
fn a_message_that_is_not_what_its_type_is() {
    let kit = Kit::new();
    let payload = |payload: &str| format!(r#"{{"id":"1","type":"subscribe","payload":{payload}}}"#);
    let mut wrong = vec![
        (r#"{"type":"subscribe","payload":{"query":"{ hello }"}}"#.to_owned(), "a `subscribe` has no `id`, which is a string"),
        (r#"{"id":"1","type":"subscribe"}"#.to_owned(), "a `subscribe` has no `payload`"),
        (payload("null"), "a `subscribe` has no `payload`"),
        (payload("{}"), "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (payload(r#"{"Query":"{ hello }"}"#), "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (payload(r#"{"query":null}"#), "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (payload(r#"{"query":""}"#), "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (payload(r#"{"query":null,"documentId":null,"extensions":null}"#), "the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (payload(r#"{"query":"{ hello }","query":"{ hello }"}"#), "in the `payload` of a `subscribe`, `query` is given twice"),
        (payload(r#"{"documentId":"a","documentId":"a"}"#), "in the `payload` of a `subscribe`, `documentId` is given twice"),
        (r#"{"type":"complete"}"#.to_owned(), "a `complete` has no `id`, which is a string"),
        (r#"{"type":"complete","payload":{"id":"1"}}"#.to_owned(), "a `complete` has no `id`, which is a string"),
    ];
    for value in ["1", "{}", r#"["{ hello }"]"#, "false"] {
        wrong.push((payload(&format!(r#"{{"query":{value}}}"#)), "in the `payload` of a `subscribe`, `query` is not a string"));
    }
    for value in ["1", "{}", r#"["A"]"#, "false"] {
        wrong.push((payload(&format!(r#"{{"query":"{{ hello }}","operationName":{value}}}"#)), "in the `payload` of a `subscribe`, `operationName` is not a string"));
        wrong.push((payload(&format!(r#"{{"query":"{{ hello }}","documentId":{value}}}"#)), "in the `payload` of a `subscribe`, `documentId` is not a string"));
    }
    for value in ["1", "[]", r#""{}""#, "false"] {
        wrong.push((payload(&format!(r#"{{"query":"{{ hello }}","variables":{value}}}"#)), "in the `payload` of a `subscribe`, `variables` is not an object"));
        wrong.push((payload(&format!(r#"{{"query":"{{ hello }}","extensions":{value}}}"#)), "in the `payload` of a `subscribe`, `extensions` is not an object"));
    }
    for ty in ["connection_ack", "next", "error", "Subscribe", "connection_terminate", "stop", "data", ""] {
        wrong.push((format!(r#"{{"id":"1","type":"{ty}","payload":{{}}}}"#), "not a message that a client sends"));
    }
    for (text, reason) in wrong {
        let mut socket = kit.connect();
        socket.receive(&text);
        let said = said(&mut socket);
        assert!(said.len() == 1 && said[0].starts_with("4400: ") && said[0].ends_with(reason), "{text} is answered with {said:?}");
    }
}

/// Half of a surrogate pair is no character, so there is no document to read.
#[test]
fn a_query_that_is_no_text() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(r#"{"id":"1","type":"subscribe","payload":{"query":"{ hello(name: \"\ud83d\") }"}}"#);
    // The place, within the payload, is cut short where a close frame has no more room.
    let reason = r"4400: the `payload` is not JSON: a `\u` escape is half of a surrogate pair, and the other half is not there";
    let said = said(&mut socket);
    assert!(said.len() == 1 && said[0].starts_with(reason), "{said:?}");
}

/// A close takes everything with it that was still to be said, and every operation, whatever it
/// was doing. After it the connection says the same again and nothing else, whatever comes.
#[test]
fn nothing_follows_a_close() {
    for (text, closed) in [
        ("?".to_owned(), "4400: the message is not JSON: a value is expected"),
        (r#"{"type":"complete"}"#.to_owned(), "4400: a `complete` has no `id`, which is a string"),
        (subscribe_with("new", "{}"), "4400: the `payload` of a `subscribe` has no `query`, which is the document it asks for"),
        (subscribe("1", "{ hello }"), "4409: Subscriber for 1 already exists"),
        (INIT.to_owned(), "4429: Too many initialisation requests"),
    ] {
        let kit = Kit::new();
        let mut socket = kit.connect();
        for (id, document) in [
            ("1", r#"subscription { listen(to: "a") { number } }"#),
            ("2", r#"{ wait(on: "b") }"#),
            ("3", r#"subscription { later(to: "c") }"#),
            ("4", r#"subscription { listen(to: "d") { held(by: "e") } }"#),
        ] {
            socket.receive(&subscribe(id, document));
        }
        kit.hub.send("d", 1);
        assert_eq!(said(&mut socket), [""; 0]);
        // There is an answer for each of these, and a `pong`.
        ["a", "b", "e"].iter().for_each(|name| kit.hub.send(name, 1));
        socket.receive(&subscribe("5", "{ hello }"));
        socket.receive(Socket::PING);
        assert!(!socket.is_closed());
        assert_eq!((socket.operations(), ["a", "b", "c", "d", "e"].map(|name| kit.hub.listeners(name))), (5, [1; 5]));

        socket.receive(&text);
        assert!(socket.is_closed());
        assert_eq!((socket.operations(), ["a", "b", "c", "d", "e"].map(|name| kit.hub.listeners(name))), (0, [0; 5]), "{text}");
        for more in [Socket::PING, "!", INIT, &complete("1"), &subscribe("1", "{ hello }"), &subscribe("6", "{"), ""] {
            let (frame, reply) = block_on(socket.next());
            assert_eq!((line(frame), reply.is_none()), (closed.to_owned(), true), "{text}");
            socket.receive(more);
            kit.hub.send("a", 2);
        }
        assert_eq!((socket.operations(), kit.hub.opened("a")), (0, 1));
    }
}

/// A close frame has room for 123 bytes of UTF-8. A reason quotes what the client sent, which may
/// be as long as it likes and have characters of every length at the place where it is cut. What
/// is said of it is there all the same.
#[test]
fn a_reason_fits_a_close_frame() {
    let kit = Kit::new();
    let closed = |texts: &[&str]| {
        let mut socket = kit.connect();
        texts.iter().for_each(|text| socket.receive(text));
        match block_on(socket.next()).0 {
            Frame::Close(close) => close,
            Frame::Text(text) => panic!("it is not closed: {text}"),
        }
    };
    let check = |close: Close, code: u16, [before, quoted, after]: [&str; 3]| {
        let Close { code: with, reason } = close;
        assert!(with == code && reason.len() <= 123, "{with}, {} bytes: {reason}", reason.len());
        let said = reason.strip_prefix(before).and_then(|rest| rest.strip_suffix(after)).unwrap_or_else(|| panic!("{reason}"));
        // As short as an id is, it is there whole.
        let whole = said == quoted;
        assert!(whole || quoted.len() > 36 && said.len() > 36 && said.strip_suffix("...").is_some_and(|start| quoted.starts_with(start)), "{reason}\nfor {quoted}");
    };
    for c in ["a", "é", "€", "😀", "a\u{301}", "\0"] {
        // The cut falls at each byte of a character for some of these.
        for (before, count) in (0..4).flat_map(|before| (0..=140 / c.len()).chain([1_000]).map(move |count| (before, count))) {
            let quoted = "-".repeat(before) + &c.repeat(count);
            let text = format!(r#"{{"type":{}}}"#, http_kit::quoted(&quoted));
            check(Socket::hello(&text).unwrap_err(), 4400, ["`", &quoted, "` is not a message to start a connection with"]);
            check(closed(&[&text]), 4400, ["`", &quoted, "` is not a message that a client sends"]);
            let text = subscribe(&quoted, r#"subscription { listen(to: "a") { number } }"#);
            check(closed(&[&text, &text]), 4409, ["Subscriber for ", &quoted, " already exists"]);
        }
    }
    // What is said of a payload is long in itself.
    for payload in [
        r#"{"query":"\ud83d"}"#,
        r#"{"query":1}"#,
        "{}",
        r#"{"query":"{ hello }","operationName":{}}"#,
        r#"{"query":"{ hello }","extensions":1}"#,
        r#"{"query":"{ hello }","operationName":"\udc00"}"#,
    ] {
        let Close { code, reason } = closed(&[&subscribe_with("1", payload)]);
        assert!(code == 4400 && reason.contains("`payload`") && reason.len() <= 123, "{code}: {reason}");
    }
}

// ---- Several operations -----------------------------------------------------------------

/// Each says what it says alone, in its order, wherever the others come between.
#[test]
fn operations_at_once() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    let documents = [
        ("1", "subscription { count(to: 4) }"),
        ("2", "{ hello }"),
        ("3", "{ nothing }"),
        ("4", "mutation { add(by: 1, turns: 3) }"),
        ("5", "subscription { count(to: 2) }"),
        ("6", r#"subscription { refuse(with: "no") }"#),
    ];
    let alone = documents.map(|(id, document)| {
        socket.receive(&subscribe(id, document));
        said(&mut socket)
    });
    documents.iter().for_each(|(id, document)| socket.receive(&subscribe(id, document)));
    assert_eq!(socket.operations(), documents.len());
    let mut together = said(&mut socket);
    for ((id, _), alone) in documents.iter().zip(&alone) {
        // The sum has gone on.
        let alone: Vec<String> = alone.iter().map(|text| text.replace(r#"{"add":1}"#, r#"{"add":2}"#)).collect();
        assert_eq!(of(id, &together), alone);
        together.retain(|text| !alone.contains(text));
    }
    assert_eq!((together, socket.operations()), (Vec::new(), 0));
}

/// An operation that waits, for its opening, its event or its answer, holds up no other.
#[test]
fn an_operation_that_waits_holds_up_no_other() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"subscription { later(to: "a") }"#));
    socket.receive(&subscribe("2", r#"{ wait(on: "b") }"#));
    socket.receive(&subscribe("3", r#"subscription { listen(to: "c") { held(by: "d") } }"#));
    socket.receive(&subscribe("4", r#"subscription { listen(to: "e") { number } }"#));
    kit.hub.send("c", 1);
    for number in 1..4 {
        kit.hub.send("e", number);
        assert_eq!(said(&mut socket), [data("4", &format!(r#"{{"listen":{{"number":{number}}}}}"#))]);
        socket.receive(Socket::PING);
        socket.receive(&subscribe("5", "{ hello }"));
        assert_eq!(said(&mut socket), [PONG.to_owned(), data("5", r#"{"hello":"hello, world"}"#), complete("5")]);
    }
    // They are answered in the order that what they wait for comes.
    kit.hub.send("d", 7);
    assert_eq!(said(&mut socket), [data("3", r#"{"listen":{"held":7}}"#)]);
    kit.hub.send("b", 8);
    assert_eq!(said(&mut socket), [data("2", r#"{"wait":8}"#), complete("2")]);
}

/// One that always has another answer leaves each of the others its turn.
#[test]
fn operations_take_turns() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2", "3"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    for turns in said_first(&mut socket, 30).chunks(3) {
        assert!(["1", "2", "3"].iter().all(|id| of(id, turns).len() == 1), "{turns:?}");
    }
    // A `pong` waits for nobody.
    socket.receive(Socket::PING);
    assert_eq!(said_first(&mut socket, 1), [PONG]);
    // One that comes later, and one that has something to say after a while.
    socket.receive(&subscribe("4", "{ hello }"));
    assert_eq!(of("4", &said_first(&mut socket, 8)), [data("4", r#"{"hello":"hello, world"}"#), complete("4")]);
    socket.receive(&subscribe("5", r#"subscription { listen(to: "a") { number } }"#));
    assert_eq!(of("5", &said_first(&mut socket, 8)), [""; 0]);
    kit.hub.send("a", 1);
    assert_eq!(of("5", &said_first(&mut socket, 4)), [data("5", r#"{"listen":{"number":1}}"#)]);
}

/// Nor does it lose its turn to one that the client starts over again and again.
#[test]
fn an_operation_that_is_started_over() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2", "3"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    for over in ["1", "2", "3"] {
        let mut said = Vec::new();
        for _ in 0..30 {
            socket.receive(&complete(over));
            socket.receive(&subscribe(over, "subscription { always(say: 0) }"));
            said.extend(said_first(&mut socket, 1));
        }
        for id in ["1", "2", "3"] {
            assert!(id == over || of(id, &said).len() >= 7, "{id} waits for {over}: {said:?}");
        }
    }
}

/// Nor when one before it ends: whose turn it is stays whose turn it is.
#[test]
fn an_operation_that_ends_takes_no_turn_with_it() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2", "3", "4"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    let answer = |id: &str| data(id, &format!(r#"{{"always":{id}}}"#));
    assert_eq!(said_first(&mut socket, 2), [answer("1"), answer("2")]);
    socket.receive(&complete("1"));
    assert_eq!(said_first(&mut socket, 1), [answer("3")]);
    // One that is still to come in this round takes none either.
    socket.receive(&complete("4"));
    assert_eq!(said_first(&mut socket, 3), [answer("2"), answer("3"), answer("2")]);
}

/// Nor to new ones, however fast they come: it is asked before those that came after it.
#[test]
fn an_operation_goes_before_those_that_come_later() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("first", "subscription { always(say: 1) }"));
    assert_eq!(said_first(&mut socket, 1).len(), 1);
    let mut said = Vec::new();
    for number in 0..30 {
        socket.receive(&subscribe(&number.to_string(), "{ hello }"));
        said.extend(said_first(&mut socket, 1));
    }
    assert!(!of("first", &said).is_empty(), "it is not asked in {} turns, and {} operations run", said.len(), socket.operations());
}

/// What is said for the connection, a `pong`, takes turns with what the operations have to say.
#[test]
fn a_connection_and_its_operations_take_turns() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    for id in ["1", "2"] {
        socket.receive(&subscribe(id, &format!("subscription {{ always(say: {id}) }}")));
    }
    for _ in 0..3 {
        socket.receive(Socket::PING);
    }
    let answer = |id: &str| data(id, &format!(r#"{{"always":{id}}}"#));
    // The round of the operations goes on behind each `pong` where it was.
    let wanted = [PONG, &answer("1"), PONG, &answer("2"), PONG, &answer("1"), &answer("2"), &answer("1"), &answer("2")];
    assert_eq!(said_first(&mut socket, 9), wanted);
}

/// A client that sends a `ping` after every `pong` keeps no operation from its answer.
#[test]
fn a_ping_after_every_pong() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"{ wait(on: "a") }"#));
    socket.receive(&subscribe("2", r#"subscription { listen(to: "b") { number } }"#));
    let mut pinged = |times: usize| {
        let mut said = Vec::new();
        for _ in 0..times {
            socket.receive(Socket::PING);
            said.extend(said_first(&mut socket, 1));
        }
        said
    };
    assert_eq!(pinged(5), [PONG; 5]);
    kit.hub.send("a", 7);
    kit.hub.send("b", 8);
    let said = pinged(6);
    assert_eq!((of("1", &said), of("2", &said)), (vec![data("1", r#"{"wait":7}"#), complete("1")], vec![data("2", r#"{"listen":{"number":8}}"#)]));
}

/// Nor does it keep one from being stopped when its time is over.
#[test]
fn a_ping_after_every_pong_and_a_time_that_is_over() {
    let kit = Kit::new();
    let mut socket = kit.connect().time(HOUR);
    socket.receive(&subscribe("1", &wait("a")));
    let mut said = Vec::new();
    for turn in 0..8 {
        if turn == 3 {
            assert_eq!(said, [PONG; 3]);
            socket.expire(later());
        }
        socket.receive(Socket::PING);
        said.extend(said_first(&mut socket, 1));
    }
    assert_eq!((of("1", &said), socket.operations()), (wait_stopped("1").to_vec(), 0));
    assert_eq!(kit.hub.all_listeners(), 0);
}

/// An operation that has something by now goes before the rest of what the connection has to
/// say, which goes on in its order where no operation has anything.
#[test]
fn what_is_said_for_a_connection_goes_out_in_its_order() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(1);
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number } }"#));
    for id in ["2", "3", "4", "5"] {
        socket.receive(&subscribe(id, "{ hello }"));
    }
    socket.receive(Socket::PING);
    assert_eq!(said_first(&mut socket, 2), [too_many("2", 1), too_many("3", 1)]);
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [data("1", r#"{"listen":{"number":1}}"#), too_many("4", 1), too_many("5", 1), PONG.to_owned()]);
}

/// Whatever the client has sent by then.
#[test]
fn a_connection_is_acknowledged_first() {
    let kit = Kit::new();
    let mut socket = Socket::new(&kit.endpoint, Request::default());
    socket.receive(&subscribe("1", "subscription { always(say: 1) }"));
    socket.receive(Socket::PING);
    assert_eq!(said_first(&mut socket, 3), [ACK, &data("1", r#"{"always":1}"#), PONG]);
}

// ---- Waiting ----------------------------------------------------------------------------

/// Everything that is to be sent, where every wait is given up as soon as there is one.
fn said_impatiently(socket: &mut Socket<'_>) -> (Vec<String>, usize) {
    let (woken, mut said, mut given_up) = (Arc::new(Woken::default()), Vec::new(), 0);
    loop {
        match woken.poll_once(pin!(socket.next())) {
            Poll::Ready((frame, _)) => said.push(line(frame)),
            Poll::Pending if woken.is_woken() => given_up += 1,
            Poll::Pending => return (said, given_up),
        }
    }
}

/// An answer that is being made when the wait for it is given up is there for the next: that of
/// an event, which the source does not give again, and that of a mutation, which runs once.
#[test]
fn a_wait_that_is_given_up_loses_nothing() {
    let script = |socket: &mut Socket<'_>, kit: &Kit| {
        socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number slow(turns: 20) } }"#));
        socket.receive(&subscribe("2", "mutation { add(by: 1, turns: 9) then: add(by: 1, turns: 9) }"));
        socket.receive(&subscribe("3", "subscription { count(to: 3) }"));
        socket.receive(&subscribe("4", "{ nothing }"));
        (1..4).for_each(|number| kit.hub.send("a", number));
        kit.hub.end("a");
    };
    let (patient, impatient) = (Kit::new(), Kit::new());
    let mut socket = patient.connect();
    script(&mut socket, &patient);
    let mut expected = said(&mut socket);
    let mut socket = impatient.connect();
    script(&mut socket, &impatient);
    let (mut said, given_up) = said_impatiently(&mut socket);
    assert!(given_up >= 10, "a wait was given up {given_up} times");
    for id in ["1", "2", "3", "4"] {
        assert_eq!(of(id, &said), of(id, &expected));
    }
    said.sort();
    expected.sort();
    assert_eq!((said, socket.operations(), impatient.sum()), (expected, 0, 2));
}

/// Given up to take a message, as a server does. What is waited for outside is there later.
#[test]
fn a_message_between_two_waits() {
    let kit = Kit::new();
    let mut socket = kit.connect();
    let waiting = [r#"subscription { listen(to: "a") { number } }"#, r#"subscription { listen(to: "b") { held(by: "c") } }"#, r#"{ wait(on: "d") }"#, r#"subscription { later(to: "e") }"#];
    for (number, document) in waiting.iter().enumerate() {
        socket.receive(&subscribe(&number.to_string(), document));
    }
    kit.hub.send("b", 1);
    for _ in 0..3 {
        assert_eq!(said(&mut socket), [""; 0]);
        socket.receive(Socket::PING);
        socket.receive(Socket::PONG);
        socket.receive(&complete("none"));
        assert_eq!(said(&mut socket), [PONG]);
    }
    // Each was asked for once.
    assert_eq!(["a", "b", "c", "d", "e"].map(|name| kit.hub.opened(name)), [1; 5]);
    ["a", "c", "d", "e", "e"].iter().for_each(|name| kit.hub.send(name, 2));
    let said = said(&mut socket);
    assert_eq!(said.len(), 5, "{said:?}");
    for (id, answer) in [("0", r#"{"listen":{"number":2}}"#), ("1", r#"{"listen":{"held":2}}"#), ("2", r#"{"wait":2}"#), ("3", r#"{"later":2}"#)] {
        assert_eq!(of(id, &said)[0], data(id, answer));
    }
    assert_eq!(of("2", &said)[1], complete("2"));
}

/// A message that is fed adds one to what is to be sent at most, and none is made of several: a
/// server that takes what there is between the messages it feeds keeps no more than that.
#[test]
fn a_message_adds_one_at_most() {
    let kit = Kit::new();
    let mut socket = kit.connect().limit(1);
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number } }"#));
    assert_eq!(said(&mut socket), [""; 0]);
    let refused = subscribe("2", "{ hello }");
    for (text, expected) in [(Socket::PING, Some(PONG.to_owned())), (Socket::PONG, None), (&complete("2"), None), (&refused, Some(too_many("2", 1)))] {
        for count in [1, 50] {
            (0..count).for_each(|_| socket.receive(text));
            assert_eq!(said(&mut socket), vec![expected.clone(); count].into_iter().flatten().collect::<Vec<_>>(), "{text}");
        }
    }
}

/// A connection that has nothing to say waits, and is not asked for nothing.
#[test]
fn an_idle_connection() {
    let kit = Kit::new();
    let (mut socket, woken) = (kit.connect(), Arc::new(Woken::default()));
    for _ in 0..3 {
        assert!(woken.poll_once(pin!(socket.next())).is_pending());
        assert!(!woken.is_woken());
        socket.receive(Socket::PONG);
        socket.receive(r#"{"type":"pong","payload":{"at":1}}"#);
    }
    socket.receive(r#"{"type":"ping","payload":{"at":1}}"#);
    socket.receive(Socket::PING);
    assert_eq!(said(&mut socket), [PONG, PONG]);
}

/// Whoever waits for the next message is woken by what brings one: an event, the end of a source,
/// and what a query, an answer or an opening waited for.
#[test]
fn an_event_wakes_the_task_that_waits() {
    let kit = Kit::new();
    let (mut socket, woken) = (kit.connect(), Arc::new(Woken::default()));
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number } }"#));
    socket.receive(&subscribe("2", r#"subscription { listen(to: "b") { held(by: "c") } }"#));
    socket.receive(&subscribe("3", r#"{ wait(on: "d") }"#));
    socket.receive(&subscribe("4", r#"subscription { later(to: "e") }"#));
    kit.hub.send("b", 1);
    let mut wakes = |change: &dyn Fn(), said: &[String]| {
        {
            let mut next = pin!(socket.next());
            assert!(woken.poll(next.as_mut()).is_pending());
            change();
            assert!(woken.is_woken(), "nobody is woken for {said:?}");
            assert_eq!(woken.poll(next.as_mut()).map(|(frame, _)| line(frame)), Poll::Ready(said[0].clone()));
        }
        assert_eq!(socket_kit::said(&mut socket), said[1..]);
    };
    wakes(&|| kit.hub.send("a", 1), &[data("1", r#"{"listen":{"number":1}}"#)]);
    wakes(&|| kit.hub.send("c", 2), &[data("2", r#"{"listen":{"held":2}}"#)]);
    wakes(&|| kit.hub.send("d", 3), &[data("3", r#"{"wait":3}"#), complete("3")]);
    wakes(&|| kit.hub.end("e"), &[error("4", &reason("there is nothing to hear", 16))]);
    wakes(&|| kit.hub.end("a"), &[complete("1")]);
    wakes(&|| kit.hub.end("b"), &[complete("2")]);
}

/// A wait that one task gave up and another took up is the other's.
#[test]
fn an_event_wakes_the_task_that_waits_last() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut socket = kit.connect_with(Request::default().stop(&stop));
    for (id, document) in [("1", r#"subscription { listen(to: "a") { number } }"#), ("2", r#"{ wait(on: "b") }"#)] {
        socket.receive(&subscribe(id, document));
    }
    let wakes = |socket: &mut Socket<'_>, change: &dyn Fn()| {
        let [first, last] = [(); 2].map(|()| Arc::new(Woken::default()));
        assert!(first.poll(pin!(socket.next())).is_pending());
        assert!(last.poll(pin!(socket.next())).is_pending());
        change();
        assert_eq!((first.is_woken(), last.is_woken()), (false, true));
        said(socket).len()
    };
    assert_eq!(wakes(&mut socket, &|| kit.hub.send("a", 1)), 1);
    assert_eq!(wakes(&mut socket, &|| kit.hub.send("b", 1)), 2);
    assert_eq!(wakes(&mut socket, &|| stop.now()), 1);
}

// ---- Ends -------------------------------------------------------------------------------

/// A stop of the request wakes who waits, and ends every subscription, also one that always has
/// another event and one that an event is there for.
#[test]
fn a_stop_completes_every_subscription() {
    let (kit, stop, woken) = (Kit::new(), Stop::new(), Arc::new(Woken::default()));
    let mut socket = kit.connect_with(Request::default().stop(&stop));
    for name in ["a", "b", "c"] {
        socket.receive(&subscribe(name, &format!(r#"subscription {{ listen(to: "{name}") {{ number }} }}"#)));
    }
    let mut said = {
        let mut next = pin!(socket.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        stop.now();
        assert!(woken.is_woken(), "the stop wakes who waits for the next message");
        kit.hub.send("b", 1);
        let Poll::Ready((frame, _)) = woken.poll(next.as_mut()) else { panic!("nothing is said of the stop") };
        vec![line(frame)]
    };
    // The client may ask for more before it knows, and has it over at once.
    socket.receive(&subscribe("d", "subscription { always(say: 1) }"));
    socket.receive(Socket::PING);
    said.extend(socket_kit::said(&mut socket));
    said.sort();
    let mut expected = ["a", "b", "c"].map(complete).to_vec();
    // It never opened, which is not the same as to end.
    expected.extend([not_opened("d"), PONG.to_owned()]);
    expected.sort();
    assert_eq!(said, expected);
    assert_eq!((socket.operations(), ["a", "b", "c"].map(|name| kit.hub.listeners(name)), socket.is_closed()), (0, [0; 3], false));
}

/// What is being done when the stop comes is cut short, and has its last message as ever.
#[test]
fn a_stop_of_what_is_being_done() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut socket = kit.connect_with(Request::default().stop(&stop));
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { number held(by: "b") } }"#));
    socket.receive(&subscribe("2", r#"{ wait(on: "c") hello }"#));
    socket.receive(&subscribe("3", r#"subscription { later(to: "d") }"#));
    (1..3).for_each(|number| kit.hub.send("a", number));
    assert_eq!(said(&mut socket), [""; 0]);
    stop.now();
    let said = said(&mut socket);
    let answer = |errors: String, data: &str| format!(r#"{{"errors":{errors},"data":{data}}}"#);
    assert_eq!(of("1", &said), [next("1", &answer(cut("held", 41, r#""listen","held""#), r#"{"listen":{"number":1,"held":null}}"#)), complete("1")]);
    assert_eq!(of("2", &said), [next("2", &answer(cut("wait", 3, r#""wait""#), r#"{"wait":null,"hello":"hello, world"}"#)), complete("2")]);
    assert_eq!(of("3", &said), [not_opened("3")]);
    assert_eq!((said.len(), socket.operations()), (5, 0));
}

#[test]
fn dropping_a_connection_ends_its_operations() {
    let kit = Kit::new();
    let (mut socket, mut other) = (kit.connect(), kit.connect());
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { held(by: "b") } }"#));
    socket.receive(&subscribe("2", r#"{ wait(on: "c") }"#));
    other.receive(&subscribe("1", r#"subscription { listen(to: "d") { number } }"#));
    kit.hub.send("a", 1);
    assert!(said(&mut socket).is_empty() && said(&mut other).is_empty());
    assert_eq!(["a", "b", "c", "d"].map(|name| kit.hub.listeners(name)), [1; 4]);
    drop(socket);
    // What another connection of the same endpoint does is its own.
    assert_eq!(["a", "b", "c", "d"].map(|name| kit.hub.listeners(name)), [0, 0, 0, 1]);
    kit.hub.send("d", 1);
    assert_eq!(said(&mut other), [data("1", r#"{"listen":{"number":1}}"#)]);
}

// ---- Replies and threads ----------------------------------------------------------------

/// A message that was written from a reply comes with it: a `next` and an `error`, and no other.
#[test]
fn the_replies_of_messages() {
    let kit = Kit::with(|endpoint| endpoint.error_extensions(|_| None));
    let mut socket = Socket::new(&kit.endpoint, Request::default());
    socket.receive(Socket::PING);
    for (id, document) in [("1", "subscription { count(to: 2) }"), ("2", r#"{ hello fail(with: "no") }"#), ("3", "{ nothing }"), ("4", r#"subscription { refuse(with: "no") }"#)] {
        socket.receive(&subscribe(id, document));
    }
    let mut count = 0;
    while socket.operations() > 0 {
        let (frame, reply) = block_on(socket.next());
        let text = line(frame);
        let message = Json::read(&text).unwrap();
        let (Some(Json::String(ty)), payload) = (message.get("type"), text.split_once(r#""payload":"#)) else { panic!("{text}") };
        let written = match (&**ty, reply) {
            ("next", Some(reply @ Reply::Answered(_))) => reply.to_json(),
            ("error", Some(Reply::Refused(refusal))) => refusal.errors_json(),
            ("complete" | "connection_ack" | "pong", None) => continue,
            (_, reply) => panic!("with {text} there is the reply {reply:?}"),
        };
        assert_eq!(payload.unwrap().1, String::from_utf8(written).unwrap() + "}");
        count += 1;
    }
    assert_eq!(count, 5);
    socket.receive(INIT);
    let (frame, reply) = block_on(socket.next());
    assert!(matches!(frame, Frame::Close(_)) && reply.is_none());
}

fn sent<T: Send>(value: T) -> T {
    value
}

/// What the task of a connection holds while it waits, on whichever thread it goes on.
#[test]
fn a_connection_is_sent_between_threads() {
    let kit = Kit::new();
    let mut socket = sent(Socket::new(&kit.endpoint, Request::default()));
    assert_eq!(line(block_on(sent(socket.next())).0), ACK);
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { slow(turns: 2) } }"#));
    assert_eq!(said(&mut socket), [""; 0]);
    let hub = &kit.hub;
    std::thread::scope(|scope| {
        scope.spawn(move || {
            hub.send("a", 1);
            assert_eq!(said(&mut socket), [data("1", r#"{"listen":{"slow":1}}"#)]);
        });
    });
    assert_eq!(hub.listeners("a"), 0);
}

// ---- At random --------------------------------------------------------------------------

/// What the protocol makes of a text that a client sends.
#[derive(Debug)]
enum Judged {
    Init { payload: bool },
    Ping,
    Pong,
    Subscribe { id: String, payload: Asked },
    Complete(String),
    Wrong,
}

/// The payload of a `subscribe`.
#[derive(Debug)]
struct Asked {
    document: String,
    operation: Option<String>,
    variables: Option<Json>,
}

/// Judges by the protocol's own text, with a reader of JSON that is not the library's: a message
/// is an object, whose members are of the types that are written there, each given once. An id is
/// a string wherever there is one.
fn judge(text: &str) -> Judged {
    judged(text).unwrap_or(Judged::Wrong)
}

fn judged(text: &str) -> Option<Judged> {
    let message = Json::read(text)?;
    once(&message, &["type", "id", "payload"])?;
    let Some(Json::String(ty)) = message.get("type") else { return None };
    let id = match message.get("id") {
        None => None,
        Some(Json::String(id)) => Some(id.clone()),
        Some(_) => return None,
    };
    let payload = object(&message, "payload")?;
    Some(match &**ty {
        "connection_init" => Judged::Init { payload: payload.is_some() },
        "ping" => Judged::Ping,
        "pong" => Judged::Pong,
        "complete" => Judged::Complete(id?),
        "subscribe" => {
            let (id, payload) = (id?, payload?);
            once(&payload, &["query", "operationName", "variables", "extensions"])?;
            let Some(Json::String(document)) = payload.get("query") else { return None };
            let operation = match payload.get("operationName") {
                None | Some(Json::Null) => None,
                Some(Json::String(name)) => Some(name.clone()),
                Some(_) => return None,
            };
            object(&payload, "extensions")?;
            Judged::Subscribe { id, payload: Asked { document: document.clone(), operation, variables: object(&payload, "variables")? } }
        }
        _ => return None,
    })
}

/// Whether `value` is an object that has each of `names` once at most.
fn once(value: &Json, names: &[&str]) -> Option<()> {
    let Json::Object(members) = value else { return None };
    names.iter().all(|name| members.iter().filter(|(key, _)| key == name).count() <= 1).then_some(())
}

/// A member that is an object or null or not there, which are `Some(None)` both, or `None` if it
/// is something else.
fn object(value: &Json, name: &str) -> Option<Option<Json>> {
    match value.get(name) {
        None | Some(Json::Null) => Some(None),
        Some(object @ Json::Object(_)) => Some(Some(object.clone())),
        Some(_) => None,
    }
}

/// What an operation of the model waits for on its channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// `listen`: each number is an event.
    Listens,
    /// `later`, until the first number, and after it.
    Opens,
    Opened,
    /// `wait`: one number is the answer.
    Waits,
}

/// An operation that runs, as the model has it.
#[derive(Debug)]
struct Running {
    id: String,
    /// What is there to be said for it, in order.
    due: VecDeque<String>,
    /// Whether the last of `due` is the last thing that is said for it.
    ends: bool,
    channel: Option<(How, String)>,
    /// How many hours it has, if it has a time and was not stopped for it.
    hours: Option<u64>,
    /// How many messages of others were sent while there was something to say for this one.
    passed: usize,
}

/// What a connection has to say, by the protocol: which operations run, what is due for each, and
/// whether it is closed, with the codes that are right for what closed it.
#[derive(Debug, Default)]
struct Model {
    running: Vec<Running>,
    /// What is due that is no operation's.
    due: VecDeque<String>,
    closed: Option<&'static [u16]>,
    close: Option<Close>,
    /// How many hours an operation has that starts now.
    hours: Option<u64>,
    /// How many operations may run at once.
    most: Option<usize>,
    /// Whether it winds down.
    leaves: bool,
    /// How many messages of each type were sent, and how many closes with each code.
    counts: BTreeMap<String, usize>,
}

/// As many ids as there are, which is as many operations as run at once.
const IDS: [&str; 6] = ["1", "2", "3", "", "é😀", "71\"c\\"];

/// Operations that wait for nothing outside. Each may be damaged, and is still one of these.
const DOCUMENTS: [&str; 7] = [
    "{ hello }",
    "{ h: hello fail(with: \"no\") }",
    "subscription { count(to: 3) }",
    "query A { hello } subscription B($to: Int! = 2) { count(to: $to) }",
    "{ nothing }",
    "subscription { refuse(with: \"é\") }",
    "{",
];

/// What closes a connection, at any time or unless something runs under its id.
const WRONG: [&str; 10] = [
    "",
    "{}",
    "[]",
    r#"{"type":"ping","payload":[]}"#,
    r#"{"type":"next","id":"1","payload":{}}"#,
    r#"{"type":"complete"}"#,
    r#"{"type":"subscribe","id":"1","payload":null}"#,
    r#"{"type":"subscribe","id":1,"payload":{"query":"{ hello }"}}"#,
    INIT,
    r#"{"type":"connection_init","payload":{}}"#,
];

impl Running {
    /// Whether it waits for its opening or its answer, and its time goes on.
    fn waits(&self) -> bool {
        !self.ends && matches!(self.channel, Some((How::Opens | How::Waits, _)))
    }
}

impl Model {
    fn close(&mut self, codes: &'static [u16]) {
        self.running.clear();
        self.due.clear();
        self.closed = Some(codes);
    }

    fn runs(&self, id: Option<&Json>) -> bool {
        self.running.iter().any(|running| id == Some(&Json::String(running.id.clone())))
    }

    /// Whether nothing is due: not the close either of a connection that winds down.
    fn is_quiet(&self) -> bool {
        self.closed.is_none() && !self.is_over() && self.due.is_empty() && self.running.iter().all(|running| running.due.is_empty())
    }

    /// Whether it winds down, and everything was said and nothing is to come.
    fn is_over(&self) -> bool {
        self.closed.is_none() && self.leaves && self.due.is_empty() && self.running.is_empty()
    }

    /// The client sends `text`. If it asks for an operation on a channel, `channel` says which.
    fn receives(&mut self, kit: &Kit, text: &str, channel: Option<(How, String)>) {
        if self.closed.is_some() {
            return;
        }
        match judge(text) {
            // One that is wrong in two ways is closed for either.
            Judged::Wrong if self.runs(Json::read(text).as_ref().and_then(|message| message.get("id"))) => self.close(&[4400, 4409]),
            Judged::Wrong => self.close(&[4400]),
            Judged::Init { .. } => self.close(&[4429]),
            Judged::Ping => self.due.push_back(PONG.to_owned()),
            Judged::Pong => {}
            // Nothing more is said for it: nor an `error` that is due and was not sent.
            Judged::Complete(id) => {
                self.running.retain(|running| running.id != id);
                self.due.retain(|due| *due != too_many(&id, self.most.unwrap_or_default()));
            }
            Judged::Subscribe { id, .. } if self.running.iter().any(|running| running.id == id) => self.close(&[4409]),
            Judged::Subscribe { payload, .. } if self.leaves && is_subscription(kit, &payload) => self.count("not started"),
            Judged::Subscribe { id, .. } if self.most.is_some_and(|most| self.running.len() >= most) => {
                self.due.push_back(too_many(&id, self.most.unwrap_or_default()));
                self.count("too many");
            }
            Judged::Subscribe { id, payload } => {
                let due = if channel.is_some() { VecDeque::new() } else { alone(kit, &id, &payload, Request::default()) };
                self.running.push(Running { id, due, ends: channel.is_none(), channel, hours: self.hours, passed: 0 });
            }
        }
    }

    /// The next number of a channel, or its end. What was sent to it earlier was heard.
    fn hears(&mut self, name: &str, number: Option<i32>) {
        let listening = |running: &&mut Running| !running.ends && running.channel.as_ref().is_some_and(|(_, channel)| channel == name);
        let Some(running) = self.running.iter_mut().find(listening) else { return };
        let (id, (how, _)) = (running.id.clone(), running.channel.as_mut().unwrap());
        match (*how, number) {
            (How::Listens, Some(n)) => running.due.push_back(data(&id, &format!(r#"{{"listen":{{"number":{n},"slow":{n}}}}}"#))),
            (How::Opens, Some(_)) => *how = How::Opened,
            (How::Opened, Some(n)) => running.due.push_back(data(&id, &format!(r#"{{"later":{n}}}"#))),
            (How::Listens | How::Opened, None) => {
                running.due.push_back(complete(&id));
                running.ends = true;
            }
            (How::Opens, None) => {
                running.due.push_back(error(&id, &reason("there is nothing to hear", 16)));
                running.ends = true;
            }
            (How::Waits, number) => {
                let number = number.map_or("null".to_owned(), |number| number.to_string());
                running.due.extend([data(&id, &format!(r#"{{"wait":{number}}}"#)), complete(&id)]);
                running.ends = true;
            }
        }
    }

    /// The fewest hours that an operation has, of those that are bounded: one that waits for its
    /// opening or its answer. Everything that was due was said.
    fn first_hours(&self) -> Option<u64> {
        self.running.iter().filter(|running| running.waits()).filter_map(|running| running.hours).min()
    }

    /// The time of those is over that had up to so many hours.
    fn expires(&mut self, hours: u64) {
        let mut stopped = 0;
        for running in self.running.iter_mut().filter(|running| running.waits() && running.hours.is_some_and(|has| has <= hours)) {
            let id = running.id.clone();
            match running.channel {
                Some((How::Opens, _)) => running.due.push_back(not_opened(&id)),
                _ => running.due.extend([next(&id, &format!(r#"{{"errors":{},"data":{{"wait":null}}}}"#, cut("wait", 3, r#""wait""#))), complete(&id)]),
            }
            (running.ends, running.hours) = (true, None);
            stopped += 1;
        }
        *self.counts.entry("stopped".to_owned()).or_default() += stopped;
    }

    /// The connection winds down: its subscriptions are let go, and nothing is said of them.
    /// Everything that was due was said.
    fn winds_down(&mut self) {
        self.leaves = true;
        let before = self.running.len();
        self.running.retain(|running| matches!(running.channel, Some((How::Waits, _))));
        *self.counts.entry("let go".to_owned()).or_default() += before - self.running.len();
    }

    /// The server sends `frame`, which has to be something that is due.
    #[track_caller]
    fn says(&mut self, frame: Frame) {
        let text = match frame {
            Frame::Text(text) => text,
            Frame::Close(close) => {
                if self.is_over() {
                    self.closed = Some(&[1001]);
                }
                assert!(self.closed.is_some_and(|codes| codes.contains(&close.code)), "{close:?}, and not {:?}", self.closed);
                assert!(!close.reason.is_empty() && close.reason.len() <= 123, "{close:?}");
                match &self.close {
                    Some(before) => assert_eq!(close, *before),
                    None => self.count(&close.code.to_string()),
                }
                self.close = Some(close);
                return;
            }
        };
        assert!(self.closed.is_none(), "{text} is sent, and the connection is closed");
        if self.due.front() == Some(&text) {
            self.count(if text == ACK {
                "connection_ack"
            } else if text == PONG {
                "pong"
            } else {
                "error"
            });
            self.due.pop_front();
            return;
        }
        assert!(self.due.front().is_none_or(|due| due != ACK), "{text} is sent before the acknowledgement");
        let at = self.running.iter().position(|running| running.due.front() == Some(&text)).unwrap_or_else(|| panic!("{text} is sent, and is not due: {self:#?}"));
        for other in self.running.iter_mut().filter(|other| !other.due.is_empty()) {
            other.passed += 1;
            // Once by each, and again while its answer takes turns to be made.
            assert!(other.passed <= 2 * IDS.len(), "{other:?} waits too long");
        }
        let running = &mut self.running[at];
        running.due.pop_front();
        running.passed = 0;
        if running.ends && running.due.is_empty() {
            self.running.remove(at);
        }
        let Some(Json::String(ty)) = Json::read(&text).unwrap().get("type").cloned() else { panic!("{text} has no type") };
        self.count(&ty);
    }

    fn count(&mut self, what: &str) {
        *self.counts.entry(what.to_owned()).or_default() += 1;
    }
}

/// Every message for an operation that waits for nothing, from what the service alone answers.
fn alone(kit: &Kit, id: &str, asked: &Asked, request: Request<'_>) -> VecDeque<String> {
    let variables = asked.variables.as_ref().map(Json::to_string);
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    match block_on(kit.endpoint.service().subscribe(&asked.document, asked.operation.as_deref(), variables.as_deref(), request)) {
        Err(refusal) => [error(id, &text(refusal.errors_json()))].into(),
        Ok(mut subscription) => {
            let replies = std::iter::from_fn(|| block_on(subscription.next())).map(|reply| next(id, &text(reply.to_json())));
            replies.chain([complete(id)]).collect()
        }
    }
}

/// Whether the operation is a subscription, if the service takes its document.
fn is_subscription(kit: &Kit, asked: &Asked) -> bool {
    kit.endpoint.service().prepare(&asked.document, asked.operation.as_deref()).is_ok_and(|plan| plan.operation_type() == OperationType::Subscription)
}

/// A message of a client: mostly one that is right at this time. One that asks for an operation
/// on a channel has a new channel, which is its `number`.
fn message(random: &mut Random, model: &Model, number: usize) -> (String, Option<(How, String)>) {
    let id = random.pick(&IDS);
    let ready = |random: &mut Random| {
        let document = random.pick(&DOCUMENTS);
        let more = random.pick(&["", r#","operationName":"B","variables":{"to":1}"#, r#","operationName":null,"extensions":{}"#]);
        subscribe_with(id, &format!(r#"{{"query":{}{more}}}"#, http_kit::quoted(document)))
    };
    let text = match random.below(60) {
        0 => random.pick(&WRONG).to_owned(),
        1 => {
            let text = ready(random);
            random.damaged_text(&text)
        }
        2 => ready(random),
        3..=7 => Socket::PING.to_owned(),
        8 => Socket::PONG.to_owned(),
        9..=19 => complete(id),
        // What follows is not to close the connection.
        _ if model.running.iter().any(|running| running.id == id) => complete("another"),
        20..=39 => ready(random),
        _ => {
            let (how, name) = ([How::Listens, How::Opens, How::Waits][random.below(3)], number.to_string());
            let document = match how {
                How::Listens => format!(r#"subscription {{ listen(to: "{name}") {{ number slow(turns: 2) }} }}"#),
                How::Opens | How::Opened => format!(r#"subscription {{ later(to: "{name}") }}"#),
                How::Waits => format!(r#"{{ wait(on: "{name}") }}"#),
            };
            return (subscribe(id, &document), Some((how, name)));
        }
    };
    (text, None)
}

/// One connection, with messages, events, closes and waits that are given up in an order of this
/// seed. Gives what was sent.
fn connection(seed: u64) -> BTreeMap<String, usize> {
    let (kit, stop, woken) = (Kit::new(), Stop::new(), Arc::new(Woken::default()));
    let mut random = Random(seed);
    let mut socket = Socket::new(&kit.endpoint, Request::default().stop(&stop));
    let most = [None, None, Some(IDS.len() - 1), Some(2), Some(0)][random.below(5)];
    if let Some(most) = most {
        socket = socket.limit(most);
    }
    let (mut model, begun) = (Model { due: [ACK.to_owned()].into(), most, ..Model::default() }, Instant::now());
    let mut channels = 0;
    // A number for one of the channels, also of those that nobody listens to any more.
    let event = |random: &mut Random, model: &mut Model, channels: usize| {
        let live: Vec<String> = model.running.iter().filter(|running| !running.ends).filter_map(|running| running.channel.clone()).map(|(_, name)| name).collect();
        let name = match live.len() {
            0 => random.below(channels + 1).to_string(),
            _ => live[random.below(live.len())].clone(),
        };
        let number = (random.below(5) != 0).then(|| random.below(100) as i32);
        match number {
            Some(number) => kit.hub.send(&name, number),
            None => kit.hub.end(&name),
        }
        model.hears(&name, number);
        !live.is_empty()
    };
    for _ in 0..random.below(200) {
        match random.below(13) {
            // What starts from now on has another time, by whole hours, which a test does not take.
            10 => {
                let hours = 1 + random.below(20) as u64;
                socket = socket.time(Duration::from_secs(hours * 3600));
                model.hours = Some(hours);
            }
            // The time of some is over, or the server is to leave. Everything that is there is said
            // before, so that each operation has come as far as it does.
            turn @ (11 | 12) => {
                while model.closed.is_none()
                    && let Poll::Ready((frame, _)) = woken.poll(pin!(socket.next()))
                {
                    model.says(frame);
                }
                assert!(model.closed.is_some() || model.is_quiet(), "nothing is sent: {model:#?}");
                let hours_until = |deadline: Instant| deadline.duration_since(begun).as_secs() / 3600;
                assert_eq!(socket.deadline().map(hours_until), model.first_hours(), "{model:#?}");
                if turn == 12 {
                    if model.closed.is_none() && random.below(5) == 0 {
                        socket.wind_down();
                        model.winds_down();
                        // Those that it lets go are gone when it was asked what it has.
                        match woken.poll(pin!(socket.next())) {
                            Poll::Ready((frame, _)) => model.says(frame),
                            Poll::Pending => assert!(model.is_quiet(), "the connection is not closed: {model:#?}"),
                        }
                    }
                    assert_eq!((socket.operations(), socket.is_closed()), (model.running.len(), model.closed.is_some()), "{model:#?}");
                    continue;
                }
                let hours = random.below(20) as u64;
                socket.expire(begun + Duration::from_secs(hours * 3600 + 1800));
                model.expires(hours);
                assert_eq!(socket.deadline().map(hours_until), model.first_hours(), "{model:#?}");
            }
            0..=2 => {
                channels += 1;
                let (text, channel) = message(&mut random, &model, channels);
                socket.receive(&text);
                model.receives(&kit, &text, channel);
            }
            3 => _ = event(&mut random, &mut model, channels),
            // A wait that is given up as soon as it is one, maybe in the middle of an answer.
            4..=6 => match woken.poll_once(pin!(socket.next())) {
                Poll::Ready((frame, _)) => model.says(frame),
                Poll::Pending => assert!(woken.is_woken() || model.is_quiet(), "nothing is sent: {model:#?}"),
            },
            // One that lasts until there is something, and an event comes while it does.
            _ => {
                let mut next = pin!(socket.next());
                match woken.poll(next.as_mut()) {
                    Poll::Ready((frame, _)) => model.says(frame),
                    Poll::Pending => {
                        assert!(model.is_quiet(), "nothing is sent: {model:#?}");
                        if event(&mut random, &mut model, channels) {
                            assert!(woken.is_woken(), "nobody is woken: {model:#?}");
                        }
                        match woken.poll(next.as_mut()) {
                            Poll::Ready((frame, _)) => model.says(frame),
                            Poll::Pending => assert!(model.is_quiet(), "nothing is sent: {model:#?}"),
                        }
                    }
                }
            }
        }
        assert_eq!((socket.operations(), socket.is_closed()), (model.running.len(), model.closed.is_some()), "{model:#?}");
        // An operation that is over listens to nothing.
        let listening = model.running.iter().filter(|running| running.channel.is_some()).count();
        assert!(kit.hub.all_listeners() <= listening, "{} listen: {model:#?}", kit.hub.all_listeners());
    }
    match random.below(3) {
        // Everything that the operations wait for comes to its end, and so do they.
        0 => {
            (1..=channels).map(|number| number.to_string()).for_each(|name| {
                kit.hub.end(&name);
                model.hears(&name, None);
            });
            while let Poll::Ready((frame, _)) = woken.poll(pin!(socket.next())) {
                model.says(frame);
                if model.closed.is_some() {
                    break;
                }
            }
            assert!(model.closed.is_some() || model.is_quiet() && model.running.is_empty(), "{model:#?}");
        }
        // Each operation has its last message, and one answer before it at most.
        1 => {
            stop.now();
            let said = said(&mut socket);
            for running in &model.running {
                let types: Vec<bool> = of(&running.id, &said).iter().map(|text| text.contains(r#","type":"next","#)).collect();
                assert!(matches!(types[..], [false] | [true, false]), "{said:#?}\nfor {running:#?}");
            }
            assert_eq!(socket.operations(), 0);
        }
        _ => drop(socket),
    }
    assert_eq!(kit.hub.all_listeners(), 0);
    model.counts
}

/// Connections at random, each held to the model at every step.
#[test]
fn random_connections() {
    let mut counts = BTreeMap::new();
    for seed in 0..600 {
        for (what, count) in connection(seed) {
            *counts.entry(what).or_insert(0) += count;
        }
    }
    for what in ["connection_ack", "pong", "next", "error", "complete", "1001", "4400", "4409", "4429", "stopped", "too many", "let go", "not started"] {
        assert!(counts.get(what).is_some_and(|count| *count >= 5), "{counts:?}, and not enough of {what}");
    }
}

/// Texts at random, and messages that were damaged: each is taken for what it is, or closes the
/// connection, before it is acknowledged and after.
#[test]
fn random_texts() {
    let (kit, mut random, mut counts) = (Kit::new(), Random(7), BTreeMap::new());
    let whole = [
        INIT.to_owned(),
        r#"{"type":"connection_init","payload":{"a":[1,-2.5e3,{"b":"\u0041\n"}]},"id":"1"}"#.to_owned(),
        r#"{ "type": "ping", "payload": null }"#.to_owned(),
        r#"{"payload":{"type":"ping"},"type":"pong"}"#.to_owned(),
        complete("é"),
        subscribe_with("1", r#"{"query":"{ hello }","operationName":null,"variables":{},"extensions":null}"#),
    ];
    for turn in 0..6_000 {
        let message = &whole[random.below(whole.len())];
        let text = match turn % 8 {
            0 => message.clone(),
            1 => random.text(40),
            _ => random.damaged_text(message),
        };
        let judged = judge(&text);
        let hello = Socket::hello(&text);
        let right = match (&judged, &hello) {
            (Judged::Init { payload }, Ok(Hello::Init(given))) => given.is_null() != *payload && matches!(given, Value::Object(_) | Value::Null),
            (Judged::Ping, Ok(Hello::Ping)) | (Judged::Pong, Ok(Hello::Pong)) => true,
            (Judged::Subscribe { .. }, Err(close)) => close.code == 4401,
            // What is wrong with an operation does not matter before one may be asked for.
            (Judged::Wrong, Err(close)) => matches!(close.code, 4400 | 4401),
            (Judged::Complete(_), Err(close)) => close.code == 4400,
            _ => false,
        };
        assert!(right, "{text:?} is {judged:?}, and {hello:?} is made of it");

        let mut socket = kit.connect();
        socket.receive(&text);
        let first = Arc::new(Woken::default()).poll(pin!(socket.next())).map(|(frame, _)| line(frame));
        let (what, right) = match (&judged, &first) {
            (Judged::Init { .. }, Poll::Ready(line)) => ("init", line.starts_with("4429: ")),
            (Judged::Ping, Poll::Ready(line)) => ("ping", line == PONG),
            (Judged::Pong, Poll::Pending) => ("pong", true),
            (Judged::Complete(_), Poll::Pending) => ("complete", true),
            (Judged::Subscribe { id, payload }, Poll::Ready(line)) => ("subscribe", Some(line) == alone(&kit, id, payload, Request::default()).front()),
            (Judged::Wrong, Poll::Ready(line)) => ("wrong", line.starts_with("4400: ") && line.len() <= 6 + 123),
            _ => ("", false),
        };
        assert!(right, "{text:?} is {judged:?}, and answered with {first:?}");
        *counts.entry(what).or_insert(0) += 1;
    }
    for what in ["init", "ping", "pong", "complete", "subscribe", "wrong"] {
        assert!(counts.get(what).is_some_and(|count| *count >= 20), "{counts:?}, and not enough of {what}");
    }
}
