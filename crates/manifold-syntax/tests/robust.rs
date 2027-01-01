//! No text makes the parser panic or misreport. Whatever the text is, the parser returns: a
//! document that prints and reads back, or an error that points into the text.

mod common;

use std::panic::catch_unwind;

use common::*;
use manifold_syntax::*;

/// How many cases a test runs: a few under Miri, `debug` in a debug build, `release` in a
/// release build.
const fn cases(debug: u64, release: u64) -> u64 {
    if cfg!(miri) {
        5
    } else if cfg!(debug_assertions) {
        debug
    } else {
        release
    }
}

/// Characters that mean something to the lexer, or that are easy to get wrong.
const STRESS: [char; 40] = [
    '"', '"', '"', '\\', '\\', '{', '}', '{', '}', '[', ']', '(', ')', '#', '.', '$', '@', '!', '-', '+', '|', '&', ':', '=', ',', '0', '7', 'e', 'E', 'u', 'x', '_', ' ', '\n', '\r',
    '\u{feff}', '\0', 'é', '字', '😀',
];

/// How many texts were read, and how many were refused.
#[derive(Default)]
struct Outcomes {
    read: u64,
    refused: u64,
}

impl Outcomes {
    /// Checks what the parser makes of `text`. A failure shows `whence` and the text.
    #[track_caller]
    fn check(&mut self, text: &str, whence: &str) {
        match catch_unwind(|| holds(text)) {
            Ok(true) => self.read += 1,
            Ok(false) => self.refused += 1,
            Err(_) => panic!("{whence} does not hold, as said above\n{text:?}\n{text}"),
        }
    }

    /// The texts were of both kinds, so that neither half of the check stood idle.
    #[track_caller]
    fn both(&self, at_least: u64) {
        if !cfg!(miri) {
            assert!(self.read >= at_least && self.refused >= at_least, "{} read, {} refused", self.read, self.refused);
        }
    }
}

/// Reads `text`, checks what comes of it, and says whether it is a document.
#[track_caller]
fn holds(text: &str) -> bool {
    match Document::parse(text, Budget::UNLIMITED) {
        Ok(document) => {
            let says = dump(&document);
            let printed = document.to_string();
            let again = read(&printed);
            assert_eq!(dump(&again), says, "printed:\n{printed}");
            assert_eq!(again.to_string(), printed);
            true
        }
        Err(error) => {
            let Span { start, end } = error.span();
            assert!(start <= end && end as usize <= text.len(), "{start}..{end} is not in a text of {} bytes: {error}", text.len());
            assert!(text.is_char_boundary(start as usize) && text.is_char_boundary(end as usize), "{start}..{end} cuts a character: {error}");
            assert_eq!(error.location(), Location::of(text, start), "{error}");
            assert!(!error.message().is_empty());
            match error.kind() {
                ErrorKind::Syntax => {}
                // A generated type may have as many list wrappers as a type can, and one more
                // `[` is too many. Nothing else here comes near a bound on depth.
                ErrorKind::Depth => assert!(text.matches(['[', '{']).count() > 63, "{error}"),
                kind => panic!("there is no budget, and still the error is of kind {kind:?}: {error}"),
            }
            false
        }
    }
}

/// Changes `text` at one random place.
fn mutate(text: &mut Vec<char>, random: &mut Random) {
    let at = random.below(text.len() + 1);
    let run = at..(at + random.pick(&[1, 1, 1, 2, 3, 8])).min(text.len());
    match random.below(5) {
        0 => {
            text.drain(run);
        }
        1 => text.insert(at, random.pick(&STRESS)),
        2 => {
            let c = random.pick(&STRESS);
            text.splice(run, [c]);
        }
        3 => {
            let copy = text[run].to_vec();
            text.splice(at..at, copy);
        }
        _ => {
            let copy = text[run].to_vec();
            let to = random.below(text.len() + 1);
            text.splice(to..to, copy);
        }
    }
}

/// Generated texts with one to four changes.
#[test]
fn mutations_of_generated_texts() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(8_000, 100_000) {
        let text: Vec<char> = generate(seed).text.chars().collect();
        let mut random = Random::new(!seed);
        for round in 0..4 {
            let mut changed = text.clone();
            for _ in 0..=round {
                mutate(&mut changed, &mut random);
            }
            outcomes.check(&String::from_iter(changed), &format!("change {round} of the text of seed {seed}"));
        }
    }
    outcomes.both(1_000);
}

/// The text that uses the whole grammar, with one to three changes.
#[test]
fn mutations_of_the_whole_grammar() {
    let text: Vec<char> = WHOLE.chars().collect();
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(8_000, 100_000) {
        let mut random = Random::new(seed);
        let mut changed = text.clone();
        for _ in 0..1 + random.below(3) {
            mutate(&mut changed, &mut random);
        }
        outcomes.check(&String::from_iter(changed), &format!("the whole grammar changed by seed {seed}"));
    }
    outcomes.both(500);
}

/// Texts that end too early, wherever they end.
#[test]
fn every_prefix() {
    let mut texts: Vec<String> = (0..cases(100, 1_000)).map(|seed| generate(seed).text).collect();
    if cfg!(miri) {
        texts.truncate(1);
    } else {
        texts.push(WHOLE.to_owned());
    }
    let mut outcomes = Outcomes::default();
    for text in texts {
        for (end, _) in text.char_indices() {
            outcomes.check(&text[..end], &format!("the first {end} bytes of a text"));
        }
    }
    outcomes.both(100);
}

