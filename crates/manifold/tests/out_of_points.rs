//! Loads of a request that has run out of points: what was sent is waited for, what was not is
//! refused, and a resolver that asks for more is told. The engine's tests of the same name cover the
//! rules, and `points.rs` what is charged. Every test has a time limit, as they do.

mod kit;

use std::sync::Arc;
use std::task::Poll;

use kit::*;
use manifold::*;

const SPENT: &str = "the request had not enough points left";
const STOPPED: &str = "the request was stopped";

struct Query {
    posts: Vec<Post>,
}

/// Its author is who its key is.
struct Post {
    author: i64,
}

fn query(authors: &[i64]) -> Query {
    Query { posts: authors.iter().map(|&author| Post { author }).collect() }
}

/// Costs more than any request here has.
struct Dear;

impl Loader for Dear {
    type Key = i64;
    type Value = User;
    const COST: u32 = 1_000;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        panic!("{keys:?} were not paid for");
    }
}

/// What the resolvers of a test wait for, and what they went on with.
#[derive(Clone, Default)]
struct Turns {
    gate: Arc<Gate>,
    told: Calls,
}

impl Resource for Turns {}

/// `{ posts { <fields> } }`, and a position for users with their `id` and an effect `hello`.
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>, At<User>)) -> Op<Query> {
    let mut b = Operation::builder();
    let (query, post, user) = (b.position::<Query>(), b.position::<Post>(), b.position::<User>());
    b.field(query, "posts", post.list(), by_ref(|query: &Query| &query.posts));
    b.field(user, "id", Ty::INT, user_id);
    b.field(user, "hello", Ty::STRING, hello);
    fields(&mut b, post, user);
    Op::new(b, query)
}

/// A load as data.
fn author<L: Loader<Key = i64>>(post: &Post, users: Lookup<L>) -> Load<L> {
    users.load(post.author)
}

/// The id of whom a resolver finds, or the failure as it is told.
async fn awaited<L: Loader<Key = i64, Value = User>>(post: &Post, users: Lookup<'_, L>) -> Result<Option<i64>, Failure> {
    Ok(users.get(post.author).await?.map(|user| user.id))
}

/// The same, where a failure is handled: it is -1.
async fn handled<L: Loader<Key = i64, Value = User>>(post: &Post, users: Lookup<'_, L>) -> i64 {
    match users.get(post.author).await {
        Ok(user) => user.map_or(0, |user| user.id),
        Err(failure) => {
            assert_eq!(failure, Failure::from(SPENT).of_kind(ErrorKind::Cut));
            -1
        }
    }
}

struct Bench {
    context: Context,
    /// The calls of the loader of users, which each wait for their first key.
    calls: Calls,
    gate: Arc<Gate>,
    turns: Turns,
    ran: Ran,
}

impl Bench {
    fn new() -> Bench {
        let (gate, turns, ran) = (Arc::<Gate>::default(), Turns::default(), Ran::default());
        let users = UserById { gate: Some(gate.clone()), ..UserById::default() };
        let calls = users.calls.clone();
        Bench { context: Context::new().with(users).with(Dear).with(turns.clone()).with(ran.clone()), calls, gate, turns, ran }
    }

    fn request(&self) -> Request<'_> {
        Request::new(&self.context).budget(Budget { points: 10, ..Budget::UNLIMITED })
    }
}

