//! What the tests of this crate share: a small schema with kernels, an endpoint over it, and
//! a way to make one HTTP request that checks what every response has to be.

#![allow(dead_code)]

use std::any::Any;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use manifold_engine::{EffectKernel, FieldCx, Flow, Frame, Kernel, PureKernel, Request, Row, RowType, Yield};
use manifold_http::{Endpoint, HttpRequest, HttpResponse};
use manifold_plan::{ArgumentSet, KernelMap, KernelMapBuilder, Service};
use manifold_schema::Schema;

/// The media type of the specification, as a response says it.
pub const RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
/// The media type for a client that ranks it higher, or knows no other.
pub const JSON: &str = "application/json; charset=utf-8";
/// The media type of a response with status 406.
pub const TEXT: &str = "text/plain; charset=utf-8";
/// The media type of a stream of events, as a request and a response say it.
pub const EVENTS: &str = "text/event-stream";

/// The bodies of the one refusal that has status 200: of a request that names its document by a hash
/// for which the endpoint has none, or that it does not look for.
pub const HASH_REFUSED: [&str; 2] = [
    r#"{"errors":[{"message":"PersistedQueryNotFound","extensions":{"code":"PERSISTED_QUERY_NOT_FOUND"}}]}"#,
    r#"{"errors":[{"message":"PersistedQueryNotSupported","extensions":{"code":"PERSISTED_QUERY_NOT_SUPPORTED"}}]}"#,
];

/// Runs a future that never waits for anything outside.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = TaskContext::from_waker(Waker::noop());
    let mut future = pin!(future);
    for _ in 0..100_000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
    panic!("the future waits for something that never comes");
}

/// Remembers that it was woken.
#[derive(Default)]
pub struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Woken {
    pub fn is_woken(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Polls `future` once.
    pub fn poll_once<F: Future>(self: &Arc<Self>, future: Pin<&mut F>) -> Poll<F::Output> {
        self.0.store(false, Ordering::SeqCst);
        future.poll(&mut TaskContext::from_waker(&Waker::from(self.clone())))
    }

    /// Polls `future`, and then for as long as it wakes itself.
    pub fn poll<F: Future>(self: &Arc<Self>, mut future: Pin<&mut F>) -> Poll<F::Output> {
        loop {
            match self.poll_once(future.as_mut()) {
                Poll::Pending if self.is_woken() => {}
                polled => return polled,
            }
        }
    }
}

/// A generator of numbers that are the same in every run (SplitMix64).
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    pub fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len())]
    }

    /// Up to `most` bytes: any at all, or those that mean something to a reader of requests.
    pub fn bytes(&mut self, most: usize) -> Vec<u8> {
        const TELLING: &[u8] = b"{}[]\",:\\u0dDn%+&=;/*q.-1e \n\xc3\xa9\xff\0";
        let any = self.below(2) == 0;
        (0..self.below(most + 1)).map(|_| if any { self.next() as u8 } else { TELLING[self.below(TELLING.len())] }).collect()
    }

    pub fn text(&mut self, most: usize) -> String {
        String::from_utf8_lossy(&self.bytes(most)).into_owned()
    }

    /// `bytes` with up to three of them dropped, doubled, swapped with another or changed.
    pub fn damaged(&mut self, bytes: &[u8]) -> Vec<u8> {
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

    pub fn damaged_text(&mut self, text: &str) -> String {
        String::from_utf8_lossy(&self.damaged(text.as_bytes())).into_owned()
    }
}

// ---------------------------------------------------------------------------------------
// The schema and its kernels
// ---------------------------------------------------------------------------------------

pub const SCHEMA: &str = r#"
    scalar Any
    "An even integer, which the schema checks."
    scalar Even
    type Query {
        "What the mutations have made of the counter."
        count: Int!
        hello(name: String = "world"): String
        "The value it is given, as GraphQL writes it."
        echo(value: Any): String
        half(of: Even!): Int
        user(id: ID!): User
        fail(with: String!): String
        must(with: String!): String!
        fails(times: Int!): [String]
    }
    type Mutation {
        "Reads the counter, waits for so many turns, and writes the sum."
        add(by: Int!, turns: Int! = 0): Int!
        count: Int!
        fail(with: String!): String
        must(with: String!): String!
    }
    type Subscription { ticks(to: Int): Int }
    type User { id: ID! name: String }
"#;

/// The object that queries and mutations start at.
#[derive(Clone, Default)]
struct Root {
    count: Arc<AtomicI64>,
    /// How many times any kernel was called.
    calls: Arc<AtomicUsize>,
}

