//! Rules of the types and the fields of a schema: what a kernel map takes of them and refuses, where a
//! plan has them, and what a service answers to a request that is told no. How the engine asks them is
//! in its own tests.

mod common;
mod reference;
mod service_kit;

use std::any::type_name;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use manifold_engine::{
    Context, EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, Kernel, Manifest, Object, ObjectRule, PureKernel, Request, RequestRule, Response, Row, RowType, RuleKernel, Yield,
};
use manifold_plan::*;
use manifold_schema::{FieldId, MetaField, Schema, TypeId};
use service_kit::{block_on, written};

// ---- Data -------------------------------------------------------------------------------

/// The object that every operation starts at.
struct Root;

#[derive(Debug)]
struct User {
    id: i64,
}

struct Book {
    id: i64,
}

static USERS: [User; 3] = [User { id: 1 }, User { id: 2 }, User { id: 3 }];
static BOOK: Book = Book { id: 50 };

const SCHEMA: &str = "
    type Query { me: User users: [User] all: [User!]! slow: User node: Node nodes: [Node] any: [Any!] book: Book itself: Query count(of: Int! = 1): Int }
    type Mutation { rename: User count: Int }
    type Subscription { user: User count: Int }
    interface Node { id: Int }
    type User implements Node { id: Int email: String best: User }
    type Book implements Node { id: Int title: String }
    union Any = User | Book
";

// ---- Kernels ----------------------------------------------------------------------------

/// What was called and what was asked, in order.
#[derive(Clone, Default)]
struct Notes(Arc<Mutex<Vec<String>>>);

impl Notes {
    fn note(&self, note: impl Into<String>) {
        self.0.lock().unwrap().push(note.into());
    }

    /// The notes since this was last asked.
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

type Resolve<R> = Box<dyn for<'a> Fn(&'a R, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync>;

/// A kernel that is a closure over rows of type `R`, and notes each call.
struct Resolver<R> {
    name: &'static str,
    notes: Notes,
    resolve: Resolve<R>,
}

impl<R: 'static> PureKernel for Resolver<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.notes.note(self.name);
        (self.resolve)(row.get(), cx, out)
    }
}

impl<R: 'static> EffectKernel for Resolver<R> {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<R>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        self.notes.note(self.name);
        for row in 0..frame.len() {
            let _ = (self.resolve)(frame.row(row).get(), cx, frame.at(row));
        }
    }
}

#[track_caller]
fn type_id(schema: &Schema, name: &str) -> TypeId {
    schema.type_named(name).unwrap_or_else(|| panic!("no type `{name}`")).id()
}

/// The field that is written `Type.field`.
#[track_caller]
fn field_id(schema: &Schema, path: &str) -> FieldId {
    let (ty, field) = path.split_once('.').expect("a field is written `Type.field`");
    schema.type_named(ty).and_then(|ty| ty.field(field)).unwrap_or_else(|| panic!("no field `{path}`")).id()
}

fn read(text: &str) -> Arc<Schema> {
    Arc::new(text.parse().unwrap_or_else(|errors| panic!("{errors}")))
}

/// The code of [`SCHEMA`], without a rule.
fn code(notes: &Notes) -> KernelMapBuilder {
    let schema = read(SCHEMA);
    let mut map = KernelMap::builder(schema.clone());
    for name in ["Query", "Mutation", "Subscription"] {
        map.rows::<Root>(type_id(&schema, name));
    }
    map.rows::<User>(type_id(&schema, "User")).rows::<Book>(type_id(&schema, "Book"));
    let (user, book) = (object_id(type_id(&schema, "User")), object_id(type_id(&schema, "Book")));
    let mut root = |name: &'static str, resolve: Resolve<Root>| {
        map.pure(field_id(&schema, name), Resolver { name, notes: notes.clone(), resolve });
    };
    for name in ["Query.me", "Mutation.rename"] {
        root(name, Box::new(|_, _, out| out.one(&USERS[0])));
    }
    for name in ["Query.users", "Query.all"] {
        root(name, Box::new(|_, _, out| out.list(|items| items.extend(&USERS))));
    }
    root("Query.node", Box::new(move |_, _, out| out.one(Object::from(&USERS[0]).of(user))));
    for name in ["Query.nodes", "Query.any"] {
        root(
            name,
            Box::new(move |_, _, out| {
                out.list(|items| {
                    items.item().one(Object::from(&USERS[0]).of(user))?;
                    items.item().one(Object::from(&BOOK).of(book))?;
                    items.item().one(Object::from(&USERS[1]).of(user))
                })
            }),
        );
    }
    root("Query.book", Box::new(|_, _, out| out.one(&BOOK)));
    root("Query.itself", Box::new(|root, _, out| out.one(root)));
    root("Mutation.count", Box::new(|_, _, out| out.leaf(|sink| sink.int(1))));
    root("Query.count", Box::new(|_, cx, out| out.leaf(|sink| sink.int(cx.args::<ArgumentSet>().get("of").unwrap().as_i32().unwrap().into()))));
    // What an event is, and what a subscription is opened with: three events.
    root("Subscription.user", Box::new(|_, cx, out| out.one(&USERS[*cx.context::<Event>().get::<usize>().unwrap()])));
    root("Subscription.count", Box::new(|_, cx, out| out.leaf(|sink| sink.int(*cx.context::<Event>().get::<usize>().unwrap() as i64))));
    map.effect(field_id(&schema, "Query.slow"), Resolver::<Root> { name: "Query.slow", notes: notes.clone(), resolve: Box::new(|_, _, out| out.one(&USERS[0])) });
    map.cost(field_id(&schema, "Query.slow"), 7);
    for name in ["Subscription.user", "Subscription.count"] {
        let opens = Resolver::<Root> {
            name: "a source",
            notes: notes.clone(),
            resolve: Box::new(|_, cx, out| {
                let mut events = 0..3;
                cx.context::<Opening>().open(move |_: &mut std::task::Context<'_>| Poll::Ready(events.next().map(Event::new::<usize>)));
                out.null()
            }),
        };
        map.source(field_id(&schema, name), Kernel::Pure(Box::new(opens)));
    }
    let mut of_user = |name: &'static str, resolve: Resolve<User>| {
        map.pure(field_id(&schema, name), Resolver { name, notes: notes.clone(), resolve });
    };
    of_user("User.id", Box::new(|user, _, out| out.leaf(|sink| sink.int(user.id))));
    of_user("User.email", Box::new(|user, _, out| out.leaf(|sink| sink.str(&format!("{}@example.com", user.id)))));
    of_user("User.best", Box::new(|user, _, out| out.one(&USERS[(user.id % 3) as usize])));
    map.pure(field_id(&schema, "Book.id"), Resolver::<Book> { name: "Book.id", notes: notes.clone(), resolve: Box::new(|book, _, out| out.leaf(|sink| sink.int(book.id))) });
    map.pure(field_id(&schema, "Book.title"), Resolver::<Book> { name: "Book.title", notes: notes.clone(), resolve: Box::new(|_, _, out| out.leaf(|sink| sink.str("a title"))) });
    map
}

