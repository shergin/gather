//! `json::is_json`: whether a text is exactly one well-formed JSON value. It stands between a
//! value that a kernel delivers as text and the response.

mod common;

use common::{Schema, check, pure_fn};
use gather_engine::Ty;
use gather_engine::json::{MAX_DEPTH, is_json, write_json_str};

#[track_caller]
fn good<S: AsRef<str>>(texts: impl IntoIterator<Item = S>) {
    for text in texts {
        assert!(is_json(text.as_ref()), "refused: {:?}", text.as_ref());
    }
}

#[track_caller]
fn bad<S: AsRef<str>>(texts: impl IntoIterator<Item = S>) {
    for text in texts {
        assert!(!is_json(text.as_ref()), "accepted: {:?}", text.as_ref());
    }
}

// ---- Values -----------------------------------------------------------------------------

#[test]
fn every_kind_of_value() {
    good(["null", "true", "false", "0", "-1.5e3", r#""""#, r#""text""#, "[]", "{}", "[null]", r#"{"a":null}"#]);
    good([r#"{"a":[1,"b",true,false,null,{"c":{}}],"":[[],[[]]]}"#]);
    // Well-formed, whatever a reader makes of it.
    good([r#"{"a":1,"a":2}"#]);
}

#[test]
fn nothing_is_not_a_value() {
    bad(["", " ", "\n\t\r ", "\0"]);
}

#[test]
fn words_are_exact() {
    bad(["nul", "nulll", "Null", "NULL", "tru", "truee", "True", "fals", "falsey", "n", "t", "f", "undefined", "NaN", "Infinity", "-Infinity", "hello"]);
    bad(["[nul]", "[truefalse]", "[null", "[t", "nu ll"]);
}

#[test]
fn one_value_and_no_more() {
    bad(["1 2", "null null", "{}{}", "[][]", r#""a""b""#, "{} x", "[],", "1,", ",1", "1]", "{}}", "[]]", "null\0"]);
}

#[test]
fn other_notations_are_not_json() {
    bad(["'a'", "['a']", "{a:1}", "// c\n1", "1 // c", "/**/1", "[1;2]", "(1)", "`a`"]);
}

// ---- Structure --------------------------------------------------------------------------

#[test]
fn commas_and_colons() {
    good(["[1,2]", r#"{"a":1,"b":2}"#]);
    bad(["[1,]", "[,1]", "[,]", "[1,,2]", "[1 2]", "[1:2]", r#"["a":1]"#]);
    bad([r#"{"a":1,}"#, r#"{,"a":1}"#, "{,}", r#"{"a":1,,"b":2}"#, r#"{"a":1 "b":2}"#, r#"{"a":1:"b":2}"#]);
    bad([r#"{"a"}"#, r#"{"a" 1}"#, r#"{"a",1}"#, r#"{"a"::1}"#, r#"{"a":}"#, r#"{:1}"#, r#"{"a":,"b":1}"#, r#"{"a":1,"b"}"#]);
}

#[test]
fn keys_are_strings() {
    bad(["{1:1}", "{null:1}", "{true:1}", "{[]:1}", "{{}:1}", "{a:1}", r#"{"a":1,b:2}"#, r#"{"a\x":1}"#, r#"{"a:1}"#]);
    good([r#"{"":1}"#, r#"{"é\n\u0041":1}"#]);
}

#[test]
fn what_opens_is_closed_by_its_own_kind() {
    bad(["[", "]", "{", "}", "[}", "{]", "[1", "[1,", r#"{"a""#, r#"{"a":"#, r#"{"a":1"#, r#"{"a":1,"#, "[[]", "[{]}", r#"{"a":[}"#, r#"[{"a":1]"#]);
}

// ---- Nesting ----------------------------------------------------------------------------

#[test]
fn nesting_has_a_limit() {
    let arrays = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
    let objects = |depth: usize| r#"{"a":"#.repeat(depth - 1) + "{}" + &"}".repeat(depth - 1);
    let mixed = |pairs: usize| r#"[{"a":"#.repeat(pairs) + "1" + &"}]".repeat(pairs);
    good([arrays(1), arrays(MAX_DEPTH - 1), arrays(MAX_DEPTH), objects(1), objects(MAX_DEPTH - 1), objects(MAX_DEPTH), mixed(MAX_DEPTH / 2)]);
    bad([arrays(MAX_DEPTH + 1), objects(MAX_DEPTH + 1), mixed(MAX_DEPTH / 2 + 1)]);
    // A value that does not nest is as good at the deepest level as anywhere.
    good(["1", "null", r#""a""#, "[]"].map(|inner| "[".repeat(MAX_DEPTH - 1) + inner + &"]".repeat(MAX_DEPTH - 1)));
    good(["[".repeat(MAX_DEPTH) + "1" + &"]".repeat(MAX_DEPTH)]);
}

/// The limit is on depth and not on size, and a text that is all brackets does not use up the
/// stack.
#[test]
fn the_limit_counts_what_is_open() {
    good([format!("[{}[]]", "[[]],".repeat(3 * MAX_DEPTH))]);
    let many = if cfg!(miri) { 1_000 } else { 1_000_000 };
    bad(["[".repeat(many), r#"{"a":"#.repeat(many), "[".repeat(many) + &"]".repeat(many)]);
}

// ---- Numbers ----------------------------------------------------------------------------

const NUMBERS: [&str; 18] =
    ["0", "-0", "7", "10", "1234567890", "-12", "0.0", "0.5", "-0.05", "10.01", "1e1", "1E1", "1e+1", "1E-1", "0e0", "1.5e10", "-0.0E-00", "123456789012345678901234567890"];

const NOT_NUMBERS: [&str; 26] = [
    "-", "+1", "00", "01", "-01", "-00", "007", "1.", ".5", "-.5", "1.e1", "1e", "1e+", "1E-", "1e1.5", "1.2.3", "--1", "1-", "1-2", "0x10", "1_000", "1e5e5", "1f", "0b1", "+", "e1",
];

#[test]
fn numbers() {
    // Alone, where the text ends in the number, and followed by something.
    for inside in [|n: &str| n.to_owned(), |n: &str| format!("[{n}]"), |n: &str| format!("[{n},1]"), |n: &str| format!(r#"{{"a":{n} }}"#)] {
        good(NUMBERS.map(inside));
        bad(NOT_NUMBERS.map(inside));
    }
    bad(["1٣", "٣"]);
}

// ---- Strings ----------------------------------------------------------------------------

#[test]
fn escapes() {
    good([r#""\"""#, r#""\\""#, r#""\/""#, r#""\b\f\n\r\t""#, r#""\u0000""#, r#""\uabcd\uABCD\u09Ff""#, r#""a\\""#, r#""\\\"""#]);
    for byte in (0x20..0x7f).map(char::from).filter(|c| !r#""\/bfnrtu"#.contains(*c)) {
        bad([format!(r#""\{byte}""#)]);
    }
    bad(["\"\\\n\"", "\"\\é\"", "\"\\\0\"", r#""\U0041""#, r#""\x41""#]);
}

/// The two halves of a surrogate pair spell one character together, the leading one first. A half
/// by itself spells none.
#[test]
fn halves_of_a_surrogate_pair_stand_together() {
    // The first and the last of each half, in both cases of the digits.
    good([r#""\ud800\udc00""#, r#""\udbff\udfff""#, r#""\uD83D\uDE00""#, r#""\uD83d\ude00""#]);
    good([r#""a\ud83d\ude00b""#, r#""\ud83d\ude00\ud83d\ude01\uD83D\uDE02""#, r#"{"\ud83d\ude00":"\ud83d\ude00"}"#]);
    // The code units next to the halves are characters.
    good([r#""\ud7ff""#, r#""\ue000""#, r#""\uD7FF\uE000""#]);
    for leading in [r"\ud800", r"\uD83D", r"\udbff", r"\uDBFF"] {
        // At the end of the string, before a character, and before each kind of escape.
        for after in ["", "a", "u", "é", "😀", "dc00", " \\udc00", r"\n", r"\\", r"\/", r"\\udc00", r"\u0041", r"\ud7ff", r"\ue000", r"\ud800", r"\uDBFF"] {
            bad([format!("\"{leading}{after}\""), format!("[\"a{leading}{after}\"]"), format!("{{\"{leading}{after}\":1}}")]);
        }
        // The second escape, or the text, ends too early.
        for rest in [r"\u", r"\udc0", r"\udc0g", r"\u{dc00}", r"\Udc00"] {
            bad([format!("\"{leading}{rest}\""), format!("\"{leading}{rest}")]);
        }
        bad([format!("\"{leading}"), format!("\"{leading}\\")]);
    }
    for trailing in [r"\udc00", r"\uDE00", r"\udfff", r"\uDFFF"] {
        bad([format!("\"{trailing}\""), format!("\"a{trailing}b\""), format!("\"{trailing}{trailing}\""), format!("\"{trailing}\\ud83d\"")]);
        // A third half after a pair, and before one.
        bad([format!("\"\\ud83d\\ude00{trailing}\""), format!("\"{trailing}\\ud83d\\ude00\"")]);
    }
    bad([r#""\ud83d\ude00\ud83d""#, r#""\ud83d\ud83d\ude00""#]);
}

#[test]
fn a_unicode_escape_has_four_digits() {
    bad([r#""\u""#, r#""\u1""#, r#""\u12""#, r#""\u123""#, r#""\u12"4""#, r#""\u123g""#, r#""\ug123""#, r#""\u 123""#, r#""\u+123""#, r#""\u-123""#, r#""\u{41}""#]);
    // The text ends inside the escape, and a character of several bytes stands in it.
    bad([r#""\u"#, r#""\u1"#, r#""\u123"#, r#""\u1234"#, "\"\\u12é\"", "\"\\u123é\"", "\"\\u😀\""]);
    good([r#""\u12345""#]);
}

#[test]
fn control_characters_are_escaped() {
    for c in (0..0x20).map(char::from) {
        bad([format!("\"{c}\""), format!("\"a{c}b\""), format!("{{\"{c}\":1}}")]);
    }
    good(["\"\u{7f}\"", "\"\u{80}\"", "\" \"", "\"\u{2028}\u{feff}\""]);
}

#[test]
fn a_string_ends() {
    bad([r#"""#, r#""a"#, r#""\"#, r#""\""#, r#""a\\\""#, r#"["a]"#, r#"a""#, r#"""""#]);
}

#[test]
fn text_beyond_ascii() {
    good([r#""é""#, r#""日本語""#, r#""😀""#, r#"{"ключ":"значение"}"#]);
    bad(["é", "[é]", "😀", "\"a\"é"]);
}

// ---- White space ------------------------------------------------------------------------

#[test]
fn white_space_stands_between_tokens() {
    let tokens = ["", "{", r#""a""#, ":", "[", "1", ",", "null", "]", ",", r#""b""#, ":", "{", "}", "}", ""];
    for space in [" ", "\t", "\n", "\r", " \r\n\t "] {
        good([tokens.join(space)]);
    }
    good([" 1 ", "\n[ ]\n", "{ }", " \"a\" "]);
}

#[test]
fn white_space_does_not_split_a_token() {
    bad(["1 0", "- 1", "1 .5", "1. 5", "1 e5", "1e 5", "1e+ 5", "t rue", r#""\ n""#, r#""\u00 41""#]);
}

#[test]
fn only_four_characters_are_white_space() {
    for c in ['\0', '\u{b}', '\u{c}', '\u{1f}', '\u{85}', '\u{a0}', '\u{2003}', '\u{2028}', '\u{feff}'] {
        bad([format!("{c}1"), format!("1{c}"), format!("[{c}]"), format!("[1{c},2]"), format!("{{\"a\"{c}:1}}")]);
    }
}

/// What is taken off a value before it is written is the white space that is allowed around
/// it, so a kernel's text is accepted or refused exactly as it is here.
#[test]
fn a_response_takes_what_is_json_and_leaves_the_space_around_it() {
    let write = |text: &str| {
        let mut schema = Schema::new();
        let query = schema.position::<String>();
        schema.pure(query, "v", Ty::OBJECT, pure_fn(|text: &String, _, out| out.raw(text.as_str())));
        schema.finish().run(query, &text.to_owned())
    };
    for value in ["null", "1", r#""\u00a0 ""#, "[ 1 ]", "{ }"] {
        for space in ["", " ", "\t", "\n", "\r", " \r\n\t "] {
            for text in [format!("{space}{value}"), format!("{value}{space}"), format!("{space}{value}{space}")] {
                assert!(is_json(&text));
                check(&write(&text), &format!(r#"{{"v":{value}}}"#), &[]);
            }
        }
        for other in ['\0', '\u{b}', '\u{c}', '\u{1f}', '\u{85}', '\u{a0}', '\u{2003}', '\u{2028}', '\u{feff}'] {
            for text in [format!("{other}{value}"), format!("{value}{other}"), format!(" {other} {value}"), format!("{value}\n{other}\n")] {
                assert!(!is_json(&text));
                check(&write(&text), r#"{"v":null}"#, &[r#"the resolver delivered text that is not JSON @ ["v"]"#]);
            }
        }
    }
}

// ---- Generated --------------------------------------------------------------------------

/// Writes random well-formed values, and notes where the tokens that hold them together are.
struct Writer {
    seed: u64,
    out: String,
    commas: Vec<usize>,
    colons: Vec<usize>,
    /// Both quotes of every string.
    quotes: Vec<usize>,
    /// The first byte of every escaped surrogate pair.
    pairs: Vec<usize>,
}

/// A character as two escapes of [`HALF`] bytes each.
const PAIR: &str = r"\uD83D\ude00";
const HALF: usize = PAIR.len() / 2;

impl Writer {
    /// A number below `n`.
    fn below(&mut self, n: usize) -> usize {
        // xorshift64*
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        (self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n
    }

    fn space(&mut self) {
        for _ in 0..self.below(6).saturating_sub(3) {
            let c = [' ', '\t', '\n', '\r'][self.below(4)];
            self.out.push(c);
        }
    }

    fn string(&mut self) {
        const PIECES: [&str; 18] = ["a", "Z", "0", " ", "{", "]", ",", ":", "é", "日", "😀", r#"\""#, r"\\", r"\/", r"\n", r"\u00e9", PAIR, "\u{7f}"];
        self.quotes.push(self.out.len());
        self.out.push('"');
        for _ in 0..self.below(6) {
            let piece = PIECES[self.below(PIECES.len())];
            if piece == PAIR {
                self.pairs.push(self.out.len());
            }
            self.out.push_str(piece);
        }
        self.quotes.push(self.out.len());
        self.out.push('"');
    }

    fn value(&mut self, depth: usize) {
        match self.below(if depth < 6 { 9 } else { 5 }) {
            0 => {
                let word = ["null", "true", "false"][self.below(3)];
                self.out.push_str(word);
            }
            1 | 2 => {
                let number = NUMBERS[self.below(NUMBERS.len())];
                self.out.push_str(number);
            }
            3 | 4 => self.string(),
            _ => self.container(depth),
        }
    }

    fn container(&mut self, depth: usize) {
        let object = self.below(2) == 0;
        self.out.push(if object { '{' } else { '[' });
        self.space();
        for at in 0..self.below(5) {
            if at > 0 {
                self.commas.push(self.out.len());
                self.out.push(',');
                self.space();
            }
            if object {
                self.string();
                self.space();
                self.colons.push(self.out.len());
                self.out.push(':');
                self.space();
            }
            self.value(depth + 1);
            self.space();
        }
        self.out.push(if object { '}' } else { ']' });
    }
}

fn replaced(text: &str, at: usize, with: &str) -> String {
    format!("{}{with}{}", &text[..at], &text[at + 1..])
}

#[test]
fn generated_values_and_their_corruptions() {
    let count = if cfg!(miri) { 12 } else { 800 };
    let mut writer = Writer { seed: 0x9e37_79b9_7f4a_7c15, out: String::new(), commas: vec![], colons: vec![], quotes: vec![], pairs: vec![] };
    let (mut longest, mut corrupted) = (0, 0);
    for _ in 0..count {
        writer.out.clear();
        writer.commas.clear();
        writer.colons.clear();
        writer.quotes.clear();
        writer.pairs.clear();
        // The outermost value is a container, so that no text is still whole without its last
        // byte.
        writer.container(0);
        let text = writer.out.clone();
        good([&text, &format!(" {text}\n")]);
        longest = longest.max(text.len());

        let last = text.len() - 1;
        let mut broken = vec![text[1..].to_owned(), text[..last].to_owned()];
        broken.extend(["x", ",", "]", "}", "0", "\"", "\0"].map(|more| format!("{text}{more}")));
        broken.extend(["x", ",", "[", "{", "0", "-", "\""].map(|more| format!("{more}{text}")));
        broken.push(replaced(&text, 0, if text.starts_with('[') { "{" } else { "[" }));
        broken.push(replaced(&text, last, if text.ends_with(']') { "}" } else { "]" }));
        broken.extend(writer.commas.iter().flat_map(|&at| [" ", ":", ",,"].map(|with| replaced(&text, at, with))));
        broken.extend(writer.colons.iter().flat_map(|&at| [" ", ",", "::", ""].map(|with| replaced(&text, at, with))));
        // Without one of its quotes a text has an odd number of them.
        broken.extend(writer.quotes.iter().map(|&at| replaced(&text, at, " ")));
        // A pair without one of its halves, and with the halves in the other order.
        broken.extend(writer.pairs.iter().flat_map(|&at| {
            let (before, pair, after) = (&text[..at], &text[at..at + 2 * HALF], &text[at + 2 * HALF..]);
            let (leading, trailing) = pair.split_at(HALF);
            [format!("{before}{leading}{after}"), format!("{before}{trailing}{after}"), format!("{before}{trailing}{leading}{after}")]
        }));
        // These two may stand nowhere, inside a string or outside.
        let ascii = text.bytes().enumerate().filter(|(_, byte)| byte.is_ascii()).map(|(at, _)| at);
        broken.extend(ascii.step_by(if cfg!(miri) { 7 } else { 1 }).flat_map(|at| ["\u{1}", "\u{c}"].map(|with| replaced(&text, at, with))));
        corrupted += broken.len();
        bad(broken);
    }
    if !cfg!(miri) {
        assert!(longest > 200 && corrupted > 10_000, "the generator makes trivial values: {longest} bytes at most, {corrupted} corruptions");
    }
}

/// What the library writes as a string, it reads as one.
#[test]
fn strings_as_the_library_writes_them() {
    let all: String = (0..0x100).filter_map(char::from_u32).chain("日本語😀".chars()).collect();
    for text in ["", "plain", "\"\\/", &all] {
        let mut out = Vec::new();
        write_json_str(&mut out, text);
        good([String::from_utf8(out).unwrap()]);
    }
}
