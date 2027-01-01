//! No document makes binding panic, misreport, or take a time that its size does not explain.
//! Random valid documents are accepted, and say what was written. Broken ones are refused with
//! errors that point into the text. Documents that are made to be slow to check are not.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;
use manifold_plan::*;
use manifold_schema::{DirectiveLocation, Schema};
use manifold_syntax::Document;

// ---- Documents that are valid -----------------------------------------------------------

/// Every generated document is accepted, and every reader says what its text says. Together
/// the documents have every kind of operation, selection and value, and a directive in every
/// place.
#[test]
fn generated_documents_are_accepted() {
    let mut all = Tally::new();
    let most = cases(1_500, 60_000);
    for seed in 0..most {
        let text = text(&generate(seed), &mut Random::new(seed));
        let document = parse(&text);
        let set = match OperationSet::bind(schema(), &document, Budget::UNLIMITED) {
            Ok(set) => set,
            Err(errors) => panic!("seed {seed} is refused:\n{errors}\n{text}"),
        };
        match catch_unwind(AssertUnwindSafe(|| agrees(schema(), &document, &set))) {
            Ok(tally) => tally.into_iter().for_each(|(label, number)| *all.entry(label).or_default() += number),
            Err(_) => panic!("seed {seed} does not say what was written, as said above:\n{text}"),
        }
    }
    let places = [
        DirectiveLocation::Query,
        DirectiveLocation::Mutation,
        DirectiveLocation::Subscription,
        DirectiveLocation::Field,
        DirectiveLocation::FragmentDefinition,
        DirectiveLocation::FragmentSpread,
        DirectiveLocation::InlineFragment,
        DirectiveLocation::VariableDefinition,
    ];
    let things = "query|mutation|subscription|variable definition|field|field with an alias|__typename|__schema|__type|fragment spread|\
                  fragment spread again|inline fragment on a type|inline fragment on no type|argument|variable|null|integer|float|string|boolean|\
                  enum value|list|object|@skip with a constant|@skip with a variable|@include with a constant|@include with a variable";
    for thing in things.split('|').map(str::to_owned).chain(places.map(|place| format!("directive on {place}"))) {
        let number = all.get(&thing).copied().unwrap_or(0);
        assert!(number >= most as usize / 50, "there are {number} of `{thing}` in {most} documents");
    }
}

// ---- Documents that are broken ----------------------------------------------------------

/// What came of the texts.
#[derive(Default)]
struct Outcomes {
    unreadable: u64,
    accepted: u64,
    refused: u64,
}

impl Outcomes {
    /// Checks what comes of `text`. A failure shows `whence` and the text.
    #[track_caller]
    fn check(&mut self, text: &str, whence: &str) {
        let Ok(document) = text.parse::<Document>() else {
            self.unreadable += 1;
            return;
        };
        let holds = || match OperationSet::bind(schema(), &document, Budget::UNLIMITED) {
            Ok(set) => {
                agrees(schema(), &document, &set);
                true
            }
            Err(errors) => {
                point_into(&errors, text);
                false
            }
        };
        match catch_unwind(AssertUnwindSafe(holds)) {
            Ok(true) => self.accepted += 1,
            Ok(false) => self.refused += 1,
            Err(_) => panic!("{whence} does not hold, as said above:\n{text:?}\n{text}"),
        }
    }

    /// There were enough texts of both kinds, so that no part of the check stood idle.
    #[track_caller]
    fn both_kinds(&self, at_least: u64) {
        let Outcomes { unreadable, accepted, refused } = *self;
        eprintln!("{accepted} accepted, {refused} refused, {unreadable} unreadable");
        assert!(accepted >= at_least && refused >= at_least, "{accepted} accepted, {refused} refused, {unreadable} unreadable");
    }
}

/// Characters that mean something to the lexer, or that are easy to get wrong.
const STRESS: [char; 30] = ['"', '{', '}', '{', '}', '[', ']', '(', ')', '#', '.', '$', '@', '!', '-', '&', ':', '=', ',', '0', '7', 'e', '_', ' ', '\n', '\r', '\0', 'é', '字', '😀'];

