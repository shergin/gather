//! What a service says that a context lacks, before any request finds out: every context value
//! and every loader that a resolver of the schema takes.

use std::any::type_name;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use futures::executor::block_on;
use manifold::*;

struct Cdn(&'static str);

impl Resource for Cdn {}

struct Store(i32);

impl Resource for Store {}

struct UserById;

impl Loader for UserById {
    type Key = i32;
    type Value = User;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<User>> {
        ids.iter().map(|id| Loaded::Found(User { id: *id })).collect()
    }
}

struct NameById;

impl Loader for NameById {
    type Key = i32;
    type Value = String;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<String>> {
        ids.iter().map(|id| Loaded::Found(format!("user {id}"))).collect()
    }
}

#[derive(Object)]
struct User {
    id: i32,
}

#[resolvers]
impl User {
    /// Awaits a loader, and takes a context value that `Query.host` takes too.
    async fn name(&self, names: Lookup<'_, NameById>, cdn: &Cdn) -> Result<Option<String>, Failure> {
        Ok(names.get(self.id).await?.map(|name| format!("{name} on {}", cdn.0)))
    }

    /// A batch, with arguments of a type of its own.
    async fn stored(users: Vec<&Self>, store: &Arc<Store>, Args(by): Args<'_, By>) -> Vec<i32> {
        users.iter().map(|user| user.id * by.by + store.0).collect()
    }
}

#[derive(Arguments)]
struct By {
    by: i32,
}

#[derive(Object)]
struct Query;

#[resolvers]
impl Query {
    fn host(&self, cdn: &Cdn) -> &'static str {
        cdn.0
    }

    /// A load, with an argument by name.
    fn user(&self, id: i32, users: Lookup<UserById>) -> Load<UserById> {
        users.load(id)
    }

    fn plain(&self) -> i32 {
        1
    }

    /// What is asked of the field's context is not declared, and the service does not know it.
    fn unknown(&self, cx: FieldCx<'_>) -> i32 {
        cx.context::<Undeclared>().0
    }
}

struct Undeclared(i32);

fn service() -> Service {
    let mut b = Schema::builder();
    b.register::<Query>();
    built(b, Query)
}

fn built(b: SchemaBuilder, query: impl AnyRow) -> Service {
    b.build().unwrap_or_else(|error| panic!("{error}")).serve().query(query).build().unwrap()
}

/// What is said of an `Arc<Store>` that is not there. Where the standard library has `Arc` is
/// its own affair, and changes.
fn no_store() -> String {
    format!("the context has no context value of type `{}`", type_name::<Arc<Store>>())
}

/// Each once, by the name of its Rust type.
#[test]
fn a_service_names_all_that_a_context_lacks() {
    let service = service();
    let mut lacking = service.lacking(&Context::new());
    lacking.sort();
    assert_eq!(
        lacking,
        [&*no_store(), "the context has no context value of type `lacking::Cdn`", "the context has no loader `lacking::NameById`", "the context has no loader `lacking::UserById`",]
    );
    let some = Context::new().with(NameById).with(Cdn("cdn"));
    let mut lacking = service.lacking(&some);
    lacking.sort();
    assert_eq!(lacking, [&*no_store(), "the context has no loader `lacking::UserById`"]);
}

