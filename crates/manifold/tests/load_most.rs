//! `Loader::MOST`: a loader that takes no more keys than so many at once. Which keys go out in which
//! call, that the calls do not wait for one another, and that each of them is a call like any other
//! for what it costs, for how it fails and for who waits for it.

mod kit;

use std::collections::BTreeSet;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use kit::*;
use manifold::*;

const SPENT: &str = "the request had not enough points left";
const STOPPED: &str = "the request was stopped";

/// Finds users as [`UserById`] does, for at most `MOST` keys at once. A call waits for its first key
/// if there is a gate.
#[derive(Clone, Default)]
struct Parts<const MOST: usize, const SHARED: bool = true, const COST: u32 = 0> {
    calls: Calls,
    gate: Option<Arc<Gate>>,
}

impl<const MOST: usize, const SHARED: bool, const COST: u32> Loader for Parts<MOST, SHARED, COST> {
    type Key = i64;
    type Value = User;
    const SHARED: bool = SHARED;
    const COST: u32 = COST;
    const MOST: usize = MOST;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.calls.record(keys);
        if let Some(gate) = &self.gate {
            gate.wait(keys[0]).await;
        }
        keys.iter().map(|&key| find_user(key)).collect()
    }
}

/// A context with such a loader, whose calls wait.
fn gated<const MOST: usize, const SHARED: bool, const COST: u32>() -> (Context, Calls, Arc<Gate>) {
    let (calls, gate) = (Calls::default(), Arc::<Gate>::default());
    (Context::new().with(Parts::<MOST, SHARED, COST> { calls: calls.clone(), gate: Some(gate.clone()) }).with(Ran::default()), calls, gate)
}

// ---- Plans ------------------------------------------------------------------------------

struct Query {
    posts: Vec<Post>,
}

/// Its author is who its key is.
struct Post {
    author: i64,
}

fn query(authors: impl IntoIterator<Item = i64>) -> Query {
    Query { posts: authors.into_iter().map(|author| Post { author }).collect() }
}

/// `{ posts { <fields> } }`
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>)) -> Op<Query> {
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Query>(), b.position::<Post>());
    b.field(query, "posts", post.list(), by_ref(|query: &Query| &query.posts));
    fields(&mut b, post);
    Op::new(b, query)
}

/// A position for users with their `id`, and an effect `hello` that says for whom it ran.
fn user_position(b: &mut OperationBuilder) -> At<User> {
    let user = b.position::<User>();
    b.field(user, "id", Ty::INT, user_id);
    b.field(user, "hello", Ty::STRING, hello);
    user
}

fn author<L: Loader<Key = i64>>(post: &Post, users: Lookup<L>) -> Load<L> {
    users.load(post.author)
}

async fn awaited<L: Loader<Key = i64, Value = User>>(post: &Post, users: Lookup<'_, L>) -> Result<Option<i64>, Failure> {
    Ok(users.get(post.author).await?.map(|user| user.id))
}

/// `{ posts { author { id hello } } }`
fn as_data<L: Loader<Key = i64, Value = User>>() -> Op<Query> {
    posts_plan(|b, post| {
        let user = user_position(b);
        b.field(post, "author", user.object(), author::<L>);
    })
}

/// `{ posts { author } }`, where the author is an id that the resolver awaits.
fn by_get<L: Loader<Key = i64, Value = User>>() -> Op<Query> {
    posts_plan(|b, post| _ = b.field(post, "author", Ty::INT, awaited::<L>))
}

