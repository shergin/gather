//! What an observer is told of resolvers and loaders: what they are called, how many keys there are
//! in a call, and what runs inside of which.

mod kit;

use std::any::type_name;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use kit::*;
use manifold::*;

// ---- An observer ------------------------------------------------------------------------

/// Notes the pieces of work that it is told of, each as `Effect author 3`, which of them have
/// ended, and which run just now. It is a context value as well, for resolvers to ask.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Notes>>);

#[derive(Default)]
struct Notes {
    works: Vec<(String, bool)>,
    inside: Vec<String>,
}

impl Resource for Seen {}

impl Seen {
    /// Everything that was told of.
    fn works(&self) -> Vec<String> {
        self.0.lock().unwrap().works.iter().map(|(work, _)| work.clone()).collect()
    }

    /// What has not ended.
    fn open(&self) -> Vec<String> {
        self.0.lock().unwrap().works.iter().filter(|(_, ended)| !ended).map(|(work, _)| work.clone()).collect()
    }

    /// What runs just now, the operation first.
    fn inside(&self) -> Vec<String> {
        self.0.lock().unwrap().inside.clone()
    }
}

impl Observer for Seen {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let text = format!("{:?} {} {}", work.kind, work.name, work.size);
        let mut notes = self.0.lock().unwrap();
        notes.works.push((text.clone(), false));
        Some(Arc::new(Piece { seen: self, number: notes.works.len() - 1, text }))
    }
}

struct Piece<'s> {
    seen: &'s Seen,
    number: usize,
    text: String,
}

impl Span for Piece<'_> {
    fn run(&self, part: &mut dyn FnMut()) {
        self.seen.0.lock().unwrap().inside.push(self.text.clone());
        part();
        self.seen.0.lock().unwrap().inside.pop();
    }
}

impl Drop for Piece<'_> {
    fn drop(&mut self) {
        self.seen.0.lock().unwrap().works[self.number].1 = true;
    }
}

const OPERATION: &str = "Operation  1";

fn batch<L: Loader>(keys: usize) -> String {
    format!("Batch {} {keys}", type_name::<L>())
}

// ---- Plans ------------------------------------------------------------------------------

struct Post {
    id: i64,
    /// A key of [`UserById`]: 0 is missing, and a negative one fails.
    author: i64,
}

struct Root {
    posts: Vec<Post>,
}

fn posts(authors: &[i64]) -> Root {
    Root { posts: authors.iter().zip(1..).map(|(&author, id)| Post { id, author }).collect() }
}

/// `{ posts { <fields> } }`
fn posts_plan(fields: impl FnOnce(&mut OperationBuilder, At<Post>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, post) = (b.position::<Root>(), b.position::<Post>());
    b.field(query, "posts", post.list(), by_ref(|r: &Root| &r.posts[..]));
    fields(&mut b, post);
    Op::new(b, query)
}

fn users(b: &mut OperationBuilder) -> At<User> {
    let user = b.position::<User>();
    b.field(user, "name", Ty::STRING, user_name);
    user
}

fn author<L: Loader<Key = i64>>(post: &Post, loads: Lookup<L>) -> Load<L> {
    loads.load(post.author)
}

async fn author_name(post: &Post, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    Ok(users.get(post.author).await?.map(|user| user.name.clone()))
}

/// Runs a request to its end, and returns what the observer was told.
#[track_caller]
fn told(op: &Op<Root>, root: &Root, context: &Context) -> Vec<String> {
    let seen = Seen::default();
    let _ = block_on(op.start(root, Request::new(context).observer(&seen)));
    assert_eq!(seen.open(), [""; 0]);
    seen.works()
}

// ---- Resolvers --------------------------------------------------------------------------

/// A resolver of one object at a time is one effect for a frame, and so is one of all of them. A pure
/// one is none.
#[test]
fn an_async_resolver_is_an_effect() {
    async fn each(post: &Post) -> i64 {
        post.id
    }
    async fn all(posts: Vec<&Post>) -> Vec<i64> {
        posts.iter().map(|post| post.id).collect()
    }
    let op = posts_plan(|b, post| {
        b.field(post, "pure", Ty::INT, |post: &Post| post.id);
        b.field(post, "each", Ty::INT, each);
        b.field(post, "all", Ty::INT, all).name("Post.all");
    });
    assert_eq!(told(&op, &posts(&[1, 2, 3]), &Context::new()), [OPERATION, "Effect each 3", "Effect Post.all 3"]);
}

// ---- The calls of loaders ---------------------------------------------------------------

