//! Directives of a schema's own, applied from Rust types: the option `directives` in every place
//! that has it, the same by hand, what can stand as the list of them and as an argument, and
//! what is wrong with one where it is applied. What does not compile is in `derive_errors`.

mod schema_kit;

use std::sync::{Arc, LazyLock};

use manifold::data::{self, DirectiveLocation as Place};
use manifold::*;
use schema_kit::*;

/// A name on something: what most directives here are.
fn tag(name: &str) -> Directive {
    Directive::new("tag").argument("name", name)
}

/// Defines `@tag(name: String!)`, which may stand at any place of a type system, any number of
/// times.
fn define_tag(b: &mut SchemaBuilder) {
    use Place::*;
    let places = [Schema, Scalar, Object, FieldDefinition, ArgumentDefinition, Interface, Union, Enum, EnumValue, InputObject, InputFieldDefinition];
    let mut tag = places.into_iter().fold(b.data().directive("tag").repeatable(), |tag, place| tag.location(place));
    tag.argument("name", STRING.non_null().written());
}

/// The schema that has the type `T`, and `@tag`.
#[track_caller]
fn schema<T: ObjectType>() -> Schema {
    let mut b = Schema::builder();
    b.register::<T>();
    define_tag(&mut b);
    built(b)
}

/// Everything in a schema that directives are applied to, in the schema's order, each with its
/// directives: `Query.posts(first:)` with `@tag(name: "a") @tag(name: "b")`.
fn applied(schema: &data::Schema) -> Vec<(String, String)> {
    fn add(found: &mut Vec<(String, String)>, at: String, directives: data::List<'_, data::Directive<'_>>) {
        let written = directives.iter().map(|directive| {
            let arguments: Vec<String> = directive.arguments().iter().map(|argument| format!("{}: {}", argument.name(), argument.value())).collect();
            if arguments.is_empty() { format!("@{}", directive.name()) } else { format!("@{}({})", directive.name(), arguments.join(", ")) }
        });
        if !directives.is_empty() {
            found.push((at, written.collect::<Vec<_>>().join(" ")));
        }
    }
    let mut found = Vec::new();
    for ty in schema.types() {
        let name = ty.name();
        add(&mut found, name.to_owned(), ty.directives());
        for field in ty.fields() {
            add(&mut found, format!("{name}.{}", field.name()), field.directives());
            for argument in field.arguments() {
                add(&mut found, format!("{name}.{}({}:)", field.name(), argument.name()), argument.directives());
            }
        }
        for value in ty.values() {
            add(&mut found, format!("{name}.{}", value.name()), value.directives());
        }
        for field in ty.input_fields() {
            add(&mut found, format!("{name}.{}", field.name()), field.directives());
        }
    }
    found
}

/// Checks what of a schema has directives applied to it, and which: nothing else has any.
#[track_caller]
fn check(schema: &Schema, expected: &[(&str, &str)]) {
    let found = applied(schema.definition());
    let found: Vec<(&str, &str)> = found.iter().map(|(at, directives)| (&**at, &**directives)).collect();
    assert_eq!(found, expected);
}

/// The same where every directive is an `@tag`: the names of each thing's, apart by a blank.
#[track_caller]
fn check_tags(schema: &Schema, expected: &[(&str, &str)]) {
    let written: Vec<String> = expected.iter().map(|(_, names)| names.split(' ').map(|name| format!("@tag(name: {name:?})")).collect::<Vec<_>>().join(" ")).collect();
    check(schema, &expected.iter().zip(&written).map(|((at, _), written)| (*at, &**written)).collect::<Vec<_>>());
}

/// The schema as text, without the definition of `@tag`. The text reads back as the same schema.
#[track_caller]
fn text(schema: &Schema) -> String {
    let text = schema.definition().to_string();
    let again: data::Schema = text.parse().unwrap_or_else(|errors| panic!("{errors}\n{text}"));
    assert_eq!(applied(&again), applied(schema.definition()));
    assert_eq!(again.to_string(), text);
    text.split("\n\n").filter(|part| !part.starts_with("directive ")).collect::<Vec<_>>().join("\n\n")
}

// ---- Every place -------------------------------------------------------------------------

// A type with a directive at every place that the macros let one be at, each named as the place
// it is at.

#[derive(Object)]
#[graphql(directives = [tag("object")])]
struct Query {
    #[graphql(directives = [tag("field")])]
    id: i32,
    #[graphql(skip)]
    #[allow(dead_code)]
    skipped: i32,
    node: Option<Node>,
    found: Option<Found>,
}

#[resolvers]
impl Query {
    #[graphql(directives = [tag("method")])]
    fn all(
        &self,
        #[graphql(directives = [tag("value")])] number: i32,
        #[graphql(directives = [tag("text")], name = "called")] word: &str,
        #[graphql(directives = [tag("maybe")])] other_word: Option<&str>,
        #[graphql(directives = [tag("list")], default = vec![1])] numbers: &[i32],
        #[graphql(directives = [tag("input")])] filter: Option<Filter>,
        plain: Option<i32>,
    ) -> Level {
        let _ = (number, word, other_word, numbers, filter.map(|filter| filter.least + filter.skipped), plain);
        Level::VeryHigh
    }

    fn whole(&self, Args(window): Args<Window>) -> i32 {
        window.first + window.skipped
    }

    #[graphql(directives = [tag("both")])]
    fn whole_too(&self, window: Args<'_, Window>) -> i32 {
        window.0.first
    }
}

#[derive(Enum, Clone, Copy)]
#[graphql(directives = [tag("enum")])]
enum Level {
    #[allow(dead_code)]
    Low,
    #[graphql(directives = [tag("enum_value")])]
    VeryHigh,
}

#[derive(InputObject, Clone)]
#[graphql(directives = [tag("input_object")])]
struct Filter {
    #[graphql(directives = [tag("input_field")], default = 1)]
    least: i32,
    #[graphql(skip)]
    skipped: i32,
}

#[derive(Arguments)]
struct Window {
    #[graphql(directives = [tag("argument")], default = 1)]
    first: i32,
    #[graphql(skip)]
    skipped: i32,
}

#[derive(Interface)]
#[graphql(directives = [tag("interface")], fields = ["id"])]
enum Node {
    Post(Arc<Post>),
}

#[derive(Union)]
#[graphql(directives = [tag("union")])]
enum Found {
    Post(Arc<Post>),
}

#[derive(Object)]
struct Post {
    id: i32,
}

fn query() -> Query {
    let post = Arc::new(Post { id: 7 });
    Query { id: 1, skipped: 2, node: Some(Node::Post(post.clone())), found: Some(Found::Post(post)) }
}

