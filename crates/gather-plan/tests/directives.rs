//! Directives applied in a document: each has to be defined, be for the place it is applied
//! at, and be applied once there unless it is repeatable. Also `@skip` and `@include`, and
//! what a bound document says of the directives it was written with.

use gather_plan::{Argument, Budget, Condition, Directive, Error, Field, Fragment, Input, OperationSet, Selection, SelectionSet};
use gather_schema::{DirectiveLocation, Schema};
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

/// A schema with one directive for each location there is, `@on_FIELD` for `FIELD`, and some
/// for more than one.
fn schema() -> Schema {
    let mut source = "
        type Query { field: Int other: Int node(x: Int): Node }
        type Mutation { field: Int }
        type Subscription { field: Int }
        type Node { field: Int node: Node }
        scalar Any
        directive @once(x: Int) on QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
        directive @many(x: Int) repeatable on QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
        directive @any(a: Any, b: Any) on QUERY | FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
    "
    .to_owned();
    for location in DirectiveLocation::ALL {
        source.push_str(&format!("directive @on_{location} on {location}\n"));
    }
    source.parse().unwrap_or_else(|errors| panic!("{source}\nis refused:\n{errors}"))
}

/// The document binds.
#[track_caller]
fn binds(source: &str) -> OperationSet {
    binds_to(&schema(), source)
}

/// The document is refused. See [`refused_by`].
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    refused_by(&schema(), marked, expected);
}

/// The locations of a document that is executed, each with a document where `@@` stands for
/// the directives applied there.
const PLACES: [(DirectiveLocation, &str); 8] = [
    (DirectiveLocation::Query, "query @@ { field }"),
    (DirectiveLocation::Mutation, "mutation @@ { field }"),
    (DirectiveLocation::Subscription, "subscription @@ { field }"),
    (DirectiveLocation::Field, "{ field @@ }"),
    (DirectiveLocation::FragmentDefinition, "{ ...f } fragment f on Query @@ { field }"),
    (DirectiveLocation::FragmentSpread, "{ ...f @@ } fragment f on Query { field }"),
    (DirectiveLocation::InlineFragment, "{ ... on Query @@ { field } }"),
    (DirectiveLocation::VariableDefinition, "query ($v: Int @@) { node(x: $v) { field } }"),
];

/// The selections of a set.
fn selections(set: SelectionSet<'_>) -> Vec<Selection<'_>> {
    set.selections().collect()
}

/// The selections at the root of the only operation.
fn roots(set: &OperationSet) -> Vec<Selection<'_>> {
    selections(set.operation(None).unwrap().selection_set())
}

/// The selection at `index` at the root, which is a field.
#[track_caller]
fn field(set: &OperationSet, index: usize) -> Field<'_> {
    let Selection::Field(field) = roots(set)[index] else { panic!("selection {index} is a fragment") };
    field
}

/// The selection at `index` at the root, which is a fragment.
#[track_caller]
fn fragment(set: &OperationSet, index: usize) -> Fragment<'_> {
    let Selection::Fragment(fragment) = roots(set)[index] else { panic!("selection {index} is a field") };
    fragment
}

/// A value as it would be written, of the kinds that the tests below give.
fn text(value: &Input) -> String {
    match value {
        Input::Variable(name) => format!("${name}"),
        Input::Int(text) => text.to_string(),
        Input::Null => "null".to_owned(),
        Input::List(items) => format!("[{}]", items.iter().map(text).collect::<Vec<_>>().join(", ")),
        other => panic!("another kind of value: {other:?}"),
    }
}

/// Directives as they would be written.
fn written<'a>(schema: &Schema, directives: impl Iterator<Item = Directive<'a>>) -> Vec<String> {
    directives
        .map(|directive| {
            let argument = |argument: &Argument| format!("{}: {}", schema.input_value(argument.definition()).name(), text(argument.value()));
            let arguments: Vec<String> = directive.arguments().iter().map(argument).collect();
            format!("@{}({})", schema.directive_definition(directive.definition()).name(), arguments.join(", "))
        })
        .collect()
}

