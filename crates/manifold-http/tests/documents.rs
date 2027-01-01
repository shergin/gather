//! Which document a request is answered for: the one that it brings, or the one that it names, by an
//! id or by a hash. And what a request is told that has none to be answered for. All of it is the
//! same for every way to carry a request, so each test asks in all of them.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use http_kit::{EVENTS, HASH_REFUSED, JSON, RESPONSE, Random, Woken, block_on, encoded, get, post, quoted};
use hub_kit::Kit;
use manifold_engine::Request;
use manifold_http::{Answer, Endpoint, EventBody, Frame, HttpRequest, HttpResponse, Socket};
use manifold_plan::{Reply, Service};
use socket_kit::{AWAY, HELLO, HOUR, PONG, complete, data, error, later, line, number, of, said, subscribe_with, too_many, wait_stopped};

// ---- Ways to carry a request ------------------------------------------------------------

/// A way to carry a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Carrier {
    /// An HTTP request with this method, from a client that takes this, which the endpoint is asked
    /// to answer with one response.
    Answered(&'static str, Option<&'static str>),
    /// The same, and it is asked to serve it, with one response or with a stream.
    Served(&'static str, Option<&'static str>),
    /// The message `subscribe` of a WebSocket.
    Socket,
}
use Carrier::{Answered, Served};

/// A client that ranks `application/json` above the media type of the specification.
const JSON_FIRST: &str = "application/json, application/graphql-response+json;q=0.5";

/// What clients take that take one response. The last takes events as well, for a subscription.
const ACCEPTS: [Option<&str>; 5] =
    [None, Some("application/graphql-response+json"), Some(JSON_FIRST), Some("application/json"), Some("application/graphql-response+json, text/event-stream")];

const METHODS: [&str; 2] = ["POST", "GET"];

