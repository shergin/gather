//! What is said of the difference between two schemas ([`Schema::changes_to`]), held against the
//! code that checks operations and plans them.
//!
//! A change is `Breaking` if an operation that was valid is refused, or is answered with a value
//! of another type; `Dangerous` if all stay valid, and one may be answered with what could not
//! come before; and `Safe` if it is neither. Here are random schemas with random changes, and
//! operations that are valid for the first of two: each is refused by the second only if it has to
//! do with something that is said to break, and is planned to the same if it has to do with
//! nothing that is said to be worse than safe. And for everything that is said to break there is
//! an operation that it breaks.
//!
//! Three cases are passed over, as the docs of `changes_to` say ([`PASSED_OVER`]). Each is
//! recognised by what the second schema says of the operation, and counted.
//!
//! A case that fails says its seed. `CHANGES_SEED=17 cargo test -p manifold-plan --test changes
//! replay -- --nocapture` runs that case alone and shows it. `CHANGES_CASES=100000` runs as many
//! in place of the usual number.

mod changes_kit;
mod common;
mod reference;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use changes_kit::*;
use common::{Random, bind, cases, parse, read};
use manifold_plan::{Budget, ErrorList, OperationSet};
use manifold_schema::{Change, FieldDefinition, Impact, OperationType, Schema, TypeKind};

// ---- Kinds of change --------------------------------------------------------------------

/// What can be said of anything in a schema, at the end of a sentence.
const SAID: [&str; 9] = [
    "has a description now",
    "has another description",
    "has no description any more",
    "has other directives applied to it",
    "is deprecated now, for this reason",
    "is deprecated now, with no reason",
    "was deprecated before, and is for this reason",
    "was deprecated before, and is with no reason",
    "is not deprecated any more",
];

/// The kinds of change that are dangerous.
const DANGEROUS: [&str; 10] = [
    "dangerous: argument _ has no default any more, which was _",
    "dangerous: argument _ is _ where it is not given, and had no default",
    "dangerous: argument _ is _ where it is not given, and was _",
    "dangerous: input field _ has no default any more, which was _",
    "dangerous: input field _ is _ where it is not given, and had no default",
    "dangerous: input field _ is _ where it is not given, and was _",
    "dangerous: scalar _ is specified by _ and was by _",
    "dangerous: type _ implements interface _ now",
    "dangerous: type _ is in union _ now",
    "dangerous: value _ is new",
];

/// Kinds of change that are safe, of things that operations have to do with. The other safe ones
/// are about directives that only schemas apply.
const SAFE: [&str; 25] = [
    "safe: argument _ is new",
    "safe: argument _ is of type _, and was of type _",
    "safe: argument _ need not be given, and is _ then",
    "safe: directive _ can be applied to _ now",
    "safe: directive _ can be repeated now",
    "safe: directive _ cannot be applied to _ any more",
    "safe: directive _ is gone",
    "safe: directive _ is new",
    "safe: enum _ is new",
    "safe: field _ is new",
    "safe: field _ is of type _, and was of type _",
    "safe: input field _ is new",
    "safe: input field _ is of type _, and was of type _",
    "safe: input field _ need not be given, and is _ then",
    "safe: input object _ is given any number of fields, and was given exactly one",
    "safe: input object _ is new",
    "safe: interface _ does not implement _ any more",
    "safe: interface _ implements _ now",
    "safe: interface _ is new",
    "safe: scalar _ is new",
    "safe: there are subscriptions now, which start at _",
    "safe: type _ is new",
    "safe: union _ is new",
    "safe: value _ is gone",
    "safe: value _ is new",
];

/// A change without its names and values: what it does, and the sentence with `_` for each. What
/// is said of a thing is one kind, whatever the thing is.
fn kind(change: &Change) -> String {
    let mut text = String::new();
    for (number, part) in change.message().split('`').enumerate() {
        text += if number % 2 == 0 { part } else { "_" };
    }
    if text.starts_with("_ is a") {
        text = "_ is of another kind".to_owned();
    }
    if let Some((before, _)) = text.split_once(": ") {
        // The reason of a deprecation.
        text.truncate(before.len());
    }
    let is_name = |word: &str| word.starts_with('"') || word.len() > 2 && word.chars().all(|c| c == '_' || c.is_ascii_uppercase());
    let words: Vec<&str> = text.split(' ').map(|word| if is_name(word) { "_" } else { word }).collect();
    let text = words.join(" ");
    let said = SAID.iter().find(|said| text.ends_with(*said));
    format!("{}: {}", change.impact(), said.map_or(text, |said| format!("_ {said}")))
}

/// The cases in which an operation is refused and no change is said to break: a field that became
/// non-null beside one that did not, under one key; a value that is gone from an enum that is only
/// read, given by a variable inside a value of a custom scalar; and a fragment on a type that the
/// root of subscriptions came to be of, which has a second root field.
const PASSED_OVER: [&str; 3] = ["a field that became non-null", "a value inside a custom scalar", "a fragment at the root of a subscription"];

// ---- One case ---------------------------------------------------------------------------

#[derive(Default)]
struct Tally(BTreeMap<String, usize>);

impl Tally {
    fn count(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_default() += 1;
    }

    fn of(&self, what: &str) -> usize {
        self.0.get(what).copied().unwrap_or(0)
    }

