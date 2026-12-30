//! Variables: each is defined once by an operation, of an input type; each use of one is of a
//! variable that every operation reaching it defines, and in a place its type fits; and each
//! one that is defined is used. Also what a bound operation says of its variables, and what
//! checking a document may use.

use std::time::{Duration, Instant};

use gather_plan::{Budget, Error, OperationSet};
use gather_schema::{Schema, Value};
use gather_syntax::{Document, Location};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `marked` without its marks, and the byte ranges that stood between them: from each `‹`
/// to its `›`, in the order they open.
fn unmarked(marked: &str) -> (String, Vec<(usize, usize)>) {
    let (mut source, mut marks, mut open) = (String::new(), Vec::new(), Vec::new());
    for character in marked.chars() {
        match character {
            '‹' => {
                open.push(marks.len());
                marks.push((source.len(), 0));
            }
            '›' => marks[open.pop().expect("a `‹` before each `›`")].1 = source.len(),
            _ => source.push(character),
        }
    }
    assert!(open.is_empty(), "a `›` after each `‹`: {marked}");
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

/// The document binds to the schema.
#[track_caller]
fn binds_to(schema: &Schema, source: &str) -> OperationSet {
    let document: Document = source.parse().unwrap_or_else(|error| panic!("{source}\nis no document: {error}"));
    OperationSet::bind(schema, &document, Budget::UNLIMITED).unwrap_or_else(|errors| panic!("{source}\nis refused:\n{errors}"))
}

/// The document is refused with as many errors as are expected and no more. Each is
/// expected in the order of the text: `‹` and `›` stand around what the error is about, and
/// its message has the parts that are given.
#[track_caller]
fn refused_by(schema: &Schema, marked: &str, expected: &[&str]) {
    let (source, marks) = unmarked(marked);
    assert_eq!(marks.len(), expected.len(), "one mark for each error: {marked}");
    let document: Document = source.parse().unwrap_or_else(|error| panic!("{source}\nis no document: {error}"));
    let Err(errors) = OperationSet::bind(schema, &document, Budget::UNLIMITED) else { panic!("{source}\nbinds, without {expected:?}") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for (&(start, end), expected) in marks.iter().zip(expected) {
        let here = |error: &Error| error.span().is_some_and(|span| (span.start as usize, span.end as usize) == (start, end));
        let found = left.iter().position(|error| here(error) && says(error.message(), expected));
        let Some(found) = found else { panic!("{source}\nhas no error at `{}` that says {expected:?}:\n{errors}", &source[start..end]) };
        let error = left.remove(found);
        let before = &source[..start];
        let line = before.matches('\n').count() as u32 + 1;
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
        assert_eq!(error.location(), Some(Location { line, column }), "{source}\n{error}");
    }
    assert!(left.is_empty(), "{source}\nhas more errors than expected: {left:#?}");
}

/// The example schema of the specification's section on validation, with its additions.
fn pets() -> Schema {
    "
    type Query {
        dog: Dog
        findDog(searchBy: FindDogInput): Dog
        arguments: Arguments
        booleanList(booleanListArg: [Boolean!]): Boolean
    }
    type Mutation { addPet(pet: PetInput!): Pet addPets(pets: [PetInput!]!): [Pet] }
    type Dog implements Pet {
        name: String!
        nickname: String
        isHouseTrained(atOtherHomes: Boolean): Boolean!
        mother: Dog
    }
    interface Pet { name: String! }
    type Cat implements Pet { name: String! }
    union CatOrDog = Cat | Dog
    input FindDogInput { name: String owner: String }
    input CatInput { name: String! nickname: String meowVolume: Int }
    input DogInput { name: String! nickname: String barkVolume: Int }
    input PetInput @oneOf { cat: CatInput dog: DogInput }
    type Arguments {
        booleanArgField(booleanArg: Boolean): Boolean
        intArgField(intArg: Int): Int
        nonNullBooleanArgField(nonNullBooleanArg: Boolean!): Boolean!
        booleanListArgField(booleanListArg: [Boolean]!): [Boolean]
        optionalNonNullBooleanArgField(optionalBooleanArg: Boolean! = false): Boolean!
        anyArgField(anyArg: Any, required: Any! = 1): Int
        exampleArgField(exampleArg: Example): Int
        pickArgField(pickArg: Pick): Int
        intListArgField(intListArg: [[Int!]]): Int
    }
    scalar Any
    enum Color { RED GREEN }
    input Example { a: String b: Int! color: Color any: Any }
    input Pick @oneOf { a: String b: Int names: [String] }
    directive @with(any: Any, ints: [Int]) repeatable on QUERY | FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT | FRAGMENT_DEFINITION
    "
    .parse()
    .unwrap()
}

/// The document binds to the example schema.
#[track_caller]
fn binds(source: &str) -> OperationSet {
    binds_to(&pets(), source)
}

/// The document is refused by the example schema. See [`refused_by`].
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    refused_by(&pets(), marked, expected);
}

/// The fragment that many of the specification's examples spread.
const HOUSE_TRAINED: &str = "fragment isHouseTrainedFragment on Dog { isHouseTrained(atOtherHomes: $atOtherHomes) }";

// ---------------------------------------------------------------------------------------
// Variable uniqueness
// ---------------------------------------------------------------------------------------

/// An operation defines a variable once, of the same type or not. The error is at the name
/// that comes again.
#[test]
fn variables_are_unique() {
    refused(
        "query houseTrainedQuery($atOtherHomes: Boolean, $‹atOtherHomes›: Boolean) { dog { isHouseTrained(atOtherHomes: $atOtherHomes) } }",
        &["`$atOtherHomes` is defined twice"],
    );
    refused(
        "query ($a: Boolean, $‹a›: Int, $b: Boolean, $‹a›: Boolean = true) { arguments { x: booleanArgField(booleanArg: $a) y: booleanArgField(booleanArg: $b) } }",
        &["`$a` is defined twice", "`$a` is defined twice"],
    );
}

/// A second definition of a variable is still checked for what else is wrong with it. The
/// first is the one that uses are checked against, and is unused once.
#[test]
fn a_second_definition_is_checked() {
    refused(
        "query ($a: Boolean, $‹a›: ‹Nope› = 1 ‹@nope›) { dog { isHouseTrained(atOtherHomes: $a) } }",
        &["`$a` is defined twice", "type `Nope` is not defined", "`@nope` is not defined"],
    );
    refused(
        "query ($a: Boolean, $‹a›: ‹Cat›, $‹a›: Int = ‹\"1\"›) { dog { isHouseTrained(atOtherHomes: $a) } }",
        &["`$a` is defined twice", "`Cat`, an object type", "`$a` is defined twice", "`Int`…a string"],
    );
    refused("query ($a: Int, $‹a›: Boolean) { dog { isHouseTrained(atOtherHomes: ‹$a›) } }", &["`$a` is defined twice", "`$a`…`Int`…`Boolean`"]);
    refused("query ($a: ‹Nope›, $‹a›: Int) { dog { isHouseTrained(atOtherHomes: $a) } }", &["`Nope` is not defined", "`$a` is defined twice"]);
    refused("query ($‹a›: Int, $‹a›: Int) { dog { name } }", &["`$a` is never used", "`$a` is defined twice"]);
}

/// Several operations can define a variable of the same name, of types of their own.
#[test]
fn variables_belong_to_their_operation() {
    binds(
        "query A($atOtherHomes: Boolean) { ...HouseTrainedFragment }
        query B($atOtherHomes: Boolean) { ...HouseTrainedFragment }
        fragment HouseTrainedFragment on Query { dog { isHouseTrained(atOtherHomes: $atOtherHomes) } }",
    );
    binds(
        "query A($v: Boolean) { arguments { booleanArgField(booleanArg: $v) } }
        query B($v: Int) { arguments { intArgField(intArg: $v) } }",
    );
}

// ---------------------------------------------------------------------------------------
// Variables are input types
// ---------------------------------------------------------------------------------------

/// A variable is a scalar, an enum or an input object, under any wrappers.
#[test]
fn variables_of_input_types() {
    binds("query takesBoolean($atOtherHomes: Boolean) { dog { isHouseTrained(atOtherHomes: $atOtherHomes) } }");
    binds("query takesComplexInput($search: FindDogInput) { findDog(searchBy: $search) { name } }");
    binds("query TakesListOfBooleanBang($booleans: [Boolean!]) { booleanList(booleanListArg: $booleans) }");
    for ty in ["Int", "Float", "String", "ID", "Any", "Color", "Color!", "Example", "Pick!", "[[Example!]!]!", "__TypeKind"] {
        binds(&format!("query ($v: {ty}) {{ arguments {{ anyArgField(anyArg: [$v]) }} }}"));
    }
}

/// A variable is not an object, an interface or a union, under any wrappers. The error is at
/// the type, whole, and is the only one: a use of the variable is not one of its own.
#[test]
fn variables_of_output_types() {
    for (ty, kind) in
        [("Cat", "an object type"), ("Dog!", "an object type"), ("[Pet]", "an interface"), ("CatOrDog", "a union"), ("[[Pet!]!]!", "an interface")]
    {
        let named = ty.trim_matches(['[', ']', '!']);
        refused(&format!("query ($v: ‹{ty}›) {{ arguments {{ intArgField(intArg: $v) }} }}"), &[&format!("`$v`…`{named}`, {kind}")]);
    }
    refused("query ($v: ‹__Type›) { arguments { intArgField(intArg: $v) } }", &["`$v`…`__Type`, an object type"]);
}

/// The type of a variable has to exist. The error is at its name.
#[test]
fn variables_of_undefined_types() {
    refused("query ($v: ‹Nope›) { arguments { intArgField(intArg: $v) } }", &["type `Nope` is not defined"]);
    refused("query ($v: [‹Nope›!]! = 1) { arguments { intArgField(intArg: $v) } }", &["type `Nope` is not defined"]);
    refused("query ($v: ‹int›) { arguments { intArgField(intArg: $v) } }", &["type `int` is not defined"]);
}

/// A variable whose type is wrong still has to be used.
#[test]
fn unused_variables_of_wrong_types() {
    refused("query ($‹v›: ‹Nope›, $‹w›: ‹Cat›) { dog { name } }", &["`$v` is never used", "`Nope`", "`$w` is never used", "`Cat`"]);
}

// ---------------------------------------------------------------------------------------
// All variable uses defined
// ---------------------------------------------------------------------------------------

/// A variable that is used is one the operation defines. The error is at the use, and says
/// which operation it is about.
#[test]
fn undefined_variables() {
    binds("query variableIsDefined($atOtherHomes: Boolean) { dog { isHouseTrained(atOtherHomes: $atOtherHomes) } }");
    refused(
        "query variableIsNotDefined { dog { isHouseTrained(atOtherHomes: ‹$atOtherHomes›) } }",
        &["`$atOtherHomes`…`variableIsNotDefined` does not define"],
    );
    refused("{ dog { isHouseTrained(atOtherHomes: ‹$atOtherHomes›) } }", &["`$atOtherHomes`…this operation does not define"]);
    // Names are compared with their case.
    refused("query ($‹A›: Boolean) { dog { isHouseTrained(atOtherHomes: ‹$a›) } }", &["`$A` is never used", "`$a`…not define"]);
}

/// Each use of a variable that is not defined is reported, wherever it stands.
#[test]
fn undefined_variables_everywhere() {
    refused(
        "query @with(any: ‹$a›) {
            dog @include(if: ‹$b›) { ... @skip(if: ‹$c›) { name } ...f @with(ints: [1, ‹$d›]) }
            arguments {
                x: exampleArgField(exampleArg: { b: ‹$e›, any: [{ deep: ‹$f› }] })
                y: exampleArgField(exampleArg: ‹$e›)
                z: intListArgField(intListArg: [[‹$g›], ‹$h›])
            }
        }
        fragment f on Dog @with(any: ‹$i›) { name @with(any: ‹$j›) }",
        &["`$a`", "`$b`", "`$c`", "`$d`", "`$e`", "`$f`", "`$e`", "`$g`", "`$h`", "`$i`", "`$j`"],
    );
}

