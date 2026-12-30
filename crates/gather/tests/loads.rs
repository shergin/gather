//! Loads as data and in their `.await` form: what the loader is asked, how often, and where
//! its answers go.

mod kit;

use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{self, Poll};

use kit::*;
use gather::*;

/// A post whose author key follows `UserById`: 0 is missing, negative fails.
#[derive(Clone)]
struct Post {
    author: Option<i64>,
}

struct Root {
    posts: Vec<Post>,
    photos: Vec<Photo>,
}

struct Photo {
    owner: i64,
}

fn posts(authors: &[i64]) -> Root {
    Root { posts: authors.iter().map(|&id| Post { author: Some(id) }).collect(), photos: vec![] }
}

fn author<L: Loader<Key = i64>>(post: &Post, loads: Lookup<L>) -> Load<L> {
    match post.author {
        Some(id) => loads.one(id),
        None => loads.none(),
    }
}

async fn author_name(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    let user = users.get(post.author.unwrap()).await?;
    Ok(user.map(|user| user.name.clone()))
}

/// `{ posts { <fields> } }`
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Root>(), b.position::<Post>());
    b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
    fields(&mut b, post);
    Op::new(b, query)
}

/// A position for users with their name and, if `framed`, an effect.
fn user_position(b: &mut OperationBuilder, framed: bool) -> At<User> {
    let user = b.position::<User>();
    b.field(user, "name", Ty::STRING, user_name);
    if framed {
        b.field(user, "hello", Ty::STRING, hello);
    }
    user
}

/// One user as `user_position` writes it.
fn user_json(id: i64, framed: bool) -> String {
    if framed { format!(r#"{{"name":"u{id}","hello":"hi {id}"}}"#) } else { format!(r#"{{"name":"u{id}"}}"#) }
}

fn users_and_calls() -> (Context, Calls, Ran) {
    let (users, ran) = (UserById::default(), Ran::default());
    let calls = users.calls.clone();
    (Context::new().with(users).with(ran.clone()), calls, ran)
}

// ---- Answers per key --------------------------------------------------------------------

#[test]
fn found_missing_failed_and_none() {
    for framed in [false, true] {
        for (nullable, null) in [(true, r#"{"author":null}"#), (false, "null")] {
            let op = posts_plan(|b, post| {
                let user = user_position(b, framed);
                let ty = if nullable { user.object() } else { user.object().non_null() };
                b.field(post, "author", ty, author::<UserById>);
            });
            let mut root = posts(&[7, 0, -5, 7]);
            root.posts.push(Post { author: None });
            let (data, calls, _) = users_and_calls();
            let seven = format!(r#"{{"author":{}}}"#, user_json(7, framed));
            let expected = format!(r#"{{"posts":[{seven},{null},{null},{seven},{null}]}}"#);
            let failed = r#"lookup of -5 failed @ ["posts",2,"author"]"#;
            let non_null = |row| format!(r#"a non-null field resolved to null @ ["posts",{row},"author"]"#);
            let errors = if nullable { vec![failed.to_owned()] } else { vec![non_null(1), failed.to_owned(), non_null(4)] };
            let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
            check(&op.run_with(&root, &data), &expected, &errors);
            assert_eq!(calls.get(), [[7, 0, -5]]);
        }
    }
}

#[test]
fn a_failed_key_is_reported_at_every_parent_that_asked_for_it() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, false);
        b.field(post, "author", user.object(), author::<UserById>);
    });
    let (data, calls, _) = users_and_calls();
    let errors = [r#"lookup of -1 failed @ ["posts",0,"author"]"#, r#"lookup of -1 failed @ ["posts",1,"author"]"#];
    check(&op.run_with(&posts(&[-1, -1]), &data), r#"{"posts":[{"author":null},{"author":null}]}"#, &errors);
    assert_eq!(calls.get(), [[-1]]);
}

#[test]
fn no_call_for_an_empty_key_set() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<UserById>);
    });
    let (data, calls, _) = users_and_calls();
    let none = Root { posts: vec![Post { author: None }; 2], photos: vec![] };
    check(&op.run_with(&none, &data), r#"{"posts":[{"author":null},{"author":null}]}"#, &[]);
    check(&op.run_with(&posts(&[]), &data), r#"{"posts":[]}"#, &[]);
    assert_eq!(calls.get(), [[0; 0]; 0]);
}

/// The `.await` form gives the same three answers.
#[test]
fn get_found_missing_and_failed() {
    let op = posts_plan(|b, post| {
        b.field(post, "authorName", Ty::STRING, author_name);
    });
    let (data, calls, _) = users_and_calls();
    let expected = r#"{"posts":[{"authorName":"u7"},{"authorName":null},{"authorName":null},{"authorName":"u7"}]}"#;
    check(&op.run_with(&posts(&[7, 0, -5, 7]), &data), expected, &[r#"lookup of -5 failed @ ["posts",2,"authorName"]"#]);
    assert_eq!(calls.get(), [[7, 0, -5]]);
}

/// Returns one result too few, or one too many.
struct Miscounts {
    extra: bool,
}

impl Loader for Miscounts {
    type Key = i64;
    type Value = User;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        let mut found: Vec<_> = keys.iter().map(|&key| find_user(key)).collect();
        if self.extra { found.push(Loaded::Missing) } else { drop(found.pop()) }
        found
    }
}

/// No result can be trusted to belong to its key, so every key of the call fails.
#[test]
fn a_loader_that_returns_the_wrong_number_of_results_fails_its_keys() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<Miscounts>);
    });
    for (extra, count) in [(false, 1), (true, 3)] {
        let data = Context::new().with(Miscounts { extra }).with(Ran::default());
        let error = |row| format!(r#"loader `loads::Miscounts` returned {count} results for 2 keys @ ["posts",{row},"author"]"#);
        let response = op.run_with(&posts(&[1, 2]), &data);
        check(&response, r#"{"posts":[{"author":null},{"author":null}]}"#, &[&error(0), &error(1)]);
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake));
    }
}

