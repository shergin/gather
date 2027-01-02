//! A schema as a subgraph: the text that a graph is composed from, which directives of the
//! federation the schema defines and links, and what no subgraph can be. What `_entities`
//! answers is in `federation_entities`, and what is no entity for the compiler in
//! `does_not_compile`.

#![cfg(feature = "federation")]

mod schema_kit;

use std::sync::Arc;

use manifold::data::{self, DirectiveLocation};
use manifold::federation::*;
use manifold::*;
use schema_kit::*;

#[derive(Object)]
struct Query {
    ok: i32,
}

#[derive(Object)]
struct User {
    id: Id,
    name: String,
    team: Team,
    teams: Vec<Team>,
}

#[derive(Object)]
struct Team {
    id: Id,
    lead: Option<Lead>,
}

#[derive(Object)]
struct Lead {
    name: String,
}

#[derive(Object)]
struct Post {
    id: Id,
}

#[resolvers]
impl User {
    fn nick(&self, short: bool) -> Option<String> {
        (!short).then(|| self.name.clone())
    }

    fn pinned(&self) -> Option<Pinned> {
        None
    }

    fn node(&self) -> Option<Node> {
        None
    }
}

#[derive(Union)]
enum Pinned {
    #[allow(dead_code)]
    Post(Post),
}

#[derive(Interface)]
#[graphql(fields = ["id"])]
#[allow(dead_code)]
enum Node {
    Post(Post),
    User(Box<User>),
}

/// Loaders by an id that are never asked for anything.
macro_rules! loaders {
    ($($name:ident: $found:ty),*) => {$(
        struct $name;

        impl Loader for $name {
            type Key = Id;
            type Value = $found;

            async fn load(&self, ids: &[Id]) -> Vec<Loaded<$found>> {
                panic!("{ids:?} are asked for")
            }
        }
    )*};
}

loaders!(Users: User, MoreUsers: User, Posts: Post, Nodes: Node);

/// What a loader here makes its key of.
fn id(entity: Representation<'_>) -> Result<Id, Failure> {
    entity.read("id")
}

/// The schema that `say` adds to, with a query type `Query`, as a subgraph.
fn subgraph(say: impl FnOnce(&mut SchemaBuilder, Type<Object<Query>>) -> SubgraphBuilder) -> Result<Subgraph, SchemaError> {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    say(&mut b, query).build(b, query)
}

/// The same, which has to be right.
#[track_caller]
fn right(say: impl FnOnce(&mut SchemaBuilder, Type<Object<Query>>) -> SubgraphBuilder) -> Subgraph {
    let subgraph = subgraph(say).unwrap_or_else(|error| panic!("the schema is not built:\n{error}"));
    check(&subgraph);
    subgraph
}

/// What is said of a subgraph: what is wrong with it, or nothing.
#[track_caller]
fn said(built: Result<Subgraph, SchemaError>) -> Vec<String> {
    match built {
        Ok(subgraph) => {
            check(&subgraph);
            Vec::new()
        }
        Err(SchemaError::Schema(errors)) => errors.iter().map(|error| error.to_string()).collect(),
        Err(SchemaError::Code(errors)) => panic!("the code is wrong, and not the schema:\n{errors}"),
    }
}

/// What is wrong with it, in the order it is said.
#[track_caller]
fn wrong(say: impl FnOnce(&mut SchemaBuilder, Type<Object<Query>>) -> SubgraphBuilder) -> Vec<String> {
    match subgraph(say) {
        Err(SchemaError::Schema(errors)) => errors.iter().map(|error| error.to_string()).collect(),
        Err(SchemaError::Code(errors)) => panic!("the code is wrong, and not the schema:\n{errors}"),
        Ok(subgraph) => panic!("the schema is built:\n{}", subgraph.schema().definition()),
    }
}

// ---- What the federation defines ---------------------------------------------------------

/// The directives of the federation: the name of each, the version 2 that has it first as it is
/// here, what follows its name, and the scalar that it takes.
const DIRECTIVES: [(&str, u32, &str, Option<&str>); 18] = [
    ("@authenticated", 5, " on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM", None),
    ("@cacheTag", 12, "(format: String!) repeatable on OBJECT | FIELD_DEFINITION", None),
    ("@composeDirective", 1, "(name: String!) repeatable on SCHEMA", None),
    ("@context", 8, "(name: String!) repeatable on OBJECT | INTERFACE | UNION", None),
    ("@cost", 9, "(weight: Int!) on SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | ENUM | INPUT_FIELD_DEFINITION", None),
    ("@external", 0, " on OBJECT | FIELD_DEFINITION", None),
    ("@fromContext", 8, "(field: federation__ContextFieldValue) on ARGUMENT_DEFINITION", Some("federation__ContextFieldValue")),
    ("@inaccessible", 0, " on SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION", None),
    ("@interfaceObject", 3, " on OBJECT", None),
    ("@key", 0, "(fields: federation__FieldSet!, resolvable: Boolean = true) repeatable on OBJECT | INTERFACE", Some("federation__FieldSet")),
    ("@listSize", 9, "(assumedSize: Int, slicingArguments: [String!], sizedFields: [String!], requireOneSlicingArgument: Boolean = true) on FIELD_DEFINITION", None),
    // Its `label` is there since 2.7: see `the_version_of_a_label`.
    ("@override", 0, "(from: String!, label: String) on FIELD_DEFINITION", None),
    ("@policy", 6, "(policies: [[federation__Policy!]!]!) on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM", Some("federation__Policy")),
    ("@provides", 0, "(fields: federation__FieldSet!) on FIELD_DEFINITION", Some("federation__FieldSet")),
    ("@requires", 0, "(fields: federation__FieldSet!) on FIELD_DEFINITION", Some("federation__FieldSet")),
    ("@requiresScopes", 5, "(scopes: [[federation__Scope!]!]!) on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | ENUM", Some("federation__Scope")),
    ("@shareable", 0, " on OBJECT | FIELD_DEFINITION", None),
    (
        "@tag",
        0,
        "(name: String!) repeatable on SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION",
        None,
    ),
];

/// What a link takes.
const LINK: [&str; 3] =
    ["directive @link(url: String!, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA", "scalar link__Import", "enum link__Purpose {\n  SECURITY\n  EXECUTION\n}"];

/// What the text of a schema with a `@oneOf` input object ends with.
const ONE_OF: &str = "\n\ndirective @oneOf on INPUT_OBJECT";

/// Checks what is true of every subgraph: the schema's definition reads back as the same, its
/// text is what `_service` answers with, and has all that the schema has but what the federation
/// defines. A reader who has that, and adds it, has a schema that says the same. The text defines
/// `@oneOf` where it is used, and only there.
#[track_caller]
fn check(subgraph: &Subgraph) {
    let (whole, text) = (subgraph.schema().definition().to_string(), subgraph.sdl());
    let again: data::Schema = whole.parse().unwrap_or_else(|errors| panic!("{errors}\n{whole}"));
    assert_eq!(again.to_string(), whole);

    let mut coordinates = vec!["@link", "link__Import", "link__Purpose"];
    let mut definitions = LINK.map(str::to_owned).to_vec();
    for (name, _, rest, scalar) in DIRECTIVES {
        // One that the schema has of its own stays its own.
        if text.contains(&format!("directive {name}")) {
            continue;
        }
        coordinates.push(name);
        definitions.push(format!("directive {name}{rest}"));
        if let Some(scalar) = scalar.filter(|scalar| !coordinates.contains(scalar)) {
            coordinates.push(scalar);
            definitions.push(format!("scalar {scalar}"));
        }
    }
    if text.starts_with("extend schema") {
        coordinates.push("Query");
        definitions.push("type Query { none: Int }".to_owned());
    }
    let mut b = data::Schema::builder();
    b.document(&text.parse().unwrap_or_else(|errors| panic!("{errors:?}\n{text}")));
    b.document(&definitions.join("\n").parse().unwrap());
    let again = b.build().unwrap_or_else(|errors| panic!("{errors}\n{text}"));
    let one_of = again.types().iter().any(|ty| ty.is_one_of());
    assert_eq!(format!("{}{}", again.without(&coordinates), if one_of { ONE_OF } else { "" }), text);
}

