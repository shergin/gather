//! The printer, construct by construct: a text in, and exactly what it prints as.

mod common;

use common::*;
use gather_syntax::*;

/// `text` prints as `expected`, which says the same as `text` and prints as itself.
#[track_caller]
fn prints(text: &str, expected: &str) {
    let document = read(text);
    let printed = document.to_string();
    assert_eq!(printed, expected, "\n--- printed:\n{printed}\n--- expected:\n{expected}\n");
    let again = read(&printed);
    assert_eq!(dump(&again), dump(&document));
    assert_eq!(again.to_string(), printed);
}

/// `text` is in the printer's layout already.
#[track_caller]
fn stays(text: &str) {
    prints(text, text);
}

/// The first argument of the first field of `document`.
#[track_caller]
fn first_value(document: &Document) -> Value<'_> {
    let Some(Definition::Operation(operation)) = document.definitions().get(0) else { panic!("an operation") };
    let Some(Selection::Field(field)) = operation.selection_set().get(0) else { panic!("a field") };
    field.arguments().get(0).expect("an argument").value()
}

/// The value written `text` prints as `expected`, on its own and as an argument.
#[track_caller]
fn value_prints(text: &str, expected: &str) {
    let document = read(&format!("{{ a(b: {text}) }}"));
    assert_eq!(first_value(&document).to_string(), expected);
    prints(&format!("{{ a(b: {text}) }}"), &format!("{{\n  a(b: {expected})\n}}"));
}

/// The value of the string written `text`.
#[track_caller]
fn string_value(text: &str) -> String {
    let document = read(&format!("{{ a(b: {text}) }}"));
    let ValueKind::String(string) = first_value(&document).kind() else { panic!("a string") };
    string.value().into_owned()
}

// ---- Documents --------------------------------------------------------------------------

/// One empty line stands between definitions, and no line follows the last. Comments, commas
/// and spacing are gone.
#[test]
fn definitions_are_an_empty_line_apart() {
    prints(
        "\u{feff}# first\n{a}\n\n\n\nquery B{b},,, scalar C # last\n",
        "{\n  a\n}\n\nquery B {\n  b\n}\n\nscalar C",
    );
}

/// A definition prints on its own as it prints in its document.
#[test]
fn a_definition_on_its_own() {
    let document = read(WHOLE);
    let alone: Vec<String> = document.definitions().iter().map(|definition| definition.to_string()).collect();
    assert_eq!(alone.join("\n\n"), document.to_string());
    let document = read("\"d\" type A{b:C}{a}");
    assert_eq!(document.definitions().get(0).unwrap().to_string(), "\"d\"\ntype A {\n  b: C\n}");
    assert_eq!(document.definitions().get(1).unwrap().to_string(), "{\n  a\n}");
}

// ---- Executable definitions -------------------------------------------------------------

/// A query without its keyword stays without it, and one with it keeps it.
#[test]
fn the_shorthand_query() {
    prints("{a}", "{\n  a\n}");
    prints("query{a}", "query {\n  a\n}");
}

#[test]
fn operations() {
    prints("query A{a}", "query A {\n  a\n}");
    prints("mutation{a}", "mutation {\n  a\n}");
    prints("subscription query{a}", "subscription query {\n  a\n}");
    prints("query A@b@c(d:1){a}", "query A @b @c(d: 1) {\n  a\n}");
    prints("\"d\"query A{a}", "\"d\"\nquery A {\n  a\n}");
}

/// Without a name, a space stands before the variables or the directives.
#[test]
fn anonymous_operations() {
    prints("query($a:A){a}", "query ($a: A) {\n  a\n}");
    prints("query@b{a}", "query @b {\n  a\n}");
    prints("mutation($a:A)@b{a}", "mutation ($a: A) @b {\n  a\n}");
}

/// Variables stand on one line, unless one of them has a description.
#[test]
fn variable_definitions() {
    prints(
        "query A($a:[Int!]!=[1 2]@b(c:1)@d$b:B){a}",
        "query A($a: [Int!]! = [1, 2] @b(c: 1) @d, $b: B) {\n  a\n}",
    );
    prints(
        "query A($a:A=1 \"d\"$b:B@c){a}",
        "query A(\n  $a: A = 1\n  \"d\"\n  $b: B @c\n) {\n  a\n}",
    );
    prints("query(\"d\"$a:A)@b{a}", "query (\n  \"d\"\n  $a: A\n) @b {\n  a\n}");
}

