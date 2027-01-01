//! Where the errors of a response say that their fields are written: the line and the column of
//! the first selection that the request includes, in the order in which fields are collected.

mod plan_kit;

use std::sync::Arc;

use manifold_engine::{Budget as Points, Context, Request, Response, Stop};
use manifold_plan::*;
use plan_kit::{Answer, Give, Kit, always, block_on, own_root, root};

const SCHEMA: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Node { id: ID bad: Int }
    type User implements Node { id: ID bad: Int must: Int! friends: [User] }
    type Post implements Node { id: ID bad: Int author: User }
    type Query {
        ok(text: String): Int
        bad: Int
        bads: [Int]
        takes(n: Int! = 1, list: [Int!]): String
        me: User
        nodes: [Node]
        again: Query
    }
    type Mutation { ok: Int bad: Int me: User }
"#;

/// Every `bad` fails and says so, and so do the two items of `bads`. `must` is null.
fn kit() -> Kit {
    let fails = || -> Answer { always(Give::Fail("no")) };
    Kit::with(
        SCHEMA,
        [
            ("Query.bad", fails()),
            ("Mutation.bad", fails()),
            ("User.bad", fails()),
            ("Post.bad", fails()),
            ("User.must", always(Give::Null)),
            ("Query.bads", always(Give::List(vec![Give::Fail("one"), Give::Fail("two")]))),
        ],
    )
}

/// The errors of a response, each as its path and its place: `["me","bad"] 2:3`.
fn places(response: &Response) -> Vec<String> {
    let at = |place: Option<manifold_engine::Place>| place.map_or("nowhere".to_owned(), |place| format!("{}:{}", place.line, place.column));
    response.errors.iter().map(|error| format!("{} {}", error.path_json(), at(error.place))).collect()
}

/// Plans operation `name` of `text` with pure kernels and with effects, and checks the places of
/// the errors of some requests, each given as its variables and its errors. A place has to be where
/// the field that failed stands in the text. The requests all have one plan, which serves them in
/// their order and then the other way around.
#[track_caller]
fn check_requests(text: &str, name: Option<&str>, requests: &[(&str, &[&str])]) {
    let kit = kit();
    let set = kit.bind(text);
    for map in [&kit.pure, &kit.effect] {
        let plan = map.plan(set.operation(name).unwrap(), Budget::UNLIMITED).unwrap();
        for (variables, errors) in requests.iter().chain(requests.iter().rev()) {
            let context = Context::new();
            let response = block_on(plan.execute(map, root(), kit.variables(&plan, variables), Request::new(&context)));
            assert_eq!(places(&response), *errors, "in the document:\n{text}\nwith {variables}");
        }
    }
}

#[track_caller]
fn check_operation(text: &str, name: Option<&str>, variables: &str, errors: &[&str]) {
    check_requests(text, name, &[(variables, errors)]);
}

#[track_caller]
fn check(text: &str, errors: &[&str]) {
    check_operation(text, None, "{}", errors);
}

// ---- Lines and columns ------------------------------------------------------------------