/// Compares the whole response. Every error is of a request that was cut short, and `why`.
#[track_caller]
fn answers(response: &Response, posts: &[String], errors: &[String], why: Option<Cut>) {
    let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
    check(response, &format!(r#"{{"posts":[{}]}}"#, posts.join(",")), &errors);
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
    assert_eq!((response.cut, response.spent), (why, 0));
}

/// The error of field `path` below post `post` that the request did not get to.
fn cut(post: usize, path: &str) -> String {
    let name = path.rsplit('"').nth(1).unwrap();
    format!(r#"field `{name}` was not resolved: {SPENT} @ ["posts",{post},{path}]"#)
}

/// The error of field `name` of post `post`, whose resolver failed with what it was told.
fn told(post: usize, name: &str) -> String {
    format!(r#"{SPENT} @ ["posts",{post},"{name}"]"#)
}

/// A call of one loader is out when another is refused. The call is waited for, and its users are in the
/// answer, for a load and for a resolver that awaits them, with their pure fields. What is below them
/// does not start, though it is free. What waited for the other loader is refused.
#[test]
fn a_call_that_is_out_is_waited_for() {
    in_time(|| {
        for patient in [false, true] {
            let op = posts_plan(|b, post, user| {
                b.field(post, "author", user.object(), author::<UserById>);
                b.field(post, "awaited", Ty::INT, awaited::<UserById>);
                b.field(post, "dear", user.object(), author::<Dear>);
                b.field(post, "dearAwaited", Ty::INT, awaited::<Dear>);
                b.field(post, "dearHandled", Ty::INT, handled::<Dear>);
            });
            let (bench, root) = (Bench::new(), query(&[7, 0, 7]));
            let request = if patient { bench.request().patient() } else { bench.request() };
            let mut task = Stepped::new(op.start(&root, request));
            task.expect_parked();
            assert_eq!(bench.calls.get(), [[7, 0]]);
            bench.gate.open(7);
            let seven = r#"{"author":{"id":7,"hello":null},"awaited":7,"dear":null,"dearAwaited":null,"dearHandled":-1}"#.to_owned();
            let none = r#"{"author":null,"awaited":null,"dear":null,"dearAwaited":null,"dearHandled":-1}"#.to_owned();
            let errors = |post| [cut(post, r#""author","hello""#), cut(post, r#""dear""#), told(post, "dearAwaited")];
            let errors = [&errors(0)[..], &errors(1)[1..], &errors(2)].concat();
            answers(&task.expect_done(), &[seven.clone(), none, seven], &errors, Some(Cut::Points));
            assert_eq!((bench.calls.get().len(), bench.ran.0.get().len()), (1, 0));
        }
    });
}

/// The loader that is refused was asked first, and the other holds keys too, which would cost nothing:
/// it is not called, and those who wait for it are told.
#[test]
fn a_loader_that_is_free_is_refused_as_well() {
    in_time(|| {
        let op = posts_plan(|b, post, user| {
            b.field(post, "dear", user.object(), author::<Dear>);
            b.field(post, "author", user.object(), author::<UserById>);
            b.field(post, "awaited", Ty::INT, awaited::<UserById>);
            b.field(post, "handled", Ty::INT, handled::<UserById>);
        });
        let (bench, root) = (Bench::new(), query(&[7, 8]));
        let Poll::Ready(response) = Stepped::new(op.start(&root, bench.request())).poll() else { panic!("nothing is in flight") };
        let post = r#"{"dear":null,"author":null,"awaited":null,"handled":-1}"#.to_owned();
        let errors = [0, 1].map(|post| [cut(post, r#""dear""#), cut(post, r#""author""#), told(post, "awaited")]).concat();
        answers(&response, &[post.clone(), post], &errors, Some(Cut::Points));
        assert!(bench.calls.get().is_empty());
    });
}

/// One loader has a call out when the keys of its next call are refused. The call comes back later: it
/// has the results of the keys that it was for, for whoever asked for them, also those who came with the
/// keys that were refused. Of these a load is a field that the request did not get to.
#[test]
fn a_loader_that_is_refused_while_a_call_of_its_is_out() {
    in_time(|| {
        /// Each call waits for its first key.
        struct Paid(Arc<Gate>, Calls);
        impl Loader for Paid {
            type Key = i64;
            type Value = User;
            const COST: u32 = 4;

            async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
                self.1.record(keys);
                self.0.wait(keys[0]).await;
                keys.iter().map(|&key| find_user(key)).collect()
            }
        }
        async fn later(_: &Post, turns: &Turns) -> Vec<Post> {
            turns.gate.wait(1).await;
            [9, 7].map(|author| Post { author }).into()
        }
        let op = posts_plan(|b, post, _| {
            let (later_post, user) = (b.position::<Post>(), b.position::<User>());
            b.field(user, "id", Ty::INT, user_id);
            b.field(post, "author", user.object(), author::<Paid>);
            b.field(post, "later", later_post.list(), later);
            b.field(later_post, "author", user.object(), author::<Paid>);
            b.field(later_post, "awaited", Ty::INT, awaited::<Paid>);
        });
        let (bench, root, calls) = (Bench::new(), query(&[7]), Calls::default());
        let context = bench.context.clone().with(Paid(bench.gate.clone(), calls.clone()));
        let mut task = Stepped::new(op.start(&root, Request::new(&context).budget(Budget { points: 7, ..Budget::UNLIMITED })));
        task.expect_parked();
        bench.turns.gate.open(1);
        task.expect_parked();
        bench.gate.open(7);
        let response = task.expect_done();
        let errors = [cut(0, r#""later",0,"author""#), format!(r#"{SPENT} @ ["posts",0,"later",0,"awaited"]"#)];
        check(&response, r#"{"posts":[{"author":{"id":7},"later":[{"author":null,"awaited":null},{"author":{"id":7},"awaited":7}]}]}"#, &errors.each_ref().map(String::as_str));
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
        assert_eq!((response.cut, response.spent), (Some(Cut::Points), 4));
        assert_eq!(calls.get(), [[7]]);
    });
}

/// A resolver was waiting for something else when the points ran out, and asks a loader only then. It
/// has what was found before, or is on its way; a key that nobody asked for before is refused, and so is
/// one that was refused, at once, each time it is asked for.
#[test]
fn a_resolver_that_asks_after_the_points_ran_out() {
    in_time(|| {
        async fn late(post: &Post, users: Lookup<'_, UserById>, turns: &Turns) -> Vec<i64> {
            turns.gate.wait(post.author).await;
            let mut found = Vec::new();
            for key in [7, 8, 20, 20, 8] {
                found.push(users.get(key).await.map_or(-1, |user| user.unwrap().id));
                turns.told.record(&[post.author, key]);
            }
            found
        }
        async fn late_and_fails(post: &Post, users: Lookup<'_, UserById>, turns: &Turns) -> Result<Option<i64>, Failure> {
            turns.gate.wait(post.author).await;
            Ok(users.get(post.author + 30).await?.map(|user| user.id))
        }
        async fn soon(post: &Post, users: Lookup<'_, UserById>) -> Option<i64> {
            // The first call is for 7. The second is for 8, when 7 has come.
            let first = users.get(7).await.ok()??.id;
            users.get(first + post.author).await.ok()?.map(|user| user.id)
        }
        // The request is closed by `dear`, once the test has it ask.
        let op = posts_plan(|b, post, user| {
            b.field(post, "soon", Ty::INT, soon);
            b.field(post, "late", Ty::INT.list(), late);
            b.field(post, "fails", Ty::INT, late_and_fails);
            b.field(post, "dear", user.object(), async |post: &Post, dear: Lookup<'_, Dear>, turns: &Turns| -> Option<User> {
                turns.gate.wait(100).await;
                let _ = dear.get(post.author).await;
                None
            });
        });
        let (bench, root) = (Bench::new(), query(&[1]));
        let mut task = Stepped::new(op.start(&root, bench.request()));
        task.expect_parked();
        bench.gate.open(7);
        task.expect_parked();
        assert_eq!(bench.calls.get(), [[7], [8]]);
        // Key 7 was found, and 8 is on its way. Now the points run out.
        bench.turns.gate.open(100);
        task.expect_parked();
        bench.turns.gate.open(1);
        task.expect_parked();
        assert_eq!(bench.turns.told.get(), [[1, 7]], "it waits for 8, which was sent");
        bench.gate.open(8);
        let post = r#"{"soon":8,"late":[7,8,-1,-1,8],"fails":null,"dear":null}"#.to_owned();
        answers(&task.expect_done(), &[post], &[told(0, "fails")], Some(Cut::Points));
        assert_eq!(bench.calls.get(), [[7], [8]]);
        assert_eq!(bench.turns.told.get().len(), 5);
    });
}

/// Objects that arrive after the points ran out have their pure fields and nothing else. A load is an
/// effect, and does not start, though its key was found by then and it would ask for nothing.
#[test]
fn loads_of_objects_that_arrive_do_not_start() {
    in_time(|| {
        async fn arrives(post: &Post, turns: &Turns) -> Vec<User> {
            turns.gate.wait(1).await;
            vec![User { id: post.author, name: "late".to_owned() }]
        }
        let op = posts_plan(|b, post, user| {
            let arrived = b.position::<User>();
            b.field(post, "author", user.object(), author::<UserById>);
            b.field(post, "arrives", arrived.list(), arrives);
            b.field(post, "dear", user.object(), author::<Dear>);
            b.field(arrived, "name", Ty::STRING, user_name);
            // Its key is known, and found by then.
            b.field(arrived, "again", user.object(), |user: &User, users: Lookup<UserById>| users.load(user.id));
            b.field(arrived, "getAgain", Ty::INT, async |user: &User, users: Lookup<'_, UserById>| users.get(user.id).await.map(|user| user.unwrap().id));
        });
        let (bench, root) = (Bench::new(), query(&[7]));
        let mut task = Stepped::new(op.start(&root, bench.request()));
        task.expect_parked();
        bench.gate.open(7);
        task.expect_parked();
        bench.turns.gate.open(1);
        let post = r#"{"author":{"id":7,"hello":null},"arrives":[{"name":"late","again":null,"getAgain":null}],"dear":null}"#.to_owned();
        let errors = [cut(0, r#""author","hello""#), cut(0, r#""arrives",0,"again""#), cut(0, r#""arrives",0,"getAgain""#), cut(0, r#""dear""#)];
        answers(&task.expect_done(), &[post], &errors, Some(Cut::Points));
    });
}

/// A call is out when the points run out, and then the request is stopped: the call is dropped, and the
/// stop is the reason for whatever is missing, also for what was refused before. What a resolver was
/// told by then stays what it was told.
#[test]
fn a_stop_while_a_call_is_out() {
    in_time(|| {
        let op = posts_plan(|b, post, user| {
            b.field(post, "author", user.object(), author::<UserById>);
            b.field(post, "dear", user.object(), author::<Dear>);
            b.field(post, "told", Ty::INT, awaited::<Dear>);
        });
        let (bench, root, stop) = (Bench::new(), query(&[7]), Stop::new());
        let mut task = Stepped::new(op.start(&root, bench.request().stop(&stop)));
        task.expect_parked();
        stop.now();
        let errors = ["author", "dear"].map(|name| format!(r#"field `{name}` was not resolved: {STOPPED} @ ["posts",0,"{name}"]"#));
        answers(&task.expect_done(), &[r#"{"author":null,"dear":null,"told":null}"#.to_owned()], &[&errors[..], &[told(0, "told")]].concat(), Some(Cut::Stop));
    });
}

/// A mutation whose first field awaits a loader that is refused. It handles that, and the fields after
/// it are not begun all the same.
#[test]
fn a_mutation_that_is_refused_a_load() {
    in_time(|| {
        struct Mutation;
        let mut b = Operation::builder();
        let (root, user) = (b.position::<Mutation>(), b.position::<User>());
        b.field(root, "first", Ty::BOOLEAN, async |_: &Mutation, users: Lookup<'_, Dear>| users.get(1).await.is_ok());
        b.field(root, "second", user.object(), |_: &Mutation, users: Lookup<UserById>| users.load(7));
        b.field(user, "id", Ty::INT, user_id);
        let op = Op::new(b, root);
        let bench = Bench::new();
        let response = op.run_serial(&Mutation, bench.request());
        check(&response, r#"{"first":false,"second":null}"#, &[&format!(r#"field `second` was not resolved: {SPENT} @ ["second"]"#)]);
        assert_eq!((response.cut, response.spent), (Some(Cut::Points), 0));
        assert!(bench.calls.get().is_empty());
    });
}

/// A subscription's opener that awaits a loader it has not the points for is told, and the refusal has the
/// failure, which says that the request was cut short.
#[test]
fn a_subscription_that_is_refused_a_load() {
    in_time(|| {
        let mut b = Schema::builder();
        let (query, subscription) = (b.object::<Query>("Query"), b.object::<Query>("Subscription"));
        b.field(query, "posts", INT, |query: &Query| query.posts.len() as i32);
        b.subscribe(subscription, "told", INT, async |_: &Query, users: Lookup<'_, Dear>| -> Result<EventStream<i32>, Failure> {
            users.get(1).await?;
            Ok(EventStream::of([1]))
        });
        b.subscribe(subscription, "handled", INT, async |_: &Query, users: Lookup<'_, Dear>| EventStream::of([if users.get(1).await.is_err() { -1 } else { 1 }]));
        let service = b.build().unwrap().serve().query(self::query(&[])).subscription(self::query(&[])).build().unwrap();
        let bench = Bench::new();
        let Err(refusal) = block_on(service.subscribe("subscription { told }", None, None, bench.request())) else { panic!("there are not the points") };
        let failure = refusal.errors[0].failure().unwrap();
        assert_eq!((refusal.errors[0].message(), failure.kind, failure.path_json()), (SPENT, ErrorKind::Cut, r#"["told"]"#.to_owned()));
        assert_eq!(failure.place.map(|place| (place.line, place.column)), Some((1, 16)));
        let mut events = block_on(service.subscribe("subscription { handled }", None, None, bench.request())).unwrap();
        assert_eq!(block_on(events.next()).unwrap().to_json(), br#"{"data":{"handled":-1}}"#);
    });
}
