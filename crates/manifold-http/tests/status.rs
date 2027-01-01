//! The status of a response, and what goes with it: the content type, `Allow` and the body.
//! The tables go through the section on status codes of the GraphQL over HTTP
//! specification, and through its examples.

mod http_kit;

use http_kit::{Answer, JSON, Json, Kit, RESPONSE, TEXT, asking, block_on, encoded, get, post};
use manifold_engine::{Budget, Request};
use manifold_http::{Endpoint, HttpRequest};

/// The `Accept` header of each kind of client: one of the specification, one that takes both
/// media types and ranks `application/json` higher, and one from before there was another.
const CLIENTS: [&str; 3] = ["application/graphql-response+json", "application/json, application/graphql-response+json;q=0.5", "application/json"];

/// The answers to one request from each kind of client.
#[track_caller]
fn from_each(kit: &Kit, http: HttpRequest<'_>) -> [Answer; 3] {
    CLIENTS.map(|accept| kit.ask(HttpRequest { accept: Some(accept), ..http }))
}

/// The request is refused with `status`, for one reason, whose message has `says` in it.
/// Every kind of client is told the same, in the media type of the specification unless it
/// takes that type and ranks the other higher. Nothing runs.
#[track_caller]
fn refused(kit: &Kit, http: HttpRequest<'_>, status: u16, says: &str) {
    let [new, json, legacy] = from_each(kit, http);
    assert_eq!((new.status, new.content_type), (status, RESPONSE), "{http:?}\nis answered with {new:?}");
    assert_eq!(legacy, new, "{http:?}");
    assert_eq!(json, Answer { content_type: JSON, ..new.clone() }, "{http:?}");
    let messages = new.messages();
    assert!(messages.len() == 1 && messages[0].contains(says), "{http:?}\nis refused with {messages:?}, and not for {says:?}");
    assert_eq!(new.json().get("data"), None);
    assert_eq!((kit.calls(), kit.count()), (0, 0), "{http:?}");
}

/// The operation runs, for each kind of client, with this body. `status` is for the client
/// of the specification: one that is answered in `application/json` gets 200.
#[track_caller]
fn ran(kit: &Kit, http: HttpRequest<'_>, status: u16, body: &str) {
    let expected = |status: u16, content_type: &'static str| Answer { status, content_type, allow: None, body: body.to_owned() };
    assert_eq!(from_each(kit, http), [expected(status, RESPONSE), expected(200, JSON), expected(200, JSON)], "{http:?}");
}

// ---------------------------------------------------------------------------------------
// An operation that ran
// ---------------------------------------------------------------------------------------

