//! A schema said in code: every method of the builder and of its drafts, the numbers it
//! gives, code and text in one builder, and the errors that only code can make.
//!
//! The main check is that a schema built in code prints the same text as the schema read
//! from that text.

use std::sync::{Arc, Mutex};

use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The schema that `say` makes of a new builder, which has to be valid.
#[track_caller]
fn build(say: impl FnOnce(&mut SchemaBuilder)) -> Schema {
    let mut builder = Schema::builder();
    say(&mut builder);
    builder.build().unwrap_or_else(|errors| panic!("the schema is refused:\n{errors}"))
}

/// What `say` makes of a new builder prints as `source`, and so does the schema that is read
/// from `source`.
#[track_caller]
fn same(source: &str, say: impl FnOnce(&mut SchemaBuilder)) {
    let source = source.trim();
    let read: Schema = source.parse().unwrap_or_else(|errors| panic!("{source}\nis refused:\n{errors}"));
    assert_eq!(read.to_string(), source, "the text is not as the printer writes it");
    let built = build(say);
    assert_eq!(built.to_string(), source);
    // The text leaves nothing out that the numbers would show.
    assert_eq!(built.types().len(), read.types().len());
    assert_eq!(built.directive_definitions().len(), read.directive_definitions().len());
}

/// What `say` makes of a new builder, with a valid query type beside it, is refused with one
/// error, which is about `part` and has no place in a text.
#[track_caller]
fn refused(part: &str, say: impl FnOnce(&mut SchemaBuilder)) {
    let mut builder = Schema::builder();
    builder.define(TypeKind::Object, "Query").field("ok", INT);
    say(&mut builder);
    let errors = match builder.build() {
        Ok(schema) => panic!("no error about {part} in:\n{schema}"),
        Err(errors) => errors,
    };
    assert_eq!(errors.len(), 1, "one error about {part}:\n{errors}");
    let error = &errors[0];
    assert!(error.message().contains(part), "`{part}` is not in the error: {error}");
    assert_eq!((error.document(), error.span(), error.location()), (None, None, None), "{error}");
    assert_eq!(error.to_string(), error.message(), "nothing is said of a place");
}

const INT: TypeRef = TypeRef::new(TypeId::INT);
const STRING: TypeRef = TypeRef::new(TypeId::STRING);
const ID: TypeRef = TypeRef::new(TypeId::ID);

// ---------------------------------------------------------------------------------------
// The same schema, in code and in text
// ---------------------------------------------------------------------------------------

/// Objects, interfaces and a union, that refer to each other in a circle.
#[test]
fn objects_interfaces_and_unions() {
    let source = r#"
interface Node {
  id: ID!
}

"""Someone."""
type User implements Node & Named {
  id: ID!
  """What they are called."""
  name(
    """Whether in capitals."""
    upper: Boolean! = false
    length: Int
  ): String
  posts(first: Int = 10, after: ID): [Post!]!
}

interface Named implements Node {
  id: ID!
  name(upper: Boolean! = false): String
}

type Post implements Node {
  id: ID!
  author: User! @deprecated(reason: "Use `authors`.")
}

"""What a search finds."""
union Found = User | Post

type Query {
  search(text: String!): [[Found]!]
}
"#;
    same(source, |b| {
        let boolean = TypeRef::new(TypeId::BOOLEAN).non_null();
        let node = b.define(TypeKind::Interface, "Node").id();
        b.ty(node).field("id", ID.non_null());

        let user = b.named("User");
        let named = b.named("Named");
        let post = b.named("Post");
        let mut draft = b.define(TypeKind::Object, "User").description("Someone.").implement(node).implement(named);
        draft.field("id", ID.non_null());
        let mut name = draft.field("name", STRING).description("What they are called.");
        name.argument("upper", boolean).default_value(false).description("Whether in capitals.");
        name.argument("length", INT);
        let mut posts = draft.field("posts", TypeRef::new(post).non_null().list().non_null());
        posts.argument("first", INT).default_value(10);
        posts.argument("after", ID);

        let mut draft = b.define(TypeKind::Interface, "Named").implement(node);
        draft.field("id", ID.non_null());
        draft.field("name", STRING).argument("upper", boolean).default_value(false);

        let mut draft = b.define(TypeKind::Object, "Post").implement(node);
        draft.field("id", ID.non_null());
        draft.field("author", TypeRef::new(user).non_null()).deprecated("Use `authors`.");

        let found = b.define(TypeKind::Union, "Found").description("What a search finds.").member(user).member(post).id();
        let mut query = b.define(TypeKind::Object, "Query");
        query.field("search", TypeRef::new(found).list().non_null().list()).argument("text", STRING.non_null());
    });
}