struct User {
    id: &'static str,
    name: &'static str,
}

static USERS: [User; 2] = [User { id: "1", name: "ada" }, User { id: "QVBJcy5ndXJ1", name: "guru" }];

/// A pure kernel that is a closure over rows of type `R`.
struct Resolver<R, F> {
    calls: Arc<AtomicUsize>,
    give: F,
    rows: PhantomData<fn(&R)>,
}

impl<R: Any + Send + Sync, F> PureKernel for Resolver<R, F>
where
    F: for<'a> Fn(&'a R, &'a ArgumentSet, Yield<'_, 'a>) -> Flow + Send + Sync,
{
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.calls.fetch_add(1, Ordering::Relaxed);
        (self.give)(row.get::<R>(), cx.args::<ArgumentSet>(), out)
    }
}

/// Is ready after it was polled this many times, and wakes itself until then.
pub struct Turns(pub usize);

impl Future for Turns {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Resolves `Mutation.add`. What it adds to is read before it waits, so two of them that
/// overlap lose one of the sums.
struct Add(Root);

impl EffectKernel for Add {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Root>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        self.0.calls.fetch_add(1, Ordering::Relaxed);
        let (by, turns) = (number(cx.args(), "by"), number(cx.args(), "turns"));
        let read = self.0.count.load(Ordering::Relaxed);
        frame.each(
            move |_| Turns(turns.clamp(0, 100) as usize),
            move |frame, row, ()| {
                let sum = read.wrapping_add(by);
                self.0.count.store(sum, Ordering::Relaxed);
                let _ = frame.at(row).leaf(|sink| sink.int(sum));
            },
        );
    }
}

fn text<'a>(arguments: &'a ArgumentSet, name: &str) -> &'a str {
    arguments.get(name).and_then(|value| value.as_str()).unwrap_or("nobody")
}

fn number(arguments: &ArgumentSet, name: &str) -> i64 {
    arguments.get(name).and_then(|value| value.as_i32()).unwrap_or(0).into()
}

fn pure<R: Any + Send + Sync, F>(map: &mut KernelMapBuilder, calls: &Arc<AtomicUsize>, path: &str, give: F)
where
    F: for<'a> Fn(&'a R, &'a ArgumentSet, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
{
    let (ty, field) = path.split_once('.').expect("a field is written `Type.field`");
    let field = map.schema().type_named(ty).unwrap().field(field).unwrap().id();
    map.pure(field, Resolver { calls: calls.clone(), give, rows: PhantomData });
}

fn kernels(root: &Root) -> KernelMap {
    let mut schema = Schema::builder();
    let even = schema.document(&SCHEMA.parse().unwrap_or_else(|error| panic!("{error}"))).named("Even");
    let _ = schema.ty(even).check(|value| match value.as_i32() {
        Some(number) if number % 2 == 0 => Ok(()),
        _ => Err("it is not an even integer".to_owned()),
    });
    let mut map = KernelMap::builder(Arc::new(schema.build().unwrap_or_else(|errors| panic!("{errors}"))));
    let [query, mutation, subscription, user] = ["Query", "Mutation", "Subscription", "User"].map(|name| map.schema().type_named(name).unwrap().id());
    map.rows::<Root>(query).rows::<Root>(mutation).rows::<Root>(subscription).rows::<User>(user);
    let add = map.schema().type_named("Mutation").unwrap().field("add").unwrap().id();
    map.effect(add, Add(root.clone()));

    let calls = &root.calls;
    for path in ["Query.count", "Mutation.count"] {
        pure(&mut map, calls, path, |root: &Root, _, out| out.leaf(|sink| sink.int(root.count.load(Ordering::Relaxed))));
    }
    for path in ["Query.fail", "Query.must", "Mutation.fail", "Mutation.must"] {
        pure(&mut map, calls, path, |_: &Root, arguments, out| out.fail(text(arguments, "with").to_owned()));
    }
    pure(&mut map, calls, "Query.hello", |_: &Root, arguments, out| out.leaf(|sink| sink.str(&format!("hello, {}", text(arguments, "name")))));
    pure(&mut map, calls, "Query.echo", |_: &Root, arguments, out| match arguments.get("value") {
        Some(value) => out.leaf(|sink| sink.str(&value.to_string())),
        None => out.leaf(|sink| sink.str("nothing")),
    });
    pure(&mut map, calls, "Query.half", |_: &Root, arguments, out| out.leaf(|sink| sink.int(number(arguments, "of") / 2)));
    pure(&mut map, calls, "Query.user", |_: &Root, arguments, out| match USERS.iter().find(|user| user.id == text(arguments, "id")) {
        Some(user) => out.one(user),
        None => out.null(),
    });
    pure(&mut map, calls, "Query.fails", |_: &Root, arguments, out| out.list(|items| (0..number(arguments, "times")).try_for_each(|time| items.item().fail(format!("failure {time}")))));
    pure(&mut map, calls, "Subscription.ticks", |_: &Root, _, out| out.null());
    let ticks = map.schema().type_named("Subscription").unwrap().field("ticks").unwrap().id();
    let opens = Resolver { calls: calls.clone(), give: |_: &Root, _: &ArgumentSet, out: Yield<'_, '_>| out.null(), rows: PhantomData };
    map.source(ticks, Kernel::Pure(Box::new(opens)));
    pure(&mut map, calls, "User.id", |user: &User, _, out| out.leaf(|sink| sink.str(user.id)));
    pure(&mut map, calls, "User.name", |user: &User, _, out| out.leaf(|sink| sink.str(user.name)));
    map.build().unwrap_or_else(|errors| panic!("{errors}"))
}

