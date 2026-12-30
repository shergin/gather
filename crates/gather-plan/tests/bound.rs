//! What a bound document says: its operations, their variables, and every selection with its
//! names resolved to the schema. Also what errors, lists of errors and budgets are as values.

mod common;

use common::*;
use gather_plan::*;
use gather_schema::{DirectiveId, FieldId, MetaField, OperationType, Schema, TypeId, TypeRef, Value};
use gather_syntax::{Location, Span};

// ---- Helpers ----------------------------------------------------------------------------

/// The type named `name`.
#[track_caller]
fn ty(name: &str) -> TypeId {
    schema().type_named(name).expect("the schema has the type").id()
}

/// The field `name` as the type named `parent` has it.
#[track_caller]
fn field_of(parent: &str, name: &str) -> FieldId {
    schema().type_named(parent).expect("the schema has the type").field(name).expect("the type has the field").id()
}

/// Binds a document that is valid for the shared schema, and checks all of it against its text.
#[track_caller]
fn valid(text: &str) -> OperationSet {
    let set = bound(schema(), text);
    agrees(schema(), &parse(text), &set);
    set
}

/// The only operation of a set.
#[track_caller]
fn only(set: &OperationSet) -> Operation<'_> {
    set.operation(None).expect("there is one operation")
}