/// Enums, input objects and scalars, with defaults of every kind of value.
#[test]
fn enums_input_objects_and_scalars() {
    let source = r#"
type Query {
  paint(by: Paint = {shade: RED, layers: [1, null], note: "a \"b\""}, any: Any = 1.5): Int
}

"""How it looks."""
enum Shade {
  RED
  """Like the sky."""
  BLUE
  GREY @deprecated(reason: "Dull.")
}

"""What to do."""
input Paint {
  """Which one."""
  shade: Shade! = RED
  layers: [Int] = []
  note: String = null
  old: Boolean = true @deprecated(reason: "Unused.")
}

input Key @oneOf {
  id: ID
  name: String
}

"""Anything."""
scalar Any @specifiedBy(url: "https://example.com/any")
"#;
    same(source, |b| {
        let query = b.define(TypeKind::Object, "Query").id();
        let shade = b.define(TypeKind::Enum, "Shade").description("How it looks.").id();
        let paint = b.define(TypeKind::InputObject, "Paint").description("What to do.").id();
        let mut key = b.define(TypeKind::InputObject, "Key").one_of();
        key.input_field("id", ID);
        key.input_field("name", STRING);
        let any = b.define(TypeKind::Scalar, "Any").description("Anything.").specified_by("https://example.com/any").id();

        let mut draft = b.ty(shade);
        draft.value("RED");
        draft.value("BLUE").description("Like the sky.");
        draft.value("GREY").deprecated("Dull.");

        let mut draft = b.ty(paint);
        draft.input_field("shade", TypeRef::new(shade).non_null()).description("Which one.").default_value(Value::enumeration("RED"));
        draft.input_field("layers", INT.list()).default_value(Vec::<i32>::new());
        draft.input_field("note", STRING).default_value(Value::Null);
        draft.input_field("old", TypeRef::new(TypeId::BOOLEAN)).default_value(true).deprecated("Unused.");

        let mut draft = b.ty(query);
        let mut field = draft.field("paint", INT);
        field.argument("by", TypeRef::new(paint)).default_value(Value::Object(vec![
            ("shade".into(), Value::enumeration("RED")),
            ("layers".into(), vec![Some(1), None].into()),
            ("note".into(), "a \"b\"".into()),
        ]));
        field.argument("any", TypeRef::new(any)).default_value(Value::Float("1.5".into()));
    });
}

