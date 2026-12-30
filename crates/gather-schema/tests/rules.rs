//! The rules for a schema and for each kind of type: root types, names, types that are used
//! and never defined, fields and arguments, what implementing an interface asks, unions,
//! enums and input objects.
//!
//! Constant values are in `values.rs`, and directives in `directives.rs`.

use gather_schema::{Error, OperationType, Schema, SchemaBuilder, TypeId, TypeKind, TypeRef, Value};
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

// ---------------------------------------------------------------------------------------
// Root types
// ---------------------------------------------------------------------------------------

/// The names of the root types of `schema`: query, mutation, subscription.
fn roots(schema: &Schema) -> [Option<&str>; 3] {
    [OperationType::Query, OperationType::Mutation, OperationType::Subscription].map(|operation| schema.root(operation).map(|ty| ty.name()))
}

/// A schema has a query type. That it has none is about no place in the text if the text
/// defines no schema, and about the schema definition if it does.
#[test]
fn a_query_type_is_needed() {
    for source in ["type Mutation { a: Int }", "type T { a: Int }", "scalar S"] {
        let errors = source.parse::<Schema>().unwrap_err();
        assert_eq!(errors.len(), 1, "{errors}");
        assert!(errors[0].message().contains("no query type"), "{errors}");
        assert_eq!(errors[0].location(), None);
    }
    // A type named `Query` does not help where the root types are said, defined or not.
    refused("‹schema { mutation: M } type M { a: Int } type Query { a: Int }", &["says its root types…queries"]);
    let errors = "schema { mutation: M } type M { a: Query }".parse::<Schema>().unwrap_err();
    assert_eq!(errors.len(), 2, "{errors}");
    assert!(says(errors[0].message(), "says its root types…queries") && says(errors[1].message(), "type `Query` is not defined"), "{errors}");
    refused_in_code(Schema::builder(), &["no query type"]);
    let mut b = Schema::builder();
    let m = b.define(TypeKind::Object, "M").id();
    b.ty(m).field("a", INT);
    b.root(OperationType::Mutation, m);
    refused_in_code(b, &["says its root types…queries"]);
}

/// Mutation and subscription types are optional, and may be any object type.
#[test]
fn root_types_that_are_said() {
    let types = "type A { a: Int } type B { a: Int } type C { a: Int }";
    let schema = holds(&format!("schema {{ query: A }} {types} type Query {{ a: Int }}"));
    assert_eq!(roots(&schema), [Some("A"), None, None]);
    let schema = holds(&format!("schema {{ query: A mutation: B subscription: C }} {types}"));
    assert_eq!(roots(&schema), [Some("A"), Some("B"), Some("C")]);
}

/// The default names stand for the root types only where no root type is said.
#[test]
fn default_root_names() {
    let types = "type Query { a: Int } type Mutation { a: Int } type Subscription { a: Int }";
    assert_eq!(roots(&holds("type Query { a: Int }")), [Some("Query"), None, None]);
    assert_eq!(roots(&holds(types)), [Some("Query"), Some("Mutation"), Some("Subscription")]);
    assert_eq!(roots(&holds(&format!("schema {{ query: Query }} {types}"))), [Some("Query"), None, None]);
    // Not even a type that could not be a root type is in the way then.
    holds("schema { query: Query } type Query { a: Int } enum Mutation { A } input Subscription { a: Int }");

    let mut b = builder();
    let mutation = b.define(TypeKind::Object, "Mutation").id();
    b.ty(mutation).field("a", INT);
    let query = b.named("Query");
    b.root(OperationType::Query, query);
    assert_eq!(roots(&b.build().unwrap()), [Some("Query"), None, None]);
}

/// An extension of a schema that is not written adds to the types with the default names. It
/// does not say another type where one of them is there.
#[test]
fn root_types_of_an_extension() {
    let schema = holds("type Query { a: Int } type M { a: Int } extend schema { mutation: M }");
    assert_eq!(roots(&schema), [Some("Query"), Some("M"), None]);
    // One that is written has what is said and nothing else.
    let schema = holds("schema { query: Query } type Query { a: Int } type Mutation { a: Int } type S { a: Int } extend schema { subscription: S }");
    assert_eq!(roots(&schema), [Some("Query"), None, Some("S")]);
    refused("type Mutation { a: Int } type M { a: Int } extend schema { ‹mutation: M }", &["two mutation types…`Mutation`…`M`"]);
    holds("type Mutation { a: Int } extend schema { mutation: Mutation }");
    refused("type Query { a: Int } type Q { a: Int } extend schema { ‹query: Q }", &["two query types…`Query`…`Q`"]);
    refused("extend schema { mutation: M } extend schema { ‹mutation: M } type M { a: Int }", &["two mutation types"]);
    // With no type of a default name, the extension is all there is.
    let schema: Schema = "type Q { a: Int } extend schema { query: Q }".parse().unwrap();
    assert_eq!(roots(&schema), [Some("Q"), None, None]);
    refused("extend schema { ‹mutation: Query }", &["`Query`…query…mutation"]);
    refused("extend schema { ‹mutation: E } enum E { A }", &["mutation type `E`…an enum"]);
}

/// Every root type is an object type, and the error is where the root type is said, or at
/// the type if its name made it one.
#[test]
fn root_types_are_object_types() {
    refused("schema { ‹query: Q } interface Q { a: Int }", &["query type `Q`…an interface"]);
    refused("schema { ‹query: Q } input Q { a: Int }", &["query type `Q`…an input object"]);
    refused("schema { ‹query: Int }", &["query type `Int`…a scalar"]);
    refused(
        "schema { query: Q ‹mutation: M ‹subscription: S } type Q { a: Int } union M = Q enum S { A }",
        &["mutation type `M`…a union", "subscription type `S`…an enum"],
    );
    refused("enum ‹Mutation { A }", &["mutation type `Mutation`…an enum"]);
    refused("scalar ‹Subscription", &["subscription type `Subscription`…a scalar"]);
}