/// Another loader of the same keys, which is given every key as often as it is asked for.
struct Unshared(Calls);

impl Loader for Unshared {
    type Key = i64;
    type Value = User;
    const SHARED: bool = false;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.0.record(keys);
        keys.iter().map(|&key| find_user(key)).collect()
    }
}

#[test]
fn a_call_has_the_name_of_its_loader_and_the_size_of_its_keys() {
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "other", user.object(), author::<Unshared>);
    });
    let (shared, unshared) = (UserById::default(), Unshared(Calls::default()));
    let calls = [shared.calls.clone(), unshared.0.clone()];
    let context = Context::new().with(shared).with(unshared);
    // One that is missing and one that fails are keys like the others.
    let told = told(&op, &posts(&[7, 0, -5, 7]), &context);
    assert_eq!(calls.map(|calls| calls.get()), [[vec![7, 0, -5]], [vec![7, 0, -5, 7]]]);
    assert_eq!(told, [OPERATION, "Effect author 4", "Effect other 4", &batch::<UserById>(3), &batch::<Unshared>(4)]);
}

/// Asks for the key after the post's own, when the event of the post has happened.
async fn next_name(post: &Post, users: Lookup<'_, UserById>, cx: FieldCx<'_>) -> Result<Option<String>, Failure> {
    cx.context::<Arc<Gate>>().wait(100 + post.id).await;
    Ok(users.get(post.author + 1).await?.map(|user| user.name.clone()))
}

/// Neither a key that has an answer nor one whose call is still out is a part of a later call. Where
/// nothing else is asked for, there is none.
#[test]
fn keys_that_are_known_are_not_counted_again() {
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "next", Ty::STRING, next_name);
    });
    let gate = Arc::<Gate>::default();
    let loader = UserById { gate: Some(gate.clone()), ..UserById::default() };
    let calls = loader.calls.clone();
    let (context, root, seen) = (Context::new().with(loader).with(gate.clone()), posts(&[1, 2, 3]), Seen::default());
    let mut request = Stepped::new(op.start(&root, Request::new(&context).observer(&seen)));
    request.expect_parked();
    assert_eq!(seen.works(), [OPERATION, "Effect author 3", "Effect next 3", &batch::<UserById>(3)]);
    // Key 2, which is on its way, and key 4, which is new.
    gate.open(101);
    request.expect_parked();
    assert_eq!(seen.works().len(), 4);
    gate.open(103);
    request.expect_parked();
    assert_eq!(seen.works()[4..], [batch::<UserById>(1)]);
    // The answers, and then key 3, which has one.
    gate.open(1);
    gate.open(4);
    request.expect_parked();
    gate.open(102);
    let name = |id| format!(r#"{{"author":{{"name":"u{id}"}},"next":"u{}"}}"#, id + 1);
    check(&request.expect_done(), &format!(r#"{{"posts":[{},{},{}]}}"#, name(1), name(2), name(3)), &[]);
    drop(request);
    assert_eq!((seen.works().len(), seen.open().len()), (5, 0));
    assert_eq!(calls.get(), [vec![1, 2, 3], vec![4]]);
}

/// Both forms join one call. The load as data is done when it has given its keys, and the resolver that
/// awaits its own when it has their answers.
#[test]
fn a_key_that_is_awaited_is_in_the_call_with_loads_as_data() {
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<UserById>);
        b.field(post, "name", Ty::STRING, author_name);
        b.field(post, "next", user.object(), |post: &Post, users: Lookup<UserById>| users.load(post.author + 1));
    });
    let gate = Arc::<Gate>::default();
    let loader = UserById { gate: Some(gate.clone()), ..UserById::default() };
    let (context, root, seen) = (Context::new().with(loader), posts(&[5, 8]), Seen::default());
    let mut request = Stepped::new(op.start(&root, Request::new(&context).observer(&seen)));
    request.expect_parked();
    let call = batch::<UserById>(4);
    assert_eq!(seen.works(), [OPERATION, "Effect author 2", "Effect name 2", "Effect next 2", &call]);
    assert_eq!(seen.open(), [OPERATION, "Effect name 2", &call]);
    gate.open(5);
    assert!(request.expect_done().errors.is_empty());
    drop(request);
    assert_eq!((seen.works().len(), seen.open().len()), (5, 0));
}