#[test]
#[should_panic(expected = "the request has no loader `loads::kit::UserById`, which field `author` needs")]
fn a_missing_loader_panics() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, false);
        b.field(post, "author", user.object(), author::<UserById>);
    });
    op.run(&posts(&[1]));
}

/// A resolver that makes its handle from the `FieldCx` does not say so when the plan is built,
/// so the request starts, and panics when the loader is called.
#[test]
#[should_panic(expected = "no context value of type `loads::kit::UserById`")]
fn a_missing_loader_read_from_the_context_panics_at_first_use() {
    async fn undeclared(post: &Post, cx: FieldCx<'_>) -> Result<Option<String>, Failure> {
        author_name(post, <Lookup<'_, UserById> as Param>::fetch(cx)).await
    }
    let op = posts_plan(|b, post| {
        b.field(post, "authorName", Ty::STRING, undeclared);
    });
    op.run(&posts(&[1]));
}

// ---- Deduplication ----------------------------------------------------------------------

/// N parents, K distinct keys: one call with K keys, K rows, and effects below run K times.
/// Few keys are compared and many are hashed, so both sizes are covered.
#[test]
fn parents_with_equal_keys_share_one_loaded_row() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<UserById>);
    });
    for (parents, distinct) in [(6, 2), (60, 12)] {
        let keys: Vec<i64> = (0..parents).map(|n| n % distinct + 1).collect();
        let (data, calls, ran) = users_and_calls();
        let response = op.run_with(&posts(&keys), &data);
        let expected: Vec<String> = keys.iter().map(|&id| format!(r#"{{"author":{}}}"#, user_json(id, true))).collect();
        check(&response, &format!(r#"{{"posts":[{}]}}"#, expected.join(",")), &[]);
        let each_once: Vec<i64> = (1..=distinct).collect();
        assert_eq!(calls.get(), [&each_once[..]]);
        assert_eq!(ran.0.flat(), each_once);
    }
}

#[derive(Default)]
struct Unshared(UserById);

impl Loader for Unshared {
    type Key = i64;
    type Value = User;
    const SHARED: bool = false;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.0.load(keys).await
    }
}

#[test]
fn an_unshared_loader_sees_every_key_and_gives_every_parent_its_own_row() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<Unshared>);
    });
    let (loader, ran) = (Unshared::default(), Ran::default());
    let calls = loader.0.calls.clone();
    let data = Context::new().with(loader).with(ran.clone());
    let one = format!(r#"{{"author":{}}}"#, user_json(1, true));
    let two = format!(r#"{{"author":{}}}"#, user_json(2, true));
    check(&op.run_with(&posts(&[1, 1, 2]), &data), &format!(r#"{{"posts":[{one},{one},{two}]}}"#), &[]);
    assert_eq!(calls.get(), [[1, 1, 2]]);
    assert_eq!(ran.0.flat(), [1, 1, 2]);
}

// ---- Merging ----------------------------------------------------------------------------

/// Two parent positions of different types, each with its own child position.
#[test]
fn keys_from_two_positions_travel_in_one_call() {
    for framed in [false, true] {
        let mut b = Operation::builder();
        let (query, post, photo) = (b.position::<Root>(), b.position::<Post>(), b.position::<Photo>());
        b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
        b.field(query, "photos", photo.list(), by_ref(|r: &Root| &r.photos[..]));
        let (author_pos, owner_pos) = (user_position(&mut b, framed), user_position(&mut b, framed));
        b.field(post, "author", author_pos.object(), author::<UserById>);
        b.field(photo, "owner", owner_pos.object(), |p: &Photo, users: Lookup<UserById>| users.one(p.owner));
        let op = Op::new(b, query);
        let (data, calls, _) = users_and_calls();
        let mut root = posts(&[1, 2]);
        root.photos = vec![Photo { owner: 2 }, Photo { owner: 3 }];
        let user = |id| user_json(id, framed);
        let expected = format!(
            r#"{{"posts":[{{"author":{}}},{{"author":{}}}],"photos":[{{"owner":{}}},{{"owner":{}}}]}}"#,
            user(1),
            user(2),
            user(2),
            user(3)
        );
        check(&op.run_with(&root, &data), &expected, &[]);
        assert_eq!(calls.get(), [[1, 2, 3]]);
    }
}

/// The `.await` form and the data form of one request, on overlapping keys: one call. The
/// `.await` form comes first in one plan and second in the other.
#[test]
fn the_await_form_and_the_data_form_share_one_call() {
    for framed in [false, true] {
        for await_first in [false, true] {
            let op = posts_plan(|b, post| {
                let user = user_position(b, framed);
                if await_first {
                    b.field(post, "authorName", Ty::STRING, next_name);
                }
                b.field(post, "author", user.object(), author::<UserById>);
                if !await_first {
                    b.field(post, "authorName", Ty::STRING, next_name);
                }
            });
            let (data, calls, ran) = users_and_calls();
            let post = |id| {
                let (user, name) = (format!(r#""author":{}"#, user_json(id, framed)), format!(r#""authorName":"u{}""#, id + 1));
                if await_first { format!("{{{name},{user}}}") } else { format!("{{{user},{name}}}") }
            };
            let response = op.run_with(&posts(&[1, 2]), &data);
            check(&response, &format!(r#"{{"posts":[{},{}]}}"#, post(1), post(2)), &[]);
            // Keys are in the order in which they were asked for.
            assert_eq!(calls.get(), [if await_first { [2, 3, 1] } else { [1, 2, 3] }]);
            // User 3 was only awaited, so it is not a row anywhere.
            assert_eq!(ran.0.flat(), if framed { vec![1, 2] } else { vec![] });
        }
    }
    async fn next_name(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        author_name(&Post { author: post.author.map(|id| id + 1) }, users).await
    }
}

/// Both forms ask for exactly the same key.
#[test]
fn an_awaited_key_that_is_also_loaded_as_data_is_sent_once() {
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "authorName", Ty::STRING, author_name);
        b.field(post, "author", user.object(), author::<UserById>);
    });
    let (data, calls, ran) = users_and_calls();
    let expected = format!(r#"{{"posts":[{{"authorName":"u4","author":{}}}]}}"#, user_json(4, true));
    check(&op.run_with(&posts(&[4]), &data), &expected, &[]);
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![4]], vec![4]));
}

// ---- Waves ------------------------------------------------------------------------------

struct Feeds(Vec<Feed>);

/// Its posts arrive when the test opens `id`.
struct Feed {
    id: i64,
    authors: Vec<i64>,
    gate: Arc<Gate>,
}

async fn feed_posts(feed: &Feed) -> Vec<Post> {
    feed.gate.wait(feed.id).await;
    feed.authors.iter().map(|&id| Post { author: Some(id) }).collect()
}

fn feeds(gate: &Arc<Gate>, authors: &[&[i64]]) -> Feeds {
    let feed = |(id, authors): (usize, &&[i64])| Feed { id: id as i64, authors: authors.to_vec(), gate: gate.clone() };
    Feeds(authors.iter().enumerate().map(feed).collect())
}

/// `{ feeds { posts { author { name [hello] } } } }`
fn feeds_plan(framed: bool) -> (Op<Feeds>, At<User>) {
    let mut b = Operation::builder();
    let (query, feed, post) = (b.position::<Feeds>(), b.position::<Feed>(), b.position::<Post>());
    let user = user_position(&mut b, framed);
    b.field(query, "feeds", feed.list(), by_ref(|r: &Feeds| &r.0[..]));
    b.field(feed, "posts", post.list(), feed_posts);
    b.field(post, "author", user.object(), author::<UserById>);
    (Op::new(b, query), user)
}

fn feeds_json(framed: bool, authors: &[&[i64]]) -> String {
    let post = |&id: &i64| format!(r#"{{"author":{}}}"#, user_json(id, framed));
    let feed = |authors: &&[i64]| format!(r#"{{"posts":[{}]}}"#, authors.iter().map(post).collect::<Vec<_>>().join(","));
    format!(r#"{{"feeds":[{}]}}"#, authors.iter().map(feed).collect::<Vec<_>>().join(","))
}

/// Two frames of posts are open when the driver becomes quiescent: their keys go together.
#[test]
fn keys_from_children_of_several_parents_travel_in_one_call() {
    let (op, user) = feeds_plan(true);
    let (gate, authors) = (Arc::<Gate>::default(), [&[1, 2][..], &[2, 3]]);
    let (data, calls, ran) = users_and_calls();
    let root = feeds(&gate, &authors);
    let frames = Frames::default();
    let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&frames)));
    task.expect_parked();
    gate.open(1);
    gate.open(0);
    let response = task.expect_done();
    check(&response, &feeds_json(true, &authors), &[]);
    // Feed 1 finished first, so its posts are first in the frame.
    assert_eq!(calls.get(), [[2, 3, 1]]);
    assert_eq!(ran.0.flat(), [2, 3, 1]);
    assert_eq!(frames.at(user), [3]);
}

/// The second wave finds key 2 already answered and asks for key 3 only.
#[test]
fn a_second_wave_asks_only_for_new_keys() {
    for framed in [false, true] {
        let (op, user) = feeds_plan(framed);
        let (gate, authors) = (Arc::<Gate>::default(), [&[1, 2][..], &[2, 3, 2]]);
        let (data, calls, ran) = users_and_calls();
        let root = feeds(&gate, &authors);
        let frames = Frames::default();
        let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&frames)));
        task.expect_parked();
        gate.open(0);
        task.expect_parked();
        assert_eq!(calls.get(), [[1, 2]]);
        gate.open(1);
        let response = task.expect_done();
        check(&response, &feeds_json(framed, &authors), &[]);
        assert_eq!(calls.get(), [vec![1, 2], vec![3]]);
        assert_eq!(ran.0.flat(), if framed { vec![1, 2, 3] } else { vec![] });
        // One frame per wave, whether or not anything is stored for a user: users 1 and 2 from
        // the first call, user 3 from the second. Key 2 of the second wave refers to its old row.
        assert_eq!(frames.at(user), [2, 1]);
    }
}

