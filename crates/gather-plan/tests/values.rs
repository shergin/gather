//! Arguments and values: an argument has to be one that is defined, be given once, and be
//! given where it is required; a value has to be one of the type of the place it stands in.
//! That holds for the arguments of fields and of directives, for what is inside lists and
//! input objects, and for the defaults of variables.

use gather_plan::{Budget, Error, OperationSet};
use gather_schema::Schema;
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

/// The example schema of the specification's section on validation, with its additions, and
/// directives with arguments.
fn pets() -> Schema {
    "
    type Query {
        dog: Dog
        findDog(searchBy: FindDogInput): Dog
        pet: Pet
        arguments: Arguments
    }
    type Mutation { addPet(pet: PetInput!): Pet addPets(pets: [PetInput!]!): [Pet] }
    enum DogCommand { SIT DOWN HEEL }
    type Dog implements Pet {
        name(upper: Boolean): String!
        nickname: String
        barkVolume: Int
        doesKnowCommand(dogCommand: DogCommand!): Boolean!
        isHouseTrained(atOtherHomes: Boolean): Boolean!
    }
    interface Pet { name(upper: Boolean): String! }
    type Cat implements Pet { name(upper: Boolean): String! }
    input FindDogInput { name: String owner: String }
    input CatInput { name: String! nickname: String meowVolume: Int }
    input DogInput { name: String! nickname: String barkVolume: Int }
    input PetInput @oneOf { cat: CatInput dog: DogInput }
    type Arguments {
        multipleRequirements(x: Int!, y: Int!): Int!
        booleanArgField(booleanArg: Boolean): Boolean
        floatArgField(floatArg: Float): Float
        intArgField(intArg: Int): Int
        nonNullBooleanArgField(nonNullBooleanArg: Boolean!): Boolean!
        booleanListArgField(booleanListArg: [Boolean]!): [Boolean]
        optionalNonNullBooleanArgField(optionalBooleanArg: Boolean! = false): Boolean!
    }
    directive @needs(x: Int!, y: Int!) on FIELD
    directive @optional(x: Int! = 1, y: Int) on FIELD
    "
    .parse()
    .unwrap()
}

/// The document binds to the example schema.
#[track_caller]
fn binds(source: &str) {
    binds_to(&pets(), source);
}

/// The document is refused by the example schema. See [`refused_by`].
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    refused_by(&pets(), marked, expected);
}

/// A document with `selection` in a fragment on `ty`, as the specification writes many of
/// its examples, and with an operation that spreads it.
fn fragment(ty: &str, selection: &str) -> String {
    let field = if ty == "Dog" { "dog" } else { "arguments" };
    format!("{{ {field} {{ ...example }} }}\nfragment example on {ty} {{\n  {selection}\n}}")
}

/// The types that the tables below use.
const TYPES: &str = "
    scalar Any
    enum Color { RED GREEN }
    input Example { a: String b: Int! }
    input Point { x: Int! y: Int! = 0 color: Color }
    input Line { from: Point! to: Point through: [Point!] }
    input Tree { value: Int! children: [Tree!] }
    input Pick @oneOf { a: String b: Int point: Point more: [Pick!] }";

/// A schema with the type `ty` everywhere a value can be given, and a document that gives
/// `value` in each of those places: the default of a variable, an argument of a field and
/// of a directive, an item of a list and a field of an input object.
fn everywhere(ty: &str, value: &str) -> (Schema, String) {
    let schema = format!(
        "directive @given(x: {ty}) on FIELD
        input Holder {{ x: {ty} }}
        type Query {{ given(x: {ty}): Int list(x: [{ty}]): Int object(x: Holder): Int }}
        {TYPES}"
    );
    let document = format!(
        "query ($v: {ty} = {value}) {{
            a: given(x: {value}) @given(x: {value})
            b: given(x: $v)
            c: list(x: [{value}])
            d: object(x: {{ x: {value} }})
        }}"
    );
    (schema.parse().unwrap_or_else(|errors| panic!("{schema}\nis refused:\n{errors}")), document)
}

/// Each value is one of type `ty`.
#[track_caller]
fn fits(ty: &str, values: &[&str]) {
    for value in values {
        let (schema, document) = everywhere(ty, value);
        binds_to(&schema, &document);
    }
}