    #[track_caller]
    fn has(&self, what: &str, least: usize) {
        assert!(self.of(what) >= least, "there are {} of `{what}`, and should be {least}: {:#?}", self.of(what), self.0);
    }
}

/// A schema that clients have, with everything that is made of it once.
struct First {
    schema: Arc<Schema>,
    running: Running,
    /// An operation for each thing in it.
    catalogue: Vec<Asked>,
}

impl First {
    fn new(schema: Schema) -> First {
        let schema = Arc::new(schema);
        First { running: Running::new(&schema, &schema), catalogue: catalogue(&schema), schema }
    }

    /// This schema with another one in its place.
    fn then(&self, second: Schema) -> Pair<'_> {
        Pair { first: self, changes: self.schema.changes_to(&second), second: Arc::new(second), running: OnceCell::new() }
    }
}

/// A schema and the one that takes its place, with every difference.
struct Pair<'a> {
    first: &'a First,
    second: Arc<Schema>,
    changes: Vec<Change>,
    /// The second schema with the data of the first, once something runs on it.
    running: OnceCell<Running>,
}

/// What the second of two schemas makes of an operation that is valid for the first.
enum Outcome {
    Refused(ErrorList),
    /// It is valid, and something in it is of another type.
    OfAnotherType(String),
    Valid(OperationSet),
}

impl Pair<'_> {
    /// Binds `text` to both. `None` if it is not valid for the first.
    fn outcome(&self, text: &str) -> Option<(OperationSet, Outcome)> {
        let document = parse(text);
        let one = OperationSet::bind(&self.first.schema, &document, Budget::UNLIMITED).ok()?;
        let outcome = match OperationSet::bind(&self.second, &document, Budget::UNLIMITED) {
            Err(errors) => Outcome::Refused(errors),
            Ok(other) => match of_another_type((&self.first.schema, &one), (&self.second, &other)) {
                Some(different) => Outcome::OfAnotherType(different),
                None => Outcome::Valid(other),
            },
        };
        Some((one, outcome))
    }

    /// Holds what the changes say of the operation of `text` against what comes of it.
    fn check(&self, text: &str, random: &mut Random, tally: &mut Tally) {
        let Some((set, outcome)) = self.outcome(text) else { return tally.count("operation that is not valid") };
        tally.count("operation");
        let operation = set.operation(None).expect("there is one operation");
        let touched = Touched::by(&self.first.schema, operation);
        let worst = self.changes.iter().filter(|change| touched.is(change)).map(Change::impact).max().unwrap_or(Impact::Safe);
        let other = match outcome {
            _ if worst == Impact::Breaking => return tally.count("operation with something that breaks"),
            Outcome::Refused(errors) => match self.passed_over(&errors) {
                Some(case) => return tally.count(format!("passed over: {case}")),
                None => panic!("nothing in this breaks, and the second schema refuses it:\n{text}\n{errors}"),
            },
            Outcome::OfAnotherType(different) => panic!("nothing in this breaks, and {different}:\n{text}"),
            Outcome::Valid(_) if worst == Impact::Dangerous => return tally.count("operation with something dangerous"),
            Outcome::Valid(other) => other,
        };
        let running = self.running.get_or_init(|| Running::new(&self.second, &self.first.schema));
        for turn in 0..2 {
            let definitions = operation.variables().iter().map(|variable| (variable.name(), variable.ty(), variable.default_value().is_some()));
            let given = reference::given(&self.first.schema, definitions, random);
            match alike((&self.first.running, &set), (running, &other), &given.text, turn) {
                Alike::Yes => tally.count("answered alike"),
                Alike::Unknown => tally.count("not answered"),
                Alike::Refused(errors) => match self.passed_over(&errors) {
                    Some(case) => tally.count(format!("passed over: {case}")),
                    None => panic!("nothing in this is worse than safe, and the second schema refuses {}:\n{text}\n{errors}", given.text),
                },
                Alike::No(different) => panic!("nothing in this is worse than safe, and {different}:\n{text}\nwith {}", given.text),
            }
        }
    }

    /// Which of the cases that are passed over the operation is that has these errors, if all of
    /// them are of such a case.
    fn passed_over(&self, errors: &ErrorList) -> Option<&'static str> {
        let cases: Option<Vec<&str>> = errors.iter().map(|error| self.case_of(error.message())).collect();
        cases?.first().copied()
    }

    fn case_of(&self, error: &str) -> Option<&'static str> {
        let parts: Vec<&str> = error.split('`').collect();
        let changed = |impact: Impact, is: &dyn Fn(&Change) -> bool| self.changes.iter().any(|change| change.impact() == impact && is(change));
        match parts[..] {
            // Two fields were of one type, and one of them became non-null.
            ["the fields under ", _, " cannot be merged: one is of type ", one, ", and this one of type ", other, ""] => {
                let lists = |ty: &str| ty.replace(|c: char| !matches!(c, '[' | ']'), "");
                let name = |ty: &str| self.second.type_named(ty.trim_matches(['[', ']', '!'])).expect("the type exists");
                let alike = lists(one) == lists(other) && (name(one).id() == name(other).id() || name(one).is_composite() && name(other).is_composite());
                let became = |ty: &str| changed(Impact::Safe, &|change| change.message().contains(&format!("is of type `{ty}`, and was")));
                (alike && (became(one) || became(other))).then_some(PASSED_OVER[0])
            }
            // An enum has not the value, and the first schema asks for none of that enum, so that
            // only a custom scalar can have been given one.
            [.., ty, " has no value ", value, ""] => {
                let gone = format!("value `{ty}.{value}` is gone");
                (!self.is_asked_for(ty) && changed(Impact::Safe, &|change| change.message() == gone)).then_some(PASSED_OVER[1])
            }
            // The root came to be of a type that it was not of.
            [one] if one.starts_with("a subscription selects exactly one field at its root, and this one selects ") => {
                let root = self.first.schema.root(OperationType::Subscription)?.name();
                let more = |change: &Change| [" is in union ", " implements interface "].iter().any(|is| change.message().starts_with(&format!("type `{root}`{is}")));
                changed(Impact::Dangerous, &more).then_some(PASSED_OVER[2])
            }
            _ => None,
        }
    }

    /// Whether the first schema has an argument or an input field of the type named `name` that
    /// clients can give.
    fn is_asked_for(&self, name: &str) -> bool {
        let first = &self.first.schema;
        let fields = first.types().iter().flat_map(|ty| ty.fields()).flat_map(|field| field.arguments());
        let inputs = first.types().iter().flat_map(|ty| ty.input_fields());
        let directives = first.directive_definitions().iter().filter(|directive| directive.locations().any(is_in_operations)).flat_map(|directive| directive.arguments());
        fields.chain(inputs).chain(directives).any(|input| first.type_definition(input.ty().named()).name() == name)
    }

    /// Every operation of the catalogue that has to do with `change`.
    fn about(&self, change: &Change) -> Vec<&Asked> {
        let message = change.message();
        let location = message.split_once(" cannot be applied to ").and_then(|(_, rest)| rest.strip_suffix(" any more"));
        let is = |about: &String| match (change.coordinate(), location) {
            (Some(directive), Some(location)) => *about == format!("{directive} on {location}"),
            // The first schema does not have it, and has what it is given for.
            (Some(new), _) if message.ends_with("is new, and has to be given") => new.rsplit_once(['(', '.']).is_some_and(|(at, _)| about == at),
            (Some(coordinate), _) => about == coordinate,
            (None, _) => message.split(' ').any(|word| word == about),
        };
        self.first.catalogue.iter().filter(|asked| asked.about.iter().any(is)).collect()
    }

    /// Whether the operation of `asked`, which the first schema takes, is broken by the second.
    fn breaks(&self, asked: &Asked) -> bool {
        let Some((_, outcome)) = self.outcome(&asked.text) else {
            panic!("the first schema refuses an operation that was made for it:\n{}\n{}", asked.text, bind(&self.first.schema, &asked.text).expect_err("it is refused"));
        };
        !matches!(outcome, Outcome::Valid(_))
    }

    /// Whether `change` is one of the few that are said to break and that no operation can tell,
    /// though these are about it.
    fn is_strict(&self, change: &Change, about: &[&Asked]) -> bool {
        // Where no variable can stand, one type takes what was given for another: an integer for a
        // `Float`, and one value for a list of it.
        if change.message().contains(" is of type ") {
            return about.iter().all(|asked| asked.constant);
        }
        let first = &self.first.schema;
        let at = change.coordinate().unwrap_or("");
        let (Some(was), Some(is)) = (first.type_named(at), self.second.type_named(at)) else { return false };
        let reached = |field: FieldDefinition<'_>| {
            let at = format!("{}.{}", field.parent().name(), field.name());
            self.first.catalogue.iter().any(|asked| asked.about.contains(&at))
        };
        let is_got = || first.types().iter().flat_map(|ty| ty.fields()).any(|field| field.ty().named() == was.id() && reached(field));
        match (was.kind(), is.kind()) {
            // A scalar of the schema's own takes what an enum or an input object took.
            (TypeKind::Enum | TypeKind::InputObject, TypeKind::Scalar) => !is_got(),
            // Only `__typename` was selected in it, and it is a type of the same objects still.
            (TypeKind::Union, TypeKind::Interface) => !is_got(),
            // The one field had to be given before as well.
            (TypeKind::InputObject, TypeKind::InputObject) => was.input_fields().len() == 1 && was.input_fields().iter().all(|field| field.is_required()),
            _ => false,
        }
    }
}

