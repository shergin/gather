//! Requests made at random, and good ones that were damaged on the way: each is answered,
//! with a status that this crate has and a body that is what the status says. And what has
//! to hold for an endpoint to be shared by the threads of a server.

mod http_kit;

use std::collections::BTreeMap;
use std::future::Future;

use http_kit::{Kit, asking, block_on, encoded, post, quoted};
use manifold_engine::Request;
use manifold_http::{Endpoint, HttpRequest, HttpResponse};

/// A generator of numbers that are the same in every run (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len())]
    }

    /// Up to `most` bytes: any at all, or those that mean something to a reader of requests.
    fn bytes(&mut self, most: usize) -> Vec<u8> {
        const TELLING: &[u8] = b"{}[]\",:\\u0dDn%+&=;/*q.-1e \n\xc3\xa9\xff\0";
        let any = self.below(2) == 0;
        (0..self.below(most + 1)).map(|_| if any { self.next() as u8 } else { TELLING[self.below(TELLING.len())] }).collect()
    }

    fn text(&mut self, most: usize) -> String {
        String::from_utf8_lossy(&self.bytes(most)).into_owned()
    }

    /// `bytes` with up to three of them dropped, doubled, swapped with another or changed.
    fn damaged(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut bytes = bytes.to_vec();
        for _ in 0..=self.below(3) {
            if bytes.is_empty() {
                break;
            }
            let (at, other) = (self.below(bytes.len()), self.below(bytes.len()));
            match self.below(5) {
                0 => drop(bytes.remove(at)),
                1 => bytes.insert(at, bytes[at]),
                2 => bytes.swap(at, other),
                3 => bytes[at] = self.next() as u8,
                _ => bytes.truncate(at),
            }
        }
        bytes
    }

    fn damaged_text(&mut self, text: &str) -> String {
        String::from_utf8_lossy(&self.damaged(text.as_bytes())).into_owned()
    }
}

/// How many requests were answered with each status.
type Statuses = BTreeMap<u16, usize>;

/// Answers the request. The kit checks that it is answered as any request has to be.
#[track_caller]
fn count(kit: &Kit, statuses: &mut Statuses, http: HttpRequest<'_>) {
    *statuses.entry(kit.ask(http).status).or_default() += 1;
}

/// Whether each of `expected` was there at least a few times: that the requests got as far
/// as they were made to.
#[track_caller]
fn reached(statuses: &Statuses, expected: &[u16]) {
    assert!(expected.iter().all(|status| statuses.get(status).is_some_and(|times| *times >= 5)), "{statuses:?}, and not all of {expected:?}");
}

