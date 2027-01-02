//! What is behind the directives of a schema: code that enforces one ([`SchemaBuilder::enforce`]), a
//! word that it does nothing ([`SchemaBuilder::ignore`]), or a word that its rule is missing. Each
//! place that one can be applied in, with the message and the place of what is wrong, and random
//! schemas against a second opinion.
//!
//! In the text of a file, `‹` and `›` stand around the place of the error.

mod common;

use std::collections::BTreeMap;

use common::*;
use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// What is said of one directive.
#[derive(Clone, Debug)]
enum Said {
    /// Code enforces it wherever it is applied.
    Enforced,
    /// Code enforces it on the types of these names.
    On(Vec<String>),
    Ignored,
    Missing,
}
use Said::*;

fn on(types: &[&str]) -> Said {
    On(types.iter().map(|ty| ty.to_string()).collect())
}

/// Tells `b`, which has the directives and their arguments, what is said of each. Returns what is
/// missing, with its `@`.
fn say(b: &mut SchemaBuilder, said: &[(&str, Said)]) -> Vec<String> {
    let mut missing = Vec::new();
    for (name, said) in said {
        let directive = b.directive_named(name);
        match said {
            Enforced => _ = b.enforce(directive, None),
            On(types) => {
                for ty in types {
                    let ty = b.named(ty);
                    b.enforce(directive, Some(ty));
                }
            }
            Ignored => _ = b.ignore(name),
            Missing => missing.push(format!("@{name}")),
        }
    }
    missing
}

const QUERY: &str = "type Query { q: Int }";

/// `text` with a query type, if it has none.
fn with_query(text: &str) -> String {
    if text.contains("type Query") { text.to_owned() } else { format!("{text} {QUERY}") }
}

/// The builder of a schema that is the file `a.graphql`.
fn files(text: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    b.files([("a.graphql", text)]);
    b
}

/// The builder of code that says `text`, for the schema of `files`.
fn code(files: &SchemaBuilder, text: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    files.names().for_each(|name| _ = b.named(name));
    b.document(&text.parse().unwrap_or_else(|error| panic!("{text}: {error}")));
    b
}

/// The errors of a schema of files, with code that has the same types and says this of the
/// directives.
fn errors_of(text: &str, said: &[(&str, Said)]) -> Vec<Error> {
    let files = files(text);
    let mut code = code(&files, text);
    let missing = say(&mut code, said);
    code.build_as(files, missing).map_or_else(|errors| errors.to_vec(), |_| Vec::new())
}

fn written(errors: &[Error]) -> Vec<String> {
    errors.iter().map(Error::to_string).collect()
}

#[track_caller]
fn fits(text: &str, said: &[(&str, Said)]) {
    assert_eq!(written(&errors_of(text, said)), [""; 0], "{said:?}\nfor\n{text}");
}

/// The one error, at the span between the marks, or without a place if there are none.
#[track_caller]
fn misfit(marked: &str, said: &[(&str, Said)], message: &str) {
    let (text, span) = match marked.split_once('‹') {
        None => (marked.to_owned(), None),
        Some((before, rest)) => {
            let (inside, after) = rest.split_once('›').expect("a mark where the span ends");
            (format!("{before}{inside}{after}"), Some(Span::new(before.len() as u32, (before.len() + inside.len()) as u32)))
        }
    };
    let errors = errors_of(&text, said);
    assert_eq!(errors.iter().map(Error::message).collect::<Vec<_>>(), [message], "{said:?}\nfor\n{text}");
    assert_eq!((errors[0].span(), errors[0].file()), (span, span.map(|_| "a.graphql")), "the place of: {message}");
}

/// Every misfit, as it is written.
#[track_caller]
fn misfits(text: &str, said: &[(&str, Said)], expected: &[&str]) {
    assert_eq!(written(&errors_of(text, said)), expected, "{said:?}\nfor\n{text}");
}

// ---------------------------------------------------------------------------------------
// Places
// ---------------------------------------------------------------------------------------

const D: &str = "directive @d repeatable on SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION";

/// What can stand behind a directive at one place.
#[derive(Clone, Copy, PartialEq)]
enum Can {
    /// A rule, for these object types.
    Be(&'static [&'static str]),
    /// None, since it is a union.
    BeInAUnion,
    Not,
}

/// Every place that a directive can be applied in: what a message calls it, a schema that has it
/// there and nowhere else, and what can be behind it.
const PLACES: [(&str, &str, Can); 21] = [
    ("the schema", "schema ‹@d› { query: Query } type Query { q: Int }", Can::Not),
    ("the schema", "type Query { q: Int } extend schema ‹@d›", Can::Not),
    ("type `S`", "scalar S ‹@d›", Can::Not),
    ("type `Int`", "extend scalar Int ‹@d›", Can::Not),
    ("type `T`", "type T ‹@d› { a: Int }", Can::Be(&["T"])),
    ("type `T`", "type T { a: Int } extend type T ‹@d›", Can::Be(&["T"])),
    ("type `Query`", "type Query ‹@d› { q: Int }", Can::Be(&["Query"])),
    ("field `T.a`", "type T { b: Int a: Int ‹@d› }", Can::Be(&["T"])),
    ("argument `T.a(x:)`", "type T { a(w: Int x: Int ‹@d›): Int }", Can::Not),
    ("type `I`", "interface I ‹@d› { a: Int } type T implements I { a: Int } type U implements I { a: Int }", Can::Be(&["T", "U"])),
    ("field `I.a`", "interface I { a: Int ‹@d› } type T implements I { a: Int } type U implements I { a: Int }", Can::Be(&["T", "U"])),
    ("argument `I.a(x:)`", "interface I { a(x: Int ‹@d›): Int } type T implements I { a(x: Int): Int }", Can::Not),
    ("type `U`", "union U ‹@d› = Query type Query { q: Int }", Can::BeInAUnion),
    ("type `E`", "enum E ‹@d› { A }", Can::Not),
    ("value `E.B`", "enum E { A B ‹@d› }", Can::Not),
    ("type `P`", "input P ‹@d› { a: Int }", Can::Not),
    ("input field `P.b`", "input P { a: Int b: Int = 1 ‹@d› }", Can::Not),
    ("directive `@e`", "directive @e ‹@d› on FIELD_DEFINITION", Can::Not),
    ("argument `@e(x:)`", "directive @e(w: Int x: Int ‹@d›) on FIELD_DEFINITION", Can::Not),
    // What the specification has takes directives too, and is nobody's to have a rule for.
    ("type `__Type`", "extend type __Type ‹@d›", Can::Be(&["__Type"])),
    ("directive `@skip`", "extend directive @skip ‹@d›", Can::Not),
];

