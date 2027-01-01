//! Reading and printing agree: a random schema, printed and read again, says the same, and
//! prints as the same text. And a schema is the same from one text as from several.
//!
//! What is compared is [`dump`]: everything the readers of a schema give, the number of each
//! thing included. Printing merges an extension into what it extends, and changes no number.

mod common;

use common::*;
use manifold_schema::*;

const CASES: u64 = if cfg!(miri) {
    3
} else if cfg!(debug_assertions) {
    3_000
} else {
    50_000
};

/// Seeds of cases that failed once.
const REGRESSIONS: &[u64] = &[];

/// Every kind of thing a schema can have, by the label of its line in a dump. The locations
/// of a directive are not in the list.
const THINGS: [&str; 34] = [
    "argument",
    "argument-definition",
    "default",
    "deprecation",
    "description",
    "directive",
    "directive-definition",
    "enum",
    "enum-value",
    "field",
    "implements",
    "input",
    "input-field",
    "interface",
    "member",
    "object-field",
    "one-of",
    "possible",
    "root",
    "scalar",
    "schema",
    "specified-by",
    "type",
    "type-reference",
    "union",
    "value-boolean",
    "value-enum",
    "value-float",
    "value-int",
    "value-list",
    "value-null",
    "value-object",
    "value-string",
    "location-QUERY",
];

/// The ways of writing a schema that the generator has to have used. Each location of the
/// type system where a directive can be applied is one more.
const FORMS: [&str; 26] = [
    "block-string",
    "built-in-defined",
    "deepest-type",
    "default-name-not-root",
    "deprecated-without-reason",
    "extend-built-in-directive",
    "extend-built-in-enum",
    "extend-built-in-scalar",
    "extend-built-in-type",
    "extend-directive",
    "extend-enum",
    "extend-input",
    "extend-interface",
    "extend-scalar",
    "extend-schema",
    "extend-type",
    "extend-union",
    "inherited-field",
    "input-object-value",
    "narrowed-field",
    "no-schema",
    "one-value-for-a-list",
    "quoted-string",
    "repeatable",
    "repeated-directive",
    "roots-in-extension-only",
];

/// `text` reads, and what it says is kept by printing. Returns the dump of the schema.
#[track_caller]
fn round_trip(text: &str, whence: &str) -> String {
    let schema = match text.parse::<Schema>() {
        Ok(schema) => schema,
        Err(errors) => panic!("{whence} is refused: {errors}\n{text:?}\n{text}"),
    };
    prints_and_reads(&schema, &format!("{whence}\n{text:?}\n{text}"))
}

/// What `schema` says is kept by printing it and reading that. Returns its dump.
#[track_caller]
fn prints_and_reads(schema: &Schema, whence: &str) -> String {
    let says = dump(schema);
    let printed = schema.to_string();
    let again = match printed.parse::<Schema>() {
        Ok(again) => again,
        Err(errors) => panic!("this prints as a text that is refused: {errors}\n{whence}\nprinted:\n{printed}"),
    };
    let says_again = dump(&again);
    if says_again != says {
        let differs = says.lines().zip(says_again.lines()).find(|(one, other)| one != other);
        panic!("this says something else once printed: {differs:?}\n{whence}\nprinted:\n{printed}");
    }
    assert_eq!(again.to_string(), printed, "this prints differently the second time\n{whence}");
    says
}

/// The schema of `seed` makes the round trip, has the things it was made of, and is the same
/// with other white space, comments and commas in it. Returns what it was made of.
#[track_caller]
fn check(seed: u64) -> Generated {
    let generated = generate(seed);
    let text = &generated.text;
    let says = round_trip(text, &format!("the text of seed {seed}"));
    let things = tally(&says);
    assert_eq!(things, generated.things, "the schema of seed {seed} has other things than it was made of\n{text}\n{says}");
    let respaced = space(&tokens(&generated.definitions), &mut Random::new(!seed));
    let respaced_says = dump(&read(&respaced));
    assert_eq!(respaced_says, says, "the text of seed {seed} says something else with other spacing\n{text:?}\n{respaced:?}");
    generated
}