/// No type is the root type of two operations.
#[test]
fn root_types_are_different() {
    refused("schema { query: Q ‹mutation: Q } type Q { a: Int }", &["`Q`…query…mutation"]);
    refused("schema { query: Q ‹subscription: Q } type Q { a: Int }", &["`Q`…query…subscription"]);
    refused("schema { query: Q mutation: M ‹subscription: M } type Q { a: Int } type M { a: Int }", &["`M`…mutation…subscription"]);
}

/// Each operation has one root type.
#[test]
fn a_root_type_is_said_once() {
    let mut b = builder();
    let query = b.named("Query");
    b.root(OperationType::Query, query).root(OperationType::Query, query);
    refused_in_code(b, &["two query types"]);
}

// ---------------------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------------------

/// Two underscores at the start are for introspection, whatever the name is for.
#[test]
fn reserved_names() {
    refused("scalar ‹__S", &["`__S`…`__`"]);
    refused("type ‹__T { a: Int }", &["`__T`…`__`"]);
    refused("interface ‹__I { a: Int }", &["`__I`…`__`"]);
    refused("union ‹__U = Query", &["`__U`…`__`"]);
    refused("enum ‹__E { A }", &["`__E`…`__`"]);
    refused("input ‹__N { a: Int }", &["`__N`…`__`"]);
    refused("type T { ‹__a: Int }", &["`T.__a`…`__`"]);
    refused("interface I { ‹__a: Int }", &["`I.__a`…`__`"]);
    refused("type T { a(‹__x: Int): Int }", &["`T.a(__x:)`…`__`"]);
    refused("interface I { a(‹__x: Int): Int }", &["`I.a(__x:)`…`__`"]);
    refused("input N { ‹__a: Int }", &["`N.__a`…`__`"]);
    refused("enum E { ‹__A }", &["`E.__A`…`__`"]);
    refused("directive @‹__d on FIELD", &["`@__d`…`__`"]);
    refused("directive @d(‹__x: Int) on FIELD", &["`@d(__x:)`…`__`"]);
}

/// One underscore, or two that are not at the start, are as good as any letter.
#[test]
fn names_with_underscores() {
    holds("directive @_d(_x: Int) on FIELD type _T { _a(_x: Int): Int a__b: Int a__: Int _: Int } enum _E { _A } input _N { _a: Int }");
}

/// The types of introspection keep their names in every schema.
#[test]
fn introspection_names_are_built_in() {
    let schema = holds("type Query { schema: __Schema type(kind: __TypeKind): __Type }");
    assert!(schema.type_named("__Schema").unwrap().is_built_in());
    refused("type ‹__Type { a: Int }", &["`__Type` is built in"]);
}

/// A built-in type is what the specification says it is: it takes directives and nothing
/// else, reserved names included. However much is added, it is one error.
#[test]
fn built_in_types_are_not_added_to() {
    refused("extend type __Type { ‹a: Int b: Int }", &["`__Type` is built in"]);
    refused("extend type __Type { ‹__a: Int }", &["`__Type` is built in"]);
    refused("extend enum __TypeKind { ‹__A }", &["`__TypeKind` is built in"]);
    refused("extend type __Schema implements ‹I interface I { description: String }", &["`__Schema` is built in"]);
    // What is added is refused whole: it does not matter what else is wrong with it.
    refused("extend type __Type { ‹a: N a: Int b(x: Query): Int } input N { a: Int }", &["`__Type` is built in"]);
    holds("directive @d on OBJECT | ENUM | SCALAR extend type __Type @d extend enum __TypeKind @d extend scalar Int @d");

    let mut b = builder();
    b.ty(TypeId::INT).value("A");
    refused_in_code(b, &["`Int` is built in"]);

    // Every kind of part, whether the built-in type has some of that kind or not.
    let mut b = builder();
    let query = b.named("Query");
    for (name, part) in [("ID", 0), ("String", 1), ("__Type", 2), ("__Schema", 3), ("__Field", 4)] {
        let ty = b.named(name);
        let mut ty = b.ty(ty);
        match part {
            0 => drop(ty.implement(query)),
            1 => drop(ty.member(query)),
            2 => drop(ty.field("a", INT)),
            3 => drop(ty.value("A")),
            _ => drop(ty.input_field("a", INT)),
        }
    }
    refused_in_code(b, &["`ID` is built in", "`String` is built in", "`__Type` is built in", "`__Schema` is built in", "`__Field` is built in"]);
}

/// Where something is added to a built-in type both in code and in a text, the error is at
/// the place in the text.
#[test]
fn built_in_types_added_to_in_code_and_text() {
    let mut b = builder();
    let ty = b.named("__Type");
    b.ty(ty).field("a", INT);
    b.document(&"extend type __Type { b: Int }".parse().unwrap());
    let errors = b.build().unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
    assert_eq!(errors[0].location(), Some(Location { line: 1, column: 22 }));
}

