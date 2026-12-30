//! Field selection merging: which fields may share a key in one selection set, from both
//! sides. The specification's own examples; each clause of `SameResponseShape` and of
//! `FieldsInSetCanMerge`; how many errors a conflict is; and a second implementation of the
//! rule, written the way the specification states it, that has to agree with the library about
//! thousands of random documents.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use common::*;
use gather_plan::*;
use gather_schema::{Schema, TypeDefinition, TypeKind, TypeRef};
use gather_syntax::{self as syntax, Definition, Document, ValueKind};

// ---- Helpers ----------------------------------------------------------------------------

const NUMBERS: [char; 4] = ['¹', '²', '³', '⁴'];

/// `marked` without its marks, and where the marks of each number stood.
fn unmarked(marked: &str) -> (String, [Vec<usize>; 4]) {
    let (mut text, mut marks) = (String::new(), [const { Vec::new() }; 4]);
    for c in marked.chars() {
        match NUMBERS.iter().position(|&number| number == c) {
            Some(number) => marks[number].push(text.len()),
            None => text.push(c),
        }
    }
    (text, marks)
}

/// The document is accepted, by the library and by the second implementation, and what is bound
/// of it is what it says.
#[track_caller]
fn merges_in(schema: &Schema, text: &str) {
    let document = parse(text);
    agrees(schema, &document, &bound(schema, text));
    assert!(Naive::conflicts(schema, &document).is_empty(), "the second implementation refuses\n{text}");
}

/// The document is refused, with one error for each of `expected`. Error `n` has the parts
/// that are given, which `…` stands between, in its message. The mark `n` is before each field
/// of the conflict, or before the last alone, and the error is about the last: the one that is
/// written later, however the two were reached.
#[track_caller]
fn conflicts_in(schema: &Schema, marked: &str, expected: &[&str]) {
    let (text, marks) = unmarked(marked);
    let errors = refused(schema, &text);
    let mut left: Vec<&Error> = errors.iter().collect();
    for (number, expected) in expected.iter().enumerate() {
        assert!(!marks[number].is_empty(), "error {} has no mark", number + 1);
        let found = left.iter().position(|error| {
            let mut rest = error.message();
            let says = expected.split('…').all(|part| rest.split_once(part).map(|(_, after)| rest = after).is_some());
            says && error.message().contains("cannot be merged") && error.span().is_some_and(|span| marks[number].last() == Some(&(span.start as usize)))
        });
        match found {
            Some(found) => drop(left.remove(found)),
            None => panic!("no error {} at its place that says `{expected}`:\n{errors}\nin\n{text}", number + 1),
        }
    }
    assert!(left.is_empty(), "more errors than expected:\n{errors}\nin\n{text}");
    assert!(!Naive::conflicts(schema, &parse(&text)).is_empty(), "the second implementation accepts\n{text}");
}

/// The example schema of the specification's section on validation, as far as it has fields.
fn pets() -> &'static Schema {
    static READ: OnceLock<Schema> = OnceLock::new();
    READ.get_or_init(|| {
        read(
            "type Query { dog: Dog pet: Pet }
             enum DogCommand { SIT DOWN HEEL }
             enum CatCommand { JUMP }
             interface Pet { name: String! }
             type Dog implements Pet {
                 name: String! nickname: String barkVolume: Int
                 doesKnowCommand(dogCommand: DogCommand!): Boolean! isHouseTrained(atOtherHomes: Boolean): Boolean!
             }
             type Cat implements Pet {
                 name: String! nickname: String
                 doesKnowCommand(catCommand: CatCommand!): Boolean! meowVolume: Int
             }",
        )
    })
}

/// A schema for the clauses of the rule. `A` and `B` are of `Node`, and `C` is not; `Any` has
/// all three.
fn shapes() -> &'static Schema {
    static READ: OnceLock<Schema> = OnceLock::new();
    READ.get_or_init(|| {
        read(
            "scalar Date
             enum Day { MON TUE }
             enum Color { RED }
             input In { a: Int b: Int in: In list: [Int] }
             interface Node { id: ID n: Int m: Int f(x: Int, y: Int): Int next: Node }
             type A implements Node {
                 id: ID n: Int m: Int f(x: Int, y: Int): Int next: Node
                 int: Int intToo: Int intNeeded: Int! ints: [Int] intsNeeded: [Int]! intsFull: [Int!] intLists: [[Int]] intListsFull: [[Int!]]
                 text: String label: String! date: Date day: Day color: Color float: Float
                 a: A b: B c: C node: Node any: Any aNeeded: A! as: [A]
             }
             type B implements Node {
                 id: ID n: Int m: Int f(x: Int, y: Int, z: Int): Int next: Node
                 int: Int intToo: Int intNeeded: Int! ints: [Int] intsNeeded: [Int]! intsFull: [Int!] intLists: [[Int]] intListsFull: [[Int!]]
                 text: String label: String! date: Date day: Day color: Color float: Float
                 a: A b: B c: C node: Node any: Any aNeeded: A! as: [A]
             }
             type C { n: Int text: String a: A b: B f(y: Int): Int }
             union Any = A | B | C
             type Query { a: A b: B node: Node any: Any n: Int m: Int q: Query g(in: In, list: [Int], text: String, day: Day): Int }",
        )
    })
}

#[track_caller]
fn merges(text: &str) {
    merges_in(shapes(), text);
}

#[track_caller]
fn conflicts(marked: &str, expected: &[&str]) {
    conflicts_in(shapes(), marked, expected);
}

// ---- The specification's examples -------------------------------------------------------