/// A schema with a description, directives and root types of its own, and a directive
/// applied in every place there is.
#[test]
fn directives_in_every_place_and_root_types() {
    let source = r#"
"""The whole of it."""
schema @tag(n: 1) @tag {
  query: Root
  mutation: Change
  subscription: Watch
}

"""Marks anything."""
directive @tag(
  """Which one."""
  n: Int = 0
  words: [String!]
) repeatable on SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION

directive @old(a: Int @tag(n: 2)) @tag(n: 3) @deprecated(reason: "Gone.") on QUERY | FIELD

type Root @tag(n: 4, words: ["a", "b"]) {
  f(a: Int @tag(n: 5)): Int @tag(n: 6)
}

type Change {
  a: Int
}

type Watch {
  a: Int
}

scalar S @tag(n: 7)

interface N @tag(n: 8) {
  a: Int
}

union U @tag(n: 9) = Root

enum E @tag(n: 10) {
  A @tag(n: 11)
}

input I @tag(n: 12) {
  a: Int @tag(n: 13)
}
"#;
    same(source, |b| {
        let mut draft = b.directive("tag").description("Marks anything.").repeatable();
        draft.argument("n", INT).default_value(0).description("Which one.");
        draft.argument("words", STRING.non_null().list());
        let tag = draft.id();
        // The order in which locations are said does not matter, nor does saying one twice.
        let executable = DirectiveLocation::ALL.iter().rev().filter(|location| **location as u32 >= DirectiveLocation::Schema as u32);
        executable.fold(draft, |draft, &location| draft.location(location)).location(DirectiveLocation::Schema);

        let mut old = b.directive("old").location(DirectiveLocation::Field).location(DirectiveLocation::Query);
        old.argument("a", INT).apply(tag).argument("n", 2);
        old.apply(tag).argument("n", 3);
        old.deprecated("Gone.");

        b.description("The whole of it.").apply(tag).argument("n", 1);
        b.apply(tag);

        let mut root = b.define(TypeKind::Object, "Root");
        root.apply(tag).argument("n", 4).argument("words", vec!["a", "b"]);
        let mut f = root.field("f", INT);
        f.argument("a", INT).apply(tag).argument("n", 5);
        f.apply(tag).argument("n", 6);
        let root = root.id();
        let [change, watch] = ["Change", "Watch"].map(|name| {
            let mut draft = b.define(TypeKind::Object, name);
            draft.field("a", INT);
            draft.id()
        });
        b.root(OperationType::Subscription, watch).root(OperationType::Query, root).root(OperationType::Mutation, change);

        b.define(TypeKind::Scalar, "S").apply(tag).argument("n", 7);
        let mut n = b.define(TypeKind::Interface, "N");
        n.apply(tag).argument("n", 8);
        n.field("a", INT);
        b.define(TypeKind::Union, "U").member(root).apply(tag).argument("n", 9);
        let mut e = b.define(TypeKind::Enum, "E");
        e.apply(tag).argument("n", 10);
        e.value("A").apply(tag).argument("n", 11);
        let mut i = b.define(TypeKind::InputObject, "I");
        i.apply(tag).argument("n", 12);
        i.input_field("a", INT).apply(tag).argument("n", 13);
    });
}

/// A later description takes the place of an earlier one, and so does a later default.
#[test]
fn what_is_said_again() {
    let schema = build(|b| {
        b.description("one").description("two");
        let mut query = b.define(TypeKind::Object, "Query").description("one").description("two");
        query.field("f", INT).argument("a", INT).default_value(1).default_value(2);
    });
    assert_eq!((schema.description(), schema.query_type().description()), (Some("two"), Some("two")));
    let argument = schema.query_type().field("f").unwrap().argument("a").unwrap();
    assert_eq!(argument.default_value(), Some(&Value::from(2)));
}

// ---------------------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------------------

/// A type and a directive have one number from when they are first named, and the schema
/// keeps it.
#[test]
fn numbers_are_kept() {
    let mut b = Schema::builder();
    let user = b.named("User");
    let post = b.define(TypeKind::Object, "Post").id();
    let tag = b.directive_named("tag");
    assert_ne!(user, post);
    assert_eq!(b.named("User"), user, "naming a type again");
    assert_eq!(b.define(TypeKind::Object, "User").id(), user, "defining it");
    assert_eq!(b.named("User"), user, "naming it once it is defined");
    assert_eq!(b.ty(user).id(), user);
    assert_eq!(b.directive("tag").location(DirectiveLocation::Object).id(), tag);
    assert_eq!(b.directive_named("tag"), tag);
    assert_eq!([b.named("String"), b.named("ID")], [TypeId::STRING, TypeId::ID]);
    assert_eq!([b.directive_named("include"), b.directive_named("oneOf")], [DirectiveId::INCLUDE, DirectiveId::ONE_OF]);

    b.ty(user).field("post", TypeRef::new(post));
    b.ty(post).field("author", TypeRef::new(user));
    b.root(OperationType::Query, post);
    let schema = b.build().unwrap();
    for (name, id) in [("User", user), ("Post", post)] {
        assert_eq!(schema.type_named(name).unwrap().id(), id);
        assert_eq!(schema.type_definition(id).name(), name);
    }
    assert_eq!(schema.directive_definition(tag).name(), "tag");
    assert_eq!(schema.query_type().id(), post);
    // Around the circle and back.
    let author = schema.query_type().field("author").unwrap().ty().named();
    assert_eq!(schema.type_definition(author).field("post").unwrap().ty().named(), post);
}

/// A number that a builder did not give is refused with a panic.
#[test]
#[should_panic(expected = "no type with this number")]
fn a_number_of_another_builder() {
    let mut larger = Schema::builder();
    let id = larger.define(TypeKind::Scalar, "S").id();
    Schema::builder().ty(id);
}