/// Tokens that mean something somewhere in a document, some of them not in this schema.
const TOKENS: [&str; 44] = [
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ":",
    "=",
    "@",
    "...",
    "on",
    "null",
    "true",
    "0",
    "-1.5",
    "\"\"",
    "[]",
    "{}",
    "query",
    "mutation",
    "subscription",
    "fragment",
    "$v0",
    "$v1",
    "$none",
    "Query",
    "User",
    "Node",
    "Actor",
    "Int",
    "Day",
    "Nowhere",
    "id",
    "name",
    "__typename",
    "__schema",
    "skip",
    "include",
    "mark",
    "deprecated",
    "if",
    "F0",
    "F1",
    "MON",
];

/// Deletes, inserts, replaces, repeats or swaps at one random place of `items`. What is put in
/// comes from `new`.
fn mutate<T: Clone>(items: &mut Vec<T>, random: &mut Random, new: impl Fn(&mut Random) -> T) {
    let at = random.below(items.len() + 1);
    let run = at..(at + random.pick(&[1, 1, 1, 2, 3, 8])).min(items.len());
    match random.below(6) {
        0 => drop(items.drain(run)),
        1 => items.insert(at, new(random)),
        2 => drop(items.splice(run, [new(random)])),
        3 => {
            let copy = items[run].to_vec();
            items.splice(at..at, copy);
        }
        4 => {
            let copy = items[run].to_vec();
            let to = random.below(items.len() + 1);
            items.splice(to..to, copy);
        }
        _ => {
            let (one, other) = (random.below(items.len()), random.below(items.len()));
            items.swap(one, other);
        }
    }
}

/// Whether two tokens are of one shape: both names, both variables, both numbers, or the same
/// sign.
fn alike(a: &str, b: &str) -> bool {
    let shape = |token: &str| match token.chars().next() {
        Some('_' | 'a'..='z' | 'A'..='Z') => 'n',
        Some('-' | '0'..='9') => '0',
        Some(c) => c,
        None => ' ',
    };
    shape(a) == shape(b)
}

/// Valid documents with one to three characters changed.
#[test]
fn changed_characters() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_000, 40_000) {
        let mut random = Random::new(!seed);
        let text: Vec<char> = text(&generate(seed), &mut random).chars().collect();
        for round in 0..4 {
            let mut changed = text.clone();
            for _ in 0..=round % 3 {
                mutate(&mut changed, &mut random, |random| random.pick(&STRESS));
            }
            outcomes.check(&String::from_iter(changed), &format!("change {round} of the characters of seed {seed}"));
        }
    }
    outcomes.both_kinds(100);
}

/// Valid documents with one or two tokens deleted, repeated, moved, or put in.
#[test]
fn changed_tokens() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_000, 40_000) {
        let mut random = Random::new(!seed);
        let definitions = generate(seed);
        let tokens: Vec<&str> = definitions.iter().flat_map(|definition| &definition.tokens).map(String::as_str).collect();
        for round in 0..4 {
            let mut changed = tokens.clone();
            for _ in 0..=round / 2 {
                mutate(&mut changed, &mut random, |random| random.pick(&TOKENS));
            }
            outcomes.check(&space(changed, &mut random), &format!("change {round} of the tokens of seed {seed}"));
        }
    }
    outcomes.both_kinds(50);
}

/// Valid documents with one to four names, variables or numbers put in the place of others, or
/// swapped with them. What comes of it can be read, most of the time.
#[test]
fn swapped_names() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_500, 60_000) {
        let mut random = Random::new(!seed);
        let definitions = generate(seed);
        let tokens: Vec<&str> = definitions.iter().flat_map(|definition| &definition.tokens).map(String::as_str).collect();
        for round in 0..4 {
            let mut changed = tokens.clone();
            for _ in 0..=round {
                let at = random.below(changed.len());
                let others: Vec<usize> = (0..changed.len()).filter(|&other| alike(changed[other], changed[at])).collect();
                let other = random.pick(&others);
                match random.maybe() {
                    true => changed.swap(at, other),
                    false => changed[at] = changed[other],
                }
            }
            outcomes.check(&space(changed, &mut random), &format!("swap {round} of the names of seed {seed}"));
        }
    }
    outcomes.both_kinds(100);
}