/// Names that a text could not have are refused where the builder is given them.
#[test]
fn names_that_are_not_names() {
    for name in ["", "1a", "a b", "a-b", "é", "aé", "a\n", "@a", "a!"] {
        let mut b = builder();
        b.define(TypeKind::Scalar, name);
        refused_in_code(b, &[&format!("type `{name}`…not a name")]);

        let mut b = builder();
        b.define(TypeKind::Object, "T").field(name, INT);
        refused_in_code(b, &[&format!("`T.{name}`…not a name")]);

        let mut b = builder();
        b.define(TypeKind::Object, "T").field("a", INT).argument(name, INT);
        refused_in_code(b, &[&format!("`T.a({name}:)`…not a name")]);

        let mut b = builder();
        b.define(TypeKind::InputObject, "N").input_field(name, INT);
        refused_in_code(b, &[&format!("`N.{name}`…not a name")]);

        let mut b = builder();
        b.define(TypeKind::Enum, "E").value(name);
        refused_in_code(b, &[&format!("`E.{name}`…not a name")]);
    }
    let mut b = builder();
    b.define(TypeKind::Scalar, "_azAZ09");
    b.build().unwrap();
}

/// `true`, `false` and `null` are values of their own, so no enum has them. They are good
/// names for anything else.
#[test]
fn enum_values_that_read_as_something_else() {
    for name in ["true", "false", "null"] {
        let mut b = builder();
        b.define(TypeKind::Enum, "E").value(name);
        refused_in_code(b, &[&format!("`E.{name}`")]);
        holds(&format!("type {name} {{ {name}({name}: Int): Int }} input N {{ {name}: Int }}"));
    }
    holds("enum E { True FALSE nul }");
}

/// A name is defined once, and the built-in names are taken.
#[test]
fn names_are_defined_once() {
    let mut b = builder();
    b.define(TypeKind::Scalar, "T");
    b.define(TypeKind::Scalar, "T");
    b.define(TypeKind::Scalar, "Int");
    b.define(TypeKind::Enum, "__TypeKind");
    refused_in_code(b, &["type `T` is defined twice", "type `Int` is built in", "type `__TypeKind` is built in"]);
}

// ---------------------------------------------------------------------------------------
// Types that are never defined
// ---------------------------------------------------------------------------------------

/// A type that is not defined is one error, at the first place that uses it, wherever that
/// is and however many places there are.
#[test]
fn undefined_types() {
    refused("type T { a: ‹X b: [X!]! c(x: X, y: [X]): X }", &["type `X` is not defined"]);
    refused("type T { a: ‹X b(y: ‹Y): Int }", &["`X`", "`Y`"]);
    refused("schema { query: ‹Q }", &["type `Q`"]);
    refused("schema { query: Query mutation: ‹M }", &["type `M`"]);
    refused("type T implements ‹I { a: Int }", &["type `I`"]);
    refused("interface T implements ‹I { a: Int }", &["type `I`"]);
    refused("union U = Query | ‹X", &["type `X`"]);
    refused("input N { a: ‹X! b: X! = 1 c: [X] = [{ a: 1 }] }", &["type `X`"]);
    refused("directive @d(x: ‹X = A) on FIELD", &["type `X`"]);

    let mut b = builder();
    b.named("X");
    refused_in_code(b, &["type `X` is not defined"]);
}

/// Nothing that only follows from a missing type is reported beside it.
#[test]
fn undefined_types_do_not_cascade() {
    // The interface of an interface, and the type of a field on either side.
    refused("interface I implements ‹X { a: Int } type T implements I { a: Int }", &["type `X`"]);
    refused("interface I { a: ‹X } type T implements I { a: Int }", &["type `X`"]);
    refused("interface I { a: Int } type T implements I { a: ‹X! }", &["type `X`"]);
    refused("interface I { a: [Int!] } type T implements I { a: [‹X!] }", &["type `X`"]);
    // How a list and a null are written does not depend on the type.
    refused("interface I { a: Int! } type T implements I { ‹a: ‹X }", &["`T.a`", "type `X`"]);
    // What is added to a type that is never defined goes with it.
    let mut b = builder();
    let ghost = b.named("Ghost");
    b.ty(ghost).field("a", INT);
    b.ty(ghost).value("A");
    refused_in_code(b, &["type `Ghost` is not defined"]);
    // Neither is its name looked at: whatever defines it answers for that.
    refused("type T { a: ‹__X }", &["type `__X` is not defined"]);
}

/// The type of an argument is compared with the interface's only if both are defined.
#[test]
fn undefined_types_of_arguments_do_not_cascade() {
    refused("interface I { a(x: Int): Int } type T implements I { a(x: ‹X): Int }", &["type `X`"]);
    refused("interface I { a(x: ‹X): Int } type T implements I { a(x: Int): Int }", &["type `X`"]);
    refused("interface I { a(x: [Int!]): Int } type T implements I { a(x: [‹X!]): Int }", &["type `X`"]);
    // How a list and a null are written has to be the same whatever the type.
    refused("interface I { a(x: Int): Int } type T implements I { a(‹x: ‹X!): Int }", &["`T.a(x:)`…`X!`…`Int`", "type `X`"]);
    refused("interface I { a(x: [Int]): Int } type T implements I { a(‹x: ‹X): Int }", &["`T.a(x:)`…`X`…`[Int]`", "type `X`"]);
}

/// A type named `Query` that is used and not defined is one missing type.
#[test]
fn an_undefined_query_type_does_not_cascade() {
    let errors = "type T { a: Query }".parse::<Schema>().unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
}

// ---------------------------------------------------------------------------------------
// Objects and interfaces
// ---------------------------------------------------------------------------------------

/// An object and an interface have at least one field, their own or an extension's.
#[test]
fn fields_are_needed() {
    refused("type ‹T", &["`T` has no fields"]);
    refused("interface ‹I", &["`I` has no fields"]);
    holds("type T extend type T { a: Int } interface I extend interface I { a: Int }");
}