/// The one error that refuses a request, as the list of errors that JSON has for it.
fn errors(message: &str, code: Option<&str>) -> String {
    let code = code.map_or(String::new(), |code| format!(r#","extensions":{{"code":"{code}"}}"#));
    format!(r#"[{{"message":{}{code}}}]"#, quoted(message))
}

impl Carrier {
    fn all() -> Vec<Carrier> {
        let http = METHODS.into_iter().flat_map(|method| {
            let each = ACCEPTS.into_iter().flat_map(move |accept| [Answered(method, accept), Served(method, accept)]);
            each.chain([Served(method, Some(EVENTS))])
        });
        http.chain([Carrier::Socket]).collect()
    }

    /// Those that carry the parameters as JSON.
    fn of_json() -> Vec<Carrier> {
        Carrier::all().into_iter().filter(|carrier| !carrier.is_get()).collect()
    }

    /// Those that carry them in the query of a URL.
    fn of_urls() -> Vec<Carrier> {
        Carrier::all().into_iter().filter(|carrier| carrier.is_get()).collect()
    }

    fn is_get(self) -> bool {
        matches!(self, Answered("GET", _) | Served("GET", _))
    }

    /// What a client is told whose request the endpoint refuses before the service is asked: one
    /// error, and there is no reply for a log.
    fn refusal(self, status: u16, message: &str, code: Option<&str>) -> Told {
        self.refused(status, &errors(message, code), None)
    }

    /// What a client is told whose request is refused with these errors, which are written from
    /// `reply` if the service was asked.
    fn refused(self, status: u16, errors: &str, reply: Option<String>) -> Told {
        let body = format!(r#"{{"errors":{errors}}}"#);
        let (head, said) = match self {
            Carrier::Socket => (None, vec![error("1", errors)]),
            Served(_, Some(EVENTS)) => (Some((200, EVENTS, None)), vec![format!("event: next\ndata: {body}\n\n"), "event: complete\ndata: \n\n".to_owned()]),
            Answered(_, accept) | Served(_, accept) => {
                let media = if status == 200 || accept == Some(JSON_FIRST) { JSON } else { RESPONSE };
                (Some((status, media, None)), vec![body])
            }
        };
        // A stream has its `complete` behind that, which is written from none.
        let replies = std::iter::once(reply).chain(std::iter::repeat(None));
        Told { head, said: said.into_iter().zip(replies).collect(), goes_on: false }
    }

    /// What a client is told whose parameters are not what a request has: over a WebSocket that is no
    /// message of the protocol, and closes the connection.
    fn not_a_request(self, message: &str) -> Told {
        match self {
            Carrier::Socket => Told { head: None, said: vec![(format!("4400: in the `payload` of a `subscribe`, {message}"), None)], goes_on: false },
            _ => self.refusal(422, message, None),
        }
    }

    /// What a client is told that neither brings a document nor names one: what the endpoint takes,
    /// whatever carries the request.
    fn neither(self, ad_hoc: bool) -> Told {
        let wants = if ad_hoc { "`query`, which is the document it asks for" } else { "`documentId`, which names the document it asks for" };
        match self {
            Carrier::Socket => Told { head: None, said: vec![(format!("4400: the `payload` of a `subscribe` has no {wants}"), None)], goes_on: false },
            _ => self.refusal(422, &format!("the request has no {wants}"), None),
        }
    }
}

const NOT_FOUND: &str = "PERSISTED_QUERY_NOT_FOUND";
const NOT_SUPPORTED: &str = "PERSISTED_QUERY_NOT_SUPPORTED";
const BROUGHT: &str = "this endpoint answers the documents that it knows by an id, and the request brings one of its own";
const ID_NOT_FOUND: &str = "this endpoint knows no document by the `documentId` of the request";
const ID_NOT_SUPPORTED: &str = "this endpoint knows no documents by an id, and the request has a `documentId` and no `query`";

/// What a request has, of what it may have. Everything but `variables` is a text.
#[derive(Clone, Copy, Debug, Default)]
struct Asked<'a> {
    query: Option<&'a str>,
    /// The parameter `documentId`.
    id: Option<&'a str>,
    /// The hash in its `extensions`.
    hash: Option<&'a str>,
    operation: Option<&'a str>,
    /// As JSON.
    variables: Option<&'a str>,
}

/// The `extensions` that name a document by its hash.
fn persisted(hash: &str) -> String {
    format!(r#"{{"persistedQuery":{{"version":1,"sha256Hash":{}}}}}"#, quoted(hash))
}

impl<'a> Asked<'a> {
    fn query(query: &'a str) -> Self {
        Asked { query: Some(query), ..Asked::default() }
    }

    fn id(id: &'a str) -> Self {
        Asked { id: Some(id), ..Asked::default() }
    }

    fn hash(hash: &'a str) -> Self {
        Asked { hash: Some(hash), ..Asked::default() }
    }

    /// As the JSON of a body, or of a payload.
    fn body(&self) -> String {
        let texts = [("query", self.query), ("documentId", self.id), ("operationName", self.operation)];
        let texts = texts.into_iter().filter_map(|(name, text)| Some((name, quoted(text?))));
        let others = [("extensions", self.hash.map(persisted)), ("variables", self.variables.map(str::to_owned))];
        let others = others.into_iter().filter_map(|(name, json)| Some((name, json?)));
        let members: Vec<String> = texts.chain(others).map(|(name, json)| format!(r#""{name}":{json}"#)).collect();
        format!("{{{}}}", members.join(","))
    }

    /// As the query of a URL.
    fn url(&self) -> String {
        let extensions = self.hash.map(persisted);
        let all = [("query", self.query), ("documentId", self.id), ("operationName", self.operation), ("extensions", extensions.as_deref()), ("variables", self.variables)];
        let pairs: Vec<String> = all.into_iter().filter_map(|(name, text)| Some(format!("{name}={}", encoded(text?)))).collect();
        pairs.join("&")
    }
}

/// Everything that a client is told for one request, and what there is for the server's log.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Told {
    /// The status, the content type and the methods for `Allow`, where HTTP carries the answer.
    head: Option<(u16, &'static str, Option<&'static str>)>,
    /// A body, the pieces of a stream or the messages of a connection, each with the reply that it
    /// was written from.
    said: Vec<(String, Option<String>)>,
    /// Whether it is a stream of events of a subscription.
    goes_on: bool,
}

impl Told {
    fn whole(response: HttpResponse, reply: Option<Reply>) -> Told {
        let body = String::from_utf8(response.body).expect("a body is UTF-8");
        Told { head: Some((response.status, response.content_type, response.allow)), said: vec![(body, logged(reply))], goes_on: false }
    }

    /// What it says, without the replies.
    fn texts(&self) -> Vec<&str> {
        self.said.iter().map(|(text, _)| &**text).collect()
    }
}

/// What a log may have of a reply: how far the request got, and all that it came to.
fn logged(reply: Option<Reply>) -> Option<String> {
    reply.map(|reply| match &reply {
        Reply::Answered(response) => format!("answered {reply:?} for {}, cut short by {:?}", response.spent, response.cut),
        Reply::Refused(refusal) => format!("refused {refusal:?}"),
    })
}

/// As much of what is said is listened to, if there is no end to it: more than anything here says.
const MOST: usize = 100;

/// Asks with these parameters, as the JSON of a body and as the query of a URL. Over a WebSocket
/// that is the first operation of a connection, and its id is `1`.
#[track_caller]
fn tell(kit: &Kit, carrier: Carrier, body: &str, url: &str) -> Told {
    let http = |method, accept| HttpRequest { accept, ..if method == "GET" { get(url) } else { post(body) } };
    match carrier {
        Answered(method, accept) => {
            let (response, reply) = block_on(kit.endpoint.answer(http(method, accept), Request::default()));
            Told::whole(response, reply)
        }
        Served(method, accept) => match block_on(kit.endpoint.serve(http(method, accept), Request::default())) {
            Answer::Whole(response, reply) => Told::whole(response, reply),
            Answer::Events(mut events) => {
                let goes_on = events.is_stream();
                let pieces = std::iter::from_fn(|| block_on(events.next())).take(MOST);
                let said = pieces.map(|(piece, reply)| (String::from_utf8(piece).expect("an event is UTF-8"), logged(reply))).collect();
                Told { head: Some((200, EventBody::CONTENT_TYPE, None)), said, goes_on }
            }
        },
        Carrier::Socket => {
            let mut socket = kit.connect();
            socket.receive(&subscribe_with("1", body));
            let (woken, mut told) = (Arc::new(Woken::default()), Told { head: None, said: Vec::new(), goes_on: false });
            while let Poll::Ready((frame, reply)) = woken.poll(pin!(socket.next())) {
                let closes = matches!(frame, Frame::Close(_));
                told.said.push((line(frame), logged(reply)));
                if closes || told.said.len() == MOST {
                    break;
                }
            }
            assert_eq!(socket.operations(), 0, "{body} is not over: {told:?}");
            told
        }
    }
}

#[track_caller]
fn ask(kit: &Kit, carrier: Carrier, asked: &Asked<'_>) -> Told {
    tell(kit, carrier, &asked.body(), &asked.url())
}

// ---- Endpoints that know documents ------------------------------------------------------

/// What the function that finds documents was asked for, in order.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    /// Everything that is there, which then is not any more.
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// A kit whose endpoint knows these documents, each by its id, and with something more said of it.
/// The log has the ids that it was asked for.
fn kit_knowing<const N: usize>(documents: [(&str, &str); N], more: impl FnOnce(Endpoint) -> Endpoint) -> (Kit, Log) {
    let documents: BTreeMap<String, Arc<str>> = documents.into_iter().map(|(id, document)| (id.to_owned(), document.into())).collect();
    let log = Log::default();
    let asked = log.clone();
    let find = move |id: &str| {
        asked.0.lock().unwrap().push(id.to_owned());
        documents.get(id).cloned()
    };
    (Kit::with(|endpoint| more(endpoint).documents(find)), log)
}

/// Two documents that are told from each other, and from one that a request brings. The hash is as
/// one is written, and is that of nothing here: nobody but whoever gives the documents looks at it.
const BY_ID: &str = r#"{ hello(name: "id") }"#;
const BY_HASH: &str = r#"{ hello(name: "hash") }"#;
const OF_ITS_OWN: &str = r#"{ hello(name: "query") }"#;
const HASH: &str = "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38";
const ID_OF_HASH: &str = "sha256:ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38";
const KNOWN: [(&str, &str); 2] = [("version-1", BY_ID), (ID_OF_HASH, BY_HASH)];

// ---- Which document ---------------------------------------------------------------------

/// What the other tests compare with, to the letter.
#[test]
fn a_document_that_is_named_is_answered() {
    let (kit, _) = kit_knowing(KNOWN, |endpoint| endpoint);
    for (asked, name) in [(Asked::id("version-1"), "id"), (Asked::id(ID_OF_HASH), "hash"), (Asked::hash(HASH), "hash")] {
        let hello = format!(r#"{{"hello":"hello, {name}"}}"#);
        let body = format!(r#"{{"data":{hello}}}"#);
        for carrier in Carrier::all() {
            let told = ask(&kit, carrier, &asked);
            let (head, said) = match carrier {
                Carrier::Socket => (None, vec![data("1", &hello), complete("1")]),
                Served(_, Some(EVENTS)) => (Some((200, EVENTS, None)), vec![format!("event: next\ndata: {body}\n\n"), "event: complete\ndata: \n\n".to_owned()]),
                Answered(_, accept) | Served(_, accept) => {
                    let media = if matches!(accept, Some(JSON_FIRST | "application/json")) { JSON } else { RESPONSE };
                    (Some((200, media, None)), vec![body.clone()])
                }
            };
            assert_eq!((told.head, told.texts()), (head, said.iter().map(|text| &**text).collect()), "{carrier:?} {asked:?}");
            assert!(told.said[0].1.as_ref().is_some_and(|reply| reply.starts_with("answered ")), "{carrier:?} {told:?}");
        }
    }
}

/// Everything that a request may have, asked of every kind of endpoint: with documents or without,
/// and taking documents from requests or not.
#[test]
fn what_a_request_has_and_what_becomes_of_it() {
    let plain = Kit::new();
    for (has_documents, ad_hoc) in [(true, true), (true, false), (false, true), (false, false)] {
        // What is refused is refused in the endpoint's words, and nothing that runs here fails.
        let more = |endpoint: Endpoint| endpoint.ad_hoc(ad_hoc).error_extensions(|_| panic!("no field failed"));
        let (kit, log) = if has_documents { kit_knowing(KNOWN, more) } else { (Kit::with(more), Log::default()) };
        // An empty text is no document, and is in the way of no name beside it.
        for query in [None, Some(""), Some(OF_ITS_OWN)] {
            for id in [None, Some("version-1"), Some("version-2"), Some(ID_OF_HASH)] {
                for hash in [None, Some(HASH), Some("version-1")] {
                    let asked = Asked { query, id, hash, ..Asked::default() };
                    for carrier in Carrier::all() {
                        let runs = |document: &str| ask(&plain, carrier, &Asked::query(document));
                        // What the client is told, and what the function is asked for.
                        let (expected, finds) = match (query.filter(|query| !query.is_empty()), id, hash) {
                            (Some(query), ..) if ad_hoc => (runs(query), None),
                            (Some(_), ..) => (carrier.refusal(422, BROUGHT, None), None),
                            (None, None, None) => (carrier.neither(ad_hoc), None),
                            (None, Some(_), _) if !has_documents => (carrier.refusal(422, ID_NOT_SUPPORTED, Some(NOT_SUPPORTED)), None),
                            (None, None, Some(_)) if !has_documents => (carrier.refusal(200, "PersistedQueryNotSupported", Some(NOT_SUPPORTED)), None),
                            // The id counts, whatever the hash is, and whether it is found or not.
                            (None, Some("version-1"), _) => (runs(BY_ID), Some("version-1")),
                            (None, Some(ID_OF_HASH), _) => (runs(BY_HASH), Some(ID_OF_HASH)),
                            (None, Some(id), _) => (carrier.refusal(422, ID_NOT_FOUND, Some(NOT_FOUND)), Some(id)),
                            (None, None, Some(HASH)) => (runs(BY_HASH), Some(ID_OF_HASH)),
                            (None, None, Some(_)) => (carrier.refusal(200, "PersistedQueryNotFound", Some(NOT_FOUND)), Some("sha256:version-1")),
                        };
                        let of = format!("{carrier:?} {asked:?}, documents: {has_documents}, ad hoc: {ad_hoc}");
                        assert_eq!(ask(&kit, carrier, &asked), expected, "{of}");
                        assert_eq!(log.take(), Vec::from_iter(finds), "{of}");
                    }
                }
            }
        }
    }
}

/// A document that is brought with its hash is run, and its hash names nothing after that.
#[test]
fn a_document_that_is_brought_is_not_kept_by_its_hash() {
    let (knowing, _) = kit_knowing([], |endpoint| endpoint);
    for (kit, code, message) in [(knowing, NOT_FOUND, "PersistedQueryNotFound"), (Kit::new(), NOT_SUPPORTED, "PersistedQueryNotSupported")] {
        for carrier in Carrier::all() {
            let refused = carrier.refusal(200, message, Some(code));
            assert_eq!(ask(&kit, carrier, &Asked::hash(HASH)), refused, "{carrier:?}");
            let both = Asked { query: Some(OF_ITS_OWN), ..Asked::hash(HASH) };
            assert_eq!(ask(&kit, carrier, &both), ask(&kit, carrier, &Asked::query(OF_ITS_OWN)), "{carrier:?}");
            assert_eq!(ask(&kit, carrier, &Asked::hash(HASH)), refused, "{carrier:?}");
        }
    }
}

/// The function is asked for each request, so what it says counts from then on: also where the plan
/// of what it had for the id is still kept.
#[test]
fn what_an_id_stands_for_may_change() {
    for carrier in Carrier::all() {
        let turn = Arc::new(AtomicUsize::new(0));
        let of = turn.clone();
        let kit = Kit::with(|endpoint| endpoint.documents(move |_| [Some(BY_ID), Some(BY_HASH), None, Some(BY_ID)][of.load(SeqCst)].map(Arc::from)));
        for (asked, status, message) in [(Asked::id("a"), 422, ID_NOT_FOUND), (Asked::hash("a"), 200, "PersistedQueryNotFound")] {
            for (at, document) in [Some(BY_ID), Some(BY_HASH), None, Some(BY_ID)].into_iter().enumerate() {
                turn.store(at, SeqCst);
                let expected = match document {
                    Some(document) => ask(&kit, carrier, &Asked::query(document)),
                    None => carrier.refusal(status, message, Some(NOT_FOUND)),
                };
                assert_eq!(ask(&kit, carrier, &asked), expected, "{carrier:?} {asked:?}, turn {at}");
            }
        }
    }
}

/// It is one setting among others, given in any order, and what is given last counts.
#[test]
fn the_settings_that_are_given_last_count() {
    let know = |document: &'static str| move |id: &str| (id == "a").then(|| document.into());
    for kit in [
        Kit::with(|endpoint| endpoint.documents(|_| panic!("this one was replaced")).ad_hoc(true).documents(know(BY_ID)).ad_hoc(false)),
        Kit::with(|endpoint| endpoint.ad_hoc(false).documents(know(BY_ID))),
    ] {
        for carrier in Carrier::all() {
            assert_eq!(ask(&kit, carrier, &Asked::query(BY_ID)), carrier.refusal(422, BROUGHT, None), "{carrier:?}");
            assert_eq!(ask(&kit, carrier, &Asked::id("a")), ask(&Kit::new(), carrier, &Asked::query(BY_ID)), "{carrier:?}");
        }
    }
    let kit = Kit::with(|endpoint| endpoint.ad_hoc(false).ad_hoc(true));
    for carrier in Carrier::all() {
        assert_eq!(ask(&kit, carrier, &Asked::query(BY_ID)), ask(&Kit::new(), carrier, &Asked::query(BY_ID)), "{carrier:?}");
    }
}

// ---- As if the request had brought it ---------------------------------------------------

/// Operations of each kind, and what goes wrong with one at each step, as a document, an operation
/// name and variables.
const OPERATIONS: [(&str, Option<&str>, Option<&str>); 31] = [
    ("{ hello }", None, None),
    ("{ hello }", None, Some("null")),
    ("#é😀\r\nquery A {\n\thello(name: \"\\u00e9😀\")\n}\n", Some("A"), Some("{}")),
    (SEVERAL, Some("A"), None),
    (SEVERAL, Some("B"), Some(r#"{"name":"\u00e9 \"b\""}"#)),
    (SEVERAL, Some("C"), Some(r#"{"to":3}"#)),
    (SEVERAL, Some("D"), Some(r#"{"by":2}"#)),
    ("mutation { add(by: 2, turns: 3) again: add(by: 3) }", None, None),
    ("subscription { count(to: 2) }", None, None),
    ("subscription { count(to: 0) }", None, None),
    (r#"subscription { raws(of: ["1", "{\n\"a\": [\r\n]}"]) }"#, None, None),
    (r#"{ raw(json: "[1,\n2]") }"#, None, None),
    // A field that fails, and one that takes the whole answer with it.
    (r#"{ hello fail(with: "no") }"#, None, None),
    (r#"{ hello must(with: "no") }"#, None, None),
    // Its text.
    ("", None, None),
    (" ", None, None),
    ("# { hello }", None, None),
    ("{ hello", None, None),
    ("{ hello }}", Some("A"), None),
    ("mutation { add(by: 1)", None, None),
    // What the schema has.
    ("{ nothing }", None, None),
    ("{\n  nothing\n  hello(nam: 1)\n}", None, None),
    ("subscription { nothing }", None, None),
    ("mutation { nothing }", None, None),
    // Which operation.
    (SEVERAL, None, None),
    (SEVERAL, Some("E"), None),
    ("{ hello }", Some("A"), None),
    // Its variables.
    (SEVERAL, Some("B"), None),
    (SEVERAL, Some("C"), Some(r#"{"to":"no"}"#)),
    (SEVERAL, Some("D"), Some("{}")),
    // Its opening.
    (r#"subscription { refuse(with: "not \"today\"") }"#, None, None),
];
const SEVERAL: &str = "query A { hello } query B($name: String!) { hello(name: $name) } subscription C($to: Int!) { count(to: $to) } mutation D($by: Int!) { add(by: $by) }";

/// To the byte, in every media type, with the same replies and the same that comes of it. Whether
/// an endpoint takes documents from requests makes no difference to one that is named.
#[test]
fn a_document_that_is_named_and_the_same_one_brought() {
    let mut heads = BTreeMap::new();
    for carrier in Carrier::all() {
        for ad_hoc in [true, false] {
            // The id of a document is its place.
            let find = |id: &str| Some(OPERATIONS[id.trim_start_matches("sha256:").parse::<usize>().ok()?].0.into());
            let (brought, named) = (Kit::new(), [(); 2].map(|()| Kit::with(|endpoint| endpoint.documents(find).ad_hoc(ad_hoc))));
            // Twice, since a plan is made the first time and found the second.
            for _ in 0..2 {
                for (at, (document, operation, variables)) in OPERATIONS.into_iter().enumerate() {
                    let (place, with) = (at.to_string(), Asked { operation, variables, ..Asked::default() });
                    // No request brings an empty document, and a name may lead to one. Then the
                    // service says what is wrong with it.
                    let expected = if document.is_empty() {
                        let refusal = brought.endpoint.service().prepare(document, operation).unwrap_err();
                        let errors = String::from_utf8(refusal.errors_json()).unwrap();
                        carrier.refused(400, &errors, logged(Some(Reply::Refused(refusal))))
                    } else {
                        ask(&brought, carrier, &Asked { query: Some(document), ..with })
                    };
                    for (kit, asked) in named.iter().zip([Asked { id: Some(&place), ..with }, Asked { hash: Some(&place), ..with }]) {
                        assert_eq!(ask(kit, carrier, &asked), expected, "{carrier:?} {asked:?}, which is {document}");
                        assert_eq!(kit.sum(), brought.sum(), "{carrier:?} {document}");
                    }
                    *heads.entry(expected.head.map(|(status, ..)| status)).or_insert(0) += 1;
                }
            }
            assert_eq!(brought.sum() > 0, !carrier.is_get(), "{carrier:?}");
        }
    }
    // The documents get to each end that there is for one.
    assert_eq!(heads.into_keys().collect::<Vec<_>>(), [None, Some(200), Some(294), Some(400), Some(405), Some(422)]);
}

/// A mutation is asked for with `POST`, however the request says which.
#[test]
fn a_mutation_that_is_named_with_get() {
    let (kit, log) = kit_knowing([("add", "mutation { add(by: 1) }"), ("sha256:add", "mutation { add(by: 1) }")], |endpoint| endpoint.ad_hoc(false));
    for asked in [Asked::id("add"), Asked::hash("add")] {
        for carrier in Carrier::of_urls() {
            let told = ask(&kit, carrier, &asked);
            let media = if matches!(carrier, Answered(_, Some(JSON_FIRST)) | Served(_, Some(JSON_FIRST))) { JSON } else { RESPONSE };
            assert_eq!(told.head, Some((405, media, Some("POST"))), "{carrier:?} {asked:?}");
            assert_eq!(told.said, [(r#"{"errors":[{"message":"a mutation is to be asked for with POST"}]}"#.to_owned(), None)], "{carrier:?} {asked:?}");
            assert_eq!(log.take().len(), 1);
        }
        assert_eq!(kit.sum(), 0);
    }
    for (times, carrier) in (1..).zip(Carrier::of_json()) {
        ask(&kit, carrier, &Asked::id("add"));
        assert_eq!(kit.sum(), times, "{carrier:?}");
    }
}

/// How many hold the plan of `{ hello }` beside the cache and whoever asks here.
fn holding(service: &Service) -> usize {
    Arc::strong_count(&service.prepare("{ hello }", None).unwrap()) - 2
}

/// A request holds on to its plan until it is answered. So it shows that there is one plan for all
/// of them, and that it is the one which the service keeps: whichever of them came first.
#[test]
fn a_document_has_one_plan_named_or_brought() {
    let (id, hash, query) = (Asked::id("a"), Asked::hash("a"), Asked::query("{ hello }"));
    for first in [id, hash, query] {
        let (kit, _) = kit_knowing([("a", "{ hello }"), ("sha256:a", "{ hello }")], |endpoint| endpoint);
        let service = kit.endpoint.service();
        let (mut answers, mut streams, mut sockets) = (Vec::new(), Vec::new(), Vec::new());
        for asked in [first, id, hash, query] {
            let (body, url) = (asked.body(), asked.url());
            for http in [post(&body), get(&url)] {
                answers.push(Box::pin(kit.endpoint.answer(http, Request::default())));
                streams.push(Box::pin(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..http }, Request::default())));
            }
            let mut socket = kit.connect();
            socket.receive(&subscribe_with("1", &body));
            sockets.push(socket);
            assert_eq!(holding(service), answers.len() + streams.len() + sockets.len(), "{first:?}, then {asked:?}");
        }
        drop((answers, streams, sockets));
        assert_eq!(holding(service), 0);
    }
}

/// A service that has room for one plan keeps the one that it was asked for last, which shows what
/// it was asked for: nothing, for a request that is refused here.
#[test]
fn nothing_is_prepared_for_a_request_that_is_refused() {
    let kept = |refuses: bool, asked: &Asked<'_>, carrier: Carrier| {
        let kit = Kit::made(|service| service.cache(1, 64 << 20), |endpoint| endpoint.documents(|id| (id == "a").then(|| OF_ITS_OWN.into())).ad_hoc(!refuses));
        let plan = Arc::downgrade(&kit.endpoint.service().prepare("{ hello }", None).unwrap());
        ask(&kit, carrier, asked);
        plan.strong_count() > 0
    };
    for carrier in Carrier::all() {
        for more in [Asked::default(), Asked::id("a"), Asked::hash("b")] {
            let asked = Asked { query: Some(OF_ITS_OWN), ..more };
            assert!(kept(true, &asked, carrier), "{carrier:?} {asked:?}");
            assert!(!kept(false, &asked, carrier), "{carrier:?} {asked:?}");
        }
        for asked in [Asked::id("b"), Asked::hash("b"), Asked::default(), Asked::query(""), Asked { id: Some("b"), ..Asked::query("") }] {
            assert!(kept(true, &asked, carrier) && kept(false, &asked, carrier), "{carrier:?} {asked:?}");
        }
        for asked in [Asked::id("a"), Asked { id: Some("a"), ..Asked::query("") }] {
            assert!(!kept(true, &asked, carrier), "{carrier:?} {asked:?}");
        }
    }
    // Nor is it read: what is wrong with the document is not what is said.
    let kit = Kit::with(|endpoint| endpoint.ad_hoc(false));
    for (document, operation, variables) in OPERATIONS {
        for carrier in Carrier::all() {
            let asked = Asked { query: Some(document), operation, variables, ..Asked::default() };
            let refused = if document.is_empty() { carrier.neither(false) } else { carrier.refusal(422, BROUGHT, None) };
            assert_eq!(ask(&kit, carrier, &asked), refused, "{carrier:?} {asked:?}");
        }
    }
    assert_eq!(kit.sum(), 0);
}

// ---- Ids --------------------------------------------------------------------------------

/// The function has the id as the client wrote it, whatever it is, and a hash with `sha256:` before
/// it. One that is not found is refused in the same words, which do not repeat it.
#[test]
fn ids_of_every_kind() {
    let long = "0123456789abcdef".repeat(4_000);
    let (kit, log) = kit_knowing([], |endpoint| endpoint);
    for id in [
        "version-1",
        "1",
        "",
        " ",
        " a b ",
        "sha256:",
        ID_OF_HASH,
        "sha256:ECF4EDB46DB40B5132295C0291D62FB65D6759A9EEDFA4D5D612DD5EC54A6B38",
        "SHA256:ecf4",
        "sha256:sha256:ecf4",
        "md5:ecf4",
        "null",
        "{}",
        "{ hello }",
        "a\"b\\c/d'",
        "a+b&c=d%41?#;",
        "%00",
        "\0",
        "a\0b",
        "\x01\x08\t\n\x0c\r\x1b\x7f\u{85}",
        "é中😀\u{feff}\u{200b}\u{fffd}\u{10ffff}",
        "../../etc/passwd",
        &long,
    ] {
        for carrier in Carrier::all() {
            let brief: String = id.chars().take(80).collect();
            let of = format!("{carrier:?} {brief:?}");
            let told = ask(&kit, carrier, &Asked::id(id));
            // Only the query of a URL has no other way to say nothing than an empty text.
            if id.is_empty() && carrier.is_get() {
                assert_eq!((told, log.take()), (carrier.neither(true), vec![]), "{of}");
            } else {
                assert!(told == carrier.refusal(422, ID_NOT_FOUND, Some(NOT_FOUND)), "{of}");
                assert!(log.take() == [id], "{of}");
            }
            let told = ask(&kit, carrier, &Asked::hash(id));
            assert!(told == carrier.refusal(200, "PersistedQueryNotFound", Some(NOT_FOUND)), "{of}");
            assert!(log.take() == [format!("sha256:{id}")], "{of}");
        }
    }
}

/// An id is what was written, and not how: as JSON, or in the query of a URL.
#[test]
fn ids_are_decoded() {
    let (kit, log) = kit_knowing([], |endpoint| endpoint);
    for (written, id) in [(r"\u0061\/b", "a/b"), (r#"\"\\\b\f\n\r\t"#, "\"\\\x08\x0c\n\r\t"), (r"\u0000a", "\0a"), (r"\ud83d\ude00\u00E9", "😀é"), ("😀é %41+", "😀é %41+")] {
        let hash = format!("sha256:{id}");
        for (body, id) in [
            (format!(r#"{{"documentId":"{written}"}}"#), id),
            (format!(r#"{{ "d\u006fcumentId" : "{written}" }}"#), id),
            (format!(r#"{{"extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{written}"}}}}}}"#), &hash),
            (format!("{{\"extensions\" : {{ \"a\":[{{}}], \"persisted\\u0051uery\"\n:\t{{ \"sh\\u0061256Hash\" : \"{written}\" , \"version\" : 1 }} , \"b\":1 }} }}"), &hash),
        ] {
            for carrier in Carrier::of_json() {
                tell(&kit, carrier, &body, "");
                assert_eq!(log.take(), [id], "{carrier:?} {body}");
            }
        }
    }
    for (written, id) in [
        ("%61%2Fb", "a/b"),
        ("a+b%20c%2bd", "a b c+d"),
        ("%00", "\0"),
        ("%2500", "%00"),
        ("a%", "a%"),
        ("%zz=", "%zz="),
        ("%F0%9F%98%80%c3%a9é", "😀éé"),
        ("%ff", "\u{fffd}"),
        ("sha256:A", "sha256:A"),
        ("sha256%3aA", "sha256:A"),
    ] {
        for url in [format!("documentId={written}"), format!("&other=1&document%49d={written}&&documentid=2")] {
            for carrier in Carrier::of_urls() {
                tell(&kit, carrier, "", &url);
                assert_eq!(log.take(), [id], "{carrier:?} {url}");
            }
        }
    }
}

/// It is refused as the other parameters are, whatever there is beside it.
#[test]
fn a_document_id_that_is_no_text_or_is_given_twice() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let hash = format!(r#","extensions":{}"#, persisted(HASH));
    for more in ["", r#","query":"{ hello }""#, r#","query":null"#, &hash] {
        for carrier in Carrier::of_json() {
            for value in ["1", "0.5", "true", "false", "[]", "{}", r#"["version-1"]"#, r#"{"documentId":"version-1"}"#] {
                let body = format!(r#"{{"documentId":{value}{more}}}"#);
                assert_eq!(tell(&kit, carrier, &body, ""), carrier.not_a_request("`documentId` is not a string"), "{carrier:?} {body}");
            }
            for [first, second] in [[r#""version-1""#; 2], [r#""version-1""#, "null"], ["null", r#""version-1""#], ["null"; 2]] {
                let body = format!(r#"{{"documentId":{first}{more},"documentId":{second}}}"#);
                assert_eq!(tell(&kit, carrier, &body, ""), carrier.not_a_request("`documentId` is given twice"), "{carrier:?} {body}");
            }
        }
    }
    for more in ["", "&query=%7Bhello%7D", &format!("&extensions={}", encoded(&persisted(HASH)))] {
        for [first, second] in [["version-1"; 2], ["version-1", ""], ["", "version-1"], [""; 2]] {
            let url = format!("documentId={first}{more}&document%49d={second}");
            for carrier in Carrier::of_urls() {
                assert_eq!(tell(&kit, carrier, "", &url), carrier.not_a_request("`documentId` is given twice"), "{carrier:?} {url}");
            }
        }
    }
    assert_eq!(log.take(), [""; 0]);
}

/// Null for any parameter of a body is the same as leaving it out.
#[test]
fn a_parameter_that_is_null() {
    let (kit, _) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (id, hash, query) = (r#""version-1""#, persisted(HASH), quoted(OF_ITS_OWN));
    for carrier in Carrier::of_json() {
        for (body, same) in [
            (format!(r#"{{"query":null,"documentId":{id}}}"#), Some(Asked::id("version-1"))),
            (format!(r#"{{"documentId":{id},"query":null,"operationName":null,"variables":null,"extensions":null}}"#), Some(Asked::id("version-1"))),
            (format!(r#"{{"query":null,"documentId":null,"extensions":{hash}}}"#), Some(Asked::hash(HASH))),
            (format!(r#"{{"extensions":{hash},"documentId":null}}"#), Some(Asked::hash(HASH))),
            (format!(r#"{{"documentId":null,"extensions":null,"query":{query}}}"#), Some(Asked::query(OF_ITS_OWN))),
            (r#"{"query":null}"#.to_owned(), None),
            (r#"{"documentId":null}"#.to_owned(), None),
            (r#"{"query":null,"documentId":null,"extensions":null}"#.to_owned(), None),
        ] {
            let expected = same.map_or(carrier.neither(true), |same| ask(&kit, carrier, &same));
            assert_eq!(tell(&kit, carrier, &body, ""), expected, "{carrier:?} {body}");
        }
        // And it brings no document to an endpoint that takes none.
        let (strict, _) = kit_knowing(KNOWN, |endpoint| endpoint.ad_hoc(false));
        assert_eq!(tell(&strict, carrier, r#"{"query":null,"documentId":"version-1"}"#, ""), ask(&kit, carrier, &Asked::id("version-1")), "{carrier:?}");
        assert_eq!(tell(&strict, carrier, r#"{"query":null}"#, ""), carrier.neither(false), "{carrier:?}");
    }
}

// ---- Extensions -------------------------------------------------------------------------

/// The query of a URL that has these `extensions`, and a body that has them, with what `more` says
/// for each.
fn extended(extensions: &str, more: Asked<'_>) -> (String, String) {
    let (body, url) = (more.body(), more.url());
    let comma = if body == "{}" { "" } else { "," };
    (format!(r#"{}{comma}"extensions":{extensions}}}"#, &body[..body.len() - 1]), format!("{url}&extensions={}", encoded(extensions)))
}

/// Extensions are for whoever gives them a meaning. Those that do not have a hash where it belongs
/// say nothing of the document, and nothing is wrong with them.
#[test]
fn extensions_that_name_no_document() {
    let (with, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (strict, _) = kit_knowing(KNOWN, |endpoint| endpoint.ad_hoc(false));
    let (without, plain) = (Kit::new(), Kit::new());
    let hash = quoted(HASH);
    let mut all = vec![
        "{}".to_owned(),
        "null".to_owned(),
        format!(r#"{{"sha256Hash":{hash}}}"#),
        format!(r#"{{"version":1,"sha256Hash":{hash}}}"#),
        format!(r#"{{"other":{}}}"#, persisted(HASH)),
        format!(r#"{{"persistedquery":{{"version":1,"sha256Hash":{hash}}},"PersistedQuery":{{"version":1,"sha256Hash":{hash}}}}}"#),
        r#"{"documentId":"version-1","query":"{ hello }"}"#.to_owned(),
    ];
    let shapes = ["null", "1", "true", "[]", "{}", r#"{"version":1}"#, r#"{"version":1,"sha256hash":"a"}"#, r#"{"version":1,"hash":"a"}"#, r#"{"version":1,"persistedQuery":{}}"#];
    all.extend(shapes.iter().map(|shape| format!(r#"{{"persistedQuery":{shape}}}"#)));
    all.extend([format!(r#"{{"persistedQuery":{hash}}}"#), format!(r#"{{"persistedQuery":[{}]}}"#, persisted(HASH))]);
    for value in ["null", "1", "0.5", "false", "[]", "{}", &format!("[{hash}]"), &persisted(HASH)] {
        all.push(format!(r#"{{"persistedQuery":{{"version":1,"sha256Hash":{value}}}}}"#));
    }
    for extensions in all {
        for carrier in Carrier::all() {
            let of = format!("{carrier:?} {extensions}");
            let asking = |kit: &Kit, more: Asked<'_>| {
                let (body, url) = extended(&extensions, more);
                tell(kit, carrier, &body, &url)
            };
            assert_eq!([&with, &without, &strict].map(|kit| asking(kit, Asked::default())), [true, true, false].map(|ad_hoc| carrier.neither(ad_hoc)), "{of}");
            let brought = Asked::query(OF_ITS_OWN);
            assert_eq!([&with, &without].map(|kit| asking(kit, brought)), [ask(&plain, carrier, &brought), ask(&plain, carrier, &brought)], "{of}");
            assert_eq!(log.take(), [""; 0], "{of}");
            let named = ask(&plain, carrier, &Asked::query(BY_ID));
            assert_eq!([&with, &strict].map(|kit| asking(kit, Asked::id("version-1"))), [named.clone(), named], "{of}");
            assert_eq!(log.take(), ["version-1"], "{of}");
        }
    }
}

/// `extensions` with a hash, and with something that nests in it: beside the hash and beside what it
/// is in. All of it nests `depth` levels deep.
fn nested(depth: usize) -> [String; 2] {
    let value = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    let hash = quoted(HASH);
    [
        format!(r#"{{"a":{},"persistedQuery":{{"version":1,"sha256Hash":{hash}}}}}"#, value(depth - 1)),
        format!(r#"{{"persistedQuery":{{"a":{},"version":1,"sha256Hash":{hash}}}}}"#, value(depth - 2)),
    ]
}

/// How many levels deep extensions may nest. A value of a request nests 256 levels at most, and over
/// a WebSocket the payload is one, which has the extensions in it.
fn deepest(carrier: Carrier) -> usize {
    if carrier == Carrier::Socket { 255 } else { 256 }
}

/// What nests deeper than a value may is refused, and nothing is looked for.
#[test]
fn extensions_that_nest_deep() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    for carrier in Carrier::all() {
        let named = ask(&kit, carrier, &Asked::hash(HASH));
        log.take();
        for depth in [2, 3, 50, 127, 128] {
            for extensions in nested(depth) {
                let (body, url) = extended(&extensions, Asked::default());
                assert_eq!(tell(&kit, carrier, &body, &url), named, "{carrier:?} {depth}");
                assert_eq!(log.take(), [ID_OF_HASH], "{carrier:?} {depth}");
            }
        }
        // None of this is the end of a reader.
        for depth in [deepest(carrier) + 1, 257, 258, 1_000, 10_000] {
            for extensions in nested(depth) {
                let (body, url) = extended(&extensions, Asked::default());
                let told = tell(&kit, carrier, &body, &url);
                let refused = match carrier {
                    Carrier::Socket => told.texts() == ["4400: the message nests deeper than 256 levels"],
                    Answered("GET", _) | Served("GET", _) => told == carrier.not_a_request("`extensions` is not the JSON of an object"),
                    Served(_, Some(EVENTS)) => told.said.len() == 2 && told.said[0].0.contains("nests deeper than 256 levels"),
                    Answered(..) | Served(..) => told.head.is_some_and(|(status, ..)| status == 400) && told.said[0].0.contains("nests deeper than 256 levels"),
                };
                assert!(refused, "{carrier:?} {depth}: {told:?}");
                assert_eq!(log.take(), [""; 0], "{carrier:?} {depth}");
            }
        }
    }
}

/// A hash counts as long as the extensions are read that it is in, which is deeper than a value of
/// the schema's language nests.
#[test]
fn a_hash_in_extensions_that_nest_deeper_than_a_value() {
    let (kit, _) = kit_knowing(KNOWN, |endpoint| endpoint);
    for carrier in Carrier::all() {
        let named = ask(&kit, carrier, &Asked::hash(HASH));
        for depth in [129, 130, 200, 254, deepest(carrier)] {
            for extensions in nested(depth) {
                let (body, url) = extended(&extensions, Asked::default());
                assert_eq!(tell(&kit, carrier, &body, &url), named, "{carrier:?} {depth}");
            }
        }
    }
}

/// The members are found by their names, wherever they are and however they are written, and of two
/// with one name the last counts, as it does in the languages that clients are written in.
#[test]
fn a_hash_is_found_by_its_name() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (hash, whole) = (quoted(HASH), persisted(HASH));
    let member = &whole[1..whole.len() - 1];
    let escaped = format!("\"\\u{:04x}{}\"", u32::from(HASH.chars().next().unwrap()), &HASH[1..]);
    let other = r#"{"sha256Hash":"another","persistedQuery":{"sha256Hash":"another"}}"#;
    let found = [
        format!(r#"{{"persistedQuery":{{"sha256Hash":{hash}}}}}"#),
        format!(" {{\n\"persistedQuery\"\t: {{ \"version\" : 1 ,\r\n\"sha256Hash\" :  {hash}  }} }} "),
        format!(r#"{{"persisted\u0051uery":{{"version":1,"\u0073ha256Hash":{escaped}}}}}"#),
        // What has the same name further in is another thing, before it and behind it.
        format!(r#"{{"a":{other},"persistedQuery":{{"a":{other},"sha256Hash":{hash},"b":{other}}},"b":{other}}}"#),
        // The last of several, whatever the others are.
        format!(r#"{{"persistedQuery":null,"persistedQuery":1,"persistedQuery":{other},{member}}}"#),
        format!(r#"{{"persistedQuery":{{"sha256Hash":"another","sha256Hash":[],"sha256Hash":{hash}}}}}"#),
    ];
    let lost = [
        format!(r#"{{{member},"persistedQuery":null}}"#),
        format!(r#"{{"persistedQuery":{{"sha256Hash":{hash},"sha256Hash":null}}}}"#),
        format!(r#"{{"persistedQuery ":{{"sha256Hash":{hash}}},"persistedQuery":{{"sha256Hash ":{hash},"sha256hash":{hash}}}}}"#),
    ];
    for carrier in Carrier::all() {
        let named = ask(&kit, carrier, &Asked::hash(HASH));
        log.take();
        for extensions in &found {
            let (body, url) = extended(extensions, Asked::default());
            assert_eq!(tell(&kit, carrier, &body, &url), named, "{carrier:?} {extensions}");
            assert_eq!(log.take(), [ID_OF_HASH], "{carrier:?} {extensions}");
        }
        for extensions in &lost {
            let (body, url) = extended(extensions, Asked::default());
            assert_eq!(tell(&kit, carrier, &body, &url), carrier.neither(true), "{carrier:?} {extensions}");
            assert_eq!(log.take(), [""; 0], "{carrier:?} {extensions}");
        }
    }
}

/// A parameter with an empty value in a URL is one that is left out, the document among them: it is
/// in the way of no name beside it, and brings nothing to an endpoint that takes no documents.
#[test]
fn a_parameter_that_is_empty_in_a_url() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (strict, strict_log) = kit_knowing(KNOWN, |endpoint| endpoint.ad_hoc(false));
    for carrier in Carrier::of_urls() {
        for named in [Asked::id("version-1"), Asked::hash(HASH)] {
            let (expected, url) = (ask(&kit, carrier, &named), named.url());
            let found = log.take();
            assert_eq!(found.len(), 1);
            for url in [format!("query=&{url}"), format!("{url}&query="), format!("query&operationName=&{url}&variables"), format!("qu%65ry=&{url}")] {
                for (kit, log) in [(&kit, &log), (&strict, &strict_log)] {
                    assert_eq!(tell(kit, carrier, "", &url), expected, "{carrier:?} {url}");
                    assert_eq!(log.take(), found, "{carrier:?} {url}");
                }
            }
        }
        for url in ["query=", "query", "query=&documentId=", "query=&documentId=&extensions=&variables="] {
            assert_eq!([&kit, &strict].map(|kit| tell(kit, carrier, "", url)), [true, false].map(|ad_hoc| carrier.neither(ad_hoc)), "{carrier:?} {url}");
        }
    }
}

/// As JSON, `query` is the one that is left out so: a client may have to send a text there. It is in
/// the way of no name beside it either, wherever it stands and however it is written.
#[test]
fn a_query_that_is_empty_in_a_body() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (strict, strict_log) = kit_knowing(KNOWN, |endpoint| endpoint.ad_hoc(false));
    for carrier in Carrier::of_json() {
        for named in [Asked::id("version-1"), Asked::hash(HASH)] {
            let (expected, body) = (ask(&kit, carrier, &named), named.body());
            let (found, name) = (log.take(), &body[1..body.len() - 1]);
            assert_eq!(found.len(), 1);
            for body in [format!(r#"{{"query":"",{name}}}"#), format!(r#"{{{name},"query":""}}"#), format!(r#"{{ "operationName" : null, "qu\u0065ry" : "" , {name} }}"#)] {
                for (kit, log) in [(&kit, &log), (&strict, &strict_log)] {
                    assert_eq!(tell(kit, carrier, &body, ""), expected, "{carrier:?} {body}");
                    assert_eq!(log.take(), found, "{carrier:?} {body}");
                }
            }
        }
        for body in [r#"{"query":""}"#, r#"{"query":"","documentId":null,"extensions":{},"variables":{}}"#, r#"{"query":"","operationName":"A"}"#] {
            assert_eq!([&kit, &strict].map(|kit| tell(kit, carrier, body, "")), [true, false].map(|ad_hoc| carrier.neither(ad_hoc)), "{carrier:?} {body}");
        }
        assert_eq!((log.take(), strict_log.take()), (vec![], vec![]), "{carrier:?}");
        // An empty id is an id, and one that is not known.
        for (kit, log) in [(&kit, &log), (&strict, &strict_log)] {
            assert_eq!(tell(kit, carrier, r#"{"query":"","documentId":""}"#, ""), carrier.refusal(422, ID_NOT_FOUND, Some(NOT_FOUND)), "{carrier:?}");
            assert_eq!(log.take(), [""], "{carrier:?}");
        }
    }
}

/// A text with nothing to run in it is not an empty one. It is a document that the request brings
/// and that cannot be read, whatever is named beside it, and no other is looked for.
#[test]
fn a_query_of_blanks_or_of_a_comment_is_a_document() {
    let (kit, log) = kit_knowing(KNOWN, |endpoint| endpoint);
    let (strict, strict_log) = kit_knowing(KNOWN, |endpoint| endpoint.ad_hoc(false));
    for document in [" ", "\n", "\t\r\n  ", ",", "\u{feff}", "#", "# version-1", "# a\n# b\n"] {
        for named in [Asked::default(), Asked::id("version-1"), Asked::hash(HASH), Asked::id("version-2")] {
            let asked = Asked { query: Some(document), ..named };
            for carrier in Carrier::all() {
                let refusal = kit.endpoint.service().prepare(document, None).unwrap_err();
                let errors = String::from_utf8(refusal.errors_json()).unwrap();
                assert!(errors.starts_with(r#"[{"message":"expected a definition, found the end of the document","#), "{document:?}: {errors}");
                assert_eq!(ask(&kit, carrier, &asked), carrier.refused(400, &errors, logged(Some(Reply::Refused(refusal)))), "{carrier:?} {asked:?}");
                assert_eq!(ask(&strict, carrier, &asked), carrier.refusal(422, BROUGHT, None), "{carrier:?} {asked:?}");
                assert_eq!((log.take(), strict_log.take()), (vec![], vec![]), "{carrier:?} {asked:?}");
            }
        }
    }
}

// ---- Connections ------------------------------------------------------------------------

/// Operations to start on a connection, by the ids that endpoints know them by.
const STARTED: [(&str, &str); 3] = [("hello", "{ hello }"), ("listen", r#"subscription { listen(to: "a") { number } }"#), ("wait", r#"{ wait(on: "b") }"#)];

/// An endpoint, a payload that it refuses for its document, and the errors that it says so with.
struct Refusing {
    kit: Kit,
    payload: String,
    errors: String,
    /// Whether the endpoint knows the operations of [`STARTED`]. One that does not is brought them.
    knows: bool,
}

impl Refusing {
    /// One for each way to be refused.
    fn all() -> Vec<Refusing> {
        let knowing = |ad_hoc: bool| (kit_knowing(STARTED, |endpoint| endpoint.ad_hoc(ad_hoc)).0, true);
        let without = || (Kit::new(), false);
        [
            (knowing(true), Asked::id("version-2"), errors(ID_NOT_FOUND, Some(NOT_FOUND))),
            (knowing(true), Asked::hash(HASH), errors("PersistedQueryNotFound", Some(NOT_FOUND))),
            (without(), Asked::id("hello"), errors(ID_NOT_SUPPORTED, Some(NOT_SUPPORTED))),
            (without(), Asked::hash(HASH), errors("PersistedQueryNotSupported", Some(NOT_SUPPORTED))),
            (knowing(false), Asked::query("{ hello }"), errors(BROUGHT, None)),
            (knowing(false), Asked { id: Some("hello"), ..Asked::query("{ hello }") }, errors(BROUGHT, None)),
        ]
        .map(|((kit, knows), asked, errors)| Refusing { kit, payload: asked.body(), errors, knows })
        .into()
    }

    /// The message that starts one of [`STARTED`].
    fn start(&self, id: &str, name: &str) -> String {
        let (name, document) = STARTED.into_iter().find(|(known, _)| *known == name).unwrap();
        subscribe_with(id, &if self.knows { Asked::id(name) } else { Asked::query(document) }.body())
    }
}

/// The operations that run go on, those that come are run, and the id is free.
#[test]
fn a_refusal_ends_nothing_of_a_connection() {
    for refusing in Refusing::all() {
        let Refusing { kit, payload, errors, .. } = &refusing;
        let mut socket = kit.connect().time(HOUR);
        socket.receive(&refusing.start("1", "listen"));
        assert_eq!((said(&mut socket), socket.operations(), socket.deadline()), (vec![], 1, None), "{payload}");

        // It is no operation: none is added, and no time runs for it.
        socket.receive(&subscribe_with("2", payload));
        assert_eq!((socket.operations(), socket.deadline(), socket.is_closed()), (1, None, false), "{payload}");
        let (frame, reply) = block_on(socket.next());
        assert_eq!((line(frame), logged(reply)), (error("2", errors), None), "{payload}");
        assert_eq!(said(&mut socket), [""; 0], "{payload}");

        // The id may be used for one that is refused as well, and for one that is run.
        socket.receive(&subscribe_with("2", payload));
        assert_eq!(said(&mut socket), [error("2", errors)], "{payload}");
        kit.hub.send("a", 7);
        socket.receive(&refusing.start("2", "wait"));
        assert_eq!((said(&mut socket), socket.operations()), (vec![number("1", 7)], 2), "{payload}");

        // One that is refused among others. Which of them is told of first is not for this test.
        socket.receive(&subscribe_with("3", payload));
        socket.receive(Socket::PING);
        socket.receive(&refusing.start("4", "hello"));
        let all = said(&mut socket);
        assert_eq!((all.len(), all.iter().filter(|text| *text == PONG).count()), (4, 1), "{payload}: {all:?}");
        assert_eq!((of("3", &all), of("4", &all)), (vec![error("3", errors)], vec![data("4", HELLO), complete("4")]), "{payload}");

        // A client may end what it was told is over.
        socket.receive(&complete("3"));
        kit.hub.send("b", 8);
        kit.hub.send("a", 9);
        kit.hub.end("a");
        let all = said(&mut socket);
        assert_eq!((of("1", &all), of("2", &all)), (vec![number("1", 9), complete("1")], vec![data("2", r#"{"wait":8}"#), complete("2")]), "{payload}");
        assert_eq!((all.len(), socket.operations(), socket.is_closed()), (4, 0, false), "{payload}: {all:?}");
    }
}

/// However many were refused, as many operations may run as before.
#[test]
fn a_refusal_takes_no_place_on_a_connection() {
    for refusing in Refusing::all() {
        let Refusing { kit, payload, errors, .. } = &refusing;
        let mut socket = kit.connect().limit(1);
        for turn in 0..20 {
            let id = turn.to_string();
            socket.receive(&subscribe_with(&id, payload));
            assert_eq!((said(&mut socket), socket.operations()), (vec![error(&id, errors)], 0), "{payload}");
        }
        socket.receive(&refusing.start("1", "hello"));
        assert_eq!(said(&mut socket), [data("1", HELLO), complete("1")], "{payload}");
    }
}

/// An id that an operation runs under is in use, whatever the one is that wants it.
#[test]
fn a_refusal_under_an_id_that_is_in_use() {
    for refusing in Refusing::all() {
        let mut socket = refusing.kit.connect();
        socket.receive(&refusing.start("1", "listen"));
        socket.receive(&subscribe_with("1", &refusing.payload));
        assert_eq!(said(&mut socket), ["4409: Subscriber for 1 already exists"], "{}", refusing.payload);
    }
}

/// An operation that is named is held to what any other of the connection is: to how many there may
/// be at once, to its time, and to the connection winding down.
#[test]
fn a_connection_bounds_an_operation_that_is_named() {
    let find = |id: &str| STARTED.into_iter().find(|(name, _)| *name == id.trim_start_matches("sha256:")).map(|(_, document)| document.into());
    for naming in [Asked::id, Asked::hash] {
        let kit = Kit::with(|endpoint| endpoint.documents(find).ad_hoc(false));
        let start = |id: &str, name: &'static str| subscribe_with(id, &naming(name).body());
        let mut socket = kit.connect().time(HOUR).limit(2);
        socket.receive(&start("1", "listen"));
        socket.receive(&start("2", "wait"));
        socket.receive(&start("3", "hello"));
        assert_eq!((said(&mut socket), socket.operations()), (vec![too_many("3", 2)], 2));
        assert!(socket.deadline().is_some());
        socket.expire(later());
        assert_eq!(said(&mut socket), wait_stopped("2"));
        // A query that runs keeps the connection open for what is asked for afterwards.
        socket.receive(&start("2", "wait"));
        assert_eq!(said(&mut socket), [""; 0]);
        socket.wind_down();
        assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
        socket.receive(&start("4", "listen"));
        assert_eq!((said(&mut socket), socket.operations()), (Vec::new(), 1));
        socket.receive(&start("5", "hello"));
        assert_eq!(said(&mut socket), [data("5", HELLO), complete("5")]);
        kit.hub.send("b", 8);
        assert_eq!(said(&mut socket), [data("2", r#"{"wait":8}"#), complete("2"), AWAY.to_owned()]);
    }
}

// ---- At random --------------------------------------------------------------------------

/// Requests that name their documents and were damaged on the way: each is answered as any request
/// has to be, and alike with one response and with events, which is for the kit to check.
#[test]
fn damaged_names_are_answered() {
    let find = |id: &str| match id {
        "a" | "sha256:a" => Some("query A($v: Any) { echo(value: $v) hello }".into()),
        "b" | "sha256:b" => Some("mutation A { add(by: 1) }".into()),
        "c" | "sha256:c" => Some("{ nothing }".into()),
        _ => None,
    };
    let (mut random, mut statuses, mut refused) = (Random(21), BTreeMap::new(), 0);
    for make in [|endpoint: Endpoint| endpoint, |endpoint: Endpoint| endpoint.ad_hoc(false)] {
        let kit = http_kit::Kit::with(|endpoint| make(endpoint.documents(find)));
        for _ in 0..1_500 {
            let name = random.pick(&["a", "b", "c", "d"]);
            let mut asked = Asked { operation: Some("A"), variables: Some(r#"{"v":[1,{"a":"b"}]}"#), ..Asked::default() };
            match random.below(5) {
                0 | 1 => asked.id = Some(name),
                2 | 3 => asked.hash = Some(name),
                _ => (asked.id, asked.hash, asked.query) = (Some(name), Some("a"), Some("{ hello }")),
            }
            let accept = Some(random.pick(&["*/*", JSON_FIRST, "application/json"]));
            let (body, url) = (random.damaged(asked.body().as_bytes()), random.damaged_text(&asked.url()));
            for http in [post(&body), get(&url)] {
                let answer = kit.ask(HttpRequest { accept, ..http });
                refused += usize::from(HASH_REFUSED.contains(&&*answer.body));
                *statuses.entry(answer.status).or_insert(0) += 1;
            }
        }
    }
    assert!([200, 400, 405, 422].iter().all(|status| statuses.get(status).is_some_and(|times| *times > 20)) && refused > 20, "{statuses:?} {refused}");
}