/// Valid documents with whole selections deleted, repeated, moved into other sets, and taken
/// from another document. All of it can be read, but for a set that is left empty.
#[test]
fn changed_selections() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_500, 60_000) {
        let mut random = Random::new(!seed);
        let (definitions, others) = (generate(seed), generate(!seed));
        let some = |definitions: &[Text], random: &mut Random| {
            let at = random.below(definitions.len());
            let selection = definitions[at].selections[random.below(definitions[at].selections.len())].clone();
            (at, selection)
        };
        for round in 0..4 {
            let mut changed = definitions.clone();
            // The places of the selections are those of the definition before any change to it,
            // so each definition is changed once.
            let mut done = Vec::new();
            for _ in 0..=round {
                let from = if random.once_in(3) { &others } else { &definitions };
                let (source, copied) = some(from, &mut random);
                let copy = from[source].tokens[copied].to_vec();
                let (at, place) = some(&definitions, &mut random);
                if done.contains(&at) {
                    continue;
                }
                done.push(at);
                match random.below(3) {
                    0 => drop(changed[at].tokens.drain(place)),
                    1 => drop(changed[at].tokens.splice(place, copy)),
                    _ => drop(changed[at].tokens.splice(place.end..place.end, copy)),
                }
            }
            outcomes.check(&text(&changed, &mut random), &format!("change {round} of the selections of seed {seed}"));
        }
    }
    outcomes.both_kinds(100);
}

/// Valid documents without one of their definitions, and with one twice.
#[test]
fn definitions_removed_and_repeated() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_000, 20_000) {
        let definitions = generate(seed);
        for at in 0..definitions.len() {
            let mut random = Random::new(seed);
            let mut changed = definitions.clone();
            let removed = changed.remove(at);
            outcomes.check(&text(&changed, &mut random), &format!("seed {seed} without definition {at}"));
            changed.extend([removed.clone(), removed]);
            outcomes.check(&text(&changed, &mut random), &format!("seed {seed} with definition {at} twice"));
        }
    }
    outcomes.both_kinds(100);
}

// ---- Time -------------------------------------------------------------------------------

/// Binds `text(n)` and `text(4 * n)`, and asserts that the larger takes about four times as
/// long as the smaller, and not sixteen times. Each is measured several times and the least is
/// taken, so what else the machine does matters little.
#[track_caller]
fn grows_with_the_size(n: usize, schema: impl Fn(usize) -> Schema, text: impl Fn(usize) -> String) {
    // One measurement at a time.
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let [small, large] = [n, 4 * n].map(|n| (schema(n), parse(&text(n))));
    let mut least = [Duration::MAX; 2];
    for _ in 0..7 {
        for (least, (schema, document)) in least.iter_mut().zip([&small, &large]) {
            let start = Instant::now();
            let set = OperationSet::bind(schema, document, Budget::UNLIMITED);
            *least = start.elapsed().min(*least);
            assert!(set.is_ok(), "the document is valid: {}", set.unwrap_err());
        }
    }
    let bytes = [&small, &large].map(|(_, document)| document.source().len());
    let (growth, size) = (least[1].as_secs_f64() / least[0].as_secs_f64(), bytes[1] as f64 / bytes[0] as f64);
    let shown = format!("{least:?} for {bytes:?} bytes: {growth:.1} times as long for {size:.1} times the size");
    eprintln!("{shown}");
    assert!(growth < 1.7 * size, "{shown}");
}

/// Types that lead back to each other, for documents that nest.
fn circular(_: usize) -> Schema {
    read("type Query { a: Int q: Query any: Any } type T { a: Int t: T } type U { a: Int } union Any = T | U")
}

/// One selection set with twenty thousand selections of one field.
#[test]
fn one_field_many_times() {
    grows_with_the_size(5_000, circular, |n| format!("{{ {} }}", "a ".repeat(n)));
}

/// Two hundred fragments, and four times as many, each spread twice by the one before.
#[test]
fn a_chain_of_fragments_spread_twice() {
    grows_with_the_size(200, circular, |n| {
        let links: String = (0..n).map(|i| format!("fragment F{i} on Query {{ ...F{next} ...F{next} }} ", next = i + 1)).collect();
        format!("{{ ...F0 }} {links} fragment F{n} on Query {{ a }}")
    });
}