#[track_caller]
fn served(map: KernelMapBuilder) -> Service {
    let map = map.build().unwrap_or_else(|errors| panic!("{errors}"));
    Service::builder(map).query(Root).mutation(Root).subscription(Root).build().unwrap_or_else(|errors| panic!("{errors}"))
}

// ---- Rules ------------------------------------------------------------------------------

/// Who asks, a context value.
struct Viewer {
    id: i64,
    /// Whether the viewer has signed in, which may change while a subscription goes on.
    signed_in: AtomicBool,
}

fn viewer(id: i64, signed_in: bool) -> Context {
    Context::new().with(Viewer { id, signed_in: signed_in.into() })
}

/// Why it is said no, for a client's program to read.
#[derive(Debug, PartialEq)]
enum Code {
    SignIn,
    Foreign(i64),
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Code::SignIn => f.write_str("sign in first"),
            Code::Foreign(id) => write!(f, "{id} is somebody else"),
        }
    }
}

/// Whether the viewer has signed in. Notes its name.
struct SignedIn(&'static str, Notes);

impl RequestRule for SignedIn {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Viewer>();
    }

    fn ask(&self, context: &Context) -> Result<(), Failure> {
        self.1.note(self.0);
        if context.get::<Viewer>().unwrap().signed_in.load(SeqCst) { Ok(()) } else { Err(Code::SignIn.into()) }
    }
}

fn signed_in(name: &'static str, notes: &Notes) -> RuleKernel {
    RuleKernel::request(SignedIn(name, notes.clone()))
}

/// Whether a user is the viewer. Notes its name and the user's number.
struct Own(&'static str, Notes);

impl ObjectRule for Own {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Viewer>();
    }

    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure> {
        let user: &User = row.get();
        self.1.note(format!("{} {}", self.0, user.id));
        if context.get::<Viewer>().unwrap().id == user.id { Ok(()) } else { Err(Code::Foreign(user.id).into()) }
    }
}

fn own(name: &'static str, notes: &Notes) -> RuleKernel {
    RuleKernel::object(Own(name, notes.clone()))
}

/// A rule about rows of type `R` that says what it is told to, and a name that is noted.
struct About<R>(&'static str, Notes, fn(&R) -> Result<(), Failure>);

impl<R: 'static> ObjectRule for About<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn ask(&self, row: Row<'_>, _: &Context) -> Result<(), Failure> {
        self.1.note(self.0);
        (self.2)(row.get())
    }
}

fn about<R: 'static>() -> RuleKernel {
    RuleKernel::object(About::<R>("about", Notes::default(), |_| Ok(())))
}

/// Gives `map` a rule of the type named `name`.
#[track_caller]
fn type_rule(map: &mut KernelMapBuilder, name: &str, rule: RuleKernel) {
    map.type_rule(type_id(map.schema(), name), rule);
}

/// Gives `map` a rule of the field that is written `Type.field`.
#[track_caller]
fn field_rule(map: &mut KernelMapBuilder, path: &str, rule: RuleKernel) {
    map.field_rule(field_id(map.schema(), path), rule);
}

// ---- Services with rules ----------------------------------------------------------------

/// A service with these rules of types and of fields, and what ran in it.
struct Kit {
    service: Service,
    notes: Notes,
}

impl Kit {
    #[track_caller]
    fn new(rules: impl FnOnce(&mut KernelMapBuilder, &Notes)) -> Kit {
        let notes = Notes::default();
        let mut map = code(&notes);
        rules(&mut map, &notes);
        Kit { service: served(map), notes }
    }

    /// A service in which the objects of type `name` have a rule.
    #[track_caller]
    fn of_type(name: &str, rule: impl FnOnce(&Notes) -> RuleKernel) -> Kit {
        Kit::new(|map, notes| type_rule(map, name, rule(notes)))
    }

    /// A service in which the field that is written `Type.field` has a rule.
    #[track_caller]
    fn of_field(path: &str, rule: impl FnOnce(&Notes) -> RuleKernel) -> Kit {
        Kit::new(|map, notes| field_rule(map, path, rule(notes)))
    }

    #[track_caller]
    fn response(&self, document: &str, context: &Context) -> Response {
        match block_on(self.service.execute(document, None, None, Request::new(context))) {
            Reply::Answered(response) => response,
            Reply::Refused(refusal) => panic!("this is refused: {refusal:?}"),
        }
    }

    /// Runs `document`: its data, its errors as `kind: message @ [path]`, and what ran.
    #[track_caller]
    fn answers(&self, document: &str, context: &Context, data: &str, errors: &[&str], ran: &[&str]) {
        self.notes.take();
        let response = self.response(document, context);
        let listed = listed(&response);
        assert_eq!((std::str::from_utf8(&response.data).unwrap(), response.cut, listed.iter().map(String::as_str).collect::<Vec<_>>()), (data, None, errors.to_vec()), "{document}");
        assert_eq!(self.notes.take(), ran, "{document}");
        // As it is sent it is a response as the specification has it.
        written(&Reply::Answered(response));
    }
}

fn listed(response: &Response) -> Vec<String> {
    response.errors.iter().map(|error| format!("{:?}: {} @ {}", error.kind, error.message, error.path_json())).collect()
}

// ---- What a map takes -------------------------------------------------------------------