/// What `_service` answers with.
#[track_caller]
fn answers(subgraph: Subgraph) {
    let written = subgraph.sdl().replace('\\', r"\\").replace('"', r#"\""#).replace('\n', r"\n");
    data(&serve(subgraph.into_schema().serve().query(Query { ok: 1 })), "{ _service { sdl } }", &format!(r#"{{"_service":{{"sdl":"{written}"}}}}"#));
}

/// What is said of the schema, as its text has it, and then the definitions that the schema has
/// and its text has not, sorted.
fn added(subgraph: &Subgraph) -> Vec<String> {
    let whole = subgraph.schema().definition().to_string();
    let text: Vec<&str> = subgraph.sdl().split("\n\n").collect();
    // The query type is in both, and has fields that the text has not.
    let mut parts: Vec<String> = whole.split("\n\n").filter(|part| !text.contains(part) && !part.starts_with("type Query")).map(str::to_owned).collect();
    parts.sort();
    parts.insert(0, text[0].to_owned());
    parts
}

/// The same for a schema that links version 2.`version`, and uses the directives `names`.
/// `entities` are the members of `_Entity`, if there is one.
fn adds(version: u32, names: &[&str], entities: Option<&str>) -> Vec<String> {
    let mut parts: Vec<String> = LINK.map(str::to_owned).into();
    parts.push("type _Service {\n  sdl: String!\n}".to_owned());
    for (name, _, rest, scalar) in DIRECTIVES.into_iter().filter(|(name, ..)| names.contains(name)) {
        parts.push(format!("directive {name}{rest}"));
        parts.extend(scalar.map(|scalar| format!("scalar {scalar}")));
    }
    if let Some(entities) = entities {
        parts.extend([format!("union _Entity = {entities}"), "scalar _Any".to_owned()]);
    }
    parts.sort();
    parts.dedup();
    let names: Vec<String> = names.iter().map(|name| format!("{name:?}")).collect();
    parts.insert(0, format!("schema @link(url: \"https://specs.apollo.dev/federation/v2.{version}\", import: [{}]) {{\n  query: Query\n}}", names.join(", ")));
    parts
}

// ---- The text ----------------------------------------------------------------------------

#[test]
fn a_schema_without_entities() {
    let subgraph = right(|_, _| Subgraph::builder());
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: []) {
  query: Query
}

type Query {
  ok: Int!
}"#
    );
    assert_eq!(
        subgraph.schema().definition().to_string(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: []) {
  query: Query
}

directive @link(url: String!, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA

type Query {
  ok: Int!
  _service: _Service!
}

type _Service {
  sdl: String!
}

scalar link__Import

enum link__Purpose {
  SECURITY
  EXECUTION
}"#
    );
    answers(subgraph);
}

/// Object types with a key are the members of `_Entity`, each once, in the order they are said.
/// What is only referred to is none, and neither is an interface. The text has no such union,
/// and no `_entities`.
#[test]
fn a_schema_with_entities() {
    let subgraph = right(|b, _| {
        let team = b.register::<Team>();
        b.apply(team, reference("id"));
        Subgraph::builder().entity::<Users>("name", id).entity::<Posts>("id", id).entity::<Nodes>("id", id).entity::<MoreUsers>("id", id).entity::<Users>("team { id } name", id)
    });
    assert_eq!(added(&subgraph), adds(3, &["@key"], Some("User | Post")));
    let query = subgraph.schema().definition().query_type();
    let fields: Vec<String> = query.fields().iter().map(|field| format!("{}: {}", field.name(), subgraph.schema().definition().written(field.ty()))).collect();
    assert_eq!(fields, ["ok: Int!", "_service: _Service!", "_entities: [_Entity]!"]);
    let arguments = query.field("_entities").unwrap().arguments();
    assert_eq!(arguments.iter().map(|argument| format!("{}: {}", argument.name(), subgraph.schema().definition().written(argument.ty()))).collect::<Vec<_>>(), ["representations: [_Any!]!"]);
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.3", import: ["@key"]) {
  query: Query
}

type Query {
  ok: Int!
}

type Team @key(fields: "id", resolvable: false) {
  id: ID!
  lead: Lead
}

type Lead {
  name: String!
}

type User implements Node @key(fields: "name") @key(fields: "id") @key(fields: "team { id } name") {
  id: ID!
  name: String!
  team: Team!
  teams: [Team!]!
  nick(short: Boolean!): String
  pinned: Pinned
  node: Node
}

union Pinned = Post

type Post implements Node @key(fields: "id") {
  id: ID!
}

interface Node @key(fields: "id") {
  id: ID!
}"#
    );
    answers(subgraph);
}

/// An extension is an entity like one that a loader finds, in the text and in the schema.
#[test]
fn a_schema_with_extensions() {
    let subgraph = right(|_, _| {
        let post = |post: Representation<'_>| Ok(Arc::new(Post { id: post.read("id")? }));
        Subgraph::builder().extension("id", post).entity::<Users>("id", id).extension("name", |lead| Ok(Lead { name: lead.read("name")? }))
    });
    assert_eq!(added(&subgraph), adds(0, &["@key"], Some("Post | User | Lead")));
    for definition in ["type Post implements Node @key(fields: \"id\") {", "type User implements Node @key(fields: \"id\") {", "type Lead @key(fields: \"name\") {"] {
        assert!(subgraph.sdl().contains(definition), "{}", subgraph.sdl());
    }
}

