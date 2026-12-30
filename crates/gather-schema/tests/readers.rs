//! What the readers say about a schema that was read from text: its types and what each kind
//! has, lookups by name and by number, types where they are referred to, descriptions,
//! deprecation, applied directives, directive definitions, root types, what every schema has,
//! and constant values.
//!
//! Most tests write what they read as a short line of text, and compare lines.

use std::collections::HashSet;
use std::fmt::Debug;
use std::panic::{AssertUnwindSafe, catch_unwind};

use gather_schema::*;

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

/// The type named `name`, which has to exist.
#[track_caller]
fn ty<'a>(schema: &'a Schema, name: &str) -> TypeDefinition<'a> {
    schema.type_named(name).unwrap_or_else(|| panic!("no type `{name}`"))
}

/// The field written `Type.field`, which has to exist.
#[track_caller]
fn field<'a>(schema: &'a Schema, path: &str) -> FieldDefinition<'a> {
    let (parent, name) = path.split_once('.').expect("a type and a field");
    ty(schema, parent).field(name).unwrap_or_else(|| panic!("no field `{path}`"))
}

/// Words with one space between.
fn words<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    items.into_iter().map(|item| item.to_string()).collect::<Vec<_>>().join(" ")
}

/// Types by name.
fn type_names<'a>(types: List<'a, TypeDefinition<'a>>) -> String {
    words(types.iter().map(TypeDefinition::name))
}

/// Arguments or input fields as `name:Type=default`.
fn inputs<'a>(schema: &Schema, inputs: List<'a, InputValueDefinition<'a>>) -> String {
    words(inputs.iter().map(|input| {
        let default = input.default_value().map(|value| format!("={value}")).unwrap_or_default();
        format!("{}:{}{default}", input.name(), schema.written(input.ty()))
    }))
}

/// Fields as `name(arguments):Type`.
fn fields(schema: &Schema, ty: TypeDefinition<'_>) -> String {
    words(ty.fields().iter().map(|field| {
        let arguments = match field.arguments().is_empty() {
            true => String::new(),
            false => format!("({})", inputs(schema, field.arguments())),
        };
        format!("{}{arguments}:{}", field.name(), schema.written(field.ty()))
    }))
}

/// Applied directives as `@name(argument:value,argument:value)`.
fn applied<'a>(directives: List<'a, Directive<'a>>) -> String {
    words(directives.iter().map(|directive| {
        let arguments = directive.arguments().iter().map(|argument| format!("{}:{}", argument.name(), argument.value()));
        format!("@{}({})", directive.name(), arguments.collect::<Vec<_>>().join(","))
    }))
}

/// `run` panics.
#[track_caller]
fn panics<T>(what: &str, run: impl FnOnce() -> T) {
    assert!(catch_unwind(AssertUnwindSafe(run)).is_err(), "{what} does not panic");
}

/// The numbers are `0..n`, each once, in some order.
#[track_caller]
fn dense(what: &str, mut numbers: Vec<usize>) {
    numbers.sort_unstable();
    assert_eq!(numbers, (0..numbers.len()).collect::<Vec<_>>(), "the numbers of {what}");
}

/// The value written `text`, read from the syntax crate as an argument of a field.
#[track_caller]
fn value_of(text: &str) -> Option<Value> {
    let document: Document = format!("{{ f(a: {text}) }}").parse().unwrap_or_else(|error| panic!("{text}: {error}"));
    let Some(gather_syntax::Definition::Operation(operation)) = document.definitions().get(0) else { panic!("not an operation") };
    let Some(gather_syntax::Selection::Field(field)) = operation.selection_set().get(0) else { panic!("not a field") };
    Value::of(field.arguments().get(0).expect("an argument").value())
}