/// The same with fields in between, under one key and under two, so that the ways through the
/// document double at each level.
#[test]
fn a_chain_of_fragments_in_fields() {
    for link in ["q { ...F } q { ...F }", "x: q { ...F } y: q { ...F }", "q { ...F } q { ...F } y: q { ...F } y: q { ...F }"] {
        grows_with_the_size(30, circular, |n| {
            let links: String = (0..n).map(|i| format!("fragment F{i} on Query {{ {} }} ", link.replace("...F", &format!("...F{}", i + 1)))).collect();
            format!("{{ ...F0 }} {links} fragment F{n} on Query {{ a }}")
        });
    }
}

/// A field with two thousand inline fragments on one type under it.
#[test]
fn many_inline_fragments() {
    grows_with_the_size(500, circular, |n| format!("{{ any {{ {} }} }}", "... on T { x: a t { a } } ".repeat(n)));
}

/// One fragment with many fields that is spread many times in one selection set.
#[test]
fn one_fragment_spread_many_times() {
    grows_with_the_size(1_000, circular, |n| format!("{{ {} }} fragment F on Query {{ {} }}", "...F ".repeat(n), "a ".repeat(n)));
}

/// Two aliases that are each used twice, at each of several levels: every level has four times
/// the selections of the one above, and all under one key are merged.
#[test]
fn aliases_that_collide_at_each_level() {
    fn level(depth: u32) -> String {
        match depth {
            0 => "a".to_owned(),
            _ => {
                let inside = level(depth - 1);
                format!("x: q {{ {inside} }} y: q {{ {inside} }} x: q {{ {inside} }} y: q {{ {inside} }}")
            }
        }
    }
    grows_with_the_size(256, circular, |n| format!("{{ {} }}", level(n.ilog(4))));
}

/// Five hundred fragments, and four times as many, each on an object type of its own, that all
/// select the same keys with different fields. The schema is the same for both, and the types are
/// taken from all over it, so that finding a type in a union takes as long for one as for the
/// other.
#[test]
fn the_same_keys_in_many_object_types() {
    const TYPES: usize = 2_000;
    let schema = |_| {
        let types: String = (0..TYPES).map(|i| format!("type T{i} {{ f{i}: Int t{i}: T{i} }} ")).collect();
        let members: Vec<String> = (0..TYPES).map(|i| format!("T{i}")).collect();
        read(&format!("type Query {{ any: Any }} {types} union Any = {}", members.join(" | ")))
    };
    grows_with_the_size(TYPES / 4, schema, |n| {
        let types = || (0..n).map(|i| i * (TYPES / n));
        let spreads: String = types().map(|i| format!("...F{i} ")).collect();
        let fragments: String = types().map(|i| format!("fragment F{i} on T{i} {{ a: f{i} b: f{i} c: f{i} d: f{i} e: f{i} x: t{i} {{ y: f{i} }} }} ")).collect();
        format!("{{ any {{ {spreads} }} }} {fragments}")
    });
}

/// Many operations, each with variables and arguments of its own.
#[test]
fn many_operations_and_variables() {
    grows_with_the_size(500, circular, |n| (0..n).map(|i| format!("query Q{i}($v{i}: Boolean!) {{ a @skip(if: $v{i}) }} ")).collect());
    grows_with_the_size(500, circular, |n| {
        let (definitions, uses): (String, String) = (0..n).map(|i| (format!("$v{i}: Boolean! "), format!("a @skip(if: $v{i}) "))).unzip();
        format!("query ({definitions}) {{ {uses} }}")
    });
}

// ---- Budgets ----------------------------------------------------------------------------

/// Binds `text` with no more than `work`.
fn with_work(text: &str, work: usize) -> Result<OperationSet, ErrorList> {
    OperationSet::bind(&circular(0), &parse(text), Budget { work, ..Budget::UNLIMITED })
}