/// The text has all that the schema has, also what JSON has to escape.
#[test]
fn a_text_of_every_kind_of_thing() {
    let subgraph = right(|b, query| {
        b.describe(query, "Says \"ok\", and a \\ too.\nIn 2 lines, für alle.");
        let (mutation, subscription) = (b.object::<Query>("Mutation"), b.object::<Query>("Subscription"));
        b.field(mutation, "ok", INT, |_: &Query| 1).argument_or("how", STRING, "a\"b\\c").description("Nothing.").deprecated("It \"is\" old.");
        b.subscribe(subscription, "ok", INT, |_: &Query| EventStream::of([1]));
        b.data().description("A graph's part.");
        Subgraph::builder()
    });
    assert_eq!(
        subgraph.sdl(),
        r#""""A graph's part."""
schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: []) {
  query: Query
  mutation: Mutation
  subscription: Subscription
}

"""
Says "ok", and a \ too.
In 2 lines, für alle.
"""
type Query {
  ok: Int!
}

type Mutation {
  """Nothing."""
  ok(how: String = "a\"b\\c"): Int @deprecated(reason: "It \"is\" old.")
}

type Subscription {
  ok: Int
}"#
    );
    let mut service = subgraph.schema().definition().query_type().fields().iter().map(|field| field.name()).collect::<Vec<_>>();
    assert_eq!(service.pop(), Some("_service"));
    let written = subgraph.sdl().replace('\\', r"\\").replace('"', r#"\""#).replace('\n', r"\n");
    let served = serve(subgraph.into_schema().serve().query(Query { ok: 1 }).mutation(Query { ok: 2 }).subscription(Query { ok: 3 }));
    data(&served, "{ _service { sdl } }", &format!(r#"{{"_service":{{"sdl":"{written}"}}}}"#));
}

/// A subgraph may have nothing to ask for but its entities. Its query type is then the
/// federation's, and the link is added to a schema that others define.
#[test]
fn a_query_type_with_nothing_of_its_own() {
    struct Nothing;
    for mutates in [false, true] {
        let mut b = Schema::builder();
        let query = b.object::<Nothing>("Query");
        if mutates {
            let mutation = b.object::<Nothing>("Mutation");
            b.field(mutation, "ok", INT, |_: &Nothing| 1);
        }
        let subgraph = Subgraph::builder().entity::<Posts>("id", id).build(b, query).unwrap();
        check(&subgraph);
        let mutation = if mutates { "\n\ntype Mutation {\n  ok: Int\n}" } else { "" };
        let expected = format!(
            r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@key"]){mutation}

type Post @key(fields: "id") {{
  id: ID!
}}"#
        );
        assert_eq!(subgraph.sdl(), expected);
        // The schema that answers has it.
        let whole = subgraph.schema().definition().to_string();
        assert!(whole.contains("type Query {\n  _service: _Service!\n  _entities(representations: [_Any!]!): [_Entity]!\n}"), "{whole}");
    }
}

/// What is left then is no definition of a schema, which has to have a query type: a mutation
/// type of another name is said in the extension, and nothing is said of a type that is none.
#[test]
fn a_query_type_with_nothing_of_its_own_beside_other_names() {
    struct Nothing;
    let link = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: [])"#;
    for (name, is_root, roots) in [("Change", true, " {\n  mutation: Change\n}"), ("Change", false, "")] {
        let mut b = Schema::builder();
        let (query, other) = (b.object::<Nothing>("Query"), b.object::<Nothing>(name));
        b.field(other, "ok", INT, |_: &Nothing| 1);
        b.query(query);
        if is_root {
            b.mutation(other);
        }
        let subgraph = Subgraph::builder().build(b, query).unwrap();
        assert_eq!(subgraph.sdl(), format!("{link}{roots}\n\ntype {name} {{\n  ok: Int\n}}"));
    }
}

/// The fields of a subgraph are on the type where queries start, whatever its name, and a field
/// of another type is not the federation's for having the name of one.
#[test]
fn a_query_type_of_another_name() {
    let mut b = Schema::builder();
    let (start, other) = (b.object::<Query>("Start"), b.object::<Lead>("Other"));
    b.field(other, "_service", INT, |_: &Lead| 1);
    b.field(start, "other", other, |_: &Query| Some(Lead { name: String::new() }));
    b.query(start);
    let subgraph = Subgraph::builder().entity::<Posts>("id", id).build(b, start).unwrap();
    check(&subgraph);
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@key"]) {
  query: Start
}

type Start {
  other: Other
}

type Other {
  _service: Int
}

type Post @key(fields: "id") {
  id: ID!
}"#
    );
    let service = serve(subgraph.into_schema().serve().query(Query { ok: 1 }));
    let reply = ask_with(&service, "{ other { _service } _service { __typename } _entities(representations: []) { __typename } }", None, Request::new(&Context::new().with(Posts)));
    assert_eq!(reply, r#"{"data":{"other":{"_service":1},"_service":{"__typename":"_Service"},"_entities":[]}}"#);

    // With no field but those two, it is left out like one named `Query`.
    let mut b = Schema::builder();
    let start = b.object::<Query>("Start");
    b.query(start);
    let subgraph = Subgraph::builder().build(b, start).unwrap();
    assert_eq!(subgraph.sdl(), r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: [])"#);
}

/// A graph goes by the names of the root types. So a type that has one of the three and is not
/// that root has to have another, whether the schema has such a root or not.
#[test]
fn a_type_with_the_name_of_a_root() {
    /// A schema whose roots have the names `roots`, if it has them, beside a type of each of the
    /// names `others`.
    fn wrong_with(roots: [Option<&str>; 3], others: &[&str]) -> Vec<String> {
        let mut b = Schema::builder();
        let [query, mutation, subscription] = roots.map(|name| name.map(|name| b.object::<Query>(name)));
        let query = query.expect("every schema has one");
        b.query(query);
        b.field(query, "ok", INT, |_: &Query| 1);
        if let Some(mutation) = mutation {
            b.mutation(mutation).field(mutation, "ok", INT, |_: &Query| 1);
        }
        if let Some(subscription) = subscription {
            b.subscription(subscription).subscribe(subscription, "ok", INT, |_: &Query| EventStream::of([1]));
        }
        for name in others {
            let other = b.object::<Query>(name);
            b.field(other, "ok", INT, |_: &Query| 1);
        }
        said(Subgraph::builder().build(b, query))
    }
    let query = "type `Query` is not where query operations start, and a graph goes by the name: it has to have another";
    let mutation = "type `Mutation` is not where mutation operations start, and a graph goes by the name: it has to have another";
    let subscription = "type `Subscription` is not where subscription operations start, and a graph goes by the name: it has to have another";
    assert_eq!(wrong_with([Some("Start"), None, None], &["Query"]), [query]);
    assert_eq!(wrong_with([Some("Query"), None, None], &["Mutation"]), [mutation]);
    assert_eq!(wrong_with([Some("Query"), Some("Change"), None], &["Mutation"]), [mutation]);
    assert_eq!(wrong_with([Some("Query"), None, None], &["Subscription"]), [subscription]);
    assert_eq!(wrong_with([Some("Query"), None, Some("Feed")], &["Subscription"]), [subscription]);
    assert_eq!(wrong_with([Some("Start"), Some("Change"), Some("Feed")], &["Subscription", "Query", "Mutation"]), [query, mutation, subscription]);
    // One root may have the name of another, and is then not where that is looked for.
    assert_eq!(wrong_with([Some("Mutation"), None, None], &[]), [mutation]);

    let nothing = Vec::<String>::new();
    assert_eq!(wrong_with([Some("Query"), Some("Mutation"), Some("Subscription")], &["Other"]), nothing);
    assert_eq!(wrong_with([Some("Start"), Some("Change"), Some("Feed")], &["query", "Mutations"]), nothing);
}

/// What is no object type is not taken for a root. It is only in the way of a root that has
/// another name, which the graph gives this one: as `Query` always is.
#[test]
fn a_type_of_another_kind_with_the_name_of_a_root() {
    struct Nothing;
    type Define = fn(&mut SchemaBuilder, &str);
    let kinds: [(&str, Define); 5] = [
        ("enum", |b, name| _ = b.enumeration(name, ["A"])),
        ("scalar", |b, name| _ = b.scalar(name)),
        ("input", |b, name| {
            let input = b.input_object(name);
            b.input_field(input, "ok", INT, None);
        }),
        ("interface", |b, name| {
            let (interface, object) = (b.interface(name), b.object::<Nothing>("Other"));
            b.declare(interface, "ok", INT);
            b.field(object, "ok", INT, |_: &Nothing| 1);
            b.implement(object, interface);
        }),
        ("union", |b, name| {
            let (union, object) = (b.union(name), b.object::<Nothing>("Other"));
            b.field(object, "ok", INT, |_: &Nothing| 1);
            b.member(union, object);
        }),
    ];
    for (kind, define) in kinds {
        // The roots of the schema, in the order of the operations, and the name of the type.
        let wrong_with = |roots: [Option<&str>; 3], name: &str| {
            let mut b = Schema::builder();
            let [query, mutation, subscription] = roots.map(|name| name.map(|name| b.object::<Nothing>(name)));
            let query = query.expect("every schema has one");
            b.query(query).field(query, "ok", INT, |_: &Nothing| 1);
            if let Some(mutation) = mutation {
                b.mutation(mutation).field(mutation, "ok", INT, |_: &Nothing| 1);
            }
            if let Some(subscription) = subscription {
                b.subscription(subscription).subscribe(subscription, "ok", INT, |_: &Nothing| EventStream::of([1]));
            }
            define(&mut b, name);
            let built = Subgraph::builder().build(b, query);
            if let Ok(subgraph) = &built {
                assert!(subgraph.sdl().contains(&format!("\n{kind} {name} ")) || subgraph.sdl().ends_with(&format!("\n{kind} {name}")), "{}", subgraph.sdl());
            }
            said(built)
        };
        let of = |name: &str, operation: &str| [format!("type `{name}` is not where {operation} operations start, and a graph goes by the name: it has to have another")];
        let nothing = Vec::<String>::new();
        assert_eq!(wrong_with([Some("Start"), None, None], "Query"), of("Query", "query"), "{kind}");
        assert_eq!(wrong_with([Some("Query"), None, None], "Mutation"), nothing, "{kind}");
        assert_eq!(wrong_with([Some("Query"), None, Some("Subscription")], "Mutation"), nothing, "{kind}");
        assert_eq!(wrong_with([Some("Query"), Some("Change"), None], "Mutation"), of("Mutation", "mutation"), "{kind}");
        assert_eq!(wrong_with([Some("Query"), None, None], "Subscription"), nothing, "{kind}");
        assert_eq!(wrong_with([Some("Query"), Some("Mutation"), None], "Subscription"), nothing, "{kind}");
        assert_eq!(wrong_with([Some("Query"), None, Some("Feed")], "Subscription"), of("Subscription", "subscription"), "{kind}");
    }
}