/// What each of them says it runs inside of, whenever it runs.
#[test]
fn a_resolver_runs_in_its_effect_and_a_loader_in_its_call() {
    /// Notes what it runs inside of with each poll of `future`.
    async fn noted<F: Future>(seen: &Seen, notes: &Notes, future: F) -> F::Output {
        let mut future = pin!(future);
        std::future::poll_fn(|cx| {
            notes.0.lock().unwrap().push(seen.inside().join(" > "));
            future.as_mut().poll(cx)
        })
        .await
    }

    #[derive(Default)]
    struct Notes(Mutex<Vec<String>>);
    impl Resource for Notes {}

    struct Slow(Seen, Arc<Notes>);
    impl Loader for Slow {
        type Key = i64;
        type Value = User;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            noted(&self.0, &self.1, WakeSelf(3)).await;
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }

    async fn awaits(post: &Post, seen: &Seen, notes: &Notes, users: Lookup<'_, Slow>) -> Result<Option<String>, Failure> {
        let user = noted(seen, notes, users.get(post.author)).await?;
        // The answer came from inside the call. What is done with it is the resolver's.
        noted(seen, notes, WakeSelf(2)).await;
        Ok(user.map(|user| user.name.clone()))
    }

    let op = posts_plan(|b, post| _ = b.field(post, "awaits", Ty::STRING, awaits));
    let (seen, called) = (Seen::default(), Arc::new(Notes::default()));
    let context = Context::new().with(seen.clone()).with(Notes::default()).with(Slow(seen.clone(), called.clone()));
    let root = posts(&[1, 2]);
    check(&block_on(op.start(&root, Request::new(&context).observer(&seen))), r#"{"posts":[{"awaits":"u1"},{"awaits":"u2"}]}"#, &[]);
    for (notes, work) in [(context.get::<Notes>().unwrap(), "Effect awaits 2".to_owned()), (&called, batch::<Slow>(2))] {
        let notes = notes.0.lock().unwrap();
        assert!(notes.len() > 3);
        assert_eq!(*notes, vec![format!("{OPERATION} > {work}"); notes.len()]);
    }
}

/// A loader that costs something is told of when it is to be called, and is not called.
#[test]
fn a_call_without_the_points_is_over_at_once() {
    struct Priced;
    impl Loader for Priced {
        type Key = i64;
        type Value = User;
        const COST: u32 = 3;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            assert_eq!(keys.len(), 2, "there are points for two keys");
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<Priced>);
    });
    let context = Context::new().with(Priced);
    for (authors, cut) in [(&[1, 2, 1][..], None), (&[1, 2, 3], Some(Cut::Points))] {
        let (root, seen) = (posts(authors), Seen::default());
        let response = block_on(op.start(&root, Request::new(&context).observer(&seen).budget(Budget { points: 6, ..Budget::UNLIMITED })));
        assert_eq!(response.cut, cut);
        assert_eq!(seen.works(), [OPERATION, "Effect author 3", &batch::<Priced>(if cut.is_some() { 3 } else { 2 })]);
        assert_eq!(seen.open(), [""; 0]);
    }
}

/// A loader that takes two keys at most, for 3 points each. A call waits for its first key.
struct Pairs(Arc<Gate>);

impl Loader for Pairs {
    type Key = i64;
    type Value = User;
    const MOST: usize = 2;
    const COST: u32 = 3;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.0.wait(keys[0]).await;
        keys.iter().map(|&key| find_user(key)).collect()
    }
}

/// Keys that go out in several calls are told of call by call, each with the keys that it has, and each
/// is over when it has come back.
#[test]
fn each_call_of_a_loader_that_takes_few_keys() {
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<Pairs>);
    });
    let (gate, seen) = (Arc::<Gate>::default(), Seen::default());
    let (context, root) = (Context::new().with(Pairs(gate.clone())), posts(&[1, 2, 3, 2, 4, 5]));
    let mut request = Stepped::new(op.start(&root, Request::new(&context).observer(&seen)));
    request.expect_parked();
    let (two, one) = (batch::<Pairs>(2), batch::<Pairs>(1));
    assert_eq!(seen.works(), [OPERATION, "Effect author 6", &two, &two, &one]);
    assert_eq!(seen.open(), [OPERATION, &two, &two, &one]);
    gate.open(5);
    request.expect_parked();
    assert_eq!(seen.open(), [OPERATION, &two, &two]);
    gate.open(1);
    request.expect_parked();
    assert_eq!(seen.open(), [OPERATION, &two]);
    gate.open(3);
    assert!(request.expect_done().errors.is_empty());
    drop(request);
    assert_eq!((seen.works().len(), seen.open().len()), (5, 0));
}

