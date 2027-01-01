//! Media types: what a response is in, by the `Accept` header of its request, and which
//! `Content-Type` headers say that a body is JSON.

mod http_kit;

use http_kit::{JSON, Kit, RESPONSE, TEXT, asking, encoded, get, post};
use manifold_http::HttpRequest;

// ---------------------------------------------------------------------------------------
// Accept
// ---------------------------------------------------------------------------------------

/// The kinds of client there are, by what their `Accept` header says.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Client {
    /// Takes the media type of the specification, and ranks no other higher.
    New,
    /// Takes both types and ranks `application/json` higher.
    Json,
    /// Takes `application/json` and not the other.
    Legacy,
}

use Client::{Json, Legacy, New};

/// The kind of client that a request with this header is answered as, or `None` for status
/// 406. It shows in the media type of what went well, of what did not and of what the
/// endpoint says itself, and in the status of what went well in part. A `GET` and a `POST`
/// are answered alike.
#[track_caller]
fn client(kit: &Kit, accept: Option<&str>) -> Option<Client> {
    let documents = ["{ hello }", r#"{ fail(with: "no") }"#, "{ nothing }"];
    let bodies = documents.map(asking);
    let queries = documents.map(|document| format!("query={}", encoded(document)));
    let seen = |https: [HttpRequest<'_>; 4]| https.map(|http| kit.ask(HttpRequest { accept, ..http })).map(|answer| (answer.status, answer.content_type));
    let posted = seen([post(&bodies[0]), post(&bodies[1]), post(&bodies[2]), post("{}")]);
    let got = seen([get(&queries[0]), get(&queries[1]), get(&queries[2]), get("")]);
    assert_eq!(posted, got, "{accept:?}");
    match posted {
        [(200, RESPONSE), (294, RESPONSE), (422, RESPONSE), (422, RESPONSE)] => Some(New),
        [(200, JSON), (200, JSON), (422, JSON), (422, JSON)] => Some(Json),
        [(200, JSON), (200, JSON), (422, RESPONSE), (422, RESPONSE)] => Some(Legacy),
        [(406, TEXT), (406, TEXT), (406, TEXT), (406, TEXT)] => None,
        other => panic!("{accept:?} is answered as no kind of client: {other:?}"),
    }
}

#[track_caller]
fn answered_as(table: &[(&str, Option<Client>)]) {
    let kit = Kit::new();
    for (accept, expected) in table {
        assert_eq!(client(&kit, Some(accept)), *expected, "{accept:?}");
    }
}

#[test]
fn without_the_header_the_media_type_is_that_of_the_specification() {
    assert_eq!(client(&Kit::new(), None), Some(New));
}

#[test]
fn each_type_names_a_client() {
    answered_as(&[
        ("application/graphql-response+json", Some(New)),
        ("application/json", Some(Legacy)),
        ("application/graphql-response+json, application/json", Some(New)),
        // Neither ranks higher: the order says nothing.
        ("application/json, application/graphql-response+json", Some(New)),
        // What the specification has clients send.
        ("application/graphql-response+json, application/json;q=0.9", Some(New)),
        // What a browser sends.
        ("text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8", Some(New)),
    ]);
}

#[test]
fn weights_decide() {
    answered_as(&[
        ("application/json, application/graphql-response+json;q=0.9", Some(Json)),
        ("application/graphql-response+json;q=0.9, application/json", Some(Json)),
        ("application/graphql-response+json;q=0.2, application/json;q=0.1", Some(New)),
        ("application/graphql-response+json;q=0.1, application/json;q=0.2", Some(Json)),
        ("application/graphql-response+json;q=0.5, application/json;q=0.5", Some(New)),
        ("application/graphql-response+json;q=0.998, application/json;q=0.999", Some(Json)),
        ("application/json;q=1", Some(Legacy)),
        ("application/json;q=1.000, application/graphql-response+json;q=0.999", Some(Json)),
        ("application/json;q=0.001", Some(Legacy)),
        ("application/graphql-response+json;q=0.001, text/html", Some(New)),
        // A weight of 0 is a type that is not taken.
        ("application/json;q=0", None),
        ("application/json;q=0.000", None),
        ("application/graphql-response+json;q=0", None),
        ("application/graphql-response+json;q=0, application/json;q=0", None),
        ("application/graphql-response+json;q=0, application/json", Some(Legacy)),
        ("application/graphql-response+json;q=0, application/json;q=0.001", Some(Legacy)),
        ("application/graphql-response+json;q=0.001, application/json;q=0", Some(New)),
        // A type that is given twice has the higher of its weights.
        ("application/json;q=0.2, application/graphql-response+json;q=0.5, application/json;q=0.8", Some(Json)),
        ("application/json;q=0.8, application/graphql-response+json;q=0.5, application/json;q=0.2", Some(Json)),
    ]);
}

/// A client that ranks `application/json` higher takes the other type too if anything in its
/// header does, by its name or by a wider range. If nothing does, it is one from before
/// that type.
#[test]
fn a_client_that_ranks_json_higher_is_not_one_that_knows_no_other() {
    answered_as(&[
        ("application/json, application/graphql-response+json;q=0.001", Some(Json)),
        ("application/json, application/*;q=0.5", Some(Json)),
        ("application/*;q=0.5, application/json", Some(Json)),
        ("application/json, text/html, */*;q=0.1", Some(Json)),
        ("application/json, text/html", Some(Legacy)),
        ("application/json, text/*;q=0.5", Some(Legacy)),
        ("application/json, application/graphql-response+json;q=0", Some(Legacy)),
        ("application/graphql-response+json;q=0, */*", Some(Legacy)),
        ("application/graphql-response+json;q=0, application/*", Some(Legacy)),
        ("application/graphql-response+json;q=nonsense, */*", Some(Legacy)),
        ("application/json, application/*;q=0, */*", Some(Legacy)),
        ("application/json;q=0.1, */*;q=0", Some(Legacy)),
        ("application/json, */*", Some(New)),
    ]);
}

/// A weight that is none says nothing good of its type.
#[test]
fn a_weight_that_is_none_is_zero() {
    for weight in ["2", "1.001", "-1", "-0.5", "abc", "", "0,5", "NaN", "inf", "0.5x"] {
        // With the comma of `0,5` the weight is 0 and an element `5` follows.
        let json = format!("application/json;q={weight}");
        answered_as(&[(&json, None), (&format!("{json}, application/graphql-response+json;q=0.1"), Some(New))]);
    }
    // A parameter `q` with no `=` is no weight.
    answered_as(&[("application/json;q", Some(Legacy))]);
}

#[test]
fn a_range_stands_for_what_is_in_it() {
    answered_as(&[
        ("*/*", Some(New)),
        ("application/*", Some(New)),
        ("*/*;q=0.1", Some(New)),
        ("*/*;q=0", None),
        ("application/*;q=0", None),
        ("text/*, */*;q=0.1", Some(New)),
        ("text/*", None),
        // No range is written like this.
        ("*/json", None),
        ("*", None),
        ("application/*+json", None),
    ]);
}

/// The most exact range that covers a type gives its weight, whether that is higher or
/// lower than what a wider one gives, and wherever in the header it stands.
#[test]
fn a_more_exact_range_overrules_a_wider_one() {
    for (one, other, expected) in [
        ("application/json", "*/*;q=0.1", Some(Json)),
        ("application/json", "application/*;q=0.1", Some(Json)),
        ("application/json", "*/*", Some(New)),
        ("application/json;q=0.5", "*/*", Some(New)),
        ("application/json;q=0.5", "application/*;q=0.4", Some(Json)),
        ("application/json;q=0", "*/*", Some(New)),
        ("application/json;q=0", "application/*;q=0.1", Some(New)),
        ("application/graphql-response+json;q=0.5", "*/*", Some(Json)),
        ("application/graphql-response+json;q=0.5", "application/*", Some(Json)),
        ("application/graphql-response+json;q=0", "*/*;q=0.1", Some(Legacy)),
        ("application/graphql-response+json;q=0", "application/*", Some(Legacy)),
        ("application/graphql-response+json", "*/*;q=0", Some(New)),
        ("application/json", "*/*;q=0", Some(Legacy)),
        ("application/*;q=0", "*/*", None),
        ("application/*", "*/*;q=0", Some(New)),
        ("application/*;q=0.1", "*/*;q=0", Some(New)),
    ] {
        answered_as(&[(&format!("{one}, {other}"), expected), (&format!("{other}, {one}"), expected)]);
    }
    answered_as(&[
        ("*/*, application/*;q=0, application/json;q=0.1", Some(Legacy)),
        ("application/json;q=0.1, application/*;q=0, */*", Some(Legacy)),
        ("*/*;q=0, application/*;q=0.5, application/graphql-response+json;q=0.4", Some(Json)),
        ("application/json;q=0, application/graphql-response+json;q=0, */*", None),
    ]);
}

#[test]
fn a_header_that_names_neither_is_refused() {
    answered_as(&[
        ("text/html", None),
        ("text/html, application/xml;q=0.9, image/*", None),
        ("application/graphql+json", None),
        ("application/graphql-response", None),
        ("application/jsonp", None),
        ("application/json+x", None),
        ("text/json", None),
        ("xapplication/json", None),
        // Neither does one that names nothing.
        ("", None),
        (" ", None),
        (",", None),
        ("json", None),
        ("/", None),
        ("application/", None),
        ("application", None),
        (";q=1", None),
        ("application json", None),
    ]);
}

#[test]
fn case_spaces_and_other_parameters_say_nothing() {
    answered_as(&[
        ("APPLICATION/JSON", Some(Legacy)),
        ("Application/GraphQL-Response+JSON", Some(New)),
        ("Application/*;Q=0.5, application/JSON", Some(Json)),
        ("application/json;Q=0", None),
        ("  application/json  ", Some(Legacy)),
        ("application/json ; q=0.5 ,\tapplication/graphql-response+json ;\tq=0.4", Some(Json)),
        ("application/json;q=0.5,application/graphql-response+json;q=0.4", Some(Json)),
        ("application/json; charset=utf-8", Some(Legacy)),
        ("application/graphql-response+json; charset=utf-8, application/json; charset=utf-8", Some(New)),
        ("application/graphql-response+json; charset=utf-8; q=0.5, application/json", Some(Json)),
        ("application/graphql-response+json;q=0.5;ext=1, application/json", Some(Json)),
        ("application/json;;q=0", None),
        // Elements that are no media types are passed over, and so is what is empty.
        ("nonsense, application/json", Some(Legacy)),
        (", ,application/json,", Some(Legacy)),
        ("text, /, ;, application/json;q=0.5, text/html", Some(Legacy)),
        ("😀, application/json", Some(Legacy)),
    ]);
}

// ---------------------------------------------------------------------------------------
// Content-Type
// ---------------------------------------------------------------------------------------

#[test]
fn a_body_that_says_it_is_json_is_read() {
    let kit = Kit::new();
    for content_type in [
        "application/json",
        "Application/JSON",
        "APPLICATION/JSON",
        " application/json ",
        "application/json;",
        "application/json; charset=utf-8",
        "application/json;charset=utf-8",
        "application/json ; charset=utf-8",
        "application/json; charset=UTF-8",
        "application/json; Charset=Utf-8",
        "application/json; charset=\"utf-8\"",
        "application/json;CHARSET=\"UTF-8\"",
        "application/json; charset=utf8",
        "application/json; profile=x",
        "application/json; profile=\"x\"; charset=utf-8; other=y",
    ] {
        let answer = kit.ask(HttpRequest { content_type: Some(content_type), ..post(r#"{"query": "{ hello }"}"#) });
        assert_eq!(answer.status, 200, "{content_type:?}");
    }
}

#[test]
fn a_body_that_says_something_else_is_not() {
    let kit = Kit::new();
    for content_type in [
        "application/json; charset=latin1",
        "application/json; charset=iso-8859-1",
        "application/json; charset=utf-16",
        "application/json; charset=\"utf-16\"",
        "application/json; charset=",
        "application/json; profile=x; charset=us-ascii",
        "application/json; charset=utf-8; charset=utf-16",
        "text/plain",
        "text/json",
        "text/plain; charset=utf-8",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=x",
        "application/graphql",
        "application/graphql+json",
        "application/graphql-response+json",
        "application/jsonp",
        "application/json+x",
        "application/*",
        "*/*",
        "application/json, application/json",
        "text/plain; application/json",
        "application",
        "json",
        "nonsense",
        "/",
        "",
    ] {
        let http = HttpRequest { content_type: Some(content_type), ..post(r#"{"query": "mutation { add(by: 1) }"}"#) };
        let expected = "the body of a request is to be JSON, with the content type application/json";
        assert_eq!(kit.refusal(http), (415, expected.to_owned()), "{content_type:?}");
    }
    let none = HttpRequest { content_type: None, ..post(r#"{"query": "mutation { add(by: 1) }"}"#) };
    let expected = "the request does not say what its body is: it is to have the content type application/json";
    assert_eq!(kit.refusal(none), (415, expected.to_owned()));
    assert_eq!(kit.count(), 0);
}

/// The query of a URL is no body, and what a `GET` says of one it does not have is nothing.
#[test]
fn the_content_type_of_a_get_is_not_looked_at() {
    let kit = Kit::new();
    for content_type in [None, Some("application/json"), Some("text/plain"), Some("")] {
        assert_eq!(kit.data(HttpRequest { content_type, ..get("query=%7Bhello%7D") }), r#"{"hello":"hello, world"}"#, "{content_type:?}");
    }
}