/// The name of a type is known from its number, defined or not, built in or not.
#[test]
fn a_name_by_its_number() {
    let mut b = Schema::builder();
    let (later, query) = (b.named("Later"), b.define(TypeKind::Object, "Query").id());
    assert_eq!((b.name(later), b.name(query), b.name(TypeId::INT), b.name(TypeId::ID)), ("Later", "Query", "Int", "ID"));
    b.define(TypeKind::Scalar, "Later");
    assert_eq!(b.name(later), "Later");
}

#[test]
#[should_panic(expected = "the builder has no type with this number")]
fn a_name_by_a_number_of_another_builder() {
    let id = Schema::builder().define(TypeKind::Scalar, "S").id();
    Schema::builder().name(id);
}

/// A type is added to long after it is defined, and what is added comes last.
#[test]
fn a_type_is_added_to_later() {
    let schema = build(|b| {
        let query = b.define(TypeKind::Object, "Query").id();
        b.ty(query).field("one", INT);
        let shade = b.define(TypeKind::Enum, "Shade").id();
        b.ty(query).field("two", TypeRef::new(shade));
        b.ty(shade).value("RED");
        let node = b.define(TypeKind::Interface, "Node").id();
        b.ty(node).field("one", INT);
        b.ty(query).implement(node).description("Later.").field("three", INT);
    });
    let query = schema.query_type();
    assert_eq!(query.fields().iter().map(FieldDefinition::name).collect::<Vec<_>>(), ["one", "two", "three"]);
    assert_eq!(query.description(), Some("Later."));
    assert!(schema.type_named("Node").unwrap().is_possible(query.id()));
}

// ---------------------------------------------------------------------------------------
// Root types
// ---------------------------------------------------------------------------------------

/// With no root type said, the types with the default names are the roots. Once one is said,
/// only those said are.
#[test]
fn root_types() {
    let operations = [OperationType::Query, OperationType::Mutation, OperationType::Subscription];
    let roots = |said: &[(OperationType, &str)]| {
        let schema = build(|b| {
            for name in ["Query", "Mutation", "Subscription", "Other"] {
                b.define(TypeKind::Object, name).field("a", INT);
            }
            for &(operation, name) in said {
                let id = b.named(name);
                b.root(operation, id);
            }
        });
        operations.map(|operation| schema.root(operation).map(|ty| ty.name().to_owned()).unwrap_or_default())
    };
    assert_eq!(roots(&[]), ["Query", "Mutation", "Subscription"]);
    assert_eq!(roots(&[(OperationType::Query, "Query")]), ["Query", "", ""]);
    assert_eq!(roots(&[(OperationType::Query, "Query"), (OperationType::Mutation, "Other")]), ["Query", "Other", ""]);
    assert_eq!(roots(&[(OperationType::Mutation, "Query"), (OperationType::Query, "Other")]), ["Other", "Query", ""]);
}

// ---------------------------------------------------------------------------------------
// Code and text together
// ---------------------------------------------------------------------------------------

/// Code refers to and adds to what a text defines, and a text to what code defines, in one
/// builder.
#[test]
fn code_and_text() {
    let document = |source: &str| source.parse::<Document>().unwrap();
    let mut b = Schema::builder();
    let user = b.define(TypeKind::Object, "User").id();
    b.ty(user).field("id", ID.non_null());
    let tag = b.directive("tag").location(DirectiveLocation::Object).id();
    b.document(&document("type Query { user: User when: Date } extend type User @tag { name: String }")).document(&document("extend type Query { again: User }"));
    let query = b.named("Query");
    b.ty(query).field("code", TypeRef::new(user));
    b.ty(query).apply(tag);
    b.define(TypeKind::Scalar, "Date");

    let schema = b.build().unwrap();
    let expected = "
directive @tag on OBJECT

type User @tag {
  id: ID!
  name: String
}

type Query @tag {
  user: User
  when: Date
  again: User
  code: User
}

scalar Date";
    assert_eq!(schema.to_string(), expected.trim());
}