/// A use in a fragment is a use by every operation that spreads the fragment, however far.
#[test]
fn undefined_variables_in_fragments() {
    binds(&format!("query variableIsDefinedUsedInSingleFragment($atOtherHomes: Boolean) {{ dog {{ ...isHouseTrainedFragment }} }} {HOUSE_TRAINED}"));
    let marked = HOUSE_TRAINED.replace("$atOtherHomes", "‹$atOtherHomes›");
    refused(
        &format!("query variableIsNotDefinedUsedInSingleFragment {{ dog {{ ...isHouseTrainedFragment }} }} {marked}"),
        &["`$atOtherHomes`…`variableIsNotDefinedUsedInSingleFragment`"],
    );
    refused(
        &format!(
            "query variableIsNotDefinedUsedInNestedFragment {{ dog {{ ...outerHouseTrainedFragment }} }}
            fragment outerHouseTrainedFragment on Dog {{ ...isHouseTrainedFragment }} {marked}"
        ),
        &["`$atOtherHomes`…`variableIsNotDefinedUsedInNestedFragment`"],
    );
    // The spreads are in an inline fragment and below a field.
    refused(
        &format!(
            "query Q {{ dog {{ ... {{ mother {{ ...one }} }} }} }} fragment one on Dog {{ mother {{ ... {{ ...isHouseTrainedFragment }} }} }} {marked}"
        ),
        &["`$atOtherHomes`…`Q`"],
    );
}

