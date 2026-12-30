//! The rules for fields: each is one of the type it is selected in, the meta-fields of
//! introspection with them, a field has a selection set exactly where its type has fields, and
//! fields do not nest too deep. Whether fields can be merged is not covered here.
//!
//! The examples are those of the specification, with its types.

use gather_plan::{Budget, Error, ErrorList, OperationSet, Selection};
use gather_schema::Schema;
use gather_syntax::{Document, Location};

/// The types of the specification's examples, and what else the cases here need.
const SCHEMA: &str = "
type Query {
  dog: Dog
  findDog(searchBy: FindDogInput): Dog
  human: Human
  pet: Pet
  catOrDog: CatOrDog
  command: DogCommand
  commands: [DogCommand!]!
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
type Subscription { barked: Dog }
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

/// The document is valid with this fragment in it, which an operation spreads.
#[track_caller]
fn fragment_binds(on: &str, selections: &str) {
    binds(&format!("{{ {} {{ ...F }} }} fragment F on {on} {{ {selections} }}", field_of(on)));
}

/// The document is refused with this fragment in it, which an operation spreads.
#[track_caller]
fn fragment_refused(on: &str, selections: &str, expected: &[&str]) {
    refused(&format!("{{ {} {{ ...F }} }} fragment F on {on} {{\n{selections}\n}}", field_of(on)), expected);
}

/// The field of the query type that is of type `ty`.
fn field_of(ty: &str) -> &'static str {
    match ty {
        "Dog" => "dog",
        "Human" => "human",
        "Pet" => "pet",
        "CatOrDog" => "catOrDog",
        _ => panic!("no field is of type {ty}"),
    }
}

// ---------------------------------------------------------------------------------------
// Field selections
// ---------------------------------------------------------------------------------------

/// A field has to be one of the object type it is selected in. An alias is free, and does not
/// stand for the field.
#[test]
fn fields_of_an_object() {
    fragment_binds("Dog", "barkVolume name: nickname meowVolume: barkVolume");
    fragment_refused("Dog", "‹meowVolume›", &["type `Dog` has no field `meowVolume`"]);
    fragment_refused("Dog", "barkVolume: ‹kawVolume›", &["type `Dog` has no field `kawVolume`"]);
    refused("{ ‹cat› { name } dog { owner { ‹barkVolume› } } }", &["type `Query` has no field `cat`", "type `Human` has no field `barkVolume`"]);
    refused("mutation { ‹dog› { name } }", &["type `Mutation` has no field `dog`"]);
    // Names are told apart by their case.
    fragment_refused("Dog", "‹Name›", &["no field `Name`"]);
}

/// Each selection of a field that is not there is an error of its own.
#[test]
fn every_unknown_field_is_reported() {
    fragment_refused("Dog", "‹a› name ‹b› x: ‹a› owner { ‹c› }", &["field `a`", "field `b`", "field `a`", "type `Human` has no field `c`"]);
}

/// In an interface only the interface's own fields can be selected, though every type that
/// implements it has the field.
#[test]
fn fields_of_an_interface() {
    fragment_binds("Pet", "name");
    fragment_binds("Pet", "name ... on Dog { nickname } ... on Cat { nickname }");
    fragment_refused("Pet", "‹nickname›", &["type `Pet` has no field `nickname`"]);
}

/// A union has no fields but `__typename`, not even one that all its members have.
#[test]
fn fields_of_a_union() {
    fragment_binds("CatOrDog", "__typename ... on Pet { name } ... on Dog { barkVolume }");
    fragment_refused("CatOrDog", "‹name› ‹barkVolume›", &["`CatOrDog` is a union…`name`", "`CatOrDog` is a union…`barkVolume`"]);
    refused("{ catOrDog { ‹name› } }", &["`CatOrDog` is a union…`name`"]);
}

/// The type in scope is that of the field or of the fragment around a selection, however they
/// are nested.
#[test]
fn the_type_in_scope() {
    binds("{ dog { ... { owner { pets { ... on Cat { meowVolume } name } } } } }");
    refused("{ pet { ... on Dog { barkVolume ... on Pet { ‹barkVolume› } } ‹barkVolume› } }", &["`Pet` has no field", "`Pet` has no field"]);
    refused("{ dog { ... @include(if: true) { ‹meowVolume› } } }", &["type `Dog` has no field `meowVolume`"]);
    // A list is selected from as what is in it.
    refused("{ human { pets { ‹nickname› } } }", &["type `Pet` has no field `nickname`"]);
}