/// One type of each kind, and two of some.
const KINDS: &str = "
    type Query implements Node & Named { id: ID! name(upper: Boolean = false, first: Int): String pet: Pet }
    type User implements Node { id: ID! }
    type Stray { bark: Int }
    interface Node { id: ID! }
    interface Named implements Node { id: ID! name(upper: Boolean = false): String }
    interface Lonely { alone: Int }
    union Pet = User | Stray | Query
    enum Color { RED GREEN BLUE }
    input Filter { text: String! = \"x\" color: Color = RED limit: Int! }
    scalar Date
";

// ---------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------

/// Each kind of type has what the text gives it, in the order written, and nothing that its
/// kind does not have.
#[test]
fn each_kind_has_its_own_and_nothing_else() {
    let schema = read(KINDS);
    // Name, kind, interfaces, possible types, fields, values, input fields.
    let expected = [
        ("Query", TypeKind::Object, "Node Named", "", "id:ID! name(upper:Boolean=false first:Int):String pet:Pet", "", ""),
        ("User", TypeKind::Object, "Node", "", "id:ID!", "", ""),
        ("Stray", TypeKind::Object, "", "", "bark:Int", "", ""),
        ("Node", TypeKind::Interface, "", "Query User", "id:ID!", "", ""),
        ("Named", TypeKind::Interface, "Node", "Query", "id:ID! name(upper:Boolean=false):String", "", ""),
        ("Lonely", TypeKind::Interface, "", "", "alone:Int", "", ""),
        ("Pet", TypeKind::Union, "", "User Stray Query", "", "", ""),
        ("Color", TypeKind::Enum, "", "", "", "RED GREEN BLUE", ""),
        ("Filter", TypeKind::InputObject, "", "", "", "", "text:String!=\"x\" color:Color=RED limit:Int!"),
        ("Date", TypeKind::Scalar, "", "", "", "", ""),
    ];
    for (name, kind, interfaces, possible, has, values, input_fields) in expected {
        let ty = ty(&schema, name);
        assert_eq!(ty.name(), name);
        assert_eq!(ty.kind(), kind, "{name}");
        assert_eq!(type_names(ty.interfaces()), interfaces, "the interfaces of {name}");
        assert_eq!(type_names(ty.possible_types()), possible, "the possible types of {name}");
        assert_eq!(fields(&schema, ty), has, "the fields of {name}");
        assert_eq!(words(ty.values().iter().map(EnumValueDefinition::name)), values, "the values of {name}");
        assert_eq!(inputs(&schema, ty.input_fields()), input_fields, "the input fields of {name}");
        assert_eq!(ty.description(), None, "{name}");
        assert!(ty.directives().is_empty(), "{name}");
        assert!(!ty.is_built_in() && !ty.is_one_of(), "{name}");
        assert_eq!(ty.specified_by_url(), None, "{name}");
    }
    let written = schema.types().iter().filter(|ty| !ty.is_built_in()).map(TypeDefinition::name);
    assert_eq!(words(written), words(expected.map(|(name, ..)| name)), "types are in the order written");
}

/// What a kind can be used for.
#[test]
fn the_uses_of_each_kind() {
    let schema = read(KINDS);
    // Name, then whether it is input, output, a leaf, composite and abstract.
    let expected = [
        ("Date", [true, true, true, false, false]),
        ("Color", [true, true, true, false, false]),
        ("Filter", [true, false, false, false, false]),
        ("User", [false, true, false, true, false]),
        ("Node", [false, true, false, true, true]),
        ("Pet", [false, true, false, true, true]),
    ];
    for (name, uses) in expected {
        let ty = ty(&schema, name);
        assert_eq!([ty.is_input(), ty.is_output(), ty.is_leaf(), ty.is_composite(), ty.is_abstract()], uses, "{name}");
    }
}

/// A name is found on the kind that has it, and on no other.
#[test]
fn lookups_by_name() {
    let schema = read(KINDS);
    // Every name that some type has a child by, and some that none has.
    let mut names = vec!["Color", "red", "", "zzz"];
    for ty in schema.types() {
        names.extend(ty.fields().iter().map(FieldDefinition::name));
        names.extend(ty.values().iter().map(EnumValueDefinition::name));
        names.extend(ty.input_fields().iter().map(InputValueDefinition::name));
    }
    for ty in schema.types() {
        assert_eq!(schema.type_named(ty.name()).map(TypeDefinition::id), Some(ty.id()));
        for &name in &names {
            let position = |found: Option<usize>, names: Vec<&str>, what: &str| {
                assert_eq!(found, names.iter().position(|&other| other == name), "{what} `{name}` of {}", ty.name());
            };
            let index = |id: usize, first: Option<usize>| id - first.expect("a first child");
            let first = ty.fields().get(0).map(|field| field.id().index());
            position(ty.field(name).map(|found| index(found.id().index(), first)), ty.fields().iter().map(|child| child.name()).collect(), "the field");
            let first = ty.values().get(0).map(|value| value.id().index());
            position(ty.value(name).map(|found| index(found.id().index(), first)), ty.values().iter().map(|child| child.name()).collect(), "the value");
            let first = ty.input_fields().get(0).map(|input| input.id().index());
            let names = ty.input_fields().iter().map(|child| child.name()).collect();
            position(ty.input_field(name).map(|found| index(found.id().index(), first)), names, "the input field");
        }
    }
    for name in ["query", "Quer", "Queryy", "", "RED", "include", "[Int]"] {
        assert!(schema.type_named(name).is_none(), "{name:?}");
    }

    let name = field(&schema, "Query.name");
    assert_eq!(name.argument("upper").unwrap().name(), "upper");
    assert_eq!(name.argument("first").unwrap().name(), "first");
    assert!(name.argument("last").is_none() && name.argument("name").is_none());
    assert!(field(&schema, "Query.id").argument("upper").is_none(), "an argument of another field");

    assert_eq!(schema.directive_named("skip").unwrap().id(), DirectiveId::SKIP);
    assert_eq!(schema.directive_named("skip").unwrap().argument("if").unwrap().name(), "if");
    assert!(schema.directive_named("skip").unwrap().argument("unless").is_none());
    assert!(schema.directive_named("oneOf").unwrap().argument("if").is_none());
    for name in ["@skip", "Skip", "", "Query"] {
        assert!(schema.directive_named(name).is_none(), "{name:?}");
    }
}

/// With 500 children, each is found by its name, and they stay in the order written, which
/// is not the order of their names.
#[test]
fn many_children() {
    const COUNT: usize = 500;
    // 7 has no factor in common with 500, so every number comes up once.
    let names: Vec<String> = (0..COUNT).map(|number| format!("n{}", number * 7 % COUNT)).collect();
    let typed = names.iter().map(|name| format!("{name}: Int")).collect::<Vec<_>>().join("\n");
    let schema = read(&format!(
        "type Query {{ {typed} }} enum E {{ {} }} input I {{ {typed} }} type A {{ f({typed}): Int }} directive @d({typed}) on FIELD",
        names.join(" ")
    ));
    let (query, e, i) = (ty(&schema, "Query"), ty(&schema, "E"), ty(&schema, "I"));
    let (f, d) = (field(&schema, "A.f"), schema.directive_named("d").unwrap());

    assert_eq!(words(query.fields().iter().map(FieldDefinition::name)), names.join(" "));
    assert_eq!(words(e.values().iter().map(EnumValueDefinition::name)), names.join(" "));
    for list in [i.input_fields(), f.arguments(), d.arguments()] {
        assert_eq!(words(list.iter().map(InputValueDefinition::name)), names.join(" "));
    }
    for (index, name) in names.iter().enumerate() {
        assert_eq!(query.field(name).map(FieldDefinition::id), query.fields().get(index).map(FieldDefinition::id), "{name}");
        assert_eq!(e.value(name).map(EnumValueDefinition::id), e.values().get(index).map(EnumValueDefinition::id), "{name}");
        assert_eq!(i.input_field(name).map(InputValueDefinition::id), i.input_fields().get(index).map(InputValueDefinition::id), "{name}");
        assert_eq!(f.argument(name).map(InputValueDefinition::id), f.arguments().get(index).map(InputValueDefinition::id), "{name}");
        assert_eq!(d.argument(name).map(InputValueDefinition::id), d.arguments().get(index).map(InputValueDefinition::id), "{name}");
    }
    for name in ["", "a", "n", "n500", "n00", "zz"] {
        assert!(query.field(name).is_none() && e.value(name).is_none() && i.input_field(name).is_none(), "{name:?}");
        assert!(f.argument(name).is_none() && d.argument(name).is_none(), "{name:?}");
    }
}

/// An interface has the object types that implement it, not the interfaces that do, and a
/// type implements only what it says it does.
#[test]
fn interfaces_and_possible_types() {
    let schema = read(KINDS);
    let id = |name: &str| ty(&schema, name).id();
    for (name, implemented) in [("Query", "Node Named"), ("User", "Node"), ("Named", "Node"), ("Node", ""), ("Pet", ""), ("Date", "")] {
        for other in schema.types() {
            let expected = implemented.split(' ').any(|interface| interface == other.name());
            assert_eq!(ty(&schema, name).implements(other.id()), expected, "{name} implements {}", other.name());
        }
    }
    // A type is possible where it stands itself.
    for (name, possible) in [("Node", "Node Query User"), ("Named", "Named Query"), ("Lonely", "Lonely"), ("Pet", "Pet User Stray Query"), ("User", "User")] {
        for other in schema.types() {
            let expected = possible.split(' ').any(|object| object == other.name());
            assert_eq!(ty(&schema, name).is_possible(other.id()), expected, "{} for {name}", other.name());
        }
    }
    assert!(!ty(&schema, "Node").is_possible(id("Named")), "an interface is not a possible type of the one it implements");
}

// ---------------------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------------------

/// A lookup by number gives the reader that says that number, and the numbers of each kind
/// have no gaps.
#[test]
fn numbers() {
    let schema = read(&format!("{KINDS} directive @tag(a: Int, b: Filter) on OBJECT enum Other {{ A B }}"));
    let mut field_numbers = Vec::new();
    let mut input_numbers = Vec::new();
    let mut value_numbers = Vec::new();

    for (index, ty) in schema.types().iter().enumerate() {
        assert_eq!(ty.id().index(), index);
        assert_eq!(schema.type_definition(ty.id()).name(), ty.name());
        assert_eq!(schema.type_definition(ty.id()).id(), ty.id());
        for field in ty.fields() {
            assert_eq!(field.parent().id(), ty.id(), "{field:?}");
            assert_eq!(schema.field(field.id()).id(), field.id());
            assert_eq!(schema.field(field.id()).name(), field.name());
            field_numbers.push(field.id().index());
            input_numbers.extend(field.arguments().iter().map(|input| (input.id(), input.name())));
        }
        input_numbers.extend(ty.input_fields().iter().map(|input| (input.id(), input.name())));
        for value in ty.values() {
            assert_eq!((schema.enum_value(value.id()).id(), schema.enum_value(value.id()).name()), (value.id(), value.name()));
            value_numbers.push(value.id().index());
        }
    }
    for (index, directive) in schema.directive_definitions().iter().enumerate() {
        assert_eq!(directive.id().index(), index);
        assert_eq!(schema.directive_definition(directive.id()).name(), directive.name());
        assert_eq!(schema.directive_definition(directive.id()).id(), directive.id());
        input_numbers.extend(directive.arguments().iter().map(|input| (input.id(), input.name())));
    }
    for &(id, name) in &input_numbers {
        assert_eq!((schema.input_value(id).id(), schema.input_value(id).name()), (id, name));
    }
    dense("fields", field_numbers);
    dense("input values", input_numbers.iter().map(|(id, _)| id.index()).collect());
    dense("enum values", value_numbers);
}

/// Numbers can be compared, sorted, hashed and written for debugging.
#[test]
fn numbers_are_plain_values() {
    let schema = read(KINDS);
    let ids: Vec<TypeId> = schema.types().iter().map(TypeDefinition::id).collect();
    assert!(ids.is_sorted());
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), schema.types().len());
    assert_ne!(field(&schema, "Query.id").id(), field(&schema, "User.id").id());
    assert_eq!(format!("{:?}", TypeId::INT), "TypeId(1)");
}

