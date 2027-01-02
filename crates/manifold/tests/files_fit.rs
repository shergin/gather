//! Rust types that do not fit the schema of the files that they stand behind: one test for each way
//! not to, as somebody who writes derives meets it, with the message and its place.

mod files_kit;
mod schema_kit;

use files_kit::*;
use manifold::engine::{Flow, Sink};
use manifold::*;
use schema_kit::*;

/// What is said of the query type `Q` behind the schema `text`.
#[track_caller]
fn misfits<Q: ObjectType>(text: &str) -> Vec<String> {
    let mut b = from(text);
    b.register::<Q>();
    schema_errors(b)
}

/// It fits.
#[track_caller]
fn fits<Q: ObjectType>(text: &str) {
    let mut b = from(text);
    b.register::<Q>();
    built(b);
}

// ---- Fields -----------------------------------------------------------------------------

/// A field that only the one or only the other has, most often for a name that is written wrong:
/// both halves are said, and the one in the files with its place.
#[test]
fn a_field_that_only_one_has() {
    #[derive(Object)]
    struct Query {
        first_name: String,
        age: i32,
    }
    assert_eq!(
        misfits::<Query>("type Query {\n  firstname: String!\n  age: Int!\n}"),
        ["field `Query.firstName` is in the code, and not in the schema", "field `Query.firstname` is in the schema, and not in the code, in schema.graphql at line 2, column 3"]
    );
}

/// The type of a field is the one of the files, under as many lists. It may be null only where that
/// may, and need not be null there.
#[test]
fn a_field_of_another_type() {
    #[derive(Object)]
    struct Query {
        count: i32,
        names: Vec<Option<String>>,
        me: Option<User>,
    }
    #[derive(Object)]
    struct User {
        ok: bool,
    }
    let with = |count: &str, names: &str, me: &str| format!("type Query {{\n  count: {count}\n  names: {names}\n  me: {me}\n}}\ntype User {{ ok: Boolean }}\ntype Person {{ ok: Boolean }}");
    fits::<Query>(&with("Int!", "[String]!", "User"));
    fits::<Query>(&with("Int", "[String]", "User"));
    assert_eq!(
        misfits::<Query>(&with("Int!", "[String!]!", "User!")),
        [
            "field `Query.me` is of type `User!` in the schema, and of type `User` in the code, which may be null where the schema is not, in schema.graphql at line 4, column 3",
            "field `Query.names` is of type `[String!]!` in the schema, and of type `[String]!` in the code, which may be null where the schema is not, in schema.graphql at line 3, column 3",
        ]
    );
    assert_eq!(
        misfits::<Query>(&with("Float!", "[[String]]", "Person")),
        [
            "field `Query.count` is of type `Float!` in the schema, and of type `Int!` in the code, in schema.graphql at line 2, column 3",
            "field `Query.me` is of type `Person` in the schema, and of type `User` in the code, in schema.graphql at line 4, column 3",
            "field `Query.names` is of type `[[String]]` in the schema, and of type `[String]!` in the code, in schema.graphql at line 3, column 3",
        ]
    );
}

// ---- Arguments --------------------------------------------------------------------------

/// The same for an argument, of a method and of a struct of arguments.
#[test]
fn an_argument_that_only_one_has() {
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct Page {
        first: Option<i32>,
        before: Option<i32>,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn by_name(&self, limit: Option<i32>) -> i32 {
            limit.unwrap_or(0)
        }
        fn by_value(&self, Args(page): Args<Page>) -> i32 {
            page.first.unwrap_or(0)
        }
    }
    assert_eq!(
        misfits::<Query>("type Query {\n  byName(first: Int): Int!\n  byValue(\n    first: Int,\n    after: Int\n  ): Int!\n}"),
        [
            "argument `Query.byName(first:)` is in the schema, and not in the code, in schema.graphql at line 2, column 10",
            "argument `Query.byName(limit:)` is in the code, and not in the schema",
            "argument `Query.byValue(after:)` is in the schema, and not in the code, in schema.graphql at line 5, column 5",
            "argument `Query.byValue(before:)` is in the code, and not in the schema",
        ]
    );
}