/// The call that there are not the points for is told of with the keys that it would have had, and is over
/// at once. Of those after it nothing is told: they are never tried.
#[test]
fn a_call_without_the_points_between_others() {
    let op = posts_plan(|b, post| {
        let user = users(b);
        b.field(post, "author", user.object(), author::<Pairs>);
    });
    let (gate, seen) = (Arc::<Gate>::default(), Seen::default());
    let (context, root) = (Context::new().with(Pairs(gate.clone())), posts(&[1, 2, 3, 4, 5, 6, 7]));
    let mut request = Stepped::new(op.start(&root, Request::new(&context).observer(&seen).budget(Budget { points: 17, ..Budget::UNLIMITED })));
    request.expect_parked();
    let two = batch::<Pairs>(2);
    assert_eq!(seen.works(), [OPERATION, "Effect author 7", &two, &two, &two]);
    assert_eq!(seen.open(), [OPERATION, &two, &two]);
    gate.open(1);
    gate.open(3);
    assert_eq!(request.expect_done().cut, Some(Cut::Points));
    drop(request);
    assert_eq!((seen.works().len(), seen.open().len()), (5, 0));
}

/// The call, and the resolver that waits for it, end when the loader panics, and so does all when a
/// request is dropped.
#[test]
fn work_ends_with_a_loader_that_panics_and_with_a_request_that_is_dropped() {
    struct Panics(Arc<Gate>);
    impl Loader for Panics {
        type Key = i64;
        type Value = User;

        async fn load(&self, _: &[i64]) -> Vec<Loaded<User>> {
            self.0.wait(1).await;
            panic!("a loader of the tests panics");
        }
    }
    async fn awaits(post: &Post, users: Lookup<'_, Panics>) -> Result<Option<String>, Failure> {
        Ok(users.get(post.author).await?.map(|user| user.name.clone()))
    }
    let op = posts_plan(|b, post| _ = b.field(post, "awaits", Ty::STRING, awaits));
    for panics in [true, false] {
        let gate = Arc::<Gate>::default();
        let (context, root, seen) = (Context::new().with(Panics(gate.clone())), posts(&[1, 2]), Seen::default());
        let mut request = Stepped::new(op.start(&root, Request::new(&context).observer(&seen)));
        request.expect_parked();
        assert_eq!(seen.open(), [OPERATION, "Effect awaits 2", &batch::<Panics>(2)]);
        if panics {
            gate.open(1);
            let polled: std::thread::Result<Poll<Response>> = catch_unwind(AssertUnwindSafe(|| request.poll()));
            assert!(polled.is_err());
        }
        drop(request);
        assert_eq!(seen.open(), [""; 0]);
    }
}

// ---- A schema ---------------------------------------------------------------------------

/// From a document to the names of a schema that is derived from types.
#[test]
fn the_fields_of_a_schema_are_called_as_it_calls_them() {
    #[derive(Object)]
    struct Person {
        name: String,
    }

    #[derive(Object)]
    #[graphql(name = "Article")]
    struct Text {
        title: String,
        #[graphql(skip)]
        by: i64,
    }

    #[derive(Object)]
    struct Query {
        texts: Vec<Text>,
    }

    struct People;
    impl Loader for People {
        type Key = i64;
        type Value = Person;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Person>> {
            keys.iter().map(|key| Loaded::Found(Person { name: format!("p{key}") })).collect()
        }
    }

    #[resolvers]
    impl Text {
        fn written_by(&self, people: Lookup<People>) -> Load<People> {
            people.load(self.by)
        }

        async fn length(&self) -> i32 {
            self.title.len() as i32
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let text = |title: &str, by| Text { title: title.to_owned(), by };
    let service = b.build().unwrap().serve().query(Query { texts: vec![text("One", 1), text("Two", 1), text("Three", 2)] }).build().unwrap();
    let (context, seen) = (Context::new().with(People), Seen::default());
    let document = "query Shelf { texts { size: length writtenBy { name } } }";
    let reply = block_on(service.execute(document, None, None, Request::new(&context).observer(&seen)));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"data":{"texts":[{"size":3,"writtenBy":{"name":"p1"}},{"size":3,"writtenBy":{"name":"p1"}},{"size":5,"writtenBy":{"name":"p2"}}]}}"#
    );
    assert_eq!(seen.works(), ["Operation query Shelf 1", "Effect Article.length 3", "Effect Article.writtenBy 3", &batch::<People>(2)]);
    assert_eq!(seen.open(), [""; 0]);
}