/// A wave of known keys makes no call and no frame.
#[test]
fn a_second_wave_of_known_keys_makes_no_call() {
    let (op, user) = feeds_plan(true);
    let (gate, authors) = (Arc::<Gate>::default(), [&[1, 2][..], &[2, 1]]);
    let (data, calls, ran) = users_and_calls();
    let root = feeds(&gate, &authors);
    let frames = Frames::default();
    let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&frames)));
    task.expect_parked();
    gate.open(0);
    task.expect_parked();
    gate.open(1);
    let response = task.expect_done();
    check(&response, &feeds_json(true, &authors), &[]);
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![1, 2]], vec![1, 2]));
    assert_eq!(frames.at(user), [2]);
}

/// The first call is still out when the second wave asks for one of its keys. The second call
/// carries only the new key, and may return first.
#[test]
fn a_key_in_flight_is_not_sent_again() {
    for second_call_first in [false, true] {
        for framed in [false, true] {
            let (op, _) = feeds_plan(framed);
            let (gate, calls_gate, authors) = (Arc::<Gate>::default(), Arc::<Gate>::default(), [&[1, 2][..], &[2, 3]]);
            let (users, ran) = (UserById { gate: Some(calls_gate.clone()), ..UserById::default() }, Ran::default());
            let calls = users.calls.clone();
            let data = Context::new().with(users).with(ran.clone());
            let root = feeds(&gate, &authors);
            let mut task = op.task(&root, &data);
            task.expect_parked();
            gate.open(0);
            task.expect_parked();
            gate.open(1);
            task.expect_parked();
            assert_eq!(calls.get(), [vec![1, 2], vec![3]]);
            // Calls wait under their first key.
            let order = if second_call_first { [3, 1] } else { [1, 3] };
            calls_gate.open(order[0]);
            task.expect_parked();
            calls_gate.open(order[1]);
            check(&task.expect_done(), &feeds_json(framed, &authors), &[]);
            let users = if second_call_first { [3, 1, 2] } else { [1, 2, 3] };
            assert_eq!(ran.0.flat(), if framed { users.to_vec() } else { vec![] });
        }
    }
}

