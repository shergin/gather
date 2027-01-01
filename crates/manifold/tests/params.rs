//! Typed parameters: what a resolver takes after its parent, found by type (see the table in
//! `src/param.rs`), and when a missing one is reported.

use std::any::Any;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::Poll;

mod common;

use common::block_on;
use manifold::*;

// ---- Data -------------------------------------------------------------------------------

struct Root;

#[derive(Clone)]
struct User {
    id: i64,
    name: String,
    /// 0 is nobody, and the lookup of a negative key fails.
    boss: i64,
    mentor: i64,
    posts: Vec<Post>,
}

#[derive(Clone)]
struct Post {
    title: String,
    author: i64,
    editor: i64,
}

fn post(title: &str, author: i64, editor: i64) -> Post {
    Post { title: title.into(), author, editor }
}

static USERS: LazyLock<Vec<User>> = LazyLock::new(|| {
    vec![
        User { id: 1, name: "Ada".into(), boss: 2, mentor: 2, posts: vec![post("Notes", 1, 2), post("Engines", 1, 3)] },
        User { id: 2, name: "Bob".into(), boss: 0, mentor: 3, posts: vec![post("Boats", 2, 1)] },
        User { id: 3, name: "Carol".into(), boss: -1, mentor: 1, posts: vec![] },
    ]
});

/// Context values.
struct Cdn {
    host: String,
}

impl Resource for Cdn {}

struct Db {
    base: i64,
}

impl Resource for Db {}

/// A context value that resolvers do not take as a parameter.
struct Locale(&'static str);

/// Arguments of fields.
struct Size {
    px: i64,
}

struct First(usize);

enum Pick {
    Author,
    Editor,
}

fn context() -> Context {
    Context::new().with(Cdn { host: "cdn".into() }).with(Db { base: 100 }).with(Locale("en"))
}

/// Looks users up in [`USERS`] and records the keys of every call.
#[derive(Clone, Default)]
struct UserById(Arc<Mutex<Vec<Vec<i64>>>>);

impl Loader for UserById {
    type Key = i64;
    type Value = User;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.0.lock().unwrap().push(keys.to_vec());
        pause().await;
        let find = |key: &i64| match USERS.iter().find(|user| user.id == *key) {
            _ if *key < 0 => Loaded::Failed(format!("lookup of {key} failed").into()),
            Some(user) => Loaded::Found(user.clone()),
            None => Loaded::Missing,
        };
        keys.iter().map(find).collect()
    }
}

// ---- Harness ----------------------------------------------------------------------------

/// The plan of `{ users { <fields> } }` over [`USERS`].
#[track_caller]
fn users_plan(fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (Operation, At<Root>) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), |_: &Root| -> &'static [User] { &USERS });
    fields(&mut b, user);
    (b.build(), query)
}