/// The examples that merge.
#[test]
fn examples_that_merge() {
    for text in [
        "{ dog { ...mergeIdenticalFields } } fragment mergeIdenticalFields on Dog { name name }",
        "{ dog { ...mergeIdenticalAliasesAndFields } } fragment mergeIdenticalAliasesAndFields on Dog { otherName: name otherName: name }",
        "{ dog { ...mergeIdenticalFieldsWithIdenticalArgs } }
         fragment mergeIdenticalFieldsWithIdenticalArgs on Dog { doesKnowCommand(dogCommand: SIT) doesKnowCommand(dogCommand: SIT) }",
        "query ($dogCommand: DogCommand!) { dog { ...mergeIdenticalFieldsWithIdenticalValues } }
         fragment mergeIdenticalFieldsWithIdenticalValues on Dog { doesKnowCommand(dogCommand: $dogCommand) doesKnowCommand(dogCommand: $dogCommand) }",
        "{ pet { ...safeDifferingFields } } fragment safeDifferingFields on Pet { ... on Dog { volume: barkVolume } ... on Cat { volume: meowVolume } }",
        "{ pet { ...safeDifferingArgs } }
         fragment safeDifferingArgs on Pet { ... on Dog { doesKnowCommand(dogCommand: SIT) } ... on Cat { doesKnowCommand(catCommand: JUMP) } }",
    ] {
        merges_in(pets(), text);
    }
}

/// The counter-examples, each with one error, although the fragment is a selection set and is
/// spread in another.
#[test]
fn examples_that_conflict() {
    for (marked, expected) in [
        ("{ dog { ...conflictingBecauseAlias } } fragment conflictingBecauseAlias on Dog { name: nickname ¹name }", "`name`"),
        (
            "{ dog { ...conflictingArgsOnValues } }
             fragment conflictingArgsOnValues on Dog { doesKnowCommand(dogCommand: SIT) ¹doesKnowCommand(dogCommand: HEEL) }",
            "`doesKnowCommand`…other arguments",
        ),
        (
            "query ($dogCommand: DogCommand!) { dog { ...conflictingArgsValueAndVar } }
             fragment conflictingArgsValueAndVar on Dog { doesKnowCommand(dogCommand: SIT) ¹doesKnowCommand(dogCommand: $dogCommand) }",
            "`doesKnowCommand`…other arguments",
        ),
        (
            "query ($varOne: DogCommand!, $varTwo: DogCommand!) { dog { ...conflictingArgsWithVars } }
             fragment conflictingArgsWithVars on Dog { doesKnowCommand(dogCommand: $varOne) ¹doesKnowCommand(dogCommand: $varTwo) }",
            "`doesKnowCommand`…other arguments",
        ),
        // The specification's example leaves out an argument that is required, which is an
        // error of its own. This field's argument is not.
        (
            "{ dog { ...differingArgs } } fragment differingArgs on Dog { isHouseTrained(atOtherHomes: true) ¹isHouseTrained }",
            "`isHouseTrained`…other arguments",
        ),
        (
            "{ pet { ...conflictingDifferingResponses } }
             fragment conflictingDifferingResponses on Pet { ... on Dog { ¹someValue: nickname } ... on Cat { ¹someValue: meowVolume } }",
            "`someValue`…of type",
        ),
    ] {
        conflicts_in(pets(), marked, &[expected]);
    }
    let errors = refused(pets(), "{ dog { doesKnowCommand(dogCommand: SIT) doesKnowCommand } }");
    assert_eq!(errors.len(), 2, "{errors}");
    assert_eq!(errors.iter().filter(|error| error.message().contains("cannot be merged")).count(), 1, "{errors}");
}

// ---- The same shape ---------------------------------------------------------------------

/// Two fields of two object types, which are exempt from being the same field, under one key.
fn in_two_objects(one: &str, other: &str) -> String {
    format!("{{ any {{ ... on A {{ ¹x: {one} }} ... on B {{ ¹x: {other} }} }} }}")
}

/// Types that differ in a non-null or in a list, at any level, or in the scalar or the enum at
/// the end, are of different shapes.
#[test]
fn types_of_different_shapes() {
    for (one, other) in [
        ("int", "intNeeded"),
        ("a { n }", "aNeeded { n }"),
        ("int", "ints"),
        ("ints", "intLists"),
        ("int", "intLists"),
        ("ints", "intsNeeded"),
        ("ints", "intsFull"),
        ("intsNeeded", "intsFull"),
        ("intLists", "intListsFull"),
        ("a { n }", "as { n }"),
        ("int", "text"),
        ("int", "float"),
        ("text", "date"),
        ("text", "day"),
        ("day", "color"),
        ("int", "a { n }"),
        ("day", "a { n }"),
        ("text", "any { __typename }"),
        ("ints", "as { n }"),
    ] {
        conflicts(&in_two_objects(one, other), &["`x`…of type"]);
        conflicts(&in_two_objects(other, one), &["`x`…of type"]);
    }
}

/// The error says both types as they are written.
#[test]
fn the_types_are_named() {
    let (text, _) = unmarked(&in_two_objects("intsNeeded", "intListsFull"));
    let errors = refused(shapes(), &text);
    assert!(errors[0].message().contains("`[Int]!`") && errors[0].message().contains("`[[Int!]]`"), "{errors}");
}

/// Fields of one shape may be two different fields if they are in two object types.
#[test]
fn types_of_one_shape() {
    for (one, other) in [
        ("int", "intToo"),
        ("intNeeded", "intNeeded"),
        ("intListsFull", "intListsFull"),
        ("day", "day"),
        ("f(x: 1)", "f(y: 2)"),
        ("a { n }", "b { m }"),
        ("a { n }", "node { id }"),
        ("node { id }", "any { __typename }"),
        ("as { n }", "as { int }"),
        ("__typename", "__typename"),
    ] {
        let (text, _) = unmarked(&in_two_objects(one, other));
        merges(&text);
    }
}

