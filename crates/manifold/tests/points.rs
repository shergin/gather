//! Points seen from typed resolvers: what a field costs, what a key of a loader costs, and a
//! request that has not enough. The engine's tests cover the budget itself.

mod kit;

use std::sync::Arc;
use std::task::Poll;

use kit::*;
use manifold::*;

const SPENT: &str = "the request had not enough points left";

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

/// Finds users, each for `COST` points. The call itself is recorded, before its future is
/// polled.
struct Priced<const COST: u32, const SHARED: bool = true>(Calls);

impl<const COST: u32, const SHARED: bool> Loader for Priced<COST, SHARED> {
    type Key = i64;
    type Value = User;
    const SHARED: bool = SHARED;
    const COST: u32 = COST;
    fn load(&self, keys: &[i64]) -> impl Future<Output = Vec<Loaded<User>>> + Send {
        self.0.record(keys);
        std::future::ready(keys.iter().map(|&key| find_user(key)).collect())
    }
}

fn author<L: Loader<Key = i64>>(post: &Post, users: Lookup<L>) -> Load<L> {
    users.load(post.author)
}

async fn awaited_author<L: Loader<Key = i64, Value = User>>(post: &Post, users: Lookup<'_, L>) -> Result<Option<i64>, Failure> {
    Ok(users.get(post.author).await?.map(|user| user.id))
}

/// The keys and posts that a resolver went on with.
#[derive(Clone, Default)]
struct Answered(Calls);

impl Resource for Answered {}

/// `{ posts { <fields> } }`, and a position for users with their `id`.
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>, At<User>)) -> Op<Query> {
    let mut b = Operation::builder();
    let (query, post, user) = (b.position::<Query>(), b.position::<Post>(), b.position::<User>());
    b.field(query, "posts", post.list(), posts);
    b.field(user, "id", Ty::INT, user_id);
    fields(&mut b, post, user);
    Op::new(b, query)
}

