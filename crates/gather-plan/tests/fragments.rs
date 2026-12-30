//! The rules for fragments: their names are unique, they are on types that have fields, each is
//! spread, each spread has a fragment, spreads form no circle, and a fragment can apply where
//! it stands.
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
// Fragment names
// ---------------------------------------------------------------------------------------

/// Names of fragments are unique.
#[test]
fn fragment_names_are_unique() {
    binds("{ dog { ...fragmentOne ...fragmentTwo } } fragment fragmentOne on Dog { name } fragment fragmentTwo on Dog { owner { name } }");
    refused(
        "{\n  dog {\n    ...fragmentOne\n  }\n}\n\nfragment fragmentOne on Dog {\n  name\n}\n\nfragment ‹fragmentOne› on Dog {\n  owner {\n    name\n  }\n}",
        &["fragment `fragmentOne` is defined twice"],
    );
    // On whatever types, and each one after the first.
    refused(
        "{ dog { ...F } } fragment F on Dog { name } fragment ‹F› on Cat { name } fragment ‹F› on Dog { name }",
        &["`F` is defined twice", "`F` is defined twice"],
    );
    binds("{ dog { ...f ...F } } fragment f on Dog { name } fragment F on Dog { name }");
}

/// Of two fragments of one name, spreads mean the first.
#[test]
fn a_spread_means_the_first_of_its_name() {
    refused("{ dog { ‹...F› } } fragment F on Cat { name } fragment ‹F› on Dog { name }", &["fragment `F` is on `Cat`", "`F` is defined twice"]);
}

/// A fragment that only the second of two fragments of one name spreads is spread: the
/// document has a spread of it.
#[test]
fn what_a_second_fragment_of_a_name_spreads_is_used() {
    refused("{ dog { ...F } } fragment F on Dog { name } fragment ‹F› on Dog { ...G } fragment G on Dog { name }", &["`F` is defined twice"]);
}

/// What the second of two fragments of one name selects is checked as well.
#[test]
fn a_second_fragment_of_a_name_is_checked() {
    refused("{ dog { ...F } } fragment F on Dog { name } fragment ‹F› on Dog { ‹nope› }", &["`F` is defined twice", "no field `nope`"]);
}

/// The type of a second fragment of a name is checked too.
#[test]
fn the_type_of_a_second_fragment_of_a_name_is_checked() {
    refused(
        "{ dog { ...F } } fragment F on Dog { name } fragment ‹F› on ‹Nothing› { a { ...G } } fragment G on Dog { name }",
        &["`F` is defined twice", "type `Nothing` is not defined"],
    );
}

/// Nothing spreads a second fragment of a name, so no operation has to define its variables,
/// and one that only it uses is not used.
#[test]
fn variables_in_a_second_fragment_of_a_name() {
    let fragments = "fragment F on Dog { name } fragment ‹F› on Dog { isHouseTrained(atOtherHomes: $a) }";
    refused(&format!("{{ dog {{ ...F }} }} {fragments}"), &["`F` is defined twice"]);
    refused(&format!("query ($‹a›: Boolean) {{ dog {{ ...F }} }} {fragments}"), &["`$a` is never used", "`F` is defined twice"]);
}

/// A second fragment of a name is in no circle, for a spread of the name means the first.
#[test]
fn a_second_fragment_of_a_name_is_in_no_circle() {
    refused("{ dog { ...F } } fragment F on Dog { name } fragment ‹F› on Dog { ...F }", &["`F` is defined twice"]);
    refused("{ dog { ...F } } fragment F on Dog { name } fragment G on Dog { ...F } fragment ‹F› on Dog { ...G }", &["`F` is defined twice"]);
}

// ---------------------------------------------------------------------------------------
// Types of fragments
// ---------------------------------------------------------------------------------------

