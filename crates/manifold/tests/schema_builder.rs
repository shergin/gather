//! `SchemaBuilder`: the schema it builds, the service that answers for it, the arguments of
//! its fields, and what it refuses to build.

mod schema_kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use manifold::data::TypeKind;
use manifold::engine::Object as Row;
use manifold::*;
use schema_kit::*;

struct Query {
    users: Vec<User>,
}

struct User {
    id: i64,
    name: String,
    posts: Vec<Post>,
}

struct Post {
    title: String,
}

fn user(id: i64, name: &str, titles: &[&str]) -> User {
    User { id, name: name.into(), posts: titles.iter().map(|title| Post { title: (*title).into() }).collect() }
}

/// Ada with two posts, Bob with none, Cyd with one.
fn blog() -> Query {
    Query { users: vec![user(1, "ada", &["notes", "looms"]), user(2, "bob", &[]), user(3, "cyd", &["tides"])] }
}

fn users(query: &Query) -> &[User] {
    &query.users
}

/// A schema with the type `Query` and nothing on it, for a test that adds what it is about.
fn bare() -> (SchemaBuilder, Type<Object<Query>>) {
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    (b, query)
}

/// `Query { users: [User!]! }`, where a user has an `id`.
fn with_users() -> (SchemaBuilder, Type<Object<Query>>, Type<Object<User>>) {
    let (mut b, query) = bare();
    let user = b.object::<User>("User");
    b.field(query, "users", user.non_null().list().non_null(), users);
    b.field(user, "id", ID.non_null(), |user: &User| user.id);
    (b, query, user)
}

// ---- The schema -------------------------------------------------------------------------

/// A row of either of two object types, and which of them it is.
struct Shape {
    object: ObjectId,
    sides: i32,
}

impl Typed for Shape {
    fn object(&self) -> ObjectId {
        self.object
    }
}

struct Window {
    first: i32,
    after: Option<String>,
}

impl Arguments for Window {
    fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        arguments.argument_or("first", INT.non_null(), 10).argument("after", STRING).describe("first", "How many.").describe("after", "Whom to start after.");
    }

    fn read(arguments: &ArgumentSet) -> Result<Window, String> {
        Ok(Window { first: InputType::read(arguments.get("first"))?, after: InputType::read(arguments.get("after"))? })
    }
}

