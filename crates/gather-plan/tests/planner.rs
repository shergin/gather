//! What a plan is, for small operations, and what comes of executing it: the order of the
//! fields, fragments, interfaces and unions, `@skip` and `@include`, the plan as it prints,
//! nulls, mutations, and the limits.
//!
//! What is expected is written out by hand. Where nothing fails, the answer is also held
//! against a second one, made by the algorithms of the specification as they stand there:
//! `CollectFields` for every object of the response, with the values of the variables known.

mod plan_kit;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use gather_engine::{Context, Plan, Request};
use gather_plan::*;
use gather_schema::{FieldDefinition, OperationType, TypeDefinition};
use gather_syntax::{Definition, Document, FragmentDefinition, Location, Selection, SelectionSet, ValueKind};
use plan_kit::*;

// ---- Helpers ----------------------------------------------------------------------------

/// Objects that are of several interfaces and unions, and lead back to each other.
static ANIMALS: LazyLock<Kit> = LazyLock::new(|| {
    Kit::new(
        "
        type Query { a: Int b: Int c: Int d: Int self: Query user: User dog: Dog node: Node named: Named pet: Pet nodes: [Node!]! pets: [[Pet]] tag(n: Int, on: Boolean): String }
        interface Node { id: ID! }
        interface Named implements Node { id: ID! name: String friend: Named }
        type User implements Named & Node { id: ID! name: String friend: User age: Int pet: Pet }
        type Dog implements Named & Node { id: ID! name: String friend: Named barks: Boolean owner: User }
        type Cat implements Node { id: ID! lives: Int owner: User }
        union Pet = Dog | Cat
        ",
    )
});

/// The answers of the specification's own algorithms, for a request in which nothing fails.
struct Naive<'a> {
    kit: &'a Kit,
    fragments: HashMap<&'a str, FragmentDefinition<'a>>,
    /// The variables that are true.
    truths: Vec<&'a str>,
}

/// A collected fields map: each response name with its field set, in order.
type Collected<'a> = Vec<(&'a str, Vec<gather_syntax::Field<'a>>)>;

impl<'a> Naive<'a> {
    fn answer(kit: &'a Kit, document: &'a Document, truths: Vec<&'a str>) -> String {
        let mut operation = None;
        let mut fragments = HashMap::new();
        for definition in document.definitions() {
            match definition {
                Definition::Operation(found) => operation = Some(found),
                Definition::Fragment(fragment) => drop(fragments.insert(fragment.name().as_str(), fragment)),
                _ => {}
            }
        }
        let naive = Naive { kit, fragments, truths };
        let mut collected = Vec::new();
        naive.collect(kit.schema.query_type(), operation.expect("there is an operation").selection_set(), &mut Vec::new(), &mut collected);
        naive.execute(kit.schema.query_type(), 0, &collected)
    }

    fn collect(&self, object: TypeDefinition<'_>, set: SelectionSet<'a>, visited: &mut Vec<&'a str>, into: &mut Collected<'a>) {
        for selection in set {
            let directives = match selection {
                Selection::Field(field) => field.directives(),
                Selection::FragmentSpread(spread) => spread.directives(),
                Selection::InlineFragment(fragment) => fragment.directives(),
            };
            let given = |name: &str| {
                let directive = directives.iter().find(|directive| directive.name() == *name)?;
                match directive.arguments().get(0).expect("the directive has its argument").value().kind() {
                    ValueKind::Boolean(value) => Some(value),
                    ValueKind::Variable(name) => Some(self.truths.contains(&name.as_str())),
                    other => panic!("{other:?} is a condition"),
                }
            };
            if given("skip") == Some(true) || given("include") == Some(false) {
                continue;
            }
            let applies = |on: &str| self.kit.schema.type_named(on).expect("the type exists").is_possible(object.id());
            match selection {
                Selection::Field(field) => {
                    let key = field.response_key().as_str();
                    match into.iter_mut().find(|(known, _)| *known == key) {
                        Some((_, fields)) => fields.push(field),
                        None => into.push((key, vec![field])),
                    }
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.name().as_str();
                    if visited.contains(&name) {
                        continue;
                    }
                    visited.push(name);
                    let fragment = self.fragments[name];
                    if applies(fragment.type_condition().as_str()) {
                        self.collect(object, fragment.selection_set(), visited, into);
                    }
                }
                Selection::InlineFragment(fragment) => {
                    if fragment.type_condition().is_none_or(|on| applies(on.as_str())) {
                        self.collect(object, fragment.selection_set(), visited, into);
                    }
                }
            }
        }
    }

    fn execute(&self, object: TypeDefinition<'_>, number: usize, collected: &Collected<'a>) -> String {
        let entry = |(key, fields): &(&str, Vec<gather_syntax::Field<'a>>)| {
            let value = match object.selects(fields[0].name().as_str()).expect("the object has the field") {
                meta if meta.is_meta() => format!("\"{}\"", object.name()),
                field => self.complete(field, &self.kit.give(field, number), fields),
            };
            format!("\"{key}\":{value}")
        };
        format!("{{{}}}", collected.iter().map(entry).collect::<Vec<_>>().join(","))
    }

    fn complete(&self, field: FieldDefinition<'_>, give: &Give, fields: &[gather_syntax::Field<'a>]) -> String {
        match give {
            Give::Null => "null".to_owned(),
            Give::Int(value) => value.to_string(),
            Give::Float(value) => value.to_string(),
            Give::Boolean(value) => value.to_string(),
            Give::Text(text) => format!("\"{text}\""),
            Give::Object(ty, number) => {
                let object = self.kit.schema.type_definition(*ty);
                let mut collected = Vec::new();
                for field in fields {
                    self.collect(object, field.selection_set().expect("an object is selected from"), &mut Vec::new(), &mut collected);
                }
                self.execute(object, *number, &collected)
            }
            Give::List(items) => format!("[{}]", items.iter().map(|item| self.complete(field, item, fields)).collect::<Vec<_>>().join(",")),
            Give::Fail(_) | Give::Arguments => panic!("`{}` is not for this", field.name()),
        }
    }
}

/// Every choice of true and false for the variables of `text`, all of them `Boolean`, is
/// answered as the specification says. Returns the answers, in the order of counting up with
/// the first variable as the lowest bit.
#[track_caller]
fn every_choice(kit: &Kit, text: &str) -> Vec<String> {
    let document: Document = text.parse().unwrap_or_else(|error| panic!("{error}\nin the document:\n{text}"));
    let plan = kit.plan(text);
    let names: Vec<&str> = plan.variables().iter().map(|variable| variable.name()).collect();
    let mut answers = Vec::new();
    for choice in 0..1 << names.len() {
        let given: Vec<String> = names.iter().enumerate().map(|(at, name)| format!("\"{name}\": {}", choice >> at & 1 == 1)).collect();
        let truths = names.iter().enumerate().filter(|(at, _)| choice >> at & 1 == 1).map(|(_, name)| *name).collect();
        let given = format!("{{{}}}", given.join(", "));
        let answer = kit.data(text, &given);
        assert_eq!(answer, Naive::answer(kit, &document, truths), "the answer is not the specification's, for\n{text}\nwith {given}");
        answers.push(answer);
    }
    answers
}

/// `text`, which has no variables, is answered with `data`.
#[track_caller]
fn answers_in(kit: &Kit, text: &str, data: &str) {
    assert_eq!(every_choice(kit, text), [data], "for\n{text}");
}

#[track_caller]
fn answers(text: &str, data: &str) {
    answers_in(&ANIMALS, text, data);
}

