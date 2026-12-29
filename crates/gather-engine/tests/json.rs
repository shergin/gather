//! Strings as JSON: every string of a response, and every response key, goes through
//! `write_json_str`.

mod common;

use common::*;
use gather_engine::json::write_json_str;
use gather_engine::*;

/// Around the widths a vectorized loop works in, and one long string.
const LENGTHS: [usize; 13] = [1, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65, 1000];

/// `s` as `write_json_str` appends it to what is there already.
#[track_caller]
fn written(s: &str) -> String {
    let mut out = b"before".to_vec();
    write_json_str(&mut out, s);
    let out = String::from_utf8(out).expect("UTF-8");
    out.strip_prefix("before").expect("what was there is kept").to_owned()
}

/// `s` is written as `inside` between quotes.
#[track_caller]
fn check_str(s: &str, inside: &str) {
    assert_eq!(written(s), format!("\"{inside}\""), "for {s:?}");
}

/// Every character that is escaped, with its escape.
fn escapes() -> Vec<(char, String)> {
    let named = [('"', r#"\""#), ('\\', r"\\"), ('\n', r"\n"), ('\r', r"\r"), ('\t', r"\t")];
    let mut all: Vec<(char, String)> = named.map(|(c, escape)| (c, escape.to_owned())).into();
    let others = [
        "00", "01", "02", "03", "04", "05", "06", "07", "08", "0b", "0c", "0e", "0f", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "1a", "1b", "1c",
        "1d", "1e", "1f",
    ];
    all.extend(others.map(|hex| (char::from(u8::from_str_radix(hex, 16).unwrap()), format!(r"\u00{hex}"))));
    assert_eq!(all.len(), 34);
    all
}

/// `len` bytes that need no escape.
fn plain(len: usize) -> String {
    (' '..='~').filter(|c| !matches!(c, '"' | '\\')).cycle().take(len).collect()
}

#[test]
fn strings_without_an_escape() {
    check_str("", "");
    for len in LENGTHS {
        let s = plain(len);
        check_str(&s, &s);
    }
}

/// Each escape in a string of each length: first, last, in the middle, and alone in the
/// string of length 1.
#[test]
fn each_escape_at_each_end_and_in_the_middle() {
    for (c, escape) in escapes() {
        for len in LENGTHS {
            if cfg!(miri) && len > 65 {
                continue;
            }
            let s = plain(len - 1);
            for at in [0, (len - 1) / 2, len - 1] {
                let (before, after) = s.split_at(at);
                check_str(&format!("{before}{c}{after}"), &format!("{before}{escape}{after}"));
            }
        }
    }
}

/// One escape at every place of every length up to 65.
#[test]
fn an_escape_at_every_place() {
    for len in if cfg!(miri) { 30..=34 } else { 1..=65 } {
        let s = plain(len - 1);
        for at in 0..len {
            let (before, after) = s.split_at(at);
            check_str(&format!("{before}\"{after}"), &format!("{before}\\\"{after}"));
            check_str(&format!("{before}\u{1f}{after}"), &format!("{before}\\u001f{after}"));
        }
    }
}

#[test]
fn several_escapes_in_a_row() {
    let (all, escaped): (String, String) = escapes().into_iter().unzip();
    check_str(&all, &escaped);
    for len in LENGTHS {
        let s = plain(len);
        check_str(&format!("{all}{s}"), &format!("{escaped}{s}"));
        check_str(&format!("{s}{all}"), &format!("{s}{escaped}"));
        check_str(&format!("{s}{all}{s}"), &format!("{s}{escaped}{s}"));
        check_str(&"\\".repeat(len), &r"\\".repeat(len));
        check_str(&"\0".repeat(len), &r"\u0000".repeat(len));
    }
}

/// DEL and everything beyond ASCII is written as it is: the first and last character of each
/// encoded length, the C1 controls, the line separators and a few that people use.
#[test]
fn characters_from_0x7f_up_are_not_escaped() {
    let chars = "\u{7f}\u{80}\u{85}\u{9f}\u{a0}é\u{7ff}\u{800}\u{2028}\u{2029}漢\u{d7ff}\u{e000}\u{feff}\u{ffff}\u{10000}🦀\u{10ffff}";
    check_str(chars, chars);
    for c in chars.chars() {
        for len in LENGTHS {
            if cfg!(miri) && len > 65 {
                continue;
            }
            let s = plain(len - 1);
            for text in [format!("{c}{s}"), format!("{s}{c}"), format!("{s}{c}{s}")] {
                check_str(&text, &text);
            }
            // Next to an escape, which sends the string down the other path.
            check_str(&format!("{s}{c}\"{c}\n{c}"), &format!("{s}{c}\\\"{c}\\n{c}"));
        }
    }
}

/// The encoding, written as plainly as it can be.
fn reference(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// SplitMix64: the same numbers on every run.
struct Numbers(u64);

impl Numbers {
    /// A number below `end`.
    fn below(&mut self, end: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ z >> 31) % end
    }

    /// A string of up to 150 characters, of which one in `rarity` needs an escape.
    fn string(&mut self, rarity: u64) -> String {
        let escapes = escapes();
        let len = self.below(151);
        (0..len)
            .map(|_| match (self.below(rarity), self.below(8)) {
                (0, _) => escapes[self.below(escapes.len() as u64) as usize].0,
                // Any character at all from 0x7f up; the surrogates are none.
                (_, 0) => char::from_u32(0x7f + self.below(0x11_0000 - 0x7f) as u32).unwrap_or('\u{7f}'),
                (_, 1) => char::from_u32(0x7f + self.below(0x780) as u32).unwrap(),
                _ => ['a', ' ', '!', '#', '[', ']', '/', '~'][self.below(8) as usize],
            })
            .collect()
    }
}

#[test]
fn generated_strings_are_written_as_the_reference_writes_them() {
    let mut numbers = Numbers(1);
    let (mut with, mut without) = (0, 0);
    for index in 0..if cfg!(miri) { 60 } else { 6000 } {
        let s = numbers.string([2, 20, 200, u64::MAX][index % 4]);
        let found = written(&s);
        assert_eq!(found, reference(&s), "for {s:?}");
        assert!(is_json(found.as_bytes()), "not JSON: {found}");
        *if found.len() == s.len() + 2 { &mut without } else { &mut with } += 1;
    }
    // Both paths were taken, often.
    let few = if cfg!(miri) { 10 } else { 1000 };
    assert!(with > few && without > few, "{with} with an escape, {without} without");
}

// ---- In a response ----------------------------------------------------------------------

struct Text(Vec<String>);

/// `{ first firstStored all allStored }`: strings from a pure field and from an effect, one
/// and in a list.
#[test]
fn strings_in_a_response() {
    let texts = [plain(40), "say \"hi\"\\\n\r\t\u{1}\u{1f}\u{7f}é🦀".to_owned(), String::new(), "\0".to_owned()];
    let inside = [plain(40), "say \\\"hi\\\"\\\\\\n\\r\\t\\u0001\\u001f\u{7f}é🦀".to_owned(), String::new(), "\\u0000".to_owned()];
    fn first(t: &Text, s: &mut Sink) -> Flow {
        s.str(&t.0[0])
    }
    fn all(t: &Text, s: &mut Sink) -> Flow {
        s.list(&t.0, |s, text| s.str(text))
    }
    for turn in 0..texts.len() {
        let mut schema = Schema::new();
        let query = schema.position::<Text>();
        schema.pure(query, "first", Ty::STRING, leaf(first));
        schema.effect(query, "firstStored", Ty::STRING, effect_leaf(first));
        schema.pure(query, "all", Ty::STRING.list(), leaf(all));
        schema.effect(query, "allStored", Ty::STRING.list(), effect_leaf(all));
        let (mut texts, mut inside) = (texts.clone(), inside.clone());
        texts.rotate_left(turn);
        inside.rotate_left(turn);
        let response = schema.finish().run(query, &Text(texts.into()));
        let first = format!("\"{}\"", inside[0]);
        let all = format!("[{}]", inside.map(|text| format!("\"{text}\"")).join(","));
        check(&response, &format!(r#"{{"first":{first},"firstStored":{first},"all":{all},"allStored":{all}}}"#), &[]);
        assert!(is_json(&response.data));
    }
}

/// Runs `{ key { key } }`, with `key` as both response keys and the inner field failing.
fn run_key(key: &str) -> Response {
    let mut schema = Schema::new();
    let (query, inner) = (schema.position::<Text>(), schema.position::<Text>());
    schema.pure(query, key, Ty::OBJECT, object(|t: &Text| t)).child(inner);
    schema.pure(inner, key, Ty::INT, leaf(|_: &Text, s| s.error("failed")));
    schema.finish().run(query, &Text(Vec::new()))
}

#[test]
fn a_response_key_that_needs_escaping() {
    for (key, escaped) in [(r#"say "hi""#, r#"say \"hi\""#), (r"back\slash", r"back\\slash"), ("\"", "\\\""), ("a\nb\tc", r"a\nb\tc"), ("é🦀", "é🦀")] {
        let error = format!(r#"failed @ ["{escaped}","{escaped}"]"#);
        check(&run_key(key), &format!(r#"{{"{escaped}":{{"{escaped}":null}}}}"#), &[&error]);
    }
    let response = run_key("a\u{1}b\0");
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), r#"{"a\u0001b\u0000":{"a\u0001b\u0000":null}}"#);
    assert_eq!(response.errors[0].path, ["a\u{1}b\0"; 2].map(|key| PathStep::Key(key.to_owned())));
}

/// `path_json` is JSON whatever the key is: it spells a key as the response does.
#[test]
fn the_path_of_a_key_that_needs_escaping_is_json() {
    for (key, escaped) in [("a\u{1}b", r"a\u0001b"), ("\0", r"\u0000"), ("\u{7f}", "\u{7f}"), ("e\u{301}\u{200b}", "e\u{301}\u{200b}")] {
        let path = run_key(key).errors[0].path_json();
        assert_eq!(path, format!(r#"["{escaped}","{escaped}"]"#), "for {key:?}");
        assert!(is_json(path.as_bytes()), "not JSON: {path}");
    }
}