/// Each value is not one of type `ty`. The error is about the whole value, or about the part
/// of it that is marked, and names the problem that stands beside the value.
#[track_caller]
fn does_not_fit(ty: &str, values: &[(&str, &str)]) {
    for (value, problem) in values {
        let marked = if value.contains('‹') { (*value).to_owned() } else { format!("‹{value}›") };
        let (schema, document) = everywhere(ty, &marked);
        let places = [format!("`{ty}`"), format!("`{ty}`"), format!("`{ty}`"), format!("`[{ty}]`"), "`Holder`…in field `x`".to_owned()];
        let expected = places.map(|place| format!("{place}…{problem}"));
        refused_by(&schema, &document, &expected.each_ref().map(|expected| &**expected));
    }
}

// ---------------------------------------------------------------------------------------
// Argument names
// ---------------------------------------------------------------------------------------

/// An argument that is defined can be given, to a field and to a directive.
#[test]
fn defined_arguments() {
    binds(&fragment("Dog", "doesKnowCommand(dogCommand: SIT)"));
    binds(&fragment("Dog", "isHouseTrained(atOtherHomes: true) @include(if: true)"));
}

/// An argument that a field does not define is refused, at its name.
#[test]
fn undefined_argument_of_a_field() {
    refused(
        &fragment("Dog", "‹doesKnowCommand›(‹command›: CLEAN_UP_HOUSE)"),
        &["`Dog.doesKnowCommand` needs…`dogCommand`", "`Dog.doesKnowCommand` has no argument `command`"],
    );
    refused(&fragment("Dog", "nickname(‹x›: 1, ‹y›: 2)"), &["`Dog.nickname` has no argument `x`", "`Dog.nickname` has no argument `y`"]);
    // Names are compared with their case.
    refused(&fragment("Dog", "isHouseTrained(‹atotherhomes›: true)"), &["no argument `atotherhomes`"]);
}

/// An argument that a directive does not define is refused, at its name.
#[test]
fn undefined_argument_of_a_directive() {
    refused(
        &fragment("Dog", "isHouseTrained(atOtherHomes: true) ‹@include(‹unless›: false)›"),
        &["`@include` needs…`if`", "`@include` has no argument `unless`"],
    );
    refused(&fragment("Dog", "nickname @optional(‹z›: 1)"), &["`@optional` has no argument `z`"]);
}

/// An argument of the field is no argument of a directive on it, nor the other way round.
#[test]
fn arguments_belong_to_what_they_are_given_to() {
    refused(
        &fragment("Dog", "isHouseTrained(‹x›: 1) @optional(‹atOtherHomes›: true)"),
        &["`Dog.isHouseTrained` has no argument `x`", "`@optional` has no argument `atOtherHomes`"],
    );
}

/// The arguments of a field that is selected from an interface are those the interface has.
#[test]
fn arguments_of_an_interface_field() {
    binds("{ pet { name(upper: true) } }");
    refused("{ pet { name(‹lower›: true) } }", &["`Pet.name` has no argument `lower`"]);
}

/// The fields of introspection have arguments like any other.
#[test]
fn arguments_of_introspection() {
    binds("{ __type(name: \"Dog\") { fields(includeDeprecated: true) { name } } }");
    refused("{ ‹__type› { name } }", &["`Query.__type` needs…`name`"]);
    refused("{ __type(name: ‹1›) { name } }", &["`String!`…an integer"]);
    refused("{ __typename(‹x›: 1) }", &["`Query.__typename` has no argument `x`"]);
}

/// The order of arguments does not matter.
#[test]
fn arguments_in_any_order() {
    binds(&fragment("Arguments", "multipleRequirements(x: 1, y: 2)"));
    binds(&fragment("Arguments", "multipleRequirements(y: 2, x: 1)"));
}

// ---------------------------------------------------------------------------------------
// Argument uniqueness
// ---------------------------------------------------------------------------------------

/// An argument is given once, to a field and to a directive. Each time more is an error, the
/// same value or not.
#[test]
fn arguments_are_unique() {
    refused(&fragment("Arguments", "intArgField(intArg: 1, ‹intArg›: 1)"), &["`Arguments.intArgField`…`intArg` twice"]);
    refused(&fragment("Arguments", "intArgField(intArg: 1, ‹intArg›: 2, ‹intArg›: 3)"), &["`intArg` twice", "`intArg` twice"]);
    refused(&fragment("Dog", "nickname @include(if: true, ‹if›: false)"), &["`@include`…`if` twice"]);
}

/// An argument that is given again is still checked against its type.
#[test]
fn values_of_an_argument_given_twice() {
    refused(&fragment("Arguments", "intArgField(intArg: 1, ‹intArg›: ‹\"1\"›)"), &["`intArg` twice", "`Int`…a string"]);
    refused(&fragment("Arguments", "intArgField(intArg: ‹true›, ‹intArg›: ‹\"1\"›)"), &["a boolean", "`intArg` twice", "a string"]);
    refused(&fragment("Dog", "nickname @include(if: true, ‹if›: ‹null›)"), &["`if` twice", "`Boolean!` cannot be null"]);
}