/// A condition that is a variable.
fn variable(name: &str) -> Condition {
    Condition::Variable(name.into())
}

// ---------------------------------------------------------------------------------------
// Directives are defined
// ---------------------------------------------------------------------------------------

/// A directive that the schema does not define is refused wherever it is applied, once.
#[test]
fn undefined_directives() {
    for (_, place) in PLACES {
        refused(&place.replace("@@", "‹@nope›"), &["`@nope` is not defined"]);
        refused(&place.replace("@@", "‹@nope(x: 1, y: [2])›"), &["`@nope` is not defined"]);
        // Names are compared with their case.
        refused(&place.replace("@@", "‹@Once›"), &["`@Once` is not defined"]);
    }
}

/// Every directive that is not defined is reported, and those beside it are still checked.
#[test]
fn undefined_directives_beside_others() {
    refused(
        "{ field ‹@a› ‹@b› ‹@on_QUERY› ‹@a› @once(x: ‹true›) }",
        &["`@a` is not defined", "`@b` is not defined", "`@on_QUERY` cannot be applied here", "`@a` is not defined", "a boolean"],
    );
}

// ---------------------------------------------------------------------------------------
// Directives are in valid locations
// ---------------------------------------------------------------------------------------

/// At each location a directive that is for it can be applied, and one that is for any
/// other, of a document or of a type system, cannot. The error says which location it is.
#[test]
fn locations() {
    for (location, place) in PLACES {
        for other in DirectiveLocation::ALL {
            if *other == location {
                binds(&place.replace("@@", &format!("@on_{other}")));
            } else {
                let expected = format!("`@on_{other}` cannot be applied here…not for {location}");
                refused(&place.replace("@@", &format!("‹@on_{other}›")), &[&expected]);
            }
        }
    }
}

/// A directive that lists several locations can be applied at each.
#[test]
fn several_locations() {
    for (_, place) in PLACES {
        binds(&place.replace("@@", "@once"));
        binds(&place.replace("@@", "@many"));
    }
}

/// The directives that the specification defines for a schema have no place in a document.
#[test]
fn directives_of_a_schema() {
    for (location, place) in PLACES {
        for directive in ["@deprecated", "@specifiedBy(url: \"a\")", "@oneOf"] {
            let name = directive.split('(').next().unwrap();
            refused(&place.replace("@@", &format!("‹{directive}›")), &[&format!("`{name}` cannot be applied here…not for {location}")]);
        }
    }
}

/// The locations inside a fragment and below a field are told apart as at the root.
#[test]
fn locations_deeper() {
    binds("{ node { ... @on_INLINE_FRAGMENT { node { ...f @on_FRAGMENT_SPREAD } } } } fragment f on Node { field @on_FIELD }");
    refused(
        "{ node { ... ‹@on_FIELD› { node { ...f ‹@on_INLINE_FRAGMENT› } } } } fragment f on Node { field ‹@on_FRAGMENT_SPREAD› }",
        &["not for INLINE_FRAGMENT", "not for FRAGMENT_SPREAD", "not for FIELD"],
    );
}

/// Directives are checked also below a field that does not exist, each by where it is.
#[test]
fn directives_below_what_is_wrong() {
    refused(
        "{ ‹nope› @on_FIELD { a @on_FIELD ...f @on_FRAGMENT_SPREAD ... @on_INLINE_FRAGMENT { b @on_FIELD } } } fragment f on Query { field }",
        &["no field `nope`"],
    );
    refused(
        "{ ‹nope› ‹@on_QUERY› {
            a ‹@on_FRAGMENT_SPREAD› @once ‹@once›
            ...f ‹@on_INLINE_FRAGMENT› ‹@skip›
            ... ‹@on_FIELD› { b @once(x: ‹true›) }
            ... on Node { field ‹@on_QUERY› }
        } }
        fragment f on Query { field }",
        &[
            "no field `nope`",
            "not for FIELD",
            "not for FIELD",
            "`@once`…twice",
            "not for FRAGMENT_SPREAD",
            "`@skip` needs…`if`",
            "not for INLINE_FRAGMENT",
            "a boolean",
            "not for FIELD",
        ],
    );
}

