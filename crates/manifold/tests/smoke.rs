//! Declares fields with realistic resolvers of every form and checks the exact bytes, the
//! errors and their paths. Also covers real wakers,
//! cancellation, and effects below pure fields.

// Tables of resolvers are arrays of functions.
#![allow(clippy::type_complexity)]

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

mod common;

use common::block_on;
use manifold::*;

// ---- Data and resolvers -----------------------------------------------------------------

#[derive(Clone)]
struct User {
    id: i64,
    name: String,
    age: Option<i32>,
    posts: Vec<Post>,
}

#[derive(Clone)]
struct Post {
    id: i64,
    title: String,
}

struct Root {
    users: Vec<User>,
}

fn post(id: i64, title: &str) -> Post {
    Post { id, title: title.into() }
}

fn user(id: i64, posts: Vec<Post>) -> User {
    User { id, name: "n".into(), age: None, posts }
}

fn root() -> Root {
    Root {
        users: vec![
            User { id: 1, name: "Ada".into(), age: Some(36), posts: vec![post(10, "one"), post(11, "two")] },
            User { id: -2, name: "Q\"\\\n\t\r\u{1}é".into(), age: None, posts: vec![] },
        ],
    }
}

/// Wakes itself and suspends, this many times. At the start of a resolver it takes two for
/// the request to return `Pending`: a future that is not ready on its first poll is polled
/// again at once, and only a wake-up from that second poll is a yield.
struct Pause(usize);

impl Future for Pause {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn id(u: &User) -> i64 {
    u.id
}
fn name(u: &User) -> &str {
    &u.name
}
fn name_string(u: &User) -> &String {
    &u.name
}
fn age(u: &User) -> Option<i32> {
    u.age
}
fn post_id(p: &Post) -> i64 {
    p.id
}
fn title(p: &Post) -> &str {
    &p.title
}
fn first_post<'a>(u: &'a User, _: FieldCx<'a>) -> Option<&'a Post> {
    u.posts.first()
}
async fn users(r: &Root) -> Vec<User> {
    r.users.clone()
}
async fn posts_of(u: &User) -> Vec<Post> {
    u.posts.clone()
}
async fn posts_of_slow(u: &User) -> Vec<Post> {
    Pause(2).await;
    u.posts.clone()
}
async fn posts_batch(us: Vec<&User>) -> Vec<Vec<Post>> {
    us.iter().map(|u| u.posts.clone()).collect()
}
async fn posts_batch_slow(us: Vec<&User>) -> Vec<Vec<Post>> {
    Pause(2).await;
    us.iter().map(|u| u.posts.clone()).collect()
}
async fn greeting(u: &User) -> String {
    format!("hi {}", u.id)
}
async fn greeting_slow(u: &User) -> String {
    Pause(2).await;
    format!("hi {}", u.id)
}
async fn name_async(u: &User) -> &str {
    &u.name
}
async fn shout(p: &Post) -> String {
    p.title.to_uppercase()
}
async fn shout_slow(p: &Post) -> String {
    Pause(2).await;
    p.title.to_uppercase()
}

// ---- Harness ----------------------------------------------------------------------------

/// The data, and each error as `message @ path`.
fn text(response: Response) -> (String, Vec<String>) {
    let errors = response.errors.iter().map(|e| format!("{} @ {}", e.message, e.path_json())).collect();
    (String::from_utf8(response.data).unwrap(), errors)
}

#[track_caller]
fn run<R: Send + Sync + 'static>(built: &Operation, at: At<R>, root: &R) -> (String, Vec<String>) {
    text(block_on(built.execute(at, root, Request::default())))
}

#[track_caller]
fn check((data, errors): (String, Vec<String>), expected: &str, expected_errors: &[&str]) {
    assert_eq!(data, expected);
    assert_eq!(errors, expected_errors);
}

/// `{ users { <fields> } }`, with `users` an effect that yields owned rows.
fn users_plan(fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (Operation, At<Root>) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), users);
    fields(&mut b, user);
    (b.build(), query)
}

