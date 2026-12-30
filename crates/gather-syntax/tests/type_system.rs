//! The type system half of the grammar, read through the document: schemas, the six kinds of
//! type and directives, as definitions and as extensions, and their descriptions.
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

/// The text is refused as one that does not follow the grammar, at the span between `‹` and
/// `›` and at the location where that span starts.
#[track_caller]
fn refused(marked: &str) -> Error {
    let (before, rest) = marked.split_once('‹').expect("a mark where the span starts");
    let (inside, after) = rest.split_once('›').expect("a mark where the span ends");
    let source = format!("{before}{inside}{after}");
    let error = match source.parse::<Document>() {
        Ok(_) => panic!("{marked:?} is read"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), ErrorKind::Syntax, "the kind for {marked:?}: {error}");
    let span = Span::new(before.len() as u32, (before.len() + inside.len()) as u32);
    assert_eq!(error.span(), span, "the span for {marked:?}: {error}");
    let line = before.matches('\n').count() as u32 + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
    assert_eq!(error.location(), Location { line, column }, "the location for {marked:?}: {error}");
    error
}

/// Each text is refused.
#[track_caller]
fn all_refused(marked: &[&str]) {
    for marked in marked {
        refused(marked);
    }
}

/// The only definition of `document`, whose span is all of the text.
#[track_caller]
fn only(document: &Document) -> Definition<'_> {
    assert_eq!(document.definitions().len(), 1, "{}", document.source());
    let definition = document.definitions().get(0).unwrap();
    assert_eq!(definition.span().text(document.source()), document.source());
    assert!(!definition.is_executable());
    definition
}

/// The type that is all of `document`.
#[track_caller]
fn only_type(document: &Document) -> TypeDefinition<'_> {
    match only(document) {
        Definition::Type(ty) => ty,
        other => panic!("not a type: {other:?}"),
    }
}

/// What `each` makes of every item, with `between` between them.
fn joined<T>(items: impl IntoIterator<Item = T>, between: &str, each: impl Fn(T) -> String) -> String {
    items.into_iter().map(each).collect::<Vec<_>>().join(between)
}

/// Each directive after a space, with its arguments if it has any.
fn directives(directives: List<'_, Directive<'_>>) -> String {
    joined(directives, "", |directive| {
        let arguments = joined(directive.arguments(), ", ", |argument| format!("{}: {}", argument.name(), argument.value()));
        if arguments.is_empty() { format!(" @{}", directive.name()) } else { format!(" @{}({arguments})", directive.name()) }
    })
}

/// Argument definitions or input fields, with commas between.
fn inputs(inputs: List<'_, InputValueDefinition<'_>>) -> String {
    joined(inputs, ", ", |input| {
        let default = input.default_value().map(|value| format!(" = {value}")).unwrap_or_default();
        format!("{}: {}{default}{}", input.name(), input.ty(), directives(input.directives()))
    })
}

/// A type, by everything its readers say but its descriptions. A part that is empty is left
/// out, so a reader that gives a kind something it does not have shows here.
fn outline(ty: TypeDefinition<'_>) -> String {
    let mut out = format!("{}{:?} {}", if ty.is_extension() { "extend " } else { "" }, ty.kind(), ty.name());
    let mut part = |name: &str, text: String| {
        if !text.is_empty() {
            out.push_str(&format!(" {name}[{text}]"));
        }
    };
    part("implements", joined(ty.implements(), ", ", |name| name.to_string()));
    part("directives", directives(ty.directives()).trim_start().to_owned());
    part("members", joined(ty.members(), ", ", |name| name.to_string()));
    part("fields", joined(ty.fields(), ", ", |field| format!("{}({}): {}{}", field.name(), inputs(field.arguments()), field.ty(), directives(field.directives()))));
    part("values", joined(ty.values(), ", ", |value| format!("{}{}", value.name(), directives(value.directives()))));
    part("inputs", inputs(ty.input_fields()));
    out
}