/// An extension in a text adds to the root types that code tells, and those with the default
/// names do not count then.
#[test]
fn root_types_of_code_and_text() {
    for code_first in [true, false] {
        let schema = build(|b| {
            let text = "type Query { a: Int } type Mutation { a: Int } type M { a: Int } extend schema { mutation: M }".parse().unwrap();
            let query = b.named("Query");
            if code_first {
                b.root(OperationType::Query, query).document(&text);
            } else {
                b.document(&text).root(OperationType::Query, query);
            }
        });
        assert_eq!(schema.query_type().name(), "Query");
        assert_eq!(schema.root(OperationType::Mutation).map(TypeDefinition::name), Some("M"));
    }
}

/// In one builder, an error about a text says where it is, and an error about code does not.
/// Code does not count as a document.
#[test]
fn errors_of_code_and_text() {
    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", INT);
    b.define(TypeKind::Object, "Query");
    b.document(&"scalar S".parse().unwrap());
    b.document(&"type Query { b: Int }".parse().unwrap());
    let errors = b.build().unwrap_err();
    assert_eq!(errors.len(), 2, "{errors}");
    assert!(errors.iter().all(|error| error.message().contains("`Query`")), "{errors}");
    assert_eq!((errors[0].document(), errors[0].location()), (None, None));
    let place = errors[1].location().unwrap();
    assert_eq!((errors[1].document(), place.line, place.column), (Some(1), 1, 6));
}

// ---------------------------------------------------------------------------------------
// What is refused
// ---------------------------------------------------------------------------------------

/// A caller refuses a schema for reasons of its own: one in which nothing else is wrong, and
/// one in which something is.
#[test]
fn what_the_caller_refuses() {
    refused("not on a Sunday", |b| _ = b.refuse("not on a Sunday"));

    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", INT);
    b.refuse("the first reason").refuse(String::from("the second"));
    b.define(TypeKind::Object, "Empty");
    b.define(TypeKind::Scalar, "Query");
    b.refuse("the first reason");
    let errors = b.build().unwrap_err();
    let mut messages: Vec<&str> = errors.iter().map(|error| error.message()).collect();
    messages.sort();
    assert_eq!(messages, ["the first reason", "the first reason", "the second", "type `Empty` has no fields", "type `Query` is defined twice"]);
    assert!(errors.iter().all(|error| error.location().is_none()), "{errors}");
}

/// A check of the whole schema, as a layer above has it: it sees what was said before it and
/// after, in code and in text, and what it returns are errors of the schema.
#[test]
fn what_a_check_refuses() {
    refused("no `id`", |b| _ = b.verify(|schema| vec![format!("`{}` has no `id`", schema.query_type().name())]));

    let mut b = Schema::builder();
    b.verify(|schema| {
        let objects = schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in());
        objects.map(|ty| format!("`{}` has {} fields and {} directives", ty.name(), ty.fields().len(), ty.directives().len())).collect()
    });
    b.verify(|_| Vec::new()).verify(|_| vec!["a second check".to_owned(), "says two things".to_owned()]);
    let query = b.define(TypeKind::Object, "Query").id();
    b.ty(query).field("a", INT);
    b.document(&"extend type Query @d { b: Int } directive @d on OBJECT type User { id: ID }".parse().unwrap());
    let errors = b.build().unwrap_err();
    let messages: Vec<&str> = errors.iter().map(|error| error.message()).collect();
    assert_eq!(messages, ["`Query` has 2 fields and 1 directives", "`User` has 1 fields and 0 directives", "a second check", "says two things"]);
    assert!(errors.iter().all(|error| error.location().is_none()), "{errors}");
}

/// A check that says nothing changes nothing. Each is called once, in the order they were given,
/// and only with a schema in which nothing else is wrong.
#[test]
fn when_a_check_is_called() {
    let called = Arc::new(Mutex::new(Vec::new()));
    let checked = |fields: usize| {
        let mut b = Schema::builder();
        for number in 1..=3 {
            let called = called.clone();
            b.verify(move |schema| {
                called.lock().unwrap().push((number, schema.to_string()));
                Vec::new()
            });
        }
        let mut query = b.define(TypeKind::Object, "Query");
        (0..fields).for_each(|_| _ = query.field("a", INT));
        b.build()
    };
    let text = "type Query {\n  a: Int\n}";
    assert_eq!(checked(1).unwrap().to_string(), text);
    assert_eq!(std::mem::take(&mut *called.lock().unwrap()), [1, 2, 3].map(|number| (number, text.to_owned())));
    // One field twice, and then none.
    for fields in [2, 0] {
        assert_eq!(checked(fields).unwrap_err().len(), 1);
        assert!(called.lock().unwrap().is_empty());
    }

    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", INT);
    b.verify(|_| panic!("it is called for a schema that the caller refused")).refuse("not on a Sunday");
    assert_eq!(b.build().unwrap_err().len(), 1);
}