/// A query type with no field but the federation's is not in the graph, so nothing can be of it.
#[test]
fn a_query_type_with_nothing_of_its_own_that_something_refers_to() {
    struct Nothing;
    /// What is wrong if the query type is named `name`, and has a field of its own or not.
    fn wrong_with(name: &str, is_empty: bool, subgraph: SubgraphBuilder) -> Vec<String> {
        let mut b = Schema::builder();
        let (query, mutation) = (b.object::<Nothing>(name), b.object::<Nothing>("Mutation"));
        let (payload, node) = (b.object::<Nothing>("Payload"), b.interface("Node"));
        b.query(query).mutation(mutation);
        b.field(mutation, "rate", payload, |_: &Nothing| Some(Nothing));
        b.field(payload, "query", query, |_: &Nothing| Some(Nothing));
        b.field(payload, "queries", query.non_null().list().non_null(), |_: &Nothing| vec![Nothing]);
        b.declare(node, "query", query);
        b.implement(payload, node);
        if !is_empty {
            b.field(query, "query", query, |_: &Nothing| Some(Nothing));
        }
        said(subgraph.build(b, query))
    }
    for name in ["Query", "Start"] {
        let of = |field: &str| format!("`{field}` is of `{name}`, which has no field of its own, and is not in the graph then: it has to have one");
        let expected = [of("Payload.query"), of("Payload.queries"), of("Node.query")];
        // With `_service` alone, and with `_entities` too.
        assert_eq!(wrong_with(name, true, Subgraph::builder()), expected);
        assert_eq!(wrong_with(name, true, Subgraph::builder().entity::<Posts>("id", id)), expected);
        // One field is enough, whatever it is of.
        assert_eq!(wrong_with(name, false, Subgraph::builder().entity::<Posts>("id", id)), Vec::<String>::new());
    }
}

/// A union cannot have such a query type either. What is of it is said before the unions that have
/// it.
#[test]
fn a_union_with_a_query_type_with_nothing_of_its_own() {
    struct Nothing;
    fn wrong_with(name: &str, is_member: bool, has_field: bool, is_empty: bool) -> Vec<String> {
        let mut b = Schema::builder();
        let (query, mutation) = (b.object::<Nothing>(name), b.object::<Nothing>("Mutation"));
        let (shown, hidden, other) = (b.union("Shown"), b.union("Hidden"), b.object::<Nothing>("Other"));
        b.query(query).mutation(mutation);
        b.field(other, "ok", INT, |_: &Nothing| 1);
        b.member(shown, other).member(hidden, other);
        if is_member {
            b.member(shown, query).member(hidden, query);
        }
        b.field(mutation, "ok", INT, |_: &Nothing| 1);
        if has_field {
            b.field(mutation, "query", query, |_: &Nothing| Some(Nothing));
        }
        if !is_empty {
            b.field(query, "ok", INT, |_: &Nothing| 1);
        }
        said(Subgraph::builder().entity::<Posts>("id", id).build(b, query))
    }
    for name in ["Query", "Start"] {
        let of = |refers: &str| format!("{refers} `{name}`, which has no field of its own, and is not in the graph then: it has to have one");
        let unions = [of("union `Shown` has"), of("union `Hidden` has")];
        assert_eq!(wrong_with(name, true, false, true), unions);
        assert_eq!(wrong_with(name, true, true, true), [&[of("`Mutation.query` is of")], &unions[..]].concat());
        let nothing = Vec::<String>::new();
        assert_eq!(wrong_with(name, false, false, true), nothing);
        assert_eq!(wrong_with(name, true, true, false), nothing);
    }
}

/// Composition does not know the language's `@oneOf`, and takes it from a text that defines it. A
/// text that does not use it has no definition of it, and neither has the schema itself.
#[test]
fn an_input_object_of_which_one_field_is_given() {
    let with = |one_of: bool| {
        right(|b, query| {
            let by = b.input_object("By");
            b.input_field(by, "id", ID, None);
            b.input_field(by, "name", STRING, None);
            if one_of {
                b.data().ty(by.id()).one_of();
            }
            b.field(query, "find", INT, |_: &Query| 1).argument("by", by);
            Subgraph::builder().entity::<Posts>("id", id)
        })
    };
    let subgraph = with(true);
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@key"]) {
  query: Query
}

type Query {
  ok: Int!
  find(by: By): Int
}

input By @oneOf {
  id: ID
  name: String
}

type Post @key(fields: "id") {
  id: ID!
}

directive @oneOf on INPUT_OBJECT"#
    );
    assert!(!subgraph.schema().definition().to_string().contains("directive @oneOf"));
    answers(subgraph);
    assert!(!with(false).sdl().contains("oneOf"));

    // It is read back as the language's, and not as another of that name.
    let text = "type Query {\n  find(by: By): Int\n}\n\ninput By @oneOf {\n  id: ID\n}";
    let again: data::Schema = format!("{text}{ONE_OF}").parse().unwrap();
    assert!(again.type_named("By").unwrap().is_one_of());
    assert_eq!(again.to_string(), text);
}