/// Says which case it is that panics, whoever panics.
struct Case<'a> {
    seed: u64,
    pair: &'a Pair<'a>,
}

impl Drop for Case<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let Pair { first, second, changes, .. } = self.pair;
            let changes: Vec<String> = changes.iter().map(Change::to_string).collect();
            eprintln!("in the case of CHANGES_SEED={}:\n{}\n\n{second}\n\n{}", self.seed, first.schema, changes.join("\n"));
        }
    }
}

/// How many cases there are: `debug` in a debug build and `release` in a release build, if the
/// environment does not say another number.
fn most(debug: u64, release: u64) -> u64 {
    std::env::var("CHANGES_CASES").map_or(cases(debug, release), |cases| cases.parse().expect("the number of cases is a number"))
}

/// Two schemas with several differences, and random operations.
fn case_of_several(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(seed);
    let (outline, schema) = Outline::random(&mut random);
    let first = First::new(schema);
    // Where nothing breaks, every operation has to be valid still, so most are like that.
    let (count, most) = (random.pick(&[2, 3, 6]), random.pick(&[Impact::Safe, Impact::Dangerous, Impact::Dangerous, Impact::Breaking]));
    let (_, second) = outline.changed(count, &mut random, |second| first.schema.changes_to(second).iter().all(|change| change.impact() <= most));
    let pair = first.then(second);
    let _case = Case { seed, pair: &pair };
    let breaks = pair.changes.iter().any(|change| change.impact() == Impact::Breaking);
    tally.count(if breaks { "pair with something that breaks" } else { "pair in which nothing breaks" });
    for number in 0..6 {
        let seed = random.next();
        let text = match number {
            0 if first.schema.root(OperationType::Subscription).is_some() => reference::subscription(&first.schema, seed),
            _ => reference::document(&first.schema, seed),
        };
        let text = if random.maybe() { decorated(&first.schema, &text, &mut random) } else { text };
        pair.check(&text, &mut random, tally);
    }
}