// ---- Chains -----------------------------------------------------------------------------

/// The manager of user `k` is user `k + 1`, up to user 3, who has none.
fn boss(user: &User, users: Lookup<UserById>) -> Load<UserById> {
    if user.id < 3 { users.one(user.id + 1) } else { users.none() }
}

/// Loads below loads, by the same loader: one call per level, and only for new keys.
#[test]
fn a_chain_of_loads() {
    let op = posts_plan(|b, post| {
        let (author_pos, boss_pos, top_pos) = (b.position::<User>(), b.position::<User>(), b.position::<User>());
        b.field(post, "author", author_pos.object(), author::<UserById>);
        b.field(author_pos, "id", Ty::INT, user_id);
        b.field(author_pos, "boss", boss_pos.object(), boss);
        b.field(boss_pos, "id", Ty::INT, user_id);
        b.field(boss_pos, "boss", top_pos.object(), boss);
        b.field(top_pos, "id", Ty::INT, user_id);
    });
    let (data, calls, _) = users_and_calls();
    let expected = concat!(
        r#"{"posts":[{"author":{"id":1,"boss":{"id":2,"boss":{"id":3}}}},"#,
        r#"{"author":{"id":2,"boss":{"id":3,"boss":null}}}]}"#
    );
    check(&op.run_with(&posts(&[1, 2]), &data), expected, &[]);
    assert_eq!(calls.get(), [vec![1, 2], vec![3]]);
}

/// A resolver that awaits one load after another, next to rows that do the same.
#[test]
fn a_chain_of_awaited_loads() {
    async fn top_boss(post: &Post, users: Lookup<'_, UserById>) -> Result<String, Failure> {
        let mut user = users.get(post.author.unwrap()).await?.unwrap();
        while user.id < 3 {
            user = users.get(user.id + 1).await?.unwrap();
        }
        Ok(user.name.clone())
    }
    let op = posts_plan(|b, post| {
        b.field(post, "topBoss", Ty::STRING, top_boss);
    });
    let (data, calls, _) = users_and_calls();
    let expected = r#"{"posts":[{"topBoss":"u3"},{"topBoss":"u3"}]}"#;
    check(&op.run_with(&posts(&[1, 2]), &data), expected, &[]);
    assert_eq!(calls.get(), [vec![1, 2], vec![3]]);
}

/// Two loaders have two queues; both are sent at the same quiescence. Keys of any type work.
#[test]
fn two_loaders_in_one_request() {
    struct ByName(Arc<AtomicUsize>);
    impl Loader for ByName {
        type Key = String;
        type Value = User;
        async fn load(&self, keys: &[String]) -> Vec<Loaded<User>> {
            self.0.fetch_add(1, Relaxed);
            keys.iter().map(|key| Loaded::Found(User { id: key.len() as i64, name: key.to_uppercase() })).collect()
        }
    }
    let op = posts_plan(|b, post| {
        let (by_id, by_name) = (user_position(b, false), user_position(b, false));
        b.field(post, "author", by_id.object(), author::<UserById>);
        b.field(post, "named", by_name.object(), |p: &Post, l: Lookup<ByName>| l.one(format!("n{}", p.author.unwrap())));
    });
    let named = Arc::<AtomicUsize>::default();
    let (data, calls, _) = users_and_calls();
    let data = data.with(ByName(named.clone()));
    let expected = r#"{"posts":[{"author":{"name":"u1"},"named":{"name":"N1"}},{"author":{"name":"u2"},"named":{"name":"N2"}}]}"#;
    check(&op.run_with(&posts(&[1, 2]), &data), expected, &[]);
    assert_eq!((calls.get(), named.load(Relaxed)), (vec![vec![1, 2]], 1));
}