/// A router reads the text of a subgraph that answers nobody else what it has.
#[test]
fn a_schema_that_does_not_describe_itself() {
    let schema = || {
        right(|b, _| {
            b.introspection(false);
            Subgraph::builder().entity::<Posts>("id", id)
        })
    };
    assert!(schema().sdl().contains(r#"type Post @key(fields: "id") {"#));
    answers(schema());
    let service = serve(schema().into_schema().serve().query(Query { ok: 1 }));
    let refused = ask(&service, "{ __schema { queryType { name } } }");
    assert!(refused.starts_with(r#"{"errors":"#) && !refused.contains("Query"), "{refused}");
    data(&service, "{ ok _service { __typename } }", r#"{"ok":1,"_service":{"__typename":"_Service"}}"#);
}

// ---- The directives ----------------------------------------------------------------------

/// A part of a schema that a directive is applied to.
enum On {
    Type(Directive),
    Field(Directive),
    Argument(Directive),
}

/// Each of them alone: the version that has it first, its definition and the scalar that this
/// takes, and nothing else. `@composeDirective` is in `a_second_link`.
#[test]
fn each_directive_alone() {
    let lists = || vec![vec!["a", "b"], vec!["c"]];
    let all = [
        ("@authenticated", On::Type(authenticated())),
        ("@cacheTag", On::Field(cache_tag("a"))),
        ("@context", On::Type(context("a"))),
        ("@cost", On::Field(cost(2))),
        ("@external", On::Field(external())),
        ("@fromContext", On::Argument(from_context("$a { b }"))),
        ("@inaccessible", On::Argument(inaccessible())),
        ("@interfaceObject", On::Type(interface_object())),
        ("@key", On::Type(reference("ok"))),
        ("@listSize", On::Field(list_size())),
        ("@override", On::Field(overrides("a"))),
        ("@policy", On::Field(policy(lists()))),
        ("@provides", On::Field(provides("a"))),
        ("@requires", On::Field(requires("a"))),
        ("@requiresScopes", On::Field(requires_scopes(lists()))),
        ("@shareable", On::Type(shareable())),
        ("@tag", On::Argument(tag("a"))),
    ];
    for (name, on) in all {
        let subgraph = right(|b, query| {
            let field = b.field(query, "numbers", INT.list(), |_: &Query| vec![1]).argument("first", INT);
            match on {
                On::Type(directive) => _ = b.apply(query, directive),
                On::Field(directive) => _ = field.apply(directive),
                On::Argument(directive) => _ = field.apply_to_argument("first", directive),
            }
            Subgraph::builder()
        });
        let (_, since, ..) = *DIRECTIVES.iter().find(|(known, ..)| *known == name).unwrap();
        assert_eq!(added(&subgraph), adds(since, &[name], None), "{name}");
        assert_eq!(subgraph.sdl().matches(name).count(), 2, "{name} is imported and applied");
    }
}

/// The newest version that one of them takes, every one imported in the order of their names, and
/// a scalar that several take defined once.
#[test]
fn several_directives_together() {
    let subgraph = right(|b, query| {
        b.field(query, "a", INT, |_: &Query| 1).apply([provides("x"), external(), shareable()]);
        b.field(query, "b", INT, |_: &Query| 1).apply([requires("a"), requires_scopes(vec![vec!["s"]])]);
        b.field(query, "c", INT, |_: &Query| 1).apply([overrides("users").argument("label", "percent(5)"), shareable()]);
        Subgraph::builder().entity::<Posts>("id", id)
    });
    assert_eq!(added(&subgraph), adds(7, &["@external", "@key", "@override", "@provides", "@requires", "@requiresScopes", "@shareable"], Some("Post")));
}

/// A key on an interface takes a newer version than one on an object type.
#[test]
fn the_version_of_a_key() {
    let objects = right(|b, _| {
        b.register_interface::<Node>();
        Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id)
    });
    assert_eq!(added(&objects), adds(0, &["@key"], Some("Post | User")));
    let interface = right(|_, _| Subgraph::builder().entity::<Posts>("id", id).entity::<Nodes>("id", id).entity::<Users>("id", id));
    assert_eq!(added(&interface), adds(3, &["@key"], Some("Post | User")));
    let newer = right(|b, query| {
        b.apply(query, context("a"));
        Subgraph::builder().entity::<Posts>("id", id).entity::<Nodes>("id", id).entity::<Users>("id", id)
    });
    assert_eq!(added(&newer), adds(8, &["@context", "@key"], Some("Post | User")));
}

/// `@override` is there from the start, and its `label` only since 2.7. Whoever gives one needs
/// that version, wherever it is given and whatever else the schema has.
#[test]
fn the_version_of_a_label() {
    let with = |directives: Vec<Directive>, interface_key: bool| {
        right(|b, query| {
            for (at, directive) in directives.into_iter().enumerate() {
                b.field(query, &format!("moved{at}"), INT, |_: &Query| 1).apply(directive);
            }
            let entities = Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id);
            if interface_key { entities.entity::<Nodes>("id", id) } else { entities }
        })
    };
    let (plain, labelled) = (|| overrides("users"), || overrides("users").argument("label", "percent(5)"));
    let names = ["@key", "@override"];
    for (directives, interface_key, version) in [
        (vec![plain()], false, 0),
        (vec![labelled()], false, 7),
        (vec![plain(), labelled()], false, 7),
        (vec![labelled(), plain()], false, 7),
        (vec![plain()], true, 3),
        (vec![labelled()], true, 7),
    ] {
        assert_eq!(added(&with(directives, interface_key)), adds(version, &names, Some("Post | User")));
    }
    // What takes a later version still does, and a `label` of another directive is not this one.
    assert_eq!(added(&with(vec![labelled(), cost(1)], false))[0], adds(9, &["@cost", "@key", "@override"], None)[0]);
    let other = right(|b, query| {
        b.data().directive("shown").location(DirectiveLocation::FieldDefinition).argument("label", STRING.written());
        b.field(query, "moved", INT, |_: &Query| 1).apply([plain(), Directive::new("shown").argument("label", "Moved")]);
        Subgraph::builder()
    });
    assert_eq!(added(&other), adds(0, &["@override"], None));

    // Nor is a `label` of an `@override` that is the schema's own, whatever else that is given.
    let own = |interface_key: bool| {
        right(|b, query| {
            let mut own = b.data().directive("override").location(DirectiveLocation::FieldDefinition);
            own.argument("from", STRING.written());
            own.argument("label", STRING.written());
            b.field(query, "moved", INT, |_: &Query| 1).apply(labelled());
            let entities = Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id);
            if interface_key { entities.entity::<Nodes>("id", id) } else { entities }
        })
    };
    for (interface_key, version) in [(false, 0), (true, 3)] {
        let subgraph = own(interface_key);
        assert_eq!(added(&subgraph), adds(version, &["@key"], Some("Post | User")));
        assert!(subgraph.sdl().contains("\n\ndirective @override(from: String, label: String) on FIELD_DEFINITION\n"), "{}", subgraph.sdl());
        assert!(subgraph.sdl().contains(r#"moved: Int @override(from: "users", label: "percent(5)")"#), "{}", subgraph.sdl());
    }
}

/// A directive that the schema defines is its own: its definition stays in the text, it is not
/// imported, and says nothing of the version. One that nothing defines is still an error.
#[test]
fn a_directive_of_the_schemas_own() {
    let subgraph = right(|b, query| {
        b.data().directive("tag").location(DirectiveLocation::Object).argument("label", STRING.written());
        b.data().directive("cacheTag").location(DirectiveLocation::Object);
        b.apply(query, [Directive::new("tag").argument("label", "a"), Directive::new("cacheTag"), shareable()]);
        Subgraph::builder()
    });
    assert_eq!(added(&subgraph), adds(0, &["@shareable"], None));
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@shareable"]) {
  query: Query
}

directive @tag(label: String) on OBJECT

directive @cacheTag on OBJECT

type Query @tag(label: "a") @cacheTag @shareable {
  ok: Int!
}"#
    );

    let unknown = |b: &mut SchemaBuilder, query| {
        b.apply(query, [Directive::new("shared"), shareable()]);
        Subgraph::builder()
    };
    assert_eq!(wrong(unknown), ["directive `@shared` is applied to type `Query`, and is not defined"]);
}

/// The two that a subgraph is made with are not free: `@link`, and where there is an entity,
/// `@key`. That is all that is said, whatever else of the federation the schema uses.
#[test]
fn a_link_or_a_key_of_the_schemas_own() {
    fn define(b: &mut SchemaBuilder, name: &str) {
        b.data().directive(name).repeatable().location(DirectiveLocation::Object).argument("fields", STRING.written());
    }
    let of = |name: &str| format!("the schema defines a directive `@{name}` of its own, and a subgraph needs the federation's");
    let entities = || Subgraph::builder().entity::<Posts>("id", id);

    let alone = |b: &mut SchemaBuilder, _| {
        define(b, "link");
        Subgraph::builder()
    };
    assert_eq!(wrong(alone), [of("link")]);
    let with_others = |b: &mut SchemaBuilder, query| {
        define(b, "link");
        b.apply(query, [shareable(), requires_scopes(vec![vec!["a"]]), Directive::new("link").argument("fields", "ok")]);
        entities()
    };
    assert_eq!(wrong(with_others), [of("link")]);
    let both = |b: &mut SchemaBuilder, query| {
        define(b, "key");
        define(b, "link");
        b.apply(query, shareable());
        entities()
    };
    assert_eq!(wrong(both), [of("link"), of("key")]);

    let key = |b: &mut SchemaBuilder, query| {
        define(b, "key");
        b.apply(query, shareable());
        entities()
    };
    assert_eq!(wrong(key), [of("key")]);
    let extension = |b: &mut SchemaBuilder, _| {
        define(b, "key");
        Subgraph::builder().extension("name", |lead| Ok(Lead { name: lead.read("name")? }))
    };
    assert_eq!(wrong(extension), [of("key")]);
    // Nor is one that takes something else told that it has no `fields`.
    let of_another_argument = |b: &mut SchemaBuilder, _| {
        b.data().directive("key").location(DirectiveLocation::Object).argument("name", STRING.written());
        entities()
    };
    assert_eq!(wrong(of_another_argument), [of("key")]);
}

/// Where nothing is found by a key, `@key` is as free as any other name.
#[test]
fn a_key_of_the_schemas_own_without_entities() {
    let subgraph = right(|b, query| {
        b.data().directive("key").location(DirectiveLocation::Object).argument("name", STRING.written());
        b.apply(query, [Directive::new("key").argument("name", "a"), shareable()]);
        Subgraph::builder()
    });
    assert_eq!(added(&subgraph), adds(0, &["@shareable"], None));
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@shareable"]) {
  query: Query
}

directive @key(name: String) on OBJECT

type Query @key(name: "a") @shareable {
  ok: Int!
}"#
    );
    // What it has as its `fields` is its own affair too.
    for fields in ["anything at all", "ok", "}{"] {
        let subgraph = right(|b, query| {
            b.data().directive("key").location(DirectiveLocation::Object).argument("fields", STRING.written());
            b.apply(query, Directive::new("key").argument("fields", fields));
            Subgraph::builder()
        });
        assert!(subgraph.sdl().contains(&format!("type Query @key(fields: {fields:?}) {{")), "{}", subgraph.sdl());
    }
}

