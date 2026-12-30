//! Where things are: spans, lines and columns, the spans of what a document hands out, and
//! what an error says about its place.

use gather_syntax::{Budget, Definition, Document, Error, ErrorKind, Location, Selection, Span, ValueKind};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source` as a document.
#[track_caller]
fn parse(source: &str) -> Document {
    source.parse().unwrap_or_else(|error| panic!("{source:?} is refused: {error}"))
}

/// Why `source` is refused.
#[track_caller]
fn refusal(source: &str, budget: Budget) -> Error {
    match Document::parse(source, budget) {
        Ok(_) => panic!("{source:?} is accepted"),
        Err(error) => error,
    }
}

/// `span` is the one place in `source` that reads `text`.
#[track_caller]
fn check_span(source: &str, span: Span, text: &str) {
    assert_eq!(source.matches(text).count(), 1, "{text:?} has to stand in the source once");
    let start = source.find(text).unwrap();
    assert_eq!(span, Span::new(start as u32, (start + text.len()) as u32), "got {:?}, not {text:?}", span.text(source));
}

fn at(line: u32, column: u32) -> Location {
    Location { line, column }
}

// ---------------------------------------------------------------------------------------
// Spans
// ---------------------------------------------------------------------------------------

/// A span is two offsets, and counts bytes.
#[test]
fn spans_count_bytes() {
    let span = Span::new(2, 7);
    assert_eq!((span.start, span.end, span.len(), span.is_empty()), (2, 7, 5, false));
    assert_eq!(span.text("a \u{e9}\u{4e2d} b"), "\u{e9}\u{4e2d}");
    let empty = Span::new(3, 3);
    assert_eq!((empty.len(), empty.is_empty(), empty.text("abcdef")), (0, true, ""));
    assert_eq!(Span::default(), Span::new(0, 0));
    let whole = Span::new(0, u32::MAX);
    assert_eq!((whole.len(), whole.is_empty()), (u32::MAX as usize, false));
}

/// A span that ends before it starts is empty.
#[test]
fn spans_the_wrong_way_round_are_empty() {
    let span = Span::new(7, 2);
    assert_eq!((span.len(), span.is_empty(), span.text("abcdefghij")), (0, true, ""));
}

/// A span that does not fit a text covers nothing of it.
#[test]
fn spans_that_do_not_fit_the_text() {
    // "a", two bytes, "b", four bytes.
    let source = "a\u{e9}b\u{1f980}";
    assert_eq!(Span::new(0, 8).text(source), source);
    let misfits = [(0, 9), (8, 9), (9, 9), (100, 200), (0, u32::MAX), (u32::MAX, u32::MAX), (0, 2), (2, 3), (2, 2), (4, 6), (5, 8)];
    for (start, end) in misfits {
        assert_eq!(Span::new(start, end).text(source), "", "for {start}..{end}");
    }
    assert_eq!(Span::new(0, 1).text(""), "");
}

// ---------------------------------------------------------------------------------------
// Lines and columns
// ---------------------------------------------------------------------------------------

/// `Location::of` and `Document::location` both give each offset of `cases` in `source` the
/// line and column beside it.
#[track_caller]
fn check_locations(source: &str, cases: &[(u32, u32, u32)]) {
    let document = parse(source);
    for &(offset, line, column) in cases {
        assert_eq!(Location::of(source, offset), at(line, column), "for offset {offset} of {source:?}");
        assert_eq!(document.location(offset), at(line, column), "for offset {offset} of the document {source:?}");
    }
}

/// Lines and columns are counted from 1, and the offset at the end of the text has a place
/// too.
#[test]
fn locations_on_one_line() {
    check_locations("{ab}", &[(0, 1, 1), (1, 1, 2), (3, 1, 4), (4, 1, 5)]);
    assert_eq!(Location::of("", 0), at(1, 1));
}

/// An offset past the end is the place of the end.
#[test]
fn locations_past_the_end() {
    check_locations("{ab}", &[(5, 1, 5), (100, 1, 5), (u32::MAX, 1, 5)]);
    check_locations("{ab}\n", &[(5, 2, 1), (6, 2, 1), (u32::MAX, 2, 1)]);
    assert_eq!(Location::of("", 7), at(1, 1));
}

/// A line ends after a line feed, after a carriage return, or after the two together. The
/// terminator itself stands at the end of the line it ends.
#[test]
fn locations_on_many_lines() {
    for end in ["\n", "\r"] {
        let source = format!("{{{end}a{end}{end}bc}}");
        check_locations(&source, &[(0, 1, 1), (1, 1, 2), (2, 2, 1), (3, 2, 2), (4, 3, 1), (5, 4, 1), (6, 4, 2), (7, 4, 3), (8, 4, 4)]);
    }
    // Offsets 2 and 5 are in the middle of a terminator, and so on the line it ends.
    check_locations("{\r\na\r\nb}", &[(0, 1, 1), (1, 1, 2), (2, 1, 3), (3, 2, 1), (4, 2, 2), (5, 2, 3), (6, 3, 1), (7, 3, 2), (8, 3, 3)]);
    // A line feed and then a carriage return are two terminators.
    check_locations("{\n\ra}", &[(1, 1, 2), (2, 2, 1), (3, 3, 1)]);
    check_locations("{\r\r\na}", &[(1, 1, 2), (2, 2, 1), (3, 2, 2), (4, 3, 1)]);
    check_locations("{a}\r", &[(3, 1, 4), (4, 2, 1)]);
}

/// Nothing else ends a line, whatever Unicode says of it.
#[test]
fn other_characters_do_not_end_a_line() {
    for c in ["\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"] {
        let source = format!("#{c}\n{{a}}");
        let end = 1 + c.len() as u32;
        check_locations(&source, &[(end, 1, 3), (end + 1, 2, 1)]);
    }
}

/// A column counts characters: not their bytes, and not their UTF-16 code units.
#[test]
fn columns_count_scalar_values() {
    // Characters of two, three and four bytes. The last takes two UTF-16 code units.
    check_locations("#\u{e9}\u{4e2d}\u{1f980}x\n{a}", &[(1, 1, 2), (3, 1, 3), (6, 1, 4), (10, 1, 5), (11, 1, 6), (12, 2, 1), (13, 2, 2)]);
    // Only the characters of its own line count for a column.
    check_locations("#\u{1f980}\n#\u{e9}\r\n{a}", &[(6, 2, 1), (7, 2, 2), (9, 2, 3), (11, 3, 1)]);
    // Two scalar values that show as one letter are two columns, and a tab is one.
    check_locations("#e\u{301}\t.\n{a}", &[(2, 1, 3), (4, 1, 4), (5, 1, 5)]);
    // A byte order mark is a scalar value like any other.
    check_locations("\u{feff}{a}", &[(0, 1, 1), (3, 1, 2)]);
}

/// An offset inside a character is the place of that character, at its every byte.
#[test]
fn locations_inside_a_character() {
    check_locations("#\u{e9}\n{a}", &[(1, 1, 2), (2, 1, 2), (3, 1, 3), (4, 2, 1)]);
    check_locations("#\u{4e2d}.\n{a}", &[(1, 1, 2), (2, 1, 2), (3, 1, 2), (4, 1, 3)]);
    check_locations("#\n#\u{1f980}\u{e9}\n{a}", &[(3, 2, 2), (4, 2, 2), (5, 2, 2), (6, 2, 2), (7, 2, 3), (8, 2, 3), (9, 2, 4)]);
    // At the start of the text and at its end.
    check_locations("\u{feff}{a}#\u{1f980}", &[(1, 1, 1), (2, 1, 1), (3, 1, 2), (8, 1, 6), (10, 1, 6), (11, 1, 7), (12, 1, 7)]);
}

// ---------------------------------------------------------------------------------------
// The spans of readers
// ---------------------------------------------------------------------------------------

/// A field runs from its alias to the end of its selection set, and each part of it has its
/// own place.
#[test]
fn spans_of_a_field() {
    let source = "query { # before\n  al : field ( first : 1 , second : [ 2 ] ) @dir ( x : 3 ) { inner , last } , # after\n  bare , }";
    let document = parse(source);
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
    check_span(source, query.span(), source);

    let Some(selection @ Selection::Field(field)) = query.selection_set().get(0) else { panic!() };
    check_span(source, field.span(), "al : field ( first : 1 , second : [ 2 ] ) @dir ( x : 3 ) { inner , last }");
    assert_eq!(selection.span(), field.span());
    check_span(source, field.alias().unwrap().span(), "al");
    check_span(source, field.name().span(), "field");
    assert_eq!(field.response_key().span(), field.alias().unwrap().span());

    let argument = field.arguments().get(1).unwrap();
    check_span(source, field.arguments().get(0).unwrap().span(), "first : 1");
    check_span(source, argument.span(), "second : [ 2 ]");
    check_span(source, argument.name().span(), "second");
    check_span(source, argument.value().span(), "[ 2 ]");

    let directive = field.directives().get(0).unwrap();
    check_span(source, directive.span(), "@dir ( x : 3 )");
    // The name of a directive is without its `@`.
    check_span(source, directive.name().span(), "dir");
    check_span(source, directive.arguments().get(0).unwrap().span(), "x : 3");

    let last = field.selection_set().unwrap().get(1).unwrap();
    check_span(source, last.span(), "last");
    // A field without anything after its name ends with its name.
    check_span(source, query.selection_set().get(1).unwrap().span(), "bare");
}

/// A field ends with the last thing it has: its arguments, a directive, or an empty selection
/// set.
#[test]
fn spans_end_with_the_last_token() {
    for field in ["a", "a:b", "a ( b : 1 )", "a @c", "a @c ( d : 1 )", "a { }", "... F", "... F @c", "... { a }", "... on T @c { a }"] {
        let source = format!("{{ \n {field} # comment\n , }}");
        let document = parse(&source);
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        assert!(query.is_shorthand());
        assert_eq!(query.span(), Span::new(0, source.len() as u32));
        check_span(&source, query.selection_set().get(0).unwrap().span(), field);
    }
}

/// The names in a fragment spread and an inline fragment.
#[test]
fn spans_of_fragments() {
    let source = "{ ... Spread ... on Cond { x } } fragment Name on Type { y }";
    let document = parse(source);
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
    check_span(source, query.span(), "{ ... Spread ... on Cond { x } }");
    let Some(Selection::FragmentSpread(spread)) = query.selection_set().get(0) else { panic!() };
    check_span(source, spread.name().span(), "Spread");
    let Some(Selection::InlineFragment(inline)) = query.selection_set().get(1) else { panic!() };
    check_span(source, inline.type_condition().unwrap().span(), "Cond");
    let Some(definition @ Definition::Fragment(fragment)) = document.definitions().get(1) else { panic!() };
    check_span(source, definition.span(), "fragment Name on Type { y }");
    check_span(source, fragment.name().span(), "Name");
    check_span(source, fragment.type_condition().span(), "Type");
}

/// A value of each kind covers all of its text: quotes, brackets, braces and the `$` too.
#[test]
fn spans_of_values() {
    let values = [
        "$ v", "$v", "-12", "1.5e3", "\"\"", "\"a \\\" \u{1f980}\"", "\"\"\"\n  a\n\"\"\"", "true", "false", "null", "RED", "[ ]", "[1, 2 ,]", "{ }",
        "{ k : [ $v ] , }",
    ];
    for value in values {
        let source = format!("{{ f(\u{feff}arg : {value} , ) }}");
        let document = parse(&source);
        let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
        let Some(Selection::Field(field)) = query.selection_set().get(0) else { panic!() };
        let argument = field.arguments().get(0).unwrap();
        check_span(&source, argument.value().span(), value);
        check_span(&source, argument.span(), &format!("arg : {value}"));
        match argument.value().kind() {
            // The name of a variable is without its `$`.
            ValueKind::Variable(name) => check_span(&source, name.span(), "v"),
            ValueKind::String(string) => assert_eq!(string.span(), argument.value().span()),
            _ => {}
        }
    }
}

/// The items of a list and the fields of an object, at any depth.
#[test]
fn spans_inside_values() {
    let source = "{ f(a: [ 10, [ 20 ], { key : { deep : 30 } } ]) }";
    let document = parse(source);
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
    let Some(Selection::Field(field)) = query.selection_set().get(0) else { panic!() };
    let ValueKind::List(items) = field.arguments().get(0).unwrap().value().kind() else { panic!() };
    check_span(source, items.get(0).unwrap().span(), "10");
    check_span(source, items.get(1).unwrap().span(), "[ 20 ]");
    check_span(source, items.get(2).unwrap().span(), "{ key : { deep : 30 } }");
    let ValueKind::Object(fields) = items.get(2).unwrap().kind() else { panic!() };
    let key = fields.get(0).unwrap();
    check_span(source, key.span(), "key : { deep : 30 }");
    check_span(source, key.name().span(), "key");
    let ValueKind::Object(fields) = key.value().kind() else { panic!() };
    check_span(source, fields.get(0).unwrap().span(), "deep : 30");
    check_span(source, fields.get(0).unwrap().value().span(), "30");
}

/// A variable definition runs from its description, or its `$`, to its last directive.
#[test]
fn spans_of_variable_definitions() {
    let source = "query Q ( \"about\" $ one : [ Int ! ] ! = [ 4 ] @dir , $two : Str , ) { f }";
    let document = parse(source);
    let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
    check_span(source, query.name().unwrap().span(), "Q");
    let one = query.variable_definitions().get(0).unwrap();
    check_span(source, one.span(), "\"about\" $ one : [ Int ! ] ! = [ 4 ] @dir");
    check_span(source, one.description().unwrap().span(), "\"about\"");
    check_span(source, one.name().span(), "one");
    check_span(source, one.ty().span(), "[ Int ! ] !");
    check_span(source, one.ty().name().span(), "Int");
    check_span(source, one.default_value().unwrap().span(), "[ 4 ]");
    check_span(source, one.directives().get(0).unwrap().span(), "@dir");
    let two = query.variable_definitions().get(1).unwrap();
    check_span(source, two.span(), "$two : Str");
    check_span(source, two.ty().span(), "Str");
}

/// A definition in a type system runs from its description to its last token, and so does
/// what it holds.
#[test]
fn spans_of_type_definitions() {
    let object = "\"\"\"\n About T \n\"\"\" type T implements I & J @a { \"about f\" f ( \"about x\" x : Int = 1 @b ) : [ Str ] @c }";
    let choice = "enum E { \"about A\" A @d B }";
    let schema = "schema @e { query : Q }";
    let directive = "\"about\" directive @name ( y : Int ) repeatable on | FIELD | QUERY";
    let extension = "extend union U = V | W";
    let all = [object, choice, schema, directive, extension];
    let source = format!("# first\n{}\n# last", all.join(" , \n"));
    let document = parse(&source);
    assert_eq!(document.definitions().len(), all.len());
    for (definition, text) in document.definitions().iter().zip(all) {
        check_span(&source, definition.span(), text);
    }

    let mut definitions = document.definitions().iter();
    let Some(Definition::Type(ty)) = definitions.next() else { panic!() };
    check_span(&source, ty.description().unwrap().span(), "\"\"\"\n About T \n\"\"\"");
    check_span(&source, ty.implements().get(1).unwrap().span(), "J");
    let field = ty.fields().get(0).unwrap();
    check_span(&source, field.span(), "\"about f\" f ( \"about x\" x : Int = 1 @b ) : [ Str ] @c");
    check_span(&source, field.description().unwrap().span(), "\"about f\"");
    check_span(&source, field.ty().span(), "[ Str ]");
    check_span(&source, field.arguments().get(0).unwrap().span(), "\"about x\" x : Int = 1 @b");

    let Some(Definition::Type(choice)) = definitions.next() else { panic!() };
    check_span(&source, choice.values().get(0).unwrap().span(), "\"about A\" A @d");

    let Some(Definition::Schema(schema)) = definitions.next() else { panic!() };
    check_span(&source, schema.root_operations().get(0).unwrap().span(), "query : Q");

    let Some(Definition::Directive(directive)) = definitions.next() else { panic!() };
    check_span(&source, directive.name().span(), "name");

    let Some(Definition::Type(union)) = definitions.next() else { panic!() };
    check_span(&source, union.members().get(1).unwrap().span(), "W");
}

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// An error covers the token that is wrong, and its location is where that token starts.
#[test]
fn errors_say_where() {
    let cases = [
        ("query Q { a } nonsense { b }", 14, 22, at(1, 15)),
        ("{\n  a\n  b(c 1)\n}", 12, 13, at(3, 7)),
        ("{\r\n  a\r\n  b(c: )\r\n}", 15, 16, at(3, 8)),
        ("{\r  a = 1\r}", 6, 7, at(2, 5)),
        // Seven bytes and three characters stand before the token on its line.
        ("{ a } # \u{e9}\n#\n{ f(a: \"\u{1f980}\" \"b\") }", 27, 30, at(3, 12)),
        // Where something is missing, the error covers nothing.
        ("{ a", 3, 3, at(1, 4)),
        ("{ a \n ", 6, 6, at(2, 2)),
        ("", 0, 0, at(1, 1)),
    ];
    for (source, start, end, location) in cases {
        let error = refusal(source, Budget::UNLIMITED);
        assert_eq!(error.kind(), ErrorKind::Syntax, "for {source:?}: {error}");
        assert_eq!(error.span(), Span::new(start, end), "for {source:?}: {error}");
        assert_eq!(error.location(), location, "for {source:?}: {error}");
    }
}

/// Each kind of error, with its place. A text that is too long is wrong as a whole, and that
/// is said at its start.
#[test]
fn errors_say_which_kind() {
    let error = refusal("\n{ a }", Budget { bytes: 5, ..Budget::UNLIMITED });
    assert_eq!((error.kind(), error.span(), error.location()), (ErrorKind::Bytes, Span::default(), at(1, 1)));

    // The fourth token is one too many.
    let error = refusal("{ a\n  b }", Budget { tokens: 3, ..Budget::UNLIMITED });
    assert_eq!((error.kind(), error.span(), error.location()), (ErrorKind::Tokens, Span::new(8, 9), at(2, 5)));

    let deep = format!("{}\n{{ a", "{a".repeat(Document::MAX_DEPTH));
    let error = refusal(&deep, Budget::UNLIMITED);
    let start = 2 * Document::MAX_DEPTH as u32 + 1;
    assert_eq!((error.kind(), error.span(), error.location()), (ErrorKind::Depth, Span::new(start, start + 1), at(2, 1)));
}

/// A message says what is wrong, and an error as text says where as well.
#[test]
fn errors_as_text() {
    let cases = [
        ("{\n  a(b 1)\n}", "expected `:`, found `1`", "expected `:`, found `1`, at line 2, column 7"),
        ("{ a", "expected a field, `...` or `}`, found the end of the document", ", at line 1, column 4"),
        ("{ a ? }", "unexpected character `?`", ", at line 1, column 5"),
        ("{ a \0 }", "unexpected character U+0000", ", at line 1, column 5"),
    ];
    for (source, message, end) in cases {
        let error = refusal(source, Budget::UNLIMITED);
        assert_eq!(error.message(), message);
        assert!(error.to_string().starts_with(message) && error.to_string().ends_with(end), "{error}");
    }
}

/// For every error, its text is its message and its location, and it is a standard error that
/// can be cloned and compared.
#[test]
fn errors_are_standard_errors() {
    for source in ["", "{", "{ a(b: 01) }", "\n\n\"", "type T {}", "extend type T"] {
        let error = refusal(source, Budget::UNLIMITED);
        let Location { line, column } = error.location();
        assert_eq!(error.to_string(), format!("{}, at line {line}, column {column}", error.message()));
        assert!(!error.message().is_empty());
        assert_eq!(error.clone(), error);
        let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(error);
        assert!(boxed.source().is_none());
    }
}

/// The same text is refused the same way by `parse` and by `FromStr`.
#[test]
fn both_ways_to_parse_give_one_error() {
    for source in ["{ a(b: 1.) }", "{ \"a", "{ a } }"] {
        assert_eq!(source.parse::<Document>().unwrap_err(), refusal(source, Budget::default()));
    }
}