/// An argument that is given twice and does not exist has no two errors at one place.
#[test]
fn an_undefined_argument_given_twice() {
    let document: Document = "{ dog { nickname(x: 1, x: 2) } }".parse().unwrap();
    let errors = OperationSet::bind(&pets(), &document, Budget::UNLIMITED).unwrap_err();
    assert!(errors.iter().any(|error| says(error.message(), "`Dog.nickname` has no argument `x`")), "{errors}");
    for (number, error) in errors.iter().enumerate() {
        assert!(errors[..number].iter().all(|other| other.span() != error.span()), "{errors}");
    }
}

/// The same argument can be given to two fields, and to a field and its directive.
#[test]
fn arguments_are_unique_where_they_are_given() {
    binds("{ arguments { a: multipleRequirements(x: 1, y: 2) @needs(x: 1, y: 2) b: multipleRequirements(x: 1, y: 2) } }");
}

// ---------------------------------------------------------------------------------------
// Required arguments
// ---------------------------------------------------------------------------------------

/// An argument that is non-null and has no default has to be given. The error is at the name
/// of the field, not at its alias.
#[test]
fn required_arguments_of_a_field() {
    binds(&fragment("Arguments", "booleanArgField(booleanArg: true)"));
    binds(&fragment("Arguments", "nonNullBooleanArgField(nonNullBooleanArg: true)"));
    refused(&fragment("Arguments", "‹nonNullBooleanArgField›"), &["`Arguments.nonNullBooleanArgField` needs…`nonNullBooleanArg`"]);
    refused(&fragment("Arguments", "alias: ‹nonNullBooleanArgField›"), &["needs…`nonNullBooleanArg`"]);
    refused(&fragment("Arguments", "a: ‹multipleRequirements›(x: 1) b: ‹multipleRequirements›(y: 1)"), &["needs…argument `y`", "needs…argument `x`"]);
}

/// Each required argument that is missing is an error of its own.
#[test]
fn every_missing_argument_is_reported() {
    refused(&fragment("Arguments", "‹‹multipleRequirements››"), &["needs…`x`", "needs…`y`"]);
    refused(&fragment("Dog", "nickname ‹‹@needs››"), &["`@needs` needs…`x`", "`@needs` needs…`y`"]);
}

/// The `null` literal is no value for a required argument, and is one error.
#[test]
fn null_for_a_required_argument() {
    refused(&fragment("Arguments", "nonNullBooleanArgField(nonNullBooleanArg: ‹null›)"), &["`Boolean!` cannot be null"]);
    refused(&fragment("Dog", "nickname @include(if: ‹null›)"), &["`Boolean!` cannot be null"]);
}

/// An argument that is nullable, or that has a default, need not be given.
#[test]
fn optional_arguments() {
    binds(&fragment("Arguments", "booleanArgField"));
    binds(&fragment("Arguments", "booleanArgField(booleanArg: null)"));
    binds(&fragment("Arguments", "optionalNonNullBooleanArgField"));
    binds(&fragment("Dog", "nickname @optional"));
    binds(&fragment("Dog", "nickname @optional(y: null)"));
}

/// A default lets an argument be left out, and does not let it be null.
#[test]
fn null_where_there_is_a_default() {
    refused(&fragment("Arguments", "optionalNonNullBooleanArgField(optionalBooleanArg: ‹null›)"), &["`Boolean!` cannot be null"]);
    refused(&fragment("Dog", "nickname @optional(x: ‹null›)"), &["`Int!` cannot be null"]);
}

/// A directive needs its required arguments, wherever it is applied.
#[test]
fn required_arguments_of_a_directive() {
    binds(&fragment("Dog", "nickname @needs(x: 1, y: 2)"));
    refused(&fragment("Dog", "nickname ‹@needs(y: 2)›"), &["`@needs` needs…`x`"]);
    refused("{ dog { ... ‹@skip› { nickname } } }", &["`@skip` needs…`if`"]);
}

// ---------------------------------------------------------------------------------------
// Scalars
// ---------------------------------------------------------------------------------------

