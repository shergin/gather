//! What the tests of a service share: a small schema with kernels that note their calls, a
//! service over it, and a check that a reply is JSON of the shape the specification gives a
//! response.
//!
//! A test file that includes this includes `common` and `reference` as well.

#![allow(dead_code)]

use std::any::Any;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{EffectKernel, FieldCx, Flow, Frame, Kernel, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::*;
use manifold_schema::{FieldId, Schema};

use crate::reference::Json;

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

// ---- Data -------------------------------------------------------------------------------

/// The object an operation starts at. Queries and mutations have one each, of one Rust type,
/// so that only the answer shows which one an operation started at.
pub struct Root {
    pub seat: &'static str,
}

pub struct User {
    id: i64,
    name: &'static str,
    /// Their numbers among the users.
    friends: &'static [usize],
}

/// Bob has no mail and says no age: these fields fail for him.
static USERS: [User; 3] = [User { id: 1, name: "ada", friends: &[1, 2] }, User { id: 2, name: "bob", friends: &[0] }, User { id: 3, name: "cy", friends: &[] }];

pub const SCHEMA: &str = r#"
    type Query {
        seat: String!
        hello(name: String = "world"): String
        user(id: ID!): User
        users(first: Int): [User]!
        fail(with: String!): String
        must(with: String!): String!
        fails(times: Int!): [String]
        wait(name: String!, turns: Int!): String
        deep: Query
    }
    type Mutation {
        seat: String!
        must(with: String!): String!
        wait(name: String!, turns: Int!): String
    }
    type Subscription { ticks: Int }
    type User { id: ID! name: String! mail: String age: Int! friends: [User]! }
"#;

// ---- Kernels ----------------------------------------------------------------------------

/// The calls of kernels, in order.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    fn note(&self, call: impl Into<String>) {
        self.0.lock().unwrap().push(call.into());
    }

    /// The calls since this was last asked.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// A pure kernel that is a closure over rows of type `R`, and notes each call.
struct Resolver<R, F> {
    name: &'static str,
    calls: Calls,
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
        self.calls.note(self.name);
        (self.give)(row.get::<R>(), cx.args::<ArgumentSet>(), out)
    }
}

/// Is ready after it was polled this many times, and wakes itself until then.
struct Turns(usize);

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

/// Resolves `wait`: notes `start` and the name it is given, and after so many turns `end`.
struct Waits(Calls);

impl EffectKernel for Waits {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Root>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let (name, turns) = (text(cx.args::<ArgumentSet>(), "name"), number(cx.args::<ArgumentSet>(), "turns"));
        self.0.note(format!("start {name}"));
        frame.each(
            move |_| Turns(turns),
            move |frame, row, ()| {
                self.0.note(format!("end {name}"));
                let _ = frame.at(row).leaf(|sink| sink.str(name));
            },
        );
    }
}

fn text<'a>(arguments: &'a ArgumentSet, name: &str) -> &'a str {
    arguments.get(name).and_then(|value| value.as_str()).unwrap_or("nobody")
}

fn number(arguments: &ArgumentSet, name: &str) -> usize {
    arguments.get(name).and_then(|value| value.as_i32()).map_or(usize::MAX, |number| number as usize)
}

/// The field that is written `Type.field`.
#[track_caller]
fn field(schema: &Schema, path: &str) -> FieldId {
    let (ty, field) = path.split_once('.').expect("a field is written `Type.field`");
    schema.type_named(ty).and_then(|ty| ty.field(field)).unwrap_or_else(|| panic!("no field `{path}`")).id()
}

/// The code of a schema while it is put together, every kernel with the same notes.
struct Code {
    map: KernelMapBuilder,
    calls: Calls,
    /// Whether the kernels are given in boxes, as a layer above gives them.
    boxed: bool,
}