// ---------------------------------------------------------------------------------------
// Requests and responses
// ---------------------------------------------------------------------------------------

/// A `POST` of a body that says it is JSON, by a client that says nothing of what it takes.
pub fn post<B: AsRef<[u8]> + ?Sized>(body: &B) -> HttpRequest<'_> {
    HttpRequest { method: "POST", query: "", content_type: Some("application/json"), accept: None, body: body.as_ref() }
}

/// A `GET` of a URL with this query, by a client that says nothing of what it takes.
pub fn get(query: &str) -> HttpRequest<'_> {
    HttpRequest { method: "GET", query, content_type: None, accept: None, body: b"" }
}

/// The body of a request for `document` and nothing else.
pub fn asking(document: &str) -> String {
    format!(r#"{{"query": {}}}"#, quoted(document))
}

/// `text` as JSON writes it.
pub fn quoted(text: &str) -> String {
    let mut out = "\"".to_owned();
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\0'..='\x1f' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            _ => out.push(c),
        }
    }
    out + "\""
}

/// `text` as a value in the query of a URL.
pub fn encoded(text: &str) -> String {
    let escaped = |byte: u8| if byte.is_ascii_alphanumeric() { (byte as char).to_string() } else { format!("%{byte:02X}") };
    text.bytes().map(escaped).collect()
}

/// An endpoint over [`SCHEMA`], and what its kernels did.
pub struct Kit {
    pub endpoint: Endpoint,
    root: Root,
    /// The same endpoint again, over objects of its own each time. What the first is asked to
    /// answer these are asked to serve, by clients that differ in what they say of events.
    served: [(Endpoint, Root); 3],
}

/// One response, as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub content_type: &'static str,
    pub allow: Option<&'static str>,
    pub body: String,
}

impl Kit {
    pub fn new() -> Kit {
        Kit::with(|endpoint| endpoint)
    }

    /// The same, with something more said of the endpoint.
    pub fn with(more: impl Fn(Endpoint) -> Endpoint) -> Kit {
        let make = || {
            let root = Root::default();
            let service = Service::builder(kernels(&root)).query(root.clone()).mutation(root.clone()).subscription(root.clone()).build();
            (more(Endpoint::new(service.unwrap_or_else(|errors| panic!("{errors}")))), root)
        };
        let (endpoint, root) = make();
        Kit { endpoint, root, served: [(); 3].map(|()| make()) }
    }

    /// What the mutations have made of the counter, which starts at 0.
    pub fn count(&self) -> i64 {
        self.root.count.load(Ordering::Relaxed)
    }

    /// How many times a kernel was called.
    pub fn calls(&self) -> usize {
        self.root.calls.load(Ordering::Relaxed)
    }

    /// Answers one request, and checks what holds for every response.
    #[track_caller]
    pub fn ask(&self, http: HttpRequest<'_>) -> Answer {
        self.ask_within(http, Request::default())
    }