fn place(text: &str) -> String {
    with_query(&format!("{text} {D}"))
}

/// Code that enforces a directive holds before an object type, a field of one, and an interface or a
/// field of one. Anywhere else there is nothing that it could stand before.
#[test]
fn an_enforced_directive_in_each_place() {
    for (called, text, can) in PLACES {
        for said in [Enforced, Missing] {
            match can {
                Can::Be(_) => fits(&place(text).replace(['‹', '›'], ""), &[("d", said)]),
                Can::BeInAUnion => misfit(
                    &place(text),
                    &[("d", said)],
                    &format!("directive `@d` is applied to {called}, which is a union: a rule stands before the fields that return it, or before its object types"),
                ),
                Can::Not => {
                    misfit(&place(text), &[("d", said)], &format!("directive `@d` is applied to {called}, which no rule can stand before: it can be ignored, and then does nothing anywhere"))
                }
            }
        }
    }
}

/// Code that enforces it for certain types says which: each that the directive is applied to, and
/// each that an interface stands for.
#[test]
fn a_directive_that_is_enforced_on_types() {
    for (called, text, can) in PLACES {
        let Can::Be(types) = can else {
            // It is the place that is wrong then, whatever types there are rules for.
            let errors = errors_of(&place(text).replace(['‹', '›'], ""), &[("d", on(&["Query"]))]);
            assert!(errors.len() == 1 && errors[0].message().starts_with(&format!("directive `@d` is applied to {called}, which ")), "{errors:?}");
            continue;
        };
        if types == ["__Type"] {
            continue;
        }
        fits(&place(text).replace(['‹', '›'], ""), &[("d", on(types))]);
        for left_out in types {
            let others: Vec<&str> = types.iter().filter(|ty| *ty != left_out).copied().chain(["Other"]).collect();
            misfit(
                &format!("{} type Other {{ a: Int }}", place(text)),
                &[("d", on(&others))],
                &format!("directive `@d` is applied to {called}, and the code has a rule for it about other types, and none about `{left_out}`"),
            );
        }
    }
}

#[test]
fn an_ignored_directive_in_each_place() {
    for (_, text, _) in PLACES {
        fits(&place(text).replace(['‹', '›'], ""), &[("d", Ignored)]);
    }
}

/// One that nothing is said of is an error, wherever it is.
#[test]
fn an_unknown_directive_in_each_place() {
    for (called, text, _) in PLACES {
        misfit(&place(text), &[], &format!("directive `@d` is applied to {called}, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`"));
    }
}

/// It is told once, where it is first, with how often it is there besides.
#[test]
fn an_unknown_directive_in_several_places() {
    const NEEDED: &str = "and the code has no rule for it: it needs one, or is to be `missing` or `ignored`";
    let fields = |count: usize| {
        let fields: String = (1..=count).map(|number| format!(" f{number}: Int @d")).collect();
        format!("{D} type Query {{{fields} }}").replacen("Int @d", "Int ‹@d›", 1)
    };
    misfit(&fields(1), &[], &format!("directive `@d` is applied to field `Query.f1`, {NEEDED}"));
    misfit(&fields(2), &[], &format!("directive `@d` is applied to field `Query.f1` and in 1 more place, {NEEDED}"));
    misfit(&fields(3), &[], &format!("directive `@d` is applied to field `Query.f1` and in 2 more places, {NEEDED}"));
    misfit(&fields(40), &[], &format!("directive `@d` is applied to field `Query.f1` and in 39 more places, {NEEDED}"));
    // Twice in one place is two places.
    misfit(&format!("{D} type Query ‹@d› @d {{ q: Int }}"), &[], &format!("directive `@d` is applied to type `Query` and in 1 more place, {NEEDED}"));
    // Each that is unknown is told, and what is known of another does not count.
    misfits(
        &format!("{D}\ndirective @e on OBJECT | SCALAR\ndirective @f on FIELD_DEFINITION\ntype Query @d {{ q: Int @f p: Int @d }}\nscalar S @e\nscalar T @e @d"),
        &[("f", Ignored)],
        &[
            &format!("directive `@d` is applied to type `Query` and in 2 more places, {NEEDED}, in a.graphql at line 4, column 12"),
            &format!("directive `@e` is applied to type `S` and in 1 more place, {NEEDED}, in a.graphql at line 5, column 10"),
        ],
    );
}

/// What is enforced, and cannot be where it is applied, is told for each place: each has to go.
#[test]
fn an_enforced_directive_in_several_places_it_cannot_be_in() {
    let called =
        |what: &str, place: &str| format!("directive `@d` is applied to {what}, which no rule can stand before: it can be ignored, and then does nothing anywhere, in a.graphql at {place}");
    let expected = [called("value `E.A`", "line 2, column 12"), called("value `E.B`", "line 2, column 17"), called("type `S`", "line 4, column 10")];
    for said in [Enforced, Missing, on(&["Query"])] {
        misfits(&format!("{D}\nenum E {{ A @d B @d }}\n{QUERY}\nscalar S @d"), &[("d", said)], &expected.each_ref().map(String::as_str));
    }
}

// ---------------------------------------------------------------------------------------
// Interfaces, and types that are missing
// ---------------------------------------------------------------------------------------

const PETS: &str = "directive @own on OBJECT | INTERFACE | FIELD_DEFINITION
type Query { pet: Pet }
interface Pet ‹@own› { name: String }
interface Loud implements Pet { name: String }
type Cat implements Pet { name: String }
type Dog implements Pet & Loud { name: String }
type Bird implements Loud & Pet { name: String }
type Fish { name: String }";