/// An `Int` is an integer of 32 bits.
#[test]
fn int() {
    fits("Int", &["0", "-0", "1", "-1", "2147483647", "-2147483648", "null"]);
    does_not_fit(
        "Int",
        &[
            ("2147483648", "`2147483648`…32 bits"),
            ("-2147483649", "`-2147483649`…32 bits"),
            ("99999999999999999999999999", "32 bits"),
            ("1.0", "a number…`Int`"),
            ("1e3", "a number…`Int`"),
            ("\"1\"", "a string…`Int`"),
            ("\"\"\"1\"\"\"", "a string…`Int`"),
            ("true", "a boolean…`Int`"),
            ("RED", "an enum value…`Int`"),
            ("[1]", "a list…`Int`"),
            ("{ a: 1 }", "an object…`Int`"),
        ],
    );
}

/// A `Float` is any finite number, written as an integer or not.
#[test]
fn float() {
    fits("Float", &["1.5", "-1.5", "1e3", "1.5E-3", "0", "123", "-123", "99999999999999999999999999", "1.7976931348623157e308", "null"]);
    does_not_fit(
        "Float",
        &[
            ("1e400", "`1e400`…finite"),
            ("-1e400", "`-1e400`…finite"),
            ("\"1.5\"", "a string…`Float`"),
            ("true", "a boolean…`Float`"),
            ("RED", "an enum value…`Float`"),
            ("[1.5]", "a list…`Float`"),
            ("{ a: 1 }", "an object…`Float`"),
        ],
    );
    does_not_fit("Float", &[(&"9".repeat(400), "finite")]);
}

/// A `String` is a string, in either form.
#[test]
fn string() {
    fits("String", &["\"\"", "\"text\"", "\"\"\"a block\"\"\"", "\"\\u00e9 é\"", "null"]);
    does_not_fit(
        "String",
        &[
            ("1", "an integer…`String`"),
            ("1.5", "a number…`String`"),
            ("true", "a boolean…`String`"),
            ("RED", "an enum value…`String`"),
            ("[\"a\"]", "a list…`String`"),
            ("{ a: 1 }", "an object…`String`"),
        ],
    );
}

/// A `Boolean` is `true` or `false`.
#[test]
fn boolean() {
    fits("Boolean", &["true", "false", "null"]);
    does_not_fit(
        "Boolean",
        &[
            ("1", "an integer…`Boolean`"),
            ("0.0", "a number…`Boolean`"),
            ("\"true\"", "a string…`Boolean`"),
            ("TRUE", "an enum value…`Boolean`"),
            ("[true]", "a list…`Boolean`"),
            ("{ a: true }", "an object…`Boolean`"),
        ],
    );
}

/// An `ID` is a string or an integer of any size, and no other number.
#[test]
fn id() {
    fits("ID", &["\"4\"", "\"\"", "4", "-4", "99999999999999999999999999", "null"]);
    does_not_fit(
        "ID",
        &[
            ("4.0", "a number…`ID`"),
            ("4e0", "a number…`ID`"),
            ("true", "a boolean…`ID`"),
            ("RED", "an enum value…`ID`"),
            ("[4]", "a list…`ID`"),
            ("{ a: 4 }", "an object…`ID`"),
        ],
    );
}

/// Any value may be one of a custom scalar, but null where the type is non-null.
#[test]
fn custom_scalar() {
    fits("Any", &["1", "1.5", "1e400", "\"a\"", "true", "RED", "null", "[1, \"a\", null, [RED]]", "{ a: 1, b: { a: [null] } }", "{}", "[]"]);
    fits("Any!", &["1", "[null]", "{ a: null }"]);
    does_not_fit("Any!", &[("null", "`Any!` cannot be null")]);
}

/// The fields of an object are unique in every document, also where the object is a value of
/// a custom scalar.
#[test]
fn fields_are_unique_in_a_custom_scalar() {
    let twice = "`a`…twice";
    does_not_fit(
        "Any",
        &[
            ("{ a: 1, a: ‹2› }", twice),
            ("{ a: 1, b: 2, a: ‹null› }", twice),
            ("[{ b: { a: 1, a: ‹1› } }]", twice),
            ("[1, [2, { a: 1, a: ‹[1]› }], 3]", twice),
            ("{ b: 1, c: { d: [{ a: 1 }, { a: 1, a: ‹{ a: 1 }› }] } }", twice),
        ],
    );
    does_not_fit("Any!", &[("{ a: 1, a: ‹2› }", twice)]);
    // Objects beside each other and inside each other have fields of their own.
    fits("Any", &["[{ a: 1 }, { a: 1 }]", "{ a: { a: { a: 1 } }, b: { a: 1 } }"]);
}

// ---------------------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------------------