#[test]
fn data_without_errors_is_200() {
    let kit = Kit::new();
    for (document, body) in [
        ("{ hello }", r#"{"data":{"hello":"hello, world"}}"#),
        ("{ __typename }", r#"{"data":{"__typename":"Query"}}"#),
        // A field that is null by itself is not a field that failed.
        ("{ user(id: 9) { name } }", r#"{"data":{"user":null}}"#),
        ("mutation { __typename }", r#"{"data":{"__typename":"Mutation"}}"#),
    ] {
        ran(&kit, post(&asking(document)), 200, body);
    }
    ran(&kit, get("query=%7Bhello%7D"), 200, r#"{"data":{"hello":"hello, world"}}"#);
}

/// Requests for which some field fails, and their responses: with data beside the errors,
/// and with none left, which is the same thing to the status.
const PARTIAL: [(&str, &str); 5] = [
    (r#"{ hello fail(with: "no") }"#, r#"{"errors":[{"message":"no","locations":[{"line":1,"column":9}],"path":["fail"]}],"data":{"hello":"hello, world","fail":null}}"#),
    (
        r#"{ fails(times: 2) }"#,
        r#"{"errors":[{"message":"failure 0","locations":[{"line":1,"column":3}],"path":["fails",0]},{"message":"failure 1","locations":[{"line":1,"column":3}],"path":["fails",1]}],"data":{"fails":[null,null]}}"#,
    ),
    (r#"mutation { fail(with: "no") }"#, r#"{"errors":[{"message":"no","locations":[{"line":1,"column":12}],"path":["fail"]}],"data":{"fail":null}}"#),
    (r#"{ hello must(with: "no") }"#, r#"{"errors":[{"message":"no","locations":[{"line":1,"column":9}],"path":["must"]}],"data":null}"#),
    (r#"mutation { must(with: "no") }"#, r#"{"errors":[{"message":"no","locations":[{"line":1,"column":12}],"path":["must"]}],"data":null}"#),
];

/// The status 294 is for the media type that gives it a meaning. A client that is answered
/// in `application/json` gets 200.
#[test]
fn data_with_errors_is_294() {
    let kit = Kit::new();
    for (document, body) in PARTIAL {
        ran(&kit, post(&asking(document)), 294, body);
        if !document.starts_with("mutation") {
            ran(&kit, get(&format!("query={}", encoded(document))), 294, body);
        }
        assert_eq!(kit.ask(post(&asking(document))).status, 294, "a client that does not say what it takes: {document}");
    }
}

#[test]
fn the_status_of_a_partial_response_can_be_another() {
    for status in [200, 294] {
        let kit = Kit::with(|endpoint| endpoint.partial_status(status));
        for (document, body) in PARTIAL {
            ran(&kit, post(&asking(document)), status, body);
        }
        // It is the status of nothing else.
        ran(&kit, post(&asking("{ hello }")), 200, r#"{"data":{"hello":"hello, world"}}"#);
        assert_eq!(kit.ask(post(&asking("{"))).status, 400);
        assert_eq!(kit.ask(post(&asking("{ nothing }"))).status, 422);
    }
}

/// An operation that ran is answered with a status of success, so no other can be set.
#[test]
fn the_status_of_a_partial_response_is_one_of_success() {
    let with = |status: u16| std::panic::catch_unwind(|| Kit::with(|endpoint| endpoint.partial_status(status)));
    for status in [200, 201, 294, 299] {
        let kit = with(status).unwrap_or_else(|_| panic!("{status} is refused"));
        let body = asking(r#"{ fail(with: "no") }"#);
        assert_eq!(block_on(kit.endpoint.answer(post(&body), Request::default())).0.status, status);
    }
    for status in [0, 100, 199, 300, 304, 400, 500, u16::MAX] {
        let Err(panic) = with(status) else { panic!("{status} is taken") };
        let expected = format!("a response with data has a status of success, and {status} is none");
        assert_eq!(panic.downcast_ref::<String>(), Some(&expected));
    }
}

/// An error that a budget leaves off the list is an error still.
#[test]
fn errors_that_are_not_listed_count() {
    let kit = Kit::new();
    let request = Request::default().budget(Budget { errors: 0, ..Budget::UNLIMITED });
    let body = asking(r#"{ hello fail(with: "no") }"#);
    let answer = kit.ask_within(post(&body), request);
    assert_eq!((answer.status, answer.messages().len()), (294, 1), "{answer:?}");
    let answer = kit.ask_within(HttpRequest { accept: Some("application/json"), ..post(&body) }, request);
    assert_eq!((answer.status, answer.messages().len()), (200, 1), "{answer:?}");
}

/// The next field starts when the one before it is done. `add` reads the counter, waits, and
/// writes the sum, so two that overlap would lose one.
#[test]
fn a_mutation_by_post_runs_its_fields_in_turn() {
    let kit = Kit::new();
    let document = "mutation { a: add(by: 1, turns: 5) before: count b: add(by: 10, turns: 1) c: add(by: 100) after: count }";
    assert_eq!(kit.data(post(&asking(document))), r#"{"a":1,"before":1,"b":11,"c":111,"after":111}"#);
    assert_eq!(kit.count(), 111);
    // It is not run once more, and a query sees what it did.
    assert_eq!(kit.data(post(&asking("{ count }"))), r#"{"count":111}"#);
    assert_eq!(kit.data(get("query=%7Bcount%7D")), r#"{"count":111}"#);
    // What ran before a field that failed has run.
    let answer = kit.ask(post(&asking(r#"mutation { add(by: 1) must(with: "no") }"#)));
    assert_eq!((answer.status, kit.count()), (294, 112));
}

// ---------------------------------------------------------------------------------------
// A request that is refused
// ---------------------------------------------------------------------------------------

/// The bodies that are refused, by the line of the specification that says with what.
#[test]
fn a_body_that_is_refused() {
    let kit = Kit::new();
    let not_json = "the body of the request is not JSON";
    for (body, status, says) in [
        // "If the JSON body of the request could not be parsed": 400.
        ("NONSENSE", 400, not_json),
        (r#"{"query":"#, 400, not_json),
        ("", 400, not_json),
        // "If the request is not a well-formed GraphQL-over-HTTP request": 422.
        (r#"{"qeury": "{__typename}"}"#, 422, "no `query`"),
        (r#"{"query": ""}"#, 422, "no `query`"),
        (r#"{"query": "query Q ($i:Int!) { q(i: $i) }", "variables": [7]}"#, 422, "`variables` is not an object"),
        (r#"{"query": "{ hello }", "variables": [7]}"#, 422, "`variables` is not an object"),
        (r#"{"query": 7}"#, 422, "`query` is not a string"),
        ("[]", 422, "not a JSON object"),
        // "If the GraphQL document in the request cannot be parsed": 400.
        (r#"{"query": "{"}"#, 400, "end of the document"),
        (r#"{"query": " "}"#, 400, "end of the document"),
        (r##"{"query": "# nothing"}"##, 400, "end of the document"),
        (r#"{"query": "NONSENSE"}"#, 400, "NONSENSE"),
        // "If the request does not pass GraphQL validation": 422.
        (r#"{"query": "{ nothing }"}"#, 422, "nothing"),
        (r#"{"query": "query ($v: Int) { hello }"}"#, 422, "v"),
        (r#"{"query": "mutation { add }"}"#, 422, "by"),
        // "If the operation to execute cannot be unambiguously determined": 422.
        (r#"{"query": "query A { hello } query B { hello }"}"#, 422, "several operations"),
        (r#"{"query": "query A { hello }", "operationName": "B"}"#, 422, "no operation named `B`"),
        (r#"{"query": "query A { hello }", "operationName": ""}"#, 422, "no operation named ``"),
        // "If the variable values cannot be coerced": 422.
        (r#"{"query": "query ($id: ID!) { user(id: $id) { name } }"}"#, 422, "`$id`"),
        (r#"{"query": "query ($id: ID!) { user(id: $id) { name } }", "variables": {"id": null}}"#, 422, "`$id`"),
        (r#"{"query": "query ($id: ID!) { user(id: $id) { name } }", "variables": {"id": [true]}}"#, 422, "`$id`"),
        (r#"{"query": "mutation ($by: Int!) { add(by: $by) }", "variables": {"by": "1"}}"#, 422, "`$by`"),
        // A subscription is not answered once.
        (
            r#"{"query": "subscription { ticks }"}"#,
            422,
            "a subscription is answered with a stream of events, which one response has no room for: ask for it with `Accept: text/event-stream`, or over a WebSocket",
        ),
    ] {
        refused(&kit, post(body), status, says);
    }
    refused(&kit, post(b"\xff"), 400, "UTF-8");
}

/// The same by `GET`, where there is no body to be read.
#[test]
fn a_query_that_is_refused() {
    let kit = Kit::new();
    for (query, status, says) in [
        ("", 422, "no `query`"),
        ("query=%7Bhello%7D&query=%7Bhello%7D", 422, "given twice"),
        ("query=%7B", 400, "end of the document"),
        ("query=", 422, "no `query`"),
        ("query=+", 400, "end of the document"),
        ("query=%7Bnothing%7D", 422, "nothing"),
        ("query=query+A%7Bhello%7D+query+B%7Bhello%7D", 422, "several operations"),
        ("query=%7Bhello%7D&operationName=A", 422, "no operation named `A`"),
        ("query=query(%24id:ID!)%7Buser(id:%24id)%7Bname%7D%7D", 422, "`$id`"),
        ("query=%7Bhello%7D&variables=NONSENSE", 422, "not JSON"),
        ("query=%7Bhello%7D&variables=%5B7%5D", 422, "a JSON object"),
    ] {
        refused(&kit, get(query), status, says);
    }
}

/// A variable that the check of its scalar refuses is one that cannot be coerced: 422, with
/// what the check says.
#[test]
fn a_variable_that_a_check_refuses_is_422() {
    let kit = Kit::new();
    let document = "query ($of: Even!) { half(of: $of) }";
    let body = |of: &str| format!(r#"{{"query": "{document}", "variables": {{"of": {of}}}}}"#);
    refused(&kit, post(&body("3")), 422, "variable `$of`: `3` is not a value of `Even!`: it is not an even integer");
    let query = format!("query={}&variables={}", encoded(document), encoded(r#"{"of": 3}"#));
    refused(&kit, get(&query), 422, "it is not an even integer");
    // One that a document writes is an error of validation, with the same status.
    refused(&kit, post(&asking("{ half(of: 3) }")), 422, "`3` is not a value of `Even!`: it is not an even integer");
    assert_eq!(kit.data(post(&body("4"))), r#"{"half":2}"#);
}

/// Every error that is found comes back, and says where in the document it is.
#[test]
fn errors_say_where_they_are() {
    let kit = Kit::new();
    let answer = kit.ask(post(&asking("{\n  one\n  two\n}")));
    assert_eq!(answer.status, 422);
    let json = answer.json();
    let Some(Json::List(errors)) = json.get("errors") else { panic!("{answer:?}") };
    let places: Vec<_> = errors.iter().map(|error| error.get("locations").cloned()).collect();
    let place = |line: &str| Json::read(&format!(r#"[{{"line": {line}, "column": 3}}]"#));
    assert_eq!(places, [place("2"), place("3")]);
}

/// "If a mutation is attempted via the GET verb": 405, and it is not run.
#[test]
fn a_mutation_by_get_is_405() {
    let kit = Kit::new();
    let several = "query A { hello } mutation B($by: Int! = 1) { add(by: $by) }";
    for query in [
        "query=mutation%7Badd(by:1)%7D".to_owned(),
        "query=mutation%7B__typename%7D".to_owned(),
        format!("query={}&operationName=B", encoded(several)),
        // That it is a mutation is said before anything of its variables.
        format!("query={}&operationName=B&variables=NONSENSE", encoded(several)),
        format!("query={}&operationName=B&variables={}", encoded(several), encoded(r#"{"by": null}"#)),
    ] {
        // The second time the service knows the document.
        for _ in 0..2 {
            refused(&kit, get(&query), 405, "a mutation is to be asked for with POST");
            assert_eq!(kit.ask(get(&query)).allow, Some("POST"), "{query}");
        }
    }
    // The document may have one, as long as it is not what is asked for.
    assert_eq!(kit.data(get(&format!("query={}&operationName=A", encoded(several)))), r#"{"hello":"hello, world"}"#);
    // What is wrong with the document comes first.
    assert_eq!(kit.ask(get("query=mutation%7Badd%7D")).status, 422);
    assert_eq!(kit.ask(get("query=mutation%7B")).status, 400);
    // And the same document is run for a `POST`.
    assert_eq!(kit.data(post(r#"{"query": "mutation{add(by:1)}"}"#)), r#"{"add":1}"#);
}

/// "If the request uses an unsupported HTTP method": 405, with those that are supported.
#[test]
fn another_method_is_405() {
    let kit = Kit::new();
    let body = asking("{ hello }");
    // A method is written in capitals, and another spelling is another method.
    let others = ["PUT", "HEAD", "DELETE", "PATCH", "OPTIONS", "QUERY", "get", "post", "Post", "", " POST", "POST ", "GETS"];
    let said = |kit: &Kit, method: &str, allow: &str, message: &str| {
        let http = HttpRequest { method, query: "query=%7Bhello%7D", ..post(&body) };
        refused(kit, http, 405, message);
        assert_eq!(kit.ask(http).allow, Some(allow), "{method}");
    };
    for method in others {
        said(&kit, method, "GET, POST", "a request is to be made with GET or POST");
    }

    let kit = Kit::with(|endpoint| endpoint.get(false));
    for method in others.into_iter().chain(["GET"]) {
        said(&kit, method, "POST", "a request is to be made with POST");
    }
    assert_eq!(kit.data(post(&body)), r#"{"hello":"hello, world"}"#);

    let kit = Kit::with(|endpoint| endpoint.get(false).get(true));
    assert_eq!(kit.data(get("query=%7Bhello%7D")), r#"{"hello":"hello, world"}"#);
}

/// "If the Content-Type of the request is not supported": 415, whatever the body is.
#[test]
fn a_content_type_that_is_not_served_is_415() {
    let kit = Kit::new();
    let mutation = asking("mutation { add(by: 1) }");
    for body in [&*mutation, "NONSENSE", ""] {
        for content_type in ["text/plain", "application/x-www-form-urlencoded", "multipart/form-data", "application/json; charset=utf-16"] {
            refused(&kit, HttpRequest { content_type: Some(content_type), ..post(body) }, 415, "the content type application/json");
        }
        refused(&kit, HttpRequest { content_type: None, ..post(body) }, 415, "does not say what its body is");
    }
}

/// "If none of the media types in the Accept header are supported": 406, said in text, since
/// the client takes nothing that a GraphQL response could be in. Nothing else of the request
/// is looked at.
#[test]
fn an_accept_that_takes_neither_type_is_406() {
    let kit = Kit::new();
    let mutation = asking("mutation { add(by: 1) }");
    for accept in ["text/html", "application/graphql-response+json;q=0, application/json;q=0", ""] {
        for http in [post(&mutation), get("query=%7Bhello%7D"), post("NONSENSE"), HttpRequest { method: "PUT", ..post("") }, HttpRequest { content_type: None, ..post("") }] {
            let answer = kit.ask(HttpRequest { accept: Some(accept), ..http });
            assert_eq!((answer.status, answer.content_type, answer.allow), (406, TEXT, None), "{accept:?} {http:?}");
            for media in ["application/graphql-response+json", "application/json"] {
                assert!(answer.body.contains(media), "the client is told what there is: {answer:?}");
            }
        }
    }
    assert_eq!((kit.calls(), kit.count()), (0, 0));
}

// ---------------------------------------------------------------------------------------
// The endpoint itself
// ---------------------------------------------------------------------------------------

#[test]
fn an_endpoint_gives_its_service_and_prints() {
    let kit = Kit::with(|endpoint: Endpoint| endpoint.get(false).partial_status(200));
    assert!(kit.endpoint.service().schema().type_named("User").is_some());
    assert_eq!(format!("{:?}", kit.endpoint), "Endpoint { get: false, partial: 200, .. }");
}