/// A number that a schema does not have is refused with a panic, not read as something else.
#[test]
fn numbers_of_another_schema() {
    let small = read("type Query { a: Int }");
    let large = read(&format!("{KINDS} directive @tag(a: Int) on OBJECT"));
    let last_field = field(&large, "Lonely.alone").id();
    let last_input = ty(&large, "Filter").input_field("limit").unwrap().id();
    panics("a type", || small.type_definition(ty(&large, "Date").id()));
    panics("a field", || small.field(last_field));
    panics("an input value", || small.input_value(last_input));
    let last_value = ty(&large, "Color").value("BLUE").unwrap().id();
    panics("an enum value", || small.enum_value(last_value));
    panics("a directive", || small.directive_definition(large.directive_named("tag").unwrap().id()));
}

// ---------------------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------------------

/// Reads `list` in every way there is, and compares each with `expected`, the debug form of
/// what it holds. Generic over what a list can hold, through the bound that names it.
#[track_caller]
fn check_list<'a, T: Item<'a> + Debug>(list: List<'a, T>, expected: &[&str]) {
    let shown = |items: Vec<T>| items.iter().map(|item| format!("{item:?}")).collect::<Vec<_>>();
    let backwards: Vec<&str> = expected.iter().rev().copied().collect();
    let count = expected.len();
    assert_eq!(list.len(), count);
    assert_eq!(list.is_empty(), count == 0);
    assert_eq!(shown(list.iter().collect()), expected);
    assert_eq!(shown(list.into_iter().collect()), expected);
    assert_eq!(shown(list.iter().rev().collect()), backwards);
    assert_eq!(shown((0..count).map(|index| list.get(index).unwrap()).collect()), expected);
    for index in [count, count + 1, u32::MAX as usize, usize::MAX] {
        assert!(list.get(index).is_none(), "an item at {index}");
    }
    assert_eq!(format!("{list:?}"), format!("[{}]", expected.join(", ")));
    assert_eq!(format!("{:?}", list.iter()), format!("Iter([{}])", expected.join(", ")));

    // From both ends at once, until they meet.
    let mut iter = list.iter();
    let mut taken = 0;
    while let Some(item) = if taken % 2 == 0 { iter.next() } else { iter.next_back() } {
        let index = if taken % 2 == 0 { taken / 2 } else { count - 1 - taken / 2 };
        assert_eq!(format!("{item:?}"), expected[index]);
        taken += 1;
        assert_eq!(iter.len(), count - taken);
        assert_eq!(iter.size_hint(), (count - taken, Some(count - taken)));
        assert_eq!(iter.clone().count(), count - taken, "a copy walks what is left");
    }
    assert_eq!(taken, count);
    assert!(iter.next().is_none() && iter.next_back().is_none(), "an ended walk stays ended");
}

/// Lists of every kind of item read the same from every side, wherever in their table they
/// stand.
#[test]
fn lists() {
    let schema = read(
        "directive @a(x: Int, y: Int, z: Int) repeatable on ENUM
         type Query { a(p: Int, q: Int): Int b: Int c: Int }
         union U = Query | V type V { d: Int }
         enum E @a(x: 1, y: 2, z: 3) @a { ONE TWO }",
    );
    let (query, e) = (ty(&schema, "Query"), ty(&schema, "E"));
    check_list(query.fields(), &["FieldDefinition(a)", "FieldDefinition(b)", "FieldDefinition(c)"]);
    check_list(field(&schema, "Query.a").arguments(), &["InputValueDefinition(p)", "InputValueDefinition(q)"]);
    check_list(field(&schema, "Query.b").arguments(), &[]);
    check_list(ty(&schema, "V").fields(), &["FieldDefinition(d)"]);
    check_list(ty(&schema, "U").possible_types(), &["TypeDefinition(Query)", "TypeDefinition(V)"]);
    check_list(e.values(), &["EnumValueDefinition(ONE)", "EnumValueDefinition(TWO)"]);
    check_list(e.directives(), &["Directive(@a)", "Directive(@a)"]);
    check_list(e.directives().get(0).unwrap().arguments(), &["Argument(x: 1)", "Argument(y: 2)", "Argument(z: 3)"]);
    check_list(query.interfaces(), &[]);
    let directives = ["include", "skip", "deprecated", "specifiedBy", "oneOf", "a"].map(|name| format!("DirectiveDefinition({name})"));
    check_list(schema.directive_definitions(), &directives.each_ref().map(|name| &**name));
}

/// A schema can be copied and shared between threads, and says little of itself for
/// debugging.
#[test]
fn a_schema_is_a_plain_value() {
    fn shared<T: Send + Sync + 'static>(_: &T) {}
    let schema = read(KINDS);
    shared(&schema);
    let copy = schema.clone();
    assert_eq!(copy.to_string(), schema.to_string());
    drop(schema);
    assert_eq!(ty(&copy, "Query").field("pet").unwrap().name(), "pet");
    assert!(format!("{copy:?}").starts_with("Schema"));
}

// ---------------------------------------------------------------------------------------
// Types where they are referred to
// ---------------------------------------------------------------------------------------