/// The specification's counter-example: `@skip` is not for a query.
#[test]
fn skip_on_a_query() {
    refused("query ($foo: Boolean!) ‹@skip(if: $foo)› { field }", &["`@skip` cannot be applied here…not for QUERY"]);
    // As it is printed there, the variable is not defined either.
    refused("query ‹@skip(if: ‹$foo›)› { field }", &["`@skip` cannot be applied here…not for QUERY", "`$foo`…not define"]);
}

/// The arguments of a directive are checked also where it has no place.
#[test]
fn arguments_of_a_misplaced_directive() {
    refused("query ‹@skip(if: ‹1›)› { field }", &["not for QUERY", "an integer"]);
    refused("query ‹‹@skip›› { field }", &["not for QUERY", "needs…`if`"]);
}

// ---------------------------------------------------------------------------------------
// Directives are unique
// ---------------------------------------------------------------------------------------

/// A directive that is not repeatable is applied once at a location. Each time more is an
/// error, with the same arguments or not.
#[test]
fn directives_are_unique() {
    for (_, place) in PLACES {
        refused(&place.replace("@@", "@once ‹@once›"), &["`@once`…twice"]);
        refused(&place.replace("@@", "@once(x: 1) @many ‹@once(x: 2)› ‹@once›"), &["`@once`…twice", "`@once`…twice"]);
    }
}

/// A repeatable directive is applied any number of times.
#[test]
fn repeatable_directives() {
    for (_, place) in PLACES {
        binds(&place.replace("@@", "@many @many(x: 1) @once @many(x: 1)"));
    }
}

/// The same directive at two locations is applied once at each. The first two documents are
/// the specification's counter-example and example.
#[test]
fn directives_are_unique_per_location() {
    refused("query ($foo: Boolean = true, $bar: Boolean = false) { field @skip(if: $foo) ‹@skip(if: $bar)› }", &["`@skip`…twice"]);
    binds("query ($foo: Boolean = true, $bar: Boolean = false) { node @skip(if: $foo) { field } node @skip(if: $bar) { node { field } } }");
    binds(
        "query ($v: Int @once) @once { field @once ...f @once ... @once { other @once node(x: $v) { field @once } } } fragment f on Query @once { field @once }",
    );
}

// ---------------------------------------------------------------------------------------
// `@skip` and `@include`
// ---------------------------------------------------------------------------------------

/// `@skip` and `@include` are for fields, spreads and inline fragments, and nothing else.
#[test]
fn places_of_conditions() {
    for (location, place) in PLACES {
        let allowed = matches!(location, DirectiveLocation::Field | DirectiveLocation::FragmentSpread | DirectiveLocation::InlineFragment);
        for name in ["skip", "include"] {
            if allowed {
                binds(&place.replace("@@", &format!("@{name}(if: true)")));
            } else {
                refused(&place.replace("@@", &format!("‹@{name}(if: true)›")), &[&format!("`@{name}` cannot be applied here…not for {location}")]);
            }
        }
    }
}

/// The condition has to be given, as a boolean.
#[test]
fn values_of_conditions() {
    for name in ["skip", "include"] {
        refused(&format!("{{ field ‹@{name}› }}"), &[&format!("`@{name}` needs…`if`")]);
        for value in ["null", "1", "\"true\"", "TRUE", "[true]", "{}"] {
            refused(&format!("{{ field @{name}(if: ‹{value}›) }}"), &["`Boolean!`"]);
        }
    }
}