/// The error of field `name` of post `post` that there were not the points for.
fn cut(post: usize, name: &str) -> String {
    format!(r#"field `{name}` was not resolved: {SPENT} @ ["posts",{post},"{name}"]"#)
}

/// The error of field `name` of post `post`, whose resolver was told that there are not the points
/// for a key that it waited for, and failed with that.
fn told(post: usize, name: &str) -> String {
    format!(r#"{SPENT} @ ["posts",{post},"{name}"]"#)
}

/// Compares the whole response. Every error is one of a request that ran out of points.
#[track_caller]
fn answers(response: &Response, data: &str, errors: &[String], spent: u64) {
    assert_eq!(text(response), (data.to_string(), errors.to_vec()));
    let why = (!errors.is_empty()).then_some(Cut::Points);
    assert_eq!((response.cut, response.unlisted, response.spent), (why, 0, spent));
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
}

fn points(context: &Context, points: u64) -> Request<'_> {
    Request::new(context).budget(Budget { points, ..Budget::UNLIMITED })
}

/// A context with one such loader, and its calls.
fn priced<const COST: u32, const SHARED: bool>() -> (Context, Calls) {
    let calls = Calls::default();
    (Context::new().with(Priced::<COST, SHARED>(calls.clone())), calls)
}

// ---- Fields -----------------------------------------------------------------------------

/// A resolver that awaits, a batch and a load each cost what their field says. A batch is
/// called once and costs as much as its parents.
#[test]
fn every_form_of_an_effect_has_a_cost() {
    async fn one(post: &Post) -> i64 {
        post.id
    }
    async fn batch(posts: Vec<&Post>) -> Vec<i64> {
        posts.iter().map(|post| post.id * 10).collect()
    }
    let op = posts_plan(|b, post, user| {
        b.field(post, "one", Ty::INT, one).cost(1);
        b.field(post, "batch", Ty::INT, batch).cost(10);
        b.field(post, "author", user.object(), author::<UserById>).cost(100);
    });
    let users = UserById::default();
    let calls = users.calls.clone();
    let (context, root) = (Context::new().with(users), query(&[7, 7, 8]));
    let object = |post: i64, batch: &str, author: &str| format!(r#"{{"one":{post},"batch":{batch},"author":{author}}}"#);
    let whole = format!(r#"{{"posts":[{},{},{}]}}"#, object(1, "10", r#"{"id":7}"#), object(2, "20", r#"{"id":7}"#), object(3, "30", r#"{"id":8}"#));
    answers(&op.run_with(&root, &context), &whole, &[], 333);
    answers(&block_on(op.start(&root, points(&context, 333))), &whole, &[], 333);
    assert_eq!(calls.get(), [[7, 8], [7, 8]]);

    // The field that loads is refused, so there is no key to load. The others are done.
    let nulls = format!(r#"{{"posts":[{},{},{}]}}"#, object(1, "10", "null"), object(2, "20", "null"), object(3, "30", "null"));
    answers(&block_on(op.start(&root, points(&context, 332))), &nulls, &[0, 1, 2].map(|post| cut(post, "author")), 33);
    assert_eq!(calls.get().len(), 2);
}

#[test]
#[should_panic(expected = "field `id` is not an effect, and only an effect has a cost")]
fn a_plain_resolver_has_no_cost() {
    posts_plan(|b, post, _| {
        b.field(post, "id", Ty::INT, |post: &Post| post.id).cost(1);
    });
}

// ---- Loaders ----------------------------------------------------------------------------

/// Three posts by two authors, whether the resolver returns the load or awaits it.
#[test]
fn a_loader_is_paid_for_every_key_of_a_call() {
    let root = query(&[7, 7, 8]);
    let loads = [
        posts_plan(|b, post, user| {
            b.field(post, "author", user.object(), author::<Priced<4>>);
        }),
        posts_plan(|b, post, user| {
            b.field(post, "author", user.object(), author::<Priced<4, false>>);
        }),
    ];
    let awaits = [
        posts_plan(|b, post, _| {
            b.field(post, "author", Ty::INT, awaited_author::<Priced<4>>);
        }),
        posts_plan(|b, post, _| {
            b.field(post, "author", Ty::INT, awaited_author::<Priced<4, false>>);
        }),
    ];
    let (both, all) = (r#"{"posts":[{"author":{"id":7}},{"author":{"id":7}},{"author":{"id":8}}]}"#, r#"{"posts":[{"author":7},{"author":7},{"author":8}]}"#);
    let null = r#"{"posts":[{"author":null},{"author":null},{"author":null}]}"#;
    // A load is a field that the request did not get to. A resolver that waits is told.
    let refused = [cut, told].map(|error| [0, 1, 2].map(|post| error(post, "author")));
    for (ops, whole, refused) in [(loads, both, &refused[0]), (awaits, all, &refused[1])] {
        let [shared, unshared] = &ops;
        // Distinct keys if the loader is shared, and every key if it is not.
        for (op, (context, calls), keys) in [(shared, priced::<4, true>(), vec![7, 8]), (unshared, priced::<4, false>(), vec![7, 7, 8])] {
            let cost = 4 * keys.len() as u64;
            answers(&op.run_with(&root, &context), whole, &[], cost);
            answers(&block_on(op.start(&root, points(&context, cost))), whole, &[], cost);
            assert_eq!(calls.get(), [&keys[..], &keys[..]]);
            // One point fewer, and the loader is not called. The request answers at once.
            let mut request = Stepped::new(op.start(&root, points(&context, cost - 1)));
            let Poll::Ready(response) = request.poll() else { panic!("a request that is cut short answers at once") };
            answers(&response, null, refused, 0);
            assert_eq!(calls.get().len(), 2);
        }
    }
}

/// A loader without a cost is free, and is called by a request that has no points.
#[test]
fn a_loader_is_free_unless_it_says_otherwise() {
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "editor", user.object(), author::<Priced<0>>);
    });
    let users = UserById::default();
    let calls = users.calls.clone();
    let (context, free) = priced::<0, true>();
    let context = context.with(users);
    let response = block_on(op.start(&query(&[7]), points(&context, 0)));
    answers(&response, r#"{"posts":[{"author":{"id":7},"editor":{"id":7}}]}"#, &[], 0);
    assert_eq!((calls.get(), free.get()), (vec![vec![7]], vec![vec![7]]));
}

/// Each post asks for its author and then for the next user. The second call has the keys that
/// are new, and only they are paid for.
#[test]
fn a_second_call_is_paid_for_its_new_keys() {
    async fn next(post: &Post, users: Lookup<'_, Priced<4>>, answered: &Answered) -> Result<Option<i64>, Failure> {
        let first = users.get(post.author).await?.unwrap().id;
        answered.0.record(&[first]);
        Ok(users.get(first + 1).await?.map(|user| user.id))
    }
    let op = posts_plan(|b, post, _| {
        b.field(post, "next", Ty::INT, next);
    });
    let root = query(&[7, 8]);
    for budget in [12, 11, 7] {
        let (context, calls) = priced::<4, true>();
        let answered = Answered::default();
        let context = context.with(answered.clone());
        let response = block_on(op.start(&root, points(&context, budget)));
        match budget {
            12 => {
                answers(&response, r#"{"posts":[{"next":8},{"next":9}]}"#, &[], 12);
                assert_eq!(calls.get(), [vec![7, 8], vec![9]]);
            }
            // User 8 was there, and the first post has it. The second waits for user 9, and is told
            // that there are not the points.
            11 => {
                answers(&response, r#"{"posts":[{"next":8},{"next":null}]}"#, &[told(1, "next")], 8);
                assert_eq!(calls.get(), [[7, 8]]);
            }
            _ => {
                answers(&response, r#"{"posts":[{"next":null},{"next":null}]}"#, &[told(0, "next"), told(1, "next")], 0);
                assert!(calls.get().is_empty());
            }
        }
        assert_eq!(answered.0.get().len(), if budget == 7 { 0 } else { 2 });
    }
}

/// The one resolver there is awaits a key that there are no points for. Nothing would ever wake
/// the request, so the resolver is told, in the same poll, and fails with what it is told.
#[test]
fn a_refused_call_ends_the_request_at_once() {
    async fn name(_: &Query, users: Lookup<'_, Priced<1>>) -> Result<Option<String>, Failure> {
        Ok(users.get(1).await?.map(|user| user.name.clone()))
    }
    let mut b = Operation::builder();
    let root = b.position::<Query>();
    b.field(root, "name", Ty::STRING, name);
    let op = Op::new(b, root);
    let (context, calls) = priced::<1, true>();
    let query = query(&[]);
    let mut request = Stepped::new(op.start(&query, points(&context, 0)));
    let Poll::Ready(response) = request.poll() else { panic!("a request that is cut short answers at once") };
    let expected = format!(r#"{SPENT} @ ["name"]"#);
    answers(&response, r#"{"name":null}"#, &[expected], 0);
    assert!(calls.get().is_empty());
    answers(&block_on(op.start(&query, points(&context, 1))), r#"{"name":"u1"}"#, &[], 1);
}

/// Futures that wait for keys which were not paid for are told, each once, and go on. A resolver
/// that waits for something else is waited for. The loader is not called, and the response of a
/// request whose resolvers do without it lacks nothing.
#[test]
fn what_waits_for_a_refused_call_goes_on_without_it() {
    struct Turn(Arc<Gate>, Tally);
    impl Resource for Turn {}
    async fn waiting(post: &Post, users: Lookup<'_, Priced<4>>, turn: &Turn, answered: &Answered) -> i64 {
        let _token = turn.1.token("future");
        let failure = users.get(post.author).await.unwrap_err();
        assert_eq!(failure, Failure::from(SPENT).of_kind(ErrorKind::Cut));
        answered.0.record(&[post.id]);
        post.id
    }
    async fn slow(post: &Post, turn: &Turn) -> i64 {
        let _token = turn.1.token("other");
        turn.0.wait(post.id).await;
        post.id
    }
    let op = posts_plan(|b, post, _| {
        b.field(post, "waiting", Ty::INT, waiting);
        b.field(post, "slow", Ty::INT, slow);
    });
    let (context, calls) = priced::<4, true>();
    let (tally, answered) = (Tally::default(), Answered::default());
    let gate = Arc::<Gate>::default();
    let context = context.with(Turn(gate.clone(), tally.clone())).with(answered.clone());
    let root = query(&[7, 8]);
    let mut request = Stepped::new(op.start(&root, points(&context, 7)));
    request.expect_parked();
    assert_eq!(answered.0.get(), [[1], [2]]);
    gate.open(2);
    request.expect_parked();
    gate.open(1);
    answers(&request.expect_done(), r#"{"posts":[{"waiting":1,"slow":1},{"waiting":2,"slow":2}]}"#, &[], 0);
    drop(request);
    assert_eq!((tally.made("future"), tally.made("other")), (2, 2));
    tally.assert_each_dropped_once();
    assert!(calls.get().is_empty());
}

/// A field that loads costs what it says for every post, and its loader for every key. Two
/// loaders hold keys, and the second is not called after the first one's refusal, though it is
/// free.
#[test]
fn a_field_and_its_loader_add_up() {
    let op = posts_plan(|b, post, user| {
        b.field(post, "author", user.object(), author::<Priced<4>>).cost(1);
        b.field(post, "editor", user.object(), author::<UserById>);
    });
    let root = query(&[7, 7, 8]);
    let run = |budget| {
        let users = UserById::default();
        let free = users.calls.clone();
        let (context, calls) = priced::<4, true>();
        let context = context.with(users);
        (block_on(op.start(&root, points(&context, budget))), calls.get().len(), free.get().len())
    };
    let object = |id: i64| format!(r#"{{"author":{{"id":{id}}},"editor":{{"id":{id}}}}}"#);
    let (response, calls, free) = run(11);
    answers(&response, &format!(r#"{{"posts":[{},{},{}]}}"#, object(7), object(7), object(8)), &[], 3 + 8);
    assert_eq!((calls, free), (1, 1));

    let nulls = format!(r#"{{"posts":[{}]}}"#, [r#"{"author":null,"editor":null}"#; 3].join(","));
    let expected = [0, 1, 2].map(|post| [cut(post, "author"), cut(post, "editor")]).concat();
    let (response, calls, free) = run(10);
    answers(&response, &nulls, &expected, 3);
    assert_eq!((calls, free), (0, 0));
}

/// Every root field of a mutation has loads of its own, and all are paid from one budget.
#[test]
fn a_mutation_pays_for_every_field() {
    struct Mutation;
    fn step<const KEY: i64>(_: &Mutation, users: Lookup<Priced<4>>) -> Load<Priced<4>> {
        users.load(KEY)
    }
    let mut b = Operation::builder();
    let (root, user) = (b.position::<Mutation>(), b.position::<User>());
    b.field(root, "a", user.object(), step::<1>).cost(1);
    b.field(root, "b", user.object(), step::<1>);
    b.field(root, "c", user.object(), step::<2>);
    b.field(user, "id", Ty::INT, user_id);
    let op = Op::new(b, root);
    for (budget, expected, refused, spent) in [
        (13, r#"{"a":{"id":1},"b":{"id":1},"c":{"id":2}}"#, &[][..], 13),
        (12, r#"{"a":{"id":1},"b":{"id":1},"c":null}"#, &["c"], 9),
        (8, r#"{"a":{"id":1},"b":null,"c":null}"#, &["b", "c"], 5),
    ] {
        let (context, calls) = priced::<4, true>();
        let expected_errors: Vec<String> = refused.iter().map(|key| format!(r#"field `{key}` was not resolved: {SPENT} @ ["{key}"]"#)).collect();
        answers(&op.run_serial(&Mutation, points(&context, budget)), expected, &expected_errors, spent);
        assert_eq!(calls.get().len(), 3 - refused.len());
    }
}