fn user_json(id: i64) -> String {
    format!(r#"{{"id":{id},"hello":"hi {id}"}}"#)
}

/// One of the two with the JSON of an author in its response.
type Form = (Op<Query>, fn(i64) -> String);

/// The response to either of the two: what each post has as its author.
fn posts_json(authors: impl IntoIterator<Item = String>) -> String {
    let posts: Vec<String> = authors.into_iter().map(|author| format!(r#"{{"author":{author}}}"#)).collect();
    format!(r#"{{"posts":[{}]}}"#, posts.join(","))
}

/// Compares the whole response.
#[track_caller]
fn answers(response: &Response, data: &str, errors: &[String]) {
    assert_eq!(text(response), (data.to_owned(), errors.to_vec()));
}

fn chunks(keys: &[i64], most: usize) -> Vec<Vec<i64>> {
    keys.chunks(most).map(<[i64]>::to_vec).collect()
}

// ---- Which keys go out in which call ----------------------------------------------------

/// Runs both forms for so many distinct keys, each asked for twice, and compares the calls.
#[track_caller]
fn check_calls<const MOST: usize>(counts: &[i64]) {
    let forms: [Form; 2] = [(as_data::<Parts<MOST>>(), user_json), (by_get::<Parts<MOST>>(), |id| id.to_string())];
    for (op, json) in &forms {
        for &count in counts {
            let (loader, keys) = (Parts::<MOST>::default(), (1..=count).rev().collect::<Vec<_>>());
            let calls = loader.calls.clone();
            let root = query(keys.iter().chain(&keys).copied());
            let response = op.run_with(&root, &Context::new().with(loader).with(Ran::default()));
            answers(&response, &posts_json(root.posts.iter().map(|post| json(post.author))), &[]);
            assert_eq!(calls.get(), chunks(&keys, MOST), "{count} keys, {MOST} at most");
        }
    }
}

/// None for no keys, one for as many as it takes, and one more for each key beyond: each is as full as
/// it can be, with the keys in the order in which they were asked for.
#[test]
fn a_call_takes_as_many_keys_as_it_may() {
    check_calls::<1>(&[0, 1, 2, 5]);
    check_calls::<2>(&[0, 1, 2, 3, 4, 5]);
    check_calls::<3>(&[0, 1, 2, 3, 4, 6, 7, 100]);
    // Keys are found by hashing beyond 16 of them.
    check_calls::<16>(&[15, 16, 17, 32, 33]);
    check_calls::<17>(&[16, 17, 18, 1000]);
    check_calls::<{ usize::MAX }>(&[0, 1, 1000]);
}

/// A loader that does not say is given all there are at once.
#[test]
fn a_loader_takes_any_number_unless_it_says_otherwise() {
    assert_eq!(<UserById as Loader>::MOST, usize::MAX);
    let users = UserById::default();
    let calls = users.calls.clone();
    let response = as_data::<UserById>().run_with(&query(1..=1000), &Context::new().with(users).with(Ran::default()));
    answers(&response, &posts_json((1..=1000).map(user_json)), &[]);
    assert_eq!(calls.get(), [(1..=1000).collect::<Vec<_>>()]);
}

/// A loader that is not shared counts a key as often as it is asked for, and gives it to each who asked
/// from the call that it was in.
#[test]
fn a_loader_that_is_not_shared() {
    let authors = [7, 7, 7, 8, 7];
    let forms: [Form; 2] = [(as_data::<Parts<2, false>>(), user_json), (by_get::<Parts<2, false>>(), |id| id.to_string())];
    for (op, json) in forms {
        let (context, calls, gate) = gated::<2, false, 0>();
        let root = query(authors);
        let mut request = op.task(&root, &context);
        request.expect_parked();
        assert_eq!(calls.get(), [vec![7, 7], vec![7, 8], vec![7]]);
        gate.open(7);
        answers(&request.expect_done(), &posts_json(authors.map(json)), &[]);
        let ran = context.get::<Ran>().unwrap().0.flat();
        assert!(ran.is_empty() || sorted(ran) == [7, 7, 7, 7, 8], "each has a user of its own");
    }
}

/// Both forms, from two fields that go to two positions, fill the same calls.
#[test]
fn whoever_asks_the_keys_are_in_one_queue() {
    let op = posts_plan(|b, post| {
        let (user, next) = (user_position(b), user_position(b));
        b.field(post, "author", user.object(), author::<Parts<3>>);
        b.field(post, "awaited", Ty::INT, awaited::<Parts<3>>);
        b.field(post, "next", next.object(), |post: &Post, users: Lookup<Parts<3>>| users.load(post.author + 1));
        b.field(post, "afterNext", Ty::INT, async |post: &Post, users: Lookup<'_, Parts<3>>| users.get(post.author + 2).await.map(|user| user.unwrap().id));
    });
    let (context, calls, gate) = gated::<3, true, 0>();
    let root = query([1, 2, 5]);
    let mut request = op.task(&root, &context);
    request.expect_parked();
    // The authors, the next of each, and then those after them that are neither.
    assert_eq!(sorted(calls.flat()), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(calls.get().iter().map(Vec::len).collect::<Vec<_>>(), [3, 3, 1]);
    for first in gate.waiting() {
        gate.open(first);
    }
    let post = |id: i64| format!(r#"{{"author":{},"awaited":{id},"next":{},"afterNext":{}}}"#, user_json(id), user_json(id + 1), id + 2);
    answers(&request.expect_done(), &format!(r#"{{"posts":[{},{},{}]}}"#, post(1), post(2), post(5)), &[]);
}

/// What is asked for while calls are out joins them where its key is in one of them, and goes out in
/// calls of its own where it is new.
#[test]
fn a_key_that_is_asked_for_again_while_it_is_out() {
    struct Later(Arc<Gate>);
    impl Resource for Later {}
    async fn later(_: &Post, later: &Later) -> Vec<Post> {
        later.0.wait(0).await;
        [4, 6, 5, 7, 1, 8, 6].map(|author| Post { author }).into()
    }
    let op = posts_plan(|b, post| {
        let (user, later_post) = (user_position(b), b.position::<Post>());
        b.field(post, "author", user.object(), author::<Parts<2>>);
        b.field(post, "later", later_post.list(), later);
        b.field(later_post, "author", user.object(), author::<Parts<2>>);
        b.field(later_post, "awaited", Ty::INT, awaited::<Parts<2>>);
    });
    let (context, calls, gate) = gated::<2, true, 0>();
    let (events, root) = (Arc::<Gate>::default(), query(1..=5));
    let context = context.with(Later(events.clone()));
    let mut request = op.task(&root, &context);
    request.expect_parked();
    assert_eq!(calls.get(), [vec![1, 2], vec![3, 4], vec![5]]);
    events.open(0);
    request.expect_parked();
    assert_eq!(calls.get()[3..], [vec![6, 7], vec![8]], "the keys that are out are not sent again");
    // The later ones come back first, and the one call that both wait for last.
    for first in [8, 6, 5, 1, 3] {
        assert!(calls.get().len() == 5 && gate.waiting().contains(&first));
        gate.open(first);
        if first != 3 {
            request.expect_parked();
        }
    }
    let later = [4, 6, 5, 7, 1, 8, 6].map(|id| format!(r#"{{"author":{},"awaited":{id}}}"#, user_json(id))).join(",");
    let posts: Vec<String> = (1..=5).map(|id| format!(r#"{{"author":{},"later":[{later}]}}"#, user_json(id))).collect();
    answers(&request.expect_done(), &format!(r#"{{"posts":[{}]}}"#, posts.join(",")), &[]);
    assert_eq!(calls.get().len(), 5);
    // All of them were at one position, and each was greeted once.
    assert_eq!(sorted(context.get::<Ran>().unwrap().0.flat()), (1..=8).collect::<Vec<_>>());
}

// ---- Calls beside one another -----------------------------------------------------------

/// A loader whose calls each finish only when as many have begun as it says. If the second waited for
/// the first, none would.
struct Together {
    calls: usize,
    begun: Mutex<(usize, Vec<Waker>)>,
}

impl Together {
    fn new(calls: usize) -> Self {
        Together { calls, begun: Mutex::default() }
    }

    /// Waits until they all have begun.
    async fn all(&self) {
        self.begun.lock().unwrap().0 += 1;
        poll_fn(|cx| {
            let mut begun = self.begun.lock().unwrap();
            if begun.0 < self.calls {
                begun.1.push(cx.waker().clone());
                return Poll::Pending;
            }
            let wakers = std::mem::take(&mut begun.1);
            drop(begun);
            wakers.into_iter().for_each(Waker::wake);
            Poll::Ready(())
        })
        .await;
    }
}

impl Loader for Together {
    type Key = i64;
    type Value = User;
    const MOST: usize = 2;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.all().await;
        keys.iter().map(|&key| find_user(key)).collect()
    }
}

/// All calls are out before any has come back, for a request that lets company arrive and for one that
/// does not, for both forms, and in the fields of a mutation.
#[test]
fn no_call_waits_for_another() {
    let forms: [Form; 2] = [(as_data::<Together>(), user_json), (by_get::<Together>(), |id| id.to_string())];
    for (op, json) in &forms {
        for patient in [false, true] {
            for serial in [false, true] {
                let (context, root) = (Context::new().with(Together::new(4)).with(Ran::default()), query(1..=7));
                let request = Request::new(&context);
                let request = if patient { request.patient() } else { request };
                let response = if serial { op.run_serial(&root, request) } else { block_on(op.start(&root, request)) };
                answers(&response, &posts_json((1..=7).map(json)), &[]);
                assert_eq!(context.get::<Together>().unwrap().begun.lock().unwrap().0, 4);
            }
        }
    }
}

/// The first poll of the request sends all of them, and it is not woken for that.
#[test]
fn all_calls_go_out_in_one_poll() {
    for patient in [false, true] {
        let (context, calls, gate) = gated::<2, true, 0>();
        let (op, root) = (as_data::<Parts<2>>(), query(1..=9));
        let request = Request::new(&context);
        let mut request = Stepped::new(op.start(&root, if patient { request.patient() } else { request }));
        assert!(request.poll().is_pending() && !request.is_woken());
        assert_eq!(calls.get(), chunks(&(1..=9).collect::<Vec<_>>(), 2));
        assert_eq!(gate.waiting(), [1, 3, 5, 7, 9]);
    }
}

/// Every order of three calls: the objects of each go on when it comes back, without the others, and
/// the response is the same. One key is missing and one fails, in different calls.
#[test]
fn calls_that_come_back_in_any_order() {
    let op = posts_plan(|b, post| {
        let (user, again) = (user_position(b), user_position(b));
        b.field(post, "author", user.object(), author::<Parts<2>>);
        b.field(post, "awaited", Ty::INT, awaited::<Parts<2>>);
        b.field(post, "again", again.object(), author::<Parts<2>>);
    });
    let authors = [1, 0, 3, -4, 5, 3, 1];
    let post = |id: i64| match id {
        ..=0 => r#"{"author":null,"awaited":null,"again":null}"#.to_owned(),
        _ => format!(r#"{{"author":{0},"awaited":{id},"again":{0}}}"#, user_json(id)),
    };
    let expected = format!(r#"{{"posts":[{}]}}"#, authors.map(post).join(","));
    let errors = ["author", "awaited", "again"].map(|name| format!(r#"lookup of -4 failed @ ["posts",3,"{name}"]"#));
    for order in [[1, 3, 5], [1, 5, 3], [3, 1, 5], [3, 5, 1], [5, 1, 3], [5, 3, 1]] {
        let (context, calls, gate) = gated::<2, true, 0>();
        let root = query(authors);
        let mut request = op.task(&root, &context);
        request.expect_parked();
        assert_eq!(calls.get(), [vec![1, 0], vec![3, -4], vec![5]]);
        for (at, first) in order.into_iter().enumerate() {
            gate.open(first);
            if at == 2 {
                answers(&request.expect_done(), &expected, &errors);
            } else {
                request.expect_parked();
            }
            // Once at each of the two positions.
            let ran: Vec<i64> = order[..=at].iter().flat_map(|&id| [id, id]).collect();
            assert_eq!(context.get::<Ran>().unwrap().0.flat(), ran, "{order:?}");
        }
        assert_eq!(calls.get().len(), 3);
    }
}

/// A loader that answers at once, and another below it that asks for what the first one found: each is
/// given each key once, and no more than it takes.
#[test]
fn a_loader_below_another() {
    let op = posts_plan(|b, post| {
        let (user, next) = (b.position::<User>(), user_position(b));
        b.field(post, "author", user.object(), author::<Parts<3>>);
        b.field(user, "next", next.object(), |user: &User, users: Lookup<Parts<2>>| users.load(user.id + 100));
    });
    let (above, below) = (Parts::<3>::default(), Parts::<2>::default());
    let calls = (above.calls.clone(), below.calls.clone());
    let response = op.run_with(&query(1..=8), &Context::new().with(above).with(below).with(Ran::default()));
    answers(&response, &posts_json((101..=108).map(|id| format!(r#"{{"next":{}}}"#, user_json(id)))), &[]);
    assert_eq!(calls.0.get(), [vec![1, 2, 3], vec![4, 5, 6], vec![7, 8]]);
    assert_eq!(sorted(calls.1.flat()), (101..=108).collect::<Vec<_>>());
    assert!(calls.1.get().iter().all(|keys| (1..=2).contains(&keys.len())));
}

/// Two loaders with keys at once, each with a bound of its own, and one without: the calls of all are
/// out at the same time, and each has the keys of its own loader.
#[test]
fn two_loaders_at_once() {
    let op = posts_plan(|b, post| {
        let user = user_position(b);
        b.field(post, "author", user.object(), author::<Parts<2>>);
        b.field(post, "other", user.object(), |post: &Post, users: Lookup<Parts<3>>| users.load(post.author + 10));
        b.field(post, "all", user.object(), |post: &Post, users: Lookup<UserById>| users.load(post.author + 20));
    });
    let gate = Arc::<Gate>::default();
    let (two, three) = (Parts::<2> { gate: Some(gate.clone()), ..Parts::default() }, Parts::<3> { gate: Some(gate.clone()), ..Parts::default() });
    let all = UserById { gate: Some(gate.clone()), ..UserById::default() };
    let calls = [two.calls.clone(), three.calls.clone(), all.calls.clone()];
    let context = Context::new().with(two).with(three).with(all).with(Ran::default());
    let root = query(1..=5);
    let mut request = op.task(&root, &context);
    request.expect_parked();
    assert_eq!(calls.each_ref().map(Calls::get), [vec![vec![1, 2], vec![3, 4], vec![5]], vec![vec![11, 12, 13], vec![14, 15]], vec![(21..=25).collect()]]);
    for first in [14, 3, 21, 5, 11] {
        gate.open(first);
        request.expect_parked();
    }
    gate.open(1);
    let post = |id| format!(r#"{{"author":{},"other":{},"all":{}}}"#, user_json(id), user_json(id + 10), user_json(id + 20));
    answers(&request.expect_done(), &format!(r#"{{"posts":[{}]}}"#, (1..=5).map(post).collect::<Vec<_>>().join(",")), &[]);
}

// ---- Calls that fail --------------------------------------------------------------------

/// What the calls of a loader do that have these keys first. The others find their keys.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// Every key fails, as where the back end did not answer.
    Fails,
    /// So many results too few, or too many.
    Short(usize),
    Long(usize),
    /// At once, or when the call was waiting.
    Panics,
    PanicsLater,
}

struct Faulty {
    faults: Vec<(i64, Fault)>,
    gate: Arc<Gate>,
    /// What each call holds while it runs.
    tally: Tally,
}

impl Loader for Faulty {
    type Key = i64;
    type Value = User;
    const MOST: usize = 2;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        let _token = self.tally.token("call");
        let fault = self.faults.iter().find(|(first, _)| *first == keys[0]).map(|(_, fault)| *fault);
        assert!(fault != Some(Fault::Panics), "the call for {keys:?} panics");
        self.gate.wait(keys[0]).await;
        let mut found: Vec<_> = keys.iter().map(|&key| find_user(key)).collect();
        match fault {
            Some(Fault::Fails) => return Loaded::fail_all(keys, format!("no answer for {keys:?}")),
            Some(Fault::Short(by)) => found.truncate(keys.len() - by),
            Some(Fault::Long(by)) => found.extend((0..by).map(|_| Loaded::Missing)),
            Some(Fault::Panics | Fault::PanicsLater) => panic!("the call for {keys:?} panics"),
            None => {}
        }
        found
    }
}

/// The call that fails, or that has not one result for each of its keys, fails its own keys, and says
/// how many it had. The keys of the calls beside it are found.
#[test]
fn a_call_that_fails_is_alone() {
    let op = posts_plan(|b, post| {
        let user = user_position(b);
        b.field(post, "author", user.object(), author::<Faulty>);
        b.field(post, "awaited", Ty::INT, awaited::<Faulty>);
    });
    let miscounted = |results: usize, keys: usize| format!("loader `load_most::Faulty` returned {results} results for {keys} keys");
    let cases = [
        (vec![(3, Fault::Fails)], vec![(3, "no answer for [3, 4]".to_owned())]),
        (vec![(1, Fault::Short(1))], vec![(1, miscounted(1, 2))]),
        (vec![(3, Fault::Short(2))], vec![(3, miscounted(0, 2))]),
        (vec![(5, Fault::Long(1))], vec![(5, miscounted(2, 1))]),
        // Each is told of its own call, whichever comes back first.
        (vec![(1, Fault::Long(3)), (3, Fault::Short(1)), (5, Fault::Fails)], vec![(1, miscounted(5, 2)), (3, miscounted(1, 2)), (5, "no answer for [5]".to_owned())]),
    ];
    for (faults, messages) in cases {
        for order in [[1, 3, 5], [5, 3, 1]] {
            let (gate, tally) = (Arc::<Gate>::default(), Tally::default());
            let context = Context::new().with(Faulty { faults: faults.clone(), gate: gate.clone(), tally }).with(Ran::default());
            let root = query([1, 2, 3, 4, 5, 2, 4]);
            let mut request = op.task(&root, &context);
            request.expect_parked();
            for first in &order[..2] {
                gate.open(*first);
                request.expect_parked();
            }
            gate.open(order[2]);
            let message = |id: i64| messages.iter().find(|(first, _)| (id + 1) / 2 == (first + 1) / 2).map(|(_, message)| message);
            let post = |id: i64| match message(id) {
                Some(_) => r#"{"author":null,"awaited":null}"#.to_owned(),
                None => format!(r#"{{"author":{},"awaited":{id}}}"#, user_json(id)),
            };
            let posts: Vec<String> = root.posts.iter().map(|one| post(one.author)).collect();
            let errors: Vec<String> = (root.posts.iter().enumerate())
                .filter_map(|(at, one)| Some((at, message(one.author)?)))
                .flat_map(|(at, message)| ["author", "awaited"].map(|name| format!(r#"{message} @ ["posts",{at},"{name}"]"#)))
                .collect();
            let response = request.expect_done();
            answers(&response, &format!(r#"{{"posts":[{}]}}"#, posts.join(",")), &errors);
            let kind = |message: &str| if message.starts_with("loader") { ErrorKind::Mistake } else { ErrorKind::Failed };
            assert!(response.errors.iter().all(|error| error.kind == kind(&error.message)));
        }
    }
}

/// A call that panics takes the request with it, and the calls that are out beside it are dropped, each
/// once.
#[test]
fn a_call_that_panics() {
    for fault in [Fault::Panics, Fault::PanicsLater] {
        let (gate, tally) = (Arc::<Gate>::default(), Tally::default());
        let context = Context::new().with(Faulty { faults: vec![(3, fault)], gate: gate.clone(), tally: tally.clone() }).with(Ran::default());
        let (op, root) = (as_data::<Faulty>(), query(1..=5));
        let mut request = op.task(&root, &context);
        if fault == Fault::PanicsLater {
            request.expect_parked();
            gate.open(3);
        }
        let Err(panic) = catch_unwind(AssertUnwindSafe(|| request.poll())) else { panic!("the call did not panic") };
        assert_eq!(panic.downcast_ref::<String>().map(String::as_str), Some("the call for [3, 4] panics"));
        drop(request);
        // At once, before the third has begun.
        assert_eq!(tally.made("call"), if fault == Fault::Panics { 2 } else { 3 });
        tally.assert_each_dropped_once();
    }
}

// ---- Requests that are cut short --------------------------------------------------------

/// The error of field `author` of post `post`, which the request did not get to.
fn cut(post: usize, why: &str) -> String {
    format!(r#"field `author` was not resolved: {why} @ ["posts",{post},"author"]"#)
}

/// Each call is paid for when it goes out, for the keys that it has. At the first that there are not the
/// points for the rest is refused, also a last call that is small enough. What is out is waited for.
#[test]
fn points_that_run_out_between_two_calls() {
    in_time(|| {
        let forms: [Form; 2] = [(as_data::<Parts<2, true, 4>>(), |id| format!(r#"{{"id":{id},"hello":null}}"#)), (by_get::<Parts<2, true, 4>>(), |id| id.to_string())];
        for (form, (op, json)) in forms.iter().enumerate() {
            for points in 0..=21 {
                // Two keys for 8 points, two more for 8, and the last for 4.
                let (sent, spent) = match points {
                    ..8 => (0, 0),
                    8..16 => (1, 8),
                    16..20 => (2, 16),
                    _ => (3, 20),
                };
                let (context, calls, gate) = gated::<2, true, 4>();
                let root = query([1, 2, 3, 4, 5, 3]);
                let mut request = Stepped::new(op.start(&root, Request::new(&context).budget(Budget { points, ..Budget::UNLIMITED })));
                let response = match request.settle() {
                    Poll::Ready(response) => response,
                    Poll::Pending => {
                        assert_eq!(calls.get(), [vec![1, 2], vec![3, 4], vec![5]][..sent]);
                        for first in [3, 1, 5].into_iter().filter(|first| gate.waiting().contains(first)).collect::<Vec<_>>() {
                            assert!(request.settle().is_pending(), "a call that is out is waited for");
                            gate.open(first);
                        }
                        request.expect_done()
                    }
                };
                assert_eq!((calls.get().len(), response.spent), (sent, spent), "{points} points");
                let found = |id: i64| (id as usize).div_ceil(2) <= sent;
                // Those who are found have no greeting where the request was cut short. A resolver that
                // waits is told, and a load is a field that the request did not get to.
                let greeted = sent == 3;
                let author = |id: i64| match found(id) {
                    true if greeted && form == 0 => user_json(id),
                    true => json(id),
                    false => "null".to_owned(),
                };
                let errors = root.posts.iter().enumerate().filter_map(|(at, post)| match (found(post.author), form) {
                    (true, 0) if !greeted => Some(format!(r#"field `hello` was not resolved: {SPENT} @ ["posts",{at},"author","hello"]"#)),
                    (true, _) => None,
                    (false, 0) => Some(cut(at, SPENT)),
                    (false, _) => Some(format!(r#"{SPENT} @ ["posts",{at},"author"]"#)),
                });
                answers(&response, &posts_json(root.posts.iter().map(|post| author(post.author))), &errors.collect::<Vec<_>>());
                assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
                assert_eq!(response.cut, (sent < 3).then_some(Cut::Points));
            }
        }
    });
}

/// Who asks when the points have run out between two calls: a key that is out is waited for, and one that
/// was refused, or is new, is refused at once. A loader that is free is refused as well.
#[test]
fn keys_that_are_asked_for_after_the_points_ran_out() {
    in_time(|| {
        #[derive(Clone, Default)]
        struct Turn(Arc<Gate>, Calls);
        impl Resource for Turn {}
        async fn late(_: &Post, users: Lookup<'_, Parts<2, true, 4>>, free: Lookup<'_, UserById>, turn: &Turn) -> Vec<i64> {
            turn.0.wait(0).await;
            let mut found = vec![free.get(1).await.map_or(-1, |user| user.unwrap().id)];
            for key in [5, 2, 9, 4] {
                found.push(users.get(key).await.map_or(-1, |user| user.unwrap().id));
                turn.1.record(&[key]);
            }
            found
        }
        let op = posts_plan(|b, post| {
            b.field(post, "author", Ty::INT, awaited::<Parts<2, true, 4>>);
            b.field(post, "late", Ty::INT.list(), late);
        });
        let (context, calls, gate) = gated::<2, true, 4>();
        let (turn, free) = (Turn::default(), UserById::default());
        let free_calls = free.calls.clone();
        let context = context.with(turn.clone()).with(free);
        let root = query(1..=5);
        let mut request = Stepped::new(op.start(&root, Request::new(&context).budget(Budget { points: 18, ..Budget::UNLIMITED })));
        request.expect_parked();
        assert_eq!(calls.get(), [[1, 2], [3, 4]]);
        turn.0.open(0);
        request.expect_parked();
        assert_eq!(turn.1.get(), vec![[5]; 5], "they wait for 2, which is out");
        gate.open(1);
        request.expect_parked();
        assert_eq!(turn.1.get().len(), 15);
        gate.open(3);
        let posts: Vec<String> = ["1", "2", "3", "4", "null"].iter().map(|author| format!(r#"{{"author":{author},"late":[-1,-1,2,-1,4]}}"#)).collect();
        answers(&request.expect_done(), &format!(r#"{{"posts":[{}]}}"#, posts.join(",")), &[format!(r#"{SPENT} @ ["posts",4,"author"]"#)]);
        assert_eq!((calls.get().len(), free_calls.get().len()), (2, 0));
    });
}

/// The calls that are out are dropped when the request is stopped, and what had come back is in the
/// response.
#[test]
fn a_stop_while_calls_are_out() {
    for returned in 0..=2 {
        let (gate, tally, stop) = (Arc::<Gate>::default(), Tally::default(), Stop::new());
        let context = Context::new().with(Faulty { faults: vec![], gate: gate.clone(), tally: tally.clone() }).with(Ran::default());
        let (op, root) = (as_data::<Faulty>(), query(1..=5));
        let mut request = Stepped::new(op.start(&root, Request::new(&context).stop(&stop)));
        request.expect_parked();
        for first in &[3, 1][..returned] {
            gate.open(*first);
            request.expect_parked();
        }
        stop.now();
        let response = request.expect_done();
        assert_eq!((tally.made("call"), tally.drops()), (3, vec![1; 3]), "nothing of a call is left");
        let found = |id: i64| [3, 4, 1, 2][..2 * returned].contains(&id);
        let author = |id| if found(id) { user_json(id) } else { "null".to_owned() };
        let errors: Vec<String> = (1..=5).zip(0..).filter(|(id, _)| !found(*id)).map(|(_, post)| cut(post, STOPPED)).collect();
        answers(&response, &posts_json((1..=5).map(author)), &errors);
        assert_eq!(response.cut, Some(Cut::Stop));
    }
}

/// The first call stops the request as it begins: the others are not made.
#[test]
fn a_stop_between_two_calls() {
    struct Stops(Arc<Stop>, Calls);
    impl Loader for Stops {
        type Key = i64;
        type Value = User;
        const MOST: usize = 2;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            self.1.record(keys);
            self.0.now();
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    let (stop, calls) = (Arc::new(Stop::new()), Calls::default());
    let context = Context::new().with(Stops(stop.clone(), calls.clone())).with(Ran::default());
    let response = block_on(as_data::<Stops>().start(&query(1..=5), Request::new(&context).stop(&stop)));
    assert_eq!((calls.get(), response.cut), (vec![vec![1, 2]], Some(Cut::Stop)));
}

// ---- All at once ------------------------------------------------------------------------

/// Posts that arrive in waves, both forms, and calls that come back whenever they like. Each key is sent
/// once, and each time that keys go out every call is full but the last.
#[test]
fn many_keys_in_many_waves() {
    fn run<const MOST: usize>(seed: u64) -> usize {
        struct Waves(Vec<(Vec<i64>, Arc<Gate>)>);
        struct Wave(usize, Vec<i64>, Arc<Gate>);
        let mut random = seed;
        let mut below = |bound: usize| {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) as usize % bound
        };
        let mut b = Operation::builder();
        let (query, wave, post, user) = (b.position::<Waves>(), b.position::<Wave>(), b.position::<Post>(), user_position(&mut b));
        b.field(query, "waves", wave.list(), |waves: &Waves| waves.0.iter().cloned().enumerate().map(|(number, (authors, gate))| Wave(number, authors, gate)).collect::<Vec<_>>());
        b.field(wave, "posts", post.list(), async |wave: &Wave| {
            wave.2.wait(-1 - wave.0 as i64).await;
            wave.1.iter().map(|&author| Post { author }).collect::<Vec<_>>()
        });
        b.field(post, "author", user.object(), author::<Parts<MOST>>);
        b.field(post, "next", Ty::INT, async |post: &Post, users: Lookup<'_, Parts<MOST>>| -> Result<i64, Failure> {
            let author = users.get(post.author).await?.unwrap().id;
            Ok(users.get(author + 1).await?.unwrap().id)
        });
        let op = Op::new(b, query);

        let (context, calls, gate) = gated::<MOST, true, 0>();
        let authors: Vec<Vec<i64>> = (0..4).map(|_| (0..below(12)).map(|_| below(40) as i64 + 1).collect()).collect();
        let root = Waves(authors.iter().map(|authors| (authors.clone(), gate.clone())).collect());
        let mut request = op.task(&root, &context);
        let (mut released, mut full) = (0, 0);
        let response = loop {
            let poll = request.settle();
            // What went out now.
            let out = calls.get()[released..].to_vec();
            let (last, before) = out.split_last().map_or((1, &[][..]), |(last, before)| (last.len(), before));
            assert!((1..=MOST).contains(&last) && before.iter().all(|keys| keys.len() == MOST), "seed {seed}: {out:?}");
            full += out.iter().filter(|keys| keys.len() == MOST).count();
            if let Poll::Ready(response) = poll {
                break response;
            }
            released += out.len();
            let events = gate.waiting();
            assert!(!events.is_empty(), "seed {seed}: the request waits for nothing");
            for _ in 0..=below(3) {
                gate.open(events[below(events.len())]);
            }
        };
        let post = |&id: &i64| format!(r#"{{"author":{},"next":{}}}"#, user_json(id), id + 1);
        let wave = |authors: &Vec<i64>| format!(r#"{{"posts":[{}]}}"#, authors.iter().map(post).collect::<Vec<_>>().join(","));
        answers(&response, &format!(r#"{{"waves":[{}]}}"#, authors.iter().map(wave).collect::<Vec<_>>().join(",")), &[]);
        let asked: BTreeSet<i64> = authors.concat().into_iter().flat_map(|id| [id, id + 1]).collect();
        assert_eq!(sorted(calls.flat()), asked.into_iter().collect::<Vec<_>>(), "seed {seed}");
        full
    }
    in_time(|| {
        let mut full = 0;
        for seed in 0..if cfg!(miri) { 2 } else { 100 } {
            full += run::<1>(seed) + run::<2>(seed) + run::<5>(seed) + run::<20>(seed);
        }
        assert!(full > 100);
    });
}