/// Fragments that are on a type of the schema bind, and so does an inline fragment that says
/// no type.
#[test]
fn fragments_on_types_that_exist() {
    binds(
        "{ dog { ...correctType ...inlineFragment ...inlineFragment2 } }
        fragment correctType on Dog { name }
        fragment inlineFragment on Dog { ... on Dog { name } }
        fragment inlineFragment2 on Dog { ... @include(if: true) { name } }",
    );
}

/// The type of a fragment has to be defined, for named and for inline fragments. It is one
/// error, about the type, however often the fragment is spread.
#[test]
fn fragments_on_types_that_do_not_exist() {
    let undefined = "type `NotInSchema` is not defined";
    refused("{ dog { ...notOnExistingType } }\nfragment notOnExistingType on ‹NotInSchema› {\n  name\n}", &[undefined]);
    refused("{ dog { ...F } }\nfragment F on Dog {\n  ... on ‹NotInSchema› {\n    name\n  }\n}", &[undefined]);
    refused("{ dog { ...F ...F } pet { ...F ... { ...F } } } fragment F on ‹NotInSchema› { name }", &[undefined]);
    refused("{ ... on ‹dog› { name } }", &["type `dog` is not defined"]);
    refused(
        "{ dog { ...F } } fragment F on ‹A› { ... on Dog { name } } fragment ‹G› on ‹B› { name }",
        &["type `A`", "`G` is never spread", "type `B`"],
    );
}

/// A fragment is on an object, an interface or a union.
#[test]
fn fragments_on_composite_types() {
    binds(
        "{ dog { ...fragOnObject ...fragOnInterface ...fragOnUnion } }
        fragment fragOnObject on Dog { name } fragment fragOnInterface on Pet { name } fragment fragOnUnion on CatOrDog { ... on Dog { name } }",
    );
}

/// A fragment cannot be on a scalar, an enum or an input object. It is one error, about the
/// type, and nothing is said of what is selected in it.
#[test]
fn fragments_on_other_types() {
    refused("{ dog { ...fragOnScalar } }\nfragment fragOnScalar on ‹Int› {\n  something\n}", &["cannot be on `Int`, a scalar"]);
    refused("{ dog { ...F } }\nfragment F on Dog {\n  ... on ‹Boolean› {\n    somethingElse\n  }\n}", &["cannot be on `Boolean`, a scalar"]);
    for (ty, kind) in [("DogCommand", "an enum"), ("DogInput", "an input object"), ("String", "a scalar")] {
        let expected = format!("cannot be on `{ty}`, {kind}");
        refused(&format!("{{ dog {{ ... on ‹{ty}› {{ a {{ b }} }} }} }}"), &[&expected]);
        refused(&format!("{{ dog {{ ...F }} pet {{ ...F }} }} fragment F on ‹{ty}› {{ a {{ b }} }}"), &[&expected]);
    }
}

/// In a fragment on a type it cannot be on, variables and fragments count as used.
#[test]
fn a_fragment_on_a_wrong_type_is_one_error() {
    for ty in ["Nothing", "Int"] {
        let expected = format!("`{ty}`");
        refused(
            &format!(
                "query ($a: Int, $b: Boolean!) {{ dog {{ ...F }} }} fragment F on ‹{ty}› {{ x(a: $a) {{ ...G @skip(if: $b) }} }} fragment G on Dog {{ name }}"
            ),
            &[&expected],
        );
        refused(
            &format!(
                "query ($a: Int, $b: Boolean!) {{ dog {{ ... on ‹{ty}› {{ x(a: $a) {{ ...G @skip(if: $b) }} }} }} }} fragment G on Dog {{ name }}"
            ),
            &[&expected],
        );
    }
}

// ---------------------------------------------------------------------------------------
// Fragments that are used
// ---------------------------------------------------------------------------------------