/// A schema with one difference at a time, and the operations that have to do with it. What is
/// said to break has to break one of them.
fn case_of_one(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(!seed);
    let (outline, schema) = Outline::random(&mut random);
    let first = First::new(schema);
    for _ in 0..8 {
        let pair = first.then(outline.changed(1, &mut random, |_| true).1);
        let _case = Case { seed, pair: &pair };
        for change in &pair.changes {
            let (kind, about) = (kind(change), pair.about(change));
            // The last one is of a case that is passed over, if there is one.
            for number in 0..about.len().min(3) {
                let asked = if number == 0 { about[about.len() - 1] } else { random.pick(&about) };
                pair.check(&asked.text, &mut random, tally);
            }
            if change.impact() == Impact::Breaking {
                match about.iter().any(|asked| pair.breaks(asked)) {
                    true => tally.count(format!("witness of {kind}")),
                    false if about.is_empty() => tally.count("breaking, and out of reach"),
                    false if pair.is_strict(change, &about) => tally.count("breaking, and told by nothing"),
                    false => panic!("{change}, and none of the {} operations about it is refused, or answered with another type", about.len()),
                }
            }
            tally.count(kind);
        }
    }
}

/// An operation is refused, or answered with another type, only if it has to do with a change that
/// is said to break, but for the cases that are passed over. And it is planned to the same if it
/// has to do with nothing that is said to be worse than safe.
#[test]
fn several_changes_and_any_operation() {
    let (mut tally, most) = (Tally::default(), most(100, 20_000));
    for seed in 0..most {
        case_of_several(seed, &mut tally);
    }
    eprintln!("several changes: {:#?}", tally.0);
    let most = most as usize;
    for (what, least) in [
        ("operation", most * 5),
        ("operation with something that breaks", most / 5),
        ("operation with something dangerous", most / 2),
        ("answered alike", most * 2),
        ("pair in which nothing breaks", most / 2),
        ("pair with something that breaks", most / 20),
    ] {
        tally.has(what, least);
    }
}

/// The same of the operations that have to do with a change, for every kind of change. And for
/// every change that is said to break, there is an operation that it breaks.
#[test]
fn one_change_and_the_operations_about_it() {
    let (mut tally, most) = (Tally::default(), most(140, 20_000));
    for seed in 0..most {
        case_of_one(seed, &mut tally);
    }
    eprintln!("one change: {:#?}", tally.0);
    tally.has("answered alike", most as usize * 5);
    for case in PASSED_OVER {
        tally.has(&format!("passed over: {case}"), 1);
    }
    let breaking: BTreeSet<&str> = WITNESSES.iter().map(|(kind, ..)| *kind).collect();
    for kind in &breaking {
        tally.has(&format!("witness of {kind}"), 1);
    }
    for kind in DANGEROUS.iter().chain(&SAFE) {
        tally.has(kind, 1);
    }
    for said in SAID {
        tally.has(&format!("safe: _ {said}"), 1);
    }
    for kind in tally.0.keys().filter(|kind| kind.starts_with("breaking: ") || kind.starts_with("dangerous: ")) {
        assert!(breaking.contains(&**kind) || DANGEROUS.contains(&&**kind), "no test knows of this kind of change: {kind}");
    }
}

/// The one case that `CHANGES_SEED` says, if it says one.
#[test]
fn replay() {
    let Ok(seed) = std::env::var("CHANGES_SEED") else { return };
    let seed = seed.parse().expect("the seed is a number");
    let mut tally = Tally::default();
    case_of_several(seed, &mut tally);
    case_of_one(seed, &mut tally);
    eprintln!("the cases of {seed} hold: {:#?}", tally.0);
}

// ---- By hand ----------------------------------------------------------------------------

