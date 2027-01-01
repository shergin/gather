//! No text makes reading a schema panic, loop or misreport. Whatever the text is, it comes
//! back as a schema that prints and reads back, or as errors that point into the text.

mod common;

use std::panic::catch_unwind;
use std::sync::mpsc;
use std::time::Duration;

use common::*;
use manifold_schema::*;
use manifold_syntax::Location;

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

/// How many texts were read, and how many were refused.
#[derive(Default)]
struct Outcomes {
    read: u64,
    refused: u64,
    /// Refused for what the schema is, and not for how the text is written.
    invalid: u64,
}

/// What came of a text.
enum Outcome {
    Read,
    Unreadable,
    Invalid,
}

impl Outcomes {
    /// Checks what comes of `text`. A failure shows `whence` and the text.
    #[track_caller]
    fn check(&mut self, text: &str, whence: &str) {
        match catch_unwind(|| holds(text)) {
            Ok(Outcome::Read) => self.read += 1,
            Ok(Outcome::Unreadable) => self.refused += 1,
            Ok(Outcome::Invalid) => {
                self.refused += 1;
                self.invalid += 1;
            }
            Err(_) => panic!("{whence} does not hold, as said above\n{text:?}\n{text}"),
        }
    }

    /// The texts were of every kind, so that no part of the check stood idle.
    #[track_caller]
    fn every_kind(&self, at_least: u64) {
        if !cfg!(miri) {
            let Outcomes { read, refused, invalid } = *self;
            assert!(read >= at_least && invalid >= at_least && refused > invalid, "{read} read, {refused} refused, {invalid} of them as invalid");
        }
    }
}

/// Reads `text`, checks what comes of it, and says what that is.
#[track_caller]
fn holds(text: &str) -> Outcome {
    match text.parse::<Schema>() {
        Ok(schema) => {
            let printed = schema.to_string();
            let again = read(&printed);
            assert_eq!(again.to_string(), printed);
            assert_eq!(dump(&again), dump(&schema), "printed:\n{printed}");
            Outcome::Read
        }
        Err(errors) => {
            point_into(&errors, &[text]);
            match text.parse::<manifold_syntax::Document>() {
                Ok(_) => Outcome::Invalid,
                Err(error) => {
                    assert_eq!(errors.len(), 1, "a text that is not a document has one error");
                    assert_eq!((errors[0].message(), errors[0].span()), (error.message(), Some(error.span())));
                    Outcome::Unreadable
                }
            }
        }
    }
}

/// There is an error, and each says something, about a place that is in one of `texts` if it
/// is about a place at all.
#[track_caller]
fn point_into(errors: &ErrorList, texts: &[&str]) {
    assert!(!errors.is_empty());
    assert_eq!(errors.to_string().lines().count(), errors.iter().map(|error| error.message().lines().count()).sum::<usize>());
    for error in errors {
        assert!(!error.message().trim().is_empty());
        assert_eq!(error.span().is_some(), error.location().is_some());
        assert_eq!(error.span().is_some(), error.document().is_some());
        let shown = error.to_string();
        assert!(shown.starts_with(error.message()));
        let (Some(span), Some(location), Some(document)) = (error.span(), error.location(), error.document()) else {
            assert_eq!(shown, error.message());
            continue;
        };
        let text = texts[document];
        let (start, end) = (span.start as usize, span.end as usize);
        assert!(start <= end && end <= text.len(), "{start}..{end} is not in a text of {} bytes: {error}", text.len());
        assert!(text.is_char_boundary(start) && text.is_char_boundary(end), "{start}..{end} cuts a character: {error}");
        assert_eq!(location, Location::of(text, span.start), "{error}");
        assert_eq!(shown, format!("{}, at line {}, column {}", error.message(), location.line, location.column));
    }
}

/// `text` is refused, and its errors point into it. Returns their messages.
#[track_caller]
fn refused(text: &str) -> Vec<String> {
    let errors = text.parse::<Schema>().expect_err("the text is not a valid schema");
    point_into(&errors, &[text]);
    errors.iter().map(|error| error.message().to_owned()).collect()
}