impl Code {
    fn pure<R: Any + Send + Sync, F>(&mut self, name: &'static str, give: F)
    where
        F: for<'a> Fn(&'a R, &'a ArgumentSet, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
    {
        let field = field(self.map.schema(), name);
        let kernel = Resolver { name, calls: self.calls.clone(), give, rows: PhantomData };
        if self.boxed {
            self.map.kernel(field, Kernel::Pure(Box::new(kernel)))
        } else {
            self.map.pure(field, kernel)
        };
    }

    fn waits(&mut self, name: &'static str) {
        let (field, kernel) = (field(self.map.schema(), name), Waits(self.calls.clone()));
        if self.boxed {
            self.map.kernel(field, Kernel::Effect(Box::new(kernel)))
        } else {
            self.map.effect(field, kernel)
        };
    }
}

/// The code of [`SCHEMA`]. Its kernels note their calls in `calls`. The schema answers for
/// itself if `introspection` says so, and the kernels are given in boxes if `boxed` does.
pub fn kernels(calls: &Calls, introspection: bool, boxed: bool) -> KernelMap {
    let schema: Arc<Schema> = Arc::new(SCHEMA.parse().unwrap_or_else(|errors| panic!("{errors}")));
    let mut code = Code { map: KernelMap::builder(schema.clone()), calls: calls.clone(), boxed };
    code.map.introspection(introspection);
    let ty = |name: &str| schema.type_named(name).unwrap().id();
    code.map.rows::<Root>(ty("Query")).rows::<Root>(ty("Mutation")).rows::<Root>(ty("Subscription")).rows::<User>(ty("User"));
    for name in ["Query.seat", "Mutation.seat"] {
        code.pure(name, |root: &Root, _, out| out.leaf(|sink| sink.str(root.seat)));
    }
    for name in ["Query.must", "Mutation.must", "Query.fail"] {
        code.pure(name, |_: &Root, arguments, out| out.fail(text(arguments, "with").to_owned()));
    }
    for name in ["Query.wait", "Mutation.wait"] {
        code.waits(name);
    }
    code.pure("Query.hello", |_: &Root, arguments, out| out.leaf(|sink| sink.str(&format!("hello, {}", text(arguments, "name")))));
    code.pure("Query.user", |_: &Root, arguments, out| match USERS.iter().find(|user| user.id.to_string() == text(arguments, "id")) {
        Some(user) => out.one(user),
        None => out.null(),
    });
    code.pure("Query.users", |_: &Root, arguments, out| out.list(|items| items.extend(&USERS[..number(arguments, "first").min(USERS.len())])));
    code.pure("Query.fails", |_: &Root, arguments, out| out.list(|items| (0..number(arguments, "times")).try_for_each(|time| items.item().fail(format!("failure {time}")))));
    code.pure("Query.deep", |root: &Root, _, out| out.one(root));
    code.pure("Subscription.ticks", |_: &Root, _, out| out.null());
    let opens = Resolver { name: "a source", calls: calls.clone(), give: |_: &Root, _: &ArgumentSet, out: Yield<'_, '_>| out.null(), rows: PhantomData };
    code.map.source(field(&schema, "Subscription.ticks"), Kernel::Pure(Box::new(opens)));
    code.pure("User.id", |user: &User, _, out| out.leaf(|sink| sink.int(user.id)));
    code.pure("User.name", |user: &User, _, out| out.leaf(|sink| sink.str(user.name)));
    code.pure("User.mail", |user: &User, _, out| match user.name {
        "bob" => out.fail("bob has no mail"),
        name => out.leaf(|sink| sink.str(&format!("{name}@example.com"))),
    });
    code.pure("User.age", |user: &User, _, out| match user.name {
        "bob" => out.fail("bob does not say"),
        _ => out.leaf(|sink| sink.int(30 + user.id)),
    });
    code.pure("User.friends", |user: &User, _, out| out.list(|items| user.friends.iter().try_for_each(|friend| items.item().one(&USERS[*friend]))));
    code.map.build().unwrap_or_else(|errors| panic!("{errors}"))
}

// ---- A service --------------------------------------------------------------------------

/// A service over [`SCHEMA`], and what its kernels were called for.
pub struct Kit {
    pub service: Service,
    pub calls: Calls,
}

impl Kit {
    #[track_caller]
    pub fn new() -> Kit {
        Kit::with(|builder| builder)
    }

    /// The same, with something more said of the service before it is built.
    #[track_caller]
    pub fn with(more: impl FnOnce(ServiceBuilder) -> ServiceBuilder) -> Kit {
        Kit::over(true, false, more)
    }

    /// The same, where the schema does not answer for itself.
    #[track_caller]
    pub fn without_introspection() -> Kit {
        Kit::over(false, false, |builder| builder)
    }