/// The map is refused, with these messages in this order.
#[track_caller]
fn refused(map: KernelMapBuilder, messages: &[&str]) {
    let Err(errors) = map.build() else { panic!("the map is built, without {messages:?}") };
    assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), messages);
    assert!(errors.iter().all(|error| error.location().is_none() && error.span().is_none()), "{errors:?}");
}

/// A schema with more types and fields than [`SCHEMA`].
fn larger() -> Arc<Schema> {
    read(&(0..100).map(|n| format!("type T{n} {{ a: Int }}\n")).chain(["type Query { a: Int }".to_owned()]).collect::<String>())
}

#[test]
fn a_rule_of_a_type_is_for_an_object_type_of_the_schema() {
    let notes = Notes::default();
    let schema = read(&format!("{SCHEMA} enum Color {{ RED }} scalar Date input Filter {{ a: Int }}"));
    let others = ["Node", "Any", "Color", "Date", "Filter", "String", "__Schema", "__TypeKind"];
    for ty in others.map(|name| type_id(&schema, name)).into_iter().chain([type_id(&larger(), "T99")]) {
        for rule in [signed_in("any", &notes), about::<User>()] {
            // Nothing else of the map is there, so that is said as well.
            let mut map = KernelMap::builder(schema.clone());
            map.type_rule(ty, rule);
            let errors = map.build().err().expect("nothing has rows");
            assert_eq!(errors[0].message(), "a rule is given for something that is not an object type of the schema");
            assert!(!errors[1..].iter().any(|error| error.message().contains("rule")), "{errors}");
        }
    }
}

#[test]
fn a_rule_of_a_field_is_for_a_field_of_an_object_type_of_the_schema() {
    let notes = Notes::default();
    let schema = code(&notes).schema().clone();
    let meta = [MetaField::Typename, MetaField::Schema, MetaField::Type].map(|field| schema.meta_field(field).id());
    let others = [field_id(&schema, "Node.id"), field_id(&schema, "__Schema.types"), field_id(&schema, "__Type.name"), field_id(&larger(), "T99.a")];
    for field in others.into_iter().chain(meta) {
        let mut map = code(&notes);
        map.field_rule(field, signed_in("any", &notes)).field_rule(field, about::<User>());
        refused(map, &["a rule is given for something that is not a field of an object type of the schema"; 2]);
    }
}

/// A rule about an object is about the rows of the type that it is for, or whose field it is for. One
/// about the request is for any.
#[test]
fn a_rule_asks_about_the_rows_of_its_type() {
    let notes = Notes::default();
    let (user, book, root) = (type_name::<User>(), type_name::<Book>(), type_name::<Root>());
    let message = |what: &str, asks: &str, ty: &str, rows: &str| format!("a rule of {what} asks about rows of type `{asks}`, and `{ty}` has rows of type `{rows}`");

    let mut map = code(&notes);
    type_rule(&mut map, "User", about::<Book>());
    refused(map, &[&message("type `User`", book, "User", user)]);
    let mut map = code(&notes);
    field_rule(&mut map, "User.email", about::<Root>());
    refused(map, &[&message("field `User.email`", root, "User", user)]);

    // Everything that is wrong, type by type, and nothing of what is right beside it.
    let mut map = code(&notes);
    for rule in [signed_in("any", &notes), about::<User>(), about::<Book>()] {
        field_rule(&mut map, "Book.title", rule);
    }
    for rule in [about::<Book>(), about::<Root>(), signed_in("any", &notes)] {
        type_rule(&mut map, "Book", rule);
    }
    type_rule(&mut map, "Query", about::<User>());
    field_rule(&mut map, "Subscription.count", about::<User>());
    let expected = [
        message("type `Query`", user, "Query", root),
        message("field `Subscription.count`", user, "Subscription", root),
        message("type `Book`", root, "Book", book),
        message("field `Book.title`", user, "Book", book),
    ];
    refused(map, &expected.each_ref().map(String::as_str));

    let mut map = code(&notes);
    for (name, rule) in [("User", about::<User>()), ("Query", about::<Root>()), ("User", signed_in("any", &notes))] {
        type_rule(&mut map, name, rule);
    }
    for (path, rule) in [("User.email", about::<User>()), ("Mutation.count", about::<Root>()), ("Book.title", signed_in("any", &notes))] {
        field_rule(&mut map, path, rule);
    }
    assert!(map.build().is_ok());
}

/// The rows may be said after the rule. Where they are never said, that is what is wrong.
#[test]
fn a_rule_may_come_before_the_rows_of_its_type() {
    let schema = read("type Query { a: Int }");
    let (ty, field) = (type_id(&schema, "Query"), field_id(&schema, "Query.a"));
    let map = || {
        let mut map = KernelMap::builder(schema.clone());
        map.type_rule(ty, about::<User>()).field_rule(field, about::<User>());
        map.pure(field, Resolver::<User> { name: "a", notes: Notes::default(), resolve: Box::new(|_, _, out| out.null()) });
        map
    };
    refused(map(), &["type `Query` is given no rows"]);
    let mut right = map();
    right.rows::<User>(ty);
    assert!(right.build().is_ok());
    let mut wrong = map();
    wrong.rows::<Root>(ty);
    let Err(errors) = wrong.build() else { panic!("the rules and the kernel are about other rows") };
    assert_eq!(errors.iter().filter(|error| error.message().starts_with("a rule of ")).count(), 2, "{errors}");
}

/// What a layer above finds to be wrong is among the errors of the map, which is not built for that alone.
#[test]
fn a_map_is_refused_for_what_its_caller_says() {
    let notes = Notes::default();
    let mut map = code(&notes);
    map.refuse("the code is not right").refuse(String::from("nor is this"));
    refused(map, &["the code is not right", "nor is this"]);
    let mut map = code(&notes);
    let node = type_id(map.schema(), "Node");
    map.refuse("first").type_rule(node, about::<User>()).refuse("last");
    refused(map, &["first", "a rule is given for something that is not an object type of the schema", "last"]);
}

// ---- A rule about the request that stands before a type ---------------------------------

const SIGN_IN: &str = "Denied: sign in first";