/// Each text is one type, with the outline beside it.
#[track_caller]
fn all_types(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let document = read(source);
        let ty = only_type(&document);
        assert_eq!(outline(ty), *expected, "{source}");
        assert!(ty.description().is_none(), "{source}");
    }
}

// ---------------------------------------------------------------------------------------
// Everything at once
// ---------------------------------------------------------------------------------------

/// After any token of a definition, a text that stops there is either whole or cut short, and
/// then the error is at the end of the text. A `•` stands where it is whole.
#[test]
fn cut_short_after_any_token() {
    let texts = [
        "\"d\" schema @ a ( x : 1 ) { query : Q mutation : M subscription : S } •",
        "extend schema @ a • ( x : 1 ) • { query : Q } •",
        "\"d\" scalar S • @ a • ( x : [ 1 ] ) • @ b •",
        "extend scalar S @ a • ( x : 1 ) •",
        "\"d\" type T • implements & A • & B • @ a • ( x : 1 ) • { \"d\" f ( \"d\" x : [ Int ! ] ! = 1 @ b y : T ) : T ! @ c ( z : { } ) g : T } •",
        "extend type T implements A • & B • @ a • { f : T } •",
        "\"d\" interface I • implements A • @ a • { f : T } •",
        "extend interface I @ a • { f : T } •",
        "\"d\" union U • @ a • = | A • | B •",
        "extend union U @ a • = A • | B •",
        "\"d\" enum E • @ a • { \"d\" A @ b ( x : 1 ) B } •",
        "extend enum E { A } •",
        "\"d\" input I • @ a • { \"d\" a : T = { x : [ ] } @ b c : T } •",
        "extend input I { a : T } •",
        "\"d\" directive @ a ( \"d\" x : T = 1 @ b ) @ c ( y : 1 ) repeatable on | FIELD • | QUERY •",
        "extend directive @ a @ b • ( x : 1 ) • @ c •",
    ];
    for text in texts {
        let mut taken = String::new();
        let mut words = text.split(' ').peekable();
        while let Some(word) = words.next() {
            taken.push_str(word);
            if words.next_if_eq(&"•").is_some() {
                only(&read(&taken));
            } else {
                refused(&format!("{taken}‹›"));
            }
            taken.push(' ');
        }
    }
}

/// Executable and type system definitions keep the order they are written in.
#[test]
fn a_mixed_document() {
    let parts = [
        ("type T { a: Int }", "type"),
        ("{ a }", "operation"),
        ("extend schema @a", "schema"),
        ("directive @a on FIELD", "directive"),
        ("fragment F on T { a }", "fragment"),
        ("scalar S", "type"),
        ("schema { query: T }", "schema"),
        ("query Q { a }", "operation"),
        ("extend directive @a @b", "directive"),
        ("extend enum E { A }", "type"),
    ];
    let source = joined(parts, "\n", |(text, _)| text.to_owned());
    let document = read(&source);
    assert_eq!(document.definitions().len(), parts.len());
    for (definition, (text, kind)) in document.definitions().iter().zip(parts) {
        let found = match definition {
            Definition::Operation(_) => "operation",
            Definition::Fragment(_) => "fragment",
            Definition::Schema(_) => "schema",
            Definition::Type(_) => "type",
            Definition::Directive(_) => "directive",
        };
        assert_eq!(found, kind, "{text}");
        assert_eq!(definition.span().text(&source), text);
        assert_eq!(definition.is_executable(), matches!(kind, "operation" | "fragment"), "{text}");
    }
}

/// Where a definition is whole without braces and its kind has none, braces after it are a
/// query of their own.
#[test]
fn braces_after_what_has_none() {
    for text in ["scalar S", "extend scalar S @a", "union U = A", "union U", "directive @a on FIELD", "extend directive @a @b", "type T { a: Int }"] {
        let document = read(&format!("{text} {{ a }}"));
        assert_eq!(document.definitions().len(), 2, "{text}");
        assert_eq!(document.definitions().get(0).unwrap().span().text(document.source()), text);
        assert!(matches!(document.definitions().get(1), Some(Definition::Operation(operation)) if operation.is_shorthand()), "{text}");
    }
}

