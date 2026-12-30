//! Introspection: what a schema answers of itself through a kernel map that was given nothing
//! for it.
//!
//! What is expected of small schemas is written out by hand, from the specification. The
//! query that tools send is held against the readers of the schema, for a schema that has
//! everything and for random ones.

mod common;
mod introspection_kit;
mod plan_kit;
// Only its JSON is used here.
#[allow(unused_imports)]
mod reference;

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use common::cases;
use gather_engine::{Budget as Points, Context, Cut, Request};
use gather_plan::*;
use gather_schema::{Schema, Value};
use gather_syntax::{Location, OperationType};
use introspection_kit::*;
use plan_kit::*;
use reference::Json;

// ---- Helpers ----------------------------------------------------------------------------

/// `text`, with the variables that `json` gives, is answered with `expected`, and nothing
/// fails. The order of keys and of items counts.
#[track_caller]
fn answers_with(kit: &Kit, text: &str, json: &str, expected: &str) {
    let answer = Json::read(&kit.data(text, json));
    if let Some(difference) = difference(&answer, &Json::read(expected)) {
        panic!("{difference}\nin the answer to\n{text}\nwith {json}");
    }
}

#[track_caller]
fn answers(kit: &Kit, text: &str, expected: &str) {
    answers_with(kit, text, "{}", expected);
}

/// `selected` of the type `name` is `expected`.
#[track_caller]
fn describes(kit: &Kit, name: &str, selected: &str, expected: &str) {
    answers(kit, &format!("{{ __type(name: \"{name}\") {{ {selected} }} }}"), &format!("{{\"__type\": {expected}}}"));
}

/// `text` is answered with `data`, and with `errors`, each as its message and its path.
#[track_caller]
fn fails(kit: &Kit, text: &str, json: &str, data: &str, errors: &[&str]) {
    let answered = kit.answer(text, json);
    assert_eq!(answered.data, data, "for\n{text}");
    assert_eq!(answered.errors, errors, "for\n{text}");
}

/// The names in a list of objects that have a name.
#[track_caller]
fn names(list: &Json) -> Vec<&str> {
    let Json::List(items) = list else { panic!("{list} is not a list") };
    items
        .iter()
        .map(|item| match member(item, "name") {
            Json::String(name) => &**name,
            other => panic!("{other} is not a name"),
        })
        .collect()
}

#[track_caller]
fn member<'a>(object: &'a Json, key: &str) -> &'a Json {
    let Json::Object(members) = object else { panic!("{object} is not an object") };
    members.iter().find(|(known, _)| known == key).map(|(_, value)| value).unwrap_or_else(|| panic!("no `{key}` in {object}"))
}

// ---- Schemas ----------------------------------------------------------------------------

/// Every kind of type, small enough to write out what each of them is.
static KINDS: LazyLock<Kit> = LazyLock::new(|| {
    Kit::new(
        r#"
        type Query implements Named { name: String self: Query thing: Thing day: Day date: Date count(by: Filter, key: Key): Int }
        type Plain { a: Int }
        interface Node { id: ID! }
        interface Named { name: String }
        interface Entity implements Named & Node { name: String id: ID! }
        interface Lonely { a: Int }
        type User implements Entity & Node & Named { id: ID! name: String }
        type Dog implements Named { name: String }
        union Thing = User | Plain | Dog
        enum Day { MON TUE }
        scalar Date @specifiedBy(url: "https://example.com/date")
        scalar Blob
        input Filter { text: String limit: Int = 3 }
        input Key @oneOf { id: ID name: String }
        "#,
    )
});

/// A schema that has everything: roots under names of their own, a description of everything,
/// defaults of every kind of value, every way to be deprecated, and directives at every
/// location.
const EVERYTHING: &str = r#"
"""
The "books" of a library: C:\shelves	and more.

  Indented, é, 本 and 🎈.
"""
schema @note { query: Reader mutation: Writer subscription: Listener }

"What readers ask"
type Reader implements Node & Named {
    "The \"id\"\\\n\u0001"
    id: ID!
    name(
        "How long"
        most: Int = -7
        least: Int @deprecated
    ): String
    """
    Books, by filter
    """
    books(
        "Which"
        filter: Filter! = { text: "a \"b\" \\ \n é 🎈", days: [MON, TUE], near: { x: 1.50, y: -2e3 }, not: null }
        after: String = "" @deprecated(reason: "Use \"filter\".\nReally.")
        by: Key = { id: 12 }
        sizes: [[Int!]!] = [[1, 2], []]
        one: [Int] = 3
        nothing: Filter = null
        sure: Boolean! = true
        any: Json = { a: [1, B, "c", null, { d: 99999999999999999999 }] }
        day: Day = TUE
        rate: Float = 6.02e23
        id: ID = "x"
        long: String = """
            Two
              lines
        """
    ): [[Book!]!]!
    old: Int @deprecated
    older: Int @deprecated(reason: "")
    result: Result
}
"What writers do"
type Writer { add(book: BookInput!): Book }
type Listener { added: Book }
"Has an id"
interface Node { "An id" id: ID! }
interface Named implements Node { id: ID! name(most: Int = 1, least: Int): String }
type Book implements Node { id: ID! title: String! }
"One of them"
union Result = Book | Reader
"A day"
enum Day { "First" MON TUE @deprecated WED @deprecated(reason: "Never \\ again") }
scalar Json
"Text of a date"
scalar Date @specifiedBy(url: "https://example.com/date?a=\"b\"")
"What to look for"
input Filter {
    "Some text"
    text: String = "t"
    days: [Day!]! = [MON]
    near: Point
    not: Filter
    old: Int = 1 @deprecated
    since: Date @deprecated(reason: "No dates")
}
input Point { x: Float! y: Float! = 0 }
input Key @oneOf { id: ID name: String @deprecated }
input BookInput { title: String! key: Key }

directive @note on SCHEMA
"Everywhere"
directive @everywhere("A text" text: String! = "é\t", old: [Point!] = [{ x: 1 }] @deprecated(reason: "Old")) repeatable on
    | QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
    | SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE
    | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION
directive @gone @deprecated on FIELD
directive @leaving(a: Int) @deprecated(reason: "Use `@note`") repeatable on FIELD | OBJECT
"#;

/// The query that tools send to read a schema, with everything there is to ask for.
const TOOLS: &str = "
query IntrospectionQuery {
  __schema {
    description
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives(includeDeprecated: true) {
      name
      description
      isRepeatable
      locations
      args(includeDeprecated: true) { ...InputValue }
      isDeprecated
      deprecationReason
    }
  }
}

fragment FullType on __Type {
  kind
  name
  description
  specifiedByURL
  isOneOf
  fields(includeDeprecated: true) {
    name
    description
    args(includeDeprecated: true) { ...InputValue }
    type { ...TypeRef }
    isDeprecated
    deprecationReason
  }
  inputFields(includeDeprecated: true) { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) {
    name
    description
    isDeprecated
    deprecationReason
  }
  possibleTypes { ...TypeRef }
}

fragment InputValue on __InputValue {
  name
  description
  type { ...TypeRef }
  defaultValue
  isDeprecated
  deprecationReason
}