/// A fragment that nothing spreads is refused, and each one is an error about its name.
#[test]
fn fragments_are_used() {
    refused("fragment ‹nameFragment› on Dog { # unused\n  name\n}\n\n{\n  dog {\n    name\n  }\n}", &["fragment `nameFragment` is never spread"]);
    refused(
        "fragment ‹A› on Dog { name } { dog { ...B } } fragment B on Dog { name } fragment ‹C› on Cat { name }",
        &["`A` is never", "`C` is never"],
    );
    // It is checked all the same.
    refused("{ dog { name } } fragment ‹F› on Dog { ‹nope› }", &["`F` is never spread", "no field `nope`"]);
}

/// A document of fragments alone is refused.
#[test]
fn a_document_of_fragments() {
    refused("fragment ‹F› on Dog { name }", &["`F` is never spread"]);
    refused("fragment ‹F› on Dog { ...F }", &["`F` spreads itself"]);
}

/// A spread anywhere in the document uses a fragment, in a fragment that is itself unused as
/// well: only that one is reported.
#[test]
fn a_fragment_that_an_unused_fragment_spreads_is_used() {
    refused("{ dog { name } } fragment ‹F› on Dog { ...G } fragment G on Dog { name }", &["fragment `F` is never spread"]);
}

/// One operation of several is enough to use a fragment, and so is a spread that cannot be:
/// that is one error.
#[test]
fn one_spread_is_enough() {
    binds("query A { dog { name } } query B { dog { owner { ... { ...F } } } } fragment F on Human { name }");
    refused("{ dog { ‹...F› } } fragment F on Cat { name }", &["`F` is on `Cat`"]);
}

// ---------------------------------------------------------------------------------------
// Spreads
// ---------------------------------------------------------------------------------------

/// The fragment that is spread has to be defined, and each spread of one that is not is an
/// error.
#[test]
fn spread_targets_are_defined() {
    refused("{\n  dog {\n    ...‹undefinedFragment›\n  }\n}", &["fragment `undefinedFragment` is not defined"]);
    refused(
        "{ dog { ...‹A› ... { ...‹A› } ...F } } fragment F on Dog { ...‹f› }",
        &["`A` is not defined", "`A` is not defined", "`f` is not defined"],
    );
    refused("query ($b: Boolean!) { dog { ...‹A› @skip(if: $b) } }", &["`A` is not defined"]);
    // A type or an operation of that name is no fragment.
    refused("query A { dog { ...‹Dog› ...‹A› } }", &["`Dog` is not defined", "`A` is not defined"]);
}

/// A fragment that is not defined is reported wherever it is spread, also where the
/// selections around the spread cannot be bound.
#[test]
fn spread_targets_under_a_wrong_field_are_defined() {
    refused("{ dog { ‹nope› { ...‹A› } } }", &["no field `nope`", "`A` is not defined"]);
}

/// The type of an inline fragment has to be defined and be one with fields also where the
/// selections around it cannot be bound.
#[test]
fn types_under_a_wrong_field_exist() {
    refused(
        "{ dog { ‹nope› { ... on ‹NotInSchema› { a } ... on ‹Int› { a } } } }",
        &["no field `nope`", "type `NotInSchema` is not defined", "cannot be on `Int`"],
    );
}

/// An inline fragment under a wrong field is checked against its own type, and what is in one
/// that says no type cannot be.
#[test]
fn a_fragment_under_a_wrong_field_is_checked_against_its_type() {
    refused(
        "{ dog { ‹nope› { a ... { b } ... on Cat { meowVolume ‹c› owner: ‹d› { e ... on Dog { ‹f› } } } } } }",
        &["no field `nope`", "type `Cat` has no field `c`", "type `Cat` has no field `d`", "type `Dog` has no field `f`"],
    );
}

