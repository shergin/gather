//! What fits a schema ([`SchemaBuilder::build_as`]): the code of a server, as a builder of its own,
//! is held to the files that say the schema. Every rule from both sides, with the message and the
//! place of what does not fit.
//!
//! In the text of a file, `‹` and `›` stand around the place of the error. Files and code without
//! a query type are given one.
//!
//! Random schemas with random code for them are for the tests of the crate that checks
//! operations, which can tell what a misfit would do.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

const QUERY: &str = "type Query { q: Int }";

/// The builder of a schema that is the file `schema.graphql`, and one that says where queries
/// start, if this one does not.
fn contract(file: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    b.files([("schema.graphql", file)]);
    if !file.contains("type Query") {
        b.files([("query.graphql", QUERY)]);
    }
    b
}

/// The builder of what the code says, which has the types of `contract` by their numbers.
fn code(contract: &SchemaBuilder, says: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    contract.names().for_each(|name| _ = b.named(name));
    let text = if says.contains("type Query") { says.to_owned() } else { format!("{QUERY} {says}") };
    b.document(&text.parse().unwrap_or_else(|error| panic!("{says}: {error}")));
    b
}

/// Holds the code that says `says` to the file.
fn hold(file: &str, says: &str, missing: &[&str]) -> Result<Schema, ErrorList> {
    hold_ignoring(file, says, missing, &[])
}

/// The same for code that says that these directives of the file do nothing.
fn hold_ignoring(file: &str, says: &str, missing: &[&str], ignored: &[&str]) -> Result<Schema, ErrorList> {
    let contract = contract(file);
    let mut code = code(&contract, says);
    ignored.iter().for_each(|name| _ = code.ignore(name));
    code.build_as(contract, missing)
}

/// The code fits, and what is handed out is the schema of the files.
#[track_caller]
fn fits_without(file: &str, says: &str, missing: &[&str]) {
    is_served(file, says, hold(file, says, missing));
}

/// The same for code that says that these directives of the file do nothing.
#[track_caller]
fn fits_ignoring(file: &str, says: &str, ignored: &[&str]) {
    is_served(file, says, hold_ignoring(file, says, &[], ignored));
}

#[track_caller]
fn is_served(file: &str, says: &str, held: Result<Schema, ErrorList>) {
    let schema = held.unwrap_or_else(|errors| panic!("{says}\ndoes not fit\n{file}\n{errors}"));
    assert_eq!(schema.to_string(), contract(file).build().unwrap().to_string());
}

#[track_caller]
fn fits(file: &str, says: &str) {
    fits_without(file, says, &[]);
}

/// The text without the marks in it, and the span between them, if there are any.
fn unmark(marked: &str) -> (String, Option<Span>) {
    let Some((before, rest)) = marked.split_once('‹') else { return (marked.to_owned(), None) };
    let (inside, after) = rest.split_once('›').expect("a mark where the span ends");
    (format!("{before}{inside}{after}"), Some(Span::new(before.len() as u32, (before.len() + inside.len()) as u32)))
}

/// The code does not fit for one reason, which has this message. It is at the span between the
/// marks in the file, and has no place if there are none.
#[track_caller]
fn misfit_without(marked: &str, says: &str, missing: &[&str], message: &str) {
    let (file, span) = unmark(marked);
    let errors = match hold(&file, says, missing) {
        Ok(_) => panic!("{says}\nfits\n{file}"),
        Err(errors) => errors,
    };
    let found: Vec<&str> = errors.iter().map(Error::message).collect();
    assert_eq!(found, [message], "{says}\nfor\n{file}");
    assert_eq!((errors[0].span(), errors[0].file()), (span, span.map(|_| "schema.graphql")), "the place of: {message}");
    assert_eq!(errors[0].location(), span.map(|span| Location::of(&file, span.start)));
}

#[track_caller]
fn misfit(marked: &str, says: &str, message: &str) {
    misfit_without(marked, says, &[], message);
}

/// Every misfit, as it is written.
#[track_caller]
fn misfits(file: &str, says: &str, missing: &[&str], expected: &[&str]) {
    let errors = hold(file, says, missing).expect_err("the code does not fit");
    assert_eq!(errors.iter().map(Error::to_string).collect::<Vec<_>>(), expected, "{says}\nfor\n{file}");
}

// ---------------------------------------------------------------------------------------
// What is handed out
// ---------------------------------------------------------------------------------------

/// A schema with something of everything that only readers are told.
const SAID: &str = r#"
"The one." schema @mark { query: Query mutation: Change }
"A mark." directive @mark(n: Int = 1) repeatable on SCHEMA | OBJECT | FIELD_DEFINITION | ENUM_VALUE | INPUT_FIELD_DEFINITION
"Where it starts." type Query { "All." users(first: Int! = 10 @deprecated(reason: "old") after: ID = "0"): [Node!]! @mark old: Role @deprecated }
interface Node @mark2 { "Which." id(short: Boolean = false): ID! }
directive @mark2 on INTERFACE | UNION
type User implements Node @mark(n: 2) @mark { id(short: Boolean = false): ID! name: String since: Date }
type Change { add(user: New = { name: "x" }): User }
input New { name: String! @mark role: Role = GUEST }
enum Role { "All." ADMIN @mark GUEST @deprecated(reason: "nobody") }
scalar Date @specifiedBy(url: "https://a")
union Found @mark2 = User | Query
"#;