// ---------------------------------------------------------------------------------------
// Schemas
// ---------------------------------------------------------------------------------------

/// A schema and an extension of it, in every form the grammar gives.
#[test]
fn schemas() {
    let cases = [
        ("schema { query: Q }", false, "", "query: Q"),
        ("schema { query: Q mutation: M, subscription: S }", false, "", "query: Q, mutation: M, subscription: S"),
        ("schema @a @b(x: 1) { subscription: query }", false, " @a @b(x: 1)", "subscription: query"),
        ("extend schema @a", true, " @a", ""),
        ("extend schema @a @b(x: 1)", true, " @a @b(x: 1)", ""),
        ("extend schema { mutation: M }", true, "", "mutation: M"),
        ("extend schema @a { query: Q mutation: M }", true, " @a", "query: Q, mutation: M"),
    ];
    for (source, extension, applied, roots) in cases {
        let document = read(source);
        let Definition::Schema(schema) = only(&document) else { panic!("{source} is not a schema") };
        assert_eq!(schema.is_extension(), extension, "{source}");
        assert!(schema.description().is_none(), "{source}");
        assert_eq!(directives(schema.directives()), applied, "{source}");
        assert_eq!(joined(schema.root_operations(), ", ", |root| format!("{}: {}", root.operation_type(), root.name())), roots, "{source}");
        assert_eq!(joined(schema.root_operations(), ", ", |root| root.span().text(source).to_owned()), roots, "{source}");
    }
}

/// The ways a schema can be malformed. A definition needs its braces, and an extension needs
/// directives or braces.
#[test]
fn malformed_schemas() {
    all_refused(&[
        "schema‹›",
        "schema ‹Q› { query: Q }",
        "schema @a‹›",
        "schema @a ‹type› T",
        "schema {‹}›",
        "schema { ‹Query›: Q }",
        "schema { ‹\"d\"› query: Q }",
        "schema { query‹}›",
        "schema { query ‹Q› }",
        "schema { query: ‹}›",
        "schema { query: ‹[›Q] }",
        "schema { query: Q‹!› }",
        "schema { query: Q ‹@›a }",
        "schema { query: Q } ‹@›a",
        "schema @a(x: ‹$›y) { query: Q }",
        "extend schema‹›",
        "extend schema ‹type› T",
        "extend schema {‹}›",
        "extend schema @a {‹}›",
    ]);
}

// ---------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------

/// The six kinds, each with the keyword that starts it.
const KINDS: [(TypeKind, &str); 6] = [
    (TypeKind::Scalar, "scalar"),
    (TypeKind::Object, "type"),
    (TypeKind::Interface, "interface"),
    (TypeKind::Union, "union"),
    (TypeKind::Enum, "enum"),
    (TypeKind::InputObject, "input"),
];

/// What every kind of type has in common: its keyword, a name that is enough for a
/// definition, directives that are enough for an extension, and an extension that has to add
/// something.
#[test]
fn every_kind_of_type() {
    for (kind, keyword) in KINDS {
        assert_eq!(kind.keyword(), keyword);
        all_types(&[
            (&format!("{keyword} T"), &format!("{kind:?} T")),
            (&format!("{keyword} {keyword}"), &format!("{kind:?} {keyword}")),
            (&format!("{keyword} T @a @b(x: [1])"), &format!("{kind:?} T directives[@a @b(x: [1])]")),
            (&format!("extend {keyword} T @a"), &format!("extend {kind:?} T directives[@a]")),
            (&format!("extend {keyword} T @a @b(x: 1)"), &format!("extend {kind:?} T directives[@a @b(x: 1)]")),
        ]);
        all_refused(&[
            &format!("{keyword}‹›"),
            &format!("{keyword} ‹{{›"),
            &format!("{keyword} ‹\"T\"›"),
            &format!("{keyword} T ‹U›"),
            &format!("{keyword} T @a(x: ‹$›y)"),
            &format!("extend {keyword}‹›"),
            &format!("extend {keyword} T‹›"),
            &format!("extend {keyword} T ‹type› U"),
            &format!("extend {keyword} T ‹\"d\"› type U"),
        ]);
    }
}