/// The fields that are bound are those of the type each is selected in, and keep their alias
/// as their key.
#[test]
fn fields_are_resolved() {
    let set = binds("{ dog { loud: barkVolume ... on Pet { name } } }");
    let schema: Schema = SCHEMA.parse().unwrap();
    let Some(Selection::Field(dog)) = set.operation(None).unwrap().selection_set().selections().next() else { panic!() };
    let inside = dog.selection_set().unwrap();
    assert_eq!(schema.type_definition(inside.parent()).name(), "Dog");
    let mut inside = inside.selections();
    let (Some(Selection::Field(loud)), Some(Selection::Fragment(pet)), None) = (inside.next(), inside.next(), inside.next()) else { panic!() };
    assert_eq!((loud.key(), schema.field(loud.definition()).name()), ("loud", "barkVolume"));
    let Some(Selection::Field(name)) = pet.selection_set().selections().next() else { panic!() };
    assert_eq!(schema.field(name.definition()).parent().name(), "Pet");
}

// ---------------------------------------------------------------------------------------
// Meta-fields
// ---------------------------------------------------------------------------------------

/// `__typename` can be selected in every object, interface and union, the root types and the
/// types of introspection with them.
#[test]
fn typename_is_everywhere() {
    binds("{ __typename dog { __typename owner { __typename } } pet { __typename } catOrDog { __typename kind: __typename } }");
    binds("mutation { __typename addPets(pets: []) { __typename } }");
    binds("{ __schema { __typename types { __typename } } }");
    refused("{ dog { ‹__typename› { a } } }", &["no fields to select"]);
    refused("{ __typename(‹a›: 1) dog { ‹__typenam› } }", &["no argument `a`", "no field `__typenam`"]);
}

/// `__schema` and `__type` can be selected in the query type, also in a fragment on it.
#[test]
fn schema_and_type_are_in_the_query_type() {
    binds("{ __schema { queryType { name } } __type(name: \"Dog\") { name fields { name } } }");
    binds("{ ...F ... on Query { __type(name: \"Dog\") { name } } } fragment F on Query { __schema { types { name } } }");
    // The query type is the one the schema says.
    let said = "schema { query: Q mutation: Query } type Q { q: Query } type Query { a: Int }";
    binds_to(said, "{ __schema { types { name } } }");
    refused_by(said, "mutation { ‹__schema› { types { name } } }", &["type `Query` has no field `__schema`"]);
}

/// `__schema` and `__type` are in no other type: not in the mutation or the subscription
/// type, and not below the root.
#[test]
fn schema_and_type_are_nowhere_else() {
    for field in ["‹__schema› { types { name } }", "‹__type›(name: \"Dog\") { name }"] {
        refused(&format!("mutation {{ {field} }}"), &["type `Mutation` has no field `__"]);
        refused(&format!("{{ dog {{ {field} }} }}"), &["type `Dog` has no field `__"]);
        refused(&format!("{{ pet {{ {field} }} }}"), &["type `Pet` has no field `__"]);
        refused(&format!("{{ catOrDog {{ {field} }} }}"), &["`CatOrDog` is a union…`__"]);
        refused(&format!("subscription {{ barked {{ name }} ... {{ barked {{ {field} }} }} }}"), &["type `Dog` has no field `__"]);
    }
}

/// The meta-fields are fields like others: their arguments and what is selected in them are
/// checked.
#[test]
fn meta_fields_are_checked() {
    refused(
        "{ ‹__type› { name } a: ‹__schema› b: __type(name: \"Dog\") { ‹nope› } }",
        &["needs its argument `name`", "say which of its fields", "type `__Type` has no field `nope`"],
    );
}

// ---------------------------------------------------------------------------------------
// Leaf fields
// ---------------------------------------------------------------------------------------

/// A field of a scalar or an enum takes no selection set, not even an empty one, under any
/// lists and non-nulls. What stands in the set is not looked at.
#[test]
fn leaf_fields_take_no_selection() {
    fragment_binds("Dog", "barkVolume");
    let none = "no fields to select";
    fragment_refused("Dog", "‹barkVolume› { sinceWhen }", &["`Dog.barkVolume` is of type `Int`, a scalar…no fields to select"]);
    fragment_refused("Dog", "‹barkVolume› {}", &[none]);
    fragment_refused("Dog", "loud: ‹barkVolume› { a: b { c } }", &[none]);
    fragment_refused("Dog", "‹name› { __typename }", &[none]);
    binds("{ command commands }");
    refused("{ ‹command› {} ‹commands› { a } }", &["`DogCommand`, an enum…no fields to select", "`DogCommand`, an enum…no fields to select"]);
}