/// Every method that says something of a schema, and everything it can say.
#[test]
fn the_schema_is_what_was_said() {
    let mut b = Schema::builder();
    let (root, change) = (b.object::<Query>("Root"), b.object::<()>("Change"));
    let (user, post) = (b.object::<User>("User"), b.object::<Post>("Post"));
    let (circle, square) = (b.object::<Shape>("Circle"), b.object::<Shape>("Square"));
    let (node, entity) = (b.interface("Node"), b.interface("Entity"));
    let shape = b.interface_of::<Shape>("Shape");
    let (found, drawn) = (b.union("Found"), b.union_of::<Shape>("Drawn"));
    b.member(found, user).member(drawn, circle).member(found, post).member(drawn, square);
    let date = b.scalar("Date");
    let role = b.enumeration("Role", ["ADMIN", "GUEST"]);
    let filter = b.input_object("Filter");
    b.query(root).mutation(change);

    b.describe(user, "Someone.").describe(node, "What has an `id`.").describe(found, "What a search finds.");
    b.describe(date, "A day.").describe(role, "What one may do.").describe(filter, "What to look for.");
    b.implement(entity, node).implement(user, node).implement(user, entity);
    b.implement(circle, shape).implement(square, shape);
    b.input_field(filter, "text", STRING, None)
        .input_field(filter, "roles", role.non_null().list(), Some(Value::List(vec![Value::enumeration("GUEST")])))
        .input_field(filter, "without", filter, None);

    b.declare(node, "id", ID.non_null()).description("Tells it from others.");
    b.declare(entity, "id", ID.non_null());
    b.declare(entity, "posts", post.list()).argument_or("first", INT, 5).describe_argument("first", "At most.").deprecated("Ask the user.");
    b.declare(shape, "sides", INT.non_null());

    b.field(root, "users", user.non_null().list().non_null(), users)
        .argument("active", BOOLEAN)
        .args::<Window>()
        .describe_argument("active", "Only who is here.")
        .describe_argument("first", "How many at most.")
        .description("Everyone.");
    b.field(root, "search", found.non_null().list(), |_: &Query| Vec::<Row<'_>>::new()).argument("filter", filter.non_null()).argument_or("since", date, "1970-01-01");
    b.field(root, "node", node, |_: &Query| None::<Row<'_>>).argument("id", ID.non_null());
    b.field(root, "drawn", drawn.list().non_null().list(), |_: &Query| Vec::<Vec<&Shape>>::new());
    b.field(change, "nothing", BOOLEAN, |_: &()| true);
    b.field(user, "id", ID.non_null(), |user: &User| user.id);
    b.field(user, "name", STRING.non_null(), by_ref(|user: &User| &user.name)).deprecated("Use `id`.").description("What they are called.");
    b.field(user, "posts", post.non_null().list(), by_ref(|user: &User| &user.posts)).argument_or("first", INT, 5).argument_or("tags", STRING.non_null().list().non_null(), vec!["a", "b"]);
    b.field(user, "score", FLOAT, |_: &User| 0.5);
    b.field(post, "title", STRING, by_ref(|post: &Post| &post.title));
    for ty in [circle, square] {
        b.field(ty, "sides", INT.non_null(), |shape: &Shape| shape.sides);
    }
    let expected = r#"
schema {
  query: Root
  mutation: Change
}

type Root {
  """Everyone."""
  users(
    """Only who is here."""
    active: Boolean
    """How many at most."""
    first: Int! = 10
    """Whom to start after."""
    after: String
  ): [User!]!
  search(filter: Filter!, since: Date = "1970-01-01"): [Found!]
  node(id: ID!): Node
  drawn: [[Drawn]!]
}

type Change {
  nothing: Boolean
}

"""Someone."""
type User implements Node & Entity {
  id: ID!
  """What they are called."""
  name: String! @deprecated(reason: "Use `id`.")
  posts(first: Int = 5, tags: [String!]! = ["a", "b"]): [Post!]
  score: Float
}

type Post {
  title: String
}

type Circle implements Shape {
  sides: Int!
}

type Square implements Shape {
  sides: Int!
}

"""What has an `id`."""
interface Node {
  """Tells it from others."""
  id: ID!
}

interface Entity implements Node {
  id: ID!
  posts(
    """At most."""
    first: Int = 5
  ): [Post] @deprecated(reason: "Ask the user.")
}

interface Shape {
  sides: Int!
}

"""What a search finds."""
union Found = User | Post

union Drawn = Circle | Square

"""A day."""
scalar Date

"""What one may do."""
enum Role {
  ADMIN
  GUEST
}

"""What to look for."""
input Filter {
  text: String
  roles: [Role!] = [GUEST]
  without: Filter
}"#;
    assert_eq!(built(b).definition().to_string(), expected.trim_start());
}

#[test]
fn a_handle_says_the_type_it_stands_for() {
    let (mut b, _, user) = with_users();
    let input = b.input_object("In");
    b.input_field(input, "x", INT, None);
    let written = [
        (user.written(), "User"),
        (user.non_null().written(), "User!"),
        (user.non_null().non_null().written(), "User!"),
        (user.non_null().or_null().written(), "User"),
        (user.list().written(), "[User]"),
        (user.non_null().list().written(), "[User!]"),
        (user.non_null().list().non_null().or_null().written(), "[User!]"),
        (user.list().non_null().list().list().non_null().written(), "[[[User]!]]!"),
        (input.non_null().list().written(), "[In!]"),
        (INT.non_null().list().written(), "[Int!]"),
        (FLOAT.written(), "Float"),
        (STRING.written(), "String"),
        (BOOLEAN.written(), "Boolean"),
        (ID.written(), "ID"),
    ];
    assert_eq!(user.non_null().list().id(), user.id());
    let schema = built(b);
    for (ty, expected) in written {
        assert_eq!(schema.definition().written(ty).to_string(), expected);
    }
    assert_eq!(schema.definition().type_named("User").unwrap().id(), user.id());
}

/// Types named `Query` and `Mutation` are where operations start without a word, and any
/// types are where they start if the builder is told.
#[test]
fn operations_start_at_the_types_that_were_named_or_said() {
    let schema = |query: &str, mutation: &str, said: bool| {
        let mut b = Schema::builder();
        let (root, change) = (b.object::<Query>(query), b.object::<()>(mutation));
        b.field(root, "a", INT, |_: &Query| 1);
        b.field(change, "b", INT, |_: &()| 2);
        if said {
            b.query(root).mutation(change);
        }
        serve(built(b).serve().query(blog()).mutation(()))
    };
    for service in [schema("Query", "Mutation", false), schema("Q", "M", true), schema("Mutation", "Query", true)] {
        data(&service, "{ a }", r#"{"a":1}"#);
        data(&service, "mutation { b }", r#"{"b":2}"#);
    }
}

/// What the builder has no word for is said to the schema as data.
#[test]
fn the_schema_as_data_is_open_until_it_is_built() {
    let (mut b, _, user) = with_users();
    let _ = b.data().ty(user.id()).description("Said as data.");
    b.data().description("All of it.");
    let schema = built(b);
    assert_eq!(schema.definition().description(), Some("All of it."));
    assert_eq!(schema.definition().type_named("User").unwrap().description(), Some("Said as data."));
}

/// Descriptions and deprecations reach a client that asks the schema about itself.
#[test]
fn introspection_says_what_the_builder_was_told() {
    let (mut b, query, user) = with_users();
    b.describe(user, "Someone.");
    let old = |_: &Query, Args(window): Args<Window>| window.first + window.after.as_ref().map_or(0, |after| after.len() as i32);
    b.field(query, "old", INT, old).description("The first one.").deprecated("Use `users`.").args::<Window>();
    let service = service(b, blog());
    let document = r#"{
        user: __type(name: "User") { description }
        query: __type(name: "Query") { fields(includeDeprecated: true) { name description isDeprecated deprecationReason args { name description defaultValue } } }
    }"#;
    let expected = concat!(
        r#"{"user":{"description":"Someone."},"query":{"fields":["#,
        r#"{"name":"users","description":null,"isDeprecated":false,"deprecationReason":null,"args":[]},"#,
        r#"{"name":"old","description":"The first one.","isDeprecated":true,"deprecationReason":"Use `users`.","args":["#,
        r#"{"name":"first","description":"How many.","defaultValue":"10"},{"name":"after","description":"Whom to start after.","defaultValue":null}]}]}}"#
    );
    data(&service, document, expected);
    data(&service, r#"{ old more: old(first: 1, after: "abc") }"#, r#"{"old":10,"more":4}"#);
}

// ---- A schema that does not answer for itself -------------------------------------------

/// A service with a field for each kind of operation, after `say` has said more of its schema, and
/// how many times a resolver was called.
fn counted(say: impl FnOnce(&mut SchemaBuilder)) -> (Service, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let called = || {
        let calls = calls.clone();
        move || calls.fetch_add(1, SeqCst)
    };
    let (mut b, query, user) = with_users();
    let (mutation, subscription) = (b.object::<()>("Mutation"), b.object::<()>("Subscription"));
    let (asked, changed, opened) = (called(), called(), called());
    b.field(query, "a", INT, move |_: &Query| {
        asked();
        1
    });
    b.field(mutation, "b", INT, move |(): &()| {
        changed();
        2
    });
    b.subscribe(subscription, "joined", user, move |(): &()| {
        opened();
        EventStream::of([self::user(7, "eve", &[])])
    });
    say(&mut b);
    (serve(built(b).serve().query(blog()).mutation(()).subscription(())), calls)
}

/// Every answer to `document`, or why it is refused: at which step, and every error.
#[track_caller]
fn answers_to(service: &Service, document: &str) -> Result<Vec<String>, (Step, Vec<String>)> {
    match block_on(service.subscribe(document, None, None, Request::default())) {
        Ok(mut subscription) => Ok(std::iter::from_fn(|| block_on(subscription.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()),
        Err(refusal) => Err((refusal.step, refusal.errors.iter().map(|error| error.to_string()).collect())),
    }
}

const ITS_TYPES: &str = "{ a __schema { queryType { name } } }";
const A_TYPE: &str = r#"{ a more: __type(name: "User") { name } }"#;

/// The two fields that ask a schema about itself are refused, at their place, before anything runs:
/// wherever they are in the operation, and beside whatever else it asks for.
#[test]
fn introspection_that_is_turned_off() {
    let (service, calls) = counted(|b| _ = b.introspection(false));
    for (document, field, column) in [
        (ITS_TYPES, "__schema", 5),
        (A_TYPE, "__type", 5),
        ("{ ...F } fragment F on Query { a __schema { types { name } } }", "__schema", 34),
        ("query ($more: Boolean = false) { a __schema @include(if: $more) { __typename } }", "__schema", 36),
    ] {
        let expected = (Step::Planning, vec![format!("field `{field}` is not answered: this schema does not answer for itself, at line 1, column {column}")]);
        assert_eq!(answers_to(&service, document), Err(expected), "{document}");
        let reply = block_on(service.execute(document, None, None, Request::default()));
        assert!(reply.is_refused(), "{document}");
    }
    assert_eq!(calls.load(SeqCst), 0, "a resolver ran for a request that is refused");

    // What is asked beside them is answered where they are not.
    data(&service, "{ a }", r#"{"a":1}"#);
    assert_eq!(calls.load(SeqCst), 1);
    // The schema is the same: whoever has it in hand can read it.
    let (on, _) = counted(|_| ());
    assert_eq!(service.schema().to_string(), on.schema().to_string());
    assert!(service.schema().type_named("__Schema").is_some());
}

/// The name of an object's type is no question about the schema, and clients ask for it everywhere.
#[test]
fn the_name_of_a_type_is_answered_either_way() {
    for on in [false, true] {
        let (service, _) = counted(|b| _ = b.introspection(on));
        data(
            &service,
            "{ __typename users { __typename id } }",
            r#"{"__typename":"Query","users":[{"__typename":"User","id":"1"},{"__typename":"User","id":"2"},{"__typename":"User","id":"3"}]}"#,
        );
        data(&service, "mutation { __typename b }", r#"{"__typename":"Mutation","b":2}"#);
        let joined = r#"{"data":{"joined":{"__typename":"User","id":"7"}}}"#;
        assert_eq!(answers_to(&service, "subscription { joined { __typename id } }"), Ok(vec![joined.to_owned()]));
    }
}

/// A schema answers for itself unless it is told not to, and what it is told last counts.
#[test]
fn introspection_is_on_unless_it_is_turned_off() {
    let told: [(&[bool], bool); 6] = [(&[], true), (&[true], true), (&[false], false), (&[false, true], true), (&[true, false], false), (&[false, false], false)];
    for (said, on) in told {
        let (service, calls) = counted(|b| _ = said.iter().fold(b, |b, answered| b.introspection(*answered)));
        let found = [ITS_TYPES, A_TYPE].map(|document| answers_to(&service, document));
        let expected = [r#"{"data":{"a":1,"__schema":{"queryType":{"name":"Query"}}}}"#, r#"{"data":{"a":1,"more":{"name":"User"}}}"#];
        assert!(found.iter().zip(expected).all(|(found, expected)| if on { *found == Ok(vec![expected.to_owned()]) } else { found.is_err() }), "{said:?}: {found:?}");
        assert_eq!(calls.load(SeqCst), if on { 2 } else { 0 }, "{said:?}");
    }
}

// ---- Resolvers --------------------------------------------------------------------------

/// A context value.
struct Greeting(&'static str);

impl Resource for Greeting {}

/// Every kind of resolver on one type, with what it takes besides its parent.
#[test]
fn a_service_runs_resolvers_of_every_form() {
    async fn shout(user: &User) -> String {
        Pause(2).await;
        user.name.to_uppercase()
    }
    async fn ranks(users: Vec<&User>, ran: &Ranked) -> Vec<i32> {
        ran.0.fetch_add(1, SeqCst);
        (0..users.len() as i32).collect()
    }
    async fn latest(user: &User) -> Option<&Post> {
        user.posts.last()
    }
    fn friend(user: &User, users: Lookup<UserById>) -> Load<UserById> {
        if user.id == 3 { users.none() } else { users.load(user.id + 10) }
    }
    struct Ranked(AtomicUsize);
    impl Resource for Ranked {}

    let (mut b, _, user) = with_users();
    let (post, friend_type) = (b.object::<Post>("Post"), b.object::<<UserById as Loader>::Value>("Friend"));
    b.field(user, "name", STRING.non_null(), by_ref(|user: &User| &user.name));
    b.field(user, "posts", post.non_null().list().non_null(), by_ref(|user: &User| &user.posts));
    b.field(user, "greeting", STRING.non_null(), |user: &User, greeting: &Greeting| format!("{} {}", greeting.0, user.name));
    b.field(user, "shout", STRING.non_null(), shout);
    b.field(user, "rank", INT.non_null(), ranks);
    b.field(user, "latest", post, latest);
    b.field(user, "friend", friend_type, friend);
    b.field(user, "lowered", INT, Resolver::<User, Leaf, _>::kernel(|user: &User| user.id * 2));
    b.field(post, "title", STRING.non_null(), by_ref(|post: &Post| &post.title));
    b.field(friend_type, "name", STRING.non_null(), |friend: &<UserById as Loader>::Value| friend.name.clone());
    let service = service(b, blog());

    let loader = UserById::default();
    let calls = loader.calls.clone();
    let context = Context::new().with(Greeting("hello")).with(Ranked(AtomicUsize::new(0))).with(loader);
    let document = "{ users { name posts { title } greeting shout rank latest { title } friend { name } lowered } }";
    let expected = concat!(
        r#"{"data":{"users":["#,
        r#"{"name":"ada","posts":[{"title":"notes"},{"title":"looms"}],"greeting":"hello ada","shout":"ADA","rank":0,"latest":{"title":"looms"},"friend":{"name":"u11"},"lowered":2},"#,
        r#"{"name":"bob","posts":[],"greeting":"hello bob","shout":"BOB","rank":1,"latest":null,"friend":{"name":"u12"},"lowered":4},"#,
        r#"{"name":"cyd","posts":[{"title":"tides"}],"greeting":"hello cyd","shout":"CYD","rank":2,"latest":{"title":"tides"},"friend":null,"lowered":6}]}}"#
    );
    assert_eq!(ask_with(&service, document, None, Request::new(&context)), expected);
    assert_eq!(calls.get(), [[11, 12]]);
    assert_eq!(context.get::<Ranked>().unwrap().0.load(SeqCst), 1);
}

/// The root fields of a mutation see what the ones before them did, also where each waits.
#[test]
fn the_fields_of_a_mutation_run_one_after_another() {
    struct Mutation(Mutex<String>);
    async fn append(mutation: &Mutation, Args(args): Args<'_, ArgumentSet>) -> String {
        let text = args.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        // The first waits longest.
        Pause(10 / text.len()).await;
        let mut log = mutation.0.lock().unwrap();
        log.push_str(&text);
        log.clone()
    }
    let (mut b, query, _) = with_users();
    let mutation = b.object::<Mutation>("Mutation");
    b.field(query, "zero", INT, |_: &Query| 0);
    b.field(mutation, "append", STRING.non_null(), append).argument("text", STRING.non_null());
    let service = serve(built(b).serve().query(blog()).mutation(Mutation(Mutex::default())));
    let document = r#"mutation { a: append(text: "x") b: append(text: "yy") c: append(text: "zzz") }"#;
    data(&service, document, r#"{"a":"x","b":"xyy","c":"xyyzzz"}"#);
    data(&service, r#"mutation { append(text: "!") }"#, r#"{"append":"xyyzzz!"}"#);
}

#[test]
fn a_cost_is_charged_for_every_object() {
    async fn shout(user: &User) -> String {
        user.name.to_uppercase()
    }
    let (mut b, _, user) = with_users();
    b.field(user, "shout", STRING, shout).cost(2);
    b.field(user, "free", STRING, shout);
    let service = service(b, blog());
    let run = |document: &str, points: u64| {
        let request = Request::default().budget(Budget { points, ..Budget::UNLIMITED });
        match block_on(service.execute(document, None, None, request)) {
            Reply::Answered(response) => (String::from_utf8(response.data).unwrap(), response.spent, response.errors.len()),
            Reply::Refused(refusal) => panic!("{}", refusal.errors),
        }
    };
    let shouted = r#"{"users":[{"shout":"ADA"},{"shout":"BOB"},{"shout":"CYD"}]}"#;
    assert_eq!(run("{ users { shout } }", 6), (shouted.to_owned(), 6, 0));
    assert_eq!(run("{ users { shout } }", 5), (r#"{"users":[{"shout":null},{"shout":null},{"shout":null}]}"#.to_owned(), 0, 3));
    assert_eq!(run("{ users { free } }", 0), (shouted.replace("shout", "free"), 0, 0));
}

// ---- Arguments --------------------------------------------------------------------------

/// The arguments as a request gave them: `name: value`, one after another.
fn echo(_: &Query, Args(args): Args<ArgumentSet>) -> String {
    args.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ")
}

#[test]
fn arguments_are_read_by_name() {
    let (mut b, query, _) = with_users();
    let role = b.enumeration("Role", ["ADMIN", "GUEST"]);
    let filter = b.input_object("Filter");
    b.input_field(filter, "text", STRING.non_null(), None);
    b.input_field(filter, "role", role, Some(Value::enumeration("GUEST")));
    b.input_field(filter, "near", FLOAT.non_null().list(), None);
    b.field(query, "echo", STRING, echo).argument("n", INT).argument_or("m", INT.non_null(), 7).argument("ids", ID.non_null().list()).argument("filter", filter).argument_or(
        "roles",
        role.list(),
        Value::List(vec![Value::enumeration("ADMIN"), Value::Null]),
    );
    b.field(query, "must", STRING, echo).argument("n", INT.non_null());
    let service = service(b, blog());
    let echoed = |arguments: &str, expected: &str| data(&service, &format!("{{ echo{arguments} }}"), &format!(r#"{{"echo":"{expected}"}}"#));

    echoed("", "m: 7, roles: [ADMIN, null]");
    echoed("(n: null, m: 1, roles: null)", "n: null, m: 1, roles: null");
    echoed("(ids: 5)", r#"m: 7, ids: [\"5\"], roles: [ADMIN, null]"#);
    echoed(r#"(ids: ["a", 6], roles: GUEST)"#, r#"m: 7, ids: [\"a\", \"6\"], roles: [GUEST]"#);
    echoed(r#"(roles: [], filter: {text: "t"})"#, r#"m: 7, filter: {text: \"t\", role: GUEST}, roles: []"#);

    // The same through variables, given and not.
    let document = "query ($n: Int, $f: Filter, $m: Int! = 2) { echo(n: $n, filter: $f, m: $m, roles: []) }";
    let with = |variables: &str| ask_with(&service, document, Some(variables), Request::default());
    assert_eq!(with("{}"), r#"{"data":{"echo":"m: 2, roles: []"}}"#);
    let filled = r#"{"data":{"echo":"n: null, m: 3, filter: {text: \"t\", role: null, near: [1.0]}, roles: []"}}"#;
    assert_eq!(with(r#"{"n": null, "m": 3, "f": {"text": "t", "role": null, "near": 1}}"#), filled);

    // What is not a value of the type never reaches a resolver.
    for (document, variables) in [("{ must }", "{}"), ("{ must(n: null) }", "{}"), ("query ($n: Int!) { must(n: $n) }", "{}"), ("query ($n: Int!) { must(n: $n) }", r#"{"n": "1"}"#)] {
        assert!(block_on(service.execute(document, None, Some(variables), Request::default())).is_refused(), "{document}");
    }
}

/// Everything an argument can be, as one Rust value.
struct Everything {
    n: i32,
    after: Option<Id>,
    ratios: Option<Vec<Option<f64>>>,
    text: String,
    grid: Vec<Vec<bool>>,
    area: Option<(f64, f64)>,
}

impl Arguments for Everything {
    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        let area = schema.input_object("Area");
        schema.input_field(area, "x", FLOAT.non_null(), None).input_field(area, "y", FLOAT.non_null(), Some(Value::from(0.5)));
        fn ty<T: InputType>(schema: &mut SchemaBuilder) -> Type<T::Kind> {
            T::ty(schema)
        }
        let (n, after, ratios) = (ty::<i32>(schema), ty::<Option<Id>>(schema), ty::<Option<Vec<Option<f64>>>>(schema));
        let grid = ty::<Vec<Vec<bool>>>(schema);
        arguments.argument("n", n).argument("after", after).argument_or("ratios", ratios, vec![0.5]);
        arguments.argument_or("text", STRING.non_null(), "none").argument_or("grid", grid, Value::List(vec![])).argument("area", area);
    }

    fn read(arguments: &ArgumentSet) -> Result<Everything, String> {
        let area = arguments.get("area").filter(|area| !area.is_null());
        let area = area.map(|area| Ok::<_, String>((f64::read(area.get("x"))?, f64::read(area.get("y"))?))).transpose()?;
        Ok(Everything {
            n: InputType::read(arguments.get("n"))?,
            after: InputType::read(arguments.get("after"))?,
            ratios: InputType::read(arguments.get("ratios"))?,
            text: InputType::read(arguments.get("text"))?,
            grid: InputType::read(arguments.get("grid"))?,
            area,
        })
    }
}

#[test]
fn arguments_are_read_as_one_value() {
    fn echo(_: &Query, Args(all): Args<Everything>) -> String {
        let Everything { n, after, ratios, text, grid, area } = all;
        format!("{n} {:?} {ratios:?} {text} {grid:?} {area:?}", after.as_ref().map(|after| &after.0)).replace('"', "'")
    }
    let (mut b, query, _) = with_users();
    b.field(query, "echo", STRING.non_null(), echo).args::<Everything>();
    let schema = built(b);
    let written = r#"echo(n: Int!, after: ID, ratios: [Float] = [0.5], text: String! = "none", grid: [[Boolean!]!]! = [], area: Area): String!"#;
    assert!(schema.definition().to_string().contains(written), "{}", schema.definition());
    let service = serve(schema.serve().query(blog()));

    let echoed = |arguments: &str, expected: &str| data(&service, &format!("{{ echo({arguments}) }}"), &format!(r#"{{"echo":"{expected}"}}"#));
    echoed("n: 1", "1 None Some([Some(0.5)]) none [] None");
    echoed(
        r#"n: -2, after: 7, ratios: [1, null, 2.5], text: "x", grid: [[true], [], [false, true]], area: {x: 3}"#,
        "-2 Some('7') Some([Some(1.0), None, Some(2.5)]) x [[true], [], [false, true]] Some((3.0, 0.5))",
    );
    echoed("n: 0, after: null, ratios: null, grid: true", "0 None None none [[true]] None");
    let document = "query ($n: Int = 4, $x: Float!) { echo(n: $n, area: {x: $x, y: 1}) }";
    let through_variables = ask_with(&service, document, Some(r#"{"x": 9}"#), Request::default());
    assert_eq!(through_variables, r#"{"data":{"echo":"4 None Some([Some(0.5)]) none [] Some((9.0, 1.0))"}}"#);
}

/// The first so many, of which there cannot be fewer than none.
struct First(usize);

impl Arguments for First {
    fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        arguments.argument_or("first", INT.non_null(), 2);
    }

    fn read(arguments: &ArgumentSet) -> Result<First, String> {
        let first = i32::read(arguments.get("first"))?;
        usize::try_from(first).map(First).map_err(|_| format!("`first` is {first}, and cannot be negative"))
    }
}

/// Arguments that `read` refuses fail the field at every object, with what `read` said, and
/// the resolver is not called: neither for what the document writes nor for a variable.
#[test]
fn refused_arguments_fail_the_field() {
    struct Called(AtomicUsize);
    impl Resource for Called {}
    fn titles(user: &User, Args(First(first)): Args<First>, called: &Called) -> Vec<String> {
        called.0.fetch_add(1, SeqCst);
        user.posts.iter().take(*first).map(|post| post.title.clone()).collect()
    }
    async fn later(user: &User, args: Args<'_, First>, called: &Called) -> Vec<String> {
        titles(user, args, called)
    }
    let (mut b, _, user) = with_users();
    b.field(user, "titles", STRING.list(), titles).args::<First>();
    b.field(user, "later", STRING.list(), later).args::<First>().cost(1);
    b.field(user, "must", STRING.list().non_null(), titles).args::<First>();
    let service = service(b, Query { users: blog().users.into_iter().take(2).collect() });

    let context = Context::new().with(Called(AtomicUsize::new(0)));
    let calls = || context.get::<Called>().unwrap().0.swap(0, SeqCst);
    let ask = |document: &str, variables: Option<&str>| ask_with(&service, document, variables, Request::new(&context));
    let message = "`first` is -1, and cannot be negative";
    for field in ["titles", "later"] {
        let refused = |column| {
            let paths = [0, 1].map(|user| format!(r#"["users",{user},"{field}"]"#));
            failed(&[(message, column, &paths[0]), (message, column, &paths[1])], &format!(r#"{{"users":[{{"{field}":null}},{{"{field}":null}}]}}"#))
        };
        let variable = format!("query ($n: Int!) {{ users {{ {field}(first: $n) }} }}");
        assert_eq!(ask(&format!("{{ users {{ {field}(first: -1) }} }}"), None), refused(11));
        assert_eq!(ask(&variable, Some(r#"{"n": -1}"#)), refused(28));
        assert_eq!(calls(), 0);
        // The same plan answers a request that can be read.
        assert_eq!(ask(&variable, Some(r#"{"n": 1}"#)), format!(r#"{{"data":{{"users":[{{"{field}":["notes"]}},{{"{field}":[]}}]}}}}"#));
        assert_eq!(calls(), 2);
    }
    // The null of a non-null field goes up to the first value that may be null.
    let up = failed(&[(message, 11, r#"["users",0,"must"]"#)], "null");
    assert_eq!(ask("{ users { must(first: -1) } }", None), up);
    assert_eq!(calls(), 0);

    // What does not run is not paid for.
    let reply = block_on(service.execute("{ users { later(first: -1) } }", None, None, Request::new(&context)));
    let Reply::Answered(response) = reply else { panic!("the request is right") };
    assert_eq!(response.spent, 0);
}

/// `read` is called once for a request, however many objects the field is resolved for, and
/// once for a plan where every request has the same arguments.
#[test]
fn arguments_are_read_once() {
    static READ: AtomicUsize = AtomicUsize::new(0);
    struct Counted(i32);
    impl Arguments for Counted {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument_or("by", INT.non_null(), 2);
        }

        fn read(arguments: &ArgumentSet) -> Result<Counted, String> {
            READ.fetch_add(1, SeqCst);
            i32::read(arguments.get("by")).map(Counted)
        }
    }
    let (mut b, _, user) = with_users();
    b.field(user, "times", INT.non_null(), |user: &User, Args(by): Args<Counted>| user.id * i64::from(by.0)).args::<Counted>();
    let service = service(b, blog());
    let times = |by: i32| format!(r#"{{"data":{{"users":[{{"times":{by}}},{{"times":{}}},{{"times":{}}}]}}}}"#, 2 * by, 3 * by);

    let variable = "query ($by: Int! = 5) { users { times(by: $by) } }";
    for (variables, by) in [(r#"{"by": 3}"#, 3), (r#"{"by": 4}"#, 4), ("{}", 5)] {
        assert_eq!(ask_with(&service, variable, Some(variables), Request::default()), times(by));
        assert_eq!(READ.swap(0, SeqCst), 1);
    }
    for (document, by) in [("{ users { times(by: 7) } }", 7), ("{ users { times } }", 2)] {
        for reads in [1, 0, 0] {
            assert_eq!(ask(&service, document), times(by));
            assert_eq!(READ.swap(0, SeqCst), reads, "{document}");
        }
    }
    // Each field has arguments of its own.
    data(&service, "{ users { a: times(by: 1) b: times(by: 0) } }", r#"{"users":[{"a":1,"b":0},{"a":2,"b":0},{"a":3,"b":0}]}"#);
    assert_eq!(READ.swap(0, SeqCst), 2);
}

/// What an interface's field takes, its object types' fields take too: said once as a type.
#[test]
fn an_interface_declares_arguments_as_one_value() {
    fn titles(user: &User, Args(First(first)): Args<First>) -> Vec<String> {
        user.posts.iter().take(*first).map(|post| post.title.clone()).collect()
    }
    let (mut b, query, user) = with_users();
    let author = b.interface("Author");
    b.implement(user, author);
    b.declare(author, "titles", STRING.list()).args::<First>();
    b.field(user, "titles", STRING.list(), titles).args::<First>();
    fn first(query: &Query) -> Row<'_> {
        Row::from(&query.users[0])
    }
    b.field(query, "author", author, first);
    let service = service(b, blog());
    data(&service, "{ author { titles(first: 1) all: titles } }", r#"{"author":{"titles":["notes"],"all":["notes","looms"]}}"#);
    let refused = [("`first` is -3, and cannot be negative", 12, r#"["author","titles"]"#)];
    fails(&service, "{ author { titles(first: -3) } }", &refused, r#"{"author":{"titles":null}}"#);
}

// ---- What is not built ------------------------------------------------------------------

#[test]
fn everything_wrong_with_the_schema_is_said_together() {
    let (mut b, query, user) = with_users();
    let (node, empty) = (b.interface("Node"), b.object::<Post>("Empty"));
    b.declare(node, "id", ID.non_null());
    b.declare(node, "age", INT);
    b.implement(user, node);
    b.field(query, "users", INT, |_: &Query| 1);
    b.data().named("Nowhere");
    b.object::<Post>("User");
    b.field(query, "bad", INT, |_: &Query| 1).argument_or("n", INT, "one").argument("n", INT);
    let expected = [
        "argument `Query.bad(n:)` is defined twice",
        "field `Query.users` is defined twice",
        "the default of argument `Query.bad(n:)` is `\"one\"`, which is not a value of `Int`: a string is not a value of `Int`",
        "type `Empty` has no fields",
        "type `Nowhere` is not defined",
        "type `User` implements `Node`, and has no field `age`",
        "type `User` is defined twice",
    ];
    let _ = empty;
    assert_eq!(schema_errors(b), expected);
}

#[test]
fn a_schema_has_one_query_type() {
    let mut b = Schema::builder();
    let user = b.object::<User>("User");
    b.field(user, "id", ID, |user: &User| user.id);
    assert_eq!(schema_errors(b), ["the schema has no query type: define an object type named `Query`, or say which type queries start at"]);

    let (mut b, query, _) = with_users();
    b.mutation(query);
    assert_eq!(schema_errors(b), ["the schema says its root types, and none of them is for queries: a schema needs a query type"]);

    let (mut b, query, user) = with_users();
    b.query(query).query(user);
    assert_eq!(schema_errors(b), ["the schema has two query types"]);
}

#[test]
fn a_type_is_used_as_what_it_is() {
    let (mut b, query, user) = with_users();
    let (union, input, node) = (b.union("Any"), b.input_object("In"), b.interface("Node"));
    b.member(union, user);
    b.input_field(input, "x", INT, None);
    b.declare(union, "id", ID);
    b.implement(query, union);
    b.declare(node, "x", INT);
    b.member(node, user);
    b.describe(INT, "Mine.");
    let expected = [
        "type `Any` is a union, and cannot have fields",
        "type `Int` is built in, and takes nothing but directives",
        "type `Node` is an interface, and cannot have members",
        "type `Query` implements `Any`, a union: only an interface can be implemented",
    ];
    assert_eq!(schema_errors(b), expected);
}

/// A kernel written by hand, which says of itself what it likes.
struct Says {
    reads: RowType,
    yields: Option<RowType>,
}

impl PureKernel for Says {
    fn row_type(&self) -> RowType {
        self.reads
    }

    fn child_type(&self) -> Option<RowType> {
        self.yields
    }

    fn resolve<'a>(&self, _: manifold::Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.null()
    }
}

/// A schema that is right, with code that is not the code of it.
#[test]
fn everything_wrong_with_the_code_is_said_together() {
    let (mut b, query, user) = with_users();
    let post = b.object::<Post>("Post");
    let (says, found) = (|reads, yields| Says { reads, yields }, b.union("Found"));
    b.member(found, user).member(found, post);
    let (of_query, of_user, of_post) = (RowType::of::<Query>(), RowType::of::<User>(), RowType::of::<Post>());
    b.field(post, "title", STRING, by_ref(|post: &Post| &post.title));
    b.field(query, "reads", INT, says(of_post, None));
    b.field(query, "yields", user, says(of_query, Some(of_post)));
    b.field(query, "leaf", INT, says(of_query, Some(of_user)));
    b.field(query, "either", found, says(of_query, Some(of_user)));
    b.field(query, "right", user.list(), says(of_query, Some(of_user)));
    b.field(query, "cheap", INT, |_: &Query| 1).cost(3);
    // A type and a field that only the data knows of: neither has code.
    let ghost = b.data().define(TypeKind::Object, "Ghost").id();
    b.data().ty(ghost).field("a", INT.written());
    b.data().ty(user.id()).field("b", INT.written());

    let module = module_path!();
    let expected = [
        "field `Ghost.a` is given no kernel".to_owned(),
        "field `Query.cheap` is not resolved by an effect, and only an effect has a cost".to_owned(),
        "field `User.b` is given no kernel".to_owned(),
        format!("the kernel of field `Query.either` yields rows of type `{module}::User`, and `Post` has rows of type `{module}::Post`"),
        "the kernel of field `Query.leaf` yields objects, and the field is of type `Int`, which has none".to_owned(),
        format!("the kernel of field `Query.reads` reads rows of type `{module}::Post`, and `Query` has rows of type `{module}::Query`"),
        format!("the kernel of field `Query.yields` yields rows of type `{module}::Post`, and `User` has rows of type `{module}::User`"),
        "type `Ghost` is given no rows".to_owned(),
    ];
    assert_eq!(code_errors(b), expected);
}

/// The error is an ordinary one, and reads as its messages.
#[test]
fn an_error_reads_as_what_is_wrong() {
    let (mut b, query, _) = with_users();
    b.field(query, "cheap", INT, |_: &Query| 1).cost(3);
    let error: Box<dyn std::error::Error> = b.build().unwrap_err().into();
    assert_eq!(error.to_string(), "field `Query.cheap` is not resolved by an effect, and only an effect has a cost");
    let error: Box<dyn std::error::Error> = Schema::builder().build().unwrap_err().into();
    assert!(error.to_string().starts_with("the schema has no query type"), "{error}");
}

/// The arguments of a field and what its resolver reads them as are said apart. Where the two
/// differ no request can be answered, which is an error of the code, for every form of
/// resolver.
#[test]
fn a_resolver_reads_the_arguments_its_field_has() {
    fn pure(_: &Query, Args(First(first)): Args<First>) -> i32 {
        *first as i32
    }
    async fn each(query: &Query, args: Args<'_, First>) -> i32 {
        pure(query, args)
    }
    async fn batch(queries: Vec<&Query>, args: Args<'_, First>) -> Vec<i32> {
        queries.into_iter().map(|query| pure(query, Args(args.0))).collect()
    }
    fn load(_: &Query, Args(First(first)): Args<First>, users: Lookup<UserById>) -> Load<UserById> {
        users.load(*first as i64)
    }
    fn by_name(_: &Query, Args(args): Args<ArgumentSet>) -> i32 {
        args.iter().count() as i32
    }
    // A field for each form of resolver, given its arguments by `with`.
    let errors = |with: fn(FieldBuilder<'_, Query>)| {
        let (mut b, query, _) = with_users();
        let friend = b.object::<<UserById as Loader>::Value>("Friend");
        b.field(friend, "name", STRING.non_null(), |friend: &<UserById as Loader>::Value| friend.name.clone());
        with(b.field(query, "pure", INT, pure));
        with(b.field(query, "each", INT, each));
        with(b.field(query, "batch", INT, batch));
        with(b.field(query, "load", friend, load));
        code_errors(b)
    };
    let name = |ty: &str| format!("{}::{ty}", module_path!());
    let expected = |given: &str| ["batch", "each", "load", "pure"].map(|field| mismatch(field, &name("First"), given));
    let set = std::any::type_name::<ArgumentSet>();
    assert_eq!(errors(|_| ()), expected(set));
    assert_eq!(errors(|field| _ = field.argument("first", INT)), expected(set));
    assert_eq!(errors(|field| _ = field.args::<ArgumentSet>()), expected(set));
    assert_eq!(errors(|field| _ = field.args::<Window>()), expected(&name("Window")));

    let (mut b, query, _) = with_users();
    b.field(query, "f", INT, by_name).args::<First>();
    assert_eq!(code_errors(b), [mismatch("f", set, &name("First"))]);

    // What is right, and a resolver that reads no arguments, whatever the field has.
    let (mut b, query, _) = with_users();
    b.field(query, "one", INT, pure).args::<First>();
    b.field(query, "named", INT, by_name).argument("a", INT);
    b.field(query, "none", INT, by_name);
    b.field(query, "unread", INT, |_: &Query| 5).args::<First>();
    b.field(query, "unreadByName", INT, |_: &Query| 6).argument("a", INT);
    let service = service(b, blog());
    data(&service, "{ one named(a: 1) none unread(first: 4) unreadByName(a: 1) }", r#"{"one":2,"named":1,"none":0,"unread":5,"unreadByName":6}"#);
}

/// The error of a field of `Query` whose resolver reads its arguments as another type than
/// they are given as.
fn mismatch(field: &str, asked: &str, given: &str) -> String {
    format!("the kernel of field `Query.{field}` reads its arguments as `{asked}`, and the field's arguments are read as `{given}`")
}

/// `ArgumentSet` is arguments as one value that declares nothing: it goes with arguments that
/// are declared one by one, before it or after.
#[test]
fn the_arguments_by_name_are_arguments_as_one_value() {
    let (mut b, query, _) = with_users();
    b.field(query, "before", STRING, echo).args::<ArgumentSet>().argument_or("n", INT, 1);
    b.field(query, "after", STRING, echo).argument_or("n", INT, 1).args::<ArgumentSet>();
    b.field(query, "none", STRING, echo).args::<ArgumentSet>();
    let schema = built(b);
    let written = schema.definition().to_string();
    assert!(written.contains("  before(n: Int = 1): String\n  after(n: Int = 1): String\n  none: String\n"), "{written}");
    let service = serve(schema.serve().query(blog()));
    data(&service, "{ before(n: 2) after none }", r#"{"before":"n: 2","after":"n: 1","none":""}"#);
    let through_variable = ask_with(&service, "query ($n: Int) { after(n: $n) }", Some(r#"{"n": 7}"#), Request::default());
    assert_eq!(through_variable, r#"{"data":{"after":"n: 7"}}"#);
}

/// A field's arguments are read as one type, and it is said once: a second time is a mistake
/// where it is made, with the same type or another, for a field that a resolver answers and
/// for one that an interface declares.
#[test]
fn a_field_is_told_once_what_its_arguments_are() {
    /// Arguments with nothing in them, so that there is nothing to be declared twice.
    struct Empty;
    impl Arguments for Empty {
        fn declare(_: &mut SchemaBuilder, _: &mut ArgumentList) {}

        fn read(_: &ArgumentSet) -> Result<Empty, String> {
            Ok(Empty)
        }
    }
    let told = Some("field `x` was told already what its arguments are read as".to_owned());
    // A field of an object type and one of an interface are built by builders of two types.
    macro_rules! told_twice {
        ($b:ident, $query:ident => $add:expr) => {
            let (mut $b, $query, _) = with_users();
            let _ = $query;
            assert_eq!(panic_of(|| _ = $add.args::<Empty>().args::<Empty>()), told);
            let (mut $b, $query, _) = with_users();
            let _ = $query;
            assert_eq!(panic_of(|| _ = $add.args::<Empty>().args::<First>()), told);
            let (mut $b, $query, _) = with_users();
            let _ = $query;
            assert_eq!(panic_of(|| _ = $add.args::<First>().argument("a", INT).args::<ArgumentSet>()), told);
            // Once is right, and so is once for each of two fields.
            let (mut $b, $query, _) = with_users();
            $add.args::<First>();
            $b.field($query, "y", INT, |_: &Query, _: Args<First>| 1).args::<First>();
            built($b);
        };
    }
    told_twice!(b, query => b.field(query, "x", INT, |_: &Query, _: Args<First>| 1));
    told_twice!(b, query => {
        let node = b.interface("Node");
        b.declare(node, "x", INT)
    });
}

/// An argument is described by its name, the one that was added last if two have it. One
/// that was not added yet cannot be.
#[test]
fn an_argument_is_described_by_its_name() {
    let (mut b, query, _) = with_users();
    b.field(query, "f", INT, |_: &Query| 1).argument("a", INT).describe_argument("a", "Before.").argument("b", INT).describe_argument("b", "B.").describe_argument("a", "After.");
    let schema = built(b);
    let field = schema.definition().query_type().field("f").unwrap();
    let described: Vec<_> = field.arguments().iter().map(|argument| (argument.name(), argument.description())).collect();
    assert_eq!(described, [("a", Some("After.")), ("b", Some("B."))]);
    assert_eq!(field.description(), None);

    let missing = Some("no argument named `b` was added before something is said of it".to_owned());
    let (mut b, query, _) = with_users();
    assert_eq!(panic_of(|| _ = b.field(query, "g", INT, |_: &Query| 1).argument("a", INT).describe_argument("b", "B.").argument("b", INT)), missing);
    assert_eq!(panic_of(|| _ = b.field(query, "h", INT, |_: &Query| 1).describe_argument("b", "B.")), missing);
    let mut list = ArgumentList::default();
    list.argument("a", INT).describe("a", "A.");
    assert_eq!(panic_of(|| _ = list.describe("b", "B.")), missing);
}

/// A field of an interface costs nothing itself: what resolves it does.
#[test]
fn a_cost_is_for_what_resolves_a_field() {
    async fn slow(_: &User) -> i32 {
        1
    }
    let (mut b, _, user) = with_users();
    let node = b.interface("Node");
    b.implement(user, node);
    b.declare(node, "slow", INT).cost(3);
    b.field(user, "slow", INT, slow).cost(3);
    assert_eq!(code_errors(b), ["a cost is given for field `Node.slow`, which is not a field of an object type of the schema's own: a field costs where a kernel resolves it"]);
}

/// What `member` and `implement` say is checked when the schema is built, and wrappers of the
/// types they are given do not matter.
#[test]
fn members_and_interfaces_are_said_once() {
    let (mut b, query, user) = with_users();
    let (any, node) = (b.union("Any"), b.interface("Node"));
    b.declare(node, "id", ID.non_null());
    b.member(any.non_null(), user.non_null()).implement(user.non_null(), node.non_null());
    b.field(query, "any", any, |_: &Query| None::<Row<'_>>);
    let written = built(b).definition().to_string();
    assert!(written.contains("type User implements Node {") && written.contains("union Any = User"), "{written}");

    let (mut b, _, user) = with_users();
    let (any, node) = (b.union("Any"), b.interface("Node"));
    b.union("Empty");
    b.declare(node, "id", ID.non_null());
    b.member(any, user).member(any, user).implement(user, node).implement(user, node).implement(INT, node).implement(any, node);
    let expected = [
        "type `Any` has the member `User` twice",
        "type `Any` is a union, and cannot have interfaces to implement",
        "type `Empty` has no members",
        "type `Int` is built in, and takes nothing but directives",
        "type `User` implements `Node` twice",
    ];
    assert_eq!(schema_errors(b), expected);
}

// ---- Handles ----------------------------------------------------------------------------

/// A type belongs to the builder that made it, and is refused by every method of another.
#[test]
fn a_type_of_another_builder_panics() {
    struct Foreign;
    impl Arguments for Foreign {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            let other = Schema::builder().scalar("Date");
            arguments.argument("n", INT).argument("day", other);
        }

        fn read(_: &ArgumentSet) -> Result<Foreign, String> {
            Ok(Foreign)
        }
    }
    type Use = fn(&mut SchemaBuilder, &Handles, &Handles);
    struct Handles {
        query: Type<Object<Query>>,
        node: Type<Member>,
        any: Type<Member>,
        date: Type<Leaf>,
        input: Type<InputObject>,
    }
    let make = || {
        let (mut b, query, _) = with_users();
        let handles = Handles { query, node: b.interface("Node"), any: b.union("Any"), date: b.scalar("Date"), input: b.input_object("In") };
        (b, handles)
    };
    fn on_foreign(_: Args<Foreign>) -> bool {
        true
    }
    let uses: [(&str, Use); 20] = [
        ("field on", |b, _, other| _ = b.field(other.query, "x", INT, |_: &Query| 1)),
        ("field of", |b, own, other| _ = b.field(own.query, "x", other.date, |_: &Query| 1)),
        ("field of a list", |b, own, other| _ = b.field(own.query, "x", other.date.non_null().list().or_null(), |_: &Query| 1)),
        ("declare on", |b, _, other| _ = b.declare(other.node, "x", INT)),
        ("declare of", |b, own, other| _ = b.declare(own.node, "x", other.date)),
        ("argument", |b, own, other| _ = b.field(own.query, "x", INT, |_: &Query| 1).argument("a", other.date)),
        ("argument_or", |b, own, other| _ = b.field(own.query, "x", INT, |_: &Query| 1).argument_or("a", other.date, 1)),
        ("args", |b, own, _| _ = b.field(own.query, "x", INT, |_: &Query| 1).args::<Foreign>()),
        ("input_field on", |b, _, other| _ = b.input_field(other.input, "x", INT, None)),
        ("input_field of", |b, own, other| _ = b.input_field(own.input, "x", other.date, None)),
        ("member of", |b, own, other| _ = b.member(other.any, own.query)),
        ("member", |b, own, other| _ = b.member(own.any, other.query)),
        ("implement by", |b, own, other| _ = b.implement(other.query, own.node)),
        ("implement", |b, own, other| _ = b.implement(own.query, other.node)),
        ("describe", |b, _, other| _ = b.describe(other.date, "x")),
        ("query", |b, _, other| _ = b.query(other.query)),
        ("mutation", |b, _, other| _ = b.mutation(other.query)),
        ("rule", |b, _, other| _ = b.rule(other.query, |_: &Query| true)),
        ("directive_on", |b, _, other| _ = b.directive_on(other.query, "x", |_: &Query| true)),
        ("directive", |b, _, _| _ = b.directive("x", on_foreign)),
    ];
    for (name, use_it) in uses {
        let ((mut b, own), (_, other)) = (make(), make());
        assert_eq!(panic_of(|| use_it(&mut b, &own, &other)).as_deref(), Some("this type belongs to another builder"), "{name}");
        // Its own types it takes.
        if !["args", "directive"].contains(&name) {
            assert_eq!(panic_of(|| use_it(&mut b, &own, &own)), None, "{name}");
        }
    }
}

/// The built-in scalars are types of every builder, wrapped or not.
#[test]
fn the_built_in_scalars_belong_to_every_builder() {
    for _ in 0..2 {
        let (mut b, query) = bare();
        for (name, ty) in [("int", INT), ("float", FLOAT), ("string", STRING), ("boolean", BOOLEAN), ("id", ID)] {
            b.field(query, name, ty.non_null().list(), |_: &Query| None::<i32>).argument("a", ty.list());
        }
        let expected = "type Query {
  int(a: [Int]): [Int!]
  float(a: [Float]): [Float!]
  string(a: [String]): [String!]
  boolean(a: [Boolean]): [Boolean!]
  id(a: [ID]): [ID!]
}";
        assert_eq!(built(b).definition().to_string(), expected);
    }
}

/// The parts of a schema: its definition, and the kernels, which a service can be made of.
#[test]
fn a_schema_hands_out_its_parts() {
    let (b, _, _) = with_users();
    let schema = built(b);
    assert!(Arc::ptr_eq(schema.definition(), schema.kernels().schema()));
    let definition = schema.definition().clone();
    let kernels = schema.into_kernels();
    assert!(Arc::ptr_eq(&definition, kernels.schema()));
    let service = serve(Service::builder(kernels).query(blog()));
    data(&service, "{ users { id } }", r#"{"users":[{"id":"1"},{"id":"2"},{"id":"3"}]}"#);
}