/// Object and interface types: interfaces, directives and fields, each there or not.
#[test]
fn objects_and_interfaces() {
    for (kind, keyword) in [(TypeKind::Object, "type"), (TypeKind::Interface, "interface")] {
        let cases = [
            ("T { a: Int }", "T fields[a(): Int]"),
            ("T implements A", "T implements[A]"),
            ("T implements & A", "T implements[A]"),
            ("T implements A & B & C", "T implements[A, B, C]"),
            ("T implements & A & B", "T implements[A, B]"),
            ("T implements A @a", "T implements[A] directives[@a]"),
            ("T implements A { a: Int }", "T implements[A] fields[a(): Int]"),
            ("T @a { a: Int }", "T directives[@a] fields[a(): Int]"),
            ("T implements A & B @a @b { a: Int b: [T!]! }", "T implements[A, B] directives[@a @b] fields[a(): Int, b(): [T!]!]"),
            ("T implements implements", "T implements[implements]"),
        ];
        for (text, expected) in cases {
            all_types(&[
                (&format!("{keyword} {text}"), &format!("{kind:?} {expected}")),
                (&format!("extend {keyword} {text}"), &format!("extend {kind:?} {expected}")),
            ]);
        }
        for text in [
            "T {‹}›",
            "T @a {‹}›",
            "T implements A {‹}›",
            "T implements‹›",
            "T implements ‹{› a: Int }",
            "T implements &‹›",
            "T implements & ‹&› A",
            "T implements A &‹›",
            "T implements A ‹B›",
            "T implements A, ‹B›",
            "T implements ‹@›a",
            "T @a ‹implements› A",
            "T { a: Int } ‹@›a",
            "T ‹=› A",
        ] {
            refused(&format!("{keyword} {text}"));
            refused(&format!("extend {keyword} {text}"));
        }
    }
}

/// A field definition with each of its optional parts, and with none, and where each is.
#[test]
fn field_definitions() {
    all_types(&[
        ("type T { a: Int! }", "Object T fields[a(): Int!]"),
        ("type T { a: Int @b @c(x: 1) d: Int }", "Object T fields[a(): Int @b @c(x: 1), d(): Int]"),
        ("type T { a(x: Int): Int }", "Object T fields[a(x: Int): Int]"),
        (
            "type T { a(x: Int = 1 @b, y: [T!]! = [{z: null}]): Int @c d(e: F = G): H }",
            "Object T fields[a(x: Int = 1 @b, y: [T!]! = [{z: null}]): Int @c, d(e: F = G): H]",
        ),
        ("type T { type: type true(null: on): false }", "Object T fields[type(): type, true(null: on): false]"),
    ]);

    let source = "type T { \"d\" a ( \"e\" x : Int = 1 @b ) : [ Int ] @c }";
    let document = read(source);
    let field = only_type(&document).fields().get(0).unwrap();
    assert_eq!(field.span().text(source), "\"d\" a ( \"e\" x : Int = 1 @b ) : [ Int ] @c");
    assert_eq!(field.name().span().text(source), "a");
    assert_eq!(field.ty().span().text(source), "[ Int ]");
    let argument = field.arguments().get(0).unwrap();
    assert_eq!(argument.span().text(source), "\"e\" x : Int = 1 @b");
    assert_eq!(argument.default_value().unwrap().span().text(source), "1");
}