/// The directives that are named and not defined, in the order they were first named, each once:
/// wherever they are applied, in code or in a text. What is built in is defined.
#[test]
fn directives_that_are_not_defined() {
    fn names(b: &SchemaBuilder) -> Vec<&str> {
        b.undefined_directives().collect()
    }
    let mut b = Schema::builder();
    assert!(names(&b).is_empty());

    let (z, a) = (b.directive_named("z"), b.directive_named("a"));
    let mut query = b.define(TypeKind::Object, "Query");
    query.apply(a);
    let mut field = query.field("a", INT).deprecated("old");
    field.apply(z);
    field.argument("x", INT).apply(a);
    assert_eq!(names(&b), ["z", "a"]);
    b.document(
        &"scalar Day @day @specifiedBy(url: \"u\") @a
          enum Level @level { LOW @low } input Filter @input { x: Int @field } union Found @union = Query
          interface Node @node { id(x: Int @argument): ID @output } extend schema @schema
          directive @known(x: Int @inner) on OBJECT"
            .parse()
            .unwrap(),
    );
    let all = ["z", "a", "day", "level", "low", "input", "field", "union", "node", "argument", "output", "schema", "inner"];
    let (mut found, mut expected) = (names(&b), all.to_vec());
    assert_eq!(found[..2], ["z", "a"]);
    found.sort();
    expected.sort();
    assert_eq!(found, expected);

    // One that is defined, in code or in a text, is none of them, whatever it was named before.
    b.directive("z").location(DirectiveLocation::FieldDefinition);
    b.document(&"directive @a on OBJECT directive @later on OBJECT".parse().unwrap());
    assert!(!names(&b).contains(&"z") && !names(&b).contains(&"a") && !names(&b).contains(&"later"));
    assert_eq!(names(&b).len(), all.len() - 2);
}

/// A name is defined once, and the names of what is built in are taken: in code that holds
/// for the built-in directives too.
#[test]
fn names_that_are_taken() {
    refused("`T`", |b| {
        b.define(TypeKind::Scalar, "T");
        b.define(TypeKind::Scalar, "T");
    });
    refused("`@d`", |b| {
        b.directive("d").location(DirectiveLocation::Field);
        b.directive("d");
    });
    for name in ["String", "Int", "Float", "Boolean", "ID", "__Type", "__TypeKind"] {
        refused(&format!("`{name}`"), |b| {
            b.define(TypeKind::Scalar, name);
        });
    }
    for name in ["include", "skip", "deprecated", "specifiedBy", "oneOf"] {
        refused(&format!("`@{name}`"), |b| {
            b.directive(name);
        });
    }
}

/// A built-in type takes nothing but directives, whatever its kind.
#[test]
fn additions_to_built_in_types() {
    for name in ["String", "ID", "__Type", "__TypeKind"] {
        for what in ["field", "value", "input field", "member", "interface"] {
            refused(&format!("`{name}` is built in"), |b| {
                let (id, query) = (b.named(name), b.named("Query"));
                match what {
                    "field" => drop(b.ty(id).field("x", INT)),
                    "value" => drop(b.ty(id).value("X")),
                    "input field" => drop(b.ty(id).input_field("x", INT)),
                    "member" => drop(b.ty(id).member(query)),
                    _ => drop(b.ty(id).implement(query)),
                }
            });
        }
    }
    let schema = build(|b| {
        let mark = b.directive("mark").location(DirectiveLocation::Scalar).id();
        b.ty(TypeId::STRING).apply(mark);
        b.define(TypeKind::Object, "Query").field("a", INT);
    });
    assert_eq!(schema.to_string(), "directive @mark on SCALAR\n\nextend scalar String @mark\n\ntype Query {\n  a: Int\n}");
}