/// What is in an inline fragment of a wrong type under a wrong field is still read for the
/// fragments and variables in it.
#[test]
fn a_wrong_type_under_a_wrong_field_is_read() {
    for ty in ["Nothing", "Int"] {
        let expected = ["no field `nope`".to_owned(), format!("`{ty}`"), "`A` is not defined".to_owned()];
        refused(
            &format!("query ($a: Int) {{ dog {{ ‹nope› {{ ... on ‹{ty}› {{ x(a: $a) ...‹A› ...F }} }} }} }} fragment F on Dog {{ name }}"),
            &expected.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    }
}

/// Directives under a wrong field are checked as anywhere, on a field, a spread and an inline
/// fragment.
#[test]
fn directives_under_a_wrong_field_are_checked() {
    let wrong = ["`@nope` is not defined", "`@deprecated` cannot be applied here", "`@skip` needs its argument `if`"];
    let expected: Vec<&str> = ["no field `nope`"].into_iter().chain(wrong).chain(wrong).chain(wrong).collect();
    let directives = "‹@nope› ‹@deprecated› ‹@skip›";
    refused(
        &format!("{{ dog {{ ‹nope› {{ a {directives} ...F {directives} ... {directives} {{ b }} }} }} }} fragment F on Dog {{ name }}"),
        &expected,
    );
    // Each is told its own location.
    refused(
        "{ dog { ‹nope› { a ‹@deprecated› ...F ‹@deprecated› ... ‹@deprecated› { b } } } } fragment F on Dog { name }",
        &["no field `nope`", "not for FIELD", "not for FRAGMENT_SPREAD", "not for INLINE_FRAGMENT"],
    );
}

/// The two circles of the specification: one that would spread without end, and one that
/// would do so on data that has a circle. Every fragment of a circle is reported, once.
#[test]
fn circles_of_the_specification() {
    refused(
        "{\n  dog {\n    ...nameFragment\n  }\n}\n
fragment ‹nameFragment› on Dog {\n  name\n  ...barkVolumeFragment\n}\n
fragment ‹barkVolumeFragment› on Dog {\n  barkVolume\n  ...nameFragment\n}",
        &["`nameFragment` spreads itself", "`barkVolumeFragment` spreads itself"],
    );
    refused(
        "{ dog { ...dogFragment } } fragment ‹dogFragment› on Dog { name owner { ...ownerFragment } }
        fragment ‹ownerFragment› on Human { name pets { ...dogFragment } }",
        &["`dogFragment` spreads itself", "`ownerFragment` spreads itself"],
    );
}

/// A fragment that spreads itself is reported once, however it does: at its top, twice, in an
/// inline fragment, in a field, or under selections that cannot be bound.
#[test]
fn a_fragment_that_spreads_itself() {
    let itself = "fragment `F` spreads itself";
    for selections in ["...F", "...F ...F name", "... { ... on Pet { ...F } }", "owner { pets { ...F } }", "...F owner { pets { ...F } }"] {
        refused(&format!("{{ dog {{ ...F }} }} fragment ‹F› on Dog {{ {selections} }}"), &[itself]);
    }
    refused("{ dog { ...F } } fragment ‹F› on Dog { ‹nope› { ...F } }", &[itself, "no field `nope`"]);
    refused("{ dog { ...F } } fragment ‹F› on ‹Nothing› { ...F }", &[itself, "type `Nothing`"]);
}

/// Each circle is found where there are several, apart from one another or not, and a
/// fragment that only leads to a circle is in none.
#[test]
fn several_circles() {
    refused(
        "{ dog { ...A ...B ...C } } fragment ‹A› on Dog { ...A } fragment ‹B› on Dog { ...B } fragment C on Dog { name }",
        &["`A` spreads itself", "`B` spreads itself"],
    );
    refused(
        "{ dog { ...In } } fragment In on Dog { ...F ...Out } fragment ‹F› on Dog { ...F ...Out } fragment Out on Dog { name }",
        &["`F` spreads itself"],
    );
    // The circle does not need to be spread by an operation.
    refused("{ dog { name } } fragment ‹F› on Dog { ...F }", &["`F` spreads itself"]);
}

/// Every fragment of a longer circle is reported, wherever the document starts it, and
/// fragments that lead to it are not.
#[test]
fn every_fragment_of_a_circle_is_reported() {
    let itself = |name: &str| format!("`{name}` spreads itself");
    let expected = [itself("A"), itself("B"), itself("C")];
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    refused("{ dog { ...A } } fragment ‹A› on Dog { ...B } fragment ‹B› on Dog { ...C } fragment ‹C› on Dog { ...A }", &expected);
    refused(
        "{ dog { ...In } } fragment In on Dog { ...B } fragment ‹A› on Dog { ...B } fragment ‹B› on Dog { ...C } fragment ‹C› on Dog { ...A }",
        &expected,
    );
    // Two circles that share a fragment.
    refused("{ dog { ...B } } fragment ‹A› on Dog { ...B } fragment ‹B› on Dog { ...A ...C } fragment ‹C› on Dog { ...B }", &expected);
}

/// Circles that lead into one another are each reported whole, and what stands between them
/// is not.
#[test]
fn circles_that_lead_into_one_another() {
    let itself = |name: &str| format!("`{name}` spreads itself");
    let expected = [itself("A"), itself("B"), itself("C"), itself("D")];
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    refused(
        "{ dog { ...A } } fragment ‹A› on Dog { ...B } fragment ‹B› on Dog { ...A ...Between } fragment Between on Dog { ...C ...Out }
        fragment ‹C› on Dog { ...D } fragment ‹D› on Dog { ...Out ...C } fragment Out on Dog { name }",
        &expected,
    );
}

/// Whether each of `count` fragments can reach itself by the spreads in `edges`.
fn reach_themselves(count: usize, edges: &[(usize, usize)]) -> Vec<bool> {
    let mut reach = vec![vec![false; count]; count];
    edges.iter().for_each(|&(from, to)| reach[from][to] = true);
    for through in 0..count {
        for from in 0..count {
            for to in 0..count {
                reach[from][to] |= reach[from][through] && reach[through][to];
            }
        }
    }
    (0..count).map(|fragment| reach[fragment][fragment]).collect()
}

/// `count` fragments that spread one another by `edges`, in their order, are refused for
/// exactly those that reach themselves.
#[track_caller]
fn circles_are_found(count: usize, edges: &[(usize, usize)]) {
    let all: String = (0..count).map(|fragment| format!("...F{fragment} ")).collect();
    let mut document = format!("{{ dog {{ {all}}} }}");
    let circular = reach_themselves(count, edges);
    for (fragment, &circular) in circular.iter().enumerate() {
        let spreads: String = edges.iter().filter(|(from, _)| *from == fragment).map(|(_, to)| format!("...F{to} ")).collect();
        let name = if circular { format!("‹F{fragment}›") } else { format!("F{fragment}") };
        document.push_str(&format!("\nfragment {name} on Dog {{ {spreads}}}"));
    }
    let expected: Vec<String> = (0..count).filter(|&fragment| circular[fragment]).map(|fragment| format!("`F{fragment}` spreads itself")).collect();
    match expected.is_empty() {
        true => drop(binds(&document)),
        false => refused(&document, &expected.iter().map(String::as_str).collect::<Vec<_>>()),
    }
}

/// In every way three fragments can spread one another, the ones that reach themselves are
/// reported.
#[test]
fn circles_of_three_fragments() {
    for graph in 0..1u32 << 9 {
        let edges: Vec<(usize, usize)> = (0..9).filter(|edge| graph >> edge & 1 == 1).map(|edge| (edge / 3, edge % 3)).collect();
        circles_are_found(3, &edges);
    }
}

/// The same for many ways that seven fragments can, with their spreads in any order.
#[test]
fn circles_of_more_fragments() {
    let mut state = 1u64;
    let mut next = |bound: u64| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((state >> 33) % bound) as usize
    };
    for _ in 0..500 {
        let edges: Vec<(usize, usize)> = (0..next(13)).map(|_| (next(7), next(7))).collect();
        circles_are_found(7, &edges);
    }
}

