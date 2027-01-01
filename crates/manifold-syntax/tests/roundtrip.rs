//! Reading and printing agree: a random document, printed and read again, says the same, and
//! prints as the same text.

mod common;

use common::*;

const CASES: u64 = if cfg!(miri) {
    5
} else if cfg!(debug_assertions) {
    6_000
} else {
    100_000
};

/// Seeds of cases that failed once.
const REGRESSIONS: &[u64] = &[];

/// Every kind of node a document can have, by the label of its line in a dump. The locations
/// of a directive are not in the list.
const KINDS: [&str; 49] = [
    "alias",
    "argument",
    "argument-definition",
    "default",
    "description-block",
    "description-quoted",
    "directive",
    "directive-definition",
    "enum",
    "enum-value-definition",
    "extend-directive-definition",
    "extend-enum",
    "extend-input",
    "extend-interface",
    "extend-scalar",
    "extend-schema",
    "extend-type",
    "extend-union",
    "field",
    "field-definition",
    "fragment",
    "implements",
    "inline-fragment",
    "input",
    "input-field-definition",
    "interface",
    "member",
    "object-field",
    "on",
    "operation",
    "operation-name",
    "root",
    "scalar",
    "schema",
    "selection-set",
    "shorthand",
    "spread",
    "type",
    "type-reference",
    "union",
    "value-block",
    "value-boolean",
    "value-enum",
    "value-float",
    "value-int",
    "value-list",
    "value-null",
    "value-object",
    "value-quoted",
];

/// `text` reads, and what it says is kept by printing. Returns the dump of the document.
#[track_caller]
fn round_trip(text: &str, whence: &str) -> String {
    let document = match text.parse::<manifold_syntax::Document>() {
        Ok(document) => document,
        Err(error) => panic!("{whence} is refused: {error}\n{text:?}\n{text}"),
    };
    assert_eq!(document.source(), text, "{whence}");
    let says = dump(&document);
    let printed = document.to_string();
    let again = match printed.parse::<manifold_syntax::Document>() {
        Ok(again) => again,
        Err(error) => panic!("{whence} prints as a text that is refused: {error}\n{text:?}\nprinted:\n{printed}"),
    };
    assert_eq!(dump(&again), says, "{whence} says something else once printed\n{text:?}\nprinted:\n{printed}");
    assert_eq!(again.to_string(), printed, "{whence} prints differently the second time\n{text:?}");
    says
}

/// The document of `seed` makes the round trip, has the nodes it was made of, and says the
/// same with other white space, comments and commas in it. Returns its nodes.
#[track_caller]
fn check(seed: u64) -> Tally {
    let generated = generate(seed);
    let text = &generated.text;
    let says = round_trip(text, &format!("the text of seed {seed}"));
    let nodes = tally(&says);
    assert_eq!(nodes, generated.tally, "the text of seed {seed} has other nodes than it was made of\n{text:?}\n{says}");
    let other = space(&generated.tokens, &mut Random::new(!seed));
    let other_says = round_trip(&other, &format!("the respaced text of seed {seed}"));
    assert_eq!(other_says, says, "the text of seed {seed} says something else with other spacing\n{text:?}\n{other:?}");
    nodes
}

/// Random documents make the round trip, and together they have every kind of node.
#[test]
fn random_documents() {
    let mut nodes = Tally::new();
    for seed in 0..CASES {
        for (label, count) in check(seed) {
            *nodes.entry(label).or_default() += count;
        }
    }
    if cfg!(miri) {
        return;
    }
    let locations = manifold_syntax::DirectiveLocation::ALL.iter().map(|location| format!("location-{location}"));
    let mut kinds: Vec<String> = KINDS.iter().map(|&kind| kind.to_owned()).chain(["value-variable", "variable-definition"].map(str::to_owned)).chain(locations).collect();
    kinds.sort();
    assert_eq!(nodes.keys().cloned().collect::<Vec<_>>(), kinds, "the kinds of node that were met, and all there are");
    for (kind, count) in nodes {
        assert!(count >= 100, "only {count} of {kind}");
    }
}

/// Cases that failed once hold.
#[test]
fn regressions() {
    for &seed in REGRESSIONS {
        check(seed);
    }
}

/// The text that uses the whole grammar makes the round trip.
#[test]
fn the_whole_grammar() {
    round_trip(WHOLE, "the whole grammar");
}

/// A dump tells apart documents that say almost the same.
#[test]
fn a_dump_shows_each_difference() {
    let pairs = [
        ("{ a }", "query { a }"),
        ("{ a }", "{ a { } }"),
        ("{ a }", "{ b: a }"),
        ("{ ... { a } }", "{ ... on T { a } }"),
        ("{ a(b: 1) }", "{ a(b: 1.0) }"),
        ("{ a(b: 1) }", "{ a(b: \"1\") }"),
        ("{ a(b: \"1\") }", "{ a(b: \"\"\"1\"\"\") }"),
        ("{ a(b: \"\\n\") }", "{ a(b: \"\\\\n\") }"),
        ("{ a(b: [[], 1]) }", "{ a(b: [[1]]) }"),
        ("{ a(b: null) }", "{ a(b: nil) }"),
        ("{ a(b: {}) }", "{ a(b: []) }"),
        ("query ($a: [A!]) { a }", "query ($a: [A]!) { a }"),
        ("query ($a: [[A]!]) { a }", "query ($a: [[A]]!) { a }"),
        ("query ($a: A = 1) { a }", "query ($a: A) { a }"),
        ("type A", "extend type A @d"),
        ("type A", "input A"),
        ("directive @a on FIELD", "directive @a repeatable on FIELD"),
        ("directive @a on FIELD", "directive @a on QUERY"),
        ("schema { query: A }", "schema { mutation: A }"),
        ("\"\" type A", "type A"),
    ];
    for (one, other) in pairs {
        assert_ne!(dump(&read(one)), dump(&read(other)), "{one} and {other}");
    }
}