/// The ways a field definition and its arguments can be malformed.
#[test]
fn malformed_field_definitions() {
    all_refused(&[
        "type T { ‹:› Int }",
        "type T { ‹1›: Int }",
        "type T { a‹}›",
        "type T { a ‹Int› }",
        "type T { a: ‹}›",
        "type T { a: Int ‹=› 1 }",
        "type T { a: Int @b(x: ‹$›y) }",
        "type T { a: Int ‹{› b: Int } }",
        "type T { ‹...›F }",
        "type T { a(‹)›: Int }",
        "type T { a(x‹)›: Int }",
        "type T { a(x: ‹)›: Int }",
        "type T { a(x: ‹1›): Int }",
        "type T { a(x: Int‹:› Int }",
        "type T { a(‹$›x: Int): Int }",
        "type T { a(x: Int = ‹)›: Int }",
        "type T { a(x: Int = ‹$›y): Int }",
        "type T { a(x: Int = [{y: ‹$›z}]): Int }",
        "type T { a(x: Int @b(y: ‹$›z)): Int }",
        "type T { a(x: Int @b ‹=› 1): Int }",
        "type T { a(x: Int) ‹}›",
        "type T { a(x: Int) ‹(›y: Int): Int }",
    ]);
}

/// A union, with members and directives there or not.
#[test]
fn unions() {
    let cases = [
        ("U = A", "U members[A]"),
        ("U = | A", "U members[A]"),
        ("U = A | B | C", "U members[A, B, C]"),
        ("U = | A | B", "U members[A, B]"),
        ("U @a = A | B", "U directives[@a] members[A, B]"),
    ];
    for (text, expected) in cases {
        all_types(&[(&format!("union {text}"), &format!("Union {expected}")), (&format!("extend union {text}"), &format!("extend Union {expected}"))]);
    }
    all_refused(&[
        "union U =‹›",
        "union U = ‹@›a",
        "union U = |‹›",
        "union U = | ‹|› A",
        "union U = A |‹›",
        "union U = A ‹B›",
        "union U = A ‹&› B",
        "union U = ‹[›A]",
        "union U = ‹\"d\"› A",
        "union U ‹|› A",
        "union U = A ‹@›a",
        "union U ‹implements› A",
        "extend union U =‹›",
    ]);
}

/// An enum, with values and directives there or not.
#[test]
fn enums() {
    let cases = [
        ("E { A }", "E values[A]"),
        ("E { A B, C }", "E values[A, B, C]"),
        ("E { A @a(x: 1) @b B @c }", "E values[A @a(x: 1) @b, B @c]"),
        ("E @a { A }", "E directives[@a] values[A]"),
        ("E { enum on True nullable }", "E values[enum, on, True, nullable]"),
    ];
    for (text, expected) in cases {
        all_types(&[(&format!("enum {text}"), &format!("Enum {expected}")), (&format!("extend enum {text}"), &format!("extend Enum {expected}"))]);
    }
    let document = read("enum E { \"d\" A @a }");
    let value = only_type(&document).values().get(0).unwrap();
    assert_eq!(value.span().text(document.source()), "\"d\" A @a");
}

/// The ways an enum can be malformed. `true`, `false` and `null` are not enum values.
#[test]
fn malformed_enums() {
    all_refused(&[
        "enum E {‹}›",
        "enum E @a {‹}›",
        "extend enum E {‹}›",
        "enum E { ‹true› }",
        "enum E { A ‹false› }",
        "extend enum E { \"d\" ‹null› @a }",
        "enum E { ‹1› }",
        "enum E { \"A\" ‹\"B\"› }",
        "enum E { A‹:› Int }",
        "enum E { A ‹=› 1 }",
        "enum E { A ‹|› B }",
        "enum E { A @a(x: ‹$›y) }",
        "enum E ‹=› A",
        "enum E ‹implements› A",
    ]);
}

