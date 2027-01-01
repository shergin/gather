//! What is different between two schemas, and what each difference does to a client of the
//! first ([`Schema::changes_to`]): every rule by hand, and random pairs of schemas for what
//! holds of every pair.
//!
//! Whether the rules are right, by the operations that two schemas take, is for the tests of
//! the crate that checks operations.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The schema that `text` says, with a query type if it has none.
#[track_caller]
fn schema(text: &str) -> Schema {
    match text.contains("type Query") {
        true => read(text),
        false => read(&format!("type Query {{ q: Int }} {text}")),
    }
}

/// Every change as what it does, its coordinate and its message: `safe User.name: field ..`.
/// A change of the schema itself has no coordinate: `safe: there are ..`.
fn said(first: &Schema, second: &Schema) -> Vec<String> {
    let changes = first.changes_to(second);
    let one = |change: &Change| match change.coordinate() {
        Some(coordinate) => format!("{} {coordinate}: {}", change.impact(), change.message()),
        None => format!("{}: {}", change.impact(), change.message()),
    };
    changes.iter().map(one).collect()
}

/// A schema, another one, and every change from the first to the second, in order.
type Case<'a> = (&'a str, &'a str, &'a [&'a str]);

/// Holds each case to its changes. What is wrong with all of them is shown together.
///
/// Whatever the two schemas are, each is the same as itself, and one is different from the
/// other exactly if the other is from it.
#[track_caller]
fn changes(cases: &[Case<'_>]) {
    let mut wrong = String::new();
    for (first, second, expected) in cases {
        let (one, other) = (schema(first), schema(second));
        let found = said(&one, &other);
        if found != *expected {
            wrong += &format!("{first}\n{second}\n  found {found:#?}\n  expected {expected:#?}\n");
        }
        assert_eq!((said(&one, &one), said(&other, &other)), (vec![], vec![]), "{first}\n{second}");
        assert_eq!(said(&other, &one).is_empty(), found.is_empty(), "{first}\n{second}");
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// The two texts say the same.
#[track_caller]
fn same(first: &str, second: &str) {
    changes(&[(first, second, &[])]);
}

/// The worst that the changes at `coordinate` do, if there is one.
fn worst(changes: &[Change], coordinate: &str) -> Option<Impact> {
    changes.iter().filter(|change| change.coordinate() == Some(coordinate)).map(Change::impact).max()
}

// ---------------------------------------------------------------------------------------
// A change
// ---------------------------------------------------------------------------------------

/// A change is written as what it does and what it is, and the worst one of several is the
/// greatest.
#[test]
fn a_change_by_itself() {
    let first = schema("type T { a: Int b: E } enum E { A }");
    let second = schema("type T { b: E } enum E { A B } type Mutation { m: Int }");
    let changes = first.changes_to(&second);
    let shown: Vec<String> = changes.iter().map(Change::to_string).collect();
    assert_eq!(shown, ["safe: there are mutations now, which start at `Mutation`", "breaking: field `T.a` is gone", "dangerous: value `E.B` is new", "safe: type `Mutation` is new"]);
    let parts: Vec<_> = changes.iter().map(|change| (change.impact(), change.coordinate())).collect();
    assert_eq!(parts, [(Impact::Safe, None), (Impact::Breaking, Some("T.a")), (Impact::Dangerous, Some("E.B")), (Impact::Safe, Some("Mutation"))]);
    assert_eq!(changes[1].message(), "field `T.a` is gone");
    assert!(Impact::Safe < Impact::Dangerous && Impact::Dangerous < Impact::Breaking);
    assert_eq!([Impact::Safe, Impact::Dangerous, Impact::Breaking].map(|impact| impact.to_string()), ["safe", "dangerous", "breaking"]);
    assert_eq!(changes.iter().map(Change::impact).max(), Some(Impact::Breaking));
    assert_eq!(changes, first.changes_to(&second));
    assert_ne!(changes[0], changes[1]);
}

// ---------------------------------------------------------------------------------------
// Where operations start
// ---------------------------------------------------------------------------------------

#[test]
fn root_types() {
    let types = "type Query { a: Int } type A { a: Int } type B { a: Int }";
    let with = |roots: &str| format!("schema {{ query: Query {roots} }} {types}");
    let (none, mutation, other, both) = (with(""), with("mutation: A"), with("mutation: B"), with("mutation: A subscription: B"));
    changes(&[
        (&none, &mutation, &["safe: there are mutations now, which start at `A`"]),
        (&mutation, &none, &["breaking: there are no mutations any more"]),
        (&mutation, &other, &["breaking: mutations start at `B`, and started at `A`"]),
        (&mutation, &both, &["safe: there are subscriptions now, which start at `B`"]),
        (&both, &none, &["breaking: there are no mutations any more", "breaking: there are no subscriptions any more"]),
        (&none, &format!("schema {{ query: A }} {types}"), &["breaking: queries start at `A`, and started at `Query`"]),
        // With a type that is new or gone.
        ("type Query { a: Int }", "type Query { a: Int } type Mutation { a: Int }", &["safe: there are mutations now, which start at `Mutation`", "safe Mutation: type `Mutation` is new"]),
        (
            "type Query { a: Int } type Subscription { a: Int }",
            "type Query { a: Int }",
            &["breaking: there are no subscriptions any more", "breaking Subscription: type `Subscription` is gone"],
        ),
    ]);
}

/// A root type that is said and one that is found by its name are the same.
#[test]
fn root_types_said_and_by_default() {
    same("type Query { a: Int } type Mutation { a: Int }", "schema { query: Query mutation: Mutation } type Query { a: Int } type Mutation { a: Int }");
    changes(&[("type Query { a: Int } type Mutation { a: Int }", "schema { query: Query } type Query { a: Int } type Mutation { a: Int }", &["breaking: there are no mutations any more"])]);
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

/// A type is new or gone as a whole, and nothing is said of what belongs to it.
#[test]
fn types_that_are_new_or_gone() {
    for (called, _, text) in KINDS {
        let gone = format!("breaking X: {called} `X` is gone");
        let new = format!("safe X: {called} `X` is new");
        changes(&[(text, "", &[&gone]), ("", text, &[&new])]);
    }
}

/// A type of one kind that is of another is that and no more: what the one has cannot be in
/// the other.
#[test]
fn types_of_another_kind() {
    for (_, was, first) in KINDS {
        for (_, is, second) in KINDS.iter().filter(|(_, is, _)| *is != was) {
            changes(&[(&format!("\"was\" {first}"), second, &[&format!("breaking X: `X` is {is}, and was {was}")])]);
        }
    }
}

/// What lists a type says when the type is another kind: an object type that is none any
/// more is not among those of a union or an interface.
#[test]
fn an_object_type_of_another_kind_leaves_its_unions() {
    changes(&[
        (
            "union U = X | Query interface I { a: Int } type X implements I { a: Int }",
            "union U = Query interface I { a: Int } interface X implements I { a: Int }",
            &[
                "breaking U: type `X` is not in union `U` any more",
                "breaking I: type `X` does not implement interface `I` any more",
                "breaking X: `X` is an interface, and was an object type",
            ],
        ),
        // A union that is an interface is neither, and nothing is said of its members.
        ("union U = Query", "interface U { a: Int }", &["breaking U: `U` is an interface, and was a union"]),
    ]);
}

/// A type that is renamed is one that is gone and one that is new, and what was of it is of
/// another type.
#[test]
fn a_type_with_another_name() {
    changes(&[(
        "type Query { x(d: D): X } type X { a: Int } scalar D",
        "type Query { x(d: E): Y } type Y { a: Int } scalar E",
        &[
            "breaking Query.x: field `Query.x` is of type `Y`, and was of type `X`",
            "breaking Query.x(d:): argument `Query.x(d:)` is of type `E`, and was of type `D`",
            "breaking X: type `X` is gone",
            "breaking D: scalar `D` is gone",
            "safe Y: type `Y` is new",
            "safe E: scalar `E` is new",
        ],
    )]);
}

#[test]
fn members_of_a_union() {
    let types = "type A { a: Int } type B { a: Int }";
    let of = |members: &str| format!("{types} union U = {members}");
    changes(&[
        (&of("A"), &of("A | B"), &["dangerous U: type `B` is in union `U` now"]),
        (&of("A | B"), &of("A"), &["breaking U: type `B` is not in union `U` any more"]),
        (&of("A"), &of("B"), &["breaking U: type `A` is not in union `U` any more", "dangerous U: type `B` is in union `U` now"]),
        (&of("A | B"), &of("B | A"), &[]),
        // One that is gone is gone everywhere, and is said once. One that is new is said of
        // the union as well: that is what a client may be answered with.
        ("type A { a: Int } type B { a: Int } union U = A | B", "type A { a: Int } union U = A", &["breaking B: type `B` is gone"]),
        ("type A { a: Int } union U = A", "type A { a: Int } type B { a: Int } union U = A | B", &["dangerous U: type `B` is in union `U` now", "safe B: type `B` is new"]),
    ]);
}

/// The object types that implement an interface are to a client what the members of a union
/// are. What an interface says it implements is nothing to one.
#[test]
fn types_that_implement_an_interface() {
    let of = |x: &str, i: &str| format!("interface I {i} {{ a: Int }} interface J {{ a: Int }} type X {x} {{ a: Int }}");
    changes(&[
        (&of("", ""), &of("implements I", ""), &["dangerous I: type `X` implements interface `I` now"]),
        (&of("implements I", ""), &of("", ""), &["breaking I: type `X` does not implement interface `I` any more"]),
        (&of("implements I", ""), &of("implements J", ""), &["breaking I: type `X` does not implement interface `I` any more", "dangerous J: type `X` implements interface `J` now"]),
        (&of("implements I & J", ""), &of("implements J & I", ""), &[]),
        // An interface by itself, and with an object type that has to say the same.
        (&of("", ""), &of("", "implements J"), &["safe I: interface `I` implements `J` now"]),
        (&of("", "implements J"), &of("", ""), &["safe I: interface `I` does not implement `J` any more"]),
        (&of("implements I", ""), &of("implements I & J", "implements J"), &["safe I: interface `I` implements `J` now", "dangerous J: type `X` implements interface `J` now"]),
        // With an interface or an object type that is gone or new.
        ("interface I { a: Int } type X implements I { a: Int } interface J implements I { a: Int }", "type X { a: Int } interface J { a: Int }", &["breaking I: interface `I` is gone"]),
        ("type X { a: Int } interface J { a: Int }", "interface I { a: Int } type X implements I { a: Int } interface J implements I { a: Int }", &["safe I: interface `I` is new"]),
        ("interface I { a: Int } type X implements I { a: Int }", "interface I { a: Int }", &["breaking X: type `X` is gone"]),
        ("interface I { a: Int }", "interface I { a: Int } type X implements I { a: Int }", &["dangerous I: type `X` implements interface `I` now", "safe X: type `X` is new"]),
    ]);
}

#[test]
fn where_a_scalar_is_specified() {
    let (none, a, b) = ("scalar S", "scalar S @specifiedBy(url: \"https://a\")", "scalar S @specifiedBy(url: \"https://b\")");
    changes(&[
        (none, a, &["safe S: scalar `S` is specified by \"https://a\" now"]),
        (a, none, &["safe S: scalar `S` does not say any more where it is specified"]),
        (a, b, &["dangerous S: scalar `S` is specified by \"https://b\", and was by \"https://a\""]),
    ]);
}

// ---------------------------------------------------------------------------------------
// Fields and arguments
// ---------------------------------------------------------------------------------------

#[test]
fn fields() {
    changes(&[
        ("type T { a: Int }", "type T { a: Int b(c: Int!): Int! }", &["safe T.b: field `T.b` is new"]),
        ("type T { a: Int b(c: Int!): Int! }", "type T { a: Int }", &["breaking T.b: field `T.b` is gone"]),
        ("interface I { a: Int }", "interface I { a: Int b: Int }", &["safe I.b: field `I.b` is new"]),
        ("interface I { a: Int b: Int }", "interface I { b: Int }", &["breaking I.a: field `I.a` is gone"]),
        ("type T { a: Int b: Int }", "type T { b: Int a: Int }", &[]),
        // A field of an interface is a field of each type that implements it, by itself.
        (
            "interface I { a: Int } type T implements I { a: Int }",
            "interface I { b: Int } type T implements I { a: Int b: Int }",
            &["breaking I.a: field `I.a` is gone", "safe I.b: field `I.b` is new", "safe T.b: field `T.b` is new"],
        ),
    ]);
}

#[test]
fn arguments() {
    let with = |arguments: &str| format!("type T {{ f{arguments}: Int }}");
    let none = with("");
    changes(&[
        (&none, &with("(a: Int)"), &["safe T.f(a:): argument `T.f(a:)` is new"]),
        (&none, &with("(a: Int = 1)"), &["safe T.f(a:): argument `T.f(a:)` is new"]),
        (&none, &with("(a: Int! = 1)"), &["safe T.f(a:): argument `T.f(a:)` is new"]),
        (&none, &with("(a: Int!)"), &["breaking T.f(a:): argument `T.f(a:)` is new, and has to be given"]),
        (&with("(a: Int b: Int)"), &with("(b: Int)"), &["breaking T.f(a:): argument `T.f(a:)` is gone"]),
        (&with("(a: Int b: Int)"), &with("(b: Int a: Int)"), &[]),
        (&with("(a: Int)"), &with("(b: Int)"), &["breaking T.f(a:): argument `T.f(a:)` is gone", "safe T.f(b:): argument `T.f(b:)` is new"]),
        // Of a field of an interface as well.
        (
            "interface I { f: Int } type T implements I { f: Int }",
            "interface I { f(a: Int): Int } type T implements I { f(a: Int b: Int): Int }",
            &["safe I.f(a:): argument `I.f(a:)` is new", "safe T.f(a:): argument `T.f(a:)` is new", "safe T.f(b:): argument `T.f(b:)` is new"],
        ),
    ]);
}

#[test]
fn input_fields() {
    let with = |fields: &str| format!("input P {{ x: Int {fields} }}");
    let none = with("");
    changes(&[
        (&none, &with("a: Int"), &["safe P.a: input field `P.a` is new"]),
        (&none, &with("a: Int! = 1"), &["safe P.a: input field `P.a` is new"]),
        (&none, &with("a: Int!"), &["breaking P.a: input field `P.a` is new, and has to be given"]),
        (&with("a: Int"), &none, &["breaking P.a: input field `P.a` is gone"]),
        ("input P { x: Int a: Int }", "input P { a: Int x: Int }", &[]),
    ]);
}

/// An input object of which exactly one field is given takes less than one that is given any
/// number, whatever its fields are.
#[test]
fn input_objects_of_one_field() {
    let (any, one) = ("input P { a: Int b: ID }", "input P @oneOf { a: Int b: ID }");
    changes(&[
        (any, one, &["breaking P: input object `P` is given exactly one field, and was given any number"]),
        (one, any, &["safe P: input object `P` is given any number of fields, and was given exactly one"]),
        (one, "input P @oneOf { a: Int b: ID c: Int }", &["safe P.c: input field `P.c` is new"]),
        // What was given one field is now given another as well, or needs one.
        (
            one,
            "input P { a: Int = 1 b: ID! }",
            &[
                "safe P: input object `P` is given any number of fields, and was given exactly one",
                "dangerous P.a: input field `P.a` is `1` where it is not given, and had no default",
                "breaking P.b: input field `P.b` is of type `ID!`, and was of type `ID`",
            ],
        ),
    ]);
}

/// Every type of up to two lists around `named`, null or not at every level: with the levels
/// that are not null, as bits from the outermost in.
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

/// Each type against each other, at every level of lists and null: for what is got, and for
/// what is given in each of the three ways. What is got may be null less often and no client
/// can tell, and what is given may be null more often. Any other type is another type.
#[test]
fn types_at_every_level() {
    let types: Vec<_> = types_of("Int").into_iter().chain(types_of("Float")).enumerate().collect();
    let (mut first, mut second) = (["", "", "", ""].map(str::to_owned), ["", "", "", ""].map(str::to_owned));
    let (mut expected, mut pairs) = (BTreeSet::new(), 0);
    for (a, (was, was_deep, was_strict)) in &types {
        for (b, (is, is_deep, is_strict)) in &types {
            let name = format!("x{a}_{b}");
            for (into, ty) in [(&mut first, was), (&mut second, is)] {
                into[0] += &format!("{name}: {ty} ");
                into[1] += &format!("{name}(v: {ty}): Int ");
                into[2] += &format!("{name}: {ty} ");
                into[3] += &format!("{name}: {ty} ");
            }
            pairs += 1;
            if was == is {
                continue;
            }
            let alike = was_deep == is_deep && (*a < types.len() / 2) == (*b < types.len() / 2);
            let (got, given) = (alike && was_strict & !is_strict == 0, alike && is_strict & !was_strict == 0);
            for (coordinate, called, holds) in [
                (format!("Got.{name}"), "field", got),
                (format!("Given.{name}(v:)"), "argument", given),
                (format!("P.{name}"), "input field", given),
                (format!("@d({name}:)"), "argument", given),
            ] {
                let impact = if holds { "safe" } else { "breaking" };
                expected.insert(format!("{impact} {coordinate}: {called} `{coordinate}` is of type `{is}`, and was of type `{was}`"));
            }
        }
    }
    assert_eq!(pairs, 28 * 28);
    let whole = |[got, given, input, directive]: [String; 4]| schema(&format!("type Got {{ {got} }} type Given {{ {given} }} input P {{ {input} }} directive @d({directive}) on FIELD"));
    let found = BTreeSet::from_iter(said(&whole(first), &whole(second)));
    assert_eq!(expected.len(), 4 * (28 * 28 - 28));
    let (missing, more) = (expected.difference(&found).next(), found.difference(&expected).next());
    assert_eq!((missing, more), (None, None), "one that is not among the changes, and one that should not be");
}

/// The innermost level of the deepest type there is counts as any other.
#[test]
fn types_at_the_deepest_level() {
    let depth = usize::from(TypeRef::MAX_DEPTH);
    let deep = |named: &str| format!("{}{named}{}", "[".repeat(depth), "]".repeat(depth));
    let text = |named: &str| format!("type T {{ f: {} g(a: {}): Int }}", deep(named), deep(named));
    let (first, second) = (schema(&text("Int")), schema(&text("Int!")));
    let impacts = |one: &Schema, other: &Schema| one.changes_to(other).iter().map(|change| (change.coordinate().unwrap().to_owned(), change.impact())).collect::<Vec<_>>();
    assert_eq!(impacts(&first, &second), [("T.f".to_owned(), Impact::Safe), ("T.g(a:)".to_owned(), Impact::Breaking)]);
    assert_eq!(impacts(&second, &first), [("T.f".to_owned(), Impact::Breaking), ("T.g(a:)".to_owned(), Impact::Safe)]);
}

/// A type of another name is another type, also where the one could stand for the other.
#[test]
fn types_of_another_name() {
    changes(&[
        (
            "type T { f: I } interface I { a: Int } type X implements I { a: Int }",
            "type T { f: X } interface I { a: Int } type X implements I { a: Int }",
            &["breaking T.f: field `T.f` is of type `X`, and was of type `I`"],
        ),
        ("type T { f: Int }", "type T { f: Float }", &["breaking T.f: field `T.f` is of type `Float`, and was of type `Int`"]),
        ("type T { f(a: Int): Int }", "type T { f(a: Float): Int }", &["breaking T.f(a:): argument `T.f(a:)` is of type `Float`, and was of type `Int`"]),
        ("type T { f(a: Int): Int }", "type T { f(a: [Int]): Int }", &["breaking T.f(a:): argument `T.f(a:)` is of type `[Int]`, and was of type `Int`"]),
    ]);
}

// ---------------------------------------------------------------------------------------
// Defaults
// ---------------------------------------------------------------------------------------

/// Every default with every other, for a type that may be null and for one that may not: what
/// each does to a client, as the first letter of the word, and `.` where nothing is different.
#[test]
fn defaults_with_and_without_null() {
    const STATES: [&str; 7] = ["Int", "Int = 1", "Int = 2", "Int = null", "Int!", "Int! = 1", "Int! = 2"];
    const EXPECTED: [&str; 7] = [
        // What leaves it out gives no value, and null can be given.
        ".DDDBBB", // Int
        "D.DDBBB", // Int = 1
        "DD.DBBB", // Int = 2
        "DDD.BBB", // Int = null
        // It was always given, and never null.
        "SSSS.SS", // Int!
        // It could be left out, and has to be given if there is no default any more.
        "DSDDB.D", // Int! = 1
        "DDSDBD.", // Int! = 2
    ];
    let whole = |state: fn(usize, usize) -> usize| {
        let all: String = (0..49).map(|at| format!("x{}_{}: {} ", at / 7, at % 7, STATES[state(at / 7, at % 7)])).collect();
        schema(&format!("type T {{ f({all}): Int }} input P {{ {all} }} directive @d({all}) on QUERY directive @s({all}) on OBJECT"))
    };
    let changes = whole(|was, _| was).changes_to(&whole(|_, is| is));
    for (was, row) in EXPECTED.iter().enumerate() {
        for (is, expected) in row.chars().enumerate() {
            let expected = match expected {
                '.' => None,
                'S' => Some(Impact::Safe),
                'D' => Some(Impact::Dangerous),
                _ => Some(Impact::Breaking),
            };
            let name = format!("x{was}_{is}");
            for coordinate in [format!("T.f({name}:)"), format!("P.{name}"), format!("@d({name}:)")] {
                assert_eq!(worst(&changes, &coordinate), expected, "`{}` to `{}`, at {coordinate}: {changes:#?}", STATES[was], STATES[is]);
            }
            // Nobody who writes an operation gives this one.
            assert_eq!(worst(&changes, &format!("@s({name}:)")), expected.map(|_| Impact::Safe), "`{}` to `{}`", STATES[was], STATES[is]);
        }
    }
}

#[test]
fn what_is_said_of_a_default() {
    let with = |argument: &str| format!("type T {{ f(a: {argument}): Int }}");
    changes(&[
        (&with("Int = 1"), &with("Int = 2"), &["dangerous T.f(a:): argument `T.f(a:)` is `2` where it is not given, and was `1`"]),
        (&with("Int = 1"), &with("Int = null"), &["dangerous T.f(a:): argument `T.f(a:)` is `null` where it is not given, and was `1`"]),
        (&with("Int = 1"), &with("Int"), &["dangerous T.f(a:): argument `T.f(a:)` has no default any more, which was `1`"]),
        (&with("Int"), &with("Int = 1"), &["dangerous T.f(a:): argument `T.f(a:)` is `1` where it is not given, and had no default"]),
        (&with("Int! = 1"), &with("Int!"), &["breaking T.f(a:): argument `T.f(a:)` has to be given, and was `1` where it was not"]),
        (&with("Int!"), &with("Int! = 1"), &["safe T.f(a:): argument `T.f(a:)` need not be given, and is `1` then"]),
        // With a type that takes more, both are said.
        (
            &with("Int! = 1"),
            &with("Int = 2"),
            &["safe T.f(a:): argument `T.f(a:)` is of type `Int`, and was of type `Int!`", "dangerous T.f(a:): argument `T.f(a:)` is `2` where it is not given, and was `1`"],
        ),
        (
            &with("Int!"),
            &with("Int = null"),
            &["safe T.f(a:): argument `T.f(a:)` is of type `Int`, and was of type `Int!`", "safe T.f(a:): argument `T.f(a:)` need not be given, and is `null` then"],
        ),
        ("input P { a: Int = 1 }", "input P { a: Int = 2 }", &["dangerous P.a: input field `P.a` is `2` where it is not given, and was `1`"]),
        ("input P { a: Int! = 1 }", "input P { a: Int! }", &["breaking P.a: input field `P.a` has to be given, and was `1` where it was not"]),
    ]);
}

/// Whatever a type that is another does, the default beside it is a change of its own, as far as
/// the one value can be taken for the other.
#[test]
fn defaults_beside_another_type() {
    let with = |argument: &str| format!("type T {{ f(a: {argument}): Int }} enum E {{ A }}");
    let ty = |was: &str, is: &str| format!("breaking T.f(a:): argument `T.f(a:)` is of type `{is}`, and was of type `{was}`");
    for (was, is, default) in [
        ("Int = 1", "Int! = 1", None),
        ("Int = 1", "Int! = 2", Some("dangerous T.f(a:): argument `T.f(a:)` is `2` where it is not given, and was `1`")),
        ("Int = 1", "Int!", Some("breaking T.f(a:): argument `T.f(a:)` has to be given, and was `1` where it was not")),
        ("Int", "Int! = 1", Some("dangerous T.f(a:): argument `T.f(a:)` is `1` where it is not given, and had no default")),
        ("Int = 1", "[Int]", Some("dangerous T.f(a:): argument `T.f(a:)` has no default any more, which was `1`")),
        ("Int!", "[Int] = 1", Some("safe T.f(a:): argument `T.f(a:)` need not be given, and is `1` then")),
        // The same for the other type, in its own writing.
        ("Int = 1", "[Int] = [1]", None),
        ("Int = 1", "Float = 1.0", None),
        ("Int = 1", "ID = \"1\"", None),
        ("Int = 1", "[Int] = [1, 1]", Some("dangerous T.f(a:): argument `T.f(a:)` is `[1, 1]` where it is not given, and was `1`")),
        // What the one was, the other cannot be.
        ("Int = 1", "String = \"1\"", Some("dangerous T.f(a:): argument `T.f(a:)` is `\"1\"` where it is not given, and was `1`")),
        ("Int = 1", "E = A", Some("dangerous T.f(a:): argument `T.f(a:)` is `A` where it is not given, and was `1`")),
    ] {
        let named = |argument: &str| argument.split(" =").next().unwrap().to_owned();
        let ty = ty(&named(was), &named(is));
        let expected: Vec<&str> = [&*ty].into_iter().chain(default).collect();
        changes(&[(&with(was), &with(is), &expected)]);
    }
    changes(&[
        (
            "input P { a: Int = 1 }",
            "input P { a: Int! = 2 }",
            &["breaking P.a: input field `P.a` is of type `Int!`, and was of type `Int`", "dangerous P.a: input field `P.a` is `2` where it is not given, and was `1`"],
        ),
        // Nobody who writes an operation gives this one.
        (
            "directive @d(a: Int = 1) on OBJECT",
            "directive @d(a: ID!) on OBJECT",
            &["safe @d(a:): argument `@d(a:)` is of type `ID!`, and was of type `Int`", "safe @d(a:): argument `@d(a:)` has to be given, and was `1` where it was not"],
        ),
    ]);
}

/// The types that the defaults below are of.
const GIVEN: &str = "scalar Any enum E { A B } input P { x: Int y: Float = 2 e: E = A in: P } input Q { p: P = { x: 1 } }";

/// One value can be written in several ways, and a default is what it is made as.
#[test]
fn defaults_that_are_written_otherwise() {
    let with = |ty: &str, default: &str| format!("type T {{ f(a: {ty} = {default}): Int }} {GIVEN}");
    for (ty, ways) in [
        ("Float", &["1", "1.0", "1e0", "10E-1"][..]),
        ("ID", &["1", "\"1\""]),
        ("String", &["\"a\\nb\"", "\"\"\"\n  a\n  b\n\"\"\"", "\"\\u0061\\u000Ab\""]),
        ("[Int]", &["1", "[1]"]),
        ("[Int!]!", &["1", "[1]"]),
        ("[[Int]]", &["1", "[1]", "[[1]]"]),
        ("[Float]", &["[1, 2]", "[1.0 2]", "[1e0, 20e-1]"]),
        ("E", &["A"]),
        ("[E]", &["A", "[A]"]),
        ("P", &["{ x: 1, y: 3 }", "{ y: 3, x: 1 }", "{ y: 3.0 x: 1 }", "{ x: 1 y: 3 e: A }"]),
        // What it leaves out has its own default.
        ("P", &["{}", "{ y: 2 }", "{ e: A, y: 2.0 }"]),
        ("P", &["{ in: {} }", "{ in: { e: A } y: 2 }"]),
        ("[P]", &["{}", "[{}]", "[{ y: 2 }]"]),
        ("Q", &["{}", "{ p: { x: 1 } }", "{ p: { y: 2, x: 1 } }"]),
    ] {
        for first in ways {
            for second in ways {
                same(&with(ty, first), &with(ty, second));
            }
        }
    }
}

/// Values that look alike and are not.
#[test]
fn defaults_that_are_others() {
    let with = |ty: &str, default: &str| format!("type T {{ f(a: {ty} = {default}): Int }} {GIVEN}");
    for (ty, one, other) in [
        ("Float", "1", "1.5"),
        ("ID", "1", "\"01\""),
        ("String", "\"1\"", "\"1 \""),
        ("[Int]", "1", "[1, 1]"),
        ("[Int]", "[1, 2]", "[2, 1]"),
        ("[Int]", "[]", "null"),
        ("[Int]", "[null]", "null"),
        ("E", "A", "B"),
        ("P", "{}", "null"),
        ("P", "{}", "{ x: null }"),
        ("P", "{}", "{ in: {} }"),
        ("P", "{ x: 1 }", "{ x: 1, y: 3 }"),
        ("Q", "{}", "{ p: {} }"),
        // What a scalar of the schema's own makes of them, nothing here knows.
        ("Any", "1", "1.0"),
        ("Any", "1", "[1]"),
        ("Any", "A", "\"A\""),
    ] {
        let message = |was: &str, is: &str| format!("dangerous T.f(a:): argument `T.f(a:)` is `{is}` where it is not given, and was `{was}`");
        let as_printed = |default: &str| schema(&with(ty, default)).type_named("T").unwrap().field("f").unwrap().argument("a").unwrap().default_value().unwrap().to_string();
        let (a, b) = (as_printed(one), as_printed(other));
        changes(&[(&with(ty, one), &with(ty, other), &[&message(&a, &b)]), (&with(ty, other), &with(ty, one), &[&message(&b, &a)])]);
    }
}

/// A default of an input object fills in the defaults of the fields that it leaves out. If one
/// of those is another, that is said of the field, and not of everything that leaves it out.
#[test]
fn a_default_that_leaves_out_a_field() {
    changes(&[
        (
            "type T { f(p: P = {}): Int } input P { x: Int = 1 } input Q { p: P = {} }",
            "type T { f(p: P = {}): Int } input P { x: Int = 2 } input Q { p: P = {} }",
            &["dangerous P.x: input field `P.x` is `2` where it is not given, and was `1`"],
        ),
        // The default says what was left out before, so that only the field is another.
        (
            "type T { f(p: P = {}): Int } input P { x: Int = 1 }",
            "type T { f(p: P = { x: 1 }): Int } input P { x: Int = 2 }",
            &["dangerous P.x: input field `P.x` is `2` where it is not given, and was `1`"],
        ),
        (
            "type T { f(p: P = { x: 1 }): Int } input P { x: Int = 1 }",
            "type T { f(p: P = {}): Int } input P { x: Int = 2 }",
            &["dangerous T.f(p:): argument `T.f(p:)` is `{}` where it is not given, and was `{x: 1}`", "dangerous P.x: input field `P.x` is `2` where it is not given, and was `1`"],
        ),
        // A field that is new has no part in a default that is written as it was.
        ("type T { f(p: P = {}): Int } input P { x: Int = 1 }", "type T { f(p: P = {}): Int } input P { y: Int = 3 x: Int = 1 }", &["safe P.y: input field `P.y` is new"]),
    ]);
}

/// The order of the fields of an input object is no difference, and neither is the order that a
/// default gives them in, nor both.
#[test]
fn a_default_in_the_order_of_its_type() {
    same("type T { f(p: P = { x: 1, y: 2 }): Int } input P { x: Int y: Int }", "type T { f(p: P = { y: 2, x: 1 }): Int } input P { y: Int x: Int }");
    same("type T { f(p: P = { x: 1, y: 2 }): Int } input P { x: Float y: Int }", "type T { f(p: P = { x: 1.0, y: 2 }): Int } input P { y: Int x: Float }");
}

/// A default that is the same and written otherwise, where its input object has a new field: the
/// field is new, and that is all.
#[test]
fn a_default_beside_a_new_field() {
    changes(&[("type T { f(p: P = { x: 1 }): Int } input P { x: Float }", "type T { f(p: P = { x: 1.0 }): Int } input P { x: Float y: Int = 3 }", &["safe P.y: input field `P.y` is new"])]);
}

// ---------------------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------------------

/// A value that is new is something else to come only for who gets values of the enum, and one
/// that is gone is missed only by who gives them.
#[test]
fn values_of_an_enum() {
    for (uses, new, gone) in [
        // What uses the enum, and what it does that a value is new or gone.
        ("", "safe", "safe"),
        ("type T { f: E }", "dangerous", "safe"),
        ("type T { f: [[E!]]! }", "dangerous", "safe"),
        ("interface I { f: E }", "dangerous", "safe"),
        ("type T { f(e: E): Int }", "safe", "breaking"),
        ("type T { f(e: [E!]! = [A]): Int }", "safe", "breaking"),
        ("interface I { f(e: E): Int }", "safe", "breaking"),
        ("input P { e: E }", "safe", "breaking"),
        ("input P { e: [E] }", "safe", "breaking"),
        ("type T { f(e: E): E }", "dangerous", "breaking"),
        ("type T { f: E } input P { e: E }", "dangerous", "breaking"),
        ("directive @d(e: E) on FIELD", "safe", "breaking"),
        ("directive @d(e: [E!]) on VARIABLE_DEFINITION | SCHEMA", "safe", "breaking"),
        ("directive @d(e: E) on OBJECT | ARGUMENT_DEFINITION", "safe", "safe"),
    ] {
        let (less, more) = (format!("{uses} enum E {{ A }}"), format!("{uses} enum E {{ B A }}"));
        let (new, gone) = (format!("{new} E.B: value `E.B` is new"), format!("{gone} E.B: value `E.B` is gone"));
        changes(&[(&less, &more, &[&new]), (&more, &less, &[&gone])]);
    }
    same("enum E { A B }", "enum E { B A }");
}

/// What a client gives and gets is what the first schema has it give and get.
#[test]
fn an_enum_that_is_used_in_the_second_schema_only() {
    changes(&[
        ("type T { a: Int } enum E { A }", "type T { a: Int b: E } enum E { A B }", &["safe T.b: field `T.b` is new", "safe E.B: value `E.B` is new"]),
        ("type T { a: Int } enum E { A B }", "type T { a(e: E): Int } enum E { A }", &["safe T.a(e:): argument `T.a(e:)` is new", "safe E.B: value `E.B` is gone"]),
    ]);
}

// ---------------------------------------------------------------------------------------
// Directives
// ---------------------------------------------------------------------------------------

/// The places where who writes an operation applies a directive. The rest are for who writes a
/// schema.
const IN_OPERATIONS: [DirectiveLocation; 8] = [
    DirectiveLocation::Query,
    DirectiveLocation::Mutation,
    DirectiveLocation::Subscription,
    DirectiveLocation::Field,
    DirectiveLocation::FragmentDefinition,
    DirectiveLocation::FragmentSpread,
    DirectiveLocation::InlineFragment,
    DirectiveLocation::VariableDefinition,
];

/// Each location by itself: a directive that can be applied there and is gone, or cannot be any
/// more, is missed by clients if that is where they apply it.
#[test]
fn locations_of_a_directive() {
    assert_eq!(DirectiveLocation::ALL.len(), 20);
    for location in DirectiveLocation::ALL {
        let breaking = if IN_OPERATIONS.contains(location) { "breaking" } else { "safe" };
        // One of the same kind, so that it is for clients with and without `location`.
        let other = match (breaking, location) {
            ("breaking", DirectiveLocation::Field) => "QUERY",
            ("breaking", _) => "FIELD",
            (_, DirectiveLocation::Object) => "SCALAR",
            _ => "OBJECT",
        };
        let (alone, both, without) = (format!("directive @d on {location}"), format!("directive @d on {location} | {other}"), format!("directive @d on {other}"));
        changes(&[
            (&alone, "", &[&format!("{breaking} @d: directive `@d` is gone")]),
            ("", &alone, &["safe @d: directive `@d` is new"]),
            (&without, &both, &[&format!("safe @d: directive `@d` can be applied to {location} now")]),
            (&both, &without, &[&format!("{breaking} @d: directive `@d` cannot be applied to {location} any more")]),
        ]);
    }
    same("directive @d on FIELD | QUERY | OBJECT", "directive @d on OBJECT | FIELD | QUERY");
}

/// What a directive takes, and how often, is for clients if the directive is.
#[test]
fn directives_for_clients_and_for_schemas() {
    for (locations, breaking, dangerous) in [("FIELD", "breaking", "dangerous"), ("OBJECT | VARIABLE_DEFINITION", "breaking", "dangerous"), ("OBJECT | SCHEMA", "safe", "safe")] {
        let with = |arguments: &str| format!("directive @d{arguments} on {locations}");
        let (none, more) = (with(""), with(" repeatable"));
        for (first, second, impact, coordinate, message) in [
            (&*none, &*more, "safe", "@d", "directive `@d` can be repeated now"),
            (&more, &none, breaking, "@d", "directive `@d` cannot be repeated any more"),
            (&none, &with("(a: Int = 1)"), "safe", "@d(a:)", "argument `@d(a:)` is new"),
            (&none, &with("(a: Int!)"), breaking, "@d(a:)", "argument `@d(a:)` is new, and has to be given"),
            (&with("(a: Int)"), &none, breaking, "@d(a:)", "argument `@d(a:)` is gone"),
            (&with("(a: Int)"), &with("(a: Int!)"), breaking, "@d(a:)", "argument `@d(a:)` is of type `Int!`, and was of type `Int`"),
            (&with("(a: Int!)"), &with("(a: Int)"), "safe", "@d(a:)", "argument `@d(a:)` is of type `Int`, and was of type `Int!`"),
            (&with("(a: Int)"), &with("(a: [Int])"), breaking, "@d(a:)", "argument `@d(a:)` is of type `[Int]`, and was of type `Int`"),
            (&with("(a: Int = 1)"), &with("(a: Int = 2)"), dangerous, "@d(a:)", "argument `@d(a:)` is `2` where it is not given, and was `1`"),
            (&with("(a: Int! = 1)"), &with("(a: Int!)"), breaking, "@d(a:)", "argument `@d(a:)` has to be given, and was `1` where it was not"),
            (&with("(a: Int b: Int)"), &with("(b: Int a: Int)"), "", "", ""),
        ] {
            let expected = format!("{impact} {coordinate}: {message}");
            let expected = [&*expected];
            changes(&[(first, second, if impact.is_empty() { &[] } else { &expected })]);
        }
    }
}

// ---------------------------------------------------------------------------------------
// What is said of a thing
// ---------------------------------------------------------------------------------------

/// A schema with one of everything that can be described, and a mark before each with its
/// coordinate. The schema itself has none.
const DESCRIBED: &str = "<>schema { query: Query }
    <@d>directive @d(<@d(a:)>a: Int) on FIELD
    <Query>type Query { <Query.f>f(<Query.f(a:)>a: Int): Int }
    <I>interface I { <I.f>f(<I.f(a:)>a: Int): Int }
    <U>union U = Query
    <S>scalar S
    <E>enum E { <E.A>A }
    <P>input P { <P.x>x: Int }";

/// The text with no marks, and `put` where the one of `coordinate` stood.
fn described(coordinate: &str, put: &str) -> String {
    let mut out = String::new();
    let mut rest = DESCRIBED;
    while let Some((before, after)) = rest.split_once('<') {
        let (mark, after) = after.split_once('>').expect("a mark ends");
        out += before;
        out += if mark == coordinate { put } else { "" };
        rest = after;
    }
    out + rest
}

/// What a message calls the thing at each coordinate.
const THINGS: [(&str, &str); 15] = [
    ("", "the schema"),
    ("@d", "directive `@d`"),
    ("@d(a:)", "argument `@d(a:)`"),
    ("Query", "type `Query`"),
    ("Query.f", "field `Query.f`"),
    ("Query.f(a:)", "argument `Query.f(a:)`"),
    ("I", "interface `I`"),
    ("I.f", "field `I.f`"),
    ("I.f(a:)", "argument `I.f(a:)`"),
    ("U", "union `U`"),
    ("S", "scalar `S`"),
    ("E", "enum `E`"),
    ("E.A", "value `E.A`"),
    ("P", "input object `P`"),
    ("P.x", "input field `P.x`"),
];

/// A description of anything is a difference, and does nothing.
#[test]
fn descriptions() {
    assert_eq!(DESCRIBED.matches('<').count(), THINGS.len());
    for (coordinate, called) in THINGS {
        let (none, one, other, empty) = (described(coordinate, ""), described(coordinate, "\"one\" "), described(coordinate, "\"\"\"\n  other\n\"\"\" "), described(coordinate, "\"\" "));
        let at = if coordinate.is_empty() { "safe".to_owned() } else { format!("safe {coordinate}") };
        let (new, gone, another) =
            (format!("{at}: {called} has a description now"), format!("{at}: {called} has no description any more"), format!("{at}: {called} has another description"));
        changes(&[(&none, &one, &[&new]), (&one, &none, &[&gone]), (&one, &other, &[&another]), (&none, &empty, &[&new]), (&one, &described(coordinate, "\"\"\"one\"\"\" "), &[])]);
    }
}

/// The same with a mark after each thing that can be deprecated, for the directive.
const DEPRECATED: &str = "directive @d(a: Int <@d(a:)>) <@d> on FIELD
    type Query { f(a: Int <Query.f(a:)>): Int <Query.f> } interface I { f(a: Int): Int <I.f> }
    enum E { A <E.A> B } input P { x: Int <P.x> }";

/// What is deprecated can be used as before, and who uses it is told not to.
#[test]
fn deprecations() {
    let with = |coordinate: &str, put: &str| {
        let parts = DEPRECATED.split('<').enumerate().map(|(number, part)| match part.split_once('>') {
            Some((mark, rest)) if number > 0 => format!("{}{rest}", if mark == coordinate { put } else { "" }),
            _ => part.to_owned(),
        });
        parts.collect::<String>()
    };
    let places = ["@d(a:)", "@d", "Query.f(a:)", "Query.f", "I.f", "E.A", "P.x"];
    assert_eq!(DEPRECATED.matches('<').count(), places.len());
    for coordinate in places {
        let (_, called) = THINGS.iter().find(|(thing, _)| *thing == coordinate).expect("the thing has a name");
        let (none, default, reason) = (with(coordinate, ""), with(coordinate, "@deprecated"), with(coordinate, "@deprecated(reason: \"it is old\")"));
        let empty = with(coordinate, "@deprecated(reason: \"\")");
        changes(&[
            (&none, &reason, &[&format!("safe {coordinate}: {called} is deprecated now, for this reason: it is old")]),
            (&none, &default, &[&format!("safe {coordinate}: {called} is deprecated now, for this reason: No longer supported")]),
            (&reason, &none, &[&format!("safe {coordinate}: {called} is not deprecated any more")]),
            (&default, &reason, &[&format!("safe {coordinate}: {called} was deprecated before, and is for this reason: it is old")]),
            (&none, &empty, &[&format!("safe {coordinate}: {called} is deprecated now, with no reason")]),
            (&reason, &empty, &[&format!("safe {coordinate}: {called} was deprecated before, and is with no reason")]),
            (&empty, &reason, &[&format!("safe {coordinate}: {called} was deprecated before, and is for this reason: it is old")]),
            (&empty, &none, &[&format!("safe {coordinate}: {called} is not deprecated any more")]),
            (&default, &with(coordinate, "@deprecated(reason: \"No longer supported\")"), &[]),
        ]);
    }
}

/// A directive of the schema's own is a difference wherever it is applied, and does nothing.
#[test]
fn directives_that_are_applied() {
    const APPLIED: &str = "schema <> { query: Query } directive @d(a: Int <@d(a:)>) <@d> on FIELD
        type Query <Query> { f(a: Int <Query.f(a:)>): Int <Query.f> } interface I <I> { f(a: Int <I.f(a:)>): Int <I.f> }
        union U <U> = Query scalar S <S> enum E <E> { A <E.A> } input P <P> { x: Int <P.x> }
        directive @tag(a: Int = 1, b: [Int]) repeatable on SCHEMA | DIRECTIVE_DEFINITION | ARGUMENT_DEFINITION | OBJECT | FIELD_DEFINITION | INTERFACE | UNION | SCALAR
          | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION
        directive @mark on SCHEMA | DIRECTIVE_DEFINITION | ARGUMENT_DEFINITION | OBJECT | FIELD_DEFINITION | INTERFACE | UNION | SCALAR
          | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION";
    assert_eq!(APPLIED.matches('<').count(), THINGS.len());
    for (coordinate, called) in THINGS {
        let with = |put: &str| {
            APPLIED.split('<').map(|part| part.split_once('>').map_or(part.to_owned(), |(mark, rest)| format!("{}{rest}", if mark == coordinate { put } else { "" }))).collect::<String>()
        };
        let at = if coordinate.is_empty() { "safe".to_owned() } else { format!("safe {coordinate}") };
        let other = format!("{at}: {called} has other directives applied to it");
        for (first, second) in [
            ("", "@mark"),
            ("@mark", "@tag"),
            ("@tag", "@tag(a: 1)"),
            ("@tag(a: 1)", "@tag(a: 2)"),
            ("@tag(a: 1)", "@tag(b: 1)"),
            ("@tag", "@tag @tag"),
            // The order that directives are applied in may mean something.
            ("@tag @mark", "@mark @tag"),
            ("@tag(a: 1) @tag(a: 2)", "@tag(a: 2) @tag(a: 1)"),
        ] {
            changes(&[(&with(first), &with(second), &[&other])]);
        }
        same(&with("@tag(a: 1, b: [2])"), &with("@tag(b: [2], a: 1)"));
    }
}

/// What is built in can have a directive of the schema's own applied to it, and is written with
/// it, as an extension. What is said of it comes before what is said of the schema's own types.
#[test]
fn directives_that_are_applied_to_what_is_built_in() {
    const MARK: &str = "directive @mark repeatable on SCALAR | DIRECTIVE_DEFINITION scalar S";
    let scalars = ["String", "Int", "Float", "Boolean", "ID"].map(|name| (format!("scalar {name}"), name.to_owned(), format!("scalar `{name}`")));
    let directives = ["include", "skip", "deprecated", "specifiedBy", "oneOf"].map(|name| (format!("directive @{name}"), format!("@{name}"), format!("directive `@{name}`")));
    for (thing, at, called) in scalars.iter().chain(&directives) {
        let (one, two) = (format!("{MARK} extend {thing} @mark"), format!("{MARK} extend {thing} @mark @mark"));
        let expected = format!("safe {at}: {called} has other directives applied to it");
        changes(&[(MARK, &one, &[&expected]), (&one, &two, &[&expected]), (&two, MARK, &[&expected])]);
    }
    changes(&[(
        MARK,
        "extend directive @skip @mark scalar S @mark extend scalar Int @mark directive @mark repeatable on SCALAR | DIRECTIVE_DEFINITION",
        &[
            "safe Int: scalar `Int` has other directives applied to it",
            "safe @skip: directive `@skip` has other directives applied to it",
            "safe S: scalar `S` has other directives applied to it",
        ],
    )]);
}

/// A directive that the specification defines is compared by what it says.
#[test]
fn directives_of_the_specification_that_are_applied() {
    changes(&[
        (
            "input P { a: Int } scalar S type T { a: Int }",
            "input P @oneOf { a: Int } scalar S @specifiedBy(url: \"u\") type T { a: Int @deprecated }",
            &[
                "breaking P: input object `P` is given exactly one field, and was given any number",
                "safe S: scalar `S` is specified by \"u\" now",
                "safe T.a: field `T.a` is deprecated now, for this reason: No longer supported",
            ],
        ),
        ("directive @mark on SCALAR scalar S @mark @specifiedBy(url: \"u\")", "directive @mark on SCALAR scalar S @specifiedBy(url: \"u\") @mark", &[]),
    ]);
}

// ---------------------------------------------------------------------------------------
// Two whole schemas
// ---------------------------------------------------------------------------------------

/// The order of types, and of everything in them, is no difference.
#[test]
fn the_order_of_things() {
    same(
        r#"
        schema { query: Query mutation: M }
        directive @d(a: Int = 1, b: Int) on FIELD | QUERY
        directive @e on OBJECT
        type Query implements I & J @e { a(x: Int, y: P = { x: 1, y: 2 }): Int b: U j: E }
        type M { m: Int }
        interface I { a: Int }
        interface J implements I { a: Int j: E }
        type Other implements I { a: Int }
        union U = Query | M
        enum E { A "b" B }
        input P { x: Int = 3 y: Int }
        "#,
        r#"
        input P { y: Int x: Int = 3 }
        enum E { "b" B A }
        union U = M | Query
        type Other implements I { a: Int }
        type M { m: Int }
        interface J implements I { j: E a: Int }
        interface I { a: Int }
        type Query implements J & I @e { j: E b: U a(y: P = { x: 1, y: 2 }, x: Int): Int }
        directive @e on OBJECT
        directive @d(b: Int, a: Int = 1) on QUERY | FIELD
        schema { mutation: M query: Query }
        "#,
    );
}

/// The changes come in the order of the first schema: of the schema itself, of each type with
/// what is in it, of the types that are new, and of the directives.
#[test]
fn the_order_of_changes() {
    changes(&[(
        r#"
        "a schema" schema { query: Query }
        directive @gone on FIELD
        directive @d(a: Int, b: Int!) repeatable on FIELD | OBJECT
        type Query { q(a: Int = 1, b: Int): Int r: Int }
        enum E { A B }
        type T { a: Int b: Int }
        union U = Query | T
        "#,
        r#"
        directive @new on OBJECT
        type New { t: T }
        directive @d(b: Int, c: Int!) on FIELD | QUERY
        schema @new { query: Query mutation: New }
        union U = T | New
        "a type" type T { c: Int b: [Int] @deprecated }
        extend directive @new @deprecated
        type Query { s: Int "a field" q(c: Int, "an argument" a: Int! = 1): Int! }
        enum E { C A @deprecated(reason: "") }
        extend schema @new
        "#
        .replace("directive @new on OBJECT", "directive @new repeatable on SCHEMA")
        .as_str(),
        &[
            "safe: there are mutations now, which start at `New`",
            "safe: the schema has no description any more",
            "safe: the schema has other directives applied to it",
            "safe Query.q: field `Query.q` is of type `Int!`, and was of type `Int`",
            "breaking Query.q(a:): argument `Query.q(a:)` is of type `Int!`, and was of type `Int`",
            "safe Query.q(a:): argument `Query.q(a:)` has a description now",
            "breaking Query.q(b:): argument `Query.q(b:)` is gone",
            "safe Query.q(c:): argument `Query.q(c:)` is new",
            "safe Query.q: field `Query.q` has a description now",
            "breaking Query.r: field `Query.r` is gone",
            "safe Query.s: field `Query.s` is new",
            "safe E.A: value `E.A` is deprecated now, with no reason",
            "safe E.B: value `E.B` is gone",
            "safe E.C: value `E.C` is new",
            "safe T: type `T` has a description now",
            "breaking T.a: field `T.a` is gone",
            "breaking T.b: field `T.b` is of type `[Int]`, and was of type `Int`",
            "safe T.b: field `T.b` is deprecated now, for this reason: No longer supported",
            "safe T.c: field `T.c` is new",
            "breaking U: type `Query` is not in union `U` any more",
            "dangerous U: type `New` is in union `U` now",
            "safe New: type `New` is new",
            "breaking @gone: directive `@gone` is gone",
            "safe @d: directive `@d` cannot be applied to OBJECT any more",
            "safe @d: directive `@d` can be applied to QUERY now",
            "breaking @d: directive `@d` cannot be repeated any more",
            "breaking @d(a:): argument `@d(a:)` is gone",
            "safe @d(b:): argument `@d(b:)` is of type `Int`, and was of type `Int!`",
            "breaking @d(c:): argument `@d(c:)` is new, and has to be given",
            "safe @new: directive `@new` is new",
        ],
    )]);
}

/// A schema said in code, and the same in the language of a type system.
fn in_code(change: impl FnOnce(&mut SchemaBuilder)) -> Schema {
    use TypeKind::*;
    let mut b = Schema::builder();
    let (int, float) = (TypeRef::new(TypeId::INT), TypeRef::new(TypeId::FLOAT));
    let [user, node, role, filter, found] = ["User", "Node", "Role", "Filter", "Found"].map(|name| b.named(name));
    let of = TypeRef::new;
    b.define(Union, "Found").member(user);
    b.define(Interface, "Node").field("id", of(TypeId::ID).non_null());
    let mut ty = b.define(Object, "User").implement(node).description("Who reads.");
    ty.field("role", of(role).non_null());
    ty.field("id", of(TypeId::ID).non_null());
    ty.field("karma", float).deprecated("nobody has any");
    let mut ty = b.define(Enum, "Role");
    ty.value("GUEST");
    ty.value("ADMIN").description("Who may do anything.");
    let mut ty = b.define(InputObject, "Filter");
    ty.input_field("role", of(role)).default_value(Value::enumeration("GUEST"));
    ty.input_field("least", float).default_value(1);
    ty.input_field("ids", of(TypeId::ID).non_null().list()).default_value(vec![7]);
    let mut ty = b.define(Object, "Query");
    let mut find = ty.field("find", of(found).non_null().list());
    find.argument("first", int.non_null()).default_value(10);
    find.argument("filter", of(filter)).default_value([("least", 2.0)]);
    b.define(Scalar, "Date").specified_by("https://example.com/date");
    let mut slow = b.directive("slow").repeatable().location(DirectiveLocation::Field).location(DirectiveLocation::Query);
    slow.argument("ms", int).default_value(Value::Null);
    change(&mut b);
    b.build().unwrap_or_else(|errors| panic!("{errors}"))
}

const IN_TEXT: &str = r#"
    directive @slow(ms: Int = null) repeatable on QUERY | FIELD
    scalar Date @specifiedBy(url: "https://example.com/date")
    type Query { find(filter: Filter = { least: 2 }, first: Int! = 10): [Found!] }
    enum Role { "Who may do anything." ADMIN GUEST }
    input Filter { role: Role = GUEST least: Float = 1.0 ids: [ID!] = "7" }
    "Who reads." type User implements Node { id: ID! role: Role! karma: Float @deprecated(reason: "nobody has any") }
    interface Node { id: ID! }
    union Found = User
"#;

/// It is nothing to a comparison how a schema was made.
#[test]
fn a_schema_in_code_and_one_in_text() {
    let (code, text) = (in_code(|_| {}), read(IN_TEXT));
    assert_eq!(said(&code, &text), [""; 0]);
    assert_eq!(said(&text, &code), [""; 0]);

    // The text is what clients depend on, and the code is what they get.
    let next = in_code(|b| {
        let (user, date) = (b.named("User"), b.named("Date"));
        b.ty(user).field("joined", TypeRef::new(date));
        let role = b.named("Role");
        b.ty(role).value("ROBOT");
        let filter = b.named("Filter");
        b.ty(filter).input_field("joined", TypeRef::new(date));
    });
    assert_eq!(
        said(&text, &next),
        ["dangerous Role.ROBOT: value `Role.ROBOT` is new", "safe Filter.joined: input field `Filter.joined` is new", "safe User.joined: field `User.joined` is new"]
    );
    // `Role` is in `Filter`, so a client can give a role.
    assert_eq!(
        said(&next, &text),
        ["breaking User.joined: field `User.joined` is gone", "breaking Role.ROBOT: value `Role.ROBOT` is gone", "breaking Filter.joined: input field `Filter.joined` is gone"]
    );
}

/// The check of a scalar is code, and no difference.
#[test]
fn the_check_of_a_scalar_is_not_compared() {
    let checked = |check: bool| {
        let mut b = Schema::builder();
        b.document(&"type Query { a(s: S = 1): S } scalar S".parse().unwrap());
        let s = b.named("S");
        if check {
            let _ = b.ty(s).check(|value| if value.as_i32() == Some(1) { Ok(()) } else { Err("it is not one".to_owned()) });
        }
        b.build().unwrap()
    };
    assert_eq!(said(&checked(true), &checked(false)), [""; 0]);
    assert_eq!(said(&checked(false), &checked(true)), [""; 0]);
}

// ---------------------------------------------------------------------------------------
// Random schemas
// ---------------------------------------------------------------------------------------

/// How many cases a test runs: a few under Miri, `debug` in a debug build, `release` in a
/// release build.
const fn cases(debug: u64, release: u64) -> u64 {
    if cfg!(miri) {
        3
    } else if cfg!(debug_assertions) {
        debug
    } else {
        release
    }
}

/// A schema has no change to itself, to what it prints, and to the same definitions in another
/// order.
#[test]
fn a_schema_and_itself() {
    let same = |one: &Schema, other: &Schema, what: &str| assert_eq!((said(one, other), said(other, one)), (vec![], vec![]), "{what}:\n{one}\n\n{other}");
    let whole = read(WHOLE);
    same(&whole, &whole, "itself");
    same(&whole, &read(&whole.to_string()), "what it prints");
    for seed in 0..cases(300, 20_000) {
        let mut random = Random::new(!seed);
        // The directives that several extensions apply to one thing are in the order of the
        // extensions, which is a difference, so that those stay as they are.
        let (extensions, mut definitions): (Vec<_>, Vec<_>) = generate(seed).definitions.into_iter().partition(|definition| definition.is_extension);
        let mut in_this_order = |definitions: &[Definition]| read(&space(&[tokens(definitions), tokens(&extensions)].concat(), &mut random));
        let schema = in_this_order(&definitions);
        definitions.reverse();
        let reversed = in_this_order(&definitions);
        same(&schema, &schema, "itself");
        same(&schema, &read(&schema.to_string()), "what it prints");
        same(&schema, &reversed, "the same in another order");
    }
}

/// Everything that the readers of a schema say, by coordinate: each thing that can be different
/// under a name of its own, with what it is. Of what is built in that is what is applied to it.
type Facts = BTreeMap<String, BTreeMap<String, String>>;

/// Every default by its coordinate, as it is written and in the one way of [`value`].
type Defaults = BTreeMap<String, (String, String)>;

/// What `schema` says. A default that is written as in `known` counts as that one, whatever
/// became of the types of the fields in it: that is said of them.
fn facts(schema: &Schema, known: &Defaults) -> (Facts, Defaults) {
    let (mut facts, mut defaults) = (Facts::new(), Defaults::new());
    let mut add = |at: &str, name: &str, what: Option<String>| {
        let of = facts.entry(at.to_owned()).or_default();
        what.and_then(|what| of.insert(name.to_owned(), what));
    };
    // Of everything that has a name.
    macro_rules! said {
        ($at:expr, $thing:expr) => {
            add($at, "description", $thing.description().map(str::to_owned));
            add($at, "directives", applied($thing.directives()));
        };
    }
    for operation in [OperationType::Query, OperationType::Mutation, OperationType::Subscription] {
        add("", operation.as_str(), schema.root(operation).map(|root| root.name().to_owned()));
    }
    said!("", schema);
    macro_rules! input {
        ($at:expr, $input:expr) => {
            let (at, input): (&str, InputValueDefinition<'_>) = ($at, $input);
            said!(at, input);
            add(at, "deprecation", input.deprecation().map(str::to_owned));
            add(at, "type", Some(schema.written(input.ty()).to_string()));
            if let Some(default) = input.default_value() {
                let written = default.to_string();
                let known = known.get(at).filter(|(known, _)| *known == written).map(|(_, made)| made.clone());
                let made = known.unwrap_or_else(|| value(schema, input.ty(), default).to_string());
                add(at, "default", Some(made.clone()));
                defaults.insert(at.to_owned(), (written, made));
            }
        };
    }
    for ty in schema.types() {
        let name = ty.name();
        if ty.is_built_in() {
            add(name, "directives", applied(ty.directives()));
            continue;
        }
        said!(name, ty);
        add(name, "kind", Some(format!("{:?}", ty.kind())));
        add(name, "one of", ty.is_one_of().then(String::new));
        add(name, "specified", ty.specified_by_url().map(str::to_owned));
        for possible in ty.possible_types() {
            add(name, &format!("possible {}", possible.name()), Some(String::new()));
        }
        for interface in ty.interfaces().iter().filter(|_| ty.kind() == TypeKind::Interface) {
            add(name, &format!("implements {}", interface.name()), Some(String::new()));
        }
        for field in ty.fields() {
            let at = format!("{name}.{}", field.name());
            said!(&at, field);
            add(&at, "deprecation", field.deprecation().map(str::to_owned));
            add(&at, "type", Some(schema.written(field.ty()).to_string()));
            for argument in field.arguments() {
                input!(&format!("{at}({}:)", argument.name()), argument);
            }
        }
        for value in ty.values() {
            let at = format!("{name}.{}", value.name());
            said!(&at, value);
            add(&at, "deprecation", value.deprecation().map(str::to_owned));
        }
        for field in ty.input_fields() {
            input!(&format!("{name}.{}", field.name()), field);
        }
    }
    for directive in schema.directive_definitions() {
        let at = format!("@{}", directive.name());
        if directive.is_built_in() {
            add(&at, "directives", applied(directive.directives()));
            continue;
        }
        said!(&at, directive);
        add(&at, "deprecation", directive.deprecation().map(str::to_owned));
        add(&at, "repeatable", directive.is_repeatable().then(String::new));
        for location in directive.locations() {
            add(&at, &format!("on {location}"), Some(String::new()));
        }
        for argument in directive.arguments() {
            input!(&format!("{at}({}:)", argument.name()), argument);
        }
    }
    (facts, defaults)
}

/// How many changes there should be at each coordinate that has any: one for each thing that is
/// different about it, and one for what is new, gone or a type of another kind, of which nothing
/// more is said.
fn expected(before: &Facts, after: &Facts) -> BTreeMap<String, usize> {
    let mut expected = BTreeMap::new();
    let whole = |at: &str| before.get(at).zip(after.get(at)).is_some_and(|(was, is)| was.get("kind") == is.get("kind"));
    for at in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        if !owners(at).into_iter().all(whole) {
            continue;
        }
        let (Some(was), Some(is)) = (before.get(at), after.get(at)) else {
            expected.insert(at.clone(), 1);
            continue;
        };
        if !whole(at) {
            expected.insert(at.clone(), 1);
            continue;
        }
        let is_said = |name: &str| match name.split_once(' ') {
            // A type that is gone is not missing wherever it was listed, and neither is an
            // interface that is new.
            Some(("possible", ty)) => after.contains_key(ty),
            Some(("implements", ty)) => before.contains_key(ty) && after.contains_key(ty),
            _ => true,
        };
        let names: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
        let different = names.into_iter().filter(|name| was.get(*name) != is.get(*name) && is_said(name)).count();
        if different > 0 {
            expected.insert(at.clone(), different);
        }
    }
    expected
}

/// The directives of the schema's own that are applied, in order, each with its arguments in
/// the order of their names. `None` if there are none.
fn applied<'a>(directives: List<'a, Directive<'a>>) -> Option<String> {
    let one = |directive: Directive<'a>| {
        let arguments: BTreeMap<_, _> = directive.arguments().iter().map(|argument| (argument.name(), argument.value().to_string())).collect();
        format!("@{}{arguments:?}", directive.name())
    };
    let all: String = directives.iter().filter(|directive| !directive.definition().is_built_in()).map(one).collect();
    (!all.is_empty()).then_some(all)
}

/// `value` in one way of the many that it can be written in for type `ty`: a list where one is
/// expected, a number as a number, and the fields of an input object in the order of their
/// names. What a value leaves out is left out here.
fn value(schema: &Schema, ty: TypeRef, given: &Value) -> Value {
    if given.is_null() {
        return Value::Null;
    }
    if let Some(item) = ty.item() {
        let one = std::slice::from_ref(given);
        return Value::List(given.as_list().unwrap_or(one).iter().map(|one| value(schema, item, one)).collect());
    }
    let named = schema.type_definition(ty.named());
    match (given, ty.named()) {
        (Value::Object(fields), _) if named.kind() == TypeKind::InputObject => {
            let of = |name: &str| named.input_field(name).expect("the field exists").ty();
            let mut fields: Vec<_> = fields.iter().map(|(name, given)| (name.clone(), value(schema, of(name), given))).collect();
            fields.sort_by(|(a, _), (b, _)| a.cmp(b));
            Value::Object(fields)
        }
        (_, TypeId::FLOAT) => Value::from(given.as_f64().expect("a number")),
        (Value::Int(text), TypeId::ID) => Value::String(text.clone()),
        _ => given.clone(),
    }
}

/// The coordinates of what the thing at `coordinate` belongs to: a field and its type, of an
/// argument.
fn owners(coordinate: &str) -> Vec<&str> {
    let mut owners = Vec::new();
    for end in ['(', '.'] {
        owners.extend(coordinate.split_once(end).map(|(owner, _)| owner));
    }
    owners
}

/// Everything that two schemas say otherwise is a change, once, and nothing else is: for a text
/// and the same with a token or a definition changed, if that is a schema still.
#[test]
fn there_are_changes_where_two_schemas_differ() {
    let mut tally = Tally::new();
    for seed in 0..cases(400, 40_000) {
        let definitions = generate(seed).definitions;
        let first = read(&space(&tokens(&definitions), &mut Random::new(seed)));
        let ((before, defaults), whole) = (facts(&first, &Defaults::new()), tokens(&definitions));
        let mut random = Random::new(!seed);
        for _ in 0..8 {
            let mut changed = whole.clone();
            if random.once_in(4) {
                let mut definitions = definitions.clone();
                definitions.remove(random.below(definitions.len()));
                changed = tokens(&definitions);
            } else {
                // A name for a name and a number for a number leave a schema most often.
                let kind = |token: &str| token.chars().next().map(|c| if c.is_alphabetic() { 'a' } else { c });
                let at = random.below(changed.len());
                let others: Vec<&String> = whole.iter().filter(|token| kind(token) == kind(&whole[at]) && **token != whole[at]).collect();
                if let Some(other) = (!others.is_empty()).then(|| random.pick(&others)) {
                    changed[at] = other.clone();
                }
            }
            let text = changed.join(" ");
            let Ok(second) = text.parse::<Schema>() else {
                count(&mut tally, "no schema", 1);
                continue;
            };
            let changes = first.changes_to(&second);
            let (after, _) = facts(&second, &defaults);
            let fail = |what: &str| panic!("{what}, for seed {seed}:\n{first}\n\n{second}\n\n{changes:#?}");
            count(&mut tally, if changes.is_empty() { "no change" } else { "changes" }, 1);
            let mut found = BTreeMap::new();
            for change in &changes {
                let at = change.coordinate().unwrap_or("");
                *found.entry(at.to_owned()).or_insert(0) += 1;
                if !at.is_empty() && !change.message().contains(&format!("`{at}`")) {
                    fail(&format!("the change does not name `{at}`: {change}"));
                }
            }
            let expected = expected(&before, &after);
            if found != expected {
                fail(&format!("there are changes at {found:?}, and should be at {expected:?}"));
            }
            if second.changes_to(&first).is_empty() != changes.is_empty() {
                fail("the one is different from the other, and not the other from it");
            }
        }
    }
    if !cfg!(miri) {
        let least = cases(400, 40_000) as usize;
        assert!(tally["changes"] >= least && tally["no change"] >= least / 10, "{tally:?}");
    }
}