/// A fragment may be right for one operation and wrong for another: the error names the one
/// that does not define the variable, and there is one for each such operation.
#[test]
fn undefined_variables_of_some_operations() {
    let (one, spread) = ("query houseTrainedQueryOne($atOtherHomes: Boolean)", "{ dog { ...isHouseTrainedFragment } }");
    binds(&format!("{one} {spread} query houseTrainedQueryTwo($atOtherHomes: Boolean) {spread} {HOUSE_TRAINED}"));
    refused(
        &format!("{one} {spread} query houseTrainedQueryTwoNotDefined {spread} {}", HOUSE_TRAINED.replace("$atOtherHomes", "‹$atOtherHomes›")),
        &["`$atOtherHomes`…`houseTrainedQueryTwoNotDefined`"],
    );
    refused(
        &format!("query Two {spread} {one} {spread} query Three {spread} {}", HOUSE_TRAINED.replace("$atOtherHomes", "‹‹$atOtherHomes››")),
        &["`$atOtherHomes`…`Two`", "`$atOtherHomes`…`Three`"],
    );
}

/// An operation that spreads a fragment by several ways uses its variables once.
#[test]
fn a_fragment_is_reached_once() {
    refused(
        "{ dog { ...a ...b ...c } } fragment a on Dog { ...c } fragment b on Dog { ...c ...a } fragment c on Dog { isHouseTrained(atOtherHomes: ‹$v›) }",
        &["`$v`"],
    );
}

/// A fragment that is spread again does not keep the others from being reached, wherever it
/// stands among them.
#[test]
fn a_fragment_beside_one_that_is_spread_again() {
    for spreads in ["...b ...a ...a", "...a ...b ...a", "...a ...a ...b"] {
        refused(
            &format!("{{ dog {{ {spreads} }} }} fragment a on Dog {{ name }} fragment b on Dog {{ isHouseTrained(atOtherHomes: ‹$v›) }}"),
            &["`$v`…not define"],
        );
    }
}

/// Fragments that spread each other still have their variables checked.
#[test]
fn variables_in_circles_of_fragments() {
    refused(
        "query ($a: Boolean) { dog { ...f } }
        fragment ‹f› on Dog { mother { ...g } isHouseTrained(atOtherHomes: $a) }
        fragment ‹g› on Dog { mother { ...f } isHouseTrained(atOtherHomes: ‹$b›) }",
        &["`f` spreads itself", "`g` spreads itself", "`$b`"],
    );
}

/// A variable in a fragment that no operation spreads is no operation's.
#[test]
fn variables_of_a_fragment_that_is_not_spread() {
    refused(
        "query ($‹v›: Boolean) { dog { name } } fragment ‹f› on Dog { isHouseTrained(atOtherHomes: $v) }",
        &["`$v` is never used", "`f` is never spread"],
    );
}

/// Variables are looked for also in selections that are wrong themselves.
#[test]
fn undefined_variables_in_what_is_wrong() {
    refused(
        "{ ‹nope›(x: ‹$a›) @with(any: [‹$b›]) { more(y: [‹$c›]) ‹@nope(z: ‹$d›)› } }",
        &["no field `nope`", "`$a`", "`$b`", "`$c`", "`@nope` is not defined", "`$d`"],
    );
    refused("{ dog { ... on ‹Nope› { name @with(any: ‹$a›) ... @with(any: ‹$b›) { name } } } }", &["`Nope`", "`$a`", "`$b`"]);
    refused("{ dog { name(‹nope›: { a: ‹$a› }) ‹@nope(a: ‹$b›)› } }", &["no argument `nope`", "`$a`", "`@nope` is not defined", "`$b`"]);
}

// ---------------------------------------------------------------------------------------
// All variables used
// ---------------------------------------------------------------------------------------

/// A variable that an operation defines is used. The error is at the name of the variable,
/// one for each that is not.
#[test]
fn unused_variables() {
    refused("query variableUnused($‹atOtherHomes›: Boolean) { dog { isHouseTrained } }", &["`$atOtherHomes` is never used"]);
    refused("query ($‹a›: Int, $b: Int = 1, $‹c›: Int = 1) { arguments { intArgField(intArg: $b) } }", &["`$a` is never used", "`$c` is never used"]);
}

/// A use in a fragment counts for the operations that reach it, and for no other.
#[test]
fn variables_used_in_fragments() {
    binds(&format!("query variableUsedInFragment($atOtherHomes: Boolean) {{ dog {{ ...isHouseTrainedFragment }} }} {HOUSE_TRAINED}"));
    binds(&format!(
        "query ($atOtherHomes: Boolean) {{ dog {{ ...a }} }} fragment a on Dog {{ mother {{ ...b }} }} fragment b on Dog {{ ...isHouseTrainedFragment }} {HOUSE_TRAINED}"
    ));
    refused(
        "query variableNotUsedWithinFragment($‹atOtherHomes›: Boolean) { dog { ...isHouseTrainedWithoutVariableFragment } }
        fragment isHouseTrainedWithoutVariableFragment on Dog { isHouseTrained }",
        &["`$atOtherHomes` is never used"],
    );
    refused(
        &format!(
            "query queryWithUsedVar($atOtherHomes: Boolean) {{ dog {{ ...isHouseTrainedFragment }} }}
            query queryWithExtraVar($atOtherHomes: Boolean, $‹extra›: Int) {{ dog {{ ...isHouseTrainedFragment }} }} {HOUSE_TRAINED}"
        ),
        &["`$extra` is never used"],
    );
    refused("query A($v: Boolean) { dog { isHouseTrained(atOtherHomes: $v) } } query B($‹v›: Boolean) { dog { name } }", &["`$v` is never used"]);
}

/// One use is enough, wherever it stands: in an argument of a directive on anything, and
/// inside a list or an object at any depth.
#[test]
fn places_that_use_a_variable() {
    for operation in [
        "@with(any: [$v]) { dog { name } }",
        "{ dog @with(any: [$v]) { name } }",
        "{ dog { ...f @with(any: [$v]) } } fragment f on Dog { name }",
        "{ dog { ...f } } fragment f on Dog @with(any: [$v]) { name }",
        "{ dog { ... @with(any: [$v]) { name } } }",
        "{ dog { ... on Dog { name @with(any: [$v]) } } }",
        "{ dog { name @with(ints: [1, $v]) } }",
        "{ arguments { anyArgField(anyArg: { a: [{ b: $v }] }) } }",
        "{ arguments { exampleArgField(exampleArg: { b: 1, any: [$v] }) } }",
        "{ arguments { exampleArgField(exampleArg: { b: 1, any: [$v] }) } }",
    ] {
        binds(&format!("query ($v: Int) {operation}"));
    }
}

