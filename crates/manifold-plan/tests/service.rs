//! A service: from the text of a document, the name of an operation and the JSON of its
//! variables to the response that is sent back. What is refused, at which step and why, what
//! the response looks like, and which plans are kept.

mod common;
#[allow(unused_imports)]
mod reference;
mod service_kit;

use std::any::type_name;
use std::future::Future;
use std::sync::{Arc, Weak};

use manifold_engine::{Budget as Points, Context, Cut, FieldCx, Flow, Kernel, PureKernel, Request, Row, RowType, Stop, Yield};
use manifold_plan::*;
use manifold_schema::{OperationType, Schema};
use manifold_syntax::Budget as TextBudget;
use reference::Json;
use service_kit::*;

// ---- Building ---------------------------------------------------------------------------

struct Shop;
struct Till;

/// Resolves any field of an object that is an `R`, with a null.
struct Nothing<R>(std::marker::PhantomData<fn(&R)>);

impl<R: 'static> PureKernel for Nothing<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.null()
    }
}

/// The code of a schema whose queries start at a [`Shop`], and whose mutations, if it has
/// any, start at a [`Till`].
fn shop(mutations: bool) -> KernelMap {
    let text = if mutations { "type Query { open: Int } type Mutation { close: Int }" } else { "type Query { open: Int }" };
    let schema: Arc<Schema> = Arc::new(text.parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    let query = schema.query_type();
    map.rows::<Shop>(query.id()).pure(query.field("open").unwrap().id(), Nothing::<Shop>(Default::default()));
    if let Some(mutation) = schema.root(OperationType::Mutation) {
        map.rows::<Till>(mutation.id()).pure(mutation.field("close").unwrap().id(), Nothing::<Till>(Default::default()));
    }
    map.build().unwrap_or_else(|errors| panic!("{errors}"))
}

#[track_caller]
fn not_built(builder: ServiceBuilder) -> Vec<String> {
    let errors = builder.build().expect_err("the service is not right");
    assert!(errors.iter().all(|error| error.location().is_none()), "there is no document to point into: {errors}");
    errors.iter().map(|error| error.message().to_owned()).collect()
}

#[test]
fn a_service_with_the_right_objects_is_built() {
    let service = Service::builder(shop(true)).query(Shop).mutation(Till).build().unwrap();
    assert!(service.schema().root(OperationType::Mutation).is_some());
    assert!(Arc::ptr_eq(service.schema(), service.kernels().schema()));
    assert!(format!("{service:?}").starts_with("Service"));
    for (document, answer) in [("{ open }", r#"{"data":{"open":null}}"#), ("mutation { close }", r#"{"data":{"close":null}}"#)] {
        assert_eq!(written(&block_on(service.execute(document, None, None, Request::default()))), answer);
    }
    let service = Service::builder(shop(false)).query(Shop).build().unwrap();
    assert_eq!(written(&block_on(service.execute("{ open }", None, None, Request::default()))), r#"{"data":{"open":null}}"#);
}

/// The object that is given last is the one that counts.
#[test]
fn an_object_that_is_given_again() {
    assert!(Service::builder(shop(false)).query(Till).query(Shop).build().is_ok());
    assert_eq!(not_built(Service::builder(shop(false)).query(Shop).query(Till)).len(), 1);
}

#[test]
fn a_service_with_the_wrong_objects_is_not_built() {
    let no_query = "the service is given no object for a query to start at, and its schema has the query type `Query`";
    let no_mutation = "the service is given no object for a mutation to start at, and its schema has the mutation type `Mutation`";
    let no_type = "the service is given an object for a mutation to start at, and its schema has no mutation type";
    let (shop_name, till_name) = (type_name::<Shop>(), type_name::<Till>());
    let other_query = format!("the object that a query starts at is of type `{till_name}`, and `Query` has rows of type `{shop_name}`");
    let other_mutation = format!("the object that a mutation starts at is of type `{shop_name}`, and `Mutation` has rows of type `{till_name}`");

    // One at a time.
    assert_eq!(not_built(Service::builder(shop(false))), [no_query]);
    assert_eq!(not_built(Service::builder(shop(false)).query(Till)), [&*other_query]);
    assert_eq!(not_built(Service::builder(shop(false)).query(Shop).mutation(Till)), [no_type]);
    assert_eq!(not_built(Service::builder(shop(true)).query(Shop)), [no_mutation]);
    assert_eq!(not_built(Service::builder(shop(true)).query(Shop).mutation(Shop)), [&*other_mutation]);
    assert_eq!(not_built(Service::builder(shop(true)).mutation(Till)), [no_query]);

    // And together.
    assert_eq!(not_built(Service::builder(shop(true))), [no_query, no_mutation]);
    assert_eq!(not_built(Service::builder(shop(true)).query(Till).mutation(Shop)), [&*other_query, &*other_mutation]);
    assert_eq!(not_built(Service::builder(shop(true)).query(Till)), [&*other_query, no_mutation]);
    assert_eq!(not_built(Service::builder(shop(true)).mutation(Shop)), [no_query, &*other_mutation]);
    assert_eq!(not_built(Service::builder(shop(false)).mutation(Till)), [no_query, no_type]);
    assert_eq!(not_built(Service::builder(shop(false)).query(Till).mutation(Till)), [&*other_query, no_type]);
}

/// A reference to an object is an object of another type.
#[test]
fn a_reference_is_not_the_object() {
    static SHOP: Shop = Shop;
    let name = type_name::<Shop>();
    assert_eq!(not_built(Service::builder(shop(false)).query(&SHOP)), [format!("the object that a query starts at is of type `&{name}`, and `Query` has rows of type `{name}`")]);
}

// ---- Answers ----------------------------------------------------------------------------

#[test]
fn an_operation_starts_at_the_object_of_its_kind() {
    let kit = Kit::new();
    assert_eq!(kit.json("{ seat }", None), r#"{"data":{"seat":"the query's"}}"#);
    assert_eq!(kit.calls.take(), ["Query.seat"]);
    assert_eq!(kit.json("query { deep { seat } }", None), r#"{"data":{"deep":{"seat":"the query's"}}}"#);
    kit.calls.take();
    assert_eq!(kit.json("mutation { seat }", None), r#"{"data":{"seat":"the mutation's"}}"#);
    assert_eq!(kit.calls.take(), ["Mutation.seat"]);
}

/// The root fields of a mutation run one after another, each to its end. Those of a query
/// that wait do so together.
#[test]
fn a_mutation_runs_its_fields_in_turn() {
    let kit = Kit::new();
    let fields = r#"{ a: wait(name: "a", turns: 5) b: wait(name: "b", turns: 1) c: wait(name: "c", turns: 0) }"#;
    let data = r#"{"data":{"a":"a","b":"b","c":"c"}}"#;
    assert_eq!(kit.json(&format!("mutation {fields}"), None), data);
    assert_eq!(kit.calls.take(), ["start a", "end a", "start b", "end b", "start c", "end c"]);

    assert_eq!(kit.json(fields, None), data);
    let calls = kit.calls.take();
    let at = |call: &str| calls.iter().position(|there| there == call).unwrap();
    assert!(at("start b") < at("end a") && at("end b") < at("end a"), "{calls:?}");
}

#[test]
fn variables_are_nothing_null_or_an_object() {
    let kit = Kit::new();
    let text = r#"query ($name: String = "you", $more: Boolean = false) { hello(name: $name) user(id: 1) @include(if: $more) { name } }"#;
    for none in [None, Some("null"), Some("{}"), Some(" \n{ }\t")] {
        assert_eq!(kit.json(text, none), r#"{"data":{"hello":"hello, you"}}"#, "{none:?}");
    }
    assert_eq!(kit.json(text, Some(r#"{"name": "Zo\u00eb", "more": true}"#)), r#"{"data":{"hello":"hello, Zoë","user":{"name":"ada"}}}"#);
    // The same plan serves both, and one that the operation does not define is passed over.
    assert_eq!(kit.json(text, Some(r#"{"other": [1], "name": "me"}"#)), r#"{"data":{"hello":"hello, me"}}"#);
}

#[test]
fn the_operation_is_the_one_that_is_named() {
    let kit = Kit::new();
    let several = "query A { hello } query B { seat } mutation C { seat }";
    let reply = |document, name| written(&kit.execute(document, name, None));
    assert_eq!(reply(several, Some("A")), r#"{"data":{"hello":"hello, world"}}"#);
    assert_eq!(reply(several, Some("B")), r#"{"data":{"seat":"the query's"}}"#);
    assert_eq!(reply(several, Some("C")), r#"{"data":{"seat":"the mutation's"}}"#);
    // One operation is that one, whether or not it has a name and the request gives it.
    assert_eq!(reply("query A { hello }", Some("A")), r#"{"data":{"hello":"hello, world"}}"#);
    assert_eq!(reply("query A { hello }", None), r#"{"data":{"hello":"hello, world"}}"#);
}

#[test]
fn a_schema_answers_for_itself() {
    let kit = Kit::new();
    let text = r#"{ __typename __schema { mutationType { name } } __type(name: "User") { kind fields { name } } seat }"#;
    let fields = r#"[{"name":"id"},{"name":"name"},{"name":"mail"},{"name":"age"},{"name":"friends"}]"#;
    let data = format!(r#"{{"data":{{"__typename":"Query","__schema":{{"mutationType":{{"name":"Mutation"}}}},"__type":{{"kind":"OBJECT","fields":{fields}}},"seat":"the query's"}}}}"#);
    assert_eq!(kit.json(text, None), data);
    assert_eq!(kit.json("mutation { __typename }", None), r#"{"data":{"__typename":"Mutation"}}"#);
}

/// What is said of the request reaches the engine: its context, its budget and what stops it.
#[test]
fn a_request_is_run_as_it_says() {
    let kit = Kit::new();
    let context = Context::new();
    let run = |document: &str, request| {
        let reply = block_on(kit.service.execute(document, None, None, request));
        written(&reply);
        let Reply::Answered(response) = reply else { panic!("this is refused: {reply:?}") };
        (String::from_utf8(response.data).unwrap(), response.cut, response.errors.len())
    };
    let (document, request) = (r#"{ seat wait(name: "a", turns: 9) }"#, || Request::new(&context));
    assert_eq!(run(document, request()), (r#"{"seat":"the query's","wait":"a"}"#.to_owned(), None, 0));
    let stop = Stop::new();
    stop.now();
    assert_eq!(run(document, request().stop(&stop)), (r#"{"seat":"the query's","wait":null}"#.to_owned(), Some(Cut::Stop), 1));
    let budget = Points { bytes: 10, ..Points::UNLIMITED };
    assert_eq!(run(document, request().budget(budget)), ("null".to_owned(), Some(Cut::Bytes), 1));
}

/// A request is read before its future is there, so nothing of it has to live as long.
#[test]
fn a_future_needs_nothing_of_the_request() {
    let kit = Kit::new();
    let texts = ["query A($name: String) { hello(name: $name) }", "A", r#"{"name": "you"}"#].map(str::to_owned);
    let answer = kit.service.execute(&texts[0], Some(&texts[1]), Some(&texts[2]), Request::default());
    let plan = kit.service.prepare(&texts[0], Some(&texts[1])).unwrap();
    let again = kit.service.run(plan, Some(&texts[2]), Request::default());
    drop(texts);
    for reply in [block_on(answer), block_on(again)] {
        assert_eq!(written(&reply), r#"{"data":{"hello":"hello, you"}}"#);
    }
}

#[test]
fn a_service_is_shared_and_its_futures_are_sent() {
    fn shared<T: Send + Sync + 'static>(_: &T) {}
    fn sent<T: Future + Send>(_: &T) {}
    let kit = Kit::new();
    shared(&kit.service);
    sent(&kit.service.execute("{ seat }", None, None, Request::default()));
    let plan = kit.plan("{ seat }");
    sent(&kit.service.run(plan, None, Request::default()));
}

// ---- Kernels in boxes --------------------------------------------------------------------

/// A kernel that is given in a box answers as the same one given by itself does, and is not
/// called where an argument could not be made.
#[test]
fn a_kernel_in_a_box_is_the_same_kernel() {
    let (plain, boxed) = (Kit::new(), Kit::boxed());
    let guarded = r#"query ($text: String = "x") { fail(with: $text) wait(name: $text, turns: 1) }"#;
    for (text, variables, calls) in [
        ("{ seat users { name mail friends { id } } fails(times: 2) }", None, 15),
        (r#"mutation { a: wait(name: "a", turns: 3) b: wait(name: "b", turns: 0) seat }"#, None, 5),
        (guarded, None, 3),
        (guarded, Some(r#"{"text": null}"#), 0),
    ] {
        let answer = plain.json(text, variables);
        let called = plain.calls.take();
        assert_eq!(called.len(), calls, "{text}: {called:?}");
        assert_eq!((boxed.json(text, variables), boxed.calls.take()), (answer, called), "{text}");
    }
    let answer = boxed.json(guarded, Some(r#"{"text": null}"#));
    for (argument, path) in [("with", "fail"), ("name", "wait")] {
        assert!(answer.contains(&format!("argument `{argument}`")) && answer.contains(&format!(r#""path":["{path}"]"#)), "{answer}");
    }
}

/// What a kernel says of itself is asked through the box.
#[test]
fn a_kernel_in_a_box_is_checked() {
    let schema: Arc<Schema> = Arc::new("type Query { open: Int }".parse().unwrap());
    let open = schema.query_type().field("open").unwrap().id();
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Shop>(schema.query_type().id()).kernel(open, Kernel::Pure(Box::new(Nothing::<Till>(Default::default()))));
    let errors = map.build().err().expect("the kernel reads other rows");
    assert_eq!(errors.len(), 1, "{errors}");
    assert!(errors[0].message().starts_with("the kernel of field `Query.open` reads rows of type `"), "{errors}");
}

// ---- Refusals ---------------------------------------------------------------------------
//
// `Kit::refused` checks for each that nothing ran, that the response has the errors with their
// places and no `data`, and that `prepare`, or `run` for the variables, refuses the same.

#[test]
fn a_document_that_cannot_be_read() {
    let kit = Kit::new();
    let refused = |text: &str| kit.refused(text, None, None);
    assert_eq!(refused("{ seat\n  user(id: 1 { name }"), (Step::Syntax, vec!["expected an argument, found `{`, at line 2, column 14".to_owned()]));
    for text in ["", " # nothing\n", "{", "{ seat } }", "query A", "{ hello(name: \"a) }", "\u{0}", "é"] {
        let (step, errors) = refused(text);
        assert_eq!((step, errors.len()), (Step::Syntax, 1), "{text:?}: {errors:?}");
        assert!(errors[0].contains(", at line "), "{text:?}: {errors:?}");
    }
}

#[test]
fn a_document_that_is_not_right_for_the_schema() {
    let kit = Kit::new();
    let text = "query A($id: ID!) {\n  nothing\n  user { nam }\n  seat { x }\n}\nfragment F on User { id }";
    let errors = [
        "type `User` has no field `nam`, at line 3, column 10",
        "field `Query.user` needs its argument `id`, at line 3, column 3",
        "type `Query` has no field `nothing`, at line 2, column 3",
    ];
    let (step, said) = kit.refused(text, None, None);
    assert_eq!(step, Step::Validation);
    for error in errors {
        assert!(said.iter().any(|said| said == error), "{error} is not among {said:#?}");
    }
    // Also the selection of a leaf, the variable that is not used and the fragment that is not.
    assert_eq!(said.len(), 6, "{said:#?}");
}

#[test]
fn an_operation_that_is_not_there() {
    let kit = Kit::new();
    let several = "query A { hello } query B { seat }";
    let refusal = |message: &str| (Step::Operation, vec![message.to_owned()]);
    assert_eq!(kit.refused(several, None, None), refusal("the document has several operations: the request has to name one"));
    assert_eq!(kit.refused(several, Some("C"), None), refusal("the document has no operation named `C`"));
    assert_eq!(kit.refused(several, Some("a"), None), refusal("the document has no operation named `a`"));
    assert_eq!(kit.refused(several, Some(""), None), refusal("the document has no operation named ``"));
    assert_eq!(kit.refused("{ seat }", Some("A"), None), refusal("the document has no operation named `A`"));
    // A fragment is not an operation.
    assert_eq!(kit.refused("query A { ...F } fragment F on Query { seat }", Some("F"), None), refusal("the document has no operation named `F`"));
}

#[test]
fn variables_that_are_wrong() {
    let kit = Kit::new();
    let text = "query (\n  $id: ID!\n  $first: Int\n  $name: String\n) { user(id: $id) { id } users(first: $first) { id } hello(name: $name) }";
    let refused = |variables| kit.refused(text, None, variables);

    // Every one that is wrong is said, of where it is defined.
    let (step, errors) = refused(Some(r#"{"first": "x", "name": 1}"#));
    assert_eq!(step, Step::Variables);
    assert_eq!(
        errors,
        [
            "variable `$id` of type `ID!` is given no value, at line 2, column 3",
            "variable `$first`: `\"x\"` is not a value of `Int`: a string is not a value of `Int`, at line 3, column 3",
            "variable `$name`: `1` is not a value of `String`: an integer is not a value of `String`, at line 4, column 3",
        ]
    );
    // Nothing at all is given as null is.
    for none in [None, Some("null"), Some("{}")] {
        assert_eq!(refused(none), (Step::Variables, vec![errors[0].clone()]), "{none:?}");
    }
    for not_an_object in ["[]", "1", "\"id\"", "true", "[{\"id\": 1}]"] {
        assert_eq!(refused(Some(not_an_object)), (Step::Variables, vec!["the variables of a request are a JSON object".to_owned()]), "{not_an_object}");
    }
    for not_json in ["", "{", "{id: 1}", "{\"id\": 1} {}", "{'id': 1}", "undefined"] {
        let (step, errors) = refused(Some(not_json));
        assert_eq!((step, errors.len()), (Step::Variables, 1), "{not_json}");
        assert!(errors[0].starts_with("the variables of the request are not JSON: "), "{not_json}: {errors:?}");
    }
    // An operation that defines no variables is refused for a text that is not JSON as well.
    assert_eq!(kit.refused("{ seat }", None, Some("{")).0, Step::Variables);
}

#[test]
fn what_is_not_planned() {
    let kit = Kit::without_introspection();
    assert_eq!(
        kit.refused("{ seat\n __schema { __typename } }", None, None),
        (Step::Planning, vec!["field `__schema` is not answered: this schema does not answer for itself, at line 2, column 2".to_owned()])
    );
    assert_eq!(kit.json("{ __typename }", None), r#"{"data":{"__typename":"Query"}}"#);
}

/// A subscription is planned, and has no one answer that `execute` and `run` could give. It is
/// refused at the field that it subscribes to, once its variables are read.
#[test]
fn a_subscription_is_not_executed() {
    let kit = Kit::new();
    let refusal = |place: &str| (Step::Operation, vec![format!("a subscription is answered once for each event: it is started with `subscribe`, and not executed, at {place}")]);
    assert_eq!(kit.refused("subscription { ticks }", None, None), refusal("line 1, column 16"));
    assert_eq!(kit.refused("subscription {\n  ...F\n}\nfragment F on Subscription {\n  often: ticks\n}", None, None), refusal("line 5, column 3"));
    // The name says which operation it is, and a query beside it is executed.
    let both = "query Q { seat } subscription S { ticks }";
    assert_eq!(kit.refused(both, Some("S"), None), refusal("line 1, column 35"));
    assert_eq!(written(&kit.execute(both, Some("Q"), None)), r#"{"data":{"seat":"the query's"}}"#);
}

/// Where several things are wrong, the request is refused at the first step that finds one.
#[test]
fn the_first_step_that_refuses() {
    let kit = Kit::new();
    for (text, name, step) in [
        ("{ nothing ", Some("A"), Step::Syntax),
        ("{ nothing }", Some("A"), Step::Validation),
        ("subscription S { ticks }", Some("A"), Step::Operation),
        ("subscription S { ticks }", Some("S"), Step::Variables),
        ("query A { seat }", Some("A"), Step::Variables),
    ] {
        assert_eq!(kit.refused(text, name, Some("[")).0, step, "{text}");
    }
    assert_eq!(Kit::without_introspection().refused("{ __schema { __typename } }", None, Some("[")).0, Step::Planning);
}

/// A document is refused the same way each time it comes.
#[test]
fn a_refusal_is_the_same_again() {
    let kit = Kit::new();
    for (text, variables) in [
        ("{ seat", None),
        ("{ nothing nowhere }", None),
        ("query A { seat } query B { seat }", None),
        ("subscription { ticks }", None),
        ("query ($id: ID!) { user(id: $id) { id } }", Some("{}")),
    ] {
        let first = kit.refused(text, None, variables);
        for _ in 0..3 {
            assert_eq!(kit.refused(text, None, variables), first);
        }
    }
    assert_eq!(kit.json("query ($id: ID!) { user(id: $id) { id } }", Some(r#"{"id": 2}"#)), r#"{"data":{"user":{"id":"2"}}}"#);
}

// ---- The response as JSON ---------------------------------------------------------------

#[test]
fn the_bytes_of_an_answer() {
    let kit = Kit::new();
    for (text, response) in [
        ("{ b: seat a: hello }", r#"{"data":{"b":"the query's","a":"hello, world"}}"#),
        ("{ user(id: 9) { name } }", r#"{"data":{"user":null}}"#),
        // A field that may be null is, and the rest is there.
        ("{ seat fail(with: \"no\") }", r#"{"errors":[{"message":"no","locations":[{"line":1,"column":8}],"path":["fail"]}],"data":{"seat":"the query's","fail":null}}"#),
        // Several errors, in the order of the response, by the keys of the response.
        (
            "{ x: fail(with: \"one\") all: users { name m: mail age } }",
            r#"{"errors":[{"message":"one","locations":[{"line":1,"column":3}],"path":["x"]},{"message":"bob has no mail","locations":[{"line":1,"column":42}],"path":["all",1,"m"]},{"message":"bob does not say","locations":[{"line":1,"column":50}],"path":["all",1,"age"]}],"data":{"x":null,"all":[{"name":"ada","m":"ada@example.com","age":31},null,{"name":"cy","m":"cy@example.com","age":33}]}}"#,
        ),
        (
            "{ user(id: 1) { friends { friends { mail } } } fails(times: 2) }",
            r#"{"errors":[{"message":"failure 0","locations":[{"line":1,"column":48}],"path":["fails",0]},{"message":"failure 1","locations":[{"line":1,"column":48}],"path":["fails",1]}],"data":{"user":{"friends":[{"friends":[{"mail":"ada@example.com"}]},{"friends":[]}]},"fails":[null,null]}}"#,
        ),
        // Where the root cannot do without the field there is no data, which is still said.
        ("{ must(with: \"no\") }", r#"{"errors":[{"message":"no","locations":[{"line":1,"column":3}],"path":["must"]}],"data":null}"#),
        ("mutation { must(with: \"no\") }", r#"{"errors":[{"message":"no","locations":[{"line":1,"column":12}],"path":["must"]}],"data":null}"#),
        ("{ deep { must(with: \"no\") } }", r#"{"errors":[{"message":"no","locations":[{"line":1,"column":10}],"path":["deep","must"]}],"data":{"deep":null}}"#),
    ] {
        assert_eq!(kit.json(text, None), response, "{text}");
        assert_eq!(format!("{:?}", kit.execute(text, None, None)), response, "a reply prints as its JSON");
    }
}

#[test]
fn the_bytes_of_a_refusal() {
    let kit = Kit::new();
    for (text, name, variables, response) in [
        ("{ seat", None, None, r#"{"errors":[{"message":"expected a field, `...` or `}`, found the end of the document","locations":[{"line":1,"column":7}]}]}"#),
        ("{ one\r\n  \"é\" two }", None, None, r#"{"errors":[{"message":"expected a field, `...` or `}`, found a string","locations":[{"line":2,"column":3}]}]}"#),
        (
            "{ one\r\n  # é\r  two }",
            None,
            None,
            r#"{"errors":[{"message":"type `Query` has no field `one`","locations":[{"line":1,"column":3}]},{"message":"type `Query` has no field `two`","locations":[{"line":3,"column":3}]}]}"#,
        ),
        // What is not about a place in the document has none.
        ("{ seat }", Some("A\"\\"), None, r#"{"errors":[{"message":"the document has no operation named `A\"\\`"}]}"#),
        ("{ seat }", None, Some("[]"), r#"{"errors":[{"message":"the variables of a request are a JSON object"}]}"#),
        (
            "query ($a: Int! $b: Int!) { x: users(first: $a) { id } y: users(first: $b) { id } }",
            None,
            Some("{\"a\": \"\\u0001\\n\"}"),
            r#"{"errors":[{"message":"variable `$a`: `\"\\u0001\\n\"` is not a value of `Int!`: a string is not a value of `Int`","locations":[{"line":1,"column":8}]},{"message":"variable `$b` of type `Int!` is given no value","locations":[{"line":1,"column":17}]}]}"#,
        ),
    ] {
        assert_eq!(written(&kit.execute(text, name, variables)), response, "{text}");
        kit.refused(text, name, variables);
    }
}

/// Any text in a message reads back from the JSON as it was. `written` compares them.
#[test]
fn messages_with_any_characters() {
    let kit = Kit::new();
    let text = "query ($with: String!) { fail(with: $with) }";
    let every_control: String = (0..0x20).map(char::from).collect();
    let messages = ["\"", "\\", "\\\"", "\\n", "/", "a \"quoted\" \\ one", "\r\n\t", &every_control, "\u{7f}\u{80}\u{2028}\u{2029}", "é 字 😀", "</script>", "{\"data\":null}"];
    for message in messages {
        let mut variables = b"{\"with\":".to_vec();
        manifold_engine::json::write_json_str(&mut variables, message);
        variables.push(b'}');
        let reply = kit.execute(text, None, Some(std::str::from_utf8(&variables).unwrap()));
        written(&reply);
        let Reply::Answered(response) = reply else { panic!("{message:?} is refused: {reply:?}") };
        assert_eq!(response.errors[0].message, message);

        // The same in the message of a refusal: the name of an operation is quoted in it.
        let errors = kit.refused("{ seat }", Some(message), None).1;
        assert_eq!(errors, [format!("the document has no operation named `{message}`")]);
    }
}

/// Errors beyond the request's budget for them are counted in an entry of their own.
#[test]
fn errors_that_are_not_listed() {
    let kit = Kit::new();
    let reply = |errors: usize| {
        let budget = Points { errors, ..Points::UNLIMITED };
        written(&block_on(kit.service.execute("{ fails(times: 4) }", None, None, Request::default().budget(budget))))
    };
    let data = r#""data":{"fails":[null,null,null,null]}"#;
    let entry = |number: usize| format!(r#"{{"message":"failure {number}","locations":[{{"line":1,"column":3}}],"path":["fails",{number}]}}"#);
    let all = [0, 1, 2, 3].map(entry).join(",");
    assert_eq!(reply(5), format!(r#"{{"errors":[{all}],{data}}}"#));
    assert_eq!(reply(4), format!(r#"{{"errors":[{all}],{data}}}"#));
    assert_eq!(reply(2), format!(r#"{{"errors":[{},{},{{"message":"2 more errors are not listed"}}],{data}}}"#, entry(0), entry(1)));
    assert_eq!(reply(0), format!(r#"{{"errors":[{{"message":"4 more errors are not listed"}}],{data}}}"#));
    assert_eq!(reply(3), format!(r#"{{"errors":[{},{},{},{{"message":"1 more error is not listed"}}],{data}}}"#, entry(0), entry(1), entry(2)));
}

/// An error of the response as a whole is at no place in it, and has no path.
#[test]
fn a_response_that_is_too_large() {
    let kit = Kit::new();
    let budget = Points { bytes: 10, ..Points::UNLIMITED };
    let reply = block_on(kit.service.execute("{ hello seat }", None, None, Request::default().budget(budget)));
    assert_eq!(written(&reply), r#"{"errors":[{"message":"the response is larger than its budget of 10 bytes"}],"data":null}"#);
}

#[test]
fn a_response_is_written_after_what_is_there() {
    let kit = Kit::new();
    for text in ["{ seat }", "{ fail(with: \"no\") }", "{ seat"] {
        let reply = kit.execute(text, None, None);
        let mut out = b"before".to_vec();
        reply.write_json(&mut out);
        reply.write_json(&mut out);
        let once = reply.to_json();
        assert_eq!(out, [b"before", &once[..], &once[..]].concat());
    }
}

// ---- Preparing and running --------------------------------------------------------------

#[test]
fn preparing_and_running_is_executing() {
    let kit = Kit::new();
    let text = "query A($id: ID!) { user(id: $id) { name mail } } mutation B { seat must(with: \"no\") } query C { __typename }";
    for (name, variables) in [("A", Some(r#"{"id": 2}"#)), ("A", Some(r#"{"id": 1}"#)), ("A", Some("{}")), ("A", Some("{")), ("A", None), ("B", None), ("C", Some("{}"))] {
        let executed = written(&kit.execute(text, Some(name), variables));
        let calls = kit.calls.take();
        let plan = kit.service.prepare(text, Some(name)).unwrap();
        assert_eq!(written(&block_on(kit.service.run(plan, variables, Request::default()))), executed, "{name} with {variables:?}");
        assert_eq!(kit.calls.take(), calls);
    }
}

#[test]
fn a_plan_says_what_it_does_before_it_runs() {
    let kit = Kit::new();
    let text = "query A($id: ID!) { user(id: $id) { name } } mutation B { seat }";
    let [query, mutation] = ["A", "B"].map(|name| kit.service.prepare(text, Some(name)).unwrap());
    assert_eq!(query.operation_type(), OperationType::Query);
    assert_eq!(query.variables().iter().map(|variable| variable.name()).collect::<Vec<_>>(), ["id"]);
    assert_eq!(mutation.operation_type(), OperationType::Mutation);
    assert_eq!(kit.calls.take(), [""; 0]);
}

// ---- The cache --------------------------------------------------------------------------

/// A plan is kept if something holds it when the test has let go of it. Looking does not use
/// it.
fn plan(kit: &Kit, text: &str) -> Weak<OperationPlan> {
    Arc::downgrade(&kit.plan(text))
}

fn kept(plans: &[Weak<OperationPlan>]) -> Vec<bool> {
    plans.iter().map(|plan| plan.strong_count() > 0).collect()
}

#[test]
fn a_document_that_comes_again_has_its_plan() {
    let kit = Kit::new();
    let text = "query A { seat hello }";
    let first = kit.service.prepare(text, None).unwrap();
    kit.execute(text, None, None);
    assert!(Arc::ptr_eq(&first, &kit.service.prepare(text, None).unwrap()));

    // Another text is another document, whatever it says.
    for other in ["query A { seat  hello }", "query A { seat hello } ", "query B { seat hello }", "query A { hello seat }"] {
        assert!(!Arc::ptr_eq(&first, &kit.service.prepare(other, None).unwrap()), "{other}");
    }
    assert!(Arc::ptr_eq(&first, &kit.service.prepare(text, None).unwrap()));
}

#[test]
fn each_operation_of_a_document_has_its_plan() {
    let kit = Kit::new();
    let text = "query A { seat } query B { hello } mutation C { seat }";
    let plans = || ["A", "B", "C"].map(|name| kit.service.prepare(text, Some(name)).unwrap());
    let (first, second) = (plans(), plans());
    for (at, plan) in first.iter().enumerate() {
        for (other, again) in second.iter().enumerate() {
            assert_eq!(Arc::ptr_eq(plan, again), at == other);
        }
    }
    // A name that is not there is refused, also when others of the document are kept.
    assert_eq!(kit.refused(text, Some("D"), None).0, Step::Operation);
    assert_eq!(kit.refused(text, None, None).0, Step::Operation);
    for (name, answer) in [("B", r#"{"data":{"hello":"hello, world"}}"#), ("C", r#"{"data":{"seat":"the mutation's"}}"#), ("A", r#"{"data":{"seat":"the query's"}}"#)] {
        assert_eq!(written(&kit.execute(text, Some(name), None)), answer);
    }
}

#[test]
fn the_plan_used_longest_ago_goes_first() {
    let kit = Kit::with(|builder| builder.cache(2, 64 << 20));
    let [a, b] = ["{ a: seat }", "{ b: seat }"].map(|text| plan(&kit, text));
    assert_eq!(kept(&[a.clone(), b.clone()]), [true, true]);
    let c = plan(&kit, "{ c: seat }");
    assert_eq!(kept(&[a, b.clone(), c.clone()]), [false, true, true]);
    // Using the older of two keeps it, and the other goes.
    assert!(b.ptr_eq(&plan(&kit, "{ b: seat }")));
    let d = plan(&kit, "{ d: seat }");
    assert_eq!(kept(&[b.clone(), c, d.clone()]), [true, false, true]);
    // Executing uses it as well.
    kit.execute("{ b: seat }", None, None);
    let e = plan(&kit, "{ e: seat }");
    assert_eq!(kept(&[b, d, e]), [true, false, true]);
}

/// The plans of one document go one at a time, as those of several do.
#[test]
fn plans_of_one_document_go_by_their_use() {
    let kit = Kit::with(|builder| builder.cache(2, 64 << 20));
    let text = "query A { seat } query B { seat } query C { seat }";
    let plan = |name| Arc::downgrade(&kit.service.prepare(text, Some(name)).unwrap());
    let (a, b) = (plan("A"), plan("B"));
    assert!(a.ptr_eq(&plan("A")));
    let c = plan("C");
    assert_eq!(kept(&[a, b, c]), [true, false, true]);
}

/// The room stays the same however many plans come and go.
#[test]
fn the_number_of_plans_is_bound() {
    let kit = Kit::with(|builder| builder.cache(5, 64 << 20));
    let mut plans = Vec::new();
    for number in 0..40 {
        plans.push(plan(&kit, &format!("{{ a{number}: seat }}")));
        let last: Vec<bool> = (0..=number).map(|at| at + 5 > number).collect();
        assert_eq!(kept(&plans), last);
    }
}

/// The least weight that a cache has to have room for to keep the plan of `text`. A plan that
/// weighs more than an eighth of that is not kept, so this is eight times what it weighs.
fn room_for(text: &str) -> usize {
    let keeps = |weight: usize| kept(&[plan(&Kit::with(|builder| builder.cache(100, weight)), text)]) == [true];
    let (mut too_little, mut enough) = (0, 64 << 20);
    assert!(keeps(enough) && !keeps(too_little));
    while enough - too_little > 1 {
        let middle = (too_little + enough) / 2;
        if keeps(middle) { enough = middle } else { too_little = middle }
    }
    enough
}

#[test]
fn a_plan_weighs_its_text_and_its_work() {
    let room = room_for("{ seat }");
    assert_eq!(room % 8, 0);
    assert!(room > 8 * "{ seat }".len());
    // The same plan with a hundred bytes more of text.
    assert!(room_for(&format!("{{ seat }}{}", " ".repeat(100))) >= room + 800);
    // The same length of text, and more to plan.
    assert!(room_for("{ seat seat seat seat }") > room_for("{ seat                }"));
}

/// Eight plans of an eighth of the room each fill it. After that each that comes puts out one.
#[test]
fn the_weight_of_plans_is_bound() {
    let text = |number: usize| format!("{{ a{number:02}: seat }}");
    let room = room_for(&text(0));
    let kit = Kit::with(|builder| builder.cache(100, room));
    let mut plans = Vec::new();
    for number in 0..40 {
        plans.push(plan(&kit, &text(number)));
        let last: Vec<bool> = (0..=number).map(|at| at + 8 > number).collect();
        assert_eq!(kept(&plans), last);
    }
}

/// One that is heavier than others puts out as many as it takes.
#[test]
fn a_heavy_plan_puts_out_several() {
    let light = |number: usize| format!("{{ a{number}: seat }}");
    let heavy = format!("{{ b: seat {} }}", "seat ".repeat(20));
    let (light_weighs, heavy_weighs) = (room_for(&light(0)) / 8, room_for(&heavy) / 8);
    let kit = Kit::with(|builder| builder.cache(100, 8 * heavy_weighs));
    let fit = 8 * heavy_weighs / light_weighs;
    // Those whose number has one digit weigh the same.
    let used: Vec<String> =
        (0..fit).map(|number| format!("{{ {}: seat }}", char::from(b'A' + (number / 26) as u8).to_string() + &char::from(b'a' + (number % 26) as u8).to_string())).collect();
    assert!((9..26 * 26).contains(&fit) && used.iter().all(|text| text.len() == light(0).len()));
    let mut plans: Vec<_> = used.iter().map(|text| plan(&kit, text)).collect();
    assert_eq!(kept(&plans), vec![true; fit]);
    plans.push(plan(&kit, &heavy));
    let left = (8 * heavy_weighs - heavy_weighs) / light_weighs;
    let expected: Vec<bool> = (0..=fit).map(|at| at >= fit - left).collect();
    assert_eq!(kept(&plans), expected);
}

#[test]
fn a_plan_that_would_take_much_of_the_room_is_not_kept() {
    let heavy = format!("{{ {} }}", "seat ".repeat(20));
    let room = room_for(&heavy);
    let kit = Kit::with(|builder| builder.cache(100, room - 1));
    let light = plan(&kit, "{ seat }");
    assert_eq!(kept(&[light.clone(), plan(&kit, &heavy), light]), [true, false, true]);
    for _ in 0..2 {
        assert_eq!(kit.json(&heavy, None), r#"{"data":{"seat":"the query's"}}"#);
    }
}

#[test]
fn a_cache_without_room_keeps_nothing() {
    for (plans, weight) in [(0, 64 << 20), (1_000, 0), (0, 0), (0, usize::MAX)] {
        let kit = Kit::with(|builder| builder.cache(plans, weight));
        assert_eq!(kept(&[plan(&kit, "{ seat }")]), [false]);
        for _ in 0..2 {
            assert_eq!(kit.json("{ seat }", None), r#"{"data":{"seat":"the query's"}}"#);
            assert_eq!(kit.refused("{ nothing }", None, None).0, Step::Validation);
        }
    }
    // One with room for anything keeps everything.
    let kit = Kit::with(|builder| builder.cache(usize::MAX, usize::MAX));
    let plans: Vec<_> = (0..50).map(|number| plan(&kit, &format!("{{ a{number}: seat }}"))).collect();
    assert_eq!(kept(&plans), [true; 50]);
}

#[test]
fn a_refused_document_takes_no_room() {
    let kit = Kit::with(|builder| builder.cache(2, 64 << 20).planning(Budget { work: 200, errors: 1 }));
    let plans = ["{ a: seat }", "query ($v: Int!) { users(first: $v) { id } }"].map(|text| plan(&kit, text));
    for number in 0..10 {
        kit.refused(&format!("{{ a{number}: "), None, None);
        kit.refused(&format!("{{ a{number}: nothing }}"), None, None);
        // It is too much to plan.
        assert_eq!(kit.refused(&format!("{{ a{number}: seat {} }}", "seat ".repeat(200)), None, None).0, Step::Planning);
        kit.refused("{ a: seat }", Some(&format!("A{number}")), None);
        // The document is right here, and only what the request brings to it is not.
        kit.refused("query ($v: Int!) { users(first: $v) { id } }", None, Some("{}"));
    }
    assert_eq!(kept(&plans), [true, true]);
}

// ---- What a plan weighs -----------------------------------------------------------------

/// A service for a schema whose fields all take lists, and one of which has a default of
/// `default` numbers.
fn lists(default: usize, more: impl FnOnce(ServiceBuilder) -> ServiceBuilder) -> Kit {
    let short: String = (0..40).map(|at| format!("s{at}: [Int] ")).collect();
    let schema = format!(
        "type Query {{ take(of: [Int], filters: [Filter]): Int default(of: [Int] = [{}]): Int short({short}): Int }}
        input Filter {{ a: [Int] = [{}] }}",
        ones(default),
        ones(20)
    );
    let schema: Arc<Schema> = Arc::new(schema.parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Shop>(schema.query_type().id());
    for field in schema.query_type().fields() {
        map.pure(field.id(), Nothing::<Shop>(Default::default()));
    }
    let service = more(Service::builder(map.build().unwrap()).query(Shop)).build().unwrap();
    Kit { service, calls: Calls::default() }
}

fn ones(length: usize) -> String {
    "1 ".repeat(length)
}

/// A constant list of so many numbers.
fn constant(length: usize) -> String {
    format!("{{ take(of: [{}]) }}", ones(length))
}

/// The same with a variable at its end.
fn with_a_variable(length: usize) -> String {
    format!("query ($v: Int) {{ take(of: [{}$v]) }}", ones(length))
}

/// Four times the values are four times the weight, wherever they are written: in the document
/// or as a default of the schema.
#[test]
fn a_plan_weighs_the_values_it_keeps() {
    let kit = lists(0, |builder| builder);
    let grows = |what: &str, weights: [usize; 3]| {
        let [short, long, longer] = weights;
        let growth = (longer - long) as f64 / (long - short) as f64;
        assert!(short < long && (3.9..4.1).contains(&growth), "{what} weighs {weights:?}");
    };
    // The second is 3,000 numbers more than the first, and the third 12,000 more than that.
    let lengths = [1_000, 4_000, 16_000];
    grows("a constant", lengths.map(|length| kit.plan(&constant(length)).weight()));
    grows("a list with a variable", lengths.map(|length| kit.plan(&with_a_variable(length)).weight()));
    grows("a default", lengths.map(|length| lists(length, |builder| builder).plan("{ default }").weight()));
    // A default is not kept where something else is given.
    assert!(lists(16_000, |builder| builder).plan("{ default(of: 1) }").weight() < 16_000);
}

/// What a plan has to take at the least: a field, a position and a key for each field that is
/// selected, and more for a number than the four bytes it is.
#[test]
fn a_plan_weighs_no_less_than_what_it_says() {
    let kit = Kit::new();
    let aliases = |n: usize| format!("{{ {} }}", (0..n).map(|at| format!("a{at}: seat ")).collect::<String>());
    for fields in [1, 100, 5_000] {
        let text = aliases(fields);
        let weight = kit.plan(&text).weight();
        assert!(weight >= 200 * fields && weight >= text.len(), "{fields} fields weigh {weight}");
    }
    let kit = lists(0, |builder| builder);
    for text in [constant(90_000), with_a_variable(90_000)] {
        let weight = kit.plan(&text).weight();
        // The value of one number is more than one word and its digits.
        assert!(weight >= 90_000 * 16 && weight >= text.len(), "{weight}");
    }
}

/// These are the document's to choose, and take many times what they weigh.
#[test]
fn a_plan_weighs_values_that_come_in_other_ways() {
    let kit = lists(0, |builder| builder);
    let weight = |text: &str| kit.plan(text).weight();
    let written = weight(&constant(20_000));
    // The default of a variable, which the plan keeps to make the variables of a request.
    let variable = weight(&format!("query ($v: [Int] = [{}]) {{ take(of: $v) }}", ones(20_000)));
    // Objects that are written empty, and that the defaults of their type fill in.
    let filled = weight(&format!("{{ take(filters: [{}]) }}", "{} ".repeat(1_000)));
    // Many values, each less than is counted.
    let short: String = (0..40).map(|at| format!("s{at}: [{}] ", ones(10))).collect();
    let short = weight(&format!("{{ {} }}", (0..50).map(|at| format!("f{at}: short({short}) ")).collect::<String>()));
    for (what, weighs) in [("a default of a variable", variable), ("defaults of an input type", filled), ("short values", short)] {
        assert!(weighs >= written / 2, "{what} weighs {weighs}, and as many numbers in one argument {written}");
    }
}

#[test]
fn a_plan_with_a_long_argument_takes_room() {
    for text in [constant(10_000), with_a_variable(10_000)] {
        let weight = lists(0, |builder| builder).plan(&text).weight() + text.len();
        for (room, keeps) in [(8 * weight - 1, false), (8 * weight, true), (16 * weight, true)] {
            let kit = lists(0, |builder| builder.cache(100, room));
            assert_eq!(kept(&[plan(&kit, &text), plan(&kit, "{ take }")]), [keeps, true], "in {room}, and it weighs {weight}");
        }
    }
}

/// Small documents but for one argument, or with a default that is not theirs: what is made of
/// it is work of planning.
#[test]
fn a_long_argument_is_work_to_plan() {
    let small = Budget { work: 100, ..Budget::UNLIMITED };
    for (default, text) in [(0, constant(10_000)), (0, with_a_variable(10_000)), (10_000, "{ default }".to_owned())] {
        let kit = lists(default, |builder| builder.planning(small));
        let (step, errors) = kit.refused(&text, None, None);
        assert_eq!((step, errors.len()), (Step::Planning, 1), "{errors:?}");
        assert!(errors[0].starts_with(PLANNING), "{errors:?}");
        assert!(kit.service.prepare(&constant(10), None).is_ok() && kit.service.prepare(&with_a_variable(10), None).is_ok());
    }
}

// ---- Bounds -----------------------------------------------------------------------------

const SEAT: &str = r#"{"data":{"seat":"the query's"}}"#;

/// `{ seat }` in a text of `bytes` bytes.
fn padded(bytes: usize) -> String {
    format!("{{ seat {}}}", " ".repeat(bytes - "{ seat }".len()))
}

/// `{ seat }` in a text of `tokens` tokens: a comment counts as one.
fn commented(tokens: usize) -> String {
    format!("{{ seat {}}}", "#\n".repeat(tokens - 3))
}

#[test]
fn the_length_of_a_document_is_bound() {
    let refusal = (Step::Syntax, vec!["the document is longer than its budget allows, at line 1, column 1".to_owned()]);
    let kit = Kit::new();
    assert_eq!(kit.json(&padded(1 << 20), None), SEAT);
    assert_eq!(kit.refused(&padded((1 << 20) + 1), None, None), refusal);

    let kit = Kit::with(|builder| builder.text(TextBudget { bytes: 20, ..TextBudget::UNLIMITED }));
    assert_eq!(kit.json(&padded(20), None), SEAT);
    assert_eq!(kit.refused(&padded(21), None, None), refusal);
    let kit = Kit::with(|builder| builder.text(TextBudget::UNLIMITED));
    assert_eq!(kit.json(&padded((1 << 20) + 1), None), SEAT);
}

#[test]
fn the_tokens_of_a_document_are_bound() {
    let refused = |kit: &Kit, tokens| {
        let (step, errors) = kit.refused(&commented(tokens), None, None);
        assert_eq!((step, errors.len()), (Step::Syntax, 1));
        assert!(errors[0].starts_with("the document has more tokens than its budget allows, at line "), "{errors:?}");
    };
    let kit = Kit::new();
    assert_eq!(kit.json(&commented(100_000), None), SEAT);
    refused(&kit, 100_001);

    let kit = Kit::with(|builder| builder.text(TextBudget { tokens: 10, ..TextBudget::UNLIMITED }));
    assert_eq!(kit.json(&commented(10), None), SEAT);
    refused(&kit, 11);
    let kit = Kit::with(|builder| builder.text(TextBudget::UNLIMITED));
    assert_eq!(kit.json(&commented(100_001), None), SEAT);
}

/// A fragment of many fields that is merged with others in many places, each time anew: `n`
/// places and `n` fields are about `4 * n * n` units of work to check.
fn much_to_check(n: usize) -> String {
    let places: String = (0..n).map(|at| format!("q{at}: deep {{ ...F x{at}: seat }} ")).collect();
    format!("{{ {places} }} fragment F on Query {{ {} }}", "seat ".repeat(n))
}

/// A fragment that is spread under many conditions, each of which is held against those before
/// it: little to check, and `n * n / 2` units of work to plan.
fn much_to_plan(n: usize) -> String {
    let variables: String = (0..n).map(|at| format!("$v{at}: Boolean = false ")).collect();
    let spreads: String = (0..n).map(|at| format!("...F @include(if: $v{at}) ")).collect();
    format!("query ({variables}) {{ {spreads} seat }} fragment F on Query {{ hello @skip(if: true) }}")
}

const CHECKING: &str = "the document asks for more work to check than its budget allows";
const PLANNING: &str = "the operation asks for more work to plan than its budget allows, at line 1, column ";

#[test]
fn the_work_of_checking_is_bound() {
    let limit = |work| Budget { work, ..Budget::UNLIMITED };
    // Planning has no bound here, so what is refused is refused for the work of checking.
    let kit = Kit::with(|builder| builder.planning(Budget::UNLIMITED));
    assert!(kit.service.prepare(&much_to_check(150), None).is_ok());
    assert_eq!(kit.refused(&much_to_check(170), None, None), (Step::Validation, vec![CHECKING.to_owned()]));

    let kit = Kit::with(|builder| builder.binding(limit(1_000)));
    assert_eq!(kit.json("{ seat }", None), SEAT);
    assert_eq!(kit.refused(&much_to_check(50), None, None), (Step::Validation, vec![CHECKING.to_owned()]));
    let kit = Kit::with(|builder| builder.binding(limit(200_000)).planning(Budget::UNLIMITED));
    assert!(kit.service.prepare(&much_to_check(170), None).is_ok());
}

#[test]
fn the_work_of_planning_is_bound() {
    let limit = |work| Budget { work, ..Budget::UNLIMITED };
    let refused = |kit: &Kit, n: usize| {
        let (step, errors) = kit.refused(&much_to_plan(n), None, None);
        assert_eq!((step, errors.len()), (Step::Planning, 1), "{errors:?}");
        assert!(errors[0].starts_with(PLANNING), "{errors:?}");
    };
    let kit = Kit::new();
    assert_eq!(kit.json(&much_to_plan(250), None), SEAT);
    refused(&kit, 350);

    let kit = Kit::with(|builder| builder.planning(limit(1_000)));
    assert_eq!(kit.json("{ seat }", None), SEAT);
    refused(&kit, 60);
    let kit = Kit::with(|builder| builder.planning(limit(100_000)));
    assert_eq!(kit.json(&much_to_plan(350), None), SEAT);
}

/// By default 100,000 units to check a document and 50,000 to plan it: at the size where that
/// is no longer enough, the default stops being enough as well.
#[test]
fn the_default_bounds_on_work() {
    let limit = |work| Budget { work, ..Budget::UNLIMITED };
    let given = Kit::with(|builder| builder.binding(limit(100_000)).planning(limit(50_000)).cache(0, 0));
    let default = Kit::with(|builder| builder.cache(0, 0));
    for (much, step) in [(much_to_check as fn(usize) -> String, Step::Validation), (much_to_plan, Step::Planning)] {
        let refused = |kit: &Kit, n: usize| kit.service.prepare(&much(n), None).err().map(|refusal| refusal.step);
        let (mut fits, mut does_not) = (100, 2_000);
        while does_not - fits > 1 {
            let middle = (fits + does_not) / 2;
            if refused(&given, middle).is_none() { fits = middle } else { does_not = middle }
        }
        assert_eq!([refused(&default, fits), refused(&default, does_not)], [None, Some(step)], "at {fits}");
    }
}

#[test]
fn the_errors_of_a_document_are_bound() {
    let text = format!("{{ {} }}", (0..150).map(|at| format!("x{at} ")).collect::<String>());
    let errors = |kit: &Kit| kit.refused(&text, None, None).1.len();
    assert_eq!(errors(&Kit::new()), 100);
    for (bound, reported) in [(3, 3), (1_000, 150), (0, 1)] {
        assert_eq!(errors(&Kit::with(|builder| builder.binding(Budget { errors: bound, ..Budget::UNLIMITED }))), reported);
    }
}

/// A thousand plans and 64 MiB. A plan of a certain size is kept in a cache of 64 MiB and one
/// that is a little larger is not, and the same is so by default.
#[test]
fn the_default_room_of_the_cache() {
    let kit = Kit::new();
    let plans: Vec<_> = (0..1_001).map(|number| plan(&kit, &format!("{{ a{number}: seat }}"))).collect();
    assert_eq!(kept(&plans).iter().position(|kept| *kept), Some(1));

    // Planning has no bound here, so what is not kept is not kept for its weight.
    let kit = Kit::with(|builder| builder.planning(Budget::UNLIMITED));
    let given = Kit::with(|builder| builder.planning(Budget::UNLIMITED).cache(1_000, 64 << 20));
    let keeps = |kit: &Kit, n: usize| kept(&[plan(kit, &much_to_plan(n))]) == [true];
    let (mut fits, mut does_not) = (10, 1_000);
    while does_not - fits > 1 {
        let middle = (fits + does_not) / 2;
        if keeps(&given, middle) { fits = middle } else { does_not = middle }
    }
    assert_eq!([keeps(&kit, fits), keeps(&kit, does_not)], [true, false], "at {fits}");
}

// ---- Threads ----------------------------------------------------------------------------

/// One service answers many threads at once: all of them with one document, and each with some
/// of its own, where the cache has room for all plans, for few, and for none.
#[test]
fn many_threads_at_once() {
    for plans in [1_000, 3, 0] {
        let kit = Kit::with(|builder| builder.cache(plans, 64 << 20));
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let kit = &kit;
                scope.spawn(move || {
                    for round in 0..60 {
                        let shared = "query ($name: String) { hello(name: $name) }";
                        let variables = format!(r#"{{"name": "{thread}.{round}"}}"#);
                        assert_eq!(kit.json(shared, Some(&variables)), format!(r#"{{"data":{{"hello":"hello, {thread}.{round}"}}}}"#));
                        let (key, own) = (format!("k{}", round % 7), thread % 4);
                        let text = format!("mutation {{ {key}{own}: wait(name: \"{key}\", turns: 2) seat }}");
                        assert_eq!(kit.json(&text, None), format!(r#"{{"data":{{"{key}{own}":"{key}","seat":"the mutation's"}}}}"#));
                        let refused = kit.execute(&format!("{{ {key} }}"), None, None);
                        let message = format!("type `Query` has no field `{key}`");
                        assert_eq!(Json::read(&written(&refused)), Json::read(&format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":3}}]}}]}}"#)));
                    }
                });
            }
        });
        // However many planned a document at once, one plan of it is kept.
        if plans == 1_000 {
            let text = "query ($name: String) { hello(name: $name) }";
            assert!(Arc::ptr_eq(&kit.plan(text), &kit.plan(text)));
        }
    }
}
