//! The exact text a schema is written as, construct by construct.

mod common;

use common::*;
use manifold_schema::*;

/// `schema` is written as `expected`, and so is what that text reads as.
#[track_caller]
fn writes(schema: &Schema, expected: &str) {
    let printed = schema.to_string();
    assert_eq!(printed, expected, "\nwritten:\n{printed}\nexpected:\n{expected}");
    assert_eq!(read(&printed).to_string(), expected, "written the second time");
}

/// `text` is a schema that is written as `expected`.
#[track_caller]
fn whole(text: &str, expected: &str) {
    writes(&read(text), expected);
}

/// `definitions`, with a query type after them, are written as `expected` and the query type.
#[track_caller]
fn prints(definitions: &str, expected: &str) {
    whole(&format!("{definitions} type Query {{ a: Int }}"), &format!("{expected}\n\ntype Query {{\n  a: Int\n}}"));
}

/// The type `Described`, whose description is `text` as written in code, starts with
/// `expected`, and what is read back has the same description.
#[track_caller]
fn describes(text: &str, expected: &str) {
    let mut builder = Schema::builder();
    let _ = builder.define(TypeKind::Scalar, "Described").description(text);
    builder.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT)).description(text);
    let schema = builder.build().expect("the schema is valid");
    let printed = schema.to_string();
    assert!(printed.starts_with(&format!("{expected}\nscalar Described\n")), "{text:?} is written as\n{printed}");
    let again = read(&printed);
    assert_eq!(again.type_named("Described").unwrap().description(), Some(text), "at the start of a line\n{printed}");
    assert_eq!(again.query_type().field("a").unwrap().description(), Some(text), "indented\n{printed}");
    assert_eq!(again.to_string(), printed);
}

// ---- Types ------------------------------------------------------------------------------