/// For each kind of change that breaks: the kind, a schema, another one that is different in this
/// way, and an operation that is broken by it.
const WITNESSES: [(&str, &str, &str, &str); 49] = [
    ("breaking: queries start at _, and started at _", "schema { query: A } type A { a: Int } type B { a: Int }", "schema { query: B } type A { a: Int } type B { a: Int }", "{ a }"),
    (
        "breaking: mutations start at _, and started at _",
        "schema { query: Q mutation: A } type Q { a: Int } type A { a: Int } type B { a: Int }",
        "schema { query: Q mutation: B } type Q { a: Int } type A { a: Int } type B { a: Int }",
        "mutation { a }",
    ),
    (
        "breaking: subscriptions start at _, and started at _",
        "schema { query: Q subscription: A } type Q { a: Int } type A { a: Int } type B { a: Int }",
        "schema { query: Q subscription: B } type Q { a: Int } type A { a: Int } type B { a: Int }",
        "subscription { a }",
    ),
    (
        "breaking: there are no mutations any more",
        "schema { query: Q mutation: A } type Q { a: Int } type A { a: Int }",
        "schema { query: Q } type Q { a: Int } type A { a: Int }",
        "mutation { a }",
    ),
    (
        "breaking: there are no subscriptions any more",
        "schema { query: Q subscription: A } type Q { a: Int } type A { a: Int }",
        "schema { query: Q } type Q { a: Int } type A { a: Int }",
        "subscription { a }",
    ),
    // A type that is gone, and that nothing else of the schema refers to. A variable can be of it,
    // if it stands inside a value of a custom scalar.
    ("breaking: scalar _ is gone", "type Query { f(v: Any): Int } scalar Any scalar S", "type Query { f(v: Any): Int } scalar Any", "query ($s: S) { f(v: [$s]) }"),
    ("breaking: enum _ is gone", "type Query { f(v: Any): Int } scalar Any enum E { A }", "type Query { f(v: Any): Int } scalar Any", "query ($e: E) { f(v: [$e]) }"),
    ("breaking: input object _ is gone", "type Query { f(v: Any): Int } scalar Any input P { a: Int }", "type Query { f(v: Any): Int } scalar Any", "query ($p: P) { f(v: { it: $p }) }"),
    (
        "breaking: type _ is gone",
        "type Query { i: I } interface I { a: Int } type X implements I { a: Int } type Y implements I { a: Int }",
        "type Query { i: I } interface I { a: Int } type Y implements I { a: Int }",
        "{ i { ... on X { a } } }",
    ),
    ("breaking: interface _ is gone", "type Query { x: X } interface I { a: Int } type X implements I { a: Int }", "type Query { x: X } type X { a: Int }", "{ x { ... on I { a } } }"),
    ("breaking: union _ is gone", "type Query { x: X } type X { a: Int } union U = X", "type Query { x: X } type X { a: Int }", "{ x { ... on U { __typename } } }"),
    ("breaking: _ is of another kind", "type Query { i: I } interface I { a: Int } type X implements I { a: Int }", "type Query { i: I } union I = X type X { a: Int }", "{ i { a } }"),
    ("breaking: _ is of another kind", "type Query { f: S } scalar S", "type Query { f: S } enum S { A }", "{ f }"),
    ("breaking: _ is of another kind", "type Query { f(s: S): Int } scalar S", "type Query { f(s: S): Int } enum S { A }", "{ f(s: 1) }"),
    (
        "breaking: type _ is not in union _ any more",
        "type Query { u: U } type X { a: Int } type Y { a: Int } union U = X | Y",
        "type Query { u: U } type X { a: Int } type Y { a: Int } union U = Y",
        "{ u { ... on X { a } } }",
    ),
    (
        "breaking: type _ does not implement interface _ any more",
        "type Query { i: I } interface I { a: Int } type X implements I { a: Int } type Y implements I { a: Int }",
        "type Query { i: I } interface I { a: Int } type X { a: Int } type Y implements I { a: Int }",
        "{ i { ... on X { a } } }",
    ),
    // Two interfaces that had one object type in common.
    (
        "breaking: type _ does not implement interface _ any more",
        "type Query { i: I } interface I { a: Int } interface J { a: Int } type X implements I & J { a: Int } type Y implements I { a: Int }",
        "type Query { i: I } interface I { a: Int } interface J { a: Int } type X implements I { a: Int } type Y implements I { a: Int }",
        "{ i { ... on J { a } } }",
    ),
    ("breaking: field _ is gone", "type Query { a: Int b: Int }", "type Query { b: Int }", "{ a }"),
    ("breaking: field _ is of type _, and was of type _", "type Query { a: Int! }", "type Query { a: Int }", "{ a }"),
    ("breaking: field _ is of type _, and was of type _", "type Query { a: [Int!] }", "type Query { a: [Int] }", "{ a }"),
    ("breaking: field _ is of type _, and was of type _", "type Query { a: Int }", "type Query { a: [Int] }", "{ a }"),
    ("breaking: field _ is of type _, and was of type _", "type Query { a: Int }", "type Query { a: Float }", "{ a }"),
    (
        "breaking: field _ is of type _, and was of type _",
        "type Query { i: I } interface I { a: Int } type X implements I { a: Int } type Y implements I { a: Int }",
        "type Query { i: X } interface I { a: Int } type X implements I { a: Int } type Y implements I { a: Int }",
        "{ i { ... on Y { a } } }",
    ),
    ("breaking: argument _ is gone", "type Query { f(a: Int): Int }", "type Query { f: Int }", "{ f(a: 1) }"),
    ("breaking: argument _ is gone", "type Query { f: Int } directive @d(a: Int) on FIELD", "type Query { f: Int } directive @d on FIELD", "{ f @d(a: 1) }"),
    ("breaking: argument _ is of type _, and was of type _", "type Query { f(a: Int): Int }", "type Query { f(a: Int!): Int }", "{ f }"),
    // What can be left out has a default, and null is no value of it.
    ("breaking: argument _ is of type _, and was of type _", "type Query { f(a: Int): Int }", "type Query { f(a: Int! = 1): Int }", "{ f(a: null) }"),
    ("breaking: argument _ is of type _, and was of type _", "type Query { f(a: [Int]): Int }", "type Query { f(a: [Int!]): Int }", "{ f(a: [1, null]) }"),
    // A literal would do for the other type, and a variable does not.
    ("breaking: argument _ is of type _, and was of type _", "type Query { f(a: Int): Int }", "type Query { f(a: Float): Int }", "query ($a: Int) { f(a: $a) }"),
    ("breaking: argument _ is of type _, and was of type _", "type Query { f(a: Int): Int }", "type Query { f(a: [Int]): Int }", "query ($a: Int) { f(a: $a) }"),
    (
        "breaking: argument _ is of type _, and was of type _",
        "type Query { f: Int } directive @d(a: Int) on QUERY",
        "type Query { f: Int } directive @d(a: Int!) on QUERY",
        "query @d(a: null) { f }",
    ),
    ("breaking: argument _ has to be given, and was _ where it was not", "type Query { f(a: Int! = 1): Int }", "type Query { f(a: Int!): Int }", "{ f }"),
    // It is given, and can turn out to have no value.
    ("breaking: argument _ has to be given, and was _ where it was not", "type Query { f(a: Int! = 1): Int }", "type Query { f(a: Int!): Int }", "query ($a: Int) { f(a: $a) }"),
    (
        "breaking: argument _ has to be given, and was _ where it was not",
        "type Query { f: Int } directive @d(a: Int! = 1) on FIELD",
        "type Query { f: Int } directive @d(a: Int!) on FIELD",
        "{ f @d }",
    ),
    ("breaking: argument _ is new, and has to be given", "type Query { f: Int }", "type Query { f(a: Int!): Int }", "{ f }"),
    ("breaking: argument _ is new, and has to be given", "type Query { f: Int } directive @d on FIELD", "type Query { f: Int } directive @d(a: Int!) on FIELD", "{ f @d }"),
    ("breaking: input field _ is gone", "type Query { f(p: P): Int } input P { a: Int b: Int }", "type Query { f(p: P): Int } input P { b: Int }", "{ f(p: { a: 1 }) }"),
    (
        "breaking: input field _ is of type _, and was of type _",
        "type Query { f(p: P): Int } input P { a: Int b: Int }",
        "type Query { f(p: P): Int } input P { a: Int! b: Int }",
        "{ f(p: { b: 1 }) }",
    ),
    (
        "breaking: input field _ is of type _, and was of type _",
        "type Query { f(p: P): Int } input P { a: Int }",
        "type Query { f(p: P): Int } input P { a: ID }",
        "query ($a: Int) { f(p: { a: $a }) }",
    ),
    (
        "breaking: input field _ has to be given, and was _ where it was not",
        "type Query { f(p: P): Int } input P { a: Int! = 1 }",
        "type Query { f(p: P): Int } input P { a: Int! }",
        "{ f(p: {}) }",
    ),
    ("breaking: input field _ is new, and has to be given", "type Query { f(p: P): Int } input P { b: Int }", "type Query { f(p: P): Int } input P { a: Int! b: Int }", "{ f(p: { b: 1 }) }"),
    // The default of a variable is a value as any other.
    ("breaking: value _ is gone", "type Query { f(e: E): Int } enum E { A B }", "type Query { f(e: E): Int } enum E { A }", "query ($e: E = B) { f(e: $e) }"),
    ("breaking: value _ is gone", "type Query { f(p: P): Int } input P { e: [E] } enum E { A B }", "type Query { f(p: P): Int } input P { e: [E] } enum E { A }", "{ f(p: { e: [A, B] }) }"),
    (
        "breaking: input object _ is given exactly one field, and was given any number",
        "type Query { f(p: P): Int } input P { a: Int b: Int }",
        "type Query { f(p: P): Int } input P @oneOf { a: Int b: Int }",
        "{ f(p: { a: 1, b: 2 }) }",
    ),
    (
        "breaking: input object _ is given exactly one field, and was given any number",
        "type Query { f(p: P): Int } input P { a: Int }",
        "type Query { f(p: P): Int } input P @oneOf { a: Int }",
        "query ($a: Int) { f(p: { a: $a }) }",
    ),
    ("breaking: directive _ is gone", "type Query { f: Int } directive @d on FIELD", "type Query { f: Int }", "{ f @d }"),
    (
        "breaking: directive _ cannot be applied to _ any more",
        "type Query { f: Int } directive @d on FIELD | VARIABLE_DEFINITION",
        "type Query { f: Int } directive @d on FIELD",
        "query ($c: Boolean! @d) { f @skip(if: $c) }",
    ),
    (
        "breaking: directive _ cannot be applied to _ any more",
        "type Query { f: Int } directive @d on FIELD | FRAGMENT_SPREAD",
        "type Query { f: Int } directive @d on FIELD",
        "{ ...F @d } fragment F on Query { f }",
    ),
    (
        "breaking: directive _ cannot be repeated any more",
        "type Query { f: Int } directive @d(a: Int) repeatable on FIELD",
        "type Query { f: Int } directive @d(a: Int) on FIELD",
        "{ f @d(a: 1) @d(a: 2) }",
    ),
];