/// A link of the schema's own, and `@composeDirective` for what it links, are said of the schema
/// as data, and stand beside the federation's.
#[test]
fn a_second_link() {
    let subgraph = right(|b, query| {
        b.data().directive("owner").location(DirectiveLocation::Object).argument("team", STRING.non_null().written());
        b.apply(query, Directive::new("owner").argument("team", "a"));
        let (link, compose) = (b.data().directive_named("link"), b.data().directive_named("composeDirective"));
        b.data().apply(link).argument("url", "https://example.com/owner/v1.0").argument("import", vec!["@owner"]);
        b.data().apply(compose).argument("name", "@owner");
        Subgraph::builder()
    });
    assert_eq!(added(&subgraph)[1..], adds(1, &["@composeDirective"], None)[1..]);
    assert_eq!(
        subgraph.sdl(),
        r#"schema @link(url: "https://example.com/owner/v1.0", import: ["@owner"]) @composeDirective(name: "@owner") @link(url: "https://specs.apollo.dev/federation/v2.1", import: ["@composeDirective"]) {
  query: Query
}

directive @owner(team: String!) on OBJECT

type Query @owner(team: "a") {
  ok: Int!
}"#
    );
}

/// Every directive, by its function, at every place that it may have, from the derives.
mod everywhere {
    use super::*;

    fn lists() -> Vec<Vec<&'static str>> {
        vec![vec!["a", "b"], vec!["c"]]
    }

    /// Those that may stand on most things.
    fn guarded() -> [Directive; 5] {
        [inaccessible(), tag("x"), authenticated(), requires_scopes(lists()), policy(lists())]
    }

    #[derive(Object)]
    #[graphql(directives = [reference("plain"), external(), shareable(), interface_object(), cost(1), cache_tag("all"), context("a"), context("b")].into_iter().chain(guarded()))]
    pub struct Thing {
        #[graphql(directives = [external(), requires("a { b }"), provides("c"), shareable(), overrides("old").argument("label", "percent(5)")])]
        plain: i32,
        #[graphql(directives = [list_size().argument("assumedSize", 5).argument("slicingArguments", vec!["first"]), cost(-3), cache_tag("one"), cache_tag("two")].into_iter().chain(guarded()))]
        listed: Vec<Level>,
    }

    #[resolvers]
    impl Thing {
        #[graphql(directives = [external(), overrides("old")])]
        fn by(
            &self,
            #[graphql(directives = [from_context("$a { b }"), cost(4), inaccessible(), tag("y"), tag("z")])] first: Option<i32>,
            #[graphql(directives = tag("filter"))] filter: Option<Filter>,
            cents: Option<Cents>,
        ) -> Option<Either> {
            let _ = (first, filter.map(|filter| filter.least), cents.map(|cents| cents.0));
            None
        }

        fn kept(&self) -> Option<Kept> {
            None
        }
    }

    #[derive(Enum, Clone, Copy)]
    #[graphql(directives = guarded().into_iter().chain([cost(5)]))]
    enum Level {
        #[allow(dead_code)]
        #[graphql(directives = [inaccessible(), tag("low")])]
        Low,
    }

    #[derive(InputObject, Clone)]
    #[graphql(directives = [inaccessible(), tag("input")])]
    struct Filter {
        #[graphql(directives = [inaccessible(), tag("least"), cost(6)])]
        least: i32,
    }

    #[derive(Union)]
    #[graphql(directives = [inaccessible(), tag("union"), context("c")])]
    enum Either {
        #[allow(dead_code)]
        Post(Post),
    }

    #[derive(Interface)]
    #[graphql(fields = ["id"], directives = guarded().into_iter().chain([context("d")]))]
    enum Kept {
        #[allow(dead_code)]
        Post(Post),
    }

    #[derive(Scalar, Clone)]
    struct Cents(i32);

    impl ScalarType for Cents {
        const NAME: &'static str = "Cents";

        fn read(value: &Value) -> Result<Cents, String> {
            value.as_i32().map(Cents).ok_or("it is not a whole number".to_owned())
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0.into())
        }
    }

    #[test]
    fn a_directive_at_every_place_that_it_may_have() {
        let subgraph = right(|b, _| {
            b.register::<Thing>();
            let cents = b.register_scalar::<Cents>();
            b.apply(cents, guarded().into_iter().chain([cost(7)]));
            Subgraph::builder()
        });
        let names: Vec<&str> = DIRECTIVES.iter().map(|(name, ..)| *name).filter(|name| *name != "@composeDirective").collect();
        assert_eq!(added(&subgraph), adds(12, &names, None));

        let guarded = r#"@inaccessible @tag(name: "x") @authenticated @requiresScopes(scopes: [["a", "b"], ["c"]]) @policy(policies: [["a", "b"], ["c"]])"#;
        let expected = format!(
            r#"type Query {{
  ok: Int!
}}