/// The fields of a type and the arguments of a field have different names. A field that is
/// there three times is two errors.
#[test]
fn field_and_argument_names_are_unique() {
    refused("type T { a: Int ‹a: Int b: Int ‹a: String }", &["`T.a`…twice", "`T.a`…twice"]);
    refused("interface I { a: Int ‹a: Int }", &["`I.a`…twice"]);
    refused("type T { a: Int } extend type T { ‹a: Int }", &["`T.a`…twice"]);
    refused("type T { a(x: Int, ‹x: Int): Int }", &["`T.a(x:)`…twice"]);
    refused("interface I { a(x: Int, y: Int, ‹x: Int): Int }", &["`I.a(x:)`…twice"]);
    holds("type T { a(a: Int, A: Int): Int A(a: Int): Int b(a: Int): Int } type U { a: Int }");
}

/// A field is of any type but an input object, under any wrappers.
#[test]
fn fields_are_of_output_types() {
    holds("type T { a: T b: [I!]! c: U d: E e: S f: Int } interface I { a: T b: I c: U } union U = T enum E { A } scalar S");
    refused("type T { ‹a: N } input N { a: Int }", &["`T.a`…`N`"]);
    refused("type T { ‹a: [[N!]!]! } input N { a: Int }", &["`T.a`…`N`"]);
    refused("interface I { ‹a: N! } input N { a: Int }", &["`I.a`…`N`"]);
}

/// An argument is of a scalar, an enum or an input object, under any wrappers.
#[test]
fn arguments_are_of_input_types() {
    let types = "type T { a: Int } interface I { a: Int } union U = T enum E { A } scalar S input N { a: Int }";
    holds(&format!("type A {{ a(a: S, b: [E!]!, c: N, d: Int!): Int }} {types}"));
    refused(&format!("type A {{ a(‹x: T, ‹y: [I!]!, ‹z: U!): Int }} {types}"), &["`A.a(x:)`…`T`", "`A.a(y:)`…`I`", "`A.a(z:)`…`U`"]);
    refused(&format!("interface A {{ a(‹x: T): Int }} {types}"), &["`A.a(x:)`…`T`"]);
}

/// Only an interface is implemented, once, and by another type.
#[test]
fn what_can_be_implemented() {
    holds("interface I { a: Int } interface J { b: Int } type T implements I & J { a: Int b: Int }");
    refused("type T implements ‹O { a: Int } type O { a: Int }", &["`T`…`O`…an object type"]);
    refused("type T implements ‹U { a: Int } union U = Query", &["`T`…`U`…a union"]);
    refused("interface T implements ‹E { a: Int } enum E { A }", &["`T`…`E`…an enum"]);
    refused("type T implements ‹N { a: Int } input N { a: Int }", &["`T`…`N`…an input object"]);
    refused("type T implements ‹Int { a: Int }", &["`T`…`Int`…a scalar"]);
    refused("type T implements I & ‹I { a: Int } interface I { a: Int }", &["`T`…`I`…twice"]);
    refused("type T implements I { a: Int } extend type T implements ‹I interface I { a: Int }", &["`T`…`I`…twice"]);
    refused("interface I implements ‹I { a: Int }", &["`I` implements itself"]);
    refused("type T implements ‹T { a: Int }", &["`T`…only an interface"]);
}

/// Interfaces do not implement each other in a circle: the specification's example, and the
/// same without what makes each implement itself.
#[test]
fn interfaces_in_a_circle() {
    refused(
        "interface Node implements Named & ‹Node { id: ID! name: String } interface Named implements Node & ‹Named { id: ID! name: String }",
        &["`Node` implements itself", "`Named` implements itself"],
    );
    refused("interface A implements ‹B { a: Int } interface B implements ‹A { a: Int }", &["`A`…`B`…circle", "`B`…`A`…circle"]);
    // It is a circle for the interfaces only: a type that implements both is not in it.
    refused(
        "interface A implements ‹B { a: Int } interface B implements ‹A { a: Int } type T implements A & B { a: Int }",
        &["`A`…`B`…circle", "`B`…`A`…circle"],
    );
    // Of three, each has to implement what the next one does.
    refused(
        "interface A implements ‹B { a: Int } interface B implements ‹C { a: Int } interface C implements ‹A { a: Int }",
        &["`A`…`B`…has to implement `C`", "`B`…`C`…has to implement `A`", "`C`…`A`…has to implement `B`"],
    );
}

// ---------------------------------------------------------------------------------------
// What implementing an interface asks
// ---------------------------------------------------------------------------------------

/// What an implemented interface implements is implemented too, by objects and interfaces.
#[test]
fn interfaces_of_interfaces() {
    let types = "interface Node { id: ID! } interface Resource implements Node { id: ID! url: String }";
    holds(&format!("{types} interface Image implements Resource & Node {{ id: ID! url: String }}"));
    holds(&format!("{types} type Image implements Node & Resource {{ id: ID! url: String }}"));
    refused(&format!("{types} interface Image implements ‹Resource {{ id: ID! url: String }}"), &["`Image`…`Resource`…`Node`"]);
    refused(&format!("{types} type Image implements ‹Resource {{ id: ID! url: String }}"), &["`Image`…`Resource`…`Node`"]);
}

/// An interface that says it implements something else than an interface is one error: a type
/// that implements the interface is not asked to do the same.
#[test]
fn what_is_not_an_interface_is_not_passed_on() {
    refused("interface I implements ‹O { a: Int } type O { a: Int } type T implements I { a: Int }", &["`I`…`O`…an object type"]);
}