/// Every kind of change that is said to break breaks the operation that is written for it here,
/// and that operation is known to have to do with the change.
#[test]
fn every_kind_of_change_that_breaks() {
    for (expected, first, second, text) in WITNESSES {
        let first = First::new(read(first));
        let pair = first.then(read(second));
        let case = format!("{}\n\n{}\n\n{text}", first.schema, pair.second);
        let change = pair.changes.iter().find(|change| kind(change) == expected);
        let change = change.unwrap_or_else(|| panic!("no change is `{expected}`: {:#?}\n{case}", pair.changes));
        let (set, outcome) = pair.outcome(text).unwrap_or_else(|| panic!("the operation is not valid for the first schema:\n{case}"));
        assert!(!matches!(outcome, Outcome::Valid(_)), "the operation is not broken:\n{case}");
        assert!(Touched::by(&first.schema, set.operation(None).unwrap()).is(change), "the operation has nothing to do with the change:\n{case}");
    }
}

/// What is said to do more than an operation can tell: a schema, another one, and the change.
///
/// Whether anything leads to a type is not asked, so that what becomes of one that is out of
/// reach counts like the rest. A type of another kind is another type, whatever is made of it.
/// And the default that an interface has for an argument is looked at as that of an object type,
/// which is the one that counts.
const STRICT: [(&str, &str, &str); 10] = [
    ("type Query { a: Int } type Lost { a: Int }", "type Query { a: Int } type Lost { b: Int }", "breaking: field `Lost.a` is gone"),
    ("type Query { a: Int } type Lost { a: Int }", "type Query { a: Int }", "breaking: type `Lost` is gone"),
    ("type Query { a: Int } input P { a: Int } directive @d(p: P) on OBJECT", "type Query { a: Int } input P { b: Int } directive @d(p: P) on OBJECT", "breaking: input field `P.a` is gone"),
    ("type Query { a: Int } directive @d on FIELD | SUBSCRIPTION", "type Query { a: Int } directive @d on FIELD", "breaking: directive `@d` cannot be applied to SUBSCRIPTION any more"),
    ("type Query { f(e: E): Int } enum E { A }", "type Query { f(e: E): Int } scalar E", "breaking: `E` is a scalar, and was an enum"),
    ("type Query { f(p: P): Int } input P { a: Int }", "type Query { f(p: P): Int } scalar P", "breaking: `P` is a scalar, and was an input object"),
    ("type Query { x: X } type X { a: Int } union U = X", "type Query { x: X } type X implements U { a: Int } interface U { a: Int }", "breaking: `U` is an interface, and was a union"),
    (
        "type Query { f(p: P): Int } input P { a: Int! }",
        "type Query { f(p: P): Int } input P @oneOf { a: Int }",
        "breaking: input object `P` is given exactly one field, and was given any number",
    ),
    (
        "type Query { a: Int } directive @d(a: Int) on VARIABLE_DEFINITION",
        "type Query { a: Int } directive @d(a: Float) on VARIABLE_DEFINITION",
        "breaking: argument `@d(a:)` is of type `Float`, and was of type `Int`",
    ),
    (
        "type Query { i: I } interface I { f(a: Int = 1): Int } type X implements I { f(a: Int = 1): Int }",
        "type Query { i: I } interface I { f(a: Int = 2): Int } type X implements I { f(a: Int = 1): Int }",
        "dangerous: argument `I.f(a:)` is `2` where it is not given, and was `1`",
    ),
];