/// Random schemas make the round trip, and together they have every kind of thing.
#[test]
fn random_schemas() {
    let (mut things, mut forms) = (Tally::new(), Tally::new());
    for seed in 0..CASES {
        let generated = check(seed);
        // Every schema has the built-in things. They do not count.
        generated.things.iter().for_each(|(label, &number)| count(&mut things, label, number));
        generated.forms.iter().for_each(|(label, &number)| count(&mut forms, label, number));
    }
    if cfg!(miri) {
        return;
    }
    for (label, number) in built_in() {
        *things.get_mut(label).expect("every schema has it") -= number * CASES as usize;
    }
    let locations = DirectiveLocation::ALL.iter().map(|location| format!("location-{location}")).filter(|label| label != "location-QUERY");
    let mut expected: Vec<String> = THINGS.map(str::to_owned).into_iter().chain(locations).collect();
    expected.sort();
    assert_eq!(things.keys().cloned().collect::<Vec<_>>(), expected, "the kinds of thing that were met, and all there are");
    // The first locations are the executable ones, where nothing in a schema stands.
    let applied = DirectiveLocation::ALL[8..].iter().map(|location| format!("applied-at-{location}"));
    let expected: Vec<String> = FORMS.map(str::to_owned).into_iter().chain(["schema".to_owned()]).chain(applied).collect();
    for form in expected {
        let number = forms.get(&form).copied().unwrap_or(0);
        assert!(number >= 20, "only {number} of {form}");
    }
    for (thing, number) in things {
        // Each schema is one schema, and the count above took that away.
        assert!(number >= 200 || thing == "schema", "only {number} of {thing}");
    }
}

/// Cases that failed once hold.
#[test]
fn regressions() {
    for &seed in REGRESSIONS {
        check(seed);
    }
}

/// The text that uses the whole language makes the round trip.
#[test]
fn the_whole_language() {
    round_trip(WHOLE, "the whole language");
}

/// Reads `texts` in order into one schema.
#[track_caller]
fn read_all(texts: &[String], whence: &str) -> Schema {
    let mut builder = Schema::builder();
    for text in texts {
        builder.document(&text.parse().expect("the text is a document"));
    }
    match builder.build() {
        Ok(schema) => schema,
        Err(errors) => panic!("{whence} is refused in {} texts: {errors}\n{texts:#?}", texts.len()),
    }
}

/// The same definitions in one document and in several are the same schema.
///
/// With every definition in the first document and extensions in the others, it is the same to
/// the last number. With definitions in several documents, a type may be named by a document
/// before the one that defines it, and so have another number: then all but the numbers is the
/// same. An extension must not stand in a document before what it extends.
#[test]
fn one_document_or_several() {
    for seed in 0..CASES / 3 {
        let Generated { definitions, .. } = generate(seed);
        let mut random = Random::new(!seed);
        let whence = format!("the schema of seed {seed}");
        let (extensions, definitions): (Vec<_>, Vec<_>) = definitions.into_iter().partition(|definition| definition.is_extension);
        let text_of = |definitions: &[Definition], random: &mut Random| space(&tokens(definitions), random);

        let all = [&definitions[..], &extensions[..]].concat();
        let whole = read(&text_of(&all, &mut random));

        let mut texts = vec![text_of(&definitions, &mut random)];
        texts.extend(extensions.iter().map(|extension| text_of(std::slice::from_ref(extension), &mut random)));
        assert_eq!(dump(&read_all(&texts, &whence)), dump(&whole), "{whence}\n{texts:#?}");

        let size = 1 + random.below(3);
        let texts: Vec<String> = all.chunks(size).map(|chunk| text_of(chunk, &mut random)).collect();
        let split = read_all(&texts, &whence);
        assert_eq!(dump_without_numbers(&split), dump_without_numbers(&whole), "{whence}\n{texts:#?}");
        prints_and_reads(&split, &whence);
    }
}