/// The fields of a set. There are no fragments in it.
#[track_caller]
fn fields(set: SelectionSet<'_>) -> Vec<Field<'_>> {
    let field = |selection| match selection {
        Selection::Field(field) => field,
        other => panic!("{other:?} is not a field"),
    };
    set.selections().map(field).collect()
}

/// The fragments of a set. There are no fields in it.
#[track_caller]
fn fragments(set: SelectionSet<'_>) -> Vec<Fragment<'_>> {
    let fragment = |selection| match selection {
        Selection::Fragment(fragment) => fragment,
        other => panic!("{other:?} is not a fragment"),
    };
    set.selections().map(fragment).collect()
}

/// The names and the values of arguments, in the order they come in.
fn given(arguments: &[Argument]) -> Vec<(&'static str, &Input)> {
    arguments.iter().map(|argument| (schema().input_value(argument.definition()).name(), argument.value())).collect()
}

fn int(text: &str) -> Input {
    Input::Int(text.into())
}

fn object(fields: &[(&str, Input)]) -> Input {
    Input::Object(fields.iter().map(|(name, value)| ((*name).into(), value.clone())).collect())
}

// ---- Operations -------------------------------------------------------------------------

/// The operations come in the order they are written, each with its name, its type and the
/// type it starts at, and are found by name.
#[test]
fn operations() {
    let text = "mutation Second { rename(id: 1) { id } } query First { __typename } fragment F on Query { __typename }
                subscription Third { ticks } query Fourth { ...F }";
    let set = valid(text);
    assert_eq!(set.source(), text);
    assert_eq!(set.operations().len(), 4);
    let said: Vec<_> = set.operations().map(|operation| (operation.name(), operation.operation_type(), operation.root_type())).collect();
    assert_eq!(
        said,
        [
            (Some("Second"), OperationType::Mutation, ty("Mutation")),
            (Some("First"), OperationType::Query, ty("Query")),
            (Some("Third"), OperationType::Subscription, ty("Subscription")),
            (Some("Fourth"), OperationType::Query, ty("Query")),
        ]
    );
    let third = set.operation(Some("Third")).unwrap();
    assert_eq!(third.span().text(text), "subscription Third { ticks }");
    assert_eq!(third.selection_set().parent(), ty("Subscription"));
    assert_eq!(fields(third.selection_set())[0].definition(), field_of("Subscription", "ticks"));
}

/// A request that names no operation gets the only one there is, whatever its name. One that
/// names an operation the document does not have, or names none where there are several, gets
/// an error with no place.
#[test]
fn the_operation_of_a_request() {
    let one = valid("query Name { __typename }");
    assert_eq!(one.operation(None).unwrap().name(), Some("Name"));
    assert_eq!(one.operation(Some("Name")).unwrap().name(), Some("Name"));
    let unnamed = valid("{ __typename }");
    assert_eq!(unnamed.operation(None).unwrap().name(), None);
    let several = valid("query A { __typename } query B { __typename }");
    for (error, says) in [
        (one.operation(Some("name")).unwrap_err(), "`name`"),
        (one.operation(Some("")).unwrap_err(), "no operation"),
        (unnamed.operation(Some("Query")).unwrap_err(), "`Query`"),
        (several.operation(Some("C")).unwrap_err(), "`C`"),
        (several.operation(None).unwrap_err(), "several"),
    ] {
        assert!(error.message().contains(says), "{error}");
        assert_eq!((error.span(), error.location()), (None, None));
        assert_eq!(error.to_string(), error.message());
    }
}

/// Another schema may name its root types as it likes, and the operation starts at them.
#[test]
fn roots_with_other_names() {
    let schema = read("schema { query: Mutation mutation: Query } type Mutation { a: Int } type Query { a: Int }");
    let set = bound(&schema, "mutation { a }");
    let root = schema.type_named("Query").unwrap().id();
    assert_eq!((only(&set).root_type(), only(&set).selection_set().parent()), (root, root));
    assert_eq!(schema.field(fields(only(&set).selection_set())[0].definition()).parent().id(), root);
}

/// Variables come in the order they are defined, each with its type and its default, and are
/// found by name.
#[test]
fn variables() {
    let text = "query ($days: [Day!]!, $n: Int = 3 @mark, $none: String = null, $filter: Filter = {day: TUE, limit: 1}) {
                    node(id: 1) { ... on User { posts(days: $days) { id } friends(first: $n, filter: $filter) { id } } }
                    named(like: [$none]) { name }
                }";
    let set = valid(text);
    let operation = only(&set);
    let days = TypeRef::new(ty("Day")).non_null().list().non_null();
    let filter = Value::Object(vec![("day".into(), Value::enumeration("TUE")), ("limit".into(), Value::from(1))]);
    let said: Vec<_> = operation.variables().iter().map(|variable| (variable.name(), variable.ty(), variable.default_value().cloned())).collect();
    assert_eq!(
        said,
        [
            ("days", days, None),
            ("n", TypeRef::new(TypeId::INT), Some(Value::from(3))),
            ("none", TypeRef::new(TypeId::STRING), Some(Value::Null)),
            ("filter", TypeRef::new(ty("Filter")), Some(filter)),
        ]
    );
    assert_eq!(operation.variable("n").unwrap().span().text(text), "$n: Int = 3 @mark");
    assert!(operation.variable("$n").is_none() && operation.variable("other").is_none());
}

/// Each operation has its own variables, also where two have one of the same name.
#[test]
fn variables_of_several_operations() {
    let set = valid("query A($v: ID!) { node(id: $v) { id } } query B { __typename } query C($w: Int!, $v: [ID!]!) { nodes(ids: $v) { id } search(limit: $w) { __typename } }");
    let names = |name| set.operation(Some(name)).unwrap().variables().iter().map(VariableDefinition::name).collect::<Vec<_>>();
    assert_eq!((names("A"), names("B"), names("C")), (vec!["v"], vec![], vec!["w", "v"]));
    assert!(!set.operation(Some("A")).unwrap().variable("v").unwrap().ty().is_list());
    assert!(set.operation(Some("C")).unwrap().variable("v").unwrap().ty().is_list());
}

// ---- Fields -----------------------------------------------------------------------------

/// A field is the field of the type it is written in: in an interface the interface's, and in
/// an object type that object's.
#[test]
fn fields_are_of_the_type_they_are_written_in() {
    let set = valid("{ node(id: 1) { id ... on Entity { id name } ... on User { id } ... on Post { id } } named { name } }");
    let node = fields(only(&set).selection_set())[0].selection_set().unwrap();
    assert_eq!(node.parent(), ty("Node"));
    let mut ids = Vec::new();
    for selection in node.selections() {
        match selection {
            Selection::Field(field) => ids.push(field.definition()),
            Selection::Fragment(fragment) => ids.extend(fields(fragment.selection_set()).into_iter().map(Field::definition)),
        }
    }
    assert_eq!(ids, [field_of("Node", "id"), field_of("Entity", "id"), field_of("Entity", "name"), field_of("User", "id"), field_of("Post", "id")]);
}

/// The key of a field is its alias, or its name.
#[test]
fn keys() {
    let set = valid("{ viewer { __typename } me: viewer { it: __typename } viewer: viewer { __typename } }");
    let selected = fields(only(&set).selection_set());
    assert_eq!(selected.iter().map(|field| field.key()).collect::<Vec<_>>(), ["viewer", "me", "viewer"]);
    assert!(selected.iter().all(|field| field.definition() == field_of("Query", "viewer")));
    assert_eq!(fields(selected[1].selection_set().unwrap())[0].key(), "it");
}

/// The fields of introspection are resolved to those the schema keeps for them, in an object,
/// an interface and a union.
#[test]
fn meta_fields() {
    let set = valid(
        "{ __typename __schema { queryType { name } } __type(name: \"User\") { kind fields(includeDeprecated: true) { name } }
           viewer { __typename } node(id: 1) { __typename } }",
    );
    let selected = fields(only(&set).selection_set());
    let meta = |field| schema().meta_field(field).id();
    assert_eq!(selected[0].definition(), meta(MetaField::Typename));
    assert_eq!(selected[1].definition(), meta(MetaField::Schema));
    assert_eq!(selected[2].definition(), meta(MetaField::Type));
    assert_eq!(given(selected[2].arguments()), [("name", &Input::String("User".into()))]);
    assert_eq!(selected[1].selection_set().unwrap().parent(), ty("__Schema"));
    assert_eq!(fields(selected[2].selection_set().unwrap())[1].definition(), field_of("__Type", "fields"));
    for (field, parent) in [(3, "Actor"), (4, "Node")] {
        let inside = selected[field].selection_set().unwrap();
        assert_eq!(inside.parent(), ty(parent));
        assert_eq!(fields(inside)[0].definition(), meta(MetaField::Typename));
    }
}