/// A field of an object, an interface or a union needs a selection set, under any lists and
/// non-nulls.
#[test]
fn other_fields_need_a_selection() {
    refused(
        "query directQueryOnObjectWithoutSubFields {\n  ‹human›\n}
query directQueryOnInterfaceWithoutSubFields {\n  ‹pet›\n}
query directQueryOnUnionWithoutSubFields {\n  ‹catOrDog›\n}",
        &[
            "`Query.human`…`Human`, an object type…say which",
            "`Query.pet`…`Pet`, an interface…say which",
            "`Query.catOrDog`…`CatOrDog`, a union…say which",
        ],
    );
    binds("query directQueryOnObjectWithSubFields { human { name } }");
    refused("{ human { mine: ‹pets› } }", &["`Human.pets`…`Pet`"]);
}

/// A selection set may be empty, and is there.
#[test]
fn an_empty_selection_is_a_selection() {
    let set = binds("query directQueryOnObjectWithEmptySelection { human {} }");
    let Some(Selection::Field(human)) = set.operation(None).unwrap().selection_set().selections().next() else { panic!() };
    assert_eq!(human.selection_set().unwrap().selections().len(), 0);
    binds("{ pet {} catOrDog {} human { pets {} } }");
    let set = binds("{}");
    assert_eq!(set.operation(None).unwrap().selection_set().selections().len(), 0);
}

// ---------------------------------------------------------------------------------------
// Depth
// ---------------------------------------------------------------------------------------

/// A schema whose fields nest as deep as one likes.
const DEEP: &str = "type Query { a: Query x: Int }";
const MAX: usize = OperationSet::MAX_DEPTH;

/// `levels` fields in one another, the last of them a leaf if `last` is `x`.
fn nested(levels: usize, last: &str) -> String {
    format!("{}{last}{}", "a { ".repeat(levels - 1), " }".repeat(levels - 1))
}

/// Fragments that nest `levels` fields when `F0` is spread, one level in each.
fn chain(levels: usize) -> String {
    let links = (0..levels - 1).map(|link| format!("fragment F{link} on Query {{ a {{ ...F{} }} }}\n", link + 1));
    format!("{}fragment F{} on Query {{ x }}", links.collect::<String>(), levels - 1)
}

/// Fields that nest in braces bind as deep as a document can have them.
#[test]
fn depth_of_braces() {
    binds_to(DEEP, &format!("{{ {} }}", nested(MAX, "x")));
}

/// Fields that nest through fragments that spread fragments are counted as if they stood in
/// one another, and one level too many is refused, once, as an error about the operation.
#[test]
fn depth_through_fragments() {
    let deeper = format!("nest deeper than {MAX} levels");
    binds_to(DEEP, &format!("{{ ...F0 }} {}", chain(MAX)));
    refused_by(DEEP, &format!("‹{{ ...F0 }}› {}", chain(MAX + 1)), &[&deeper]);
    refused_by(DEEP, &format!("{}\n‹{{ ...F0 }}›", chain(MAX * 3)), &[&deeper]);
}

/// Braces in the operation, in an inline fragment and in a fragment add up.
#[test]
fn depth_of_braces_and_fragments() {
    let document = |inside: usize| {
        let spread = format!("... {{ {} }}", nested(MAX / 2, "a { ...F }"));
        (format!("{{ {spread} }}"), format!("fragment F on Query {{ {} }}", nested(inside, "x")))
    };
    let (operation, fragment) = document(MAX - MAX / 2);
    binds_to(DEEP, &format!("{operation} {fragment}"));
    let (operation, fragment) = document(MAX - MAX / 2 + 1);
    refused_by(DEEP, &format!("‹{operation}› {fragment}"), &["nest deeper"]);
}

/// A field with an empty selection set is a level like any other.
#[test]
fn depth_of_an_empty_selection() {
    let ends = |levels: usize| format!("fragment E on Query {{ {} }}", nested(levels, "a {}"));
    binds_to(DEEP, &format!("{{ {} }} {}", nested(MAX - 1, "a { ...E }"), ends(1)));
    refused_by(DEEP, &format!("‹{{ {} }}› {}", nested(MAX - 1, "a { ...E }"), ends(2)), &["nest deeper"]);
}