    /// The same, where every kernel is given in a box.
    #[track_caller]
    pub fn boxed() -> Kit {
        Kit::over(true, true, |builder| builder)
    }

    #[track_caller]
    fn over(introspection: bool, boxed: bool, more: impl FnOnce(ServiceBuilder) -> ServiceBuilder) -> Kit {
        let calls = Calls::default();
        let builder = Service::builder(kernels(&calls, introspection, boxed))
            .query(Root { seat: "the query's" })
            .mutation(Root { seat: "the mutation's" })
            .subscription(Root { seat: "the subscription's" });
        Kit { service: more(builder).build().unwrap_or_else(|errors| panic!("{errors}")), calls }
    }

    #[track_caller]
    pub fn execute(&self, document: &str, operation: Option<&str>, variables: Option<&str>) -> Reply {
        block_on(self.service.execute(document, operation, variables, Request::default()))
    }

    /// The reply to a request that names no operation, as text.
    #[track_caller]
    pub fn json(&self, document: &str, variables: Option<&str>) -> String {
        written(&self.execute(document, None, variables))
    }

    /// The step a request is refused at, and the reasons, each as it prints. No kernel is
    /// called. Taking the steps one at a time refuses it at the same one, for the same
    /// reasons.
    #[track_caller]
    pub fn refused(&self, document: &str, operation: Option<&str>, variables: Option<&str>) -> (Step, Vec<String>) {
        self.calls.take();
        let reply = self.execute(document, operation, variables);
        written(&reply);
        assert!(reply.is_refused(), "this is answered: {reply:?}");
        let Reply::Refused(refusal) = reply else { unreachable!() };
        match self.service.prepare(document, operation) {
            Err(other) => assert_eq!(refusal, other),
            Ok(plan) => match block_on(self.service.run(plan, variables, Request::default())) {
                Reply::Refused(other) => {
                    assert!(matches!(refusal.step, Step::Variables | Step::Operation), "{refusal:?}");
                    assert_eq!(refusal, other);
                }
                Reply::Answered(_) => panic!("`run` answers what `execute` refuses: {refusal:?}"),
            },
        }
        assert_eq!(self.calls.take(), [""; 0], "something ran");
        (refusal.step, refusal.errors.iter().map(ToString::to_string).collect())
    }