/// Nothing that an operation can use of the first schema is refused by the second or planned
/// otherwise, and still there is a change that is not safe.
#[test]
fn changes_that_no_operation_can_tell() {
    for (one, other, expected) in STRICT {
        let first = First::new(read(one));
        let pair = first.then(read(other));
        assert!(pair.changes.iter().any(|change| change.to_string() == expected), "{one}\n{other}\n{:#?}", pair.changes);
        let running = Running::new(&pair.second, &first.schema);
        for asked in &first.catalogue {
            let Some((set, Outcome::Valid(other))) = pair.outcome(&asked.text) else { panic!("{expected}, and this is broken: {}", asked.text) };
            // One in which a variable is given no value and needs one is not answered by either.
            match alike((&first.running, &set), (&running, &other), "{}", 0) {
                Alike::Yes | Alike::Unknown => {}
                Alike::Refused(errors) => panic!("{expected}, and the variables of this are refused: {}\n{errors}", asked.text),
                Alike::No(different) => panic!("{expected}, and {different}: {}", asked.text),
            }
        }
    }
}

/// The first case that is passed over: a field that becomes non-null is said to be safe, and an
/// operation that selects it under one key with a field that may be null is refused from then on.
/// That may be a field of another object type, the same field of the interface, or the field that
/// another interface has.
#[test]
fn a_field_that_becomes_non_null_beside_one_that_does_not() {
    let types = |a: &str| {
        format!(
            "type Query {{ i: I u: U }} interface I {{ n: [String] }} interface J {{ n: {a} }} union U = A | B
            type A implements I & J {{ n: {a} }} type B implements I {{ n: [String] }}"
        )
    };
    let first = First::new(read(&types("[String]")));
    for stricter in ["[String]!", "[String!]"] {
        let pair = first.then(read(&types(stricter)));
        let changes: Vec<String> = pair.changes.iter().map(Change::to_string).collect();
        assert_eq!(changes, ["J.n", "A.n"].map(|at| format!("safe: field `{at}` is of type `{stricter}`, and was of type `[String]`")));
        for text in ["{ u { ... on A { n } ... on B { n } } }", "{ i { ... on A { n } n } }", "{ u { ... on J { n } ... on I { n } } }"] {
            let Some((_, Outcome::Refused(errors))) = pair.outcome(text) else { panic!("this is not refused: {text}") };
            let message = format!("the fields under `n` cannot be merged: one is of type `{stricter}`, and this one of type `[String]`");
            assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), [message]);
            assert_eq!(pair.passed_over(&errors), Some(PASSED_OVER[0]));
        }
        // By itself, or under another key, it is selected as before.
        for text in ["{ u { ... on A { n } } }", "{ i { n } }", "{ u { ... on A { n } ... on B { other: n } } }"] {
            assert!(matches!(pair.outcome(text), Some((_, Outcome::Valid(_)))), "{text}");
        }
    }
}