/// A circle through fields and inline fragments is one like any other.
#[test]
fn a_circle_through_fields_and_inline_fragments() {
    refused(
        "{ dog { ...In } } fragment In on Dog { ...A ...Out } fragment ‹A› on Dog { ... { ...B } } fragment ‹B› on Dog { ...C ...Out }
        fragment ‹C› on Dog { owner { pets { ... on Dog { ...A } } } } fragment Out on Dog { name }",
        &["`A` spreads itself", "`B` spreads itself", "`C` spreads itself"],
    );
}

/// Fragments that meet again are no circle.
#[test]
fn spreads_that_form_no_circle() {
    binds(
        "{ dog { ...A ...B ...D } } fragment A on Dog { ...B ...C } fragment B on Dog { ...D } fragment C on Dog { ...D ...B } fragment D on Dog { name }",
    );
    binds("{ dog { ...A } } fragment B on Dog { name } fragment A on Dog { ...B ...B owner { pets { ...B } } }");
}

// ---------------------------------------------------------------------------------------
// Spreads that are possible
// ---------------------------------------------------------------------------------------

/// In the type `scope`, a fragment on `on` can apply, inline and named.
#[track_caller]
fn possible(schema: &str, scope: &str, on: &str) {
    binds_to(schema, &format!("{{ ...S }} fragment S on Query {{ at{scope} {{ ... on {on} {{ __typename }} }} }}"));
    binds_to(schema, &format!("{{ at{scope} {{ ...F }} }} fragment F on {on} {{ __typename }}"));
}

