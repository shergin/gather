//! What stands between tokens, and every token that is not a string: punctuators, names and
//! numbers. The lexer is private, so all of it is seen through documents and errors.

use manifold_syntax::{Definition, Document, ErrorKind, Field, List, Location, Selection, Span, Value, ValueKind};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source` as a document.
#[track_caller]
fn parse(source: &str) -> Document {
    source.parse().unwrap_or_else(|error| panic!("{source:?} is refused: {error}"))
}

/// `source` is refused as wrong syntax, and the error covers `wrong`, which starts at `start`.
#[track_caller]
fn refused(source: &str, start: usize, wrong: &str) {
    let Err(error) = source.parse::<Document>() else { panic!("{source:?} is accepted") };
    let span = Span::new(start as u32, (start + wrong.len()) as u32);
    assert_eq!(error.kind(), ErrorKind::Syntax, "for {source:?}: {error}");
    assert_eq!(error.span(), span, "for {source:?}: {error}");
    assert_eq!(span.text(source), wrong, "for {source:?}: the test expects another text");
    assert_eq!(error.location(), Location::of(source, span.start), "for {source:?}: {error}");
}

/// The selections of the first definition, which is an operation.
#[track_caller]
fn selections(document: &Document) -> List<'_, Selection<'_>> {
    let Some(Definition::Operation(operation)) = document.definitions().get(0) else { panic!("{:?} does not start with an operation", document.source()) };
    operation.selection_set()
}

/// The names of the fields of the first operation.
#[track_caller]
fn field_names(document: &Document) -> Vec<&str> {
    let name = |selection| match selection {
        Selection::Field(field) => field.name().as_str(),
        other => panic!("{other:?} is not a field"),
    };
    selections(document).iter().map(name).collect()
}

/// The first field of the first operation.
#[track_caller]
fn first_field(document: &Document) -> Field<'_> {
    let Some(Selection::Field(field)) = selections(document).get(0) else { panic!("{:?} does not start with a field", document.source()) };
    field
}

/// The value of the first argument of the first field.
#[track_caller]
fn first_argument(document: &Document) -> Value<'_> {
    first_field(document).arguments().get(0).expect("an argument").value()
}

/// What a value is, as text that tells the kinds apart. A list shows its items.
fn describe(value: Value<'_>) -> String {
    match value.kind() {
        ValueKind::Variable(name) => format!("variable {name}"),
        ValueKind::Int(text) => format!("int {text}"),
        ValueKind::Float(text) => format!("float {text}"),
        ValueKind::String(string) => format!("string {}", string.raw()),
        ValueKind::Boolean(value) => format!("boolean {value}"),
        ValueKind::Null => "null".to_owned(),
        ValueKind::Enum(name) => format!("enum {name}"),
        ValueKind::List(items) => format!("[{}]", items.iter().map(describe).collect::<Vec<_>>().join(", ")),
        ValueKind::Object(fields) => {
            let fields = fields.iter().map(|field| format!("{}: {}", field.name(), describe(field.value())));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
        }
    }
}

/// The tokens of a document that uses every punctuator, one to a word.
const TOKENS: &str = "query Q ( $ v : [ Int ! ] = [ 1 2.5 ] @ d ) { a : b ( c : $ v d : { e : E } ) @ f ... F ... on T { g } } \
    fragment F on T { h } type T implements A & B { x : Int } union U = | A | B directive @ d on FIELD";

/// `TOKENS` with `between` before, between and after all of them.
fn spread_out(between: &str) -> String {
    let mut source = between.to_owned();
    for token in TOKENS.split_whitespace() {
        source.push_str(token);
        source.push_str(between);
    }
    source
}

// ---------------------------------------------------------------------------------------
// Between tokens
// ---------------------------------------------------------------------------------------

/// Everything the grammar ignores may stand before, between and after any tokens, in any
/// number, and changes nothing.
#[test]
fn ignored_things_may_stand_between_any_tokens() {
    let expected = parse(TOKENS).to_string();
    let ignored = [
        " ",
        "\t",
        "\n",
        "\r",
        "\r\n",
        "\n\r",
        ",",
        ",,,,",
        "\u{feff}",
        "\u{feff}\u{feff}",
        "#\n",
        "#\r",
        "#\r\n",
        "# a comment\n",
        "# one\n# two\r# three\r\n",
        "## } ) ] \" \"\"\" \\ \\u{ ... ? \u{0}\u{7f}\u{85}\u{2028}\u{feff} \u{e9}\u{1f980}\n",
        " \t,\r\n\u{feff}, # mixed\n\t ,",
    ];
    for between in ignored {
        assert_eq!(parse(&spread_out(between)).to_string(), expected, "with {between:?} between tokens");
    }
}

/// Nothing has to stand between two tokens unless both are names or numbers.
#[test]
fn punctuators_need_nothing_around_them() {
    let wordy = |c: char| c == '_' || c.is_ascii_alphanumeric();
    let mut compact = String::new();
    for token in TOKENS.split_whitespace() {
        if compact.ends_with(wordy) && token.starts_with(wordy) {
            compact.push(' ');
        }
        compact.push_str(token);
    }
    assert!(compact.contains("[Int!]=[1 2.5]@d){a:b(c:$v d:{e:E})@f...F...on T{g}}fragment"), "{compact}");
    assert_eq!(parse(&compact).to_string(), parse(TOKENS).to_string());
}

/// Each ignored character ends a name, so the names on its two sides are two.
#[test]
fn ignored_things_separate_names() {
    for between in [" ", "\t", "\n", "\r", "\r\n", ",", "\u{feff}", "#\n"] {
        let document = parse(&format!("{{a{between}b}}"));
        assert_eq!(field_names(&document), ["a", "b"], "with {between:?} between them");
    }
}

/// A comment runs to the line feed or the carriage return that ends its line, and nothing
/// else ends it.
#[test]
fn a_comment_hides_the_rest_of_its_line() {
    for end in ["\n", "\r", "\r\n"] {
        let document = parse(&format!("{{ a # b }} \" {end} c }}"));
        assert_eq!(field_names(&document), ["a", "c"], "for a line that ends in {end:?}");
    }
    for other in ["\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}", "\\n", "#"] {
        let document = parse(&format!("{{ a # b {other} c \n d }}"));
        assert_eq!(field_names(&document), ["a", "d"], "for {other:?} in a comment");
    }
}

/// The last line may be a comment that no line terminator ends.
#[test]
fn a_comment_may_end_the_text() {
    for comment in ["#", "# the end", "#}", "# \u{1f980}", "# one\n#"] {
        assert_eq!(field_names(&parse(&format!("{{ a }}{comment}"))), ["a"], "for {comment:?}");
    }
}

/// A text of nothing but ignored things has no definition, and the error is at its end.
#[test]
fn a_text_without_tokens_is_refused_at_its_end() {
    for source in ["", " ", "\t\n\r,", "\u{feff}", "# { a }", "# { a }\n\n"] {
        refused(source, source.len(), "");
    }
}

/// An ignored thing inside a token splits it.
#[test]
fn ignored_things_do_not_stand_inside_tokens() {
    refused("{ .. .F }", 2, ".");
    refused("{ .\n..F }", 2, ".");
    refused("{ a(b: - 1) }", 8, " ");
    refused("{ a(b: 1. 5) }", 9, " ");
    refused("{ a(b: 1.,5) }", 9, ",");
    refused("{ a(b: 1e 5) }", 9, " ");
    refused("{ a(b: 1e+\n5) }", 10, "\n");
}

// ---------------------------------------------------------------------------------------
// Punctuators
// ---------------------------------------------------------------------------------------

/// Each punctuator does its work where the grammar has it.
#[test]
fn each_punctuator_where_it_belongs() {
    let document = parse("query($v:[Int!]=[1]){a:b(c:$v)@d...F}");
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
    let variable = query.variable_definitions().get(0).unwrap();
    assert_eq!(variable.name(), "v");
    assert_eq!((variable.ty().depth(), variable.ty().nullable(0), variable.ty().nullable(1)), (1, true, false));
    assert_eq!(describe(variable.default_value().unwrap()), "[int 1]");
    let field = first_field(&document);
    assert_eq!((field.alias().unwrap().as_str(), field.name().as_str()), ("a", "b"));
    assert_eq!(describe(first_argument(&document)), "variable v");
    assert_eq!(field.directives().get(0).unwrap().name(), "d");
    let Some(Selection::FragmentSpread(spread)) = query.selection_set().get(1) else { panic!() };
    assert_eq!(spread.name(), "F");

    let document = parse("type T implements&A&B union U=|A|B");
    let Some(Definition::Type(object)) = document.definitions().get(0) else { panic!() };
    assert_eq!(object.implements().iter().map(|name| name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    let Some(Definition::Type(union)) = document.definitions().get(1) else { panic!() };
    assert_eq!(union.members().iter().map(|name| name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
}

/// Each punctuator is one token: where it does not belong, the error covers all of it and
/// nothing more.
#[test]
fn each_punctuator_where_it_does_not_belong() {
    for punctuator in ["!", "$", "&", "(", ")", "...", ":", "=", "@", "[", "]", "|", "}"] {
        refused(&format!("{punctuator} {{ a }}"), 0, punctuator);
    }
    for punctuator in ["!", "$", "&", ")", "=", "[", "]", "|"] {
        refused(&format!("{{ a{punctuator}{punctuator} }}"), 3, punctuator);
    }
    refused("{ a(b: {{", 8, "{");
}

/// Three dots are a spread, and four are a spread and a dot.
#[test]
fn a_dot_alone_is_refused() {
    refused("{ . }", 2, ".");
    refused("{ .. }", 2, ".");
    refused("{ .a }", 2, ".");
    refused("{ ..a }", 2, ".");
    refused("{ a.b }", 3, ".");
    refused("{ ....F }", 5, ".");
    refused("{ a } .", 6, ".");
    refused("{ a } ..", 6, ".");
}

/// A character that starts no token is refused, wherever it stands, and the error covers all
/// of its bytes.
#[test]
fn characters_that_are_not_in_the_language() {
    // Every ASCII character that starts no token and is not ignored.
    let known = "!$&()[]{}:=@|.\"-_#, \t\n\r";
    let ascii = (0..=0x7f).map(char::from).filter(|&c| !known.contains(c) && !c.is_ascii_alphanumeric());
    let ascii: Vec<char> = ascii.collect();
    assert!("?%;~`<>'*+/\\^\0\u{b}\u{c}\u{1b}\u{7f}".chars().all(|c| ascii.contains(&c)));
    // Letters, digits, white space and line ends of Unicode mean nothing here. The last few
    // start with the same byte as a byte order mark.
    let others = "\u{80}\u{85}\u{a0}\u{e9}\u{df}\u{3bb}\u{416}\u{660}\u{200b}\u{2028}\u{2029}\u{3000}\u{4e2d}\u{ff10}\
        \u{ff21}\u{f000}\u{fefe}\u{ff00}\u{fffe}\u{fffd}\u{1d400}\u{1f980}\u{10ffff}";
    for c in ascii.into_iter().chain(others.chars()) {
        let wrong = c.to_string();
        for (before, after) in [("", "{ a }"), ("{ ", " a }"), ("{ a", "b }"), ("{ a(b: ", ") }"), ("{ a(b: 1", ") }"), ("{ a } ", "")] {
            refused(&format!("{before}{c}{after}"), before.len(), &wrong);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------------------

/// A name is letters, digits and underscores, and does not start with a digit.
#[test]
fn names() {
    let letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let long = "x".repeat(10_000);
    for name in ["_", "__", "__typename", "a", "Z", "a1", "a1b2c3", "_0", "snake_case_9", letters, "_0123456789", &long] {
        assert_eq!(field_names(&parse(&format!("{{{name}}}"))), [name]);
    }
}

/// A name takes every character it can: a keyword with more behind it is another name.
#[test]
fn a_name_is_as_long_as_it_can_be() {
    assert_eq!(field_names(&parse("{ab a b a1 a_b}")), ["ab", "a", "b", "a1", "a_b"]);
    for word in ["querya", "query_", "query1", "fragments", "extends", "typeT", "Query"] {
        refused(&format!("{word} {{ a }}"), 0, word);
    }
    let document = parse("{ a(b: [trues, true1, nulls, null_, False]) ...onT ...on_ }");
    assert_eq!(describe(first_argument(&document)), "[enum trues, enum true1, enum nulls, enum null_, enum False]");
    let Some(Selection::FragmentSpread(spread)) = selections(&document).get(1) else { panic!() };
    assert_eq!(spread.name(), "onT");
}

/// No word is reserved: a keyword is a name wherever the grammar wants a name.
#[test]
fn keywords_are_names() {
    let words = [
        "query",
        "mutation",
        "subscription",
        "fragment",
        "on",
        "true",
        "false",
        "null",
        "schema",
        "extend",
        "scalar",
        "type",
        "interface",
        "union",
        "enum",
        "input",
        "directive",
        "implements",
        "repeatable",
    ];
    for word in words {
        let source = format!("query {word}(${word}: {word}) {{ {word}: {word}({word}: {{{word}: ${word}}}) @{word} }}");
        let document = parse(&source);
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        assert_eq!(query.name().unwrap(), word);
        assert_eq!(query.variable_definitions().get(0).unwrap().name(), word);
        assert_eq!(query.variable_definitions().get(0).unwrap().ty().name(), word);
        let field = first_field(&document);
        assert_eq!((field.alias().unwrap().as_str(), field.name().as_str()), (word, word));
        assert_eq!(field.arguments().get(0).unwrap().name(), word);
        assert_eq!(describe(first_argument(&document)), format!("{{{word}: variable {word}}}"));
        assert_eq!(field.directives().get(0).unwrap().name(), word);
    }
}

// ---------------------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------------------

const INTS: [&str; 9] = ["0", "-0", "7", "-7", "10", "-123", "9007199254740993", "1234567890123456789012345678901234567890", "-1000"];

const FLOATS: [&str; 17] = [
    "1.0",
    "0.5",
    "-0.5",
    "0.0",
    "-0.0",
    "1.500",
    "0.007",
    "1e5",
    "1E5",
    "1e+5",
    "1e-5",
    "0e0",
    "1e007",
    "1.5e10",
    "1.5E-10",
    "-0.0e0",
    "1234567890123456789012345678901234567890.1234567890e+1234567890",
];

/// Every form of a number, as what it is: an integer has no fraction and no exponent.
fn numbers() -> impl Iterator<Item = (&'static str, String)> {
    let ints = INTS.into_iter().map(|text| (text, format!("int {text}")));
    ints.chain(FLOATS.into_iter().map(|text| (text, format!("float {text}"))))
}

/// A number keeps its text exactly, whatever its size and precision.
#[test]
fn numbers_keep_their_text() {
    for (text, expected) in numbers() {
        assert_eq!(describe(first_argument(&parse(&format!("{{ a(b: {text}) }}")))), expected);
    }
}

/// What may stand right after a number: anything ignored, and any token that a number could
/// not go on with.
#[test]
fn what_may_follow_a_number() {
    let followers = [
        ("]", ""),
        (",]", ""),
        (" ]", ""),
        ("\t]", ""),
        ("\n]", ""),
        ("\r]", ""),
        ("\u{feff}]", ""),
        ("#1\n]", ""),
        ("\"s\"]", ", string s"),
        ("$v]", ", variable v"),
        ("[]]", ", []"),
        ("{}]", ", {}"),
        ("-1]", ", int -1"),
    ];
    for (text, expected) in numbers() {
        for (after, more) in followers {
            let document = parse(&format!("{{a(b:[{text}{after})}}"));
            assert_eq!(describe(first_argument(&document)), format!("[{expected}{more}]"), "for {text:?} and {after:?}");
        }
        assert_eq!(describe(first_argument(&parse(&format!("{{a(b:{text})}}")))), expected);
        assert_eq!(describe(first_argument(&parse(&format!("{{a(b:{{c:{text}}})}}")))), format!("{{c: {expected}}}"));
        let document = parse(&format!("query($v:Int={text}@d$w:Int={text}$x:Int){{a}}"));
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        assert_eq!(query.variable_definitions().len(), 3);
        for variable in query.variable_definitions().iter().take(2) {
            assert_eq!(describe(variable.default_value().unwrap()), expected);
        }
    }
}

/// What looks like a number and is none is refused at the character that spoils it.
#[test]
fn malformed_numbers() {
    // The text, where in it the error starts, and what the error covers. `)` is what follows
    // the text.
    let cases = [
        // A zero at the start stands alone. The error is at that zero.
        ("00", 0, "0"),
        ("01", 0, "0"),
        ("-01", 1, "0"),
        ("00.5", 0, "0"),
        ("01e5", 0, "0"),
        // A sign needs a digit, and `+` is no sign outside an exponent.
        ("-", 1, ")"),
        ("-a", 1, "a"),
        ("--1", 1, "-"),
        ("-.5", 1, "."),
        ("-\u{e9}", 1, "\u{e9}"),
        ("+1", 0, "+"),
        // A dot needs a digit on both sides.
        ("1.", 2, ")"),
        (".5", 0, "."),
        ("1.e5", 2, "e"),
        ("1.-5", 2, "-"),
        ("1._", 2, "_"),
        ("1..2", 2, "."),
        ("1...", 2, "."),
        // An exponent needs a digit.
        ("1e", 2, ")"),
        ("1E", 2, ")"),
        ("1e+", 3, ")"),
        ("1e-", 3, ")"),
        ("1e+-5", 3, "-"),
        ("1e.5", 2, "."),
        ("1ee5", 2, "e"),
        ("1.5e", 4, ")"),
        ("1.5e\u{1f980}", 4, "\u{1f980}"),
        // A number does not run into a name or another dot.
        ("0x1F", 1, "x"),
        ("0b1", 1, "b"),
        ("-0x1", 2, "x"),
        ("1_000", 1, "_"),
        ("123abc", 3, "a"),
        ("1.0f", 3, "f"),
        ("1.2.3", 3, "."),
        ("1.0...", 3, "."),
        ("1e5.0", 3, "."),
        ("1e5e5", 3, "e"),
        ("1e5_", 3, "_"),
    ];
    for (text, at, wrong) in cases {
        let before = "{ a(b: ";
        refused(&format!("{before}{text}) }}"), before.len() + at, wrong);
    }
}

/// A number that the end of the text cuts short is refused at the end.
#[test]
fn numbers_cut_short_by_the_end_of_the_text() {
    for text in ["-", "1.", "-1.", "1e", "1e+", "1.5E-"] {
        let source = format!("{{ a(b: {text}");
        refused(&source, source.len(), "");
    }
}