/// The schema that is handed out is the one of the files, to the number of everything in it,
/// whatever the code says to its readers and in whatever order. What the code gives the
/// interface is not looked at either.
#[test]
fn what_the_files_say_is_served() {
    let plain = contract(SAID).build().unwrap();
    for says in [
        SAID,
        r#"
        enum Role @own { GUEST "Anyone." ADMIN @deprecated }
        input New { role: Role = GUEST @own name: String! = "x" @deprecated(reason: "unused") }
        "Mine." type Change { add(user: New): User! @deprecated(reason: "mine") }
        type User implements Node & Node { since: Date! id("mine" short: Boolean): ID! name: String! @own(of: [1]) }
        directive @own on FIELD
        directive @mark on FIELD
        interface Node { mine: Nowhere! }
        "Mine." scalar Date @specifiedBy(url: "https://b")
        union Found = Query | User
        type Query { old: Role! users(after: ID, first: Int = 10): [Node!]! }
        extend schema @own
        "#,
    ] {
        let says = if says == SAID { says.to_owned() } else { format!("{says} \"Mine.\" schema {{ query: Query mutation: Change }}") };
        let says = says.replace(r#"name: String! = "x""#, "name: String!");
        let schema = hold_ignoring(SAID, &says, &[], &["mark", "mark2"]).unwrap_or_else(|errors| panic!("{errors}"));
        assert_eq!(schema.to_string(), plain.to_string());
        assert_eq!(plain.changes_to(&schema), []);
        for ty in plain.types() {
            assert_eq!(schema.type_named(ty.name()).unwrap().id(), ty.id());
        }
        // A default that the code leaves out stands.
        let first = schema.query_type().field("users").unwrap().argument("first").unwrap();
        assert_eq!((first.default_value(), first.ty(), first.deprecation()), (Some(&Value::from(10)), TypeRef::new(TypeId::INT).non_null(), Some("old")));
    }
}

/// The files of a schema can be anything that makes one: several texts, code, and extensions of
/// what nothing defines. And what the code says can be files too.
#[test]
fn builders_of_every_kind() {
    let mut files = Schema::builder();
    files.extensions_define(true).files([
        ("a", "extend type Query { a(s: S): E }"),
        ("b", "extend scalar S @d extend enum E { A } directive @d on SCALAR"),
        ("c", "extend type Query { b: Int }"),
    ]);
    files.define(TypeKind::Object, "T").field("t", TypeRef::new(TypeId::INT));
    let mut own = Schema::builder();
    files.names().for_each(|name| _ = own.named(name));
    own.files([("code", "type Query { b: Int a(s: S): E }"), ("more", "scalar S type T { t: Int! } enum E { A }")]).ignore("d");
    let schema = own.build_as(files, [""; 0]).unwrap_or_else(|errors| panic!("{errors}"));
    assert_eq!(schema.query_type().fields().iter().map(|field| field.name()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(schema.type_named("T").unwrap().fields().len(), 1);

    // What was said in code has no place. What was extended first is where it is defined.
    let mut files = Schema::builder();
    files.extensions_define(true).files([("a", "type Query { a: T }\nextend enum E { A }")]);
    files.define(TypeKind::Object, "T").field("t", TypeRef::new(TypeId::INT));
    let errors = code(&files, "type Query { a: T } type T { u: Int } scalar E").build_as(files, [""; 0]).unwrap_err();
    assert_eq!(
        errors.to_string(),
        "field `T.t` is in the schema, and not in the code\nfield `T.u` is in the code, and not in the schema\n`E` is an enum in the schema, and a scalar in the code, in a at line 2, column 13"
    );
}

/// If the files make no schema, that is what is told, and nothing of the code.
#[test]
fn files_that_make_no_schema() {
    misfits("type Query {\n a: Nowhere }", "type Query { b: Int c: Int } type T { a: Int }", &["Nothing"], &["type `Nowhere` is not defined, in schema.graphql at line 2, column 5"]);
    let unread = hold("type Query {", "type Query { b: Int }", &["Nothing"]).unwrap_err();
    assert_eq!((unread.len(), unread[0].file(), unread[0].location()), (1, Some("schema.graphql"), Some(Location { line: 1, column: 13 })), "{unread}");
    misfits(
        "extend type Query { a: Int }",
        "type Query { b: Int }",
        &[],
        &["type `Query` is extended, and is not defined: define it, or let extensions define (`extensions_define`), in schema.graphql at line 1, column 13"],
    );
}

// ---------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------

/// A type `X` of each kind: what a message calls it, the kind with its article, and a
/// definition.
const KINDS: [(&str, &str, &str); 6] = [
    ("scalar", "a scalar", "scalar X"),
    ("type", "an object type", "type X { a: Int }"),
    ("interface", "an interface", "interface X { a: Int }"),
    ("union", "a union", "union X = Query"),
    ("enum", "an enum", "enum X { A B }"),
    ("input object", "an input object", "input X { a: Int b: Int! }"),
];

/// What is said after a scalar that the files do not have: its Rust type may be another crate's.
const RENAMED: &str = ": if it has another name there, `register_scalar_as` gives it that";

/// A type that the files do not have is a misfit, by itself and without a place. One that the
/// code does not have is none, as long as nothing in the code leads to it: nobody can be given
/// one.
#[test]
fn types_that_one_of_the_two_has() {
    for (called, _, text) in KINDS {
        fits(text, text);
        fits(text, "");
        let renamed = if called == "scalar" { RENAMED } else { "" };
        misfit("", text, &format!("{called} `X` is in the code, and not in the schema{renamed}"));
    }
    // To name a type in code is not to say that there is one.
    let files = contract("type T { a: Int }");
    let mut own = code(&files, "type T { a: Int }");
    own.named("Nowhere");
    assert!(own.build_as(files, [""; 0]).is_ok());
}

/// Types of one name are of one kind. If they are not, that is the one error: nothing that the one
/// has can be found in the other.
#[test]
fn types_of_another_kind() {
    for (_, was, file) in KINDS {
        for (_, is, says) in KINDS.iter().filter(|(_, is, _)| *is != was) {
            misfit(&file.replacen('X', "‹X›", 1), says, &format!("`X` is {was} in the schema, and {is} in the code"));
        }
    }
}

/// A type with another name is one that is not in the schema, and what was of it is of another
/// type.
#[test]
fn a_type_with_another_name() {
    misfits(
        "type Query {\n  user(d: Date): User\n}\nscalar Date\ntype User { a: Int }",
        "type Query { user(d: Day): Usr } type Usr { a: Int } scalar Day",
        &[],
        &[
            "field `Query.user` is of type `User` in the schema, and of type `Usr` in the code, in schema.graphql at line 2, column 3",
            "argument `Query.user(d:)` is of type `Date` in the schema, and of type `Day` in the code, in schema.graphql at line 2, column 8",
            "type `Usr` is in the code, and not in the schema",
            &format!("scalar `Day` is in the code, and not in the schema{RENAMED}"),
        ],
    );
}

/// What belongs to a type of the specification's own is not compared, and cannot be told anew.
#[test]
fn types_that_are_built_in() {
    fits_ignoring("extend scalar Int @d directive @d on SCALAR", "", &["d"]);
    fits("", "extend scalar Int @d directive @d on SCALAR");
    for (says, message) in
        [("extend type __Type { a: Int }", "type `__Type` is built in, and takes nothing but directives"), ("type Int { a: Int }", "type `Int` is built in, and cannot be defined")]
    {
        let errors = hold("", says, &[]).unwrap_err();
        assert_eq!(errors.iter().map(Error::message).collect::<Vec<_>>(), [message]);
    }
}

// ---------------------------------------------------------------------------------------
// Fields, arguments and input fields
// ---------------------------------------------------------------------------------------

/// A field is in both, and is there once. One with another name is one that is missing and one too
/// many, and nothing more is said of either.
#[test]
fn fields() {
    fits("type T { a: Int b: Int }", "type T { b: Int a: Int }");
    misfit("type T { a: Int ‹b›(c: Int!): Int }", "type T { a: Int }", "field `T.b` is in the schema, and not in the code");
    misfit("type T { a: Int }", "type T { a: Int b(c: Nowhere!): Nowhere }", "field `T.b` is in the code, and not in the schema");
    misfit("type T { a: Int }", "type T { a: Int a: Int }", "field `T.a` is in the code twice");
    misfits("type T { a: Int }", "type T { a: Int b: Int b: Int }", &[], &["field `T.b` is in the code, and not in the schema", "field `T.b` is in the code twice"]);
    misfit("extend type T { ‹b›: Int } type T { a: Int }", "type T { a: Int }", "field `T.b` is in the schema, and not in the code");
    misfits(
        "type T {\n  user: Int\n}",
        "type T { usr: Int }",
        &[],
        &["field `T.user` is in the schema, and not in the code, in schema.graphql at line 2, column 3", "field `T.usr` is in the code, and not in the schema"],
    );
    // Nothing is said of a type with no fields but that.
    misfit("type T { ‹a›: Int }", "type T", "field `T.a` is in the schema, and not in the code");
}

/// An argument is in both, also where it need not be given: a resolver would not be told of it, or
/// would be told for ever that it is not given.
#[test]
fn arguments() {
    let with = |arguments: &str| format!("type T {{ f{arguments}: Int }}");
    fits(&with("(a: Int b: Int)"), &with("(b: Int a: Int)"));
    misfit(&with("(a: Int ‹b›: Int)"), &with("(a: Int)"), "argument `T.f(b:)` is in the schema, and not in the code");
    misfit(&with("(‹b›: Int! = 1)"), &with(""), "argument `T.f(b:)` is in the schema, and not in the code");
    misfit(&with("(a: Int)"), &with("(a: Int b: Int)"), "argument `T.f(b:)` is in the code, and not in the schema");
    misfit(&with(""), &with("(b: Int! = 1)"), "argument `T.f(b:)` is in the code, and not in the schema");
    misfit(&with("(a: Int)"), &with("(a: Int a: Int)"), "argument `T.f(a:)` is in the code twice");
    // The arguments of a field that is of another type are looked at as well: that is two mistakes.
    misfits(
        "type T {\n f(a: Int): Int }",
        "type T { f(b: Int): Float }",
        &[],
        &[
            "field `T.f` is of type `Int` in the schema, and of type `Float` in the code, in schema.graphql at line 2, column 2",
            "argument `T.f(a:)` is in the schema, and not in the code, in schema.graphql at line 2, column 4",
            "argument `T.f(b:)` is in the code, and not in the schema",
        ],
    );
}

#[test]
fn input_fields() {
    fits("input P { a: Int b: Int }", "input P { b: Int a: Int }");
    misfit("input P { a: Int ‹b›: Int }", "input P { a: Int }", "input field `P.b` is in the schema, and not in the code");
    misfit("input P { a: Int }", "input P { a: Int b: Int }", "input field `P.b` is in the code, and not in the schema");
    misfit("input P { a: Int }", "input P { a: Int a: Int }", "input field `P.a` is in the code twice");
    misfit(
        "input P { a: Int ‹b›: Int }",
        "input P { a: Int b: Int! }",
        "input field `P.b` is of type `Int` in the schema, and of type `Int!` in the code, which takes no null where the schema does",
    );
}

/// Code that takes any number of the fields of an input object takes one. Code that takes exactly
/// one does not take two.
#[test]
fn input_objects_of_one_field() {
    let (any, one) = ("input P { a: Int b: ID }", "input P @oneOf { a: Int b: ID }");
    fits(one, one);
    fits(one, any);
    misfit("input ‹P› { a: Int b: ID }", one, "input object `P` is given any number of its fields in the schema, and exactly one in the code");
    misfits(
        "input P { a: Int b: ID }",
        "input P @oneOf { a: Int c: ID }",
        &[],
        &[
            "input object `P` is given any number of its fields in the schema, and exactly one in the code, in schema.graphql at line 1, column 7",
            "input field `P.b` is in the schema, and not in the code, in schema.graphql at line 1, column 18",
            "input field `P.c` is in the code, and not in the schema",
        ],
    );
}

/// Every type of up to two lists around `named`, null or not at every level: with the number of
/// lists, and the levels that are not null, as bits from the outermost in.
fn types_of(named: &str) -> Vec<(String, u32, u32)> {
    let mut types = Vec::new();
    for depth in 0..=2 {
        for strict in 0..1 << (depth + 1) {
            let mark = |level: u32| if strict >> level & 1 == 1 { "!" } else { "" };
            let inner = format!("{}{named}{}", "[".repeat(depth as usize), mark(depth));
            let written = (0..depth).rev().fold(inner, |inner, level| format!("{inner}]{}", mark(level)));
            types.push((written, depth, strict));
        }
    }
    types
}

/// Each type against each other, at every level of lists and null. A field of the code may be null
/// less often than the schema says, an argument and an input field more often, and of another type
/// none of them may be.
#[test]
fn types_at_every_level() {
    let types: Vec<_> = types_of("Int").into_iter().chain(types_of("Float")).enumerate().collect();
    let (mut file, mut says) = (["", "", ""].map(str::to_owned), ["", "", ""].map(str::to_owned));
    let (mut expected, mut pairs) = (BTreeSet::new(), 0);
    for (a, (theirs, deep, strict)) in &types {
        for (b, (own, own_deep, own_strict)) in &types {
            let name = format!("x{a}_{b}");
            for (into, ty) in [(&mut file, theirs), (&mut says, own)] {
                into[0] += &format!("{name}: {ty} ");
                into[1] += &format!("{name}(v: {ty}): Int ");
                into[2] += &format!("{name}: {ty} ");
            }
            pairs += 1;
            let alike = deep == own_deep && (*a < types.len() / 2) == (*b < types.len() / 2);
            let (got, given) = (strict & !own_strict == 0, own_strict & !strict == 0);
            for (at, fits, why) in [
                (format!("field `Got.{name}`"), got, ", which may be null where the schema is not"),
                (format!("argument `Given.{name}(v:)`"), given, ", which takes no null where the schema does"),
                (format!("input field `P.{name}`"), given, ", which takes no null where the schema does"),
            ] {
                if !(alike && fits) {
                    let why = if alike { why } else { "" };
                    expected.insert(format!("{at} is of type `{theirs}` in the schema, and of type `{own}` in the code{why}"));
                }
            }
        }
    }
    assert_eq!(pairs, 28 * 28);
    let whole = |[got, given, input]: [String; 3]| format!("type Got {{ {got} }} type Given {{ {given} }} input P {{ {input} }}");
    let errors = hold(&whole(file), &whole(says), &[]).unwrap_err();
    assert!(errors.iter().all(|error| error.file() == Some("schema.graphql")));
    let found: BTreeSet<String> = errors.iter().map(|error| error.message().to_owned()).collect();
    assert_eq!(found.len(), errors.len(), "each is told once");
    let (missing, more) = (expected.difference(&found).next(), found.difference(&expected).next());
    assert_eq!((missing, more), (None, None), "a misfit that is not told, and one that is none");
    // Of the pairs of one name and depth, 4 + 16 + 64, each level fits in three ways of four.
    assert_eq!(expected.len(), 3 * (28 * 28 - 2 * (3 + 9 + 27)));
}

/// The innermost level of the deepest type there is counts as any other.
#[test]
fn types_at_the_deepest_level() {
    let depth = usize::from(TypeRef::MAX_DEPTH);
    let deep = |named: &str| format!("{}{named}{}", "[".repeat(depth), "]".repeat(depth));
    let text = |got: &str, given: &str| format!("type T {{ f(a: {}): {} }}", deep(given), deep(got));
    fits(&text("Int", "Int!"), &text("Int!", "Int"));
    let errors = hold(&text("Int!", "Int"), &text("Int", "Int!"), &[]).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors}");
    assert!(errors[0].message().ends_with("may be null where the schema is not") && errors[1].message().ends_with("takes no null where the schema does"));
}

/// A type of another name is another type, also where the one could stand for the other. And the
/// place of a misfit is the field, not its type.
#[test]
fn types_of_another_name() {
    let types = "interface I { a: Int } type X implements I { a: Int }";
    misfit(&format!("type T {{ ‹f›: I }} {types}"), &format!("type T {{ f: X }} {types}"), "field `T.f` is of type `I` in the schema, and of type `X` in the code");
    misfit("type T { f(‹a›: Int): Int }", "type T { f(a: Float): Int }", "argument `T.f(a:)` is of type `Int` in the schema, and of type `Float` in the code");
    misfit("type T { f(‹a›: [Int]): Int }", "type T { f(a: Int): Int }", "argument `T.f(a:)` is of type `[Int]` in the schema, and of type `Int` in the code");
    misfit("type T { \"all\" ‹f›: [Int!]! @deprecated }", "type T { f: [[Int!]!]! }", "field `T.f` is of type `[Int!]!` in the schema, and of type `[[Int!]!]!` in the code");
}

// ---------------------------------------------------------------------------------------
// Defaults
// ---------------------------------------------------------------------------------------

/// The default of the schema is the one that stands. The code need not say one, whatever its type
/// has of null, and one that it says is the same value, in whatever way it is written.
#[test]
fn defaults_that_fit() {
    let types = "input P { x: Int = 3 y: [Float!] e: E p: P } enum E { A B } scalar Any input One @oneOf { a: Int b: Int }";
    for (ty, theirs, own) in [
        // As it is written, and not said at all.
        ("Int", "1", "1"),
        ("Int! | Int", "1", "1"),
        ("Int", "1", ""),
        ("Int!", "1", ""),
        ("Int! | Int", "1", ""),
        ("Int", "null", "null"),
        ("Int", "null", ""),
        ("Int", "", ""),
        // A number, and an identifier.
        ("Float", "1", "1.0"),
        ("Float", "1.0", "1"),
        ("Float", "100", "1e2"),
        ("ID", "1", "\"1\""),
        ("String", "\"a\\u0062\"", "\"\"\"ab\"\"\""),
        // One value for a list of it, at every level.
        ("[Int]", "[1]", "1"),
        ("[Int!]!", "1", "[1]"),
        ("[[Float]]", "[[1]]", "1.0"),
        ("[[Int]]", "[[1]]", "[1]"),
        ("[E]", "A", "[A]"),
        ("[Int]", "[]", "[]"),
        // Fields in another order, and each field as a value by itself.
        ("P", "{ x: 1, e: A }", "{ e: A, x: 1 }"),
        ("[P]", "{ x: 1, y: [1, 2] }", "[{ y: [1.0, 2.0], x: 1 }]"),
        ("P", "{ p: { x: 1, y: 2 } }", "{ p: { y: [2], x: 1 } }"),
        // What a field is where it is not given is the schema's to say.
        ("P", "{}", "{ x: 3 }"),
        ("P", "{ x: 3, e: B }", "{ e: B }"),
        ("One", "{ a: 1 }", "{ a: 1 }"),
        // A scalar of the schema's own takes values as they are.
        ("Any", "{ a: [1, X] }", "{ a: [1, X] }"),
    ] {
        let (ty, own_ty) = ty.split_once(" | ").unwrap_or((ty, ty));
        let with = |ty: &str, default: &str| match default {
            "" => format!("type T {{ f(a: {ty}): Int }} input Q {{ a: {ty} }} {types}"),
            default => format!("type T {{ f(a: {ty} = {default}): Int }} input Q {{ a: {ty} = {default} }} {types}"),
        };
        fits(&with(ty, theirs), &with(own_ty, own));
    }
}

/// Another default is a misfit, and so is one where the schema has none: whoever reads the code
/// would think that it stands.
#[test]
fn defaults_that_do_not_fit() {
    let types = "input P { x: Int = 3 y: [Float!] } enum E { A B } scalar Any";
    for (ty, theirs, own) in [
        ("Int", "1", "2"),
        ("Int! | Int", "1", "2"),
        ("Int", "1", "null"),
        ("Int! | Int", "1", "null"),
        ("Int", "null", "1"),
        ("Int", "", "1"),
        ("Int", "", "null"),
        ("Int! | Int", "", "0"),
        ("Float", "1", "1.5"),
        ("String", "\"a\"", "\"b\""),
        ("String", "\"\"", "null"),
        ("ID", "1", "\"01\""),
        ("E", "A", "B"),
        ("[Int]", "[1]", "[1, 1]"),
        ("[Int]", "[]", "null"),
        ("[Int]", "[null]", "null"),
        ("[Int]", "[1, 2]", "[2, 1]"),
        ("[[Int]]", "[1, 2]", "[[1, 2]]"),
        ("P", "{}", "{ x: 4 }"),
        ("P", "{}", "{ x: null }"),
        ("P", "{}", "{ y: [] }"),
        ("P", "{ y: null }", "{}"),
        ("P", "null", "{}"),
        // What a scalar of the schema's own makes of a value is not known.
        ("Any", "1", "1.0"),
        ("Any", "[1]", "1"),
        ("Any", "{ a: 1, b: 2 }", "{ b: 2, a: 1 }"),
        // What is no value of the type is not the same as one that is.
        ("Int", "1", "\"1\""),
        ("E", "A", "C"),
        ("E", "A", "\"A\""),
        ("Int", "1", "1.0"),
        ("P", "{}", "{ z: 1 }"),
        ("[Int!]", "[]", "[null]"),
    ] {
        let (ty, own_ty) = ty.split_once(" | ").unwrap_or((ty, ty));
        let written = |default: &str| if default.is_empty() { String::new() } else { format!(" = {default}") };
        let is = if theirs.is_empty() { "has no default in the schema".to_owned() } else { format!("is `{}` in the schema where it is not given", spelled(theirs)) };
        let message = |what: &str| format!("{what} {is}, and is `{}` in the code", spelled(own));
        let argument = |ty: &str, default: &str| format!("type T {{ f(‹a›: {ty}{}): Int }} {types}", written(default));
        misfit(&argument(ty, theirs), &unmark(&argument(own_ty, own)).0, &message("argument `T.f(a:)`"));
        let field = |ty: &str, default: &str| format!("input Q {{ ‹a›: {ty}{} }} {types}", written(default));
        misfit(&field(ty, theirs), &unmark(&field(own_ty, own)).0, &message("input field `Q.a`"));
    }
}

/// A default as a message has it.
fn spelled(default: &str) -> String {
    let document: Document = format!("type T {{ f(a: Int = {default}): Int }}").parse().unwrap();
    let Some(manifold_syntax::Definition::Type(ty)) = document.definitions().iter().next() else { panic!("it is a type") };
    Value::of(ty.fields().iter().next().unwrap().arguments().iter().next().unwrap().default_value().unwrap()).unwrap().to_string()
}

/// Of an argument that is of another type only that is told, and not that its default is another.
#[test]
fn a_default_of_another_type() {
    misfit("type T { f(‹a›: Int = 1): Int }", "type T { f(a: Float = 2.5): Int }", "argument `T.f(a:)` is of type `Int` in the schema, and of type `Float` in the code");
    misfit(
        "type T { f(‹a›: Int): Int }",
        "type T { f(a: Int! = 1): Int }",
        "argument `T.f(a:)` is of type `Int` in the schema, and of type `Int!` in the code, which takes no null where the schema does",
    );
}

/// The default of a field of an input object can be another in the two, and is then told where it
/// is, and not again in every default that leaves the field out.
#[test]
fn a_default_inside_a_default() {
    misfit(
        "type T { f(p: P = {}): Int } input P { ‹x›: Int = 1 }",
        "type T { f(p: P = {}): Int } input P { x: Int = 2 }",
        "input field `P.x` is `1` in the schema where it is not given, and is `2` in the code",
    );
}

// ---------------------------------------------------------------------------------------
// Enums, unions and interfaces
// ---------------------------------------------------------------------------------------

/// An enum has the same values in both, whether clients give them or are given them.
#[test]
fn values_of_an_enum() {
    fits("enum E { A B }", "enum E { B A }");
    misfit("enum E { A ‹B› }", "enum E { A }", "value `E.B` is in the schema, and not in the code");
    misfit("enum E { A }", "enum E { A B }", "value `E.B` is in the code, and not in the schema");
    misfit("enum E { A }", "enum E { A A }", "value `E.A` is in the code twice");
    misfits(
        "enum E {\n  RED\n}",
        "enum E { Red }",
        &[],
        &["value `E.RED` is in the schema, and not in the code, in schema.graphql at line 2, column 3", "value `E.Red` is in the code, and not in the schema"],
    );
}

/// A union has the same object types in both. What is not in the code at all is told as that, and
/// what is not in the schema at all is told by itself.
#[test]
fn members_of_a_union() {
    let types = "type A { a: Int } type B { a: Int }";
    let of = |members: &str| format!("union U = {members} {types}");
    fits(&of("A | B"), &of("B | A"));
    misfit("union U = A | B type A { a: Int } type ‹B› { a: Int }", &of("A"), "type `B` is in union `U` in the schema, and not in the code");
    misfit(&of("A"), &of("A | B"), "type `B` is in union `U` in the code, and not in the schema");
    misfit("union U = A | B type A { a: Int } type ‹B› { a: Int }", "union U = A type A { a: Int }", "type `B` is in union `U`, and is not in the code");
    misfit("union U = A type A { a: Int }", &of("A | B"), "type `B` is in the code, and not in the schema");
    fits_without(&of("A | B"), "union U = A type A { a: Int }", &["B"]);
    // One for each union that it is in.
    misfits(
        &format!("union U = A | B union V = B\n{types}"),
        "union U = A union V type A { a: Int }",
        &[],
        &[
            "type `B` is in union `U`, and is not in the code, in schema.graphql at line 2, column 24",
            "type `B` is in union `V`, and is not in the code, in schema.graphql at line 2, column 24",
        ],
    );
}

/// The object types of an interface are to it what its members are to a union. What the interface
/// has, and which interfaces it implements itself, is not looked at.
#[test]
fn types_that_implement_an_interface() {
    let of = |a: &str, b: &str| format!("interface I {{ x: Int }} type A {a} {{ x: Int }} type B {b} {{ x: Int }}");
    let is = "implements I";
    fits(&of(is, is), &of(is, is));
    misfit("interface I { x: Int } type A implements I { x: Int } type ‹B› implements I { x: Int }", &of(is, ""), "type `B` implements interface `I` in the schema, and not in the code");
    misfit(&of(is, ""), &of(is, is), "type `B` implements interface `I` in the code, and not in the schema");
    misfit(
        "interface I { x: Int } type A implements I { x: Int } type ‹B› implements I { x: Int }",
        "interface I type A implements I { x: Int }",
        "type `B` implements interface `I`, and is not in the code",
    );
    misfit("interface I { x: Int } type A implements I { x: Int }", &of(is, is), "type `B` is in the code, and not in the schema");
    fits_without(&of(is, is), "interface I type A implements I { x: Int }", &["B"]);

    let file = "interface I { x: Int } interface J implements I { x: Int y: Int } type A implements I & J { x: Int y: Int }";
    for interfaces in ["interface I interface J", "interface I { z: Nowhere } interface J { x(a: Int!): [Int] }", "interface I implements J { x: Int y: Int } interface J { x: Int y: Int }"]
    {
        fits(file, &format!("{interfaces} type A implements J & I {{ x: Int y: Int }}"));
    }
    misfit(&file.replace("type A", "type ‹A›"), "interface I interface J type A implements J { x: Int y: Int }", "type `A` implements interface `I` in the schema, and not in the code");
    // The code may name a type that is said to be missing in what the type is listed in.
    fits_without("union U = A | B type A { a: Int } type B { a: Int }", "union U = A | B type A { a: Int }", &["B"]);
    // An interface that the code does not have has nothing that could be compared.
    fits("interface I { x: Int } type A implements I { x: Int }", "type A { x: Int }");
}

/// What lists an object type says when it is a type of another kind in the code: it is not among
/// those of a union or an interface there.
#[test]
fn an_object_type_of_another_kind_leaves_its_lists() {
    misfits(
        "union U = X | Query\ninterface I { a: Int }\ntype X implements I { a: Int }",
        "union U = Query interface I { a: Int } enum X { A }",
        &[],
        &[
            "type `X` is in union `U` in the schema, and not in the code, in schema.graphql at line 3, column 6",
            "type `X` implements interface `I` in the schema, and not in the code, in schema.graphql at line 3, column 6",
            "`X` is an object type in the schema, and an enum in the code, in schema.graphql at line 3, column 6",
        ],
    );
    // A union that is an interface is neither, and nothing is said of its members.
    misfit("union ‹U› = Query", "interface U { a: Int }", "`U` is a union in the schema, and an interface in the code");
}

// ---------------------------------------------------------------------------------------
// Where operations start
// ---------------------------------------------------------------------------------------

/// Operations start where the schema says. Code that says nothing of it fits, whatever its types
/// are called, and code that says something says the same.
#[test]
fn root_types() {
    let types = "type Query { a: Int } type A { a: Int } type B { a: Int } type Mutation { a: Int } type Subscription { a: Int }";
    let with = |roots: &str| format!("schema {{ {roots} }} {types}");
    let file = with("query: A mutation: B");
    for says in [types, &with("query: A"), &with("query: A mutation: B"), &with("mutation: B query: A"), &with("mutation: B")] {
        fits(&file, says);
    }
    // Types of the default names that the schema does not start at are like any other type.
    fits(&with("query: A"), types);
    fits(types, types);
    fits(types, &with("query: Query"));
    fits(types, &with("query: Query mutation: Mutation subscription: Subscription"));

    let at = |roots: &str| format!("schema {{ {roots} }} {types}");
    misfit(&at("‹query: A› mutation: B"), &with("query: Query"), "queries start at `A` in the schema, and at `Query` in the code");
    misfit(&at("query: A ‹mutation: B›"), &with("query: A mutation: Mutation"), "mutations start at `B` in the schema, and at `Mutation` in the code");
    misfit(&at("query: A ‹subscription: B›"), &with("query: A subscription: Query"), "subscriptions start at `B` in the schema, and at `Query` in the code");
    misfit(&with("query: A"), &with("query: A mutation: B"), "mutations start at `B` in the code, and the schema has none");
    misfit(&with("query: A"), &with("query: A subscription: B"), "subscriptions start at `B` in the code, and the schema has none");
    // By the names of its types, the schema says it nowhere.
    misfit(types, &with("query: A"), "queries start at `Query` in the schema, and at `A` in the code");
}

/// The type that operations start at is in the code. Nothing leads to it but that, so that it is
/// told here.
#[test]
fn root_types_that_are_not_in_the_code() {
    let file = "type Query { a: Int } type Mutation { a: Int } type Subscription { a: Int }";
    let run = |names: &[&str], missing: &[&str]| {
        let files = contract(file);
        let text: String = names.iter().map(|name| format!("type {name} {{ a: Int }} ")).collect();
        let mut own = Schema::builder();
        files.names().for_each(|name| _ = own.named(name));
        own.document(&text.parse().unwrap());
        own.build_as(files, missing).map(drop).map_err(|errors| errors.iter().map(Error::to_string).collect::<Vec<_>>())
    };
    let other = |called: &str, name: &str, column: u32| format!("{called} start at `{name}`, which is not in the code, in schema.graphql at line 1, column {column}");
    let (query, mutation, subscription) = (other("queries", "Query", 6), other("mutations", "Mutation", 28), other("subscriptions", "Subscription", 53));
    assert_eq!(run(&["Mutation", "Subscription"], &[]), Err(vec![query.clone()]));
    assert_eq!(run(&["Query", "Subscription"], &[]), Err(vec![mutation.clone()]));
    assert_eq!(run(&["Query", "Mutation"], &[]), Err(vec![subscription.clone()]));
    assert_eq!(run(&["Query"], &["Mutation"]), Err(vec![subscription]));
    assert_eq!(run(&["Query"], &["Subscription", "Mutation"]), Ok(()));
    // Without the one for queries there is no service, so that it cannot be missing.
    assert_eq!(run(&["Mutation", "Subscription"], &["Query"]), Err(vec!["`Query` cannot be missing: queries start there".to_owned(), query]));
}

// ---------------------------------------------------------------------------------------
// What is missing
// ---------------------------------------------------------------------------------------

/// What is missing and is named fits. What is missing and is not named is a misfit, and so is each
/// name that says something else.
#[test]
fn what_is_missing() {
    let file = "type Query { user: User search(text: String!): [Found!] } type User { id: ID! posts(first: Int): [Post!]! } type Post { by: User } union Found = User | Post type Mutation { a: Int b: Int }";
    let user = "type User { id: ID! posts(first: Int): [Post!]! }";
    fits_without(file, &format!("type Query {{ user: User }} {user} type Post {{ by: User }}"), &["Query.search", "Mutation"]);
    // Only what is missing leads to `Post` and `Found`, and nothing has to be said of them.
    fits_without(file, "type Query { user: User } type User { id: ID! }", &["Query.search", "User.posts", "Mutation"]);
    fits_without(file, "type Query { user: User } type User { id: ID! } type Mutation { b: Int }", &["Mutation.a", "Query.search", "User.posts"]);
    // It can be said all the same, and twice.
    fits_without(file, "type Query", &["Query.user", "Query.search", "User", "Post.by", "Mutation", "Query.user", "Mutation.a"]);

    misfits(
        file,
        "type Query { user: User } type User { id: ID! }",
        &["User.posts"],
        &[
            "mutations start at `Mutation`, which is not in the code, in schema.graphql at line 1, column 163",
            "field `Query.search` is in the schema, and not in the code, in schema.graphql at line 1, column 25",
        ],
    );
    // A field of a type that operations start at is not the type.
    misfit_without("type Query { a: Int } type ‹Mutation› { a: Int }", "type Query { a: Int }", &["Mutation.a"], "mutations start at `Mutation`, which is not in the code");
}

/// A name that cannot be missing says why, and has no place.
#[test]
fn what_cannot_be_missing() {
    let file = "type Query { a: Int b: Int } scalar S interface I { a: Int } type T { a: Int b: Int } union U = T enum E { A } input P { a: Int }";
    let what = "what can be missing is an object type, or a field of one";
    let cases = [
        // Something that the schema does not have.
        ("Nope", "the schema has no type `Nope`".to_owned()),
        ("Nope.a", "the schema has no type `Nope`".to_owned()),
        ("query", "the schema has no type `query`".to_owned()),
        ("T.c", "`T` has no field `c` in the schema".to_owned()),
        ("T.", "`T` has no field `` in the schema".to_owned()),
        ("T.a.b", "`T` has no field `a.b` in the schema".to_owned()),
        ("T.__typename", "`T` has no field `__typename` in the schema".to_owned()),
        ("", "the schema has no type ``".to_owned()),
        (".a", "the schema has no type ``".to_owned()),
        (" T", "the schema has no type ` T`".to_owned()),
        ("T.b(x:)", "`T` has no field `b(x:)` in the schema".to_owned()),
        // Something that is neither an object type nor a field of one.
        ("S", format!("`S` is a scalar: {what}")),
        ("I", format!("`I` is an interface: {what}")),
        ("I.a", format!("`I` is an interface: {what}")),
        ("U", format!("`U` is a union: {what}")),
        ("E", format!("`E` is an enum: {what}")),
        ("E.A", format!("`E` is an enum: {what}")),
        ("P", format!("`P` is an input object: {what}")),
        ("P.a", format!("`P` is an input object: {what}")),
        // Something that is there.
        ("Query", "queries start there".to_owned()),
        ("Query.a", "the code has it".to_owned()),
        ("T", "the code has it".to_owned()),
        ("T.a", "the code has it".to_owned()),
    ];
    let says = "type Query { a: Int b: Int } type T { a: Int } union U = T";
    for (name, problem) in &cases {
        misfit_without(file, says, &["T.b", name], &format!("`{name}` cannot be missing: {problem}"));
    }
    // All of them together, in their order.
    let names: Vec<&str> = cases.iter().map(|(name, _)| *name).chain(["T.b"]).collect();
    let expected: Vec<String> = cases.iter().map(|(name, problem)| format!("`{name}` cannot be missing: {problem}")).collect();
    misfits(file, says, &names, &expected.iter().map(String::as_str).collect::<Vec<_>>());
    // What every schema has is none of this one's.
    for (name, ty) in [("Int", "Int"), ("__Type", "__Type"), ("__Type.name", "__Type")] {
        misfit_without(file, says, &["T.b", name], &format!("`{name}` cannot be missing: `{ty}` is built in"));
    }
}

/// A field that is said to be missing and is there is that one misfit, if it is as it should be. If
/// it is not, that is another.
#[test]
fn a_missing_field_that_is_there() {
    let file = "type T {\n a(x: Int): Int\n b: Int\n}";
    misfit_without(file, file, &["T.a"], "`T.a` cannot be missing: the code has it");
    misfits(
        file,
        "type T { a: Float b: Int }",
        &["T.a"],
        &[
            "`T.a` cannot be missing: the code has it",
            "field `T.a` is of type `Int` in the schema, and of type `Float` in the code, in schema.graphql at line 2, column 2",
            "argument `T.a(x:)` is in the schema, and not in the code, in schema.graphql at line 2, column 4",
        ],
    );
    // A type that is said to be missing and is there is held to the schema as any other.
    misfits(file, "type T { b: Int }", &["T"], &["`T` cannot be missing: the code has it", "field `T.a` is in the schema, and not in the code, in schema.graphql at line 2, column 2"]);
}

/// The names of what is missing can be strings of any kind.
#[test]
fn names_of_what_is_missing() {
    let file = "type Query { a: Int b: Int }";
    for given in [vec![String::from("Query.b")], [Box::<str>::from("Query.b")].map(String::from).into()] {
        let files = contract(file);
        assert!(code(&files, "type Query { a: Int }").build_as(files, &given).is_ok());
    }
    let files = contract(file);
    assert!(code(&files, file).build_as(files, None::<&str>).is_ok());
}

// ---------------------------------------------------------------------------------------
// Scalars and checks
// ---------------------------------------------------------------------------------------

/// Gives the scalar `name` a check that takes integers up to `most`.
fn at_most(b: &mut SchemaBuilder, name: &str, most: i32) {
    let id = b.named(name);
    let _ = b.ty(id).check(move |value| match value.as_i32() {
        Some(number) if number <= most => Ok(()),
        _ => Err(format!("it is more than {most}")),
    });
}

/// What a scalar takes is what its check in the code takes, wherever a value of it is made: in a
/// request, and in the defaults of the files. A check that the files were given stands if the code
/// has none.
#[test]
fn checks_of_scalars() {
    let file = "type Query { f(s: Small = 5): Int } scalar Small";
    let problem = |own: Option<i32>, theirs: Option<i32>, value: i32| {
        let mut files = contract(file);
        theirs.into_iter().for_each(|most| at_most(&mut files, "Small", most));
        let mut says = code(&files, file);
        own.into_iter().for_each(|most| at_most(&mut says, "Small", most));
        let schema = says.build_as(files, [""; 0]).map_err(|errors| errors.to_string())?;
        let small = TypeRef::new(schema.type_named("Small").unwrap().id());
        schema.coerce(&Value::from(value), small, &|_| None).map(drop).map_err(|mismatch| mismatch.problem)
    };
    assert_eq!(problem(None, None, 100), Ok(()));
    assert_eq!(problem(Some(9), None, 9), Ok(()));
    assert_eq!(problem(Some(9), None, 10), Err("it is more than 9".to_owned()));
    assert_eq!(problem(None, Some(7), 8), Err("it is more than 7".to_owned()));
    // The one of the code takes the place of the other, in both directions.
    assert_eq!(problem(Some(9), Some(7), 8), Ok(()));
    assert_eq!(problem(Some(6), Some(7), 7), Err("it is more than 6".to_owned()));
    // A default that the code would refuse is wrong in the files.
    let refused = "the default of argument `Query.f(s:)` is `5`, which is not a value of `Small`: it is more than 4, in schema.graphql at line 1, column 16";
    assert_eq!(problem(Some(4), None, 1), Err(refused.to_owned()));
    assert_eq!(problem(Some(4), Some(7), 1), Err(refused.to_owned()));
    assert_eq!(problem(Some(9), Some(4), 1), Ok(()));
}

/// A check is carried over to a scalar that the files only extend, and by its name, whatever
/// number the scalar has.
#[test]
fn checks_of_scalars_that_are_extended() {
    let mut files = Schema::builder();
    files.extensions_define(true).files([("a", "type Query { f(s: Small = 5): Int } extend scalar Small @d directive @d on SCALAR")]);
    let mut says = code(&files, "type Query { f(s: Small): Int } scalar Small");
    at_most(&mut says, "Small", 4);
    let errors = says.build_as(files, [""; 0]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
    assert!(errors[0].message().ends_with("it is more than 4"), "{errors}");

    let files = contract("type Query { f(s: Small = 5): Int } scalar Small");
    let mut says = Schema::builder();
    says.named("Other");
    at_most(&mut says, "Small", 4);
    says.document(&"type Query { f(s: Small): Int } scalar Small".parse().unwrap());
    assert!(says.build_as(files, [""; 0]).unwrap_err()[0].message().ends_with("it is more than 4"));
}

/// A check of something that is no scalar in the files is not carried over, and what is wrong is
/// told of the code.
#[test]
fn checks_of_what_is_no_scalar() {
    let files = contract("type Query { f(s: Small = A): Int } enum Small { A }");
    let mut says = code(&files, "type Query { f(s: Small): Int } scalar Small");
    at_most(&mut says, "Small", 4);
    assert_eq!(says.build_as(files, [""; 0]).unwrap_err().to_string(), "`Small` is an enum in the schema, and a scalar in the code, in schema.graphql at line 1, column 42");
    // Nor one of a type that every schema has: the files are right, and the code has two mistakes.
    let files = contract("type Query { f(s: Int = 5): Int }");
    let mut says = code(&files, "type Query { f(s: Int): Int g: Int }");
    at_most(&mut says, "Int", 4);
    assert_eq!(
        says.build_as(files, [""; 0]).unwrap_err().to_string(),
        "type `Int` is built in, and cannot have a check of its values\nfield `Query.g` is in the code, and not in the schema"
    );
}

/// What either builder was told to ask of the schema is asked of the one that is handed out, first
/// what the files were told. It is asked once the code fits.
#[test]
fn what_either_builder_was_told_to_verify() {
    let file = "type Query { \"a field\" a: Int b: Int }";
    let run = |says: &str, files_say: &'static [&'static str], code_says: &'static [&'static str]| {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut files = contract(file);
        let mut own = code(&files, says);
        for (b, name, says) in [(&mut own, "code", code_says), (&mut files, "files", files_say)] {
            let asked = asked.clone();
            b.verify(move |schema| {
                assert_eq!(schema.query_type().field("a").unwrap().description(), Some("a field"));
                asked.lock().unwrap().push(name);
                says.iter().map(|text| text.to_string()).collect()
            });
        }
        let result = own.build_as(files, [""; 0]).map(drop).map_err(|errors| errors.to_string());
        let asked = asked.lock().unwrap().clone();
        (result, asked)
    };
    assert_eq!(run("type Query { a: Int b: Int }", &[], &[]), (Ok(()), vec!["files", "code"]));
    assert_eq!(run("type Query { a: Int b: Int }", &["no"], &[]), (Err("no".to_owned()), vec!["files", "code"]));
    assert_eq!(run("type Query { a: Int b: Int }", &[], &["never"]), (Err("never".to_owned()), vec!["files", "code"]));
    assert_eq!(run("type Query { a: Int b: Int }", &["no", "not"], &["never"]), (Err("no\nnot\nnever".to_owned()), vec!["files", "code"]));
    assert_eq!(run("type Query { a: Int }", &["no"], &["never"]), (Err("field `Query.b` is in the schema, and not in the code, in schema.graphql at line 1, column 31".to_owned()), vec![]));
}

/// A reason that something above either builder has to refuse the schema is among the errors: that
/// of the files with what is wrong with them, and that of the code with what does not fit.
#[test]
fn what_either_builder_was_told_to_refuse() {
    let file = "type Query { a: Int }";
    let run = |says: &str, files_refuse: bool, code_refuses: bool| {
        let mut files = contract(file);
        let mut own = code(&files, says);
        if files_refuse {
            files.refuse("not these files");
        }
        if code_refuses {
            own.refuse("not this code");
        }
        own.build_as(files, [""; 0]).map(drop).map_err(|errors| errors.iter().map(Error::to_string).collect::<Vec<_>>())
    };
    assert_eq!(run(file, false, true), Err(vec!["not this code".to_owned()]));
    assert_eq!(run(file, true, true), Err(vec!["not these files".to_owned()]));
    assert_eq!(run("type Query { a: Int b: Int }", false, true), Err(vec!["not this code".to_owned(), "field `Query.b` is in the code, and not in the schema".to_owned()]));
}

// ---------------------------------------------------------------------------------------
// Code that is no schema by itself, and numbers
// ---------------------------------------------------------------------------------------

/// The code is held to the schema and not to the rules of one: half of it may be missing.
#[test]
fn code_that_is_no_schema() {
    let file = "
        directive @d(n: Int) on OBJECT | FIELD_DEFINITION
        interface Node { id: ID! }
        type Query @d(n: 1) { node(p: P = { x: 1 }): Node a: Int @d }
        type User implements Node { id: ID! e: E }
        input P { x: Int! y: E = A }
        enum E { A B }
    ";
    for says in [
        // An interface without fields, and one that its types do not have the fields of.
        "interface Node type Query { node(p: P): Node a: Int } type User implements Node { id: ID! e: E } input P { x: Int! y: E } enum E { A B }",
        "interface Node { other: Int } type Query { node(p: P): Node a: Int } type User implements Node { id: ID! e: E } input P { x: Int! y: E } enum E { A B }",
        // A directive that only the files define, and one that is applied where it cannot be.
        "interface Node type Query @d(n: \"x\", m: 1) { node(p: P @d): Node a: Int @nowhere } type User implements Node @d @d { id: ID! @deprecated(reason: 1) e: E } input P { x: Int! y: E } enum E { A B }",
        // Names that are the language's own, of what is not looked at.
        "interface Node { __id: Int } directive @__d on FIELD type Query { node(p: P): Node a: Int } type User implements Node { id: ID! e: E } input P { x: Int! y: E } enum E { A B }",
    ] {
        assert!(says.parse::<Schema>().is_err(), "this is a schema by itself: {says}");
        fits_ignoring(file, says, &["d"]);
    }
}

/// What the builder of the code could not take is told with what does not fit.
#[test]
fn errors_of_the_code() {
    let files = contract("type Query { a: Int } type T { a: Int }");
    let mut own = code(&files, "type Query { a: Int } type T { b: Int }");
    own.define(TypeKind::Enum, "T").value("A");
    let id = own.directive("d").id();
    own.directive("d");
    own.apply(id);
    assert_eq!(
        own.build_as(files, [""; 0]).unwrap_err().iter().map(Error::message).collect::<Vec<_>>(),
        [
            "type `T` is defined twice",
            "directive `@d` is defined twice",
            "type `T` is an object type, and cannot have values",
            "field `T.a` is in the schema, and not in the code",
            "field `T.b` is in the code, and not in the schema",
        ]
    );
}

/// What is wrong with a text of the code is told by its place there, and not by one in the files.
#[test]
fn errors_in_the_texts_of_the_code() {
    let files = contract("type Query { a: Int } type T { a: Int }");
    let mut own = Schema::builder();
    files.names().for_each(|name| _ = own.named(name));
    own.files([("one.code", "type Query { a: Int }"), ("two.code", "type T { b: Int }\n\ntype T { a: Int }")]);
    let errors = own.build_as(files, [""; 0]).unwrap_err();
    assert_eq!(
        errors.to_string(),
        "type `T` is defined twice, in two.code at line 3, column 6\nfield `T.a` is in the schema, and not in the code, in schema.graphql at line 1, column 32\nfield `T.b` is in the code, and not in the schema"
    );
}

/// A text of the code that cannot be read is told of: what it says is not known, also if all else
/// fits.
#[test]
fn a_text_of_the_code_that_cannot_be_read() {
    let files = contract("type Query { a: Int }");
    let mut own = code(&files, "type Query { a: Int }");
    own.files([("broken.code", "type T {")]);
    let errors = own.build_as(files, [""; 0]).unwrap_err();
    assert_eq!((errors.len(), errors[0].file()), (1, Some("broken.code")), "{errors}");
}

/// A type that something in the code leads to is in the code, or is said to be missing. This is so
/// of every kind of type, and of every way to lead to one.
#[test]
fn types_that_the_code_names_and_does_not_have() {
    for (file, says) in [
        ("type Query { x: X } type X { a: Int }", "type Query { x: X }"),
        ("type Query { x: [X!] } enum X { A }", "type Query { x: [X!] }"),
        ("type Query { a(x: X): Int } scalar X", "type Query { a(x: X): Int }"),
        ("type Query { a(x: X): Int } input X { a: Int }", "type Query { a(x: X): Int }"),
        ("type Query { a(p: P): Int } input P { x: X } enum X { A }", "type Query { a(p: P): Int } input P { x: X }"),
        ("type Query { u: U } union U = Query | X type X { a: Int }", "type Query { u: U } union U = Query | X"),
        ("type Query { x: X } interface X { a: Int } type T implements X { a: Int }", "type Query { x: X } type T implements X { a: Int }"),
    ] {
        let errors = hold(file, says, &[]).expect_err(says);
        assert!(errors.len() == 1 && errors[0].message().contains("`X`") && errors[0].message().contains("not in the code"), "{says}: {errors}");
    }
    fits_without("type Query { x: X } type X { a: Int }", "type Query", &["Query.x"]);
}

/// Code that adds to where operations start says where they do, as code that says all of it does.
#[test]
fn a_root_type_that_an_extension_of_the_code_says() {
    let types = "type A { a: Int } type B { a: Int } type Query { a: Int }";
    misfit(&format!("schema {{ query: Query ‹mutation: A› }} {types}"), &format!("extend schema {{ mutation: B }} {types}"), "mutations start at `A` in the schema, and at `B` in the code");
}

/// The numbers that the builder of the code gave are those of the schema, or it is told that they
/// are not: of the first type that has another one, and only if all else fits.
#[test]
fn types_numbered_in_another_order() {
    let file = "type Query { a: A b: B } type A { a: Int } type B { a: Int }";
    let run = |names: &[&str], says: &str| {
        let mut own = Schema::builder();
        names.iter().for_each(|name| _ = own.named(name));
        own.document(&says.parse().unwrap());
        own.build_as(contract(file), [""; 0]).map(drop).map_err(|errors| errors.to_string())
    };
    let other = |name: &str| Err(format!("type `{name}` has another number in the code than in the schema: the code has to name the types of the schema first, in their order"));
    assert_eq!(run(&["Query", "A", "B"], file), Ok(()));
    assert_eq!(run(&[], file), Ok(()), "the same text gives the same numbers");
    // More than the files have can be named after them, and not between.
    assert_eq!(run(&["Query", "A", "B", "Nowhere"], file), Ok(()));
    assert_eq!(run(&["Query", "Nowhere", "A", "B"], file), other("A"));
    assert_eq!(run(&["Nowhere"], file), other("Query"));
    assert_eq!(run(&["Query", "B"], file), other("B"));
    assert_eq!(run(&["B", "A"], file), other("B"));
    // What does not fit may be the reason.
    assert_eq!(
        run(&["Query", "B"], "type Query { a: A b: B } type A { a: Int } type B"),
        Err("field `B.a` is in the schema, and not in the code, in schema.graphql at line 1, column 53".to_owned())
    );
}

// ---------------------------------------------------------------------------------------
// All of it together
// ---------------------------------------------------------------------------------------

/// The misfits come in the order of the schema, each with its place: what is not missing, where
/// operations start, each type with what is in it, and then what the schema does not have.
#[test]
fn the_order_of_misfits() {
    let file = "
type Query {
  users(first: Int = 10, by: Order): [User!]!
  found: Found
}
type User implements Node {
  id: ID!
  name: String!
}
enum Order { NAME AGE }
union Found = User | Post
type Post { title: String }
interface Node { id: ID! }
input Filter { a: Int! = 1 b: Int }
type Mutation { a: Int }
scalar Date";
    let says = "
        type Extra { a: Int }
        enum Order { AGE SIZE NAME NAME }
        interface Node
        schema { query: Query subscription: User }
        input Filter { b: Int! a: Int = 2 }
        enum Date { A }
        union Found = User | Extra | Query
        type User { name: String id: ID! }
        type Query { users(first: Int = 20): [User!] old: Int }";
    misfits(
        file,
        says,
        &["Query.found", "Post.body"],
        &[
            "`Post.body` cannot be missing: `Post` has no field `body` in the schema",
            "mutations start at `Mutation`, which is not in the code, in schema.graphql at line 15, column 6",
            "subscriptions start at `User` in the code, and the schema has none",
            "field `Query.old` is in the code, and not in the schema",
            "field `Query.users` is of type `[User!]!` in the schema, and of type `[User!]` in the code, which may be null where the schema is not, in schema.graphql at line 3, column 3",
            "argument `Query.users(by:)` is in the schema, and not in the code, in schema.graphql at line 3, column 26",
            "argument `Query.users(first:)` is `10` in the schema where it is not given, and is `20` in the code, in schema.graphql at line 3, column 9",
            "field `User.name` is of type `String!` in the schema, and of type `String` in the code, which may be null where the schema is not, in schema.graphql at line 8, column 3",
            "value `Order.SIZE` is in the code, and not in the schema",
            "value `Order.NAME` is in the code twice",
            "type `Post` is in union `Found`, and is not in the code, in schema.graphql at line 12, column 6",
            "type `Query` is in union `Found` in the code, and not in the schema",
            "type `User` implements interface `Node` in the schema, and not in the code, in schema.graphql at line 6, column 6",
            "input field `Filter.a` is `1` in the schema where it is not given, and is `2` in the code, in schema.graphql at line 14, column 16",
            "input field `Filter.b` is of type `Int` in the schema, and of type `Int!` in the code, which takes no null where the schema does, in schema.graphql at line 14, column 28",
            "`Date` is a scalar in the schema, and an enum in the code, in schema.graphql at line 16, column 8",
            "type `Extra` is in the code, and not in the schema",
        ],
    );
}