/// Every field of the interface is there, one error for each that is not.
#[test]
fn fields_of_interfaces() {
    refused("interface I { a: Int b: Int c: Int } type T implements ‹‹I { b: Int }", &["`T`…`I`…`a`", "`T`…`I`…`c`"]);
    refused("interface I { a: Int } interface J implements ‹I { b: Int }", &["`J`…`I`…`a`"]);
    refused("interface I { a: Int } type T implements ‹I { b: Int } extend interface I { b: Int }", &["`T`…`I`…`a`"]);
    holds("interface I { a: Int } type T implements I { b: Int } extend type T { a: Int }");
    // A field that the interface has twice is missing once.
    refused("interface I { a: Int ‹a: Int } type T implements ‹I { b: Int }", &["`I.a`…twice", "`T`…`I`…`a`"]);
}

/// Every argument of the interface's field is there, and its type is the same at every
/// level: neither wider nor narrower will do.
#[test]
fn arguments_of_interfaces() {
    let interface = "interface I { a(x: [Int!]): Int }";
    holds(&format!("{interface} type T implements I {{ a(x: [Int!]): Int }}"));
    holds(&format!("{interface} type T implements I {{ a(x: [Int!] = [1]): Int }}"));
    refused(&format!("{interface} type T implements I {{ ‹a: Int }}"), &["`T.a`…`x`…`I.a`"]);
    refused(&format!("{interface} type T implements I {{ ‹a(y: Int): Int }}"), &["`T.a`…`x`…`I.a`"]);
    for ty in ["[Int]", "[Int!]!", "Int", "Int!", "[[Int!]]", "[Float!]"] {
        refused(&format!("{interface} type T implements I {{ a(‹x: {ty}): Int }}"), &[&format!("`T.a(x:)`…`{ty}`…`[Int!]`…`I`")]);
    }
}

/// An argument that the interface does not have must not be required.
#[test]
fn additional_arguments() {
    let interface = "interface I { a: Int }";
    holds(&format!("{interface} type T implements I {{ a(x: Int, y: Int! = 1, z: [Int!]): Int }}"));
    refused(&format!("{interface} type T implements I {{ a(‹x: Int!): Int }}"), &["`T.a(x:)`…required…`I.a`"]);
    refused(&format!("{interface} interface J implements I {{ a(‹x: [Int]!): Int }}"), &["`J.a(x:)`…required…`I.a`"]);
    // One that the interface requires too is not additional.
    holds("interface I { a(x: Int!): Int } type T implements I { a(x: Int!): Int }");
}

/// The types that a field may have where the interface has another: every pair is checked,
/// with what the specification says of it.
#[test]
fn field_types_of_interfaces() {
    let types = "
        type O implements A & B { a: Int } type P { a: Int } type Q implements B { a: Int }
        interface A implements B { a: Int } interface B { a: Int } interface C { a: Int }
        union U = O | P union V = O | P enum E { X } enum F { X } scalar S scalar Z";
    // The type the interface has, and the type of the field that stands for it.
    let narrower = [
        // The same type.
        ("Int", "Int"),
        ("Int!", "Int!"),
        ("[Int!]", "[Int!]"),
        ("U", "U"),
        ("B", "B"),
        ("E", "E"),
        // Non-null for nullable, at every level.
        ("Int", "Int!"),
        ("[Int]", "[Int]!"),
        ("[Int]", "[Int!]"),
        ("[Int]!", "[Int!]!"),
        ("[[Int]]", "[[Int!]!]!"),
        // An object for a union it is a member of.
        ("U", "O"),
        ("U", "P!"),
        ("[U]", "[O!]"),
        // An object or an interface for an interface it implements.
        ("B", "O"),
        ("B", "Q"),
        ("A", "O"),
        ("B", "A"),
        ("[B!]", "[A!]!"),
        ("[[B]]", "[[O]]"),
    ];
    for (expected, field) in narrower {
        holds(&format!("{types} interface I {{ f: {expected} }} type T implements I {{ f: {field} }}"));
        holds(&format!("{types} interface I {{ f: {expected} }} interface T implements I {{ f: {field} }}"));
    }
    let others = [
        // Nullable for non-null, at every level.
        ("Int!", "Int"),
        ("[Int]!", "[Int]"),
        ("[Int!]", "[Int]"),
        ("[Int!]", "[Int]!"),
        ("[[Int!]]", "[[Int]!]!"),
        ("B!", "O"),
        // A list for something else, and another depth of lists.
        ("Int", "[Int]"),
        ("[Int]", "Int"),
        ("[Int]", "Int!"),
        ("[Int]", "[[Int]]"),
        ("[[Int]]", "[Int]"),
        ("[B]", "O"),
        // Another type.
        ("Int", "Float"),
        ("Float", "Int"),
        ("ID", "String"),
        ("S", "Z"),
        ("E", "F"),
        ("P", "O"),
        // An object that is not a member, and what else is not a member.
        ("U", "Q"),
        ("U", "A"),
        ("U", "V"),
        ("U", "Int"),
        // An object or an interface that does not implement the interface.
        ("B", "P"),
        ("C", "O"),
        ("C", "A"),
        ("B", "U"),
        // The wider for the narrower.
        ("O", "U"),
        ("O", "B"),
        ("A", "B"),
        ("[A]", "[B]"),
    ];
    for (expected, field) in others {
        let message = format!("`T.f`…`{field}`…`{expected}`…`I`");
        refused(&format!("{types} interface I {{ f: {expected} }} type T implements I {{ ‹f: {field} }}"), &[&message]);
    }
}