/// The same with `users` a pure list, declared as `users` makes it from the object type.
fn pure_users_plan(users: fn(ObjectTy<User>) -> ListTy<ObjectTy<User>>, fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (Operation, At<Root>) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", users(user.object()), by_ref(|r: &Root| &r.users[..]));
    fields(&mut b, user);
    (b.build(), query)
}

fn post_position(b: &mut OperationBuilder) -> At<Post> {
    let pos = b.position();
    b.field(pos, "id", Ty::INT, post_id);
    b.field(pos, "title", Ty::STRING, title);
    pos
}

const STRICT: Ty = Ty::STRING.non_null();

// ---- Pure fields ------------------------------------------------------------------------

#[test]
fn leaf_forms_escapes_ints_and_options() {
    let fields = |b: &mut OperationBuilder, user: At<User>| {
        b.field(user, "id", Ty::INT, id);
        b.field(user, "name", Ty::STRING, name);
        b.field(user, "nameString", Ty::STRING, name_string);
        b.field(user, "nameRef", Ty::STRING, by_ref(|u: &User| &u.name));
        b.field(user, "nameStr", Ty::STRING, by_ref(|u: &User| u.name.as_str()));
        b.field(user, "idRef", Ty::INT, by_ref(|u: &User| &u.id));
        b.field(user, "age", Ty::INT, age);
        b.field(user, "owned", Ty::STRING, |u: &User| format!("#{}", u.id));
        b.field(user, "adult", Ty::BOOLEAN, |u: &User| u.age.is_some_and(|a| a >= 18));
        b.field(user, "min", Ty::SCALAR, |_: &User| i64::MIN);
    };
    let esc = r#""Q\"\\\n\t\r\u0001é""#;
    let expected = format!(
        concat!(
            r##"{{"users":[{{"id":1,"name":"Ada","nameString":"Ada","nameRef":"Ada","nameStr":"Ada","idRef":1,"##,
            r##""age":36,"owned":"#1","adult":true,"min":-9223372036854775808}},"##,
            r##"{{"id":-2,"name":{e},"nameString":{e},"nameRef":{e},"nameStr":{e},"idRef":-2,"##,
            r##""age":null,"owned":"#-2","adult":false,"min":-9223372036854775808}}]}}"##
        ),
        e = esc
    );
    let (built, query) = users_plan(fields);
    check(run(&built, query, &root()), &expected, &[]);
    let (built, query) = pure_users_plan(ObjectTy::list, fields);
    check(run(&built, query, &root()), &expected, &[]);
}

#[test]
fn list_ref_nested_and_empty() {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    let post = post_position(&mut b);
    b.field(query, "users", user.list(), by_ref(|r: &Root| &r.users[..]));
    b.field(user, "id", Ty::INT, id);
    b.field(user, "posts", post.list(), by_ref(|u: &User| u.posts.as_slice()));
    let built = b.build();
    let expected = r#"{"users":[{"id":1,"posts":[{"id":10,"title":"one"},{"id":11,"title":"two"}]},{"id":-2,"posts":[]}]}"#;
    check(run(&built, query, &root()), expected, &[]);
    check(run(&built, query, &Root { users: vec![] }), r#"{"users":[]}"#, &[]);
}

#[test]
fn object_ref_and_optional_object() {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    let post = post_position(&mut b);
    b.field(query, "first", user.object(), by_ref(|r: &Root| &r.users[0]));
    b.field(query, "last", user.object(), by_ref(|r: &Root| &r.users[1]));
    b.field(user, "id", Ty::INT, id);
    b.field(user, "post", post.object(), first_post);
    let built = b.build();
    let expected = r#"{"first":{"id":1,"post":{"id":10,"title":"one"}},"last":{"id":-2,"post":null}}"#;
    check(run(&built, query, &root()), expected, &[]);
}

// ---- Effects ----------------------------------------------------------------------------

#[test]
fn each_list_and_batch_list_agree() {
    let expected = concat!(r#"{"users":[{"id":1,"posts":[{"id":10,"title":"one"},{"id":11,"title":"two"}],"after":1},"#, r#"{"id":-2,"posts":[],"after":-2}]}"#);
    let resolvers: [fn(&mut OperationBuilder, At<User>, At<Post>); 4] = [
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_of);
        },
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_of_slow);
        },
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_batch);
        },
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_batch_slow);
        },
    ];
    for resolve in resolvers {
        let fields = |b: &mut OperationBuilder, user: At<User>| {
            let post = post_position(b);
            b.field(user, "id", Ty::INT, id);
            resolve(b, user, post);
            b.field(user, "after", Ty::INT, id);
        };
        let (built, query) = users_plan(fields);
        check(run(&built, query, &root()), expected, &[]);
        let (built, query) = pure_users_plan(ObjectTy::list, fields);
        check(run(&built, query, &root()), expected, &[]);
    }
}