/// What an argument is read as takes null where the files let a client give null, and the same type.
/// An argument with a default may be given null too, if its type does not say that it may not.
#[test]
fn an_argument_of_another_type() {
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn page(&self, first: i32, after: Option<&str>) -> String {
            format!("{first} {after:?}")
        }
    }
    let with = |first: &str, after: &str| format!("type Query {{ page(first: {first}, after: {after}): String }}");
    fits::<Query>(&with("Int!", "String"));
    fits::<Query>(&with("Int! = 10", "String!"));
    fits::<Query>(&with("Int!", "String = \"a\""));
    let null =
        "argument `Query.page(first:)` is of type `Int` in the schema, and of type `Int!` in the code, which takes no null where the schema does, in schema.graphql at line 1, column 19";
    assert_eq!(misfits::<Query>(&with("Int = 10", "String")), [null]);
    assert_eq!(misfits::<Query>(&with("Int", "String")), [null]);
    assert_eq!(
        misfits::<Query>(&with("Float!", "ID")),
        [
            "argument `Query.page(after:)` is of type `ID` in the schema, and of type `String` in the code, in schema.graphql at line 1, column 34",
            "argument `Query.page(first:)` is of type `Float!` in the schema, and of type `Int!` in the code, in schema.graphql at line 1, column 19",
        ]
    );
}

/// The default is the files' to say. One that Rust says besides and that is another, or that the files
/// do not have, would never be given.
#[test]
fn a_default_that_the_files_do_not_have() {
    #[derive(Enum, Clone, Copy)]
    enum Order {
        Up,
        Down,
    }
    #[derive(InputObject, Clone)]
    #[allow(dead_code)]
    struct Filter {
        #[graphql(default = 3)]
        most: i32,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn page(&self, #[graphql(default = 20)] first: i32, #[graphql(default = Order::Up)] order: Order, filter: Option<Filter>) -> i32 {
            first + matches!(order, Order::Down) as i32 + filter.is_some() as i32
        }
    }
    let text = "enum Order { UP DOWN }\ninput Filter {\n  most: Int!\n}\ntype Query {\n  page(first: Int! = 10, order: Order! = DOWN, filter: Filter): Int\n}";
    assert_eq!(
        misfits::<Query>(text),
        [
            "argument `Query.page(first:)` is `10` in the schema where it is not given, and is `20` in the code, in schema.graphql at line 6, column 8",
            "argument `Query.page(order:)` is `DOWN` in the schema where it is not given, and is `UP` in the code, in schema.graphql at line 6, column 26",
            "input field `Filter.most` has no default in the schema, and is `3` in the code, in schema.graphql at line 3, column 3",
        ]
    );
}

// ---- Input objects and enums --------------------------------------------------------------

/// A field of an input object is held to the files as an argument is.
#[test]
fn a_field_of_an_input_object() {
    #[derive(InputObject, Clone)]
    #[allow(dead_code)]
    struct Filter {
        word: String,
        size: Option<i32>,
        owner: Option<Id>,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn find(&self, filter: Filter) -> String {
            filter.word
        }
    }
    let with = |fields: &str| format!("type Query {{ find(filter: Filter!): String }}\ninput Filter {{\n{fields}\n}}");
    fits::<Query>(&with("word: String! = \"a\", size: Int, owner: ID!"));
    assert_eq!(
        misfits::<Query>(&with("word: String = \"a\"\nsize: [Int]\ncolor: Int")),
        [
            "input field `Filter.color` is in the schema, and not in the code, in schema.graphql at line 5, column 1",
            "input field `Filter.owner` is in the code, and not in the schema",
            "input field `Filter.size` is of type `[Int]` in the schema, and of type `Int` in the code, in schema.graphql at line 4, column 1",
            "input field `Filter.word` is of type `String` in the schema, and of type `String!` in the code, which takes no null where the schema does, in schema.graphql at line 3, column 1",
        ]
    );
}