/// A number is taken where it is finite. One that is not has no literal that says it, so no
/// schema takes it, whatever type it is given for and however deep it stands.
#[test]
fn numbers_that_are_not_finite() {
    let schema = build(|b| {
        b.define(TypeKind::Object, "Query").field("f", INT).argument("a", TypeRef::new(TypeId::FLOAT)).default_value(1e300);
    });
    assert_eq!(schema.to_string(), "type Query {\n  f(a: Float = 1e300): Int\n}");

    for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        refused("`Query.f(a:)`", |b| {
            let query = b.named("Query");
            b.ty(query).field("f", INT).argument("a", TypeRef::new(TypeId::FLOAT)).default_value(number);
        });
        refused("`Query.f(a:)`", |b| {
            let query = b.named("Query");
            b.ty(query).field("f", INT).argument("a", TypeRef::new(TypeId::FLOAT).list()).default_value(vec![1.0, number]);
        });
    }
}

/// The same holds for a custom scalar, whose values are otherwise not checked, in a default
/// and in an argument of a directive.
#[test]
fn numbers_that_are_not_finite_for_a_custom_scalar() {
    for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        refused("`Query.f(a:)`", |b| {
            let any = b.define(TypeKind::Scalar, "Any").id();
            let query = b.named("Query");
            b.ty(query).field("f", INT).argument("a", TypeRef::new(any)).default_value(number);
        });
        refused("`@d`", |b| {
            let any = b.define(TypeKind::Scalar, "Any").id();
            let mut draft = b.directive("d").location(DirectiveLocation::Scalar);
            draft.argument("a", TypeRef::new(any));
            let d = draft.id();
            b.define(TypeKind::Scalar, "S").apply(d).argument("a", vec![number]);
        });
    }
}

/// A value that the language has no literal for is refused, even for a custom scalar, alone
/// or inside another value. One that has a literal is taken, and reads back.
#[test]
fn values_the_language_cannot_write() {
    let int = |text: &str| Value::Int(text.into());
    let float = |text: &str| Value::Float(text.into());
    let object = |name: &str, value: Value| Value::Object(vec![(name.into(), value)]);
    let say = |b: &mut SchemaBuilder, value: Value| {
        let any = b.define(TypeKind::Scalar, "Any").id();
        b.define(TypeKind::Object, "T").field("f", INT).argument("a", TypeRef::new(any)).default_value(value);
    };
    let unwritable = [
        ["", "-", "+1", "01", "-01", "1.0", "1 2", "a", "NaN"].map(int).to_vec(),
        ["", "NaN", "inf", "-inf", "1", ".5", "1.", "01.5", "+1.5", "1e", "1e+", "1.e5", "1.5 ", "1.5f"].map(float).to_vec(),
        ["", "a b", "1a", "é", "true", "false", "null"].map(Value::enumeration).to_vec(),
        ["", "a b", "1a", "é"].map(|name| object(name, Value::Null)).to_vec(),
    ];
    for value in unwritable.into_iter().flatten() {
        refused("`T.f(a:)`", |b| say(b, value.clone()));
        refused("`T.f(a:)`", |b| say(b, Value::List(vec![Value::from(1), object("a", Value::List(vec![value.clone()]))])));
    }

    let writable = [
        ["0", "-0", "-12", "123456789012345678901234567890"].map(int).to_vec(),
        ["1.5", "-0.0", "1e5", "1E+5", "10.50e-07", "1e999"].map(float).to_vec(),
        ["RED", "_", "True", "nulls"].map(Value::enumeration).to_vec(),
        ["a", "true", "null", "_1"].map(|name| object(name, Value::Null)).to_vec(),
    ];
    for value in writable.into_iter().flatten() {
        let schema = build(|b| {
            b.define(TypeKind::Object, "Query").field("ok", INT);
            say(b, value.clone());
        });
        let read: Schema = schema.to_string().parse().unwrap_or_else(|errors| panic!("{schema}\nis refused:\n{errors}"));
        for schema in [&schema, &read] {
            let f = schema.type_named("T").unwrap().field("f").unwrap();
            assert_eq!(f.argument("a").unwrap().default_value(), Some(&value));
        }
    }

    // A literal, but not one that a `Float` can hold.
    refused("`T.f(a:)`", |b| {
        b.define(TypeKind::Object, "T").field("f", INT).argument("a", TypeRef::new(TypeId::FLOAT)).default_value(float("1e999"));
    });
}