/// A variable is used also where what it is given to is wrong: that is one error, not two.
#[test]
fn a_use_in_what_is_wrong_is_a_use() {
    for (operation, expected) in [
        ("{ ‹nope›(x: $v) }", "no field `nope`"),
        ("{ ‹nope› @with(any: [$v]) }", "no field `nope`"),
        ("{ ‹nope› { more { deep(x: [{ a: $v }]) } } }", "no field `nope`"),
        ("{ ‹nope› { ... { more @with(ints: [$v]) } } }", "no field `nope`"),
        ("{ dog { name(‹nope›: $v) } }", "no argument `nope`"),
        ("{ dog { name ‹@nope(x: $v)› } }", "`@nope` is not defined"),
        ("{ dog { ‹name› { x(y: $v) } } }", "no fields to select"),
        ("{ ‹dog› @with(any: [$v]) }", "say which"),
        ("{ dog { ... on ‹Cat› { name @with(ints: [$v]) } } }", "`Cat`…`Dog`"),
        ("{ dog { ...‹nope› @with(any: [$v]) } }", "`nope` is not defined"),
        ("{ dog { ...f } } fragment f on ‹Nope› { x(y: $v) }", "`Nope` is not defined"),
        ("{ dog { ...f } } fragment f on ‹Nope› { ...g } fragment g on Dog { name @with(any: [$v]) }", "`Nope` is not defined"),
        ("{ arguments { exampleArgField(exampleArg: { b: ‹true›, any: [$v] }) } }", "a boolean"),
        ("{ arguments { exampleArgField(exampleArg: { nope: ‹[$v]›, b: 1 }) } }", "no field `nope`"),
        ("{ arguments { booleanArgField(booleanArg: ‹[$v]›) } }", "a list"),
    ] {
        refused(&format!("query ($v: Int) {operation}"), &[expected]);
    }
    // What is wrong beside the use is reported, and the use still counts.
    refused(
        "query ($v: Int) { ‹nope› { ... on ‹Nope› { more ‹@nope(x: $v)› } ...‹gone› ‹@skip› } }",
        &["no field `nope`", "`Nope` is not defined", "`@nope` is not defined", "`gone` is not defined", "`@skip` needs…`if`"],
    );
    refused("‹subscription ($v: Int) { x(y: $v) }›", &["no subscription type"]);
}

/// An argument that is given twice is one error: the variable that the second one gives is
/// used, and has to be defined.
#[test]
fn variables_in_an_argument_given_twice() {
    refused("query ($v: Int) { arguments { intArgField(intArg: 1, ‹intArg›: $v) } }", &["`intArg` twice"]);
    refused("{ arguments { intArgField(intArg: 1, ‹intArg›: ‹$v›) } }", &["`intArg` twice", "`$v`…not define"]);
    refused("query ($v: Boolean) { arguments { intArgField(intArg: 1, ‹intArg›: ‹$v›) } }", &["`intArg` twice", "`$v`…`Boolean`…`Int`"]);
}

/// The definition of a variable is no use of it, and neither is a string with its name.
#[test]
fn what_is_no_use() {
    refused("query ($‹v›: Int = 1) { arguments { anyArgField(anyArg: \"$v\") } }", &["`$v` is never used"]);
    refused("query v($‹v›: Int) { v: arguments { anyArgField(anyArg: v) } }", &["`$v` is never used"]);
}

// ---------------------------------------------------------------------------------------
// All variable usages are allowed
// ---------------------------------------------------------------------------------------

/// The specification's examples of a variable whose type fits.
#[test]
fn examples_of_usages() {
    binds("query nonNullListToList($nonNullBooleanList: [Boolean]!) { arguments { booleanListArgField(booleanListArg: $nonNullBooleanList) } }");
    binds("mutation addCat($cat: CatInput!) { addPet(pet: { cat: $cat }) { name } }");
    binds("mutation addCatWithDefault($cat: CatInput! = { name: \"Brontie\" }) { addPet(pet: { cat: $cat }) { name } }");
    binds("query booleanArgQueryWithDefault($booleanArg: Boolean) { arguments { optionalNonNullBooleanArgField(optionalBooleanArg: $booleanArg) } }");
    binds("query booleanArgQueryWithDefault($booleanArg: Boolean = true) { arguments { nonNullBooleanArgField(nonNullBooleanArg: $booleanArg) } }");
}

/// The counter-examples: the error is at the use, and names the type the variable has and
/// the type that is expected.
#[test]
fn counter_examples_of_usages() {
    refused("query intCannotGoIntoBoolean($intArg: Int) { arguments { booleanArgField(booleanArg: ‹$intArg›) } }", &["`$intArg`…`Int`…`Boolean`"]);
    refused(
        "query booleanListCannotGoIntoBoolean($booleanListArg: [Boolean]) { arguments { booleanArgField(booleanArg: ‹$booleanListArg›) } }",
        &["`$booleanListArg`…`[Boolean]`…`Boolean`"],
    );
    refused(
        "query booleanArgQuery($booleanArg: Boolean) { arguments { nonNullBooleanArgField(nonNullBooleanArg: ‹$booleanArg›) } }",
        &["`$booleanArg`…`Boolean`…may be null…`Boolean!`…default"],
    );
    refused(
        "query listToNonNullList($booleanList: [Boolean]) { arguments { booleanListArgField(booleanListArg: ‹$booleanList›) } }",
        &["`$booleanList`…`[Boolean]`…may be null…`[Boolean]!`"],
    );
    refused("query ($list: [Boolean]) { booleanList(booleanListArg: ‹$list›) }", &["`$list`…`[Boolean]`…`[Boolean!]`"]);
    refused("mutation addNullableCat($cat: CatInput) { addPet(pet: { cat: ‹$cat› }) { name } }", &["`$cat`…`CatInput`…may be null…`@oneOf`"]);
}

/// The types that the next test tries against each other.
const TYPES: [&str; 22] = [
    "Int",
    "Int!",
    "[Int]",
    "[Int!]",
    "[Int]!",
    "[Int!]!",
    "[[Int]]",
    "[[Int!]]",
    "[[Int]!]",
    "[[Int!]!]",
    "[[Int]]!",
    "[[Int!]]!",
    "[[Int]!]!",
    "[[Int!]!]!",
    "Boolean",
    "Boolean!",
    "[Boolean!]",
    "Any",
    "Any!",
    "[Any]",
    "Example",
    "Example!",
];