/// The least work that `text` is accepted with.
fn least_work(text: &str) -> usize {
    let (mut refused, mut accepted) = (0, 1 << 20);
    assert!(with_work(text, accepted).is_ok() && with_work(text, refused).is_err());
    while accepted - refused > 1 {
        let middle = refused.midpoint(accepted);
        match with_work(text, middle) {
            Ok(_) => accepted = middle,
            Err(_) => refused = middle,
        }
    }
    accepted
}

/// With less work than a document asks for, it is refused with one error that says so and has
/// no place. With as much or more, it is accepted.
#[test]
fn a_budget_of_work() {
    let text = "{ ...F ...F q { a a } q { x: a } } fragment F on Query { a q { ... { a } } }";
    let least = least_work(text);
    assert!(least >= 11, "every selection is looked at at least once: {least}");
    for work in 0..least {
        let errors = with_work(text, work).expect_err("the work is not enough");
        assert_eq!(errors.len(), 1, "{errors}");
        assert!(errors[0].message().contains("budget"), "{errors}");
        assert_eq!((errors[0].span(), errors[0].location()), (None, None));
    }
    for work in [least, least + 1, 10 * least] {
        assert!(with_work(text, work).is_ok());
    }
}

/// Work is counted in selections: each one more, that shares its key with no other, asks for as
/// much more work, once where it is written and again where it is merged.
#[test]
fn work_for_each_selection() {
    let least = |n: usize| least_work(&format!("{{ {} }}", (0..n).map(|i| format!("a{i}: a ")).collect::<String>()));
    let each = least(2) - least(1);
    assert!(each >= 2, "{each} for each selection");
    assert_eq!(least(101), least(1) + 100 * each);
}

/// Fields that may be of any object are compared with those of each object type, and that is
/// work: a second object type makes for as much more as there are such fields.
#[test]
fn work_for_each_object_type() {
    const FIELDS: usize = 100;
    let least = |types: &[&str]| {
        let objects: String = types.iter().map(|ty| format!("... on {ty} {{ __typename }} ")).collect();
        least_work(&format!("{{ any {{ {} {objects} }} }}", "__typename ".repeat(FIELDS)))
    };
    let (one, two) = (least(&["T"]), least(&["T", "U"]));
    assert!(two >= one + FIELDS, "{one} for one type, {two} for two");
}

/// A document of a few kilobytes that would take longer than anyone waits is refused within its
/// budget. Merging it makes a different set for every way through forty levels.
#[test]
fn a_budget_of_work_ends_what_grows_without_it() {
    const LEVELS: usize = 40;
    let mut text = String::from("{ ...W0 }");
    for level in 0..LEVELS {
        let next = level + 1;
        text += &format!(" fragment W{level} on Query {{ x: q {{ ...W{next} }} y: q {{ ...W{next} }} y: q {{ ...M{next}x{level} }} }}");
        for made in 0..level {
            text += &format!(" fragment M{level}x{made} on Query {{ x: q {{ ...M{next}x{made} }} y: q {{ ...M{next}x{made} }} }}");
        }
    }
    text += &format!(" fragment W{LEVELS} on Query {{ a }}");
    (0..LEVELS).for_each(|made| text += &format!(" fragment M{LEVELS}x{made} on Query {{ a }}"));
    let errors = with_work(&text, 100_000).expect_err("the document asks for more");
    assert_eq!(errors.len(), 1, "{errors}");
    assert!(errors[0].message().contains("budget"), "{errors}");
}

/// No more errors are reported than the budget has room for, whichever rule finds them, and a
/// document that is wrong is refused however few that is.
#[test]
fn a_budget_of_errors() {
    let mixed = "{ b c a { a } x: a x: q { a } y: a y: q { a } ...Missing } fragment Unused on Query { a }";
    let conflicts = "{ x: a x: q { a } y: a y: q { a } z: a z: q { a } }";
    for text in [mixed, conflicts] {
        let all = refused(&circular(0), text).len();
        assert!(all >= 3);
        for errors in 0..all + 2 {
            let list = OperationSet::bind(&circular(0), &parse(text), Budget { errors, ..Budget::UNLIMITED });
            let list = list.expect_err(&format!("the document is wrong, with room for {errors} errors"));
            assert_eq!(list.len(), errors.clamp(1, all), "{list}");
        }
    }
}
