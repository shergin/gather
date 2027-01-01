//! What the endpoint answers reaches the client as it is.

mod serve_kit;

use http::Request;
use manifold::Request as EngineRequest;
use manifold_http::HttpRequest;
use manifold_server::Handler;
use serve_kit::{Kit, RESPONSE, TEXT, Whole, asking, endpoint, post, soon};

#[tokio::test]
async fn a_query_is_answered() {
    let answer = Kit::new().ask(post("{ hello }")).await;
    answer.is(200, r#"{"data":{"hello":"hello, world"}}"#);
    assert_eq!(answer.header("content-type"), Some(RESPONSE));
    assert_eq!(answer.headers.len(), 1);
}

#[tokio::test]
async fn a_mutation_is_there_for_the_next_request() {
    let kit = Kit::new();
    kit.ask(post("mutation { add(by: 2) }")).await.is(200, r#"{"data":{"add":2}}"#);
    kit.ask(post("mutation { add(by: 3) }")).await.is(200, r#"{"data":{"add":5}}"#);
}

#[tokio::test]
async fn a_handler_lets_everyone_in_unless_it_is_told_otherwise() {
    let handler = Handler::builder(endpoint().0).build();
    Whole::of(soon(handler.handle(post("{ hello }"))).await).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
}

#[tokio::test]
async fn what_the_endpoint_answers_is_passed_on_unchanged() {
    let json = Some("application/json");
    let requests = [
        ("POST", "", json, None, asking("{ hello }")),
        ("POST", "", json, Some("application/json"), asking("{ hello }")),
        ("POST", "", json, Some("image/png"), asking("{ hello }")),
        ("POST", "", json, None, asking("{ nothing }")),
        ("POST", "", json, None, asking("{ hello")),
        ("POST", "", json, None, "{".to_owned()),
        ("POST", "", json, None, "{}".to_owned()),
        ("POST", "", json, None, String::new()),
        ("POST", "", Some("text/plain"), None, asking("{ hello }")),
        ("POST", "", None, None, asking("{ hello }")),
        ("POST", "", json, None, asking("{ fail(with: \"no\") }")),
        ("POST", "query=%7B+hello+%7D", json, None, "{}".to_owned()),
        ("GET", "query=%7B+hello(name:%22Ada%22)+%7D", None, None, String::new()),
        ("GET", "query=%7B%20hello%20%7D", None, Some("application/json"), String::new()),
        ("GET", "query=mutation+%7B+add(by:1)+%7D", None, None, String::new()),
        ("GET", "", None, None, String::new()),
        ("PUT", "", json, None, asking("{ hello }")),
        ("DELETE", "", None, None, String::new()),
    ];
    let handler = Handler::builder(endpoint().0).build();
    let mut statuses = Vec::new();
    for (method, query, content_type, accept, body) in requests {
        let context = manifold::Context::new();
        let http = HttpRequest { method, query, content_type, accept, body: body.as_bytes() };
        let (wanted, _) = handler.endpoint().answer(http, EngineRequest::new(&context)).await;

        let mut request = Request::builder().method(method).uri(format!("/graphql{}{query}", if query.is_empty() { "" } else { "?" }));
        for (name, value) in [("content-type", content_type), ("accept", accept)] {
            if let Some(value) = value {
                request = request.header(name, value);
            }
        }
        let answer = Whole::of(soon(handler.handle(request.body(body.clone()).unwrap())).await).await;
        answer.is(wanted.status, std::str::from_utf8(&wanted.body).unwrap());
        assert_eq!((answer.header("content-type"), answer.header("allow")), (Some(wanted.content_type), wanted.allow), "{method} {query} {body}");
        statuses.push(answer.status);
    }
    assert_eq!(statuses, [200, 200, 406, 422, 400, 400, 422, 400, 415, 415, 294, 422, 200, 200, 405, 422, 405, 405]);
}

#[tokio::test]
async fn a_method_that_is_not_answered_is_told_which_are() {
    let answer = Kit::new().ask(Request::put("/graphql").body(String::new()).unwrap()).await;
    assert_eq!((answer.status, answer.header("allow")), (405, Some("GET, POST")));
}

#[tokio::test]
async fn several_lines_of_accept_are_one_value() {
    let accepting = |lines: &[&'static [u8]]| {
        let mut request = post("{ hello }");
        for line in lines {
            request.headers_mut().append("accept", http::HeaderValue::from_bytes(line).unwrap());
        }
        request
    };
    let kit = Kit::new();
    let content_type = async |lines: &[&'static [u8]]| {
        let answer = kit.ask(accepting(lines)).await;
        (answer.status, answer.header("content-type").unwrap().to_owned())
    };
    let json = "application/json; charset=utf-8".to_owned();
    assert_eq!(content_type(&[b"image/png", b"application/json"]).await, (200, json.clone()));
    assert_eq!(content_type(&[b"image/png", b"text/html", b"application/json"]).await, (200, json.clone()));
    assert_eq!(content_type(&[b"application/graphql-response+json;q=0.5", b"application/json"]).await, (200, json.clone()));
    assert_eq!(content_type(&[b"image/png", b"text/html"]).await, (406, TEXT.to_owned()));
    // A line that is not text is passed over.
    assert_eq!(content_type(&[b"image/\xff", b"application/json"]).await, (200, json));
}