/// A client may give any value of the files' enum, and is told any of them, so Rust has them all and
/// no others.
#[test]
fn the_values_of_an_enum() {
    #[derive(Enum, Clone, Copy)]
    #[allow(dead_code)]
    enum Level {
        Low,
        VeryHigh,
    }
    #[derive(Object)]
    struct Query {
        level: Level,
    }
    fits::<Query>("type Query { level: Level } enum Level { VERY_HIGH LOW }");
    assert_eq!(
        misfits::<Query>("type Query { level: Level }\nenum Level {\n  LOW\n  HIGH\n}"),
        ["value `Level.HIGH` is in the schema, and not in the code, in schema.graphql at line 4, column 3", "value `Level.VERY_HIGH` is in the code, and not in the schema"]
    );
}

// ---- Interfaces and unions ----------------------------------------------------------------

/// A union and an interface have the object types of the files, and no others. One that Rust has no
/// type for is said to be so, and one that it has and that is not in the enum another way.
#[test]
fn the_object_types_of_an_abstract_type() {
    macro_rules! objects {
        ($($name:ident)*) => {$(
            #[derive(Object)]
            struct $name {
                id: Id,
            }
        )*};
    }
    objects!(Cat Dog Fox);
    #[derive(Union)]
    #[allow(dead_code)]
    enum Found {
        Cat(Cat),
        Fox(Fox),
    }
    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    #[allow(dead_code)]
    enum Node {
        Cat(Cat),
        Fox(Fox),
    }
    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        #[allow(dead_code)]
        none: (),
        dog: Option<Dog>,
    }
    #[resolvers]
    impl Query {
        fn found(&self) -> Option<Found> {
            None
        }
        fn node(&self) -> Option<Node> {
            None
        }
    }
    let text = |abstracts: &str, types: &str| format!("type Query {{ found: Found node: Node dog: Dog }} interface Node {{ id: ID! }}\n{abstracts}\n{types}");
    let types = "type Cat implements Node { id: ID! } type Fox implements Node { id: ID! } type Dog { id: ID! }";
    fits::<Query>(&text("union Found = Fox | Cat", types));
    assert_eq!(
        misfits::<Query>(&text(
            "union Found = Cat | Dog | Owl",
            "type Cat implements Node { id: ID! }\ntype Dog implements Node { id: ID! }\ntype Owl implements Node { id: ID! }\ntype Fox { id: ID! }"
        )),
        [
            "type `Dog` implements interface `Node` in the schema, and not in the code, in schema.graphql at line 4, column 6",
            "type `Dog` is in union `Found` in the schema, and not in the code, in schema.graphql at line 4, column 6",
            "type `Fox` implements interface `Node` in the code, and not in the schema",
            "type `Fox` is in union `Found` in the code, and not in the schema",
            "type `Owl` implements interface `Node`, and is not in the code, in schema.graphql at line 5, column 6",
            "type `Owl` is in union `Found`, and is not in the code, in schema.graphql at line 5, column 6",
        ]
    );
}

// ---- Types --------------------------------------------------------------------------------

/// A Rust type that the files do not have, of every kind, each by its name in a schema: a type of the
/// files has another then, or none.
#[test]
fn a_type_that_only_the_code_has() {
    #[derive(Object)]
    struct Query {
        ok: bool,
    }
    #[derive(Object)]
    struct Cat {
        ok: bool,
    }
    #[derive(Union)]
    #[allow(dead_code)]
    enum Found {
        Cat(Cat),
    }
    #[derive(Interface)]
    #[graphql(fields = ["ok"])]
    #[allow(dead_code)]
    enum Pet {
        Cat(Cat),
    }
    #[derive(Enum)]
    #[allow(dead_code)]
    enum Color {
        Red,
    }
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        ok: bool,
    }
    let mut b = from("type Query { ok: Boolean! } type Kat { ok: Boolean! }");
    b.register::<Query>();
    b.register_union::<Found>();
    b.register_interface::<Pet>();
    b.register_enum::<Color>();
    b.register_input_object::<Filter>();
    b.register_scalar::<Day>();
    let only = |what: &str| {
        // The Rust type of a scalar may be another crate's, so it is said how its name is changed.
        let renamed = if what.starts_with("scalar") { ": if it has another name there, `register_scalar_as` gives it that" } else { "" };
        format!("{what} is in the code, and not in the schema{renamed}")
    };
    assert_eq!(schema_errors(b), ["enum `Color`", "input object `Filter`", "interface `Pet`", "scalar `Day`", "type `Cat`", "union `Found`"].map(only));
}