#[test]
fn a_context_that_has_everything_lacks_nothing() {
    let service = service();
    let context = Context::new().with(NameById).with(UserById).with(Cdn("cdn")).with(Arc::new(Store(100)));
    assert_eq!(service.lacking(&context), [""; 0]);
    let context = context.with(Undeclared(5));
    let reply = block_on(service.execute("{ host plain unknown user(id: 2) { id name stored(by: 3) } }", None, None, Request::new(&context)));
    assert_eq!(String::from_utf8(reply.to_json()).unwrap(), r#"{"data":{"host":"cdn","plain":1,"unknown":5,"user":{"id":2,"name":"user 2 on cdn","stored":106}}}"#);
}

/// `Arc<Store>` and `Store` are two types, and one does not stand for the other.
#[test]
fn a_value_and_an_arc_of_one_are_two() {
    let service = service();
    let context = Context::new().with(NameById).with(UserById).with(Cdn("cdn")).with(Store(1));
    assert_eq!(service.lacking(&context), [&*no_store()]);
}

/// What the service says at the start is what a request panics for, and only if it selects a
/// field that needs it.
#[test]
fn a_request_panics_for_what_the_service_said() {
    let service = service();
    let context = Context::new().with(UserById);
    assert_eq!(service.lacking(&context).len(), 3);
    let run = |document: &str| catch_unwind(AssertUnwindSafe(|| block_on(service.execute(document, None, None, Request::new(&context))).to_json()));
    assert_eq!(run("{ plain user(id: 1) { id } }").unwrap(), br#"{"data":{"plain":1,"user":{"id":1}}}"#);
    let panic = run("{ plain host }").unwrap_err();
    assert_eq!(panic.downcast_ref::<String>().unwrap(), "the request has no context value of type `lacking::Cdn`, which field `host` needs");
}

/// What only a rule takes is known as well, wherever the rule stands, and whether it asks about an object or
/// about the request. A request panics for it if it selects what the rule stands before.
#[test]
fn what_rules_take() {
    struct Viewer;
    struct Hours;
    struct Site;
    struct Lock;
    impl Resource for Viewer {}
    impl Resource for Hours {}
    impl Resource for Site {}
    impl Resource for Lock {}
    #[derive(Object)]
    struct Loan {
        id: i32,
        #[graphql(rule = |_: &Loan, _: &Viewer| true)]
        fine: i32,
    }
    #[derive(Object)]
    struct Query {
        #[graphql(rule = [|_: &Viewer| true, |_: &Hours| true], directives = Directive::new("locked"))]
        loan: Loan,
        #[graphql(rule = |_: &Cdn| true)]
        ok: bool,
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    let loan = b.register::<Loan>();
    b.rule(loan, |_: &Loan, _: &Site| true).directive("locked", |_: &Lock| true);
    let service = built(b, Query { loan: Loan { id: 1, fine: 2 }, ok: true });
    let lacks = |name: &str| format!("the context has no context value of type `{name}`");
    let mut expected = [type_name::<Viewer>(), type_name::<Hours>(), type_name::<Site>(), type_name::<Lock>(), type_name::<Cdn>()].map(lacks);
    expected.sort();
    let mut lacking = service.lacking(&Context::new());
    lacking.sort();
    assert_eq!(lacking, expected, "each of them once");
    let some = Context::new().with(Viewer).with(Hours).with(Lock);
    let mut lacking = service.lacking(&some);
    lacking.sort();
    assert_eq!(lacking, [lacks(type_name::<Cdn>()), lacks(type_name::<Site>())]);

    let run = |document: &str| {
        let run = catch_unwind(AssertUnwindSafe(|| block_on(service.execute(document, None, None, Request::new(&some))).to_json()));
        run.map(|json| String::from_utf8(json).unwrap()).map_err(|panic| panic.downcast_ref::<String>().unwrap().clone())
    };
    assert_eq!(run("{ __typename }"), Ok(r#"{"data":{"__typename":"Query"}}"#.to_owned()));
    assert_eq!(run("{ ok }"), Err(format!("the request has no context value of type `{}`, which field `ok` needs", type_name::<Cdn>())));
    assert_eq!(run("{ loan { id } }"), Err(format!("the request has no context value of type `{}`, which a rule about `{}` needs", type_name::<Site>(), type_name::<Loan>())));
    let all = some.with(Site).with(Cdn("cdn"));
    assert_eq!(service.lacking(&all), [""; 0]);
    let reply = block_on(service.execute("{ ok loan { id fine } }", None, None, Request::new(&all)));
    assert_eq!(String::from_utf8(reply.to_json()).unwrap(), r#"{"data":{"ok":true,"loan":{"id":1,"fine":2}}}"#);
}
