//! What the files have and the code does not yet (`SchemaBuilder::missing`): what a client is
//! answered that asks for it, what is answered beside it, and that the list of it is exact.

mod files_kit;
mod schema_kit;

use files_kit::*;
use manifold::engine::Object as Row;
use manifold::plan::object_id;
use manifold::*;
use schema_kit::*;

#[derive(Object)]
struct Query {
    name: String,
}

fn query() -> Query {
    Query { name: "ada".into() }
}

/// The code of [`Query`] behind `text`, and what is missing.
#[track_caller]
fn without(text: &str, missing: &[&str]) -> SchemaBuilder {
    let mut b = from(text);
    b.register::<Query>();
    b.missing(missing.iter().copied());
    b
}

/// The errors of a subscription that is refused, and the step that refuses it.
#[track_caller]
fn refused(service: &Service, document: &str) -> (Step, Vec<String>) {
    let refusal = block_on(service.subscribe(document, None, None, Request::default())).expect_err("the subscription is started");
    (refusal.step, refusal.errors.iter().map(ToString::to_string).collect())
}

// ---- Fields -----------------------------------------------------------------------------

/// A field of each kind that is missing fails for whoever asks for it: a null there, or above it if
/// it is never null, and an error with its name. The rest is answered.
#[test]
fn a_missing_field_of_each_kind() {
    #[derive(Object)]
    struct User {
        id: i32,
    }
    #[derive(Object)]
    struct Query {
        name: String,
        user: Option<User>,
        users: Vec<User>,
    }
    let text = "
        type Query { name: String! user: User users: [User!]! leaf: Int never: Int! object: User list: [User!]! color: Color many(first: Int! = 1, by: By): [Int] found: Found node: Node }
        type User { id: Int! age: Int email: String! best: User }
        enum Color { RED }
        input By { id: ID! }
        union Found = User
        interface Node { id: Int! }
    ";
    let mut b = from(text);
    b.missing(["Query.leaf", "Query.never", "Query.object", "Query.list"]);
    b.register::<Query>();
    // Said in two parts, one of them as names that were read from somewhere.
    b.missing(["User.age", "User.email", "User.best", "Query.color", "Query.many", "Query.found", "Query.node"].map(str::to_owned));
    let service = service(b, Query { name: "ada".into(), user: Some(User { id: 1 }), users: vec![User { id: 2 }, User { id: 3 }] });

    data(&service, "{ name user { id } users { id } }", r#"{"name":"ada","user":{"id":1},"users":[{"id":2},{"id":3}]}"#);
    for (field, selection) in [("leaf", ""), ("object", " { id email }"), ("color", ""), ("found", " { __typename }"), ("node", " { id }")] {
        fails(
            &service,
            &format!("{{ name {field}{selection} }}"),
            &[(&format!("nothing resolves `Query.{field}` yet"), 8, &format!(r#"["{field}"]"#))],
            &format!(r#"{{"name":"ada","{field}":null}}"#),
        );
    }
    // One that is never null takes what it is in with it, as any does.
    for (field, selection) in [("never", ""), ("list", " { id }")] {
        fails(&service, &format!("{{ name {field}{selection} }}"), &[(&format!("nothing resolves `Query.{field}` yet"), 8, &format!(r#"["{field}"]"#))], "null");
    }
    fails(&service, "{ name user { id email } }", &[("nothing resolves `User.email` yet", 18, r#"["user","email"]"#)], r#"{"name":"ada","user":null}"#);
    // Once for each object that it is asked of, under the name that it has in the answer.
    fails(
        &service,
        "{ users { years: age id } }",
        &[("nothing resolves `User.age` yet", 11, r#"["users",0,"years"]"#), ("nothing resolves `User.age` yet", 11, r#"["users",1,"years"]"#)],
        r#"{"users":[{"years":null,"id":2},{"years":null,"id":3}]}"#,
    );
    // Its arguments are held to the schema as those of any field, before it fails.
    fails(&service, "{ many(by: { id: 1 }) }", &[("nothing resolves `Query.many` yet", 3, r#"["many"]"#)], r#"{"many":null}"#);
    for (document, problem) in [("{ many(first: \"a\") }", "is not a value of `Int!`"), ("{ many(by: {}) }", "id"), ("{ many(last: 1) }", "last"), ("{ leaf { id } }", "leaf")] {
        let refused = ask(&service, document);
        assert!(refused.contains(problem) && !refused.contains("yet") && !refused.contains("data"), "{document}: {refused}");
    }
    // A field that is not asked for in the end does not fail.
    data(&service, "{ name leaf @include(if: false) ... @skip(if: true) { never } }", r#"{"name":"ada"}"#);
}

/// To a server the failure is a mistake of its code, and not of what the field was asked for.
#[test]
fn the_error_of_a_missing_field() {
    let service = service(without("type Query { name: String! age: Int }", &["Query.age"]), query());
    let Reply::Answered(response) = block_on(service.execute("{ name age }", None, None, Request::default())) else { panic!("it is answered") };
    let [error] = &response.errors[..] else { panic!("{:?}", response.errors) };
    assert_eq!((error.kind, &*error.message, error.path_json().as_str()), (ErrorKind::Mistake, "nothing resolves `Query.age` yet", r#"["age"]"#));
    assert_eq!((response.cut, response.spent), (None, 0));
}

/// A server may start with nothing but its query type.
#[test]
fn a_server_with_none_of_its_fields() {
    #[derive(Object)]
    struct Query;
    let mut b = from("type Query { a: Int b: Other! } type Other { c: Int }");
    b.register::<Query>();
    b.missing(["Query.a", "Query.b"]);
    let service = service(b, Query);
    data(&service, "{ __typename __type(name: \"Other\") { fields { name } } }", r#"{"__typename":"Query","__type":{"fields":[{"name":"c"}]}}"#);
    fails(&service, "{ a }", &[("nothing resolves `Query.a` yet", 3, r#"["a"]"#)], r#"{"a":null}"#);
}

// ---- Types ------------------------------------------------------------------------------

#[derive(Object)]
struct Cat {
    name: String,
}

#[derive(Object)]
struct Fox {
    name: String,
}

#[derive(Union)]
enum Found {
    Cat(Cat),
    Fox(Fox),
}

#[derive(Interface)]
#[graphql(fields = ["name"])]
enum Pet {
    Cat(Cat),
    Fox(Fox),
}

const PETS: &str = "
    type Query { found: [Found!]! pets: [Pet!]! dog: Dog }
    union Found = Cat | Dog | Fox
    interface Pet { name: String! }
    type Cat implements Pet { name: String! }
    type Dog implements Pet { name: String! tricks: [Trick!]! owner: Owner }
    type Fox implements Pet { name: String! }
    type Trick { name: String! }
    type Owner { dogs: [Dog!]! }
";

/// A type that is missing is in the schema, and the union and the interface that it is in go without
/// it. A client may ask for it in a fragment, and no object is of it. Types that only it leads to
/// are not named.
#[test]
fn a_missing_type_in_a_union_and_an_interface() {
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn found(&self) -> Vec<Found> {
            vec![Found::Fox(Fox { name: "Red".into() }), Found::Cat(Cat { name: "Tom".into() })]
        }
        fn pets(&self) -> Vec<Pet> {
            vec![Pet::Cat(Cat { name: "Tom".into() }), Pet::Fox(Fox { name: "Red".into() })]
        }
    }
    let with = |missing: &[&str]| {
        let mut b = from(PETS);
        b.register::<Query>();
        b.missing(missing.iter().copied());
        b
    };
    let service = service(with(&["Dog", "Query.dog"]), Query);
    assert_eq!(service.schema().to_string(), printed(&[("", PETS)]));
    data(
        &service,
        "{ found { __typename ... on Cat { name } ... on Dog { name tricks { name } owner { dogs { name } } } ... on Pet { called: name } } }",
        r#"{"found":[{"__typename":"Fox","called":"Red"},{"__typename":"Cat","name":"Tom","called":"Tom"}]}"#,
    );
    data(&service, "{ pets { name ... on Dog { __typename name } ...D } } fragment D on Dog { owner { __typename } }", r#"{"pets":[{"name":"Tom"},{"name":"Red"}]}"#);
    fails(&service, "{ dog { name } }", &[("nothing resolves `Query.dog` yet", 3, r#"["dog"]"#)], r#"{"dog":null}"#);

    assert_eq!(
        schema_errors(with(&["Query.dog"])),
        [
            "type `Dog` implements interface `Pet`, and is not in the code, in schema.graphql at line 6, column 10",
            "type `Dog` is in union `Found`, and is not in the code, in schema.graphql at line 6, column 10"
        ]
    );
    assert_eq!(schema_errors(with(&["Dog"])), ["field `Query.dog` is in the schema, and not in the code, in schema.graphql at line 2, column 49"]);
}

/// The same where all object types have rows of one Rust type, each of which says what it is of: the
/// missing type has none of them.
#[test]
#[ignore = "planning a request for such a field panics"]
fn a_missing_type_among_rows_of_one_type() {
    struct Animal {
        object: ObjectId,
        name: &'static str,
    }
    impl Typed for Animal {
        fn object(&self) -> ObjectId {
            self.object
        }
    }
    struct Zoo(Vec<Animal>);
    let mut b = from(PETS);
    let (fox, cat, zoo) = (b.object::<Animal>("Fox"), b.object::<Animal>("Cat"), b.object::<Zoo>("Query"));
    let (found, pet) = (b.union_of::<Animal>("Found"), b.interface_of::<Animal>("Pet"));
    b.member(found, cat).member(found, fox).implement(cat, pet).implement(fox, pet);
    for ty in [fox, cat] {
        b.field(ty, "name", STRING.non_null(), |animal: &Animal| animal.name);
    }
    b.field(zoo, "found", found.non_null().list().non_null(), by_ref(|zoo: &Zoo| &zoo.0));
    b.field(zoo, "pets", pet.non_null().list().non_null(), by_ref(|zoo: &Zoo| &zoo.0));
    b.missing(["Dog", "Query.dog"]);
    let animal = |ty: Type<Object<Animal>>, name| Animal { object: object_id(ty.id()), name };
    let service = service(b, Zoo(vec![animal(cat, "Tom"), animal(fox, "Red")]));
    let both = r#"[{"__typename":"Cat","name":"Tom"},{"__typename":"Fox","name":"Red"}]"#;
    data(
        &service,
        "{ found { __typename ... on Pet { name } ... on Dog { owner { __typename } } } pets { __typename name ... on Dog { tricks { name } } } }",
        &format!(r#"{{"found":{both},"pets":{both}}}"#),
    );
}

/// An abstract type may have no object type with code at all: a field of it is answered by nothing,
/// or is null.
#[test]
fn an_abstract_type_whose_types_are_all_missing() {
    let mut b = from("type Query { name: String! found: Found pet: Pet } union Found = Dog interface Pet { name: String } type Dog implements Pet { name: String }");
    let root = b.object::<Query>("Query");
    let (found, pet) = (b.union("Found"), b.interface("Pet"));
    b.field(root, "name", STRING.non_null(), by_ref(|query: &Query| &query.name));
    b.field(root, "found", found, |_: &Query| None::<Row<'_>>);
    b.field(root, "pet", pet, |_: &Query| None::<Row<'_>>);
    b.missing(["Dog"]);
    data(&service(b, query()), "{ name found { __typename ... on Dog { name } } pet { name } }", r#"{"name":"ada","found":null,"pet":null}"#);
}

/// What is missing is in the schema like the rest: introspection tells of it, and nothing says that
/// it is missing.
#[test]
fn introspection_tells_of_what_is_missing() {
    #[derive(Object)]
    struct Query;
    let mut b = from(PETS);
    b.register::<Query>();
    b.missing(["Query.found", "Query.pets", "Query.dog"]);
    data(
        &service(b, Query),
        r#"{ __schema { queryType { fields { name } } } __type(name: "Dog") { fields { name type { name kind } } interfaces { name } } found: __type(name: "Found") { possibleTypes { name } } }"#,
        concat!(
            r#"{"__schema":{"queryType":{"fields":[{"name":"found"},{"name":"pets"},{"name":"dog"}]}},"#,
            r#""__type":{"fields":[{"name":"name","type":{"name":null,"kind":"NON_NULL"}},{"name":"tricks","type":{"name":null,"kind":"NON_NULL"}},{"name":"owner","type":{"name":"Owner","kind":"OBJECT"}}],"interfaces":[{"name":"Pet"}]},"#,
            r#""found":{"possibleTypes":[{"name":"Cat"},{"name":"Dog"},{"name":"Fox"}]}}"#
        ),
    );
}

// ---- Where operations start ---------------------------------------------------------------

/// A mutation type and a subscription type that are missing need no object to start at, and their
/// fields fail as others do. A subscription is refused before anything is sent.
#[test]
fn mutations_and_subscriptions_that_are_missing() {
    let text = "
        type Query { name: String! }
        type Mutation { add(name: String!): Int drop: Int! }
        type Subscription { added(after: Int): Int dropped: Int! }
    ";
    let service = service(without(text, &["Mutation", "Subscription"]), query());
    data(&service, "{ name }", r#"{"name":"ada"}"#);
    fails(
        &service,
        r#"mutation { add(name: "a") again: add(name: "b") __typename }"#,
        &[("nothing resolves `Mutation.add` yet", 12, r#"["add"]"#), ("nothing resolves `Mutation.add` yet", 27, r#"["again"]"#)],
        r#"{"add":null,"again":null,"__typename":"Mutation"}"#,
    );
    fails(&service, "mutation { drop }", &[("nothing resolves `Mutation.drop` yet", 12, r#"["drop"]"#)], "null");
    assert_eq!(refused(&service, "subscription { added }"), (Step::Source, vec!["nothing resolves `Subscription.added` yet, at line 1, column 16".to_owned()]));
    assert_eq!(refused(&service, "subscription { dropped }"), (Step::Source, vec!["nothing resolves `Subscription.dropped` yet, at line 1, column 16".to_owned()]));
}

/// A subscription field that is missing is refused, and the one beside it is heard.
#[test]
fn a_missing_subscription_beside_another() {
    #[derive(Object)]
    struct Subscription;
    #[resolvers]
    impl Subscription {
        fn ticks(&self) -> EventStream<i32> {
            EventStream::of([1, 2])
        }
    }
    let mut b = from("type Query { name: String! } type Subscription { ticks: Int! noise: Int! }");
    b.register::<Subscription>();
    b.register::<Query>();
    b.missing(["Subscription.noise"]);
    let service = serve(built(b).serve().query(query()).subscription(Subscription));
    assert_eq!(refused(&service, "subscription { noise }"), (Step::Source, vec!["nothing resolves `Subscription.noise` yet, at line 1, column 16".to_owned()]));
    let mut ticks = block_on(service.subscribe("subscription { ticks }", None, None, Request::default())).unwrap_or_else(|refusal| panic!("{refusal:?}"));
    let replies: Vec<String> = std::iter::from_fn(|| block_on(ticks.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect();
    assert_eq!(replies, [r#"{"data":{"ticks":1}}"#, r#"{"data":{"ticks":2}}"#]);
}

/// Some of a mutation type may be there, and then a service needs its object.
#[test]
fn a_mutation_type_with_some_of_its_fields() {
    #[derive(Object)]
    struct Mutation;
    #[resolvers]
    impl Mutation {
        fn add(&self) -> i32 {
            1
        }
    }
    let with = || {
        let mut b = from("type Query { name: String! } type Mutation { add: Int! drop: Int }");
        b.register::<Query>();
        b.register::<Mutation>();
        b.missing(["Mutation.drop"]);
        built(b).serve().query(query())
    };
    let service = serve(with().mutation(Mutation));
    fails(&service, "mutation { add drop }", &[("nothing resolves `Mutation.drop` yet", 16, r#"["drop"]"#)], r#"{"add":1,"drop":null}"#);
    assert!(with().build().is_err());
}

// ---- The list ---------------------------------------------------------------------------

/// The list is what there is to do, exactly: what is on it and is there, or is no such thing of the
/// schema, is refused, each with the reason.
#[test]
fn what_cannot_be_missing() {
    let text = "
        type Query { name: String! user: User node: Node }
        type User implements Node { id: ID! }
        interface Node { id: ID! }
        union Found = User
        enum Color { RED }
        scalar Day
        input By { id: ID }
    ";
    #[derive(Object)]
    struct Query {
        name: String,
        user: Option<User>,
    }
    #[derive(Object)]
    struct User {
        id: Id,
    }
    let wrong = |missing: &[&str]| {
        let mut b = from(text);
        b.register::<Query>();
        b.missing(["Query.node"]).missing(missing.iter().copied());
        schema_errors(b)
    };
    for (name, problem) in [
        ("Person", "the schema has no type `Person`"),
        ("person.name", "the schema has no type `person`"),
        ("", "the schema has no type ``"),
        ("User.age", "`User` has no field `age` in the schema"),
        ("User.", "`User` has no field `` in the schema"),
        ("User.id.x", "`User` has no field `id.x` in the schema"),
        ("User", "the code has it"),
        ("User.id", "the code has it"),
        ("Query.name", "the code has it"),
        ("Query", "queries start there"),
        ("Node", "`Node` is an interface: what can be missing is an object type, or a field of one"),
        ("Node.id", "`Node` is an interface: what can be missing is an object type, or a field of one"),
        ("Found", "`Found` is a union: what can be missing is an object type, or a field of one"),
        ("Color", "`Color` is an enum: what can be missing is an object type, or a field of one"),
        ("Color.RED", "`Color` is an enum: what can be missing is an object type, or a field of one"),
        ("Day", "`Day` is a scalar: what can be missing is an object type, or a field of one"),
        ("By.id", "`By` is an input object: what can be missing is an object type, or a field of one"),
        ("__Type", "the schema has no type `__Type`"),
        ("Int", "the schema has no type `Int`"),
    ] {
        assert_eq!(wrong(&[name]), [format!("`{name}` cannot be missing: {problem}")], "{name}");
    }
    assert_eq!(wrong(&["User", "Nobody"]), ["`Nobody` cannot be missing: the schema has no type `Nobody`", "`User` cannot be missing: the code has it"]);
}

/// The same name twice says no more than once, and a field of a type that is missing whole says
/// nothing that the type does not.
#[test]
fn what_is_missing_twice() {
    let text = "type Query { name: String! age: Int user: User } type User { id: ID }";
    let service = service(without(text, &["Query.age", "Query.age", "Query.user", "User", "User.id"]), query());
    fails(&service, "{ age }", &[("nothing resolves `Query.age` yet", 3, r#"["age"]"#)], r#"{"age":null}"#);
}

/// Without files there is nothing that could be missing.
#[test]
fn what_is_missing_without_files() {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.missing(["Query.age"]);
    assert_eq!(schema_errors(b), ["something is said to be missing, and there are no files that have it"]);
    let mut b = Schema::builder();
    b.register::<Query>();
    b.missing([""; 0]);
    built(b);
}