fragment TypeRef on __Type {
  kind
  name
  ofType {
    kind
    name
    ofType {
      kind
      name
      ofType {
        kind
        name
        ofType {
          kind
          name
          ofType {
            kind
            name
            ofType {
              kind
              name
              ofType {
                kind
                name
                ofType {
                  kind
                  name
                  ofType {
                    kind
                    name
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}
";

// ---- __Schema ---------------------------------------------------------------------------

#[test]
fn the_roots_of_a_schema() {
    let roots = "{ __schema { queryType { name kind } mutationType { name kind } subscriptionType { name kind } } }";
    answers(
        &Kit::new(EVERYTHING),
        roots,
        r#"{"__schema": {
            "queryType": {"name": "Reader", "kind": "OBJECT"},
            "mutationType": {"name": "Writer", "kind": "OBJECT"},
            "subscriptionType": {"name": "Listener", "kind": "OBJECT"}
        }}"#,
    );
    answers(&KINDS, roots, r#"{"__schema": {"queryType": {"name": "Query", "kind": "OBJECT"}, "mutationType": null, "subscriptionType": null}}"#);
    // One of the two that need not be there, and a type that only has the name of the other.
    let kit = Kit::new("schema { query: Q subscription: S } type Q { a: Int } type S { a: Int } type Mutation { a: Int }");
    answers(&kit, "{ __schema { mutationType { name } subscriptionType { name } } }", r#"{"__schema": {"mutationType": null, "subscriptionType": {"name": "S"}}}"#);
}

/// Descriptions come through JSON as they are, whatever is in them.
#[test]
fn the_description_of_a_schema() {
    answers(&KINDS, "{ __schema { description } }", r#"{"__schema": {"description": null}}"#);
    assert_eq!(
        Kit::new(EVERYTHING).data("{ __schema { description } }", "{}"),
        "{\"__schema\":{\"description\":\"The \\\"books\\\" of a library: C:\\\\shelves\\tand more.\\n\\n  Indented, é, 本 and 🎈.\"}}"
    );
}

/// Every type is listed once: the schema's own, whether or not anything refers to them, the
/// built-in scalars that something refers to, and the types of introspection.
#[test]
fn the_types_of_a_schema() {
    let answer = Json::read(&KINDS.data("{ __schema { types { name } } }", "{}"));
    let mut listed = names(member(member(&answer, "__schema"), "types"));
    let own = ["Query", "Plain", "Node", "Named", "Entity", "Lonely", "User", "Dog", "Thing", "Day", "Date", "Blob", "Filter", "Key"];
    // The schema's own are in the order in which it has them.
    let mut in_order = listed.clone();
    in_order.retain(|name| own.contains(name));
    let theirs: Vec<&str> = KINDS.schema.types().iter().map(|ty| ty.name()).filter(|name| own.contains(name)).collect();
    assert_eq!(in_order, theirs);
    let built_in = ["String", "Int", "Boolean", "ID"];
    let introspection = ["__Schema", "__Type", "__TypeKind", "__Field", "__InputValue", "__EnumValue", "__Directive", "__DirectiveLocation"];
    let mut expected = [&own[..], &built_in, &introspection].concat();
    expected.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, expected);
}

/// A built-in scalar is a type of the schema only if something refers to it: a field, an
/// argument or an input field. The types of introspection refer to `String` and `Boolean`.
#[test]
fn built_in_scalars_that_nothing_refers_to() {
    // The types of `schema` that are built-in scalars are `String`, `Boolean` and `more`,
    // both in the list of all types and by their names.
    #[track_caller]
    fn has(schema: &str, more: &[&str]) {
        let kit = Kit::new(schema);
        let answer = Json::read(&kit.data("{ __schema { types { name } } }", "{}"));
        let listed = names(member(member(&answer, "__schema"), "types"));
        for name in ["String", "Int", "Float", "Boolean", "ID"] {
            let there = usize::from(["String", "Boolean"].contains(&name) || more.contains(&name));
            assert_eq!(listed.iter().filter(|listed| **listed == name).count(), there, "`{name}` in the types of\n{schema}");
            let expected = if there == 1 { format!(r#"{{"kind": "SCALAR", "name": "{name}"}}"#) } else { "null".to_owned() };
            describes(&kit, name, "kind name", &expected);
            answers_with(&kit, "query ($name: String!) { __type(name: $name) { kind name } }", &format!(r#"{{"name": "{name}"}}"#), &format!(r#"{{"__type": {expected}}}"#));
        }
    }
    has("type Query { a: Query }", &[]);
    // A type that nothing refers to is there all the same if it is the schema's own.
    describes(&Kit::new("type Query { a: Query } scalar Own"), "Own", "kind name", r#"{"kind": "SCALAR", "name": "Own"}"#);
    for name in ["Int", "Float", "ID"] {
        for ty in ["T", "T!", "[T]", "[[T!]!]"].map(|ty| ty.replace('T', name)) {
            for schema in [
                format!("type Query {{ a: {ty} }}"),
                format!("type Query {{ a: Query }} interface I {{ a: {ty} }}"),
                format!("type Query {{ a(b: {ty}): Query }}"),
                format!("type Query {{ a: Query }} interface I {{ a(b: {ty}): Query }}"),
                format!("type Query {{ a: Query }} directive @d(b: {ty}) on FIELD"),
                format!("type Query {{ a: Query }} input In {{ b: {ty} }}"),
            ] {
                has(&schema, &[name]);
            }
        }
        // What is deprecated is still in the schema.
        has(&format!("type Query {{ a: Query b: {name} @deprecated }}"), &[name]);
    }
    has("type Query { a(b: ID): Int } input In { c: Float }", &["Int", "Float", "ID"]);
}

/// The directives of the specification are listed with the schema's own.
#[test]
fn the_directives_of_a_schema() {
    let kit = Kit::new("type Query { a: Int } directive @b on FIELD directive @a on FIELD");
    let answer = Json::read(&kit.data("{ __schema { directives { name } } }", "{}"));
    assert_eq!(names(member(member(&answer, "__schema"), "directives")), ["include", "skip", "deprecated", "specifiedBy", "oneOf", "b", "a"]);
}

// ---- __Type -----------------------------------------------------------------------------

/// Every field of `__Type` that says something of the kind of a type.
const OF_A_TYPE: &str = "kind name specifiedByURL fields { name } interfaces { name } possibleTypes { name } enumValues { name } inputFields { name } ofType { name } isOneOf";

/// What each field of `__Type` is for each kind of type: a list where the specification asks
/// for one, though it may be empty, and null everywhere else.
#[test]
fn every_kind_of_type() {
    let nothing = r#""specifiedByURL": null, "fields": null, "interfaces": null, "possibleTypes": null, "enumValues": null, "inputFields": null, "ofType": null, "isOneOf": null"#;
    // `nothing` with some of it said, each as the key and its value.
    let of = |kind: &str, name: &str, said: &[(&str, &str)]| {
        let mut rest = nothing.to_owned();
        for (key, value) in said {
            let empty = format!("\"{key}\": null");
            assert!(rest.contains(&empty), "{key}");
            rest = rest.replace(&empty, &format!("\"{key}\": {value}"));
        }
        describes(&KINDS, name, OF_A_TYPE, &format!(r#"{{"kind": "{kind}", "name": "{name}", {rest}}}"#));
    };
    for name in ["String", "Int", "Boolean", "ID", "Blob"] {
        of("SCALAR", name, &[]);
    }
    of("SCALAR", "Date", &[("specifiedByURL", r#""https://example.com/date""#)]);
    of("OBJECT", "Plain", &[("fields", r#"[{"name": "a"}]"#), ("interfaces", "[]")]);
    of("OBJECT", "Dog", &[("fields", r#"[{"name": "name"}]"#), ("interfaces", r#"[{"name": "Named"}]"#)]);
    of(
        "OBJECT",
        "User",
        &[("fields", r#"[{"name": "id"}, {"name": "name"}]"#), ("interfaces", r#"[{"name": "Entity"}, {"name": "Node"}, {"name": "Named"}]"#)],
    );
    of("INTERFACE", "Lonely", &[("fields", r#"[{"name": "a"}]"#), ("interfaces", "[]"), ("possibleTypes", "[]")]);
    // An interface that implements an interface is not one of its possible types.
    of("INTERFACE", "Node", &[("fields", r#"[{"name": "id"}]"#), ("interfaces", "[]"), ("possibleTypes", r#"[{"name": "User"}]"#)]);
    of(
        "INTERFACE",
        "Named",
        &[("fields", r#"[{"name": "name"}]"#), ("interfaces", "[]"), ("possibleTypes", r#"[{"name": "Query"}, {"name": "User"}, {"name": "Dog"}]"#)],
    );
    of(
        "INTERFACE",
        "Entity",
        &[
            ("fields", r#"[{"name": "name"}, {"name": "id"}]"#),
            ("interfaces", r#"[{"name": "Named"}, {"name": "Node"}]"#),
            ("possibleTypes", r#"[{"name": "User"}]"#),
        ],
    );
    of("UNION", "Thing", &[("possibleTypes", r#"[{"name": "User"}, {"name": "Plain"}, {"name": "Dog"}]"#)]);
    of("ENUM", "Day", &[("enumValues", r#"[{"name": "MON"}, {"name": "TUE"}]"#)]);
    of("INPUT_OBJECT", "Filter", &[("inputFields", r#"[{"name": "text"}, {"name": "limit"}]"#), ("isOneOf", "false")]);
    of("INPUT_OBJECT", "Key", &[("inputFields", r#"[{"name": "id"}, {"name": "name"}]"#), ("isOneOf", "true")]);
}

/// A list and a type that is not null say what they wrap, and nothing of what that is
/// described with.
#[test]
fn every_field_of_a_wrapper() {
    let kit = Kit::new(
        r#"
        "An object" type Query implements I { a: Int }
        "An interface" interface I { a: Int }
        "A union" union U = Query
        "An enum" enum E { A }
        "A scalar" scalar S @specifiedBy(url: "https://example.com")
        "An input object" input Key @oneOf { a: Int }
        type Lists { a: [Query] b: [I] c: [U] d: [E] e: [S] }
        type Sure { a: Query! b: I! c: U! d: E! e: S! }
        input ListInputs { a: [Key] }
        input SureInputs { a: Key! }
        "#,
    );
    let selected = "type { kind name description specifiedByURL fields { name } interfaces { name } possibleTypes { name } enumValues { name } inputFields { name } isOneOf ofType { name description } }";
    let wrapper = |kind: &str, name: &str, description: &str| {
        format!(
            r#"{{"type": {{"kind": "{kind}", "name": null, "description": null, "specifiedByURL": null, "fields": null, "interfaces": null, "possibleTypes": null,
                "enumValues": null, "inputFields": null, "isOneOf": null, "ofType": {{"name": "{name}", "description": "{description}"}}}}}}"#
        )
    };
    for (kind, outputs, inputs) in [("LIST", "Lists", "ListInputs"), ("NON_NULL", "Sure", "SureInputs")] {
        let all = [("Query", "An object"), ("I", "An interface"), ("U", "A union"), ("E", "An enum"), ("S", "A scalar")].map(|(name, description)| wrapper(kind, name, description));
        describes(&kit, outputs, &format!("fields {{ {selected} }}"), &format!(r#"{{"fields": [{}]}}"#, all.join(", ")));
        describes(&kit, inputs, &format!("inputFields {{ {selected} }}"), &format!(r#"{{"inputFields": [{}]}}"#, wrapper(kind, "Key", "An input object")));
    }
}

/// `ofType` leads through every combination of up to three lists, null and not null, to the
/// named type: for a field, an argument, an input field and an argument of a directive, each
/// with a type that comes up nowhere else.
#[test]
fn every_combination_of_wrappers() {
    let mut wrapped = vec!["T".to_owned(), "T!".to_owned()];
    let mut last = wrapped.clone();
    for _ in 0..3 {
        last = last.iter().flat_map(|ty| [format!("[{ty}]"), format!("[{ty}]!")]).collect();
        wrapped.extend(last.iter().cloned());
    }
    assert_eq!(wrapped.len(), 30);
    let each = |named: &str, before: &str| -> String { wrapped.iter().enumerate().map(|(at, ty)| format!("{before}{at}: {} ", ty.replace('T', named))).collect() };
    let kit = Kit::new(&format!(
        "type Query {{ {} take({}): Int }} input In {{ {} a: Int }} directive @d({}) on FIELD
        type Leaf {{ a: Int }} enum One {{ A }} enum Two {{ A }} enum Three {{ A }}",
        each("Leaf", "f"),
        each("One", "a"),
        // An input field that is not null is fine, as nothing here gives a value.
        each("Two", "i"),
        each("Three", "d"),
    ));
    let nested = format!("{}{}", "kind name ofType { ".repeat(7), "kind name".to_owned() + &" }".repeat(7));
    let expected = |named: &str, key: &str| {
        let types: Vec<String> = wrapped.iter().map(|ty| format!("{{{key}: {}}}", json(&chain(&kit.schema, &ty.replace('T', named), 7)))).collect();
        types.join(", ")
    };
    let more = |named: &str| format!(r#"{{"type": {}}}"#, json(&chain(&kit.schema, named, 7)));
    let of = |named: &str| expected(named, "\"type\"");
    answers(&kit, &format!("{{ __type(name: \"Query\") {{ fields {{ type {{ {nested} }} }} }} }}"), &format!(r#"{{"__type": {{"fields": [{}, {}]}}}}"#, of("Leaf"), more("Int")));
    answers(&kit, &format!("{{ __type(name: \"In\") {{ inputFields {{ type {{ {nested} }} }} }} }}"), &format!(r#"{{"__type": {{"inputFields": [{}, {}]}}}}"#, of("Two"), more("Int")));
    let answer = Json::read(&kit.data(&format!("{{ __type(name: \"Query\") {{ fields {{ args {{ type {{ {nested} }} }} }} }} }}"), "{}"));
    let Json::List(fields) = member(member(&answer, "__type"), "fields") else { panic!("{answer}") };
    assert_eq!(fields[30], Json::read(&format!(r#"{{"args": [{}]}}"#, of("One"))));
    let answer = Json::read(&kit.data(&format!("{{ __schema {{ directives {{ args {{ type {{ {nested} }} }} }} }} }}"), "{}"));
    let Json::List(directives) = member(member(&answer, "__schema"), "directives") else { panic!("{answer}") };
    assert_eq!(directives[5], Json::read(&format!(r#"{{"args": [{}]}}"#, of("Three"))));
    // One of them, by hand.
    let kit = Kit::new("type Query { a: [[Int!]]! }");
    describes(
        &kit,
        "Query",
        "fields { type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { name } } } } } } }",
        r#"{"fields": [{"type": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "LIST", "name": null, "ofType": {"kind": "LIST", "name": null,
            "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "SCALAR", "name": "Int", "ofType": null}}}}}}]}"#,
    );
}

/// A [`Json`] of nothing but objects, texts without escapes and nulls, as text.
fn json(value: &Json) -> String {
    value.to_string()
}

/// A field with more lists than an operation can select is described like any other.
#[test]
fn more_wrappers_than_a_plan_takes() {
    let written = format!("{}Int!{}", "[".repeat(20), "]!".repeat(20));
    let kit = Kit::new(&format!("type Query {{ deep: {written} }}"));
    let nested = format!("{}kind name{}", "kind name ofType { ".repeat(41), " }".repeat(41));
    describes(&kit, "Query", &format!("fields {{ type {{ {nested} }} }}"), &format!(r#"{{"fields": [{{"type": {}}}]}}"#, json(&chain(&kit.schema, &written, 41))));
}

/// Interfaces, members and possible types are types like any other, to be asked further.
#[test]
fn from_type_to_type() {
    describes(
        &KINDS,
        "Thing",
        "possibleTypes { name interfaces { kind possibleTypes { name } } ofType { name } }",
        r#"{"possibleTypes": [
            {"name": "User", "interfaces": [
                {"kind": "INTERFACE", "possibleTypes": [{"name": "User"}]},
                {"kind": "INTERFACE", "possibleTypes": [{"name": "User"}]},
                {"kind": "INTERFACE", "possibleTypes": [{"name": "Query"}, {"name": "User"}, {"name": "Dog"}]}
            ], "ofType": null},
            {"name": "Plain", "interfaces": [], "ofType": null},
            {"name": "Dog", "interfaces": [{"kind": "INTERFACE", "possibleTypes": [{"name": "Query"}, {"name": "User"}, {"name": "Dog"}]}], "ofType": null}
        ]}"#,
    );
}

// ---- __type(name:) ----------------------------------------------------------------------

#[test]
fn a_type_by_its_name() {
    let by_name = "query ($name: String!) { __type(name: $name) { name kind } }";
    for (name, kind) in [
        ("Query", "OBJECT"),
        ("Named", "INTERFACE"),
        ("Thing", "UNION"),
        ("Day", "ENUM"),
        ("Filter", "INPUT_OBJECT"),
        ("Date", "SCALAR"),
        ("String", "SCALAR"),
        ("ID", "SCALAR"),
        ("__Schema", "OBJECT"),
        ("__Type", "OBJECT"),
        ("__TypeKind", "ENUM"),
        ("__DirectiveLocation", "ENUM"),
    ] {
        let expected = format!(r#"{{"name": "{name}", "kind": "{kind}"}}"#);
        describes(&KINDS, name, "name kind", &expected);
        answers_with(&KINDS, by_name, &format!(r#"{{"name": "{name}"}}"#), &format!(r#"{{"__type": {expected}}}"#));
    }
    // Only the name of a named type is the name of a type, letter by letter.
    for name in ["", "Nope", "query", " Query", "Query!", "[Query]", "String!", "[String]", "name", "@skip", "skip", "LIST"] {
        describes(&KINDS, name, "name kind", "null");
        answers_with(&KINDS, by_name, &format!(r#"{{"name": "{name}"}}"#), r#"{"__type": null}"#);
    }
}

/// A variable of a type that may be null can stand for the name where it has a default. If it
/// is null all the same, the field fails, and only that field.
#[test]
fn a_name_that_is_null() {
    let text = "query ($name: String = \"Day\") { a: __type(name: $name) { name } b: __type(name: \"Date\") { name } }";
    answers(&KINDS, text, r#"{"a": {"name": "Day"}, "b": {"name": "Date"}}"#);
    answers_with(&KINDS, text, r#"{"name": "Blob"}"#, r#"{"a": {"name": "Blob"}, "b": {"name": "Date"}}"#);
    fails(
        &KINDS,
        text,
        r#"{"name": null}"#,
        r#"{"a":null,"b":{"name":"Date"}}"#,
        &[r#"argument `name`: variable `$name` is null, and `String!` cannot be null at ["a"]"#],
    );
}

/// The types of introspection are types of the schema, and describe themselves.
#[test]
fn introspection_of_introspection() {
    describes(
        &KINDS,
        "__Type",
        "kind name interfaces { name } fields(includeDeprecated: true) { name args { name defaultValue type { kind ofType { name } } } type { kind name ofType { kind name ofType { kind name } } } }",
        r#"{"kind": "OBJECT", "name": "__Type", "interfaces": [], "fields": [
            {"name": "kind", "args": [], "type": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "ENUM", "name": "__TypeKind", "ofType": null}}},
            {"name": "name", "args": [], "type": {"kind": "SCALAR", "name": "String", "ofType": null}},
            {"name": "description", "args": [], "type": {"kind": "SCALAR", "name": "String", "ofType": null}},
            {"name": "specifiedByURL", "args": [], "type": {"kind": "SCALAR", "name": "String", "ofType": null}},
            {"name": "fields", "args": [{"name": "includeDeprecated", "defaultValue": "false", "type": {"kind": "NON_NULL", "ofType": {"name": "Boolean"}}}],
                "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "__Field"}}}},
            {"name": "interfaces", "args": [], "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "__Type"}}}},
            {"name": "possibleTypes", "args": [], "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "__Type"}}}},
            {"name": "enumValues", "args": [{"name": "includeDeprecated", "defaultValue": "false", "type": {"kind": "NON_NULL", "ofType": {"name": "Boolean"}}}],
                "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "__EnumValue"}}}},
            {"name": "inputFields", "args": [{"name": "includeDeprecated", "defaultValue": "false", "type": {"kind": "NON_NULL", "ofType": {"name": "Boolean"}}}],
                "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "__InputValue"}}}},
            {"name": "ofType", "args": [], "type": {"kind": "OBJECT", "name": "__Type", "ofType": null}},
            {"name": "isOneOf", "args": [], "type": {"kind": "SCALAR", "name": "Boolean", "ofType": null}}
        ]}"#,
    );
    describes(
        &KINDS,
        "__TypeKind",
        "enumValues { name }",
        r#"{"enumValues": [{"name": "SCALAR"}, {"name": "OBJECT"}, {"name": "INTERFACE"}, {"name": "UNION"}, {"name": "ENUM"}, {"name": "INPUT_OBJECT"}, {"name": "LIST"}, {"name": "NON_NULL"}]}"#,
    );
    // The fields a query starts into introspection with are in no list.
    describes(
        &KINDS,
        "Query",
        "fields(includeDeprecated: true) { name }",
        r#"{"fields": [{"name": "name"}, {"name": "self"}, {"name": "thing"}, {"name": "day"}, {"name": "date"}, {"name": "count"}]}"#,
    );
}

// ---- Fields, arguments, values and directives -------------------------------------------

#[test]
fn every_field_of_a_field() {
    let kit = Kit::new(
        r#"
        type Query {
            "Says \"a\""
            a("How many" n: Int = 1, all: [Boolean!]!): [Query]
            """
            Two
            lines
            """
            b: Int! @deprecated
            c: Int @deprecated(reason: "Use \"a\"")
            d: Int @deprecated(reason: "")
        }
        interface I { "Of an interface" a(n: Int): I @deprecated(reason: "Not here") }
        "#,
    );
    let selected = "fields(includeDeprecated: true) { name description args { name } type { kind name } isDeprecated deprecationReason }";
    describes(
        &kit,
        "Query",
        selected,
        r#"{"fields": [
            {"name": "a", "description": "Says \"a\"", "args": [{"name": "n"}, {"name": "all"}], "type": {"kind": "LIST", "name": null}, "isDeprecated": false, "deprecationReason": null},
            {"name": "b", "description": "Two\nlines", "args": [], "type": {"kind": "NON_NULL", "name": null}, "isDeprecated": true, "deprecationReason": "No longer supported"},
            {"name": "c", "description": null, "args": [], "type": {"kind": "SCALAR", "name": "Int"}, "isDeprecated": true, "deprecationReason": "Use \"a\""},
            {"name": "d", "description": null, "args": [], "type": {"kind": "SCALAR", "name": "Int"}, "isDeprecated": true, "deprecationReason": ""}
        ]}"#,
    );
    describes(
        &kit,
        "I",
        selected,
        r#"{"fields": [{"name": "a", "description": "Of an interface", "args": [{"name": "n"}], "type": {"kind": "INTERFACE", "name": "I"}, "isDeprecated": true, "deprecationReason": "Not here"}]}"#,
    );
}

/// An argument of a field, an argument of a directive and a field of an input object are all
/// described the same way.
#[test]
fn every_field_of_an_input_value() {
    let inputs = r#""The \"first\"" a: Int! b: [In] = [{ c: 2 }] c: Int = 3 @deprecated d: ID @deprecated(reason: "Gone\\")"#;
    let kit = Kit::new(&format!("type Query {{ f({inputs}): Int }} input In {{ {} }} directive @d({inputs}) on FIELD", inputs.replace("a: Int!", "a: Int! = 0").replace("[{ c: 2 }]", "null")));
    let selected = "name description type { kind name } defaultValue isDeprecated deprecationReason";
    let expected = r#"[
        {"name": "a", "description": "The \"first\"", "type": {"kind": "NON_NULL", "name": null}, "defaultValue": null, "isDeprecated": false, "deprecationReason": null},
        {"name": "b", "description": null, "type": {"kind": "LIST", "name": null}, "defaultValue": "[{c: 2}]", "isDeprecated": false, "deprecationReason": null},
        {"name": "c", "description": null, "type": {"kind": "SCALAR", "name": "Int"}, "defaultValue": "3", "isDeprecated": true, "deprecationReason": "No longer supported"},
        {"name": "d", "description": null, "type": {"kind": "SCALAR", "name": "ID"}, "defaultValue": null, "isDeprecated": true, "deprecationReason": "Gone\\"}
    ]"#;
    describes(&kit, "Query", &format!("fields {{ args(includeDeprecated: true) {{ {selected} }} }}"), &format!(r#"{{"fields": [{{"args": {expected}}}]}}"#));
    let answer = Json::read(&kit.data(&format!("{{ __schema {{ directives {{ args(includeDeprecated: true) {{ {selected} }} }} }} }}"), "{}"));
    let Json::List(directives) = member(member(&answer, "__schema"), "directives") else { panic!("{answer}") };
    assert_eq!(member(&directives[5], "args"), &Json::read(expected));
    // A default of null is a default, and is written.
    let expected = expected.replacen(r#""defaultValue": null"#, r#""defaultValue": "0""#, 1).replace(r#""[{c: 2}]""#, r#""null""#);
    describes(&kit, "In", &format!("inputFields(includeDeprecated: true) {{ {selected} }}"), &format!(r#"{{"inputFields": {expected}}}"#));
}

#[test]
fn every_field_of_an_enum_value() {
    let kit = Kit::new(r#"type Query { e: E } enum E { "The \"first\"" A B @deprecated """Third""" C @deprecated(reason: "Use\nA") }"#);
    describes(
        &kit,
        "E",
        "enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }",
        r#"{"enumValues": [
            {"name": "A", "description": "The \"first\"", "isDeprecated": false, "deprecationReason": null},
            {"name": "B", "description": null, "isDeprecated": true, "deprecationReason": "No longer supported"},
            {"name": "C", "description": "Third", "isDeprecated": true, "deprecationReason": "Use\nA"}
        ]}"#,
    );
}

/// Locations come in the order in which the specification lists them, however the definition
/// has them.
#[test]
fn every_field_of_a_directive() {
    let kit = Kit::new(
        r#"
        type Query { a: Int }
        "Marks \\ it"
        directive @mark(n: Int) repeatable on SCHEMA | FIELD | QUERY
        directive @old @deprecated on DIRECTIVE_DEFINITION
        directive @older @deprecated(reason: "Use `@mark`") repeatable on INPUT_FIELD_DEFINITION
        "#,
    );
    let answer = kit.data("{ __schema { directives(includeDeprecated: true) { name description isRepeatable locations args { name } isDeprecated deprecationReason } } }", "{}");
    let expected = r#"{"__schema": {"directives": [
        {"name": "include", "description": null, "isRepeatable": false, "locations": ["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"], "args": [{"name": "if"}], "isDeprecated": false, "deprecationReason": null},
        {"name": "skip", "description": null, "isRepeatable": false, "locations": ["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"], "args": [{"name": "if"}], "isDeprecated": false, "deprecationReason": null},
        {"name": "deprecated", "description": null, "isRepeatable": false,
            "locations": ["FIELD_DEFINITION", "ARGUMENT_DEFINITION", "ENUM_VALUE", "INPUT_FIELD_DEFINITION", "DIRECTIVE_DEFINITION"], "args": [{"name": "reason"}], "isDeprecated": false, "deprecationReason": null},
        {"name": "specifiedBy", "description": null, "isRepeatable": false, "locations": ["SCALAR"], "args": [{"name": "url"}], "isDeprecated": false, "deprecationReason": null},
        {"name": "oneOf", "description": null, "isRepeatable": false, "locations": ["INPUT_OBJECT"], "args": [], "isDeprecated": false, "deprecationReason": null},
        {"name": "mark", "description": "Marks \\ it", "isRepeatable": true, "locations": ["QUERY", "FIELD", "SCHEMA"], "args": [{"name": "n"}], "isDeprecated": false, "deprecationReason": null},
        {"name": "old", "description": null, "isRepeatable": false, "locations": ["DIRECTIVE_DEFINITION"], "args": [], "isDeprecated": true, "deprecationReason": "No longer supported"},
        {"name": "older", "description": null, "isRepeatable": true, "locations": ["INPUT_FIELD_DEFINITION"], "args": [], "isDeprecated": true, "deprecationReason": "Use `@mark`"}
    ]}}"#;
    if let Some(difference) = difference(&Json::read(&answer), &Json::read(expected)) {
        panic!("{difference}");
    }
}

/// Each location by itself, under the name the language has for it.
#[test]
fn every_location_of_a_directive() {
    let locations = [
        "QUERY", "MUTATION", "SUBSCRIPTION", "FIELD", "FRAGMENT_DEFINITION", "FRAGMENT_SPREAD", "INLINE_FRAGMENT", "VARIABLE_DEFINITION", "SCHEMA", "SCALAR", "OBJECT", "FIELD_DEFINITION",
        "ARGUMENT_DEFINITION", "INTERFACE", "UNION", "ENUM", "ENUM_VALUE", "INPUT_OBJECT", "INPUT_FIELD_DEFINITION", "DIRECTIVE_DEFINITION",
    ];
    let directives: String = locations.iter().enumerate().map(|(at, location)| format!("directive @d{at} on {location} ")).collect();
    let kit = Kit::new(&format!("type Query {{ a: Int }} {directives} directive @all on {}", locations.join(" | ")));
    let answer = Json::read(&kit.data("{ __schema { directives { locations } } }", "{}"));
    let Json::List(answered) = member(member(&answer, "__schema"), "directives") else { panic!("{answer}") };
    let of = |locations: &[&str]| Json::Object(vec![("locations".to_owned(), Json::List(locations.iter().map(|location| Json::String((*location).to_owned())).collect()))]);
    let mut expected: Vec<Json> = locations.iter().map(|location| of(&[location])).collect();
    expected.push(of(&locations));
    assert_eq!(answered[5..], expected);
}

/// The description of every kind of type.
#[test]
fn descriptions_of_types() {
    let kit = Kit::new(
        r#"
        "An \"object\"" type Query { a: Int } "An\\interface" interface I { a: Int } "A\nunion" union U = Query "An\tenum" enum E { A }
        "A scalar \u0000" scalar S """ An "input" \ object """ input In { a: Int } "" type Empty { a: Int } type None { a: Int }
        "#,
    );
    for (name, description) in [
        ("Query", r#""An \"object\"""#),
        ("I", r#""An\\interface""#),
        ("U", r#""A\nunion""#),
        ("E", r#""An\tenum""#),
        ("S", r#""A scalar \u0000""#),
        ("In", r#"" An \"input\" \\ object ""#),
        ("Empty", r#""""#),
        ("None", "null"),
    ] {
        describes(&kit, name, "description", &format!(r#"{{"description": {description}}}"#));
    }
}

// ---- Deprecation ------------------------------------------------------------------------

/// The five fields that leave out what is deprecated unless told not to, in the seven places
/// they come up: without `includeDeprecated`, with false and true, and with a variable.
#[test]
fn what_is_deprecated_is_left_out() {
    let kit = Kit::new(
        r#"
        type Query { new(new: Int, old: Int @deprecated): Int old: Int @deprecated }
        interface I { old: Int @deprecated new: Int }
        enum E { NEW OLD @deprecated(reason: "") NEWER }
        input In { old: Int = 1 @deprecated new: Int }
        directive @new(old: Int @deprecated, new: Int) on FIELD
        directive @old @deprecated on FIELD
        "#,
    );
    // The five of the specification, of which none is deprecated.
    let built_in = r#"{"name": "include"}, {"name": "skip"}, {"name": "deprecated"}, {"name": "specifiedBy"}, {"name": "oneOf"}"#;
    let none = r#"{"args": []}, {"args": []}, {"args": []}, {"args": []}, {"args": []}"#;
    let none = none.replacen("[]", r#"[{"name": "if"}]"#, 2).replacen("[]", r#"[{"name": "reason"}]"#, 1).replacen("[]", r#"[{"name": "url"}]"#, 1);
    let of_type = |name: &str, field: &str| format!("__type(name: \"{name}\") {{ {field}# {{ name }} }}");
    // Each with the names that are there without what is deprecated, and with it.
    let cases = [
        (of_type("Query", "fields"), r#"{"__type": {"fields": [{"name": "new"}]}}"#.to_owned(), r#"{"__type": {"fields": [{"name": "new"}, {"name": "old"}]}}"#.to_owned()),
        (of_type("I", "fields"), r#"{"__type": {"fields": [{"name": "new"}]}}"#.to_owned(), r#"{"__type": {"fields": [{"name": "old"}, {"name": "new"}]}}"#.to_owned()),
        (
            of_type("E", "enumValues"),
            r#"{"__type": {"enumValues": [{"name": "NEW"}, {"name": "NEWER"}]}}"#.to_owned(),
            r#"{"__type": {"enumValues": [{"name": "NEW"}, {"name": "OLD"}, {"name": "NEWER"}]}}"#.to_owned(),
        ),
        (of_type("In", "inputFields"), r#"{"__type": {"inputFields": [{"name": "new"}]}}"#.to_owned(), r#"{"__type": {"inputFields": [{"name": "old"}, {"name": "new"}]}}"#.to_owned()),
        (
            "__type(name: \"Query\") { fields { args# { name } } }".to_owned(),
            r#"{"__type": {"fields": [{"args": [{"name": "new"}]}]}}"#.to_owned(),
            r#"{"__type": {"fields": [{"args": [{"name": "new"}, {"name": "old"}]}]}}"#.to_owned(),
        ),
        (
            "__schema { directives# { name } }".to_owned(),
            format!(r#"{{"__schema": {{"directives": [{built_in}, {{"name": "new"}}]}}}}"#),
            format!(r#"{{"__schema": {{"directives": [{built_in}, {{"name": "new"}}, {{"name": "old"}}]}}}}"#),
        ),
        (
            "__schema { directives { args# { name } } }".to_owned(),
            format!(r#"{{"__schema": {{"directives": [{none}, {{"args": [{{"name": "new"}}]}}]}}}}"#),
            format!(r#"{{"__schema": {{"directives": [{none}, {{"args": [{{"name": "old"}}, {{"name": "new"}}]}}]}}}}"#),
        ),
    ];
    for (selected, without, with) in &cases {
        let text = |variables: &str, given: &str| format!("query{variables} {{ {} }}", selected.replace('#', given));
        answers(&kit, &text("", ""), without);
        answers(&kit, &text("", "(includeDeprecated: false)"), without);
        answers(&kit, &text("", "(includeDeprecated: true)"), with);
        let given = text(" ($all: Boolean!)", "(includeDeprecated: $all)");
        answers_with(&kit, &given, r#"{"all": false}"#, without);
        answers_with(&kit, &given, r#"{"all": true}"#, with);
        // The default of the variable, and that of the argument where the variable has no value.
        answers(&kit, &text(" ($all: Boolean = true)", "(includeDeprecated: $all)"), with);
        answers(&kit, &text(" ($all: Boolean)", "(includeDeprecated: $all)"), without);
        answers_with(&kit, &text(" ($all: Boolean)", "(includeDeprecated: $all)"), r#"{"all": true}"#, with);
    }
}

/// Where there is nothing that is not deprecated, the list is empty and not null.
#[test]
fn where_everything_is_deprecated() {
    let kit = Kit::new("type Query { a: Int @deprecated } enum E { A @deprecated } input In { a: Int @deprecated }");
    for (name, field, inner) in [("Query", "fields", "a"), ("E", "enumValues", "A"), ("In", "inputFields", "a")] {
        describes(&kit, name, &format!("{field} {{ name }} all: {field}(includeDeprecated: true) {{ name }}"), &format!(r#"{{"{field}": [], "all": [{{"name": "{inner}"}}]}}"#));
    }
}

/// `includeDeprecated` has no null. A variable that is null for it fails the field, and what
/// becomes of that depends on whether the field may be null.
#[test]
fn a_null_for_what_is_deprecated() {
    let message = "argument `includeDeprecated`: variable `$all` is null, and `Boolean!` cannot be null at";
    let null = r#"{"all": null}"#;
    fails(
        &KINDS,
        "query ($all: Boolean) { __type(name: \"Plain\") { name fields(includeDeprecated: $all) { name } } }",
        null,
        r#"{"__type":{"name":"Plain","fields":null}}"#,
        &[&format!(r#"{message} ["__type","fields"]"#)],
    );
    // `args` and the item it is in cannot be null, and `fields` can.
    fails(
        &KINDS,
        "query ($all: Boolean) { __type(name: \"Plain\") { name fields { name args(includeDeprecated: $all) { name } } } }",
        null,
        r#"{"__type":{"name":"Plain","fields":null}}"#,
        &[&format!(r#"{message} ["__type","fields",0,"args"]"#)],
    );
}

// ---- Defaults ---------------------------------------------------------------------------

/// A default is written as the language writes it, in a text.
#[test]
fn defaults_as_they_are_written() {
    for (ty, default, written) in [
        ("Int", "0", "0"),
        ("Int", "-12", "-12"),
        ("Float", "1", "1"),
        ("Float", "1.50e-3", "1.50e-3"),
        ("Boolean", "true", "true"),
        ("Boolean!", "false", "false"),
        ("String", r#""text""#, r#""text""#),
        ("String", r#""""#, r#""""#),
        ("String", r#""null""#, r#""null""#),
        ("String", r#""a \"b\" \\ \n""#, r#""a \"b\" \\ \n""#),
        ("String", r#""""block "text" \ here""""#, r#""block \"text\" \\ here""#),
        ("ID", r#""1""#, r#""1""#),
        ("ID", "1", "1"),
        ("E", "A", "A"),
        ("String", "null", "null"),
        ("[Int]", "[]", "[]"),
        ("[Int]", "[1 2,null]", "[1, 2, null]"),
        ("[[E!]]", "[[A] [B A]]", "[[A], [B, A]]"),
        ("In", "{}", "{}"),
        ("In", r#"{ s: "x" e: B l: [1] }"#, r#"{s: "x", e: B, l: [1]}"#),
        ("[In!]!", "[{ e: null }]", "[{e: null}]"),
        ("Any", "{ a: [B, 1.0] }", "{a: [B, 1.0]}"),
        ("Any", "123456789012345678901234567890", "123456789012345678901234567890"),
    ] {
        let kit = Kit::new(&format!("type Query {{ a(of: {ty} = {default}): Int }} enum E {{ A B }} input In {{ s: String e: E l: [Int] }} scalar Any"));
        let answer = Json::read(&kit.data("{ __type(name: \"Query\") { fields { args { defaultValue } } } }", "{}"));
        let expected = Json::Object(vec![("defaultValue".to_owned(), Json::String(written.to_owned()))]);
        let Json::List(fields) = member(member(&answer, "__type"), "fields") else { panic!("{answer}") };
        assert_eq!(member(&fields[0], "args"), &Json::List(vec![expected]), "for {default}");
    }
}

/// The value that `text` says, read by the parser.
#[track_caller]
fn value(text: &str) -> Value {
    let document: gather_syntax::Document = format!("{{ f(a: {text}) }}").parse().unwrap_or_else(|error| panic!("{error} in {text}"));
    let Some(gather_syntax::Definition::Operation(operation)) = document.definitions().get(0) else { panic!("{text}") };
    let Some(gather_syntax::Selection::Field(field)) = operation.selection_set().get(0) else { panic!("{text}") };
    Value::of(field.arguments().get(0).expect("the argument is there").value()).expect("no variable is in it")
}

// ---- What a request selects -------------------------------------------------------------

#[test]
fn the_names_of_the_types_of_introspection() {
    answers(
        &KINDS,
        "{
            __typename
            __schema { __typename queryType { __typename } }
            object: __type(name: \"Plain\") { __typename fields { __typename type { __typename } args { __typename } } interfaces { __typename } }
            wrapper: __type(name: \"Node\") { fields { type { __typename kind ofType { __typename } } } }
            enum: __type(name: \"Day\") { enumValues { __typename } }
            input: __type(name: \"Filter\") { inputFields { __typename type { __typename } } }
        }",
        r#"{
            "__typename": "Query",
            "__schema": {"__typename": "__Schema", "queryType": {"__typename": "__Type"}},
            "object": {"__typename": "__Type", "fields": [{"__typename": "__Field", "type": {"__typename": "__Type"}, "args": []}], "interfaces": []},
            "wrapper": {"fields": [{"type": {"__typename": "__Type", "kind": "NON_NULL", "ofType": {"__typename": "__Type"}}}]},
            "enum": {"enumValues": [{"__typename": "__EnumValue"}, {"__typename": "__EnumValue"}]},
            "input": {"inputFields": [{"__typename": "__InputValue", "type": {"__typename": "__Type"}}, {"__typename": "__InputValue", "type": {"__typename": "__Type"}}]}
        }"#,
    );
    let kit = Kit::new("type Query { a: Int }");
    answers(
        &kit,
        "{ __schema { directives { __typename args { __typename } } } }",
        r#"{"__schema": {"directives": [
            {"__typename": "__Directive", "args": [{"__typename": "__InputValue"}]}, {"__typename": "__Directive", "args": [{"__typename": "__InputValue"}]},
            {"__typename": "__Directive", "args": [{"__typename": "__InputValue"}]}, {"__typename": "__Directive", "args": [{"__typename": "__InputValue"}]},
            {"__typename": "__Directive", "args": []}
        ]}}"#,
    );
}

/// Aliases and fragments, named and inline, and selections of one field that are merged.
#[test]
fn aliases_and_fragments() {
    answers(
        &KINDS,
        "{
            it: __schema { root: queryType { ...Named } }
            ...Start
            ... on Query { __type(name: \"Day\") { ... { kind } ... on __Type { values: enumValues { called: name } } } }
        }
        fragment Start on Query { it: __schema { root: queryType { kind } queryType { name } } __type(name: \"Day\") { ...Named } }
        fragment Named on __Type { called: name }",
        r#"{
            "it": {"root": {"called": "Query", "kind": "OBJECT"}, "queryType": {"name": "Query"}},
            "__type": {"called": "Day", "kind": "ENUM", "values": [{"called": "MON"}, {"called": "TUE"}]}
        }"#,
    );
}

#[test]
fn skip_and_include() {
    let text = "query ($yes: Boolean!, $no: Boolean!) {
        __schema @include(if: $yes) { queryType { name @skip(if: $no) kind @include(if: $no) } }
        __type(name: \"Day\") @skip(if: $yes) { name }
        plain: __type(name: \"Plain\") { name ... @include(if: $yes) { fields { name @include(if: true) type @skip(if: true) { name } } } }
    }";
    answers_with(&KINDS, text, r#"{"yes": true, "no": false}"#, r#"{"__schema": {"queryType": {"name": "Query"}}, "plain": {"name": "Plain", "fields": [{"name": "a"}]}}"#);
    answers_with(&KINDS, text, r#"{"yes": false, "no": true}"#, r#"{"__type": {"name": "Day"}, "plain": {"name": "Plain"}}"#);
}

/// Introspection is answered beside the schema's own fields, and wherever an object of the
/// query type comes up.
#[test]
fn beside_ordinary_fields() {
    answers(
        &KINDS,
        "{ name __type(name: \"Day\") { name } thing { __typename ... on User { id } } self { name __schema { queryType { name } } self { __type(name: \"ID\") { kind } } } day }",
        r#"{
            "name": "name", "__type": {"name": "Day"}, "thing": {"__typename": "User", "id": "id"},
            "self": {"name": "name", "__schema": {"queryType": {"name": "Query"}}, "self": {"__type": {"kind": "SCALAR"}}}, "day": "day"
        }"#,
    );
}

/// `__schema` and `__type` are fields of the query type alone. A mutation has them only where
/// it comes to an object of that type.
#[test]
fn not_in_a_mutation() {
    let kit = Kit::new("type Query { a: Int } type Mutation { a: Int query: Query }");
    for (text, message) in [
        ("mutation { __schema { queryType { name } } }", "type `Mutation` has no field `__schema`"),
        ("mutation { __type(name: \"Query\") { name } }", "type `Mutation` has no field `__type`"),
    ] {
        let errors = common::refused(&kit.schema, text);
        assert!(errors[0].message().contains(message), "{errors}");
    }
    answers(&kit, "mutation { a __typename query { __schema { queryType { name } } } }", r#"{"a": 1, "__typename": "Mutation", "query": {"__schema": {"queryType": {"name": "Query"}}}}"#);
}

// ---- The query of tools -----------------------------------------------------------------

/// The query that tools send is answered with what the readers of the schema say, all of it
/// and nothing else. Every default reads back as the default the schema has.
#[track_caller]
fn describes_itself(schema: &Arc<Schema>) {
    let map = nulls(schema).build().unwrap_or_else(|errors| panic!("{errors}"));
    let plan = plan(&map, TOOLS).unwrap_or_else(|error| panic!("{error}"));
    let Answered { data, errors } = run(&map, &plan);
    assert_eq!(errors, [""; 0]);
    if let Some(difference) = difference(&Json::read(&data), &described(schema)) {
        panic!("{difference}\nfor the schema\n{schema}");
    }
    // The answer has each default as it prints.
    for (of, default) in defaults(schema) {
        assert_eq!(&value(&default.to_string()), default, "for {of}");
    }
}

#[test]
fn the_query_of_tools() {
    for text in [EVERYTHING, common::SCHEMA, "type Query { a: Int }"] {
        describes_itself(&Arc::new(common::read(text)));
    }
    // It is answered the same beside kernels that are effects.
    let kit = Kit::new(EVERYTHING);
    assert_eq!(difference(&Json::read(&kit.data(TOOLS, "{}")), &described(&kit.schema)), None);
}

#[test]
fn random_schemas_describe_themselves() {
    let mut things = [0; 6];
    for seed in 0..cases(400, 5_000) {
        let text = generate(seed);
        let schema: Schema = text.parse().unwrap_or_else(|errors| panic!("seed {seed}: {errors}\nin the schema\n{text}"));
        let schema = Arc::new(schema);
        describes_itself(&schema);
        let fields = || schema.types().iter().filter(|ty| !ty.is_built_in()).flat_map(|ty| ty.fields());
        let counts = [
            fields().filter(|field| field.is_deprecated()).count(),
            fields().flat_map(|field| field.arguments()).filter(|argument| argument.is_deprecated()).count(),
            schema.types().iter().filter(|ty| ty.is_one_of()).count(),
            schema.types().iter().filter(|ty| ty.is_abstract() && !ty.interfaces().is_empty()).count(),
            schema.directive_definitions().iter().filter(|directive| directive.is_deprecated()).count(),
            defaults(&schema).iter().filter(|(_, value)| matches!(value, Value::Object(_))).count(),
        ];
        things.iter_mut().zip(counts).for_each(|(all, more)| *all += more);
    }
    assert!(things.iter().all(|count| *count > 20), "too few of something: {things:?}");
}

// ---- Turned off -------------------------------------------------------------------------

/// A map whose schema does not answer for itself refuses an operation that asks it to, and is
/// like any other for the rest.
#[test]
fn turned_off() {
    let schema: Arc<Schema> = Arc::new(common::read("type Query { a: Int self: Query } type Mutation { a: Int }"));
    let mut off = nulls(&schema);
    off.introspection(false);
    let off = off.build().unwrap();
    for (text, marked, name) in [
        ("{ a x: __schema { types { name } } }", "x: __schema", "__schema"),
        ("{ a\n  ... { __type(name: \"Query\") { name } } }", "__type", "__type"),
        ("{ self { ...F } } fragment F on Query { __schema { __typename } }", "__schema", "__schema"),
        ("query ($a: Boolean!) { a __schema @include(if: $a) { __typename } }", "__schema", "__schema"),
    ] {
        let error = plan(&off, text).expect_err("the schema does not answer for itself");
        assert_eq!(error.message(), format!("field `{name}` is not answered: this schema does not answer for itself"));
        let at = text.find(marked).unwrap() as u32;
        assert_eq!(error.span().map(|span| span.start), Some(at));
        assert_eq!(error.location(), Some(Location::of(text, at)));
    }
    // The rest is there. It does not matter what is never asked for.
    for (text, expected) in [
        ("{ a self { a } }", r#"{"a":null,"self":null}"#),
        ("{ __typename x: __typename }", r#"{"__typename":"Query","x":"Query"}"#),
        ("mutation { __typename a }", r#"{"__typename":"Mutation","a":null}"#),
        ("{ a __schema @skip(if: true) { types { name } } }", r#"{"a":null}"#),
    ] {
        let plan = plan(&off, text).unwrap();
        assert_eq!(run(&off, &plan), Answered { data: expected.to_owned(), errors: Vec::new() });
    }
}

/// What counts is what was said last, before or after the map has its rows.
#[test]
fn turned_off_and_on() {
    let schema: Arc<Schema> = Arc::new(common::read("type Query { a: Int }"));
    let answered = |map: &KernelMap| plan(map, "{ __schema { queryType { name } } }").map(|plan| run(map, &plan).data);
    assert_eq!(answered(&nulls(&schema).build().unwrap()).unwrap(), r#"{"__schema":{"queryType":{"name":"Query"}}}"#);
    let mut map = nulls(&schema);
    map.introspection(false).introspection(true);
    assert!(answered(&map.build().unwrap()).is_ok());
    let mut map = nulls(&schema);
    map.introspection(true).introspection(false);
    assert!(answered(&map.build().unwrap()).is_err());
}

/// One plan and one map answer for as many requests as come.
#[test]
fn one_plan_for_many_requests() {
    let plan = KINDS.plan("query ($name: String!) { __type(name: $name) { kind } }");
    assert_eq!(plan.operation_type(), OperationType::Query);
    for _ in 0..3 {
        assert_eq!(KINDS.execute(&KINDS.pure, &plan, r#"{"name": "Day"}"#).data, r#"{"__type":{"kind":"ENUM"}}"#);
        assert_eq!(KINDS.execute(&KINDS.pure, &plan, r#"{"name": "Nope"}"#).data, r#"{"__type":null}"#);
    }
}

/// A short query that follows types round can have a long answer, which costs no points. The
/// bound on the bytes of the response cuts it.
#[test]
fn a_long_answer_is_cut() {
    let schema: Arc<Schema> = Arc::new(common::read("type Query { a: Query b: Query c: Query }"));
    let map = nulls(&schema).build().unwrap();
    let text = format!("{{ __type(name: \"Query\") {{ {} name {} }} }}", "fields { type { ".repeat(7), "} }".repeat(7));
    let plan = plan(&map, &text).unwrap();
    let context = Context::new();
    let execute = |bytes: usize| {
        let mut request = Request::new(&context);
        request.budget = Points { bytes, ..Points::UNLIMITED };
        block_on(plan.execute(&map, &Nothing, VariableSet::read(&schema, plan.variables(), "{}").unwrap(), request))
    };
    let whole = execute(usize::MAX);
    assert_eq!((whole.cut, whole.spent, whole.errors.len()), (None, 0, 0));
    let length = whole.data.len();
    assert!(length > 100 * text.len(), "{length} bytes answer {}", text.len());
    // It is delivered if it just fits.
    assert_eq!(execute(length).data, whole.data);
    for bytes in [length - 1, 10_000, 100] {
        let response = execute(bytes);
        assert_eq!((&response.data[..], response.cut), (&b"null"[..], Some(Cut::Bytes)), "for {bytes} bytes");
        assert_eq!(response.errors.len(), 1);
    }
}

// ---- Time -------------------------------------------------------------------------------

/// The query of tools takes a time in proportion to the schema: about four times as long for
/// one four times as large, and not sixteen times. Each is measured several times and the
/// least is taken, so what else the machine does matters little.
#[test]
fn a_large_schema() {
    const TYPES: usize = 1_000;
    let [small, large] = [TYPES, 4 * TYPES].map(|n| {
        let each = |at: usize| {
            let next = (at + 1) % n;
            format!(
                "\"Type {at}\" type T{at} implements I{} {{ id: ID! next(by: In{next} = {{ n: 1 }}, old: Int @deprecated): [T{next}!]! day: E{at} }}
                enum E{at} {{ A B @deprecated }} input In{at} {{ n: Int = 1 next: In{next} }} ",
                at / 10
            )
        };
        let types: String = (0..n).map(each).collect();
        let interfaces: String = (0..n / 10).map(|at| format!("interface I{at} {{ id: ID! }} ")).collect();
        let schema: Arc<Schema> = Arc::new(common::read(&format!("type Query {{ t: T0 }} {types} {interfaces}")));
        let map = nulls(&schema).build().unwrap();
        let plan = plan(&map, TOOLS).unwrap();
        (map, plan)
    });
    let mut least = [Duration::MAX; 2];
    let mut lengths = [0; 2];
    for _ in 0..5 {
        for ((least, length), (map, plan)) in least.iter_mut().zip(&mut lengths).zip([&small, &large]) {
            let start = Instant::now();
            let answered = run(map, plan);
            *least = start.elapsed().min(*least);
            assert_eq!(answered.errors, [""; 0]);
            *length = answered.data.len();
        }
    }
    assert!(lengths[1] > 3 * lengths[0], "the answer grows with the schema: {lengths:?}");
    let growth = least[1].as_secs_f64() / least[0].as_secs_f64();
    let shown = format!("{least:?} for {TYPES} and {} of each kind: {growth:.1} times as long for 4 times the size", 4 * TYPES);
    eprintln!("{shown}");
    assert!(growth < 8.0, "{shown}");
}
