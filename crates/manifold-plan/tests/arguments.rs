//! The arguments a kernel is given, through operations that are planned and run
//! (`CoerceArgumentValues` in the specification).

mod request_kit;

use std::sync::OnceLock;

use manifold_engine::{FieldCx, Flow, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, Budget, KernelMap, OperationSet, VariableSet};
use manifold_schema::Value;
use request_kit::{Calls, Server, THING, Thing, block_on, field_id, type_id};

/// Every field with arguments is there twice, once with a pure kernel and once, as
/// `slow...`, with an effect. Each answers with the arguments it is given.
fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| {
        let fields = |prefix: &str| {
            "
            plain: String
            page(first: Int = 10, after: ID): String
            strict(n: Int!): String
            strictly(n: Int!): String!
            filled(n: Int! = 7, other: Int): String
            nulled(n: Int = null): String
            search(filter: Filter = {text: \"none\"}): String
            many(ints: [Int!], grid: [[Int]], colors: [Color!] = [RED]): String
            any(any: Any): String
            pick(pick: Pick): String
            single(float: Float, id: ID, color: Color, list: [Int], string: String, boolean: Boolean): String
            "
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| format!("{prefix}{line}\n"))
            .collect::<String>()
        };
        let text = format!(
            "
            type Query {{ {} {} thing: Thing inner: Inner! things: [Thing!]! nodes: [Node!]! slowNodes: [Node!]! results: [Result!]! }}
            type Inner {{ {} {} inner: Inner }}
            interface Node {{ list(first: Int = 1, after: ID): String need(n: Int! = 1): String same: String }}
            type Thing implements Node {{ list(first: Int = 2, after: ID = \"start\", reverse: Boolean = false, extra: Int): String need(n: Int! = 2): String same: String }}
            type Other implements Node {{ after: String list(extra: Int, after: ID, first: Int): String need(n: Int! = 3): String same(quiet: Boolean = true): String }}
            union Result = Thing | Other
            scalar Any
            enum Color {{ RED GREEN }}
            input Filter {{ text: String = \"all\" limit: Int! = 10 colors: [Color!] ids: [ID] inner: Filter any: Any }}
            input Pick @oneOf {{ a: String b: Int }}
            ",
            fields(""),
            fields("slow_"),
            fields(""),
            fields("slow_"),
        );
        let slow = ["plain", "page", "strict", "strictly", "filled", "nulled", "search", "many", "any", "pick", "single"];
        let mut effects: Vec<String> = ["Query", "Inner"].iter().flat_map(|ty| slow.map(|name| format!("{ty}.slow_{name}"))).collect();
        effects.push("Query.slowNodes".to_owned());
        Server::new(&text, &effects.iter().map(String::as_str).collect::<Vec<_>>())
    })
}

/// The kernel of `field`, which is written with its arguments, is given `expected`: the
/// pure one and the effect alike.
#[track_caller]
fn given(definitions: &str, field: &str, variables: &str, expected: &str) {
    for prefix in ["", "slow_"] {
        let query = if definitions.is_empty() { format!("{{ {prefix}{field} }}") } else { format!("query ({definitions}) {{ {prefix}{field} }}") };
        let name = field.split('(').next().unwrap();
        let answer = server().answer(&query, variables);
        assert_eq!(answer.errors, [""; 0], "{query} with {variables}");
        assert_eq!(answer.calls, [format!("Query.{prefix}{name}({expected})")], "{query} with {variables}");
    }
}

/// The field fails with `message`, and its kernel is not called: the pure one and the
/// effect alike.
#[track_caller]
fn fails(definitions: &str, field: &str, variables: &str, message: &str) {
    for prefix in ["", "slow_"] {
        let query = format!("query ({definitions}) {{ x: {prefix}{field} }}");
        let answer = server().answer(&query, variables);
        assert_eq!(answer.data, r#"{"x":null}"#, "{query} with {variables}");
        assert_eq!(answer.errors, [format!(r#"{message} @ ["x"]"#)], "{query} with {variables}");
        assert_eq!(answer.calls, [""; 0], "{query} with {variables}");
    }
}

// ---------------------------------------------------------------------------------------
// What a kernel is given
// ---------------------------------------------------------------------------------------

#[test]
fn an_argument_that_is_written_is_given() {
    given("", "page(first: 3, after: \"x\")", "{}", "first: 3, after: \"x\"");
    given("", "strict(n: -1)", "{}", "n: -1");
    // In the order of the schema.
    given("", "page(after: \"x\", first: 3)", "{}", "first: 3, after: \"x\"");
}

#[test]
fn an_argument_that_is_written_is_made_a_value_of_its_type() {
    given("", "single(float: 1, id: 7, color: RED, list: 5, string: \"a\", boolean: true)", "{}", "float: 1.0, id: \"7\", color: RED, list: [5], string: \"a\", boolean: true");
    given("", "search(filter: {colors: GREEN, ids: [1, \"b\", null]})", "{}", "filter: {text: \"all\", limit: 10, colors: [GREEN], ids: [\"1\", \"b\", null]}");
    given("", "any(any: {b: RED, a: [1.50, \"x\"]})", "{}", "any: {b: RED, a: [1.50, \"x\"]}");
}

#[test]
fn an_argument_that_is_not_given_has_its_default_or_nothing() {
    given("", "page", "{}", "first: 10");
    given("", "page(after: 1)", "{}", "first: 10, after: \"1\"");
    given("", "filled", "{}", "n: 7");
    given("", "nulled", "{}", "n: null");
    given("", "many", "{}", "colors: [RED]");
    given("", "search", "{}", "filter: {text: \"none\", limit: 10}");
}

#[test]
fn a_null_that_is_written_is_null_and_not_the_default() {
    given("", "page(first: null, after: null)", "{}", "first: null, after: null");
    given("", "search(filter: {text: null, inner: null})", "{}", "filter: {text: null, limit: 10, inner: null}");
    given("", "many(ints: null, colors: null)", "{}", "ints: null, colors: null");
}

#[test]
fn an_argument_given_a_variable_has_its_value() {
    let (definitions, field) = ("$first: Int, $after: ID", "page(first: $first, after: $after)");
    given(definitions, field, r#"{"first": 3, "after": 4}"#, "first: 3, after: \"4\"");
    given(definitions, field, r#"{"first": null, "after": null}"#, "first: null, after: null");
    given(definitions, field, "{}", "first: 10");
    given("$first: Int = 5", "page(first: $first)", "{}", "first: 5");
    given("$first: Int = 5", "page(first: $first)", r#"{"first": null}"#, "first: null");
    given("$n: Int = null", "page(first: $n)", "{}", "first: null");
}

/// A variable whose type has a null may be given where the argument has none, if one of the
/// two has a default.
#[test]
fn an_argument_without_a_null_takes_its_default_for_a_variable_that_has_no_value() {
    given("$n: Int", "filled(n: $n)", "{}", "n: 7");
    given("$n: Int", "filled(n: $n)", r#"{"n": 1}"#, "n: 1");
    given("$n: Int = 2", "strict(n: $n)", "{}", "n: 2");
    given("$f: Filter", "search(filter: $f)", "{}", "filter: {text: \"none\", limit: 10}");
    given("$f: Filter", "search(filter: $f)", r#"{"f": {"colors": "RED"}}"#, "filter: {text: \"all\", limit: 10, colors: [RED]}");
}

#[test]
fn a_variable_inside_a_list_or_an_object_has_its_value_there() {
    let (definitions, field) = ("$t: String, $l: Int = 1", "search(filter: {text: $t, limit: $l, colors: RED, inner: {text: $t}})");
    given(definitions, field, r#"{"t": "a", "l": 2}"#, "filter: {text: \"a\", limit: 2, colors: [RED], inner: {text: \"a\", limit: 10}}");
    given(definitions, field, r#"{"t": null}"#, "filter: {text: null, limit: 1, colors: [RED], inner: {text: null, limit: 10}}");
    // A field given a variable that has no value is a field that is not given.
    given(definitions, field, "{}", "filter: {text: \"all\", limit: 1, colors: [RED], inner: {text: \"all\", limit: 10}}");
    given("$l: Int", "search(filter: {limit: $l})", "{}", "filter: {text: \"all\", limit: 10}");
    given("$i: [ID]", "search(filter: {ids: $i})", "{}", "filter: {text: \"all\", limit: 10}");

    given("$a: Int!, $b: Int!", "many(ints: [$a, 5, $b])", r#"{"a": 1, "b": 2}"#, "ints: [1, 5, 2], colors: [RED]");
    // An item has no place to leave out.
    given("$a: Int", "many(grid: [[$a, 1], [2]])", "{}", "grid: [[null, 1], [2]], colors: [RED]");
    given("$r: [Int]", "many(grid: [$r, [2]])", r#"{"r": 3}"#, "grid: [[3], [2]], colors: [RED]");
    given("$r: [Int]", "many(grid: [$r, [2]])", "{}", "grid: [null, [2]], colors: [RED]");
}

#[test]
fn a_variable_inside_a_custom_scalar_has_its_value_there() {
    let field = "any(any: {a: $a, b: [$b, {c: $a}], d: 1})";
    given("$a: Int, $b: Color", field, r#"{"a": 1, "b": "RED"}"#, "any: {a: 1, b: [RED, {c: 1}], d: 1}");
    given("$a: Int, $b: Color", field, "{}", "any: {b: [null, {}], d: 1}");
    given("$a: Int, $b: Color", field, r#"{"a": null}"#, "any: {a: null, b: [null, {c: null}], d: 1}");
}

#[test]
fn a_field_without_arguments_has_none() {
    given("", "plain", "{}", "");
}

// ---------------------------------------------------------------------------------------
// Arguments that cannot be made
// ---------------------------------------------------------------------------------------

#[test]
fn a_null_variable_fails_an_argument_without_a_null() {
    fails("$n: Int", "filled(n: $n)", r#"{"n": null}"#, "argument `n`: variable `$n` is null, and `Int!` cannot be null");
    fails("$n: Int = 1", "strict(n: $n)", r#"{"n": null}"#, "argument `n`: variable `$n` is null, and `Int!` cannot be null");
}

#[test]
fn a_null_variable_fails_a_value_it_is_inside_of() {
    fails("$l: Int", "search(filter: {limit: $l})", r#"{"l": null}"#, "argument `filter`: in field `limit`, variable `$l` is null, and `Int!` cannot be null");
    fails("$a: Int = 1", "many(ints: [1, $a])", r#"{"a": null}"#, "argument `ints`: in item 2, variable `$a` is null, and `Int!` cannot be null");
}

/// The one field of a `@oneOf` input object may not be null, and its variable's type says
/// so: a variable that could be null is refused with the document.
#[test]
fn a_one_of_object_takes_a_variable() {
    given("$b: Int!", "pick(pick: {b: $b})", r#"{"b": 1}"#, "pick: {b: 1}");
}

/// The null of a field whose type has none travels up, and the kernel is still not called.
#[test]
fn a_failure_travels_up_from_a_field_without_a_null() {
    for prefix in ["", "slow_"] {
        let name = format!("{prefix}strictly");
        let message = "argument `n`: variable `$n` is null, and `Int!` cannot be null";

        let answer = server().answer(&format!("query ($n: Int = 1) {{ {name}(n: $n) plain }}"), r#"{"n": null}"#);
        assert_eq!(answer.data, "null");
        assert_eq!(answer.errors, [format!(r#"{message} @ ["{name}"]"#)]);
        assert!(!answer.calls.iter().any(|call| call.contains("strictly")), "{:?}", answer.calls);

        // It stops at the first field that can be null.
        let answer = server().answer(&format!("query ($n: Int = 1) {{ inner {{ page inner {{ page {name}(n: $n) }} }} }}"), r#"{"n": null}"#);
        assert_eq!(answer.data, r#"{"inner":{"page":"first: 10","inner":null}}"#);
        assert_eq!(answer.errors, [format!(r#"{message} @ ["inner","inner","{name}"]"#)]);
        assert!(!answer.calls.iter().any(|call| call.contains("strictly")), "{:?}", answer.calls);
    }
}

#[test]
fn the_siblings_of_a_field_that_fails_are_resolved() {
    let query = "query ($n: Int = 1) { a: page(first: 1) b: strict(n: $n) c: slow_strict(n: $n) d: slow_page(first: 2) e: strict(n: 3) f: slow_strict(n: 4) }";
    let answer = server().answer(query, r#"{"n": null}"#);
    assert_eq!(answer.data, r#"{"a":"first: 1","b":null,"c":null,"d":"first: 2","e":"n: 3","f":"n: 4"}"#);
    let message = "argument `n`: variable `$n` is null, and `Int!` cannot be null";
    assert_eq!(answer.errors, [format!(r#"{message} @ ["b"]"#), format!(r#"{message} @ ["c"]"#)]);
    assert_eq!(server().data(query, "{}"), r#"{"a":"first: 1","b":"n: 1","c":"n: 1","d":"first: 2","e":"n: 3","f":"n: 4"}"#);
}

/// Every object of a list has the error, each at its own path.
#[test]
fn a_failure_is_one_of_every_object_the_field_is_resolved_for() {
    let schema =
        "type Query { items: [Item!]! } interface Item { f(n: Int! = 1): String } type A implements Item { f(n: Int! = 1): String } type B implements Item { f(n: Int! = 1): String }";
    for effects in [&[][..], &["Query.items", "A.f", "B.f"]] {
        let answer = Server::new(schema, effects).answer("query ($n: Int) { items { f(n: $n) } }", r#"{"n": null}"#);
        assert_eq!(answer.data, r#"{"items":[{"f":null},{"f":null}]}"#);
        let message = "argument `n`: variable `$n` is null, and `Int!` cannot be null";
        assert_eq!(answer.errors, [format!(r#"{message} @ ["items",0,"f"]"#), format!(r#"{message} @ ["items",1,"f"]"#)]);
        assert_eq!(answer.calls, ["Query.items()"]);
    }
}

/// An effect is started once for all the objects of a position: each of them fails.
#[test]
fn a_failure_is_one_of_every_row_of_a_frame() {
    let schema = "type Query { items: [Item!]! } interface Item { leaf: Leaf } type A implements Item { leaf: Leaf } type B implements Item { leaf: Leaf } type Leaf { f(n: Int!): String }";
    let server = Server::new(schema, &["Query.items", "A.leaf", "B.leaf", "Leaf.f"]);
    let plan = server.plan("query ($n: Int = 1) { items { leaf { f(n: $n) } } }");
    assert_eq!(server.run(&plan, "{}").data, r#"{"items":[{"leaf":{"f":"n: 1"}},{"leaf":{"f":"n: 1"}}]}"#);
    let answer = server.run(&plan, r#"{"n": null}"#);
    assert_eq!(answer.data, r#"{"items":[{"leaf":{"f":null}},{"leaf":{"f":null}}]}"#);
    let message = "argument `n`: variable `$n` is null, and `Int!` cannot be null";
    assert_eq!(answer.errors, [format!(r#"{message} @ ["items",0,"leaf","f"]"#), format!(r#"{message} @ ["items",1,"leaf","f"]"#)]);
}

// ---------------------------------------------------------------------------------------
// Through an interface
// ---------------------------------------------------------------------------------------

/// The definitions that count are those of the object's own type: its defaults, its order
/// and its arguments beyond the interface's.
#[test]
fn a_field_of_an_interface_has_the_arguments_of_the_object_type() {
    for nodes in ["nodes", "slowNodes"] {
        let list = |selection: &str, variables: &str| server().data(&selection.replace("NODES", nodes), variables).replace(nodes, "nodes");
        assert_eq!(list("{ NODES { list } }", "{}"), r#"{"nodes":[{"list":"first: 2, after: \"start\", reverse: false"},{"list":""}]}"#);
        assert_eq!(list("{ NODES { list(first: 5) } }", "{}"), r#"{"nodes":[{"list":"first: 5, after: \"start\", reverse: false"},{"list":"first: 5"}]}"#);
        assert_eq!(list("{ NODES { list(after: null, first: 5) } }", "{}"), r#"{"nodes":[{"list":"first: 5, after: null, reverse: false"},{"list":"after: null, first: 5"}]}"#);
        let query = "query ($first: Int, $after: ID) { NODES { list(first: $first, after: $after) } }";
        assert_eq!(list(query, "{}"), r#"{"nodes":[{"list":"first: 2, after: \"start\", reverse: false"},{"list":""}]}"#);
        assert_eq!(list(query, r#"{"first": 9, "after": null}"#), r#"{"nodes":[{"list":"first: 9, after: null, reverse: false"},{"list":"after: null, first: 9"}]}"#);
        assert_eq!(list("query ($n: Int) { NODES { need(n: $n) } }", "{}"), r#"{"nodes":[{"need":"n: 2"},{"need":"n: 3"}]}"#);
        // The interface's field has no arguments, and one of the object types' has.
        assert_eq!(list("{ NODES { same } }", "{}"), r#"{"nodes":[{"same":""},{"same":"quiet: true"}]}"#);
        // The same with the object type named, where its further argument can be given.
        assert_eq!(
            list("{ NODES { ... on Thing { list(extra: 1) } ... on Other { list(extra: 1) } } }", "{}"),
            r#"{"nodes":[{"list":"first: 2, after: \"start\", reverse: false, extra: 1"},{"list":"extra: 1"}]}"#
        );
    }
}

/// The interface's field has a default for `n`, and the object type's, which counts, has
/// none. `query` leaves `n` without a value: the field fails, and its kernel is not called.
#[track_caller]
fn fails_without_the_default_of_the_interface(query: &str, message: &str) {
    let schema = "type Query { node: Node } interface Node { f(n: Int! = 1): String } type Thing implements Node { f(n: Int!): String }";
    for effects in [&[][..], &["Query.node", "Thing.f"]] {
        let server = Server::new(schema, effects);
        assert_eq!(server.data("{ node { f(n: 2) } }", "{}"), r#"{"node":{"f":"n: 2"}}"#);
        let answer = server.answer(query, "{}");
        assert_eq!(answer.data, r#"{"node":{"f":null}}"#, "{query}");
        assert_eq!(answer.errors, [format!(r#"argument `n`: {message} @ ["node","f"]"#)], "{query}");
        assert_eq!(answer.calls, ["Query.node()"], "{query}");
    }
}

#[test]
fn a_variable_without_a_value_does_not_take_the_default_of_the_interface() {
    fails_without_the_default_of_the_interface("query ($n: Int) { node { f(n: $n) } }", "variable `$n` has no value, and `Int!` cannot be null");
}

#[test]
fn an_argument_that_is_not_given_does_not_take_the_default_of_the_interface() {
    fails_without_the_default_of_the_interface("{ node { f } }", "no value is given, and `Int!` cannot be null");
}

/// Beside other arguments, constant ones and ones made for each request, and only for the
/// object type that lacks the default. An argument that may be null needs neither.
#[test]
fn an_argument_without_a_value_fails_the_field_whatever_the_others_are() {
    let schema = "
        type Query { nodes: [Node!]! }
        interface Node { f(a: Int, n: Int! = 1, m: Int = 2): String same: String }
        type Has implements Node { f(a: Int, n: Int! = 3, m: Int): String same: String }
        type Lacks implements Node { f(a: Int, n: Int!, m: Int): String same: String }
    ";
    let with_variable = "query ($a: Int) { nodes { f(a: $a) same } }";
    for effects in [&[][..], &["Query.nodes", "Has.f", "Lacks.f"]] {
        let server = Server::new(schema, effects);
        for (query, variables, has) in [("{ nodes { f(a: 5) same } }", "{}", "a: 5, n: 3"), (with_variable, r#"{"a": 6}"#, "a: 6, n: 3"), (with_variable, "{}", "n: 3")] {
            let answer = server.answer(query, variables);
            assert_eq!(answer.data, format!(r#"{{"nodes":[{{"f":"{has}","same":""}},{{"f":null,"same":""}}]}}"#), "{query}");
            assert_eq!(answer.errors, [r#"argument `n`: no value is given, and `Int!` cannot be null @ ["nodes",1,"f"]"#], "{query}");
            assert!(!answer.calls.iter().any(|call| call.starts_with("Lacks.f")), "{:?}", answer.calls);
        }
        assert_eq!(server.data("{ nodes { f(n: 4) } }", "{}"), r#"{"nodes":[{"f":"n: 4"},{"f":"n: 4"}]}"#);
    }
}

// ---------------------------------------------------------------------------------------
// One plan, many requests
// ---------------------------------------------------------------------------------------

#[test]
fn arguments_are_made_for_each_request() {
    let server = server();
    let plan = server.plan("query ($n: Int, $t: String) { constant: page(first: 1) page(first: $n) slow_page(first: $n) search(filter: {text: $t}) inner { page(first: $n) } }");
    for (variables, page, text) in [
        (r#"{"n": 1, "t": "a"}"#, "first: 1", r#"\"a\""#),
        (r#"{"n": 2}"#, "first: 2", r#"\"all\""#),
        (r#"{"n": null, "t": null}"#, "first: null", "null"),
        ("{}", "first: 10", r#"\"all\""#),
        (r#"{"n": 1, "t": "a"}"#, "first: 1", r#"\"a\""#),
    ] {
        let answer = server.run(&plan, variables);
        assert_eq!(answer.errors, [""; 0]);
        let expected = format!(r#"{{"constant":"first: 1","page":"{page}","slow_page":"{page}","search":"filter: {{text: {text}, limit: 10}}","inner":{{"page":"{page}"}}}}"#);
        assert_eq!(answer.data, expected, "{variables}");
    }
}

/// A request that fails leaves nothing behind for the next one.
#[test]
fn a_failure_is_of_one_request() {
    let server = server();
    let plan = server.plan("query ($n: Int = 1) { strict(n: $n) slow_strict(n: $n) }");
    for _ in 0..2 {
        assert_eq!(server.run(&plan, r#"{"n": null}"#).errors.len(), 2);
        assert_eq!(server.run(&plan, r#"{"n": 4}"#).data, r#"{"strict":"n: 4","slow_strict":"n: 4"}"#);
    }
}

/// The same field in several places of an operation has the arguments of each place.
#[test]
fn each_selection_of_a_field_has_its_own_arguments() {
    let data = server().data("query ($n: Int) { a: page(first: $n) b: page(first: 2) c: page inner { a: page(first: 3) } }", r#"{"n": 1}"#);
    assert_eq!(data, r#"{"a":"first: 1","b":"first: 2","c":"first: 10","inner":{"a":"first: 3"}}"#);
}

// ---------------------------------------------------------------------------------------
// The set itself
// ---------------------------------------------------------------------------------------

/// Reads its arguments by name, and lists them.
struct Asks;

impl PureKernel for Asks {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let arguments: &ArgumentSet = cx.args();
        let names = ["a", "b", "c", "d", "", "A", "$a", "other"];
        let asked: Vec<String> = names.iter().filter_map(|name| Some(format!("{name}={}", arguments.get(name)?))).collect();
        let listed: Vec<(&str, &Value)> = arguments.iter().collect();
        for (name, value) in &listed {
            assert_eq!(arguments.get(name), Some(*value));
        }
        out.leaf(|sink| sink.str(&format!("{} of {}", asked.join(" "), listed.len())))
    }
}

#[test]
fn an_argument_is_read_by_name_and_one_without_a_value_is_not_there() {
    let schema = request_kit::read("type Query { f(c: Int, a: Int, d: Int = 4, b: String): String none: String }");
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Thing>(type_id(&schema, "Query")).pure(field_id(&schema, "Query.f"), Asks).pure(field_id(&schema, "Query.none"), Asks);
    let map = map.build().unwrap();
    let document = "query ($c: Int) { f(a: null, c: $c, b: \"x\") g: f(c: $c) none }".parse().unwrap();
    let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap();
    let plan = map.plan(set.operation(None).unwrap(), Budget::UNLIMITED).unwrap();
    let run = |variables: &str| {
        let variables = VariableSet::read(&schema, plan.variables(), variables).unwrap();
        let response = block_on(plan.execute(&map, &THING, variables, Request::default()));
        String::from_utf8(response.data).unwrap()
    };
    assert_eq!(run("{}"), r#"{"f":"a=null b=\"x\" d=4 of 3","g":"d=4 of 1","none":" of 0"}"#.replace(r#"b="x""#, r#"b=\"x\""#));
    assert_eq!(run(r#"{"c": 3}"#), r#"{"f":"a=null b=\"x\" c=3 d=4 of 4","g":"c=3 d=4 of 2","none":" of 0"}"#);
}

/// The variables take the place of any the host had in the request's context.
#[test]
fn the_arguments_are_made_from_the_variables_the_plan_is_run_with() {
    let server = server();
    let plan = server.plan("query ($n: Int) { page(first: $n) }");
    let read = |json| VariableSet::read(&server.schema, plan.variables(), json).unwrap();
    let context = manifold_engine::Context::new().with(read(r#"{"n": 1}"#)).with(Calls::default());
    let response = block_on(plan.execute(&server.map, &THING, read(r#"{"n": 2}"#), Request::new(&context)));
    assert_eq!(String::from_utf8(response.data).unwrap(), r#"{"page":"first: 2"}"#);
}