/// What is selected of two fields is compared for its shape however deep it is, although the
/// two fields are in different object types.
#[test]
fn shapes_inside_fields_of_two_objects() {
    conflicts("{ any { ... on A { x: a { ¹y: int } } ... on B { x: b { ¹y: text } } } }", &["`y`…of type"]);
    conflicts("{ any { ... on A { x: a { ¹y: int } } ... on B { x: a { ¹y: intNeeded } } } }", &["`y`…of type"]);
    conflicts("{ any { ... on A { x: a { a { a { ¹y: int } } } } ... on B { x: b { a { a { ¹y: ints } } } } } }", &["`y`…of type"]);
    conflicts("{ any { ... on A { x: a { ¹y: a { n } } } ... on C { x: b { ¹y: int } } } }", &["`y`…of type"]);
    conflicts("{ any { ... on A { x: as { ... on Node { ¹y: n } } } ... on B { x: as { ... { ¹y: id } } } } }", &["`y`…of type"]);
    conflicts(
        "{ any { ... on A { x: a { ...F } } ... on B { x: b { ...G } } } } fragment F on A { ¹y: int } fragment G on B { ¹y: float }",
        &["`y`…of type"],
    );
}

/// Inside two fields of different object types only the shape counts, not what the fields are,
/// also where what is selected of the two is of one type.
#[test]
fn only_shapes_count_inside_fields_of_two_objects() {
    merges("{ any { ... on A { x: a { y: int } } ... on B { x: a { y: intToo } } } }");
    merges("{ any { ... on A { x: a { y: f(x: 1) } } ... on B { x: a { y: f(x: 2) } } } }");
    merges("{ any { ... on A { x: node { y: n } } ... on B { x: node { y: m } } } }");
    merges("{ any { ... on A { x: a { a { y: n } } } ... on B { x: b { a { y: m } } } } }");
}

/// Different object types may be behind one key, and what is selected of them is compared.
#[test]
fn different_types_with_fields() {
    merges("{ any { ... on A { x: a { n } } ... on B { x: c { n } } } }");
    merges("{ any { ... on A { x: a { y: n } } ... on B { x: c { z: text } } } }");
    conflicts("{ any { ... on A { x: a { ¹y: n } } ... on B { x: c { ¹y: text } } } }", &["`y`…of type"]);
}

// ---- The same field ---------------------------------------------------------------------

/// Two different fields cannot share a key, by alias or by name, whether their types agree or
/// not.
#[test]
fn different_fields() {
    conflicts("{ x: n ¹x: m }", &["`x`…`n`…`m`"]);
    conflicts("{ n ¹n: m }", &["`n`…`n`…`m`"]);
    conflicts("{ n: m ¹n }", &["`n`…`m`…`n`"]);
    conflicts("{ x: n ¹x: __typename }", &["`x`"]);
    conflicts("{ x: a { n } ¹x: node { n } }", &["`x`…`a`…`node`"]);
    conflicts("{ x: n n x: n m ¹x: m }", &["`x`"]);
    merges("{ x: n y: m n m }");
    merges("{ x: n x: n ... { x: n } }");
}

/// Arguments are the same if they are given the same names and the same values, in any order.
#[test]
fn different_arguments() {
    for (one, other) in [
        ("(x: 1)", "(x: 2)"),
        ("(x: 1)", ""),
        ("", "(x: 1)"),
        ("(x: 1)", "(y: 1)"),
        ("(x: 1)", "(x: 1, y: 1)"),
        ("(x: 1, y: 2)", "(x: 2, y: 1)"),
        ("(x: 1, y: 2)", "(x: 1, y: 3)"),
        ("(x: null)", ""),
        ("(x: null)", "(x: 0)"),
    ] {
        conflicts(&format!("{{ a {{ f{one} ¹f{other} }} }}"), &["`f`…other arguments"]);
    }
    merges("{ a { f(x: 1, y: 2) f(y: 2, x: 1) } }");
    merges("{ a { f(x: null) f(x: null) } }");
}

/// A variable is the same as itself, and as nothing else.
#[test]
fn variables_as_arguments() {
    merges("query ($v: Int) { a { f(x: $v) f(x: $v) } }");
    conflicts("query ($v: Int, $w: Int) { a { f(x: $v) ¹f(x: $w) } }", &["other arguments"]);
    conflicts("query ($v: Int = 1) { a { f(x: $v) ¹f(x: 1) } }", &["other arguments"]);
    conflicts("query ($v: Int = 1) { a { f(x: 1) ¹f(x: $v) } }", &["other arguments"]);
    conflicts("query ($v: Int) { g(in: {a: 1, in: {b: $v}}) ¹g(in: {a: 1, in: {b: 2}}) }", &["other arguments"]);
    conflicts("query ($MON: Day) { g(day: MON) ¹g(day: $MON) }", &["other arguments"]);
}

/// Objects are the same whatever order their fields are in, at any depth, and lists are the
/// same only in one order.
#[test]
fn objects_and_lists_as_arguments() {
    merges("{ g(in: {a: 1, b: 2}) g(in: {b: 2, a: 1}) }");
    merges("{ g(in: {a: 1, in: {a: 1, b: 2}}) g(in: {in: {b: 2, a: 1}, a: 1}) }");
    merges("{ g(list: [1, 2]) g(list: [1, 2]) }");
    merges("{ g(text: \"a\") g(text: \"\"\"a\"\"\") }");
    for (one, other) in [
        ("in: {a: 1, b: 2}", "in: {a: 2, b: 1}"),
        ("in: {a: 1}", "in: {a: 1, b: 2}"),
        ("in: {a: 1, b: 2}", "in: {a: 1}"),
        ("in: {a: 1}", "in: {b: 1}"),
        ("in: {in: {a: 1, b: 2}}", "in: {in: {a: 1, b: 3}}"),
        ("in: {in: {list: [1]}}", "in: {in: {list: [2]}}"),
        ("in: {}", "in: null"),
        ("list: [1, 2]", "list: [2, 1]"),
        ("list: [1, 2]", "list: [1]"),
        ("list: [1]", "list: [1, 2]"),
        ("list: [1]", "list: 1"),
        ("text: \"a\"", "text: \"b\""),
        ("day: MON", "day: TUE"),
    ] {
        conflicts(&format!("{{ g({one}) ¹g({other}) }}"), &["other arguments"]);
    }
}

/// Conditions and other directives are not compared.
#[test]
fn conditions_do_not_matter() {
    merges("query ($v: Boolean!) { n @skip(if: $v) n @include(if: $v) n }");
    conflicts("query ($v: Boolean!) { x: n @skip(if: $v) ¹x: m @include(if: $v) }", &["`x`"]);
}