/// Runs `{ users { <fields> } }`. The text of the list, and each error as `message @ path`.
#[track_caller]
fn run(context: &Context, fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (String, Vec<String>) {
    let (built, query) = users_plan(fields);
    let response = block_on(built.execute(query, &Root, Request::new(context)));
    let errors = response.errors.iter().map(|e| format!("{} @ {}", e.message, e.path_json())).collect();
    let text = String::from_utf8(response.data).unwrap();
    let list = text.strip_prefix(r#"{"users":"#).and_then(|text| text.strip_suffix('}'));
    (list.unwrap_or_else(|| panic!("unexpected data: {text}")).to_owned(), errors)
}

/// The same with [`context`], and without errors.
#[track_caller]
fn users(fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> String {
    let (text, errors) = run(&context(), fields);
    assert_eq!(errors, [""; 0]);
    text
}

/// A position for posts with their title and, if `framed`, an effect.
fn post_position(b: &mut OperationBuilder, framed: bool) -> At<Post> {
    let post = b.position::<Post>();
    b.field(post, "title", Ty::STRING, by_ref(|p: &Post| &p.title));
    if framed {
        b.field(post, "length", Ty::INT, post_length);
    }
    post
}

/// A position for users with their name and, if `framed`, an effect.
fn person_position(b: &mut OperationBuilder, framed: bool) -> At<User> {
    let person = b.position::<User>();
    b.field(person, "name", Ty::STRING, by_ref(|u: &User| &u.name));
    if framed {
        b.field(person, "score", Ty::INT, score);
    }
    person
}

async fn post_length(p: &Post) -> i64 {
    pause().await;
    p.title.len() as i64
}

async fn score(u: &User) -> i64 {
    pause().await;
    u.id * 10
}

/// Suspends twice, so that the request returns `Pending`: a future that is not ready on its
/// first poll is polled again at once, and only a wake-up from that second poll is a yield.
async fn pause() {
    let mut left = 2;
    poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(());
        }
        left -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

fn message(panic: Box<dyn Any + Send>) -> String {
    match panic.downcast::<String>() {
        Ok(message) => *message,
        Err(panic) => (*panic.downcast::<&str>().expect("a panic with a message")).to_owned(),
    }
}

// ---- Pure leaves ------------------------------------------------------------------------

#[test]
fn leaf_with_a_context_value() {
    fn avatar(u: &User, cdn: &Cdn) -> String {
        format!("{}/{}", cdn.host, u.id)
    }

    let text = users(|b, user| {
        b.field(user, "avatar", Ty::STRING, avatar);
    });
    assert_eq!(text, r#"[{"avatar":"cdn/1"},{"avatar":"cdn/2"},{"avatar":"cdn/3"}]"#);
}

/// Ada's host is the CDN's, and everybody else's is their own name.
#[test]
fn leaf_borrowing_from_the_parent_or_the_context_value() {
    fn host<'a>(u: &'a User, cdn: &'a Cdn) -> &'a str {
        if u.id == 1 { &cdn.host } else { &u.name }
    }

    let text = users(|b, user| {
        b.field(user, "host", Ty::STRING, host);
    });
    assert_eq!(text, r#"[{"host":"cdn"},{"host":"Bob"},{"host":"Carol"}]"#);
}

#[test]
fn leaf_borrowing_from_the_context_value_only() {
    fn host<'a>(_: &User, cdn: &'a Cdn) -> &'a str {
        &cdn.host
    }

    let text = users(|b, user| {
        b.field(user, "host", Ty::STRING, host);
    });
    assert_eq!(text, r#"[{"host":"cdn"},{"host":"cdn"},{"host":"cdn"}]"#);
}

#[test]
fn leaf_with_arguments_of_its_own_field() {
    fn scaled(u: &User, Args(size): Args<Size>) -> i64 {
        u.id * size.px
    }

    let text = users(|b, user| {
        b.field(user, "small", Ty::INT, scaled).args(Size { px: 16 });
        b.field(user, "large", Ty::INT, scaled).args(Size { px: 64 });
    });
    assert_eq!(text, r#"[{"small":16,"large":64},{"small":32,"large":128},{"small":48,"large":192}]"#);
}

// ---- Order and number -------------------------------------------------------------------

#[test]
fn parameters_in_any_order_and_number() {
    fn two(u: &User, Args(size): Args<Size>, cdn: &Cdn) -> String {
        format!("{} {} {}", u.id, size.px, cdn.host)
    }

    fn three(u: &User, db: &Db, cx: FieldCx<'_>, cdn: &Cdn) -> String {
        format!("{} {} {} {}", u.id, db.base, cx.context::<Locale>().0, cdn.host)
    }

    fn four(u: &User, cdn: &Cdn, db: &Db, Args(size): Args<Size>, cx: FieldCx<'_>) -> String {
        format!("{} {} {} {} {}", u.id, cdn.host, db.base, size.px, cx.context::<Locale>().0)
    }

    async fn four_async(u: &User, cx: FieldCx<'_>, Args(size): Args<'_, Size>, db: &Db, cdn: &Cdn) -> String {
        pause().await;
        format!("{} {} {} {} {}", u.id, cx.context::<Locale>().0, size.px, db.base, cdn.host)
    }

    let text = users(|b, user| {
        b.field(user, "two", Ty::STRING, two).args(Size { px: 2 });
        b.field(user, "three", Ty::STRING, three);
        b.field(user, "four", Ty::STRING, four).args(Size { px: 4 });
        b.field(user, "fourAsync", Ty::STRING, four_async).args(Size { px: 5 });
    });
    let row = |id| format!(r#"{{"two":"{id} 2 cdn","three":"{id} 100 en cdn","four":"{id} cdn 100 4 en","fourAsync":"{id} en 5 100 cdn"}}"#);
    assert_eq!(text, format!("[{},{},{}]", row(1), row(2), row(3)));
}

// ---- Objects ----------------------------------------------------------------------------

/// The arguments' lifetime tied to the parent's, and left alone.
#[test]
fn pure_objects_with_arguments_in_place_and_gathered() {
    fn tied<'a>(u: &'a User, Args(n): Args<'a, First>) -> &'a [Post] {
        &u.posts[..n.0.min(u.posts.len())]
    }

    fn untied<'a>(u: &'a User, Args(n): Args<'_, First>) -> &'a [Post] {
        &u.posts[..n.0.min(u.posts.len())]
    }

    let in_place = users(|b, user| {
        let post = post_position(b, false);
        b.field(user, "one", post.list(), tied).args(First(1));
        b.field(user, "two", post.list(), untied).args(First(2));
    });
    assert_eq!(
        in_place,
        concat!(r#"[{"one":[{"title":"Notes"}],"two":[{"title":"Notes"},{"title":"Engines"}]},"#, r#"{"one":[{"title":"Boats"}],"two":[{"title":"Boats"}]},"#, r#"{"one":[],"two":[]}]"#)
    );

    let gathered = users(|b, user| {
        let post = post_position(b, true);
        b.field(user, "one", post.list(), tied).args(First(1));
        b.field(user, "two", post.list(), untied).args(First(2));
    });
    assert_eq!(
        gathered,
        concat!(
            r#"[{"one":[{"title":"Notes","length":5}],"two":[{"title":"Notes","length":5},{"title":"Engines","length":7}]},"#,
            r#"{"one":[{"title":"Boats","length":5}],"two":[{"title":"Boats","length":5}]},"#,
            r#"{"one":[],"two":[]}]"#
        )
    );
}

// ---- Effects ----------------------------------------------------------------------------

#[test]
fn async_leaf_with_a_context_value_and_arguments() {
    async fn avatar(u: &User, cdn: &Cdn, Args(size): Args<'_, Size>) -> Result<String, String> {
        pause().await;
        if u.id == 2 { Err(format!("{} has no avatar", u.name)) } else { Ok(format!("{}/{}?s={}", cdn.host, u.id, size.px)) }
    }

    let (text, errors) = run(&context(), |b, user| {
        b.field(user, "avatar", Ty::STRING, avatar).args(Size { px: 64 });
    });
    assert_eq!(text, r#"[{"avatar":"cdn/1?s=64"},{"avatar":null},{"avatar":"cdn/3?s=64"}]"#);
    assert_eq!(errors, [r#"Bob has no avatar @ ["users",1,"avatar"]"#]);
}

/// A load that is awaited and a load written as data share one call. The loaded user is
/// returned by reference, to be written from the loader's values or to become a row.
#[test]
fn awaited_load_shares_its_call_with_a_load_as_data() {
    async fn boss<'a>(u: &'a User, users: Lookup<'a, UserById>) -> Result<Option<&'a User>, String> {
        users.get(u.boss).await.map_err(|failure| failure.message().to_owned())
    }

    fn mentor(u: &User, users: Lookup<UserById>) -> Load<UserById> {
        users.load(u.mentor)
    }

    for framed in [false, true] {
        let users = UserById::default();
        let calls = Arc::clone(&users.0);
        let (text, errors) = run(&context().with(users), |b, user| {
            let person = person_position(b, framed);
            b.field(user, "boss", person.object(), boss);
            b.field(user, "mentor", person.object(), mentor);
        });
        let person = |name: &str, score: i64| if framed { format!(r#"{{"name":"{name}","score":{score}}}"#) } else { format!(r#"{{"name":"{name}"}}"#) };
        let (ada, bob, carol) = (person("Ada", 10), person("Bob", 20), person("Carol", 30));
        assert_eq!(text, format!(r#"[{{"boss":{bob},"mentor":{bob}}},{{"boss":null,"mentor":{carol}}},{{"boss":null,"mentor":{ada}}}]"#));
        assert_eq!(errors, [r#"lookup of -1 failed @ ["users",2,"boss"]"#]);
        let mut calls = calls.lock().unwrap().clone();
        calls.iter_mut().for_each(|keys| keys.sort());
        assert_eq!(calls, [[-1, 0, 1, 2, 3]]);
    }
}

#[test]
fn batch_with_a_context_value_and_arguments() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn posts(users: Vec<&User>, db: &Db, Args(first): Args<'_, First>) -> Result<Vec<Vec<Post>>, String> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        if first.0 == 0 {
            return Err(format!("db {} was asked for nothing", db.base));
        }
        Ok(users.iter().map(|u| u.posts.iter().take(first.0).cloned().collect()).collect())
    }

    let text = users(|b, user| {
        let post = post_position(b, false);
        b.field(user, "posts", post.list(), posts).args(First(1));
    });
    assert_eq!(text, r#"[{"posts":[{"title":"Notes"}]},{"posts":[{"title":"Boats"}]},{"posts":[]}]"#);
    assert_eq!(std::mem::take(&mut *CALLS.lock().unwrap()), [[1, 2, 3]]);

    let (text, errors) = run(&context(), |b, user| {
        let post = post_position(b, false);
        b.field(user, "posts", post.list(), posts).args(First(0));
    });
    assert_eq!(text, r#"[{"posts":null},{"posts":null},{"posts":null}]"#);
    assert_eq!(errors, [0, 1, 2].map(|row| format!(r#"db 100 was asked for nothing @ ["users",{row},"posts"]"#)));
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2, 3]]);
}

#[test]
fn batch_over_references_with_a_context_value() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn karma(users: Vec<&User>, db: &Db) -> Vec<i64> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| db.base + u.id).collect()
    }

    let text = users(|b, user| {
        b.field(user, "karma", Ty::INT, karma);
    });
    assert_eq!(text, r#"[{"karma":101},{"karma":102},{"karma":103}]"#);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2, 3]]);
}

#[test]
fn load_as_data_with_arguments() {
    fn person(p: &Post, users: Lookup<UserById>, Args(pick): Args<Pick>) -> Load<UserById> {
        users.load(match pick {
            Pick::Author => p.author,
            Pick::Editor => p.editor,
        })
    }

    let users = UserById::default();
    let calls = Arc::clone(&users.0);
    let (text, errors) = run(&context().with(users), |b, user| {
        let (post, named) = (b.position::<Post>(), person_position(b, false));
        b.field(user, "posts", post.list(), by_ref(|u: &User| &u.posts[..]));
        b.field(post, "author", named.object(), person).args(Pick::Author);
        b.field(post, "editor", named.object(), person).args(Pick::Editor);
    });
    assert_eq!(
        text,
        concat!(
            r#"[{"posts":[{"author":{"name":"Ada"},"editor":{"name":"Bob"}},{"author":{"name":"Ada"},"editor":{"name":"Carol"}}]},"#,
            r#"{"posts":[{"author":{"name":"Bob"},"editor":{"name":"Ada"}}]},"#,
            r#"{"posts":[]}]"#
        )
    );
    assert_eq!(errors, [""; 0]);
    let mut calls = calls.lock().unwrap().clone();
    calls.iter_mut().for_each(|keys| keys.sort());
    assert_eq!(calls, [[1, 2, 3]]);
}

// ---- A context value in an `Arc` --------------------------------------------------------

/// What everything that needs it holds: resolvers from the context, and a loader for itself.
struct Names(Vec<&'static str>);

impl Resource for Names {}

struct NameById(Arc<Names>);

impl Loader for NameById {
    type Key = i64;
    type Value = &'static str;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<&'static str>> {
        keys.iter().map(|key| self.0.0.get(*key as usize).map_or(Loaded::Missing, |name| Loaded::Found(*name))).collect()
    }
}

#[test]
fn a_context_value_in_an_arc_is_one() {
    fn pure<'a>(u: &User, names: &'a Arc<Names>) -> &'a str {
        names.0[u.id as usize]
    }

    /// It is the value itself, which may be kept for longer than the request.
    async fn count(_: &User, names: &Arc<Names>) -> i64 {
        pause().await;
        Arc::strong_count(&Arc::clone(names)) as i64
    }

    async fn found(u: &User, names: Lookup<'_, NameById>) -> Result<Option<String>, Failure> {
        Ok(names.get(u.boss).await?.map(|name| (*name).to_owned()))
    }

    let names = Arc::new(Names(vec!["nobody", "a", "b", "c"]));
    let context = context().with(Arc::clone(&names)).with(NameById(Arc::clone(&names)));
    let (text, errors) = run(&context, |b, user| {
        b.field(user, "pure", Ty::STRING, pure);
        b.field(user, "count", Ty::INT, count);
        b.field(user, "found", Ty::STRING, found);
    });
    // This test's, the context's, the loader's, and the one that `count` makes.
    assert_eq!(text, r#"[{"pure":"a","count":4,"found":"b"},{"pure":"b","count":4,"found":"nobody"},{"pure":"c","count":4,"found":null}]"#);
    assert_eq!(errors, [""; 0]);
    drop(context);
    assert_eq!(Arc::strong_count(&names), 1);
}

/// `Names` and `Arc<Names>` are two types, and each is what a resolver says it takes.
#[test]
fn a_context_value_and_an_arc_of_one_are_two() {
    let build = |arc: bool| {
        users_plan(|b, user| {
            if arc {
                b.field(user, "name", Ty::STRING, |u: &User, names: &Arc<Names>| names.0[u.id as usize]);
            } else {
                b.field(user, "name", Ty::STRING, |u: &User, names: &Names| names.0[u.id as usize]);
            }
        })
    };
    let names = || Names(vec!["nobody", "a", "b", "c"]);
    let refusal = |arc: bool, context: Context| {
        let (built, query) = build(arc);
        message(catch_unwind(AssertUnwindSafe(|| drop(built.execute(query, &Root, Request::new(&context))))).expect_err("the request lacks the value"))
    };
    assert_eq!(refusal(false, Context::new().with(Arc::new(names()))), "the request has no context value of type `params::Names`, which field `name` needs");
    let arc = std::any::type_name::<Arc<Names>>();
    assert_eq!(refusal(true, Context::new().with(names())), format!("the request has no context value of type `{arc}`, which field `name` needs"));

    // A context may have both.
    let both = Context::new().with(names()).with(Arc::new(names()));
    for arc in [false, true] {
        let (built, query) = build(arc);
        let response = block_on(built.execute(query, &Root, Request::new(&both)));
        assert_eq!(response.data, br#"{"users":[{"name":"a"},{"name":"b"},{"name":"c"}]}"#);
    }
}

// ---- Closures ---------------------------------------------------------------------------

#[test]
fn closures_with_parameters() {
    let text = users(|b, user| {
        b.field(user, "pure", Ty::STRING, |u: &User, cdn: &Cdn| format!("{}/{}", cdn.host, u.id));
        b.field(user, "async", Ty::STRING, async |u: &User, cdn: &Cdn| {
            pause().await;
            format!("{}/{}", cdn.host, u.name)
        });
    });
    assert_eq!(text, r#"[{"pure":"cdn/1","async":"cdn/Ada"},{"pure":"cdn/2","async":"cdn/Bob"},{"pure":"cdn/3","async":"cdn/Carol"}]"#);
}

// ---- The writer alone -------------------------------------------------------------------

/// Nothing is stored, so there is no resolve phase, and the first poll completes.
#[test]
fn parameters_without_any_effect() {
    fn first<'a>(u: &'a User, Args(n): Args<'a, First>, db: &'a Db) -> Result<&'a [Post], String> {
        u.posts.get(..n.0).ok_or_else(|| format!("db {} has no {} posts of {}", db.base, n.0, u.name))
    }

    fn link(p: &Post, Args(size): Args<Size>, cdn: &Cdn) -> String {
        format!("{}/{}?s={}", cdn.host, p.title, size.px)
    }

    let (built, query) = users_plan(|b, user| {
        let post = b.position::<Post>();
        b.field(user, "posts", post.list(), first).args(First(1));
        b.field(post, "link", Ty::STRING, link).args(Size { px: 8 });
    });
    let context = context();
    let future = std::pin::pin!(built.execute(query, &Root, Request::new(&context)));
    let Poll::Ready(response) = future.poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) else {
        panic!("a built without effects waited");
    };
    let text = String::from_utf8(response.data).unwrap();
    assert_eq!(text, r#"{"users":[{"posts":[{"link":"cdn/Notes?s=8"}]},{"posts":[{"link":"cdn/Boats?s=8"}]},{"posts":null}]}"#);
    let errors: Vec<String> = response.errors.iter().map(|e| format!("{} @ {}", e.message, e.path_json())).collect();
    assert_eq!(errors, [r#"db 100 has no 1 posts of Carol @ ["users",2,"posts"]"#]);
}

// ---- What is checked, and when ----------------------------------------------------------

/// The message with which `execute` panics when it is called. Its future is never polled.
#[track_caller]
fn refusal(built: &Operation, at: At<Root>) -> String {
    let context = Context::new();
    let called = catch_unwind(AssertUnwindSafe(|| drop(built.execute(at, &Root, Request::new(&context)))));
    message(called.expect_err("`execute` accepted the request"))
}

#[test]
fn missing_context_value_is_reported_before_anything_runs() {
    static RAN: AtomicUsize = AtomicUsize::new(0);

    fn avatar(_: &User, cdn: &Cdn) -> String {
        RAN.fetch_add(1, Relaxed);
        cdn.host.clone()
    }

    let (built, query) = users_plan(|b, user| {
        b.field(user, "id", Ty::INT, |u: &User| {
            RAN.fetch_add(1, Relaxed);
            u.id
        });
        b.field(user, "avatar", Ty::STRING, avatar);
    });
    assert_eq!(refusal(&built, query), "the request has no context value of type `params::Cdn`, which field `avatar` needs");
    assert_eq!(RAN.load(Relaxed), 0);
}

#[test]
fn missing_loader_is_reported_before_anything_runs() {
    static RAN: AtomicUsize = AtomicUsize::new(0);

    fn mentor(u: &User, users: Lookup<UserById>) -> Load<UserById> {
        RAN.fetch_add(1, Relaxed);
        users.load(u.mentor)
    }

    let (built, query) = users_plan(|b, user| {
        let person = person_position(b, false);
        b.field(user, "id", Ty::INT, async |u: &User| {
            RAN.fetch_add(1, Relaxed);
            u.id
        });
        b.field(user, "mentor", person.object(), mentor);
    });
    assert_eq!(refusal(&built, query), "the request has no loader `params::UserById`, which field `mentor` needs");
    assert_eq!(RAN.load(Relaxed), 0);
}

fn sized(u: &User, Args(size): Args<Size>) -> i64 {
    u.id * size.px
}

#[test]
#[should_panic(expected = "field `sized` takes arguments of type `params::Size` and was given none")]
fn missing_arguments_are_reported_by_finish() {
    let mut b = Operation::builder();
    let user = b.position::<User>();
    b.field(user, "sized", Ty::INT, sized);
    b.build();
}

#[test]
#[should_panic(expected = "field `sized` takes arguments of type `params::Size` and was given `params::First`")]
fn arguments_of_another_type_are_reported_by_finish() {
    let mut b = Operation::builder();
    let user = b.position::<User>();
    b.field(user, "sized", Ty::INT, sized).args(First(1));
    b.build();
}

#[test]
#[should_panic(expected = "a resolver takes arguments of one type, not `params::Size` and `params::First`")]
fn two_types_of_arguments_are_reported_when_the_field_is_added() {
    fn both(u: &User, Args(size): Args<Size>, Args(first): Args<First>) -> i64 {
        u.id * size.px + first.0 as i64
    }

    let mut b = Operation::builder();
    let user = b.position::<User>();
    b.field(user, "both", Ty::INT, both);
}

/// What a resolver reads through its context is not known in advance: the request starts, and
/// the resolver panics.
#[test]
fn context_value_read_through_the_field_context_is_reported_late() {
    static RAN: AtomicUsize = AtomicUsize::new(0);

    fn avatar(_: &User, cx: FieldCx<'_>) -> String {
        RAN.fetch_add(1, Relaxed);
        cx.context::<Cdn>().host.clone()
    }

    let (built, query) = users_plan(|b, user| {
        b.field(user, "avatar", Ty::STRING, avatar);
    });
    let future = built.execute(query, &Root, Request::default());
    assert_eq!(RAN.load(Relaxed), 0);
    let panic = catch_unwind(AssertUnwindSafe(|| block_on(future))).err().expect("the resolver panics");
    assert_eq!(message(panic), "no context value of type `params::Cdn`");
    assert_eq!(RAN.load(Relaxed), 1);
}