/// Runs `work` on a thread with a stack of the size that a thread gets if it asks for no
/// other, and fails if it does not end. The wait is far longer than any of this takes, so how
/// fast the machine is changes nothing.
#[track_caller]
fn ends<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    const DEFAULT_STACK: usize = 2 * 1024 * 1024;
    let (sender, receiver) = mpsc::channel();
    let thread = std::thread::Builder::new().stack_size(DEFAULT_STACK).spawn(move || {
        let _ = sender.send(work());
    });
    let thread = thread.expect("a thread");
    match receiver.recv_timeout(Duration::from_secs(if cfg!(miri) { 3_600 } else { 20 })) {
        Ok(result) => {
            thread.join().expect("the work ended");
            result
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("this does not end"),
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("this panics, as said above"),
    }
}

// ---- Mutations --------------------------------------------------------------------------

/// Characters that mean something to the lexer, or that are easy to get wrong.
const STRESS: [char; 36] = [
    '"', '"', '"', '\\', '{', '}', '{', '}', '[', ']', '(', ')', '#', '.', '$', '@', '!', '-', '|', '&', ':', '=', ',', '0', '7', 'e', 'u', '_', ' ', '\n', '\r', '\u{feff}', '\0', 'é',
    '字', '😀',
];

/// Tokens that mean something somewhere in a type system.
const TOKENS: [&str; 48] = [
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "!",
    "!",
    ":",
    "=",
    "@",
    "|",
    "&",
    "null",
    "true",
    "0",
    "-1.5",
    "\"\"",
    "\"\"\"b\"\"\"",
    "[]",
    "{}",
    "extend",
    "type",
    "interface",
    "union",
    "enum",
    "input",
    "scalar",
    "schema",
    "directive",
    "implements",
    "repeatable",
    "on",
    "query",
    "mutation",
    "Query",
    "Mutation",
    "Int",
    "String",
    "ID",
    "__Type",
    "__TypeKind",
    "@deprecated",
    "@oneOf",
    "@skip",
    "SCALAR",
    "OBJECT",
    "FIELD_DEFINITION",
];

/// Deletes, inserts, replaces, repeats or swaps at one random place of `items`. What is put
/// in comes from `new`.
fn mutate<T: Clone>(items: &mut Vec<T>, random: &mut Random, new: impl Fn(&mut Random) -> T) {
    let at = random.below(items.len() + 1);
    let run = at..(at + random.pick(&[1, 1, 1, 2, 3, 8])).min(items.len());
    match random.below(6) {
        0 => {
            items.drain(run);
        }
        1 => items.insert(at, new(random)),
        2 => {
            items.splice(run, [new(random)]);
        }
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
            if let (Some(one), other) = (at.checked_sub(1), random.below(items.len().max(1))) {
                items.swap(one, other);
            }
        }
    }
}

/// Puts a copy of one of `tokens` where another of the same shape stands: a name for a name, a
/// number for a number. What comes of it is a document most of the time, and often not a valid
/// schema.
fn exchange<T: Copy + AsRef<str>>(tokens: &mut [T], random: &mut Random) {
    let shape = |token: T| match token.as_ref().chars().next() {
        Some('_' | 'a'..='z' | 'A'..='Z') => 'n',
        Some('-' | '0'..='9') => '0',
        Some(c) => c,
        None => ' ',
    };
    let at = random.below(tokens.len());
    let alike: Vec<T> = tokens.iter().copied().filter(|&token| shape(token) == shape(tokens[at])).collect();
    tokens[at] = random.pick(&alike);
}

/// Generated texts, with one to three characters changed.
#[test]
fn characters_of_generated_texts() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_500, 40_000) {
        let text: Vec<char> = generate(seed).text.chars().collect();
        let mut random = Random::new(!seed);
        for round in 0..3 {
            let mut changed = text.clone();
            for _ in 0..=round {
                mutate(&mut changed, &mut random, |random| random.pick(&STRESS));
            }
            outcomes.check(&String::from_iter(changed), &format!("change {round} of the characters of seed {seed}"));
        }
    }
    outcomes.every_kind(100);
}