/// An enum takes one of its own names, written as a name.
#[test]
fn enums() {
    fits("Color", &["RED", "GREEN", "null"]);
    does_not_fit(
        "Color",
        &[
            ("BLUE", "`Color` has no value `BLUE`"),
            ("red", "`Color` has no value `red`"),
            ("\"RED\"", "a string…`Color`, an enum"),
            ("true", "a boolean…`Color`, an enum"),
            ("0", "an integer…`Color`, an enum"),
            ("0.5", "a number…`Color`, an enum"),
            ("[RED]", "a list…`Color`, an enum"),
            ("{ RED: 1 }", "an object…`Color`, an enum"),
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Null
// ---------------------------------------------------------------------------------------

/// A non-null type takes what its nullable type takes, and not null.
#[test]
fn non_null() {
    fits("Int!", &["1"]);
    fits("Color!", &["RED"]);
    fits("Example!", &["{ b: 1 }"]);
    for ty in ["Int!", "Float!", "String!", "Boolean!", "ID!", "Color!", "Example!", "Pick!", "[Int]!"] {
        does_not_fit(ty, &[("null", &format!("`{ty}` cannot be null"))]);
    }
    does_not_fit("Int!", &[("\"1\"", "a string…`Int`")]);
    does_not_fit("Color!", &[("BLUE", "`Color` has no value `BLUE`")]);
}

/// A nullable type of any kind takes null.
#[test]
fn nullable() {
    for ty in ["Int", "Float", "String", "Boolean", "ID", "Any", "Color", "Example", "Pick", "[Int]", "[Int!]", "[[Int!]!]"] {
        fits(ty, &["null"]);
    }
}

/// Null is refused at the level of a list that is non-null, and at no other.
#[test]
fn null_in_lists() {
    fits("[Int]", &["null", "[null]", "[1, null]"]);
    fits("[Int]!", &["[null]", "[]", "[1, null]"]);
    fits("[Int!]", &["null", "[]", "[1]"]);
    fits("[[Int!]]", &["null", "[null]", "[[1], null]"]);
    fits("[[Int]!]", &["null", "[[null]]"]);
    does_not_fit("[Int]!", &[("null", "`[Int]!` cannot be null")]);
    does_not_fit("[Int!]", &[("[1, ‹null›]", "`Int!` cannot be null")]);
    does_not_fit("[Int!]!", &[("null", "`[Int!]!` cannot be null"), ("[1, 2, ‹null›]", "`Int!` cannot be null")]);
    does_not_fit("[[Int!]]", &[("[[1], [‹null›]]", "`Int!` cannot be null")]);
    does_not_fit("[[Int]!]", &[("[[1], ‹null›]", "`[Int]!` cannot be null")]);
    does_not_fit(
        "[[Int!]!]!",
        &[("null", "`[[Int!]!]!` cannot be null"), ("[‹null›]", "`[Int!]!` cannot be null"), ("[[‹null›]]", "`Int!` cannot be null")],
    );
}

// ---------------------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------------------

/// A list takes a list whose items are all of its item type, however long.
#[test]
fn lists() {
    fits("[Int]", &["[]", "[1]", "[1, 2, 3]"]);
    fits("[[Int]]", &["[]", "[[]]", "[[1], [2, 3]]"]);
    fits("[Color!]", &["[RED, GREEN, RED]"]);
    fits("[Any]", &["[1, \"a\", { b: [2] }]"]);
    does_not_fit("[Int]", &[("[1, ‹\"b\"›]", "a string…`Int`"), ("[‹true›, 2]", "a boolean…`Int`"), ("[‹[1]›]", "a list…`Int`")]);
    does_not_fit("[[Int]]", &[("[[1], [‹\"b\"›]]", "a string…`Int`"), ("[[1, ‹[2]›]]", "a list…`Int`")]);
    does_not_fit("[Color!]", &[("[RED, ‹BLUE›]", "`Color` has no value `BLUE`")]);
}

/// One value stands for a list of that one, at every level.
#[test]
fn one_value_for_a_list() {
    fits("[Int]", &["1"]);
    fits("[Int!]!", &["1"]);
    fits("[[Int]]", &["1", "[1, 2, 3]", "[1, null, 3]", "[1, [2]]"]);
    fits("[[[Int!]!]!]!", &["1", "[1]", "[[1]]", "[1, [2, [3]]]"]);
    fits("[Color]", &["RED"]);
    fits("[Example]", &["{ b: 1 }"]);
    fits("[Pick!]", &["{ a: \"a\" }"]);
    does_not_fit("[Int]", &[("\"b\"", "a string…`Int`")]);
    does_not_fit("[[Int]]", &[("\"b\"", "a string…`Int`"), ("[1, ‹\"b\"›]", "a string…`Int`")]);
    does_not_fit("[Example]", &[("{ a: \"abc\" }", "`b` of `Example` is required")]);
}

/// Of a value with several things wrong in it the first is reported, once.
#[test]
fn the_first_thing_wrong_in_a_value() {
    does_not_fit("[Int]", &[("[1, ‹\"b\"›, true]", "a string…`Int`")]);
}

// ---------------------------------------------------------------------------------------
// Input objects
// ---------------------------------------------------------------------------------------

/// An input object takes an object with fields that it has, each of its type.
#[test]
fn input_objects() {
    fits("Example", &["{ a: \"abc\", b: 123 }", "{ b: 123, a: \"abc\" }", "{ a: null, b: 123 }", "{ b: 123 }"]);
    does_not_fit(
        "Example",
        &[
            ("\"abc123\"", "a string…`Example`, an input object"),
            ("1", "an integer…`Example`"),
            ("1.5", "a number…`Example`"),
            ("true", "a boolean…`Example`"),
            ("RED", "an enum value…`Example`"),
            ("[{ b: 1 }]", "a list…`Example`"),
            ("{ a: \"abc\", b: ‹\"123\"› }", "in field `b`…a string…`Int`"),
            ("{ a: \"abc\", b: ‹null› }", "in field `b`…`Int!` cannot be null"),
        ],
    );
}

/// A field that the input object does not have is refused, at any depth.
#[test]
fn undefined_input_fields() {
    does_not_fit("Example", &[("{ b: 123, c: ‹\"xyz\"› }", "`Example` has no field `c`")]);
    does_not_fit("Example", &[("{ b: 123, A: ‹\"abc\"› }", "`Example` has no field `A`")]);
    does_not_fit("Line", &[("{ from: { x: 1, z: ‹2› } }", "in field `from`…`Point` has no field `z`")]);
    does_not_fit("Line", &[("{ from: { x: 1 }, through: [{ x: 1 }, { x: 1, z: ‹2› }] }", "in field `through`…`Point` has no field `z`")]);
}

/// A field is given once in an object, the same value or not, at any depth.
#[test]
fn input_fields_are_unique() {
    does_not_fit("Example", &[("{ b: 1, b: ‹1› }", "`b`…twice"), ("{ a: \"a\", b: 1, a: ‹null› }", "`a`…twice")]);
    does_not_fit("Line", &[("{ from: { x: 1, x: ‹2› } }", "in field `from`…`x`…twice")]);
    // Two objects have fields of their own.
    fits("Line", &["{ from: { x: 1 }, to: { x: 1 } }"]);
}

/// A field that is non-null and has no default has to be given, at any depth. The error is at
/// the object that is without it.
#[test]
fn required_input_fields() {
    fits("Point", &["{ x: 1 }", "{ x: 1, y: 2, color: RED }", "{ x: 1, color: null }"]);
    does_not_fit(
        "Point",
        &[
            ("{}", "`x` of `Point` is required"),
            ("{ y: 1 }", "`x` of `Point` is required"),
            ("{ x: 1, y: ‹null› }", "in field `y`…`Int!` cannot be null"),
        ],
    );
    does_not_fit("Example", &[("{ a: \"abc\" }", "`b` of `Example` is required")]);
    does_not_fit(
        "Line",
        &[
            ("{ to: { x: 1 } }", "`from` of `Line` is required"),
            ("{ from: ‹{ y: 1 }› }", "in field `from`…`x` of `Point` is required"),
            ("{ from: { x: 1 }, to: ‹{}› }", "in field `to`…`x` of `Point` is required"),
            ("{ from: { x: 1 }, through: [{ x: 1 }, ‹{}›] }", "in field `through`…`x` of `Point` is required"),
        ],
    );
}

/// What is wrong is found however deep it is, and the error says the way to it.
#[test]
fn deep_input_objects() {
    fits("Tree", &["{ value: 1, children: [{ value: 2, children: { value: 3 } }, { value: 4, children: null }] }"]);
    does_not_fit(
        "Tree",
        &[
            (
                "{ value: 1, children: [{ value: 2, children: { value: ‹\"3\"› } }] }",
                "in field `children`…in field `children`…in field `value`…a string",
            ),
            ("{ value: 1, children: [{ value: 2 }, ‹null›] }", "in field `children`…`Tree!` cannot be null"),
        ],
    );
}

/// A `@oneOf` input object takes exactly one field, which is not null.
#[test]
fn one_of() {
    fits("Pick", &["{ a: \"abc\" }", "{ b: 123 }", "{ point: { x: 1 } }", "{ more: [] }", "{ more: { b: 1 } }", "null"]);
    let one = "`Pick`…exactly one field";
    does_not_fit(
        "Pick",
        &[
            ("{}", one),
            // The one field that is null is what is wrong, and not the object around it.
            ("{ a: ‹null› }", one),
            ("{ point: ‹null› }", one),
            ("{ more: [{ a: \"a\" }, { b: ‹null› }] }", one),
            ("{ a: \"abc\", b: 123 }", one),
            ("{ a: \"abc\", b: null }", one),
            ("{ a: null, b: 123 }", one),
            ("{ a: ‹456›, b: \"xyz\" }", "in field `a`…an integer…`String`"),
            ("{ a: ‹456› }", "in field `a`…an integer…`String`"),
            ("{ c: ‹1› }", "`Pick` has no field `c`"),
            ("{ point: ‹{}› }", "in field `point`…`x` of `Point` is required"),
            ("{ more: [{ a: \"a\" }, ‹{}›] }", one),
            ("{ more: ‹{ a: \"a\", b: 1 }› }", one),
            ("\"abc\"", "a string…`Pick`"),
        ],
    );
}

/// The fields of an input object that is not `@oneOf` can all be given, or none of them.
#[test]
fn not_one_of() {
    binds("{ findDog(searchBy: {}) { name } }");
    binds("{ findDog(searchBy: { name: null }) { name } }");
    binds("{ findDog(searchBy: { name: \"Fido\", owner: \"Ann\" }) { name } }");
}

// ---------------------------------------------------------------------------------------
// The specification's examples of values
// ---------------------------------------------------------------------------------------

/// The examples of values that are of the right type.
#[test]
fn examples_of_values() {
    binds(&fragment("Arguments", "booleanArgField(booleanArg: true)"));
    binds(&fragment("Arguments", "floatArgField(floatArg: 123)"));
    binds("query goodComplexDefaultValue($search: FindDogInput = { name: \"Fido\" }) { findDog(searchBy: $search) { name } }");
    binds("mutation addPet($pet: PetInput! = { cat: { name: \"Brontie\" } }) { addPet(pet: $pet) { name } }");
    binds("{ findDog(searchBy: { name: \"Fido\" }) { name } }");
}

/// The counter-examples: values that are not.
#[test]
fn counter_examples_of_values() {
    refused(&fragment("Arguments", "intArgField(intArg: ‹\"123\"›)"), &["`Int`…a string"]);
    refused("query badComplexValue { findDog(searchBy: { name: ‹123› }) { name } }", &["`FindDogInput`…in field `name`…an integer…`String`"]);
    refused("mutation oneOfWithNoFields { addPet(pet: ‹{}›) { name } }", &["`PetInput` takes exactly one field"]);
    // The variable is wrong by itself too: it may be null.
    refused(
        "mutation oneOfWithTwoFields($dog: DogInput) { addPet(pet: ‹{ cat: { name: \"Brontie\" }, dog: ‹$dog› }›) { name } }",
        &["`PetInput` takes exactly one field", "`$dog`…may be null…`@oneOf`"],
    );
    refused(
        "mutation oneOfWithTwoFields($dog: DogInput!) { addPet(pet: ‹{ cat: { name: \"Brontie\" }, dog: $dog }›) { name } }",
        &["`PetInput` takes exactly one field"],
    );
    refused(
        "mutation listOfOneOfWithNullableVariable($dog: DogInput) { addPets(pets: [{ dog: ‹$dog› }]) { name } }",
        &["`$dog`…may be null…`@oneOf`"],
    );
    refused("{ findDog(searchBy: { favoriteCookieFlavor: ‹\"Bacon\"› }) { name } }", &["`FindDogInput` has no field `favoriteCookieFlavor`"]);
    refused("{ findDog(searchBy: { name: \"a\", name: ‹\"b\"› }) { name } }", &["`name`…twice"]);
}

// ---------------------------------------------------------------------------------------
// Defaults of variables
// ---------------------------------------------------------------------------------------

/// The default of a variable is a value of the variable's type, not of the type of the place
/// the variable stands in.
#[test]
fn defaults_are_of_the_type_of_the_variable() {
    refused("query ($x: Int! = ‹null›) { arguments { intArgField(intArg: $x) } }", &["`Int!` cannot be null"]);
    refused("query ($x: Int = ‹\"1\"›) { arguments { intArgField(intArg: $x) } }", &["`Int`…a string"]);
    refused("query ($x: Int = ‹1.5›) { arguments { floatArgField(floatArg: ‹$x›) } }", &["`Int`…a number", "`$x`…`Int`…`Float`"]);
    refused(
        "mutation ($pet: PetInput! = ‹{ cat: { name: \"a\" }, dog: { name: \"b\" } }›) { addPet(pet: $pet) { name } }",
        &["`PetInput` takes exactly one field"],
    );
}

/// The default of a variable is constant: a document with a variable in one is not read.
#[test]
fn defaults_are_constant() {
    for default in ["$x", "[$x]", "{ a: $x }"] {
        let source = format!("query ($x: Int, $y: Any = {default}) {{ a }}");
        let error = source.parse::<Document>().expect_err("a default with a variable in it");
        let place = source.rfind("$x").unwrap() as u32 + 1;
        assert_eq!(error.location(), Location { line: 1, column: place }, "{source}\n{error}");
        assert!(says(&error.to_string(), "variable…constant"), "{source}\n{error}");
    }
}

// ---------------------------------------------------------------------------------------
// Several things wrong
// ---------------------------------------------------------------------------------------

/// Every argument is looked at, and what is wrong with one does not hide another.
#[test]
fn every_wrong_argument_is_reported() {
    refused(
        "query ($v: Int = ‹\"é\"›) {
            dog {
                a: name(upper: ‹\"é\"›) @optional(x: ‹true›, y: ‹1.5›) @include(if: ‹1›)
                ‹doesKnowCommand›(‹x›: 1)
            }
            arguments { multipleRequirements(x: ‹\"1\"›, y: ‹null›) intArgField(intArg: $v) }
        }",
        &[
            "`Int`…a string",
            "`Boolean`…a string",
            "`Int!`…a boolean",
            "`Int`…a number",
            "`Boolean!`…an integer",
            "needs…`dogCommand`",
            "no argument `x`",
            "`Int!`…a string",
            "`Int!` cannot be null",
        ],
    );
}

/// A message quotes a short value whole, and only the start of a long one.
#[test]
fn long_values_in_messages() {
    let message = |value: &str| {
        let document: Document = format!("{{ arguments {{ intArgField(intArg: {value}) }} }}").parse().unwrap();
        let errors = OperationSet::bind(&pets(), &document, Budget::UNLIMITED).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors}");
        errors[0].message().to_owned()
    };
    assert!(says(&message("\"short\""), "`\"short\"`"));
    // Characters of several bytes are not cut in two.
    for letter in ["a", "é", "猫", "🐈"] {
        for before in ["", "a", "ab", "abc"] {
            let long = message(&format!("\"{before}{}\"", letter.repeat(5000)));
            assert!(says(&long, &format!("`\"{before}{}…`Int`…a string", letter.repeat(20))), "{long}");
            assert!(long.chars().count() < 200, "{long}");
        }
    }
}

/// The message of a long number or name in a value, and of a value deep inside another,
/// still ends in what is wrong.
#[test]
fn long_problems_in_messages() {
    let nested = |depth: usize| format!("{}{{ value: true }}{}", "{ value: 1, children: [".repeat(depth), "] }".repeat(depth));
    for (ty, value, problem) in [
        ("Int", "9".repeat(5000), "`999…is not an integer of 32 bits"),
        ("Float", "9".repeat(5000), "`999…is not a finite number"),
        ("Color", "R".repeat(5000), "`Color` has no value `RRR"),
        ("Point", format!("{{ {}: 1 }}", "x".repeat(5000)), "`Point` has no field `xxx"),
        ("Tree", nested(3), "in field `value`, a boolean is not a value of `Int`"),
        // The way to it can be longer than a message.
        ("Tree", nested(40), "a boolean is not a value of `Int`"),
    ] {
        let schema: Schema = format!("type Query {{ f(x: {ty}): Int }} {TYPES}").parse().unwrap();
        let document: Document = format!("{{ f(x: {value}) }}").parse().unwrap();
        let errors = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors}");
        assert!(errors[0].message().chars().count() < 400, "{errors}");
        assert!(says(errors[0].message(), problem), "{errors}");
    }
}

/// What is wrong in a fragment is reported once, however often the fragment is spread.
#[test]
fn a_fragment_is_checked_once() {
    refused(
        "query A { dog { ...f } } query B { dog { ...f ...f } } fragment f on Dog { name(upper: ‹1›) isHouseTrained(‹x›: 1) }",
        &["`Boolean`…an integer", "no argument `x`"],
    );
}

/// The arguments of a field are checked also where its selection is wrong.
#[test]
fn arguments_of_a_field_that_is_wrong_otherwise() {
    refused("{ ‹findDog›(searchBy: ‹1›) }", &["`Query.findDog`…say which", "`FindDogInput`…an integer"]);
    refused("{ dog { ‹isHouseTrained›(atOtherHomes: ‹1›) { x } } }", &["`Dog.isHouseTrained`…no fields", "`Boolean`…an integer"]);
}