/// `AreTypesCompatible`, clause by clause as the specification writes it, of types as they
/// are written.
fn compatible(variable: &str, location: &str) -> bool {
    if let Some(location) = location.strip_suffix('!') {
        return variable.strip_suffix('!').is_some_and(|variable| compatible(variable, location));
    }
    if let Some(variable) = variable.strip_suffix('!') {
        return compatible(variable, location);
    }
    let item = |ty: &str| ty.strip_prefix('[').and_then(|ty| ty.strip_suffix(']')).map(str::to_owned);
    match (item(variable), item(location)) {
        (Some(variable), Some(location)) => compatible(&variable, &location),
        (None, None) => variable == location,
        _ => false,
    }
}

/// `IsVariableUsageAllowed`, clause by clause as the specification writes it.
fn allowed(variable: &str, variable_default: Option<&str>, location: &str, location_default: bool, one_of: bool) -> bool {
    let non_null_position = location.ends_with('!') || one_of;
    if non_null_position && !variable.ends_with('!') {
        if variable_default.is_none_or(|default| default == "null") && !location_default {
            return false;
        }
        return compatible(variable, location.trim_end_matches('!'));
    }
    compatible(variable, location)
}

/// A variable of every type, with no default, a null one and another, in a place of every
/// type and of every kind, is allowed where the specification's algorithm allows it.
#[test]
fn usages_by_the_algorithm() {
    let default = |ty: &str| match ty.trim_end_matches('!') {
        "Int" | "Any" => "1",
        "Boolean" => "true",
        "Example" => "{ b: 1 }",
        _ => "[]",
    };
    // Each kind of place there is: its field in the schema, how a document gives it `$v`,
    // whether it has a default and whether it is in a `@oneOf` input object.
    let mut schema = String::from("scalar Any input Example { b: Int! }\n");
    let mut fields = String::new();
    let mut places: Vec<(String, &str, bool, bool)> = Vec::new();
    for (number, ty) in TYPES.into_iter().enumerate() {
        let value = default(ty);
        schema.push_str(&format!("directive @d{number}(x: {ty}, y: {ty} = {value}) on FIELD\ninput In{number} {{ x: {ty} y: {ty} = {value} }}\n"));
        fields.push_str(&format!(
            "argument{number}(x: {ty}, y: {ty} = {value}): Int list{number}(x: [{ty}], y: [{ty}] = []): Int object{number}(x: In{number}): Int\n"
        ));
        // What is non-null and has no default is given a value, where it is not given `$v`.
        let x = if ty.ends_with('!') { format!("x: {value}, ") } else { String::new() };
        places.push((format!("argument{number}(x: ‹$v›)"), ty, false, false));
        places.push((format!("argument{number}({x}y: ‹$v›)"), ty, true, false));
        places.push((format!("__typename @d{number}(x: ‹$v›)"), ty, false, false));
        places.push((format!("__typename @d{number}({x}y: ‹$v›)"), ty, true, false));
        places.push((format!("list{number}(x: [‹$v›])"), ty, false, false));
        // The default is one of the list, and not of its items.
        places.push((format!("list{number}(y: [‹$v›])"), ty, false, false));
        places.push((format!("object{number}(x: {{ x: ‹$v› }})"), ty, false, false));
        places.push((format!("object{number}(x: {{ {x}y: ‹$v› }})"), ty, true, false));
        if !ty.ends_with('!') {
            schema.push_str(&format!("input OneOf{number} @oneOf {{ x: {ty} }}\n"));
            fields.push_str(&format!("one{number}(x: OneOf{number}): Int\n"));
            places.push((format!("one{number}(x: {{ x: ‹$v› }})"), ty, false, true));
        }
    }
    schema.push_str(&format!("type Query {{ {fields} }}"));
    let schema: Schema = schema.parse().unwrap_or_else(|errors| panic!("{schema}\nis refused:\n{errors}"));

    let (mut taken, mut refused) = (0, 0);
    for variable in TYPES {
        let defaults = [None, Some("null"), Some(default(variable))];
        for default in defaults.into_iter().filter(|default| *default != Some("null") || !variable.ends_with('!')) {
            let written = default.map_or(String::new(), |default| format!(" = {default}"));
            let (mut marked, mut expected) = (format!("query ($v: {variable}{written}) {{\n"), Vec::new());
            for (number, (place, ty, has_default, one_of)) in places.iter().enumerate() {
                let right = allowed(variable, default, ty, *has_default, *one_of);
                let place = if right { place.replace(['‹', '›'], "") } else { place.clone() };
                marked.push_str(&format!("a{number}: {place}\n"));
                if right {
                    taken += 1;
                } else {
                    refused += 1;
                    expected.push(format!("`$v` is of type `{variable}`"));
                }
            }
            marked.push('}');
            assert!(!expected.is_empty(), "no type fits every place: {variable}");
            refused_by(&schema, &marked, &expected.iter().map(|expected| &**expected).collect::<Vec<_>>());
        }
    }
    // Both sides were tried, and often.
    assert!(taken > 500 && refused > 5000, "{taken} allowed, {refused} refused");
}

/// What is wrong with a use is said in terms of the place: that the variable may be null
/// where that is all, and else that its type is another.
#[test]
fn messages_of_usages() {
    refused("query ($v: Int) { arguments { exampleArgField(exampleArg: { b: ‹$v› }) } }", &["`$v`…`Int`…may be null…`Int!`…give it a default"]);
    refused("query ($v: Int = null) { arguments { exampleArgField(exampleArg: { b: ‹$v› }) } }", &["`$v`…`Int`…may be null…`Int!`"]);
    refused("query ($v: String) { arguments { exampleArgField(exampleArg: { b: ‹$v› }) } }", &["`$v`…`String`, and cannot stand where `Int!`"]);
    refused("query ($v: String!) { arguments { pickArgField(pickArg: { b: ‹$v› }) } }", &["`$v`…`String!`, and cannot stand where `Int`"]);
    refused("query ($v: String) { arguments { pickArgField(pickArg: { b: ‹$v› }) } }", &["`$v`…`String`, and cannot stand where `Int`"]);
    refused("query ($v: Int) { arguments { pickArgField(pickArg: { b: ‹$v› }) } }", &["`$v`…`Int`…may be null…`@oneOf`…non-null"]);
}

/// A variable for a field of a `@oneOf` input object is non-null, or has a default that is
/// not null. The object has that one field.
#[test]
fn variables_in_one_of() {
    binds("query ($v: Int!) { arguments { pickArgField(pickArg: { b: $v }) } }");
    binds("query ($v: Int = 1) { arguments { pickArgField(pickArg: { b: $v }) } }");
    binds("query ($v: Pick) { arguments { pickArgField(pickArg: $v) } }");
    refused("query ($v: Int = null) { arguments { pickArgField(pickArg: { b: ‹$v› }) } }", &["`$v`…may be null"]);
    refused("query ($b: Int!) { arguments { pickArgField(pickArg: ‹{ a: \"abc\", b: $b }›) } }", &["exactly one field"]);
    refused("query ($a: String!, $b: Int!) { arguments { pickArgField(pickArg: ‹{ a: $a, b: $b }›) } }", &["exactly one field"]);
}

