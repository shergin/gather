//! The rules for a document and its operations: only operations and fragments stand in it, the
//! schema has a type for each kind of operation to start at, names are unique, an operation
//! without a name is alone, and a subscription has one root field. Also which operation a
//! request gets.
//!
//! The examples are those of the specification, with its types.

use gather_plan::{Budget, Error, ErrorList, OperationSet};
use gather_schema::Schema;
use gather_syntax::{Document, Location, OperationType};

/// The types of the specification's examples, and what else the cases here need.
const SCHEMA: &str = "
type Query {
  dog: Dog
  findDog(searchBy: FindDogInput): Dog
  human: Human
  pet: Pet
  catOrDog: CatOrDog
}
type Mutation { addPet(pet: PetInput!): Pet addPets(pets: [PetInput!]!): [Pet] }
enum DogCommand { SIT DOWN HEEL }
type Dog implements Pet {
  name: String!
  nickname: String
  barkVolume: Int
  doesKnowCommand(dogCommand: DogCommand!): Boolean!
  isHouseTrained(atOtherHomes: Boolean): Boolean!
  owner: Human
}
interface Sentient { name: String! }
interface Pet { name: String! }
type Alien implements Sentient { name: String! homePlanet: String }
type Human implements Sentient { name: String! pets: [Pet!] }
enum CatCommand { JUMP }
type Cat implements Pet {
  name: String!
  nickname: String
  doesKnowCommand(catCommand: CatCommand!): Boolean!
  meowVolume: Int
}
union CatOrDog = Cat | Dog
union DogOrHuman = Dog | Human
union HumanOrAlien = Human | Alien
input FindDogInput { name: String owner: String }
input CatInput { name: String! nickname: String meowVolume: Int }
input DogInput { name: String! nickname: String barkVolume: Int }
input PetInput @oneOf { cat: CatInput dog: DogInput }
type Subscription { newMessage: Message disallowedSecondRootField: Boolean }
type Message { body: String sender: String }
";

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source` without its marks, and the start and end of each marked part, in the order they
/// start. A part stands between `‹` and `›`, and parts may be in one another.
fn unmarked(marked: &str) -> (String, Vec<(usize, usize)>) {
    let (mut source, mut marks, mut open) = (String::new(), Vec::new(), Vec::new());
    for character in marked.chars() {
        match character {
            '‹' => {
                open.push(marks.len());
                marks.push((source.len(), 0));
            }
            '›' => marks[open.pop().expect("a mark that opens")].1 = source.len(),
            _ => source.push(character),
        }
    }
    assert!(open.is_empty(), "a mark that closes is missing: {marked}");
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

/// What binding `document` to `schema` gives. Both have to be texts that parse.
#[track_caller]
fn bind(schema: &str, document: &str) -> Result<OperationSet, ErrorList> {
    let schema: Schema = schema.parse().unwrap_or_else(|errors| panic!("{schema}\nis no schema:\n{errors}"));
    let document: Document = document.parse().unwrap_or_else(|error| panic!("{document}\ndoes not parse: {error}"));
    OperationSet::bind(&schema, &document, Budget::UNLIMITED)
}

/// The document is valid for `schema`.
#[track_caller]
fn binds_to(schema: &str, document: &str) -> OperationSet {
    bind(schema, document).unwrap_or_else(|errors| panic!("{document}\nis refused:\n{errors}"))
}

/// The document is refused with as many errors as are expected and no more. Each is expected
/// in the order of the text: what the error is about stands between `‹` and `›`, and its
/// message has the parts that are given.
#[track_caller]
fn refused_by(schema: &str, marked: &str, expected: &[&str]) {
    let (source, marks) = unmarked(marked);
    assert_eq!(marks.len(), expected.len(), "one mark for each error: {marked}");
    let Err(errors) = bind(schema, &source) else { panic!("{source}\nbinds, without {expected:?}") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for (&(start, end), expected) in marks.iter().zip(expected) {
        let at = |error: &Error| error.span().is_some_and(|span| (span.start as usize, span.end as usize) == (start, end));
        let Some(found) = left.iter().position(|error| at(error) && says(error.message(), expected)) else {
            panic!("{source}\nhas no error at bytes {start}..{end}, `{}`, that says {expected:?}:\n{errors}", &source[start..end])
        };
        let error = left.remove(found);
        let before = &source[..start];
        let line = before.matches('\n').count() as u32 + 1;
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
        assert_eq!(error.location(), Some(Location { line, column }), "{source}\n{error}");
    }
    assert!(left.is_empty(), "{source}\nhas more errors than expected: {left:#?}");
}

/// The document is valid for [`SCHEMA`].
#[track_caller]
fn binds(document: &str) -> OperationSet {
    binds_to(SCHEMA, document)
}

/// The document is refused for [`SCHEMA`], as [`refused_by`] has it.
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    refused_by(SCHEMA, marked, expected);
}

// ---------------------------------------------------------------------------------------
// Executable definitions
// ---------------------------------------------------------------------------------------

/// The specification's example: a type is extended in the document that selects the field it
/// adds. The extension is refused, and adds nothing to the schema.
#[test]
fn an_extension_adds_nothing_to_the_schema() {
    refused(
        "query getDogName {
  dog {
    name
    ‹color›
  }
}

‹extend type Dog {
  color: String
}›",
        &["type `Dog` has no field `color`", "definition of a type system"],
    );
}

/// Every definition and every extension of a type system is refused, whatever it defines,
/// and wherever in the document it stands.
#[test]
fn definitions_of_a_type_system() {
    let definitions = [
        "schema { query: Query }",
        "scalar S",
        "type T { a: Int }",
        "interface I { a: Int }",
        "union U = Dog",
        "enum E { A }",
        "input N { a: Int }",
        "directive @d on FIELD",
        "extend schema { mutation: Mutation }",
        "extend schema @deprecated",
        "extend scalar S @deprecated",
        "extend type Dog { a: Int }",
        "extend interface Pet { a: Int }",
        "extend union CatOrDog = Human",
        "extend enum DogCommand { ROLL }",
        "extend input DogInput { a: Int }",
        "extend directive @skip @deprecated",
        "\"Described.\" type T { a: Int }",
    ];
    for definition in definitions {
        refused(&format!("‹{definition}› query {{ dog {{ name }} }}"), &["definition of a type system"]);
        refused(&format!("{{ dog {{ name }} }}\n\n‹{definition}›"), &["definition of a type system"]);
    }
}

/// Each definition of a type system is an error of its own, also where the document has no
/// operation at all.
#[test]
fn each_definition_is_refused() {
    refused("‹scalar A› { dog { name } } ‹scalar B› ‹scalar A›", &["type system", "type system", "type system"]);
    refused("‹type Query { a: Int }›", &["type system"]);
}

/// A type that the document defines is not a type of the schema.
#[test]
fn a_defined_type_is_not_there() {
    refused("‹type T { a: Int }› { dog { ... on ‹T› { a } } }", &["type system", "type `T` is not defined"]);
}

// ---------------------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------------------

/// An operation has to be of a kind that the schema has a root type for. Nothing is said of
/// the fields of one that is not.
#[test]
fn operation_type_existence() {
    let hello = "type Query { hello: String }";
    binds_to(hello, "query helloQuery { hello }");
    refused_by(hello, "‹mutation goodbyeMutation {\n  goodbye\n}›", &["no mutation type"]);
    refused_by(hello, "‹subscription { goodbye { a } b }›", &["no subscription type"]);
    refused_by(hello, "query A { hello }\n‹mutation B { a }›\n‹subscription C { a }›", &["no mutation type", "no subscription type"]);
}

/// The root types are the ones the schema says, whatever their names, and each operation
/// starts at the one of its kind.
#[test]
fn operations_start_at_the_root_of_their_kind() {
    let types = "type Q { q: Int } type M { m: Int } type S { s: Int }";
    let all = format!("schema {{ query: Q mutation: M subscription: S }} {types}");
    let set = binds_to(&all, "query A { q } mutation B { m } subscription C { s }");
    let kinds: Vec<OperationType> = set.operations().map(|operation| operation.operation_type()).collect();
    assert_eq!(kinds, [OperationType::Query, OperationType::Mutation, OperationType::Subscription]);
    let schema: Schema = all.parse().unwrap();
    let roots: Vec<&str> = set.operations().map(|operation| schema.type_definition(operation.root_type()).name()).collect();
    assert_eq!(roots, ["Q", "M", "S"]);
    refused_by(
        &all,
        "query A { ‹m› } mutation B { ‹s› } subscription C { ... on S { ‹q› } }",
        &["type `Q` has no field `m`", "type `M` has no field `s`", "type `S` has no field `q`"],
    );
    // A type with the default name is no root type where the schema says others.
    let said = "schema { query: Query } type Query { a: Int } type Mutation { a: Int }";
    refused_by(said, "‹mutation { a }›", &["no mutation type"]);
}

/// Where an operation has no root type, the fragments it spreads and the variables it uses
/// still count as used, and one it does not use does not.
#[test]
fn an_operation_without_a_root_type_is_one_error() {
    let hello = "type Query { hello: String }";
    refused_by(
        hello,
        "‹mutation ($a: Int, $b: Int, $c: [Int], $‹d›: Int) {
            x(a: $a) @skip(if: $b) { ... { y(l: [{ c: $c }]) ...F } }
        }›
        fragment F on Query { hello }",
        &["no mutation type", "variable `$d` is never used"],
    );
}

/// What stands in a fragment with a type of its own is checked against that type, though the
/// operation around it has no root type.
#[test]
fn fragments_in_an_operation_without_a_root_type_are_checked() {
    refused_by(
        "type Query { hello: String }",
        "‹mutation { a ... on Query { hello ‹y› } ... on ‹Nothing› { z } ...‹F› }›",
        &["no mutation type", "type `Query` has no field `y`", "type `Nothing` is not defined", "fragment `F` is not defined"],
    );
}

/// Names of operations are unique, whatever kind the operations are of.
#[test]
fn operation_names_are_unique() {
    let set = binds("query getDogName { dog { name } } query getOwnerName { dog { owner { name } } }");
    let names: Vec<Option<&str>> = set.operations().map(|operation| operation.name()).collect();
    assert_eq!(names, [Some("getDogName"), Some("getOwnerName")]);
    refused("query getName { dog { name } }\nquery ‹getName› { dog { owner { name } } }", &["operation `getName` is defined twice"]);
    refused(
        "query dogOperation {\n  dog {\n    name\n  }\n}\n\nmutation ‹dogOperation› {\n  ‹mutateDog› {\n    id\n  }\n}",
        &["operation `dogOperation` is defined twice", "type `Mutation` has no field `mutateDog`"],
    );
    // Each one after the first is an error, and what it selects is checked all the same.
    refused(
        "query A { dog { name } } query ‹A› { dog { ‹nope› } } query B { dog { name } } query ‹A› { dog { name } }",
        &["`A` is defined twice", "no field `nope`", "`A` is defined twice"],
    );
}

/// Names are told apart by their case, and an operation may share its name with a fragment
/// or with a type.
#[test]
fn operation_names_that_are_not_the_same() {
    binds("query a { dog { name } } query A { dog { name } }");
    binds("query F { dog { ...F } } query Dog { dog { ...F } } fragment F on Dog { name }");
}

/// An operation without a name is the only one of its document.
#[test]
fn the_lone_anonymous_operation() {
    binds("{ dog { name } }");
    binds("query { dog { name } }");
    binds("{ dog { ...F } } fragment F on Dog { name }");
    let alone = "only operation of its document";
    refused("‹{\n  dog {\n    name\n  }\n}›\n\nquery getName {\n  dog {\n    owner {\n      name\n    }\n  }\n}", &[alone]);
    refused("query getName { dog { name } } ‹{ dog { name } }›", &[alone]);
    refused("‹{ dog { name } }› ‹query { dog { name } }› ‹mutation { addPets(pets: []) { name } }›", &[alone, alone, alone]);
}

// ---------------------------------------------------------------------------------------
// Subscriptions
// ---------------------------------------------------------------------------------------

/// A subscription with one root field binds, the field written in the operation or in a
/// fragment.
#[test]
fn a_subscription_has_one_root_field() {
    binds("subscription sub { newMessage { body sender } }");
    binds("subscription sub { ...newMessageFields } fragment newMessageFields on Subscription { newMessage { body sender } }");
    binds("subscription sub { ... { ... on Subscription { newMessage { body } } } }");
    binds("subscription sub { ...A } fragment A on Subscription { ...B } fragment B on Subscription { alias: newMessage { body } }");
    // Several subscriptions in a document may each have another field.
    binds("subscription A { newMessage { body } } subscription B { disallowedSecondRootField } query C { dog { name nickname } }");
}

/// A subscription with several root fields is refused, wherever they are written, and the
/// error is about the subscription.
#[test]
fn a_subscription_with_several_root_fields() {
    refused(
        "‹subscription sub {\n  newMessage {\n    body\n    sender\n  }\n  disallowedSecondRootField\n}›",
        &["subscription selects exactly one field…2"],
    );
    refused(
        "‹subscription sub {\n  ...multipleSubscriptions\n}›\n
fragment multipleSubscriptions on Subscription { newMessage { body sender } disallowedSecondRootField }",
        &["exactly one field…2"],
    );
    refused("‹subscription { newMessage { body } ... { disallowedSecondRootField } }›", &["exactly one field…2"]);
    refused(
        "‹subscription { ...A ...B }› fragment A on Subscription { a: newMessage { body } }
        fragment B on Subscription { ... on Subscription { b: newMessage { body } ...C } } fragment C on Subscription { c: newMessage { body } }",
        &["exactly one field…3"],
    );
    // Each subscription is counted by itself, though they share the fragment.
    refused(
        "‹subscription A { ...F ...G }› subscription B { ...F } ‹subscription C { ...G ...F }›
        fragment F on Subscription { newMessage { body } } fragment G on Subscription { disallowedSecondRootField }",
        &["exactly one field…2", "exactly one field…2"],
    );
}

/// Fields are counted by the key they have in the response: one key several times is one
/// field, and one field under two keys is two.
#[test]
fn root_fields_are_counted_by_key() {
    binds("subscription { newMessage { body } newMessage { sender } }");
    binds("subscription { a: newMessage { body } ...F ... { a: newMessage { body } } ...F } fragment F on Subscription { a: newMessage { sender } }");
    refused("‹subscription { newMessage { body } other: newMessage { body } }›", &["exactly one field…2"]);
}

/// A subscription that selects nothing has no root field, and is refused.
#[test]
fn a_subscription_that_selects_nothing() {
    refused("‹subscription {}›", &["exactly one field…0"]);
    refused("‹subscription { ... {} ...F }› fragment F on Subscription {}", &["exactly one field…0"]);
}

/// Only the root is counted: below it a subscription selects what it likes, and so do
/// queries and mutations at their root.
#[test]
fn only_the_root_of_a_subscription_is_counted() {
    binds(
        "subscription ($b: Boolean!) { newMessage { __typename body @skip(if: $b) ... @include(if: $b) { sender } ...F @skip(if: $b) } } fragment F on Message { sender }",
    );
    binds("query ($b: Boolean!) { __typename dog @skip(if: $b) { name } pet { name } }");
    binds("mutation ($b: Boolean!) { __typename addPets(pets: []) @include(if: $b) { name } }");
}

/// A fragment on an interface or a union that the subscription type is of counts, with the
/// fields that are selected in it.
#[test]
fn root_fields_in_a_fragment_on_an_abstract_type() {
    let schema = "type Query { q: Int } interface Feed { a: Int b: Int } interface Other { a: Int }
        type Subscription implements Feed { a: Int b: Int } type News implements Feed & Other { a: Int b: Int } union Any = Subscription | News";
    binds_to(schema, "subscription { ... on Feed { a } }");
    binds_to(schema, "subscription { ... on Any { ... on Feed { a } } a }");
    refused_by(schema, "‹subscription { ... on Feed { a } b }›", &["exactly one field…2"]);
    refused_by(schema, "‹subscription { ... on Any { ... on Subscription { a b } } }›", &["exactly one field…2"]);
    // What a fragment on another type selects is not selected here: neither its fields count,
    // nor what is conditional in it.
    binds_to(schema, "subscription { ... on Feed { ... on News { b } a } }");
    binds_to(
        schema,
        "subscription { ... on Feed { ...N ... on Other { x: a @skip(if: true) } a } } fragment N on News { b @include(if: true) y: b }",
    );
    refused_by(schema, "‹subscription { ... on Feed { ... on News { a } } }›", &["exactly one field…0"]);
}

/// The one root field is not one of introspection, under whatever alias and in whatever
/// fragment.
#[test]
fn a_subscription_to_introspection() {
    let introspection = "introspection at its root";
    refused("subscription sub {\n  ‹__typename›\n}", &[introspection]);
    refused("subscription { ‹newMessage: __typename› }", &[introspection]);
    refused("subscription { ...F } fragment F on Subscription { ... { ‹__typename› } }", &[introspection]);
    refused("‹subscription { __typename newMessage { body } }›", &["exactly one field…2"]);
}

/// `@skip` and `@include` cannot be at the root of a subscription, not even with a constant.
/// Each selection that has one is an error, beside what else is wrong.
#[test]
fn no_condition_at_the_root_of_a_subscription() {
    let conditional = "`@skip` and `@include` cannot";
    refused(
        "‹subscription requiredRuntimeValidation($bool: Boolean!) {
  ‹newMessage @include(if: $bool) {
    body
    sender
  }›
  ‹disallowedSecondRootField @skip(if: $bool)›
}›",
        &["exactly one field…2", conditional, conditional],
    );
    for directive in ["@skip(if: false)", "@include(if: true)", "@skip(if: $b)", "@include(if: $b)", "@skip(if: $b) @include(if: $b)"] {
        let define = if directive.contains("$b") { "($b: Boolean!)" } else { "" };
        refused(&format!("subscription {define} {{ ‹newMessage {directive} {{ body }}› }}"), &[conditional]);
        refused(&format!("subscription {define} {{ ‹... {directive} {{ newMessage {{ body }} }}› }}"), &[conditional]);
        refused(&format!("subscription {define} {{ ‹... on Subscription {directive} {{ newMessage {{ body }} }}› }}"), &[conditional]);
        let fragment = "fragment F on Subscription { newMessage { body } }";
        refused(&format!("subscription {define} {{ ‹...F {directive}› }} {fragment}"), &[conditional]);
        refused(&format!("subscription {define} {{ ...F }} fragment F on Subscription {{ ‹newMessage {directive} {{ body }}› }}"), &[conditional]);
        refused(
            &format!(
                "subscription {define} {{ ... {{ ...F }} }} fragment F on Subscription {{ ‹...G {directive}› }} fragment G on Subscription {{ newMessage {{ body }} }}"
            ),
            &[conditional],
        );
    }
}

/// A condition in a fragment that the root spreads several times is one error for the
/// subscription.
#[test]
fn a_condition_in_a_fragment_is_reported_once() {
    refused(
        "subscription { ...F ...F ... { ...F } } fragment F on Subscription { ‹newMessage @skip(if: true) { body }› }",
        &["`@skip` and `@include` cannot"],
    );
}

/// Another directive at the root of a subscription is no condition.
#[test]
fn other_directives_at_the_root_of_a_subscription() {
    let schema = "directive @mark on FIELD | INLINE_FRAGMENT type Query { q: Int } type Subscription { s: Int }";
    binds_to(schema, "subscription { ... @mark { s @mark } }");
}

/// A root field that is wrong in itself is one error: the subscription still selects it, and
/// is not said to select nothing.
#[test]
fn a_wrong_root_field_is_still_one_field() {
    refused("subscription { ‹nope› }", &["type `Subscription` has no field `nope`"]);
    refused("subscription { ‹newMessage› }", &["say which of its fields"]);
    refused("subscription { ‹disallowedSecondRootField› { a } }", &["no fields to select"]);
}

/// A root field that is wrong in itself counts beside another one.
#[test]
fn a_wrong_root_field_counts_beside_another() {
    refused("‹subscription { newMessage { body } ‹nope› }›", &["exactly one field…2", "no field `nope`"]);
}

/// A root field is counted by its key also where it is wrong, and where it is in a fragment on
/// a type that does not exist.
#[test]
fn wrong_root_fields_are_counted_by_key() {
    refused("subscription { ‹nope› ‹nope› }", &["no field `nope`", "no field `nope`"]);
    refused("subscription { newMessage { body } newMessage: ‹nope› }", &["no field `nope`"]);
    refused("‹subscription { a: ‹nope› b: ‹nope› }›", &["exactly one field…2", "no field `nope`", "no field `nope`"]);
    refused("subscription { newMessage(‹a›: 1) { ‹b› } }", &["no argument `a`", "type `Message` has no field `b`"]);
    refused("subscription { ... on ‹Nothing› { newMessage { body } } }", &["type `Nothing` is not defined"]);
    refused("subscription { ...F } fragment F on ‹Nothing› { newMessage { body } }", &["type `Nothing` is not defined"]);
}

/// A fragment that is not defined brings no root field.
#[test]
fn an_undefined_fragment_brings_no_root_field() {
    refused("subscription { newMessage { body } ...‹F› }", &["`F` is not defined"]);
    refused("‹subscription { ...‹F› }›", &["exactly one field…0", "`F` is not defined"]);
}

/// A fragment that spreads itself at the root is opened once.
#[test]
fn a_circle_at_the_root_of_a_subscription() {
    refused("subscription { ...F } fragment ‹F› on Subscription { newMessage { body } ...F }", &["`F` spreads itself"]);
    refused(
        "‹subscription { ...F }› fragment ‹F› on Subscription { newMessage { body } ...G } fragment ‹G› on Subscription { other: newMessage { body } ...F }",
        &["exactly one field…2", "`F` spreads itself", "`G` spreads itself"],
    );
}

/// What is wrong at the root of a subscription is reported also where fragments elsewhere in
/// the document form a circle.
#[test]
fn a_circle_elsewhere_does_not_hide_a_subscription() {
    refused(
        "‹subscription A { newMessage { body } disallowedSecondRootField }› query B { dog { ...F } } fragment ‹F› on Dog { name ...F }",
        &["exactly one field…2", "fragment `F` spreads itself"],
    );
}

// ---------------------------------------------------------------------------------------
// The operation a request asks for
// ---------------------------------------------------------------------------------------

/// A request that names no operation gets the only one there is, whether it has a name or
/// not.
#[test]
fn the_only_operation() {
    assert_eq!(binds("{ dog { name } }").operation(None).unwrap().name(), None);
    assert_eq!(binds("query A { dog { name } }").operation(None).unwrap().name(), Some("A"));
}

/// A request that names an operation gets that one.
#[test]
fn an_operation_by_name() {
    let set = binds("query A { dog { name } } mutation B { addPets(pets: []) { name } } query C { pet { name } }");
    assert_eq!(set.operations().len(), 3);
    for (name, ty) in [("A", OperationType::Query), ("B", OperationType::Mutation), ("C", OperationType::Query)] {
        let operation = set.operation(Some(name)).unwrap();
        assert_eq!((operation.name(), operation.operation_type()), (Some(name), ty));
    }
}

/// An operation that cannot be told is an error of the request, which has no place in the
/// text.
#[test]
fn an_operation_that_is_not_there() {
    let one = binds("query A { dog { name } }");
    let anonymous = binds("{ dog { name } }");
    let two = binds("query A { dog { name } } query B { dog { name } }");
    let cases = [
        (&two, None, "several operations"),
        (&two, Some("C"), "no operation named `C`"),
        (&one, Some("a"), "no operation named `a`"),
        (&one, Some(""), "no operation named ``"),
        (&anonymous, Some("A"), "no operation named `A`"),
    ];
    for (set, name, expected) in cases {
        let error = set.operation(name).unwrap_err();
        assert!(says(error.message(), expected), "{error}");
        assert_eq!((error.span(), error.location()), (None, None));
        assert_eq!(error.to_string(), error.message());
    }
}