/// An input object, whose fields may have a constant default and directives.
#[test]
fn input_objects() {
    let cases = [
        ("I { a: Int }", "I inputs[a: Int]"),
        ("I { a: Int! b: [I!] }", "I inputs[a: Int!, b: [I!]]"),
        ("I { a: Int = 1, b: I = {c: [D, null]} }", "I inputs[a: Int = 1, b: I = {c: [D, null]}]"),
        ("I { a: Int @b(x: 1) @c }", "I inputs[a: Int @b(x: 1) @c]"),
        ("I @a { a: Int = -1 @b }", "I directives[@a] inputs[a: Int = -1 @b]"),
    ];
    for (text, expected) in cases {
        all_types(&[(&format!("input {text}"), &format!("InputObject {expected}")), (&format!("extend input {text}"), &format!("extend InputObject {expected}"))]);
    }
    all_refused(&[
        "input I {‹}›",
        "input I @a {‹}›",
        "extend input I {‹}›",
        "input I { a‹}›",
        "input I { a: ‹}›",
        "input I { a‹(›x: Int): Int }",
        "input I { a: Int = ‹}›",
        "input I { a: Int = ‹$›b }",
        "input I { a: Int = {b: ‹$›c} }",
        "input I { a: Int @b(x: ‹$›c) }",
        "input I { a: Int @b ‹=› 1 }",
        "input I ‹implements› A",
    ]);
}

/// What `extend` has to be followed by.
#[test]
fn malformed_extensions() {
    all_refused(&["extend‹›", "extend ‹{› a }", "extend ‹query› Q { a }", "extend ‹fragment› F on T { a }", "extend ‹extend› type T @a", "extend ‹T› @a", "extend ‹\"d\"› type T @a"]);
    let error = refused("extend type T‹›");
    let message = "an extension has to add something: expected `implements`, a directive or `{`, found the end of the document";
    assert_eq!(error.message(), message);
}

// ---------------------------------------------------------------------------------------
// Directives
// ---------------------------------------------------------------------------------------

/// The locations as the grammar lists them: the executable ones, then those of the type system.
const LOCATIONS: [&str; 20] = [
    "QUERY",
    "MUTATION",
    "SUBSCRIPTION",
    "FIELD",
    "FRAGMENT_DEFINITION",
    "FRAGMENT_SPREAD",
    "INLINE_FRAGMENT",
    "VARIABLE_DEFINITION",
    "SCHEMA",
    "SCALAR",
    "OBJECT",
    "FIELD_DEFINITION",
    "ARGUMENT_DEFINITION",
    "INTERFACE",
    "UNION",
    "ENUM",
    "ENUM_VALUE",
    "INPUT_OBJECT",
    "INPUT_FIELD_DEFINITION",
    "DIRECTIVE_DEFINITION",
];

/// The directive that is all of `document`.
#[track_caller]
fn only_directive(document: &Document) -> DirectiveDefinition<'_> {
    match only(document) {
        Definition::Directive(directive) => directive,
        other => panic!("not a directive: {other:?}"),
    }
}