/// Fields of two different object types may differ. If either is in an interface or a union,
/// or both are in one object type, they may not.
#[test]
fn parents_that_are_not_two_objects() {
    merges("{ any { ... on A { x: n } ... on B { x: m } ... on C { x: n } } }");
    conflicts("{ any { ... on A { ¹x: n } ... on A { ¹x: m } } }", &["`x`"]);
    conflicts("{ any { ... on A { ¹x: n } ... on Node { ¹x: m } } }", &["`x`"]);
    conflicts("{ any { ... on Node { ¹x: n } ... on A { ¹x: m } } }", &["`x`"]);
    conflicts("{ any { ... on C { ¹x: n } ... on Node { ¹x: m } } }", &["`x`"]);
    conflicts("{ any { ... on Node { ¹x: n } ... on Node { ¹x: m } } }", &["`x`"]);
    conflicts("{ any { ¹x: __typename ... on A { ¹x: text } } }", &["`x`"]);
    conflicts("{ any { ¹x: __typename ... on A { ¹x: label } } }", &["`x`…`"]);
    merges("{ any { ... on A { x: __typename } ... on B { x: label } } }");
    conflicts("{ node { x: n ... on A { ¹x: m } } }", &["`x`"]);
    conflicts("{ node { ... on A { ¹f(x: 1) } ¹f(x: 2) } }", &["`f`…other arguments"]);
    // One field as an interface and as an object type have it is one field.
    merges("{ node { f(x: 1) next { n } ... on A { f(x: 1) next { m } } } }");
}

/// An interface's field stands against the fields of every object type, and those do not stand
/// against each other.
#[test]
fn an_interface_among_objects() {
    conflicts("{ any { ... on A { x: n } ... on B { ¹x: m } ... on Node { ¹x: n } } }", &["`x`"]);
    conflicts("{ any { ... on A { ¹x: n } ... on B { x: m } ... on Node { ¹x: m } } }", &["`x`"]);
}

/// What is selected of two fields that are the same is one selection set, at every depth.
#[test]
fn inside_merged_fields() {
    merges("{ a { x: n } a { y: m } a { x: n y: m } }");
    conflicts("{ a { ¹x: n } a { ¹x: m } }", &["`x`"]);
    conflicts("{ a { a { a { ¹x: n } } } a { a { a { ¹x: m } } } }", &["`x`"]);
    conflicts("{ a { a { ¹x: n } } a { a { y: n } } a { a { ¹x: m } } }", &["`x`"]);
    conflicts("{ q { q { ... { a { ¹x: n } } } } ... { q { ... { q { ... on Query { a { ... on Node { ¹x: m } } } } } } } }", &["`x`"]);
    conflicts("{ node { ... on A { next { ¹x: n } } next { ¹x: m } } }", &["`x`"]);
    conflicts("{ a { ¹x: n ²y: m } a { ¹x: m ²y: n } }", &["`x`", "`y`"]);
}

/// A field in an interface joins what is selected of the same field in each object type, and
/// does not join those to each other.
#[test]
fn classes_of_objects_inside_merged_fields() {
    merges("{ node { next { n } ... on A { next { x: n } } ... on B { next { x: m } } } }");
    conflicts("{ node { next { ¹x: n } ... on A { next { x: n } } ... on B { next { ¹x: m } } } }", &["`x`"]);
}

/// The fields may be reached through fragments: one, two, one in another, one of each kind,
/// and one under an alias.
#[test]
fn through_fragments() {
    conflicts("{ x: n ...F } fragment F on Query { ¹x: m }", &["`x`"]);
    conflicts("{ ...F ...G } fragment F on Query { ¹x: n } fragment G on Query { ¹x: m }", &["`x`"]);
    conflicts("{ ...F ...G } fragment F on Query { ...H } fragment G on Query { y: m ...I } fragment H on Query { ¹x: n } fragment I on Query { ¹x: m }", &["`x`"]);
    conflicts("{ ...F ... on Query { ¹x: m } } fragment F on Query { ¹x: n }", &["`x`"]);
    conflicts("{ q { ...F } q { ...G } } fragment F on Query { ¹x: n } fragment G on Query { ¹x: m }", &["`x`"]);
    conflicts("{ y: q { ...F } y: q { ... { ¹x: m } } } fragment F on Query { ¹x: n }", &["`x`"]);
    conflicts("{ ...F ...G } fragment F on Query { a { ¹x: n } } fragment G on Query { a { ... on Node { ¹x: m } } }", &["`x`"]);
    merges("{ ...F ...F ...G } fragment F on Query { x: n ...G } fragment G on Query { x: n q { ...H } } fragment H on Query { x: m }");
    merges("{ y: q { ...F } z: q { ...G } } fragment F on Query { x: n } fragment G on Query { x: m }");
}

// ---- How many errors --------------------------------------------------------------------

/// A field that cannot stand with the first of its key is one error, whatever else it cannot
/// stand with, and one that can stand with the first is none.
#[test]
fn many_pairs() {
    conflicts("{ x: n ¹x: m x: n x: n }", &["`x`"]);
    conflicts("{ x: n ¹x: m ²x: m }", &["`x`", "`x`"]);
    conflicts("{ x: n ¹x: m ²x: __typename y: n y: n }", &["`x`", "`x`"]);
    // Different by its type, by its name and by its arguments all at once.
    conflicts("{ a { x: f(x: 1) ¹x: text } }", &["`x`"]);
}

/// A conflict inside one selection set is one error, however many sets lead to it.
#[test]
fn one_conflict_reached_many_times() {
    conflicts("{ q { ...F } r: q { ...F } ...F ... { ...F } } fragment F on Query { x: n ¹x: m }", &["`x`"]);
    conflicts("{ a { ...F } a { ...F n } b { ...F } } fragment F on Node { x: n ¹x: m }", &["`x`"]);
    conflicts("{ y: a { ...F } z: a { ...F } } fragment F on A { a { ¹x: n } a { ¹x: m } }", &["`x`"]);
}