/// The plan of `text` prints as `expected`, which is given with an indent.
#[track_caller]
fn prints_in(kit: &Kit, text: &str, expected: &str) {
    let expected: Vec<&str> = expected.lines().skip(1).map(|line| line.strip_prefix("        ").unwrap_or(line.trim())).collect();
    assert_eq!(kit.printed(text).trim_end(), expected.join("\n").trim_end(), "for\n{text}");
}

#[track_caller]
fn prints(text: &str, expected: &str) {
    prints_in(&ANIMALS, text, expected);
}

/// `text` has no plan. The error has `message`, and is about where `marked` first stands.
#[track_caller]
fn refuses_in(kit: &Kit, text: &str, marked: &str, message: &str) {
    let Err(error) = kit.try_plan(text) else { panic!("this is planned, and should not be:\n{text}") };
    refused_at(&error, text, marked, message);
}

#[track_caller]
fn refused_at(error: &Error, text: &str, marked: &str, message: &str) {
    assert_eq!(error.message(), message);
    let at = text.find(marked).expect("the marked part is in the text") as u32;
    assert_eq!(error.span().map(|span| span.start), Some(at), "{error}");
    assert_eq!(error.location(), Some(Location::of(text, at)));
}

// ---- The order of fields ----------------------------------------------------------------