/// A scalar is one line.
#[test]
fn scalars() {
    prints("scalar Date", "scalar Date");
    prints(r#"scalar Date @specifiedBy(url: "https://example.com")"#, r#"scalar Date @specifiedBy(url: "https://example.com")"#);
}

/// The fields of an object or an interface are on a line each, with what they implement and
/// the directives of the type before them.
#[test]
fn objects_and_interfaces() {
    prints(
        "type User implements & Node & Named @tag { id: ID! name: String friends: [User!]! grid: [[Int]!] }
         interface Node { id: ID! }
         interface Named implements Node @tag { id: ID! name: String }
         directive @tag on OBJECT | INTERFACE",
        "\
directive @tag on OBJECT | INTERFACE

type User implements Node & Named @tag {
  id: ID!
  name: String
  friends: [User!]!
  grid: [[Int]!]
}

interface Node {
  id: ID!
}

interface Named implements Node @tag {
  id: ID!
  name: String
}",
    );
}

/// The members of a union are on one line.
#[test]
fn unions() {
    prints(
        "union One = | A union Three @tag = B | A | Query type A { a: Int } type B { b: Int } directive @tag on UNION",
        "\
directive @tag on UNION

union One = A

union Three @tag = B | A | Query

type A {
  a: Int
}

type B {
  b: Int
}",
    );
}

/// The values of an enum are on a line each, in the order they are given.
#[test]
fn enums() {
    prints(
        "enum Color @tag { RED GREEN @deprecated @tag enum } directive @tag on ENUM | ENUM_VALUE",
        "\
directive @tag on ENUM | ENUM_VALUE

enum Color @tag {
  RED
  GREEN @deprecated @tag
  enum
}",
    );
}

/// The fields of an input object are on a line each, with their defaults.
#[test]
fn input_objects() {
    prints(
        "input Filter @tag { name: String! = \"\" @tag deep: Filter many: [Int!] = [1,2] } input One @oneOf { a: Int b: ID }
         directive @tag on INPUT_OBJECT | INPUT_FIELD_DEFINITION",
        "\
directive @tag on INPUT_OBJECT | INPUT_FIELD_DEFINITION

input Filter @tag {
  name: String! = \"\" @tag
  deep: Filter
  many: [Int!] = [1, 2]
}

input One @oneOf {
  a: Int
  b: ID
}",
    );
}

/// What extensions add stands in the definition, after what the definition has.
#[test]
fn extensions_are_merged() {
    prints(
        "extend type A @tag { c: Int } type A { b: Int } extend type A implements I { d: Int }
         extend interface I { d: Int } interface I
         extend enum E { Y } enum E { X }
         extend union U = Query union U = A
         extend input In { b: Int } input In { a: Int }
         extend scalar S @tag scalar S
         directive @tag on SCALAR | OBJECT",
        "\
directive @tag on SCALAR | OBJECT

type A implements I @tag {
  b: Int
  c: Int
  d: Int
}

interface I {
  d: Int
}

enum E {
  X
  Y
}

union U = A | Query

input In {
  a: Int
  b: Int
}

scalar S @tag",
    );
}

// ---- Arguments --------------------------------------------------------------------------

/// Arguments are on one line if none of them is described.
#[test]
fn arguments_on_one_line() {
    prints(
        "type A { a(b: Int, c: [ID!]! = [], d: String = \"x\" @deprecated): Int b(only: Int): Int }",
        "\
type A {
  a(b: Int, c: [ID!]! = [], d: String = \"x\" @deprecated): Int
  b(only: Int): Int
}",
    );
}

/// If one argument is described, each is on a line of its own, and so is the end.
#[test]
fn arguments_on_lines_of_their_own() {
    prints(
        r#"type A { a(b: Int, "The c." c: Int = 1 @deprecated, d: Int): Int @deprecated b(""" one
           two """ x: Int): Int! c("" x: Int): Int }"#,
        r#"type A {
  a(
    b: Int
    """The c."""
    c: Int = 1 @deprecated
    d: Int
  ): Int @deprecated
  b(
    """
     one
    two 
    """
    x: Int
  ): Int!
  c(
    """"""
    x: Int
  ): Int
}"#,
    );
}

// ---- Descriptions -----------------------------------------------------------------------

/// Descriptions stand on lines of their own before what they describe, however they were
/// written.
#[test]
fn descriptions_of_everything() {
    whole(
        r#""The schema." schema { query: Q }
           "The directive." directive @d("The argument." a: Int) on FIELD
           "The scalar." scalar S "The union." union U = Q "The interface." interface I { "Its field." a: Int }
           "The enum." enum E { "Its value." A B } "The input." input In { "Its field." a: Int b: Int }
           """
           The type.

             Indented.
           """ type Q { a: Int """
             The field.
             More.
           """ b: Int }"#,
        r#""""The schema."""
schema {
  query: Q
}

"""The directive."""
directive @d(
  """The argument."""
  a: Int
) on FIELD

"""The scalar."""
scalar S

"""The union."""
union U = Q

"""The interface."""
interface I {
  """Its field."""
  a: Int
}

"""The enum."""
enum E {
  """Its value."""
  A
  B
}

"""The input."""
input In {
  """Its field."""
  a: Int
  b: Int
}

"""
The type.

  Indented.
"""
type Q {
  a: Int
  """
  The field.
  More.
  """
  b: Int
}"#,
    );
}

/// A description is a block string where a block string can say it.
#[test]
fn descriptions_as_block_strings() {
    describes("", r#""""""""#);
    describes("One line.", r#""""One line.""""#);
    describes(" Spaces around. ", r#"""" Spaces around. """"#);
    describes("One\nTwo", "\"\"\"\nOne\nTwo\n\"\"\"");
    describes("One\n\n  Two\n", r#""One\n\n  Two\n""#);
    describes("One\n\n  Two\nThree", "\"\"\"\nOne\n\n  Two\nThree\n\"\"\"");
    describes("  One\nTwo", "\"\"\"\n  One\nTwo\n\"\"\"");
    describes("a \"\"\" b", r#""""a \""" b""""#);
    describes("a \"quoted\"", "\"\"\"a \"quoted\"\n\"\"\"");
    describes("a \\", "\"\"\"a \\\n\"\"\"");
    describes("\\n is no escape", r#""""\n is no escape""""#);
    describes("tab\there é字😀\u{2028}", "\"\"\"tab\there é字😀\u{2028}\"\"\"");
}

/// Where a block string would read back as something else, a description is a quoted string.
#[test]
fn descriptions_as_quoted_strings() {
    describes("carriage\rreturn", r#""carriage\rreturn""#);
    describes("both\r\nof them", r#""both\r\nof them""#);
    describes("bell\u{7} and nothing\0", r#""bell\u0007 and nothing\u0000""#);
    describes("\nafter a blank line", r#""\nafter a blank line""#);
    describes("  \nafter a blank line", r#""  \nafter a blank line""#);
    describes("before a blank line\n", r#""before a blank line\n""#);
    describes("  all\n    indented", r#""  all\n    indented""#);
    describes("\tall\n indented", r#""\tall\n indented""#);
    describes(" ", r#"" ""#);
    describes("\n", r#""\n""#);
    describes("\n\"\\\"é", r#""\n\"\\\"é""#);
}

// ---- Values -----------------------------------------------------------------------------

/// Every kind of value, as a default and as the argument of a directive, is written the one
/// way there is for it: numbers and names as they were, strings quoted.
#[test]
fn values() {
    let values = [
        ("0", "0"),
        ("-12", "-12"),
        ("123456789012345678901234567890", "123456789012345678901234567890"),
        ("1.50", "1.50"),
        ("-6.02E+23", "-6.02E+23"),
        ("\"\"", "\"\""),
        (r#""a \"b\" \\ \/ \n \r \t \b \f \u0000 \u00e9 \u{1F600}""#, r#""a \"b\" \\ / \n \r \t \b \f \u0000 é 😀""#),
        ("\"\"\"\n  one\n  \\\"\"\"two\n\"\"\"", r#""one\n\"\"\"two""#),
        ("true", "true"),
        ("false", "false"),
        ("null", "null"),
        ("RED", "RED"),
        ("[]", "[]"),
        ("[1,\"a\" [null RED]]", "[1, \"a\", [null, RED]]"),
        ("{}", "{}"),
        ("{b:1,a:{list:[{}]} c:RED}", "{b: 1, a: {list: [{}]}, c: RED}"),
    ];
    for (written, expected) in values {
        prints(
            &format!("directive @d(v: Any) on SCALAR scalar Any scalar S @d(v: {written}) type A {{ a(v: Any = {written}): Int }}"),
            &format!("directive @d(v: Any) on SCALAR\n\nscalar Any\n\nscalar S @d(v: {expected})\n\ntype A {{\n  a(v: Any = {expected}): Int\n}}"),
        );
    }
}

// ---- Directives -------------------------------------------------------------------------

/// Applied directives keep their order, and so do their arguments.
#[test]
fn applied_directives() {
    prints(
        "directive @a(x: Int, y: Int) repeatable on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION
         directive @b on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION
         type T @b @a(y: 2, x: 1) @a { f(g: Int @a @b): Int @a(x: null) @deprecated(reason: \"why\") @b }",
        "\
directive @a(x: Int, y: Int) repeatable on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION

directive @b on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION

type T @b @a(y: 2, x: 1) @a {
  f(g: Int @a @b): Int @a(x: null) @deprecated(reason: \"why\") @b
}",
    );
}

/// A directive definition has its arguments, what is applied to it, whether it is repeatable
/// and its locations, which are in the order of the specification.
#[test]
fn directive_definitions() {
    prints("directive @a on | FIELD", "directive @a on FIELD");
    prints("directive @a on ENUM | SCHEMA | QUERY", "directive @a on QUERY | SCHEMA | ENUM");
    prints(
        "directive @a(b: Int = 1, c: [ID!]) @deprecated @mark repeatable on FIELD directive @mark on DIRECTIVE_DEFINITION",
        "directive @a(b: Int = 1, c: [ID!]) @deprecated @mark repeatable on FIELD\n\ndirective @mark on DIRECTIVE_DEFINITION",
    );
    prints("directive @a repeatable on FIELD extend directive @a @deprecated", "directive @a @deprecated repeatable on FIELD");
    let all = "QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION \
               | SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT \
               | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION";
    prints(&format!("directive @a on {all}"), &format!("directive @a on {all}"));
}

// ---- The schema definition --------------------------------------------------------------

/// The schema definition is left out where the root types have the default names and there is
/// nothing else to say.
#[test]
fn no_schema_definition() {
    let query = "type Query {\n  a: Int\n}";
    whole("type Query { a: Int }", query);
    whole("schema { query: Query } type Query { a: Int }", query);
    whole("extend schema { query: Query } type Query { a: Int }", query);
    whole(
        "schema { subscription: Subscription query: Query mutation: Mutation }
         type Query { a: Int } type Mutation { a: Int } type Subscription { a: Int }",
        "type Query {\n  a: Int\n}\n\ntype Mutation {\n  a: Int\n}\n\ntype Subscription {\n  a: Int\n}",
    );
}

/// The schema definition is written where a root type has a name of its own. All root types
/// are in it then, in the order of query, mutation and subscription.
#[test]
fn root_types_with_other_names() {
    whole("schema { query: Q } type Q { a: Int }", "schema {\n  query: Q\n}\n\ntype Q {\n  a: Int\n}");
    whole(
        "schema { subscription: S mutation: Mutation query: Query } type Query { a: Int } type Mutation { a: Int } type S { a: Int }",
        "schema {\n  query: Query\n  mutation: Mutation\n  subscription: S\n}\n\ntype Query {\n  a: Int\n}\n\ntype Mutation {\n  a: Int\n}\n\ntype S {\n  a: Int\n}",
    );
}

/// A root type that only an extension names is written in a schema definition, with the ones
/// that are found by their default names.
#[test]
fn root_types_that_an_extension_adds() {
    whole("extend schema { mutation: M } type Query { a: Int } type M { a: Int }", "schema {\n  query: Query\n  mutation: M\n}\n\ntype Query {\n  a: Int\n}\n\ntype M {\n  a: Int\n}");
}

/// The schema definition is written where a type has a default name and is not that root type,
/// whatever kind of type it is.
#[test]
fn default_names_of_other_types() {
    whole("schema { query: Query } type Query { a: Int } type Mutation { a: Int }", "schema {\n  query: Query\n}\n\ntype Query {\n  a: Int\n}\n\ntype Mutation {\n  a: Int\n}");
    whole("schema { query: Query } type Query { a: Subscription } scalar Subscription", "schema {\n  query: Query\n}\n\ntype Query {\n  a: Subscription\n}\n\nscalar Subscription");
    whole(
        "schema { query: Mutation mutation: Query } type Query { a: Int } type Mutation { a: Int }",
        "schema {\n  query: Mutation\n  mutation: Query\n}\n\ntype Query {\n  a: Int\n}\n\ntype Mutation {\n  a: Int\n}",
    );
}

/// The schema definition is written where the schema is described or has directives, with the
/// default names in it too.
#[test]
fn schemas_that_say_more() {
    let query = "type Query {\n  a: Int\n}";
    whole("\"What it is.\" schema { query: Query } type Query { a: Int }", &format!("\"\"\"What it is.\"\"\"\nschema {{\n  query: Query\n}}\n\n{query}"));
    whole("\"\" schema { query: Query } type Query { a: Int }", &format!("\"\"\"\"\"\"\nschema {{\n  query: Query\n}}\n\n{query}"));
    whole(
        "extend schema @d(a: 1) extend schema @d type Query { a: Int } directive @d(a: Int) repeatable on SCHEMA",
        &format!("schema @d(a: 1) @d {{\n  query: Query\n}}\n\ndirective @d(a: Int) repeatable on SCHEMA\n\n{query}"),
    );
}

// ---- What is built in, and the order of things ------------------------------------------

/// What is built in is left out, whether it is used or not.
#[test]
fn built_in_definitions_are_left_out() {
    let schema = read("directive @skip(if: Boolean!) on FIELD type Query { a: __Type b: ID @deprecated }");
    writes(&schema, "type Query {\n  a: __Type\n  b: ID @deprecated\n}");
    assert!(schema.types().iter().any(|ty| ty.is_built_in() && ty.name() == "__Schema"));
}

/// The directives a schema adds to what is built in are written as extensions of it, where the
/// built-in thing has its place: before what the schema defines.
#[test]
fn directives_added_to_what_is_built_in() {
    prints(
        "directive @d(a: Int) repeatable on SCALAR | OBJECT | ENUM | DIRECTIVE_DEFINITION
         extend enum __TypeKind @d extend type __Schema @d extend scalar ID @d(a: 1) @d
         extend directive @include @d(a: 2) @d",
        "\
extend directive @include @d(a: 2) @d

directive @d(a: Int) repeatable on SCALAR | OBJECT | ENUM | DIRECTIVE_DEFINITION

extend scalar ID @d(a: 1) @d

extend type __Schema @d

extend enum __TypeKind @d",
    );
}

/// The schema comes first, then the directives, then the types, each in the order they were
/// defined in the text. An empty line is between two definitions, and nothing is at the end.
#[test]
fn order_in_a_text() {
    whole(
        "scalar Z type Q { a: A z: Z } directive @z on FIELD enum A { X } directive @a on FIELD schema { query: Q }",
        "schema {\n  query: Q\n}\n\ndirective @z on FIELD\n\ndirective @a on FIELD\n\nscalar Z\n\ntype Q {\n  a: A\n  z: Z\n}\n\nenum A {\n  X\n}",
    );
}

/// Types and directives that are made in code are written in the order they were first named,
/// not the order they were defined.
#[test]
fn order_in_code() {
    let mut builder = Schema::builder();
    let last = builder.named("NamedFirst");
    let directive = builder.directive_named("namedFirst");
    let _ = builder.directive("definedFirst").location(DirectiveLocation::Field);
    let _ = builder.directive("namedFirst").location(DirectiveLocation::Schema);
    builder.define(TypeKind::Object, "Query").field("a", TypeRef::new(last));
    builder.define(TypeKind::Scalar, "NamedFirst");
    builder.apply(directive);
    let schema = builder.build().expect("the schema is valid");
    writes(
        &schema,
        "\
schema @namedFirst {
  query: Query
}

directive @namedFirst on SCHEMA

directive @definedFirst on FIELD

scalar NamedFirst

type Query {
  a: NamedFirst
}",
    );
}

/// A schema made in code is written as the same schema in a text is.
#[test]
fn a_schema_made_in_code() {
    let mut builder = Schema::builder();
    builder.description("All of it.");
    let mut query = builder.define(TypeKind::Object, "Query").description("Where to start.");
    let mut field = query.field("find", TypeRef::new(TypeId::STRING).non_null().list()).deprecated("slow");
    let _ = field.argument("by", TypeRef::new(TypeId::ID).non_null()).description("A key.");
    let _ = field.argument("most", TypeRef::new(TypeId::INT)).default_value(10).deprecated("");
    let _ = builder.define(TypeKind::InputObject, "One").one_of().input_field("a", TypeRef::new(TypeId::FLOAT));
    let _ = builder.define(TypeKind::Scalar, "Url").specified_by("https://example.com");
    let schema = builder.build().expect("the schema is valid");
    writes(
        &schema,
        r#""""All of it."""
schema {
  query: Query
}

"""Where to start."""
type Query {
  find(
    """A key."""
    by: ID!
    most: Int = 10 @deprecated(reason: "")
  ): [String!] @deprecated(reason: "slow")
}

input One @oneOf {
  a: Float
}

scalar Url @specifiedBy(url: "https://example.com")"#,
    );
}

// ---- A part of a schema -----------------------------------------------------------------

/// A definition of every kind, each in a part of its own. What one refers to stays as it is
/// written when the other is left out.
const PARTS: &str = r#"directive @tag(name: String) repeatable on SCALAR | OBJECT | FIELD_DEFINITION

directive @User on OBJECT

type Query @tag(name: "User") {
  user(filter: Filter = {name: "a"}, level: Level = LOW): User @tag
  found: [Found]
}

"""Someone."""
type User implements Node @User {
  id: ID!
  """What they are called."""
  name(
    """Whether in capitals."""
    upper: Boolean
  ): String @tag(name: "User.name")
  names: [Date]
}

interface Node {
  id: ID!
}

interface Named {
  name: String
}

union Found = User

enum Level {
  LOW
}

input Filter {
  name: String
}

scalar Date @tag(name: "Date")"#;

/// `schema` without `coordinates` is `expected`.
#[track_caller]
fn leaves(schema: &Schema, coordinates: &[&str], expected: &str) {
    assert_eq!(schema.without(coordinates).to_string(), expected, "without {coordinates:?}");
}

/// Nothing is left out unless it is named, of any schema.
#[test]
fn without_nothing() {
    for text in [WHOLE, PARTS, "type Query { a: Int }", "schema { query: Q mutation: M } type Q { a: Int } type M { a: Int }"] {
        let schema = read(text);
        leaves(&schema, &[], &schema.to_string());
    }
    for seed in 0..50 {
        let schema = read(&generate(seed).text);
        leaves(&schema, &[], &schema.to_string());
    }
}

/// A type of any kind by its name, and a directive by its name after an `@`. The rest is what it
/// was, in its order.
#[test]
fn without_a_definition() {
    let schema = read(PARTS);
    writes(&schema, PARTS);
    let but = |starts: &[&str]| PARTS.split("\n\n").filter(|part| !starts.iter().any(|start| part.contains(start))).collect::<Vec<_>>().join("\n\n");
    for (coordinate, start) in [
        ("@tag", "directive @tag"),
        ("@User", "directive @User"),
        ("User", "type User "),
        ("Node", "interface Node "),
        ("Named", "interface Named "),
        ("Found", "union Found "),
        ("Level", "enum Level "),
        ("Filter", "input Filter "),
        ("Date", "scalar Date "),
    ] {
        let expected = but(&[start]);
        assert!(expected.len() < PARTS.len() - start.len());
        leaves(&schema, &[coordinate], &expected);
    }
    leaves(&schema, &["Date", "@User", "Level", "Level"], &but(&["scalar Date", "directive @User", "enum Level"]));
    let all = ["@tag", "@User", "Query", "User", "Node", "Named", "Found", "Level", "Filter", "Date"];
    leaves(&schema, &all, "");
    leaves(&schema, &all[1..], "directive @tag(name: String) repeatable on SCALAR | OBJECT | FIELD_DEFINITION");
}

/// A field by its type and its name, with its description, its arguments and its directives. A
/// type is left out with the last of its fields.
#[test]
fn without_a_field() {
    let schema = read(PARTS);
    let name = "  \"\"\"What they are called.\"\"\"\n  name(\n    \"\"\"Whether in capitals.\"\"\"\n    upper: Boolean\n  ): String @tag(name: \"User.name\")\n";
    assert!(PARTS.contains(name));
    leaves(&schema, &["User.name"], &PARTS.replacen(name, "", 1));
    leaves(&schema, &["Query.found", "User.names"], &PARTS.replace("  found: [Found]\n", "").replace("  names: [Date]\n", ""));

    let named = "interface Named {\n  name: String\n}\n\n";
    leaves(&schema, &["Named.name"], &PARTS.replacen(named, "", 1));
    let user = PARTS.split("\n\n").filter(|part| !part.contains("type User ")).collect::<Vec<_>>().join("\n\n");
    leaves(&schema, &["User.id", "User.name", "User.names"], &user);
    let id = PARTS.replacen("@User {\n  id: ID!\n", "@User {\n", 1);
    leaves(&schema, &["User.id"], &id);
    leaves(&schema, &["User.id", "User.name"], &id.replacen(name, "", 1));
}

/// What names nothing leaves out nothing, and neither does what names another thing than a type,
/// a field or a directive.
#[test]
fn without_what_is_not_there() {
    let schema = read(PARTS);
    let none = [
        "",
        "@",
        ".",
        "user",
        "Use",
        "Users",
        "tag",
        "Tag",
        "@user",
        "@Date",
        "@tag.name",
        "User.",
        ".name",
        "User.nam",
        "User.Name",
        "user.name",
        "Node.name",
        "User.name.upper",
        "User.name(upper:)",
        "Level.LOW",
        "Filter.name",
        "Found.User",
        "@tag(name:)",
        " User",
        "Query ",
    ];
    for coordinate in none {
        leaves(&schema, &[coordinate], PARTS);
    }
    leaves(&schema, &none, PARTS);
}

/// The same of random schemas: what is left out is the one definition, and nothing else moves.
#[test]
fn without_any_one_definition() {
    for seed in 0..50 {
        let schema = read(&generate(seed).text);
        let whole = schema.to_string();
        let roots: Vec<&str> =
            [OperationType::Query, OperationType::Mutation, OperationType::Subscription].into_iter().filter_map(|operation| schema.root(operation)).map(|root| root.name()).collect();
        let types = schema.types().iter().filter(|ty| !ty.is_built_in() && !roots.contains(&ty.name()) && !["Query", "Mutation", "Subscription"].contains(&ty.name()));
        let directives = schema.directive_definitions().iter().filter(|directive| !directive.is_built_in());
        let types = types.map(|ty| (ty.name().to_owned(), format!("{} {}", ty.kind().keyword(), ty.name())));
        for (coordinate, start) in types.chain(directives.map(|directive| (format!("@{}", directive.name()), format!("directive @{}", directive.name())))) {
            let rest = schema.without(&[&coordinate]).to_string();
            let same = whole.bytes().zip(rest.bytes()).take_while(|(a, b)| a == b).count();
            let out = whole.len() - rest.len();
            // The part that is out may begin like the one after it.
            let found = (0..=same).rev().any(|at| whole.is_char_boundary(at) && whole.is_char_boundary(at + out) && whole[at + out..] == rest[at..] && is_one(&whole[at..at + out], &start));
            assert!(found, "without {coordinate}, seed {seed}:\n{rest}\nof:\n{whole}");
        }
    }

    /// Whether `part` is one definition that starts with `start`, after its description, and the
    /// empty line beside it.
    fn is_one(part: &str, start: &str) -> bool {
        let part = part.strip_prefix("\n\n").or_else(|| part.strip_suffix("\n\n"));
        part.is_some_and(|part| {
            let begins = |line: &str| line.strip_prefix(start).is_some_and(|rest| !rest.starts_with(|next: char| next.is_ascii_alphanumeric() || next == '_'));
            begins(part) || (part.starts_with('"') && part.lines().any(begins))
        })
    }
}

/// What is built in is written for its directives alone, and can be left out with them.
#[test]
fn without_what_is_built_in() {
    let schema = read(
        "directive @d on SCALAR | DIRECTIVE_DEFINITION | OBJECT extend scalar ID @d extend directive @include @d
         extend type __Schema @d type Query { a: ID }",
    );
    let rest = "directive @d on SCALAR | OBJECT | DIRECTIVE_DEFINITION\n\ntype Query {\n  a: ID\n}";
    leaves(&schema, &["ID", "@include", "__Schema"], rest);
    leaves(&schema, &["Int", "@skip", "__Type", "Query.__typename"], &schema.to_string());
}

/// A root type that is left out is left out of the schema's definition too, and so is the
/// definition if it says nothing more.
#[test]
fn without_a_root_type() {
    let object = |name: &str| format!("type {name} {{\n  a: Int\n}}");
    let (query, mutation) = (object("Query"), object("Mutation"));
    let schema = read("type Query { a: Int } type Mutation { a: Int }");
    leaves(&schema, &["Mutation"], &query);
    leaves(&schema, &["Mutation.a"], &query);
    leaves(&schema, &["Query"], &mutation);
    leaves(&schema, &["Query.a"], &mutation);
    leaves(&schema, &["Query.a", "Mutation"], "");

    // The one that has a name of its own was all that the definition was for.
    let schema = read("schema { query: Query mutation: Change } type Query { a: Int } type Change { a: Int }");
    leaves(&schema, &["Change"], &query);
    leaves(&schema, &["Change.a"], &query);

    let schema = read("schema { query: Start mutation: Mutation } type Start { a: Int } type Mutation { a: Int }");
    leaves(&schema, &["Mutation"], &format!("schema {{\n  query: Start\n}}\n\n{}", object("Start")));
    leaves(&schema, &["Start"], &mutation);

    // A type with a default name that is no root type is one while it is there.
    let schema = read("schema { query: Query } type Query { a: Int } type Mutation { a: Int }");
    leaves(&schema, &["Mutation"], &query);
    leaves(&schema, &["Query.b"], &format!("schema {{\n  query: Query\n}}\n\n{query}\n\n{mutation}"));
}

/// What is applied to the schema stays when its query type goes, in an extension, which has no
/// description.
#[test]
fn without_the_query_type_of_a_schema_that_says_more() {
    let definition = "directive @d(a: Int) repeatable on SCHEMA";
    let (query, mutation) = ("type Query {\n  a: Int\n}", "type Mutation {\n  a: Int\n}");
    let schema = read(&format!("extend schema @d(a: 1) @d {definition} type Query {{ a: Int }}"));
    leaves(&schema, &["@d"], &format!("schema @d(a: 1) @d {{\n  query: Query\n}}\n\n{query}"));
    leaves(&schema, &["Query"], &format!("extend schema @d(a: 1) @d\n\n{definition}"));
    leaves(&schema, &["@d", "Query.a"], "extend schema @d(a: 1) @d");

    let schema = read(&format!("\"All.\" schema @d {{ query: Query mutation: Mutation }} {definition} {query} {mutation}"));
    leaves(&schema, &["@d", "Query"], &format!("extend schema @d\n\n{mutation}"));
    leaves(&schema, &["@d", "Mutation"], &format!("\"\"\"All.\"\"\"\nschema @d {{\n  query: Query\n}}\n\n{query}"));
    leaves(&schema, &["@d", "Query", "Mutation"], "extend schema @d");

    let schema = read(&format!("schema @d {{ query: Start }} {definition} type Start {{ a: Int }}"));
    leaves(&schema, &["@d", "Start"], "extend schema @d");
}

/// An extension names the root types that are not found by their names. There is none where it
/// would have nothing to say: not for a description, nor for a type with a default name that is
/// no root type, which no extension can tell.
#[test]
fn without_the_query_type_of_a_schema_with_names_of_its_own() {
    let (change, mutation) = ("type Change {\n  a: Int\n}", "type Mutation {\n  a: Int\n}");
    let definition = "directive @d on SCHEMA type Query { a: Int }";
    let schema = read(&format!("\"All.\" schema @d {{ query: Query mutation: Change }} {definition} {change}"));
    leaves(&schema, &["@d", "Query"], &format!("extend schema @d {{\n  mutation: Change\n}}\n\n{change}"));
    leaves(&schema, &["@d", "Query", "Change"], "extend schema @d");
    let schema = read(&format!("schema {{ query: Query mutation: Mutation subscription: Change }} {definition} {change} {mutation}"));
    let roots = "extend schema {\n  mutation: Mutation\n  subscription: Change\n}";
    leaves(&schema, &["@d", "Query.a"], &format!("{roots}\n\n{change}\n\n{mutation}"));

    let schema = read(&format!("schema @d {{ query: Query }} {definition} {mutation}"));
    leaves(&schema, &["@d", "Query"], &format!("extend schema @d\n\n{mutation}"));
    let schema = read(&format!("schema {{ query: Query }} {definition} {mutation}"));
    leaves(&schema, &["@d", "Query"], mutation);
    let schema = read("\"All.\" schema { query: Query } type Query { a: Int } scalar A");
    leaves(&schema, &["Query"], "scalar A");
    leaves(&schema, &["A"], "\"\"\"All.\"\"\"\nschema {\n  query: Query\n}\n\ntype Query {\n  a: Int\n}");
}
