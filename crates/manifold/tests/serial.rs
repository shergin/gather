//! `Operation::execute_serial`: a mutation, whose root fields run one after another, each in a
//! scope of its own. The engine's tests cover the order of phases; these cover loads, typed
//! resolvers and the state a mutation leaves.

mod kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use kit::*;
use manifold::*;

struct Mutation;

/// The application's state: the likes of a post, by its id, and what was done to them.
#[derive(Default)]
struct Store {
    likes: Mutex<Vec<i64>>,
    log: Mutex<Vec<String>>,
}

impl Resource for Store {}

impl Store {
    fn log(&self, what: impl Into<String>) {
        self.log.lock().unwrap().push(what.into());
    }

    fn logged(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

/// A post as a payload. Its likes are read from the store when they are written.
struct Post {
    id: i64,
}

struct Id(i64);

async fn like(_: &Mutation, Args(id): Args<'_, Id>, store: &Store) -> Result<Post, String> {
    store.log(format!("start {}", id.0));
    WakeSelf(3).await;
    if id.0 < 0 {
        return Err(format!("no post {}", id.0));
    }
    store.likes.lock().unwrap().push(id.0);
    store.log(format!("end {}", id.0));
    Ok(Post { id: id.0 })
}

fn likes(post: &Post, store: &Store) -> i64 {
    store.log(format!("write {}", post.id));
    store.likes.lock().unwrap().len() as i64
}

fn author(post: &Post, users: Lookup<UserById>) -> Load<UserById> {
    users.load(post.id)
}

async fn author_name(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    Ok(users.get(post.id).await?.map(|user| user.name.clone()))
}

fn mutation(fields: impl FnOnce(&mut OperationBuilder, At<Mutation>, At<Post>)) -> Op<Mutation> {
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Mutation>(), b.position::<Post>());
    b.field(post, "likes", Ty::INT, likes);
    fields(&mut b, query, post);
    Op::new(b, query)
}

fn context() -> (Context, Calls) {
    let users = UserById::default();
    let calls = users.calls.clone();
    (Context::new().with(Store::default()).with(users), calls)
}

fn logged(context: &Context) -> Vec<String> {
    context.get::<Store>().unwrap().logged()
}

#[test]
fn root_fields_run_in_selection_order_and_see_their_own_effects() {
    let op = mutation(|b, query, post| {
        b.field(query, "first", post.object(), like).args(Id(1));
        b.field(query, "second", post.object(), like).args(Id(2));
        b.field(query, "third", post.object().non_null(), like).args(Id(3));
    });
    let (context, _) = context();
    let response = op.run_serial(&Mutation, Request::new(&context));
    check(&response, r#"{"first":{"likes":1},"second":{"likes":2},"third":{"likes":3}}"#, &[]);
    let steps = ["start 1", "end 1", "write 1", "start 2", "end 2", "write 2", "start 3", "end 3", "write 3"];
    assert_eq!(logged(&context), steps);
}

/// Both root fields load user 7, one as data and one with `.await`. As a query they share one
/// call; as a mutation the second loads it again, since the first may have changed it.
#[test]
fn a_loader_used_by_two_root_fields_is_called_for_each() {
    let op = mutation(|b, query, post| {
        let (user, other) = (b.position::<User>(), b.position::<Post>());
        b.field(user, "name", Ty::STRING, user_name);
        b.field(post, "author", user.object(), author);
        b.field(other, "authorName", Ty::STRING, author_name);
        b.field(other, "author", user.object(), author);
        b.field(query, "one", post.object(), like).args(Id(7));
        b.field(query, "two", other.object(), like).args(Id(7));
    });
    let expected = r#"{"one":{"likes":1,"author":{"name":"u7"}},"two":{"authorName":"u7","author":{"name":"u7"}}}"#;
    let (serial, calls) = context();
    check(&op.run_serial(&Mutation, Request::new(&serial)), expected, &[]);
    assert_eq!(calls.get(), [[7], [7]]);

    let (parallel, calls) = context();
    check(&op.run_with(&Mutation, &parallel), &expected.replace("\"likes\":1", "\"likes\":2"), &[]);
    assert_eq!(calls.get(), [[7]]);
}

/// The loader's value changes between the two calls, and each field shows its own.
#[test]
fn nothing_loaded_by_the_first_field_is_seen_by_the_second() {
    /// The number of likes so far, whatever the key.
    struct Count(Arc<Mutex<i64>>);
    struct Counted(i64);
    impl Loader for Count {
        type Key = ();
        type Value = Counted;
        async fn load(&self, keys: &[()]) -> Vec<Loaded<Counted>> {
            let count = *self.0.lock().unwrap();
            keys.iter().map(|()| Loaded::Found(Counted(count))).collect()
        }
    }
    struct Bump(Arc<Mutex<i64>>);
    impl Resource for Bump {}
    async fn bump(_: &Mutation, by: &Bump, counts: Lookup<'_, Count>) -> Result<i64, Failure> {
        *by.0.lock().unwrap() += 1;
        Ok(counts.get(()).await?.map_or(0, |count| count.0))
    }
    let op = mutation(|b, query, _| {
        b.field(query, "a", Ty::INT, bump);
        b.field(query, "b", Ty::INT, bump);
    });
    let count = Arc::<Mutex<i64>>::default();
    let context = Context::new().with(Store::default()).with(Count(count.clone())).with(Bump(count));
    check(&op.run_serial(&Mutation, Request::new(&context)), r#"{"a":1,"b":2}"#, &[]);
}

#[test]
fn a_nullable_root_field_that_fails_leaves_the_others_intact() {
    let op = mutation(|b, query, post| {
        b.field(query, "first", post.object(), like).args(Id(1));
        b.field(query, "bad", post.object(), like).args(Id(-1));
        b.field(query, "last", post.object(), like).args(Id(3));
    });
    let (context, _) = context();
    let response = op.run_serial(&Mutation, Request::new(&context));
    check(&response, r#"{"first":{"likes":1},"bad":null,"last":{"likes":2}}"#, &[r#"no post -1 @ ["bad"]"#]);
}

#[test]
fn a_non_null_root_field_that_fails_stops_the_mutation() {
    let op = mutation(|b, query, post| {
        b.field(query, "first", post.object(), like).args(Id(1));
        b.field(query, "bad", post.object().non_null(), like).args(Id(-1));
        b.field(query, "last", post.object(), like).args(Id(3));
    });
    let (context, _) = context();
    check(&op.run_serial(&Mutation, Request::new(&context)), "null", &[r#"no post -1 @ ["bad"]"#]);
    assert_eq!(logged(&context), ["start 1", "end 1", "write 1", "start -1"]);
}

#[test]
fn conditions_choose_the_root_fields_that_run() {
    let op = mutation(|b, query, post| {
        b.field(query, "first", post.object(), like).args(Id(1)).when(When::bit(0));
        let second = b.field(query, "second", post.object(), like).args(Id(2)).when(When::bit(1)).id();
        b.field(query, "version", Ty::INT, |_: &Mutation| 5);
        b.also(second, When::bit(2));
    });
    for (conditions, expected) in [
        (&[][..], r#"{"version":5}"#),
        (&[0][..], r#"{"first":{"likes":1},"version":5}"#),
        (&[1, 2][..], r#"{"second":{"likes":1},"version":5}"#),
        (&[0, 2][..], r#"{"first":{"likes":1},"version":5,"second":{"likes":2}}"#),
    ] {
        let (context, _) = context();
        let request = conditions.iter().fold(Request::new(&context), |request, bit| request.condition(*bit));
        check(&op.run_serial(&Mutation, request), expected, &[]);
    }
}

/// Pure root fields need no store, and see the state at their turn.
#[test]
fn pure_root_fields_are_written_in_their_turn() {
    fn total(_: &Mutation, store: &Store) -> i64 {
        store.likes.lock().unwrap().len() as i64
    }
    let op = mutation(|b, query, post| {
        b.field(query, "before", Ty::INT, total);
        b.field(query, "like", post.object(), like).args(Id(1));
        b.field(query, "after", Ty::INT, total);
    });
    let (context, _) = context();
    check(&op.run_serial(&Mutation, Request::new(&context)), r#"{"before":0,"like":{"likes":1},"after":1}"#, &[]);
}

/// Refused when the call is made, not when the request is polled.
#[test]
fn root_fields_that_depend_on_each_other_are_refused() {
    type Dependent = fn(&mut OperationBuilder, At<Mutation>);
    let cases: [(&str, Dependent); 2] = [
        ("second", |b, query| {
            let first = b.field(query, "first", Ty::STRING, nothing).id();
            let second = b.field(query, "second", Ty::STRING, nothing).id();
            b.needs(second, first);
        }),
        ("first", |b, query| {
            let first = b.field(query, "first", Ty::STRING, nothing).id();
            b.provided(query, "second", Ty::STRING, first);
        }),
    ];
    async fn nothing(_: &Mutation) -> Option<String> {
        None
    }
    for (field, dependent) in cases {
        let op = mutation(|b, query, _| dependent(b, query));
        let (context, _) = context();
        let call = || drop(op.operation.execute_serial(op.at, &Mutation, Request::new(&context)));
        let panic = catch_unwind(AssertUnwindSafe(call)).expect_err("the plan was accepted");
        let message = panic.downcast_ref::<String>().unwrap();
        let expected = format!("root field `{field}` needs, provides or is provided by another field");
        assert!(message.starts_with(&expected), "{message}");
    }
}

/// Compile-time check, like the one for `execute`.
#[test]
fn a_serial_request_is_send() {
    fn assert_send<T: Send>(_: &T) {}
    let op = mutation(|b, query, post| {
        b.field(query, "like", post.object(), like).args(Id(1));
    });
    let (context, _) = context();
    assert_send(&op.operation.execute_serial(op.at, &Mutation, Request::new(&context)));
}