/// Every way to wrap a type is read back level by level, and is equal to the same type said
/// in code.
#[test]
fn type_references() {
    let int = TypeRef::new(TypeId::INT);
    // How it is written, the same in code, and whether each level is nullable, outermost
    // first.
    let expected: [(&str, TypeRef, &[bool]); 8] = [
        ("Int", int, &[true]),
        ("Int!", int.non_null(), &[false]),
        ("[Int]", int.list(), &[true, true]),
        ("[Int!]", int.non_null().list(), &[true, false]),
        ("[Int]!", int.list().non_null(), &[false, true]),
        ("[[Int!]]!", int.non_null().list().list().non_null(), &[false, true, false]),
        ("[[Int]!]", int.list().non_null().list(), &[true, false, true]),
        ("[[Int!]!]!", int.non_null().list().non_null().list().non_null(), &[false, false, false]),
    ];
    let source: String = expected.iter().enumerate().map(|(index, (written, ..))| format!("f{index}: {written} ")).collect();
    let schema = read(&format!("type Query {{ {source} }}"));
    for (index, (written, said, nullable)) in expected.into_iter().enumerate() {
        let read = field(&schema, &format!("Query.f{index}")).ty();
        assert_eq!(read, said, "{written}");
        assert_eq!(schema.written(said).to_string(), written);
        assert_eq!(usize::from(read.depth()), nullable.len() - 1, "{written}");
        assert_eq!(read.is_list(), read.depth() > 0, "{written}");
        assert_eq!(read.is_nullable(), nullable[0], "{written}");
        for level in 0..=u8::MAX {
            assert_eq!(read.nullable(level), nullable.get(usize::from(level)).copied().unwrap_or(true), "level {level} of {written}");
        }
        // Level by level, by taking the lists off.
        let mut level = Some(read);
        for &nullable in nullable {
            let here = level.expect("a level");
            assert_eq!(here.is_nullable(), nullable, "{written}");
            assert_eq!(here.named(), TypeId::INT);
            level = here.item();
        }
        assert_eq!(level, None, "nothing is inside the named type of {written}");
        for (other, (text, ..)) in expected.iter().enumerate() {
            assert_eq!(read == field(&schema, &format!("Query.f{other}")).ty(), index == other, "{written} and {text}");
        }
    }
}

/// Only the outermost level changes with `non_null` and `or_null`, and saying either twice
/// says no more.
#[test]
fn the_outermost_level() {
    let inner = TypeRef::new(TypeId::ID).non_null().list();
    assert_eq!(inner.non_null().or_null(), inner);
    assert_eq!(inner.non_null().non_null(), inner.non_null());
    assert_eq!(inner.or_null(), inner);
    assert_eq!(inner.non_null().item(), inner.item());
    assert_eq!(inner.item(), Some(TypeRef::new(TypeId::ID).non_null()));
    assert_ne!(TypeRef::new(TypeId::ID), TypeRef::new(TypeId::INT));
    assert_eq!(HashSet::from([inner, inner.or_null(), inner.non_null()]).len(), 2);
}

/// Whether a variable of one type may stand where another is expected, as the specification
/// says it: `AreTypesCompatible(variableType, locationType)`, clause by clause.
fn are_types_compatible(variable: TypeRef, location: TypeRef) -> bool {
    if !location.is_nullable() {
        return !variable.is_nullable() && are_types_compatible(variable.or_null(), location.or_null());
    }
    if !variable.is_nullable() {
        return are_types_compatible(variable.or_null(), location);
    }
    match (location.item(), variable.item()) {
        (Some(location), Some(variable)) => are_types_compatible(variable, location),
        (Some(_), None) | (None, Some(_)) => false,
        (None, None) => variable == location,
    }
}

/// A location takes a variable of the same type, or of one that is non-null where the
/// location need not be, at any level.
#[test]
fn types_that_take_a_variable() {
    let int = TypeRef::new(TypeId::INT);
    let expected = [
        // The location, the variable, and whether the one takes the other.
        (int, int, true),
        (int, int.non_null(), true),
        (int.non_null(), int, false),
        (int.non_null(), int.non_null(), true),
        (int, TypeRef::new(TypeId::FLOAT), false),
        (TypeRef::new(TypeId::ID), TypeRef::new(TypeId::STRING).non_null(), false),
        (int.list(), int, false),
        (int, int.list(), false),
        (int.list().list(), int.list(), false),
        (int.list(), int.list().non_null(), true),
        (int.list().non_null(), int.list(), false),
        (int.list(), int.non_null().list(), true),
        (int.non_null().list(), int.list(), false),
        (int.non_null().list(), int.list().non_null(), false),
        (int.non_null().list().non_null(), int.non_null().list().non_null(), true),
    ];
    for (location, variable, takes) in expected {
        assert_eq!(location.takes(variable), takes, "{variable:?} for {location:?}");
        assert_eq!(are_types_compatible(variable, location), takes, "{variable:?} for {location:?}, by the specification");
    }

    // Every type of two names, up to three lists deep, against every other.
    let mut types: Vec<TypeRef> = Vec::new();
    let mut level: Vec<TypeRef> = [TypeId::INT, TypeId::ID].into_iter().map(TypeRef::new).flat_map(|ty| [ty, ty.non_null()]).collect();
    for _ in 0..=3 {
        types.extend(&level);
        level = level.iter().map(|ty| ty.list()).flat_map(|ty| [ty, ty.non_null()]).collect();
    }
    assert_eq!(types.len(), 2 * (2 + 4 + 8 + 16));
    for &location in &types {
        for &variable in &types {
            assert_eq!(location.takes(variable), are_types_compatible(variable, location), "{variable:?} for {location:?}");
        }
    }

    // The innermost level of the deepest type counts as every other does.
    let deepest = |inner: TypeRef| (0..TypeRef::MAX_DEPTH).fold(inner, |ty, _| ty.list());
    assert!(deepest(int).takes(deepest(int.non_null())));
    assert!(!deepest(int.non_null()).takes(deepest(int)));
}

/// A type may have 63 list wrappers, each level nullable or not, and no more.
#[test]
fn the_deepest_type() {
    assert_eq!(TypeRef::MAX_DEPTH, 63);
    // Every third level is non-null, and so is the named type, at level 63.
    let mut said = TypeRef::new(TypeId::INT).non_null();
    let mut written = "Int!".to_owned();
    for level in (0..63).rev() {
        said = said.list();
        written = format!("[{written}]");
        if level % 3 == 0 {
            said = said.non_null();
            written.push('!');
        }
    }
    let schema = read(&format!("type Query {{ deep: {written} }}"));
    let deep = field(&schema, "Query.deep").ty();
    assert_eq!(deep, said);
    assert_eq!(deep.depth(), 63);
    assert_eq!(schema.written(deep).to_string(), written);
    for level in 0..=u8::MAX {
        assert_eq!(deep.nullable(level), level > 63 || level % 3 != 0, "level {level}");
    }
    panics("a list too many", || deep.list());
}

// ---------------------------------------------------------------------------------------
// Descriptions, deprecation, and what built-in directives say
// ---------------------------------------------------------------------------------------

/// Everything that can be described is, by a quoted string or a block string.
#[test]
fn descriptions() {
    let schema = read(
        r#"
        "the \"schema\"" schema { query: Query }
        """
        A type.

          Indented.
        """
        type Query { "a field" a("an argument" x: Int, y: Int): Int b: Int }
        "an interface" interface N { a: Int }
        "a union" union U = Query
        "an enum" enum E { "a value" A B }
        "an input" input I { """an input field""" a: Int b: Int }
        "a scalar" scalar S
        "" scalar Empty
        "a directive" directive @d("its argument" x: Int, y: Int) on FIELD
        "#,
    );
    let query = ty(&schema, "Query");
    assert_eq!(schema.description(), Some("the \"schema\""));
    assert_eq!(query.description(), Some("A type.\n\n  Indented."));
    assert_eq!(field(&schema, "Query.a").description(), Some("a field"));
    assert_eq!(field(&schema, "Query.b").description(), None);
    assert_eq!(field(&schema, "Query.a").argument("x").unwrap().description(), Some("an argument"));
    assert_eq!(field(&schema, "Query.a").argument("y").unwrap().description(), None);
    let types = [("N", "an interface"), ("U", "a union"), ("E", "an enum"), ("I", "an input"), ("S", "a scalar"), ("Empty", "")];
    for (name, description) in types {
        assert_eq!(ty(&schema, name).description(), Some(description), "{name}");
    }
    assert_eq!(ty(&schema, "E").value("A").unwrap().description(), Some("a value"));
    assert_eq!(ty(&schema, "E").value("B").unwrap().description(), None);
    assert_eq!(ty(&schema, "I").input_field("a").unwrap().description(), Some("an input field"));
    assert_eq!(ty(&schema, "I").input_field("b").unwrap().description(), None);
    let directive = schema.directive_named("d").unwrap();
    assert_eq!(directive.description(), Some("a directive"));
    assert_eq!(directive.argument("x").unwrap().description(), Some("its argument"));
    assert_eq!(directive.argument("y").unwrap().description(), None);
}