/// In the type `scope`, a fragment on `on` can never apply, inline or named.
#[track_caller]
fn impossible(schema: &str, scope: &str, on: &str) {
    let expected = format!("is on `{on}`…inside `{scope}`: no object is both");
    refused_by(schema, &format!("{{ at{scope} {{ ... on ‹{on}› {{ __typename }} }} }}"), &[&expected]);
    refused_by(schema, &format!("{{ at{scope} {{ ‹...F› }} }} fragment F on {on} {{ __typename }}"), &[&expected]);
}

/// Objects, interfaces and unions, each with a field of the query type named after it.
const PAIRS: &str = "
type Query { atA: A atB: B atC: C atI: I atJ: J atK: K atAB: AB atBC: BC atOnlyC: OnlyC atEmpty: Empty }
interface I { a: Int }
interface J { a: Int }
interface K implements I { a: Int }
interface Empty { a: Int }
type A implements I { a: Int }
type B implements I & J { a: Int }
type C implements I & K { a: Int }
union AB = A | B
union BC = B | C
union OnlyC = C
";

/// In an object, a fragment on an object applies if it is on the same one.
#[test]
fn objects_in_an_object() {
    possible(PAIRS, "A", "A");
    impossible(PAIRS, "A", "B");
    impossible(PAIRS, "B", "A");
}

/// In an object, a fragment on an interface applies if the object implements it, and one on a
/// union if the object is a member.
#[test]
fn abstract_types_in_an_object() {
    possible(PAIRS, "A", "I");
    possible(PAIRS, "C", "K");
    possible(PAIRS, "A", "AB");
    impossible(PAIRS, "A", "J");
    impossible(PAIRS, "A", "K");
    impossible(PAIRS, "A", "BC");
}

/// In an interface or a union, a fragment on an object applies if the object implements the
/// interface or is a member of the union.
#[test]
fn objects_in_an_abstract_type() {
    possible(PAIRS, "I", "A");
    possible(PAIRS, "K", "C");
    possible(PAIRS, "AB", "B");
    impossible(PAIRS, "J", "A");
    impossible(PAIRS, "K", "B");
    impossible(PAIRS, "BC", "A");
}