#[test]
fn a_field_is_where_it_starts() {
    check("{ bad }", &[r#"["bad"] 1:3"#]);
    check("{bad}", &[r#"["bad"] 1:2"#]);
    check("{\n  ok\n  bad\n  me {\n    id\n    bad\n  }\n}\n", &[r#"["bad"] 3:3"#, r#"["me","bad"] 6:5"#]);
    // Commas, comments and blank lines are text like any other.
    check("\n\n# bad\n{ ok, , bad }", &[r#"["bad"] 4:9"#]);
    // The items of a list are where the field of the list is.
    check("{ ok\n bads }", &[r#"["bads",0] 2:2"#, r#"["bads",1] 2:2"#]);
    // A null is told where it was found, and not at what it takes with it.
    check("{ me {\n must } }", &[r#"["me","must"] 2:2"#]);
}

/// A field with an alias starts at the alias.
#[test]
fn a_field_with_an_alias() {
    check("{ x: bad\n  y\n  :\n  bad bad }", &[r#"["x"] 1:3"#, r#"["y"] 2:3"#, r#"["bad"] 4:7"#]);
    check("{ me { a: bad } again { me { b: bad } } }", &[r#"["me","a"] 1:8"#, r#"["again","me","b"] 1:30"#]);
}

/// A column counts characters, as those of the errors of a document do.
#[test]
fn characters_of_several_bytes_are_one_column_each() {
    check("{ ok(text: \"é字😀\") bad }", &[r#"["bad"] 1:19"#]);
    check("{ ok(text: \"\"\"é\n字😀\"\"\") bad }", &[r#"["bad"] 2:8"#]);
    check("{ # é字😀\n bad }", &[r#"["bad"] 2:2"#]);
    check("{\t\tbad }", &[r#"["bad"] 1:4"#]);
}

#[test]
fn a_line_ends_in_any_of_three_ways() {
    for end in ["\n", "\r\n", "\r"] {
        let text = ["{ ok", "", "  me { id", "bad } }"].join(end);
        check(&text, &[r#"["me","bad"] 4:1"#]);
    }
    // Each its own line: a carriage return, a line feed, and the two in the other order.
    check("{\r\n\n\r bad }", &[r#"["bad"] 4:2"#]);
}

/// A byte-order mark is a character of the text, for this as for the errors of a document.
#[test]
fn a_byte_order_mark_is_counted() {
    check("\u{feff}{ bad }", &[r#"["bad"] 1:4"#]);
    check("\u{feff}\n{ bad }", &[r#"["bad"] 2:3"#]);
    let text = "\u{feff}{ nothing }";
    let schema = SCHEMA.parse().unwrap();
    let errors = OperationSet::bind(&schema, &text.parse().unwrap(), Budget::UNLIMITED).unwrap_err();
    assert_eq!(errors[0].location(), Some(Location { line: 1, column: 4 }));
}

// ---- Several selections of a field ------------------------------------------------------

#[test]
fn a_field_that_is_selected_twice_is_at_the_first() {
    check("{ bad\n bad }", &[r#"["bad"] 1:3"#]);
    check("{ me { id }\n me { bad }\n me { id bad } }", &[r#"["me","bad"] 2:7"#]);
    // Under another key it is another field.
    check("{ x: bad\n bad\n x: bad }", &[r#"["x"] 1:3"#, r#"["bad"] 2:2"#]);
}

/// The first is the first that is met when fields are collected, as the specification does it,
/// which goes into a fragment where that is spread. It need not be the first in the text.
#[test]
fn a_field_in_a_fragment_is_first_where_the_fragment_is_spread() {
    // After the operation.
    check("{ ...F }\nfragment F on Query { bad }", &[r#"["bad"] 2:23"#]);
    check("{ bad ...F }\nfragment F on Query { bad }", &[r#"["bad"] 1:3"#]);
    check("{ ...F bad }\nfragment F on Query { bad }", &[r#"["bad"] 2:23"#]);
    // Before it.
    check("fragment F on Query { bad }\n{ ...F }", &[r#"["bad"] 1:23"#]);
    check("fragment F on Query { bad }\n{ bad ...F }", &[r#"["bad"] 2:3"#]);
    check("fragment F on Query { bad }\n{ ...F bad }", &[r#"["bad"] 1:23"#]);
    // Inline.
    check("{ ... { ok\n bad } bad }", &[r#"["bad"] 2:2"#]);
    check("{ bad ... on Query {\n bad } }", &[r#"["bad"] 1:3"#]);
    // One in another, and a fragment that comes twice.
    check("{ ...G ...F }\nfragment F on Query { bad }\nfragment G on Query { ok ...F bad }", &[r#"["bad"] 2:23"#]);
}

/// What is selected below a merged field is collected from each of its selections in turn.
#[test]
fn fields_below_a_merged_field() {
    let text = "query { ...F me { bad } }\nfragment F on Query { me { id\n friends { bad } } }";
    check(text, &[r#"["me","friends",0,"bad"] 3:12"#, r#"["me","bad"] 1:19"#]);
}

/// One selection is at a position for each type of object it applies to, and is written once.
#[test]
fn a_selection_for_several_types_of_objects() {
    check("{ nodes {\n bad } }", &[r#"["nodes",0,"bad"] 2:2"#, r#"["nodes",1,"bad"] 2:2"#]);
    // What each type is given first differs.
    let text = "{ nodes {\n ... on Post { bad }\n bad\n ... on User { bad } } }";
    check(text, &[r#"["nodes",0,"bad"] 3:2"#, r#"["nodes",1,"bad"] 2:16"#]);
}

/// A fragment that is spread in two places is one selection set, and its fields are where the
/// fragment is and not where it is spread.
#[test]
fn a_fragment_that_is_spread_in_two_places() {
    let text = "{ me { ...F }\n again { me { ...F } } }\nfragment F on User { bad }";
    check(text, &[r#"["me","bad"] 3:22"#, r#"["again","me","bad"] 3:22"#]);
}

// ---- Conditions -------------------------------------------------------------------------

/// Checks requests for a query, of which `text` is what follows the definitions of its variables:
/// those of `$a`, `$b` and `$c` that it uses. A request is given as the variables that are true, as
/// in `"ac"`, and its errors.
#[track_caller]
fn check_conditions(text: &str, requests: &[(&str, &[&str])]) {
    let used: Vec<char> = "abc".chars().filter(|name| text.contains(&format!("${name}"))).collect();
    let defined: Vec<String> = used.iter().map(|name| format!("${name}: Boolean!")).collect();
    let given = |holds: &str| {
        let given: Vec<String> = used.iter().map(|name| format!(r#""{name}": {}"#, holds.contains(*name))).collect();
        format!("{{{}}}", given.join(", "))
    };
    let requests: Vec<(String, &[&str])> = requests.iter().map(|(holds, errors)| (given(holds), *errors)).collect();
    let requests: Vec<(&str, &[&str])> = requests.iter().map(|(given, errors)| (&**given, *errors)).collect();
    check_requests(&format!("query ({}) {text}", defined.join(", ")), None, &requests);
}

#[test]
fn a_selection_that_a_request_leaves_out_is_not_the_first() {
    check_conditions("{\n bad @include(if: $a)\n bad }", &[("a", &[r#"["bad"] 2:2"#]), ("", &[r#"["bad"] 3:2"#])]);
    check_conditions("{\n bad @skip(if: $a)\n bad }", &[("a", &[r#"["bad"] 3:2"#]), ("", &[r#"["bad"] 2:2"#])]);
    // The first is always there.
    check_conditions("{\n bad\n bad @include(if: $a) }", &[("a", &[r#"["bad"] 2:2"#]), ("", &[r#"["bad"] 2:2"#])]);
    // None of them is.
    let of_two: [(&str, &[&str]); 4] = [("a", &[r#"["bad"] 2:2"#]), ("b", &[r#"["bad"] 3:2"#]), ("ab", &[r#"["bad"] 2:2"#]), ("", &[])];
    check_conditions("{\n bad @include(if: $a)\n bad @include(if: $b) }", &of_two);
    // The items of a list are where the list is.
    let items: [(&str, &[&str]); 2] = [("a", &[r#"["bads",0] 2:2"#, r#"["bads",1] 2:2"#]), ("", &[r#"["bads",0] 3:2"#, r#"["bads",1] 3:2"#])];
    check_conditions("{\n bads @include(if: $a)\n bads }", &items);
}

#[test]
fn a_fragment_that_a_request_leaves_out() {
    let text = "{\n ...F @include(if: $a)\n bad }\nfragment F on Query { bad }";
    check_conditions(text, &[("a", &[r#"["bad"] 4:23"#]), ("", &[r#"["bad"] 3:2"#])]);
    check_conditions("{\n ... @skip(if: $a) { bad }\n bad }", &[("a", &[r#"["bad"] 3:2"#]), ("", &[r#"["bad"] 2:22"#])]);
    // The condition is in it.
    let text = "{\n ...F\n bad }\nfragment F on Query {\n bad @include(if: $a) }";
    check_conditions(text, &[("a", &[r#"["bad"] 5:2"#]), ("", &[r#"["bad"] 3:2"#])]);
    // It is spread again, where it is always there: after the other selection, and before it.
    let text = "{\n ...F @include(if: $a)\n bad\n ...F }\nfragment F on Query { bad }";
    check_conditions(text, &[("a", &[r#"["bad"] 5:23"#]), ("", &[r#"["bad"] 3:2"#])]);
    let text = "{\n ...F @include(if: $a)\n ...F\n bad }\nfragment F on Query { bad }";
    check_conditions(text, &[("a", &[r#"["bad"] 5:23"#]), ("", &[r#"["bad"] 5:23"#])]);
    // One is spread in another.
    let text = "{\n ...G @include(if: $a)\n ...F }\nfragment F on Query {\n bad }\nfragment G on Query {\n bad @include(if: $b)\n ...F }";
    check_conditions(text, &[("ab", &[r#"["bad"] 7:2"#]), ("a", &[r#"["bad"] 5:2"#]), ("b", &[r#"["bad"] 5:2"#]), ("", &[r#"["bad"] 5:2"#])]);
}

/// A selection is there if every condition around it holds, and its own.
#[test]
fn conditions_in_conditions() {
    let text = "{\n ... @include(if: $a) { ... @skip(if: $b) {\n bad @include(if: $c)\n } bad }\n bad @include(if: $c)\n bad }";
    let [inner, outer, other, last]: [&[&str]; 4] = [&[r#"["bad"] 3:2"#], &[r#"["bad"] 4:4"#], &[r#"["bad"] 5:2"#], &[r#"["bad"] 6:2"#]];
    check_conditions(text, &[("ac", inner), ("abc", outer), ("a", outer), ("ab", outer), ("c", other), ("bc", other), ("b", last), ("", last)]);
}

/// A selection that asks more than another does not hide it, and is hidden by one before it that
/// asks less.
#[test]
fn a_selection_under_a_stricter_condition() {
    let text = "{\n ... @include(if: $a) {\n bad @include(if: $b) }\n bad @include(if: $a) }";
    check_conditions(text, &[("ab", &[r#"["bad"] 3:2"#]), ("a", &[r#"["bad"] 4:2"#]), ("b", &[]), ("", &[])]);
    let text = "{\n bad @include(if: $a)\n ... @include(if: $a) {\n bad @include(if: $b) }\n bad }";
    check_conditions(text, &[("ab", &[r#"["bad"] 2:2"#]), ("a", &[r#"["bad"] 2:2"#]), ("b", &[r#"["bad"] 5:2"#]), ("", &[r#"["bad"] 5:2"#])]);
}

/// Each key has selections of its own. The errors come in the order of the keys, which the
/// conditions change as well.
#[test]
fn aliases_under_conditions() {
    let text = "{\n x: bad @include(if: $a)\n bad @skip(if: $a)\n x: bad\n bad }";
    check_conditions(text, &[("a", &[r#"["x"] 2:2"#, r#"["bad"] 5:2"#]), ("", &[r#"["bad"] 3:2"#, r#"["x"] 4:2"#])]);
}

#[test]
fn a_field_below_one_that_is_selected_twice() {
    check_conditions("{\n me @include(if: $a) {\n bad }\n me {\n bad } }", &[("a", &[r#"["me","bad"] 3:2"#]), ("", &[r#"["me","bad"] 5:2"#])]);
    check_conditions("{\n me @include(if: $a) {\n must }\n me {\n must } }", &[("a", &[r#"["me","must"] 3:2"#]), ("", &[r#"["me","must"] 5:2"#])]);
    // The first selection of the field around it has nothing of it.
    check_conditions("{\n me @include(if: $a) { id }\n me {\n bad } }", &[("a", &[r#"["me","bad"] 4:2"#]), ("", &[r#"["me","bad"] 4:2"#])]);
    // Under conditions of its own.
    let text = "{\n me @include(if: $a) {\n bad @include(if: $b) }\n me @include(if: $c) {\n bad }\n me { id } }";
    let [first, second]: [&[&str]; 2] = [&[r#"["me","bad"] 3:2"#], &[r#"["me","bad"] 5:2"#]];
    check_conditions(text, &[("ab", first), ("abc", first), ("ac", second), ("bc", second), ("c", second), ("a", &[]), ("b", &[]), ("", &[])]);
    // Two levels down.
    let text = "{\n again @include(if: $a) { me {\n bad } }\n again { me @include(if: $b) {\n bad }\n me {\n bad @skip(if: $b) } } }";
    let [first, second, third]: [&[&str]; 3] = [&[r#"["again","me","bad"] 3:2"#], &[r#"["again","me","bad"] 5:2"#], &[r#"["again","me","bad"] 7:2"#]];
    check_conditions(text, &[("a", first), ("ab", first), ("b", second), ("", third)]);
}

/// What all selections of a field ask is not asked again below it, where it is known to hold.
#[test]
fn a_condition_that_is_asked_around_a_field_and_at_it() {
    let text = "{\n me @include(if: $a) {\n bad @skip(if: $a)\n bad } }";
    check_conditions(text, &[("a", &[r#"["me","bad"] 4:2"#]), ("", &[])]);
    let text = "{\n me @include(if: $a) {\n bad @include(if: $b) }\n me @include(if: $a) {\n bad @include(if: $a) } }";
    check_conditions(text, &[("ab", &[r#"["me","bad"] 3:2"#]), ("a", &[r#"["me","bad"] 5:2"#]), ("b", &[]), ("", &[])]);
}

/// One selection is the first for objects of one type, and another for those of another.
#[test]
fn selections_for_several_types_of_objects_under_conditions() {
    let text = "{ nodes {\n ... on Post { bad @include(if: $a) }\n bad @skip(if: $b)\n ... on User {\n bad }\n bad } }";
    let requests: [(&str, &[&str]); 4] = [
        ("", &[r#"["nodes",0,"bad"] 3:2"#, r#"["nodes",1,"bad"] 3:2"#]),
        ("a", &[r#"["nodes",0,"bad"] 3:2"#, r#"["nodes",1,"bad"] 2:16"#]),
        ("b", &[r#"["nodes",0,"bad"] 5:2"#, r#"["nodes",1,"bad"] 6:2"#]),
        ("ab", &[r#"["nodes",0,"bad"] 5:2"#, r#"["nodes",1,"bad"] 2:16"#]),
    ];
    check_conditions(text, &requests);
}

#[test]
fn several_errors_of_one_response_are_each_at_their_own_first_selection() {
    let text = "{\n bad @include(if: $a)\n bads @skip(if: $a)\n me {\n bad @include(if: $b) }\n bad\n bads\n me {\n bad } }";
    let requests: [(&str, &[&str]); 4] = [
        ("", &[r#"["bads",0] 3:2"#, r#"["bads",1] 3:2"#, r#"["me","bad"] 9:2"#, r#"["bad"] 6:2"#]),
        ("a", &[r#"["bad"] 2:2"#, r#"["me","bad"] 9:2"#, r#"["bads",0] 7:2"#, r#"["bads",1] 7:2"#]),
        ("b", &[r#"["bads",0] 3:2"#, r#"["bads",1] 3:2"#, r#"["me","bad"] 5:2"#, r#"["bad"] 6:2"#]),
        ("ab", &[r#"["bad"] 2:2"#, r#"["me","bad"] 5:2"#, r#"["bads",0] 7:2"#, r#"["bads",1] 7:2"#]),
    ];
    check_conditions(text, &requests);
}

/// A variable that is null is not true, and one that is not given has its default.
#[test]
fn a_condition_that_is_null() {
    let [first, second]: [&[&str]; 2] = [&[r#"["bad"] 2:2"#], &[r#"["bad"] 3:2"#]];
    check_requests("query ($a: Boolean = true) {\n bad @skip(if: $a)\n bad }", None, &[("{}", second), (r#"{"a": null}"#, first), (r#"{"a": false}"#, first)]);
    check_requests("query ($a: Boolean = true) {\n bad @include(if: $a)\n bad }", None, &[("{}", first), (r#"{"a": null}"#, second), (r#"{"a": false}"#, second)]);
}

/// As many conditions as a plan has room for, each of them the only one that holds.
#[test]
fn a_selection_under_each_of_many_conditions() {
    const MOST: usize = 63;
    let defined: String = (0..MOST).map(|n| format!("$v{n}: Boolean = false ")).collect();
    let selections: String = (0..MOST).map(|n| format!(" bad @include(if: $v{n})\n")).collect();
    let requests: Vec<(String, String)> = (0..MOST).map(|n| (format!(r#"{{"v{n}": true}}"#), format!(r#"["bad"] {}:2"#, n + 2))).collect();
    let errors: Vec<[&str; 1]> = requests.iter().map(|(_, error)| [&**error]).collect();
    let requests: Vec<(&str, &[&str])> = requests.iter().zip(&errors).map(|((variables, _), errors)| (&**variables, &errors[..])).collect();
    check_requests(&format!("query ({defined}) {{\n{selections} bad }}"), None, &requests);
}

/// What no request can have is not there for the plan either.
#[test]
fn a_selection_that_is_never_there_is_not_the_first() {
    check("{\n bad @skip(if: true)\n bad }", &[r#"["bad"] 3:2"#]);
    check("{\n bad @include(if: false)\n bad @skip(if: false) }", &[r#"["bad"] 3:2"#]);
    check("{\n ... @include(if: false) { bad }\n bad }", &[r#"["bad"] 3:2"#]);
    for variables in [r#"{"a": true}"#, r#"{"a": false}"#] {
        check_operation("query ($a: Boolean!) {\n bad @skip(if: $a) @include(if: $a)\n bad }", None, variables, &[r#"["bad"] 3:2"#]);
    }
}

// ---- Errors of other kinds --------------------------------------------------------------

/// An argument that could not be made for a request fails its field, and is told there: not where
/// the argument is written, nor the variable.
#[test]
fn an_argument_that_cannot_be_made_is_told_at_its_field() {
    let text = "query (\n $n: Int = 1\n) { ok\n x: takes(\n  n: $n) }";
    check_operation(text, None, "{}", &[]);
    check_operation(text, None, r#"{"n": null}"#, &[r#"["x"] 4:2"#]);
    let text = "query (\n $n: Int = 1\n) {\n takes(\n  list: [1, $n]) }";
    check_operation(text, None, r#"{"n": null}"#, &[r#"["takes"] 4:2"#]);
    // At the first selection of the field that is there, whose arguments are those of the others.
    let text = "query ($n: Int = 1, $a: Boolean!) {\n takes(n: $n) @include(if: $a)\n takes(n: $n) }";
    check_requests(text, None, &[(r#"{"n": null, "a": true}"#, &[r#"["takes"] 2:2"#]), (r#"{"n": null, "a": false}"#, &[r#"["takes"] 3:2"#]), (r#"{"a": true}"#, &[])]);
}

/// The fields of introspection fail for nothing in the data. A request that is cut short says of
/// them what it says of others.
#[test]
fn fields_of_introspection_have_places() {
    let service = Service::builder(kit().pure).query(own_root()).mutation(own_root()).build().unwrap();
    let answer = |text: &str, request: Request<'_>| {
        let Reply::Answered(response) = block_on(service.execute(text, None, None, request)) else { panic!("this is refused: {text}") };
        places(&response)
    };
    let stop = Stop::new();
    stop.now();
    assert_eq!(answer("mutation {\n ok\n x: __typename }", Request::default().stop(&stop)), [r#"["ok"] 2:2"#, r#"["x"] 3:2"#]);
    // Too much at the first field that is an object, and at an item of the list in it.
    let text = "{ __schema {\n types {\n name } } }";
    let within = |bytes| Request::default().budget(Points { bytes, ..Points::UNLIMITED });
    assert_eq!(answer(text, within(5)), [r#"["__schema"] 1:3"#]);
    assert_eq!(answer(text, within(25)), [r#"["__schema","types",1] 2:2"#]);
}

// ---- Operations and plans ---------------------------------------------------------------

#[test]
fn the_fields_of_a_mutation_have_places() {
    check("mutation {\n ok\n bad\n me { bad }\n last: bad }", &[r#"["bad"] 3:2"#, r#"["me","bad"] 4:7"#, r#"["last"] 5:2"#]);
    let text = "mutation ($a: Boolean!) {\n bad @include(if: $a)\n me @skip(if: $a) {\n bad }\n bad\n me {\n bad } }";
    let requests: [(&str, &[&str]); 2] = [(r#"{"a": true}"#, &[r#"["bad"] 2:2"#, r#"["me","bad"] 7:2"#]), (r#"{"a": false}"#, &[r#"["me","bad"] 4:2"#, r#"["bad"] 5:2"#])];
    check_requests(text, None, &requests);
}

#[test]
fn each_operation_of_a_document_has_its_own_places() {
    let text = "query A { bad }\nquery B { me { ...F } }\nmutation C { me { ...F } bad }\nfragment F on User { bad }";
    for (name, errors) in [("A", &[r#"["bad"] 1:11"#][..]), ("B", &[r#"["me","bad"] 4:22"#]), ("C", &[r#"["me","bad"] 4:22"#, r#"["bad"] 3:26"#])] {
        check_operation(text, Some(name), "{}", errors);
    }
}

/// A plan that is kept has the places of the text it was made from. Another text is another
/// document, and has its own, though it differs in white space alone.
#[test]
fn a_plan_that_is_kept_keeps_its_places() {
    let service = Service::builder(kit().pure).query(own_root()).mutation(own_root()).build().unwrap();
    let answer = |text: &str| {
        let Reply::Answered(response) = block_on(service.execute(text, None, None, Request::default())) else { panic!("this is refused: {text}") };
        places(&response)
    };
    let texts = [("{ bad }", "1:3"), ("{  bad }", "1:4"), ("{\nbad }", "2:1"), ("{ bad  }", "1:3")];
    let plans = || texts.map(|(text, _)| service.prepare(text, None).unwrap());
    let first = plans();
    for _ in 0..3 {
        for (text, place) in texts {
            assert_eq!(answer(text), [format!(r#"["bad"] {place}"#)], "{text:?}");
        }
    }
    assert!(first.iter().zip(plans()).all(|(first, again)| Arc::ptr_eq(first, &again)));
    assert!(first.iter().skip(1).all(|other| !Arc::ptr_eq(&first[0], other)));
}

/// Two requests that a service serves with one plan have each the places that go with its variables,
/// and their replies say so.
#[test]
fn requests_that_share_a_plan_have_their_own_places() {
    let text = "query ($a: Boolean!) {\n bad @include(if: $a)\n me @skip(if: $a) { bad }\n me { bad }\n bad }";
    for map in [kit().pure, kit().effect] {
        let service = Service::builder(map).query(own_root()).mutation(own_root()).build().unwrap();
        let plan = service.prepare(text, None).unwrap();
        let [yes, no] = [true, false].map(|a| service.execute(text, None, Some(&format!(r#"{{"a": {a}}}"#)), Request::default()));
        assert!(Arc::ptr_eq(&plan, &service.prepare(text, None).unwrap()));
        let (no, yes) = (block_on(no), block_on(yes));
        let error = |line: u32, column: u32, path: &str| format!(r#"{{"message":"no","locations":[{{"line":{line},"column":{column}}}],"path":{path}}}"#);
        let reply = |reply: &Reply| String::from_utf8(reply.to_json()).unwrap();
        assert_eq!(reply(&yes), format!(r#"{{"errors":[{},{}],"data":{{"bad":null,"me":{{"bad":null}}}}}}"#, error(2, 2, r#"["bad"]"#), error(4, 7, r#"["me","bad"]"#)));
        assert_eq!(reply(&no), format!(r#"{{"errors":[{},{}],"data":{{"me":{{"bad":null}},"bad":null}}}}"#, error(3, 21, r#"["me","bad"]"#), error(5, 2, r#"["bad"]"#)));
    }
}

/// Many fields in one walk of the text, in an order that is not that of the text.
#[test]
fn many_fields_are_each_at_their_own_place() {
    let fragments: Vec<String> = (0..200).map(|n| format!("fragment F{n} on Query {{\n{}a{n}: bad }}", " ".repeat(n % 7))).collect();
    let spreads: String = (0..200).rev().map(|n| format!("...F{n} ")).collect();
    let text = format!("{}\n{{ {spreads}}}", fragments.join("\n"));
    let errors: Vec<String> = (0..200).rev().map(|n| format!(r#"["a{n}"] {}:{}"#, 2 * n + 2, n % 7 + 1)).collect();
    check(&text, &errors.iter().map(String::as_str).collect::<Vec<_>>());
}