/// A field of a scalar or an enum has no selection set, and one of a type with fields has one,
/// also where the field is a list.
#[test]
fn what_is_selected_of_a_field() {
    let set = valid("{ grid nodes(ids: []) { id } again { again { __typename } } }");
    let selected = fields(only(&set).selection_set());
    assert!(selected[0].selection_set().is_none());
    assert_eq!(selected[1].selection_set().unwrap().parent(), ty("Node"));
    let again = selected[2].selection_set().unwrap();
    assert_eq!(again.parent(), ty("Query"));
    assert_eq!(again.selections().len(), 1);
    assert_eq!(fields(again)[0].selection_set().unwrap().parent(), ty("Query"));
}

// ---- Arguments --------------------------------------------------------------------------

/// Arguments come in the order they are written, and those that are left out do not come,
/// though they have defaults.
#[test]
fn arguments_in_the_order_written() {
    let set = valid("{ a: search(limit: 1, filter: {}) { __typename } }");
    let search = fields(only(&set).selection_set())[0];
    assert_eq!(given(search.arguments()), [("limit", &int("1")), ("filter", &object(&[]))]);
    assert_eq!(schema().input_value(search.arguments()[0].definition()).id(), schema().field(search.definition()).argument("limit").unwrap().id());
    let set = valid("{ search { __typename } }");
    assert!(fields(only(&set).selection_set())[0].arguments().is_empty());
}

/// An argument is that of the field it is given to: an object type and its interface each have
/// their own.
#[test]
fn arguments_are_of_the_field_they_are_given_to() {
    let set = valid("{ node(id: 1) { ... on Entity { related(first: 1) { id } } ... on Post { related(first: 1) { id } } } }");
    let node = fields(only(&set).selection_set())[0].selection_set().unwrap();
    let ids: Vec<_> = fragments(node).into_iter().map(|fragment| fields(fragment.selection_set())[0].arguments()[0].definition()).collect();
    let argument = |parent| schema().field(field_of(parent, "related")).argument("first").unwrap().id();
    assert_eq!(ids, [argument("Entity"), argument("Post")]);
    assert_ne!(ids[0], ids[1]);
}

