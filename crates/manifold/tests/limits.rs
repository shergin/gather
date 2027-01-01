//! Limits seen from typed resolvers: a stop and a budget with loads, `async` resolvers and
//! batches. The engine's tests cover the limits themselves.

mod kit;

use std::sync::Arc;
use std::task::{Poll, Waker};

use kit::*;
use manifold::*;

const STOPPED: &str = "the request was stopped";
const FULL: &str = "the request had gathered as many objects as its budget allows";

struct Query {
    posts: Vec<Post>,
}

struct Post {
    id: i64,
    author: i64,
}

fn posts(query: &Query) -> &[Post] {
    &query.posts
}

/// Posts 1, 2, .. by these authors.
fn query(authors: &[i64]) -> Query {
    Query { posts: authors.iter().zip(1..).map(|(&author, id)| Post { id, author }).collect() }
}

fn author(post: &Post, users: Lookup<UserById>) -> Load<UserById> {
    users.load(post.author)
}

async fn awaited_author<'a>(post: &'a Post, users: Lookup<'a, UserById>) -> Result<Option<&'a User>, Failure> {
    users.get(post.author).await
}

/// `{ posts { <fields> } }`, and a position for users with their `id`.
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>, At<User>)) -> Op<Query> {
    let mut b = Operation::builder();
    let (query, post, user) = (b.position::<Query>(), b.position::<Post>(), b.position::<User>());
    b.field(query, "posts", post.list(), posts);
    b.field(user, "id", Ty::INT, user_id);
    fields(&mut b, post, user);
    Op::new(b, query)
}

/// The error of field `name` of post `post` that was not resolved because of `why`.
fn cut(post: usize, name: &str, why: &str) -> String {
    format!(r#"field `{name}` was not resolved: {why} @ ["posts",{post},"{name}"]"#)
}

#[track_caller]
fn answers(response: &Response, data: &str, errors: &[String], why: Option<Cut>) {
    assert_eq!(text(response), (data.to_string(), errors.to_vec()));
    assert_eq!((response.cut, response.unlisted), (why, 0));
    assert_eq!(response.errors.iter().filter(|error| error.kind == ErrorKind::Cut).count(), if why.is_some() { errors.len() } else { 0 });
}

fn users(gate: Option<&Arc<Gate>>) -> (Context, Calls) {
    let users = UserById { gate: gate.cloned(), ..UserById::default() };
    let calls = users.calls.clone();
    (Context::new().with(users), calls)
}

fn objects(context: &Context, objects: usize) -> Request<'_> {
    Request::new(context).budget(Budget { objects, ..Budget::UNLIMITED })
}

// ---- Stop -------------------------------------------------------------------------------

/// A stop given to the resolvers, for one that uses it.
struct Halt(Arc<Stop>);

impl Resource for Halt {}

/// Lets the resolver for post `n` go on when the test opens `n`.
struct Turn(Arc<Gate>);

impl Resource for Turn {}

async fn turn(post: &Post, turn: &Turn) -> i64 {
    turn.0.wait(post.id).await;
    post.id
}

#[test]
fn a_stop_while_a_loader_runs() {
    let gate = Arc::<Gate>::default();
    let (context, calls) = users(Some(&gate));
    let op = posts_plan(|b, post, user| {
        b.field(post, "id", Ty::INT, |post: &Post| post.id);
        b.field(post, "author", user.object(), author);
    });
    let (root, stop) = (query(&[7, 8]), Stop::new());
    let mut request = Stepped::new(op.start(&root, Request::new(&context).stop(&stop)));
    request.expect_parked();
    assert_eq!(calls.get(), [[7, 8]]);
    stop.now();
    let expected = [cut(0, "author", STOPPED), cut(1, "author", STOPPED)];
    answers(&request.expect_done(), r#"{"posts":[{"id":1,"author":null},{"id":2,"author":null}]}"#, &expected, Some(Cut::Stop));
    drop(request);
    gate.open(7);
    assert_eq!(calls.get().len(), 1);
}

/// The keys wait for company when the request is stopped: the loader is not called for them.
#[test]
fn a_stop_keeps_waiting_keys_from_their_loader() {
    fn halting(post: &Post, users: Lookup<UserById>, halt: &Halt) -> Load<UserById> {
        halt.0.now();
        users.load(post.author)
    }
    let (context, calls) = users(None);
    let stop = Arc::new(Stop::new());
    let context = context.with(Halt(stop.clone()));
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), halting);
    });
    let root = query(&[7]);
    let mut request = Stepped::new(op.start(&root, Request::new(&context).stop(&stop)));
    let Poll::Ready(response) = request.poll() else { panic!("nothing waits") };
    answers(&response, r#"{"posts":[{"author":null}]}"#, &[cut(0, "author", STOPPED)], Some(Cut::Stop));
    assert!(calls.get().is_empty());
}