/// Tokens of the language in any order, with and without space between them.
#[test]
fn random_tokens() {
    const TOKENS: [&str; 34] = [
        "!",
        "$",
        "&",
        "(",
        ")",
        "...",
        ":",
        "=",
        "@",
        "[",
        "]",
        "{",
        "}",
        "|",
        "{",
        "}",
        "a",
        "b",
        "0",
        "-1",
        "2.5",
        "1e9",
        "\"\"",
        "\"s\"",
        "\"\"\"b\"\"\"",
        "\"\"\"",
        "\"",
        "\\",
        ".",
        "#",
        ",",
        "\n",
        "\u{feff}",
        "é",
    ];
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(40_000, 1_000_000) {
        let mut random = Random::new(seed);
        // Most sequences start like a document, or they would end at the first token.
        let mut text = String::from(random.pick(&["", "{", "{ a", "query (", "type A", "extend ", "directive @a", "schema {", "{ a(b: ", "input A { b: C = "]));
        for _ in 0..random.below(16) {
            if !random.once_in(4) {
                text.push(' ');
            }
            text.push_str(match random.once_in(4) {
                true => random.pick(&KEYWORDS),
                false => random.pick(&TOKENS),
            });
        }
        outcomes.check(&text, &format!("the tokens of seed {seed}"));
    }
    outcomes.both(300);
}

/// Characters in any order.
#[test]
fn random_characters() {
    let mut outcomes = Outcomes::default();
    for seed in 0..cases(20_000, 500_000) {
        let mut random = Random::new(seed);
        let mut text = String::from(random.pick(&["", "{a(b:", "{a(b:\"", "{a(b:\"\\u", "{a(b:\"\"\"", "{a(b:-", "{a(b:1"]));
        for _ in 0..random.below(12) {
            text.push(random.pick(&STRESS));
        }
        text.push_str(random.pick(&["", ")}", "\")}", "\"\"\")}"]));
        outcomes.check(&text, &format!("the characters of seed {seed}"));
    }
    outcomes.both(300);
}

// ---- Depth ------------------------------------------------------------------------------

/// The stack of a thread that asks for no other size.
const DEFAULT_STACK: usize = 2 * 1024 * 1024;

/// `open` and `close` around `inside` as many times as given.
fn nested(open: &str, inside: &str, close: &str, times: usize) -> String {
    format!("{}{inside}{}", open.repeat(times), close.repeat(times))
}

/// `text_of(n)` nests `n` levels. At the most a document may have, it is read and printed on
/// a stack of the default size. One level more is refused as too deep, and so are many more.
#[track_caller]
fn deepest(text_of: fn(usize) -> String) {
    let read_and_print = move || {
        let text = text_of(Document::MAX_DEPTH);
        let document = read(&text);
        let printed = document.to_string();
        assert_eq!(read(&printed).to_string(), printed);
        for more in [1, 2, 10_000] {
            let text = text_of(Document::MAX_DEPTH + more);
            let error = Document::parse(&text, Budget::UNLIMITED).expect_err("it nests too deep");
            assert_eq!(error.kind(), ErrorKind::Depth);
            assert_eq!(error.location(), Location::of(&text, error.span().start));
            assert!(["{", "["].contains(&error.span().text(&text)), "{error}");
        }
    };
    let thread = std::thread::Builder::new().stack_size(DEFAULT_STACK).spawn(read_and_print);
    thread.expect("a thread").join().expect("the deepest document is read and printed");
}

/// Selection sets of fields, one in the other.
#[test]
fn the_deepest_fields() {
    deepest(|depth| nested("{a", "", "}", depth));
}

/// Selection sets of inline fragments, one in the other.
#[test]
fn the_deepest_inline_fragments() {
    deepest(|depth| format!("{{{}}}", nested("...{", "a", "}", depth - 1)));
}

/// List values, one in the other. The selection set around them is a level too.
#[test]
fn the_deepest_lists() {
    deepest(|depth| format!("{{a(b:{})}}", nested("[", "1", "]", depth - 1)));
}

/// Object values, one in the other. The selection set around them is a level too.
#[test]
fn the_deepest_objects() {
    deepest(|depth| format!("{{a(b:{})}}", nested("{c:", "1", "}", depth - 1)));
}

/// Lists in objects, where a constant is wanted, so that nothing is around them.
#[test]
fn the_deepest_constants() {
    deepest(|depth| {
        let value = nested("{c:[", "", "]}", depth / 2);
        let value = if depth % 2 == 1 { format!("[{value}]") } else { value };
        format!("input A {{ b: C = {value} }}")
    });
}

/// Depth is what is open at once: closing a level gives it back.
#[test]
fn levels_that_are_closed_do_not_count() {
    let deep = nested("{a", "", "}", Document::MAX_DEPTH - 1);
    let values = nested("[", "", "]", Document::MAX_DEPTH - 1);
    let text = format!("{{ a {deep} b {deep} c(d: {values}, e: {values}) }} {{ a {deep} }}");
    assert!(holds(&text));
}
