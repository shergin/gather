//! String values, quoted and block: which texts are strings, what each one means, and where
//! the error is when one is not a string.

use std::borrow::Cow;

use manifold_syntax::{Definition, Document, ErrorKind, Location, Selection, Span, StringValue, Value, ValueKind};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// What stands before a literal in the documents of this file.
const BEFORE: &str = "{ f(a: ";

/// A document with `literal` as the value of an argument.
#[track_caller]
fn document(literal: &str) -> Document {
    let source = format!("{BEFORE}{literal}) }}");
    source.parse().unwrap_or_else(|error| panic!("{literal:?} is refused: {error}"))
}

/// The value of the one argument of the one field.
#[track_caller]
fn argument(document: &Document) -> Value<'_> {
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!("no operation") };
    let Some(Selection::Field(field)) = query.selection_set().get(0) else { panic!("no field") };
    field.arguments().get(0).expect("an argument").value()
}

/// `value`, which is a string.
#[track_caller]
fn string(value: Value<'_>) -> StringValue<'_> {
    match value.kind() {
        ValueKind::String(string) => string,
        other => panic!("{other:?} is not a string"),
    }
}

/// `string` is written as `raw`, stands for `value`, and is a block or is not.
#[track_caller]
fn check(string: StringValue<'_>, block: bool, raw: &str, value: &str) {
    assert_eq!(string.is_block(), block, "for {raw:?}");
    assert_eq!(string.raw(), raw);
    assert_eq!(string.value(), value, "for {raw:?}");
}

/// `raw` between quotes stands for `value`.
#[track_caller]
fn quoted(raw: &str, value: &str) {
    check(string(argument(&document(&format!("\"{raw}\"")))), false, raw, value);
}

/// `raw` between triple quotes stands for `value`.
#[track_caller]
fn block(raw: &str, value: &str) {
    check(string(argument(&document(&format!("\"\"\"{raw}\"\"\"")))), true, raw, value);
}

/// `literal`, with nothing after it, is refused as wrong syntax. The error covers `wrong`,
/// which starts at `start` of the literal.
#[track_caller]
fn refused(literal: &str, start: usize, wrong: &str) {
    let source = format!("{BEFORE}{literal}");
    let Err(error) = source.parse::<Document>() else { panic!("{literal:?} is accepted") };
    let start = BEFORE.len() + start;
    let span = Span::new(start as u32, (start + wrong.len()) as u32);
    assert_eq!(error.kind(), ErrorKind::Syntax, "for {literal:?}: {error}");
    assert_eq!(error.span(), span, "for {literal:?}: {error}");
    assert_eq!(span.text(&source), wrong, "for {literal:?}: the test expects another text");
    assert_eq!(error.location(), Location::of(&source, span.start), "for {literal:?}: {error}");
}

// ---------------------------------------------------------------------------------------
// Quoted strings
// ---------------------------------------------------------------------------------------

/// Without an escape a string stands for what is between its quotes.
#[test]
fn quoted_strings_without_an_escape() {
    let long = "x".repeat(10_000);
    let plain = ["", " ", "a", "Hello, World!", "  spaces are kept  ", "# no comment", "{ } ( ) ... $", "'", "a, b", "\u{e9}", "\u{416}\u{4e2d}", "\u{1f980}\u{10ffff}", "\u{feff}", &long];
    for text in plain {
        quoted(text, text);
    }
}

/// Every character but a quote, a backslash and the two line terminators may stand in a
/// string as it is, control characters too.
#[test]
fn quoted_strings_hold_control_characters() {
    let controls = (0..=0x1f).chain(0x7f..=0x9f).chain([0xa0, 0x2028, 0x2029]).filter_map(char::from_u32);
    for c in controls.filter(|c| !matches!(c, '\n' | '\r')) {
        quoted(&c.to_string(), &c.to_string());
        quoted(&format!("a{c}b"), &format!("a{c}b"));
    }
}

/// The value of a string without an escape is a slice of the source text, and only an escape
/// makes a new one.
#[test]
fn quoted_strings_borrow_the_source_text() {
    for raw in ["", "plain", "\u{e9}\u{1f980}", "tab\there"] {
        let document = document(&format!("\"{raw}\""));
        let string = string(argument(&document));
        let Cow::Borrowed(value) = string.value() else { panic!("the value of {raw:?} is a copy") };
        assert_eq!(value.as_ptr(), string.raw().as_ptr());
    }
}

/// Each escape of one character.
#[test]
fn simple_escapes() {
    let escapes = [(r#"\""#, "\""), (r"\\", "\\"), (r"\/", "/"), (r"\b", "\u{8}"), (r"\f", "\u{c}"), (r"\n", "\n"), (r"\r", "\r"), (r"\t", "\t")];
    for (raw, value) in escapes {
        quoted(raw, value);
        quoted(&format!("{raw}{raw}"), &format!("{value}{value}"));
        quoted(&format!("a{raw}b"), &format!("a{value}b"));
        quoted(&format!("\u{1f980}{raw}\u{e9}"), &format!("\u{1f980}{value}\u{e9}"));
    }
    quoted(r#"\"\\\/\b\f\n\r\t"#, "\"\\/\u{8}\u{c}\n\r\t");
    // An escaped backslash does not escape what follows it.
    quoted(r"\\n", r"\n");
    quoted(r"\\u0041", r"\u0041");
}

/// Both forms of a Unicode escape, in either case, up to both edges of the surrogates and of
/// Unicode.
#[test]
fn unicode_escapes() {
    let cases = [
        (r"\u0041", "A"),
        (r"\u0000", "\0"),
        (r"\u000A", "\n"),
        (r"\u0022", "\""),
        (r"\u005C", "\\"),
        (r"\u00e9\u00E9", "\u{e9}\u{e9}"),
        (r"\uabCD", "\u{abcd}"),
        (r"\uD7FF", "\u{d7ff}"),
        (r"\uE000", "\u{e000}"),
        (r"\uFFFF", "\u{ffff}"),
        // Four digits are taken and no more.
        (r"\u00410", "A0"),
        (r"\u0041\u0042", "AB"),
        (r"\u{0}", "\0"),
        (r"\u{9}", "\t"),
        (r"\u{41}", "A"),
        (r"\u{e9}\u{E9}", "\u{e9}\u{e9}"),
        (r"\u{0041}", "A"),
        (r"\u{D7FF}", "\u{d7ff}"),
        (r"\u{E000}", "\u{e000}"),
        (r"\u{1F980}", "\u{1f980}"),
        (r"\u{1f980}", "\u{1f980}"),
        (r"\u{01F980}", "\u{1f980}"),
        (r"\u{0000041}", "A"),
        (r"\u{0010FFFF}", "\u{10ffff}"),
        (r"\u{10FFFF}", "\u{10ffff}"),
        // The grammar puts no bound on leading zeros.
        (r"\u{000000000000000041}", "A"),
        (r"\u{0000000000000000000000000000000000000000000000010FFFF}", "\u{10ffff}"),
        (r"\u{41}\u{42}", "AB"),
    ];
    for (raw, value) in cases {
        quoted(raw, value);
        quoted(&format!("\u{e9}{raw}z"), &format!("\u{e9}{value}z"));
    }
}

/// Two escapes of four digits that are a surrogate pair stand for one character.
#[test]
fn surrogate_pairs() {
    quoted(r"\uD800\uDC00", "\u{10000}");
    quoted(r"\uDBFF\uDFFF", "\u{10ffff}");
    quoted(r"\ud83e\udd80", "\u{1f980}");
    quoted(r"\uD83D\uDCA9", "\u{1f4a9}");
    quoted(r"\uD83D\uDCA9\uD83D\uDCA9", "\u{1f4a9}\u{1f4a9}");
    quoted(r"<\uD83D\uDCA9>", "<\u{1f4a9}>");
}

/// `escape` and then `after`, in a quoted string, is refused, and the error covers `escape`:
/// at the start of the string, further on in it, and where the text ends with no quote.
#[track_caller]
fn escape_refused(escape: &str, after: &str) {
    refused(&format!("\"{escape}{after}\""), 1, escape);
    refused(&format!("\"\u{1f980}\\n{escape}{after}\""), 7, escape);
    refused(&format!("\"{escape}{after}"), 1, escape);
}

/// A surrogate that is not in a pair names no character. The error covers its own escape, and
/// nothing of what follows.
#[test]
fn surrogates_that_are_not_in_a_pair() {
    let leading = ["", "abcdef", " ", "\u{e9}", r"\n", r"\\uDCA9", r" \uDCA9", r"\u", r"\uDC", r"\u0041", r"\uD83D", r"\uDBFF", r"\uE000", r"\u{DCA9}"];
    for after in leading {
        escape_refused(r"\uD800", after);
        escape_refused(r"\ud83d", after);
        escape_refused(r"\uDBFF", after);
    }
    for after in ["", "abcdef", r"\uD83D", r"\uDCA9"] {
        escape_refused(r"\uDC00", after);
        escape_refused(r"\udead", after);
        escape_refused(r"\uDFFF", after);
    }
    // The first two are a pair, and the third is alone.
    refused(r#""\uD83D\uDCA9\uD83D""#, 13, r"\uD83D");
    refused(r#""\uD83D\uDCA9\uDCA9""#, 13, r"\uDCA9");
}

/// Between braces a surrogate names no character, with another after it or not, and neither
/// does a number past the last scalar value. The error covers the escape with its braces.
#[test]
fn escapes_with_braces_that_name_no_character() {
    let many = format!("\\u{{1{}41}}", "0".repeat(1000));
    let escapes = [
        r"\u{D800}",
        r"\u{dbff}",
        r"\u{DC00}",
        r"\u{DFFF}",
        r"\u{00D83D}",
        r"\u{110000}",
        r"\u{FFFFFF}",
        // Past 32, 64 and 128 bits. What is left of each in that many bits is `A`.
        r"\u{100000041}",
        r"\u{100000000041}",
        r"\u{10000000000000041}",
        r"\u{100000000000000000000000000000041}",
        &many,
    ];
    for escape in escapes {
        for after in ["", "0", "}", r"\uDCA9", r"\u{DCA9}"] {
            escape_refused(escape, after);
        }
    }
}

/// An escape that is not written as the grammar has it. The error covers what there is of it:
/// `\u`, or `\u{` and its digits, or the backslash and the character after it.
#[test]
fn malformed_escapes() {
    // Neither four digits nor a brace.
    let after = ["", "1", "12", "123", "123g", "GHIJ", " 041", "+041", "-041", r"00\u0041", "00\u{e9}", "004\u{ff11}", "(41)", "}", " {41}"];
    for after in after {
        escape_refused(r"\u", after);
    }
    // No digits, something else among them, or no closing brace.
    let braces = [
        (r"\u{", ""),
        (r"\u{", "}"),
        (r"\u{", " 12}"),
        (r"\u{", "+41}"),
        (r"\u{", "G}"),
        (r"\u{", "{41}}"),
        (r"\u{", "\u{1f980}}"),
        (r"\u{12", ""),
        (r"\u{12", " }"),
        (r"\u{12", r"\}"),
        (r"\u{0", "x41}"),
        (r"\u{1", "_0}"),
        (r"\u{4", "\u{ff11}}"),
        (r"\u{0041", r"\u0041"),
        // Too large as well, but not closed is what is wrong first.
        (r"\u{110000", ""),
        (r"\u{100000000041", "g}"),
    ];
    for (escape, after) in braces {
        escape_refused(escape, after);
    }
    // Characters that start no escape.
    for c in ["x", "a", "v", "0", "'", "`", " ", "N", "U", "B", "{", "\t", "\0", "\n", "\r", "\u{e9}", "\u{4e2d}", "\u{1f980}"] {
        for after in ["", "41"] {
            escape_refused(&format!("\\{c}"), after);
        }
    }
    // A backslash with nothing after it.
    refused(r#""\"#, 1, "\\");
    refused(r#""abc\"#, 4, "\\");
}

/// A quoted string ends on its line. The error covers what there is of the string, without
/// the line terminator.
#[test]
fn quoted_strings_that_are_not_closed() {
    for text in ["\"", "\"abc", "\"abc ", "\"\u{e9}\u{1f980}", r#""\""#, r#""abc\\\""#] {
        refused(text, 0, text);
        for terminator in ["\n", "\r", "\r\n"] {
            refused(&format!("{text}{terminator}"), 0, text);
            refused(&format!("{text}{terminator}\") }}"), 0, text);
        }
    }
}

/// Two quotes are a string, unless a third follows and starts a block string.
#[test]
fn empty_strings_and_what_follows_them() {
    let cases = [
        (r#"[""]"#, vec![(false, "")]),
        (r#"["" ""]"#, vec![(false, ""), (false, "")]),
        (r#"["","a"]"#, vec![(false, ""), (false, "a")]),
        (r#"["a""b"]"#, vec![(false, "a"), (false, "b")]),
        (r#"["a"""]"#, vec![(false, "a"), (false, "")]),
        (r#"[""""""]"#, vec![(true, "")]),
        (r#"["""""" ""]"#, vec![(true, ""), (false, "")]),
        // Eight quotes are an empty block string and an empty string.
        (r#"[""""""""]"#, vec![(true, ""), (false, "")]),
        (r#"["""a"""""]"#, vec![(true, "a"), (false, "")]),
        (r#"["""""""""""" "b"]"#, vec![(true, ""), (true, ""), (false, "b")]),
    ];
    for (literal, expected) in cases {
        let document = document(literal);
        let ValueKind::List(items) = argument(&document).kind() else { panic!("{literal} is not a list") };
        assert_eq!(items.len(), expected.len(), "for {literal}");
        for (item, (block, value)) in items.iter().zip(expected) {
            check(string(item), block, value, value);
        }
    }
    // Other tokens may stand right after an empty string.
    let document: Document = r#"{f(a:""b:""){c}}"#.parse().unwrap();
    check(string(argument(&document)), false, "", "");
}

// ---------------------------------------------------------------------------------------
// Block strings
// ---------------------------------------------------------------------------------------

/// The example of the specification: a block string and the quoted string of the same value.
#[test]
fn the_same_value_as_a_block_and_quoted() {
    let block = "mutation {\n  sendEmail(message: \"\"\"\n    Hello,\n      World!\n\n    Yours,\n      GraphQL.\n  \"\"\")\n}\n";
    let quoted = "mutation {\n  sendEmail(message: \"Hello,\\n  World!\\n\\nYours,\\n  GraphQL.\")\n}\n";
    let (block, quoted): (Document, Document) = (block.parse().unwrap(), quoted.parse().unwrap());
    let (block, quoted) = (string(argument(&block)), string(argument(&quoted)));
    assert!(block.is_block() && !quoted.is_block());
    assert_eq!(block.value(), "Hello,\n  World!\n\nYours,\n  GraphQL.");
    assert_eq!(block.value(), quoted.value());
}

/// On one line only blank text changes: it is an empty value.
#[test]
fn block_strings_on_one_line() {
    block("", "");
    block("a", "a");
    block("  a  ", "  a  ");
    block("\ta\t", "\ta\t");
    block(" ", "");
    block(" \t \t", "");
    block("\u{e9} \u{1f980}", "\u{e9} \u{1f980}");
}

/// The indentation that all lines but the first share is taken off them.
#[test]
fn block_strings_lose_their_shared_indentation() {
    block("\n  a\n  b\n", "a\nb");
    block("\n    a\n  b\n", "  a\nb");
    block("\n  a\n    b\n", "a\n  b");
    block("\n  a\nb\n", "  a\nb");
    // A tab is one character of indentation, as a space is.
    block("\n\ta\n\t\tb\n", "a\n\tb");
    block("\n\ta\n  b\n", "a\n b");
    block("\n \ta\n\t b\n", "a\nb");
    // What follows the text of a line stays.
    block("\n  a  \n  b\t\n", "a  \nb\t");
    // Other white space is text.
    block("\n  \u{a0}a\n    b\n", "\u{a0}a\n  b");
    block("\n\u{3000}a\n  b\n", "\u{3000}a\n  b");
}

/// The first line does not count for the indentation, and keeps its own.
#[test]
fn the_first_line_of_a_block_string() {
    block("a\n  b\n  c", "a\nb\nc");
    block("    a\n  b\n  c", "    a\nb\nc");
    block(" a\n    b\n      c", " a\nb\n  c");
    block("a\nb", "a\nb");
    block("  a\n", "  a");
}

/// Lines of nothing but spaces and tabs go at both ends, however many there are.
#[test]
fn block_strings_lose_blank_lines_at_both_ends() {
    block("\n", "");
    block("\n\n\n", "");
    block("  \n\t\n    ", "");
    block("\n\n  a\n\n", "a");
    block("   \n \t \n  a\n \n\t\n      ", "a");
    block("a\n\n\n", "a");
    // A line of other white space is not blank.
    block("\n\u{a0}\n", "\u{a0}");
    block("\n\u{c}\n", "\u{c}");
}

/// A blank line in the middle stays, without the shared indentation. It does not count for
/// that indentation, and may be shorter than it.
#[test]
fn block_strings_keep_blank_lines_in_the_middle() {
    block("\n  a\n\n  b\n", "a\n\nb");
    block("\n    a\n  \n    b\n", "a\n\nb");
    block("\n  a\n  \n  b\n", "a\n\nb");
    block("\n  a\n     \n  b\n", "a\n   \nb");
    block("\n  a\n\t\t\t\n\n  b\n", "a\n\t\n\nb");
    block("a\n\n\nb", "a\n\n\nb");
}

/// A line ends at a line feed, a carriage return or the two together, and in the value every
/// line ends in a line feed.
#[test]
fn line_terminators_of_block_strings() {
    for end in ["\n", "\r", "\r\n"] {
        block(&format!("{end}  a{end}    b{end}{end}  c{end}"), "a\n  b\n\nc");
        block(&format!("a{end}b"), "a\nb");
    }
    block("\n  a\r  b\r\n  c\n", "a\nb\nc");
    // A line feed before a carriage return is a line of its own.
    block("a\n\rb", "a\n\nb");
    block("a\r\r\nb", "a\n\nb");
    // Nothing else ends a line.
    for other in ["\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"] {
        block(&format!("a{other}  b"), &format!("a{other}  b"));
        block(&format!("\n  a{other}  b\n  c"), &format!("a{other}  b\nc"));
    }
}

/// A backslash and a quote are themselves in a block string. Only `\"""` is an escape, and it
/// stands for three quotes.
#[test]
fn quotes_and_backslashes_in_block_strings() {
    let same = [r"\n", r"\u0041", r"\u{", r"\x", r"\\", r"C:\dir\", "a \"b\" c", "a \"\"b\"\" c", "\"a", "\"\"a", r#"\"a"#, r#"\""a"#];
    for text in same {
        block(&format!("{text} "), &format!("{text} "));
    }
    block(r#"\""""#, r#"""""#);
    block(r#"a \""" b"#, r#"a """ b"#);
    block(r#"\"""\""""#, r#""""""""#);
    block(r#"\\""" "#, r#"\""" "#);
    // Three quotes are escaped, and the fourth is a quote.
    block(r#"\"""" "#, r#""""" "#);
    block("\n  \\\"\"\"\n    a\n", "\"\"\"\n  a");
    block("\n  a\n \\\"\"\"\n", " a\n\"\"\"");
}

/// A block string ends at the first three quotes, so a quote right before them is not part
/// of it.
#[test]
fn block_strings_end_at_the_first_three_quotes() {
    // The fourth quote opens a string of its own, which nothing closes.
    refused(r#""""a"""""#, 7, r#"""#);
    refused(&"\"".repeat(7), 6, "\"");
}

/// A block string that is not closed is refused, and the error covers the quotes that open
/// it.
#[test]
fn block_strings_that_are_not_closed() {
    let unclosed = ["", "\"", "\"\"", "a", "a\n\n  b", "a\"", "a\"\"", "a\" \"\"", r#"\""""#, r#"a\""""#, r#"\\""""#, "\\", "\u{1f980}", ") }"];
    for inside in unclosed {
        refused(&format!("\"\"\"{inside}"), 0, "\"\"\"");
    }
}

/// The value of a block string by the steps of `BlockStringValue` in the specification, one
/// after the other.
fn block_string_value(raw: &str) -> String {
    let whitespace = |c: &char| matches!(c, ' ' | '\t');
    let raw = raw.replace("\\\"\"\"", "\"\"\"").replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<Vec<char>> = raw.split('\n').map(|line| line.chars().collect()).collect();
    let mut common = None;
    for line in &lines[1..] {
        let indent = line.iter().take_while(|c| whitespace(c)).count();
        if indent < line.len() && common.is_none_or(|common| indent < common) {
            common = Some(indent);
        }
    }
    if let Some(common) = common {
        for line in &mut lines[1..] {
            line.drain(..common.min(line.len()));
        }
    }
    while lines.first().is_some_and(|line| line.iter().all(whitespace)) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.iter().all(whitespace)) {
        lines.pop();
    }
    lines.iter().map(|line| line.iter().collect::<String>()).collect::<Vec<_>>().join("\n")
}

/// Every block string of up to six pieces has the value the specification computes.
#[test]
fn every_short_block_string() {
    let pieces = [" ", "\t", "\n", "\r", "a", "\\\"\"\""];
    let longest = if cfg!(miri) { 3 } else { 6 };
    let mut texts = vec![String::new()];
    for _ in 0..longest {
        for text in &texts {
            block(text, &block_string_value(text));
        }
        texts = texts.iter().flat_map(|text| pieces.map(|piece| format!("{text}{piece}"))).collect();
    }
    for text in &texts {
        block(text, &block_string_value(text));
    }
}

/// The value of a block string on one line is a slice of the source text, and that of a blank
/// one is empty and no copy either.
#[test]
fn block_strings_on_one_line_borrow_the_source_text() {
    for raw in ["a", "  a \"b\" \\n ", "\u{e9}\u{1f980}"] {
        let document = document(&format!("\"\"\"{raw}\"\"\""));
        let string = string(argument(&document));
        let Cow::Borrowed(value) = string.value() else { panic!("the value of {raw:?} is a copy") };
        assert_eq!((value, value.as_ptr()), (raw, string.raw().as_ptr()));
    }
    for raw in ["", " \t "] {
        let document = document(&format!("\"\"\"{raw}\"\"\""));
        assert!(matches!(string(argument(&document)).value(), Cow::Borrowed("")), "for {raw:?}");
    }
}

/// A block string on many lines with nothing to take off is its own value.
#[test]
fn block_strings_that_are_their_own_value() {
    for raw in ["a\nb", "a\n\n  b\nc", "  a\nb  "] {
        block(raw, raw);
    }
}

// ---------------------------------------------------------------------------------------
// Where strings stand
// ---------------------------------------------------------------------------------------

/// The two kinds of string, each with what is between its quotes and its value.
const KINDS: [(&str, bool, &str, &str); 2] = [(r#""a \"b\"""#, false, r#"a \"b\""#, "a \"b\""), ("\"\"\"\n  a\n    b\n\"\"\"", true, "\n  a\n    b\n", "a\n  b")];

/// A string of either kind describes any definition that takes a description.
#[test]
fn strings_as_descriptions_of_definitions() {
    let definitions = [
        "query Q { a }",
        "mutation { a }",
        "subscription { a }",
        "fragment F on T { a }",
        "schema { query: Q }",
        "scalar S",
        "type T",
        "interface I",
        "union U",
        "enum E",
        "input I",
        "directive @d on FIELD",
    ];
    for (literal, block, raw, value) in KINDS {
        for definition in definitions {
            for between in ["", " ", "\n", "# comment\n"] {
                let document: Document = format!("{literal}{between}{definition}").parse().unwrap();
                let description = match document.definitions().get(0).unwrap() {
                    Definition::Operation(definition) => definition.description(),
                    Definition::Fragment(definition) => definition.description(),
                    Definition::Schema(definition) => definition.description(),
                    Definition::Type(definition) => definition.description(),
                    Definition::Directive(definition) => definition.description(),
                };
                check(description.expect(definition), block, raw, value);
            }
            let document: Document = definition.parse().unwrap();
            let Some(Definition::Type(definition)) = document.definitions().get(0) else { continue };
            assert!(definition.description().is_none());
        }
    }
}

/// A string of either kind describes a variable, a field, an argument, an input field and an
/// enum value.
#[test]
fn strings_as_descriptions_inside_definitions() {
    for (literal, block, raw, value) in KINDS {
        let document: Document = format!("query({literal} $v: Int) {{ a }}").parse().unwrap();
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        check(query.variable_definitions().get(0).unwrap().description().unwrap(), block, raw, value);

        let source = format!("type T {{ {literal} f({literal} a: Int): Int }} input I {{ {literal} f: Int }} enum E {{ {literal} A }}");
        let document: Document = source.parse().unwrap();
        let types = document.definitions().iter().map(|definition| match definition {
            Definition::Type(definition) => definition,
            other => panic!("{other:?} is not a type"),
        });
        let [object, input, choice] = types.collect::<Vec<_>>()[..] else { panic!("not three types") };
        let field = object.fields().get(0).unwrap();
        check(field.description().unwrap(), block, raw, value);
        check(field.arguments().get(0).unwrap().description().unwrap(), block, raw, value);
        check(input.input_fields().get(0).unwrap().description().unwrap(), block, raw, value);
        check(choice.values().get(0).unwrap().description().unwrap(), block, raw, value);
    }
}

/// A string of either kind is a value wherever a value stands.
#[test]
fn strings_as_values() {
    for (literal, block, raw, value) in KINDS {
        check(string(argument(&document(literal))), block, raw, value);

        let list = document(&format!("[{literal}, 1]"));
        let ValueKind::List(items) = argument(&list).kind() else { panic!() };
        check(string(items.get(0).unwrap()), block, raw, value);

        let object = document(&format!("{{ k: {literal} }}"));
        let ValueKind::Object(fields) = argument(&object).kind() else { panic!() };
        check(string(fields.get(0).unwrap().value()), block, raw, value);

        let document: Document = format!("query($v: S = {literal} @d(a: {literal})) {{ a }}").parse().unwrap();
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        let variable = query.variable_definitions().get(0).unwrap();
        check(string(variable.default_value().unwrap()), block, raw, value);
        let directive = variable.directives().get(0).unwrap();
        check(string(directive.arguments().get(0).unwrap().value()), block, raw, value);
    }
}