/// Generated texts, with one to three tokens changed: exchanged for others of the same shape,
/// or deleted, inserted, repeated and moved.
#[test]
fn tokens_of_generated_texts() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_500, 20_000) {
        let definitions = generate(seed).definitions;
        let tokens: Vec<&str> = definitions.iter().flat_map(|definition| &definition.tokens).map(String::as_str).collect();
        let mut random = Random::new(!seed);
        for round in 0..4 {
            let mut changed = tokens.clone();
            match round {
                0..3 => (0..=round).for_each(|_| exchange(&mut changed, &mut random)),
                _ => mutate(&mut changed, &mut random, |random| if random.maybe() { random.pick(&TOKENS) } else { random.pick(&tokens) }),
            }
            let changed: Vec<String> = changed.into_iter().map(str::to_owned).collect();
            outcomes.check(&space(&changed, &mut random), &format!("change {round} of the tokens of seed {seed}"));
        }
    }
    outcomes.every_kind(100);
}

/// Generated texts, with whole definitions deleted, repeated, moved, and taken from another
/// schema.
#[test]
fn definitions_of_generated_texts() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(1_500, 40_000) {
        let mut definitions = generate(seed).definitions;
        let others = generate(!seed).definitions;
        let mut random = Random::new(!seed);
        for _ in 0..1 + random.below(2) {
            mutate(&mut definitions, &mut random, |random| others[random.below(others.len())].clone());
        }
        outcomes.check(&space(&tokens(&definitions), &mut random), &format!("the changed definitions of seed {seed}"));
    }
    let Outcomes { read, invalid, .. } = outcomes;
    assert!(cfg!(miri) || read >= 50 && invalid >= 50, "{read} read, {invalid} invalid");
}

/// The text that uses the whole language, with one to three characters changed.
#[test]
fn characters_of_the_whole_language() {
    let text: Vec<char> = WHOLE.chars().collect();
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(3_000, 60_000) {
        let mut random = Random::new(seed);
        let mut changed = text.clone();
        for _ in 0..1 + random.below(3) {
            mutate(&mut changed, &mut random, |random| random.pick(&STRESS));
        }
        outcomes.check(&String::from_iter(changed), &format!("the whole language changed by seed {seed}"));
    }
    outcomes.every_kind(100);
}

/// The text that uses the whole language, with words exchanged for other words of it.
#[test]
fn words_of_the_whole_language() {
    let words: Vec<&str> = WHOLE.split(' ').collect();
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(3_000, 60_000) {
        let mut random = Random::new(seed);
        let mut changed = words.clone();
        for _ in 0..1 + random.below(3) {
            match random.once_in(4) {
                true => mutate(&mut changed, &mut random, |random| random.pick(&TOKENS)),
                false => exchange(&mut changed, &mut random),
            }
        }
        outcomes.check(&changed.join(" "), &format!("the words of the whole language changed by seed {seed}"));
    }
    outcomes.every_kind(100);
}

/// Texts that end too early, wherever they end.
#[test]
fn every_prefix_of_the_whole_language() {
    let step = if cfg!(miri) { 500 } else { 1 };
    let mut outcomes = Outcomes::default();
    for (end, _) in WHOLE.char_indices().step_by(step) {
        outcomes.check(&WHOLE[..end], &format!("the first {end} bytes of the whole language"));
    }
    outcomes.every_kind(5);
}

// ---- Definitions that are missing -------------------------------------------------------

/// A valid schema without one of its definitions is a schema or has errors. Without a type
/// that is used, each missing type is reported once.
#[test]
fn definitions_removed_one_at_a_time() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(300, 4_000) {
        let definitions = generate(seed).definitions;
        for at in 0..definitions.len() {
            let mut rest = definitions.clone();
            rest.remove(at);
            let text = space(&tokens(&rest), &mut Random::new(seed));
            outcomes.check(&text, &format!("the text of seed {seed} without definition {at}"));
            if let Err(errors) = text.parse::<Schema>() {
                let mut missing: Vec<&str> = errors.iter().map(Error::message).filter(|message| message.starts_with("type `") && message.ends_with("` is not defined")).collect();
                let all = missing.len();
                missing.sort_unstable();
                missing.dedup();
                assert_eq!(missing.len(), all, "a missing type is reported twice: {errors}\n{text}");
            }
        }
    }
    let Outcomes { read, invalid, .. } = outcomes;
    assert!(cfg!(miri) || read >= 100 && invalid >= 100, "{read} read, {invalid} invalid");
}

