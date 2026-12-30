//! What bounds a document: its budget of bytes and of tokens, and how deep it may nest. And
//! what does not: a flat document may be large.

use gather_syntax::*;

/// `source` read within `budget` is refused with `kind` at `start..end`.
#[track_caller]
fn refused(source: &str, budget: Budget, kind: ErrorKind, start: usize, end: usize) {
    let head: String = source.chars().take(60).collect();
    let error = match Document::parse(source, budget) {
        Ok(_) => panic!("{head:?} is read within {budget:?}"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), kind, "{head:?}: {error}");
    assert_eq!(error.span(), Span::new(start as u32, end as u32), "{head:?}: {error}");
    assert_eq!(error.location(), Location::of(source, start as u32), "{head:?}: {error}");
}

/// A bound on bytes alone.
fn bytes(bytes: usize) -> Budget {
    Budget { bytes, ..Budget::UNLIMITED }
}

/// A bound on tokens alone.
fn tokens(tokens: usize) -> Budget {
    Budget { tokens, ..Budget::UNLIMITED }
}

// ---------------------------------------------------------------------------------------
// The budget
// ---------------------------------------------------------------------------------------

/// A text may have as many bytes as its budget says and not one more. Bytes are counted, not
/// characters, and what is ignored counts too.
#[test]
fn bytes_at_the_boundary() {
    for source in ["{ a }", "{ a(b: \"\u{e9}\u{1f600}\") }", "  { a } # \u{e9}\n"] {
        let len = source.len();
        for allowed in [len, len + 1, usize::MAX] {
            assert!(Document::parse(source, bytes(allowed)).is_ok(), "{source:?} within {allowed}");
        }
        for allowed in [0, len - 1] {
            refused(source, bytes(allowed), ErrorKind::Bytes, 0, 0);
        }
    }
}

/// A text may have as many tokens as its budget says and not one more. The error is at the
/// start of the first token that is too many. A comment counts, and the end does not.
#[test]
fn tokens_at_the_boundary() {
    // Each text with the offset of its last token or comment, and how many it has.
    let cases = [
        ("{a}", 2, 3),
        ("{ a, b }", 7, 4),
        ("{ a } \n ,, \u{feff}", 4, 3),
        ("{ ...F }", 7, 4),
        ("{ a(b: \"c d e\") }", 16, 8),
        ("{ a(b: \"\"\"c # d\"\"\") }", 20, 8),
        ("{ a # b c d\n }", 13, 4),
        ("# one\n# two\n{ a }", 16, 5),
        ("{ a } # last", 6, 4),
        ("{ a } #\n#", 8, 5),
        ("scalar S", 7, 2),
    ];
    for (source, last, count) in cases {
        for allowed in [count, count + 1, usize::MAX] {
            assert!(Document::parse(source, tokens(allowed)).is_ok(), "{source:?} within {allowed}");
        }
        refused(source, tokens(count - 1), ErrorKind::Tokens, last, last + 1);
        refused(source, tokens(0), ErrorKind::Tokens, 0, 1);
    }
}

/// The end of a text is not a token, so an empty text is within any budget. It is still not a
/// document.
#[test]
fn an_empty_text_uses_nothing() {
    let nothing = Budget { bytes: 0, tokens: 0 };
    refused("", nothing, ErrorKind::Syntax, 0, 0);
    refused(" \n", tokens(0), ErrorKind::Syntax, 2, 2);
}

/// Bytes are counted before anything is read, so that bound is met first. A text that is
/// wrong before its tokens run out is refused for what is wrong.
#[test]
fn which_bound_is_met_first() {
    refused("{ a }", Budget { bytes: 4, tokens: 0 }, ErrorKind::Bytes, 0, 0);
    refused("}}}", bytes(2), ErrorKind::Bytes, 0, 0);
    refused("{ 1 a b c }", tokens(3), ErrorKind::Syntax, 2, 3);
}