/// Where code and a text both add to a built-in type, the error is where the text does, in
/// whichever order they come and whatever each adds.
#[test]
fn code_and_text_add_to_a_built_in_type() {
    let text: Document = "interface N { a: Int } extend type __Type { extra: Int }".parse().unwrap();
    for code_first in [true, false] {
        for code_adds_a_field in [true, false] {
            let mut b = Schema::builder();
            b.define(TypeKind::Object, "Query").field("a", INT);
            let (ty, n) = (b.named("__Type"), b.named("N"));
            if !code_first {
                b.document(&text);
            }
            match code_adds_a_field {
                true => drop(b.ty(ty).field("code", INT)),
                false => drop(b.ty(ty).implement(n)),
            }
            if code_first {
                b.document(&text);
            }
            let errors = b.build().unwrap_err();
            assert_eq!(errors.len(), 1, "{errors}");
            assert!(errors[0].message().contains("`__Type` is built in"), "{errors}");
            assert_eq!(errors[0].span().map(|span| span.text(text.source())), Some("extra"), "{errors}");
        }
    }
}

/// What is added to the draft of a second definition goes to the first, so that it is
/// checked as well.
#[test]
fn a_second_definition_adds_to_the_first() {
    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", INT);
    let missing = b.named("Missing");
    b.define(TypeKind::Object, "Query").field("b", TypeRef::new(missing));
    let errors = b.build().unwrap_err();
    assert_eq!(errors.len(), 2, "{errors}");
    assert!(errors[0].message().contains("`Query`") && errors[1].message().contains("`Missing`"), "{errors}");
}

/// A type or a directive that is named and never defined is an error.
#[test]
fn names_that_are_never_defined() {
    refused("`Missing`", |b| {
        b.named("Missing");
    });
    refused("`Missing`", |b| {
        let missing = b.named("Missing");
        let query = b.named("Query");
        b.ty(query).field("a", TypeRef::new(missing));
        b.ty(query).field("b", TypeRef::new(missing));
        b.ty(missing).field("c", INT);
    });
    refused("`@missing`", |b| {
        let missing = b.directive_named("missing");
        b.define(TypeKind::Scalar, "S").apply(missing);
    });
}

/// An operation has one root type.
#[test]
fn a_second_root_type() {
    for operation in [OperationType::Query, OperationType::Mutation, OperationType::Subscription] {
        refused(&operation.to_string(), |b| {
            let query = b.named("Query");
            let [one, two] = ["One", "Two"].map(|name| {
                b.define(TypeKind::Object, name).field("a", INT);
                b.named(name)
            });
            if operation != OperationType::Query {
                b.root(OperationType::Query, query);
            }
            b.root(operation, one).root(operation, two);
        });
    }
}

/// A draft takes anything, and what the kind of the type does not have is an error.
#[test]
fn parts_of_another_kind() {
    let part = |b: &mut SchemaBuilder, id: TypeId, what: &str| {
        let query = b.named("Query");
        match what {
            "fields" => drop(b.ty(id).field("x", INT)),
            "values" => drop(b.ty(id).value("X")),
            "input fields" => drop(b.ty(id).input_field("x", INT)),
            "members" => drop(b.ty(id).member(query)),
            _ => drop(b.ty(id).implement(query)),
        }
    };
    let kinds: [(TypeKind, &[&str]); 6] = [
        (TypeKind::Scalar, &[]),
        (TypeKind::Object, &["fields", "interfaces"]),
        (TypeKind::Interface, &["fields", "interfaces"]),
        (TypeKind::Union, &["members"]),
        (TypeKind::Enum, &["values"]),
        (TypeKind::InputObject, &["input fields"]),
    ];
    for (kind, has) in kinds {
        for what in ["fields", "values", "input fields", "members", "interfaces"] {
            if has.contains(&what) {
                continue;
            }
            refused(&format!("cannot have {what}"), |b| {
                let id = b.define(kind, "T").id();
                // What the kind needs, so that the misplaced part is the one error.
                if let Some(own) = has.first() {
                    part(b, id, own);
                }
                part(b, id, what);
            });
        }
    }
}
