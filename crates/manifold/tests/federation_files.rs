//! A subgraph that is files: they are the text that a graph is composed from, as they are; what they
//! need not say; and how their keys and the entities of the code are held to each other.

#![cfg(feature = "federation")]

mod federation_kit;
mod files_kit;

use std::sync::Arc;

use federation_kit::*;
use files_kit::{SHOP, from};
use manifold::federation::*;
use manifold::*;

// ---- The shop -----------------------------------------------------------------------------

#[derive(Object)]
struct Query;

#[derive(Object, Clone)]
struct Order {
    total: i32,
    number: i32,
    id: Id,
    #[graphql(skip)]
    by: Id,
}

#[derive(Object)]
struct User {
    name: Option<String>,
    id: Id,
}

fn order(number: i32, by: &str) -> Order {
    Order { total: number * 100, number, id: format!("o{number}").into(), by: by.into() }
}

#[resolvers]
impl Query {
    fn order(&self, id: Id, orders: Lookup<OrderById>) -> Load<OrderById> {
        orders.load(id)
    }

    fn recent(&self) -> Vec<Order> {
        vec![order(2, "u1"), order(1, "u1")]
    }
}

#[resolvers]
impl Order {
    fn buyer(&self) -> User {
        User { id: self.by.clone(), name: Some("Ada".into()) }
    }
}

#[resolvers]
impl User {
    fn greeting(&self) -> Option<String> {
        self.name.as_ref().map(|name| format!("Dear {name}"))
    }

    fn orders(&self, first: u32) -> Vec<Order> {
        (1..=3).take(first as usize).map(|number| order(number, &self.id.0)).collect()
    }
}

struct OrderById;

impl Loader for OrderById {
    type Key = Id;
    type Value = Order;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Order>> {
        ids.iter().map(|id| id.0.strip_prefix('o').and_then(|number| number.parse().ok()).map_or(Loaded::Missing, |number| Loaded::Found(order(number, "u7")))).collect()
    }
}

struct OrderByNumber;

impl Loader for OrderByNumber {
    type Key = (Id, i32);
    type Value = Order;

    async fn load(&self, keys: &[(Id, i32)]) -> Vec<Loaded<Order>> {
        keys.iter().map(|(by, number)| Loaded::Found(order(*number, &by.0))).collect()
    }
}

/// What a router sends for a user.
fn user(user: Representation<'_>) -> Result<User, Failure> {
    Ok(User { id: user.read("id")?, name: user.read::<Option<_>>("name")?.flatten() })
}

/// The entities of the shop.
fn entities() -> SubgraphBuilder {
    let number = |order: Representation<'_>| Ok((order.within("buyer")?.read("id")?, order.read("number")?));
    Subgraph::builder().entity::<OrderById>("id", |order| order.read("id")).entity::<OrderByNumber>("number buyer { id }", number).extension("id", user)
}

fn shop() -> Subgraph {
    let mut b = Schema::builder();
    b.files(SHOP);
    let query = b.register::<Query>();
    entities().build(b, query).unwrap_or_else(|error| panic!("{error}"))
}

/// The texts of `files`, one after another.
fn joined(files: &[(&str, &str)]) -> String {
    files.iter().map(|(_, text)| *text).collect::<Vec<_>>().join("\n")
}