/// A conflict between two fragments is one error, also where they are spread in several places
/// and in another order.
#[test]
fn one_conflict_of_two_fragments_in_any_order() {
    let fragments = "fragment F on Query { ¹x: n } fragment G on Query { ¹x: m }";
    conflicts(&format!("{{ ...F ...G q {{ ...F ...G }} }} {fragments}"), &["`x`"]);
    conflicts(&format!("{{ ...F ...G q {{ ...G ...F }} }} {fragments}"), &["`x`"]);
    conflicts(&format!("{{ y: q {{ ...F }} y: q {{ ...G }} z: q {{ ...G }} z: q {{ ...F }} }} {fragments}"), &["`x`"]);
}

/// Of two fields the later one is that which starts later, also where it is written inside the
/// other. A fragment that is spread at two depths brings the two together.
#[test]
fn a_field_against_one_inside_it() {
    conflicts("{ x: q { ...F } ...F } fragment F on Query { ¹x: q { ¹x: n } }", &["`x`"]);
}

/// Of two fields that differ in their types and in their names, the types are what is said.
#[test]
fn types_are_said_first() {
    conflicts("{ a { x: int ¹x: text } }", &["`x`…of type `Int`…of type `String`"]);
}

/// The errors of one selection set come in the order in which its keys are first written, and
/// under one key those of the object type that is written first come first.
#[test]
fn the_order_of_errors() {
    #[track_caller]
    fn places(marked: &str, count: usize) {
        let (text, marks) = unmarked(marked);
        let found: Vec<usize> = refused(shapes(), &text).iter().map(|error| error.span().unwrap().start as usize).collect();
        let expected: Vec<usize> = marks[..count].iter().map(|marks| marks[0]).collect();
        assert_eq!(found, expected, "{text}");
    }
    places("{ y: n x: n z: n ³z: m ²x: m ¹y: m }", 3);
    places("{ ...G ...F } fragment F on Query { y: n x: n } fragment G on Query { ²x: m ¹y: m }", 2);
    places("{ any { ... on C { x: n } ... on B { x: n ¹x: m } ... on A { x: n ²x: m } } }", 2);
    places("{ any { ... on B { x: n } ... on A { x: n } ... on Node { x: n } ... on A { ²x: m } ... on B { ¹x: m } } }", 2);
}

/// The same document has the same errors, in the same order, each time.
#[test]
fn errors_come_in_one_order() {
    let text = "{ x: n x: m y: n y: m z: n z: m q { x: n } q { x: m } }";
    let first = refused(shapes(), text);
    assert_eq!(first.len(), 4, "{first}");
    for _ in 0..50 {
        assert_eq!(refused(shapes(), text).to_string(), first.to_string());
    }
}

// ---- Fragments that no valid spread leads to --------------------------------------------

/// The document has an error for each of `others`, in any order, beside one conflict: the error
/// at the mark.
#[track_caller]
fn conflicts_among(marked: &str, others: &[&str]) {
    let (text, marks) = unmarked(marked);
    let errors = refused(shapes(), &text);
    let (conflicts, rest): (Vec<&Error>, Vec<&Error>) = errors.iter().partition(|error| error.message().contains("cannot be merged"));
    let places: Vec<usize> = conflicts.iter().map(|error| error.span().unwrap().start as usize).collect();
    assert_eq!(places, marks[0], "{errors}\nin\n{text}");
    assert_eq!(rest.len(), others.len(), "{errors}\nin\n{text}");
    for part in others {
        assert!(rest.iter().any(|error| error.message().contains(part)), "nothing says `{part}`:\n{errors}\nin\n{text}");
    }
}

/// A conflict in a fragment that nothing spreads is found, and also one in a fragment that is
/// spread only by such a fragment, or that two such fragments make together.
#[test]
fn in_fragments_that_are_never_spread() {
    let never = "never spread";
    conflicts_among("{ n } fragment F on Query { x: n ¹x: m }", &[never]);
    conflicts_among("{ n } fragment F on Query { q { ...G } } fragment G on Query { x: n ¹x: m }", &[never]);
    conflicts_among("{ n } fragment F on Query { ...G ...H } fragment G on Query { x: n } fragment H on Query { ¹x: m }", &[never]);
    conflicts_among("{ n } fragment F on Query { ...H } fragment G on Query { ...H } fragment H on Query { x: n ¹x: m }", &[never, never]);
    conflicts_among("{ n } fragment F on Query { q { x: n } ... { q { ¹x: m } } }", &[never]);
}

/// A conflict in a fragment is found where every spread of it is refused, or stands in what is
/// refused for a reason of its own.
#[test]
fn in_fragments_whose_spreads_are_refused() {
    let conflict = "fragment F on A { x: n ¹x: m }";
    conflicts_among(&format!("{{ b {{ n ...F }} }} {conflict}"), &["no object is both"]);
    conflicts_among(&format!("{{ missing {{ ...F }} n }} {conflict}"), &["`missing`"]);
    conflicts_among(&format!("{{ n {{ ...F }} m }} {conflict}"), &["no fields to select"]);
    conflicts_among(&format!("{{ n ... on Missing {{ ...F }} }} {conflict}"), &["`Missing` is not defined"]);
    conflicts_among(&format!("{{ n ... on Day {{ ...F }} }} {conflict}"), &["a fragment cannot be on `Day`"]);
    conflicts_among(&format!("{{ n ...G }} fragment G on Missing {{ ...F }} {conflict}"), &["`Missing` is not defined"]);
    conflicts_among(&format!("{{ b {{ n ... on A {{ ...F }} }} }} {conflict}"), &["no object is both"]);
    conflicts_among(&format!("mutation {{ ...F }} {conflict}"), &["no mutation"]);
    // The spread that is refused brings its fields nowhere, so they are in no conflict there.
    conflicts_among("{ b { x: n ...F } } fragment F on A { x: m }", &["no object is both"]);
}