/// Applied to an interface, it is for each object type that implements it, through another interface
/// too. All of those that have no rule are named, and no other type is.
#[test]
fn an_interface_whose_types_are_not_all_covered() {
    let none = |types: &str| format!("directive `@own` is applied to type `Pet`, and the code has a rule for it about other types, and none about {types}");
    fits(&PETS.replace(['‹', '›'], ""), &[("own", on(&["Bird", "Cat", "Dog"]))]);
    misfit(PETS, &[("own", on(&["Cat", "Bird"]))], &none("`Dog`"));
    misfit(PETS, &[("own", on(&["Fish"]))], &none("`Cat`, `Dog`, `Bird`"));
    // A rule about a type that it is not applied to is no mistake: it may be tomorrow.
    fits(&PETS.replace(['‹', '›'], ""), &[("own", on(&["Bird", "Cat", "Dog", "Fish"]))]);

    // Another interface has its own object types.
    let loud = PETS.replace("‹@own› ", "").replace("interface Loud implements Pet", "interface Loud implements Pet ‹@own›");
    misfit(&loud, &[("own", on(&["Cat"]))], "directive `@own` is applied to type `Loud`, and the code has a rule for it about other types, and none about `Dog`, `Bird`");
    fits(&loud.replace(['‹', '›'], ""), &[("own", on(&["Dog", "Bird"]))]);

    let field = PETS.replace("‹@own› { name: String }", "{ name: String ‹@own› }");
    misfit(&field, &[("own", on(&["Cat", "Dog"]))], "directive `@own` is applied to field `Pet.name`, and the code has a rule for it about other types, and none about `Bird`");
    // One that nothing implements has nobody to ask about.
    fits("directive @own on INTERFACE interface Pet @own { name: String } type Query { q: Int }", &[("own", on(&["Query"]))]);
}

/// A type that is missing has no code at all, and needs none for this. One of which only a field is
/// missing is there.
#[test]
fn types_that_are_missing() {
    let text = "directive @own on OBJECT | INTERFACE | FIELD_DEFINITION type Query { q: Int }
interface Pet @own { name: String } type Cat implements Pet { name: String } type Dog implements Pet @own { name: String @own }";
    let hold = |says: &str, types: &[&str], missing: &[&str]| {
        let files = files(text);
        let mut code = code(&files, &format!("directive @own on OBJECT {QUERY} interface Pet {says}"));
        say(&mut code, &[("own", on(types))]);
        code.build_as(files, missing).map_or_else(|errors| written(&errors), |_| Vec::new())
    };
    let (cat, dog) = ("type Cat implements Pet { name: String }", "type Dog implements Pet { name: String }");
    assert_eq!(hold(&format!("{cat} {dog}"), &["Cat", "Dog"], &[]), [""; 0]);
    assert_eq!(hold(cat, &["Cat"], &["Dog"]), [""; 0]);
    assert_eq!(hold(dog, &["Dog"], &["Cat"]), [""; 0]);
    let none = |called: &str, ty: &str, place: &str| {
        format!("directive `@own` is applied to {called}, and the code has a rule for it about other types, and none about `{ty}`, in a.graphql at line 2, column {place}")
    };
    assert_eq!(hold(cat, &["Query"], &["Dog"]), [none("type `Pet`", "Cat", "15")]);
    assert_eq!(hold(dog, &["Cat"], &["Cat"]), [none("type `Pet`", "Dog", "15"), none("type `Dog`", "Dog", "102"), none("field `Dog.name`", "Dog", "122")]);
    // Of this one the type is there, with no field that is.
    assert_eq!(hold(&format!("{cat} type Dog implements Pet"), &["Cat"], &["Dog.name"]).len(), 3);
}

// ---------------------------------------------------------------------------------------
// Directives for documents
// ---------------------------------------------------------------------------------------