#[test]
fn fragments() {
    prints("fragment A on B{a}", "fragment A on B {\n  a\n}");
    prints("\"d\"fragment A on on@c@d{a}", "\"d\"\nfragment A on on @c @d {\n  a\n}");
}

/// A selection set with nothing in it is `{}`, wherever it stands.
#[test]
fn empty_selection_sets() {
    prints("{ }", "{}");
    prints("query { # nothing\n }", "query {}");
    prints("fragment A on B{}", "fragment A on B {}");
    prints("{a{}...{}...on A{}}", "{\n  a {}\n  ... {}\n  ... on A {}\n}");
}

/// Each level is two spaces deeper.
#[test]
fn selections() {
    prints("{a b:c d{e{f}g}}", "{\n  a\n  b: c\n  d {\n    e {\n      f\n    }\n    g\n  }\n}");
    prints("{a:b(c:1,d:$e)@f(g:2)@h{i}}", "{\n  a: b(c: 1, d: $e) @f(g: 2) @h {\n    i\n  }\n}");
    prints(
        "{...A...B@c(d:1)...on C@d{e}...@f{g}...{h}}",
        "{\n  ...A\n  ...B @c(d: 1)\n  ... on C @d {\n    e\n  }\n  ... @f {\n    g\n  }\n  ... {\n    h\n  }\n}",
    );
}

// ---- Values and types -------------------------------------------------------------------

/// Names and numbers are written as they were.
#[test]
fn scalar_values() {
    for same in ["$a", "0", "-0", "123456789012345678901234567890", "1.0", "1.50", "-0.0E+01", "1e-9", "1E9", "true", "false", "null", "RED", "on", "True", "\"\"", "\"a\""] {
        value_prints(same, same);
    }
}

#[test]
fn lists_and_objects() {
    value_prints("[ ]", "[]");
    value_prints("{ }", "{}");
    value_prints("[1 2,,3]", "[1, 2, 3]");
    value_prints("[[1][]{}]", "[[1], [], {}]");
    value_prints("{a:1 b:{c:[$d]}}", "{a: 1, b: {c: [$d]}}");
}

#[test]
fn types() {
    let most = format!("{}A!{}", "[".repeat(63), "]!".repeat(63));
    for same in ["A", "A!", "[A]", "[A!]", "[A]!", "[A!]!", "[[A]!]", "[[A!]]!", "[[[A]!]!]", &most] {
        let document = read(&format!("query($a:{same}){{a}}"));
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!("an operation") };
        assert_eq!(query.variable_definitions().get(0).unwrap().ty().to_string(), same);
        stays(&format!("query ($a: {same}) {{\n  a\n}}"));
    }
    prints("input A { b: [ [ C ! ] , ] ! }", "input A {\n  b: [[C!]]!\n}");
}

// ---- Type system ------------------------------------------------------------------------

#[test]
fn schemas() {
    prints("schema{query:A}", "schema {\n  query: A\n}");
    prints(
        "\"d\"schema@a(b:1)@c{query:A mutation:B subscription:C}",
        "\"d\"\nschema @a(b: 1) @c {\n  query: A\n  mutation: B\n  subscription: C\n}",
    );
    prints("extend schema@a", "extend schema @a");
    prints("extend schema{query:A}", "extend schema {\n  query: A\n}");
    prints("extend schema@a{query:A}", "extend schema @a {\n  query: A\n}");
}

#[test]
fn scalars() {
    stays("scalar A");
    prints("\"d\"scalar A@b@c", "\"d\"\nscalar A @b @c");
    prints("extend scalar A@b", "extend scalar A @b");
}

/// Objects and interfaces differ in their keyword only.
#[test]
fn objects_and_interfaces() {
    for keyword in ["type", "interface"] {
        stays(&format!("{keyword} A"));
        stays(&format!("{keyword} A implements B"));
        stays(&format!("{keyword} A @b"));
        prints(&format!("{keyword} A implements&B&C@d{{e:F}}"), &format!("{keyword} A implements B & C @d {{\n  e: F\n}}"));
        prints(&format!("\"d\"{keyword} A{{b:C}}"), &format!("\"d\"\n{keyword} A {{\n  b: C\n}}"));
        stays(&format!("extend {keyword} A implements B & C"));
        stays(&format!("extend {keyword} A @b"));
        prints(&format!("extend {keyword} A{{b:C}}"), &format!("extend {keyword} A {{\n  b: C\n}}"));
    }
}