    /// The same, with something said to the engine.
    #[track_caller]
    pub fn ask_within<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>) -> Answer {
        let before = self.calls();
        let answer = Answer::from(block_on(self.endpoint.answer(http, request)).0);
        answer.check();
        if answer.is_refusal() {
            assert_eq!(self.calls(), before, "something ran for {http:?}, which is refused: {answer:?}");
        }
        self.check_served(http, request, &answer, self.calls() - before);
        answer
    }

    /// What holds for `Endpoint::serve`, where `Endpoint::answer` gives `answer` for the same
    /// request and calls so many kernels. A client that is served one response has the same one.
    /// One that is served events takes events, and the body of that response is the one answer in
    /// them.
    #[track_caller]
    fn check_served<'a>(&'a self, http: HttpRequest<'_>, request: Request<'a>, answer: &Answer, called: usize) {
        // A client that takes events as well may take more than the one of the answer does, and
        // for a subscription there is more than one answer.
        let another = answer.status == 406 || answer.body.contains("a subscription is answered with a stream of events");
        let more = http.accept.map_or(EVENTS.to_owned(), |accept| format!("{accept}, {EVENTS}"));
        for (accept, (endpoint, root)) in [http.accept, Some(&more), Some(EVENTS)].into_iter().zip(&self.served) {
            let http = HttpRequest { accept, ..http };
            let takes_events = accept.is_some_and(|accept| accept.to_ascii_lowercase().contains(EVENTS));
            let before = root.calls.load(Ordering::Relaxed);
            match block_on(endpoint.serve(http, request)) {
                manifold_http::Answer::Whole(served, _) => {
                    let served = Answer::from(served);
                    let same = match accept {
                        // It takes no media type that a response is in.
                        Some(EVENTS) => Answer { content_type: RESPONSE, ..answer.clone() },
                        _ => answer.clone(),
                    };
                    let is_refused = matches!(served.status, 405 | 415);
                    let right = if takes_events && answer.status == 406 { is_refused || served == same } else { served == same };
                    assert!(right && (is_refused || accept != Some(EVENTS)), "{http:?}\nis served {served:?}, and not {same:?}");
                }
                manifold_http::Answer::Events(mut body) => {
                    assert!(takes_events && !matches!(answer.status, 405 | 415), "{http:?}\nis served events, and not {answer:?}");
                    let stream: Vec<u8> = std::iter::from_fn(|| block_on(body.next())).flat_map(|(piece, _)| piece).collect();
                    let (answers, complete) = told(&stream);
                    assert!(complete && answers.len() == 1 && (another || answers[0] == answer.body), "{http:?}\nis told {answers:?}, and not {answer:?}");
                }
            }
            assert!(another || (root.calls.load(Ordering::Relaxed) - before, root.count.load(Ordering::Relaxed)) == (called, self.count()), "{http:?}");
            // What only one of them was asked to do is not for the next request to see.
            root.count.store(self.count(), Ordering::Relaxed);
        }
    }

    /// The data that `http` is answered with. Nothing is wrong with it.
    #[track_caller]
    pub fn data(&self, http: HttpRequest<'_>) -> String {
        let answer = self.ask(http);
        assert_eq!(answer.status, 200, "{http:?}\nis answered with {answer:?}");
        let data = answer.body.strip_prefix(r#"{"data":"#).and_then(|rest| rest.strip_suffix('}'));
        data.unwrap_or_else(|| panic!("{http:?}\nis answered with {answer:?}")).to_owned()
    }

    /// The status and the messages that `http` is refused with.
    #[track_caller]
    pub fn refused(&self, http: HttpRequest<'_>) -> (u16, Vec<String>) {
        let answer = self.ask(http);
        assert!(answer.is_refusal(), "{http:?}\nis answered with {answer:?}");
        (answer.status, answer.messages())
    }

    /// The same, where there is one message.
    #[track_caller]
    pub fn refusal(&self, http: HttpRequest<'_>) -> (u16, String) {
        let (status, messages) = self.refused(http);
        let [message] = &messages[..] else { panic!("{http:?}\nis refused with {messages:?}") };
        (status, message.clone())
    }
}

impl From<HttpResponse> for Answer {
    #[track_caller]
    fn from(HttpResponse { status, content_type, allow, body }: HttpResponse) -> Answer {
        Answer { status, content_type, allow, body: String::from_utf8(body).expect("a body is UTF-8") }
    }
}

impl Answer {
    /// Whether the request was refused, so that nothing ran for it.
    pub fn is_refusal(&self) -> bool {
        self.status >= 400 || HASH_REFUSED.contains(&&*self.body)
    }