/// Values are kept as they are written. An integer for a `Float` is an integer, one value for
/// a list is one value, and a default that is left out is not filled in.
#[test]
fn values_as_they_are_written() {
    let text = "query ($v: String!, $x: Float!) {
        node(id: 12) { ... on User {
            friends(first: -0, filter: {near: {y: 1, x: $x}, text: $v, limit: null, days: MON, extra: {b: [1.50, TRUE, true], a: null}}) { id }
            posts(days: TUE, after: \"\"\"  day\\n \"\"\") { score(of: 1e3) }
            settings(at: [\"\\u0041\", $v])
        } }
    }";
    let set = valid(text);
    let node = fields(only(&set).selection_set())[0];
    assert_eq!(given(node.arguments()), [("id", &int("12"))]);
    let user = fields(fragments(node.selection_set().unwrap())[0].selection_set());
    let filter = object(&[
        ("near", object(&[("y", int("1")), ("x", Input::Variable("x".into()))])),
        ("text", Input::Variable("v".into())),
        ("limit", Input::Null),
        ("days", Input::Enum("MON".into())),
        ("extra", object(&[("b", Input::List(vec![Input::Float("1.50".into()), Input::Enum("TRUE".into()), Input::Boolean(true)])), ("a", Input::Null)])),
    ]);
    assert_eq!(given(user[0].arguments()), [("first", &int("-0")), ("filter", &filter)]);
    assert_eq!(given(user[1].arguments()), [("days", &Input::Enum("TUE".into())), ("after", &Input::String("  day\\n ".into()))]);
    let score = fields(user[1].selection_set().unwrap())[0];
    assert_eq!(given(score.arguments()), [("of", &Input::Float("1e3".into()))]);
    assert_eq!(given(user[2].arguments()), [("at", &Input::List(vec![Input::String("A".into()), Input::Variable("v".into())]))]);
}

/// Inputs and conditions are values: they are cloned, compared and hashed. Two objects with
/// their fields in another order are not equal.
#[test]
fn inputs_as_values() {
    let one = object(&[("a", int("1")), ("b", Input::Null)]);
    let turned = object(&[("b", Input::Null), ("a", int("1"))]);
    assert_eq!(one, one.clone());
    assert_ne!(one, turned);
    assert_ne!(int("1"), Input::Float("1".into()));
    assert_ne!(Input::Enum("a".into()), Input::String("a".into()));
    assert_eq!(std::collections::HashSet::from([one.clone(), turned, one]).len(), 2);
    let conditions = [Condition::Constant(true), Condition::Constant(false), Condition::Variable("a".into())];
    assert_eq!(std::collections::HashSet::from(conditions.clone()).len(), 3);
    assert_eq!(format!("{:?}", conditions[0]), "Constant(true)");
}

/// Two inputs are the same whatever order the fields of their objects are in, at any depth.
/// Everything else has to be equal: the order of a list, the kind of a value, and how a number
/// is written.
#[test]
fn inputs_that_are_the_same() {
    let variable = |name: &str| Input::Variable(name.into());
    let one = object(&[("a", int("1")), ("b", Input::List(vec![object(&[("c", variable("v")), ("d", Input::Null)])]))]);
    let turned = object(&[("b", Input::List(vec![object(&[("d", Input::Null), ("c", variable("v"))])])), ("a", int("1"))]);
    assert!(one.same(&turned) && turned.same(&one) && one.same(&one));
    assert_ne!(one, turned);

    let list = |items: &[&str]| Input::List(items.iter().map(|item| int(item)).collect());
    let different = [
        (int("1"), int("2")),
        (int("1"), Input::Float("1".into())),
        (Input::Float("1.0".into()), Input::Float("1.00".into())),
        (Input::String("v".into()), Input::Enum("v".into())),
        (Input::Enum("v".into()), variable("v")),
        (variable("v"), variable("w")),
        (Input::Boolean(true), Input::Boolean(false)),
        (Input::Null, object(&[])),
        (list(&["1", "2"]), list(&["2", "1"])),
        (list(&["1"]), list(&["1", "2"])),
        (list(&["1"]), int("1")),
        (list(&[]), object(&[])),
        (object(&[("a", int("1"))]), object(&[("a", int("2"))])),
        (object(&[("a", int("1"))]), object(&[("b", int("1"))])),
        (object(&[("a", int("1"))]), object(&[("a", int("1")), ("b", int("1"))])),
        (object(&[("a", object(&[("b", int("1"))]))]), object(&[("a", object(&[("b", int("2"))]))])),
    ];
    for (one, other) in different {
        assert!(!one.same(&other) && !other.same(&one), "{one:?} and {other:?}");
        assert!(one.same(&one.clone()) && other.same(&other.clone()));
    }
}

/// Arguments of a bound document are compared the same way: an object written in another order
/// is the same value, and not an equal one.
#[test]
fn arguments_that_are_the_same() {
    let set = valid("{ a: search(filter: {limit: 1, text: \"t\"}) { __typename } b: search(filter: {text: \"t\", limit: 1}) { __typename } }");
    let selected = fields(only(&set).selection_set());
    let (a, b) = (selected[0].arguments()[0].value(), selected[1].arguments()[0].value());
    assert!(a.same(b));
    assert_ne!(a, b);
}

// ---- Conditions and directives ----------------------------------------------------------

/// `@skip` and `@include` are read apart from the other directives, on fields, on spreads and
/// on inline fragments.
#[test]
fn conditions() {
    let set = valid(
        "query ($v: Boolean!, $w: Boolean = true) {
             a: __typename b: __typename @skip(if: true) c: __typename @include(if: $v) @mark d: __typename @include(if: false) @skip(if: $w)
             q: again { ... @skip(if: $v) { __typename } ...F @include(if: true) @slow(ms: 1) ... on Query @include(if: $w) @skip(if: false) { __typename } }
         } fragment F on Query { __typename }",
    );
    let (yes, no) = (Condition::Constant(true), Condition::Constant(false));
    let (v, w) = (Condition::Variable("v".into()), Condition::Variable("w".into()));
    let selected = fields(only(&set).selection_set());
    let said: Vec<_> = selected.iter().map(|field| (field.skip(), field.include(), field.directives().len())).collect();
    assert_eq!(said, [(None, None, 0), (Some(&yes), None, 0), (None, Some(&v), 1), (Some(&w), Some(&no), 0), (None, None, 0)]);
    let said: Vec<_> = fragments(selected[4].selection_set().unwrap()).into_iter().map(|fragment| (fragment.skip(), fragment.include(), fragment.directives().len())).collect();
    assert_eq!(said, [(Some(&v), None, 0), (None, Some(&yes), 1), (Some(&no), Some(&w), 0)]);
}

/// The other directives come in the order they are applied, one that is repeated as often as it
/// is, each with its arguments as they are written.
#[test]
fn directives() {
    let set = valid(
        "query ($v: String!) @tag(name: \"op\") @mark {
             __typename @mark @tag(weight: 1, name: $v) @tag(name: \"b\", days: [MON])
             ... @tag(name: \"c\") { __typename }
             ...F @slow(ms: 5) @mark
         } fragment F on Query @tag(name: \"not on record\") { __typename }",
    );
    let id = |name| schema().directive_named(name).unwrap().id();
    let said = |directives: Vec<Directive<'_>>| -> Vec<(DirectiveId, Vec<(&str, Input)>)> {
        directives.into_iter().map(|directive| (directive.definition(), given(directive.arguments()).into_iter().map(|(name, value)| (name, value.clone())).collect())).collect()
    };
    let text = |text: &str| Input::String(text.into());
    assert_eq!(said(only(&set).directives().collect()), [(id("tag"), vec![("name", text("op"))]), (id("mark"), vec![])]);
    let mut selections = only(&set).selection_set().selections();
    let (Some(Selection::Field(field)), Some(Selection::Fragment(inline)), Some(Selection::Fragment(spread))) = (selections.next(), selections.next(), selections.next()) else {
        panic!("the selections are of other kinds")
    };
    assert_eq!(
        said(field.directives().collect()),
        [
            (id("mark"), vec![]),
            (id("tag"), vec![("weight", int("1")), ("name", Input::Variable("v".into()))]),
            (id("tag"), vec![("name", text("b")), ("days", Input::List(vec![Input::Enum("MON".into())]))]),
        ]
    );
    assert_eq!(said(inline.directives().collect()), [(id("tag"), vec![("name", text("c"))])]);
    assert_eq!(said(spread.directives().collect()), [(id("slow"), vec![("ms", int("5"))]), (id("mark"), vec![])]);
}

// ---- Fragments --------------------------------------------------------------------------

/// Two spreads of a fragment give one selection set, in whatever operation they stand. Inline
/// fragments have a set each, also if they say the same.
#[test]
fn a_fragment_is_one_set() {
    let set = valid(
        "query A { ...F again { ...F @mark } ... { __typename } ... { __typename } } query B { ... on Query { ...F } }
         fragment F on Query { __typename again { ...G } } fragment G on Query { __typename }",
    );
    let a = set.operation(Some("A")).unwrap().selection_set();
    let selections: Vec<Selection<'_>> = a.selections().collect();
    let (Selection::Fragment(first), Selection::Field(again), Selection::Fragment(one), Selection::Fragment(other)) = (selections[0], selections[1], selections[2], selections[3]) else {
        panic!("the selections are of other kinds")
    };
    let second = fragments(again.selection_set().unwrap())[0];
    let third = fragments(fragments(set.operation(Some("B")).unwrap().selection_set())[0].selection_set())[0];
    let id = first.selection_set().id();
    assert_eq!([second.selection_set().id(), third.selection_set().id()], [id, id]);
    assert_ne!(first.span(), second.span());
    assert_ne!(one.selection_set().id(), other.selection_set().id());
    assert_eq!(first.selection_set().selections().len(), 2);
}

/// The spread of a fragment says the fragment's name, each time it is spread, and an inline
/// fragment has no name, whether it says a type or not.
#[test]
fn the_name_of_a_fragment() {
    let set = valid("{ ...F ... { __typename } ... on Query { ...G } ...F } fragment F on Query { ...G } fragment G on Query { __typename }");
    let selected = fragments(only(&set).selection_set());
    assert_eq!(selected.iter().map(|fragment| fragment.name()).collect::<Vec<_>>(), [Some("F"), None, None, Some("F")]);
    let inside = |at: usize| fragments(selected[at].selection_set())[0];
    assert_eq!((inside(0).name(), inside(2).name()), (Some("G"), Some("G")));
    assert_eq!(inside(0).selection_set().id(), inside(2).selection_set().id());
}

/// A fragment says the type it is on, and one with no type condition is on the type it is
/// written in. Its set selects from that type.
#[test]
fn the_type_of_a_fragment() {
    let set = valid("{ viewer { ... { __typename } ... on Named { name ... { name } } ...F } } fragment F on User { ... @mark { id } }");
    let viewer = fields(only(&set).selection_set())[0].selection_set().unwrap();
    let inside = fragments(viewer);
    assert_eq!(inside.iter().map(|fragment| fragment.on()).collect::<Vec<_>>(), [ty("Actor"), ty("Named"), ty("User")]);
    assert!(inside.iter().all(|fragment| fragment.selection_set().parent() == fragment.on()));
    let Some(Selection::Fragment(named)) = inside[1].selection_set().selections().nth(1) else { panic!("the second is a fragment") };
    assert_eq!(named.on(), ty("Named"));
    assert_eq!(fragments(inside[2].selection_set())[0].on(), ty("User"));
}

/// Spans cover the whole of what they are of, and nothing beside it.
#[test]
fn spans() {
    let text = "# é\nquery Q ( $v : ID! ) @mark { a : node ( id : $v ) @mark { id ,, } ... F @mark ... on Query @mark { __typename } } fragment F on Query { b: __typename }";
    let set = valid(text);
    let operation = only(&set);
    assert_eq!(operation.span().text(text), &text[text.find("query").unwrap()..text.find(" fragment F").unwrap()]);
    assert_eq!(operation.variables()[0].span().text(text), "$v : ID!");
    let mut selections = operation.selection_set().selections();
    let Some(Selection::Field(node)) = selections.next() else { panic!("the first is a field") };
    assert_eq!(node.span().text(text), "a : node ( id : $v ) @mark { id ,, }");
    let Some(Selection::Fragment(spread)) = selections.next() else { panic!("the second is a fragment") };
    assert_eq!(spread.span().text(text), "... F @mark");
    assert_eq!(fields(spread.selection_set())[0].span().text(text), "b: __typename");
    let Some(Selection::Fragment(inline)) = selections.next() else { panic!("the third is a fragment") };
    assert_eq!(inline.span().text(text), "... on Query @mark { __typename }");
}

/// What the readers show of themselves names the thing.
#[test]
fn readers_shown_for_debugging() {
    let set = valid("query Q { key: __typename @mark ... { __typename } }");
    assert!(format!("{set:?}").contains("operations: 1"));
    assert_eq!(format!("{:?}", only(&set)), "Operation(query Q)");
    assert_eq!(format!("{:?}", only(&valid("mutation { __typename }"))), "Operation(mutation -)");
    let selections = only(&set).selection_set();
    assert_eq!(format!("{selections:?}"), format!("SelectionSet({})", selections.id()));
    let shown: Vec<String> = selections.selections().map(|selection| format!("{selection:?}")).collect();
    assert_eq!(shown[0], "Field(Field(key))");
    assert!(shown[1].starts_with("Fragment(Fragment("), "{shown:?}");
    let Some(Selection::Field(field)) = selections.selections().next() else { panic!("the first is a field") };
    let mark = schema().directive_named("mark").unwrap().id();
    assert_eq!(format!("{:?}", field.directives().next().unwrap()), format!("Directive({})", mark.index()));
}

/// A bound document goes to other threads, and keeps nothing of the document it came from.
#[test]
fn a_set_is_on_its_own() {
    fn free<T: Send + Sync + 'static>(value: T) -> T {
        value
    }
    let set = free(OperationSet::bind(&read("type Query { a: Int }"), &parse("{ a }"), Budget::default()).unwrap());
    assert_eq!(std::thread::spawn(move || fields(only(&set).selection_set())[0].key().to_owned()).join().unwrap(), "a");
}

// ---- Errors and budgets -----------------------------------------------------------------

/// An error has its message, its span and its location. A list of them reads as a slice, goes
/// through a loop by reference and by value, and is written with one error on each line.
#[test]
fn errors() {
    let text = "{\n  e: missing\r\n  other viewer }";
    let errors = refused(schema(), text);
    assert_eq!(errors.len(), 3, "{errors}");
    let missing = errors.iter().find(|error| error.message().contains("`missing`")).expect("a field is missing");
    assert_eq!(missing.span(), Some(Span::new(7, 14)));
    assert_eq!(missing.location(), Some(Location { line: 2, column: 6 }));
    assert_eq!(missing.to_string(), format!("{}, at line 2, column 6", missing.message()));

    let mut shown = Vec::new();
    for error in &errors {
        shown.push(error.to_string());
    }
    assert_eq!(errors.to_string(), shown.join("\n"));
    assert_eq!(errors.clone(), errors);
    assert_ne!(errors[0], errors[1]);
    let error: Box<dyn std::error::Error> = Box::new(errors[0].clone());
    assert_eq!(error.to_string(), shown[0]);
    let list: Box<dyn std::error::Error> = Box::new(errors.clone());
    assert_eq!(list.to_string(), errors.to_string());
    assert_eq!(errors.into_iter().map(|error| error.to_string()).collect::<Vec<_>>(), shown);
}

/// Lines and columns are found also after characters of several bytes and every kind of line
/// end, and for errors that are not found in the order of the text.
#[test]
fn locations() {
    let text = "query A { viewer { ...F } a } # 字😀\r\n#\r#\n query A { b }\r\n\"é😀\" query C { c }\n\nfragment F on User { x }";
    let errors = refused(schema(), text);
    let mut places: Vec<(u32, u32)> = errors.iter().filter_map(Error::location).map(|location| (location.line, location.column)).collect();
    assert!(!places.is_sorted(), "the errors come in the order of the text, and test nothing: {errors}");
    places.sort_unstable();
    assert_eq!(places, [(1, 27), (4, 8), (4, 12), (5, 16), (7, 22)], "{errors}");
}

/// A budget has no bound on anything by default.
#[test]
fn budgets_as_values() {
    assert_eq!(Budget::default(), Budget::UNLIMITED);
    assert_eq!((Budget::UNLIMITED.work, Budget::UNLIMITED.errors), (usize::MAX, usize::MAX));
    assert_ne!(Budget { work: 1, ..Budget::UNLIMITED }, Budget::UNLIMITED);
}

/// The fields of an operation nest as deep as [`OperationSet::MAX_DEPTH`] says and no deeper,
/// counted through fragments.
#[test]
fn the_deepest_operation() {
    let half = OperationSet::MAX_DEPTH / 2;
    let text = |more: usize| {
        let (outer, inner) = (half - 1, half + more);
        format!(
            "{{ {}again {{ ...F }}{} }} fragment F on Query {{ {}__typename{} }}",
            "again { ".repeat(outer),
            " }".repeat(outer),
            "again { ".repeat(inner - 1),
            " }".repeat(inner - 1)
        )
    };
    valid(&text(0));
    let errors = refused(schema(), &text(1));
    assert_eq!(errors.len(), 1, "{errors}");
    assert!(errors[0].message().contains("deeper than 128"), "{errors}");
}

/// A set keeps numbers and borrows nothing: the schema it was bound to can be dropped, and an
/// equal schema gives the numbers the same meaning.
#[test]
fn numbers_of_an_equal_schema() {
    let text = "type Query { a: Int b: Query }";
    let set = bound(&read(text), "{ b { a } }");
    let same: Schema = read(text);
    let b = fields(only(&set).selection_set())[0];
    assert_eq!(same.field(b.definition()).name(), "b");
}