#[test]
fn a_directive_at_every_place() {
    let schema = schema::<Query>();
    check_tags(
        &schema,
        &[
            ("Query", "object"),
            ("Query.id", "field"),
            ("Query.all", "method"),
            ("Query.all(number:)", "value"),
            ("Query.all(called:)", "text"),
            ("Query.all(otherWord:)", "maybe"),
            ("Query.all(numbers:)", "list"),
            ("Query.all(filter:)", "input"),
            ("Query.whole(first:)", "argument"),
            ("Query.wholeToo", "both"),
            ("Query.wholeToo(first:)", "argument"),
            ("Node", "interface"),
            ("Found", "union"),
            ("Level", "enum"),
            ("Level.VERY_HIGH", "enum_value"),
            ("Filter", "input_object"),
            ("Filter.least", "input_field"),
        ],
    );
    assert_eq!(
        text(&schema),
        r#"type Query @tag(name: "object") {
  id: Int! @tag(name: "field")
  node: Node
  found: Found
  all(number: Int! @tag(name: "value"), called: String! @tag(name: "text"), otherWord: String @tag(name: "maybe"), numbers: [Int!]! = [1] @tag(name: "list"), filter: Filter @tag(name: "input"), plain: Int): Level! @tag(name: "method")
  whole(first: Int! = 1 @tag(name: "argument")): Int!
  wholeToo(first: Int! = 1 @tag(name: "argument")): Int! @tag(name: "both")
}

interface Node @tag(name: "interface") {
  id: Int!
}

type Post implements Node {
  id: Int!
}

union Found @tag(name: "union") = Post

enum Level @tag(name: "enum") {
  LOW
  VERY_HIGH @tag(name: "enum_value")
}

input Filter @tag(name: "input_object") {
  least: Int! = 1 @tag(name: "input_field")
}"#
    );
}

/// What a request is answered with does not change for a directive.
#[test]
fn a_type_with_directives_answers() {
    let mut b = Schema::builder();
    b.register::<Query>();
    define_tag(&mut b);
    let service = service(b, query());
    data(
        &service,
        r#"{ id node { id } found { __typename } all(number: 1, called: "a", filter: {}) whole(first: 3) wholeToo }"#,
        r#"{"id":1,"node":{"id":7},"found":{"__typename":"Post"},"all":"VERY_HIGH","whole":3,"wholeToo":1}"#,
    );
}