/// Two interfaces, two unions or one of each go together if some object is of both, whether
/// it is the first of their objects or the last.
#[test]
fn abstract_types_in_an_abstract_type() {
    for (one, other) in [("I", "J"), ("I", "I"), ("AB", "BC"), ("I", "OnlyC"), ("J", "AB"), ("K", "BC"), ("BC", "OnlyC"), ("AB", "AB")] {
        possible(PAIRS, one, other);
        possible(PAIRS, other, one);
    }
    for (one, other) in [("J", "K"), ("AB", "OnlyC"), ("J", "OnlyC"), ("K", "AB")] {
        impossible(PAIRS, one, other);
        impossible(PAIRS, other, one);
    }
}

/// An interface goes with one that it implements, as the specification's `Resource` does with
/// `Node`, where an object is of both.
#[test]
fn an_interface_in_one_it_implements() {
    possible(PAIRS, "I", "K");
    possible(PAIRS, "K", "I");
    let schema = "type Query { node: Node } interface Node { id: ID! } interface Resource implements Node { id: ID! url: String }
        type Image implements Resource & Node { id: ID! url: String }";
    binds_to(
        schema,
        "{ node { ...interfaceWithInterface } } fragment interfaceWithInterface on Node { ...resourceFragment } fragment resourceFragment on Resource { url }",
    );
}

/// No fragment applies in an interface that no object implements, and none on it applies
/// elsewhere: there is no type that both have.
#[test]
fn an_interface_that_nothing_implements() {
    binds_to(PAIRS, "{ atEmpty { a __typename } }");
    impossible(PAIRS, "Empty", "A");
    impossible(PAIRS, "A", "Empty");
    impossible(PAIRS, "I", "Empty");
    impossible(PAIRS, "Empty", "Empty");
}

/// An inline fragment without a type condition has none that could fail to apply, not even in
/// an interface that no object implements.
#[test]
fn an_inline_fragment_without_a_type_is_possible_everywhere() {
    for scope in ["A", "I", "AB", "Empty"] {
        binds_to(PAIRS, &format!("{{ at{scope} {{ ... @include(if: true) {{ __typename }} ... {{ __typename }} }} }}"));
    }
}

/// The examples of the specification that are valid.
#[test]
fn possible_spreads_of_the_specification() {
    let fragments = [
        ("dog", "fragment F on Dog { ... on Dog { barkVolume } }"),
        ("dog", "fragment F on Dog { ...petNameFragment } fragment petNameFragment on Pet { name }"),
        ("dog", "fragment F on Dog { ...catOrDogNameFragment } fragment catOrDogNameFragment on CatOrDog { ... on Cat { meowVolume } }"),
        ("pet", "fragment F on Pet { name ... on Dog { barkVolume } }"),
        ("catOrDog", "fragment F on CatOrDog { ... on Cat { meowVolume } }"),
        ("pet", "fragment F on Pet { ...dogOrHumanFragment } fragment dogOrHumanFragment on DogOrHuman { ... on Dog { barkVolume } }"),
    ];
    for (field, fragments) in fragments {
        binds(&format!("{{ {field} {{ ...F }} }} {fragments}"));
    }
}

/// The examples of the specification that are not. Each is one error, though what is selected
/// in the fragment is right.
#[test]
fn impossible_spreads_of_the_specification() {
    let cases = [
        ("dog", "fragment F on Dog {\n  ... on ‹Cat› {\n    meowVolume\n  }\n}", "on `Cat`…`Dog`"),
        ("human", "fragment F on Sentient {\n  ... on ‹Dog› {\n    barkVolume\n  }\n}", "on `Dog`…`Sentient`"),
        ("human", "fragment F on HumanOrAlien {\n  ... on ‹Cat› {\n    meowVolume\n  }\n}", "on `Cat`…`HumanOrAlien`"),
        (
            "pet",
            "fragment F on Pet {\n  ‹...sentientFragment›\n}\n\nfragment sentientFragment on Sentient {\n  name\n}",
            "`sentientFragment` is on `Sentient`…`Pet`",
        ),
    ];
    for (field, fragments, expected) in cases {
        refused(&format!("{{ {field} {{ ...F }} }}\n{fragments}"), &[expected]);
    }
}