/// With no bound given there is none: that is the default, and what `str::parse` uses.
#[test]
fn no_bound_unless_one_is_given() {
    assert_eq!(Budget::default(), Budget::UNLIMITED);
    assert_eq!(Budget::UNLIMITED, Budget { bytes: usize::MAX, tokens: usize::MAX });
    let source = format!("{{ {} }}", "a ".repeat(20_000));
    assert!(Document::parse(&source, Budget::UNLIMITED).is_ok());
    assert!(source.parse::<Document>().is_ok());
    refused(&source, tokens(20_001), ErrorKind::Tokens, source.len() - 1, source.len());
}

// ---------------------------------------------------------------------------------------
// Depth
// ---------------------------------------------------------------------------------------

/// `levels` selection sets, one in the other.
fn selection_sets(levels: usize) -> String {
    format!("{}{{a}}{}", "{a".repeat(levels - 1), "}".repeat(levels - 1))
}

/// `levels` list values, one in the other.
fn lists(levels: usize) -> String {
    format!("{}{}", "[".repeat(levels), "]".repeat(levels))
}

/// `levels` object values, one in the other.
fn objects(levels: usize) -> String {
    format!("{}{{}}{}", "{a:".repeat(levels - 1), "}".repeat(levels - 1))
}

/// `before`, something of `levels` levels and `after` make a document at the deepest that is
/// allowed. One level more is refused, at `opens`, the offset in the nested text of what opens
/// the last level.
#[track_caller]
fn deepest(before: &str, levels: usize, nested: impl Fn(usize) -> String, opens: usize, after: &str) {
    let source = format!("{before}{}{after}", nested(levels));
    if let Err(error) = source.parse::<Document>() {
        panic!("{levels} levels after {before:?} are refused: {error}");
    }
    let source = format!("{before}{}{after}", nested(levels + 1));
    let start = before.len() + opens;
    refused(&source, Budget::UNLIMITED, ErrorKind::Depth, start, start + 1);
}

/// 128 selection sets may be open at once, whatever they belong to.
#[test]
fn depth_of_selection_sets() {
    assert_eq!(Document::MAX_DEPTH, 128);
    deepest("", 128, selection_sets, 128 * 2, "");
    deepest("query Q ", 128, selection_sets, 128 * 2, "");
    deepest("fragment F on T ", 128, selection_sets, 128 * 2, "");
    let inline = |levels: usize| format!("{}{{a}}{}", "{...".repeat(levels - 1), "}".repeat(levels - 1));
    deepest("", 128, inline, 128 * 4, "");
}

/// 128 values may be open at once: lists, objects, or lists and objects in turn, wherever a
/// value stands.
#[test]
fn depth_of_values() {
    let places = [
        ("query ($a: T = ", ") { a }"),
        ("query ($a: T @d(x: ", ")) { a }"),
        ("query @d(x: ", ") { a }"),
        ("input I { a: T = ", " }"),
        ("scalar S @d(x: ", ")"),
    ];
    for (before, after) in places {
        deepest(before, 128, lists, 128, after);
        deepest(before, 128, objects, 128 * 3, after);
        // `[{a:[{a:[]}]}]`: a list at every odd level, and an object at every even one.
        let in_turn = |levels: usize| {
            let opened: String = (1..levels).map(|level| if level % 2 == 1 { "[" } else { "{a:" }).collect();
            let closed: String = (1..levels).rev().map(|level| if level % 2 == 1 { "]" } else { "}" }).collect();
            format!("{opened}{}{closed}", if levels % 2 == 1 { "[]" } else { "{}" })
        };
        deepest(before, 128, in_turn, 64 + 64 * 3, after);
    }
}

/// A value inside selection sets is as deep as the two together.
#[test]
fn depth_of_selection_sets_and_values_adds_up() {
    for sets in [1, 64, 127] {
        let before = format!("{}{{a(x:", "{a".repeat(sets - 1));
        let after = format!("){}", "}".repeat(sets));
        deepest(&before, 128 - sets, lists, 128 - sets, &after);
        deepest(&before, 128 - sets, objects, (128 - sets) * 3, &after);
    }
    // At the deepest selection set there is room for a value that holds none, and no other.
    let (open, close) = ("{a".repeat(127), "}".repeat(128));
    assert!(format!("{open}{{a(x:1){close}").parse::<Document>().is_ok());
    let source = format!("{open}{{a(x:[]){close}");
    let start = open.len() + "{a(x:".len();
    refused(&source, Budget::UNLIMITED, ErrorKind::Depth, start, start + 1);
}

