//! The executable half of the grammar, read through the document: operations, selection sets,
//! fragments, values, types and descriptions, and the lists and names that hold them.
//!
//! In a text that is refused, `‹` and `›` stand around the span of the error.

use gather_syntax::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source`, which has to be a document.
#[track_caller]
fn read(source: &str) -> Document {
    match source.parse() {
        Ok(document) => document,
        Err(error) => panic!("{source:?} is refused: {error}"),
    }
}

/// The text is refused with `kind`, at the span between `‹` and `›` and at the location where
/// that span starts.
#[track_caller]
fn refused(kind: ErrorKind, marked: &str) -> Error {
    let (before, rest) = marked.split_once('‹').expect("a mark where the span starts");
    let (inside, after) = rest.split_once('›').expect("a mark where the span ends");
    let source = format!("{before}{inside}{after}");
    let error = match source.parse::<Document>() {
        Ok(_) => panic!("{marked:?} is read"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), kind, "the kind for {marked:?}: {error}");
    let span = Span::new(before.len() as u32, (before.len() + inside.len()) as u32);
    assert_eq!(error.span(), span, "the span for {marked:?}: {error}");
    let line = before.matches('\n').count() as u32 + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
    assert_eq!(error.location(), Location { line, column }, "the location for {marked:?}: {error}");
    error
}

/// Each text is refused as one that does not follow the grammar.
#[track_caller]
fn all_refused(marked: &[&str]) {
    for marked in marked {
        refused(ErrorKind::Syntax, marked);
    }
}

/// The operation that is all of `document`.
#[track_caller]
fn operation(document: &Document) -> OperationDefinition<'_> {
    assert_eq!(document.definitions().len(), 1);
    match document.definitions().get(0) {
        Some(Definition::Operation(operation)) => operation,
        other => panic!("not an operation: {other:?}"),
    }
}

/// The fragment that is all of `document`.
#[track_caller]
fn fragment(document: &Document) -> FragmentDefinition<'_> {
    assert_eq!(document.definitions().len(), 1);
    match document.definitions().get(0) {
        Some(Definition::Fragment(fragment)) => fragment,
        other => panic!("not a fragment: {other:?}"),
    }
}

/// The selection at `index`, which has to be a field.
#[track_caller]
fn field(selections: SelectionSet<'_>, index: usize) -> Field<'_> {
    match selections.get(index) {
        Some(Selection::Field(field)) => field,
        other => panic!("not a field: {other:?}"),
    }
}

/// The part of the source text that `span` covers.
fn written(document: &Document, span: Span) -> &str {
    span.text(document.source())
}

/// Arguments as `name: value`, with commas between.
fn arguments(arguments: List<'_, Argument<'_>>) -> String {
    let each: Vec<String> = arguments.iter().map(|argument| format!("{}: {}", argument.name(), argument.value())).collect();
    each.join(", ")
}

/// Directives as `@name(arguments)`, with spaces between.
fn directives(directives: List<'_, Directive<'_>>) -> String {
    let each: Vec<String> = directives.iter().map(|directive| format!("@{}({})", directive.name(), arguments(directive.arguments()))).collect();
    each.join(" ")
}

/// Selections by name alone, with what they hold in braces.
fn outline(selections: SelectionSet<'_>) -> String {
    let each = selections.iter().map(|selection| match selection {
        Selection::Field(field) => match field.selection_set() {
            Some(inner) => format!("{}{{{}}}", field.name(), outline(inner)),
            None => field.name().to_string(),
        },
        Selection::FragmentSpread(spread) => format!("...{}", spread.name()),
        Selection::InlineFragment(inline) => {
            let on = inline.type_condition().map(|on| on.to_string()).unwrap_or_default();
            format!("...on({on}){{{}}}", outline(inline.selection_set()))
        }
    });
    each.collect::<Vec<_>>().join(" ")
}

/// A value by its kind, and what it holds by theirs.
fn describe(value: Value<'_>) -> String {
    match value.kind() {
        ValueKind::Variable(name) => format!("variable {name}"),
        ValueKind::Int(text) => format!("int {text}"),
        ValueKind::Float(text) => format!("float {text}"),
        ValueKind::String(string) => format!("{} {:?}", if string.is_block() { "block" } else { "string" }, string.value()),
        ValueKind::Boolean(value) => format!("boolean {value}"),
        ValueKind::Null => "null".to_owned(),
        ValueKind::Enum(text) => format!("enum {text}"),
        ValueKind::List(items) => format!("[{}]", items.iter().map(describe).collect::<Vec<_>>().join(", ")),
        ValueKind::Object(fields) => {
            let fields = fields.iter().map(|field| format!("{}: {}", field.name(), describe(field.value())));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
        }
    }
}

// ---------------------------------------------------------------------------------------
// The readme
// ---------------------------------------------------------------------------------------

/// The example of the readme compiles, and what it asserts holds.
#[test]
fn the_example_of_the_readme() -> Result<(), Error> {
    let source = "query Hero($episode: Episode) { hero(episode: $episode) { name } }";
    let document: Document = source.parse()?;

    for definition in document.definitions() {
        let Definition::Operation(operation) = definition else { continue };
        assert_eq!(operation.operation_type(), OperationType::Query);
        assert_eq!(operation.name().unwrap(), "Hero");

        let variable = operation.variable_definitions().get(0).unwrap();
        assert_eq!(variable.name(), "episode");
        assert_eq!(variable.ty().to_string(), "Episode");

        for selection in operation.selection_set() {
            let Selection::Field(field) = selection else { continue };
            assert_eq!(field.name(), "hero");
            assert_eq!(field.span().text(source), "hero(episode: $episode) { name }");
        }
    }

    let error = "{ hero(episode: ) }".parse::<Document>().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert_eq!(error.location(), Location { line: 1, column: 17 });
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------------------

/// A document has at least one definition. What is ignored between tokens is not one.
#[test]
fn a_document_needs_a_definition() {
    all_refused(&["‹›", " \t\r\n,,‹›", "# only a comment‹›", "# a comment\n‹›", "\u{feff}‹›"]);
    let error = refused(ErrorKind::Syntax, "‹›");
    assert_eq!(error.message(), "expected a definition, found the end of the document");
    assert_eq!(error.to_string(), "expected a definition, found the end of the document, at line 1, column 1");
}

/// What starts no definition is refused where it stands, after a definition too.
#[test]
fn what_is_not_a_definition() {
    all_refused(&[
        "‹hero›",
        "‹Query› { a }",
        "‹QUERY› { a }",
        "‹}›",
        "‹(›",
        "‹1›",
        "‹...›F",
        "‹@›a",
        "{ a } ‹}›",
        "{ a }\n  ‹b›",
        "query Q { a } ‹on›",
        "\"described\"‹›",
        "\"described\" ‹\"again\"› query { a }",
    ]);
}

/// Definitions keep their order, and each knows its span and that it is executable.
#[test]
fn definitions_in_order() {
    let parts = ["query A { a }", "fragment F on T { b }", "{ c }", "\"d\" mutation B { d }", "\"e\" fragment G on T { e }", "subscription { f }"];
    let source = format!("# before\n{}\n# after\n", parts.join(" , # between\n"));
    let document = read(&source);
    assert_eq!(document.source(), source);
    assert_eq!(document.definitions().len(), parts.len());
    for (definition, part) in document.definitions().iter().zip(parts) {
        assert_eq!(written(&document, definition.span()), part);
        assert!(definition.is_executable(), "{part}");
        assert_eq!(matches!(definition, Definition::Fragment(_)), part.contains("fragment"), "{part}");
    }
}

/// After any token of a definition but the last, the text is cut short, and the error is at
/// the end of the text.
#[test]
fn cut_short_after_any_token() {
    let texts = [
        "\"d\" query Q ( \"\"\"d\"\"\" $ a : [ Int ! ] ! = [ 1 ] @ v ( x : { y : null } ) $ b : T ) @ q ( x : $ a ) { a }",
        "{ a : b ( x : [ $ v { y : { } } ] z : 1.5 ) @ d ( x : E ) @ e { ... F @ s ... on T @ i ( x : \"\" ) { c } ... { } } g }",
        "\"d\" fragment F on T @ a ( x : 1 ) { a }",
    ];
    for text in texts {
        let tokens: Vec<&str> = text.split(' ').collect();
        read(text);
        for taken in 0..tokens.len() {
            refused(ErrorKind::Syntax, &format!("{}‹›", tokens[..taken].join(" ")));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------------------

/// Each keyword gives its type of operation, with and without a name.
#[test]
fn operation_types() {
    let types = [("query", OperationType::Query), ("mutation", OperationType::Mutation), ("subscription", OperationType::Subscription)];
    for (keyword, ty) in types {
        assert_eq!(ty.as_str(), keyword);
        assert_eq!(ty.to_string(), keyword);
        for name in [None, Some("Q"), Some("query"), Some("on"), Some("true"), Some("fragment")] {
            let source = format!("{keyword} {} {{ a }}", name.unwrap_or_default());
            let document = read(&source);
            let operation = operation(&document);
            assert_eq!(operation.operation_type(), ty, "{source}");
            assert_eq!(operation.name().map(Name::as_str), name, "{source}");
            assert!(!operation.is_shorthand());
            assert!(operation.description().is_none());
            assert!(operation.variable_definitions().is_empty());
            assert!(operation.directives().is_empty());
            assert_eq!(operation.span(), Span::new(0, source.len() as u32));
        }
    }
}

/// A selection set on its own is a query with nothing else to it.
#[test]
fn the_shorthand() {
    let document = read(" { a } ");
    let operation = operation(&document);
    assert!(operation.is_shorthand());
    assert_eq!(operation.operation_type(), OperationType::Query);
    assert!(operation.name().is_none());
    assert!(operation.description().is_none());
    assert!(operation.variable_definitions().is_empty());
    assert!(operation.directives().is_empty());
    assert_eq!(outline(operation.selection_set()), "a");
    assert_eq!(operation.span(), Span::new(1, 6));
}

/// Every optional part of an operation at once.
#[test]
fn an_operation_with_every_part() {
    let source = "\"what\" mutation M($a: Int, $b: [T!]) @x(v: $a) @y { a b }";
    let document = read(source);
    let operation = operation(&document);
    assert_eq!(operation.description().unwrap().value(), "what");
    assert_eq!(operation.operation_type(), OperationType::Mutation);
    assert_eq!(operation.name().unwrap(), "M");
    assert_eq!(operation.variable_definitions().len(), 2);
    assert_eq!(directives(operation.directives()), "@x(v: $a) @y()");
    assert_eq!(outline(operation.selection_set()), "a b");
    assert_eq!(written(&document, operation.span()), source);
}

/// A variable definition with each of its optional parts, and with none.
#[test]
fn variable_definitions() {
    let source = "query (
        $plain: Int
        $defaulted: [Int!]! = [1, 2],
        $directed: T @a @b(x: 1)
        \"quoted\" $described: T
        \"\"\"block\"\"\" $ all : T = {k: E} @c
    ) { a }";
    let document = read(source);
    let variables = operation(&document).variable_definitions();
    let expected = [
        ("plain", None, "Int", None, "", "$plain: Int"),
        ("defaulted", None, "[Int!]!", Some("[1, 2]"), "", "$defaulted: [Int!]! = [1, 2]"),
        ("directed", None, "T", None, "@a() @b(x: 1)", "$directed: T @a @b(x: 1)"),
        ("described", Some("quoted"), "T", None, "", "\"quoted\" $described: T"),
        ("all", Some("block"), "T", Some("{k: E}"), "@c()", "\"\"\"block\"\"\" $ all : T = {k: E} @c"),
    ];
    assert_eq!(variables.len(), expected.len());
    for (variable, (name, description, ty, default, applied, text)) in variables.iter().zip(expected) {
        assert_eq!(variable.name(), name);
        assert_eq!(variable.description().map(|description| description.value().into_owned()).as_deref(), description, "{name}");
        assert_eq!(variable.ty().to_string(), ty, "{name}");
        assert_eq!(variable.default_value().map(|value| value.to_string()).as_deref(), default, "{name}");
        assert_eq!(directives(variable.directives()), applied, "{name}");
        assert_eq!(written(&document, variable.span()), text);
    }
}

/// The ways an operation and its variables can be malformed.
#[test]
fn malformed_operations() {
    all_refused(&[
        "query‹›",
        "query Q‹›",
        "query Q ‹R› { a }",
        "query ‹1› { a }",
        "query Q @a‹›",
        "query Q ‹=› { a }",
        "query Q @a(‹)› { a }",
        "query Q @a(‹$›a: Int) { a }",
        "query (‹)› { a }",
        "query (‹a›: Int) { a }",
        "query ($‹:› Int) { a }",
        "query ($a‹)› { a }",
        "query ($a ‹Int›) { a }",
        "query ($a: ‹)› { a }",
        "query ($a: Int = ‹)› { a }",
        "query ($a: Int @‹)› { a }",
        "query ($a: Int @b ‹=› 1) { a }",
        "query ($a: Int‹{› a }",
        "query (\"d\" ‹\"e\"› $a: Int) { a }",
        "query ($a: Int) ‹(›$b: Int) { a }",
    ]);
    let error = refused(ErrorKind::Syntax, "query\n  Q‹›");
    assert_eq!(error.to_string(), "expected `{`, found the end of the document, at line 2, column 4");
}

// ---------------------------------------------------------------------------------------
// Selection sets
// ---------------------------------------------------------------------------------------

/// A field with each of its optional parts, and with none.
#[test]
fn fields() {
    let source = "{ a, b: c, d(x: 1, y: $z), e @f(g: $h) @i, j { k }, l: m(n: 1) @o { p } }";
    let document = read(source);
    let selections = operation(&document).selection_set();
    let expected = [
        (None, "a", "", "", None, "a"),
        (Some("b"), "c", "", "", None, "b: c"),
        (None, "d", "x: 1, y: $z", "", None, "d(x: 1, y: $z)"),
        (None, "e", "", "@f(g: $h) @i()", None, "e @f(g: $h) @i"),
        (None, "j", "", "", Some("k"), "j { k }"),
        (Some("l"), "m", "n: 1", "@o()", Some("p"), "l: m(n: 1) @o { p }"),
    ];
    assert_eq!(selections.len(), expected.len());
    for (index, (alias, name, args, applied, inner, text)) in expected.into_iter().enumerate() {
        let field = field(selections, index);
        assert_eq!(field.alias().map(Name::as_str), alias, "{text}");
        assert_eq!(field.name(), name, "{text}");
        assert_eq!(field.response_key(), alias.unwrap_or(name), "{text}");
        assert_eq!(arguments(field.arguments()), args, "{text}");
        assert_eq!(directives(field.directives()), applied, "{text}");
        assert_eq!(field.selection_set().map(outline).as_deref(), inner, "{text}");
        assert_eq!(written(&document, field.span()), text);
        assert_eq!(selections.get(index).unwrap().span(), field.span());
    }
}

/// The response key is the name that is written for it, not only one that reads the same.
#[test]
fn the_response_key_is_where_it_is_written() {
    let document = read("{ a: a a }");
    let selections = operation(&document).selection_set();
    assert_eq!(field(selections, 0).response_key().span(), Span::new(2, 3));
    assert_eq!(field(selections, 0).name().span(), Span::new(5, 6));
    assert_eq!(field(selections, 1).response_key().span(), Span::new(7, 8));
}

/// An argument and a directive know their spans and those of their parts.
#[test]
fn spans_of_arguments_and_directives() {
    let document = read("{ a(x : [ 1 ] ) @ b ( y: 2 ) }");
    let field = field(operation(&document).selection_set(), 0);
    let argument = field.arguments().get(0).unwrap();
    assert_eq!(written(&document, argument.span()), "x : [ 1 ]");
    assert_eq!(written(&document, argument.name().span()), "x");
    assert_eq!(written(&document, argument.value().span()), "[ 1 ]");
    let directive = field.directives().get(0).unwrap();
    assert_eq!(written(&document, directive.span()), "@ b ( y: 2 )");
    assert_eq!(written(&document, directive.name().span()), "b");
}

/// A selection set may be empty wherever one stands. For a field that is not the same as
/// having none.
#[test]
fn empty_selection_sets() {
    for source in ["{}", "query Q {}", "mutation { }", "subscription @a {}"] {
        assert!(operation(&read(source)).selection_set().is_empty(), "{source}");
    }
    assert!(fragment(&read("fragment F on T {}")).selection_set().is_empty());

    let document = read("{ a b {} ... {} }");
    let selections = operation(&document).selection_set();
    assert!(field(selections, 0).selection_set().is_none());
    assert_eq!(field(selections, 1).selection_set().map(List::len), Some(0));
    let Some(Selection::InlineFragment(inline)) = selections.get(2) else { panic!("not an inline fragment") };
    assert!(inline.selection_set().is_empty());
}

/// Each selection set holds its own selections, in order, whatever stands inside them.
#[test]
fn nested_selection_sets() {
    let cases = [
        ("{ a { b { c } d } e { f } g }", "a{b{c} d} e{f} g"),
        ("{ a { b c { d e { f g } h } i } j }", "a{b c{d e{f g} h} i} j"),
        ("{ a {} b { c {} } }", "a{} b{c{}}"),
        ("{ ... { a ...F } ...on T { ... on U { b } c } ...G d }", "...on(){a ...F} ...on(T){...on(U){b} c} ...G d"),
    ];
    for (source, expected) in cases {
        assert_eq!(outline(operation(&read(source)).selection_set()), expected, "{source}");
    }
}

/// Keywords are names, and a field may be called by any of them.
#[test]
fn keywords_are_names() {
    let source = "{ query mutation on fragment true false null type: extend extend(input: 1) }";
    let expected = "query mutation on fragment true false null extend extend";
    assert_eq!(outline(operation(&read(source)).selection_set()), expected);
}

/// A spread names a fragment and may carry directives.
#[test]
fn fragment_spreads() {
    let cases = [
        ("...F", "F", ""),
        ("... F", "F", ""),
        ("...F @a @b(x: $y)", "F", "@a() @b(x: $y)"),
        ("...onward", "onward", ""),
        ("...ON", "ON", ""),
        ("...true", "true", ""),
        ("...fragment", "fragment", ""),
    ];
    for (text, name, applied) in cases {
        let document = read(&format!("{{ {text} }}"));
        let selections = operation(&document).selection_set();
        assert_eq!(selections.len(), 1);
        let Some(Selection::FragmentSpread(spread)) = selections.get(0) else { panic!("{text} is not a spread") };
        assert_eq!(spread.name(), name);
        assert_eq!(directives(spread.directives()), applied, "{text}");
        assert_eq!(written(&document, spread.span()), text);
        assert_eq!(selections.get(0).unwrap().span(), spread.span());
    }
}

/// An inline fragment has a selection set, and may have a type condition and directives.
#[test]
fn inline_fragments() {
    let cases = [
        ("... { a }", None, ""),
        ("...{ a }", None, ""),
        ("... @a(x: $y) @b { a }", None, "@a(x: $y) @b()"),
        ("... on T { a }", Some("T"), ""),
        ("...on T{ a }", Some("T"), ""),
        ("... on T @a { a }", Some("T"), "@a()"),
        ("... on on { a }", Some("on"), ""),
    ];
    for (text, on, applied) in cases {
        let document = read(&format!("{{ {text} }}"));
        let selections = operation(&document).selection_set();
        assert_eq!(selections.len(), 1);
        let Some(Selection::InlineFragment(inline)) = selections.get(0) else { panic!("{text} is not an inline fragment") };
        assert_eq!(inline.type_condition().map(Name::as_str), on, "{text}");
        assert_eq!(directives(inline.directives()), applied, "{text}");
        assert_eq!(outline(inline.selection_set()), "a", "{text}");
        assert_eq!(written(&document, inline.span()), text);
        assert_eq!(selections.get(0).unwrap().span(), inline.span());
    }
}

/// The ways a selection set can be malformed.
#[test]
fn malformed_selections() {
    all_refused(&[
        "{‹›",
        "{ a‹›",
        "{ a {‹›",
        "{ a { b }‹›",
        "{ ‹1› }",
        "{ ‹\"d\"› a }",
        "{ ‹{› a } }",
        "{ ‹@›a }",
        "{ ‹$›a }",
        "{ a: ‹}›",
        "{ a: b‹:› c }",
        "{ a: ‹{› b } }",
        "{ a(‹›",
        "{ a(‹)› }",
        "{ a(b‹›",
        "{ a(b‹)› }",
        "{ a(b:‹)› }",
        "{ a(b: 1‹›",
        "{ a(b: 1 ‹}›",
        "{ a(‹\"b\"›: 1) }",
        "{ a(‹$›b: 1) }",
        "{ a(b: 1) ‹(›c: 1) }",
        "{ a @‹}›",
        "{ a @b(‹)› }",
        "{ a @b(c‹)› }",
        "{ a { b } ‹@›c }",
        "{ ...‹›",
        "{ ... ‹}›",
        "{ ...‹1› }",
        "{ ... ‹...›F }",
        "{ ...on ‹}›",
        "{ ...on ‹{› a } }",
        "{ ...on T ‹}›",
        "{ ... @a ‹}›",
        "{ ...F‹(›x: 1) }",
        "{ ...F ‹{› a } }",
    ]);
}

// ---------------------------------------------------------------------------------------
// Fragments
// ---------------------------------------------------------------------------------------

/// A fragment definition with each of its optional parts, and with none.
#[test]
fn fragment_definitions() {
    let cases = [
        ("fragment F on T { a }", None, "F", "T", ""),
        ("fragment F on T @a(x: $y) @b { a }", None, "F", "T", "@a(x: $y) @b()"),
        ("\"what\" fragment F on T { a }", Some("what"), "F", "T", ""),
        ("\"\"\"what\"\"\" fragment F on T @a { a }", Some("what"), "F", "T", "@a()"),
        ("fragment onward on on { a }", None, "onward", "on", ""),
        ("fragment fragment on fragment { a }", None, "fragment", "fragment", ""),
    ];
    for (source, description, name, on, applied) in cases {
        let document = read(source);
        let fragment = fragment(&document);
        assert_eq!(fragment.description().map(|description| description.value().into_owned()).as_deref(), description, "{source}");
        assert_eq!(fragment.name(), name, "{source}");
        assert_eq!(fragment.type_condition(), on, "{source}");
        assert_eq!(directives(fragment.directives()), applied, "{source}");
        assert_eq!(outline(fragment.selection_set()), "a", "{source}");
        assert_eq!(written(&document, fragment.span()), source);
    }
}

/// The ways a fragment definition can be malformed. It cannot be named `on`.
#[test]
fn malformed_fragments() {
    all_refused(&[
        "fragment‹›",
        "fragment ‹{› a }",
        "fragment F ‹{› a }",
        "fragment F ‹T› { a }",
        "fragment F ‹@›a on T { a }",
        "fragment F on ‹{› a }",
        "fragment F on T‹›",
        "fragment F on ‹[›T] { a }",
        "fragment F ‹(›$a: Int) on T { a }",
        "fragment ‹on› on T { a }",
        "fragment ‹on› T { a }",
        "fragment ‹on›",
    ]);
}

// ---------------------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------------------

/// A value of every kind, on its own and nested: what it is, how it is written with `{}`, and
/// its span.
#[test]
fn values_of_every_kind() {
    let cases = [
        ("$v", "variable v", "$v"),
        ("$ v", "variable v", "$v"),
        ("$on", "variable on", "$on"),
        ("0", "int 0", "0"),
        ("-12", "int -12", "-12"),
        ("123456789012345678901234567890", "int 123456789012345678901234567890", "123456789012345678901234567890"),
        ("1.50", "float 1.50", "1.50"),
        ("-1E+3", "float -1E+3", "-1E+3"),
        ("\"\"", "string \"\"", "\"\""),
        ("\"a # b, c\"", "string \"a # b, c\"", "\"a # b, c\""),
        ("\"\"\"a\"\"\"", "block \"a\"", "\"\"\"a\"\"\""),
        ("true", "boolean true", "true"),
        ("false", "boolean false", "false"),
        ("null", "null", "null"),
        ("RED", "enum RED", "RED"),
        ("True", "enum True", "True"),
        ("nullable", "enum nullable", "nullable"),
        ("on", "enum on", "on"),
        ("[]", "[]", "[]"),
        ("[ , ]", "[]", "[]"),
        ("[1 2,3]", "[int 1, int 2, int 3]", "[1, 2, 3]"),
        ("[[] [1 [$a]] RED]", "[[], [int 1, [variable a]], enum RED]", "[[], [1, [$a]], RED]"),
        ("{}", "{}", "{}"),
        ("{ a : 1 b: $c }", "{a: int 1, b: variable c}", "{a: 1, b: $c}"),
        ("{true: true, null: null}", "{true: boolean true, null: null}", "{true: true, null: null}"),
        ("{a: {b: {c: 1} d: 2} e: 3}", "{a: {b: {c: int 1}, d: int 2}, e: int 3}", "{a: {b: {c: 1}, d: 2}, e: 3}"),
        ("[{a: [{b: 1} 2]} {} 3]", "[{a: [{b: int 1}, int 2]}, {}, int 3]", "[{a: [{b: 1}, 2]}, {}, 3]"),
    ];
    for (text, described, display) in cases {
        let document = read(&format!("{{ a(x: {text}) }}"));
        let value = field(operation(&document).selection_set(), 0).arguments().get(0).unwrap().value();
        assert_eq!(describe(value), described, "{text}");
        assert_eq!(value.to_string(), display, "{text}");
        assert_eq!(written(&document, value.span()), text);
    }
}

/// The items of a list and the fields of an object know their spans.
#[test]
fn spans_inside_values() {
    let document = read("{ a(x: [ 1, { b : [2] } ]) }");
    let value = field(operation(&document).selection_set(), 0).arguments().get(0).unwrap().value();
    let ValueKind::List(items) = value.kind() else { panic!("not a list") };
    let spans: Vec<&str> = items.iter().map(|item| written(&document, item.span())).collect();
    assert_eq!(spans, ["1", "{ b : [2] }"]);
    let ValueKind::Object(fields) = items.get(1).unwrap().kind() else { panic!("not an object") };
    let entry = fields.get(0).unwrap();
    assert_eq!(written(&document, entry.span()), "b : [2]");
    assert_eq!(written(&document, entry.name().span()), "b");
    assert_eq!(written(&document, entry.value().span()), "[2]");
}

/// A string value gives its text as it is written and as what it stands for.
#[test]
fn string_values() {
    let document = read(r#"{ a(x: "b\n", y: """ c """) }"#);
    let arguments = field(operation(&document).selection_set(), 0).arguments();
    let strings: Vec<StringValue<'_>> = arguments
        .iter()
        .map(|argument| match argument.value().kind() {
            ValueKind::String(string) => string,
            other => panic!("not a string: {other:?}"),
        })
        .collect();
    assert_eq!((strings[0].is_block(), strings[0].raw(), &*strings[0].value()), (false, r"b\n", "b\n"));
    assert_eq!((strings[1].is_block(), strings[1].raw(), &*strings[1].value()), (true, " c ", " c "));
    assert_eq!(written(&document, strings[0].span()), r#""b\n""#);
    assert_eq!(written(&document, strings[1].span()), r#"""" c """"#);
}

/// A variable is refused where a value has to be constant, at any depth, and read where it
/// does not.
#[test]
fn constant_values() {
    all_refused(&[
        "query ($a: Int = ‹$›b) { a }",
        "query ($a: Int = [1 [‹$›b]]) { a }",
        "query ($a: Int = {x: {y: ‹$›b}}) { a }",
        "query ($a: Int @c(x: ‹$›b)) { a }",
        "query ($a: Int = 1 @c(x: 1) @d(y: [‹$›b])) { a }",
        "query ($a: Int @c(x: {y: ‹$›a})) { a }",
    ]);
    for source in [
        "query ($a: Int) @c(x: $a) { a }",
        "{ a(x: $a, y: [$a], z: {w: $a}) }",
        "{ a @c(x: [$a]) }",
        "{ ...F @c(x: $a) }",
        "{ ... @c(x: {y: $a}) { a } }",
        "fragment F on T @c(x: $a) { a }",
    ] {
        read(source);
    }
}

/// The ways a value can be malformed.
#[test]
fn malformed_values() {
    all_refused(&[
        "{ a(x: ‹:›) }",
        "{ a(x: ‹@›) }",
        "{ a(x: ‹...›) }",
        "{ a(x: $‹)› }",
        "{ a(x: $‹1›) }",
        "{ a(x: ‹]›) }",
        "{ a(x: [‹)› }",
        "{ a(x: [1 ‹}›) }",
        "{ a(x: [1‹:› 2]) }",
        "{ a(x: {‹)› }",
        "{ a(x: {‹1›}) }",
        "{ a(x: {‹\"b\"›: 1}) }",
        "{ a(x: {b‹}›) }",
        "{ a(x: {b: ‹}›) }",
        "{ a(x: {b: 1 ‹]›) }",
        "{ a(x: 1 ‹2›) }",
    ]);
}

// ---------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------

/// `Int` under `depth` list wrappers. Bit `n` of `non_null` writes a `!` at level `n`.
fn type_text(depth: u8, non_null: u64) -> String {
    let bang = |level: u8| if non_null >> level & 1 == 1 { "!" } else { "" };
    let mut text = format!("{}Int{}", "[".repeat(depth.into()), bang(depth));
    for level in (0..depth).rev() {
        text.push(']');
        text.push_str(bang(level));
    }
    text
}

/// The type of the only variable of `document`.
#[track_caller]
fn variable_type(document: &Document) -> Type<'_> {
    operation(document).variable_definitions().get(0).expect("a variable").ty()
}

/// Every type up to four lists deep, with every choice of which levels are non-null.
#[test]
fn types_of_every_shape() {
    assert_eq!(type_text(2, 0b101), "[[Int!]]!");
    for depth in 0..=4u8 {
        for non_null in 0..1u64 << (depth + 1) {
            let text = type_text(depth, non_null);
            let document = read(&format!("query ($a: {text}) {{ a }}"));
            let ty = variable_type(&document);
            assert_eq!(ty.depth(), depth, "{text}");
            assert_eq!(ty.name(), "Int", "{text}");
            for level in 0..=depth {
                assert_eq!(ty.nullable(level), non_null >> level & 1 == 0, "level {level} of {text}");
            }
            assert_eq!(ty.to_string(), text);
            assert_eq!(written(&document, ty.span()), text);
        }
    }
}

/// White space inside a type is in its span and not in its text.
#[test]
fn a_type_written_with_spaces() {
    let document = read("query ($a: [ [ Int ! ] ] ! ) { a }");
    let ty = variable_type(&document);
    assert_eq!(ty.to_string(), "[[Int!]]!");
    assert_eq!(written(&document, ty.span()), "[ [ Int ! ] ] !");
    assert_eq!(written(&document, ty.name().span()), "Int");
}

/// Two types are equal if they are the same type, in one document or in two.
#[test]
fn equality_of_types() {
    let texts = ["Int", "Int!", "[Int]", "[Int!]", "[Int]!", "[Int!]!", "[[Int]]", "Float", "[Float]", "int"];
    let all = |spaces: &str| {
        let variables: Vec<String> = texts.iter().map(|text| format!("$a: {}", text.replace("Int", &format!("{spaces}Int{spaces}")))).collect();
        read(&format!("query ({}) {{ a }}", variables.join(" ")))
    };
    let (tight, spaced) = (all(""), all(" "));
    for (i, a) in operation(&tight).variable_definitions().iter().enumerate() {
        for (j, b) in operation(&spaced).variable_definitions().iter().enumerate() {
            assert_eq!(a.ty() == b.ty(), i == j, "{} and {}", a.ty(), b.ty());
        }
        for (j, b) in operation(&tight).variable_definitions().iter().enumerate() {
            assert_eq!(a.ty() == b.ty(), i == j, "{} and {}", a.ty(), b.ty());
        }
    }
}

/// A type has at most 63 list wrappers, and every level of such a type is kept.
#[test]
fn the_deepest_type() {
    for non_null in [0, u64::MAX, 1, 1 << 63, 0x5555_5555_5555_5555] {
        let text = type_text(63, non_null);
        let document = read(&format!("query ($a: {text}) {{ a }}"));
        let ty = variable_type(&document);
        assert_eq!(ty.depth(), 63);
        for level in 0..=63 {
            assert_eq!(ty.nullable(level), non_null >> level & 1 == 0, "level {level} of {text}");
        }
        assert_eq!(ty.to_string(), text);
    }
    let (open, close) = ("[".repeat(63), "]".repeat(64));
    refused(ErrorKind::Depth, &format!("query ($a: {open}‹[›Int{close}) {{ a }}"));
}

/// The ways a type can be malformed.
#[test]
fn malformed_types() {
    all_refused(&[
        "query ($a: ‹!›) { a }",
        "query ($a: ‹1›) { a }",
        "query ($a: Int!‹!›) { a }",
        "query ($a: [‹]›) { a }",
        "query ($a: [Int‹)› { a }",
        "query ($a: [Int ‹Int›]) { a }",
        "query ($a: [Int]‹]›) { a }",
        "query ($a: [Int]!‹!›) { a }",
        "query ($a: ‹{›Int}) { a }",
    ]);
}

// ---------------------------------------------------------------------------------------
// Descriptions
// ---------------------------------------------------------------------------------------

/// Operations with a keyword, fragments and variables take a description of either kind of
/// string, and it is part of their span.
#[test]
fn descriptions() {
    for (text, block) in [("\"what\"", false), ("\"\"\"what\"\"\"", true)] {
        let check = |document: &Document, description: Option<StringValue<'_>>, span: Span| {
            let description = description.expect("a description");
            assert_eq!(description.value(), "what");
            assert_eq!(description.is_block(), block);
            assert_eq!(written(document, description.span()), text);
            assert_eq!(description.span().start, span.start);
        };
        for keyword in ["query", "mutation", "subscription", "query Q"] {
            let document = read(&format!("{text} {keyword} {{ a }}"));
            check(&document, operation(&document).description(), operation(&document).span());
        }
        let document = read(&format!("{text} fragment F on T {{ a }}"));
        check(&document, fragment(&document).description(), fragment(&document).span());
        let document = read(&format!("query ({text} $a: Int) {{ a }}"));
        let variable = operation(&document).variable_definitions().get(0).unwrap();
        check(&document, variable.description(), variable.span());
    }
}

/// The shorthand takes no description, and nothing inside a selection set does.
#[test]
fn descriptions_that_are_refused() {
    all_refused(&[
        "‹\"d\"› { a }",
        "‹\"\"\"d\"\"\"›\n{ a }",
        "{ a } ‹\"d\"› { b }",
        "{ a(‹\"d\"› b: 1) }",
        "{ a ‹\"d\"› }",
        "query ‹\"d\"› Q { a }",
        "query Q ‹\"d\"› { a }",
    ]);
}

// ---------------------------------------------------------------------------------------
// Lists and names
// ---------------------------------------------------------------------------------------

/// A list by index: every item in range, and nothing past it.
#[test]
fn a_list_by_index() {
    let document = read("{ z { y } a(b: 1 c: 2 d: 3) e(f: 4) }");
    let selections = operation(&document).selection_set();
    let list = field(selections, 1).arguments();
    assert_eq!((list.len(), list.is_empty()), (3, false));
    let names: Vec<&str> = (0..3).map(|index| list.get(index).unwrap().name().as_str()).collect();
    assert_eq!(names, ["b", "c", "d"]);
    // `e` has an argument that stands right after these.
    for index in [3, 4, u32::MAX as usize - 1, u32::MAX as usize, usize::MAX] {
        assert!(list.get(index).is_none(), "{index}");
    }
    let empty = field(selections, 0).arguments();
    assert_eq!((empty.len(), empty.is_empty()), (0, true));
    assert!(empty.get(0).is_none());
    assert!(empty.get(usize::MAX).is_none());
}

/// A list walked from the start, from the end and from both, with the number of items left
/// known at each step.
#[test]
fn a_list_from_both_ends() {
    let document = read("{ a(b: 1 c: 2 d: 3 e: 4) f }");
    let selections = operation(&document).selection_set();
    let list = field(selections, 0).arguments();
    let name = |argument: Argument<'_>| argument.name().to_string();
    assert_eq!(list.iter().map(name).collect::<Vec<_>>(), ["b", "c", "d", "e"]);
    assert_eq!(list.iter().rev().map(name).collect::<Vec<_>>(), ["e", "d", "c", "b"]);

    let mut iter = list.iter();
    assert_eq!((iter.len(), iter.size_hint()), (4, (4, Some(4))));
    assert_eq!(iter.next().map(name).as_deref(), Some("b"));
    assert_eq!(iter.next_back().map(name).as_deref(), Some("e"));
    assert_eq!(iter.len(), 2);
    let rest = iter.clone();
    assert_eq!(iter.next_back().map(name).as_deref(), Some("d"));
    assert_eq!(iter.next().map(name).as_deref(), Some("c"));
    assert_eq!((iter.len(), iter.size_hint()), (0, (0, Some(0))));
    for _ in 0..2 {
        assert!(iter.next().is_none());
        assert!(iter.next_back().is_none());
    }
    assert_eq!(rest.map(name).collect::<Vec<_>>(), ["c", "d"]);
    assert_eq!(field(selections, 1).arguments().iter().len(), 0);
}

/// A list is a value: a copy of it is walked again from the start, with `for` too.
#[test]
fn a_list_walked_twice() {
    let document = read("{ a b c }");
    let list = operation(&document).selection_set();
    let copy = list;
    let mut spans = Vec::new();
    for selection in list {
        spans.push(selection.span());
    }
    for selection in copy {
        spans.push(selection.span());
    }
    assert_eq!(spans.len(), 6);
    assert_eq!(spans[..3], spans[3..]);
    assert_eq!(list.len(), 3);
}

/// What `{:?}` writes for lists, readers and documents: what each is, and its span.
#[test]
fn debug_output() {
    let document = read("{ a(b: 1 c: 2) ...F }");
    let selections = operation(&document).selection_set();
    assert_eq!(format!("{:?}", field(selections, 0).arguments()), "[Argument(4..8), Argument(9..13)]");
    assert_eq!(format!("{selections:?}"), "[Field(Field(2..14)), FragmentSpread(FragmentSpread(15..19))]");
    assert_eq!(format!("{:?}", field(selections, 0).directives()), "[]");
    assert_eq!(format!("{:?}", field(selections, 0).arguments().get(0).unwrap().value()), "Value(7..8)");
    assert!(format!("{document:?}").contains("{ a(b: 1 c: 2) ...F }"));
}

/// A name reads as a `str`, compares with one, and knows where it is.
#[test]
fn names() {
    let document = read("{ first_1 }");
    let name = field(operation(&document).selection_set(), 0).name();
    let word: &str = "first_1";
    assert_eq!(name.as_str(), word);
    assert!(name == word);
    assert!(name == *word);
    assert!(name != "first");
    assert!(name != *"first");
    assert_eq!(name.len(), 7);
    assert!(name.starts_with("first"));
    let borrowed: &str = &name;
    assert_eq!(borrowed, word);
    assert_eq!(name.to_string(), word);
    assert_eq!(format!("{name:?}"), "\"first_1\"");
    assert_eq!(name.span(), Span::new(2, 9));
}