/// Compile-time check: a request with loads in play, in both forms, can move between threads.
#[test]
fn execute_with_loads_is_send() {
    fn assert_send<T: Send>(value: T) -> T {
        value
    }
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "authorName", Ty::STRING, author_name);
    });
    let (data, ..) = users_and_calls();
    let response = block_on(assert_send(op.start(&posts(&[1]), Request::new(&data))));
    check(&response, r#"{"posts":[{"author":{"name":"u1","hello":"hi 1"},"authorName":"u1"}]}"#, &[]);
}

// ---- One queue for both forms -----------------------------------------------------------

/// Polls `future` once, with a waker that wakes nobody.
fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut task::Context::from_waker(task::Waker::noop()))
}

/// An effect below a loaded object asks for that object again. Its answer is known, so the
/// `get` is ready on its first poll, with the object itself.
#[test]
fn a_get_of_a_key_loaded_as_data_does_not_wait() {
    async fn again(user: &User, users: Lookup<'_, UserById>) -> bool {
        match poll_once(pin!(users.get(user.id))) {
            Poll::Ready(found) => std::ptr::eq(found.unwrap().unwrap(), user),
            Poll::Pending => panic!("a known key was waited for"),
        }
    }
    async fn known_answers(user: &User, users: Lookup<'_, UserById>) -> Vec<String> {
        // Asked for by the first two posts.
        [0, -5].map(|key| format!("{:?}", poll_once(pin!(users.get(key)))) + &user.name).to_vec()
    }
    let op = posts_plan(|b, post| {
        let user = b.position::<User>();
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(user, "again", Ty::BOOLEAN, again);
        b.field(user, "known", Ty::STRING.list(), known_answers);
    });
    let (data, calls, _) = users_and_calls();
    let expected = concat!(
        r#"{"posts":[{"author":null},{"author":null},"#,
        r#"{"author":{"again":true,"known":["Ready(Ok(None))u3","Ready(Err(Failure { message: \"lookup of -5 failed\", kind: Failed, source: false }))u3"]}}]}"#
    );
    let response = op.run_with(&posts(&[0, -5, 3]), &data);
    check(&response, expected, &[r#"lookup of -5 failed @ ["posts",1,"author"]"#]);
    assert_eq!(calls.get(), [[0, -5, 3]]);
}

/// The other direction: a key that was awaited first is a row at once when it is asked for as
/// data, in a frame that has no other key to wait for.
#[test]
fn a_load_as_data_of_an_awaited_key_does_not_wait() {
    async fn awaited(post: &Post, users: Lookup<'_, UserById>) -> Post {
        let user = users.get(post.author.unwrap()).await.unwrap().unwrap();
        Post { author: Some(user.id) }
    }
    let op = posts_plan(|b, post| {
        let (copy, user) = (b.position::<Post>(), user_position(b, true));
        b.field(post, "copy", copy.object(), awaited);
        b.field(copy, "author", user.object(), author::<UserById>);
    });
    let (data, calls, ran) = users_and_calls();
    let copy = |id| format!(r#"{{"copy":{{"author":{}}}}}"#, user_json(id, true));
    check(&op.run_with(&posts(&[4, 5, 4]), &data), &format!(r#"{{"posts":[{},{},{}]}}"#, copy(4), copy(5), copy(4)), &[]);
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![4, 5]], vec![4, 5]));
}

/// Fields of several positions send their objects to one position. An object is one row there,
/// whichever fields refer to it, and effects below it run once.
#[test]
fn many_frames_that_reach_one_loader_share_its_rows() {
    let mut b = Operation::builder();
    let (query, post, photo) = (b.position::<Root>(), b.position::<Post>(), b.position::<Photo>());
    let user = user_position(&mut b, true);
    b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
    b.field(query, "photos", photo.list(), by_ref(|r: &Root| &r.photos[..]));
    b.field(post, "author", user.object(), author::<UserById>);
    b.field(post, "editor", user.object(), |p: &Post, users: Lookup<UserById>| users.one(p.author.unwrap() + 1));
    b.field(photo, "owner", user.object(), |p: &Photo, users: Lookup<UserById>| users.one(p.owner));
    let op = Op::new(b, query);
    let (data, calls, ran) = users_and_calls();
    let mut root = posts(&[1, 2, 1]);
    root.photos = [3, 9, 1].map(|owner| Photo { owner }).into();
    let frames = Frames::default();
    let response = block_on(op.start(&root, Request::new(&data).observer(&frames)));
    let user_text = |id| user_json(id, true);
    let post = |id| format!(r#"{{"author":{},"editor":{}}}"#, user_text(id), user_text(id + 1));
    let photo = |id| format!(r#"{{"owner":{}}}"#, user_text(id));
    let expected = format!(r#"{{"posts":[{},{},{}],"photos":[{},{},{}]}}"#, post(1), post(2), post(1), photo(3), photo(9), photo(1));
    check(&response, &expected, &[]);
    assert_eq!(calls.get().len(), 1);
    assert_eq!(sorted(calls.flat()), [1, 2, 3, 9]);
    assert_eq!(sorted(ran.0.flat()), [1, 2, 3, 9]);
    assert_eq!(frames.at(user), [4]);
}

/// The same objects at two positions are rows at each: effects run once per position.
#[test]
fn a_loaded_object_is_one_row_per_position() {
    let mut other = None;
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        other = Some(user_position(b, true));
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "same", other.unwrap().object(), author::<UserById>);
    });
    let (data, calls, ran) = users_and_calls();
    let user = user_json(1, true);
    let post = format!(r#"{{"author":{user},"same":{user}}}"#);
    check(&op.run_with(&posts(&[1, 1]), &data), &format!(r#"{{"posts":[{post},{post}]}}"#), &[]);
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![1]], vec![1, 1]));
}

/// Everybody who waits for a key of the call hears of it, in both forms, and later calls of
/// the same loader are not affected.
#[test]
fn a_wrong_number_of_results_fails_waiting_rows_and_waiting_gets() {
    /// Loses a result if it is asked for key 1.
    struct Loses;
    impl Loader for Loses {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            WakeSelf(3).await;
            keys.iter().skip(usize::from(keys.contains(&1))).map(|&key| find_user(key)).collect()
        }
    }
    async fn twice(post: &Post, users: Lookup<'_, Loses>) -> Result<String, Failure> {
        let first = users.get(post.author.unwrap()).await;
        // Known to have failed: answered without a call.
        assert_eq!(first, users.get(post.author.unwrap()).await);
        let next = users.get(post.author.unwrap() + 10).await?.unwrap();
        Ok(format!("{} then {}", first.unwrap_err().message(), next.name))
    }
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<Loses>);
        b.field(post, "twice", Ty::STRING, twice);
    });
    let data = Context::new().with(Loses).with(Ran::default());
    let name = std::any::type_name::<Loses>();
    let failed = format!("loader `{name}` returned 1 results for 2 keys");
    let post = |id| format!(r#"{{"author":null,"twice":"{failed} then u{}"}}"#, id + 10);
    let error = |row| format!(r#"{failed} @ ["posts",{row},"author"]"#);
    let response = op.run_with(&posts(&[1, 2, 1]), &data);
    check(&response, &format!(r#"{{"posts":[{},{},{}]}}"#, post(1), post(2), post(1)), &[&error(0), &error(1), &error(2)]);
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake));
}

// ---- Loader calls that take their time --------------------------------------------------

/// The call wakes itself: the request yields to its executor and goes on.
#[test]
fn a_loader_call_that_yields() {
    struct Yields;
    impl Loader for Yields {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            WakeSelf(4).await;
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<Yields>);
    });
    let data = Context::new().with(Yields).with(Ran::default());
    let expected = format!(r#"{{"posts":[{{"author":{}}},{{"author":null}}]}}"#, user_json(1, true));
    check(&op.run_with(&posts(&[1, 0]), &data), &expected, &[]);
}