/// What is closed does not count: depth is of what is open at once.
#[test]
fn siblings_do_not_add_to_depth() {
    let sets = selection_sets(127);
    let values = format!("a(x: {} y: {})", lists(127), objects(127));
    let source = format!("{{ {} }}", format!("a {sets} {values} ").repeat(3));
    assert!(format!("{source} {source}").parse::<Document>().is_ok());
}

/// A text far deeper than allowed is refused like one that is a level too deep.
#[test]
fn far_too_deep() {
    refused(&"{a".repeat(200_000), Budget::UNLIMITED, ErrorKind::Depth, 256, 257);
    let before = "query ($a: T = ";
    let start = before.len() + 128;
    refused(&format!("{before}{}", "[".repeat(200_000)), Budget::UNLIMITED, ErrorKind::Depth, start, start + 1);
    let before = "query ($a: ";
    let start = before.len() + 63;
    refused(&format!("{before}{}", "[".repeat(200_000)), Budget::UNLIMITED, ErrorKind::Depth, start, start + 1);
}

// ---------------------------------------------------------------------------------------
// Large documents
// ---------------------------------------------------------------------------------------

/// The only definition of `document`.
#[track_caller]
fn only(document: &Document) -> Definition<'_> {
    assert_eq!(document.definitions().len(), 1);
    document.definitions().get(0).unwrap()
}

/// A selection set of 100,000 fields, each with an argument, is read whole.
#[test]
fn many_fields() {
    const COUNT: usize = 100_000;
    let fields: String = (0..COUNT).map(|n| format!("f{n}(x: {n})\n")).collect();
    let document: Document = format!("{{ {fields} }}").parse().unwrap();
    let Definition::Operation(operation) = only(&document) else { panic!("not an operation") };
    let selections = operation.selection_set();
    assert_eq!(selections.len(), COUNT);
    assert_eq!(selections.iter().count(), COUNT);
    for n in [0, 1, COUNT / 2, COUNT - 1] {
        let Some(Selection::Field(field)) = selections.get(n) else { panic!("not a field") };
        assert_eq!(field.name().as_str(), format!("f{n}"));
        assert_eq!(field.arguments().len(), 1);
        assert_eq!(field.arguments().get(0).unwrap().value().to_string(), n.to_string());
    }
    assert!(selections.get(COUNT).is_none());
}

/// A type of 50,000 fields, each with an argument, is read whole.
#[test]
fn many_field_definitions() {
    const COUNT: usize = 50_000;
    let fields: String = (0..COUNT).map(|n| format!("f{n}(x{n}: Int): Int\n")).collect();
    let document: Document = format!("type T {{ {fields} }}").parse().unwrap();
    let Definition::Type(ty) = only(&document) else { panic!("not a type") };
    assert_eq!(ty.fields().len(), COUNT);
    for (n, field) in ty.fields().iter().enumerate().step_by(9_999) {
        assert_eq!(field.name().as_str(), format!("f{n}"));
        assert_eq!(field.arguments().len(), 1);
        assert_eq!(field.arguments().get(0).unwrap().name().as_str(), format!("x{n}"));
    }
}

/// 50,000 items in a list value, and 50,000 definitions in a document, are read whole.
#[test]
fn many_items_and_definitions() {
    const COUNT: usize = 50_000;
    let document: Document = format!("{{ a(x: [{}]) }}", "1 ".repeat(COUNT)).parse().unwrap();
    let Definition::Operation(operation) = only(&document) else { panic!("not an operation") };
    let Some(Selection::Field(field)) = operation.selection_set().get(0) else { panic!("not a field") };
    let ValueKind::List(items) = field.arguments().get(0).unwrap().value().kind() else { panic!("not a list") };
    assert_eq!(items.len(), COUNT);

    let document: Document = "{ a } scalar S ".repeat(COUNT / 2).parse().unwrap();
    assert_eq!(document.definitions().len(), COUNT);
    let executable = document.definitions().iter().filter(|definition| definition.is_executable()).count();
    assert_eq!(executable, COUNT / 2);
}
