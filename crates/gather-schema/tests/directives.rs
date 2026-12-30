//! Directives: what a definition has to have and must not refer to, where a directive is
//! applied and with which arguments, and the directives that the specification defines.

use gather_schema::{DirectiveId, DirectiveLocation, Error, Schema, SchemaBuilder, TypeId, TypeKind, TypeRef};
use gather_syntax::Location;

const INT: TypeRef = TypeRef::new(TypeId::INT);

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source` without its marks, and where the marks stood.
fn unmarked(marked: &str) -> (String, Vec<usize>) {
    let (mut source, mut marks) = (String::new(), Vec::new());
    for (number, part) in marked.split('‹').enumerate() {
        if number > 0 {
            marks.push(source.len());
        }
        source.push_str(part);
    }
    if !source.contains("type Query") {
        source.push_str("\ntype Query { q: Int }");
    }
    (source, marks)
}

/// Whether `message` has every part of `expected`, which `…` stands between, in order.
fn says(message: &str, expected: &str) -> bool {
    let mut rest = message;
    expected.split('…').all(|part| match rest.split_once(part) {
        Some((_, after)) => {
            rest = after;
            true
        }
        None => false,
    })
}

/// The text is a schema.
#[track_caller]
fn holds(source: &str) -> Schema {
    let (source, _) = unmarked(source);
    source.parse().unwrap_or_else(|errors| panic!("{source}\nis refused:\n{errors}"))
}

/// The text is refused with as many errors as are expected and no more. Each is expected in
/// the order of the text: a `‹` stands where the error starts, and its message has the parts
/// that are given.
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    let (source, marks) = unmarked(marked);
    assert_eq!(marks.len(), expected.len(), "one mark for each error: {marked}");
    let Err(errors) = source.parse::<Schema>() else { panic!("{source}\nis a schema") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for (&mark, expected) in marks.iter().zip(expected) {
        let found = left.iter().position(|error| error.span().is_some_and(|span| span.start as usize == mark) && says(error.message(), expected));
        let Some(found) = found else { panic!("{source}\nhas no error at byte {mark} that says {expected:?}:\n{errors}") };
        let error = left.remove(found);
        let before = &source[..mark];
        let line = before.matches('\n').count() as u32 + 1;
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
        assert_eq!(error.location(), Some(Location { line, column }), "{source}\n{error}");
        assert_eq!(error.document(), Some(0), "{source}\n{error}");
    }
    assert!(left.is_empty(), "{source}\nhas more errors than expected: {left:#?}");
}

/// A builder with a query type in it.
fn builder() -> SchemaBuilder {
    let mut builder = Schema::builder();
    builder.define(TypeKind::Object, "Query").field("q", INT);
    builder
}

/// What was said in code is refused, with these errors and no more, in any order. None of
/// them has a location.
#[track_caller]
fn refused_in_code(builder: SchemaBuilder, expected: &[&str]) {
    let Err(errors) = builder.build() else { panic!("the schema is built, without {expected:?}") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for expected in expected {
        let found = left.iter().position(|error| says(error.message(), expected));
        let Some(found) = found else { panic!("no error says {expected:?}:\n{errors}") };
        let error = left.remove(found);
        assert_eq!((error.location(), error.span(), error.document()), (None, None, None), "{error}");
    }
    assert!(left.is_empty(), "more errors than expected: {left:#?}");
}

/// Every place in a type system where a directive is applied: the name of its location, a
/// text with `$` where the directive stands, and what a message calls the thing it is on.
const PLACES: [(&str, &str, &str); 16] = [
    ("SCHEMA", "schema $ { query: Query }", "the schema"),
    ("SCALAR", "scalar S $", "`S`"),
    ("OBJECT", "type T $ { a: Int }", "`T`"),
    ("FIELD_DEFINITION", "type T { a: Int $ b: Int }", "`T.a`"),
    ("FIELD_DEFINITION", "interface I { a: Int $ }", "`I.a`"),
    ("ARGUMENT_DEFINITION", "type T { a(x: Int = 1 $, y: Int): Int }", "`T.a(x:)`"),
    ("ARGUMENT_DEFINITION", "interface I { a(x: Int $): Int }", "`I.a(x:)`"),
    ("ARGUMENT_DEFINITION", "directive @other(x: Int $) on FIELD", "`@other(x:)`"),
    ("INTERFACE", "interface I $ { a: Int }", "`I`"),
    ("UNION", "union U $ = Query", "`U`"),
    ("ENUM", "enum E $ { A }", "`E`"),
    ("ENUM_VALUE", "enum E { A $ B }", "`E.A`"),
    ("INPUT_OBJECT", "input N $ { a: Int }", "`N`"),
    ("INPUT_FIELD_DEFINITION", "input N { a: Int $ }", "`N.a`"),
    ("DIRECTIVE_DEFINITION", "directive @other $ on FIELD", "`@other`"),
    ("DIRECTIVE_DEFINITION", "directive @other(x: Int) $ repeatable on FIELD", "`@other`"),
];

/// The definitions of what can be extended with a directive, and their extensions: `$`
/// stands where a directive does.
const EXTENDED: [(&str, &str, &str); 8] = [
    ("SCHEMA", "schema $ { query: Query } extend schema $", "the schema"),
    ("SCALAR", "scalar S $ extend scalar S $", "`S`"),
    ("OBJECT", "type T $ { a: Int } extend type T $", "`T`"),
    ("INTERFACE", "interface I $ { a: Int } extend interface I $", "`I`"),
    ("UNION", "union U $ = Query extend union U $", "`U`"),
    ("ENUM", "enum E $ { A } extend enum E $", "`E`"),
    ("INPUT_OBJECT", "input N $ { a: Int } extend input N $", "`N`"),
    ("DIRECTIVE_DEFINITION", "directive @other $ on FIELD extend directive @other $", "`@other`"),
];

/// The twelve type system locations are all among the places.
#[test]
fn every_location_is_covered() {
    let executable = 8;
    for location in &DirectiveLocation::ALL[executable..] {
        assert!(PLACES.iter().any(|(name, ..)| *name == location.to_string()), "{location}");
    }
    assert_eq!(DirectiveLocation::ALL.len() - executable, 12);
}

// ---------------------------------------------------------------------------------------
// Definitions
// ---------------------------------------------------------------------------------------

/// A directive says where it may be applied. The grammar asks this of a text, and the
/// checks of what is said in code.
#[test]
fn a_location_is_needed() {
    let mut b = builder();
    b.directive("d");
    refused_in_code(b, &["`@d`…no location"]);
    let mut b = builder();
    b.directive("d").location(DirectiveLocation::Query);
    b.build().unwrap();
}

/// A directive that the builder gave a number and that is never defined is an error, whether
/// it is applied or not.
#[test]
fn a_directive_that_is_only_named() {
    let mut b = builder();
    let ghost = b.directive_named("ghost");
    refused_in_code(b, &["`@ghost` is not defined"]);
    // Applied, it is an error where it is applied, and no other.
    let mut b = builder();
    assert_eq!(b.directive_named("ghost"), ghost);
    b.apply(ghost);
    refused_in_code(b, &["`@ghost`…the schema…not defined"]);
    // Defined later, it is none.
    let mut b = builder();
    b.directive_named("ghost");
    b.directive("ghost").location(DirectiveLocation::Field);
    b.build().unwrap();
}

/// Names are names of the language, each defined once, and the built-in ones are taken.
#[test]
fn names() {
    for name in ["", "a b", "1a", "@a"] {
        let mut b = builder();
        b.directive(name).location(DirectiveLocation::Field);
        refused_in_code(b, &[&format!("`@{name}`…not a name")]);
        let mut b = builder();
        b.directive("d").location(DirectiveLocation::Field).argument(name, INT);
        refused_in_code(b, &[&format!("`@d({name}:)`…not a name")]);
    }
    let mut b = builder();
    b.directive("d").location(DirectiveLocation::Field);
    b.directive("d").location(DirectiveLocation::Field);
    b.directive("skip");
    refused_in_code(b, &["`@d` is defined twice", "`@skip` is built in"]);
}

/// The arguments of a directive have different names and are of input types.
#[test]
fn arguments_of_a_definition() {
    holds("directive @d(a: Int, b: [E!]!, c: N, A: S) on FIELD enum E { A } input N { a: Int } scalar S");
    refused("directive @d(a: Int, b: Int, ‹a: Int) on FIELD", &["`@d(a:)`…twice"]);
    refused(
        "directive @d(‹a: Query, ‹b: [I!], ‹c: U!) on FIELD interface I { a: Int } union U = Query",
        &["`@d(a:)`…`Query`", "`@d(b:)`…`I`", "`@d(c:)`…`U`"],
    );
}

// ---------------------------------------------------------------------------------------
// Definitions that use themselves
// ---------------------------------------------------------------------------------------

/// A definition does not use its own directive, on itself, on an argument or in an
/// extension.
#[test]
fn a_directive_on_its_own_definition() {
    refused("directive @‹a(x: String @a) on ARGUMENT_DEFINITION", &["`@a`…uses `@a`"]);
    refused("directive @‹a @a on DIRECTIVE_DEFINITION", &["`@a`…uses `@a`"]);
    refused("directive @‹a on DIRECTIVE_DEFINITION extend directive @a @a", &["`@a`…uses `@a`"]);
    // Twice in one definition is one error.
    refused("directive @‹a(x: Int @a, y: Int @a) @a on ARGUMENT_DEFINITION | DIRECTIVE_DEFINITION", &["`@a`…uses `@a`"]);
}

/// Directives that use each other are each reported, and one that only uses them is not.
#[test]
fn directives_in_a_circle() {
    let locations = "on ARGUMENT_DEFINITION | DIRECTIVE_DEFINITION";
    refused(&format!("directive @‹a(x: Int @b) {locations} directive @‹b(x: Int @a) {locations}"), &["`@a`", "`@b`"]);
    refused(&format!("directive @‹a @b {locations} directive @‹b(x: Int @a) {locations}"), &["`@a`", "`@b`"]);
    refused(
        &format!("directive @‹a @b {locations} directive @‹b @c {locations} directive @‹c @a {locations} directive @d @a {locations}"),
        &["`@a`", "`@b`", "`@c`"],
    );
    holds(&format!("directive @a @b @c {locations} directive @b @c {locations} directive @c {locations}"));
}

/// The types of a directive's arguments are part of its definition, with everything in them.
#[test]
fn a_directive_in_the_types_of_its_arguments() {
    // An input object: on the type, on a field, on the type of a field, however deep.
    refused("directive @‹a(x: N) on INPUT_OBJECT input N @a { b: Int }", &["`@a`"]);
    refused("directive @‹a(x: [N!]) on INPUT_FIELD_DEFINITION input N { b: Int c: Int @a }", &["`@a`"]);
    refused("directive @‹a(x: N) on INPUT_FIELD_DEFINITION input N { m: [M!] } input M { n: N o: O } input O { b: Int @a }", &["`@a`"]);
    // An enum and its values, a scalar.
    refused("directive @‹a(x: E) on ENUM enum E @a { A }", &["`@a`"]);
    refused("directive @‹a(x: E) on ENUM_VALUE enum E { A B @a }", &["`@a`"]);
    refused("directive @‹a(x: S) on SCALAR scalar S @a", &["`@a`"]);
    refused("directive @‹a(x: String) on SCALAR extend scalar String @a", &["`@a`"]);
    refused("directive @‹a(x: N) on SCALAR input N { e: Int s: [S] } scalar S @a", &["`@a`"]);
    // Through a type and another directive.
    refused(
        "directive @‹a(x: N) on ENUM_VALUE input N { b: Int @b(y: A) } directive @‹b(y: E) on INPUT_FIELD_DEFINITION enum E { A @a }",
        &["`@a`", "`@b`"],
    );
}

/// A directive may be applied to a type it does not refer to, and refer to types in a circle
/// that it is not applied in.
#[test]
fn definitions_that_do_not_use_themselves() {
    holds("directive @a(x: N) on INPUT_OBJECT | ENUM input N { n: N m: M } input M @b { n: [N!] } directive @b on INPUT_OBJECT enum E @a { A }");
    // What the type of another type's field is does not matter to an output type.
    holds("directive @a(x: Int) on OBJECT | FIELD_DEFINITION type T @a { t: T @a(x: 1) }");
}

// ---------------------------------------------------------------------------------------
// Where directives are applied
// ---------------------------------------------------------------------------------------

/// A directive is applied at a location it is for, and not at any other.
#[test]
fn locations() {
    for (location, place, subject) in PLACES {
        holds(&format!("directive @d on {location} {}", place.replace('$', "@d")));
        // For every location but the one it is applied at.
        let others: Vec<String> = DirectiveLocation::ALL.iter().map(|other| other.to_string()).filter(|other| *other != location).collect();
        let source = format!("directive @d on {} {}", others.join(" | "), place.replace('$', "‹@d"));
        refused(&source, &[&format!("`@d`…{subject}…not for {location}")]);
    }
}

/// A directive that is not defined is an error in each place it is applied, and its
/// arguments are not looked at.
#[test]
fn undefined_directives() {
    for (_, place, subject) in PLACES {
        refused(&place.replace('$', "‹@d(a: 1, a: 2) ‹@d"), &[&format!("`@d`…{subject}…not defined"), &format!("`@d`…{subject}…not defined")]);
    }
}

/// A directive is applied once in a place, unless it is repeatable.
#[test]
fn repeated_directives() {
    for (location, place, subject) in PLACES {
        let twice = format!("`@d`…{subject} twice");
        refused(&format!("directive @d on {location} {}", place.replace('$', "@d ‹@d ‹@d")), &[&twice, &twice]);
        holds(&format!("directive @d repeatable on {location} {}", place.replace('$', "@d @d @d")));
        // Another directive between the two, and none of it twice.
        holds(&format!("directive @d on {location} directive @e on {location} {}", place.replace('$', "@d @e")));
        refused(&format!("directive @d on {location} directive @e on {location} {}", place.replace('$', "@d @e ‹@d")), &[&twice]);
    }
}

/// A definition and its extensions are one place.
#[test]
fn directives_of_extensions() {
    for (location, extended, subject) in EXTENDED {
        let applied = |first: &str, second: &str| extended.replacen('$', first, 1).replacen('$', second, 1);
        holds(&format!("directive @d on {location} {}", applied("", "@d")));
        holds(&format!("directive @d repeatable on {location} {}", applied("@d", "@d @d")));
        refused(&format!("directive @d on {location} {}", applied("@d", "‹@d")), &[&format!("`@d`…{subject} twice")]);
        refused(&format!("directive @d on FIELD {}", applied("", "‹@d")), &[&format!("`@d`…{subject}…not for {location}")]);
    }
}

/// Two things of one kind are two places.
#[test]
fn places_are_apart() {
    holds("directive @d on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION type T @d { a(x: Int @d, y: Int @d): Int @d b: Int @d } type U @d { a: Int @d }");
}

/// Arguments of an applied directive exist, are given once and are of their types, and the
/// required ones are given.
#[test]
fn arguments_of_applied_directives() {
    for (location, place, subject) in PLACES {
        let definition = format!("directive @d(a: Int!, b: Int! = 1, c: Int) on {location}");
        for good in ["@d(a: 1)", "@d(c: 1, b: 2, a: 3)", "@d(a: 1, c: null)"] {
            holds(&format!("{definition} {}", place.replace('$', good)));
        }
        for (bad, problem) in [
            ("‹@d", format!("`@d`…{subject}…lacks…`a`")),
            ("‹@d(c: 1)", format!("`@d`…{subject}…lacks…`a`")),
            ("‹@d(a: 1, x: 1)", format!("`@d`…{subject}…`x`…no such argument")),
            ("‹@d(a: 1, a: 1)", format!("`@d`…{subject}…`a` twice")),
            ("‹@d(a: \"1\")", format!("`a` of `@d`…{subject}…a string")),
            ("‹@d(a: null)", format!("`a` of `@d`…{subject}…null")),
            ("‹@d(a: 1, b: null)", format!("`b` of `@d`…{subject}…null")),
        ] {
            refused(&format!("{definition} {}", place.replace('$', bad)), &[&problem]);
        }
    }
}

/// Everything that is wrong with one application is reported.
#[test]
fn everything_wrong_with_an_application() {
    refused(
        "directive @d(a: Int!, b: Int!, c: Int) on OBJECT enum E ‹‹‹‹‹‹@d(x: 1, c: 1.5, c: 1) { A }",
        &["not for ENUM", "`x`…no such", "`c`…a number", "`c` twice", "lacks…`a`", "lacks…`b`"],
    );
}

/// What is applied in code is checked in the same way.
#[test]
fn applied_in_code() {
    let mut b = builder();
    let d = b.directive_named("d");
    b.apply(d).argument("a", 1);
    b.apply(d).argument("a", "1").argument("a", 1);
    let other = b.directive_named("other");
    let mut ty = b.define(TypeKind::Object, "T");
    ty.apply(d);
    ty.field("a", INT).apply(other);
    b.directive("d").location(DirectiveLocation::Schema).argument("a", INT.non_null());
    refused_in_code(
        b,
        &["the schema twice", "`a` of `@d`…the schema…a string", "the schema…`a` twice", "`T`…not for OBJECT", "`T`…lacks…`a`", "`@other`…`T.a`…not defined"],
    );
}

// ---------------------------------------------------------------------------------------
// The built-in directives
// ---------------------------------------------------------------------------------------

/// `@deprecated` goes on fields, arguments, input fields, enum values and directives.
#[test]
fn deprecated() {
    for (location, place, subject) in PLACES {
        let allowed = ["FIELD_DEFINITION", "ARGUMENT_DEFINITION", "INPUT_FIELD_DEFINITION", "ENUM_VALUE", "DIRECTIVE_DEFINITION"].contains(&location);
        if allowed {
            holds(&place.replace('$', "@deprecated"));
            holds(&place.replace('$', "@deprecated(reason: \"a\")"));
            refused(&place.replace('$', "@deprecated ‹@deprecated"), &[&format!("`@deprecated`…{subject} twice")]);
            refused(&place.replace('$', "‹@deprecated(reason: null)"), &[&format!("`reason`…{subject}…null")]);
            refused(&place.replace('$', "‹@deprecated(reason: 1)"), &[&format!("`reason`…{subject}…an integer")]);
        } else {
            refused(&place.replace('$', "‹@deprecated"), &[&format!("`@deprecated`…{subject}…not for {location}")]);
        }
    }
}

/// `@specifiedBy` goes on scalars, once and with a URL.
#[test]
fn specified_by() {
    let schema = holds("scalar S @specifiedBy(url: \"x\")");
    assert_eq!(schema.type_named("S").unwrap().specified_by_url(), Some("x"));
    holds("scalar S extend scalar S @specifiedBy(url: \"x\")");
    refused("scalar S ‹@specifiedBy", &["`@specifiedBy`…`S`…lacks…`url`"]);
    refused("scalar S ‹@specifiedBy(url: 1)", &["`url`…`S`…an integer"]);
    refused("scalar S @specifiedBy(url: \"x\") ‹@specifiedBy(url: \"y\")", &["`@specifiedBy`…`S` twice"]);
    for (location, place, subject) in PLACES.into_iter().filter(|(location, ..)| *location != "SCALAR") {
        refused(&place.replace('$', "‹@specifiedBy(url: \"x\")"), &[&format!("`@specifiedBy`…{subject}…not for {location}")]);
    }
}

/// A built-in scalar is specified by the specification, and other directives may be added
/// to it. On `String` the directive also ends up in its own definition, since its argument
/// is a string: that breaks a second rule.
#[test]
fn specified_by_on_a_built_in_scalar() {
    for name in ["Int", "Float", "String", "Boolean", "ID"] {
        let errors = format!("type Query {{ a: Int }} extend scalar {name} @specifiedBy(url: \"x\")").parse::<Schema>().unwrap_err();
        assert!(says(errors[0].message(), &format!("`{name}`…built in")), "{errors}");
        let circles = errors[1..].iter().filter(|error| says(error.message(), "`@specifiedBy` uses `@specifiedBy`")).count();
        assert_eq!((errors.len(), circles), if name == "String" { (2, 1) } else { (1, 0) }, "{errors}");
        holds(&format!("directive @d on SCALAR extend scalar {name} @d"));
    }
    let mut b = builder();
    b.ty(TypeId::INT).specified_by("x");
    refused_in_code(b, &["`Int`…built in"]);
}

/// That error is at the directive in the text, as every error about something read from a
/// text is.
#[test]
fn specified_by_on_a_built_in_scalar_has_a_location() {
    refused("extend scalar Int ‹@specifiedBy(url: \"x\")", &["`Int`…built in"]);
}

/// `@oneOf` goes on input objects.
#[test]
fn one_of() {
    holds("input N @oneOf { a: Int }");
    refused("input N @oneOf ‹@oneOf { a: Int }", &["`@oneOf`…`N` twice"]);
    refused("input N ‹@oneOf(a: 1) { a: Int }", &["`@oneOf`…`N`…`a`…no such argument"]);
    for (location, place, subject) in PLACES.into_iter().filter(|(location, ..)| *location != "INPUT_OBJECT") {
        refused(&place.replace('$', "‹@oneOf"), &[&format!("`@oneOf`…{subject}…not for {location}")]);
    }
}

/// Only the definition of an input object makes it a `@oneOf` one. An extension that tries is
/// one error: nothing is asked of the fields for it, and nothing is applied twice.
#[test]
fn one_of_in_an_extension() {
    refused("input N { a: Int! = 1 } extend input N ‹@oneOf", &["extension…`N`"]);
    refused("input N @oneOf { a: Int } extend input N ‹@oneOf { b: Int }", &["extension…`N`"]);
    refused("type T { a: Int } extend type T ‹@oneOf", &["extension…`T`"]);
    // The other directives of the extension are applied.
    refused("directive @d on INPUT_OBJECT input N { a: Int } extend input N @d ‹@oneOf ‹@d", &["extension…`N`", "`@d`…`N` twice"]);
}

/// `@skip` and `@include` are for operations, and go nowhere in a type system.
#[test]
fn skip_and_include() {
    for (location, place, subject) in PLACES {
        for name in ["skip", "include"] {
            refused(&place.replace('$', &format!("‹@{name}(if: true)")), &[&format!("`@{name}`…{subject}…not for {location}")]);
        }
    }
}

/// The built-in directives have the numbers that the crate names, and what applies one of
/// them in code is checked like the directive itself.
#[test]
fn built_in_directives_in_code() {
    let mut b = builder();
    b.define(TypeKind::Scalar, "S").apply(DirectiveId::SKIP).argument("if", true);
    b.define(TypeKind::Enum, "E").one_of().value("A").deprecated("a").apply(DirectiveId::INCLUDE);
    b.define(TypeKind::Scalar, "R").specified_by("x").specified_by("y");
    refused_in_code(
        b,
        &["`@skip`…`S`…not for SCALAR", "`@oneOf`…`E`…not for ENUM", "`@include`…`E.A`…not for ENUM_VALUE", "`@include`…`E.A`…lacks…`if`", "`@specifiedBy`…`R` twice"],
    );
}