/// Only the field of a `@oneOf` input object has to have a value: an item of a list given for
/// it may be null.
#[test]
fn variables_in_a_list_in_one_of() {
    binds("query ($v: String) { arguments { pickArgField(pickArg: { names: [$v] }) } }");
    refused("query ($v: [String]) { arguments { pickArgField(pickArg: { names: ‹$v› }) } }", &["`$v`…may be null…`@oneOf`"]);
}

/// A variable stands for one item of a list and one field of an object, among constants.
#[test]
fn variables_inside_values() {
    binds("query ($v: Int!) { arguments { intListArgField(intListArg: [[1, $v, 3], null, [$v]]) } }");
    binds("query ($v: [Int!]) { arguments { intListArgField(intListArg: [[1], $v]) } }");
    binds("query ($a: String, $b: Int!, $c: Color) { arguments { exampleArgField(exampleArg: { a: $a, b: $b, color: $c }) } }");
    refused("query ($v: Int) { arguments { intListArgField(intListArg: [[1, ‹$v›]]) } }", &["`$v`…may be null…`Int!`"]);
    refused("query ($v: String) { arguments { exampleArgField(exampleArg: { b: 1, color: ‹$v› }) } }", &["`$v`…`String`…`Color`"]);
}

/// One value stands for a list of it, and a variable does not: its type has to be a list.
#[test]
fn one_variable_for_a_list() {
    refused("query ($v: Boolean!) { booleanList(booleanListArg: ‹$v›) }", &["`$v`…`Boolean!`…`[Boolean!]`"]);
    refused("query ($v: Int!) { arguments { intListArgField(intListArg: [‹$v›]) } }", &["`$v`…`Int!`…`[Int!]`"]);
}

/// A variable for a custom scalar is of that scalar. Inside a value of one it is of any
/// type, as nothing is known of what is expected there.
#[test]
fn variables_for_a_custom_scalar() {
    binds("query ($v: Any) { arguments { anyArgField(anyArg: $v, required: $v) } }");
    binds("query ($v: Int, $w: [Example]) { arguments { anyArgField(anyArg: [$v, { a: $w }], required: { b: $v }) } }");
    refused("query ($v: Int) { arguments { anyArgField(anyArg: ‹$v›) } }", &["`$v`…`Int`…`Any`"]);
    refused("query ($v: Any) { arguments { intArgField(intArg: ‹$v›) } }", &["`$v`…`Any`…`Int`"]);
}

/// Each use is checked by itself: a variable may be right in one place and wrong in another,
/// and each wrong one is an error.
#[test]
fn every_usage_is_checked() {
    refused(
        "query ($v: Boolean) {
            dog { isHouseTrained(atOtherHomes: $v) name @include(if: ‹$v›) }
            arguments { nonNullBooleanArgField(nonNullBooleanArg: ‹$v›) intArgField(intArg: ‹$v›) }
        }",
        &["may be null…`Boolean!`", "may be null…`Boolean!`", "cannot stand where `Int`"],
    );
}

/// A use in a fragment is checked against the variable of each operation that reaches it.
#[test]
fn usages_in_fragments() {
    refused(
        "query A($v: Boolean) { dog { ...f } }
        query B($v: Int) { dog { ...f } }
        query C($v: Boolean!) { dog { mother { ...g } } }
        query D($v: [Boolean]) { dog { mother { ...g } } }
        fragment g on Dog { ...f }
        fragment f on Dog { isHouseTrained(atOtherHomes: ‹‹$v››) }",
        &["`$v`…`Int`…`Boolean`", "`$v`…`[Boolean]`…`Boolean`"],
    );
}

// ---------------------------------------------------------------------------------------
// The variables of a bound operation
// ---------------------------------------------------------------------------------------

/// A bound operation has its variables in the order they are written, each with its name,
/// type, default and place.
#[test]
fn variables_of_an_operation() {
    let schema = pets();
    let source = "query ($a: Int, $list: [[Int!]]! = [[1], null], $c: Color = RED, $n: String = null, $e: Example! = { b: 2, a: \"é\" }) {
        arguments { anyArgField(anyArg: [$a, $list, $c, $n, $e]) }
    }";
    let set = binds_to(&schema, source);
    let operation = set.operation(None).unwrap();
    let expected = [
        ("a", "Int", None, "$a: Int"),
        ("list", "[[Int!]]!", Some("[[1], null]"), "$list: [[Int!]]! = [[1], null]"),
        ("c", "Color", Some("RED"), "$c: Color = RED"),
        ("n", "String", Some("null"), "$n: String = null"),
        ("e", "Example!", Some("{ b: 2, a: \"é\" }"), "$e: Example! = { b: 2, a: \"é\" }"),
    ];
    assert_eq!(operation.variables().len(), expected.len());
    for (variable, (name, ty, default, text)) in operation.variables().iter().zip(expected) {
        assert_eq!(variable.name(), name);
        assert_eq!(schema.written(variable.ty()).to_string(), ty);
        assert_eq!(variable.span().text(source), text);
        assert_eq!(variable.default_value().is_some(), default.is_some(), "{name}");
        assert_eq!(operation.variable(name).map(|found| found.span()), Some(variable.span()));
    }
    let default = |name: &str| operation.variable(name).unwrap().default_value().cloned();
    let one = Value::List(vec![Value::Int("1".into())]);
    assert_eq!(default("a"), None);
    assert_eq!(default("list"), Some(Value::List(vec![one, Value::Null])));
    assert_eq!(default("c"), Some(Value::Enum("RED".into())));
    // A null default is a default.
    assert_eq!(default("n"), Some(Value::Null));
    assert_eq!(default("e"), Some(Value::Object(vec![("b".into(), Value::Int("2".into())), ("a".into(), Value::String("é".into()))])));
    assert!(operation.variable("b").is_none() && operation.variable("$a").is_none() && operation.variable("A").is_none());
}

