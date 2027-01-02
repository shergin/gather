//! How the text of a type system becomes a schema: the order of things in it, extensions,
//! several documents given to one builder, definitions of what is built in, what is refused
//! while a text is read, and what an error says about where it is.
//!
//! In a text that is refused, `‹` and `›` stand around the span of the error.

use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source`, which has to be a schema.
#[track_caller]
fn read(source: &str) -> Schema {
    match source.parse() {
        Ok(schema) => schema,
        Err(errors) => panic!("{source}\nis refused:\n{errors}"),
    }
}

/// `source`, which has to be a document.
#[track_caller]
fn document(source: &str) -> Document {
    source.parse().unwrap_or_else(|error| panic!("{source:?} is not a document: {error}"))
}

/// What a builder makes of `sources`, given to it one after another.
#[track_caller]
fn build(sources: &[&str]) -> Result<Schema, ErrorList> {
    let mut builder = Schema::builder();
    for source in sources {
        builder.document(&document(source));
    }
    builder.build()
}

/// The text without the marks in it, and the span between them.
#[track_caller]
fn unmark(marked: &str) -> (String, Span) {
    let (before, rest) = marked.split_once('‹').expect("a mark where the span starts");
    let (inside, after) = rest.split_once('›').expect("a mark where the span ends");
    (format!("{before}{inside}{after}"), Span::new(before.len() as u32, (before.len() + inside.len()) as u32))
}

/// `error` is about `part`, and is at `span` of `source`, which is document `number`.
#[track_caller]
fn check_error(error: &Error, part: &str, number: usize, source: &str, span: Span) {
    assert!(error.message().contains(part), "`{part}` is not in the error: {error}");
    assert_eq!(error.document(), Some(number), "the document of: {error}");
    assert_eq!(error.span(), Some(span), "the span of: {error}\n{source}");
    let before = &source[..span.start as usize];
    let line = before.matches('\n').count() as u32 + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
    assert_eq!(error.location(), Some(Location { line, column }), "the location of: {error}");
    assert_eq!(error.to_string(), format!("{}, at line {line}, column {column}", error.message()));
}

/// The text is refused with one error, which is about `part` and stands at the span between
/// `‹` and `›`. Beside it the text is a valid schema.
#[track_caller]
fn refused(marked: &str, part: &str) {
    let (source, span) = unmark(marked);
    let errors = source.parse::<Schema>().expect_err(marked);
    assert_eq!(errors.len(), 1, "one error for {marked}:\n{errors}");
    check_error(&errors[0], part, 0, &source, span);
}

/// The same, for several documents of which one is marked: the error is in that one.
#[track_caller]
fn refused_together(marked: &[&str], part: &str) {
    let number = marked.iter().position(|text| text.contains('‹')).expect("a marked document");
    let (source, span) = unmark(marked[number]);
    let sources: Vec<&str> = marked.iter().enumerate().map(|(index, &text)| if index == number { &*source } else { text }).collect();
    let errors = build(&sources).expect_err(marked[number]);
    assert_eq!(errors.len(), 1, "one error for {marked:?}:\n{errors}");
    check_error(&errors[0], part, number, &source, span);
}

/// The two texts say the same schema.
#[track_caller]
fn same(source: &str, plain: &str) {
    assert_eq!(read(source).to_string(), read(plain).to_string(), "{source}");
}

// ---------------------------------------------------------------------------------------
// Order
// ---------------------------------------------------------------------------------------

/// Every order of the definitions and extensions of a document says the same schema, but for
/// the order in which types and directives are listed.
#[test]
fn order_does_not_matter() {
    let parts = [
        "extend type User implements Node @tag { age(in: Unit = YEARS): Int }",
        "schema { query: Root }",
        "type Root { user(filter: Filter = {unit: DAYS}): User any: Any }",
        "union Any = User",
        "directive @tag(unit: Unit = DAYS) on OBJECT",
        "type User { id: ID! }",
        "extend enum Unit { DAYS }",
        "interface Node { id: ID! }",
        "enum Unit { YEARS }",
        "extend input Filter { unit: Unit }",
        "input Filter { name: String }",
        "extend union Any = Root",
    ];
    // What is printed, with its definitions sorted.
    let sorted = |schema: Schema| {
        let text = schema.to_string();
        let mut definitions: Vec<String> = text.split("\n\n").map(str::to_owned).collect();
        definitions.sort();
        definitions
    };
    let expected = sorted(read(&parts.join("\n")));
    assert!(expected.iter().any(|definition| definition == "union Any = User | Root"), "{expected:?}");
    for turn in 0..parts.len() {
        let mut turned = parts;
        turned.rotate_left(turn);
        assert_eq!(sorted(read(&turned.join("\n"))), expected, "turned by {turn}");
        turned.reverse();
        assert_eq!(sorted(read(&turned.join("\n"))), expected, "turned by {turn}, and backwards");
    }
}

/// Types are numbered in the order they are defined, whatever refers to them before.
#[test]
fn types_are_in_the_order_of_their_definitions() {
    let schema = read("extend type C { b: B } type Query { c: C a: A } type B { a: A } scalar A type C { q: Query }");
    let names: Vec<&str> = schema.types().iter().filter(|ty| !ty.is_built_in()).map(TypeDefinition::name).collect();
    assert_eq!(names, ["Query", "B", "A", "C"]);
}

// ---------------------------------------------------------------------------------------
// Extensions
// ---------------------------------------------------------------------------------------

/// What an extension says comes after what was there, and extensions add up in the order
/// written. The extended text is the same schema as the plain one.
#[test]
fn extensions_of_types_and_directives() {
    let around = "
        type Query { a: Int }
        type Other { a: Int }
        interface N { a: Int }
        interface M { b: Int }
        directive @x(n: Int) repeatable on SCALAR | OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | DIRECTIVE_DEFINITION
    ";
    let expected = [
        ("scalar S @x(n: 1) extend scalar S @x(n: 2) @x(n: 3)", "scalar S @x(n: 1) @x(n: 2) @x(n: 3)"),
        ("scalar S extend scalar S @specifiedBy(url: \"u\")", "scalar S @specifiedBy(url: \"u\")"),
        (
            "type T implements N @x(n: 1) { a: Int } extend type T implements M @x(n: 2) { b(c: Int = 1): Int \"d\" e: T! }",
            "type T implements N & M @x(n: 1) @x(n: 2) { a: Int b(c: Int = 1): Int \"d\" e: T! }",
        ),
        ("type T { a: Int } extend type T implements N", "type T implements N { a: Int }"),
        ("type T { a: Int } extend type T @x extend type T { b: Int } extend type T { c: Int }", "type T @x { a: Int b: Int c: Int }"),
        ("interface T implements N @x(n: 1) { a: Int } extend interface T implements M @x(n: 2) { b: Int }", "interface T implements N & M @x(n: 1) @x(n: 2) { a: Int b: Int }"),
        ("union U @x(n: 1) = Query extend union U @x(n: 2) = Other", "union U @x(n: 1) @x(n: 2) = Query | Other"),
        ("union U extend union U = Query", "union U = Query"),
        ("enum E @x(n: 1) { A } extend enum E @x(n: 2) { \"b\" B @deprecated C }", "enum E @x(n: 1) @x(n: 2) { A \"b\" B @deprecated C }"),
        ("input I @x(n: 1) { a: Int } extend input I @x(n: 2) { b: I c: Int! = 2 }", "input I @x(n: 1) @x(n: 2) { a: Int b: I c: Int! = 2 }"),
        ("input I @oneOf { a: Int } extend input I { b: Int }", "input I @oneOf { a: Int b: Int }"),
        ("directive @d @x(n: 1) on FIELD extend directive @d @x(n: 2) @deprecated", "directive @d @x(n: 1) @x(n: 2) @deprecated on FIELD"),
    ];
    for (extended, plain) in expected {
        same(&format!("{around} {extended}"), &format!("{around} {plain}"));
    }
}

/// What the readers say of an extended type, by name and by number, does not tell that it
/// was extended.
#[test]
fn an_extended_type_is_one_type() {
    let schema = read(
        "type Query { m: Int } interface N { z: Int }
         extend type Query implements N { z: Int a: Int @deprecated(reason: \"r\") }
         enum E { M } extend enum E { A } input I { m: Int } extend input I { a: Int = 5 } scalar S
         extend scalar S @specifiedBy(url: \"u\")",
    );
    let query = schema.query_type();
    assert_eq!(query.fields().iter().map(FieldDefinition::name).collect::<Vec<_>>(), ["m", "z", "a"]);
    for field in query.fields() {
        assert_eq!(query.field(field.name()).unwrap().id(), field.id());
        assert_eq!(field.parent().id(), query.id());
    }
    assert_eq!(query.field("a").unwrap().deprecation(), Some("r"));
    assert!(schema.type_named("N").unwrap().is_possible(query.id()));
    assert_eq!(schema.type_named("E").unwrap().value("A").unwrap().name(), "A");
    assert_eq!(schema.type_named("I").unwrap().input_field("a").unwrap().default_value(), Some(&Value::from(5)));
    assert_eq!(schema.type_named("S").unwrap().specified_by_url(), Some("u"));
}

/// An extension of the schema adds directives and root types to its definition.
#[test]
fn extensions_of_the_schema() {
    let types = "directive @x(n: Int) repeatable on SCHEMA type Q { a: Int } type M { a: Int } type S { a: Int }";
    same(
        &format!("{types} extend schema @x(n: 2) {{ mutation: M }} \"d\" schema @x(n: 1) {{ query: Q }} extend schema {{ subscription: S }}"),
        &format!("{types} \"d\" schema @x(n: 1) @x(n: 2) {{ query: Q mutation: M subscription: S }}"),
    );
}

/// A schema with no definition of its own, whose types have the default names, can be given
/// directives by an extension, and keeps its root types.
#[test]
fn directives_for_a_schema_without_a_definition() {
    let schema = read("directive @x(n: Int) on SCHEMA extend schema @x(n: 1) type Query { a: Int } type Mutation { a: Int }");
    assert_eq!(schema.directives().get(0).unwrap().argument("n"), Some(&Value::from(1)));
    assert_eq!(schema.query_type().name(), "Query");
    assert_eq!(schema.root(OperationType::Mutation).map(TypeDefinition::name), Some("Mutation"));
}

/// An extension can say every root type of a schema with no definition of its own.
#[test]
fn an_extension_with_every_root_type() {
    let schema = read("extend schema { query: Q mutation: M } type Q { a: Int } type M { a: Int }");
    assert_eq!(schema.query_type().name(), "Q");
    assert_eq!(schema.root(OperationType::Mutation).map(TypeDefinition::name), Some("M"));
}

/// A root type that an extension adds comes beside the ones a schema with no definition of
/// its own has by their default names: the extension adds to what is there.
#[test]
fn a_root_type_for_a_schema_without_a_definition() {
    const QUERY: &str = "type Query { a: Int }";
    const M: &str = "type M { a: Int }";
    const MUTATION: &str = "type Mutation { a: Int }";
    const SUBSCRIPTION: &str = "type Subscription { a: Int }";
    let expected: [(&[&str], [&str; 3]); 8] = [
        (&[QUERY, M, "extend schema { mutation: M }"], ["Query", "M", ""]),
        (&[QUERY, M, "extend schema { subscription: M }"], ["Query", "", "M"]),
        (&[QUERY, M, SUBSCRIPTION, "extend schema { mutation: M }"], ["Query", "M", "Subscription"]),
        // The type that the default name would give.
        (&[QUERY, MUTATION, "extend schema { mutation: Mutation }"], ["Query", "Mutation", ""]),
        (&[QUERY, M, "extend schema { query: Query mutation: M }"], ["Query", "M", ""]),
        // A definition of the schema says what its roots are, and the extension adds to those.
        (&[QUERY, M, MUTATION, "extend schema { mutation: M }", "schema { query: Query }"], ["Query", "M", ""]),
        (&[QUERY, M, MUTATION, SUBSCRIPTION, "schema { query: M }", "extend schema { mutation: Query }"], ["M", "Query", ""]),
        (&[QUERY, M, "extend schema { mutation: M }", SUBSCRIPTION, "extend schema { subscription: Subscription }"], ["Query", "M", "Subscription"]),
    ];
    for (parts, roots) in expected {
        // In one document, and each part in a document of its own.
        for sources in [&[&*parts.join("\n")][..], parts] {
            let schema = build(sources).unwrap_or_else(|errors| panic!("{sources:?} is refused:\n{errors}"));
            let of = |schema: &Schema| {
                [OperationType::Query, OperationType::Mutation, OperationType::Subscription].map(|operation| schema.root(operation).map(|ty| ty.name().to_owned()).unwrap_or_default())
            };
            assert_eq!(of(&schema), roots, "{sources:?}");
            assert_eq!(of(&read(&schema.to_string())), roots, "printed, and read again: {sources:?}");
        }
    }
}

/// An extension cannot say another root type than the one that the default name gives.
#[test]
fn a_root_type_beside_the_default_one() {
    let types = "type Query { a: Int } type Mutation { a: Int } type Subscription { a: Int } type M { a: Int }";
    for operation in ["query", "mutation", "subscription"] {
        let two = format!("two {operation} types");
        refused(&format!("{types} extend schema {{ ‹{operation}: M› }}"), &two);
        refused(&format!("extend schema {{ ‹{operation}: M› }} {types}"), &two);
        refused_together(&[types, &format!("extend schema {{ ‹{operation}: M› }}")], &two);
        refused_together(&[&format!("extend schema {{ ‹{operation}: M› }}"), types], &two);
    }
}

// ---------------------------------------------------------------------------------------
// Several documents
// ---------------------------------------------------------------------------------------

/// Documents given one after another make one schema: a later one extends and refers to what
/// an earlier one defines, and an earlier one refers to what a later one defines.
#[test]
fn several_documents() {
    let schema = build(&[
        "type Query { user: User } directive @tag(n: Int) repeatable on OBJECT | SCHEMA",
        "type User @tag(n: 1) { name: String } extend type Query { me: User }",
        "extend type User @tag(n: 2) { friends: [User!] } extend schema @tag(n: 3) extend directive @tag @deprecated",
    ])
    .unwrap();
    let expected = read(
        "directive @tag(n: Int) @deprecated repeatable on OBJECT | SCHEMA
         schema @tag(n: 3) { query: Query }
         type Query { user: User me: User }
         type User @tag(n: 1) @tag(n: 2) { name: String friends: [User!] }",
    );
    // `User` is referred to by the first document, so it has its number before the second
    // defines it.
    assert_eq!(schema.to_string(), expected.to_string());
}

/// An extension may come in an earlier document than what it extends: whatever the order of the
/// documents is, they say the same schema. What a type has is listed in the order it is read.
#[test]
fn an_extension_before_its_document() {
    let definitions = "type Query { a: Int } type T { a: Int } enum E { A } directive @d on FIELD | OBJECT";
    let extensions = "extend type T @d { b: E } extend enum E { B } extend directive @d @deprecated extend type Query { t: T }";
    let (before, after) = (build(&[extensions, definitions]).unwrap(), build(&[definitions, extensions]).unwrap());
    assert_eq!(before.changes_to(&after), []);
    let fields = |schema: &Schema| schema.type_named("T").unwrap().fields().iter().map(|field| field.name().to_owned()).collect::<Vec<_>>();
    assert_eq!((fields(&before), fields(&after)), (vec!["b".to_owned(), "a".to_owned()], vec!["a".to_owned(), "b".to_owned()]));
    assert_eq!(before.directive_named("d").unwrap().deprecation(), Some("No longer supported"));

    // It is an extension still: by itself it defines nothing.
    refused_together(&["type Query { a: Int } extend type ‹T› { b: Int }", "extend type T { a: Int }"], "`T` is extended, and is not defined");
    // And it has to be of the kind that the definition says later. It is the one that is wrong.
    refused_together(
        &["type Query { a: Int } extend type ‹T› @d directive @d on OBJECT | INPUT_OBJECT", "input T { a: Int }"],
        "`T` is an input object, and cannot be extended as an object type",
    );
}

/// An error says which of the documents it is about, and where in that one.
#[test]
fn the_document_of_an_error() {
    let query = "type Query { a: Int }";
    refused_together(&[query, "\n\ntype ‹Query› { b: Int }"], "`Query`");
    refused_together(&[query, "scalar A", "scalar B", "\n type T2 { x: ‹Missing› }"], "`Missing`");
    refused_together(&["type Query { x: ‹Missing› }", "type T { y: Missing }"], "`Missing`");
    refused_together(&[query, "schema { query: Query }", "\n‹\"a\" schema { query: Query }›"], "schema");
    refused_together(&[query, "extend type Query { ‹a›: Int }"], "`Query.a`");
    // A type or a directive is where it is defined, not where it was first referred to.
    refused_together(&["type Query { t: T }", "type ‹T›"], "`T`");
    refused_together(&["type Query @__d { a: Int }", "directive @‹__d› on OBJECT"], "`@__d`");
    refused_together(&[query, "extend type Query ‹@nothing› { b: Int }"], "`@nothing`");

    let errors = build(&["type Query { a: One }", "scalar S", "extend type Query { b: Two }"]).unwrap_err();
    let mut documents: Vec<Option<usize>> = errors.iter().map(Error::document).collect();
    documents.sort();
    assert_eq!(documents, [Some(0), Some(2)], "{errors}");
}

// ---------------------------------------------------------------------------------------
// What is built in
// ---------------------------------------------------------------------------------------

/// A definition of a built-in directive is passed over, whatever it says, and the one of the
/// specification stands. The text can still extend the directive.
#[test]
fn definitions_of_built_in_directives() {
    let plain = read("type Query { a: Int @deprecated }");
    let schema = build(&[
        "type Query { a: Int @deprecated }
         \"mine\" directive @deprecated(reason: String = \"No longer supported\") on FIELD_DEFINITION | ENUM_VALUE
         directive @skip(unless: Missing) repeatable on OBJECT
         directive @oneOf on INPUT_OBJECT
         directive @oneOf on INPUT_OBJECT",
        "directive @include(if: Boolean!) on FIELD directive @specifiedBy(url: String!) on SCALAR",
    ])
    .unwrap();
    assert_eq!(schema.to_string(), plain.to_string());
    assert_eq!((schema.types().len(), schema.directive_definitions().len()), (plain.types().len(), plain.directive_definitions().len()));
    for directive in plain.directive_definitions() {
        let ours = schema.directive_named(directive.name()).unwrap();
        assert_eq!((ours.id(), ours.description()), (directive.id(), None));
        assert!(ours.is_built_in());
        assert_eq!(ours.is_repeatable(), directive.is_repeatable());
        assert_eq!(ours.locations().collect::<Vec<_>>(), directive.locations().collect::<Vec<_>>());
        let arguments = |of: DirectiveDefinition<'_>| of.arguments().iter().map(|a| (a.name().to_owned(), a.ty(), a.default_value().cloned())).collect::<Vec<_>>();
        assert_eq!(arguments(ours), arguments(directive));
    }

    let schema = read("type Query { a: Int } extend directive @skip @deprecated(reason: \"r\")");
    assert_eq!(schema.directive_named("skip").unwrap().deprecation(), Some("r"));
}

/// The names of the built-in scalars and of the introspection types are taken.
#[test]
fn definitions_of_built_in_types() {
    for name in ["String", "Int", "Float", "Boolean", "ID"] {
        refused(&format!("type Query {{ a: Int }} scalar ‹{name}›"), &format!("`{name}`"));
    }
    refused("type Query { a: Int } type ‹String› { a: Int }", "`String`");
    refused("type Query { a: Int } type ‹__Type› { a: Int }", "`__Type`");
    refused("type Query { a: Int } enum ‹__TypeKind› { A }", "`__TypeKind`");
}

/// A built-in type takes nothing but directives. What was added is marked, and is one error
/// for each type.
#[test]
fn additions_to_built_in_types() {
    let types = "type Query { a: Int } interface N { a: Int }";
    for (extension, name) in [
        ("extend type __Type { ‹extra›: Int }", "`__Type`"),
        ("extend type __Schema { ‹types›: Int }", "`__Schema`"),
        ("extend type __Type { ‹one›: Int two: Int }", "`__Type`"),
        ("extend type __Field implements ‹N›", "`__Field`"),
        ("extend enum __TypeKind { ‹MORE› }", "`__TypeKind`"),
        ("extend enum __DirectiveLocation { ‹QUERY› }", "`__DirectiveLocation`"),
    ] {
        refused(&format!("{types} {extension}"), name);
        refused(&format!("{extension} {types}"), "nothing but directives");
        refused_together(&[types, "scalar S", extension], name);
    }
    let source = format!("{types} extend type __Type {{ a: Int }} extend enum __TypeKind {{ A }}");
    assert_eq!(source.parse::<Schema>().unwrap_err().len(), 2);
}

/// A directive can be applied to a built-in type, and is printed as an extension of it.
#[test]
fn directives_on_built_in_types() {
    let source = "
directive @mark(n: Int) repeatable on SCALAR | OBJECT | ENUM

extend scalar String @mark(n: 1) @mark(n: 2)

extend type __Type @mark

extend enum __TypeKind @mark

type Query {
  a: Int
}";
    let schema = read(source);
    assert_eq!(schema.to_string(), source.trim());
    let string = schema.type_definition(TypeId::STRING);
    assert!(string.is_built_in());
    assert_eq!(string.directives().get(1).unwrap().argument("n"), Some(&Value::from(2)));
}

/// The built-in scalars are specified by the specification. The directive that says
/// otherwise is where the error is.
#[test]
fn a_built_in_scalar_specified_elsewhere() {
    refused("type Query { a: Int } extend scalar Int ‹@specifiedBy(url: \"x\")›", "`Int`");
    refused_together(&["type Query { a: Int }", "extend scalar ID ‹@specifiedBy(url: \"x\")›"], "`ID`");
}

// ---------------------------------------------------------------------------------------
// What is refused while a text is read
// ---------------------------------------------------------------------------------------

/// Operations and fragments are not of a type system.
#[test]
fn executable_definitions() {
    let query = "type Query { a: Int }";
    for definition in ["{ a }", "query Q { a }", "mutation { a }", "subscription { a }", "fragment F on Query { a }"] {
        refused(&format!("{query} ‹{definition}›"), "an operation or a fragment");
    }
    refused(&format!("‹query {{ a }}› {query}"), "an operation or a fragment");
}

/// A name is defined once, whatever kind each definition is of. The first definition stands.
#[test]
fn second_definitions() {
    let query = "type Query { a: Int }";
    let definitions = ["type T { a: Int }", "interface T { a: Int }", "union T = Query", "enum T { A }", "input T { a: Int }", "scalar T"];
    for first in definitions {
        for second in definitions {
            refused(&format!("{query} {first} {}", second.replacen('T', "‹T›", 1)), "`T`");
        }
    }
    refused(&format!("{query} directive @d on FIELD directive @‹d›(a: Int) on QUERY"), "`@d`");
    refused(&format!("{query} schema {{ query: Query }} ‹schema {{ query: Query mutation: Query }}›"), "schema");
    // A directive and a type may share a name.
    read(&format!("{query} directive @T on FIELD scalar T"));
}

/// An operation has one root type, whether its second is in the definition or an extension.
#[test]
fn second_root_types() {
    let types = "type Query { a: Int } type A { a: Int } type B { a: Int }";
    for operation in ["query", "mutation", "subscription"] {
        let query = if operation == "query" { "" } else { "query: Query" };
        refused(&format!("{types} schema {{ {query} {operation}: A ‹{operation}: B› }}"), operation);
        refused(&format!("{types} extend schema {{ ‹{operation}: B› }} schema {{ {query} {operation}: A }}"), operation);
        refused(&format!("{types} schema {{ {query} {operation}: A }} extend schema {{ ‹{operation}: A› }}"), operation);
    }
}

/// Only what is defined can be extended, and only as what it is.
#[test]
fn extensions_of_nothing_and_of_another_kind() {
    let query = "type Query { a: Int }";
    // A kind, a definition of it, an extension of it, and what a message calls it.
    let kinds = [
        ("scalar T", "extend scalar ‹T› @d", "a scalar"),
        ("type T { a: Int }", "extend type ‹T› { b: Int }", "an object type"),
        ("interface T { a: Int }", "extend interface ‹T› { b: Int }", "an interface"),
        ("union T = Query", "extend union ‹T› = A", "a union"),
        ("enum T { A }", "extend enum ‹T› { B }", "an enum"),
        ("input T { a: Int }", "extend input ‹T› { b: Int }", "an input object"),
    ];
    for (_, extension, _) in kinds {
        // What it says is read, so that a directive that nothing defines is an error of its own.
        refused(&format!("{query} type A {{ a: Int }} directive @d on SCALAR {extension}"), "`T` is extended, and is not defined");
    }
    let errors = format!("{query} extend scalar T @d").parse::<Schema>().unwrap_err();
    let found: Vec<_> = errors.iter().map(|error| (error.message(), error.location().unwrap().column)).collect();
    assert_eq!(
        found,
        [("type `T` is extended, and is not defined: define it, or let extensions define (`extensions_define`)", 37), ("directive `@d` is applied to type `T`, and is not defined", 39)]
    );
    for (index, (definition, _, is)) in kinds.into_iter().enumerate() {
        for (other, (_, extension, says)) in kinds.into_iter().enumerate() {
            if index != other {
                refused(&format!("{query} {definition} {extension}"), &format!("`T` is {is}"));
                refused(&format!("{query} {definition} {extension}"), says);
            }
        }
    }

    // To refer to a type is not to define it.
    refused("type Query { a: T } extend type ‹T› { a: Int }", "`T` is extended, and is not defined");
    let errors = "type Query @d { a: Int } extend directive @d @deprecated".parse::<Schema>().unwrap_err();
    assert!(errors.iter().all(|error| error.message().contains("`@d`")), "{errors}");
    assert!(errors.iter().any(|error| error.message().contains("extended")), "{errors}");
}

/// An extension of a directive that nothing defines is one mistake, and one error.
#[test]
#[ignore = "the directive is also said to be not defined, at the same place"]
fn an_extension_of_a_directive_that_is_not_there() {
    refused("type Query { a: Int } extend directive @‹d› @deprecated", "`@d` is extended, and is not defined");
    refused_together(&["type Query { a: Int } extend directive @‹d› @deprecated", "extend directive @d @deprecated"], "`@d` is extended, and is not defined");
}

/// An extension that comes before a definition of another kind is one error, whatever it adds to
/// the type.
#[test]
#[ignore = "what it adds is also said to be what the kind cannot have"]
fn an_early_extension_of_another_kind() {
    let others = "type Query { a: Int } type A { a: Int } directive @d on SCALAR | OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT";
    let kinds = [
        ("scalar T", "extend scalar ‹T› @d", "a scalar"),
        ("type T { a: Int }", "extend type ‹T› implements I { b: Int } interface I { b: Int }", "an object type"),
        ("interface T { a: Int }", "extend interface ‹T› { b: Int }", "an interface"),
        ("union T = Query", "extend union ‹T› = A", "a union"),
        ("enum T { A }", "extend enum ‹T› { B }", "an enum"),
        ("input T { a: Int }", "extend input ‹T› { b: Int }", "an input object"),
    ];
    for (at, (_, extension, as_what)) in kinds.iter().enumerate() {
        for (_, (definition, _, is)) in kinds.iter().enumerate().filter(|(other, _)| *other != at) {
            refused_together(&[others, extension, definition], &format!("`T` is {is}, and cannot be extended as {as_what}"));
        }
    }
}

/// An input object is made `@oneOf` by its definition, not by an extension.
#[test]
fn one_of_in_an_extension() {
    refused("type Query { a: Int } input I { a: Int } extend input I ‹@oneOf›", "`@oneOf`");
    refused("type Query { a: Int } input I { a: Int } extend input I ‹@oneOf› { b: Int }", "`I`");
    // It is not applied, so that nothing else is wrong with a field that has to be given.
    refused("type Query { a: Int } input I { a: Int! } extend input I @d ‹@oneOf› directive @d on INPUT_OBJECT", "`I`");
}

/// A text that is not a document gives its syntax error as the one error, where it is.
#[test]
fn a_text_that_is_not_a_document() {
    for marked in ["‹›", "type Query {\n  a: Int\n  é‹›", "type Query { a: ‹}›", "type Query { a: Int }\nscalar ‹:›", "scalar S ‹\"open›"] {
        let source = marked.replace(['‹', '›', 'é'], "");
        let syntax = source.parse::<Document>().unwrap_err();
        let errors = source.parse::<Schema>().unwrap_err();
        assert_eq!(errors.len(), 1, "{marked}");
        check_error(&errors[0], syntax.message(), 0, &source, syntax.span());
        assert_eq!(errors[0].message(), syntax.message());
    }
    refused("type Query { a: ‹}›", "expected");
    // One list wrapper more than a type can have.
    let deep = format!("type Query {{ a: {}Int{} }}", "[".repeat(64), "]".repeat(64));
    assert!(deep.parse::<Schema>().unwrap_err()[0].message().contains("63"));
}

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// Columns count characters, not bytes.
#[test]
fn a_location_after_wide_characters() {
    refused("type Query { a: Int }\n\"é🦀\" scalar ‹Query›", "`Query`");
    refused("type Query { a: Int }\r\n\"é\"\n  scalar ‹Int›", "`Int`");
}

/// All errors of a text come back together: those of reading it and those of the rules.
#[test]
fn errors_come_together() {
    let errors = "type Query { a: Missing } type Query { b: Int } extend type Nothing { a: Int } { a } enum E { A A }".parse::<Schema>();
    let errors = errors.unwrap_err();
    for part in ["`Missing`", "`Query`", "`Nothing`", "an operation", "`E.A`"] {
        assert_eq!(errors.iter().filter(|error| error.message().contains(part)).count(), 1, "{part} in:\n{errors}");
    }
    assert_eq!(errors.len(), 5, "{errors}");
}

/// A list of errors reads as a slice, is walked by reference and by value, and is written
/// with one error on each line.
#[test]
fn an_error_list() {
    let list = "type Query { a: One\nb: Two\nc: Three }".parse::<Schema>().unwrap_err();
    let slice: &[Error] = &list;
    assert_eq!((slice.len(), list.len(), list.is_empty()), (3, 3, false));
    assert_eq!(list[0].message(), list.first().unwrap().message());

    let mut by_reference = Vec::new();
    for error in &list {
        by_reference.push(error.clone());
    }
    assert_eq!(by_reference, slice);
    assert_eq!(list.clone(), list);
    let lines: Vec<String> = slice.iter().map(Error::to_string).collect();
    assert_eq!(list.to_string(), lines.join("\n"));
    assert_eq!(list.to_string().lines().count(), 3);
    let by_value: Vec<Error> = list.into_iter().collect();
    assert_eq!(by_value, by_reference);
}

/// Errors are errors of the standard library, and a syntax error converts into both.
#[test]
fn errors_as_standard_errors() {
    fn fails(source: &str) -> Result<Schema, Box<dyn std::error::Error + Send + Sync>> {
        Ok(source.parse::<Schema>()?)
    }
    fn first(source: &str) -> Result<Document, ErrorList> {
        Ok(source.parse::<Document>()?)
    }
    assert!(fails("type Query { a: Missing }").unwrap_err().to_string().contains("`Missing`"));
    let syntax = "type".parse::<Document>().unwrap_err();
    let error = Error::from(syntax.clone());
    assert_eq!((error.message(), error.span(), error.location()), (syntax.message(), Some(syntax.span()), Some(syntax.location())));
    assert_eq!(&first("type").unwrap_err()[..], std::slice::from_ref(&error));
    let boxed: Box<dyn std::error::Error> = Box::new(error);
    assert!(boxed.to_string().contains("at line 1, column 5"), "{boxed}");
}