/// Argument definitions stand on one line, unless one of them has a description.
#[test]
fn field_definitions() {
    prints(
        "type A{\"d\"a:B@c b(c:D=1@e,f:[G]):H!}",
        "type A {\n  \"d\"\n  a: B @c\n  b(c: D = 1 @e, f: [G]): H!\n}",
    );
    prints(
        "type A{a(b:C \"d\"e:F=1@g):H@i j:K}",
        "type A {\n  a(\n    b: C\n    \"d\"\n    e: F = 1 @g\n  ): H @i\n  j: K\n}",
    );
}

#[test]
fn unions() {
    stays("union A");
    stays("union A @b");
    prints("union A=B", "union A = B");
    prints("\"d\"union A@b=|B|C|D", "\"d\"\nunion A @b = B | C | D");
    prints("extend union A=|B", "extend union A = B");
    stays("extend union A @b");
}

#[test]
fn enums() {
    stays("enum A");
    prints("\"d\"enum A@b{C\"e\"F@g}", "\"d\"\nenum A @b {\n  C\n  \"e\"\n  F @g\n}");
    prints("extend enum A{B}", "extend enum A {\n  B\n}");
    stays("extend enum A @b");
}

#[test]
fn input_objects() {
    stays("input A");
    prints("\"d\"input A@b{c:D=[1]@e\"f\"g:H}", "\"d\"\ninput A @b {\n  c: D = [1] @e\n  \"f\"\n  g: H\n}");
    prints("extend input A{b:C}", "extend input A {\n  b: C\n}");
    stays("extend input A @b");
}

#[test]
fn directive_definitions() {
    prints("directive@a on|FIELD", "directive @a on FIELD");
    prints("directive@a repeatable on FIELD|QUERY", "directive @a repeatable on FIELD | QUERY");
    prints(
        "\"d\"directive@a(b:C=1,d:E)@f@g repeatable on SCHEMA",
        "\"d\"\ndirective @a(b: C = 1, d: E) @f @g repeatable on SCHEMA",
    );
    prints(
        "directive@a(b:C \"d\"e:F)on ENUM",
        "directive @a(\n  b: C\n  \"d\"\n  e: F\n) on ENUM",
    );
    prints("extend directive@a@b(c:1)@d", "extend directive @a @b(c: 1) @d");
}

// ---- Quoted strings ---------------------------------------------------------------------