/// Each operation has variables of its own, and one with none has none.
#[test]
fn variables_of_each_operation() {
    let schema = pets();
    let set = binds_to(
        &schema,
        "query A($x: Int, $y: Boolean) { arguments { anyArgField(anyArg: [$x, $y]) } }
        query B { dog { name } }
        query C($y: Color!) { arguments { anyArgField(anyArg: [$y]) } }",
    );
    let written = |name: &str| -> Vec<String> {
        let operation = set.operation(Some(name)).unwrap();
        operation.variables().iter().map(|variable| format!("{}: {}", variable.name(), schema.written(variable.ty()))).collect()
    };
    assert_eq!(written("A"), ["x: Int", "y: Boolean"]);
    assert_eq!(written("B"), [""; 0]);
    assert_eq!(written("C"), ["y: Color!"]);
    assert!(set.operation(Some("B")).unwrap().variable("x").is_none());
    assert!(set.operation(Some("C")).unwrap().variable("x").is_none());
}

// ---------------------------------------------------------------------------------------
// What checking a document may use
// ---------------------------------------------------------------------------------------

/// Binds `source` with a budget to the example schema.
fn within(source: &str, budget: Budget) -> Result<OperationSet, Vec<String>> {
    let document: Document = source.parse().unwrap();
    OperationSet::bind(&pets(), &document, budget).map_err(|errors| errors.iter().map(|error| error.message().to_owned()).collect())
}

/// No more errors are reported than the budget has room for. One always is: a document with
/// something wrong is refused, whatever the budget.
#[test]
fn a_budget_of_errors() {
    for (source, all) in [
        ("{ a b c }", 3),
        ("query ($a: Int, $b: Int, $c: Int) { dog { name } }", 3),
        ("{ dog { name @with(any: [$a, $b, $c]) } }", 3),
        ("{ dog { x: name x: nickname } }", 1),
    ] {
        for errors in 0..5 {
            let found = within(source, Budget { errors, ..Budget::UNLIMITED }).expect_err(source);
            assert_eq!(found.len(), errors.clamp(1, all), "{source}, {errors}: {found:#?}");
        }
    }
    assert!(within("{ dog { name } }", Budget { errors: 0, ..Budget::UNLIMITED }).is_ok());
}

/// A document binds with as much work as it takes and with any more, and with any less it is
/// refused for that alone.
#[test]
fn a_budget_of_work() {
    for (source, selections) in [
        ("{ dog { name } }", 2),
        ("{ dog { name name } dog { name } }", 5),
        ("{ dog { ...f ... { ...f } } } fragment f on Dog { name mother { name } }", 7),
    ] {
        let least = (0..200).find(|&work| within(source, Budget { work, ..Budget::UNLIMITED }).is_ok()).expect("a document this small binds");
        // Every selection is looked at where it is written, and again to compare it.
        assert!(least >= 2 * selections, "{source}: {least}");
        for work in 0..200 {
            match within(source, Budget { work, ..Budget::UNLIMITED }) {
                Ok(_) => assert!(work >= least, "{source}: {work}"),
                Err(errors) => assert!(work < least && errors.len() == 1 && says(&errors[0], "more work…budget"), "{source}, {work}: {errors:#?}"),
            }
        }
        assert!(within(source, Budget { work: 0, errors: 0 }).is_err());
    }
}

/// What cannot be bound is work too: each selection is looked at once, and then each
/// operation once with every fragment it reaches, each variable written there, each place
/// one stands where a type is expected and each spread. All the work a budget has can be
/// used.
#[test]
fn work_on_what_is_wrong() {
    for (source, wrong, least) in [
        // Four selections and one operation.
        ("{ nope { a b { c } } }", 1, 4 + 1),
        // A variable where no type is expected, and one where a type is.
        ("query ($v: Int) { nope(x: $v) }", 1, 1 + 1 + 1),
        ("query ($v: Int) { nope @with(ints: [$v]) }", 1, 1 + 1 + 2),
        // Two operations, one with two spreads and one with one, that each reach a fragment
        // with a variable in it, once.
        (
            "query A($v: Int) { a { ...f ...f } } query B($v: Int) { b { ...f } } fragment f on Query { nope(x: $v) }",
            3,
            6 + (1 + 2 + 2) + (1 + 1 + 2),
        ),
    ] {
        for work in 0..20 {
            let errors = within(source, Budget { work, ..Budget::UNLIMITED }).expect_err(source);
            assert_eq!(errors.iter().any(|error| says(error, "more work…budget")), work < least, "{source}, {work}: {errors:#?}");
            assert_eq!(errors.len(), if work < least { wrong + 1 } else { wrong }, "{source}, {work}: {errors:#?}");
        }
    }
}

/// The root of a subscription is looked at once more, for the rules it has. That is the last
/// work there is where nothing could be bound, and it too can use all that is left.
#[test]
fn work_on_a_subscription() {
    let schema: Schema = "type Query { a: Int } type Subscription { a: Int }".parse().unwrap();
    let document: Document = "subscription { nope { b } }".parse().unwrap();
    // Two selections, one operation and one selection at its root.
    let least = 2 + 1 + 1;
    for work in 0..10 {
        let errors = OperationSet::bind(&schema, &document, Budget { work, ..Budget::UNLIMITED }).unwrap_err();
        assert_eq!(errors.iter().any(|error| says(error.message(), "more work…budget")), work < least, "{work}: {errors}");
    }
}

/// Where the work runs out before the variables of an operation are looked at, nothing is
/// said of them.
#[test]
fn variables_that_are_not_looked_at() {
    let source = "query ($v: Int) { dog { name @with(any: [$a]) } }";
    // Two selections, one operation and one variable.
    let least = 2 + 1 + 1;
    for work in 0..10 {
        let errors = within(source, Budget { work, ..Budget::UNLIMITED }).unwrap_err();
        let about = |expected: &str| errors.iter().filter(|error| says(error, expected)).count();
        let expected = usize::from(work >= least);
        assert_eq!((about("`$a`…not define"), about("`$v` is never used")), (expected, expected), "{work}: {errors:#?}");
    }
}

/// Work that runs out at one operation stops the check for those after it too, though what
/// is left would be enough for them.
#[test]
fn operations_after_the_work_ran_out() {
    let source = "query A { dog { name @with(any: [$a, $a, $a, $a, $a]) } } query B($v: Int) { dog { name } }";
    let mut seen = Vec::new();
    for work in 0..20 {
        let errors = within(source, Budget { work, ..Budget::UNLIMITED }).unwrap_err();
        let about = |expected: &str| errors.iter().filter(|error| says(error, expected)).count();
        seen.push((about("`$a`…not define"), about("`$v` is never used")));
    }
    seen.dedup();
    assert_eq!(seen, [(0, 0), (5, 0), (5, 1)]);
}