/// An inline fragment that is refused where it stands is still a selection set, and what is in
/// it is compared with itself and with nothing around it.
#[test]
fn in_inline_fragments_that_are_refused() {
    conflicts_among("{ b { x: n ... on A { x: m ¹x: n } } }", &["no object is both"]);
    conflicts_among("{ b { ... on A { a { x: n } ... { a { ¹x: m } } } } }", &["no object is both"]);
}

/// A second fragment of a name, which nothing can spread, is checked on its own, and is not
/// mixed up with the first.
#[test]
fn in_a_second_fragment_of_a_name() {
    let twice = "`F` is defined twice";
    conflicts_among("{ ...F } fragment F on Query { n } fragment F on Query { x: n ¹x: m }", &[twice]);
    conflicts_among("{ ...F } fragment F on Query { x: n ¹x: m } fragment F on Query { n }", &[twice]);
    conflicts_among("{ ...F } fragment F on Query { x: n } fragment F on Query { x: m }", &[twice]);
    conflicts_among("{ ...F } fragment F on Query { n } fragment F on Query { ...G } fragment G on Query { x: n ¹x: m }", &[twice]);
}

// ---- The rule a second time -------------------------------------------------------------

/// A field with the type of the selection set it is written in.
type Member<'a> = (syntax::Field<'a>, TypeDefinition<'a>);

/// The rule as the specification states it: the fields of a set are collected, every pair of
/// one response name is compared, and what is selected of each pair is a set again. It reads
/// the document, and nothing that was bound. Every pair that does not hold is noted, by where
/// its two fields start.
///
/// It goes on where the specification has its answer and returns: inside two fields that are
/// in conflict themselves, more fields may be. That adds places, and never changes whether
/// there are any.
struct Naive<'a> {
    schema: &'a Schema,
    fragments: HashMap<&'a str, syntax::FragmentDefinition<'a>>,
    found: BTreeSet<(u32, u32)>,
    /// How many pairs may still be compared. This way of checking takes time that grows with
    /// the power of the depth.
    patience: usize,
}

impl<'a> Naive<'a> {
    /// Every pair of fields of `document` that is in conflict.
    #[track_caller]
    fn conflicts(schema: &'a Schema, document: &'a Document) -> BTreeSet<(u32, u32)> {
        Naive::patiently(schema, document, usize::MAX).expect("there is no end to the patience")
    }

    /// The same, or `None` if it takes more than `patience` pairs to say.
    fn patiently(schema: &'a Schema, document: &'a Document, patience: usize) -> Option<BTreeSet<(u32, u32)>> {
        let fragments = document.definitions().iter().filter_map(|definition| match definition {
            Definition::Fragment(fragment) => Some((fragment.name().as_str(), fragment)),
            _ => None,
        });
        let mut naive = Naive { schema, fragments: fragments.collect(), found: BTreeSet::new(), patience };
        // Any selection set defined in the document.
        for definition in document.definitions() {
            match definition {
                Definition::Operation(operation) => naive.every_set(operation.selection_set(), schema.root(operation.operation_type()).unwrap()),
                Definition::Fragment(fragment) => naive.every_set(fragment.selection_set(), schema.type_named(&fragment.type_condition()).unwrap()),
                _ => unreachable!("the document is one of operations"),
            }
        }
        (naive.patience > 0).then_some(naive.found)
    }

    fn every_set(&mut self, set: syntax::SelectionSet<'a>, parent: TypeDefinition<'a>) {
        self.fields_in_set_can_merge(&[(set, parent)]);
        for selection in set {
            match selection {
                syntax::Selection::Field(field) => {
                    if let Some((set, ty)) = self.inside((field, parent)) {
                        self.every_set(set, ty);
                    }
                }
                syntax::Selection::InlineFragment(fragment) => {
                    let on = fragment.type_condition().map_or(parent, |name| self.schema.type_named(&name).unwrap());
                    self.every_set(fragment.selection_set(), on);
                }
                syntax::Selection::FragmentSpread(_) => {}
            }
        }
    }

    /// What is selected of a field, with the type it is selected from.
    fn inside(&self, (field, parent): Member<'a>) -> Option<(syntax::SelectionSet<'a>, TypeDefinition<'a>)> {
        let ty = parent.selects(&field.name()).unwrap().ty();
        field.selection_set().map(|set| (set, self.schema.type_definition(ty.named())))
    }

    /// The fields of a set "including visiting fragments and inline fragments". A fragment is
    /// visited once: again it would bring the same fields.
    fn collect(&self, set: syntax::SelectionSet<'a>, parent: TypeDefinition<'a>, visited: &mut BTreeSet<&'a str>, into: &mut Vec<Member<'a>>) {
        for selection in set {
            match selection {
                syntax::Selection::Field(field) => into.push((field, parent)),
                syntax::Selection::InlineFragment(fragment) => {
                    let on = fragment.type_condition().map_or(parent, |name| self.schema.type_named(&name).unwrap());
                    self.collect(fragment.selection_set(), on, visited, into);
                }
                syntax::Selection::FragmentSpread(spread) => {
                    if visited.insert(spread.name().as_str()) {
                        let fragment = self.fragments[spread.name().as_str()];
                        self.collect(fragment.selection_set(), self.schema.type_named(&fragment.type_condition()).unwrap(), visited, into);
                    }
                }
            }
        }
    }

    /// Each pair of distinct fields of one response name in the sets together.
    fn pairs(&self, sets: &[(syntax::SelectionSet<'a>, TypeDefinition<'a>)]) -> Vec<(Member<'a>, Member<'a>)> {
        let (mut fields, mut visited) = (Vec::new(), BTreeSet::new());
        sets.iter().for_each(|&(set, parent)| self.collect(set, parent, &mut visited, &mut fields));
        // The two sets may be one, and then a field that is met twice is one field.
        let mut starts = BTreeSet::new();
        fields.retain(|(field, _)| starts.insert(field.span().start));
        let mut pairs = Vec::new();
        for (at, &a) in fields.iter().enumerate() {
            pairs.extend(fields[at + 1..].iter().filter(|b| b.0.response_key() == a.0.response_key()).map(|&b| (a, b)));
        }
        pairs
    }