/// A directive definition and an extension of one, with each optional part there or not.
#[test]
fn directive_definitions() {
    // The arguments, the directives applied, whether it is repeatable, and the locations.
    let cases = [
        ("directive @d on FIELD", "", "", false, "FIELD"),
        ("directive @d on | FIELD", "", "", false, "FIELD"),
        ("directive @d on FIELD | QUERY", "", "", false, "FIELD, QUERY"),
        ("directive @d on | FIELD | QUERY", "", "", false, "FIELD, QUERY"),
        ("directive @d repeatable on FIELD", "", "", true, "FIELD"),
        ("directive @d(x: Int) on FIELD", "x: Int", "", false, "FIELD"),
        ("directive @d(x: Int! = 1 @a, y: [T]) on FIELD", "x: Int! = 1 @a, y: [T]", "", false, "FIELD"),
        ("directive @d @a @b(x: 1) on FIELD", "", " @a @b(x: 1)", false, "FIELD"),
        ("directive @ d(x: Int) @a repeatable on SCALAR | ENUM", "x: Int", " @a", true, "SCALAR, ENUM"),
        ("extend directive @d @a", "", " @a", false, ""),
        ("extend directive @d @a @b(x: 1)", "", " @a @b(x: 1)", false, ""),
    ];
    for (source, arguments, applied, repeatable, locations) in cases {
        let document = read(source);
        let directive = only_directive(&document);
        assert_eq!(directive.name(), "d", "{source}");
        assert_eq!(directive.is_extension(), source.starts_with("extend"), "{source}");
        assert!(directive.description().is_none(), "{source}");
        assert_eq!(inputs(directive.arguments()), arguments, "{source}");
        assert_eq!(directives(directive.directives()), applied, "{source}");
        assert_eq!(directive.is_repeatable(), repeatable, "{source}");
        assert_eq!(joined(directive.locations(), ", ", |location| location.to_string()), locations, "{source}");
    }
    for name in ["on", "repeatable", "directive"] {
        let document = read(&format!("directive @{name} on FIELD"));
        assert_eq!(only_directive(&document).name(), name);
    }
}

/// `ALL`, `as_str`, `from_name` and the parser agree with the grammar on every location.
#[test]
fn directive_locations() {
    let all: Vec<&str> = DirectiveLocation::ALL.iter().map(|location| location.as_str()).collect();
    assert_eq!(all, LOCATIONS);
    for (&location, name) in DirectiveLocation::ALL.iter().zip(LOCATIONS) {
        assert_eq!(DirectiveLocation::from_name(name), Some(location));
        assert_eq!(location.to_string(), name);
        let document = read(&format!("directive @d on {name}"));
        assert_eq!(only_directive(&document).locations().iter().collect::<Vec<_>>(), [location]);
    }
    let document = read(&format!("directive @d on {}", LOCATIONS.join(" | ")));
    assert_eq!(only_directive(&document).locations().iter().collect::<Vec<_>>(), DirectiveLocation::ALL);
    for name in ["", "field", "Field", "FIELDS", "FIELD ", "INPUT", "on"] {
        assert_eq!(DirectiveLocation::from_name(name), None, "{name:?}");
    }
}

/// The ways a directive definition and an extension of one can be malformed.
#[test]
fn malformed_directive_definitions() {
    all_refused(&[
        "directive‹›",
        "directive ‹d› on FIELD",
        "directive @‹1› on FIELD",
        "directive @d‹›",
        "directive @d ‹FIELD›",
        "directive @d(‹)› on FIELD",
        "directive @d(x: Int = ‹$›y) on FIELD",
        "directive @d @a(x: ‹$›y) on FIELD",
        "directive @d repeatable ‹@›a on FIELD",
        "directive @d repeatable ‹repeatable› on FIELD",
        "directive @d repeatable ‹FIELD›",
        "directive @d on‹›",
        "directive @d on ‹FIELDS›",
        "directive @d on ‹field›",
        "directive @d on ‹\"FIELD\"›",
        "directive @d on |‹›",
        "directive @d on | ‹|› FIELD",
        "directive @d on FIELD | ‹NOWHERE›",
        "directive @d on FIELD |‹›",
        "directive @d on FIELD ‹QUERY›",
        "directive @d on FIELD ‹@›a",
        "extend directive‹›",
        "extend directive ‹d› @a",
        "extend directive @d‹›",
        "extend directive @d ‹on› FIELD",
        "extend directive @d ‹repeatable›",
        "extend directive @d‹(›x: Int) @a",
        "extend directive @d @a ‹on› FIELD",
        "extend directive @d @a ‹repeatable›",
        "extend directive @d @a(x: ‹$›y)",
    ]);
}

// ---------------------------------------------------------------------------------------
// Descriptions
// ---------------------------------------------------------------------------------------