/// Many operations over one large fragment are a small document and much to look at. Work
/// that is bounded refuses it, and with errors bounded too no more of them are kept.
#[test]
fn many_operations_over_one_fragment() {
    let count = 200;
    let document = |defined: &str| {
        let uses: String = (0..count).map(|number| format!("a{number}: anyArgField(anyArg: [$v]) ")).collect();
        let operations: String = (0..count).map(|number| format!("query Q{number}{defined} {{ ...f }} ")).collect();
        format!("{operations} fragment f on Query {{ arguments {{ {uses} }} }}")
    };
    let (right, wrong) = (document("($v: Int)"), document(""));
    assert!(within(&right, Budget::UNLIMITED).is_ok());
    // Enough for every selection several times, and not for every operation that reaches it.
    let errors = within(&right, Budget { work: 10 * count, ..Budget::UNLIMITED }).unwrap_err();
    assert!(errors.len() == 1 && says(&errors[0], "more work…budget"), "{errors:#?}");
    assert_eq!(within(&wrong, Budget::UNLIMITED).unwrap_err().len(), count * count);
    let errors = within(&wrong, Budget { errors: 3, ..Budget::UNLIMITED }).unwrap_err();
    assert!(errors.len() == 3 && errors.iter().all(|error| says(error, "`$v`…not define")), "{errors:#?}");
}

/// Following spreads is work too, also of a fragment that was reached before.
#[test]
fn many_operations_over_many_spreads() {
    let count = 200;
    let operations: String = (0..count).map(|number| format!("query Q{number} {{ ...f }} ")).collect();
    let source = format!("{operations} fragment f on Query {{ {} }} fragment g on Query {{ dog {{ name }} }}", "...g ".repeat(count));
    assert!(within(&source, Budget::UNLIMITED).is_ok());
    let errors = within(&source, Budget { work: 10 * count, ..Budget::UNLIMITED }).unwrap_err();
    assert!(errors.len() == 1 && says(&errors[0], "more work…budget"), "{errors:#?}");
}

/// One operation with many wrong uses has no more errors than the budget has room for, and
/// they are the first of their kind.
#[test]
fn many_wrong_uses_in_one_operation() {
    let uses: String = (0..1000).map(|number| format!("$v{number} ")).collect();
    for source in [
        // Not defined, of another type, and not used.
        format!("{{ arguments {{ anyArgField(anyArg: [{uses}]) }} }}"),
        format!("query ({}) {{ arguments {{ intListArgField(intListArg: [[{uses}]]) }} }}", uses.replace(' ', ": String ")),
        format!("query ({}) {{ dog {{ name }} }}", uses.replace(' ', ": Int ")),
    ] {
        assert_eq!(within(&source, Budget::UNLIMITED).unwrap_err().len(), 1000);
        assert_eq!(within(&source, Budget { errors: 7, ..Budget::UNLIMITED }).unwrap_err().len(), 7);
    }
}

/// A message is of bounded length however long the names in it are, and still ends in what
/// is wrong.
#[test]
fn long_names_in_messages() {
    let long = "n".repeat(5000);
    for (source, expected) in [
        (format!("query {long} {{ dog {{ isHouseTrained(atOtherHomes: $v) }} }}"), "`$v` is used…does not define it"),
        (format!("{{ dog {{ isHouseTrained(atOtherHomes: ${long}) }} }}"), "is used…does not define it"),
        (format!("query (${long}: Int) {{ dog {{ name }} }}"), "is never used"),
        (
            format!("query (${long}: Int) {{ dog {{ isHouseTrained(atOtherHomes: ${long}) }} }}"),
            "`Int`, and cannot stand where `Boolean` is expected",
        ),
    ] {
        let errors = within(&source, Budget::UNLIMITED).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].chars().count() < 400, "{errors:#?}");
        assert!(says(&errors[0], expected), "{errors:#?}");
    }
}

/// The time that a document takes grows with its length and not with the square of it: with
/// many variables, and with many fields in one object. No budget is needed for that. With
/// one it holds also for what is much to look at: many operations over many spreads, and a
/// long name that many errors would quote.
#[test]
fn time_grows_with_length() {
    let schema = pets();
    let variables = |count: usize| {
        let definitions: String = (0..count).map(|number| format!("$v{number}:Int ")).collect();
        let uses: String = (0..count).map(|number| format!("$v{number} ")).collect();
        format!("query ({definitions}) {{ arguments {{ anyArgField(anyArg: [{uses}]) }} }}")
    };
    let fields = |count: usize| {
        let fields: String = (0..count).map(|number| format!("f{number}: 1 ")).collect();
        format!("{{ arguments {{ anyArgField(anyArg: {{ {fields} }}) }} }}")
    };
    let spreads = |count: usize| {
        let operations: String = (0..count).map(|number| format!("query Q{number} {{ ...f }} ")).collect();
        format!("{operations} fragment f on Query {{ {} }} fragment g on Query {{ dog {{ name }} }}", "...g ".repeat(count))
    };
    let name = |count: usize| format!("query {} {{ arguments {{ anyArgField(anyArg: [{}]) }} }}", "Q".repeat(500 * count), "$v ".repeat(count));
    let run = |document: &Document, budget: Budget, binds: bool| {
        let start = Instant::now();
        let bound = OperationSet::bind(&schema, document, budget);
        let time = start.elapsed();
        assert_eq!(bound.is_ok(), binds);
        time
    };
    let unlimited = |_| Budget::UNLIMITED;
    let bounded = |count: usize| Budget { work: 10 * count, errors: 1 };
    // Eight times the length takes about eight times as long. The square of it would be 64.
    // Each case: its name, the document and the budget for a length, and whether it binds.
    type Case<'a> = (&'a str, &'a dyn Fn(usize) -> String, &'a dyn Fn(usize) -> Budget, bool);
    let cases: [Case<'_>; 4] = [
        ("variables", &variables, &unlimited, true),
        ("fields", &fields, &unlimited, true),
        ("spreads", &spreads, &bounded, false),
        ("name", &name, &bounded, false),
    ];
    for (what, source, budget, binds) in cases {
        let (short, long): (Document, Document) = (source(1_000).parse().unwrap(), source(8_000).parse().unwrap());
        // The fastest run of each is the one that the rest of the machine disturbed least.
        // Where it is busy, it takes more runs to see one that was left alone.
        let (mut fastest_short, mut fastest_long) = (Duration::MAX, Duration::MAX);
        let mut ratio = f64::INFINITY;
        let start = Instant::now();
        for round in 0.. {
            fastest_short = fastest_short.min(run(&short, budget(1_000), binds));
            fastest_long = fastest_long.min(run(&long, budget(8_000), binds));
            ratio = fastest_long.as_secs_f64() / fastest_short.as_secs_f64();
            if round >= 5 && (ratio < 24.0 || start.elapsed() > Duration::from_secs(10)) {
                break;
            }
        }
        assert!(ratio < 24.0, "{what}: eight times the length takes {ratio:.1} times as long");
    }
}