    /// What holds for every response: its status is one that this crate has, its content
    /// type and its `Allow` go with the status, and its body is a GraphQL response, of a
    /// request that was refused or of one that ran as the status says. The one of status
    /// 406 is a line of text, and a hash is refused as the protocol that it is from has it.
    #[track_caller]
    fn check(&self) {
        assert_eq!(self.allow.is_some(), self.status == 405, "`Allow` goes with status 405: {self:?}");
        if self.status == 406 {
            assert_eq!(self.content_type, TEXT, "{self:?}");
            assert!(!self.body.is_empty(), "{self:?}");
            return;
        }
        if HASH_REFUSED.contains(&&*self.body) {
            assert_eq!((self.status, self.content_type), (200, JSON), "{self:?}");
            return;
        }
        let ran = match self.status {
            200 | 294 => true,
            400 | 405 | 415 | 422 => false,
            status => panic!("nothing is answered with status {status}: {self:?}"),
        };
        // The status 294 means something only in the media type that defines it.
        assert!(self.content_type == RESPONSE || self.status != 294 && self.content_type == JSON, "{self:?}");
        let Json::Object(members) = self.json() else { panic!("a response is an object: {self:?}") };
        let keys: Vec<&str> = members.iter().map(|(key, _)| &**key).collect();
        let has_errors = members[0].0 == "errors";
        assert_eq!(keys, [&["errors"][..], &["data"], &["errors", "data"]][if ran { 1 + usize::from(has_errors) } else { 0 }], "{self:?}");
        if ran {
            let data = &members.last().unwrap().1;
            assert!(matches!(data, Json::Object(_)) || *data == Json::Null && has_errors, "{self:?}");
        }
        assert_eq!(has_errors, !self.messages().is_empty(), "a list of errors has one: {self:?}");
    }

    #[track_caller]
    pub fn json(&self) -> Json {
        Json::read(&self.body).unwrap_or_else(|| panic!("the body is not JSON: {self:?}"))
    }

    /// The messages of the errors, of which there may be none.
    #[track_caller]
    pub fn messages(&self) -> Vec<String> {
        let json = self.json();
        let Some(Json::List(errors)) = json.get("errors") else { return Vec::new() };
        let message = |error: &Json| match error.get("message") {
            Some(Json::String(message)) if !message.is_empty() => message.clone(),
            _ => panic!("an error has a message: {self:?}"),
        };
        errors.iter().map(message).collect()
    }
}

// ---------------------------------------------------------------------------------------
// Event streams
// ---------------------------------------------------------------------------------------

/// An event that whoever reads a stream is told of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub ty: String,
    pub data: String,
    /// The last id that the stream gave by then.
    pub id: String,
}

/// Reads an event stream, as the HTML standard has one interpreted (9.2.6).
#[track_caller]
pub fn events(stream: &[u8]) -> Vec<Event> {
    let stream = std::str::from_utf8(stream).expect("an event stream is UTF-8");
    let mut rest = stream.strip_prefix('\u{feff}').unwrap_or(stream);
    let (mut events, mut ty, mut data, mut id) = (Vec::new(), String::new(), String::new(), String::new());
    // A line that does not end is not read, and neither is an event that no empty line ends.
    while let Some(end) = rest.find(['\r', '\n']) {
        let (line, after) = rest.split_at(end);
        rest = after.strip_prefix("\r\n").unwrap_or(&after[1..]);
        if line.is_empty() {
            // Each line of data put a line feed after it: no data is not the same as empty data.
            if let Some(data) = data.strip_suffix('\n') {
                let ty = if ty.is_empty() { "message" } else { &ty };
                events.push(Event { ty: ty.to_owned(), data: data.to_owned(), id: id.clone() });
            }
            (ty, data) = (String::new(), String::new());
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => ty = value.to_owned(),
            "data" => data.extend([value, "\n"]),
            "id" if !value.contains('\0') => id = value.to_owned(),
            // A comment, how long to wait before connecting again, and what means nothing.
            _ => {}
        }
    }
    events
}

/// What a client of the protocol is told by a stream, as much of it as there is: the data of
/// each event `next`, and whether it was told `complete`, after which there is nothing.
#[track_caller]
pub fn told(stream: &[u8]) -> (Vec<String>, bool) {
    let (mut answers, mut complete) = (Vec::new(), false);
    for event in events(stream) {
        assert!(!complete, "after `complete` there is {event:?}");
        assert_eq!(event.id, "", "the protocol gives events no ids");
        match &*event.ty {
            "next" => answers.push(event.data),
            "complete" => complete = true,
            _ => panic!("the protocol has no {event:?}"),
        }
    }
    (answers, complete)
}