/// A variable can be the condition if it is a `Boolean!`, or a `Boolean` with a default.
#[test]
fn variables_as_conditions() {
    for name in ["skip", "include"] {
        let with = |variable: &str, given: &str| format!("query ({variable}) {{ field @{name}(if: {given}) }}");
        binds(&with("$v: Boolean!", "$v"));
        binds(&with("$v: Boolean! = true", "$v"));
        binds(&with("$v: Boolean = true", "$v"));
        refused(&with("$v: Boolean", "‹$v›"), &["`$v`…may be null…`Boolean!`"]);
        refused(&with("$v: Boolean = null", "‹$v›"), &["`$v`…may be null…`Boolean!`"]);
        refused(&with("$v: Int!", "‹$v›"), &["`$v`…`Int!`…`Boolean!`"]);
        refused(&with("$v: [Boolean!]!", "‹$v›"), &["`$v`…`[Boolean!]!`…`Boolean!`"]);
    }
}

/// A bound field says what its `@skip` and its `@include` are given, each by itself.
#[test]
fn conditions_of_a_field() {
    let set = binds(
        "query ($a: Boolean!, $b: Boolean = false) {
            none: field
            skip: field @skip(if: true)
            include: field @include(if: false)
            both: field @skip(if: false) @include(if: true)
            variables: field @include(if: $b) @skip(if: $a)
            mixed: field @skip(if: $b) @include(if: true)
        }",
    );
    let expected = [
        ("none", None, None),
        ("skip", Some(Condition::Constant(true)), None),
        ("include", None, Some(Condition::Constant(false))),
        ("both", Some(Condition::Constant(false)), Some(Condition::Constant(true))),
        ("variables", Some(variable("a")), Some(variable("b"))),
        ("mixed", Some(variable("b")), Some(Condition::Constant(true))),
    ];
    assert_eq!(roots(&set).len(), expected.len());
    for (index, (key, skip, include)) in expected.into_iter().enumerate() {
        let field = field(&set, index);
        assert_eq!((field.key(), field.skip(), field.include()), (key, skip.as_ref(), include.as_ref()));
    }
}

/// A bound fragment says what its `@skip` and its `@include` are given: of a spread, what
/// that spread is given and not another of the same fragment.
#[test]
fn conditions_of_a_fragment() {
    let set = binds(
        "query ($a: Boolean!) {
            ...f
            ...f @skip(if: $a)
            ...f @include(if: false) @skip(if: true)
            ... { field }
            ... on Query @include(if: $a) { field }
            ... @skip(if: false) @include(if: $a) { field }
        }
        fragment f on Query { field }",
    );
    let expected = [
        (None, None),
        (Some(variable("a")), None),
        (Some(Condition::Constant(true)), Some(Condition::Constant(false))),
        (None, None),
        (None, Some(variable("a"))),
        (Some(Condition::Constant(false)), Some(variable("a"))),
    ];
    assert_eq!(roots(&set).len(), expected.len());
    for (index, (skip, include)) in expected.into_iter().enumerate() {
        let fragment = fragment(&set, index);
        assert_eq!((fragment.skip(), fragment.include()), (skip.as_ref(), include.as_ref()), "fragment {index}");
        // The condition is the fragment's, and not that of what is in it.
        let [Selection::Field(inner)] = selections(fragment.selection_set())[..] else { panic!("one field in fragment {index}") };
        assert_eq!((inner.skip(), inner.include()), (None, None), "fragment {index}");
    }
}

// ---------------------------------------------------------------------------------------
// Other directives, once bound
// ---------------------------------------------------------------------------------------