/// The second case: a variable can be of any type that can be given, if it stands inside a value
/// of a custom scalar. So a client can give a value of an enum that the schema never asks for, in
/// the operation or with the request, and that the value is gone is said to be safe.
#[test]
fn a_value_that_is_given_inside_a_custom_scalar() {
    let first = First::new(read("type Query { e: E f(v: Any): Int } scalar Any enum E { A B }"));
    let pair = first.then(read("type Query { e: E f(v: Any): Int } scalar Any enum E { A }"));
    assert_eq!(pair.changes.iter().map(Change::to_string).collect::<Vec<_>>(), ["safe: value `E.B` is gone"]);
    let Some((_, Outcome::Refused(errors))) = pair.outcome("query ($e: E = B) { f(v: { it: $e }) }") else { panic!("it is refused") };
    assert_eq!(pair.passed_over(&errors), Some(PASSED_OVER[1]));

    let Some((set, Outcome::Valid(other))) = pair.outcome("query ($e: E) { f(v: { it: $e }) }") else { panic!("it is valid for both") };
    let running = Running::new(&pair.second, &first.schema);
    let run = |variables: &str| alike((&first.running, &set), (&running, &other), variables, 0);
    assert!(matches!(run(r#"{"e": "A"}"#), Alike::Yes));
    let Alike::Refused(errors) = run(r#"{"e": "B"}"#) else { panic!("the value is refused") };
    assert_eq!(pair.passed_over(&errors), Some(PASSED_OVER[1]));
}

/// The third case: a subscription selects one field at its root. A fragment there has none if it
/// is on a type that the root is not of, and has its fields once the root is, which is said to be
/// dangerous.
#[test]
fn a_fragment_that_applies_to_the_root_of_a_subscription() {
    let types = |implements: &str, members: &str| {
        format!(
            "schema {{ query: Q subscription: S }} type Q {{ a: Int }} type S implements {implements} {{ a: Int b: Int }} union U = {members}
            interface I {{ a: Int }} interface J {{ b: Int }} type X implements I & J {{ a: Int b: Int }}"
        )
    };
    let first = First::new(read(&types("I", "X")));
    for (second, expected, text) in [
        (types("I & J", "X"), "dangerous: type `S` implements interface `J` now", "subscription { a ... on I { ... on J { b } } }"),
        (types("I", "X | S"), "dangerous: type `S` is in union `U` now", "subscription { a ... on I { ... on U { __typename } } }"),
    ] {
        let pair = first.then(read(&second));
        assert_eq!(pair.changes.iter().map(Change::to_string).collect::<Vec<_>>(), [expected]);
        let Some((_, Outcome::Refused(errors))) = pair.outcome(text) else { panic!("this is not refused: {text}") };
        assert_eq!(pair.passed_over(&errors), Some(PASSED_OVER[2]));
    }
}

/// Two runs are told apart by what the fields are asked for and given, and a run that is not
/// different in this is the same.
#[test]
fn what_a_run_is_told_by() {
    let of = |f: &str| {
        format!(
            "type Query {{ i: [I] f(a: Int = 1, p: P = {{}}): E }} interface I {{ f(a: Int = 1): Int }} type X implements I {{ f(a: Int = {f}): Int }} input P {{ x: Int = 1 }} enum E {{ A B }}"
        )
    };
    let first = First::new(read(&of("1")));
    let text = "query ($a: Int) { f a: f(a: $a, p: { x: 2 }) i { f __typename } }";
    for (second, same) in [
        (of("1"), true),
        // A default of an argument, of an input field that is left out, and of the object type
        // that is answered with.
        (of("1").replacen("a: Int = 1", "a: Int = 3", 1), false),
        (of("1").replace("x: Int = 1", "x: Int = 3"), false),
        (of("2"), false),
        // An argument and an input field that the first does not have.
        (of("1").replace("p: P", "b: Int = 1, p: P"), true),
        (of("1").replace("x: Int", "y: Int = 1 x: Int"), true),
        // A type that is null less often, and everything in another order.
        (of("1").replace("i: [I]", "i: [I!]!"), true),
        (
            "enum E { B A } input P { x: Int = 1 } type X implements I { f(a: Int = 1): Int } type Query { f(p: P = {}, a: Int = 1): E i: [I] } interface I { f(a: Int = 1): Int }"
                .to_owned(),
            true,
        ),
    ] {
        let pair = first.then(read(&second));
        let Some((set, Outcome::Valid(other))) = pair.outcome(text) else { panic!("it is valid for both") };
        let running = Running::new(&pair.second, &first.schema);
        for variables in ["{}", "{\"a\": 5}"] {
            match alike((&first.running, &set), (&running, &other), variables, 0) {
                Alike::Yes => assert!(same, "nothing is told of {second}"),
                Alike::No(different) => assert!(!same, "{different}, for {second}"),
                Alike::Unknown | Alike::Refused(_) => panic!("both answer it"),
            }
        }
    }
}