    fn note(&mut self, a: Member<'a>, b: Member<'a>) {
        let (a, b) = (a.0.span().start, b.0.span().start);
        self.found.insert((a.min(b), a.max(b)));
    }

    fn merged(&self, a: Member<'a>, b: Member<'a>) -> Vec<(syntax::SelectionSet<'a>, TypeDefinition<'a>)> {
        [a, b].into_iter().filter_map(|field| self.inside(field)).collect()
    }

    fn fields_in_set_can_merge(&mut self, sets: &[(syntax::SelectionSet<'a>, TypeDefinition<'a>)]) {
        for (a, b) in self.pairs(sets) {
            if self.patience == 0 {
                return;
            }
            self.patience -= 1;
            self.same_response_shape(a, b);
            if a.1.id() == b.1.id() || a.1.kind() != TypeKind::Object || b.1.kind() != TypeKind::Object {
                if a.0.name() != b.0.name() || !same_arguments(a.0, b.0) {
                    self.note(a, b);
                }
                self.fields_in_set_can_merge(&self.merged(a, b));
            }
        }
    }

    fn same_response_shape(&mut self, a: Member<'a>, b: Member<'a>) {
        if self.patience == 0 {
            return;
        }
        self.patience -= 1;
        let ty = |(field, parent): Member<'a>| parent.selects(&field.name()).unwrap().ty();
        if !self.same_types(ty(a), ty(b)) {
            self.note(a, b);
        }
        for (a, b) in self.pairs(&self.merged(a, b)) {
            self.same_response_shape(a, b);
        }
    }

    /// The steps for two types, a level at a time.
    fn same_types(&self, mut one: TypeRef, mut other: TypeRef) -> bool {
        loop {
            if one.is_nullable() != other.is_nullable() {
                return false;
            }
            match (one.item(), other.item()) {
                (Some(first), Some(second)) => (one, other) = (first, second),
                (None, None) => break,
                _ => return false,
            }
        }
        let leaf = |ty: TypeRef| matches!(self.schema.type_definition(ty.named()).kind(), TypeKind::Scalar | TypeKind::Enum);
        !(leaf(one) || leaf(other)) || one.named() == other.named()
    }
}

fn same_arguments(a: syntax::Field<'_>, b: syntax::Field<'_>) -> bool {
    let given = |field: syntax::Field<'_>| field.arguments().iter().map(|argument| (argument.name().to_string(), canonical(argument.value()))).collect::<BTreeSet<_>>();
    given(a) == given(b)
}