/// The other directives of a field, a spread, an inline fragment and an operation are kept
/// with their arguments, in the order they are written. `@skip` and `@include` are not among
/// them.
#[test]
fn directives_are_kept() {
    let schema = schema();
    let set = binds_to(
        &schema,
        "query ($v: Int, $b: Boolean!) @many(x: 1) @once @many(x: $v) {
            field @many(x: 2) @skip(if: $b) @many @include(if: true) @any(b: null, a: [$v])
            ...f @once(x: $v) @skip(if: true)
            ... @include(if: $b) @many(x: null) @on_INLINE_FRAGMENT { other }
            other @skip(if: $b)
            node(x: 3) @once(x: 4) { field @once(x: 5) }
        }
        fragment f on Query { field @many(x: 2) @skip(if: $b) @many @include(if: true) @any(b: null, a: [$v]) }",
    );
    assert_eq!(written(&schema, set.operation(None).unwrap().directives()), ["@many(x: 1)", "@once()", "@many(x: $v)"]);
    assert_eq!(written(&schema, field(&set, 0).directives()), ["@many(x: 2)", "@many()", "@any(b: null, a: [$v])"]);
    assert_eq!(written(&schema, fragment(&set, 1).directives()), ["@once(x: $v)"]);
    assert_eq!(written(&schema, fragment(&set, 2).directives()), ["@many(x: null)", "@on_INLINE_FRAGMENT()"]);
    assert_eq!(written(&schema, field(&set, 3).directives()), [""; 0]);
    let node = field(&set, 4);
    assert_eq!(written(&schema, node.directives()), ["@once(x: 4)"]);
    // An argument of the field is not one of its directive.
    assert_eq!(node.arguments().iter().map(|argument| argument.value().clone()).collect::<Vec<_>>(), [Input::Int("3".into())]);
    let [Selection::Field(inner)] = selections(node.selection_set().unwrap())[..] else { panic!("one field in `node`") };
    assert_eq!(written(&schema, inner.directives()), ["@once(x: 5)"]);
    let [Selection::Field(inner)] = selections(fragment(&set, 1).selection_set())[..] else { panic!("one field in `f`") };
    assert_eq!(written(&schema, inner.directives()), ["@many(x: 2)", "@many()", "@any(b: null, a: [$v])"]);
}

/// Each operation of a document has directives of its own.
#[test]
fn directives_of_each_operation() {
    let schema = schema();
    let set = binds_to(&schema, "query A @once(x: 1) { field } mutation B { field } subscription C @many(x: 2) @on_SUBSCRIPTION { field }");
    let kept: Vec<Vec<String>> = set.operations().map(|operation| written(&schema, operation.directives())).collect();
    assert_eq!(kept, [vec!["@once(x: 1)"], vec![], vec!["@many(x: 2)", "@on_SUBSCRIPTION()"]]);
}

// ---------------------------------------------------------------------------------------
// Directives of variables
// ---------------------------------------------------------------------------------------

/// A directive applied to a variable takes constants: a document that gives it a variable is
/// not read.
#[test]
fn directives_of_a_variable_are_constant() {
    binds("query ($v: Int = 1 @once(x: 1)) { node(x: $v) { field } }");
    for value in ["$v", "[$v]", "{ a: $v }"] {
        let source = format!("query ($v: Int @once(x: {value})) {{ node {{ field }} }}");
        let error = source.parse::<Document>().expect_err("a constant with a variable in it");
        let column = source.rfind("$v").unwrap() as u32 + 1;
        assert_eq!(error.location(), Location { line: 1, column }, "{source}\n{error}");
        assert!(says(&error.to_string(), "variable…constant"), "{source}\n{error}");
    }
}

/// The arguments of a directive applied to a variable are checked like any others, also
/// where the type of the variable is wrong.
#[test]
fn arguments_of_a_directive_of_a_variable() {
    refused("query ($v: Int @once(x: ‹\"1\"›, ‹y›: 2)) { node(x: $v) { field } }", &["`Int`…a string", "`@once` has no argument `y`"]);
    refused("query ($v: ‹Node› @once(x: ‹true›)) { node(x: $v) { field } }", &["`Node`", "`Int`…a boolean"]);
}