#[test]
fn empty_lists_with_effects_below() {
    let fields = |b: &mut OperationBuilder, user: At<User>| {
        let post = post_position(b);
        b.field(user, "posts", post.list(), posts_of);
        b.field(post, "shout", Ty::STRING, shout);
        b.field(user, "greeting", Ty::STRING, greeting);
    };
    for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
        check(run(&built, query, &Root { users: vec![] }), r#"{"users":[]}"#, &[]);
        let one = Root { users: vec![user(5, vec![])] };
        check(run(&built, query, &one), r#"{"users":[{"posts":[],"greeting":"hi 5"}]}"#, &[]);
    }
}

#[test]
fn each_leaf_owned_borrowed_and_fallible() {
    async fn fallible(u: &User) -> Result<i64, String> {
        if u.id < 0 { Err(format!("bad id {}", u.id)) } else { Ok(u.id * 2) }
    }
    let (built, query) = users_plan(|b, user| {
        b.field(user, "greeting", Ty::STRING, greeting);
        b.field(user, "id", Ty::INT, id);
        b.field(user, "name", Ty::STRING, name_async);
        b.field(user, "double", Ty::INT, fallible);
    });
    let expected = concat!(r#"{"users":[{"greeting":"hi 1","id":1,"name":"Ada","double":2},"#, r#"{"greeting":"hi -2","id":-2,"name":"Q\"\\\n\t\r\u0001é","double":null}]}"#);
    check(run(&built, query, &root()), expected, &[r#"bad id -2 @ ["users",1,"double"]"#]);
}

async fn friend(u: &User) -> User {
    user(u.id + 100, vec![post(u.id, "p")])
}
async fn friend_slow(u: &User) -> User {
    Pause(2).await;
    friend(u).await
}

/// The objects have only pure fields; the resolver is ready at once, or yields once.
#[test]
fn each_object_ready_and_yielding() {
    async fn by_id(id: i64) -> User {
        user(id, vec![post(id - 100, "p")])
    }
    let resolvers: [fn(&mut OperationBuilder, At<User>, At<User>); 3] = [
        |b, user, to| {
            b.field(user, "friend", to.object(), friend);
        },
        |b, user, to| {
            b.field(user, "friend", to.object(), friend_slow);
        },
        |b, user, to| {
            b.field(user, "friend", to.object(), |u: &User| by_id(u.id + 100));
        },
    ];
    for resolve in resolvers {
        let fields = |b: &mut OperationBuilder, user: At<User>| {
            let (friend, post) = (b.position::<User>(), post_position(b));
            b.field(user, "id", Ty::INT, id);
            resolve(b, user, friend);
            b.field(user, "after", Ty::INT, id);
            b.field(friend, "id", Ty::INT, id);
            b.field(friend, "name", Ty::STRING, by_ref(|u: &User| &u.name));
            b.field(friend, "posts", post.list(), by_ref(|u: &User| &u.posts[..]));
        };
        let expected = concat!(
            r#"{"users":[{"id":1,"friend":{"id":101,"name":"n","posts":[{"id":1,"title":"p"}]},"after":1},"#,
            r#"{"id":-2,"friend":{"id":98,"name":"n","posts":[{"id":-2,"title":"p"}]},"after":-2}]}"#
        );
        for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
            check(run(&built, query, &root()), expected, &[]);
            check(run(&built, query, &Root { users: vec![] }), r#"{"users":[]}"#, &[]);
        }
    }
}

/// The objects have effects of their own, so their position has frames, two levels deep.
#[test]
fn effects_below_each_object() {
    let resolvers: [fn(&mut OperationBuilder, At<User>, At<User>); 2] = [
        |b, user, to| {
            b.field(user, "friend", to.object(), friend);
        },
        |b, user, to| {
            b.field(user, "friend", to.object(), friend_slow);
        },
    ];
    for resolve in resolvers {
        let fields = |b: &mut OperationBuilder, user: At<User>| {
            let (friend, second, post) = (b.position::<User>(), b.position::<User>(), post_position(b));
            resolve(b, user, friend);
            b.field(friend, "id", Ty::INT, id);
            b.field(friend, "greeting", Ty::STRING, greeting_slow);
            resolve(b, friend, second);
            b.field(second, "greeting", Ty::STRING, greeting);
            b.field(second, "posts", post.list(), posts_of);
        };
        let expected = concat!(
            r#"{"users":[{"friend":{"id":101,"greeting":"hi 101","#,
            r#""friend":{"greeting":"hi 201","posts":[{"id":101,"title":"p"}]}}},"#,
            r#"{"friend":{"id":98,"greeting":"hi 98","#,
            r#""friend":{"greeting":"hi 198","posts":[{"id":98,"title":"p"}]}}}]}"#
        );
        for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
            check(run(&built, query, &root()), expected, &[]);
        }
    }
}

#[test]
fn effect_below_a_pure_list() {
    let resolvers: [fn(&mut OperationBuilder, At<User>); 2] = [
        |b, user| {
            b.field(user, "greeting", Ty::STRING, greeting);
        },
        |b, user| {
            b.field(user, "greeting", Ty::STRING, greeting_slow);
        },
    ];
    for resolve in resolvers {
        let (built, query) = pure_users_plan(ObjectTy::list, |b, user| {
            b.field(user, "id", Ty::INT, id);
            resolve(b, user);
        });
        let expected = r#"{"users":[{"id":1,"greeting":"hi 1"},{"id":-2,"greeting":"hi -2"}]}"#;
        check(run(&built, query, &root()), expected, &[]);
    }
}

#[test]
fn effect_below_a_pure_object() {
    let mut b = Operation::builder();
    let (query, user, post) = (b.position::<Root>(), b.position::<User>(), b.position::<Post>());
    b.field(query, "first", user.object(), by_ref(|r: &Root| &r.users[0]));
    b.field(query, "last", user.object(), by_ref(|r: &Root| &r.users[1]));
    b.field(user, "id", Ty::INT, id);
    // Two pure levels above the effect; the second is null for the second user.
    b.field(user, "post", post.object(), first_post);
    b.field(post, "shout", Ty::STRING, shout_slow);
    let built = b.build();
    let expected = r#"{"first":{"id":1,"post":{"shout":"ONE"}},"last":{"id":-2,"post":null}}"#;
    check(run(&built, query, &root()), expected, &[]);
}

/// Several parents each yield a list, so the children's frame is made of several runs.
#[test]
fn children_from_several_runs() {
    let three =
        || Root { users: vec![user(1, vec![post(10, "a"), post(11, "b")]), user(2, vec![]), user(3, vec![post(30, "c")]), user(4, vec![post(40, "d"), post(41, "e"), post(42, "f")])] };
    let expected = concat!(
        r#"{"users":[{"posts":[{"id":10,"title":"a","shout":"A"},{"id":11,"title":"b","shout":"B"}]},{"posts":[]},"#,
        r#"{"posts":[{"id":30,"title":"c","shout":"C"}]},"#,
        r#"{"posts":[{"id":40,"title":"d","shout":"D"},{"id":41,"title":"e","shout":"E"},{"id":42,"title":"f","shout":"F"}]}]}"#
    );
    let resolvers: [fn(&mut OperationBuilder, At<User>, At<Post>); 3] = [
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_of);
        },
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_of_slow);
        },
        |b, user, post| {
            b.field(user, "posts", post.list(), posts_batch);
        },
    ];
    for resolve in resolvers {
        let (built, query) = pure_users_plan(ObjectTy::list, |b, user| {
            let post = post_position(b);
            resolve(b, user, post);
            b.field(post, "shout", Ty::STRING, shout_slow);
        });
        check(run(&built, query, &three()), expected, &[]);
    }
    // The same runs, gathered from a pure list instead.
    let (built, query) = pure_users_plan(ObjectTy::list, |b, user| {
        let post = post_position(b);
        b.field(user, "posts", post.list(), by_ref(|u: &User| &u.posts[..]));
        b.field(post, "shout", Ty::STRING, shout);
    });
    check(run(&built, query, &three()), expected, &[]);
}