/// A field that is deprecated is deprecated in the interface too. The reverse is not asked.
#[test]
fn deprecated_fields_of_interfaces() {
    refused("interface I { a: Int } type T implements I { ‹a: Int @deprecated }", &["`T.a`…deprecated…`I.a`"]);
    refused("interface I { a: Int } interface J implements I { ‹a: Int @deprecated(reason: \"x\") }", &["`J.a`…deprecated…`I.a`"]);
    holds("interface I { a: Int @deprecated } type T implements I { a: Int @deprecated(reason: \"x\") }");
    holds("interface I { a: Int @deprecated } type T implements I { a: Int }");
    holds("interface I { a: Int } type T implements I { a: Int b: Int @deprecated }");
}

/// Each interface is asked for on its own, and everything that is wrong with one field is
/// reported.
#[test]
fn everything_wrong_with_an_implementation() {
    refused(
        "interface I { a(x: Int, y: Int): Int b: Int } interface J { b: Int! }
        type T implements I & J { ‹‹‹a(‹x: Float, ‹z: Int!): String @deprecated ‹b: Int }",
        &["`T.a`…`y`", "`T.a`…`String`…`Int`", "`T.a` is deprecated", "`T.a(x:)`…`I`", "`T.a(z:)`…required", "`T.b`…`Int`…`Int!`…`J`"],
    );
}

// ---------------------------------------------------------------------------------------
// Unions and enums
// ---------------------------------------------------------------------------------------

/// A union has at least one member, each an object type, each once.
#[test]
fn unions() {
    let types = "type A { a: Int } type B { a: Int } interface I { a: Int } union V = A enum E { X } input N { a: Int } scalar S";
    holds(&format!("union U = A | B {types}"));
    holds(&format!("union U union W = A extend union U = A extend union W = B {types}"));
    refused("union ‹U", &["`U` has no members"]);
    refused(
        &format!("union U = A | ‹I | ‹V | ‹E | ‹N | ‹S | ‹Int {types}"),
        &["`U`…`I`…an interface", "`U`…`V`…a union", "`U`…`E`…an enum", "`U`…`N`…an input object", "`U`…`S`…a scalar", "`U`…`Int`…a scalar"],
    );
    refused("union U = Query | ‹U", &["`U`…`U`…a union"]);
    refused(&format!("union U = A | B | ‹A {types}"), &["`U`…`A`…twice"]);
    refused(&format!("union U = A extend union U = B | ‹A {types}"), &["`U`…`A`…twice"]);
}

/// An enum has at least one value, and each once. Two enums may have the same values.
#[test]
fn enums() {
    holds("enum E { A B a } enum F { A B } enum G extend enum G { A }");
    refused("enum ‹E", &["`E` has no values"]);
    refused("enum E { A B ‹A ‹A }", &["`E.A`…twice", "`E.A`…twice"]);
    refused("enum E { A } extend enum E { B ‹A }", &["`E.A`…twice"]);
}

// ---------------------------------------------------------------------------------------
// Input objects
// ---------------------------------------------------------------------------------------

/// An input object has at least one field, each once, and each of an input type.
#[test]
fn input_objects() {
    let types = "type T { a: Int } interface I { a: Int } union U = T enum E { A } scalar S";
    holds(&format!("input N {{ a: S b: [E!]! c: N d: Int! = 1 }} {types}"));
    holds("input N extend input N { a: Int }");
    refused("input ‹N", &["`N` has no fields"]);
    refused("input N { a: Int ‹a: Int }", &["`N.a`…twice"]);
    refused("input N { a: Int } extend input N { ‹a: String }", &["`N.a`…twice"]);
    refused(&format!("input N {{ ‹a: T ‹b: [I!]! ‹c: U! }} {types}"), &["`N.a`…`T`", "`N.b`…`I`", "`N.c`…`U`"]);
}

/// Of a `@oneOf` input object every field is nullable and none has a default, also those
/// that an extension adds.
#[test]
fn one_of_input_objects() {
    let schema = holds("input N @oneOf { a: Int b: [Int!] c: M } input M { a: Int! = 1 }");
    assert!(schema.type_named("N").unwrap().is_one_of());
    refused("input N @oneOf { a: Int ‹b: Int! }", &["`N.b`…nullable"]);
    refused("input N @oneOf { a: Int ‹b: [Int]! }", &["`N.b`…nullable"]);
    refused("input N @oneOf { a: Int ‹b: Int = 1 }", &["`N.b`…default"]);
    refused("input N @oneOf { a: Int ‹b: Int = null }", &["`N.b`…default"]);
    refused("input N @oneOf { ‹‹a: Int! = 1 }", &["`N.a`…nullable", "`N.a`…default"]);
    refused("input N @oneOf { a: Int } extend input N { ‹b: Int! ‹c: Int = 1 }", &["`N.b`…nullable", "`N.c`…default"]);

    let mut b = builder();
    let n = b.define(TypeKind::InputObject, "N").one_of().id();
    b.ty(n).input_field("a", INT.non_null());
    refused_in_code(b, &["`N.a`…nullable"]);
}