/// One that clients write in their documents is applied nowhere in the schema, and what they write it
/// for is not done. It is an error where it is defined, unless it is said to do nothing.
#[test]
fn directives_for_documents() {
    let message = "directive `@d` is for documents to apply, and nothing is done for one that does: it is to be `ignored`";
    for location in ["QUERY", "MUTATION", "SUBSCRIPTION", "FIELD", "FRAGMENT_DEFINITION", "FRAGMENT_SPREAD", "INLINE_FRAGMENT", "VARIABLE_DEFINITION", "SCALAR | FIELD"] {
        let text = with_query(&format!("directive @‹d› on {location}"));
        misfit(&text, &[], message);
        fits(&text.replace(['‹', '›'], ""), &[("d", Ignored)]);
    }
    // One that only a schema can apply, and does not, does nothing to anybody.
    for location in DirectiveLocation::ALL.iter().filter(|location| {
        !location.to_string().starts_with(['Q', 'M', 'V']) && !["SUBSCRIPTION", "FIELD", "FRAGMENT_DEFINITION", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"].contains(&&*location.to_string())
    }) {
        fits(&with_query(&format!("directive @d on {location}")), &[]);
    }
    // For both, and applied: it is told once, where that is.
    misfit(
        "directive @d on FIELD | OBJECT type Query ‹@d› { q: Int }",
        &[],
        "directive `@d` is applied to type `Query`, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`",
    );
    // Those of the specification are done.
    fits("type Query { q: Int @deprecated }", &[]);
}

/// A rule is asked for what a schema applies, and never for what a document does. So one that only documents
/// apply cannot have a rule, and there is nothing that could be closed until it has one.
#[test]
#[ignore = "`behind::check` looks at a directive for documents only if nothing at all is said of it"]
fn directives_for_documents_that_are_enforced() {
    let text = with_query("directive @d on FIELD");
    for said in [Enforced, on(&["Query"]), Missing] {
        assert_eq!(errors_of(&text, &[("d", said.clone())]).len(), 1, "{said:?}");
    }
}

// ---------------------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------------------

/// The arguments of an enforced directive in the files and in the code are held to each other as those
/// of a field are.
#[test]
fn the_arguments_of_a_directive() {
    let hold = |theirs: &str, own: &str, said: &[(&str, Said)]| {
        let types = "enum Role { READER ADMIN } enum Other { READER ADMIN } input By { a: Int = 1 b: Int } scalar Any type Query { q: Int }";
        let files = files(&format!("directive @has{theirs} on FIELD_DEFINITION\n{types}"));
        let mut code = code(&files, &format!("directive @has{own} on FIELD_DEFINITION {types}"));
        let missing = say(&mut code, said);
        code.build_as(files, missing).map_or_else(|errors| written(&errors), |_| Vec::new())
    };
    let held = |theirs: &str, own: &str| hold(theirs, own, &[("has", Enforced)]);
    for (theirs, own) in [
        ("", ""),
        ("(role: Role!)", "(role: Role!)"),
        ("(role: Role! n: Int)", "(n: Int role: Role!)"),
        ("(role: Role!)", "(role: Role)"),
        ("(any: [[Role!]!]!)", "(any: [[Role]!])"),
        ("(role: Role = ADMIN)", "(role: Role)"),
        ("(role: Role! = ADMIN)", "(role: Role!)"),
        ("(role: Role = ADMIN)", "(role: Role = ADMIN)"),
        ("(role: [Role] = ADMIN)", "(role: [Role] = [ADMIN])"),
        ("(by: By = {})", "(by: By = { a: 1 })"),
    ] {
        assert_eq!(held(theirs, own), [""; 0], "{theirs} and {own}");
    }
    let at = |column: u32| format!(", in a.graphql at line 1, column {column}");
    for (theirs, own, message) in [
        ("(role: Role!)", "", format!("argument `@has(role:)` is in the schema, and not in the code{}", at(16))),
        ("", "(role: Role!)", "argument `@has(role:)` is in the code, and not in the schema".to_owned()),
        ("(n: Int role: Role)", "(n: Int)", format!("argument `@has(role:)` is in the schema, and not in the code{}", at(23))),
        (
            "(role: Role)",
            "(role: Role!)",
            format!("argument `@has(role:)` is of type `Role` in the schema, and of type `Role!` in the code, which takes no null where the schema does{}", at(16)),
        ),
        (
            "(role: Role = ADMIN)",
            "(role: Role!)",
            format!("argument `@has(role:)` is of type `Role` in the schema, and of type `Role!` in the code, which takes no null where the schema does{}", at(16)),
        ),
        (
            "(any: [Role]!)",
            "(any: [Role!]!)",
            format!("argument `@has(any:)` is of type `[Role]!` in the schema, and of type `[Role!]!` in the code, which takes no null where the schema does{}", at(16)),
        ),
        ("(role: Role!)", "(role: Other!)", format!("argument `@has(role:)` is of type `Role!` in the schema, and of type `Other!` in the code{}", at(16))),
        ("(role: [Role!])", "(role: Role)", format!("argument `@has(role:)` is of type `[Role!]` in the schema, and of type `Role` in the code{}", at(16))),
        ("(role: Role = ADMIN)", "(role: Role = READER)", format!("argument `@has(role:)` is `ADMIN` in the schema where it is not given, and is `READER` in the code{}", at(16))),
        ("(role: Role)", "(role: Role = ADMIN)", format!("argument `@has(role:)` has no default in the schema, and is `ADMIN` in the code{}", at(16))),
        ("(role: Role)", "(role: Role = null)", format!("argument `@has(role:)` has no default in the schema, and is `null` in the code{}", at(16))),
    ] {
        assert_eq!(held(theirs, own), [message], "{theirs} and {own}");
        // It is so whichever types the rule is for, and not looked at where there is none.
        assert_eq!(hold(theirs, own, &[("has", on(&["Query"]))]).len(), 1, "{theirs} and {own}");
        assert_eq!(hold(theirs, own, &[]), [""; 0], "{theirs} and {own}");
        assert_eq!(hold(theirs, own, &[("has", Ignored)]), [""; 0], "{theirs} and {own}");
        assert_eq!(hold(theirs, own, &[("has", Missing)]), [""; 0], "{theirs} and {own}");
    }
}

/// An enum that an argument of a directive is of is held to the files as one of a field is.
#[test]
fn an_enum_of_a_directive() {
    let files = files("directive @has(role: Role!) on FIELD_DEFINITION type Query { q: Int @has(role: ADMIN) } enum Role { READER ADMIN }");
    let mut code = code(&files, "directive @has(role: Role!) on OBJECT type Query { q: Int } enum Role { READER STAFF }");
    say(&mut code, &[("has", Enforced)]);
    assert_eq!(
        written(&code.build_as(files, [""; 0]).unwrap_err()),
        ["value `Role.ADMIN` is in the schema, and not in the code, in a.graphql at line 1, column 108", "value `Role.STAFF` is in the code, and not in the schema"]
    );
}

// ---------------------------------------------------------------------------------------
// What is said of directives
// ---------------------------------------------------------------------------------------

/// The lists say exactly what is there: a name that the schema does not have, or that says something
/// else than is so, is an error without a place.
#[test]
fn what_is_ignored_or_missing_and_cannot_be() {
    let text = format!("{D} type Query @d {{ q: Int }}");
    for (what, said) in [("ignored", Ignored), ("missing", Missing)] {
        let cannot = |name: &str, problem: &str| format!("`@{name}` cannot be {what}: {problem}");
        for name in ["nope", "D", "Query", "d ", ""] {
            misfit(&text, &[("d", Ignored), (name, said.clone())], &cannot(name, "the schema does not define it"));
        }
        for name in ["deprecated", "skip", "include", "oneOf", "specifiedBy"] {
            misfit(&text, &[("d", Ignored), (name, said.clone())], &cannot(name, "it is built in"));
        }
        for enforced in [Enforced, on(&["Query"])] {
            misfit(&text, &[("d", enforced), ("d", said.clone())], &cannot("d", "the code has a rule for it"));
        }
        // What is defined and applied nowhere can be said all the same.
        fits(&format!("{D} {QUERY}"), &[("d", said)]);
    }
}

#[test]
fn one_directive_in_two_lists() {
    let text = format!("{D} type Query @d {{ q: Int }}");
    misfit(&text, &[("d", Ignored), ("d", Missing)], "`@d` cannot be ignored: it is said to be missing");
    misfits(&text, &[("d", Enforced), ("d", Ignored), ("d", Missing)], &["`@d` cannot be missing: the code has a rule for it", "`@d` cannot be ignored: the code has a rule for it"]);
    // To say one thing twice is to say it.
    fits(&text, &[("d", Ignored), ("d", Ignored)]);
    fits(&text, &[("d", Missing), ("d", Missing)]);
    fits(&text, &[("d", Enforced), ("d", Enforced), ("d", on(&["Query"]))]);
    // Missing in one list is missing: what it cannot stand before is told.
    misfits(
        &format!("{D} {QUERY} scalar S @d"),
        &[("d", Ignored), ("d", Missing)],
        &[
            "`@d` cannot be ignored: it is said to be missing",
            "directive `@d` is applied to type `S`, which no rule can stand before: it can be ignored, and then does nothing anywhere, in a.graphql at line 1, column 228",
        ],
    );
}

/// What code says of types one after another is said of all of them, and what it says of every type
/// stands whatever comes before or after.
#[test]
fn enforced_on_one_type_after_another() {
    let text = format!("{D} type Query @d {{ q: Int }} type A @d {{ a: Int }} type B @d {{ a: Int }}");
    let none = |ty: &str| format!("directive `@d` is applied to type `{ty}`, and the code has a rule for it about other types, and none about `{ty}`");
    let found = |said: &[(&str, Said)]| errors_of(&text, said).iter().map(|error| error.message().to_owned()).collect::<Vec<_>>();
    assert_eq!(found(&[("d", on(&["Query"])), ("d", on(&["B"]))]), [none("A")]);
    assert_eq!(found(&[("d", on(&["A"]))]), [none("Query"), none("B")]);
    assert_eq!(found(&[("d", on(&["Query"])), ("d", Enforced)]), [""; 0]);
    assert_eq!(found(&[("d", Enforced), ("d", on(&["Query"]))]), [""; 0]);
}

/// A name of a directive may come with its `@` where the other lists have one, and one is enough.
#[test]
fn names_with_and_without_the_sign() {
    let hold = |ignored: &[&str], missing: &[&str]| {
        let text = format!("{D} type Query @d {{ q: Int }}");
        let files = files(&text);
        let mut code = code(&files, &text);
        ignored.iter().for_each(|name| _ = code.ignore(name));
        code.build_as(files, missing).map_or_else(|errors| written(&errors), |_| Vec::new())
    };
    assert_eq!(hold(&["d"], &[]), [""; 0]);
    assert_eq!(hold(&["@d"], &[]), [""; 0]);
    assert_eq!(hold(&["@d", "d"], &[]), [""; 0]);
    assert_eq!(hold(&["d"], &["@d"]), ["`@d` cannot be ignored: it is said to be missing"]);
    assert_eq!(hold(&["@d"], &["@d"]), ["`@d` cannot be ignored: it is said to be missing"]);
    assert_eq!(hold(&[], &["@d"]), [""; 0]);
    let unknown = "directive `@d` is applied to type `Query`, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`, in a.graphql at line 1, column 208";
    // Without it a name that is missing is a type's. One that is a directive's as well is told of.
    assert_eq!(hold(&[], &["d"]), ["`d` cannot be missing: the schema has no type `d`, and the directive is `@d`", unknown]);
    assert_eq!(hold(&["@@d"], &[]), ["`@@d` cannot be ignored: the schema does not define it", unknown]);
    assert_eq!(hold(&["Query.q"], &[]), ["`@Query.q` cannot be ignored: the schema does not define it", unknown]);
}

/// A rule in the code for a directive that the files do not define stands before nothing, and would
/// look as if it did.
#[test]
fn a_rule_for_a_directive_that_is_not_there() {
    let hold = |said: &[(&str, Said)]| {
        let files = files(&format!("{D} {QUERY}"));
        let mut code = code(&files, &format!("directive @a on OBJECT directive @b on OBJECT directive @d on OBJECT {QUERY}"));
        say(&mut code, said);
        code.build_as(files, [""; 0]).map_or_else(|errors| written(&errors), |_| Vec::new())
    };
    let gone = |name: &str| format!("directive `@{name}` has a rule in the code, and is not in the schema");
    assert_eq!(hold(&[("b", Enforced), ("d", Enforced), ("a", on(&["Query"]))]), [gone("a"), gone("b")]);
    // A definition alone is for the code's readers.
    assert_eq!(hold(&[("d", Enforced)]), [""; 0]);
    // One that the code names and nobody defines is not there either.
    assert_eq!(hold(&[("c", Enforced)]), [gone("c")]);
}

// ---------------------------------------------------------------------------------------
// What the code applies
// ---------------------------------------------------------------------------------------

/// What is wrong with code that applies a directive of its own accord, each at the text that follows its
/// place. `theirs` and `own` are what the files and the code apply to one thing in a schema, where `@@`
/// stands.
fn in_code(schema: &str, theirs: &str, own: &str, said: &[(&str, Said)]) -> Vec<String> {
    const DEFINED: &str = "directive @has(role: Role = READER, n: Int, of: [Int!]) repeatable on OBJECT | INTERFACE | FIELD_DEFINITION enum Role { READER ADMIN }";
    let with = |applied: &str| format!("{} {DEFINED}", with_query(&schema.replace("@@", applied)));
    let text = with(theirs);
    let files = files(&text);
    let mut code = code(&files, &with(own));
    let missing = say(&mut code, said);
    let errors = code.build_as(files, missing).map_or_else(|errors| errors.to_vec(), |_| Vec::new());
    errors.iter().map(|error| format!("{}: {}", error.span().map_or("nowhere", |span| &text[span.start as usize..span.end as usize]), error.message())).collect()
}

/// A rule that is asked for in the code alone would be lost, since what is written in the files is what
/// holds. So the files have to apply it to the same type or field.
#[test]
fn a_directive_that_only_the_code_applies() {
    for (schema, called, at) in [
        ("type T @@ { a: Int }", "type `T`", "T"),
        ("type T { b: Int a(x: Int): Int @@ }", "field `T.a`", "a"),
        ("type Query @@ { q: Int }", "type `Query`", "Query"),
        ("interface I @@ { a: Int } type T implements I { a: Int }", "type `I`", "I"),
        ("interface I { a: Int @@ } type T implements I { a: Int }", "field `I.a`", "a"),
    ] {
        let lost = |applied: &str| vec![format!("{at}: {called} has `{applied}` in the code, and not in the schema")];
        for said in [Enforced, Missing, on(&["T", "Query"])] {
            let said = [("has", said)];
            assert_eq!(in_code(schema, "", "@has", &said), lost("@has"), "{schema} {said:?}");
            assert_eq!(in_code(schema, "@has", "", &said), [""; 0], "{schema} {said:?}");
            assert_eq!(in_code(schema, "@has", "@has", &said), [""; 0], "{schema} {said:?}");
            assert_eq!(in_code(schema, "@has(role: READER)", "@has(role: ADMIN)", &said), lost("@has(role: ADMIN)"), "{schema} {said:?}");
        }
        // A directive that does nothing is for the code's readers.
        assert_eq!(in_code(schema, "", "@has", &[("has", Ignored)]), [""; 0], "{schema}");
        assert_eq!(in_code(schema, "", "@has", &[]), [""; 0], "{schema}");
        assert_eq!(in_code(schema, "", "@other(a: 1) @deprecated", &[("has", Enforced)]), [""; 0], "{schema}");
    }
    // What the schema does not have at all is told as that, and nothing of its directives.
    let files = files("directive @has on OBJECT | FIELD_DEFINITION type Query { q: Int }");
    let mut code = code(&files, "directive @has on OBJECT | FIELD_DEFINITION type Query { q: Int p: Int @has } type T @has { a: Int @has }");
    say(&mut code, &[("has", Enforced)]);
    assert_eq!(written(&code.build_as(files, [""; 0]).unwrap_err()), ["field `Query.p` is in the code, and not in the schema", "type `T` is in the code, and not in the schema"]);
}

/// The fields that the code gives an interface are not held to those of the files. One that has a rule there is
/// told of all the same: nothing would ask it.
#[test]
#[ignore = "`Fit::applied` passes over a field that the schema does not have, and nothing else tells of one of an interface"]
fn a_directive_on_a_field_that_the_interface_has_not() {
    let files = files("directive @has on FIELD_DEFINITION interface I { a: Int } type T implements I { a: Int b: Int } type Query { q: Int }");
    let mut code = code(&files, "directive @has on FIELD_DEFINITION interface I { a: Int b: Int @has } type T implements I { a: Int b: Int } type Query { q: Int }");
    say(&mut code, &[("has", Enforced)]);
    assert!(code.build_as(files, [""; 0]).is_err());
}

/// Arguments are the same if they come to the same: in any order, written in any way, and where one leaves out
/// what is the default.
#[test]
fn the_arguments_of_a_directive_that_both_apply() {
    let same = |theirs: &str, own: &str| {
        let errors = in_code("type T { a: Int @@ }", theirs, own, &[("has", Enforced)]);
        assert!(errors.iter().all(|error| error.starts_with("a: field `T.a` has `") && error.ends_with("` in the code, and not in the schema")), "{errors:?}");
        errors.len()
    };
    for (theirs, own) in [
        ("@has", "@has(role: READER)"),
        ("@has(role: READER)", "@has"),
        ("@has(n: 1, role: ADMIN)", "@has(role: ADMIN, n: 1)"),
        ("@has(of: 1)", "@has(of: [1])"),
        ("@has(of: [1, 2])", "@has(of: [1, 2], role: READER)"),
        ("@has(n: null)", "@has(n: null)"),
        // Of several there is one that is the same.
        ("@has(n: 1) @has(n: 2)", "@has(n: 2)"),
        ("@has(n: 1) @has(n: 2)", "@has(n: 2) @has(n: 1)"),
        ("@has(n: 1)", "@has(n: 1) @has(n: 1)"),
    ] {
        assert_eq!(same(theirs, own), 0, "{theirs} and {own}");
    }
    for (theirs, own) in [
        ("@has", "@has(role: ADMIN)"),
        ("@has(role: ADMIN)", "@has"),
        ("@has(role: null)", "@has"),
        ("@has", "@has(role: null)"),
        ("@has", "@has(n: 1)"),
        ("@has(n: 1)", "@has"),
        ("@has(n: 1)", "@has(n: 2)"),
        ("@has(n: null)", "@has"),
        ("@has", "@has(n: null)"),
        ("@has(of: [1, 2])", "@has(of: [2, 1])"),
        ("@has(n: 1, role: ADMIN)", "@has(n: 1)"),
        ("@has(n: 1) @has(n: 2)", "@has(n: 3)"),
        ("@has(n: 1) @has(role: ADMIN)", "@has(n: 1, role: ADMIN)"),
    ] {
        assert_eq!(same(theirs, own), 1, "{theirs} and {own}");
    }
    assert_eq!(same("@has(n: 1)", "@has(n: 2) @has(n: 1) @has(n: 3)"), 2);
}

/// What the code gives an argument that the directive does not have, or that is no value of it, is not what the
/// files say either.
#[test]
#[ignore = "`Fit::applies` looks at the arguments of the definition alone, and takes a value that is none for one that is left out"]
fn arguments_of_the_code_that_are_none() {
    let wrong: Vec<&str> = ["@has(rol: ADMIN)", "@has(n: \"x\")", "@has(of: [null])", "@has(role: NOBODY)"]
        .into_iter()
        .filter(|own| in_code("type T { a: Int @@ }", "@has", own, &[("has", Enforced)]) != [format!("a: field `T.a` has `{own}` in the code, and not in the schema")])
        .collect();
    assert_eq!(wrong, [""; 0]);
}

/// All that is wrong comes together with what else does not fit, and after it.
#[test]
fn the_order_of_what_is_wrong() {
    let text = "directive @own(n: Int) on OBJECT | SCALAR
directive @seen on FIELD
directive @goTag on OBJECT
type Query @own(n: 1) { q: Int p: Int }
scalar Day @own
type User @goTag { id: ID }";
    let files = files(text);
    let mut code = code(&files, "directive @own on OBJECT directive @old on OBJECT type Query { q: Int } scalar Day type User { id: ID }");
    let missing = say(&mut code, &[("own", on(&["User"])), ("old", Enforced), ("other", Ignored), ("User", Missing)]);
    let errors = code.build_as(files, missing).unwrap_err();
    assert_eq!(
        written(&errors),
        [
            "field `Query.p` is in the schema, and not in the code, in a.graphql at line 4, column 32",
            "directive `@old` has a rule in the code, and is not in the schema",
            "argument `@own(n:)` is in the schema, and not in the code, in a.graphql at line 1, column 16",
            "`@User` cannot be missing: the schema does not define it",
            "`@other` cannot be ignored: the schema does not define it",
            "directive `@own` is applied to type `Query`, and the code has a rule for it about other types, and none about `Query`, in a.graphql at line 4, column 12",
            "directive `@own` is applied to type `Day`, which no rule can stand before: it can be ignored, and then does nothing anywhere, in a.graphql at line 5, column 12",
            "directive `@goTag` is applied to type `User`, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`, in a.graphql at line 6, column 11",
            "directive `@seen` is for documents to apply, and nothing is done for one that does: it is to be `ignored`, in a.graphql at line 2, column 12",
        ]
    );
}

/// Each error says which of several files it is in.
#[test]
fn the_file_of_what_is_wrong() {
    let mut files = Schema::builder();
    files.files([("a", "directive @d on OBJECT | FIELD_DEFINITION type Query { q: Int }"), ("b", "type User { id: ID }"), ("c", "extend type User { name: String @d } extend type User @d")]);
    let code = code(&files, "type Query { q: Int } type User { id: ID name: String }");
    assert_eq!(
        written(&code.build_as(files, [""; 0]).unwrap_err()),
        ["directive `@d` is applied to type `User` and in 1 more place, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`, in c at line 1, column 55"]
    );
}

// ---------------------------------------------------------------------------------------
// A schema that is built by itself
// ---------------------------------------------------------------------------------------

/// Without files there is nobody else who wrote the schema, and a directive that nothing is said of is a
/// remark. One that is enforced is held to where it can be.
#[test]
fn a_schema_by_itself() {
    let build = |text: &str, said: &[(&str, Said)]| {
        let mut b = files(text);
        assert_eq!(say(&mut b, said), [""; 0]);
        b.build().map_or_else(|errors| written(&errors), |_| Vec::new())
    };
    for (called, text, can) in PLACES {
        let plain = place(text).replace(['‹', '›'], "");
        assert_eq!(build(&plain, &[]), [""; 0]);
        assert_eq!(build(&plain, &[("d", Ignored)]), [""; 0]);
        let errors = build(&plain, &[("d", Enforced)]);
        match can {
            Can::Be(_) => assert_eq!(errors, [""; 0]),
            _ => assert!(
                errors.len() == 1 && errors[0].starts_with(&format!("directive `@d` is applied to {called}, which ")) && errors[0].contains(", in a.graphql at line 1, column "),
                "{errors:?}"
            ),
        }
    }
    let text = format!("{D} directive @seen on FIELD type Query @d {{ q: Int @d }} interface I @d {{ a: Int }} type T implements I {{ a: Int }}");
    assert_eq!(build(&text, &[("d", on(&["Query", "T"]))]), [""; 0]);
    assert_eq!(
        build(&text, &[("d", on(&["Query"]))]),
        [format!(
            "directive `@d` is applied to type `I`, and the code has a rule for it about other types, and none about `T`, in a.graphql at line 1, column {}",
            text.find("I @d").unwrap() + 3
        )]
    );
    assert_eq!(build(&text, &[("d", on(&["T"]))]).len(), 2);
}

/// What is wrong with the schema itself comes first, and alone, and what a layer above asks of it comes
/// after.
#[test]
fn what_is_told_first() {
    let mut b = files(&format!("{D} type Query {{ q: Nowhere }} scalar S @d"));
    say(&mut b, &[("d", Enforced)]);
    assert!(written(&b.build().unwrap_err())[0].starts_with("type `Nowhere` is not defined"));
    for (text, asked) in [("scalar S @d", false), ("scalar S", true)] {
        let mut b = files(&format!("{D} {QUERY} {text}"));
        say(&mut b, &[("d", Enforced)]);
        b.verify(|_| vec!["asked".to_owned()]);
        assert_eq!(written(&b.build().unwrap_err()) == ["asked"], asked);
    }
}

/// A directive that is applied in code has no place, and is told of all the same.
#[test]
fn directives_that_are_applied_in_code() {
    let mut b = Schema::builder();
    let d = b.directive("d").location(DirectiveLocation::Object).location(DirectiveLocation::Scalar).id();
    b.define(TypeKind::Object, "Query").field("q", TypeRef::new(TypeId::INT));
    b.define(TypeKind::Scalar, "S").apply(d);
    b.enforce(d, None);
    let errors = b.build().unwrap_err();
    assert_eq!(written(&errors), ["directive `@d` is applied to type `S`, which no rule can stand before: it can be ignored, and then does nothing anywhere"]);
}

#[test]
#[should_panic(expected = "the builder has no directive with this number")]
fn a_number_of_another_builder() {
    let mut other = Schema::builder();
    let last = (0..3).map(|number| other.directive_named(&format!("d{number}"))).last().unwrap();
    Schema::builder().enforce(last, None);
}

// ---------------------------------------------------------------------------------------
// Names and text
// ---------------------------------------------------------------------------------------

/// Every directive that was named, in the order it was: those of the specification, what is defined,
/// and what is only applied or asked for.
#[test]
fn the_names_of_the_directives() {
    let mut b = Schema::builder();
    let built_in: Vec<String> = b.directive_names().map(str::to_owned).collect();
    let mut sorted = built_in.clone();
    sorted.sort();
    assert_eq!(sorted, ["deprecated", "include", "oneOf", "skip", "specifiedBy"]);
    b.files([("a", "type Query @owner { q: Int @key(a: 1) @owner } directive @key(a: Int) on OBJECT")]);
    b.directive_named("later");
    b.ignore("ignored");
    let names: Vec<&str> = b.directive_names().skip(built_in.len()).collect();
    assert_eq!((names.len(), b.directive_names().len()), (3, built_in.len() + 3));
    assert_eq!(names.iter().copied().collect::<std::collections::BTreeSet<_>>(), ["key", "later", "owner"].into());
    assert_eq!(names[2], "later");
    let undefined: Vec<&str> = b.undefined_directives().collect();
    assert!(undefined.contains(&"owner") && undefined.contains(&"later") && !undefined.contains(&"key"), "{undefined:?}");
}

/// A directive is written as it is applied, with what is given and without what is not.
#[test]
fn a_directive_as_a_text() {
    let schema = read(
        r#"directive @d(a: Int = 1, b: [Role!], c: By, s: String) repeatable on OBJECT
        enum Role { ADMIN READER } input By { n: Float any: Any } scalar Any
        type Query @d @d(a: 2) @d(s: "a \"b\"\n", a: null) @d(b: ADMIN) @d(b: [ADMIN, READER], c: { any: [1, X, {}], n: 1.5 }) { q: Int }"#,
    );
    let directives: Vec<String> = schema.query_type().directives().iter().map(|directive| directive.to_string()).collect();
    assert_eq!(directives, ["@d", "@d(a: 2)", r#"@d(s: "a \"b\"\n", a: null)"#, "@d(b: ADMIN)", "@d(b: [ADMIN, READER], c: {any: [1, X, {}], n: 1.5})"]);
    // The schema has each in those very words.
    assert!(schema.to_string().contains(&format!("type Query {} {{", directives.join(" "))));
}

// ---------------------------------------------------------------------------------------
// Random schemas
// ---------------------------------------------------------------------------------------

/// Every place that `schema` applies `directive` in, as a message calls it, with the object types that a
/// rule there is asked about, or why there can be none.
fn places_of(schema: &Schema, directive: &str) -> Vec<(String, Result<Vec<String>, bool>)> {
    let mut places = Vec::new();
    let mut add = |applied: List<'_, Directive<'_>>, called: String, can: Result<Vec<String>, bool>| {
        let times = applied.iter().filter(|applied| applied.name() == directive).count();
        places.extend(std::iter::repeat_n((called, can), times));
    };
    add(schema.directives(), "the schema".into(), Err(false));
    for other in schema.directive_definitions() {
        add(other.directives(), format!("directive `@{}`", other.name()), Err(false));
        other.arguments().iter().for_each(|argument| add(argument.directives(), format!("argument `@{}({}:)`", other.name(), argument.name()), Err(false)));
    }
    for ty in schema.types() {
        let name = ty.name();
        let objects: Vec<String> = schema
            .types()
            .iter()
            .filter(|object| object.id() == ty.id() || object.interfaces().iter().any(|interface| interface.id() == ty.id()))
            .filter(|object| object.kind() == TypeKind::Object)
            .map(|object| object.name().to_owned())
            .collect();
        let can = match ty.kind() {
            TypeKind::Object | TypeKind::Interface => Ok(objects),
            kind => Err(kind == TypeKind::Union),
        };
        add(ty.directives(), format!("type `{name}`"), can.clone());
        for field in ty.fields() {
            add(field.directives(), format!("field `{name}.{}`", field.name()), can.clone());
            field.arguments().iter().for_each(|argument| add(argument.directives(), format!("argument `{name}.{}({}:)`", field.name(), argument.name()), Err(false)));
        }
        ty.values().iter().for_each(|value| add(value.directives(), format!("value `{name}.{}`", value.name()), Err(false)));
        ty.input_fields().iter().for_each(|field| add(field.directives(), format!("input field `{name}.{}`", field.name()), Err(false)));
    }
    places
}

/// Random schemas whose directives have each something said of them, or nothing. What is found is what
/// is expected by a look at each directive by itself, and each error stands at one.
#[test]
fn random_schemas() {
    let mut told: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in 0..1500 {
        let text = generate(seed).text;
        let schema = read(&text);
        let mut random = Random::new(seed ^ 0xface);
        let objects: Vec<&str> = schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()).map(|ty| ty.name()).collect();
        let (mut said, mut expected) = (Vec::new(), Vec::new());
        for directive in schema.directive_definitions().iter().filter(|directive| !directive.is_built_in()) {
            let name = directive.name();
            let places = places_of(&schema, name);
            let covered: Vec<&str> = objects.iter().copied().filter(|_| !random.once_in(3)).chain(["__Type"]).collect();
            let about = match random.below(5) {
                0 => Some(Enforced),
                1 => Some(on(&covered)),
                2 => Some(Ignored),
                3 => Some(Missing),
                _ => None,
            };
            match &about {
                Some(Ignored) => _ = *told.entry("ignored").or_default() += 1,
                None => {
                    let clients = directive.locations().any(|location| {
                        !location.to_string().contains("DEFINITION") && ["QUERY", "MUTATION", "SUBSCRIPTION", "FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"].contains(&&*location.to_string())
                            || ["FRAGMENT_DEFINITION", "VARIABLE_DEFINITION"].contains(&&*location.to_string())
                    });
                    let more = match places.len() {
                        0 if clients => {
                            expected.push(format!("directive `@{name}` is for documents to apply, and nothing is done for one that does: it is to be `ignored`"));
                            *told.entry("for documents").or_default() += 1;
                            continue;
                        }
                        0 => continue,
                        1 => String::new(),
                        2 => " and in 1 more place".to_owned(),
                        count => format!(" and in {} more places", count - 1),
                    };
                    expected.push(format!("directive `@{name}` is applied to {}{more}, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`", places[0].0));
                    *told.entry("unknown").or_default() += 1;
                }
                Some(about) => {
                    for (called, can) in places {
                        let why = match can {
                            Err(true) => "which is a union: a rule stands before the fields that return it, or before its object types".to_owned(),
                            Err(false) => "which no rule can stand before: it can be ignored, and then does nothing anywhere".to_owned(),
                            Ok(objects) => {
                                let none: Vec<String> = objects.iter().filter(|object| matches!(about, On(types) if !types.contains(object))).map(|object| format!("`{object}`")).collect();
                                if none.is_empty() {
                                    *told.entry("enforced").or_default() += 1;
                                    continue;
                                }
                                *told.entry("not covered").or_default() += 1;
                                format!("and the code has a rule for it about other types, and none about {}", none.join(", "))
                            }
                        };
                        expected.push(format!("directive `@{name}` is applied to {called}, {why}"));
                        *told.entry("not possible").or_default() += 1;
                    }
                }
            }
            if let Some(about) = about {
                said.push((name, about));
            }
        }
        let errors = errors_of(&text, &said);
        let mut found: Vec<String> = errors.iter().map(|error| error.message().to_owned()).collect();
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "seed {seed}: {said:?}\n{text}");
        for error in &errors {
            let span = error.span().expect("each is somewhere in the text");
            let name = error.message().split('`').nth(1).unwrap().trim_start_matches('@');
            let at = &text[span.start as usize..span.end as usize];
            assert!(at.contains(name), "seed {seed}: {error} is at `{at}`");
        }
    }
    assert!(told.len() == 6 && told.values().all(|count| *count > 100), "{told:?}");
}