/// The encoded values and the frames outgrow whatever they start with, and a plan is reused.
#[test]
fn many_rows() {
    let count = 2000;
    let (built, query) = pure_users_plan(ObjectTy::list, |b, user| {
        let post = post_position(b);
        b.field(user, "greeting", Ty::STRING, greeting_slow);
        b.field(user, "posts", post.list(), posts_of_slow);
        b.field(post, "shout", Ty::STRING, shout);
    });
    let users: Vec<String> = (0..count).map(|i| format!(r#"{{"greeting":"hi {i}","posts":[{{"id":{i},"title":"t{i}","shout":"T{i}"}}]}}"#)).collect();
    let expected = format!(r#"{{"users":[{}]}}"#, users.join(","));
    for _ in 0..2 {
        let root = Root { users: (0..count).map(|i| user(i, vec![post(i, &format!("t{i}"))])).collect() };
        check(run(&built, query, &root), &expected, &[]);
    }
}

// ---- Errors and nulls -------------------------------------------------------------------

#[test]
fn nullable_error_is_null_plus_an_error() {
    fn email(u: &User) -> Result<&str, String> {
        if u.id == 1 { Err("no email".into()) } else { Ok("a@b") }
    }
    let fields = |b: &mut OperationBuilder, user: At<User>| {
        b.field(user, "id", Ty::INT, id);
        b.field(user, "email", Ty::STRING, email);
    };
    let expected = r#"{"users":[{"id":1,"email":null},{"id":-2,"email":"a@b"}]}"#;
    for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
        check(run(&built, query, &root()), expected, &[r#"no email @ ["users",0,"email"]"#]);
    }
}

fn strict_name(u: &User) -> Result<&str, String> {
    if u.id < 0 { Err("name missing".into()) } else { Ok(&u.name) }
}

#[test]
fn non_null_error_bubbles_to_the_nullable_item() {
    // The failing row is last, then first, so that both comma positions are covered.
    for (ids, expected, error) in [
        ([1, -2], r#"{"users":[{"id":1,"name":"n"},null]}"#, r#"name missing @ ["users",1,"name"]"#),
        ([-2, 1], r#"{"users":[null,{"id":1,"name":"n"}]}"#, r#"name missing @ ["users",0,"name"]"#),
    ] {
        let fields = |b: &mut OperationBuilder, user: At<User>| {
            b.field(user, "id", Ty::INT, id);
            b.field(user, "name", STRICT, strict_name);
        };
        for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
            let users = ids.map(|id| user(id, vec![])).to_vec();
            check(run(&built, query, &Root { users }), expected, &[error]);
        }
    }
}

/// How far a violation travels is decided by the declared type of the enclosing list.
#[test]
fn non_null_error_bubbles_past_non_null_levels() {
    let error = r#"name missing @ ["users",1,"name"]"#;
    let cases: [(fn(ObjectTy<User>) -> ListTy<ObjectTy<User>>, &str); 3] =
        [(|user| user.non_null().list(), r#"{"users":null}"#), (|user| user.non_null().list().non_null(), "null"), (|user| user.list().non_null(), r#"{"users":[{"name":"Ada"},null]}"#)];
    for (users, expected) in cases {
        let (built, query) = pure_users_plan(users, |b, user| {
            b.field(user, "name", STRICT, strict_name);
        });
        check(run(&built, query, &root()), expected, &[error]);
    }
}

#[test]
fn null_in_a_non_null_leaf_bubbles() {
    let (built, query) = pure_users_plan(ObjectTy::list, |b, user| {
        b.field(user, "age", Ty::INT.non_null(), age);
    });
    let expected = r#"{"users":[{"age":36},null]}"#;
    check(run(&built, query, &root()), expected, &[r#"a non-null field resolved to null @ ["users",1,"age"]"#]);
}

#[test]
fn each_leaf_error_in_a_nullable_and_in_a_non_null_field() {
    async fn strict(u: &User) -> Result<i64, String> {
        if u.id < 0 { Err("nope".into()) } else { Ok(u.id) }
    }
    async fn strict_slow(u: &User) -> Result<i64, String> {
        Pause(2).await;
        strict(u).await
    }
    let resolvers: [fn(&mut OperationBuilder, At<User>, Ty); 2] = [
        |b, user, ty| {
            b.field(user, "strict", ty, strict);
        },
        |b, user, ty| {
            b.field(user, "strict", ty, strict_slow);
        },
    ];
    for resolve in resolvers {
        for (ty, expected) in [(Ty::INT, r#"{"users":[{"id":1,"strict":1},{"id":-2,"strict":null}]}"#), (Ty::INT.non_null(), r#"{"users":[{"id":1,"strict":1},null]}"#)] {
            let fields = |b: &mut OperationBuilder, user: At<User>| {
                b.field(user, "id", Ty::INT, id);
                resolve(b, user, ty);
            };
            for (built, query) in [users_plan(fields), pure_users_plan(ObjectTy::list, fields)] {
                check(run(&built, query, &root()), expected, &[r#"nope @ ["users",1,"strict"]"#]);
            }
        }
    }
}

// ---- Row types --------------------------------------------------------------------------

// Rows and kernels of different types must never meet. Typed positions rule most mistakes out at
// compile time. What is written by hand, a resolver
// or a kernel, still gets past the compiler, so the checks at run time are reached with one.

/// Claims to resolve a field of `User`, and lowers to a kernel that reads `Post`.
struct Misplaced;

impl Resolver<User, Leaf, ()> for Misplaced {
    fn kernel(self) -> Kernel {
        Resolver::<Post, Leaf, _>::kernel(title)
    }
}

#[test]
#[should_panic(expected = "the position holds rows of type `smoke::User`, the kernel reads `smoke::Post`")]
fn pure_kernels_of_different_parents_on_one_position_panic() {
    let mut b = Operation::builder();
    let pos = b.position::<User>();
    b.field(pos, "name", Ty::STRING, name);
    b.field(pos, "title", Ty::STRING, Misplaced);
}

/// A hand-written effect that does not say what it yields, and yields `u64` rows.
struct YieldsNumbers;

impl EffectKernel for YieldsNumbers {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let number = frame.scope().keep(1u64);
            let _ = frame.at(row).one(number);
        }
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Root>())
    }
}

fn undeclared_rows(stored: bool) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    // The kernel names no child type, so building the plan succeeds; filing the rows must not.
    b.field(query, "user", user.object(), YieldsNumbers);
    b.field(user, "name", Ty::STRING, name);
    if stored {
        b.field(user, "greeting", Ty::STRING, greeting);
    }
    run(&b.build(), query, &root());
}

#[test]
#[should_panic(expected = "rows do not match the position's type")]
fn effect_yielding_rows_of_the_wrong_type_panics() {
    undeclared_rows(false);
}

#[test]
#[should_panic(expected = "rows do not match the position's type")]
fn effect_yielding_rows_of_the_wrong_type_into_a_frame_panics() {
    undeclared_rows(true);
}

// ---- Real wakers ------------------------------------------------------------------------

/// The task's waker: records that it was woken.
#[derive(Default)]
struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

/// An external event source: futures park here until the test wakes them.
#[derive(Default)]
struct Gate {
    parked: Mutex<Vec<(Waker, Arc<AtomicBool>)>>,
    polls: AtomicUsize,
}

impl Gate {
    fn wait(self: &Arc<Self>) -> Parked {
        Parked { gate: Arc::clone(self), done: None }
    }

    fn len(&self) -> usize {
        self.parked.lock().unwrap().len()
    }

    /// Completes the parked future at `index` and wakes it.
    fn open(&self, index: usize) {
        let (waker, done) = self.parked.lock().unwrap().remove(index);
        done.store(true, SeqCst);
        waker.wake();
    }
}

struct Parked {
    gate: Arc<Gate>,
    done: Option<Arc<AtomicBool>>,
}

impl Future for Parked {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.gate.polls.fetch_add(1, SeqCst);
        match &self.done {
            Some(done) if done.load(SeqCst) => Poll::Ready(()),
            Some(done) => {
                // Not woken. The one poll like this that the driver may make is the second,
                // which brings the future's own waker in place of the no-op one. That waker
                // never changes, so any later poll without a wake-up brings a known waker.
                let mut parked = self.gate.parked.lock().unwrap();
                let (waker, _) = parked.iter_mut().find(|(_, known)| Arc::ptr_eq(known, done)).expect("still parked");
                assert!(!waker.will_wake(cx.waker()), "polled without having been woken");
                waker.clone_from(cx.waker());
                Poll::Pending
            }
            None => {
                let done = Arc::new(AtomicBool::new(false));
                self.gate.parked.lock().unwrap().push((cx.waker().clone(), Arc::clone(&done)));
                self.done = Some(done);
                Poll::Pending
            }
        }
    }
}

/// Polls `future` with a real waker, and calls `event` whenever the task is parked. Fails if
/// the event does not wake the task.
fn drive<F: Future>(future: F, mut event: impl FnMut()) -> F::Output {
    let mut future = std::pin::pin!(future);
    let flag = Arc::new(Flag::default());
    let waker = Waker::from(Arc::clone(&flag));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        if !flag.0.swap(false, SeqCst) {
            event();
            assert!(flag.0.swap(false, SeqCst), "the event did not wake the task");
        }
    }
}

/// A row that carries the gate its resolver waits on.
struct Gated {
    id: i64,
    gate: Arc<Gate>,
}

struct GatedRoot(Vec<Gated>);

fn gated_root(count: i64, gate: &Arc<Gate>) -> GatedRoot {
    GatedRoot((0..count).map(|id| Gated { id, gate: Arc::clone(gate) }).collect())
}

fn gated_plan(fields: impl FnOnce(&mut OperationBuilder, At<Gated>)) -> (Operation, At<GatedRoot>) {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<GatedRoot>(), b.position::<Gated>());
    b.field(query, "rows", row.list(), by_ref(|r: &GatedRoot| &r.0[..]));
    fields(&mut b, row);
    (b.build(), query)
}

async fn wait_id(row: &Gated) -> i64 {
    row.gate.wait().await;
    row.id
}

#[test]
fn parked_futures_complete_in_any_order() {
    let (built, query) = gated_plan(|b, row| {
        b.field(row, "id", Ty::INT, wait_id);
    });
    // Newest first, then oldest first.
    for newest in [true, false] {
        let gate = Arc::new(Gate::default());
        let root = gated_root(3, &gate);
        let future = built.execute(query, &root, Request::default());
        let response = drive(future, || gate.open(if newest { gate.len() - 1 } else { 0 }));
        check(text(response), r#"{"rows":[{"id":0},{"id":1},{"id":2}]}"#, &[]);
        // Each of the three futures was polled three times: with the no-op waker, at once
        // again with its own waker, and once after its own wake-up.
        assert_eq!(gate.polls.load(SeqCst), 9);
    }
}

#[test]
fn a_future_can_park_yield_and_park_again() {
    async fn twice(row: &Gated) -> i64 {
        row.gate.wait().await;
        // Past its second poll, a future yields with a single wake-up of its own.
        Pause(1).await;
        row.gate.wait().await;
        row.id * 10
    }
    async fn children(row: &Gated) -> Vec<Gated> {
        Pause(2).await;
        row.gate.wait().await;
        (0..row.id).map(|id| Gated { id, gate: Arc::clone(&row.gate) }).collect()
    }
    let (built, query) = gated_plan(|b, row| {
        let child = b.position::<Gated>();
        b.field(row, "ten", Ty::INT, twice);
        b.field(row, "children", child.list(), children);
        b.field(child, "id", Ty::INT, wait_id);
    });
    let gate = Arc::new(Gate::default());
    let root = gated_root(3, &gate);
    let response = drive(built.execute(query, &root, Request::default()), || gate.open(0));
    let expected = concat!(r#"{"rows":[{"ten":0,"children":[]},{"ten":10,"children":[{"id":0}]},"#, r#"{"ten":20,"children":[{"id":0},{"id":1}]}]}"#);
    check(text(response), expected, &[]);
}

#[test]
fn wake_ups_from_another_thread() {
    let (built, query) = gated_plan(|b, row| {
        b.field(row, "id", Ty::INT, wait_id);
    });
    let gate = Arc::new(Gate::default());
    let root = gated_root(3, &gate);
    let future = built.execute(query, &root, Request::default());
    let response = drive(future, || {
        std::thread::scope(|scope| {
            scope.spawn(|| gate.open(gate.len() / 2));
        })
    });
    check(text(response), r#"{"rows":[{"id":0},{"id":1},{"id":2}]}"#, &[]);
}

// ---- Send and cancellation --------------------------------------------------------------

/// Compile-time check: the future of a whole request can move between threads.
#[test]
fn execute_is_send() {
    fn assert_send<T: Send>(_: &T) {}
    let (built, query) = users_plan(|b, user| {
        b.field(user, "greeting", Ty::STRING, greeting);
    });
    let root = root();
    let future = built.execute(query, &root, Request::default());
    assert_send(&future);
}

/// Counts its drops.
struct Guard(Arc<AtomicUsize>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

struct Guarded {
    gate: Arc<Gate>,
    futures: Arc<AtomicUsize>,
    rows: Arc<AtomicUsize>,
    _row: Guard,
}

impl Guarded {
    fn new(gate: &Arc<Gate>, futures: &Arc<AtomicUsize>, rows: &Arc<AtomicUsize>) -> Self {
        Guarded { gate: gate.clone(), futures: futures.clone(), rows: rows.clone(), _row: Guard(rows.clone()) }
    }
}

#[test]
fn dropping_a_parked_request_runs_each_destructor_once() {
    async fn rows(root: &Guarded) -> Vec<Guarded> {
        (0..3).map(|_| Guarded::new(&root.gate, &root.futures, &root.rows)).collect()
    }
    async fn parked(row: &Guarded) -> i64 {
        let _guard = Guard(Arc::clone(&row.futures));
        row.gate.wait().await;
        1
    }
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Guarded>(), b.position::<Guarded>());
    b.field(query, "rows", row.list(), rows);
    b.field(row, "value", Ty::INT, parked);
    let built = b.build();

    // Cancel with every future parked, then with one of them finished.
    for finished in [0, 1] {
        let (gate, futures, rows) = (Arc::<Gate>::default(), Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let counts = || (futures.load(Relaxed), rows.load(Relaxed));
        let root = Guarded::new(&gate, &futures, &rows);
        let mut future = Box::pin(built.execute(query, &root, Request::default()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!((gate.len(), counts()), (3, (0, 0)));
        for _ in 0..finished {
            gate.open(0);
            assert!(future.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(counts(), (finished, 0));
        drop(future);
        // Three futures and three rows. The root is the caller's.
        assert_eq!(counts(), (3, 3));
        drop(root);
        assert_eq!(counts(), (3, 4));
        // A waker may outlive the request it belongs to.
        while gate.len() > 0 {
            gate.open(0);
        }
        assert_eq!(counts(), (3, 4));
    }
}