    /// The plan of the only operation of `document`.
    #[track_caller]
    pub fn plan(&self, document: &str) -> Arc<OperationPlan> {
        self.service.prepare(document, None).unwrap_or_else(|refusal| panic!("{refusal:?}\nfor the document:\n{document}"))
    }
}

// ---- The shape of a response ------------------------------------------------------------

/// The reply as text, which is checked to be JSON of the shape that the specification gives
/// it ("Response Format" and "Errors"), and to say what the reply says.
#[track_caller]
pub fn written(reply: &Reply) -> String {
    let text = written_with(reply, &|_| None);
    assert_eq!(reply.to_json(), text.as_bytes(), "`to_json` gives no extensions and is otherwise the same");
    text
}

/// The same for a reply whose errors are written with the extensions that `errors` gives, which
/// are checked to stand where they belong and are the caller's to hold against what it gave.
#[track_caller]
pub fn written_with(reply: &Reply, errors: &dyn Fn(&manifold_engine::Error) -> Option<Value>) -> String {
    written_beside(reply, errors, None)
}

/// The same with `extensions` as the response's own, which stand after everything else in it.
#[track_caller]
pub fn written_beside(reply: &Reply, extensions: &dyn Fn(&manifold_engine::Error) -> Option<Value>, own: Option<&Value>) -> String {
    let text = String::from_utf8(reply.to_json_with(extensions, own)).expect("a response is UTF-8");
    let whole = Json::read(&text);
    // The engine's check is the strict one of the two, and goes only so deep.
    assert!(manifold_engine::json::is_json(&text) || depth(&whole) > manifold_engine::json::MAX_DEPTH, "the engine does not take this for JSON: {text}");
    let Json::Object(mut members) = whole else { panic!("a response is an object: {text}") };
    if let Some(Value::Object(_)) = own {
        let last = members.pop();
        assert!(matches!(&last, Some((key, Json::Object(_))) if key == "extensions"), "its own extensions are the last of a response: {text}");
    }
    let keys: Vec<&str> = members.iter().map(|(key, _)| &**key).collect();
    let errors = match members.first() {
        Some((key, Json::List(errors))) if key == "errors" => {
            assert!(!errors.is_empty(), "a list of errors has one: {text}");
            &errors[..]
        }
        _ => &[],
    };
    let said: Vec<Said> = errors.iter().map(|error| said(error, &text)).collect();
    let place = |line: u32, column: u32| (f64::from(line), f64::from(column));
    match reply {
        Reply::Refused(refusal) => {
            assert_eq!(keys, ["errors"], "{text}");
            let expected = refusal.errors.iter().map(|error| Said {
                message: error.message().to_owned(),
                location: error.location().map(|location| place(location.line, location.column)),
                path: None,
                // Only one that a resolver failed with has an error to ask about.
                extended: error.failure().is_some_and(|failure| matches!(extensions(failure), Some(Value::Object(_)))),
            });
            assert_eq!(said, Vec::from_iter(expected), "{text}");
        }
        Reply::Answered(response) => {
            let more = response.unlisted > 0;
            assert_eq!(keys, if response.errors.is_empty() && !more { &["data"][..] } else { &["errors", "data"] }, "{text}");
            assert_eq!(members.last().unwrap().1, Json::read(std::str::from_utf8(&response.data).unwrap()), "{text}");
            let listed = said.len() - usize::from(more);
            // An error of the response as a whole has no path, and no place in the document.
            // Any other is at a field, and every field of a document is written somewhere.
            assert!(response.errors.iter().all(|error| error.path.is_empty() == error.place.is_none()), "{text}");
            let expected = response.errors.iter().map(|error| Said {
                message: error.message.clone(),
                location: error.place.map(|at| place(at.line, at.column)),
                path: (!error.path.is_empty()).then(|| Json::read(&error.path_json())),
                extended: matches!(extensions(error), Some(Value::Object(_))),
            });
            assert_eq!(said[..listed], Vec::from_iter(expected), "{text}");
            if more {
                let last = &said[listed];
                assert!(last.message.starts_with(&format!("{} more ", response.unlisted)), "{text}");
                assert!(last.location.is_none() && last.path.is_none() && !last.extended, "{text}");
            }
        }
    }
    text
}

/// How many lists and objects of `json` lie in each other at most.
pub fn depth(json: &Json) -> usize {
    match json {
        Json::List(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Json::Object(members) => 1 + members.iter().map(|(_, value)| depth(value)).max().unwrap_or(0),
        _ => 0,
    }
}

/// What the JSON of an error says.
#[derive(Debug, PartialEq)]
struct Said {
    message: String,
    /// The line and the column.
    location: Option<(f64, f64)>,
    path: Option<Json>,
    /// Whether it has extensions.
    extended: bool,
}

/// Reads an error: its message, and then its `locations`, its `path` and its `extensions`, each
/// if it has them, in this order and with nothing else.
#[track_caller]
fn said(error: &Json, text: &str) -> Said {
    let Json::Object(members) = error else { panic!("an error is an object: {text}") };
    let [(key, Json::String(message)), rest @ ..] = &members[..] else { panic!("an error starts with its message: {text}") };
    assert!(key == "message", "{text}");
    let mut said = Said { message: message.clone(), location: None, path: None, extended: false };
    let mut rest = rest;
    if let [(key, Json::List(locations)), more @ ..] = rest
        && key == "locations"
    {
        let [Json::Object(location)] = &locations[..] else { panic!("an error has one location: {text}") };
        let [(line, Json::Number(at_line)), (column, Json::Number(at_column))] = &location[..] else { panic!("a location is a line and a column: {text}") };
        assert!(line == "line" && column == "column" && *at_line >= 1.0 && *at_column >= 1.0, "{text}");
        said.location = Some((*at_line, *at_column));
        rest = more;
    }
    if let [(key, path @ Json::List(steps)), more @ ..] = rest
        && key == "path"
    {
        assert!(!steps.is_empty() && steps.iter().all(|step| matches!(step, Json::String(_) | Json::Number(0.0..))), "{text}");
        said.path = Some(path.clone());
        rest = more;
    }
    if let [(key, Json::Object(_)), more @ ..] = rest
        && key == "extensions"
    {
        said.extended = true;
        rest = more;
    }
    assert!(rest.is_empty(), "an error has something else than a message, a location, a path and extensions, or has them in another order: {text}");
    said
}