/// Two calls in a row are answered by threads, which wake the request from outside.
#[test]
fn a_loader_call_that_is_woken_from_another_thread() {
    struct Remote;
    impl Loader for Remote {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            let gate = Arc::<Gate>::default();
            let opened = gate.clone();
            let thread = std::thread::spawn(move || {
                std::thread::yield_now();
                opened.open(1);
            });
            gate.wait(1).await;
            thread.join().unwrap();
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    async fn next(post: &Post, users: Lookup<'_, Remote>) -> Result<String, Failure> {
        let user = users.get(post.author.unwrap()).await?.unwrap();
        Ok(users.get(user.id + 5).await?.unwrap().name.clone())
    }
    in_time(|| {
        let op = posts_plan(|b, post| {
            let user = user_position(b, true);
            b.field(post, "author", user.object(), author::<Remote>);
            b.field(post, "next", Ty::STRING, next);
        });
        for _ in 0..if cfg!(miri) { 3 } else { 200 } {
            let data = Context::new().with(Remote).with(Ran::default());
            let post = |id| format!(r#"{{"author":{},"next":"u{}"}}"#, user_json(id, true), id + 5);
            check(&op.run_with(&posts(&[1, 2]), &data), &format!(r#"{{"posts":[{},{}]}}"#, post(1), post(2)), &[]);
        }
    });
}

// ---- The size at which keys are hashed --------------------------------------------------

/// The queue compares up to 16 keys and hashes more. The first wave brings `known` keys, each
/// twice, and the second all of them again among new ones.
#[test]
fn duplicates_are_found_on_both_sides_of_the_switch_to_hashing() {
    for known in [1, 15, 16, 17, 40] {
        for new in [0, 1, 20] {
            let (op, user) = feeds_plan(true);
            let gate = Arc::<Gate>::default();
            let first: Vec<i64> = (1..=known).chain((1..=known).rev()).collect();
            let second: Vec<i64> = (1..=known + new).rev().chain(1..=known + new).collect();
            let authors = [&first[..], &second[..]];
            let (data, calls, ran) = users_and_calls();
            let (root, frames) = (feeds(&gate, &authors), Frames::default());
            let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&frames)));
            task.expect_parked();
            gate.open(0);
            task.expect_parked();
            gate.open(1);
            check(&task.expect_done(), &feeds_json(true, &authors), &[]);
            let mut expected = vec![(1..=known).collect::<Vec<_>>()];
            let mut rows = vec![known as usize];
            if new > 0 {
                expected.push((known + 1..=known + new).rev().collect());
                rows.push(new as usize);
            }
            assert_eq!(calls.get(), expected);
            assert_eq!(ran.0.flat(), expected.concat());
            assert_eq!(frames.at(user), rows);
        }
    }
}

/// The same through `get`, all in one wave: the switch happens among the keys of one call.
#[test]
fn awaited_duplicates_are_found_on_both_sides_of_the_switch_to_hashing() {
    let op = posts_plan(|b, post| {
        b.field(post, "authorName", Ty::STRING, author_name);
    });
    for distinct in [15, 16, 17, 18, 40] {
        let keys: Vec<i64> = (0..distinct * 3).map(|n| n % distinct + 1).collect();
        let (data, calls, _) = users_and_calls();
        let expected: Vec<String> = keys.iter().map(|id| format!(r#"{{"authorName":"u{id}"}}"#)).collect();
        check(&op.run_with(&posts(&keys), &data), &format!(r#"{{"posts":[{}]}}"#, expected.join(",")), &[]);
        assert_eq!(calls.get(), [(1..=distinct).collect::<Vec<_>>()]);
    }
}

/// An unshared loader has no use for either: every key is sent, in both forms.
#[test]
fn an_unshared_loader_never_looks_for_duplicates() {
    async fn name(post: &Post, users: Lookup<'_, Unshared>) -> Result<String, Failure> {
        let id = post.author.unwrap();
        let (first, again) = (users.get(id).await?.unwrap(), users.get(id).await?.unwrap());
        assert!(!std::ptr::eq(first, again));
        Ok(again.name.clone())
    }
    let op = posts_plan(|b, post| {
        let user = user_position(b, true);
        b.field(post, "author", user.object(), author::<Unshared>);
        b.field(post, "authorName", Ty::STRING, name);
    });
    let (loader, ran) = (Unshared::default(), Ran::default());
    let calls = loader.0.calls.clone();
    let data = Context::new().with(loader).with(ran.clone());
    let post = format!(r#"{{"author":{},"authorName":"u7"}}"#, user_json(7, true));
    let expected = format!(r#"{{"posts":[{}]}}"#, vec![post; 20].join(","));
    check(&op.run_with(&posts(&[7; 20]), &data), &expected, &[]);
    assert_eq!(calls.get(), [vec![7; 40], vec![7; 20]]);
    assert_eq!(ran.0.flat(), [7; 20]);
}

// ---- Misuse -----------------------------------------------------------------------------

/// A `get` that was ready at once is polled again, which a future need not allow. It may
/// panic, but it must not take the answer of another `get`, which would then wait forever.
#[test]
fn polling_a_finished_get_again_does_not_disturb_another() {
    /// Asks for the author, lets others go first, then takes the answer.
    async fn patient(post: &Post, users: Lookup<'_, UserById>, gate: &Shared) -> String {
        let mut get = users.get(post.author.unwrap());
        assert!(poll_fn(|cx| Poll::Ready(Pin::new(&mut get).poll(cx).is_pending())).await);
        gate.0.wait(2).await;
        get.await.unwrap().unwrap().name.clone()
    }
    async fn careless(post: &Post, users: Lookup<'_, UserById>, gate: &Shared) -> bool {
        gate.0.wait(1).await;
        let mut get = users.get(post.author.unwrap());
        assert!(poll_once(Pin::new(&mut get)).is_ready());
        let again = catch_unwind(AssertUnwindSafe(|| poll_once(Pin::new(&mut get)).is_ready()));
        !matches!(again, Ok(true))
    }
    struct Shared(Arc<Gate>);
    impl Resource for Shared {}
    let op = posts_plan(|b, post| {
        b.field(post, "patient", Ty::STRING, patient);
        b.field(post, "careless", Ty::BOOLEAN, careless);
    });
    let gate = Arc::<Gate>::default();
    let (data, ..) = users_and_calls();
    let (data, root) = (data.with(Shared(gate.clone())), posts(&[1]));
    let mut task = op.task(&root, &data);
    task.expect_parked();
    gate.open(1);
    task.expect_parked();
    gate.open(2);
    check(&task.expect_done(), r#"{"posts":[{"patient":"u1","careless":true}]}"#, &[]);
}

#[test]
#[should_panic(expected = "`get` polled after it completed")]
fn polling_a_finished_get_again_panics() {
    async fn twice(post: &Post, users: Lookup<'_, UserById>) -> bool {
        let mut get = users.get(post.author.unwrap());
        assert!((&mut get).await.is_ok());
        get.await.is_ok()
    }
    let op = posts_plan(|b, post| {
        b.field(post, "twice", Ty::BOOLEAN, twice);
    });
    op.run_with(&posts(&[1]), &users_and_calls().0);
}

// ---- With and without a loader ----------------------------------------------------------

/// The handle from a `FieldCx` is the one a parameter gives: both join one call.
#[test]
fn a_handle_made_from_the_field_context() {
    async fn from_context(post: &Post, cx: FieldCx<'_>) -> Result<Option<String>, Failure> {
        author_name(post, Lookup::of(cx)).await
    }
    fn author_from_context(post: &Post, cx: FieldCx<'_>) -> Load<UserById> {
        Lookup::of(cx).one(post.author.unwrap())
    }
    let op = posts_plan(|b, post| {
        let user = user_position(b, false);
        b.field(post, "name", Ty::STRING, from_context);
        b.field(post, "same", Ty::STRING, author_name);
        b.field(post, "author", user.object(), author_from_context);
    });
    let (data, calls, _) = users_and_calls();
    let post = |id| format!(r#"{{"name":"u{id}","same":"u{id}","author":{{"name":"u{id}"}}}}"#);
    check(&op.run_with(&posts(&[1, 2]), &data), &format!(r#"{{"posts":[{},{}]}}"#, post(1), post(2)), &[]);
    assert_eq!(calls.get(), [[1, 2]]);
}

/// The list of batchers is made with the first of them. A request may have none, have one from
/// the start, or make its first when everything else has finished.
#[test]
fn requests_with_no_loader_with_one_and_with_a_late_one_complete() {
    async fn waits(post: &Post) -> Option<i64> {
        WakeSelf(3).await;
        post.author
    }
    async fn late(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        WakeSelf(5).await;
        author_name(post, users).await
    }
    let (without, with, with_late) = (
        posts_plan(|b, post| {
            b.field(post, "v", Ty::INT, waits);
        }),
        posts_plan(|b, post| {
            b.field(post, "v", Ty::STRING, author_name);
        }),
        posts_plan(|b, post| {
            b.field(post, "v", Ty::STRING, late);
        }),
    );
    let root = posts(&[1, 2]);
    // The first brings no loader, and needs none.
    check(&without.run(&root), r#"{"posts":[{"v":1},{"v":2}]}"#, &[]);
    for op in [with, with_late] {
        let (data, calls, _) = users_and_calls();
        check(&op.run_with(&root, &data), r#"{"posts":[{"v":"u1"},{"v":"u2"}]}"#, &[]);
        assert_eq!(calls.get(), [[1, 2]]);
    }
}

// ---- Everything at once -----------------------------------------------------------------

/// Feeds arrive in random waves, loader calls return in random order, and every post asks in
/// both forms. Whatever happens: the right response, and every key sent once.
#[test]
fn random_waves() {
    /// The next number below `n` of a fixed sequence.
    fn below(state: &mut u64, n: u64) -> u64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*state >> 33) % n
    }
    async fn next_name(post: &Post, users: Lookup<'_, UserById>) -> Result<String, Failure> {
        let user = users.get(post.author.unwrap()).await?.unwrap();
        Ok(users.get(user.id + 1).await?.unwrap().name.clone())
    }
    let mut b = Operation::builder();
    let (query, feed, post) = (b.position::<Feeds>(), b.position::<Feed>(), b.position::<Post>());
    let user = user_position(&mut b, true);
    b.field(query, "feeds", feed.list(), by_ref(|r: &Feeds| &r.0[..]));
    b.field(feed, "posts", post.list(), feed_posts);
    b.field(post, "author", user.object(), author::<UserById>);
    b.field(post, "next", Ty::STRING, next_name);
    let op = Op::new(b, query);
    for seed in 0..if cfg!(miri) { 5 } else { 500 } {
        let mut random = seed;
        let authors: Vec<Vec<i64>> =
            (0..6).map(|_| (0..below(&mut random, 9)).map(|_| below(&mut random, 30) as i64 + 1).collect()).collect();
        let slices: Vec<&[i64]> = authors.iter().map(Vec::as_slice).collect();
        let (gate, calls_gate) = (Arc::<Gate>::default(), Arc::<Gate>::default());
        let (users, ran) = (UserById { gate: Some(calls_gate.clone()), ..UserById::default() }, Ran::default());
        let calls = users.calls.clone();
        let (data, root) = (Context::new().with(users).with(ran.clone()), feeds(&gate, &slices));
        let mut task = op.task(&root, &data);
        let response = loop {
            if let Poll::Ready(response) = task.settle() {
                break response;
            }
            let events = [(&gate, gate.waiting()), (&calls_gate, calls_gate.waiting())];
            let events: Vec<_> = events.iter().flat_map(|(gate, names)| names.iter().map(move |name| (gate, *name))).collect();
            assert!(!events.is_empty(), "seed {seed}: the request waits for nothing");
            for _ in 0..=below(&mut random, 2) {
                let (gate, name) = events[below(&mut random, events.len() as u64) as usize];
                gate.open(name);
            }
            assert!(task.is_woken(), "seed {seed}: nothing woke the task");
        };
        let post = |&id: &i64| format!(r#"{{"author":{},"next":"u{}"}}"#, user_json(id, true), id + 1);
        let feed = |authors: &Vec<i64>| format!(r#"{{"posts":[{}]}}"#, authors.iter().map(post).collect::<Vec<_>>().join(","));
        check(&response, &format!(r#"{{"feeds":[{}]}}"#, authors.iter().map(feed).collect::<Vec<_>>().join(",")), &[]);
        let distinct = |keys: Vec<i64>| {
            let mut keys = sorted(keys);
            keys.dedup();
            keys
        };
        let flat = authors.concat();
        assert_eq!(sorted(ran.0.flat()), distinct(flat.clone()), "seed {seed}");
        assert_eq!(sorted(calls.flat()), distinct(flat.iter().flat_map(|id| [*id, id + 1]).collect()), "seed {seed}");
    }
}