/// Fields come in the order in which their keys are first selected.
#[test]
fn fields_in_the_order_they_are_selected() {
    answers("{ a b c }", r#"{"a":1,"b":1,"c":1}"#);
    answers("{ c a b }", r#"{"c":1,"a":1,"b":1}"#);
    // One field under several keys, and a key that is another field's name.
    answers("{ y: a x: a a }", r#"{"y":1,"x":1,"a":1}"#);
    answers("{ b: a a: b }", r#"{"b":1,"a":1}"#);
    // A key that comes again keeps its first place.
    answers("{ a b a c b }", r#"{"a":1,"b":1,"c":1}"#);
    answers("{ x: a b x: a }", r#"{"x":1,"b":1}"#);
    answers("{ b __typename a t: __typename __typename }", r#"{"b":1,"__typename":"Query","a":1,"t":"Query"}"#);
}

/// The fields of a fragment stand where the fragment does, and a fragment that is spread again
/// adds nothing.
#[test]
fn fields_of_fragments_stand_where_the_fragment_does() {
    answers("{ a ... { b c } d }", r#"{"a":1,"b":1,"c":1,"d":1}"#);
    answers("{ a ... on Query { b c } d }", r#"{"a":1,"b":1,"c":1,"d":1}"#);
    answers("{ a ...F d } fragment F on Query { b c }", r#"{"a":1,"b":1,"c":1,"d":1}"#);
    // Nested, with fields before and after the fragment inside.
    answers("{ a ...F d } fragment F on Query { ... { c ...G } x: a } fragment G on Query { b a }", r#"{"a":1,"c":1,"b":1,"x":1,"d":1}"#);
    // Spread twice, side by side and one in another.
    answers("{ ...F a ...F } fragment F on Query { b a c }", r#"{"b":1,"a":1,"c":1}"#);
    answers("{ ...F ...G } fragment F on Query { d ...G } fragment G on Query { c }", r#"{"d":1,"c":1}"#);
    answers("{ ...G ...F } fragment F on Query { d ...G } fragment G on Query { c }", r#"{"c":1,"d":1}"#);
    // A key that a fragment selects again keeps its first place, and so does one selected again
    // after the fragment.
    answers("{ b ... { a b } a c }", r#"{"b":1,"a":1,"c":1}"#);
}

/// A fragment applies to an object if it is on the object's type, on an interface the type
/// implements, or on a union it belongs to. Otherwise it adds nothing, whatever it selects.
#[test]
fn fragments_that_apply() {
    answers("{ dog { ... on Dog { name } ... on Named { x: name } ... on Node { id } ... on Pet { ... on Dog { barks } } } }", r#"{"dog":{"name":"name","x":"name","id":"id","barks":true}}"#);
    // The first possible type of `Node` is `User`.
    answers("{ node { ... on Dog { barks } id ... on Cat { lives } ... on Pet { __typename } ... on User { age } } }", r#"{"node":{"id":"id","age":1}}"#);
    answers("{ pet { ...D ...N } } fragment D on Dog { barks } fragment N on Node { id ...U } fragment U on User { age }", r#"{"pet":{"barks":true,"id":"id"}}"#);
    // On an interface, and inside of it on an object type: both have to apply.
    answers("{ nodes { ... on Named { ... on Dog { barks } ... on User { age } } } }", r#"{"nodes":[{"age":1},{"barks":true},{}]}"#);
    answers("{ nodes { ... on Pet { ... on Named { name } ... on Cat { lives } } } }", r#"{"nodes":[{},{"name":"name"},{"lives":1}]}"#);
}

/// What the selections of one key select is merged in the order of the selections.
#[test]
fn selections_of_one_field_are_merged() {
    answers("{ user { name } a user { age name id } }", r#"{"user":{"name":"name","age":1,"id":"id"},"a":1}"#);
    answers("{ user { friend { name } } ...F } fragment F on Query { user { age friend { id name } } }", r#"{"user":{"friend":{"name":"name","id":"id"},"age":1}}"#);
    answers("{ ...F user { id } ... { user { age } } } fragment F on Query { b user { name } }", r#"{"b":1,"user":{"name":"name","id":"id","age":1}}"#);
    // Three levels, where the merged sets at each have the same key again.
    answers(
        "{ self { self { a } b } self { b self { b self { c } } } self { self { self { a c } a } } }",
        r#"{"self":{"self":{"a":1,"b":1,"self":{"c":1,"a":1}},"b":1}}"#,
    );
    // Through an interface: what is merged for each object is what applies to it.
    answers(
        "{ nodes { ... on Named { friend { name } } ... on Dog { friend { id } } ... on User { friend { age name } } } }",
        r#"{"nodes":[{"friend":{"name":"name","age":1}},{"friend":{"name":"name","id":"id"}},{}]}"#,
    );
}

// ---- Interfaces and unions --------------------------------------------------------------

/// Each object has the fields of its own type, in the order that is right for it.
#[test]
fn objects_of_several_types() {
    answers("{ nodes { __typename } }", r#"{"nodes":[{"__typename":"User"},{"__typename":"Dog"},{"__typename":"Cat"}]}"#);
    answers("{ pets { __typename ... on Cat { lives } ... on Node { id } } }", r#"{"pets":[[{"__typename":"Dog","id":"id"},{"__typename":"Cat","lives":1,"id":"id"}]]}"#);
    answers(
        "{ nodes { ... on Dog { barks } id ... on Cat { lives id } ... on User { x: id } } }",
        r#"{"nodes":[{"id":"id","x":"id"},{"barks":true,"id":"id"},{"id":"id","lives":1}]}"#,
    );
    // One key for different fields of different types.
    answers("{ nodes { ... on User { x: age } ... on Cat { x: lives } } }", r#"{"nodes":[{"x":1},{},{"x":1}]}"#);
}

/// An object of a type that nothing is selected for is an empty object.
#[test]
fn objects_that_nothing_is_selected_for() {
    answers("{ nodes { ... on Cat { lives } } }", r#"{"nodes":[{},{},{"lives":1}]}"#);
    answers("{ node { ... on Cat { lives } } a }", r#"{"node":{},"a":1}"#);
    answers("{ user { ... @skip(if: true) { name } } a }", r#"{"user":{},"a":1}"#);
    answers("{ a @skip(if: true) }", "{}");
}

/// `__typename` is the name of the object's own type, wherever it is asked for.
#[test]
fn typename_everywhere() {
    answers("{ __typename user { __typename friend { t: __typename } } pet { __typename } }", r#"{"__typename":"Query","user":{"__typename":"User","friend":{"t":"User"}},"pet":{"__typename":"Dog"}}"#);
    answers("{ pets { ... on Named { __typename } ...P } } fragment P on Pet { t: __typename }", r#"{"pets":[[{"__typename":"Dog","t":"Dog"},{"t":"Cat"}]]}"#);
    let kit = Kit::new("type Query { a: Int } type Mutation { a: Int }");
    assert_eq!(kit.data("mutation { __typename a }", "{}"), r#"{"__typename":"Mutation","a":1}"#);
}

/// A field that is selected through an interface is the object's own: its kernel, its type,
/// its arguments and their defaults.
#[test]
fn the_field_of_the_object_and_not_of_the_interface() {
    let schema = "
        type Query { all: [Sized] }
        interface Sized { size(in: Int = 1): String }
        type Box implements Sized { size(in: Int = 2): String! }
        type Bag implements Sized { size(extra: Int = 3, in: Int = 4): String }
        type Jar implements Sized { size(in: Int): String }
    ";
    let kit = Kit::with(schema, ["Box.size", "Bag.size", "Jar.size"].map(|field| (field, always(Give::Arguments))));
    assert_eq!(kit.data("{ all { size } }", "{}"), r#"{"all":[{"size":"in=2"},{"size":"extra=3 in=4"},{"size":""}]}"#);
    assert_eq!(kit.data("{ all { size(in: 7) } }", "{}"), r#"{"all":[{"size":"in=7"},{"size":"extra=3 in=7"},{"size":"in=7"}]}"#);
    assert_eq!(kit.data("query ($n: Int) { all { size(in: $n) } }", "{}"), r#"{"all":[{"size":"in=2"},{"size":"extra=3 in=4"},{"size":""}]}"#);
    prints_in(
        &kit,
        "{ all { size } }",
        "
        P0 Query
          all: [Object]  Query.all -> P1, P2, P3
        P1 Box
          size: String!  Box.size
        P2 Bag
          size: String  Bag.size
        P3 Jar
          size: String  Jar.size
        ",
    );
}

/// The default that lets an argument be left out is the interface's, and the object's own field
/// has none: the field fails for that object, and for no other.
#[test]
fn an_argument_that_only_the_interface_has_a_default_for() {
    let schema = "
        type Query { all: [Sized] }
        interface Sized { size(n: Int! = 1): String }
        type Box implements Sized { size(n: Int!): String }
        type Bag implements Sized { size(n: Int! = 2): String }
    ";
    let kit = Kit::with(schema, ["Box.size", "Bag.size"].map(|field| (field, always(Give::Arguments))));
    let answer = kit.answer("{ all { size } }", "{}");
    assert_eq!(answer.data, r#"{"all":[{"size":null},{"size":"n=2"}]}"#);
    assert_eq!(answer.errors, [r#"argument `n`: no value is given, and `Int!` cannot be null at ["all",0,"size"]"#]);
    assert_eq!(kit.data("{ all { size(n: 5) } }", "{}"), r#"{"all":[{"size":"n=5"},{"size":"n=5"}]}"#);
}

/// An object says that it is of a type the field cannot return: an error of the field, and
/// nothing else is lost.
#[test]
fn an_object_of_an_impossible_type() {
    let schema = "type Query { a: Int pet: Pet } union Pet = Dog type Dog { a: Int } type Cat { a: Int }";
    let cat = Kit::new(schema).ty("Cat");
    let kit = Kit::with(schema, [("Query.pet", always(Give::Object(cat, 0)))]);
    let answer = kit.answer("{ pet { __typename } a }", "{}");
    assert_eq!(answer.data, r#"{"pet":null,"a":1}"#);
    assert_eq!(answer.errors, [format!("an object of type {} is not a possible type of field `pet` at [\"pet\"]", object_id(cat).0)]);
}

/// No object type implements the interface, so there is no object that the field could give.
/// It can still be selected, and is null.
#[test]
fn an_interface_that_nothing_implements() {
    answers_in(&Kit::new("type Query { a: Int none: None } interface None { a: Int }"), "{ none { a } a }", r#"{"none":null,"a":1}"#);
}

// ---- `@skip` and `@include` -------------------------------------------------------------

/// A constant is settled in the plan: what it leaves out is not there, and what it leaves in is
/// there under no condition.
#[test]
fn constant_conditions() {
    for (directives, included) in [
        ("@skip(if: true)", false),
        ("@skip(if: false)", true),
        ("@include(if: true)", true),
        ("@include(if: false)", false),
        ("@skip(if: false) @include(if: true)", true),
        ("@include(if: true) @skip(if: true)", false),
        ("@skip(if: false) @include(if: false)", false),
        ("@include(if: false) @skip(if: true)", false),
    ] {
        for (selection, fragment) in [("b", ""), ("... { b }", ""), ("... on Query { b }", ""), ("...F", "fragment F on Query { b }")] {
            let selection = match selection.split_once(" {") {
                Some((before, set)) => format!("{before} {directives} {{{set}"),
                None => format!("{selection} {directives}"),
            };
            let text = format!("{{ a {selection} c }} {fragment}");
            answers(&text, if included { r#"{"a":1,"b":1,"c":1}"# } else { r#"{"a":1,"c":1}"# });
            let printed = ANIMALS.printed(&text);
            assert!(!printed.contains(" if ") && !printed.contains("c0:"), "{printed}");
            assert_eq!(printed.contains("  b: "), included, "{printed}");
        }
    }
    // Left out, a selection has no part in where its key stands or in what is merged.
    answers("{ a @skip(if: true) b a }", r#"{"b":1,"a":1}"#);
    answers("{ user @include(if: false) { name } a user { id } }", r#"{"a":1,"user":{"id":"id"}}"#);
    answers("{ ...F @skip(if: true) a ...F } fragment F on Query { b }", r#"{"a":1,"b":1}"#);
}

/// One variable, in both directives and in every kind of selection.
#[test]
fn a_variable_as_a_condition() {
    let (without, with) = (r#"{"a":1,"c":1}"#, r#"{"a":1,"b":1,"c":1}"#);
    for (directive, expected) in [("@skip(if: $v)", [with, without]), ("@include(if: $v)", [without, with])] {
        for (selection, fragment) in [("b _", ""), ("... _ { b }", ""), ("... on Query _ { b }", ""), ("...F _", "fragment F on Query { b }")] {
            let text = format!("query ($v: Boolean!) {{ a {} c }} {fragment}", selection.replace('_', directive));
            assert_eq!(every_choice(&ANIMALS, &text), expected, "for\n{text}");
        }
    }
}

/// Both directives on one selection: it is included if it is not skipped and included.
#[test]
fn both_directives_on_one_selection() {
    let (without, with) = (r#"{"b":1}"#, r#"{"a":1,"b":1}"#);
    for directives in ["@skip(if: $s) @include(if: $i)", "@include(if: $i) @skip(if: $s)"] {
        let text = format!("query ($s: Boolean!, $i: Boolean!) {{ a {directives} b }}");
        assert_eq!(every_choice(&ANIMALS, &text), [without, without, with, without]);
    }
    // One of the two is a constant.
    assert_eq!(every_choice(&ANIMALS, "query ($i: Boolean!) { a @skip(if: false) @include(if: $i) b }"), [without, with]);
    assert_eq!(every_choice(&ANIMALS, "query ($i: Boolean!) { a @skip(if: true) @include(if: $i) b }"), [without, without]);
}

/// A `Boolean` variable with a default can be given to `@skip` and `@include`, and a request can
/// still say that it is null. It is not true then: `@skip` does not skip, and `@include` does
/// not include.
#[test]
fn a_condition_that_is_null() {
    let text = "query ($v: Boolean = true) { a @skip(if: $v) b @include(if: $v) c }";
    assert_eq!(ANIMALS.data(text, "{}"), r#"{"b":1,"c":1}"#);
    assert_eq!(ANIMALS.data(text, r#"{"v": null}"#), r#"{"a":1,"c":1}"#);
    // Asked both ways, it does not include.
    assert_eq!(ANIMALS.data("query ($v: Boolean = true) { a @skip(if: $v) @include(if: $v) b }", r#"{"v": null}"#), r#"{"b":1}"#);
    // Together with another variable, on fragments, and on what is merged below.
    let text = "query ($v: Boolean = true, $w: Boolean!) { a @skip(if: $v) @include(if: $w) ... @include(if: $v) { b } ...F @skip(if: $v) user { id } } fragment F on Query { c user @include(if: $w) { name } }";
    let document: Document = text.parse().unwrap();
    for (json, truths, expected) in [
        (r#"{"v": null, "w": true}"#, vec!["w"], r#"{"a":1,"c":1,"user":{"name":"name","id":"id"}}"#),
        (r#"{"v": null, "w": false}"#, vec![], r#"{"c":1,"user":{"id":"id"}}"#),
        (r#"{"w": true}"#, vec!["v", "w"], r#"{"b":1,"user":{"id":"id"}}"#),
    ] {
        assert_eq!(ANIMALS.data(text, json), expected, "with {json}");
        assert_eq!(Naive::answer(&ANIMALS, &document, truths), expected, "with {json}");
    }
}

/// A variable that has to be both true and false: the selection is never included, and the
/// plan has nothing of it.
#[test]
fn a_variable_asked_both_ways() {
    for text in [
        "query ($v: Boolean!) { a @skip(if: $v) @include(if: $v) b }",
        "query ($v: Boolean!) { ... @skip(if: $v) { a @include(if: $v) } b }",
        "query ($v: Boolean!) { ... @include(if: $v) { ... { ...F @skip(if: $v) } } b } fragment F on Query { a }",
    ] {
        assert_eq!(every_choice(&ANIMALS, text), [r#"{"b":1}"#; 2]);
        prints(
            text,
            "
        P0 Query
          b: Int  Query.b
        ",
        );
    }
}

/// A key that is selected under several conditions stands where the first selection of it that
/// is included does.
#[test]
fn a_field_stands_where_its_first_included_selection_does() {
    let text = "query ($x: Boolean!, $y: Boolean!) { a @include(if: $x) b a @include(if: $y) c a }";
    let expected = [r#"{"b":1,"c":1,"a":1}"#, r#"{"a":1,"b":1,"c":1}"#, r#"{"b":1,"a":1,"c":1}"#, r#"{"a":1,"b":1,"c":1}"#];
    assert_eq!(every_choice(&ANIMALS, text), expected);
    // Included under opposite conditions, it is always there, in one place or the other.
    let text = "query ($x: Boolean!) { a @include(if: $x) b a @skip(if: $x) }";
    assert_eq!(every_choice(&ANIMALS, text), [r#"{"b":1,"a":1}"#, r#"{"a":1,"b":1}"#]);
    // A fragment that is spread again under another condition.
    let text = "query ($x: Boolean!, $y: Boolean!) { ...F @include(if: $x) b ...F @include(if: $y) } fragment F on Query { a c }";
    assert_eq!(every_choice(&ANIMALS, text), [r#"{"b":1}"#, r#"{"a":1,"c":1,"b":1}"#, r#"{"b":1,"a":1,"c":1}"#, r#"{"a":1,"c":1,"b":1}"#]);
}

/// The selections of one object field under different conditions: what is selected of the
/// object depends on which of them are included.
#[test]
fn merged_selections_under_conditions() {
    let text = "query ($x: Boolean!, $y: Boolean!) { user @include(if: $x) { name } a user @include(if: $y) { id name } }";
    let expected = [r#"{"a":1}"#, r#"{"user":{"name":"name"},"a":1}"#, r#"{"a":1,"user":{"id":"id","name":"name"}}"#, r#"{"user":{"name":"name","id":"id"},"a":1}"#];
    assert_eq!(every_choice(&ANIMALS, text), expected);
}

/// A condition on a fragment applies to all that is in it, at any depth, together with the
/// conditions inside.
#[test]
fn nested_conditions() {
    let text = "query ($x: Boolean!, $y: Boolean!) { ... @include(if: $x) { a ...F @skip(if: $y) user { id } } user { name @include(if: $y) } } fragment F on Query { b user { age } }";
    let expected = [
        r#"{"user":{}}"#,
        r#"{"a":1,"b":1,"user":{"age":1,"id":"id"}}"#,
        r#"{"user":{"name":"name"}}"#,
        r#"{"a":1,"user":{"id":"id","name":"name"}}"#,
    ];
    assert_eq!(every_choice(&ANIMALS, text), expected);
}

/// Up to four variables in arrangements that are easy to get wrong, for every choice of their
/// values, against the specification's algorithm.
#[test]
fn arrangements_of_conditions() {
    let head = "query ($w: Boolean!, $x: Boolean!, $y: Boolean!, $z: Boolean!) ";
    for body in [
        // Every condition on one key, among others.
        "{ a @include(if: $w) b @skip(if: $x) a @include(if: $y) c a @skip(if: $z) b }",
        // Under a condition first, under less of it after, and the other way around.
        "{ ... @include(if: $w) { a @include(if: $x) b } a @include(if: $x) c @skip(if: $y) a b @include(if: $z) }",
        "{ a @include(if: $x) c ... @include(if: $w) { a @include(if: $x) b @skip(if: $y) } b a @include(if: $z) }",
        // A fragment gone into under several conditions, and in another fragment.
        "{ ...F @include(if: $w) d ...G @include(if: $x) ...F @skip(if: $y) } fragment F on Query { a b @include(if: $z) } fragment G on Query { c ...F }",
        // Objects merged at two levels.
        "{ self @include(if: $w) { a self { b } } self @skip(if: $x) { self @include(if: $y) { c b } a b } b self { self { a @skip(if: $z) c } } }",
        // The same selections reached with different conditions left over.
        "{ self @include(if: $w) { ...F @include(if: $x) } x: self { ...F @include(if: $x) } y: self @skip(if: $y) { ...F } z: self { ...F @include(if: $z) ...F } } fragment F on Query { a self { b @include(if: $w) } }",
        // The conditions of both ways to an object have something in common.
        "{ ... @include(if: $w) { self @include(if: $x) { a b } self @include(if: $y) { b a @skip(if: $x) c } } self @include(if: $z) @skip(if: $w) { c } }",
        // They have something in common, and each has something of its own.
        "{ ... @include(if: $w) { self @include(if: $x) { a self { b } } b self @include(if: $y) { c self @skip(if: $z) { a } a } } }",
        // By type and by condition.
        "{ nodes { id @skip(if: $w) ... on Named @include(if: $x) { name friend { id } } ... on Dog { friend @include(if: $y) { name } id } ... on Pet @skip(if: $z) { ... on Cat { lives } __typename } } }",
        // A variable that is asked both ways on the way.
        "{ ...F @include(if: $w) ...F @skip(if: $w) } fragment F on Query { a @include(if: $w) b @skip(if: $w) c @include(if: $x) a @skip(if: $y) d @include(if: $z) }",
    ] {
        assert_eq!(every_choice(&ANIMALS, &format!("{head}{body}")).len(), 16);
    }
}

// ---- The plan as it prints --------------------------------------------------------------

/// Everything the engine and the plan print, as it is.
#[test]
fn a_plan_prints() {
    let kit = Kit::new("type Query { user: User } type User { name: String! age: Int }");
    let plan = kit.plan("query ($a: Boolean!, $b: Boolean!) { user { name age @include(if: $a) @skip(if: $b) } }");
    let [query, user] = ["Query", "User"].map(|name| object_id(kit.ty(name)).0);
    // The map has a kernel for `__typename` of each of the two types ahead of its own.
    let expected = format!(
        "P0 object {query} rows planner::plan_kit::Thing\n  user: Object  pure K2 -> P1\nP1 object {user} rows planner::plan_kit::Thing\n  name: String!  pure K3\n  age: Int  pure K4  if c0\nc0: $a & !$b\n"
    );
    assert_eq!(plan.to_string(), expected);
    // The engine's plan knows nothing of what the conditions ask.
    assert_eq!(format!("{}c0: $a & !$b\n", plan.plan()), expected);
}

/// A field of an interface or a union has a position for each type its objects can be of, one
/// with nothing in it included.
#[test]
fn a_position_for_each_possible_type() {
    prints(
        "{ pets { ... on Named { name } ... on Dog { owner { age } } } }",
        "
        P0 Query
          pets: [[Object]]  Query.pets -> P1, P3
        P1 Dog
          name: String  Dog.name
          owner: Object  Dog.owner -> P2
        P2 User
          age: Int  User.age
        P3 Cat
        ",
    );
}

/// The same selections for the same type are one position. Selections that say the same but are
/// written twice are not looked at that closely, and neither are those of another type.
#[test]
fn equal_selections_share_a_position() {
    prints(
        "{ user { ...F } dog { owner { ...F } } x: user { friend { ...F } } } fragment F on User { friend { name } }",
        "
        P0 Query
          user: Object  Query.user -> P1
          dog: Object  Query.dog -> P3
          x: Object  Query.user -> P5
        P1 User
          friend: Object  User.friend -> P2
        P2 User
          name: String  User.name
        P3 Dog
          owner: Object  Dog.owner -> P4
        P4 User
          friend: Object  User.friend -> P2
        P5 User
          friend: Object  User.friend -> P6
        P6 User
          friend: Object  User.friend -> P2
        ",
    );
    // Through a fragment that holds the field itself, the selection set is one and the same.
    prints(
        "{ dog { friend { ...F } } node { ...F } } fragment F on Named { friend { id } }",
        "
        P0 Query
          dog: Object  Query.dog -> P1
          node: Object  Query.node -> P6, P7, P8
        P1 Dog
          friend: Object  Dog.friend -> P2, P4
        P2 User
          friend: Object  User.friend -> P3
        P3 User
          id: ID!  User.id
        P4 Dog
          friend: Object  Dog.friend -> P3, P5
        P5 Dog
          id: ID!  Dog.id
        P6 User
          friend: Object  User.friend -> P3
        P7 Dog
          friend: Object  Dog.friend -> P3, P5
        P8 Cat
        ",
    );
}

/// A selection set that comes up again for a field, under conditions that add nothing to the
/// first time, is not part of what the position is for: it is the one that another place has.
#[test]
fn selection_sets_that_add_nothing_do_not_keep_positions_apart() {
    prints(
        "query ($a: Boolean!, $b: Boolean!) { ...F @include(if: $a) ...F @include(if: $b) self { ...F } } fragment F on Query { user @include(if: $a) { name } }",
        "
        P0 Query
          user: Object  Query.user -> P1  if c0
          self: Object  Query.self -> P2
        P1 User
          name: String  User.name
        P2 Query
          user: Object  Query.user -> P1  if c0
        c0: $a
        ",
    );
}

/// Each combination of conditions that a field is emitted under is one condition of the plan,
/// however it is written. What the variables are asked is in the order they are defined in.
#[test]
fn the_conditions_of_a_plan() {
    prints(
        "query ($a: Boolean!, $b: Boolean!) {
            a @include(if: $a) @skip(if: $b)
            ... @skip(if: $b) { b @include(if: $a) c }
            d @include(if: $a) d @include(if: $b)
        }",
        "
        P0 Query
          a: Int  Query.a  if c0
          b: Int  Query.b  if c0
          c: Int  Query.c  if c1
          d: Int  Query.d  if c2|c3
        c0: $a & !$b
        c1: !$b
        c2: $a
        c3: $b
        ",
    );
    // A selection that adds nothing to an earlier one asks for no condition.
    prints(
        "query ($a: Boolean!, $b: Boolean!) { a a @include(if: $a) b @include(if: $a) b @skip(if: $b) @include(if: $a) }",
        "
        P0 Query
          a: Int  Query.a
          b: Int  Query.b  if c0
        c0: $a
        ",
    );
    // Under a condition first and under none after: the field runs always.
    prints(
        "query ($a: Boolean!) { a @include(if: $a) b a }",
        "
        P0 Query
          a: Int  Query.a
          b: Int  Query.b
        c0: $a
        ",
    );
}

/// What every way to an object asks is not asked again below it. What only some of them ask is.
#[test]
fn shared_conditions_are_not_repeated_below() {
    prints(
        "query ($a: Boolean!) { ... @include(if: $a) { user { name } } }",
        "
        P0 Query
          user: Object  Query.user -> P1  if c0
        P1 User
          name: String  User.name
        c0: $a
        ",
    );
    prints(
        "query ($a: Boolean!, $b: Boolean!, $c: Boolean!) { ... @include(if: $a) { user @include(if: $b) { name } user @skip(if: $c) { age } } }",
        "
        P0 Query
          user: Object  Query.user -> P1  if c2|c3
        P1 User
          name: String  User.name  if c0
          age: Int  User.age  if c1
        c0: $b
        c1: !$c
        c2: $a & $b
        c3: $a & !$c
        ",
    );
    // One way asks for nothing, so nothing is shared.
    prints(
        "query ($a: Boolean!) { user @include(if: $a) { name } user { age } }",
        "
        P0 Query
          user: Object  Query.user -> P1
        P1 User
          name: String  User.name  if c0
          age: Int  User.age
        c0: $a
        ",
    );
    // With what is shared taken out, two places under different conditions are one position.
    prints(
        "query ($a: Boolean!, $b: Boolean!) { ...F @include(if: $a) self { ...F @include(if: $b) } } fragment F on Query { user { name } }",
        "
        P0 Query
          user: Object  Query.user -> P1  if c0
          self: Object  Query.self -> P2
        P1 User
          name: String  User.name
        P2 Query
          user: Object  Query.user -> P1  if c1
        c0: $a
        c1: $b
        ",
    );
}

// ---- Types and nulls --------------------------------------------------------------------

/// The engine is told the type of a field as the schema has it, for every way to wrap a type in
/// up to seven lists with every level nullable or not.
#[test]
fn every_wrapper_of_a_type() {
    let mut types = vec!["T".to_owned(), "T!".to_owned()];
    let mut last = types.clone();
    for _ in 0..7 {
        last = last.iter().flat_map(|ty| [format!("[{ty}]"), format!("[{ty}]!")]).collect();
        types.extend(last.iter().cloned());
    }
    assert_eq!(types.len(), 510);
    let fields: String = types.iter().enumerate().map(|(at, ty)| format!("f{at}: {} o{at}: {} ", ty.replace('T', "Int"), ty.replace('T', "Leaf"))).collect();
    let kit = Kit::new(&format!("type Query {{ {fields} }} type Leaf {{ a: Int }}"));
    let text: String = (0..types.len()).map(|at| format!("f{at} o{at} {{ a }} ")).collect();
    let text = format!("{{ {text} }}");
    let printed = kit.printed(&text);
    let mut expected = Vec::new();
    for (at, ty) in types.iter().enumerate() {
        let (field, objects) = (format!("  f{at}: {}  Query.f{at}", ty.replace('T', "Int")), format!("  o{at}: {}  Query.o{at} -> P", ty.replace('T', "Object")));
        let mut lines = printed.lines().skip(1 + 2 * at);
        assert_eq!(lines.next(), Some(&*field));
        assert!(lines.next().is_some_and(|line| line.starts_with(&objects)), "{objects} is not in\n{printed}");
        let nested = |leaf: &str| ty.replace(['!', ']'], "").replace('T', leaf) + &"]".repeat(ty.matches(']').count());
        expected.push(format!("\"f{at}\":{},\"o{at}\":{}", nested("1"), nested(r#"{"a":1}"#)));
    }
    assert_eq!(kit.data(&text, "{}"), format!("{{{}}}", expected.join(",")));
}

/// The kinds of leaf the engine tells apart, and what it takes for each.
#[test]
fn leaf_types() {
    let schema = "type Query { i: Int f: Float s: String b: Boolean id: ID! day: Day date: [Date!] json: Json } enum Day { MON TUE } scalar Date scalar Json";
    let special = [
        ("Query.f", always(Give::Int(2))),
        ("Query.id", always(Give::Int(7))),
        ("Query.day", always(Give::Text("TUE".into()))),
        ("Query.date", always(Give::List(vec![Give::Int(1 << 40), Give::Text("today".into())]))),
        ("Query.json", always(Give::Boolean(false))),
    ];
    let kit = Kit::with(schema, special);
    let text = "{ i f s b id day date json }";
    prints_in(
        &kit,
        text,
        "
        P0 Query
          i: Int  Query.i
          f: Float  Query.f
          s: String  Query.s
          b: Boolean  Query.b
          id: ID!  Query.id
          day: Scalar  Query.day
          date: [Scalar!]  Query.date
          json: Scalar  Query.json
        ",
    );
    assert_eq!(kit.data(text, "{}"), r#"{"i":1,"f":2,"s":"s","b":true,"id":"7","day":"TUE","date":[1099511627776,"today"],"json":false}"#);
    // Of the wrong kind, a leaf is an error at its field.
    let kit = Kit::with("type Query { i: Int b: Boolean }", [("Query.i", always(Give::Text("one".into())))]);
    let answer = kit.answer("{ i b }", "{}");
    assert_eq!(answer.data, r#"{"i":null,"b":true}"#);
    assert_eq!(answer.errors, [r#"the resolver returned a string where the field is declared as `Int` at ["i"]"#]);
}

/// A null where there may be none takes the place of the nearest value around it that may be
/// null.
#[test]
fn nulls_travel_up() {
    // An object with an even number is broken.
    let odd = |give: Give| -> Answer { Arc::new(move |number| if number % 2 == 0 { Give::Null } else { give.clone() }) };
    let schema = "
        type Query { user: User must: User! list: [User] strict: [User!] grid: [[User!]!] keep: [[User!]] numbers: [Int!] a: Int }
        type User { name: String! nick: String self: User! }
    ";
    let user = Kit::new(schema).ty("User");
    let users = |numbers: &[usize]| Give::List(numbers.iter().map(|number| Give::Object(user, *number)).collect());
    let special = [
        ("User.name", odd(Give::Text("name".into()))),
        ("User.nick", odd(Give::Text("nick".into()))),
        ("Query.user", always(Give::Object(user, 0))),
        ("User.self", always(Give::Object(user, 0))),
        ("Query.must", always(Give::Object(user, 0))),
        ("Query.list", always(users(&[1, 0, 3]))),
        ("Query.strict", always(users(&[1, 0, 3]))),
        ("Query.grid", always(Give::List(vec![users(&[1]), users(&[3, 2])]))),
        ("Query.keep", always(Give::List(vec![users(&[1]), users(&[3, 2])]))),
        ("Query.numbers", always(Give::List(vec![Give::Int(1), Give::Null]))),
    ];
    let kit = Kit::with(schema, special);
    let field = "a non-null field resolved to null at ";
    for (text, data, error) in [
        ("{ user { nick } a }", r#"{"user":{"nick":null},"a":1}"#, None),
        ("{ user { nick name } a }", r#"{"user":null,"a":1}"#, Some(format!(r#"{field}["user","name"]"#))),
        ("{ user { self { x: name } } a }", r#"{"user":null,"a":1}"#, Some(format!(r#"{field}["user","self","x"]"#))),
        ("{ a must { name } }", "null", Some(format!(r#"{field}["must","name"]"#))),
        ("{ list { name } a }", r#"{"list":[{"name":"name"},null,{"name":"name"}],"a":1}"#, Some(format!(r#"{field}["list",1,"name"]"#))),
        ("{ strict { name } a }", r#"{"strict":null,"a":1}"#, Some(format!(r#"{field}["strict",1,"name"]"#))),
        ("{ grid { name } a }", r#"{"grid":null,"a":1}"#, Some(format!(r#"{field}["grid",1,1,"name"]"#))),
        ("{ keep { name } a }", r#"{"keep":[[{"name":"name"}],null],"a":1}"#, Some(format!(r#"{field}["keep",1,1,"name"]"#))),
        ("{ numbers a }", r#"{"numbers":null,"a":1}"#, Some(r#"a non-null list item resolved to null at ["numbers",1]"#.to_owned())),
    ] {
        let answer = kit.answer(text, "{}");
        assert_eq!(answer.data, data, "for {text}");
        assert_eq!(answer.errors, Vec::from_iter(error), "for {text}");
    }
    // A non-null field that is not included for the request cannot break anything.
    let text = "query ($a: Boolean!) { user { nick name @include(if: $a) } }";
    assert_eq!(kit.data(text, r#"{"a": false}"#), r#"{"user":{"nick":null}}"#);
    assert_eq!(kit.answer(text, r#"{"a": true}"#).data, r#"{"user":null}"#);
}

// ---- Mutations --------------------------------------------------------------------------

/// The fields of a mutation's root run one after another, each with everything below it, in the
/// order of the response.
#[test]
fn mutations_run_in_order() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let logs = |name: &'static str, give: Give| -> Answer {
        let log = log.clone();
        Arc::new(move |_| {
            log.lock().unwrap().push(name);
            give.clone()
        })
    };
    let schema = "type Query { a: Int } type Mutation { one: Int two: Step three: Int } type Step { deep: Int next: Step }";
    let step = Kit::new(schema).ty("Step");
    let special = [
        ("Mutation.one", logs("one", Give::Int(1))),
        ("Mutation.two", logs("two", Give::Object(step, 1))),
        ("Mutation.three", logs("three", Give::Int(3))),
        ("Step.deep", logs("deep", Give::Int(2))),
        ("Step.next", logs("next", Give::Object(step, 1))),
    ];
    let kit = Kit::with(schema, special);
    let ran = |text: &str, json: &str| {
        let set = kit.bind(text);
        let [pure, effect] = [&kit.pure, &kit.effect].map(|map| {
            log.lock().unwrap().clear();
            let plan = map.plan(set.operation(None).unwrap(), Budget::UNLIMITED).unwrap();
            assert_eq!(plan.operation_type(), OperationType::Mutation);
            let answer = kit.execute(map, &plan, json);
            assert_eq!(answer.errors, [""; 0]);
            (answer.data, log.lock().unwrap().join(" "))
        });
        assert_eq!(pure, effect);
        pure
    };
    let (data, order) = ran("mutation { three two { next { deep } } one x: two { deep } }", "{}");
    assert_eq!(data, r#"{"three":3,"two":{"next":{"deep":2}},"one":1,"x":{"deep":2}}"#);
    assert_eq!(order, "three two next deep one two deep");
    // A field that is selected twice runs once, where it is first included.
    let text = "mutation ($a: Boolean!) { one @include(if: $a) ...F one } fragment F on Mutation { three two { deep } }";
    assert_eq!(ran(text, r#"{"a": true}"#), (r#"{"one":1,"three":3,"two":{"deep":2}}"#.to_owned(), "one three two deep".to_owned()));
    assert_eq!(ran(text, r#"{"a": false}"#), (r#"{"three":3,"two":{"deep":2},"one":1}"#.to_owned(), "three two deep one".to_owned()));
}

/// What a field of a mutation's root changes is seen below it, and nothing that a later one
/// changes is. Run together, as the fields of a query are, all of them would see the last.
#[test]
fn a_mutation_sees_what_came_before_it() {
    let schema = "type Query { a: Int } type Mutation { add: Counter } type Counter { value: Int }";
    let counter = Kit::new(schema).ty("Counter");
    let value = Arc::new(Mutex::new(0));
    let (added, read) = (value.clone(), value.clone());
    let special: [(&str, Answer); 2] = [
        (
            "Mutation.add",
            Arc::new(move |_| {
                *added.lock().unwrap() += 1;
                Give::Object(counter, 0)
            }),
        ),
        ("Counter.value", Arc::new(move |_| Give::Int(*read.lock().unwrap()))),
    ];
    let kit = Kit::with(schema, special);
    let set = kit.bind("mutation { first: add { value } second: add { value } third: add { value } }");
    for map in [&kit.pure, &kit.effect] {
        *value.lock().unwrap() = 0;
        let plan = map.plan(set.operation(None).unwrap(), Budget::UNLIMITED).unwrap();
        assert_eq!(kit.execute(map, &plan, "{}").data, r#"{"first":{"value":1},"second":{"value":2},"third":{"value":3}}"#);
    }
}

// ---- Limits -----------------------------------------------------------------------------

/// Sixty-three combinations of conditions have room in a plan, and one more has not.
#[test]
fn as_many_conditions_as_a_plan_has_room_for() {
    let message = "the operation gives variables to `@skip` and `@include` in more than 63 combinations, which is as many as a plan has room for";
    // A variable for each.
    let text = |n: usize| {
        let (definitions, fields): (String, String) = (0..n).map(|at| (format!("$v{at}: Boolean! "), format!("a{at}: a @include(if: $v{at}) "))).unzip();
        format!("query ({definitions}) {{ {fields} }}")
    };
    let (full, over) = (text(63), text(64));
    assert_eq!(ANIMALS.data(&full, &format!("{{{}}}", (0..63).map(|at| format!("\"v{at}\": {}", at == 0 || at == 62)).collect::<Vec<_>>().join(","))), r#"{"a0":1,"a62":1}"#);
    refuses_in(&ANIMALS, &over, "a63: a", message);

    // Four variables are enough: each of them true, false or not asked makes 81 combinations.
    let text = |n: usize| {
        let fields: String = (1..=n)
            .map(|at| {
                let asked = (0..4).filter_map(|variable| match at / 3_usize.pow(variable) % 3 {
                    0 => None,
                    1 => Some(format!("... @include(if: $v{variable}) {{ ")),
                    _ => Some(format!("... @skip(if: $v{variable}) {{ ")),
                });
                let asked: Vec<String> = asked.collect();
                format!("{}a{at}: a {}", asked.concat(), "} ".repeat(asked.len()))
            })
            .collect();
        format!("query ({}) {{ {fields} }}", (0..4).map(|at| format!("$v{at}: Boolean! ")).collect::<String>())
    };
    assert!(ANIMALS.try_plan(&text(63)).is_ok());
    refuses_in(&ANIMALS, &text(64), "a64: a", message);

    // Selections of one field: the error is about the one that goes over, not about the first.
    let (definitions, fields): (String, String) = (0..64).map(|at| (format!("$v{at}: Boolean! "), format!("a @include(if: $v{at}) "))).unzip();
    refuses_in(&ANIMALS, &format!("query ({definitions}) {{ {fields} }}"), "a @include(if: $v63)", message);

    // The same combinations again, and constants, take no room.
    let again = full.replace(" }", " b @include(if: $v5) c @skip(if: false) x: self { a @include(if: $v62) } }");
    assert!(ANIMALS.try_plan(&again).is_ok());
}

/// A schema whose types nest: `self` an object, `list` a list of them, `deep` seven lists.
static NESTING: LazyLock<Kit> = LazyLock::new(|| Kit::new("type Query { a: Int numbers: [Int] self: Query list: [Query!]! deep: [[[[[[[Query]]]]]]] }"));

/// `inside` under each of `fields`, the first one outermost.
fn under(fields: &[&str], inside: &str) -> String {
    format!("{}{inside}{}", fields.iter().map(|field| format!("{field} {{ ")).collect::<String>(), " }".repeat(fields.len()))
}

#[track_caller]
fn too_deep(text: &str, at: usize) {
    let Err(error) = NESTING.try_plan(text) else { panic!("this is planned, and should not be:\n{text}") };
    assert_eq!(error.message(), format!("objects and lists nest deeper in the response than {} levels", Plan::MAX_DEPTH));
    assert_eq!(error.span().map(|span| span.start as usize), Some(at), "{error}, for\n{text}");
    assert_eq!(error.location(), Some(Location::of(text, at as u32)));
}

/// Every object is a level, the root included, and so is every list. A plan goes as deep as the
/// engine does, and is executed there.
#[test]
fn as_deep_as_a_plan_goes() {
    const DEEPEST: usize = Plan::MAX_DEPTH;
    // Objects in objects: as many as fields can nest at all.
    assert_eq!(OperationSet::MAX_DEPTH, DEEPEST);
    let selfs = ["self"; DEEPEST - 1];
    let data = |inside: &str| format!("{}{inside}{}", r#"{"self":"#.repeat(DEEPEST - 1), "}".repeat(DEEPEST - 1));
    assert_eq!(NESTING.data(&format!("{{ {} }}", under(&selfs, "a")), "{}"), data(r#"{"a":1}"#));
    // One level more: a list of leaves in the deepest object.
    let text = format!("{{ {} }}", under(&selfs, "a numbers"));
    too_deep(&text, text.find("numbers").unwrap());
    let text = format!("{{ {} }}", under(&selfs[1..], "a numbers"));
    assert!(NESTING.data(&text, "{}").contains(r#"{"a":1,"numbers":[1]}"#));

    // Lists of objects: two levels for each field.
    let lists = ["list"; DEEPEST / 2];
    assert!(NESTING.data(&format!("{{ {} }}", under(&lists[1..], "numbers")), "{}").contains(r#"{"numbers":[1]}"#));
    let text = format!("{{ {} }}", under(&lists, "a"));
    too_deep(&text, text.rfind("list").unwrap());
    // An object is a level with nothing selected of it.
    let empty = "... @skip(if: true) { a }";
    assert!(NESTING.data(&format!("{{ {} }}", under(&[&lists[1..], &["self"]].concat(), empty)), "{}").contains("[{\"self\":{}}]"));
    let text = format!("{{ {} }}", under(&[&lists[1..], &["self", "self"]].concat(), empty));
    too_deep(&text, text.rfind("self").unwrap());
    // Seven lists and an object: eight levels for each.
    let deep = [["deep"; DEEPEST / 8 - 1].as_slice(), &["self"; 7]].concat();
    assert!(NESTING.data(&format!("{{ {} }}", under(&deep, "a")), "{}").contains(r#"{"a":1}"#));
    let text = format!("{{ {} }}", under(&["deep"; DEEPEST / 8], "a"));
    too_deep(&text, text.rfind("deep").unwrap());
}

/// A position that is known from a place near the root is not deeper there than it is where it
/// comes up again.
#[test]
fn as_deep_for_selections_that_come_up_again() {
    let fragment = format!("fragment F on Query {{ {} }}", under(&["list"; 30], "numbers"));
    let text = |n: usize| format!("{{ ...F x: {} }} {fragment}", under(&vec!["list"; n], "...F"));
    // The root, 33 and 30 lists of objects, and a list of numbers.
    assert!(NESTING.data(&text(33), "{}").ends_with("}"));
    too_deep(&text(34), text(34).find("fragment F on Query { ").unwrap() + "fragment F on Query { ".len());
}

/// The engine has room for seven lists around a type.
#[test]
fn as_many_lists_as_a_type_may_have() {
    let kit = Kit::new("type Query { seven: [[[[[[[Int]]]]]]] eight: [[[[[[[[Int!]]]]]]]]! objects: [[[[[[[[Query]]]]]]]] a: Int }");
    answers_in(&kit, "{ seven }", r#"{"seven":[[[[[[[1]]]]]]]}"#);
    refuses_in(&kit, "{ a x: eight }", "x: eight", "field `eight` is of type `[[[[[[[[Int!]]]]]]]]!`, and a plan takes a type with at most 7 list wrappers");
    refuses_in(&kit, "{ a\n objects { a } }", "objects", "field `objects` is of type `[[[[[[[[Query]]]]]]]]`, and a plan takes a type with at most 7 list wrappers");
}

/// The most fields one object may have.
const MOST_FIELDS: usize = u16::MAX as usize;

/// An object with `n` fields, in a field of the root.
fn with_fields(n: usize) -> String {
    format!("{{ a x: self {{ {} }} }}", (0..n).map(|at| format!("a{at}:a ")).collect::<String>())
}

/// One object with a field more than a plan has room for.
#[test]
fn more_fields_than_an_object_may_have() {
    refuses_in(&NESTING, &with_fields(MOST_FIELDS + 1), "x: self", "an object of the response has 65536 fields, and a plan has room for 65535");
}

/// One object with as many fields as a plan has room for.
#[test]
#[ignore = "takes most of a minute in a debug build: building a position in the engine takes time that grows with the square of its fields"]
fn as_many_fields_as_an_object_may_have() {
    let data = NESTING.data(&with_fields(MOST_FIELDS), "{}");
    assert!(data.ends_with(&format!(r#""a{}":1}}}}"#, MOST_FIELDS - 1)));
}

/// The least work that `text` is planned with. With any less there is an error, about a part of
/// the operation.
#[track_caller]
fn least_work(text: &str) -> usize {
    let set = ANIMALS.bind(text);
    let plan = |work| ANIMALS.pure.plan(set.operation(None).unwrap(), Budget { work, ..Budget::UNLIMITED });
    let least = (0..10_000).find(|work| plan(*work).is_ok()).expect("this is work enough");
    for less in 0..least {
        let error = plan(less).expect_err("the work is not enough");
        assert_eq!(error.message(), "the operation asks for more work to plan than its budget allows");
        let span = error.span().expect("the error has a place");
        assert_eq!(error.location(), Some(Location::of(text, span.start)));
    }
    assert!([least + 1, 10 * least].iter().all(|work| plan(*work).is_ok()));
    least
}

/// Work is counted in selections, each again for every position it is selected in.
#[test]
fn a_budget_of_work() {
    // One more for each selection, of the same field or of another.
    assert_eq!(least_work("{ a a }"), least_work("{ a }") + 1);
    assert_eq!(least_work("{ a b c }"), least_work("{ a }") + 2);
    // The selections of a fragment where it is gone into, and only its spread where it is not
    // gone into again.
    let (none, fragment) = (least_work("{ a }"), "fragment F on Query { b c d }");
    assert_eq!(least_work(&format!("{{ a ...F }} {fragment}")), none + 4);
    assert!(least_work(&format!("{{ a ...F ...F }} {fragment}")) < none + 4 + 4);
    // Each selection is looked at for each of the three types that a node can be.
    assert_eq!(least_work("{ node { id __typename } }"), least_work("{ node { id } }") + 3);
    // A position is work with nothing selected for it too: one for each of the three types.
    assert!(least_work("{ node { ... on Cat { lives } } }") > least_work("{ user { ... on User { age } } }") + 3);
    // Selections that come up again for a type are not gone through again.
    let fragment = "fragment F on Query { self { a b c d x: a y: a z: a } }";
    let (once, twice) = (least_work(&format!("{{ ...F }} {fragment}")), least_work(&format!("{{ ...F x: self {{ ...F }} }} {fragment}")));
    assert!(twice < once + 10, "{once} for one place, {twice} for two");
}

/// What this version does not plan is an error, and not something else.
#[test]
fn what_is_not_planned_yet() {
    let kit = Kit::new("type Query { a: Int } type Subscription { a: Int }");
    refuses_in(&kit, "subscription S { a }", "subscription", "a subscription is not planned yet: this version runs queries and mutations");
    refuses_in(&kit, "{ a x: __schema { types { name } } }", "x: __schema", "field `__schema` is not planned yet: this version does not answer introspection");
    refuses_in(&kit, "{ a ... { __type(name: \"Query\") { name } } }", "__type", "field `__type` is not planned yet: this version does not answer introspection");
    // It does not matter where the request never asks for it.
    answers_in(&kit, "{ a __schema @skip(if: true) { types { name } } }", r#"{"a":1}"#);
}

// ---- An operation plan ------------------------------------------------------------------

/// What a plan says of itself.
#[test]
fn the_readers_of_a_plan() {
    let plan = ANIMALS.plan("query ($n: Int = 3, $a: Boolean!) { user { name } tag(n: $n) a @include(if: $a) }");
    let variables: Vec<_> = plan.variables().iter().map(|variable| (variable.name(), ANIMALS.schema.written(variable.ty()).to_string(), variable.default_value().is_some())).collect();
    assert_eq!(variables, [("n", "Int".to_owned(), true), ("a", "Boolean!".to_owned(), false)]);
    assert_eq!(plan.operation_type(), OperationType::Query);
    assert_eq!(plan.plan().positions(), 2);
    assert_eq!(plan.root().index(), 0);
    assert_eq!(format!("{plan:?}"), "OperationPlan { operation: Query, positions: 2, conditions: 1, .. }");
}

/// A plan holds nothing of the text it was made from and nothing of a request: it is made once,
/// and runs with whatever variables come.
#[test]
fn one_plan_for_many_requests() {
    let kit = Kit::with("type Query { tag(n: Int = 9): String a: Int }", [("Query.tag", always(Give::Arguments))]);
    let plan = {
        let text = String::from("query ($n: Int, $a: Boolean = true) { a @include(if: $a) tag(n: $n) }");
        kit.plan(&text)
    };
    for _ in 0..3 {
        assert_eq!(kit.execute(&kit.pure, &plan, r#"{"n": 1}"#).data, r#"{"a":1,"tag":"n=1"}"#);
        assert_eq!(kit.execute(&kit.pure, &plan, r#"{"n": 2, "a": false}"#).data, r#"{"tag":"n=2"}"#);
        assert_eq!(kit.execute(&kit.pure, &plan, r#"{"a": true, "n": null}"#).data, r#"{"a":1,"tag":"n=null"}"#);
        assert_eq!(kit.execute(&kit.pure, &plan, "null").data, r#"{"a":1,"tag":"n=9"}"#);
    }
}

/// What the request says of conditions counts for nothing: the variables say which hold.
#[test]
fn the_conditions_of_a_request_are_replaced() {
    let plan = ANIMALS.plan("query ($a: Boolean!) { a @include(if: $a) b }");
    let context = Context::new();
    let mut request = Request::new(&context);
    request.conditions = u64::MAX;
    let response = block_on(plan.execute(&ANIMALS.pure, root(), ANIMALS.variables(&plan, r#"{"a": false}"#), request));
    assert_eq!(response.data, br#"{"b":1}"#);
}