/// A value as a text that is the same for the same value: the fields of its objects are in the
/// order of their names.
fn canonical(value: syntax::Value<'_>) -> String {
    match value.kind() {
        ValueKind::List(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        ValueKind::Object(fields) => {
            let fields: BTreeSet<String> = fields.iter().map(|field| format!("{}:{}", field.name(), canonical(field.value()))).collect();
            format!("{{{}}}", Vec::from_iter(fields).join(","))
        }
        ValueKind::String(string) => format!("{:?}", string.value()),
        _ => value.to_string(),
    }
}

/// A schema built to provoke conflicts: fields of one name have other types and arguments in
/// other object types, and few names in all.
const CLASHING: &str = "
    interface Node { n: Int f(p: Int, in: In): Int next: Node list: [Node] }
    interface Named { n: Int m: Int named: Named }
    input In { a: Int b: Int }
    enum E { X }
    type A implements Node & Named { n: Int m: Int f(p: Int, in: In): Int next: A list: [Node] named: Named o: Int s: String t: String! }
    type B implements Node { n: Int! f(p: Int, in: In, q: Int): Int next: B! list: [B] o: String s(p: Int): String m: String }
    type C implements Named { n: Int m: Int! f(p: String): Int next: Node list: [[C]] named: C! o: E s: [String] t: String! }
    union Any = A | B | C
    union Ab = A | B
    type Query { node: Node named: Named any: Any ab: Ab a: A b: B next: Query n: Int }
";

struct Clashes<'a> {
    schema: &'a Schema,
    random: Random,
    /// The name of each fragment and the type it is on. Each is spread where it is made, and
    /// may be spread again later, so none leads back to itself.
    fragments: Vec<(String, TypeDefinition<'a>)>,
    out: String,
    /// How ready the document is to use an alias that something else may have.
    aliases: usize,
}

impl<'a> Clashes<'a> {
    /// A document that breaks no rule but the one on merging, if any.
    fn document(schema: &'a Schema, seed: u64) -> String {
        let mut random = Random::new(seed);
        let aliases = random.pick(&[2, 3, 6, 20]);
        let mut clashes = Clashes { schema, random, fragments: Vec::new(), out: String::new(), aliases };
        let set = clashes.set(schema.query_type(), 3);
        let variables: Vec<&str> = [("$v", "$v: Int"), ("$w", "$w: Int")].into_iter().filter(|(name, _)| set.contains(name) || clashes.out.contains(name)).map(|(_, definition)| definition).collect();
        let variables = if variables.is_empty() { String::new() } else { format!("({})", variables.join(" ")) };
        format!("query {variables} {set}{}", clashes.out)
    }

    fn set(&mut self, parent: TypeDefinition<'a>, depth: usize) -> String {
        let selections: Vec<String> = (0..1 + self.random.below(3)).map(|_| if self.random.below(5) < 3 { self.field(parent, depth) } else { self.fragment(parent, depth) }).collect();
        format!("{{ {} }}", selections.join(" "))
    }

    fn field(&mut self, parent: TypeDefinition<'a>, depth: usize) -> String {
        let leaf = |name: &str| self.schema.type_definition(parent.selects(name).unwrap().ty().named()).is_leaf();
        let mut names: Vec<&str> = parent.fields().iter().map(|field| field.name()).filter(|name| depth > 0 || leaf(name)).collect();
        if names.is_empty() || self.random.once_in(12) {
            names = vec!["__typename"];
        }
        let name = self.random.pick(&names);
        let field = parent.selects(name).unwrap();
        let mut text = String::new();
        if self.random.once_in(self.aliases) {
            text += self.random.pick(&["n: ", "x: ", "x: ", "next: "]);
        }
        text += name;
        if self.random.once_in(3) && !field.arguments().is_empty() {
            let argument = field.arguments().get(self.random.below(field.arguments().len())).unwrap();
            let value = match (argument.name(), self.schema.type_definition(argument.ty().named()).name()) {
                ("in", _) => self.random.pick(&["{a: 1, b: 2}", "{b: 2, a: 1}", "{a: $v}", "{a: 1}"]),
                (_, "String") => "\"1\"",
                _ => self.random.pick(&["1", "1", "$v", "$w"]),
            };
            text += &format!("({}: {value})", argument.name());
        }
        let ty = self.schema.type_definition(field.ty().named());
        if ty.is_composite() {
            text += " ";
            text += &self.set(ty, depth - 1);
        }
        text
    }

    fn fragment(&mut self, parent: TypeDefinition<'a>, depth: usize) -> String {
        let fits = |on: &TypeDefinition<'a>| self.schema.types().iter().any(|ty| ty.kind() == TypeKind::Object && on.is_possible(ty.id()) && parent.is_possible(ty.id()));
        let types: Vec<TypeDefinition<'a>> = self.schema.types().iter().filter(|ty| ty.is_composite()).filter(fits).collect();
        let there: Vec<usize> = (0..self.fragments.len()).filter(|&at| fits(&self.fragments[at].1)).collect();
        let on = self.random.pick(&types);
        let depth = depth.saturating_sub(1);
        match self.random.below(4) {
            0 => format!("... {}", self.set(parent, depth)),
            1 => format!("... on {} {}", on.name(), self.set(on, depth)),
            2 if !there.is_empty() => format!("...{}", self.fragments[self.random.pick(&there)].0),
            _ if self.fragments.len() >= 5 => format!("... on {} {}", on.name(), self.set(on, depth)),
            _ => {
                let set = self.set(on, depth);
                let name = format!("F{}", self.fragments.len());
                self.out += &format!("\nfragment {name} on {} {set}", on.name());
                self.fragments.push((name.clone(), on));
                format!("...{name}")
            }
        }
    }
}

/// The library accepts the documents that the rule as it is written accepts, and no others.
/// Where it refuses one, each error is about the later field of a conflict, and no field has two.
#[test]
fn both_implementations_agree() {
    let schema = read(CLASHING);
    let (mut accepted, mut rejected, mut skipped) = (0, 0, 0);
    let all = cases(8_000, 300_000);
    for seed in 0..all {
        let text = Clashes::document(&schema, seed);
        let document = parse(&text);
        let Some(expected) = Naive::patiently(&schema, &document, 2_000) else {
            skipped += 1;
            continue;
        };
        match OperationSet::bind(&schema, &document, Budget::UNLIMITED) {
            Ok(_) => {
                accepted += 1;
                assert!(expected.is_empty(), "seed {seed} is accepted, with {} pairs in conflict, one at {:?}:\n{text}", expected.len(), expected.first());
            }
            Err(errors) => {
                rejected += 1;
                assert!(!expected.is_empty(), "seed {seed} is refused, and holds to the rule:\n{errors}\n{text}");
                let later: BTreeSet<u32> = expected.iter().map(|&(_, later)| later).collect();
                let mut places = BTreeSet::new();
                for error in &errors {
                    let start = error.span().expect("a conflict has a place").start;
                    assert!(error.message().contains("cannot be merged"), "seed {seed} breaks another rule: {error}\n{text}");
                    assert!(later.contains(&start), "seed {seed} has an error at a field that is not the later one of a conflict: {error}\n{text}");
                    assert!(places.insert(start), "seed {seed} has two errors at one field: {error}\n{text}");
                }
            }
        }
    }
    eprintln!("{accepted} accepted, {rejected} refused, {skipped} skipped");
    assert!(accepted >= all / 5 && rejected >= all / 5 && skipped <= all / 10, "{accepted} accepted, {rejected} refused, {skipped} skipped");
}

/// The two agree about the fragments of a document too when no operation spreads them. Each
/// conflict among them is found, and each fragment that no other spreads is an error besides.
#[test]
fn both_implementations_agree_without_the_operation() {
    let schema = read(CLASHING);
    let (mut without, mut with) = (0, 0);
    let all = cases(4_000, 100_000);
    for seed in 0..all {
        let text = Clashes::document(&schema, seed);
        let Some(fragments) = text.find("\nfragment") else { continue };
        let text = format!("{{ n }}{}", &text[fragments..]);
        let document = parse(&text);
        let Some(expected) = Naive::patiently(&schema, &document, 2_000) else { continue };
        let errors = refused(&schema, &text);
        let (conflicts, rest): (Vec<&Error>, Vec<&Error>) = errors.iter().partition(|error| error.message().contains("cannot be merged"));
        assert!(rest.iter().all(|error| error.message().contains("never spread")), "seed {seed} breaks another rule:\n{errors}\n{text}");
        assert_eq!(conflicts.is_empty(), expected.is_empty(), "seed {seed} has {} pairs in conflict:\n{errors}\n{text}", expected.len());
        let places: BTreeSet<u32> = conflicts.iter().map(|error| error.span().unwrap().start).collect();
        assert_eq!(places.len(), conflicts.len(), "seed {seed} has two errors at one field:\n{errors}\n{text}");
        assert!(places.iter().all(|&place| expected.iter().any(|&(_, later)| later == place)), "seed {seed}:\n{errors}\n{text}");
        *(if expected.is_empty() { &mut without } else { &mut with }) += 1;
    }
    eprintln!("{without} without a conflict, {with} with one");
    assert!(without >= all / 10 && with >= all / 10, "{without} without a conflict, {with} with one");
}