/// An input object that needs another of itself has no value: the examples of the
/// specification, and circles that a nullable field or a list breaks.
#[test]
fn circular_input_objects() {
    holds("input Example { self: Example value: String }");
    holds("input Example { self: [Example!]! value: String }");
    refused("input ‹Example { self: Example! value: String }", &["`Example`…no value that ends"]);
    refused(
        "input ‹First { second: Second! value: String } input ‹Second { first: First! value: String }",
        &["`First`…no value that ends", "`Second`…no value that ends"],
    );
    refused("input ‹First @oneOf { second: Second } input ‹Second { first: First! }", &["`First`…no value", "`Second`…no value"]);

    // A circle of three, whole and broken in each way.
    refused("input ‹A { b: B! } input ‹B { x: Int c: C! } input ‹C { a: A! }", &["`A`…no value", "`B`…no value", "`C`…no value"]);
    holds("input A { b: B! } input B { x: Int c: C } input C { a: A! }");
    holds("input A { b: B! } input B { x: Int c: [C!]! } input C { a: A! }");
    // One that is not in the circle, and cannot do without it.
    refused("input ‹A { b: B! } input ‹B { b: B! } input D { b: B }", &["`A`…no value", "`B`…no value"]);
    // One good field does not make up for a bad one.
    refused("input ‹A { x: Int! a: A! y: Int }", &["`A`…no value"]);
    // A default does not break a circle of fields that are non-null.
    refused("input ‹‹A { a: A! = {} }", &["`A`…no value that ends", "defaults…`A`"]);
    // No circle at all, however the types are ordered.
    holds("input A { b: B! c: C! } input B { c: C! d: D! } input C { d: D! } input D { x: Int! }");
}

/// A `@oneOf` input object needs one field that ends, and any one will do.
#[test]
fn circular_one_of_input_objects() {
    refused("input ‹A @oneOf { a: A }", &["`A`…no value"]);
    refused("input ‹A @oneOf { a: A b: B } input ‹B @oneOf { a: A b: B }", &["`A`…no value", "`B`…no value"]);
    holds("input A @oneOf { a: A x: Int }");
    holds("input A @oneOf { a: [A!] }");
    holds("input A @oneOf { a: A b: B } input B { a: A }");
    holds("input A @oneOf { b: B } input B @oneOf { a: A x: Int }");
    holds("input A { b: B! } input B @oneOf { a: A c: C } input C { x: Int }");
}

/// Filling a value with defaults ends: no default leaves out a field whose default is being
/// filled in.
#[test]
fn circular_defaults() {
    refused("input ‹A { a: A = {} }", &["defaults…`A`"]);
    refused("input ‹A { x: Int a: A = { x: 1 } }", &["defaults…`A`"]);
    refused("input ‹A { b: B = {} } input ‹B { a: A = {} }", &["defaults…`A`", "defaults…`B`"]);
    refused("input ‹A { b: B = {} } input ‹B { c: C = {} } input ‹C { a: A = {} }", &["defaults…`A`", "defaults…`B`", "defaults…`C`"]);
    // The second field, past one that is fine.
    refused("input ‹A { b: B = {} a: A = {} } input B { x: Int = 1 }", &["defaults…`A`"]);
    // One whose default leads into a circle that it is not in itself.
    refused("input ‹A { b: B = {} } input ‹B { b: B = {} }", &["defaults…`A`", "defaults…`B`"]);
    // The circle goes through a field that a default gives.
    refused("input ‹A { b: B = { a: {} } } input B { a: A }", &["defaults…`A`"]);
}

/// A default that gives the field, or a field without a default, is where a circle ends.
#[test]
fn defaults_that_end() {
    holds("input A { a: A = null }");
    holds("input A { a: A = { a: null } }");
    holds("input A { a: A = { a: { a: null } } }");
    holds("input A { b: B = {} } input B { a: A }");
    holds("input A { b: B = {} } input B { a: A = { b: null } }");
    // The default of `B.m` is filled in for every `B`, side by side and further down, and
    // never inside itself.
    holds("input A { b: B = {} c: B = {} d: D = {} } input D { b: B = {} } input B { m: M = {} } input M { x: Int = 1 }");
}

/// A circle is found through the items of lists, and through one value that stands for a
/// list.
#[test]
fn circular_defaults_in_lists() {
    refused("input ‹A { a: [A] = [{}] }", &["defaults…`A`"]);
    refused("input ‹A { a: [A] = {} }", &["defaults…`A`"]);
    refused("input ‹A { a: [[A]] = [[], [null, {}]] }", &["defaults…`A`"]);
    refused("input ‹A { a: [A!] = [{ a: [] }, {}] }", &["defaults…`A`"]);
    refused("input ‹A { b: [B] = [{ a: [{}] }] } input B { a: [A] }", &["defaults…`A`"]);
    holds("input A { a: [A] = [] }");
    holds("input A { a: [A] = [null] }");
    holds("input A { a: [A!] = [{ a: [] }, { a: null }] }");
}

/// Defaults that are filled in many times over are looked at once: the last of these types
/// is filled in 2^60 times from the first, which no check could walk through. Each default
/// that comes to more values than one may be made of is refused.
#[test]
fn defaults_that_fan_out() {
    let last = 60;
    let types = |numbers: std::ops::Range<usize>, mark: &str| -> String { numbers.map(|n| format!("input N{n} {{ {mark}a: N{0} = {{}} {mark}b: N{0} = {{}} }} ", n + 1)).collect() };
    let chain = types(0..last, "");
    let end = format!("input N{last} {{ x: Int = 1 }}");
    // The defaults of the last type but `n` are made of 3 * 2^n - 1 values each: of 49,151 for
    // the last but 14, and of 98,303 for the one before it.
    let small = types(last - 15..last, "");
    holds(&format!("{small} {end}"));
    let large = types(0..last - 15, "‹");
    let messages: Vec<String> = (0..last - 15).flat_map(|n| ["a", "b"].map(|field| format!("`N{n}.{field}`…more than 65536 values"))).collect();
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let started = std::time::Instant::now();
    refused(&format!("{large} {small} {end}"), &messages);
    assert!(started.elapsed().as_secs() < 5, "this took {:?}", started.elapsed());
    // With a circle at the end, every type of the chain leads into it.
    let marked = chain.replace("input ", "input ‹");
    refused(&format!("{marked} input ‹N{last} {{ a: N{last} = {{}} }}"), &vec!["defaults…`N"; last + 1]);
}