/// A patient request has gone back to its executor with keys waiting, and is stopped there.
#[test]
fn a_stop_of_a_patient_request_that_went_around() {
    async fn late(post: &Post, users: Lookup<'_, UserById>, turn: &Turn) -> Result<Option<i64>, Failure> {
        turn.0.wait(post.id).await;
        Ok(users.get(post.author).await?.map(|user| user.id))
    }
    for stops in [false, true] {
        let (gate, stop) = (Arc::<Gate>::default(), Stop::new());
        let (context, calls) = users(None);
        let context = context.with(Turn(gate.clone()));
        let op = posts_plan(|b, post, _| {
            b.field(post, "author", Ty::INT, late);
        });
        let root = query(&[7, 8]);
        let mut request = Stepped::new(op.start(&root, Request::new(&context).patient().stop(&stop)));
        request.expect_parked();
        gate.open(1);
        assert!(request.poll().is_pending() && request.is_woken());
        assert!(calls.get().is_empty());
        if stops {
            stop.now();
            let Poll::Ready(response) = request.poll() else { panic!("a stopped request answers on its next poll") };
            let expected = [cut(0, "author", STOPPED), cut(1, "author", STOPPED)];
            answers(&response, r#"{"posts":[{"author":null},{"author":null}]}"#, &expected, Some(Cut::Stop));
            assert!(calls.get().is_empty());
        } else {
            request.expect_parked();
            assert_eq!(calls.get(), [[7]]);
        }
    }
}

/// `async` resolvers and a batch side by side: what is resolved stays, field by field.
#[test]
fn a_stop_between_the_answers_of_a_frame() {
    async fn batch(posts: Vec<&Post>, turn: &Turn) -> Vec<i64> {
        turn.0.wait(100).await;
        posts.iter().map(|post| post.id * 100).collect()
    }
    for batch_first in [false, true] {
        let (gate, stop) = (Arc::<Gate>::default(), Stop::new());
        let context = Context::new().with(Turn(gate.clone()));
        let op = posts_plan(|b, post, _| {
            b.field(post, "each", Ty::INT, turn);
            b.field(post, "batch", Ty::INT.non_null(), batch);
        });
        let root = query(&[7, 8]);
        let mut request = Stepped::new(op.start(&root, Request::new(&context).stop(&stop)));
        request.expect_parked();
        gate.open(1);
        if batch_first {
            gate.open(100);
        }
        request.expect_parked();
        stop.now();
        let response = request.expect_done();
        if batch_first {
            let expected = r#"{"posts":[{"each":1,"batch":100},{"each":null,"batch":200}]}"#;
            answers(&response, expected, &[cut(1, "each", STOPPED)], Some(Cut::Stop));
        } else {
            let expected = [cut(0, "batch", STOPPED), cut(1, "each", STOPPED), cut(1, "batch", STOPPED)];
            answers(&response, r#"{"posts":[null,null]}"#, &expected, Some(Cut::Stop));
        }
    }
}

/// A host with a deadline: another thread calls `now` when the time has come, and the host
/// awaits the request as ever.
#[test]
fn a_stop_from_another_thread() {
    in_time(|| {
        let gate = Arc::<Gate>::default();
        let (context, _) = users(Some(&gate));
        let op = posts_plan(|b, post, user| {
            b.field(post, "author", user.object(), author);
        });
        let (root, stop) = (query(&[7]), Stop::new());
        let response = std::thread::scope(|threads| {
            threads.spawn(|| stop.now());
            block_on(op.start(&root, Request::new(&context).stop(&stop)))
        });
        // The stop may come before there is anything to load for.
        assert_eq!((response.cut, text(&response).0.as_str()), (Some(Cut::Stop), if response.errors[0].path.len() == 1 { r#"{"posts":null}"# } else { r#"{"posts":[{"author":null}]}"# }));
    });
}

/// A waker that stops the request when the last of its clones is dropped.
struct StopOnDrop(Arc<Stop>);

impl std::task::Wake for StopOnDrop {
    fn wake(self: Arc<Self>) {
        drop(self);
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.now();
    }
}

/// A `Stop` keeps the waker of a request that was dropped, and lets go of it when the next
/// one waits. What the waker's destructor runs may use the `Stop`.
#[test]
fn a_waker_that_is_replaced_may_stop_the_request() {
    in_time(|| {
        /// Keeps no waker, so that nobody but the `Stop` has one in the end.
        async fn never(_: &Post) -> i64 {
            std::future::pending().await
        }
        let op = posts_plan(|b, post, _| {
            b.field(post, "never", Ty::INT, never);
        });
        let (root, stop) = (query(&[7]), Arc::new(Stop::new()));
        let start = || Box::pin(op.start(&root, Request::default().stop(&stop)));
        let first = Waker::from(Arc::new(StopOnDrop(stop.clone())));
        let mut dropped = start();
        assert!(dropped.as_mut().poll(&mut std::task::Context::from_waker(&first)).is_pending());
        drop(dropped);
        drop(first);
        assert!(!stop.is_set(), "the stop has a clone still");

        let Poll::Ready(response) = start().as_mut().poll(&mut std::task::Context::from_waker(Waker::noop())) else { panic!("the stop was not seen") };
        answers(&response, r#"{"posts":[{"never":null}]}"#, &[cut(0, "never", STOPPED)], Some(Cut::Stop));
    });
}

// ---- Objects ----------------------------------------------------------------------------

/// Two posts with one author, and a third with another. Loads written as data share the
/// author's row, so there are two; a resolver that awaits yields a row for each post.
#[test]
fn loaded_objects_count_as_rows() {
    let whole = r#"{"posts":[{"author":{"id":7}},{"author":{"id":7}},{"author":{"id":8}}]}"#;
    let root = query(&[7, 7, 8]);
    for awaits in [false, true] {
        let op = posts_plan(|b, post, user| {
            if awaits {
                b.field(post, "author", user.object(), awaited_author);
            } else {
                b.field(post, "author", user.object(), author);
            }
        });
        // What is resolved for each number of authors there is room for, besides the posts.
        let resolved: &[usize] = if awaits { &[0, 1, 2, 3] } else { &[0, 2, 3] };
        for (room, &resolved) in resolved.iter().enumerate() {
            let (context, calls) = users(None);
            let response = block_on(op.start(&root, objects(&context, 3 + room)));
            if resolved == 3 {
                answers(&response, whole, &[], None);
            } else {
                let authors: Vec<&str> = [r#"{"author":{"id":7}}"#; 3][..resolved].iter().copied().chain([r#"{"author":null}"#; 3]).take(3).collect();
                let expected: Vec<String> = (resolved..3).map(|post| cut(post, "author", FULL)).collect();
                answers(&response, &format!(r#"{{"posts":[{}]}}"#, authors.join(",")), &expected, Some(Cut::Objects));
            }
            assert_eq!(calls.get(), [[7, 8]]);
        }
        // Without room for the posts, nobody is asked for.
        let (context, calls) = users(None);
        let expected = format!(r#"field `posts` was not resolved: {FULL} @ ["posts"]"#);
        answers(&block_on(op.start(&root, objects(&context, 2))), r#"{"posts":null}"#, &[expected], Some(Cut::Objects));
        assert!(calls.get().is_empty());
    }
}

/// Lists that `async` resolvers return by value, and what is below them.
#[test]
fn lists_by_value_fit_the_budget_or_are_not_there() {
    async fn drafts(post: &Post) -> Vec<User> {
        (0..post.author).map(|id| User { id, name: String::new() }).collect()
    }
    async fn nested(post: &Post) -> Vec<Vec<User>> {
        (0..post.author).map(|id| vec![User { id, name: String::new() }]).collect()
    }
    let root = query(&[1, 2]);
    let context = Context::new();
    for (lists, one, two) in [(1, r#"[{"id":0}]"#, r#"[{"id":0},{"id":1}]"#), (2, r#"[[{"id":0}]]"#, r#"[[{"id":0}],[{"id":1}]]"#)] {
        let op = posts_plan(|b, post, user| {
            if lists == 1 {
                b.field(post, "drafts", user.list(), drafts);
            } else {
                b.field(post, "drafts", user.list().list(), nested);
            }
        });
        answers(&block_on(op.start(&root, objects(&context, 5))), &format!(r#"{{"posts":[{{"drafts":{one}}},{{"drafts":{two}}}]}}"#), &[], None);
        let expected = [cut(1, "drafts", FULL)];
        answers(&block_on(op.start(&root, objects(&context, 4))), &format!(r#"{{"posts":[{{"drafts":{one}}},{{"drafts":null}}]}}"#), &expected, Some(Cut::Objects));
    }
}

/// The effect below the users does not run for those that did arrive.
#[test]
fn nothing_runs_for_the_objects_that_fit() {
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), author);
        b.field(user, "hello", Ty::STRING, hello);
    });
    let (context, _) = users(None);
    let ran = Ran::default();
    let context = context.with(ran.clone());
    let response = block_on(op.start(&query(&[7, 8]), objects(&context, 3)));
    let below = format!(r#"field `hello` was not resolved: {FULL} @ ["posts",0,"author","hello"]"#);
    answers(&response, r#"{"posts":[{"author":{"id":7,"hello":null}},{"author":null}]}"#, &[below, cut(1, "author", FULL)], Some(Cut::Objects));
    assert!(ran.0.get().is_empty());
}

/// Two loaders hold keys. What the first one finds is refused, and the second is not called.
#[test]
fn no_loader_is_called_after_a_refusal() {
    struct UserByPost(Calls);
    impl Loader for UserByPost {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            self.0.record(keys);
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    fn editor(post: &Post, users: Lookup<UserByPost>) -> Load<UserByPost> {
        users.load(post.id)
    }
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), author);
        b.field(post, "editor", user.object(), editor);
    });
    let (context, first) = users(None);
    let second = Calls::default();
    let context = context.with(UserByPost(second.clone()));
    let response = block_on(op.start(&query(&[7]), objects(&context, 1)));
    let expected = [cut(0, "author", FULL), cut(0, "editor", FULL)];
    answers(&response, r#"{"posts":[{"author":null,"editor":null}]}"#, &expected, Some(Cut::Objects));
    assert_eq!((first.get(), second.get()), (vec![vec![7]], vec![]));
}

// ---- Bytes and errors -------------------------------------------------------------------

#[test]
fn a_response_fits_its_bytes_or_is_not_delivered() {
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), author);
    });
    let (context, _) = users(None);
    let (root, whole) = (query(&[7, 8]), r#"{"posts":[{"author":{"id":7}},{"author":{"id":8}}]}"#);
    let run = |bytes| block_on(op.start(&root, Request::new(&context).budget(Budget { bytes, ..Budget::UNLIMITED })));
    answers(&run(whole.len()), whole, &[], None);
    let error = |bytes: usize, path: &str| [format!("the response is larger than its budget of {bytes} bytes @ {path}")];
    answers(&run(whole.len() - 1), "null", &error(whole.len() - 1, "[]"), Some(Cut::Bytes));
    // The second author starts after 40 bytes, and its post after 30.
    answers(&run(35), "null", &error(35, r#"["posts",1,"author"]"#), Some(Cut::Bytes));
    answers(&run(25), "null", &error(25, r#"["posts",1]"#), Some(Cut::Bytes));
}

/// A failed batch is an error at every row, of which so many are listed.
#[test]
fn the_errors_of_a_failed_batch_are_counted_one_by_one() {
    async fn failing(_: Vec<&Post>) -> Result<Vec<i64>, String> {
        Err("no answer".into())
    }
    let op = posts_plan(|b, post, _| {
        b.field(post, "count", Ty::INT, failing);
    });
    let context = Context::new();
    for (errors, unlisted) in [(0, 3), (1, 2), (3, 0), (4, 0)] {
        let response = block_on(op.start(&query(&[7, 8, 9]), Request::new(&context).budget(Budget { errors, ..Budget::UNLIMITED })));
        let all: Vec<String> = (0..3).map(|post| format!(r#"no answer @ ["posts",{post},"count"]"#)).collect();
        assert_eq!(text(&response), (r#"{"posts":[{"count":null},{"count":null},{"count":null}]}"#.to_string(), all[..3 - unlisted].to_vec()));
        assert_eq!((response.unlisted, response.cut), (unlisted, None));
    }
}

// ---- A mutation -------------------------------------------------------------------------

/// Four root fields that load. The second one's loader is running when the request is stopped.
#[test]
fn a_mutation_that_is_stopped_runs_no_further_field() {
    struct Mutation;
    fn step<const KEY: i64>(_: &Mutation, users: Lookup<UserById>) -> Load<UserById> {
        users.load(KEY)
    }
    let gate = Arc::<Gate>::default();
    let (context, calls) = users(Some(&gate));
    let mut b = Operation::builder();
    let (root, user) = (b.position::<Mutation>(), b.position::<User>());
    b.field(root, "a", user.object(), step::<1>);
    b.field(root, "b", user.object(), step::<2>);
    b.field(root, "c", user.object(), step::<3>);
    b.field(root, "d", user.object().non_null(), step::<4>);
    b.field(user, "id", Ty::INT, user_id);
    let (operation, stop) = (b.build(), Stop::new());
    let mut request = Stepped::new(operation.execute_serial(root, &Mutation, Request::new(&context).stop(&stop)));
    gate.open(1);
    request.expect_parked();
    assert_eq!(calls.get(), [[1], [2]]);
    stop.now();
    let expected = ["b", "c", "d"].map(|key| format!(r#"field `{key}` was not resolved: {STOPPED} @ ["{key}"]"#));
    // The last field may not be null, and that it was not run costs the response.
    answers(&request.expect_done(), "null", &expected, Some(Cut::Stop));
    assert_eq!(calls.get().len(), 2);
}

// ---- Depth ------------------------------------------------------------------------------

/// The deepest plans there are of the resolvers that need the most stack, on a thread with
/// half the stack that Rust gives one: lists with everything around them that may fail or be
/// absent, and large objects by value, which lie on the stack while they are written.
#[test]
#[cfg_attr(miri, ignore = "Miri does not run on the thread's stack")]
fn the_deepest_plans_of_typed_resolvers_fit_a_small_stack() {
    type Kids = Result<Option<Vec<Result<Post, String>>>, String>;
    fn kids(post: &Post) -> Kids {
        Ok(Some(vec![Ok(Post { id: post.id + 1, author: 0 })]))
    }
    /// A list and an object in turn, with a list of leaves at the end.
    fn lists() {
        let objects = Plan::MAX_DEPTH / 2;
        let mut b = Operation::builder();
        let at: Vec<At<Post>> = (0..objects).map(|_| b.position::<Post>()).collect();
        for pair in at.windows(2) {
            b.field(pair[0], "kids", pair[1].list(), kids);
        }
        b.field(at[objects - 1], "ids", Ty::INT.list(), |post: &Post| vec![post.id]);
        let response = Op::new(b, at[0]).run(&Post { id: 1, author: 0 });
        let above = objects - 1;
        answers(&response, &format!(r#"{}{{"ids":[{objects}]}}{}"#, r#"{"kids":["#.repeat(above), "]}".repeat(above)), &[], None);
    }

    struct Large {
        id: i64,
        _rest: [u8; 1024],
    }
    fn next(large: &Large) -> Large {
        Large { id: large.id + 1, _rest: [0; 1024] }
    }
    fn objects() {
        let mut b = Operation::builder();
        let at: Vec<At<Large>> = (0..Plan::MAX_DEPTH).map(|_| b.position::<Large>()).collect();
        for pair in at.windows(2) {
            b.field(pair[0], "next", pair[1].object(), next);
        }
        b.field(at[Plan::MAX_DEPTH - 1], "id", Ty::INT, |large: &Large| large.id);
        let response = Op::new(b, at[0]).run(&Large { id: 1, _rest: [0; 1024] });
        let above = Plan::MAX_DEPTH - 1;
        answers(&response, &format!(r#"{}{{"id":128}}{}"#, r#"{"next":"#.repeat(above), "}".repeat(above)), &[], None);
    }
    for run in [lists, objects] {
        std::thread::Builder::new().stack_size(1 << 20).spawn(run).unwrap().join().unwrap();
    }
}