/// A type that is missing is named in an error wherever it is used.
#[test]
fn a_missing_type_in_every_place() {
    for text in [
        "type Query { a: Missing }",
        "type Query { a(b: [Missing!] = [1]): Int }",
        "type Query implements Missing { a: Int }",
        "type Query { a: Int } union U = Missing | Query",
        "type Query { a: Int } input I { a: Missing! = {b: 1} }",
        "type Query { a: Int } directive @d(a: Missing = X) on FIELD",
        "schema { query: Missing }",
        "schema { query: Query mutation: Missing } type Query { a: Int }",
    ] {
        assert_eq!(refused(text), ["type `Missing` is not defined"], "{text}");
    }
    let errors = "type Query { a: Int } extend type Missing { a: Int }".parse::<Schema>().expect_err("the type is missing");
    assert!(errors.iter().any(|error| error.message().contains("`Missing`")), "{errors}");
}

/// An error in one of several documents names that document, and points into it.
#[test]
fn errors_in_several_documents() {
    let texts = ["type Query { a: Int }", "type A { a: Int }", "\"é\"\n\n  type A { a: Missing }", "\"字\" type B { a: Absent }"];
    let mut builder = Schema::builder();
    for text in texts {
        builder.document(&text.parse().expect("the text is a document"));
    }
    let errors = builder.build().expect_err("a type is defined twice, and another never");
    point_into(&errors, &texts);
    let mut documents: Vec<Option<usize>> = errors.iter().map(Error::document).collect();
    documents.sort_unstable();
    documents.dedup();
    assert_eq!(documents, [Some(2), Some(3)], "{errors}");
}

// ---- Large and deep schemas -------------------------------------------------------------

/// How many types a large schema has.
const MANY: usize = if cfg!(miri) { 20 } else { 2_000 };

/// Two thousand types that refer to each other in circles, all of one interface and in one
/// union, are read, printed and read again. One missing type among them is one error.
#[test]
fn many_types_that_refer_to_each_other() {
    ends(|| {
        let mut text = String::from("type Query { all: [Any!] node: Node } interface Node { id: ID next: Node }\n");
        for number in 0..MANY {
            let (next, far, back) = ((number + 1) % MANY, (number * 7 + 3) % MANY, MANY - 1 - number);
            text.push_str(&format!("type T{number} implements Node {{ id: ID! next: T{next} far(in: I{far}): [T{far}!] back: T{back} any: Any }}\n"));
            text.push_str(&format!("input I{number} {{ next: I{next} many: [I{far}!]! back: I{back} }}\n"));
        }
        let members: Vec<String> = (0..MANY).map(|number| format!("T{number}")).collect();
        text.push_str(&format!("union Any = {}", members.join(" | ")));
        let schema = read(&text);
        assert_eq!(schema.type_named("Node").unwrap().possible_types().len(), MANY);
        assert_eq!(schema.type_named("Any").unwrap().possible_types().len(), MANY);
        assert!(matches!(holds(&text), Outcome::Read));

        let without = text.replace("type T7 ", "type Other ");
        assert_eq!(refused(&without), ["type `T7` is not defined"]);
    });
}

/// Two thousand input objects that each need the next one: they have values if the last needs
/// nothing, and none has a value if the last needs the first.
#[test]
fn a_long_chain_of_input_objects() {
    ends(|| {
        let chain = |last: &str| {
            let mut text = String::from("type Query { a(b: I0): Int }\n");
            for number in 0..MANY - 1 {
                text.push_str(&format!("input I{number} {{ next: I{}! }}\n", number + 1));
            }
            text + &format!("input I{} {{ {last} }}", MANY - 1)
        };
        assert!(matches!(holds(&chain("end: Int")), Outcome::Read));
        assert_eq!(refused(&chain("first: I0!")).len(), MANY);
    });
}