/// Defaults that meet again on different ways, and one that is filled in several times by
/// one default, are no circles.
#[test]
fn defaults_that_meet_again() {
    let types = "input D { e: E = {} } input E { x: Int = 1 }";
    holds(&format!("input A {{ b: B = {{}} c: C = {{}} }} input B {{ d: D = {{}} }} input C {{ d: D = {{}} }} {types}"));
    holds(&format!("input A {{ ds: [D] = [{{}}, {{}}, {{ e: {{}} }}] d: D = {{}} }} {types}"));
    // Nor are they a way out of one.
    refused("input ‹A { bs: [B] = [{}, {}, { a: null }] } input ‹B { a: A = {} }", &["defaults…`A`", "defaults…`B`"]);
}

/// A type whose defaults lead into a circle is reported with those on the circle, and a type
/// that only refers to them is not.
#[test]
fn types_beside_a_circle_of_defaults() {
    refused(
        "input ‹In { a: A = {} } input ‹A { b: B = {} } input ‹B { a: A = {} out: Out = {} } input Out { x: Int = 1 }
        input Beside { a: A b: [B!] = [] c: B = { a: null } }",
        &["defaults…`In`", "defaults…`A`", "defaults…`B`"],
    );
    // Giving one field does not help while another is left out.
    refused("input ‹A { x: A = { x: null } y: A = {} }", &["defaults…`A`"]);
    // Two types that would be a circle, but for a field that one of the defaults gives.
    holds("input A { b: B = { a: null } } input B { a: A = {} }");
    holds("input A { b: B = { a: { b: null } } } input B { a: A = {} }");
}

/// A circle of defaults is found however many types it goes through.
#[test]
fn long_circle_of_defaults() {
    for length in [100, 1000] {
        let mut b = builder();
        for number in 0..length {
            let next = b.named(&format!("N{}", (number + 1) % length));
            b.define(TypeKind::InputObject, &format!("N{number}")).input_field("next", TypeRef::new(next)).default_value(Value::Object(Vec::new()));
        }
        let Err(errors) = b.build() else { panic!("a circle of {length} types is a schema") };
        assert_eq!(errors.len(), length);
        assert!(errors.iter().all(|error| says(error.message(), "defaults…`N")), "{errors}");
    }
}

// ---------------------------------------------------------------------------------------
// What a kind of type cannot have
// ---------------------------------------------------------------------------------------

/// The builder takes any part for any type, and a part that the kind does not have is
/// refused when the schema is built, once for each kind of part.
#[test]
fn parts_a_kind_does_not_have() {
    use TypeKind::*;
    for kind in [Scalar, Object, Interface, Union, Enum, InputObject] {
        for part in ["interfaces", "fields", "members", "values", "input fields"] {
            let has = match part {
                "interfaces" | "fields" => matches!(kind, Object | Interface),
                "members" => kind == Union,
                "values" => kind == Enum,
                _ => kind == InputObject,
            };
            let mut b = builder();
            let interface = b.define(Interface, "I").id();
            b.ty(interface).field("a", INT);
            let member = b.named("Query");
            // What the kind needs, so that nothing else is wrong.
            let ty = b.define(kind, "T").id();
            match kind {
                Object | Interface => drop(b.ty(ty).field("a", INT)),
                Union => drop(b.ty(ty).member(member)),
                Enum => drop(b.ty(ty).value("A")),
                InputObject => drop(b.ty(ty).input_field("a", INT)),
                Scalar => {}
            }
            if has && part != "interfaces" {
                b.build().unwrap();
                continue;
            }
            // Twice: it is one error all the same.
            for name in ["b", "c"] {
                let mut draft = b.ty(ty);
                match part {
                    "interfaces" if has => {}
                    "interfaces" => drop(draft.implement(interface)),
                    "fields" => drop(draft.field(name, INT)),
                    "members" => drop(draft.member(member)),
                    "values" => drop(draft.value(name)),
                    _ => drop(draft.input_field(name, INT)),
                }
            }
            if has {
                b.ty(ty).implement(interface);
                b.build().unwrap();
            } else {
                refused_in_code(b, &[&format!("`T`…cannot have {part}")]);
            }
        }
    }
}

/// A part of the wrong kind does not stand in for one of the right kind.
#[test]
fn parts_of_the_wrong_kind_do_not_count() {
    let mut b = builder();
    b.define(TypeKind::Object, "T").value("A");
    b.define(TypeKind::InputObject, "N").field("a", INT);
    refused_in_code(b, &["`T`…cannot have values", "`T` has no fields", "`N`…cannot have fields", "`N` has no fields"]);
}

// ---------------------------------------------------------------------------------------
// All together
// ---------------------------------------------------------------------------------------

/// Every error of a schema comes back, of every kind of type.
#[test]
fn every_error_is_reported() {
    refused(
        "schema { query: Query ‹mutation: E }
        type T implements ‹I { a: ‹X ‹a: Int }
        interface I { b: Int }
        union ‹U
        enum E { A ‹A }
        input ‹N { n: N! ‹t: T }
        directive @d(‹x: T) on FIELD",
        &["`E`…an enum", "`T`…`I`…`b`", "type `X`", "`T.a`…twice", "`U`", "`E.A`", "`N`…no value", "`N.t`…`T`", "`@d(x:)`…`T`"],
    );
}