/// Fragments are no level of their own, and fields beside one another are no deeper than the
/// deepest of them.
#[test]
fn what_is_not_deeper() {
    let links = (0..MAX * 2).map(|link| format!("fragment F{link} on Query {{ x ...F{} }}\n", link + 1));
    binds_to(DEEP, &format!("{{ a {{ ...F0 }} }} {}fragment F{} on Query {{ a {{ x }} }}", links.collect::<String>(), MAX * 2));
    let beside: String = (0..MAX * 2).map(|number| format!("a{number}: a {{ x }} ")).collect();
    binds_to(DEEP, &format!("{{ {beside} }}"));
}

/// The deepest field counts, whether it is written before or after others and whether its
/// fragment was met before.
#[test]
fn the_deepest_field_counts() {
    let fragments = chain(MAX);
    for selections in ["x a { ...F0 }", "a { ...F0 } x", "...F5 a { x ...F0 ...F9 }", "...F0 a { ...F0 }"] {
        refused_by(DEEP, &format!("‹{{ {selections} }}› {fragments}"), &["nest deeper"]);
    }
}

/// Every operation that goes too deep is reported, and one that shares its fragments and does
/// not is not.
#[test]
fn depth_is_of_an_operation() {
    let fragments = chain(MAX + 1);
    refused_by(
        DEEP,
        &format!("‹query A {{ ...F0 }}› query B {{ ...F1 }} ‹query C {{ a {{ ...F1 }} }}› {fragments}"),
        &["nest deeper", "nest deeper"],
    );
}

// ---------------------------------------------------------------------------------------
// One mistake, one error
// ---------------------------------------------------------------------------------------

/// An unknown field is one error, whatever is written in it: the arguments are not checked,
/// nor what is selected, and variables and fragments in it count as used.
#[test]
fn an_unknown_field_is_one_error() {
    refused("{ dog { ‹nope›(a: 1, b: { c: [ENUM] }) { x y { z } } } }", &["no field `nope`"]);
    refused(
        "query ($a: Int, $b: Boolean!, $c: String, $d: Int, $e: Boolean!, $f: Boolean!, $g: Boolean!) {
            dog {
                ‹nope›(a: $a, l: [1, { c: $c }]) @skip(if: $b) {
                    deep(d: $d) { ... on Dog @include(if: $e) { ...F @include(if: $f) } }
                    also @skip(if: $g)
                }
            }
        }
        fragment F on Dog { ...G }
        fragment G on Dog { name }",
        &["type `Dog` has no field `nope`"],
    );
    refused("query ($a: Int) { catOrDog { ‹nope›(a: $a) { ...F } } } fragment F on Dog { name }", &["`CatOrDog` is a union"]);
}

/// A variable that is used only under an unknown field still has to be defined, and one that
/// is defined still has to be used.
#[test]
fn variables_under_an_unknown_field() {
    refused(
        "query ($‹unused›: Int) { dog { ‹nope›(a: ‹$a›) { b(c: ‹$b›) } } }",
        &["`$unused` is never used", "no field `nope`", "variable `$a` is used", "variable `$b` is used"],
    );
}

/// A selection set on a leaf field is one error, whatever is written in it. The arguments of
/// the field itself are checked.
#[test]
fn a_selection_on_a_leaf_is_one_error() {
    refused(
        "query ($a: Int, $b: Boolean!) { dog { ‹barkVolume› { x(a: $a) ...F ... @skip(if: $b) { y } } } } fragment F on Dog { name }",
        &["no fields to select"],
    );
    refused("{ dog { ‹isHouseTrained›(‹nope›: 1) { a } } }", &["no fields to select", "no argument `nope`"]);
}

/// A field that needs a selection set and has none is one error, and its variables count as
/// used.
#[test]
fn a_missing_selection_is_one_error() {
    refused("query ($n: String, $b: Boolean!) { ‹findDog›(searchBy: { name: $n }) @skip(if: $b) }", &["say which of its fields"]);
}

/// A field that is wrong does not keep those beside it and around it from being checked.
#[test]
fn what_stands_beside_a_wrong_field_is_checked() {
    refused(
        "{ ‹a› dog { ‹b› { c } owner { ‹d› } ‹name› { e } ‹f› } ‹human› }",
        &["field `a`", "field `b`", "field `d`", "no fields to select", "field `f`", "say which of its fields"],
    );
}