/// `@deprecated` gives its reason, or the specification's where none is written, on
/// everything it can be applied to.
#[test]
fn deprecation() {
    const DEFAULT: &str = "No longer supported";
    let schema = read(
        r#"
        type Query { a(p: Int @deprecated(reason: "p"), q: Int @deprecated, r: Int): Int @deprecated(reason: "a") b: Int @deprecated c: Int }
        enum E { A @deprecated(reason: "") B @deprecated C @tag }
        input I { a: Int @deprecated(reason: "i") b: Int @deprecated c: Int }
        directive @tag on ENUM_VALUE
        directive @old @deprecated(reason: "d") on FIELD
        directive @older(a: Int @deprecated(reason: "da")) @deprecated on FIELD
        "#,
    );
    #[track_caller]
    fn check(what: &str, deprecation: Option<&str>, is_deprecated: bool, expected: Option<&str>) {
        assert_eq!(deprecation, expected, "{what}");
        assert_eq!(is_deprecated, expected.is_some(), "{what}");
    }
    for (name, expected) in [("a", Some("a")), ("b", Some(DEFAULT)), ("c", None)] {
        let field = ty(&schema, "Query").field(name).unwrap();
        check(name, field.deprecation(), field.is_deprecated(), expected);
    }
    for (name, expected) in [("p", Some("p")), ("q", Some(DEFAULT)), ("r", None)] {
        let argument = field(&schema, "Query.a").argument(name).unwrap();
        check(name, argument.deprecation(), argument.is_deprecated(), expected);
    }
    for (name, expected) in [("A", Some("")), ("B", Some(DEFAULT)), ("C", None)] {
        let value = ty(&schema, "E").value(name).unwrap();
        check(name, value.deprecation(), value.is_deprecated(), expected);
    }
    for (name, expected) in [("a", Some("i")), ("b", Some(DEFAULT)), ("c", None)] {
        let input = ty(&schema, "I").input_field(name).unwrap();
        check(name, input.deprecation(), input.is_deprecated(), expected);
    }
    for (name, expected) in [("old", Some("d")), ("older", Some(DEFAULT)), ("tag", None), ("deprecated", None)] {
        let directive = schema.directive_named(name).unwrap();
        check(name, directive.deprecation(), directive.is_deprecated(), expected);
    }
    let argument = schema.directive_named("older").unwrap().argument("a").unwrap();
    check("an argument of a directive", argument.deprecation(), argument.is_deprecated(), Some("da"));

    // The directive is among those applied, with the arguments that are written.
    assert_eq!(applied(field(&schema, "Query.a").directives()), "@deprecated(reason:\"a\")");
    assert_eq!(applied(field(&schema, "Query.b").directives()), "@deprecated()");
}

/// `@specifiedBy` and `@oneOf` are read as what they say, and stay among the directives that
/// are applied.
#[test]
fn specified_by_and_one_of() {
    let schema = read(
        "type Query { a: Int } scalar Plain scalar Url @specifiedBy(url: \"https://example.com/url\")
         input One @oneOf { a: Int b: String } input All { a: Int b: String }",
    );
    assert_eq!(ty(&schema, "Url").specified_by_url(), Some("https://example.com/url"));
    assert_eq!(applied(ty(&schema, "Url").directives()), "@specifiedBy(url:\"https://example.com/url\")");
    assert_eq!(ty(&schema, "Plain").specified_by_url(), None);
    assert_eq!(ty(&schema, "String").specified_by_url(), None);
    assert!(ty(&schema, "One").is_one_of());
    assert_eq!(applied(ty(&schema, "One").directives()), "@oneOf()");
    assert!(!ty(&schema, "All").is_one_of() && !ty(&schema, "Query").is_one_of());
}

/// An input value is required if it is non-null and has no default.
#[test]
fn required_input_values() {
    let schema = read("type Query { f(a: Int, b: Int!, c: Int = 1, d: Int! = 1, e: [Int!], f: [Int]!, g: Int = null): Int }");
    let required = field(&schema, "Query.f").arguments().iter().filter(|input| input.is_required());
    assert_eq!(words(required.map(InputValueDefinition::name)), "b f");
}

