//! What an observer is told that operations and fields are called. That it is told of each event of
//! a subscription, and of what opens it, is held in `subscriptions`.

mod observe_kit;
mod plan_kit;

use manifold_engine::{Context, Request};
use manifold_plan::*;
use manifold_schema::Schema;
use observe_kit::Seen;
use plan_kit::{Give, Kit, always, block_on, own_root, root};

const SCHEMA: &str = r#"
    schema { query: Query mutation: Mutation subscription: Subscription }
    interface Node { id: ID node: Node friends(first: Int = 2): [User] }
    type User implements Node { id: ID name: String node: Node friends(first: Int = 2): [User] }
    type Post implements Node { id: ID node: Node friends(first: Int = 2): [User] author: User }
    union Found = User | Post
    type Query { ok: Int me: User nodes: [Node] found: [Found] again: Query }
    type Mutation { ok: Int me: User }
    type Subscription { me: User }
"#;

/// Every `nodes` has two users and a post.
fn kit() -> Kit {
    let schema: Schema = SCHEMA.parse().unwrap();
    let [user, post] = ["User", "Post"].map(|name| schema.type_named(name).unwrap().id());
    let all = || always(Give::List(vec![Give::Object(user, 1), Give::Object(post, 2), Give::Object(user, 3)]));
    Kit::of(schema, [("Query.nodes", all()), ("Query.found", all())])
}

/// What is told of operation `name` of `text`, where every field is an effect. Where every field
/// is pure, that is the operation alone.
#[track_caller]
fn told_of(text: &str, name: Option<&str>, variables: &str) -> Vec<String> {
    let kit = kit();
    let set = kit.bind(text);
    let [pure, effect] = [&kit.pure, &kit.effect].map(|map| {
        let plan = map.plan(set.operation(name).unwrap(), Budget::UNLIMITED).unwrap();
        let (context, seen) = (Context::new(), Seen::default());
        let response = block_on(plan.execute(map, root(), kit.variables(&plan, variables), Request::new(&context).observer(&seen)));
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        seen.take()
    });
    assert_eq!(pure, effect[..1], "with pure kernels");
    effect
}

#[track_caller]
fn check(text: &str, told: &[&str]) {
    assert_eq!(told_of(text, None, "{}"), told, "in the document:\n{text}");
}

#[test]
fn an_operation_is_called_by_what_it_is_and_its_name() {
    check("{ ok }", &["Operation query 1", "Effect Query.ok 1"]);
    check("query { ok }", &["Operation query 1", "Effect Query.ok 1"]);
    check("query Books { ok }", &["Operation query Books 1", "Effect Query.ok 1"]);
    check("mutation { ok }", &["Operation mutation 1", "Effect Mutation.ok 1"]);
    check("mutation Add { ok again: ok }", &["Operation mutation Add 1", "Effect Mutation.ok 1", "Effect Mutation.ok 1"]);
    // An event of a subscription is run as this is.
    check("subscription { me { id } }", &["Operation subscription 1", "Effect Subscription.me 1", "Effect User.id 1"]);
    check("subscription Mine { me { id } }", &["Operation subscription Mine 1", "Effect Subscription.me 1", "Effect User.id 1"]);
    // A name is a name, whatever it is.
    check("query query { ok }", &["Operation query query 1", "Effect Query.ok 1"]);
}

#[test]
fn an_operation_of_several_is_called_by_its_own_name() {
    let text = "query One { ok } query Two { me { id } } mutation Three { ok }";
    for (name, told) in [
        ("One", &["Operation query One 1", "Effect Query.ok 1"][..]),
        ("Two", &["Operation query Two 1", "Effect Query.me 1", "Effect User.id 1"]),
        ("Three", &["Operation mutation Three 1", "Effect Mutation.ok 1"]),
    ] {
        assert_eq!(told_of(text, Some(name), "{}"), told);
    }
}

/// And not by what the document calls it, or by its arguments. A field that is selected twice under
/// one key is one.
#[test]
fn a_field_is_called_by_its_type_and_its_name() {
    check(
        "{ mine: me { nick: name ...Friends } } fragment Friends on User { some: friends(first: 1) { id } all: friends { id } some: friends(first: 1) { id name } }",
        &["Operation query 1", "Effect Query.me 1", "Effect User.name 1", "Effect User.friends 1", "Effect User.friends 1", "Effect User.id 1", "Effect User.name 1", "Effect User.id 1"],
    );
    // The same type at two places.
    check("{ again { ok again { ok } } }", &["Operation query 1", "Effect Query.again 1", "Effect Query.ok 1", "Effect Query.again 1", "Effect Query.ok 1"]);
}

/// The field of an interface is resolved for objects, and is called by their type: once for each
/// that there is, with the objects of that type.
#[test]
fn a_field_of_an_interface_is_called_by_the_object_type() {
    for text in ["{ nodes { id } }", "{ nodes { ...on Node { key: id } } }", "{ found { ...on Node { id } } }"] {
        let mut told = told_of(text, None, "{}").split_off(2);
        // Which type comes first is nobody's business.
        told.sort_unstable();
        assert_eq!(told, ["Effect Post.id 1", "Effect User.id 2"], "{text}");
    }
    let mut told = told_of("{ nodes { ...on User { id name } ...on Post { id author { id } } } }", None, "{}").split_off(2);
    told.sort_unstable();
    assert_eq!(told, ["Effect Post.author 1", "Effect Post.id 1", "Effect User.id 1", "Effect User.id 2", "Effect User.name 2"]);
}

/// What a request leaves out is not told of.
#[test]
fn a_field_that_is_left_out_is_no_work() {
    let text = "query Q($more: Boolean!) { ok @include(if: $more) me @skip(if: $more) { id } }";
    assert_eq!(told_of(text, None, r#"{"more":true}"#), ["Operation query Q 1", "Effect Query.ok 1"]);
    assert_eq!(told_of(text, None, r#"{"more":false}"#), ["Operation query Q 1", "Effect Query.me 1", "Effect User.id 1"]);
}

/// A schema answers for itself with pure fields.
#[test]
fn introspection_is_a_part_of_the_operation() {
    check("query Tools { __schema { types { name fields { name } } } __type(name: \"User\") { kind } __typename }", &["Operation query Tools 1"]);
    check("{ __typename me { __typename } }", &["Operation query 1", "Effect Query.me 1"]);
}

/// Nothing runs for a request that is refused.
#[test]
fn a_request_that_is_refused_is_no_work() {
    let Kit { effect, .. } = kit();
    let service = Service::builder(effect).query(own_root()).mutation(own_root()).subscription(own_root()).build().unwrap();
    let seen = Seen::default();
    for (document, operation, variables) in [
        ("{", None, None),
        ("{ nothing }", None, None),
        ("query Q { ok }", Some("R"), None),
        ("query($id: Int!) { me { friends(first: $id) { id } } }", None, Some("{}")),
        ("subscription { me { id } }", None, None),
    ] {
        let reply = block_on(service.execute(document, operation, variables, Request::default().observer(&seen)));
        assert!(reply.is_refused(), "{document}");
        assert_eq!(seen.take(), [""; 0], "{document}");
    }
    // The plan is found in the cache the second time, with its names.
    for _ in 0..2 {
        assert!(!block_on(service.execute("query Mine { me { id } }", None, None, Request::default().observer(&seen))).is_refused());
        assert_eq!(seen.take(), ["Operation query Mine 1", "Effect Query.me 1", "Effect User.id 1"]);
    }
}