#[test]
fn the_example_of_the_readme() {
    use manifold::data::DirectiveLocation;
    use manifold::{Directive, Enum, Object, STRING, Schema, SchemaError, resolvers};

    /// Who looks after a part of the schema.
    fn owner(team: &str) -> Directive {
        Directive::new("owner").argument("team", team)
    }

    #[derive(Enum, Clone, Copy)]
    enum Order {
        Title,
        #[graphql(directives = [owner("search")])]
        BestMatch,
    }

    #[derive(Object)]
    #[graphql(directives = [owner("library")])]
    struct Query {
        #[graphql(directives = [owner("accounts"), owner(Self::SECOND)])]
        readers: i32,
    }

    #[resolvers]
    impl Query {
        const SECOND: &str = "support";

        #[graphql(directives = [owner("search")])]
        fn titles(&self, word: &str, #[graphql(directives = [owner("library")], default = Order::Title)] order: Order) -> Vec<String> {
            match order {
                Order::Title => vec![format!("About {word}")],
                Order::BestMatch => vec![word.to_owned()],
            }
        }
    }

    /// What the directive is, and where it may stand, is said once, of the schema.
    fn schema() -> Result<Schema, SchemaError> {
        let mut b = Schema::builder();
        b.register::<Query>();
        let mut owner = b.data().directive("owner").repeatable();
        for place in [DirectiveLocation::Object, DirectiveLocation::FieldDefinition, DirectiveLocation::ArgumentDefinition, DirectiveLocation::EnumValue] {
            owner = owner.location(place);
        }
        owner.argument("team", STRING.non_null().written());
        b.build()
    }

    let schema = schema().unwrap();
    assert_eq!(
        schema.definition().to_string(),
        r#"directive @owner(team: String!) repeatable on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | ENUM_VALUE

type Query @owner(team: "library") {
  readers: Int! @owner(team: "accounts") @owner(team: "support")
  titles(word: String!, order: Order! = TITLE @owner(team: "library")): [String!]! @owner(team: "search")
}

enum Order {
  TITLE
  BEST_MATCH @owner(team: "search")
}"#
    );
    data(&serve(schema.serve().query(Query { readers: 2 })), r#"{ readers titles(word: "ants") }"#, r#"{"readers":2,"titles":["About ants"]}"#);
}

// ---- By hand -----------------------------------------------------------------------------

/// A scalar of the schema's own, which has its directives from the builder alone.
#[derive(Scalar, Clone)]
struct Cents(i32);

impl ScalarType for Cents {
    const NAME: &'static str = "Cents";

    fn read(value: &Value) -> Result<Cents, String> {
        value.as_i32().map(Cents).ok_or("it is not a whole number of cents".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

/// Every kind of type is given directives by the one method, under wrappers or not, before its
/// fields are added or after, and so is one that was registered.
#[test]
fn a_type_by_hand() {
    struct Root;
    let mut b = Schema::builder();
    let query = b.object::<Root>("Query");
    b.apply(query, [tag("object")]);
    let (node, found) = (b.interface("Node"), b.union("Found"));
    let (date, level, filter) = (b.scalar("Date"), b.enumeration("Level", ["LOW"]), b.input_object("Filter"));
    let (cents, post) = (b.register_scalar::<Cents>(), b.register::<Post>());
    b.member(found, post).implement(post, node);
    b.declare(node, "id", INT.non_null());
    b.input_field(filter, "least", INT, None);
    b.apply(node, [tag("interface")]).apply(found.list(), [tag("union")]).apply(date.non_null(), [tag("scalar")]);
    b.apply(level, [tag("enum")]).apply(filter, [tag("input")]).apply(cents, [tag("registered")]).apply(post, [tag("derived")]);
    b.field(query, "node", node, |_: &Root| None::<&Post>).argument("date", date).argument("level", level).argument("filter", filter);
    b.field(query, "found", found, |_: &Root| None::<&Post>).argument("cents", cents);
    // A scalar that is built in is extended.
    b.apply(INT, [tag("built_in")]);
    define_tag(&mut b);

    let schema = built(b);
    check_tags(
        &schema,
        &[
            ("Int", "built_in"),
            ("Query", "object"),
            ("Node", "interface"),
            ("Found", "union"),
            ("Date", "scalar"),
            ("Level", "enum"),
            ("Filter", "input"),
            ("Cents", "registered"),
            ("Post", "derived"),
        ],
    );
    assert_eq!(
        text(&schema),
        r#"extend scalar Int @tag(name: "built_in")

type Query @tag(name: "object") {
  node(date: Date, level: Level, filter: Filter): Node
  found(cents: Cents): Found
}

interface Node @tag(name: "interface") {
  id: Int!
}

union Found @tag(name: "union") = Post

scalar Date @tag(name: "scalar")

enum Level @tag(name: "enum") {
  LOW
}

input Filter @tag(name: "input") {
  least: Int
}

scalar Cents @tag(name: "registered")

type Post implements Node @tag(name: "derived") {
  id: Int!
}"#
    );
}

/// A field of an object type, of an interface and of a subscription, and their arguments: those
/// added one by one, and those of a type that declares its own.
#[test]
fn a_field_by_hand() {
    struct Root;
    struct Hand;
    impl Arguments for Hand {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument("first", INT).argument_or("after", INT, 1);
            arguments.apply("first", [tag("first")]).apply("after", vec![tag("after")]).apply("after", [tag("last")]).describe("first", "How many.");
        }

        fn read(_: &ArgumentSet) -> Result<Hand, String> {
            Ok(Hand)
        }
    }

    let mut b = Schema::builder();
    let (query, subscription, node) = (b.object::<Root>("Query"), b.object::<Root>("Subscription"), b.interface("Node"));
    b.implement(query, node);
    b.field(query, "a", INT, |_: &Root| 1)
        .apply([tag("field")])
        .argument("x", INT)
        .apply_to_argument("x", [tag("x")])
        .argument_or("y", INT, 2)
        .argument("z", INT)
        .apply_to_argument("z", [tag("z")])
        .apply_to_argument("x", [tag("more")])
        .description("Said.")
        .apply([tag("again")]);
    b.field(query, "b", INT, |_: &Root, _: Args<Hand>| 1).args::<Hand>().apply_to_argument("after", [tag("field")]);
    b.declare(node, "a", INT).argument("x", INT).apply_to_argument("x", [tag("declared_x")]).apply([tag("declared")]);
    b.subscribe(subscription, "c", INT, |_: &Root| EventStream::of([1])).argument("x", INT).apply([tag("event")]).apply_to_argument("x", [tag("of_event")]);
    define_tag(&mut b);

    let schema = built(b);
    check_tags(
        &schema,
        &[
            ("Query.a", "field again"),
            ("Query.a(x:)", "x more"),
            ("Query.a(z:)", "z"),
            ("Query.b(first:)", "first"),
            ("Query.b(after:)", "after last field"),
            ("Subscription.c", "event"),
            ("Subscription.c(x:)", "of_event"),
            ("Node.a", "declared"),
            ("Node.a(x:)", "declared_x"),
        ],
    );
    let field = schema.definition().query_type().field("a").unwrap();
    assert_eq!(field.description(), Some("Said."));
    assert_eq!(field.argument("y").unwrap().default_value(), Some(&Value::from(2)));
}

/// An argument that two fields have from one type is given its directives in both, and what one
/// of them adds is its own.
#[test]
fn arguments_of_one_type_in_two_fields() {
    struct Root;
    let mut b = Schema::builder();
    let query = b.object::<Root>("Query");
    b.field(query, "a", INT, |_: &Root, _: Args<Window>| 1).args::<Window>().apply_to_argument("first", [tag("own")]);
    b.field(query, "b", INT, |_: &Root, _: Args<Window>| 1).args::<Window>();
    define_tag(&mut b);
    check_tags(&built(b), &[("Query.a(first:)", "argument own"), ("Query.b(first:)", "argument")]);
}

/// A type that is registered again is not given its directives again, and what is applied to it
/// by hand comes after its own.
#[test]
fn a_type_has_its_directives_once() {
    let mut b = Schema::builder();
    define_tag(&mut b);
    let query = b.register::<Query>();
    b.register::<Query>();
    let level = b.register_enum::<Level>();
    b.register_enum::<Level>();
    b.apply(query, [tag("by_hand")]).apply(level, [tag("by_hand")]).apply(level, [tag("last")]);
    let schema = built(b);
    let found = applied(schema.definition());
    let of = |at: &str| found.iter().filter(|(of, _)| of == at).map(|(_, directives)| &**directives).collect::<Vec<_>>();
    assert_eq!(of("Query"), [r#"@tag(name: "object") @tag(name: "by_hand")"#]);
    assert_eq!(of("Level"), [r#"@tag(name: "enum") @tag(name: "by_hand") @tag(name: "last")"#]);
    assert_eq!(of("Query.id"), [r#"@tag(name: "field")"#]);
}

// ---- The list ----------------------------------------------------------------------------

const TEAM: &str = "readers";

static SHARED: LazyLock<Vec<Directive>> = LazyLock::new(|| vec![tag("one"), tag("two")]);

/// A list that is made by a function, of any kind that can be gone through.
fn owners(names: &[&str]) -> Vec<Directive> {
    names.iter().map(|name| tag(name)).collect()
}

fn lazily(up_to: i32) -> impl Iterator<Item = Directive> {
    (1..=up_to).map(|number| tag(&number.to_string()))
}

fn pair<A: Default + ToString, B: Default + ToString>() -> [Directive; 2] {
    [tag(&A::default().to_string()), tag(&B::default().to_string())]
}

/// Directives stand in the order of their list, as often as they are there, and a list is
/// whatever can be gone through: on a type, on a field, on a method and on an argument alike.
#[test]
fn what_is_a_list() {
    #[derive(Object)]
    #[graphql(name = "Query", directives = vec![tag("b"), tag("a"), tag("c"), tag("a")])]
    struct Lists {
        #[graphql(directives = [tag("b"), tag("a"), tag("b"), tag("b")])]
        array: i32,
        #[graphql(directives = [tag("a")],)]
        comma_at_the_end: i32,
        #[graphql(directives = [])]
        empty: i32,
        #[graphql(directives = Vec::new())]
        empty_vec: i32,
        #[graphql(directives = None)]
        none: i32,
        #[graphql(directives = Some(tag("some")))]
        some: i32,
        #[graphql(directives = (1..4).rev().map(|number| tag(&number.to_string())))]
        iterator: i32,
        #[graphql(directives = owners(&["x", "y"]))]
        function: i32,
        #[graphql(directives = lazily(2))]
        iterator_of_a_function: i32,
        #[graphql(directives = [tag("first")].into_iter().chain(owners(&["y"])).chain(None))]
        chain: i32,
        #[graphql(directives = SHARED.iter().cloned())]
        shared: i32,
        #[graphql(directives = pair::<i32, bool>(), name = "twoTypes")]
        two_types: i32,
        #[graphql(name = "less", directives = if 1 < 2 { [tag("less")] } else { [tag("more")] })]
        condition: i32,
        #[graphql(directives = { let name = "block".to_uppercase(); [tag(&name)] })]
        block: i32,
    }

    #[resolvers]
    impl Lists {
        #[graphql(directives = vec![tag("b"), tag("a"), tag("b")])]
        fn vec(&self, #[graphql(directives = [tag("b"), tag("a")], default = 1)] by: i32) -> i32 {
            by
        }

        #[graphql(directives = [])]
        fn nothing(&self, #[graphql(directives = [])] by: i32) -> i32 {
            by
        }

        #[graphql(directives = pair::<i32, bool>(), name = "types")]
        fn types_too(&self, #[graphql(directives = lazily(3), name = "times")] by: i32) -> i32 {
            by
        }
    }

    let schema = schema::<Lists>();
    check_tags(
        &schema,
        &[
            ("Query", "b a c a"),
            ("Query.array", "b a b b"),
            ("Query.commaAtTheEnd", "a"),
            ("Query.some", "some"),
            ("Query.iterator", "3 2 1"),
            ("Query.function", "x y"),
            ("Query.iteratorOfAFunction", "1 2"),
            ("Query.chain", "first y"),
            ("Query.shared", "one two"),
            ("Query.twoTypes", "0 false"),
            ("Query.less", "less"),
            ("Query.block", "BLOCK"),
            ("Query.vec", "b a b"),
            ("Query.vec(by:)", "b a"),
            ("Query.types", "0 false"),
            ("Query.types(times:)", "1 2 3"),
        ],
    );
    assert!(text(&schema).contains("\n  empty: Int!\n  emptyVec: Int!\n  none: Int!\n"));
}

/// One directive alone is a list of one, in every place that takes a list, and by hand.
#[test]
fn one_directive_alone() {
    #[derive(Object)]
    #[graphql(directives = tag("type"))]
    struct Query {
        #[graphql(directives = tag("field"), deprecated = "old")]
        x: i32,
        node: Option<Node>,
        found: Option<Found>,
    }

    #[resolvers]
    impl Query {
        #[graphql(directives = Directive::new("tag").argument("name", "method"))]
        fn y(&self, #[graphql(directives = tag("argument"), default = 1)] by: i32, filter: Option<Filter>, level: Option<Level>) -> i32 {
            by + filter.map_or(0, |filter| filter.least) + level.map_or(0, |level| level as i32)
        }

        fn z(&self, Args(given): Args<Given>) -> i32 {
            given.first
        }
    }

    #[derive(Enum, Clone, Copy)]
    #[graphql(directives = tag("enum"))]
    enum Level {
        #[graphql(directives = tag("value"))]
        Low,
    }

    #[derive(InputObject, Clone)]
    #[graphql(directives = tag("input"))]
    struct Filter {
        #[graphql(directives = tag("input_field"))]
        least: i32,
    }

    #[derive(Arguments)]
    struct Given {
        #[graphql(directives = tag("first"))]
        first: i32,
    }

    #[derive(Interface)]
    #[graphql(directives = tag("interface"), fields = ["id"])]
    enum Node {
        #[allow(dead_code)]
        Post(Arc<Post>),
    }

    #[derive(Union)]
    #[graphql(directives = tag("union"))]
    enum Found {
        #[allow(dead_code)]
        Post(Arc<Post>),
    }

    struct Hand;

    impl Arguments for Hand {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument("b", INT).apply("b", tag("of_list"));
        }

        fn read(_: &ArgumentSet) -> Result<Hand, String> {
            Ok(Hand)
        }
    }

    let mut b = Schema::builder();
    let query = b.register::<Query>();
    b.apply(query, tag("more")).apply(query, tag("most"));
    b.field(query, "hand", INT, |_: &Query, _: Args<Hand>| 1).apply(tag("by_hand")).args::<Hand>().argument("a", INT).apply_to_argument("a", tag("of_field"));
    define_tag(&mut b);
    let schema = built(b);
    let found = applied(schema.definition());
    let (x, rest) = (r#"@tag(name: "field") @deprecated(reason: "old")"#, |name: &str| format!("@tag(name: {name:?})"));
    let expected = [
        ("Query", [rest("type"), rest("more"), rest("most")].join(" ")),
        ("Query.x", x.to_owned()),
        ("Query.y", rest("method")),
        ("Query.y(by:)", rest("argument")),
        ("Query.z(first:)", rest("first")),
        ("Query.hand", rest("by_hand")),
        ("Query.hand(b:)", rest("of_list")),
        ("Query.hand(a:)", rest("of_field")),
        ("Node", rest("interface")),
        ("Found", rest("union")),
        ("Filter", rest("input")),
        ("Filter.least", rest("input_field")),
        ("Level", rest("enum")),
        ("Level.LOW", rest("value")),
    ];
    assert_eq!(found, expected.map(|(at, directives)| (at.to_owned(), directives)));
}

/// The same lists on what is added to a schema as data: the values of an enum and the fields of
/// an input object, and the arguments of a struct.
#[test]
fn what_is_a_list_of_a_value_and_of_an_input() {
    #[derive(Enum, Clone, Copy)]
    #[graphql(directives = lazily(2))]
    enum Color {
        #[graphql(directives = vec![tag("b"), tag("a"), tag("b")])]
        Red,
        #[graphql(directives = [])]
        Green,
        #[graphql(directives = SHARED.iter().cloned(), name = "AZURE")]
        Blue,
    }

    #[derive(InputObject, Clone)]
    #[graphql(directives = owners(&["x", "y"]))]
    struct Wanted {
        #[graphql(directives = pair::<i32, bool>(), default = Color::Red)]
        color: Color,
        #[graphql(default = 1 << 2, directives = None)]
        size: i32,
    }

    #[derive(Arguments)]
    struct Given {
        #[graphql(directives = [tag("b"), tag("a")])]
        wanted: Wanted,
        #[graphql(directives = lazily(2), default = Color::Blue)]
        color: Color,
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root;

    #[resolvers]
    impl Root {
        fn color(&self, Args(given): Args<Given>) -> Color {
            if given.wanted.size == 4 { given.wanted.color } else { [given.color, Color::Green][0] }
        }
    }

    let schema = schema::<Root>();
    check_tags(
        &schema,
        &[
            ("Query.color(wanted:)", "b a"),
            ("Query.color(color:)", "1 2"),
            ("Color", "1 2"),
            ("Color.RED", "b a b"),
            ("Color.AZURE", "one two"),
            ("Wanted", "x y"),
            ("Wanted.color", "0 false"),
        ],
    );
    assert!(text(&schema).contains("  color(wanted: Wanted! @tag(name: \"b\") @tag(name: \"a\"), color: Color! = AZURE @tag(name: \"1\") @tag(name: \"2\")): Color!"));
}

// ---- What an expression names ------------------------------------------------------------

/// An expression names what stands around its item: a constant, a function, a module. None of
/// that has to be `pub`.
mod around {
    use super::{Directive, tag};
    use manifold::{Object, resolvers};

    const TEAM: &str = "inner";

    fn local(name: &str) -> [Directive; 1] {
        [tag(&format!("local {name}"))]
    }

    #[derive(Object)]
    #[graphql(name = "Query", directives = [tag(TEAM), tag(super::TEAM), tag(self::TEAM), tag(crate::TEAM)])]
    pub struct Inner {
        #[graphql(directives = local("field"))]
        pub id: i32,
    }

    #[resolvers]
    impl Inner {
        #[graphql(directives = local("method"))]
        fn times(&self, #[graphql(directives = local(TEAM))] by: i32) -> i32 {
            self.id * by
        }
    }
}

#[test]
fn names_of_the_surrounding_module() {
    check(
        &schema::<around::Inner>(),
        &[
            ("Query", r#"@tag(name: "inner") @tag(name: "readers") @tag(name: "inner") @tag(name: "readers")"#),
            ("Query.id", r#"@tag(name: "local field")"#),
            ("Query.times", r#"@tag(name: "local method")"#),
            ("Query.times(by:)", r#"@tag(name: "local inner")"#),
        ],
    );
}

/// `Self` is the type that the item is of, for a type of every kind: what it has as constants
/// and as functions, at any depth of the list.
#[test]
fn self_in_a_list() {
    #[derive(Object)]
    #[graphql(directives = [tag(Self::OWN), Self::made(1)])]
    struct Query {
        #[graphql(directives = Self::list(2))]
        x: i32,
        found: Option<Found<'static>>,
        node: Option<Item>,
    }

    impl Query {
        const OWN: &str = "own";

        fn made(number: i32) -> Directive {
            tag(&format!("made{number}"))
        }

        fn list(number: i32) -> Vec<Directive> {
            vec![Self::made(number); 2]
        }
    }

    #[resolvers]
    impl Query {
        #[graphql(directives = [Self::made(3), tag(<Self>::OWN), tag(<Self as ObjectType>::NAME)])]
        fn y(&self, #[graphql(directives = Self::list(4))] by: i32, #[graphql(default = Self::FIRST)] color: Color) -> i32 {
            by + color as i32
        }

        const FIRST: Color = Color::Red;

        fn z(&self, Args(given): Args<Given>) -> i32 {
            given.by + given.wanted.as_ref().map_or(0, |wanted| wanted.size)
        }
    }

    #[derive(Enum, Clone, Copy)]
    #[graphql(directives = [tag(Self::OWN)])]
    enum Color {
        #[graphql(directives = [tag(Self::OWN), tag(Self::Red.name())])]
        Red,
    }

    impl Color {
        const OWN: &str = "color";
    }

    #[derive(InputObject, Clone)]
    #[graphql(directives = [tag(Self::OWN)])]
    struct Wanted {
        #[graphql(directives = [tag(&Self { size: 5 }.size.to_string())])]
        size: i32,
    }

    impl Wanted {
        const OWN: &str = "wanted";
    }

    #[derive(Arguments)]
    struct Given {
        #[graphql(directives = [tag(Self::OWN)])]
        by: i32,
        wanted: Option<Wanted>,
    }

    impl Given {
        const OWN: &str = "given";
    }

    #[derive(Union)]
    #[graphql(directives = [tag(Self::OWN)])]
    enum Found<'a> {
        #[allow(dead_code)]
        Post(&'a Post),
    }

    impl Found<'_> {
        const OWN: &str = "union";
    }

    #[derive(Interface)]
    #[graphql(directives = [tag(Self::OWN), tag(Self::NAME)], fields = ["id"])]
    enum Item {
        #[allow(dead_code)]
        Post(Arc<Post>),
    }

    impl Item {
        const OWN: &str = "interface";
    }

    check_tags(
        &schema::<Query>(),
        &[
            ("Query", "own made1"),
            ("Query.x", "made2 made2"),
            ("Query.y", "made3 own Query"),
            ("Query.y(by:)", "made4 made4"),
            ("Query.z(by:)", "given"),
            ("Found", "union"),
            ("Item", "interface Item"),
            ("Color", "color"),
            ("Color.RED", "color RED"),
            ("Wanted", "wanted"),
            ("Wanted.size", "5"),
        ],
    );
}

/// A struct with parameters is a type for each type that it is used with, and each has what the
/// list is for it: the parameters can be named in it, and `Self` is the type with them.
#[test]
fn a_type_with_parameters() {
    #[derive(Object)]
    #[graphql(directives = [tag(T::NAME), tag(Self::NAME), tag(Self::OWN)])]
    struct Page<T: ObjectType, const N: usize = 2> {
        #[graphql(directives = (0..N).map(|at| tag(&format!("{}{at}", T::NAME))))]
        items: Vec<T>,
    }

    impl<T: ObjectType, const N: usize> Page<T, N> {
        const OWN: &str = if N == 2 { "two" } else { "other" };
    }

    #[resolvers]
    impl<T: ObjectType, const N: usize> Page<T, N> {
        #[graphql(directives = [tag(Self::NAME), tag(T::NAME)])]
        fn item(&self, #[graphql(directives = vec![tag(Self::OWN); N], default = N as i32)] at: i32) -> Option<&T> {
            self.items.get(at as usize)
        }

        #[graphql(directives = [tag(Page::<T, N>::OWN)])]
        async fn count(pages: Vec<&Self>) -> Vec<i32> {
            pages.iter().map(|page| page.items.len() as i32).collect()
        }
    }

    #[derive(Object)]
    #[graphql(directives = [tag("user")])]
    struct User {
        #[graphql(directives = [tag("name")])]
        name: String,
    }

    #[derive(Object)]
    struct Query {
        posts: Page<Post>,
        users: Page<User, 1>,
        pages: Option<Page<Page<Post>>>,
    }

    check_tags(
        &schema::<Query>(),
        &[
            ("PostPage", "Post PostPage two"),
            ("PostPage.items", "Post0 Post1"),
            ("PostPage.item", "PostPage Post"),
            ("PostPage.item(at:)", "two two"),
            ("PostPage.count", "two"),
            ("UserPage", "User UserPage other"),
            ("UserPage.items", "User0"),
            ("UserPage.item", "UserPage User"),
            ("UserPage.item(at:)", "other"),
            ("UserPage.count", "other"),
            ("User", "user"),
            ("User.name", "name"),
            ("PostPagePage", "PostPage PostPagePage two"),
            ("PostPagePage.items", "PostPage0 PostPage1"),
            ("PostPagePage.item", "PostPagePage PostPage"),
            ("PostPagePage.item(at:)", "two two"),
            ("PostPagePage.count", "two"),
        ],
    );
}

// ---- Arguments ---------------------------------------------------------------------------

/// What a directive is given is a value of any kind, in the order that it is given in. What it
/// leaves out is not written, a default or not.
#[test]
fn arguments_of_every_kind() {
    #[derive(Enum, Clone, Copy)]
    enum Team {
        #[allow(dead_code)]
        Books,
        HttpApi,
    }

    fn with(name: &str, value: impl Into<Value>) -> Directive {
        Directive::new("with").argument(name, value)
    }

    #[derive(Object)]
    struct Query {
        #[graphql(directives = [with("int", -3), with("int", 7_u32), with("id", 5_i64), with("any", u64::MAX)])]
        integers: i32,
        #[graphql(directives = [with("float", 0.1_f32), with("float", 1e300), with("float", 2), with("id", "a"), with("id", Id::from("b"))])]
        numbers: i32,
        #[graphql(directives = [with("text", "say \"hi\"\n"), with("text", String::from("é")), with("text", "")])]
        texts: i32,
        #[graphql(directives = [with("yes", true), with("yes", false)])]
        booleans: i32,
        #[graphql(directives = [with("text", Value::Null), with("int", None::<i32>), with("int", Some(1))])]
        nulls: i32,
        #[graphql(directives = [with("team", Team::HttpApi), with("team", Value::enumeration("BOOKS"))])]
        enums: i32,
        #[graphql(directives = [with("list", vec![1, 2]), with("list", Vec::<i32>::new()), with("list", 3), with("lists", vec![vec![Some(1), None], vec![]])])]
        lists: i32,
        #[graphql(directives = [with("filter", [("least", Value::from(1)), ("teams", vec![Team::Books, Team::HttpApi].into())]), with("any", [("a", vec![[("b", 1.5)]])])])]
        objects: i32,
        #[graphql(directives = [Directive::new("with"), with("int", 1).argument("id", "x").argument("any", Value::Null).argument("default", 2)])]
        several: i32,
    }

    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        least: i32,
        teams: Vec<Team>,
        #[graphql(default = 3)]
        most: i32,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let (team, filter, any) = (b.register_enum::<Team>(), b.register_input_object::<Filter>(), b.scalar("Any"));
    let mut with = b.data().directive("with").repeatable().location(Place::FieldDefinition);
    let lists = INT.list().non_null().list();
    for (name, ty) in [("int", INT), ("id", ID), ("float", FLOAT), ("text", STRING), ("yes", BOOLEAN), ("team", team), ("list", INT.list()), ("lists", lists), ("any", any)] {
        with.argument(name, ty.written());
    }
    with.argument("filter", filter.written());
    let _ = with.argument("default", INT.non_null().written()).default_value(9);

    let schema = built(b);
    check(
        &schema,
        &[
            ("Query.integers", "@with(int: -3) @with(int: 7) @with(id: 5) @with(any: 18446744073709551615)"),
            ("Query.numbers", "@with(float: 0.1) @with(float: 1e300) @with(float: 2) @with(id: \"a\") @with(id: \"b\")"),
            ("Query.texts", "@with(text: \"say \\\"hi\\\"\\n\") @with(text: \"é\") @with(text: \"\")"),
            ("Query.booleans", "@with(yes: true) @with(yes: false)"),
            ("Query.nulls", "@with(text: null) @with(int: null) @with(int: 1)"),
            ("Query.enums", "@with(team: HTTP_API) @with(team: BOOKS)"),
            ("Query.lists", "@with(list: [1, 2]) @with(list: []) @with(list: 3) @with(lists: [[1, null], []])"),
            ("Query.objects", "@with(filter: {least: 1, teams: [BOOKS, HTTP_API]}) @with(any: {a: [{b: 1.5}]})"),
            ("Query.several", "@with @with(int: 1, id: \"x\", any: null, default: 2)"),
        ],
    );
    // The values are values, and not their text.
    let field = schema.definition().query_type().field("enums").unwrap();
    let team = |at: usize| field.directives().get(at).unwrap().argument("team").unwrap().as_enum();
    assert_eq!((team(0), team(1)), (Some("HTTP_API"), Some("BOOKS")));
    let several = schema.definition().query_type().field("several").unwrap().directives();
    assert_eq!(several.get(0).unwrap().argument("default"), None);
    text(&schema);
}

/// A directive is a value: it is the same as one that is made the same way, and adding an
/// argument to a copy does not change what was copied.
#[test]
fn a_directive_is_a_value() {
    let key = Directive::new("key").argument("fields", "id");
    assert_eq!(key, Directive::new("key").argument("fields", String::from("id")));
    assert_ne!(key, Directive::new("key").argument("fields", "name"));
    assert_ne!(key, Directive::new("Key").argument("fields", "id"));
    assert_ne!(key, key.clone().argument("more", 1));
    assert_eq!(key, key.clone());
    assert!(format!("{key:?}").contains("key"));
    assert_eq!(key.clone().into_iter().collect::<Vec<_>>(), [key]);
}

// ---- Beside what else is said ------------------------------------------------------------

/// The built-in directives that an option or a method applies, and those that a list does, are
/// what they are however they are applied.
#[test]
fn directives_that_are_built_in() {
    #[derive(Object)]
    struct Query {
        #[graphql(directives = [Directive::new("deprecated").argument("reason", "old"), tag("a")])]
        x: i32,
        #[graphql(directives = [Directive::new("deprecated")])]
        y: i32,
    }

    #[resolvers]
    impl Query {
        fn z(&self, by: By, cents: Option<Cents>) -> i32 {
            by.id.or(by.index).unwrap_or_default() + cents.map_or(0, |cents| cents.0)
        }
    }

    #[derive(InputObject, Clone)]
    #[graphql(directives = [Directive::new("oneOf")])]
    struct By {
        id: Option<i32>,
        index: Option<i32>,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let cents = b.register_scalar::<Cents>();
    b.apply(cents, [Directive::new("specifiedBy").argument("url", "https://example.com/cents")]);
    define_tag(&mut b);
    let schema = built(b);
    let (query, by, cents) = (schema.definition().query_type(), schema.definition().type_named("By").unwrap(), schema.definition().type_named("Cents").unwrap());
    assert_eq!(query.field("x").unwrap().deprecation(), Some("old"));
    assert!(query.field("y").unwrap().is_deprecated());
    assert!(by.is_one_of());
    assert_eq!(cents.specified_by_url(), Some("https://example.com/cents"));
    assert_eq!(
        applied(schema.definition())[..2],
        [("Query.x", r#"@deprecated(reason: "old") @tag(name: "a")"#), ("Query.y", "@deprecated")].map(|(at, text)| (at.to_owned(), text.to_owned()))
    );

    // A request is held to it: both fields of an input object of which one is to be given.
    let service = serve(schema.serve().query(Query { x: 1, y: 2 }));
    data(&service, "{ z(by: { index: 4 }, cents: 1) }", r#"{"z":5}"#);
    assert!(ask(&service, "{ z(by: { index: 4, id: 1 }) }").contains("errors"));
}

/// The place of `@deprecated`, which an option applies, among the directives of a list: after
/// them on a field, in whatever order the options are written.
#[test]
fn a_field_that_is_deprecated_too() {
    #[derive(Object)]
    struct Query {
        #[graphql(directives = [tag("a"), tag("b")], deprecated = "old")]
        x: i32,
        #[graphql(deprecated = "old", directives = [tag("a"), tag("b")])]
        y: i32,
    }

    #[resolvers]
    impl Query {
        #[graphql(deprecated = "old")]
        #[graphql(directives = [tag("a")])]
        fn z(&self) -> i32 {
            1
        }
    }

    let mut b = Schema::builder();
    let query = b.register::<Query>();
    b.field(query, "hand", INT, |_: &Query| 1).deprecated("old").apply([tag("a")]);
    define_tag(&mut b);
    let (one, two) = (r#"@tag(name: "a") @deprecated(reason: "old")"#, r#"@tag(name: "a") @tag(name: "b") @deprecated(reason: "old")"#);
    check(&built(b), &[("Query.x", two), ("Query.y", two), ("Query.z", one), ("Query.hand", one)]);
}

/// The same place for what else can be deprecated: a value of an enum and a field of an input
/// object.
#[test]
#[ignore = "on a value of an enum and on a field of an input object, `@deprecated` comes before the directives"]
fn what_else_is_deprecated_too() {
    check(&deprecated_members(), &[("Color.RED", r#"@tag(name: "a") @deprecated(reason: "old")"#), ("Wanted.size", r#"@tag(name: "a") @deprecated(reason: "old")"#)]);
}

/// A value of an enum and a field of an input object with both, wherever `@deprecated` is.
#[test]
fn a_value_and_an_input_that_are_deprecated_too() {
    let schema = deprecated_members();
    let (color, wanted) = (schema.definition().type_named("Color").unwrap(), schema.definition().type_named("Wanted").unwrap());
    let (red, size) = (color.value("RED").unwrap(), wanted.input_field("size").unwrap());
    assert_eq!((red.deprecation(), size.deprecation()), (Some("old"), Some("old")));
    assert_eq!((red.description(), size.description()), (Some("Like a rose."), Some("In pages.")));
    assert_eq!(size.default_value(), Some(&Value::from(1)));
    for directives in [red.directives(), size.directives()] {
        let mut names: Vec<_> = directives.iter().map(|directive| directive.name()).collect();
        names.sort();
        assert_eq!(names, ["deprecated", "tag"]);
    }
}

fn deprecated_members() -> Schema {
    #[derive(Enum, Clone, Copy)]
    enum Color {
        /// Like a rose.
        #[graphql(directives = [tag("a")], deprecated = "old")]
        Red,
    }

    #[derive(InputObject, Clone)]
    struct Wanted {
        /// In pages.
        #[graphql(directives = [tag("a")], deprecated = "old", default = 1)]
        size: i32,
    }

    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        fn x(&self, color: Color, wanted: Wanted) -> i32 {
            color as i32 + wanted.size
        }
    }

    schema::<Query>()
}

/// An interface has a field as an object type has it, and not its directives or those of its
/// arguments: what one means is known where it is applied. Nor does it give its own to the
/// object types.
#[test]
fn a_field_of_an_interface_has_no_directives_of_an_object() {
    #[derive(Object)]
    struct Book {
        /// The number.
        #[graphql(directives = [tag("field")], deprecated = "old")]
        id: i32,
    }

    #[resolvers]
    impl Book {
        /// Some pages.
        #[graphql(directives = [tag("method")])]
        fn pages(
            &self,
            /// How many.
            #[graphql(directives = [tag("argument")], default = 2)]
            first: i32,
        ) -> i32 {
            first
        }
    }

    #[derive(Interface)]
    #[graphql(fields = ["id", "pages"], directives = [tag("interface")])]
    enum Node<'a> {
        Book(&'a Book),
    }

    #[derive(Object)]
    struct Query {
        book: Book,
    }

    #[resolvers]
    impl Query {
        fn node(&self) -> Node<'_> {
            Node::Book(&self.book)
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    // By hand it is the same, for an interface that has the field before the type does.
    let (book, other) = (b.register::<Book>(), b.interface("Other"));
    b.declare_like(other, "pages", book).implement(book, other);
    define_tag(&mut b);
    let schema = built(b);
    check(
        &schema,
        &[
            ("Book.id", r#"@tag(name: "field") @deprecated(reason: "old")"#),
            ("Book.pages", r#"@tag(name: "method")"#),
            ("Book.pages(first:)", r#"@tag(name: "argument")"#),
            ("Node", r#"@tag(name: "interface")"#),
            ("Node.id", r#"@deprecated(reason: "old")"#),
        ],
    );
    let node = schema.definition().type_named("Node").unwrap().field("pages").unwrap();
    assert_eq!((node.description(), node.argument("first").unwrap().description()), (Some("Some pages."), Some("How many.")));
    assert_eq!(node.argument("first").unwrap().default_value(), Some(&Value::from(2)));
}

/// An item that is not there has no directives, and what its list names need not be there
/// either. An option under a condition is read where the compiler reads it before the macro.
#[test]
fn what_is_there_under_a_condition() {
    #[derive(Object)]
    struct Query {
        #[cfg(any())]
        #[graphql(directives = [no_such_function()])]
        gone: NoSuchType,
        #[cfg(test)]
        #[graphql(directives = [tag("there")])]
        there: i32,
        #[cfg_attr(all(), graphql(directives = [tag("said")]))]
        said: i32,
        #[cfg_attr(any(), graphql(directives = [no_such_function()]))]
        not_said: i32,
        color: Color,
    }

    #[resolvers]
    impl Query {
        #[cfg(any())]
        #[graphql(directives = [no_such_function()])]
        fn gone_too(&self, #[graphql(directives = [no_such_function()])] by: i32) -> NoSuchType {
            by
        }

        #[graphql(directives = [tag("method")])]
        #[cfg(test)]
        fn there_too(&self, #[graphql(directives = [tag("by")])] by: i32) -> i32 {
            by
        }

        // Each is a field where its condition holds, with its own.
        #[cfg(test)]
        #[graphql(directives = [tag("one")])]
        fn either(&self) -> i32 {
            1
        }

        #[cfg(not(test))]
        #[graphql(directives = [tag("other")])]
        fn either(&self) -> i32 {
            2
        }
    }

    #[derive(Enum, Clone, Copy)]
    #[cfg_attr(all(), graphql(directives = [tag("enum")]))]
    enum Color {
        Red,
        #[cfg(any())]
        #[graphql(directives = [no_such_function()])]
        Blue,
    }

    let schema = schema::<Query>();
    check_tags(&schema, &[("Query.there", "there"), ("Query.said", "said"), ("Query.thereToo", "method"), ("Query.thereToo(by:)", "by"), ("Query.either", "one"), ("Color", "enum")]);
    data(&serve(schema.serve().query(Query { there: 1, said: 2, not_said: 3, color: Color::Red })), "{ there either color }", r#"{"there":1,"either":1,"color":"RED"}"#);
}

// ---- From a `macro_rules!` ---------------------------------------------------------------

/// What a `macro_rules!` is given comes to the macros in groups that are not to be seen: a
/// name, a list, a part of an expression, the attribute itself.
#[test]
fn from_a_macro() {
    macro_rules! types {
        ($(#[$meta:meta])* $name:ident, $list:expr, $range:expr, $number:expr, $word:literal, $own:ident, $ty:ty, [$($each:expr),*]) => {
            #[derive(Object)]
            $(#[$meta])*
            struct $name {
                #[graphql(directives = $list)]
                list: i32,
                // What is called on an expression is called on all of it, and a product is of
                // all of it.
                #[graphql(directives = $range.map(numbered))]
                range: i32,
                #[graphql(directives = [numbered(2 * $number), tag($word)])]
                number: i32,
                #[graphql(directives = [$($each),*])]
                each: i32,
                #[graphql(directives = [tag(Self::$own), tag(<$ty>::$own), tag(<$ty as ObjectType>::NAME)])]
                own: i32,
            }

            #[resolvers]
            impl $name {
                const $own: &str = $word;

                #[graphql(directives = $list)]
                fn method(
                    &self,
                    #[graphql(directives = $range.map(numbered))] by: i32,
                    #[graphql(directives = [numbered(2 * $number), $($each),*])] color: Option<Color>,
                    #[graphql(directives = [tag(Self::$own), tag(<$ty>::$own)])] wanted: Option<Wanted>,
                ) -> i32 {
                    by + color.map_or(0, |color| color as i32) + wanted.map_or(0, |wanted| wanted.size)
                }
            }

            #[derive(Enum, Clone, Copy)]
            #[graphql(directives = $list)]
            enum Color {
                #[graphql(directives = $range.map(numbered))]
                Red,
            }

            #[derive(InputObject, Clone)]
            #[graphql(directives = [$($each),*])]
            struct Wanted {
                #[graphql(directives = [numbered(2 * $number), tag($word)])]
                size: i32,
            }
        };
    }
    fn numbered(number: i32) -> Directive {
        tag(&number.to_string())
    }
    types! {
        #[graphql(name = "Query", directives = [tag("type")])]
        Root, [tag("a"), tag("b")], 1..3, 1 + 2, "word", OWN, Root, [tag("x"), numbered(3 - 1)]
    }
    check_tags(
        &schema::<Root>(),
        &[
            ("Query", "type"),
            ("Query.list", "a b"),
            ("Query.range", "1 2"),
            ("Query.number", "6 word"),
            ("Query.each", "x 2"),
            ("Query.own", "word word Query"),
            ("Query.method", "a b"),
            ("Query.method(by:)", "1 2"),
            ("Query.method(color:)", "6 x 2"),
            ("Query.method(wanted:)", "word word"),
            ("Color", "a b"),
            ("Color.RED", "1 2"),
            ("Wanted", "x 2"),
            ("Wanted.size", "6 word"),
        ],
    );
}

// ---- Methods of every form ---------------------------------------------------------------

/// A method has its directives in whatever form it resolves its field, and its arguments have
/// theirs: a batch, a load, one that is `async`, one that opens a subscription.
#[test]
fn methods_of_every_form() {
    struct PostById;

    impl Loader for PostById {
        type Key = i32;
        type Value = Post;

        async fn load(&self, ids: &[i32]) -> Vec<Loaded<Post>> {
            ids.iter().map(|id| Loaded::Found(Post { id: *id })).collect()
        }
    }

    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        #[graphql(directives = [tag("async")], cost = 2)]
        async fn later(&self, #[graphql(directives = [tag("of_async")])] by: i32) -> i32 {
            by
        }

        #[graphql(directives = [tag("batch")], cost = 2)]
        async fn batch(all: Vec<&Self>, #[graphql(directives = [tag("of_batch")])] by: i32) -> Vec<i32> {
            vec![by; all.len()]
        }

        #[graphql(directives = [tag("batch_whole")])]
        async fn batch_whole(all: Vec<&Self>, args: Args<'_, Window>) -> Result<Vec<i32>, String> {
            Ok(vec![args.0.first; all.len()])
        }

        #[graphql(directives = [tag("load")])]
        fn load(&self, posts: Lookup<PostById>, #[graphql(directives = [tag("of_load")])] id: i32) -> Load<PostById> {
            posts.load(id)
        }

        #[graphql(directives = [tag("lifetime")])]
        fn lifetime<'a>(&'a self, #[graphql(directives = [tag("of_lifetime")])] word: &'a str) -> &'a str {
            word
        }
    }

    #[derive(Object)]
    struct Subscription;

    #[resolvers]
    impl Subscription {
        #[graphql(directives = [tag("events")], deprecated = "old")]
        fn events(&self, #[graphql(directives = [tag("of_events")], default = 1)] from: i32) -> EventStream<i32> {
            EventStream::of([from, from + 1])
        }

        #[graphql(directives = [tag("later")])]
        async fn events_later(&self, Args(window): Args<'_, Window>) -> Result<EventStream<Post>, String> {
            Ok(EventStream::of([Post { id: window.first }]))
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Subscription>();
    define_tag(&mut b);
    let schema = built(b);
    check(
        &schema,
        &[
            ("Query.later", r#"@tag(name: "async")"#),
            ("Query.later(by:)", r#"@tag(name: "of_async")"#),
            ("Query.batch", r#"@tag(name: "batch")"#),
            ("Query.batch(by:)", r#"@tag(name: "of_batch")"#),
            ("Query.batchWhole", r#"@tag(name: "batch_whole")"#),
            ("Query.batchWhole(first:)", r#"@tag(name: "argument")"#),
            ("Query.load", r#"@tag(name: "load")"#),
            ("Query.load(id:)", r#"@tag(name: "of_load")"#),
            ("Query.lifetime", r#"@tag(name: "lifetime")"#),
            ("Query.lifetime(word:)", r#"@tag(name: "of_lifetime")"#),
            ("Subscription.events", r#"@tag(name: "events") @deprecated(reason: "old")"#),
            ("Subscription.events(from:)", r#"@tag(name: "of_events")"#),
            ("Subscription.eventsLater", r#"@tag(name: "later")"#),
            ("Subscription.eventsLater(first:)", r#"@tag(name: "argument")"#),
        ],
    );
    let service = serve(schema.serve().query(Query).subscription(Subscription));
    let context = Context::new().with(PostById);
    let document = r#"{ later(by: 1) batch(by: 2) batchWhole load(id: 3) { id } lifetime(word: "w") }"#;
    assert_eq!(ask_with(&service, document, None, Request::new(&context)), r#"{"data":{"later":1,"batch":2,"batchWhole":1,"load":{"id":3},"lifetime":"w"}}"#);
}

// ---- What is wrong -----------------------------------------------------------------------

/// Everything that [`Query`] has a directive at: what a message calls it, and the place that it
/// is in the language.
const PLACES: [(&str, &str); 17] = [
    ("argument `Query.all(called:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.all(filter:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.all(number:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.all(numbers:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.all(otherWord:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.whole(first:)`", "ARGUMENT_DEFINITION"),
    ("argument `Query.wholeToo(first:)`", "ARGUMENT_DEFINITION"),
    ("enum value `Level.VERY_HIGH`", "ENUM_VALUE"),
    ("field `Query.all`", "FIELD_DEFINITION"),
    ("field `Query.id`", "FIELD_DEFINITION"),
    ("field `Query.wholeToo`", "FIELD_DEFINITION"),
    ("input field `Filter.least`", "INPUT_FIELD_DEFINITION"),
    ("type `Filter`", "INPUT_OBJECT"),
    ("type `Found`", "UNION"),
    ("type `Level`", "ENUM"),
    ("type `Node`", "INTERFACE"),
    ("type `Query`", "OBJECT"),
];

/// A directive that the schema does not define is an error of each thing that it is applied to,
/// wherever that is, and is said of each once.
#[test]
fn one_that_is_not_defined() {
    let mut b = Schema::builder();
    b.register::<Query>();
    assert_eq!(schema_errors(b), PLACES.map(|(at, _)| format!("directive `@tag` is applied to {at}, and is not defined")));
}

/// One that is defined, and may not stand there: every place is said too.
#[test]
fn one_that_may_not_stand_there() {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.data().directive("tag").location(Place::Schema).argument("name", STRING.written());
    assert_eq!(schema_errors(b), PLACES.map(|(at, place)| format!("directive `@tag` is applied to {at}, and is not for {place}")));
}

/// One that is applied to one thing twice, and is not defined, is said of that thing once.
#[test]
#[ignore = "a directive that is not defined is said as often as it is applied to a thing"]
fn one_that_is_not_defined_and_is_there_twice() {
    #[derive(Object)]
    struct Query {
        #[graphql(directives = [tag("a"), tag("b")])]
        x: i32,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    assert_eq!(schema_errors(b), ["directive `@tag` is applied to field `Query.x`, and is not defined"]);
}

/// Arguments that the directive does not take as they are given.
#[test]
fn one_with_a_wrong_argument() {
    #[derive(Object)]
    struct Query {
        #[graphql(directives = [Directive::new("key")])]
        lacking: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", 1)])]
        of_another_type: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", Value::Null)])]
        null: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", "id").argument("field", "id")])]
        unknown: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", "id").argument("fields", "name")])]
        twice: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", "id"), Directive::new("key").argument("fields", "name")])]
        not_repeatable: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", "id").argument("number", f64::NAN)])]
        no_number: i32,
        #[graphql(directives = [Directive::new("key").argument("fields", "id").argument("level", Value::enumeration("MIDDLE"))])]
        no_value: i32,
        #[graphql(directives = [Directive::new("@key").argument("fields", "id"), Directive::new("")])]
        no_name: i32,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let level = b.enumeration("Level", ["LOW"]);
    let mut key = b.data().directive("key").location(Place::FieldDefinition);
    key.argument("fields", STRING.non_null().written());
    key.argument("number", FLOAT.written());
    key.argument("level", level.written());
    assert_eq!(
        schema_errors(b),
        [
            "argument `fields` of `@key` on field `Query.null` is `null`, which is not a value of `String!`: `String!` cannot be null",
            "argument `fields` of `@key` on field `Query.ofAnotherType` is `1`, which is not a value of `String!`: an integer is not a value of `String`",
            "argument `level` of `@key` on field `Query.noValue` is `MIDDLE`, which is not a value of `Level`: `Level` has no value `MIDDLE`",
            "argument `number` of `@key` on field `Query.noNumber` cannot be written in the language: `NaN` is not a number of the language",
            "directive `@@key` is applied to field `Query.noName`, and is not defined",
            "directive `@` is applied to field `Query.noName`, and is not defined",
            "directive `@key` is applied to field `Query.notRepeatable` twice, and is not repeatable",
            "directive `@key` on field `Query.lacking` lacks its argument `fields`, which is required",
            "directive `@key` on field `Query.twice` is given its argument `fields` twice",
            "directive `@key` on field `Query.unknown` is given `field`, and has no such argument",
        ]
    );
}

/// A type of another builder is refused where the directives are applied to it, and an argument
/// that was not added has none.
#[test]
fn what_directives_cannot_be_applied_to() {
    let (mut b, mut other) = (Schema::builder(), Schema::builder());
    let (query, hers) = (b.register::<Query>(), other.register::<Query>());
    let another = Some("this type belongs to another builder".to_owned());
    assert_eq!(panic_of(|| _ = b.apply(hers, [tag("a")])), another);
    assert_eq!(panic_of(|| _ = b.apply(hers.non_null().list(), [])), another);
    assert_eq!(panic_of(|| _ = b.apply(query, [tag("a")])), None);

    let missing = Some("no argument named `b` was added before something is said of it".to_owned());
    assert_eq!(panic_of(|| _ = b.field(query, "x", INT, |_: &Query| 1).argument("a", INT).apply_to_argument("b", [tag("a")]).argument("b", INT)), missing);
    assert_eq!(panic_of(|| _ = b.field(query, "x", INT, |_: &Query| 1).apply_to_argument("b", [])), missing);
    let mut list = ArgumentList::default();
    list.argument("a", INT).apply("a", [tag("a")]);
    assert_eq!(panic_of(|| _ = list.apply("b", [tag("a")])), missing);
}