/// A default is kept as a value of the kind it is written as.
#[test]
fn default_values() {
    let expected = [
        ("Any", "null", Value::Null),
        ("Int", "-12", Value::Int("-12".into())),
        ("Float", "1.50e3", Value::Float("1.50e3".into())),
        ("Float", "7", Value::Int("7".into())),
        ("String", r#""a \"b\"""#, Value::String("a \"b\"".into())),
        ("Boolean", "true", Value::Boolean(true)),
        ("E", "RED", Value::Enum("RED".into())),
        ("[Int]", "[1, 2]", Value::List(vec![1.into(), 2.into()])),
        ("[Int]", "[]", Value::List(vec![])),
        ("I", "{b: [1], a: null}", Value::Object(vec![("b".into(), Value::from(vec![1])), ("a".into(), Value::Null)])),
        ("Any", "123456789012345678901234567890", Value::Int("123456789012345678901234567890".into())),
    ];
    let source: String = expected.iter().enumerate().map(|(index, (ty, text, _))| format!("a{index}: {ty} = {text} ")).collect();
    let schema = read(&format!("type Query {{ f({source} none: Int): Int }} scalar Any enum E {{ RED }} input I {{ a: Int b: [Int] }}"));
    let f = field(&schema, "Query.f");
    for (index, (ty, text, value)) in expected.iter().enumerate() {
        let default = f.argument(&format!("a{index}")).unwrap().default_value().unwrap_or_else(|| panic!("no default {text}"));
        assert_eq!(default, value, "{ty} = {text}");
        assert_eq!(&default.to_string(), text);
    }
    assert_eq!(f.argument("none").unwrap().default_value(), None, "no default is not a default of null");
}

// ---------------------------------------------------------------------------------------
// Applied directives
// ---------------------------------------------------------------------------------------

/// A directive can be applied in twelve places of a type system. In each it is read with its
/// arguments as they are written, in the order written.
#[test]
fn applied_directives_in_every_place() {
    // Each place says its own name, so none can be read for another.
    let at = |place: &str| format!("@tag(at: \"{place}\", n: 1) @mark @tag(n: 2, at: \"{place}\")");
    let schema = read(&format!(
        "schema {} {{ query: Query }}
         directive @tag(at: String!, n: Int = 0, unsaid: Int = 9) repeatable on
           SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE
           | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION
         directive @mark on
           SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE
           | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION
         scalar S {}
         type Query {} {{ f(a: Int {}): Int {} }}
         interface N {} {{ f(a: Int {}): Int {} }}
         union U {} = Query
         enum E {} {{ A {} }}
         input I {} {{ a: Int {} }}
         directive @other(a: Int {}) {} on FIELD",
        at("SCHEMA"),
        at("SCALAR"),
        at("OBJECT"),
        at("ARGUMENT_DEFINITION"),
        at("FIELD_DEFINITION"),
        at("INTERFACE"),
        at("an argument of an interface"),
        at("a field of an interface"),
        at("UNION"),
        at("ENUM"),
        at("ENUM_VALUE"),
        at("INPUT_OBJECT"),
        at("INPUT_FIELD_DEFINITION"),
        at("an argument of a directive"),
        at("DIRECTIVE_DEFINITION"),
    ));
    let other = schema.directive_named("other").unwrap();
    let places = [
        ("SCHEMA", schema.directives()),
        ("SCALAR", ty(&schema, "S").directives()),
        ("OBJECT", ty(&schema, "Query").directives()),
        ("ARGUMENT_DEFINITION", field(&schema, "Query.f").argument("a").unwrap().directives()),
        ("FIELD_DEFINITION", field(&schema, "Query.f").directives()),
        ("INTERFACE", ty(&schema, "N").directives()),
        ("an argument of an interface", field(&schema, "N.f").argument("a").unwrap().directives()),
        ("a field of an interface", field(&schema, "N.f").directives()),
        ("UNION", ty(&schema, "U").directives()),
        ("ENUM", ty(&schema, "E").directives()),
        ("ENUM_VALUE", ty(&schema, "E").value("A").unwrap().directives()),
        ("INPUT_OBJECT", ty(&schema, "I").directives()),
        ("INPUT_FIELD_DEFINITION", ty(&schema, "I").input_field("a").unwrap().directives()),
        ("an argument of a directive", other.argument("a").unwrap().directives()),
        ("DIRECTIVE_DEFINITION", other.directives()),
    ];
    for (place, directives) in places {
        assert_eq!(applied(directives), format!("@tag(at:\"{place}\",n:1) @mark() @tag(n:2,at:\"{place}\")"));
        let [first, mark, last] = [0, 1, 2].map(|index| directives.get(index).unwrap());
        assert_eq!(first.definition().id(), schema.directive_named("tag").unwrap().id());
        assert_eq!(first.argument("at"), Some(&Value::from(place)));
        assert_eq!((first.argument("n"), last.argument("n")), (Some(&Value::from(1)), Some(&Value::from(2))));
        assert_eq!(first.argument("unsaid"), None, "a default is not written");
        assert_eq!((first.argument("nothing"), mark.argument("at")), (None, None));
    }
}

// ---------------------------------------------------------------------------------------
// Directive definitions
// ---------------------------------------------------------------------------------------

/// A directive definition has its arguments, says whether it repeats, and allows the
/// locations it lists and no other. They are read in the order of the specification.
#[test]
fn directive_definitions() {
    let schema = read(
        "type Query { a: Int }
         directive @some(b: Int = 2, a: [String!]!) repeatable on OBJECT | QUERY | DIRECTIVE_DEFINITION | FIELD
         directive @plain on VARIABLE_DEFINITION",
    );
    let (some, plain) = (schema.directive_named("some").unwrap(), schema.directive_named("plain").unwrap());
    assert_eq!((some.name(), plain.name()), ("some", "plain"));
    assert_eq!(inputs(&schema, some.arguments()), "b:Int=2 a:[String!]!");
    assert!(plain.arguments().is_empty());
    assert_eq!((some.is_repeatable(), plain.is_repeatable()), (true, false));
    assert_eq!((some.is_built_in(), plain.is_built_in()), (false, false));
    assert_eq!(words(some.locations()), "QUERY FIELD OBJECT DIRECTIVE_DEFINITION");
    assert_eq!(words(plain.locations()), "VARIABLE_DEFINITION");
}

/// Each location alone is allowed where it is listed, and all of them can be listed together.
#[test]
fn every_location() {
    let each: Vec<String> = DirectiveLocation::ALL.iter().map(|location| format!("directive @on_{location} on {location}")).collect();
    let schema = read(&format!("type Query {{ a: Int }} directive @all on {} {}", words(DirectiveLocation::ALL).replace(' ', " | "), each.join(" ")));
    assert_eq!(words(schema.directive_named("all").unwrap().locations()), words(DirectiveLocation::ALL));
    for &listed in DirectiveLocation::ALL {
        let directive = schema.directive_named(&format!("on_{listed}")).unwrap();
        assert_eq!(directive.locations().collect::<Vec<_>>(), [listed]);
        for &location in DirectiveLocation::ALL {
            assert_eq!(directive.allows(location), location == listed, "{location} for a directive on {listed}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// The schema itself
// ---------------------------------------------------------------------------------------

/// Without a `schema` definition the types with the default names are the roots. With one,
/// only those it lists are.
#[test]
fn root_types() {
    const TYPES: &str = "type Query { a: Int } type Mutation { a: Int } type Subscription { a: Int } type Other { a: Int }";
    let operations = [OperationType::Query, OperationType::Mutation, OperationType::Subscription];
    let expected = [
        ("type Query { a: Int }", ["Query", "", ""]),
        ("type Query { a: Int } type Mutation { a: Int }", ["Query", "Mutation", ""]),
        ("type Query { a: Int } type Subscription { a: Int }", ["Query", "", "Subscription"]),
        (TYPES, ["Query", "Mutation", "Subscription"]),
        (&format!("schema {{ query: Query }} {TYPES}"), ["Query", "", ""]),
        (&format!("schema {{ query: Other }} {TYPES}"), ["Other", "", ""]),
        (&format!("schema {{ subscription: Mutation query: Other }} {TYPES}"), ["Other", "", "Mutation"]),
        (&format!("schema {{ mutation: Query subscription: Other query: Mutation }} {TYPES}"), ["Mutation", "Query", "Other"]),
    ];
    for (source, roots) in expected {
        let schema = read(source);
        let found = operations.map(|operation| schema.root(operation).map_or("", TypeDefinition::name));
        assert_eq!(found, roots, "{source}");
        assert_eq!(schema.query_type().name(), roots[0], "{source}");
        assert_eq!(schema.description(), None);
        assert!(schema.directives().is_empty());
    }
}

/// The schema has a description and directives of its own.
#[test]
fn the_schema_itself() {
    let schema = read(
        "directive @a(x: Int) on SCHEMA directive @b on SCHEMA
         \"\"\"What it is for.\"\"\" schema @b @a(x: 3) { query: Query } type Query { a: Int }",
    );
    assert_eq!(schema.description(), Some("What it is for."));
    assert_eq!(applied(schema.directives()), "@b() @a(x:3)");
}

// ---------------------------------------------------------------------------------------
// What every schema has
// ---------------------------------------------------------------------------------------

/// The five scalars have the numbers of the constants, and are plain.
#[test]
fn the_built_in_scalars() {
    let schema = read("type Query { a: Int }");
    let expected =
        [(TypeId::STRING, "String"), (TypeId::INT, "Int"), (TypeId::FLOAT, "Float"), (TypeId::BOOLEAN, "Boolean"), (TypeId::ID, "ID")];
    for (id, name) in expected {
        let scalar = schema.type_definition(id);
        assert_eq!((scalar.name(), scalar.kind(), scalar.is_built_in()), (name, TypeKind::Scalar, true));
        assert_eq!(ty(&schema, name).id(), id);
        assert!(scalar.directives().is_empty());
    }
    let built_in = schema.types().iter().filter(|ty| ty.is_built_in());
    assert_eq!(built_in.count(), 5 + 8, "the scalars and the introspection types, and no more");
    assert_eq!(schema.types().len(), 5 + 8 + 1);
}

/// The five directives have the numbers of the constants, and the arguments and locations of
/// the specification's Appendix D.
#[test]
fn the_built_in_directives() {
    let schema = read("type Query { a: Int }");
    let selections = "FIELD FRAGMENT_SPREAD INLINE_FRAGMENT";
    let deprecable = "FIELD_DEFINITION ARGUMENT_DEFINITION ENUM_VALUE INPUT_FIELD_DEFINITION DIRECTIVE_DEFINITION";
    let expected = [
        (DirectiveId::INCLUDE, "include", "if:Boolean!", selections),
        (DirectiveId::SKIP, "skip", "if:Boolean!", selections),
        (DirectiveId::DEPRECATED, "deprecated", "reason:String!=\"No longer supported\"", deprecable),
        (DirectiveId::SPECIFIED_BY, "specifiedBy", "url:String!", "SCALAR"),
        (DirectiveId::ONE_OF, "oneOf", "", "INPUT_OBJECT"),
    ];
    assert_eq!(schema.directive_definitions().len(), expected.len());
    for (id, name, arguments, locations) in expected {
        let directive = schema.directive_definition(id);
        assert_eq!((directive.name(), directive.id()), (name, id));
        assert_eq!(schema.directive_named(name).unwrap().id(), id);
        assert_eq!(inputs(&schema, directive.arguments()), arguments, "@{name}");
        assert_eq!(words(directive.locations()), locations, "@{name}");
        assert!(directive.is_built_in() && !directive.is_repeatable(), "@{name}");
        assert!(directive.directives().is_empty() && !directive.is_deprecated(), "@{name}");
    }
}

/// The types of introspection have the fields and values of the specification's Appendix D.
#[test]
fn the_introspection_types() {
    let schema = read("type Query { a: Int }");
    let objects = [
        (
            "__Schema",
            "description:String types:[__Type!]! queryType:__Type! mutationType:__Type subscriptionType:__Type \
             directives(includeDeprecated:Boolean!=false):[__Directive!]!",
        ),
        (
            "__Type",
            "kind:__TypeKind! name:String description:String specifiedByURL:String \
             fields(includeDeprecated:Boolean!=false):[__Field!] interfaces:[__Type!] possibleTypes:[__Type!] \
             enumValues(includeDeprecated:Boolean!=false):[__EnumValue!] inputFields(includeDeprecated:Boolean!=false):[__InputValue!] \
             ofType:__Type isOneOf:Boolean",
        ),
        (
            "__Field",
            "name:String! description:String args(includeDeprecated:Boolean!=false):[__InputValue!]! type:__Type! \
             isDeprecated:Boolean! deprecationReason:String",
        ),
        (
            "__InputValue",
            "name:String! description:String type:__Type! defaultValue:String isDeprecated:Boolean! deprecationReason:String",
        ),
        ("__EnumValue", "name:String! description:String isDeprecated:Boolean! deprecationReason:String"),
        (
            "__Directive",
            "name:String! description:String isRepeatable:Boolean! locations:[__DirectiveLocation!]! \
             args(includeDeprecated:Boolean!=false):[__InputValue!]! isDeprecated:Boolean! deprecationReason:String",
        ),
    ];
    for (name, expected) in objects {
        let ty = ty(&schema, name);
        assert_eq!((ty.kind(), ty.is_built_in()), (TypeKind::Object, true), "{name}");
        assert_eq!(fields(&schema, ty), expected, "{name}");
    }
    let enums = [
        ("__TypeKind", "SCALAR OBJECT INTERFACE UNION ENUM INPUT_OBJECT LIST NON_NULL".to_owned()),
        // The locations of introspection are those a directive can have.
        ("__DirectiveLocation", words(DirectiveLocation::ALL)),
    ];
    for (name, expected) in enums {
        let ty = ty(&schema, name);
        assert_eq!((ty.kind(), ty.is_built_in()), (TypeKind::Enum, true), "{name}");
        assert_eq!(words(ty.values().iter().map(EnumValueDefinition::name)), expected, "{name}");
    }
}

// ---------------------------------------------------------------------------------------
// Meta-fields
// ---------------------------------------------------------------------------------------

const META_FIELDS: [(MetaField, &str); 3] = [(MetaField::Typename, "__typename"), (MetaField::Schema, "__schema"), (MetaField::Type, "__type")];

/// The meta-fields have the types and the argument the specification gives, and are read as
/// any field is.
#[test]
fn meta_fields() {
    let schema = read(&format!("schema {{ query: User }} {KINDS}"));
    let expected = [("String!", ""), ("__Schema!", ""), ("__Type", "name:String!")];
    for ((meta, name), (ty, arguments)) in META_FIELDS.into_iter().zip(expected) {
        let field = schema.meta_field(meta);
        assert_eq!((field.name(), schema.written(field.ty()).to_string().as_str()), (name, ty));
        assert_eq!(inputs(&schema, field.arguments()), arguments, "{name}");
        assert!(field.is_meta(), "{name}");
        assert_eq!(field.parent().name(), "User", "{name} belongs to the query type");
        assert!(field.directives().is_empty() && !field.is_deprecated() && field.description().is_none(), "{name}");
        assert_eq!((schema.field(field.id()).id(), schema.field(field.id()).name()), (field.id(), name));
        assert!(schema.field(field.id()).is_meta(), "{name}");
    }
    let argument = schema.meta_field(MetaField::Type).argument("name").unwrap();
    assert!(argument.is_required());
    assert_eq!(schema.input_value(argument.id()).name(), "name");
    assert!(schema.meta_field(MetaField::Typename).argument("name").is_none());
}

/// No type lists a meta-field or finds it by name, and none is printed. Their numbers follow
/// those of every type's fields.
#[test]
fn meta_fields_are_of_no_type() {
    let schema = read(KINDS);
    let mut count = 0;
    for ty in schema.types() {
        for field in ty.fields() {
            assert!(!field.is_meta() && !field.name().starts_with("__"), "{field:?} of {}", ty.name());
            count += 1;
        }
        for (_, name) in META_FIELDS {
            assert!(ty.field(name).is_none(), "{name} of {}", ty.name());
        }
    }
    let ids = META_FIELDS.map(|(meta, _)| schema.meta_field(meta).id().index());
    assert_eq!(ids, [count, count + 1, count + 2]);
    assert!(!schema.to_string().contains("__"), "{schema}");
}

/// A selection finds a type's own fields, `__typename` in any object, interface or union, and
/// `__schema` and `__type` in the query type alone.
#[test]
fn what_a_selection_finds() {
    // The query type is not the one named `Query`, and there is another root type.
    let schema = read(&format!("schema {{ query: User mutation: Stray }} {KINDS}"));
    for ty in schema.types() {
        let composite = matches!(ty.kind(), TypeKind::Object | TypeKind::Interface | TypeKind::Union);
        for (meta, name) in META_FIELDS {
            let selected = if meta == MetaField::Typename { composite } else { ty.name() == "User" };
            let expected = selected.then(|| schema.meta_field(meta).id());
            assert_eq!(ty.selects(name).map(FieldDefinition::id), expected, "{name} in {}", ty.name());
        }
        for field in ty.fields() {
            assert_eq!(ty.selects(field.name()).map(FieldDefinition::id), Some(field.id()), "{field:?} in {}", ty.name());
        }
        for name in ["__Schema", "__types", "_typename", "typename", "RED", "text", ""] {
            assert!(ty.selects(name).is_none(), "{name:?} in {}", ty.name());
        }
    }
    assert!(ty(&schema, "Node").selects("name").is_none(), "a field of another type");
}

// ---------------------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------------------

/// A value of the source text converts by its kind and is written back as the literal that
/// says it.
#[test]
fn values_of_source_text() {
    let object = |fields: Vec<(&str, Value)>| Value::Object(fields.into_iter().map(|(name, value)| (name.into(), value)).collect());
    let expected = [
        ("null", Value::Null, "null"),
        ("0", Value::Int("0".into()), "0"),
        ("-5", Value::from(-5), "-5"),
        ("6.0221413e23", Value::Float("6.0221413e23".into()), "6.0221413e23"),
        ("true", Value::Boolean(true), "true"),
        ("false", Value::Boolean(false), "false"),
        ("RED", Value::enumeration("RED"), "RED"),
        (r#""""#, Value::from(""), r#""""#),
        (r#""a\u0041\n""#, Value::from("aA\n"), r#""aA\n""#),
        ("\"\"\"\n  one\n    two\n\"\"\"", Value::from("one\n  two"), r#""one\n  two""#),
        ("[]", Value::List(vec![]), "[]"),
        ("[1 [RED, null] {}]", Value::List(vec![1.into(), Value::List(vec![Value::enumeration("RED"), Value::Null]), object(vec![])]), "[1, [RED, null], {}]"),
        (
            "{b: {c: [\"x\"]} a: 1.5}",
            object(vec![("b", object(vec![("c", Value::from(vec!["x"]))])), ("a", Value::Float("1.5".into()))]),
            "{b: {c: [\"x\"]}, a: 1.5}",
        ),
    ];
    for (text, value, written) in expected {
        assert_eq!(value_of(text), Some(value.clone()), "{text}");
        assert_eq!(value.to_string(), written, "{text}");
    }
}

/// A value with a variable anywhere in it is not a constant.
#[test]
fn a_variable_is_not_a_constant() {
    for text in ["$v", "[1, $v]", "{a: 1, b: $v}", "[{a: [$v]}]"] {
        assert_eq!(value_of(text), None, "{text}");
    }
}

/// Strings that need escapes are written with them, and read back as they were.
#[test]
fn strings_with_escapes() {
    let expected = [
        ("plain é 🦀", "\"plain é 🦀\""),
        ("a \"b\"", r#""a \"b\"""#),
        ("back\\slash", r#""back\\slash""#),
        ("line\nfeed\ttab\rreturn", r#""line\nfeed\ttab\rreturn""#),
        ("$v {x} # not a comment", "\"$v {x} # not a comment\""),
    ];
    for (text, written) in expected {
        let value = Value::from(text);
        assert_eq!(value.to_string(), written);
        assert_eq!(value_of(written), Some(value));
    }
    // How a control character is escaped is not fixed here, but it is, and reads back.
    let control = Value::from("\u{0}\u{1b}\u{7f}");
    assert!(!control.to_string().chars().any(|c| c.is_ascii_control() && c != '\u{7f}'));
    assert_eq!(value_of(&control.to_string()), Some(control));
}

/// What converts into a value, and the value it becomes.
#[test]
fn conversions_into_values() {
    let expected = [
        (Value::from(true), Value::Boolean(true)),
        (Value::from(i32::MIN), Value::Int("-2147483648".into())),
        (Value::from(i64::MAX), Value::Int("9223372036854775807".into())),
        (Value::from(1.0), Value::Float("1.0".into())),
        (Value::from(1.5), Value::Float("1.5".into())),
        (Value::from(1e300), Value::Float("1e300".into())),
        (Value::from(vec![0.5, 2.0]), Value::List(vec![Value::Float("0.5".into()), Value::Float("2.0".into())])),
        (Value::from("RED"), Value::String("RED".into())),
        (Value::from(String::from("s")), Value::String("s".into())),
        (Value::from(vec![true, false]), Value::List(vec![Value::Boolean(true), Value::Boolean(false)])),
        (Value::from(vec![vec![1], vec![]]), Value::List(vec![Value::List(vec![Value::Int("1".into())]), Value::List(vec![])])),
        (Value::from(Some("x")), Value::String("x".into())),
        (Value::from(None::<i32>), Value::Null),
        (Value::from(vec![Some(1), None]), Value::List(vec![Value::Int("1".into()), Value::Null])),
        (Value::enumeration("RED"), Value::Enum("RED".into())),
    ];
    for (value, same) in expected {
        assert_eq!(value, same);
    }
    assert_ne!(Value::from("RED"), Value::enumeration("RED"));
    assert_eq!(HashSet::from([Value::from(1), Value::from(1i64), Value::from("1")]).len(), 2);
}

/// Every finite number is written as a literal that reads back as the same number, and as a
/// number with a fraction or an exponent, not as an integer.
#[test]
fn floats_read_back() {
    let numbers = [0.0, -0.0, 1.0, -2.5, 0.1, 1e15, 1e16, 1e17, 1e-5, 1e-7, 1e300, f64::MAX, f64::MIN, f64::MIN_POSITIVE, f64::EPSILON, 5e-324];
    for number in numbers {
        let value = Value::from(number);
        assert_eq!(value_of(&value.to_string()), Some(value.clone()), "{number:?}");
        let Value::Float(text) = &value else { panic!("{number:?} is {value:?}") };
        assert_eq!(text.parse::<f64>().unwrap().to_bits(), number.to_bits(), "{number:?}");
    }
}

/// A value may nest as deep as the constant says, and no deeper.
#[test]
fn the_deepest_value() {
    assert_eq!(Value::MAX_DEPTH, 128);
    let list = |value: Value| Value::List(vec![value]);
    let object = |value: Value| Value::Object(vec![("a".into(), value)]);
    // Lists and objects in turn, `depth` of them.
    let nested = |depth: usize| (0..depth).fold(Value::from(1), |value, level| if level % 2 == 0 { list(value) } else { object(value) });
    let build = |depth: usize| {
        let mut builder = Schema::builder();
        let any = builder.define(TypeKind::Scalar, "Any").id();
        let mut query = builder.define(TypeKind::Object, "Query");
        query.field("f", TypeRef::new(any)).argument("a", TypeRef::new(any)).default_value(nested(depth));
        builder.build()
    };
    let schema = build(Value::MAX_DEPTH).unwrap();
    assert_eq!(field(&schema, "Query.f").argument("a").unwrap().default_value(), Some(&nested(Value::MAX_DEPTH)));
    let errors = build(Value::MAX_DEPTH + 1).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message().contains("`Query.f(a:)`"), "{errors}");
}