#[derive(Scalar)]
#[allow(dead_code)]
struct Day(i32);

impl ScalarType for Day {
    const NAME: &'static str = "Day";

    fn read(value: &Value) -> Result<Day, String> {
        value.as_i32().map(Day).ok_or("it is not a number of a day".into())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

/// One name that is one kind of type in the files and another in Rust. Nothing else is said of it.
#[test]
fn a_type_of_another_kind() {
    #[derive(Object)]
    struct Role {
        name: String,
    }
    #[derive(Object)]
    struct Query {
        role: Option<Role>,
        day: Option<Day>,
    }
    assert_eq!(
        misfits::<Query>("type Query { role: Role day: Day }\nenum Role { ADMIN }\nenum Day { MONDAY }"),
        [
            "`Day` is an enum in the schema, and a scalar in the code, in schema.graphql at line 3, column 6",
            "`Role` is an enum in the schema, and an object type in the code, in schema.graphql at line 2, column 6"
        ]
    );
}

/// Two Rust types of one name are refused with files as without, whichever of them fits.
#[test]
fn two_types_of_one_name() {
    mod other {
        #[derive(manifold::Object)]
        pub struct User {
            pub age: i32,
        }
    }
    #[derive(Object)]
    struct User {
        name: String,
    }
    #[derive(Object)]
    struct Query {
        one: Option<User>,
        two: Option<other::User>,
    }
    let name = std::any::type_name::<User>();
    assert_eq!(
        misfits::<Query>("type Query { one: User two: User } type User { name: String! }"),
        [format!("type `User` is two Rust types, `{name}` and `{}`: one of them has to have another name", std::any::type_name::<other::User>())]
    );
}

// ---- Where operations start ---------------------------------------------------------------

/// The files say where operations start. The code has those types, and says the same of them or
/// nothing.
#[test]
fn where_operations_start() {
    #[derive(Object)]
    struct Root {
        ok: bool,
    }
    #[derive(Object)]
    struct Change {
        ok: bool,
    }
    #[derive(Object)]
    struct Query {
        ok: bool,
    }
    let text = "schema {\n  query: Root\n  mutation: Change\n}\ntype Root { ok: Boolean }\ntype Change { ok: Boolean }\ntype Query { ok: Boolean }";
    let with = |say: fn(&mut SchemaBuilder)| {
        let mut b = from(text);
        say(&mut b);
        b
    };
    let whole = built(with(|b| {
        b.register::<Root>();
        b.register::<Change>();
    }));
    // A type with no Rust type that nothing of the code leads to needs none.
    assert_eq!(whole.definition().query_type().name(), "Root");
    let service = serve(whole.serve().query(Root { ok: true }).mutation(Change { ok: false }));
    data(&service, "mutation { ok }", r#"{"ok":false}"#);
    built(with(|b| {
        let (root, change) = (b.register::<Root>(), b.register::<Change>());
        b.query(root).mutation(change);
    }));
    assert_eq!(
        schema_errors(with(|b| _ = b.register::<Query>())),
        [
            "mutations start at `Change`, which is not in the code, in schema.graphql at line 6, column 6",
            "queries start at `Root`, which is not in the code, in schema.graphql at line 5, column 6"
        ]
    );
    assert_eq!(
        schema_errors(with(|b| {
            let (root, change) = (b.register::<Root>(), b.register::<Change>());
            b.query(change).mutation(root).subscription(root);
        })),
        [
            "mutations start at `Change` in the schema, and at `Root` in the code, in schema.graphql at line 3, column 3",
            "queries start at `Root` in the schema, and at `Change` in the code, in schema.graphql at line 2, column 3",
            "subscriptions start at `Root` in the code, and the schema has none",
        ]
    );
}

/// A subscription type in Rust that the files do not have, and one that they have and Rust has not.
#[test]
fn a_subscription_type_that_only_one_has() {
    #[derive(Object)]
    struct Query {
        ok: bool,
    }
    #[derive(Object)]
    struct Subscription;
    #[resolvers]
    impl Subscription {
        fn ticks(&self) -> EventStream<i32> {
            EventStream::of([1])
        }
    }
    let mut b = from("type Query { ok: Boolean }");
    b.register::<Query>();
    b.register::<Subscription>();
    assert_eq!(schema_errors(b), ["type `Subscription` is in the code, and not in the schema"]);
    assert_eq!(
        misfits::<Query>("type Query { ok: Boolean } type Subscription { ticks: Int }"),
        ["subscriptions start at `Subscription`, which is not in the code, in schema.graphql at line 1, column 33"]
    );
}

// ---- All of it ----------------------------------------------------------------------------

/// Everything that does not fit is one list: type by type in the order of the files, and then the
/// types that only the code has.
#[test]
fn everything_that_does_not_fit_is_said_together() {
    #[derive(Object)]
    struct Query {
        user: User,
        extra: i32,
    }
    #[derive(Object)]
    struct User {
        name: Option<String>,
    }
    #[derive(Object)]
    struct Spare {
        ok: bool,
    }
    let mut b = Schema::builder();
    b.files([("user.graphql", "type User {\n  name: String!\n  age: Int\n}"), ("query.graphql", "type Query { user: User! }")]);
    b.register::<Query>();
    b.register::<Spare>();
    let Err(SchemaError::Schema(errors)) = b.build() else { panic!("it is refused") };
    assert_eq!(
        errors.iter().map(|error| error.to_string()).collect::<Vec<_>>(),
        [
            "field `User.age` is in the schema, and not in the code, in user.graphql at line 3, column 3",
            "field `User.name` is of type `String!` in the schema, and of type `String` in the code, which may be null where the schema is not, in user.graphql at line 2, column 3",
            "field `Query.extra` is in the code, and not in the schema",
            "type `Spare` is in the code, and not in the schema",
        ]
    );
    assert_eq!(errors.iter().map(|error| error.file()).collect::<Vec<_>>(), [Some("user.graphql"), Some("user.graphql"), None, None]);
}

/// Files that are no schema are told of by themselves: what fits is asked when they are right. Files
/// that are not even text of the language come before that.
#[test]
fn files_that_are_no_schema() {
    #[derive(Object)]
    struct Query {
        nothing: i32,
    }
    let wrong = |files: &[(&str, &str)]| {
        let mut b = Schema::builder();
        b.files(files.iter().copied());
        b.register::<Query>();
        schema_errors(b)
    };
    assert_eq!(
        wrong(&[("query.graphql", "type Query { user: User }"), ("post.graphql", "type Post {\n  by: Person\n}")]),
        ["type `Person` is not defined, in post.graphql at line 2, column 7", "type `User` is not defined, in query.graphql at line 1, column 20",]
    );
    let unread = wrong(&[("query.graphql", "type Query { user: User }"), ("post.graphql", "type Post {\n  by Person\n}"), ("tag.graphql", "type")]);
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(unread.iter().any(|error| error.ends_with("in post.graphql at line 2, column 6")) && unread.iter().any(|error| error.contains(", in tag.graphql at line 1")), "{unread:?}");
    assert_eq!(
        wrong(&[("query.graphql", "extend type Query { nothing: Int! }")]),
        ["type `Query` is extended, and is not defined: define it, or let extensions define (`extensions_define`), in query.graphql at line 1, column 13"]
    );
}

/// What is wrong with the code by itself is told of when the schema is right, as without files.
#[test]
fn code_that_is_wrong_by_itself() {
    struct Query;
    let mut b = from("type Query { a(by: Int): Int }");
    let query = b.object::<Query>("Query");
    b.field(query, "a", INT, |_: &Query| 1).argument("by", INT).cost(3);
    assert_eq!(code_errors(b), ["field `Query.a` is not resolved by an effect, and only an effect has a cost"]);
}