const DOCUMENTS: [&str; 6] = [
    "{ hello }",
    "query A($v: Any) { echo(value: $v) } query B { fail(with: \"é😀\") }",
    "query A($v: Any = {a: [1, \"b\"]}) { hello(name: \"\\u0041\") e: echo(value: $v) ... on Query { user(id: 1) { id name } } }",
    "mutation A { add(by: 1, turns: 2) must(with: \"no\") }",
    "query A { fails(times: 3) }",
    "query { count }",
];
const VARIABLES: [&str; 4] = ["null", "{}", r#"{"v": {"a": [1, 2.5e3, "\u0041}\"", null, true]}}"#, r#"{"v": "\ud83d\ude00", "w": 1}"#];
const ACCEPTS: [&str; 5] =
    ["application/graphql-response+json, application/json;q=0.9", "application/json", "*/*;q=0.5, application/json;q=0.1", "application/*", "application/json, */*;q=0.5"];

fn good_body(random: &mut Random) -> String {
    let (document, variables) = (random.pick(&DOCUMENTS), random.pick(&VARIABLES));
    let name = random.pick(&["null", r#""A""#]);
    format!(r#"{{"query": {}, "operationName": {name}, "variables": {variables}, "extensions": {{"a": [{{}}]}}}}"#, quoted(document))
}

fn good_query(random: &mut Random) -> String {
    let (document, variables) = (random.pick(&DOCUMENTS), random.pick(&VARIABLES));
    let name = random.pick(&["", "A"]);
    format!("query={}&operationName={name}&variables={}&extensions=", encoded(document), encoded(variables))
}

#[test]
fn random_requests_are_answered() {
    let (kit, mut random, mut statuses) = (Kit::new(), Random(1), Statuses::new());
    let hello = asking("{ hello }");
    for _ in 0..1_000 {
        let (bytes, text) = (random.bytes(40), random.text(40));
        count(&kit, &mut statuses, post(&bytes));
        count(&kit, &mut statuses, HttpRequest { method: "GET", query: &text, ..post(&bytes) });
        count(&kit, &mut statuses, HttpRequest { method: "GET", query: &format!("query={text}"), ..post("") });
        count(&kit, &mut statuses, HttpRequest { method: &text, ..post(&hello) });
        count(&kit, &mut statuses, HttpRequest { content_type: Some(&text), ..post(&hello) });
        count(&kit, &mut statuses, HttpRequest { accept: Some(&text), ..post(&hello) });
        // As the value of a member, where most of it is a string.
        count(&kit, &mut statuses, post(&[&br#"{"query": "{ hello }", "other": ""#[..], &bytes, b"\"}"].concat()));
    }
    reached(&statuses, &[200, 400, 405, 406, 415, 422]);
}

#[test]
fn damaged_bodies_are_answered() {
    let (kit, mut random, mut statuses) = (Kit::new(), Random(2), Statuses::new());
    for _ in 0..3_000 {
        let body = good_body(&mut random);
        let body = random.damaged(body.as_bytes());
        count(&kit, &mut statuses, HttpRequest { accept: Some(random.pick(&ACCEPTS)), ..post(&body) });
    }
    reached(&statuses, &[200, 294, 400, 422]);
}

/// The document damaged and then put in a body that is not.
#[test]
fn damaged_documents_and_variables_are_answered() {
    let (kit, mut random, mut statuses) = (Kit::new(), Random(3), Statuses::new());
    for _ in 0..2_000 {
        let document = random.pick(&DOCUMENTS);
        let document = random.damaged_text(document);
        count(&kit, &mut statuses, post(&asking(&document)));
        let variables = random.pick(&VARIABLES);
        let variables = random.damaged_text(variables);
        count(&kit, &mut statuses, post(&format!(r#"{{"query": {}, "variables": {variables}, "operationName": "A"}}"#, quoted(DOCUMENTS[1]))));
    }
    reached(&statuses, &[200, 294, 400, 422]);
}

#[test]
fn damaged_queries_are_answered() {
    let (kit, mut random, mut statuses) = (Kit::new(), Random(4), Statuses::new());
    for _ in 0..3_000 {
        let query = good_query(&mut random);
        let query = random.damaged_text(&query);
        count(&kit, &mut statuses, HttpRequest { method: "GET", query: &query, content_type: None, accept: Some(random.pick(&ACCEPTS)), body: b"" });
    }
    reached(&statuses, &[200, 294, 400, 405, 422]);
    assert_eq!(kit.count(), 0, "a mutation ran for a `GET`");
}

/// Every part of the request damaged at once, or not.
#[test]
fn damaged_headers_are_answered() {
    let (kit, mut random, mut statuses) = (Kit::new(), Random(5), Statuses::new());
    for _ in 0..3_000 {
        let mut maybe = |text: &str| if random.below(3) == 0 { random.damaged_text(text) } else { text.to_owned() };
        let (method, content_type) = (maybe("POST"), maybe("application/json; charset=\"utf-8\""));
        let accept = maybe("application/graphql-response+json;q=0.5, application/json; charset=utf-8; q=0.4, */*;q=0");
        let body = good_body(&mut random);
        count(&kit, &mut statuses, HttpRequest { method: &method, query: "", content_type: Some(&content_type), accept: Some(&accept), body: body.as_bytes() });
    }
    reached(&statuses, &[200, 294, 405, 415, 422]);
}

// ---------------------------------------------------------------------------------------
// Threads and lifetimes
// ---------------------------------------------------------------------------------------

fn shared<T: Send + Sync + 'static>(value: T) -> T {
    value
}

fn sent<T: Send>(value: T) -> T {
    value
}

/// Starts an answer whose request is made here, all of it, and is gone when this returns.
fn started<'a>(endpoint: &'a Endpoint, document: &str) -> impl Future<Output = HttpResponse> + Send + use<'a> {
    let (body, method, query) = (asking(document), String::from("POST"), String::from("other=1"));
    let (content_type, accept) = (String::from("application/json"), String::from("application/json"));
    let http = HttpRequest { method: &method, query: &query, content_type: Some(&content_type), accept: Some(&accept), body: body.as_bytes() };
    let answer = endpoint.answer(http, Request::default());
    drop((body, method, query, content_type, accept));
    answer
}

#[test]
fn an_answer_holds_on_to_nothing_of_the_request() {
    let kit = Kit::new();
    let answer = started(&kit.endpoint, "mutation { add(by: 1, turns: 3) }");
    assert_eq!(kit.count(), 0, "nothing runs before the answer is waited for");
    let response = block_on(sent(answer));
    assert_eq!((response.status, &*response.body), (200, &br#"{"data":{"add":1}}"#[..]));
    // One that is refused is no different.
    assert_eq!(block_on(sent(started(&kit.endpoint, "{"))).status, 400);
}

#[test]
fn an_endpoint_is_shared_by_threads() {
    let kit = Kit::new();
    let endpoint = std::sync::Arc::new(shared(kit.endpoint));
    let threads: Vec<_> = (0..4)
        .map(|thread| {
            let endpoint = endpoint.clone();
            std::thread::spawn(move || {
                for turn in 0..50 {
                    let name = format!("{thread}.{turn}");
                    let body = asking(&format!("{{ hello(name: \"{name}\") }}"));
                    let response = block_on(endpoint.answer(post(&body), Request::default()));
                    assert_eq!(String::from_utf8(response.body).unwrap(), format!(r#"{{"data":{{"hello":"hello, {name}"}}}}"#));
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|thread| thread.join().unwrap());
}