/// What is added to a built-in type or directive is kept, or it is refused.
#[test]
fn additions_to_what_is_built_in() {
    let extensions = [
        "extend type __Type { more: Int }",
        "extend type __Type implements Node { id: ID }",
        "extend enum __TypeKind { MORE }",
        "extend scalar String @mark",
        "extend directive @skip @mark",
    ];
    let mut lost = Vec::new();
    for extension in extensions {
        let text = format!("type Query {{ a: Int }} interface Node {{ id: ID }} directive @mark on SCALAR | DIRECTIVE_DEFINITION {extension}");
        let Ok(schema) = text.parse::<Schema>() else { continue };
        if dump(&read(&schema.to_string())) != dump(&schema) {
            lost.push(extension);
        }
    }
    assert!(lost.is_empty(), "these are taken, and are not in the text the schema prints as: {lost:#?}");
}

/// A description given in code to a built-in type is kept, or it is refused.
#[test]
fn a_description_of_what_is_built_in() {
    let mut builder = Schema::builder();
    builder.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT));
    let _ = builder.ty(TypeId::STRING).description("Text.");
    if let Ok(schema) = builder.build() {
        prints_and_reads(&schema, "`String` with a description");
    }
}

/// A value said in code that the language has no literal for is refused, whatever scalar it is
/// for. What is not refused prints and reads back.
#[test]
fn values_said_in_code() {
    let number = |text: &str| Value::Int(text.into());
    let float = |text: &str| Value::Float(text.into());
    let object = |name: &str| Value::Object(vec![(name.into(), Value::Null)]);
    let cases = [
        ("Int", number("7")),
        ("Int", number("+7")),
        ("Int", number("007")),
        ("ID", number("seven")),
        ("Float", float(".5")),
        ("Float", float("5.")),
        ("Float", float("5")),
        ("Any", number("")),
        ("Any", float("1 2")),
        ("Any", Value::enumeration("true")),
        ("Any", Value::enumeration("a b")),
        ("Any", object("a")),
        ("Any", object("a b")),
        ("Any", vec!["\r", "\"\"\"", "\u{0}"].into()),
    ];
    let mut lost = Vec::new();
    for (scalar, value) in cases {
        let mut builder = Schema::builder();
        builder.define(TypeKind::Scalar, "Any");
        let ty = TypeRef::new(builder.named(scalar));
        let mut query = builder.define(TypeKind::Object, "Query");
        query.field("a", TypeRef::new(TypeId::INT)).argument("b", ty).default_value(value.clone());
        let Ok(schema) = builder.build() else { continue };
        let again = schema.to_string().parse::<Schema>();
        if again.is_err() || again.is_ok_and(|again| dump(&again) != dump(&schema)) {
            lost.push(format!("{scalar}: {value:?}"));
        }
    }
    assert!(lost.is_empty(), "these values are taken, and do not read back once printed: {lost:#?}");
}