type Thing @key(fields: "plain", resolvable: false) @external @shareable @interfaceObject @cost(weight: 1) @cacheTag(format: "all") @context(name: "a") @context(name: "b") {guarded} {{
  plain: Int! @external @requires(fields: "a {{ b }}") @provides(fields: "c") @shareable @override(from: "old", label: "percent(5)")
  listed: [Level!]! @listSize(assumedSize: 5, slicingArguments: ["first"]) @cost(weight: -3) @cacheTag(format: "one") @cacheTag(format: "two") {guarded}
  by(first: Int @fromContext(field: "$a {{ b }}") @cost(weight: 4) @inaccessible @tag(name: "y") @tag(name: "z"), filter: Filter @tag(name: "filter"), cents: Cents): Either @external @override(from: "old")
  kept: Kept
}}

enum Level {guarded} @cost(weight: 5) {{
  LOW @inaccessible @tag(name: "low")
}}

union Either @inaccessible @tag(name: "union") @context(name: "c") = Post

type Post implements Kept {{
  id: ID!
}}

input Filter @inaccessible @tag(name: "input") {{
  least: Int! @inaccessible @tag(name: "least") @cost(weight: 6)
}}

scalar Cents {guarded} @cost(weight: 7)

interface Kept {guarded} @context(name: "d") {{
  id: ID!
}}"#
        );
        assert_eq!(subgraph.sdl().split_once("\n\n").unwrap().1, expected);
    }
}

/// A use is held to the definition: to the places and the arguments that this has, and to one
/// use where it is not to be repeated.
#[test]
fn a_directive_that_is_used_as_it_may_not_be() {
    let misused = |b: &mut SchemaBuilder, query| {
        let node = b.register_interface::<Node>();
        b.apply(node, shareable());
        b.apply(query, [cost(1), cost(2), tag("a").argument("label", "b"), Directive::new("cacheTag")]);
        Subgraph::builder()
    };
    let expected = [
        "directive `@cost` is applied to type `Query` twice, and is not repeatable",
        "directive `@tag` on type `Query` is given `label`, and has no such argument",
        "directive `@cacheTag` on type `Query` lacks its argument `format`, which is required",
        "directive `@shareable` is applied to type `Node`, and is not for INTERFACE",
    ];
    assert_eq!(wrong(misused), expected);
}

// ---- What is refused ---------------------------------------------------------------------

/// What is said of the type `User` with `key`, as the only thing that is wrong: the same of an
/// entity and of a type that is only referred to.
#[track_caller]
fn wrong_key(key: &str) -> String {
    let errors = wrong(|_, _| Subgraph::builder().entity::<Users>(key, id));
    assert_eq!(errors.len(), 1, "{errors:?}");
    let referred = |b: &mut SchemaBuilder, _| {
        let user = b.register::<User>();
        b.apply(user, reference(key));
        Subgraph::builder()
    };
    assert_eq!(wrong(referred), errors);
    errors[0].strip_prefix(&format!("key `{key}` of `User`: ")).unwrap_or_else(|| panic!("{}", errors[0])).to_owned()
}

#[test]
fn a_key_that_is_not_written_as_one() {
    for (key, problem) in [
        ("", "it has no fields"),
        (" ,\n ", "it has no fields"),
        ("id id", "it has `id` twice"),
        ("id name, id", "it has `id` twice"),
        ("team { id id }", "it has `id` twice"),
        ("team { id } team { lead }", "it has `team` twice"),
        ("{ id }", "a `{` stands after the name of a field"),
        ("team { { id } }", "a `{` stands after the name of a field"),
        ("team { id } { id }", "a `{` stands after the name of a field"),
        ("team { }", "there are no fields in a `{ }`"),
        ("id team{lead{}}", "there are no fields in a `{ }`"),
        ("team { id", "a `{` is not closed"),
        ("team {", "a `{` is not closed"),
        ("team { lead { name }", "a `{` is not closed"),
        ("id }", "a `}` ends what no `{` began"),
        ("team { id } }", "a `}` ends what no `{` began"),
        ("}", "a `}` ends what no `{` began"),
        ("1d", "`1d` is not the name of a field"),
        ("the: id", "`the:` is not the name of a field"),
        ("nick(short: true)", "`nick(short:` is not the name of a field"),
        ("... on User { id }", "`...` is not the name of a field"),
        ("$id", "`$id` is not the name of a field"),
        ("idé", "`idé` is not the name of a field"),
        ("@id", "`@id` is not the name of a field"),
        ("id-name", "`id-name` is not the name of a field"),
        // What is a blank for Unicode, and none for the language.
        ("id\u{a0}name", "`id\u{a0}name` is not the name of a field"),
        ("id\u{b}name", "`id\u{b}name` is not the name of a field"),
        ("id\u{c}name", "`id\u{c}name` is not the name of a field"),
        ("id\u{85}name", "`id\u{85}name` is not the name of a field"),
        ("id\u{2028}name", "`id\u{2028}name` is not the name of a field"),
        ("id\u{3000}name", "`id\u{3000}name` is not the name of a field"),
        ("team {\u{2003}id }", "`\u{2003}id` is not the name of a field"),
        ("\u{a0}", "`\u{a0}` is not the name of a field"),
    ] {
        assert_eq!(wrong_key(key), problem, "{key:?}");
    }
}

/// Every way to write a key that is one. It stands in the text as it is written.
#[test]
fn a_key_that_is_written_as_one() {
    for key in [
        "id",
        " id ",
        "id,name",
        "name , id,",
        "id team{id}",
        "team{lead{name}id}id",
        "team\n{\tid\n}",
        "id\rname\r\nteam{id}",
        "\u{feff}id\u{feff}name",
        "team { id lead { name } } id name",
    ] {
        let subgraph = right(|_, _| Subgraph::builder().entity::<Users>(key, id));
        let user = subgraph.schema().definition().type_named("User").unwrap();
        assert_eq!(user.directives().iter().map(|key| key.argument("fields").cloned()).collect::<Vec<_>>(), [Some(Value::from(key))]);
    }
}

#[test]
fn a_key_that_its_type_cannot_have() {
    for (key, problem) in [
        ("email", "`User` has no field `email`"),
        ("ID", "`User` has no field `ID`"),
        ("id __typename", "`User` has no field `__typename`"),
        ("id team { name }", "`Team` has no field `name`"),
        ("nick", "`User.nick` has arguments, and a key has no place for them"),
        ("teams { id }", "`User.teams` is a list, which no key can have"),
        ("teams", "`User.teams` is a list, which no key can have"),
        ("node { id }", "`User.node` is of `Node`, and a key cannot have a field that is one of several types"),
        ("pinned { id }", "`User.pinned` is of `Pinned`, and a key cannot have a field that is one of several types"),
        ("id team", "`User.team` is an object, and the key does not say which of its fields it has"),
        ("team { lead }", "`Team.lead` is an object, and the key does not say which of its fields it has"),
        ("team { lead { id } }", "`Lead` has no field `id`"),
        ("name { id }", "`User.name` is of `String`, which has no fields"),
    ] {
        assert_eq!(wrong_key(key), problem, "{key:?}");
    }
}