// ---------------------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------------------

/// A JSON value, with the members of an object in the order they come and numbers as they
/// are written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    Null,
    Boolean(bool),
    Number(String),
    String(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Reads a text, all of it, or finds that it is not JSON.
    pub fn read(text: &str) -> Option<Json> {
        let mut rest = text;
        let value = Json::value(&mut rest)?;
        rest.trim_start_matches(SPACE).is_empty().then_some(value)
    }

    /// The first member of this name, if this is an object that has one.
    pub fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(members) = self else { return None };
        members.iter().find(|(key, _)| key == name).map(|(_, value)| value)
    }

    /// Reads one value from the start of `rest`, and leaves what follows it.
    fn value(rest: &mut &str) -> Option<Json> {
        for (word, value) in [("null", Json::Null), ("true", Json::Boolean(true)), ("false", Json::Boolean(false))] {
            if takes(rest, word) {
                return Some(value);
            }
        }
        if takes(rest, "[") {
            let mut items = Vec::new();
            while !takes(rest, "]") {
                if !items.is_empty() && !takes(rest, ",") {
                    return None;
                }
                items.push(Json::value(rest)?);
            }
            return Some(Json::List(items));
        }
        if takes(rest, "{") {
            let mut members = Vec::new();
            while !takes(rest, "}") {
                if !members.is_empty() && !takes(rest, ",") {
                    return None;
                }
                let key = Json::string(rest)?;
                if !takes(rest, ":") {
                    return None;
                }
                members.push((key, Json::value(rest)?));
            }
            return Some(Json::Object(members));
        }
        if rest.starts_with('"') {
            return Json::string(rest).map(Json::String);
        }
        let end = rest.find(|c: char| !matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E')).unwrap_or(rest.len());
        let (number, after) = rest.split_at(end);
        *rest = after;
        is_number(number).then(|| Json::Number(number.to_owned()))
    }

    fn string(rest: &mut &str) -> Option<String> {
        if !takes(rest, "\"") {
            return None;
        }
        let mut units: Vec<u16> = Vec::new();
        let mut chars = rest.chars();
        loop {
            let c = match chars.next()? {
                '"' => break,
                '\0'..='\x1f' => return None,
                '\\' => match chars.next()? {
                    'u' => {
                        let digits = chars.as_str().get(..4).filter(|digits| digits.bytes().all(|digit| digit.is_ascii_hexdigit()))?;
                        units.push(u16::from_str_radix(digits, 16).ok()?);
                        chars = chars.as_str()[4..].chars();
                        continue;
                    }
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    c @ ('"' | '\\' | '/') => c,
                    _ => return None,
                },
                c => c,
            };
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
        *rest = chars.as_str();
        String::from_utf16(&units).ok()
    }
}

/// As JSON that reads back as the same value.
impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let joined = |items: Vec<String>| items.join(",");
        match self {
            Json::Null => f.write_str("null"),
            Json::Boolean(value) => write!(f, "{value}"),
            Json::Number(number) => f.write_str(number),
            Json::String(text) => f.write_str(&quoted(text)),
            Json::List(items) => write!(f, "[{}]", joined(items.iter().map(Json::to_string).collect())),
            Json::Object(members) => write!(f, "{{{}}}", joined(members.iter().map(|(key, value)| format!("{}:{value}", quoted(key))).collect())),
        }
    }
}

/// Whether `text` is a number as JSON writes it.
fn is_number(text: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let (number, exponent) = text.split_once(['e', 'E']).map_or((text, None), |(number, exponent)| (number, Some(exponent)));
    let (whole, fraction) = number.split_once('.').map_or((number, None), |(whole, fraction)| (whole, Some(fraction)));
    let whole = whole.strip_prefix('-').unwrap_or(whole);
    let exponent = exponent.map(|exponent| exponent.strip_prefix(['+', '-']).unwrap_or(exponent));
    digits(whole) && (whole == "0" || !whole.starts_with('0')) && fraction.is_none_or(digits) && exponent.is_none_or(digits)
}

const SPACE: [char; 4] = [' ', '\n', '\r', '\t'];

/// Whether `token` comes next, after any whitespace. If it does it is read.
fn takes(rest: &mut &str, token: &str) -> bool {
    *rest = rest.trim_start_matches(SPACE);
    let after = rest.strip_prefix(token);
    *rest = after.unwrap_or(rest);
    after.is_some()
}