/// Input objects whose defaults lead to the next one along two ways each are refused in no
/// more than a moment, though there are more ways through all of them than can be walked.
#[test]
fn defaults_that_fan_out() {
    let levels: usize = if cfg!(miri) { 4 } else { 64 };
    let mut text = String::from("type Query { a: Int }\n");
    for number in 0..levels {
        text.push_str(&format!("input I{number} {{ a: I{next} = {{}} b: I{next} = {{}} }}\n", next = number + 1));
    }
    text.push_str(&format!("input I{levels} {{ end: Int }}"));
    // A default of the last type but `n` is made of 2^(n + 1) - 1 values: too many for all but
    // the last 16.
    let errors = ends(move || text.parse::<Schema>().map_or_else(|errors| errors.iter().map(|error| error.message().to_owned()).collect(), |_| Vec::new()));
    assert_eq!(errors.len(), 2 * levels.saturating_sub(16));
    assert!(errors.iter().all(|error| error.contains("is made of more than 65536 values")), "{errors:?}");
}

/// `open` and `close` around `inside` as many times as given.
fn nested(open: &str, inside: &str, close: &str, times: usize) -> String {
    format!("{}{inside}{}", open.repeat(times), close.repeat(times))
}

/// A type with as many list wrappers as a type may have is kept, non-null at every level or at
/// none, and one wrapper more is refused.
#[test]
fn the_deepest_types() {
    let most = usize::from(TypeRef::MAX_DEPTH);
    for close in ["]", "]!"] {
        let text = |depth| format!("type Query {{ a(b: {ty} = 1): {ty} }}", ty = nested("[", "Int", close, depth));
        let whole = text(most);
        ends(move || assert!(matches!(holds(&whole), Outcome::Read)));
        assert_eq!(refused(&text(most + 1)).len(), 1);
        assert_eq!(refused(&text(most + 10_000)).len(), 1);
    }
}

/// `text_of(n)` has a value that nests `n` levels. The deepest value there may be is read,
/// printed and read again, and a deeper one is refused.
#[track_caller]
fn deepest_value(text_of: fn(usize) -> String) {
    ends(move || {
        assert!(matches!(holds(&text_of(Value::MAX_DEPTH)), Outcome::Read));
        for more in [1, 2, 10_000] {
            assert_eq!(refused(&text_of(Value::MAX_DEPTH + more)).len(), 1);
        }
    });
}

/// Lists in lists, as a default and as the argument of a directive.
#[test]
fn the_deepest_lists() {
    deepest_value(|depth| format!("scalar Any type Query {{ a(b: Any = {}): Int }}", nested("[", "1", "]", depth)));
    deepest_value(|depth| format!("scalar Any directive @d(a: Any) on OBJECT type Query @d(a: {}) {{ a: Int }}", nested("[", "", "]", depth)));
}

/// Objects in objects, for a custom scalar and for an input object that refers to itself.
#[test]
fn the_deepest_objects() {
    deepest_value(|depth| format!("scalar Any type Query {{ a(b: Any = {}): Int }}", nested("{c: ", "1", "}", depth)));
    deepest_value(|depth| format!("input I {{ c: I d: Int }} type Query {{ a(b: I = {}): Int }}", nested("{c: ", "null", "}", depth)));
    deepest_value(|depth| format!("input I {{ c: I d: Int }} input J {{ i: I = {} }} type Query {{ a: Int }}", nested("{c: ", "null", "}", depth)));
}

/// A value deeper than a text may have, said in code, is refused too.
#[test]
fn the_deepest_value_said_in_code() {
    let schema = |depth: usize| {
        let value = (0..depth).fold(Value::Null, |value, _| Value::List(vec![value]));
        let mut builder = Schema::builder();
        builder.define(TypeKind::Scalar, "Any");
        let any = TypeRef::new(builder.named("Any"));
        builder.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT)).argument("b", any).default_value(value);
        builder.build()
    };
    let deepest = schema(Value::MAX_DEPTH).expect("the value is as deep as it may be");
    assert_eq!(dump(&read(&deepest.to_string())), dump(&deepest));
    let errors = schema(Value::MAX_DEPTH + 1).expect_err("the value is too deep");
    assert_eq!(errors.len(), 1);
    assert_eq!((errors[0].span(), errors[0].document()), (None, None));
}