/// The order of the fields says nothing, at any depth, and neither does how the keys were said:
/// as an entity, as an extension, by hand or as a reference.
#[test]
fn a_key_that_is_said_twice() {
    for (first, second) in [("id", "id"), ("id name", "name,id"), ("id team { id lead { name } }", "team{lead{name} id} id")] {
        let errors = wrong(|_, _| Subgraph::builder().entity::<Users>(first, id).entity::<Posts>("id", id).entity::<MoreUsers>(second, id));
        assert_eq!(errors, [format!("type `User` has the key `{second}` twice")]);
    }
    // A key within another is a key of its own.
    right(|_, _| Subgraph::builder().entity::<Users>("id", id).entity::<Users>("id name", id).entity::<Users>("team { id }", id).entity::<Users>("team { id lead { name } }", id));

    let post = |post: Representation<'_>| Ok(Post { id: post.read("id")? });
    let twice = ["type `Post` has the key `id` twice"];
    assert_eq!(wrong(|_, _| Subgraph::builder().entity::<Posts>("id", id).extension("id", post)), twice);
    for directive in [reference("id"), Directive::new("key").argument("fields", "id")] {
        for entity in [true, false] {
            let errors = wrong(|b, _| {
                let ty = b.register::<Post>();
                b.apply(ty, directive.clone());
                if entity { Subgraph::builder().entity::<Posts>("id", id) } else { Subgraph::builder().extension("id", post) }
            });
            assert_eq!(errors, twice);
        }
    }
    let referred = |b: &mut SchemaBuilder, _| {
        let post = b.register::<Post>();
        b.apply(post, [reference("id"), reference(" id")]);
        Subgraph::builder()
    };
    assert_eq!(wrong(referred), ["type `Post` has the key ` id` twice"]);
}

/// Of an interface that is found by a key, each object type is found by it too.
#[test]
fn an_interface_whose_types_are_no_entities() {
    let of = |ty: &str| format!("interface `Node` has the key `id`, and `{ty}`, which implements it, is no entity by that key");
    assert_eq!(wrong(|_, _| Subgraph::builder().entity::<Nodes>("id", id)), [of("Post"), of("User")]);
    assert_eq!(wrong(|_, _| Subgraph::builder().entity::<Posts>("id", id).entity::<Nodes>("id", id)), [of("User")]);
    assert_eq!(wrong(|_, _| Subgraph::builder().entity::<Posts>("id", id).entity::<Nodes>("id", id).entity::<Users>("name", id)), [of("User")]);
    // One that is found by another subgraph alone is not found here.
    let referred = |b: &mut SchemaBuilder, _| {
        let user = b.register::<User>();
        b.apply(user, reference("id"));
        Subgraph::builder().entity::<Posts>("id", id).entity::<Nodes>("id", id)
    };
    assert_eq!(wrong(referred), [of("User")]);
}

/// A key applied by hand says that the subgraph answers for the type, and it has to be an entity
/// by that key. One that the type is only referred to by is not held to that.
#[test]
fn a_key_that_no_entity_answers_for() {
    let key = |fields: &str| Directive::new("key").argument("fields", fields);
    let of = |ty: &str, key: &str| format!("type `{ty}` has the key `{key}`, and is no entity by it: it is to be one, or a `reference`");
    let with = |directive: Directive| {
        move |b: &mut SchemaBuilder, _: Type<Object<Query>>| {
            let user = b.register::<User>();
            b.apply(user, directive);
            Subgraph::builder().entity::<Users>("id name", id)
        }
    };
    assert_eq!(wrong(with(key("id"))), [of("User", "id")]);
    assert_eq!(wrong(with(key("id").argument("resolvable", true))), [of("User", "id")]);
    assert_eq!(wrong(with(key("id {"))), ["key `id {` of `User`: a `{` is not closed"]);
    assert_eq!(wrong(with(key("email"))), ["key `email` of `User`: `User` has no field `email`"]);
    right(with(reference("id")));
    let interface = |b: &mut SchemaBuilder, _| {
        let node = b.register_interface::<Node>();
        b.apply(node, key("id"));
        Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id)
    };
    assert_eq!(wrong(interface), [of("Node", "id")]);
}

/// What a subgraph refers to is an object type, and an interface is none. One of another subgraph
/// is an object type here, which says what it is there.
#[test]
fn a_reference_to_an_interface() {
    let interface = "`Node` is an interface, and a `reference` is an object type: to refer to an interface of another subgraph, it has the directive `interface_object` too";
    let referred = |key: &'static str, subgraph: fn() -> SubgraphBuilder| {
        move |b: &mut SchemaBuilder, _: Type<Object<Query>>| {
            let node = b.register_interface::<Node>();
            b.apply(node, reference(key));
            subgraph()
        }
    };
    let objects = || Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id);
    assert_eq!(wrong(referred("id", Subgraph::builder)), [interface]);
    assert_eq!(wrong(referred("id", objects)), [interface]);
    // A key that is wrong in itself is said to be that.
    assert_eq!(wrong(referred("name", objects)), ["key `name` of `Node`: `Node` has no field `name`"]);
    assert_eq!(
        wrong(referred("id", || Subgraph::builder().entity::<Posts>("id", id).entity::<Users>("id", id).entity::<Nodes>("id", id))),
        [interface, "type `Node` has the key `id` twice"]
    );

    #[derive(Object)]
    #[graphql(name = "Media", directives = [reference("id"), interface_object()])]
    struct Media {
        id: Id,
    }
    let subgraph = right(|b, _| {
        b.register::<Media>();
        Subgraph::builder().entity::<Posts>("id", id)
    });
    assert_eq!(added(&subgraph), adds(3, &["@interfaceObject", "@key"], Some("Post")));
    assert!(subgraph.sdl().contains("type Media @key(fields: \"id\", resolvable: false) @interfaceObject {\n  id: ID!\n}"), "{}", subgraph.sdl());
}

#[test]
fn a_query_type_that_is_not_where_queries_start() {
    let elsewhere = |b: &mut SchemaBuilder, _| {
        let start = b.object::<Post>("Start");
        b.field(start, "ok", INT, |_: &Post| 1);
        b.query(start);
        Subgraph::builder()
    };
    assert_eq!(wrong(elsewhere), ["queries start at `Start`, and a subgraph answers at `Query`"]);
}

/// The names that a subgraph has to have are not free.
#[test]
fn a_name_that_a_subgraph_has() {
    let taken = |b: &mut SchemaBuilder, query| {
        b.field(query, "_service", INT, |_: &Query| 1);
        b.scalar("_Any");
        Subgraph::builder().entity::<Posts>("id", id)
    };
    assert_eq!(wrong(taken), ["type `_Any` is defined twice", "field `Query._service` is defined twice"]);
}

/// What is wrong with the keys and the rest of a schema is said together: how keys are written
/// with what is wrong with any schema, and once that is right, all that the keys say.
#[test]
fn several_things_wrong_at_once() {
    let written = |b: &mut SchemaBuilder, query| {
        b.apply(query, Directive::new("shared"));
        Subgraph::builder().entity::<Users>("id {", id).entity::<Posts>("", id).entity::<Nodes>("id id", id)
    };
    let expected = [
        "key `id {` of `User`: a `{` is not closed",
        "key `` of `Post`: it has no fields",
        "key `id id` of `Node`: it has `id` twice",
        "directive `@shared` is applied to type `Query`, and is not defined",
    ];
    assert_eq!(wrong(written), expected);

    let said = |b: &mut SchemaBuilder, query| {
        b.apply(query, Directive::new("key").argument("fields", "ok"));
        let start = b.object::<Post>("Start");
        b.field(start, "ok", INT, |_: &Post| 1);
        b.query(start);
        Subgraph::builder().entity::<Users>("email", id).entity::<Nodes>("id", id).entity::<Users>("team", id).entity::<Users>("email", id)
    };
    let expected = [
        "type `Query` has the key `ok`, and is no entity by it: it is to be one, or a `reference`",
        "key `email` of `User`: `User` has no field `email`",
        "key `team` of `User`: `User.team` is an object, and the key does not say which of its fields it has",
        "key `email` of `User`: `User` has no field `email`",
        "interface `Node` has the key `id`, and `User`, which implements it, is no entity by that key",
        "interface `Node` has the key `id`, and `Post`, which implements it, is no entity by that key",
        "queries start at `Start`, and a subgraph answers at `Query`",
    ];
    assert_eq!(wrong(said), expected);
}