/// A fragment applies in the type right around it, not in one further out.
#[test]
fn the_scope_of_a_spread_is_the_nearest() {
    binds("{ dog { ... on Pet { ... on Cat { meowVolume } } } }");
    refused("{ pet { ... on Cat { ... on ‹Dog› { name } } } }", &["on `Dog`…`Cat`"]);
    refused("{ ‹...F› dog { ...F } } fragment F on Dog { name }", &["on `Dog`…`Query`"]);
}

/// Each spread that cannot apply is an error, and one that can beside it is none. Variables
/// and fragments in an inline one count as used.
#[test]
fn every_impossible_spread_is_reported() {
    refused("{ dog { ...F } human { ‹...F› pets { ...F } ... { ‹...F› } } } fragment F on Dog { name }", &["on `Dog`…`Human`", "on `Dog`…`Human`"]);
    refused(
        "query ($c: CatCommand!) { dog { ... on ‹Cat› { doesKnowCommand(catCommand: $c) ...F } } } fragment F on Cat { name }",
        &["on `Cat`…`Dog`"],
    );
}

/// What is selected in an inline fragment that cannot apply is checked against the
/// fragment's type, as it is for a named one.
#[test]
fn what_is_in_an_impossible_fragment_is_checked() {
    refused("{ dog { ‹...F› } } fragment F on Cat { ‹nope› }", &["on `Cat`…`Dog`", "type `Cat` has no field `nope`"]);
    refused("{ dog { ... on ‹Cat› { ‹nope› } } }", &["on `Cat`…`Dog`", "type `Cat` has no field `nope`"]);
}

// ---------------------------------------------------------------------------------------
// A fragment is checked once
// ---------------------------------------------------------------------------------------

/// What is wrong in a fragment is reported once, however often and wherever it is spread.
#[test]
fn errors_in_a_fragment_are_reported_once() {
    refused(
        "query A { dog { ...F ...F ... { ...F } } pet { ...F } } query B { dog { ...G } } fragment G on Dog { ...F }
        fragment F on Dog { ‹nope› ‹owner› ... on ‹Cat› { name } ...‹H› }",
        &["no field `nope`", "say which of its fields", "on `Cat`…`Dog`", "`H` is not defined"],
    );
}

/// A fragment is checked against its own type, not against the one it is spread in.
#[test]
fn a_fragment_is_checked_against_its_own_type() {
    refused("{ dog { ...F } } fragment F on Pet { ‹barkVolume› }", &["type `Pet` has no field `barkVolume`"]);
    binds("{ pet { ...F } catOrDog { ...F } } fragment F on Dog { barkVolume }");
}

/// Every spread of a fragment gives the one selection set there is of it, and an inline
/// fragment is on the type it says, or on the one around it.
#[test]
fn spreads_share_a_selection_set() {
    let set = binds("{ dog { ...F ... on Pet { ...F } ... { name } } } fragment F on Dog { name }");
    let schema: Schema = SCHEMA.parse().unwrap();
    let Some(Selection::Field(dog)) = set.operation(None).unwrap().selection_set().selections().next() else { panic!() };
    let fragments: Vec<_> = dog
        .selection_set()
        .unwrap()
        .selections()
        .map(|selection| match selection {
            Selection::Fragment(fragment) => fragment,
            Selection::Field(field) => panic!("{field:?}"),
        })
        .collect();
    let on: Vec<&str> = fragments.iter().map(|fragment| schema.type_definition(fragment.on()).name()).collect();
    assert_eq!(on, ["Dog", "Pet", "Dog"]);
    let Some(Selection::Fragment(inner)) = fragments[1].selection_set().selections().next() else { panic!() };
    assert_eq!(inner.selection_set().id(), fragments[0].selection_set().id());
    assert_ne!(fragments[2].selection_set().id(), fragments[0].selection_set().id());
}