/// It is asked before every field that returns the type: the field's kernel is not called, and the field
/// is null as a whole, with one error, where it is a list too.
#[test]
fn a_field_of_a_type_that_a_request_may_not_see_is_not_resolved() {
    let kit = Kit::of_type("User", |notes| signed_in("signed in", notes));
    let (stranger, known) = (viewer(1, false), viewer(1, true));
    for (document, data, path) in [
        ("{ me { id } }", r#"{"me":null}"#, r#"["me"]"#),
        ("{ me { __typename } }", r#"{"me":null}"#, r#"["me"]"#),
        ("{ users { id } }", r#"{"users":null}"#, r#"["users"]"#),
        ("{ all { id } }", "null", r#"["all"]"#),
        ("{ slow { id } }", r#"{"slow":null}"#, r#"["slow"]"#),
        ("mutation { rename { id } }", r#"{"rename":null}"#, r#"["rename"]"#),
    ] {
        kit.answers(document, &stranger, data, &[&format!("{SIGN_IN} @ {path}")], &["signed in"]);
        assert_eq!(kit.response(document, &stranger).spent, 0);
    }
    // At a yes it is asked about each object too.
    kit.answers("{ me { id } }", &known, r#"{"me":{"id":1}}"#, &[], &["signed in", "Query.me", "signed in", "User.id"]);
    kit.answers(
        "{ users { __typename } }",
        &known,
        r#"{"users":[{"__typename":"User"},{"__typename":"User"},{"__typename":"User"}]}"#,
        &[],
        &["signed in", "Query.users", "signed in", "signed in", "signed in"],
    );
    assert_eq!(kit.response("{ slow { id } }", &known).spent, 7);
    // Nobody is asked for what does not return it.
    kit.answers("{ count book { title } }", &stranger, r#"{"count":1,"book":{"title":"a title"}}"#, &[], &["Query.count", "Query.book", "Book.title"]);
}

/// Each selection of a field is a field of the response, and asks for itself.
#[test]
fn each_field_of_the_type_asks() {
    let kit = Kit::of_type("User", |notes| signed_in("signed in", notes));
    let errors = ["me", "again"].map(|key| format!(r#"{SIGN_IN} @ ["{key}"]"#));
    kit.answers("{ me { id } again: me { id } ... { me { email } } }", &viewer(1, false), r#"{"me":null,"again":null}"#, &errors.each_ref().map(String::as_str), &["signed in"; 2]);
}

/// What an interface or a union will turn out to be is not known before its kernel has said it. So that
/// is called, and the object is kept back when it arrives.
#[test]
fn an_object_of_an_abstract_type_is_kept_back_when_it_arrives() {
    let kit = Kit::of_type("User", |notes| signed_in("signed in", notes));
    let (stranger, known) = (viewer(1, false), viewer(1, true));
    kit.answers("{ node { __typename id } }", &stranger, r#"{"node":null}"#, &[&format!(r#"{SIGN_IN} @ ["node"]"#)], &["Query.node", "signed in"]);
    let errors = [0, 2].map(|item| format!(r#"{SIGN_IN} @ ["nodes",{item}]"#));
    kit.answers(
        "{ nodes { __typename id } }",
        &stranger,
        r#"{"nodes":[null,{"__typename":"Book","id":50},null]}"#,
        &errors.each_ref().map(String::as_str),
        &["Query.nodes", "signed in", "Book.id", "signed in"],
    );
    // The first that is lost takes the list, where it has no nulls.
    let ran = &["Query.any", "signed in"];
    kit.answers("{ any { ... on Book { title } ... on User { email } } }", &stranger, r#"{"any":null}"#, &[&format!(r#"{SIGN_IN} @ ["any",0]"#)], ran);
    kit.answers("{ any { ... on Book { title } } }", &known, r#"{"any":[{},{"title":"a title"},{}]}"#, &[], &["Query.any", "signed in", "Book.title", "signed in"]);
}

/// Where one rule stands before every type that a field can return, whatever that turns out to be it will
/// say the same. So the field is not resolved.
#[test]
fn a_rule_of_every_type_of_an_interface_is_asked_before_its_fields() {
    let kit = Kit::new(|map, notes| {
        let rule = signed_in("signed in", notes);
        type_rule(map, "User", rule.clone());
        // What one of them has besides is that one's own.
        type_rule(map, "Book", signed_in("of a book", notes));
        type_rule(map, "Book", rule);
    });
    let (stranger, known) = (viewer(1, false), viewer(1, true));
    for (document, data, path) in [
        ("{ node { id } }", r#"{"node":null}"#, r#"["node"]"#),
        ("{ nodes { __typename } }", r#"{"nodes":null}"#, r#"["nodes"]"#),
        ("{ any { __typename } }", r#"{"any":null}"#, r#"["any"]"#),
    ] {
        kit.answers(document, &stranger, data, &[&format!("{SIGN_IN} @ {path}")], &["signed in"]);
    }
    let ran = ["signed in", "Query.nodes", "signed in", "User.id", "of a book", "signed in", "Book.id", "signed in", "User.id"];
    kit.answers("{ nodes { id } }", &known, r#"{"nodes":[{"id":1},{"id":50},{"id":2}]}"#, &[], &ran);

    // Two rules may say the same, and nobody knows that they do.
    let kit = Kit::new(|map, notes| {
        type_rule(map, "User", signed_in("of a user", notes));
        type_rule(map, "Book", signed_in("of a book", notes));
    });
    kit.answers("{ node { id } }", &stranger, r#"{"node":null}"#, &[&format!(r#"{SIGN_IN} @ ["node"]"#)], &["Query.node", "of a user"]);
}

/// No object is of a type that has no code yet, so it does not matter that it has no rule.
#[test]
fn a_type_without_code_does_not_keep_a_rule_from_being_asked_early() {
    let schema = read("type Query { node: Node } interface Node { id: Int } type User implements Node { id: Int } type Later implements Node { id: Int }");
    let notes = Notes::default();
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(type_id(&schema, "Query")).rows::<User>(type_id(&schema, "User"));
    map.pure(field_id(&schema, "Query.node"), Resolver::<Root> { name: "Query.node", notes: notes.clone(), resolve: Box::new(|_, _, out| out.one(&USERS[0])) });
    map.pure(field_id(&schema, "User.id"), Resolver::<User> { name: "User.id", notes: notes.clone(), resolve: Box::new(|user, _, out| out.leaf(|sink| sink.int(user.id))) });
    map.missing(field_id(&schema, "Later.id"));
    type_rule(&mut map, "User", signed_in("signed in", &notes));
    let service = Service::builder(map.build().unwrap_or_else(|errors| panic!("{errors}"))).query(Root).build().unwrap();
    let kit = Kit { service, notes };
    kit.answers("{ node { id } }", &viewer(1, false), r#"{"node":null}"#, &[&format!(r#"{SIGN_IN} @ ["node"]"#)], &["signed in"]);
    kit.answers("{ node { id } }", &viewer(1, true), r#"{"node":{"id":1}}"#, &[], &["signed in", "Query.node", "signed in", "User.id"]);
}

// ---- A rule about the object, and rules of fields ---------------------------------------

#[test]
fn a_type_is_kept_back_object_by_object() {
    let kit = Kit::of_type("User", |notes| own("own", notes));
    let second = viewer(2, true);
    let foreign = |id: i64, path: &str| format!("Denied: {id} is somebody else @ {path}");
    kit.answers("{ me { __typename } }", &second, r#"{"me":null}"#, &[&foreign(1, r#"["me"]"#)], &["Query.me", "own 1"]);
    kit.answers(
        "{ users { email best { id } } }",
        &second,
        r#"{"users":[null,{"email":"2@example.com","best":null},null]}"#,
        &[&foreign(1, r#"["users",0]"#), &foreign(3, r#"["users",1,"best"]"#), &foreign(3, r#"["users",2]"#)],
        &["Query.users", "own 1", "own 2", "User.email", "User.best", "own 3", "own 3"],
    );
    kit.answers("{ nodes { id } }", &second, r#"{"nodes":[null,{"id":50},{"id":2}]}"#, &[&foreign(1, r#"["nodes",0]"#)], &["Query.nodes", "own 1", "Book.id", "own 2", "User.id"]);
}

#[test]
fn a_rule_of_a_field_is_about_the_request_or_the_object() {
    let kit = Kit::of_field("User.email", |notes| own("own", notes));
    let errors = [1, 3].map(|id| format!(r#"Denied: {id} is somebody else @ ["users",{},"email"]"#, id - 1));
    kit.answers(
        "{ users { email id } }",
        &viewer(2, true),
        r#"{"users":[{"email":null,"id":1},{"email":"2@example.com","id":2},{"email":null,"id":3}]}"#,
        &errors.each_ref().map(String::as_str),
        &["Query.users", "own 1", "User.id", "own 2", "User.email", "User.id", "own 3", "User.id"],
    );
    // It holds through an interface, and for its own type alone.
    kit.answers(
        "{ nodes { id ... on User { email } } }",
        &viewer(2, true),
        r#"{"nodes":[{"id":1,"email":null},{"id":50},{"id":2,"email":"2@example.com"}]}"#,
        &[r#"Denied: 1 is somebody else @ ["nodes",0,"email"]"#],
        &["Query.nodes", "User.id", "own 1", "Book.id", "User.id", "own 2", "User.email"],
    );

    let kit = Kit::of_field("User.email", |notes| signed_in("signed in", notes));
    let errors = [0, 1, 2].map(|user| format!(r#"{SIGN_IN} @ ["users",{user},"email"]"#));
    kit.answers(
        "{ users { email } }",
        &viewer(1, false),
        r#"{"users":[{"email":null},{"email":null},{"email":null}]}"#,
        &errors.each_ref().map(String::as_str),
        &["Query.users", "signed in"],
    );

    let kit = Kit::of_field("Mutation.count", |notes| signed_in("signed in", notes));
    kit.answers(
        "mutation { count rename { id } }",
        &viewer(1, false),
        r#"{"count":null,"rename":{"id":1}}"#,
        &[&format!(r#"{SIGN_IN} @ ["count"]"#)],
        &["signed in", "Mutation.rename", "User.id"],
    );
}

/// The rules of a field come before those of the type that it returns, and among each the order is that in
/// which they were given. Those about the request come first. The first that says no is the one that is
/// told.
#[test]
fn the_rules_of_a_field_come_before_those_of_its_type() {
    let kit = Kit::new(|map, notes| {
        type_rule(map, "User", own("type own", notes));
        type_rule(map, "User", signed_in("type signed in", notes));
        field_rule(map, "User.best", own("field own", notes));
        field_rule(map, "User.best", signed_in("field signed in", notes));
    });
    let me = ["type signed in", "Query.me", "type own 1", "type signed in"];
    let all = [&me[..], &["field signed in", "type signed in", "field own 1", "User.best", "type own 2"]].concat();
    kit.answers("{ me { best { id } } }", &viewer(1, true), r#"{"me":{"best":null}}"#, &[r#"Denied: 2 is somebody else @ ["me","best"]"#], &all);
    kit.answers("{ me { best { id } } }", &viewer(1, false), r#"{"me":null}"#, &[&format!(r#"{SIGN_IN} @ ["me"]"#)], &["type signed in"]);
    kit.answers("{ me { best { id } } }", &viewer(2, true), r#"{"me":null}"#, &[r#"Denied: 1 is somebody else @ ["me"]"#], &me[..3]);
}

/// What a rule failed with is kept for the layer that writes the response, and a request that is told no
/// is not told what is wrong with its arguments.
#[test]
fn a_no_is_told_before_what_is_wrong_with_the_arguments() {
    let kit = Kit::of_field("Query.count", |notes| signed_in("signed in", notes));
    let document = "query ($of: Int = 2) { count(of: $of) }";
    let run = |context: &Context| {
        kit.notes.take();
        let reply = block_on(kit.service.execute(document, None, Some(r#"{"of": null}"#), Request::new(context)));
        let Reply::Answered(response) = reply else { panic!("this is refused: {reply:?}") };
        (response, kit.notes.take())
    };
    let (response, ran) = run(&viewer(1, false));
    assert_eq!((listed(&response), ran), (vec![format!(r#"{SIGN_IN} @ ["count"]"#)], vec!["signed in".to_owned()]));
    assert_eq!(response.errors[0].source::<Code>(), Some(&Code::SignIn));
    let (response, ran) = run(&viewer(1, true));
    assert_eq!((response.errors[0].kind, ran), (ErrorKind::Failed, vec!["signed in".to_owned()]));
    assert!(response.errors[0].message.contains("variable `$of` is null"), "{:?}", response.errors);
}

#[test]
fn a_field_that_is_left_out_asks_nothing() {
    let kit = Kit::of_type("User", |notes| signed_in("signed in", notes));
    let document = "query ($with: Boolean!) { count me @include(if: $with) { id } }";
    for (with, data, ran) in [("true", r#"{"count":1,"me":null}"#, &["signed in"][..]), ("false", r#"{"count":1}"#, &[])] {
        kit.notes.take();
        let context = viewer(1, false);
        let reply = block_on(kit.service.execute(document, None, Some(&format!(r#"{{"with": {with}}}"#)), Request::new(&context)));
        let Reply::Answered(response) = reply else { panic!("this is refused: {reply:?}") };
        assert_eq!(std::str::from_utf8(&response.data).unwrap(), data);
        // The writer comes to each in its turn.
        let others: Vec<String> = kit.notes.take().into_iter().filter(|note| note != "Query.count").collect();
        assert_eq!(others, ran);
    }
}

/// A field that nothing resolves yet has its rules too: who may not see it is told so, and not that it is
/// not there.
#[test]
fn a_missing_field_has_its_rules() {
    let schema = read("type Query { a: Int later: Later } type Later { b: Int }");
    let (notes, query) = (Notes::default(), type_id(&schema, "Query"));
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(query).pure(field_id(&schema, "Query.a"), Resolver::<Root> { name: "a", notes: notes.clone(), resolve: Box::new(|_, _, out| out.null()) });
    map.missing(field_id(&schema, "Query.later")).missing(field_id(&schema, "Later.b"));
    map.type_rule(type_id(&schema, "Later"), signed_in("signed in", &notes));
    let service = Service::builder(map.build().unwrap_or_else(|errors| panic!("{errors}"))).query(Root).build().unwrap();
    let kit = Kit { service, notes };
    kit.answers("{ later { b } }", &viewer(1, false), r#"{"later":null}"#, &[&format!(r#"{SIGN_IN} @ ["later"]"#)], &["signed in"]);
    kit.answers("{ later { b } }", &viewer(1, true), r#"{"later":null}"#, &[r#"Mistake: nothing resolves `Query.later` yet @ ["later"]"#], &["signed in"]);
}

// ---- Introspection ----------------------------------------------------------------------

/// What the schema says of itself is no object of the type: who may not see a user may read that there
/// are users. The name of the type at an object is a field of that object.
#[test]
fn introspection_goes_on_beside_rules() {
    let kit = Kit::new(|map, notes| {
        type_rule(map, "User", signed_in("signed in", notes));
        type_rule(map, "User", own("own", notes));
        field_rule(map, "User.email", own("own email", notes));
    });
    let stranger = viewer(7, false);
    kit.answers(
        r#"{ __typename __type(name: "User") { name fields { name type { name } } } }"#,
        &stranger,
        r#"{"__typename":"Query","__type":{"name":"User","fields":[{"name":"id","type":{"name":"Int"}},{"name":"email","type":{"name":"String"}},{"name":"best","type":{"name":"User"}}]}}"#,
        &[],
        &[],
    );
    kit.answers(
        "{ __schema { queryType { name } } me { __typename } }",
        &stranger,
        r#"{"__schema":{"queryType":{"name":"Query"}},"me":null}"#,
        &[&format!(r#"{SIGN_IN} @ ["me"]"#)],
        &["signed in"],
    );
    kit.answers("{ me { __typename } }", &viewer(1, true), r#"{"me":{"__typename":"User"}}"#, &[], &["signed in", "Query.me", "signed in", "own 1"]);
}

// ---- The types that operations start at -------------------------------------------------

/// Nothing runs, and there are no data.
#[test]
fn a_rule_of_the_type_that_an_operation_starts_at() {
    let none = &[&*format!("{SIGN_IN} @ []")];
    let (stranger, known) = (viewer(1, false), viewer(1, true));
    let kit = Kit::of_type("Query", |notes| signed_in("signed in", notes));
    for document in ["{ me { id } count }", "{ slow { id } }", "{ __typename }", "{ __schema { queryType { name } } }"] {
        kit.answers(document, &stranger, "null", none, &["signed in"]);
    }
    kit.answers("{ count }", &known, r#"{"count":1}"#, &[], &["signed in", "Query.count"]);
    // A field that leads back to it is one that returns the type.
    kit.answers("{ itself { count } }", &known, r#"{"itself":{"count":1}}"#, &[], &["signed in", "signed in", "Query.itself", "signed in", "Query.count"]);
    // Mutations start at another.
    kit.answers("mutation { count }", &stranger, r#"{"count":1}"#, &[], &["Mutation.count"]);

    let kit = Kit::of_type("Mutation", |notes| signed_in("signed in", notes));
    kit.answers("mutation { count rename { id } }", &stranger, "null", none, &["signed in"]);
    kit.answers("mutation { count rename { id } }", &known, r#"{"count":1,"rename":{"id":1}}"#, &[], &["signed in", "Mutation.count", "Mutation.rename", "User.id"]);
    kit.answers("{ count }", &stranger, r#"{"count":1}"#, &[], &["Query.count"]);

    // One about the object, which is the service's own.
    for name in ["Query", "Mutation"] {
        let kit = Kit::of_type(name, |notes| RuleKernel::object(About::<Root>("closed", notes.clone(), |_| Err("closed for today".into()))));
        let document = if name == "Query" { "{ count }" } else { "mutation { count }" };
        kit.answers(document, &known, "null", &["Denied: closed for today @ []"], &["closed"]);
    }
}

// ---- Subscriptions ----------------------------------------------------------------------

#[track_caller]
fn refusal(kit: &Kit, document: &str, context: &Context) -> Refusal {
    match block_on(kit.service.subscribe(document, None, None, Request::new(context))) {
        Ok(_) => panic!("this is not refused: {document}"),
        Err(refusal) => refusal,
    }
}

/// A rule of the subscription's field, of the type that it returns, and of the type that subscriptions
/// start at: each refuses the subscription, at the field, and nothing is opened. What it failed with is
/// kept, so that a client's program is told as much as of any field.
#[test]
fn a_subscription_that_is_told_no_is_not_opened() {
    let (stranger, document) = (viewer(1, false), "subscription { user { id } }");
    let closed = |notes: &Notes| RuleKernel::object(About::<Root>("signed in", notes.clone(), |_| Err(Code::SignIn.into())));
    let kits = [
        (Kit::of_field("Subscription.user", |notes| signed_in("signed in", notes)), r#"["user"]"#),
        (Kit::of_field("Subscription.user", closed), r#"["user"]"#),
        (Kit::of_type("User", |notes| signed_in("signed in", notes)), r#"["user"]"#),
        (Kit::of_type("Subscription", |notes| signed_in("signed in", notes)), "[]"),
        (Kit::of_type("Subscription", closed), "[]"),
    ];
    for (kit, path) in kits {
        let refusal = refusal(&kit, document, &stranger);
        assert_eq!(kit.notes.take(), ["signed in"]);
        assert_eq!((refusal.step, refusal.errors.to_string().as_str()), (Step::Source, "sign in first, at line 1, column 16"));
        let failure = refusal.errors[0].failure().expect("it is the engine's");
        assert_eq!((failure.kind, failure.source::<Code>(), failure.path_json().as_str()), (ErrorKind::Denied, Some(&Code::SignIn), path));
        let extensions = |error: &manifold_engine::Error| {
            let code = error.source::<Code>().filter(|_| error.kind == ErrorKind::Denied)?;
            Some(Value::Object(vec![("code".into(), Value::String(format!("{code:?}").into()))]))
        };
        let text = String::from_utf8(Reply::Refused(refusal).to_json_with(&extensions, None)).unwrap();
        assert_eq!(text, r#"{"errors":[{"message":"sign in first","locations":[{"line":1,"column":16}],"extensions":{"code":"SignIn"}}]}"#);
    }
    // Another subscription is not touched by the rules of this one.
    let kit = Kit::of_field("Subscription.user", |notes| signed_in("signed in", notes));
    assert!(block_on(kit.service.subscribe("subscription { count }", None, None, Request::new(&stranger))).is_ok());
    assert_eq!(kit.notes.take(), ["a source"]);
}

/// Who may hear it is asked again for each event, since it may have changed. An event that is told no is
/// answered with that, and the subscription goes on.
#[test]
fn a_subscription_asks_again_for_each_event() {
    let document = "subscription { user { id } }";
    let of = |ty: &str| Kit::of_type(ty, |notes| signed_in("signed in", notes));
    // With what is asked about one event: before the field, and about its object.
    let kits = [
        (Kit::of_field("Subscription.user", |notes| signed_in("signed in", notes)), r#"["user"]"#, &["signed in", "Subscription.user", "User.id"][..]),
        (of("User"), r#"["user"]"#, &["signed in", "Subscription.user", "signed in", "User.id"]),
        (of("Subscription"), "[]", &["signed in", "Subscription.user", "User.id"]),
    ];
    for (kit, path, ran) in kits {
        let context = viewer(1, true);
        let mut subscription = block_on(kit.service.subscribe(document, None, None, Request::new(&context))).unwrap_or_else(|refusal| panic!("{refusal:?}"));
        assert_eq!(kit.notes.take(), ["signed in", "a source"]);
        for (number, signed_in) in [true, false, true].into_iter().enumerate() {
            context.get::<Viewer>().unwrap().signed_in.store(signed_in, SeqCst);
            let Some(Reply::Answered(response)) = block_on(subscription.next()) else { panic!("there are three events") };
            let data = String::from_utf8(response.data.clone()).unwrap();
            if signed_in {
                assert_eq!((data, listed(&response)), (format!(r#"{{"user":{{"id":{}}}}}"#, number + 1), vec![]));
                assert_eq!(kit.notes.take(), ran);
            } else {
                let none = if path == "[]" { "null" } else { r#"{"user":null}"# };
                assert_eq!((data.as_str(), listed(&response)), (none, vec![format!("{SIGN_IN} @ {path}")]));
                assert_eq!(response.errors[0].source::<Code>(), Some(&Code::SignIn));
                assert_eq!(kit.notes.take(), ["signed in"]);
            }
        }
        assert!(block_on(subscription.next()).is_none());
    }
}

/// An object is not there when a subscription is opened, so a rule about it is asked when an event brings
/// it.
#[test]
fn a_subscription_asks_about_the_object_of_each_event() {
    let kit = Kit::of_type("User", |notes| own("own", notes));
    let context = viewer(2, true);
    let mut subscription = block_on(kit.service.subscribe("subscription { user { id } }", None, None, Request::new(&context))).unwrap_or_else(|refusal| panic!("{refusal:?}"));
    assert_eq!(kit.notes.take(), ["a source"]);
    let replies: Vec<String> = std::iter::from_fn(|| block_on(subscription.next())).map(|reply| written(&reply)).collect();
    let foreign = |id: i64| format!(r#"{{"errors":[{{"message":"{id} is somebody else","locations":[{{"line":1,"column":16}}],"path":["user"]}}],"data":{{"user":null}}}}"#);
    assert_eq!(replies, [foreign(1), r#"{"data":{"user":{"id":2}}}"#.to_owned(), foreign(3)]);
    assert_eq!(kit.notes.take(), ["Subscription.user", "own 1", "Subscription.user", "own 2", "User.id", "Subscription.user", "own 3"]);
}

// ---- What rules need --------------------------------------------------------------------

/// A context value that only a rule takes is named with the others, once, and by whom it is needed is said
/// when a request without it is run.
#[test]
fn a_service_says_what_its_rules_need() {
    let viewer_is_lacking = format!("the context has no context value of type `{}`", type_name::<Viewer>());
    type Add = fn(&mut KernelMapBuilder, &Notes);
    let cases: [(Add, &str, &str); 4] = [
        (|map, notes| type_rule(map, "User", own("own", notes)), "{ me { id } }", "a rule about `rules::User`"),
        (|map, notes| type_rule(map, "User", signed_in("signed in", notes)), "{ me { id } }", "a rule about `rules::User`"),
        (|map, notes| field_rule(map, "User.email", own("own", notes)), "{ me { email } }", "field `email`"),
        (|map, notes| field_rule(map, "User.email", signed_in("signed in", notes)), "{ me { email } }", "field `email`"),
    ];
    for (add, document, by) in cases {
        let kit = Kit::new(add);
        assert_eq!(kit.service.lacking(&Context::new()), [viewer_is_lacking.as_str()]);
        assert_eq!(kit.service.lacking(&viewer(1, true)), [""; 0]);
        assert_eq!(kit.service.kernels().lacking(&Context::new()), [viewer_is_lacking.as_str()]);
        // The kernels by themselves know nothing of it.
        assert_eq!(kit.service.kernels().kernels().lacking(&Context::new()), [""; 0]);

        let run = || block_on(kit.service.execute(document, None, None, Request::default()));
        let panic = catch_unwind(AssertUnwindSafe(run)).expect_err("the request lacks the viewer");
        let message = format!("the request has no context value of type `{}`, which {by} needs", type_name::<Viewer>());
        assert_eq!(*panic.downcast::<String>().unwrap(), message);
        assert_eq!(kit.notes.take(), [""; 0]);
        // What does not select it lacks nothing.
        kit.answers("{ count }", &Context::new(), r#"{"count":1}"#, &[], &["Query.count"]);
    }
    let kit = Kit::new(|map, notes| {
        type_rule(map, "User", own("own", notes));
        type_rule(map, "User", signed_in("signed in", notes));
        field_rule(map, "User.email", own("own", notes));
    });
    assert_eq!(kit.service.lacking(&Context::new()), [viewer_is_lacking]);
}

/// What kernels need comes first, and what both need is said once.
#[test]
fn what_kernels_and_rules_need_is_said_together() {
    struct Clock;
    struct NeedsClock;
    impl PureKernel for NeedsClock {
        fn row_type(&self) -> RowType {
            RowType::of::<Root>()
        }

        fn describe(&self, manifest: &mut Manifest) {
            manifest.context::<Clock>();
        }

        fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
            out.null()
        }
    }
    impl RequestRule for NeedsClock {
        fn describe(&self, manifest: &mut Manifest) {
            manifest.context::<Clock>();
        }

        fn ask(&self, _: &Context) -> Result<(), Failure> {
            Ok(())
        }
    }
    let schema = read("type Query { a: Int }");
    let (query, a) = (type_id(&schema, "Query"), field_id(&schema, "Query.a"));
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(query).pure(a, NeedsClock);
    map.type_rule(query, signed_in("signed in", &Notes::default())).type_rule(query, RuleKernel::request(NeedsClock)).field_rule(a, RuleKernel::request(NeedsClock));
    let map = map.build().unwrap_or_else(|errors| panic!("{errors}"));
    let lacks = [type_name::<Clock>(), type_name::<Viewer>()].map(|name| format!("the context has no context value of type `{name}`"));
    assert_eq!(map.lacking(&Context::new()), lacks);
    assert_eq!(map.lacking(&Context::new().with(Clock)), lacks[1..]);
    assert_eq!(map.lacking(&viewer(1, true)), lacks[..1]);
}

/// A subscription is not opened for a request that lacks what a rule needs.
#[test]
fn a_subscription_that_lacks_what_a_rule_needs_panics_before_it_opens() {
    for kit in [Kit::of_type("User", |notes| own("own", notes)), Kit::of_field("Subscription.user", |notes| signed_in("signed in", notes))] {
        let run = || block_on(kit.service.subscribe("subscription { user { id } }", None, None, Request::default())).is_ok();
        let panic = catch_unwind(AssertUnwindSafe(run)).expect_err("the request lacks the viewer");
        assert!(panic.downcast::<String>().unwrap().starts_with(&format!("the request has no context value of type `{}`", type_name::<Viewer>())));
        assert_eq!(kit.notes.take(), [""; 0]);
    }
}

// ---- One plan for all -------------------------------------------------------------------

/// A plan is kept for the next who sends the document, and has the rules in it and no answers. So it does
/// not matter who came first.
#[test]
fn one_plan_serves_callers_with_different_answers() {
    let of_type = |rule: fn(&'static str, &Notes) -> RuleKernel| Kit::of_type("User", move |notes| rule("type", notes));
    let of_field = |rule: fn(&'static str, &Notes) -> RuleKernel| Kit::of_field("Query.me", move |notes| rule("field", notes));
    let document = "{ me { id } }";
    let (yes, no) = (viewer(1, true), viewer(2, false));
    for (make, told) in
        [(Box::new(|| of_type(signed_in)) as Box<dyn Fn() -> Kit>, "sign in first"), (Box::new(|| of_type(own)), "1 is somebody else"), (Box::new(|| of_field(signed_in)), "sign in first")]
    {
        for order in [[true, false, true], [false, true, false]] {
            let kit = make();
            let plan = kit.service.prepare(document, None).unwrap();
            for allowed in order {
                let response = kit.response(document, if allowed { &yes } else { &no });
                let data = String::from_utf8(response.data.clone()).unwrap();
                match allowed {
                    true => assert_eq!((data.as_str(), listed(&response)), (r#"{"me":{"id":1}}"#, vec![])),
                    false => assert_eq!((data.as_str(), listed(&response)), (r#"{"me":null}"#, vec![format!(r#"Denied: {told} @ ["me"]"#)])),
                }
                assert!(Arc::ptr_eq(&plan, &kit.service.prepare(document, None).unwrap()));
            }
        }
    }
}

// ---- Arguments of something else than a field -------------------------------------------

#[test]
fn arguments_are_collected_from_names_and_values() {
    let given = [("role", Value::Enum("ADMIN".into())), ("most", Value::Int("3".into())), ("note", Value::Null)];
    let set: ArgumentSet = given.iter().map(|(name, value)| (Box::from(*name), value.clone())).collect();
    for (name, value) in &given {
        assert_eq!(set.get(name), Some(value));
    }
    assert_eq!(set.get("other"), None);
    assert_eq!(set.iter().collect::<Vec<_>>(), given.iter().map(|(name, value)| (*name, value)).collect::<Vec<_>>());
    let none: ArgumentSet = std::iter::empty().collect();
    assert_eq!((none.get("role"), none.iter().count()), (None, 0));
}