/// What `_service` answers with is the text of the subgraph.
#[track_caller]
fn check_service(service: &Service, text: &str) {
    let written = text.replace('\\', r"\\").replace('"', r#"\""#).replace('\n', r"\n");
    data(service, "{ _service { sdl } }", &format!(r#"{{"_service":{{"sdl":"{written}"}}}}"#));
}

/// The graph is composed of the files, which say no more than they did: no link, no definitions, and
/// nothing of the two fields that a router asks for.
#[test]
fn the_text_is_the_files() {
    let subgraph = shop();
    assert_eq!(subgraph.sdl(), joined(&SHOP));
    check_service(&serve(subgraph.into_schema().serve().query(Query)), &joined(&SHOP));
}

/// The schema that is served has everything: what was extended, as what it is then, the query type
/// of two files, the definitions of the directives, and the two fields.
#[test]
fn the_schema_of_a_subgraph_of_files() {
    assert_eq!(
        shop().schema().definition().to_string(),
        r#"directive @key(fields: federation__FieldSet!, resolvable: Boolean = true) repeatable on OBJECT | INTERFACE

directive @provides(fields: federation__FieldSet!) on FIELD_DEFINITION

directive @external on OBJECT | FIELD_DEFINITION

directive @requires(fields: federation__FieldSet!) on FIELD_DEFINITION

"""What somebody bought."""
type Order @key(fields: "id") @key(fields: "buyer { id } number") {
  id: ID!
  number: Int!
  buyer: User! @provides(fields: "name")
  total: Int
}

type User @key(fields: "id") {
  id: ID! @external
  name: String @external
  """What they are greeted with."""
  greeting: String @requires(fields: "name")
  orders(first: Int! = 1): [Order!]!
}

type Query {
  order(id: ID!): Order
  recent: [Order!]!
  _service: _Service!
  _entities(representations: [_Any!]!): [_Entity]!
}

type _Service {
  sdl: String!
}

union _Entity = Order | User

scalar _Any

scalar federation__FieldSet"#
    );
}

/// Entities are found by each key of the files, in whatever order the code has the fields of one, and
/// one of another subgraph is made of what is sent.
#[test]
fn entities_of_files() {
    let service = serve(shop().into_schema().serve().query(Query));
    let context = Context::new().with(OrderById).with(OrderByNumber);
    let asks = |document: &str, variables: Option<&str>| ask_with(&service, document, variables, Request::new(&context));
    let representations = r#"{"r":[
        {"__typename":"User","id":"u1","name":"Bob"},
        {"__typename":"Order","id":"o3"},
        {"__typename":"Order","id":"x"},
        {"__typename":"Order","number":5,"buyer":{"id":"u9"}},
        {"__typename":"User","id":"u2"}
    ]}"#;
    assert_eq!(
        asks(&document("__typename ... on User { greeting orders { id } } ... on Order { total buyer { id greeting } }"), Some(representations)),
        answer(
            &[],
            concat!(
                r#"[{"__typename":"User","greeting":"Dear Bob","orders":[{"id":"o1"}]},"#,
                r#"{"__typename":"Order","total":300,"buyer":{"id":"u7","greeting":"Dear Ada"}},null,"#,
                r#"{"__typename":"Order","total":500,"buyer":{"id":"u9","greeting":"Dear Ada"}},"#,
                r#"{"__typename":"User","greeting":null,"orders":[{"id":"o1"}]}]"#
            )
        )
    );
    assert_eq!(asks(r#"{ order(id: "o2") { number } recent { id } }"#, None), r#"{"data":{"order":{"number":2},"recent":[{"id":"o2"},{"id":"o1"}]}}"#);
    let wrong = answer(&[("`Query` is no entity of this subgraph", 0), ("a representation of `User` has the fields of none of its keys: `id`", 1)], "[null,null]");
    assert_eq!(asks(&document("__typename"), Some(r#"{"r":[{"__typename":"Query"},{"__typename":"User","name":"Bob"}]}"#)), wrong);
}

// ---- What files need not say ----------------------------------------------------------------

#[derive(Object)]
#[graphql(name = "Query")]
struct Nothing;

#[derive(Object)]
#[graphql(name = "Query")]
struct Ok {
    ok: bool,
}

/// A subgraph of one file, with the code of `Q` and what `say` adds.
fn subgraph<Q: ObjectType>(text: &str, say: impl FnOnce(&mut SchemaBuilder) -> SubgraphBuilder) -> Result<Subgraph, SchemaError> {
    let mut b = from(text);
    let query = b.register::<Q>();
    say(&mut b).build(b, query)
}

/// One that is right, whose text is the file's.
#[track_caller]
fn right<Q: ObjectType>(text: &str, say: impl FnOnce(&mut SchemaBuilder) -> SubgraphBuilder) -> Subgraph {
    let subgraph = subgraph::<Q>(text, say).unwrap_or_else(|error| panic!("{error}\nin\n{text}"));
    assert_eq!(subgraph.sdl(), text);
    subgraph
}

/// What is wrong with one, in the order it is said.
#[track_caller]
fn wrong<Q: ObjectType>(text: &str, say: impl FnOnce(&mut SchemaBuilder) -> SubgraphBuilder) -> Vec<String> {
    match subgraph::<Q>(text, say) {
        Err(SchemaError::Schema(errors)) => errors.iter().map(|error| error.to_string()).collect(),
        Err(SchemaError::Code(errors)) => panic!("the code is wrong, and not the schema:\n{errors}"),
        Ok(subgraph) => panic!("the schema is built:\n{}", subgraph.schema().definition()),
    }
}

/// A subgraph may have nothing but its entities, and then no file has the query type. The schema has it
/// for what the router asks.
#[test]
fn files_without_a_query_type() {
    let text = r#"extend type User @key(fields: "id") { id: ID! @external name: String @external }"#;
    #[derive(Object)]
    struct User {
        id: Id,
        name: Option<String>,
    }
    let extension = || Subgraph::builder().extension("id", |user| Ok(User { id: user.read("id")?, name: None }));
    let subgraph = right::<Nothing>(text, |_| extension());
    assert_eq!(subgraph.schema().definition().query_type().fields().iter().map(|field| field.name()).collect::<Vec<_>>(), ["_service", "_entities"]);
    let service = serve(subgraph.into_schema().serve().query(Nothing));
    assert_eq!(ask_with(&service, &document("... on User { id }"), Some(&named("User", &["a"])), Request::default()), answer(&[], r#"[{"id":"a"}]"#));
    // A type of the files that comes after it has its number all the same.
    let more = format!("{text} type Kitten {{ ok: Boolean! }} type Mutation {{ kitten: Kitten }}");
    let service = {
        struct Root;
        #[derive(Object)]
        struct Kitten {
            ok: bool,
        }
        let mut b = from(&more);
        let query = b.register::<Nothing>();
        let (mutation, kitten) = (b.object::<Root>("Mutation"), b.register::<Kitten>());
        b.field(mutation, "kitten", kitten, |_: &Root| Some(Kitten { ok: true }));
        serve(extension().build(b, query).unwrap_or_else(|error| panic!("{error}")).into_schema().serve().query(Nothing).mutation(Root))
    };
    data(&service, "mutation { kitten { __typename ok } }", r#"{"kitten":{"__typename":"Kitten","ok":true}}"#);
    check_service(&service, &more);
}

/// Queries may start at a type of another name, if the files say so. A graph gives it its own.
#[test]
fn a_query_type_of_another_name() {
    #[derive(Object)]
    struct Root {
        ok: bool,
    }
    for text in ["schema { query: Root } type Root { ok: Boolean }", "extend type Root { ok: Boolean } schema { query: Root }"] {
        let service = serve(right::<Root>(text, |_| Subgraph::builder()).into_schema().serve().query(Root { ok: true }));
        data(&service, "{ __typename ok }", r#"{"__typename":"Root","ok":true}"#);
        check_service(&service, text);
    }
    assert_eq!(
        wrong::<Ok>("schema { query: Root } type Root { ok: Boolean }", |_| Subgraph::builder()),
        ["queries start at `Root`, which is not in the code, in schema.graphql at line 1, column 29", "field `Query.ok` is in the code, and not in the schema"]
    );
    // The code has both, and answers a router at the one that is not where queries start.
    let both = "schema { query: Root } type Root { ok: Boolean } type Query { ok: Boolean }";
    assert_eq!(
        wrong::<Ok>(both, |b| {
            b.register::<Root>();
            Subgraph::builder()
        }),
        ["queries start at `Root`, and a subgraph answers at `Query`"]
    );
}

/// The older way to say `extend type`, for tools that take no extension of what is not there.
#[test]
fn types_that_are_marked_as_extended() {
    #[derive(Object)]
    struct User {
        id: Id,
    }
    let text = r#"type User @key(fields: "id") @extends { id: ID! @external } interface Node @extends { id: ID! } type Query @extends { ok: Boolean }"#;
    let subgraph = right::<Ok>(text, |_| Subgraph::builder().extension("id", |user| Ok(User { id: user.read("id")? })));
    let definition = subgraph.schema().definition().to_string();
    assert!(definition.contains("directive @extends on OBJECT | INTERFACE\n"), "{definition}");
}

/// What the files link and import is theirs to say: one that is for the second version is served with
/// its link, and no other is added.
#[test]
fn files_with_a_link() {
    #[derive(Object)]
    struct User {
        id: Id,
    }
    let text = r#"extend schema
  @link(url: "https://specs.apollo.dev/federation/v2.3", import: ["@key", "@shareable"])

extend type Query {
  ok: Boolean @shareable
}

type User @key(fields: "id") {
  id: ID!
}"#;
    let subgraph = right::<Ok>(text, |_| Subgraph::builder().extension("id", |user| Ok(User { id: user.read("id")? })));
    let definition = subgraph.schema().definition().to_string();
    assert!(definition.starts_with("schema @link(url: \"https://specs.apollo.dev/federation/v2.3\", import: [\"@key\", \"@shareable\"]) {\n  query: Query\n}\n\n"), "{definition}");
    assert!(definition.contains("\n\ndirective @link(url: String!, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA\n"), "{definition}");
    assert!(definition.contains("\n\nscalar link__Import\n\nenum link__Purpose {\n  SECURITY\n  EXECUTION\n}"), "{definition}");
    check_service(&serve(subgraph.into_schema().serve().query(Ok { ok: true })), text);
}

/// Each directive of the federation is defined where the files use it and do not define it, with the
/// scalar that it takes, and as the newest version has it: `@shareable` may be repeated, and `@tag`
/// may be said of the schema.
#[test]
fn each_directive_of_the_federation() {
    let field_set = Some("federation__FieldSet");
    for (used, definition, scalar) in [
        ("type Query { ok: Boolean @authenticated }", "@authenticated on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM", None),
        ("type Query @cacheTag(format: \"a\") { ok: Boolean @cacheTag(format: \"b\") }", "@cacheTag(format: String!) repeatable on OBJECT | FIELD_DEFINITION", None),
        ("extend schema @composeDirective(name: \"@a\") type Query { ok: Boolean }", "@composeDirective(name: String!) repeatable on SCHEMA", None),
        ("type Query @context(name: \"a\") { ok: Boolean }", "@context(name: String!) repeatable on OBJECT | INTERFACE | UNION", None),
        ("type Query { ok: Boolean @cost(weight: 3) }", "@cost(weight: Int!) on SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | ENUM | INPUT_FIELD_DEFINITION", None),
        ("type Query { ok: Boolean @external }", "@external on OBJECT | FIELD_DEFINITION", None),
        (
            "type Query { ok(a: Int @fromContext(field: \"$a { b }\")): Boolean }",
            "@fromContext(field: federation__ContextFieldValue) on ARGUMENT_DEFINITION",
            Some("federation__ContextFieldValue"),
        ),
        (
            "type Query { ok: Boolean @inaccessible }",
            "@inaccessible on SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION",
            None,
        ),
        ("type Query { ok: Boolean } type Node @interfaceObject { id: ID }", "@interfaceObject on OBJECT", None),
        (
            "type Query { ok: Boolean } type User @key(fields: \"id\", resolvable: false) { id: ID }",
            "@key(fields: federation__FieldSet!, resolvable: Boolean = true) repeatable on OBJECT | INTERFACE",
            field_set,
        ),
        (
            "type Query { ok: Boolean @listSize(assumedSize: 3) }",
            "@listSize(assumedSize: Int, slicingArguments: [String!], sizedFields: [String!], requireOneSlicingArgument: Boolean = true) on FIELD_DEFINITION",
            None,
        ),
        ("type Query { ok: Boolean @override(from: \"a\", label: \"percent(1)\") }", "@override(from: String!, label: String) on FIELD_DEFINITION", None),
        (
            "type Query { ok: Boolean @policy(policies: [[\"a\"], [\"b\", \"c\"]]) }",
            "@policy(policies: [[federation__Policy!]!]!) on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM",
            Some("federation__Policy"),
        ),
        ("type Query { ok: Boolean @provides(fields: \"a\") }", "@provides(fields: federation__FieldSet!) on FIELD_DEFINITION", field_set),
        ("type Query { ok: Boolean @requires(fields: \"a\") }", "@requires(fields: federation__FieldSet!) on FIELD_DEFINITION", field_set),
        (
            "type Query { ok: Boolean @requiresScopes(scopes: [[\"a\"]]) }",
            "@requiresScopes(scopes: [[federation__Scope!]!]!) on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM",
            Some("federation__Scope"),
        ),
        ("type Query @shareable { ok: Boolean } extend type Query @shareable", "@shareable repeatable on OBJECT | FIELD_DEFINITION", None),
        (
            "extend schema @tag(name: \"a\") type Query { ok: Boolean @tag(name: \"b\") @tag(name: \"c\") }",
            "@tag(name: String!) repeatable on SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION",
            None,
        ),
    ] {
        let schema = if used.contains("(a: Int") {
            struct Root;
            let mut b = from(used);
            let query = b.object::<Root>("Query");
            b.field(query, "ok", BOOLEAN, |_: &Root| true).argument("a", INT);
            Subgraph::builder().build(b, query).unwrap_or_else(|error| panic!("{error}"))
        } else {
            right::<Ok>(used, |_| Subgraph::builder())
        };
        let printed = schema.schema().definition().to_string();
        assert!(printed.contains(&format!("directive {definition}\n")), "{definition}\nis not in\n{printed}");
        // That one, and no others.
        assert_eq!((printed.matches("directive @").count(), printed.matches("scalar federation__").count()), (1, scalar.iter().count()), "{printed}");
        assert!(scalar.is_none_or(|scalar| printed.ends_with(&format!("scalar {scalar}"))), "{printed}");
    }
}

/// A directive that the files define is theirs, whatever its name: a `@key` that is written for the
/// first version, say, whose fields are a scalar of another name. It is the key of entities all the same.
#[test]
fn a_directive_that_the_files_define() {
    #[derive(Object)]
    struct User {
        id: Id,
    }
    let text = r#"scalar _FieldSet
directive @key(fields: _FieldSet!) repeatable on OBJECT | INTERFACE
directive @shareable on FIELD_DEFINITION
type Query { ok: Boolean @shareable }
type User @key(fields: "id") { id: ID! @external }"#;
    let extension = || Subgraph::builder().extension("id", |user| Ok(User { id: user.read("id")? }));
    let subgraph = right::<Ok>(text, |_| extension());
    let definition = subgraph.schema().definition().to_string();
    assert!(
        definition.starts_with(
            "directive @key(fields: _FieldSet!) repeatable on OBJECT | INTERFACE\n\ndirective @shareable on FIELD_DEFINITION\n\ndirective @external on OBJECT | FIELD_DEFINITION\n"
        ),
        "{definition}"
    );
    assert!(!definition.contains("federation__"), "{definition}");
    let service = serve(subgraph.into_schema().serve().query(Ok { ok: true }));
    assert_eq!(ask_with(&service, &document("... on User { id }"), Some(&named("User", &["a"])), Request::default()), answer(&[], r#"[{"id":"a"}]"#));
    assert_eq!(wrong::<Ok>(text, |_| Subgraph::builder()), ["type `User` has the key `id`, and is no entity by it: it is to be one, or a `reference`"]);
    // One that nobody defines is the files' mistake, as anywhere.
    assert_eq!(
        wrong::<Ok>("type Query { ok: Boolean @owner }", |_| Subgraph::builder()),
        ["directive `@owner` is applied to field `Query.ok`, and is not defined, in schema.graphql at line 1, column 26"]
    );
}

/// The language has `@oneOf`, and composition takes it from a text that defines it only. So that is the
/// one line that is added to the files, where they use it and do not define it.
#[test]
fn files_with_a_one_of() {
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct By {
        id: Option<Id>,
        name: Option<String>,
    }
    let text = "type Query { ok: Boolean }\ninput By @oneOf { id: ID name: String }\n";
    let by = |b: &mut SchemaBuilder| {
        b.register_input_object::<By>();
        Subgraph::builder()
    };
    let subgraph = subgraph::<Ok>(text, by).unwrap();
    assert_eq!(subgraph.sdl(), format!("{text}\n\ndirective @oneOf on INPUT_OBJECT"));
    check_service(&serve(subgraph.into_schema().serve().query(Ok { ok: true })), &format!("{text}\n\ndirective @oneOf on INPUT_OBJECT"));
    right::<Ok>(&format!("directive @oneOf on INPUT_OBJECT\n{text}"), by);
}

// ---- Keys and entities ------------------------------------------------------------------------

#[derive(Object, Clone)]
struct Cat {
    id: Id,
}

#[derive(Object, Clone)]
struct Dog {
    id: Id,
}

#[derive(Interface, Clone)]
#[graphql(fields = ["id"])]
enum Pet {
    Cat(Arc<Cat>),
    Dog(Arc<Dog>),
}

/// Loaders by an id, which find a cat by an id that starts with `c`, and a dog by any other.
struct PetById;

impl Loader for PetById {
    type Key = Id;
    type Value = Pet;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Pet>> {
        let pet = |id: &Id| if id.0.starts_with('c') { Pet::Cat(Arc::new(Cat { id: id.clone() })) } else { Pet::Dog(Arc::new(Dog { id: id.clone() })) };
        ids.iter().map(|id| Loaded::Found(pet(id))).collect()
    }
}

fn cat(cat: Representation<'_>) -> Result<Cat, Failure> {
    Ok(Cat { id: cat.read("id")? })
}

fn dog(dog: Representation<'_>) -> Result<Dog, Failure> {
    Ok(Dog { id: dog.read("id")? })
}

/// Every key of the files that a router may ask by has an entity, and every entity has its key there.
/// One that is not to be resolved has none.
#[test]
fn keys_without_entities_and_entities_without_keys() {
    let with = |keys: &str| format!("type Query {{ ok: Boolean }} type Cat {keys} {{ id: ID! name: String }}");
    fn both(b: &mut SchemaBuilder) {
        b.register::<Cat>();
        b.missing(["Cat.name"]);
    }
    let no_entity = |key: &str| format!("type `Cat` has the key `{key}`, and is no entity by it: it is to be one, or a `reference`");
    let no_key = |key: &str| format!("`Cat` is an entity by `{key}` in the code, and has no such `@key` in the schema");
    let none = |b: &mut SchemaBuilder| {
        both(b);
        Subgraph::builder()
    };
    let by = |key: &'static str| {
        move |b: &mut SchemaBuilder| {
            both(b);
            Subgraph::builder().extension(key, cat)
        }
    };
    right::<Ok>(&with(r#"@key(fields: "id", resolvable: false)"#), none);
    right::<Ok>(&with(r#"@key(fields: "id", resolvable: true) @key(fields: "name", resolvable: false)"#), by("id"));
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id")"#), none), [no_entity("id")]);
    assert_eq!(wrong::<Ok>(&with(""), by("id")), [no_key("id")]);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id") @key(fields: "name")"#), by("id")), [no_entity("name")]);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "name")"#), by("id")), [no_entity("name"), no_key("id")]);
    // The fields of a key are not in an order, and are written in several ways.
    right::<Ok>(&with(r#"@key(fields: " name,id ")"#), by("id name"));
}

/// An interface that has a key and no object type is no entity, whatever is missing elsewhere or not.
#[test]
fn an_interface_with_a_key_and_no_types() {
    let text = r#"type Query { ok: Boolean } interface Pet @key(fields: "id") { id: ID! }"#;
    assert_eq!(wrong::<Ok>(text, |_| Subgraph::builder()), ["type `Pet` has the key `id`, and is no entity by it: it is to be one, or a `reference`"]);
}

/// What is wrong with a key of the files by itself, and with one of the code.
#[test]
fn keys_that_are_wrong() {
    let with = |keys: &str| format!("type Query {{ ok: Boolean }} type Cat {keys} {{ id: ID! }}");
    let extension = |key: &'static str| move |_: &mut SchemaBuilder| Subgraph::builder().extension(key, cat);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id") @key(fields: "name")"#), extension("id")), ["key `name` of `Cat`: `Cat` has no field `name`"]);
    // The code has that key too, and it is said once what is wrong with it.
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "name")"#), extension("name")), ["key `name` of `Cat`: `Cat` has no field `name`"]);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id") @key(fields: "id {")"#), extension("id")), ["key `id {` of `Cat`: a `{` is not closed"]);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id") @key(fields: "id")"#), extension("id")), ["type `Cat` has the key `id` twice"]);
    assert_eq!(wrong::<Ok>(&with(r#"@key(fields: "id")"#), extension("id }")), ["key `id }` of `Cat`: a `}` ends what no `{` began"]);
}

/// A type that is missing needs no entity for its key yet, and is no entity: a router that asks for it is
/// told so. It goes by the files, and may ask for it beside others, which are answered.
#[test]
fn a_missing_type_with_a_key() {
    let text = r#"type Query { ok: Boolean } type Cat @key(fields: "id") { id: ID! } type Dog @key(fields: "id") { id: ID! }"#;
    let missing = |names: &'static [&'static str], subgraph: SubgraphBuilder| {
        move |b: &mut SchemaBuilder| {
            b.missing(names.iter().copied());
            subgraph
        }
    };
    let service = serve(right::<Ok>(text, missing(&["Dog"], Subgraph::builder().extension("id", cat))).into_schema().serve().query(Ok { ok: true }));
    let representations = r#"{"r":[{"__typename":"Cat","id":"c"},{"__typename":"Dog","id":"d"}]}"#;
    assert_eq!(ask_with(&service, &document("... on Cat { id }"), Some(representations), Request::default()), answer(&[("`Dog` is no entity of this subgraph", 1)], r#"[{"id":"c"},null]"#));
    let both = document("__typename ... on Cat { id } ... on Dog { id }");
    assert_eq!(ask_with(&service, &both, Some(representations), Request::default()), answer(&[("`Dog` is no entity of this subgraph", 1)], r#"[{"__typename":"Cat","id":"c"},null]"#));
    // So it is where nothing is there yet.
    let none = serve(right::<Ok>(text, missing(&["Dog", "Cat"], Subgraph::builder())).into_schema().serve().query(Ok { ok: true }));
    let errors = [("`Cat` is no entity of this subgraph", 0), ("`Dog` is no entity of this subgraph", 1)];
    assert_eq!(ask_with(&none, &both, Some(representations), Request::default()), answer(&errors, "[null,null]"));
    // Without a key there is nothing to ask for.
    let keyless = right::<Ok>("type Query { ok: Boolean } type Dog { id: ID! }", missing(&["Dog"], Subgraph::builder()));
    assert!(keyless.schema().definition().query_type().field("_entities").is_none());
    let no_entity = |ty: &str| format!("type `{ty}` has the key `id`, and is no entity by it: it is to be one, or a `reference`");
    assert_eq!(wrong::<Ok>(text, missing(&[], Subgraph::builder().extension("id", dog))), [no_entity("Cat")]);
    assert_eq!(wrong::<Ok>(text, missing(&["Dog", "Cat"], Subgraph::builder().extension("id", dog))), ["`Dog` cannot be missing: the code has it"]);
}

/// An interface with a key is found by a loader of its own, and each of its object types by theirs.
#[test]
fn an_interface_with_a_key() {
    let text = r#"extend type Query { ok: Boolean }
interface Pet @key(fields: "id") { id: ID! }
type Cat implements Pet @key(fields: "id") { id: ID! }
type Dog implements Pet @key(fields: "id") { id: ID! }"#;
    let objects = || Subgraph::builder().extension("id", cat).extension("id", dog);
    let whole = right::<Ok>(text, |_| objects().entity::<PetById>("id", |pet| pet.read("id")));
    let service = serve(whole.into_schema().serve().query(Ok { ok: true }));
    let context = Context::new().with(PetById);
    let representations = r#"{"r":[{"__typename":"Pet","id":"c1"},{"__typename":"Pet","id":"d1"},{"__typename":"Cat","id":"c2"}]}"#;
    assert_eq!(
        ask_with(&service, &document("__typename ... on Pet { id }"), Some(representations), Request::new(&context)),
        answer(&[], r#"[{"__typename":"Cat","id":"c1"},{"__typename":"Dog","id":"d1"},{"__typename":"Cat","id":"c2"}]"#)
    );
    assert_eq!(wrong::<Ok>(text, |_| objects()), ["type `Pet` has the key `id`, and is no entity by it: it is to be one, or a `reference`"]);
    // Where none of its object types is there, nothing could be found.
    let none = |names: &'static [&'static str], subgraph: SubgraphBuilder| {
        move |b: &mut SchemaBuilder| {
            b.missing(names.iter().copied());
            subgraph
        }
    };
    right::<Ok>(text, none(&["Cat", "Dog"], Subgraph::builder()));
    assert_eq!(wrong::<Ok>(text, none(&["Dog"], Subgraph::builder().extension("id", cat))), ["type `Pet` has the key `id`, and is no entity by it: it is to be one, or a `reference`"]);
}

/// An entity of a type that the files do not have is a type that only the code has, and is said to be
/// that. The text that has the two fields of a router is nobody's to look into.
#[test]
fn an_entity_of_a_type_that_the_files_do_not_have() {
    let only = "type `Cat` is in the code, and not in the schema";
    assert_eq!(wrong::<Ok>("type Query { ok: Boolean }", |_| Subgraph::builder().extension("id", cat)), [only]);
    let dog = r#"type Query { ok: Boolean } type Dog @key(fields: "id") { id: ID! }"#;
    assert_eq!(wrong::<Ok>(dog, |_| Subgraph::builder().extension("id", cat).extension("id", self::dog)), [only]);
}

/// The files may define the scalar that a directive takes, and not every directive that takes it.
#[test]
fn a_scalar_of_the_federation_that_the_files_define() {
    let text = r#"scalar federation__FieldSet
directive @key(fields: federation__FieldSet!) repeatable on OBJECT
type Query { ok: Boolean @requires(fields: "a") }
type Cat @key(fields: "id") { id: ID! }"#;
    right::<Ok>(text, |_| Subgraph::builder().extension("id", cat));
}

/// What does not fit is said of a subgraph as of any schema, with the name of the file, and the two
/// fields that it adds are none of it.
#[test]
fn a_subgraph_that_does_not_fit() {
    let mut b = Schema::builder();
    b.files(SHOP);
    b.files([("price.graphql", "extend type Order {\n  price: Int\n}")]);
    b.missing(["Query._service"]);
    let query = b.register::<Query>();
    let Err(SchemaError::Schema(errors)) = entities().build(b, query) else { panic!("it is refused") };
    assert_eq!(
        errors.iter().map(|error| error.to_string()).collect::<Vec<_>>(),
        ["`Query._service` cannot be missing: the code has it", "field `Order.price` is in the schema, and not in the code, in price.graphql at line 2, column 3"]
    );
}

/// What the code says with the directives of the federation is not looked at: the files have them.
#[test]
fn directives_of_the_code_are_not_looked_at() {
    #[derive(Object)]
    #[graphql(name = "Query", directives = shareable())]
    struct Query {
        #[graphql(directives = [overrides("other").argument("label", "percent(5)"), inaccessible()])]
        ok: bool,
    }
    let definition = right::<Query>("type Query { ok: Boolean }", |_| Subgraph::builder()).schema().definition().to_string();
    assert!(!definition.contains('@'), "{definition}");
}
