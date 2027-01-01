//! `Lookup::get` after another await, when the answers to that arrive in different polls of the
//! request: which keys are in one call.

mod kit;

use std::sync::Arc;

use kit::*;
use manifold::*;

struct Post {
    id: i64,
}

/// The events that posts wait for.
#[derive(Clone, Default)]
struct Events(Arc<Gate>);

impl Resource for Events {}

struct Root {
    posts: Vec<Post>,
}

/// Waits for the event of its post, and then for the user of that number.
async fn author(post: &Post, events: &Events, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    events.0.wait(post.id).await;
    Ok(users.get(post.id).await?.map(|user| user.name.clone()))
}

/// `{ posts { author } }`, with a post for each number.
fn op_and_root(ids: &[i64]) -> (Op<Root>, Root) {
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Root>(), b.position::<Post>());
    b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
    b.field(post, "author", Ty::STRING, author);
    (Op::new(b, query), Root { posts: ids.iter().map(|&id| Post { id }).collect() })
}

/// A request that lets company arrive before it calls a loader.
fn patient<'a>(op: &'a Op<Root>, root: &'a Root, context: &'a Context) -> Stepped<'a, Response> {
    Stepped::new(op.start(root, Request::new(context).patient()))
}

const DATA: &str = r#"{"posts":[{"author":"u1"},{"author":"u2"},{"author":"u3"}]}"#;

/// A request that is not patient calls the loader when nothing of it can run, which is after each
/// answer here.
#[test]
fn answers_in_successive_polls_make_a_call_each_without_patience() {
    let (op, root) = op_and_root(&[1, 2, 3]);
    let (users, events) = (UserById::default(), Events::default());
    let calls = users.calls.clone();
    let context = Context::new().with(users).with(events.clone());
    let mut task = op.task(&root, &context);
    assert!(task.poll().is_pending() && !task.is_woken());
    events.0.open(1);
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1]]);
    events.0.open(2);
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1], [2]]);
    events.0.open(3);
    check(&task.expect_done(), DATA, &[]);
    assert_eq!(calls.get(), [[1], [2], [3]]);
}

/// The second answer comes while the request has gone back to its executor for it.
#[test]
fn answers_in_two_successive_polls_make_one_call() {
    let (op, root) = op_and_root(&[1, 2, 3]);
    let (users, events) = (UserById::default(), Events::default());
    let calls = users.calls.clone();
    let context = Context::new().with(users).with(events.clone());
    let mut task = patient(&op, &root, &context);
    assert!(task.poll().is_pending() && !task.is_woken());
    events.0.open(1);
    assert!(task.poll().is_pending() && task.is_woken());
    assert!(calls.get().is_empty());
    events.0.open(2);
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1, 2]]);
    events.0.open(3);
    check(&task.expect_done(), DATA, &[]);
    assert_eq!(calls.get(), [vec![1, 2], vec![3]]);
}

/// Nothing comes in the poll that the request asked for, so the call goes out without company.
#[test]
fn answers_with_a_quiet_poll_between_them_make_two_calls() {
    let (op, root) = op_and_root(&[1, 2, 3]);
    let (users, events) = (UserById::default(), Events::default());
    let calls = users.calls.clone();
    let context = Context::new().with(users).with(events.clone());
    let mut task = patient(&op, &root, &context);
    assert!(task.poll().is_pending() && !task.is_woken());
    events.0.open(1);
    assert!(task.poll().is_pending() && task.is_woken());
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1]]);
    events.0.open(2);
    assert!(task.poll().is_pending() && task.is_woken());
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1], [2]]);
    events.0.open(3);
    check(&task.expect_done(), DATA, &[]);
    assert_eq!(calls.get(), [[1], [2], [3]]);
}

/// A loader that has sent all its keys has nothing that company could join: the request waits for
/// the next event at once.
#[test]
fn a_loader_that_was_called_waits_for_nothing() {
    async fn number(post: &Post, events: &Events) -> i64 {
        events.0.wait(post.id).await;
        post.id
    }
    async fn name(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        Ok(users.get(post.id).await?.map(|user| user.name.clone()))
    }
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Root>(), b.position::<Post>());
    b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
    b.field(post, "id", Ty::INT, number);
    b.field(post, "author", Ty::STRING, name);
    let (op, root) = (Op::new(b, query), Root { posts: vec![Post { id: 1 }, Post { id: 2 }] });
    let (users, events) = (UserById::default(), Events::default());
    let calls = users.calls.clone();
    let context = Context::new().with(users).with(events.clone());
    let mut task = patient(&op, &root, &context);
    assert!(task.poll().is_pending() && !task.is_woken());
    assert_eq!(calls.get(), [[1, 2]]);
    events.0.open(1);
    assert!(task.poll().is_pending() && !task.is_woken());
    events.0.open(2);
    check(&task.expect_done(), r#"{"posts":[{"id":1,"author":"u1"},{"id":2,"author":"u2"}]}"#, &[]);
    assert_eq!(calls.get(), [[1, 2]]);
}