/// A quote, a backslash and the control characters with a name are written by their short
/// escapes, however they were written.
#[test]
fn short_escapes() {
    value_prints(r#""\"\\\b\f\n\r\t""#, r#""\"\\\b\f\n\r\t""#);
    value_prints(r#""\u0022\u005c\u0008\u000C\u{a}\u{D}\u0009""#, r#""\"\\\b\f\n\r\t""#);
    value_prints("\"a\tb\"", r#""a\tb""#);
}

/// Every other control character is `\uXXXX`, and nothing else is escaped: each character up
/// to U+0100 is checked, and the first and last of every length in UTF-8.
#[test]
fn escapes_that_are_needed_and_no_others() {
    let others = ['\u{7ff}', '\u{800}', '\u{2028}', '\u{2029}', '\u{d7ff}', '\u{e000}', '\u{feff}', '\u{ffff}', '\u{10000}', '😀', '\u{10ffff}'];
    for c in ('\0'..='\u{100}').chain(others) {
        if cfg!(miri) && u32::from(c) % 16 != 15 {
            continue;
        }
        let expected = match c {
            '"' => r#"\""#.to_owned(),
            '\\' => r"\\".to_owned(),
            '\u{8}' => r"\b".to_owned(),
            '\u{c}' => r"\f".to_owned(),
            '\n' => r"\n".to_owned(),
            '\r' => r"\r".to_owned(),
            '\t' => r"\t".to_owned(),
            '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' => format!("\\u{:04X}", c as u32),
            _ => c.to_string(),
        };
        value_prints(&format!("\"a\\u{{{:x}}}b\"", c as u32), &format!("\"a{expected}b\""));
    }
}

/// An escape that is not needed is replaced by its character.
#[test]
fn escapes_that_are_not_needed() {
    value_prints(r#""\/ \u0041 \u{e9} \uD83D\uDE00""#, "\"/ A é 😀\"");
}

// ---- Block strings ----------------------------------------------------------------------

/// The block string written `text` has `value`, and prints as `expected` on its own.
///
/// It keeps its value as an argument, as an argument three levels deep, as a default value,
/// and as the description of a type, of a field and of the argument of a field.
#[track_caller]
fn block(text: &str, value: &str, expected: &str) {
    assert_eq!(string_value(text), value, "the value of {text}");
    let document = read(&format!("{{ a(b: {text}) }}"));
    let printed = first_value(&document).to_string();
    assert_eq!(printed, expected, "\n--- printed:\n{printed}\n--- expected:\n{expected}\n");
    assert_eq!(string_value(&printed), value, "the value of {printed}");
    let places = [
        format!("{{ a(b: {text}) }}"),
        format!("{{ a {{ b {{ c(d: [{{e: {text}}}]) }} }} }}"),
        format!("query ($a: A = {text}) {{ a }}"),
        format!("query ({text} $a: A) {{ a }}"),
        format!("{text} type A {{ {text} b({text} c: D = {text}): E }}"),
        format!("enum A {{ {text} B }}"),
    ];
    for place in places {
        let document = read(&place);
        let printed = document.to_string();
        let again = read(&printed);
        assert_eq!(dump(&again), dump(&document), "{place}\nprinted:\n{printed}");
        assert_eq!(again.to_string(), printed);
    }
}

/// A block string of one line stays on it.
#[test]
fn a_block_string_of_one_line() {
    block(r#""""a""""#, "a", r#""""a""""#);
    block("\"\"\"\n  a\n\"\"\"", "a", r#""""a""""#);
    block(r#""""a "b" \n \u0041 é😀""""#, r#"a "b" \n \u0041 é😀"#, r#""""a "b" \n \u0041 é😀""""#);
}

/// With more lines, each has a line of its own, and so do the closing quotes.
#[test]
fn a_block_string_of_more_lines() {
    block("\"\"\"a\nb\"\"\"", "a\nb", "\"\"\"\na\nb\n\"\"\"");
    block("\"\"\"\n    a\n      b\r\n    c\r\"\"\"", "a\n  b\nc", "\"\"\"\na\n  b\nc\n\"\"\"");
}

#[test]
fn an_empty_block_string() {
    block(r#""""""""#, "", r#""""""""#);
    block("\"\"\"  \n\t\n \"\"\"", "", r#""""""""#);
}

/// A quote at the end would run into the closing ones, so they go to the next line.
#[test]
fn a_block_string_that_ends_in_a_quote() {
    block("\"\"\"a\"\n\"\"\"", "a\"", "\"\"\"a\"\n\"\"\"");
    block("\"\"\"a\"\"\n\"\"\"", "a\"\"", "\"\"\"a\"\"\n\"\"\"");
    block("\"\"\"\n\"\n\"\"\"", "\"", "\"\"\"\"\n\"\"\"");
    block("\"\"\"a\nb\"\n\"\"\"", "a\nb\"", "\"\"\"\na\nb\"\n\"\"\"");
}

/// A backslash at the end would escape the closing quotes, so they go to the next line.
#[test]
fn a_block_string_that_ends_in_a_backslash() {
    block("\"\"\"a\\\n\"\"\"", "a\\", "\"\"\"a\\\n\"\"\"");
    block("\"\"\"\\\\\n\"\"\"", "\\\\", "\"\"\"\\\\\n\"\"\"");
    block("\"\"\"a\nb\\\n\"\"\"", "a\nb\\", "\"\"\"\na\nb\\\n\"\"\"");
}

/// Three quotes are escaped at the start, in the middle and at the end, next to other quotes
/// and to backslashes.
#[test]
fn a_block_string_with_three_quotes() {
    block(r#""""a \""" b""""#, r#"a """ b"#, r#""""a \""" b""""#);
    block(r#""""\"""a""""#, r#""""a"#, r#""""\"""a""""#);
    block(r#""""a\"""""""#, r#"a""""#, "\"\"\"a\\\"\"\"\n\"\"\"");
    block(r#""""\"""\"""""""#, r#""""""""#, "\"\"\"\\\"\"\"\\\"\"\"\n\"\"\"");
    block("\"\"\"a\"\"\\\"\"\"b\"\"\"", "a\"\"\"\"\"b", "\"\"\"a\\\"\"\"\"\"b\"\"\"");
    block(r#""""a\\"""b""""#, r#"a\"""b"#, r#""""a\\"""b""""#);
    block("\"\"\"a\n\\\"\"\"\"\"\"", "a\n\"\"\"", "\"\"\"\na\n\\\"\"\"\n\"\"\"");
}

/// The spaces a first line starts with are part of the value, alone and before other lines.
#[test]
fn a_block_string_with_an_indented_first_line() {
    block(r#""""  a""""#, "  a", r#""""  a""""#);
    block("\"\"\"\t a\"\n\"\"\"", "\t a\"", "\"\"\"\t a\"\n\"\"\"");
    block("\"\"\"  a\nb\"\"\"", "  a\nb", "\"\"\"\n  a\nb\n\"\"\"");
    block("\"\"\"  a\n    b\n      c\"\"\"", "  a\nb\n  c", "\"\"\"\n  a\nb\n  c\n\"\"\"");
    block("\"\"\"\n    a\n  b\"\"\"", "  a\nb", "\"\"\"\n  a\nb\n\"\"\"");
}

/// Lines of spaces in the middle keep the spaces that are left once the shared indentation is
/// off, and an empty line gets none.
#[test]
fn a_block_string_with_blank_lines_in_the_middle() {
    block("\"\"\"a\n\nb\"\"\"", "a\n\nb", "\"\"\"\na\n\nb\n\"\"\"");
    block("\"\"\"a\n   \nb\"\"\"", "a\n   \nb", "\"\"\"\na\n   \nb\n\"\"\"");
    block("\"\"\"\n  a\n     \n \n  b\"\"\"", "a\n   \n\nb", "\"\"\"\na\n   \n\nb\n\"\"\"");
    prints("\"\"\"a\n\n b\"\"\" type A { \"\"\"c\n\nd\"\"\" e: F }", "\"\"\"\na\n\nb\n\"\"\"\ntype A {\n  \"\"\"\n  c\n\n  d\n  \"\"\"\n  e: F\n}");
}

#[test]
fn a_block_string_with_trailing_spaces() {
    block("\"\"\"a  \"\"\"", "a  ", "\"\"\"a  \"\"\"");
    block("\"\"\"a \nb\t \n  \"\"\"", "a \nb\t ", "\"\"\"\na \nb\t \n\"\"\"");
}

/// A block string keeps the characters that a quoted string would escape.
#[test]
fn a_block_string_with_control_characters() {
    block("\"\"\"a\0\u{8}\t\u{7f}\u{85}\u{2028}b\"\"\"", "a\0\u{8}\t\u{7f}\u{85}\u{2028}b", "\"\"\"a\0\u{8}\t\u{7f}\u{85}\u{2028}b\"\"\"");
}

/// Lines and closing quotes of a block string stand under what it belongs to.
#[test]
fn a_block_string_is_indented_with_what_is_around_it() {
    prints(
        "{a{b{c(d:\"\"\"e\n f\n  g\"\"\",h:1)}}}",
        "{\n  a {\n    b {\n      c(d: \"\"\"\n      e\n      f\n       g\n      \"\"\", h: 1)\n    }\n  }\n}",
    );
    prints(
        "{a{b(c:\"\"\"d\\\n\"\"\")}}",
        "{\n  a {\n    b(c: \"\"\"d\\\n    \"\"\")\n  }\n}",
    );
    prints(
        "type A{b(\"\"\"c\nd\"\"\"e:F=\"\"\"g\nh\"\"\"):I}",
        "type A {\n  b(\n    \"\"\"\n    c\n    d\n    \"\"\"\n    e: F = \"\"\"\n    g\n    h\n    \"\"\"\n  ): I\n}",
    );
}

/// A quoted string stays quoted and a block string stays a block, though either could say
/// what the other does.
#[test]
fn the_form_of_a_string_is_kept() {
    value_prints(r#""a\nb""#, r#""a\nb""#);
    value_prints(r#""""a""""#, r#""""a""""#);
}