/// A dump tells apart schemas that say almost the same.
#[test]
fn a_dump_shows_each_difference() {
    const REST: &str = "scalar Any interface Node { id: ID } type A { a: Int } type B { b: Int } directive @d(a: Any) repeatable on SCHEMA | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION";
    let pairs = [
        ("type Query { a: Int }", "type Query { a: Int! }"),
        ("type Query { a: Int }", "type Query { a: ID }"),
        ("type Query { a: Int }", "type Query { b: Int }"),
        ("type Query { a: [[Int]!] }", "type Query { a: [[Int]]! }"),
        ("type Query { a: Int }", "type Query { \"\" a: Int }"),
        ("type Query { \"\\n\" a: Int }", "type Query { \"\\\\n\" a: Int }"),
        ("type Query { a: Int b: Int }", "type Query { b: Int a: Int }"),
        ("type Query { a: Int }", "\"\" type Query { a: Int }"),
        ("type Query { a: Int }", "\"\" schema { query: Query } type Query { a: Int }"),
        ("type Query { a: Int }", "schema { query: A } type Query { a: Int }"),
        ("type Query { a: Int }", "schema { query: Query mutation: A } type Query { a: Int }"),
        ("type Query { a: Int }", "extend schema @d type Query { a: Int }"),
        ("type Query { a: Int }", "type Query { a: Int } extend type Query @d"),
        ("type Query { a: Int }", "type Query { a: Int @d }"),
        ("type Query { a: Int @d }", "type Query { a: Int @d @d }"),
        ("type Query { a: Int @d(a: 1) }", "type Query { a: Int @d(a: 1.0) }"),
        ("type Query { a: Int @d(a: 1) }", "type Query { a: Int @d(a: \"1\") }"),
        ("type Query { a: Int @d(a: [[], 1]) }", "type Query { a: Int @d(a: [[1]]) }"),
        ("type Query { a: Int @d(a: null) }", "type Query { a: Int @d(a: nil) }"),
        ("type Query { a: Int @d(a: null) }", "type Query { a: Int @d }"),
        ("type Query { a: Int @d(a: {}) }", "type Query { a: Int @d(a: []) }"),
        ("type Query { a: Int @deprecated }", "type Query { a: Int @deprecated(reason: \"No longer supported\") }"),
        ("type Query { a(b: Int): Int }", "type Query { a(b: Int = null): Int }"),
        ("type Query { a(b: Int): Int }", "type Query { a(b: Int @d): Int }"),
        ("type Query { a(b: Int): Int }", "type Query { a(\"\" b: Int): Int }"),
        ("type Query { a(b: Int, c: Int): Int }", "type Query { a(c: Int, b: Int): Int }"),
        ("type Query { id: ID }", "type Query implements Node { id: ID }"),
        ("type Query { a: Int } union U = A | B", "type Query { a: Int } union U = B | A"),
        ("type Query { a: Int } enum E { A B }", "type Query { a: Int } enum E { B A }"),
        ("type Query { a: Int } enum E { A }", "type Query { a: Int } enum E { \"\" A }"),
        ("type Query { a: Int } enum E { A }", "type Query { a: Int } enum E { A @deprecated }"),
        ("type Query { a: Int } input I { a: Int }", "type Query { a: Int } input I @oneOf { a: Int }"),
        ("type Query { a: Int } input I { a: Int }", "type Query { a: Int } input I { a: Int = 1 }"),
        ("type Query { a: Int } scalar S", "type Query { a: Int } scalar S @specifiedBy(url: \"\")"),
        ("type Query { a: Int } directive @e on FIELD", "type Query { a: Int } directive @e repeatable on FIELD"),
        ("type Query { a: Int } directive @e on FIELD", "type Query { a: Int } directive @e on QUERY"),
        ("type Query { a: Int } directive @e on FIELD", "type Query { a: Int } directive @e(a: Int) on FIELD"),
        ("type Query { a: Int } directive @e on FIELD", "type Query { a: Int } \"\" directive @e on FIELD"),
        ("type Query { a: Int } directive @e on FIELD", "type Query { a: Int } directive @e @deprecated on FIELD"),
    ];
    for (one, other) in pairs {
        let (one, other) = (format!("{one} {REST}"), format!("{other} {REST}"));
        assert_ne!(dump(&read(&one)), dump(&read(&other)), "{one}\n{other}");
        assert_ne!(dump_without_numbers(&read(&one)), dump_without_numbers(&read(&other)), "{one}\n{other}");
    }
    let (one, other) = ("type Query { a: Int } scalar A", "scalar A type Query { a: Int }");
    assert_ne!(dump(&read(one)), dump(&read(other)));
    assert_eq!(dump_without_numbers(&read(one)), dump_without_numbers(&read(other)));
}