/// Everything that takes a description, with a `%` where it goes.
const DESCRIBED: &str = "
    % schema { query: Q }
    % scalar S
    % type T { % a(% x: Int, % y: Int): Int % b: Int }
    % interface I { % a(% x: Int): Int }
    % union U = A
    % enum E { % A % B }
    % input N { % a: Int % b: Int }
    % directive @d(% x: Int, % y: Int) on FIELD
";

/// The description of everything in `document` that can have one, in the order they are
/// written.
fn descriptions(document: &Document) -> Vec<Option<StringValue<'_>>> {
    let mut all = Vec::new();
    for definition in document.definitions() {
        match definition {
            Definition::Operation(operation) => all.push(operation.description()),
            Definition::Fragment(fragment) => all.push(fragment.description()),
            Definition::Schema(schema) => all.push(schema.description()),
            Definition::Type(ty) => {
                all.push(ty.description());
                for field in ty.fields() {
                    all.push(field.description());
                    all.extend(field.arguments().iter().map(InputValueDefinition::description));
                }
                all.extend(ty.values().iter().map(EnumValueDefinition::description));
                all.extend(ty.input_fields().iter().map(InputValueDefinition::description));
            }
            Definition::Directive(directive) => {
                all.push(directive.description());
                all.extend(directive.arguments().iter().map(InputValueDefinition::description));
            }
        }
    }
    all
}

/// Everything that takes a description has the one written before it, of either kind of
/// string, or none.
#[test]
fn descriptions_on_everything() {
    let count = DESCRIBED.matches('%').count();
    let bare = read(&DESCRIBED.replace('%', ""));
    assert_eq!(descriptions(&bare).len(), count);
    assert!(descriptions(&bare).iter().all(Option::is_none));

    for quotes in ["\"", "\"\"\""] {
        // Each description says which one it is.
        let mut parts = DESCRIBED.split('%');
        let mut source = parts.next().unwrap().to_owned();
        for (number, part) in parts.enumerate() {
            source.push_str(&format!("{quotes}number {number}{quotes}{part}"));
        }
        let document = read(&source);
        let found = descriptions(&document);
        assert_eq!(found.len(), count);
        for (number, description) in found.into_iter().enumerate() {
            let description = description.unwrap_or_else(|| panic!("number {number} is not there"));
            assert_eq!(description.value(), format!("number {number}"));
            assert_eq!(description.is_block(), quotes.len() == 3);
        }
        for definition in document.definitions() {
            assert!(definition.span().text(&source).starts_with(quotes), "{definition:?}");
        }
    }
}

/// An extension takes no description, whatever it extends. The error is at the description.
#[test]
fn an_extension_takes_no_description() {
    for extended in ["schema @a", "scalar T @a", "type T @a", "interface T @a", "union T @a", "enum T @a", "input T @a", "directive @d @a"] {
        for description in ["\"d\"", "\"\"\"d\"\"\""] {
            read(&format!("extend {extended}"));
            refused(&format!("‹{description}› extend {extended}"));
            refused(&format!("scalar S\n‹{description}›\nextend {extended}"));
        }
    }
}

/// One thing has one description, and what stands between definitions has none.
#[test]
fn malformed_descriptions() {
    all_refused(&[
        "\"d\"‹›",
        "\"d\" ‹\"e\"› type T",
        "type T { \"d\" ‹\"e\"› a: Int }",
        "type T { a: Int \"d\" ‹}›",
        "type T { a(\"d\" ‹)›: Int }",
        "enum E { A \"d\" ‹}›",
        "input I { a: Int \"d\" ‹}›",
        "type ‹\"d\"› T",
        "directive @d on ‹\"d\"› FIELD",
        "type T implements ‹\"d\"› A",
    ]);
}

/// A list of names writes with `{:?}` as the names do.
#[test]
fn debug_output() {
    let document = read("type T implements A & B");
    assert_eq!(format!("{:?}", only_type(&document).implements()), "[\"A\", \"B\"]");
    assert_eq!(format!("{:?}", only(&document)), "Type(TypeDefinition(0..23))");
}
