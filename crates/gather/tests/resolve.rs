//! The forms of resolver that `OperationBuilder::field` accepts, one test per form (see the table in
//! `src/resolve.rs`). Every form goes through the same method, as it is written.

use std::future::poll_fn;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::Poll;

mod common;

use common::block_on;
use gather::*;

// ---- Data -------------------------------------------------------------------------------

struct Root {
    users: &'static [User],
}

#[derive(Clone)]
struct User {
    id: i64,
    name: String,
    nick: Option<String>,
    address: Address,
    posts: Vec<Post>,
    /// The index of the pinned post.
    pinned: Option<usize>,
}

#[derive(Clone)]
struct Address {
    city: String,
}

#[derive(Clone)]
struct Post {
    title: String,
    author: i64,
}

fn post(title: &str, author: i64) -> Post {
    Post { title: title.into(), author }
}

/// Ada has a nickname, two posts and a pinned one; Bob has one post and none of the rest.
static USERS: LazyLock<Vec<User>> = LazyLock::new(|| {
    vec![
        User {
            id: 1,
            name: "Ada".into(),
            nick: Some("countess".into()),
            address: Address { city: "London".into() },
            posts: vec![post("Notes", 1), post("Engines", 2)],
            pinned: Some(1),
        },
        User {
            id: 2,
            name: "Bob".into(),
            nick: None,
            address: Address { city: "Paris".into() },
            posts: vec![post("Boats", 1)],
            pinned: None,
        },
    ]
});

/// The same two, and Carol, who has nothing.
static THREE_USERS: LazyLock<Vec<User>> = LazyLock::new(|| {
    let mut users = USERS.clone();
    let (nick, posts, pinned) = (None, Vec::new(), None);
    users.push(User { id: 3, name: "Carol".into(), nick, address: Address { city: "Rome".into() }, posts, pinned });
    users
});

// ---- Harness ----------------------------------------------------------------------------

/// The data, and each error as `message @ path`.
fn run<R: Send + Sync + 'static>(built: &Operation, at: At<R>, root: &R, context: &Context) -> (String, Vec<String>) {
    let response = block_on(built.execute(at, root, Request::new(context)));
    let errors = response.errors.iter().map(|e| format!("{} @ {}", e.message, e.path_json())).collect();
    (String::from_utf8(response.data).unwrap(), errors)
}

/// Runs `{ users { <fields> } }` over [`USERS`]. The result is the text of the list.
#[track_caller]
fn users_with(context: &Context, fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (String, Vec<String>) {
    users_among(&USERS, context, fields)
}

/// The same over the given users.
#[track_caller]
fn users_among(users: &'static [User], context: &Context, fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> (String, Vec<String>) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), |r: &Root| r.users);
    fields(&mut b, user);
    let (text, errors) = run(&b.build(), query, &Root { users }, context);
    let list = text.strip_prefix(r#"{"users":"#).and_then(|text| text.strip_suffix('}'));
    (list.unwrap_or_else(|| panic!("unexpected data: {text}")).to_owned(), errors)
}

/// The same without context values, and without errors.
#[track_caller]
fn users(fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> String {
    let (text, errors) = users_with(&Context::new(), fields);
    assert_eq!(errors, [""; 0]);
    text
}

/// A position for posts with one field, `title`.
fn titled(b: &mut OperationBuilder) -> At<Post> {
    let post = b.position::<Post>();
    b.field(post, "title", Ty::STRING, Post::title);
    post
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

// ---- Resolvers --------------------------------------------------------------------------

/// Arguments of a field.
struct First(usize);

impl User {
    fn initials(&self) -> String {
        self.name[..1].to_owned()
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn nick(&self) -> Option<&str> {
        self.nick.as_deref()
    }

    fn address(&self) -> &Address {
        &self.address
    }

    fn pinned(&self) -> Option<&Post> {
        self.pinned.map(|index| &self.posts[index])
    }

    fn posts(&self) -> &[Post] {
        &self.posts
    }

    fn all_posts(&self) -> &Vec<Post> {
        &self.posts
    }

    /// The posts of a user who has a nickname.
    fn signed_posts(&self) -> Option<&[Post]> {
        self.nick.as_ref().map(|_| self.posts())
    }

    fn all_signed_posts(&self) -> Option<&Vec<Post>> {
        self.nick.as_ref().map(|_| &self.posts)
    }

    async fn score(&self) -> i64 {
        pause().await;
        self.id * 10
    }

    async fn checked_score(&self) -> Result<i64, String> {
        pause().await;
        if self.id == 2 { Err("no score".into()) } else { Ok(self.id * 10) }
    }

    async fn latest(&self) -> Post {
        pause().await;
        post(&format!("latest of {}", self.name), self.id)
    }

    async fn find_pinned(&self) -> Option<Post> {
        pause().await;
        self.pinned().cloned()
    }

    async fn find_posts(&self) -> Vec<Post> {
        pause().await;
        self.posts.clone()
    }

    async fn find_signed_posts(&self) -> Option<Vec<Post>> {
        pause().await;
        self.signed_posts().map(<[Post]>::to_vec)
    }

    /// Fails for a user without a nickname.
    fn signed(&self) -> Result<&User, String> {
        if self.nick.is_some() { Ok(self) } else { Err(format!("{} is anonymous", self.name)) }
    }

    fn checked_address(&self) -> Result<&Address, String> {
        self.signed().map(User::address)
    }

    fn checked_posts(&self) -> Result<&[Post], String> {
        self.signed().map(User::posts)
    }

    async fn find_checked_latest(&self) -> Result<Post, String> {
        pause().await;
        Ok(post(&format!("latest of {}", self.signed()?.name), self.id))
    }

    async fn find_checked_posts(&self) -> Result<Vec<Post>, String> {
        pause().await;
        self.checked_posts().map(<[Post]>::to_vec)
    }

    /// Fails for a user without posts.
    async fn find_checked_pinned(&self) -> Result<Option<Post>, String> {
        pause().await;
        if self.posts.is_empty() { Err("nothing to pin".into()) } else { Ok(self.pinned().cloned()) }
    }

    async fn lend_first(&self) -> &Post {
        pause().await;
        &self.posts[0]
    }

    async fn lend_pinned(&self) -> Option<&Post> {
        pause().await;
        self.pinned()
    }

    async fn lend_posts(&self) -> &[Post] {
        pause().await;
        &self.posts
    }

    async fn lend_signed_posts(&self) -> Option<&Vec<Post>> {
        pause().await;
        self.all_signed_posts()
    }

    async fn lend_checked_posts(&self) -> Result<&[Post], String> {
        pause().await;
        self.checked_posts()
    }
}

impl Post {
    fn title(&self) -> &str {
        &self.title
    }

    async fn length(&self) -> i64 {
        pause().await;
        self.title.len() as i64
    }
}

fn prefix(u: &User, cx: FieldCx<'_>) -> String {
    u.name[..cx.args::<First>().0].to_owned()
}

fn first_posts<'a>(u: &'a User, cx: FieldCx<'a>) -> &'a [Post] {
    &u.posts[..cx.args::<First>().0]
}

async fn greeting(u: &User, cx: FieldCx<'_>) -> String {
    pause().await;
    format!("{} {}", cx.context::<&'static str>(), u.name)
}

async fn find_first_posts(u: &User, cx: FieldCx<'_>) -> Vec<Post> {
    pause().await;
    u.posts[..cx.args::<First>().0].to_vec()
}

fn author(p: &Post, users: Lookup<UserById>) -> Load<UserById> {
    users.one(p.author)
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
        keys.iter()
            .map(|key| match USERS.iter().find(|user| user.id == *key) {
                Some(user) => Loaded::Found(user.clone()),
                None => Loaded::Missing,
            })
            .collect()
    }
}

// ---- Leaf fields ------------------------------------------------------------------------

#[test]
fn leaf_closure_returning_a_value() {
    let text = users(|b, user| {
        b.field(user, "id", Ty::INT, |u: &User| u.id);
    });
    assert_eq!(text, r#"[{"id":1},{"id":2}]"#);
}

#[test]
fn leaf_method_returning_a_value() {
    let text = users(|b, user| {
        b.field(user, "initials", Ty::STRING, User::initials);
    });
    assert_eq!(text, r#"[{"initials":"A"},{"initials":"B"}]"#);
}

#[test]
fn leaf_method_returning_a_borrow() {
    let text = users(|b, user| {
        b.field(user, "name", Ty::STRING, User::name);
    });
    assert_eq!(text, r#"[{"name":"Ada"},{"name":"Bob"}]"#);
}

#[test]
fn leaf_method_returning_an_optional_borrow() {
    let text = users(|b, user| {
        b.field(user, "nick", Ty::STRING, User::nick);
    });
    assert_eq!(text, r#"[{"nick":"countess"},{"nick":null}]"#);
}

#[test]
fn leaf_closure_returning_a_borrow() {
    let text = users(|b, user| {
        b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
    });
    assert_eq!(text, r#"[{"name":"Ada"},{"name":"Bob"}]"#);
}

#[test]
fn leaf_with_context() {
    let text = users(|b, user| {
        b.field(user, "prefix", Ty::STRING, prefix).args(First(2));
    });
    assert_eq!(text, r#"[{"prefix":"Ad"},{"prefix":"Bo"}]"#);
}

#[test]
fn async_leaf() {
    let text = users(|b, user| {
        b.field(user, "score", Ty::INT, User::score);
    });
    assert_eq!(text, r#"[{"score":10},{"score":20}]"#);
}

#[test]
fn async_leaf_from_a_closure() {
    let text = users(|b, user| {
        b.field(user, "id", Ty::INT, async |u: &User| u.id);
    });
    assert_eq!(text, r#"[{"id":1},{"id":2}]"#);
}

#[test]
fn async_leaf_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        b.field(user, "score", Ty::INT, User::checked_score);
    });
    assert_eq!(text, r#"[{"score":10},{"score":null}]"#);
    assert_eq!(errors, [r#"no score @ ["users",1,"score"]"#]);
}

#[test]
fn async_leaf_with_context() {
    let (text, errors) = users_with(&Context::new().with("hello"), |b, user| {
        b.field(user, "greeting", Ty::STRING, greeting);
    });
    assert_eq!(text, r#"[{"greeting":"hello Ada"},{"greeting":"hello Bob"}]"#);
    assert_eq!(errors, [""; 0]);
}

// ---- Fields of objects, pure ------------------------------------------------------------

/// `posts { title }` of both users.
const POSTS: &str = r#"[{"posts":[{"title":"Notes"},{"title":"Engines"}]},{"posts":[{"title":"Boats"}]}]"#;

/// The same with one post per user.
const FIRST_POSTS: &str = r#"[{"posts":[{"title":"Notes"}]},{"posts":[{"title":"Boats"}]}]"#;

/// `posts { title }` with a null for the user without a nickname.
const SIGNED_POSTS: &str = r#"[{"posts":[{"title":"Notes"},{"title":"Engines"}]},{"posts":null}]"#;

/// The same with `posts { title length }`.
const SIGNED_POSTS_WITH_LENGTH: &str =
    r#"[{"posts":[{"title":"Notes","length":5},{"title":"Engines","length":7}]},{"posts":null}]"#;

/// The error of a `posts` field that fails for a user without a nickname.
const ANONYMOUS_POSTS: &str = r#"Bob is anonymous @ ["users",1,"posts"]"#;

/// `pinned { title }` of both users.
const PINNED: &str = r#"[{"pinned":{"title":"Engines"}},{"pinned":null}]"#;

#[test]
fn object_by_reference() {
    let text = users(|b, user| {
        let address = b.position::<Address>();
        b.field(user, "address", address.object(), User::address);
        b.field(address, "city", Ty::STRING, by_ref(|a: &Address| &a.city));
    });
    assert_eq!(text, r#"[{"address":{"city":"London"}},{"address":{"city":"Paris"}}]"#);
}

#[test]
fn optional_object_by_reference() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), User::pinned);
    });
    assert_eq!(text, PINNED);
}

#[test]
fn list_as_a_slice() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::posts);
    });
    assert_eq!(text, POSTS);
}

#[test]
fn list_as_a_vec_reference() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::all_posts);
    });
    assert_eq!(text, POSTS);
}

#[test]
fn list_from_a_closure_returning_a_static_slice() {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), |r: &Root| r.users);
    b.field(user, "id", Ty::INT, |u: &User| u.id);
    let (text, errors) = run(&b.build(), query, &Root { users: &USERS }, &Context::new());
    assert_eq!(text, r#"{"users":[{"id":1},{"id":2}]}"#);
    assert_eq!(errors, [""; 0]);
}

#[test]
fn list_from_a_closure_returning_a_borrow() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), by_ref(|u: &User| u.posts.as_slice()));
    });
    assert_eq!(text, POSTS);
}

#[test]
fn list_with_context() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), first_posts).args(First(1));
    });
    assert_eq!(text, FIRST_POSTS);
}

#[test]
fn optional_list_as_a_slice() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::signed_posts);
    });
    assert_eq!(text, SIGNED_POSTS);
}

/// The posts are gathered into a frame; the missing list adds none.
#[test]
fn optional_list_as_a_slice_with_an_effect_below() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "posts", post.list(), User::signed_posts);
    });
    assert_eq!(text, SIGNED_POSTS_WITH_LENGTH);
}

/// Written in place, and gathered into a frame when an effect is below.
#[test]
fn optional_list_as_a_vec_reference() {
    for below in [false, true] {
        let text = users(|b, user| {
            let post = titled(b);
            if below {
                b.field(post, "length", Ty::INT, Post::length);
            }
            b.field(user, "posts", post.list(), User::all_signed_posts);
        });
        assert_eq!(text, if below { SIGNED_POSTS_WITH_LENGTH } else { SIGNED_POSTS });
    }
}

/// `None` in a non-null field is an error, and the null moves up to the user.
#[test]
fn optional_list_in_a_non_null_field() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list().non_null(), User::signed_posts);
    });
    assert_eq!(text, r#"[{"posts":[{"title":"Notes"},{"title":"Engines"}]},null]"#);
    assert_eq!(errors, [r#"a non-null field resolved to null @ ["users",1,"posts"]"#]);
}

#[test]
fn object_by_reference_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let address = b.position::<Address>();
        b.field(user, "address", address.object(), User::checked_address);
        b.field(address, "city", Ty::STRING, by_ref(|a: &Address| &a.city));
    });
    assert_eq!(text, r#"[{"address":{"city":"London"}},{"address":null}]"#);
    assert_eq!(errors, [r#"Bob is anonymous @ ["users",1,"address"]"#]);
}

#[test]
fn list_as_a_slice_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

/// The posts are gathered into a frame; the failed list adds none, and its error is kept.
#[test]
fn list_as_a_slice_returning_a_result_with_an_effect_below() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "posts", post.list(), User::checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS_WITH_LENGTH);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

// Objects returned by value: written from where they are, or kept if an effect is below them.

impl User {
    fn make_latest(&self) -> Post {
        post(&format!("latest of {}", self.name), self.id)
    }

    fn copy_pinned(&self) -> Option<Post> {
        self.pinned().cloned()
    }

    fn copy_posts(&self) -> Vec<Post> {
        self.posts.clone()
    }

    fn copy_signed_posts(&self) -> Option<Vec<Post>> {
        self.signed_posts().map(<[Post]>::to_vec)
    }

    fn make_checked_latest(&self) -> Result<Post, String> {
        self.signed().map(User::make_latest)
    }

    fn copy_checked_posts(&self) -> Result<Vec<Post>, String> {
        self.checked_posts().map(<[Post]>::to_vec)
    }
}

/// A position for posts with their title and, if `framed`, an effect.
fn measured(b: &mut OperationBuilder, framed: bool) -> At<Post> {
    let post = titled(b);
    if framed {
        b.field(post, "length", Ty::INT, Post::length);
    }
    post
}

#[test]
fn object_by_value() {
    for (framed, expected) in [
        (false, r#"[{"latest":{"title":"latest of Ada"}},{"latest":{"title":"latest of Bob"}}]"#),
        (true, r#"[{"latest":{"title":"latest of Ada","length":13}},{"latest":{"title":"latest of Bob","length":13}}]"#),
    ] {
        let text = users(|b, user| {
            let post = measured(b, framed);
            b.field(user, "latest", post.object(), User::make_latest);
        });
        assert_eq!(text, expected);
    }
}

#[test]
fn optional_object_by_value() {
    for (framed, expected) in [(false, PINNED), (true, r#"[{"pinned":{"title":"Engines","length":7}},{"pinned":null}]"#)] {
        let text = users(|b, user| {
            let post = measured(b, framed);
            b.field(user, "pinned", post.object(), User::copy_pinned);
        });
        assert_eq!(text, expected);
    }
}

#[test]
fn list_by_value() {
    let measured_posts = r#"[{"posts":[{"title":"Notes","length":5},{"title":"Engines","length":7}]},{"posts":[{"title":"Boats","length":5}]}]"#;
    for (framed, expected) in [(false, POSTS), (true, measured_posts)] {
        let text = users(|b, user| {
            let post = measured(b, framed);
            b.field(user, "posts", post.list(), User::copy_posts);
        });
        assert_eq!(text, expected);
    }
}

/// An empty list is a list, in place and in a frame.
#[test]
fn empty_list_by_value() {
    for framed in [false, true] {
        let (text, errors) = users_among(&THREE_USERS[2..], &Context::new(), |b, user| {
            let post = measured(b, framed);
            b.field(user, "posts", post.list().non_null(), User::copy_posts);
        });
        assert_eq!(text, r#"[{"posts":[]}]"#);
        assert_eq!(errors, [""; 0]);
    }
}

#[test]
fn optional_list_by_value() {
    for (framed, expected) in [(false, SIGNED_POSTS), (true, SIGNED_POSTS_WITH_LENGTH)] {
        let text = users(|b, user| {
            let post = measured(b, framed);
            b.field(user, "posts", post.list(), User::copy_signed_posts);
        });
        assert_eq!(text, expected);
    }
}

#[test]
fn object_by_value_returning_a_result_in_a_non_null_field() {
    for (framed, expected) in [
        (false, r#"[{"latest":{"title":"latest of Ada"}},null]"#),
        (true, r#"[{"latest":{"title":"latest of Ada","length":13}},null]"#),
    ] {
        let (text, errors) = users_with(&Context::new(), |b, user| {
            let post = measured(b, framed);
            b.field(user, "latest", post.object().non_null(), User::make_checked_latest);
        });
        assert_eq!(text, expected);
        assert_eq!(errors, [r#"Bob is anonymous @ ["users",1,"latest"]"#]);
    }
}

#[test]
fn list_by_value_returning_a_result() {
    for (framed, expected) in [(false, SIGNED_POSTS), (true, SIGNED_POSTS_WITH_LENGTH)] {
        let (text, errors) = users_with(&Context::new(), |b, user| {
            let post = measured(b, framed);
            b.field(user, "posts", post.list(), User::copy_checked_posts);
        });
        assert_eq!(text, expected);
        assert_eq!(errors, [ANONYMOUS_POSTS]);
    }
}

/// A closure that makes an object needs no help with its signature.
#[test]
fn objects_by_value_from_closures() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "one", post.object(), |u: &User| Post { title: u.name.clone(), author: u.id });
        b.field(user, "many", post.list(), |u: &User| vec![Post { title: u.name.clone(), author: u.id }]);
    });
    assert_eq!(text, r#"[{"one":{"title":"Ada"},"many":[{"title":"Ada"}]},{"one":{"title":"Bob"},"many":[{"title":"Bob"}]}]"#);
}

// ---- Fields of objects, async -----------------------------------------------------------

#[test]
fn async_object() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "latest", post.object(), User::latest);
    });
    assert_eq!(text, r#"[{"latest":{"title":"latest of Ada"}},{"latest":{"title":"latest of Bob"}}]"#);
}

#[test]
fn async_optional_object() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), User::find_pinned);
    });
    assert_eq!(text, PINNED);
}

/// The object that was found arrives in a frame of its own; the missing one does not.
#[test]
fn async_optional_object_with_an_effect_below() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "pinned", post.object(), User::find_pinned);
    });
    assert_eq!(text, r#"[{"pinned":{"title":"Engines","length":7}},{"pinned":null}]"#);
}

/// `None` in a non-null field is an error, and the null moves up to the user.
#[test]
fn async_optional_object_in_a_non_null_field() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object().non_null(), User::find_pinned);
    });
    assert_eq!(text, r#"[{"pinned":{"title":"Engines"}},null]"#);
    assert_eq!(errors, [r#"a non-null field resolved to null @ ["users",1,"pinned"]"#]);
}

#[test]
fn async_list() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::find_posts);
    });
    assert_eq!(text, POSTS);
}

#[test]
fn async_list_with_context() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), find_first_posts).args(First(1));
    });
    assert_eq!(text, FIRST_POSTS);
}

#[test]
fn async_optional_list() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::find_signed_posts);
    });
    assert_eq!(text, SIGNED_POSTS);
}

/// The posts that were found arrive in a frame of their own; the missing list adds none.
#[test]
fn async_optional_list_with_an_effect_below() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "posts", post.list(), User::find_signed_posts);
    });
    assert_eq!(text, SIGNED_POSTS_WITH_LENGTH);
}

#[test]
fn async_object_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "latest", post.object(), User::find_checked_latest);
    });
    assert_eq!(text, r#"[{"latest":{"title":"latest of Ada"}},{"latest":null}]"#);
    assert_eq!(errors, [r#"Bob is anonymous @ ["users",1,"latest"]"#]);
}

/// The error is reported once, at the field, and the null moves up to the user.
#[test]
fn async_object_returning_a_result_in_a_non_null_field() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "latest", post.object().non_null(), User::find_checked_latest);
    });
    assert_eq!(text, r#"[{"latest":{"title":"latest of Ada"}},null]"#);
    assert_eq!(errors, [r#"Bob is anonymous @ ["users",1,"latest"]"#]);
}

/// Found, missing without an error, and failed.
#[test]
fn async_optional_object_returning_a_result() {
    let (text, errors) = users_among(&THREE_USERS, &Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), User::find_checked_pinned);
    });
    assert_eq!(text, r#"[{"pinned":{"title":"Engines"}},{"pinned":null},{"pinned":null}]"#);
    assert_eq!(errors, [r#"nothing to pin @ ["users",2,"pinned"]"#]);
}

#[test]
fn async_list_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::find_checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

#[test]
fn async_list_returning_a_result_with_an_effect_below() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "posts", post.list(), User::find_checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS_WITH_LENGTH);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

// Objects lent by an effect: they stay where they are, in the parent.

#[test]
fn async_object_by_reference() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "first", post.object(), User::lend_first);
    });
    assert_eq!(text, r#"[{"first":{"title":"Notes"}},{"first":{"title":"Boats"}}]"#);
}

#[test]
fn async_optional_object_by_reference() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), User::lend_pinned);
    });
    assert_eq!(text, PINNED);
}

#[test]
fn async_list_as_a_slice() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::lend_posts);
    });
    assert_eq!(text, POSTS);
}

#[test]
fn async_optional_list_as_a_vec_reference() {
    for below in [false, true] {
        let text = users(|b, user| {
            let post = titled(b);
            if below {
                b.field(post, "length", Ty::INT, Post::length);
            }
            b.field(user, "posts", post.list(), User::lend_signed_posts);
        });
        assert_eq!(text, if below { SIGNED_POSTS_WITH_LENGTH } else { SIGNED_POSTS });
    }
}

#[test]
fn async_list_as_a_slice_returning_a_result() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), User::lend_checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

#[test]
fn async_list_as_a_slice_returning_a_result_with_an_effect_below() {
    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(post, "length", Ty::INT, Post::length);
        b.field(user, "posts", post.list(), User::lend_checked_posts);
    });
    assert_eq!(text, SIGNED_POSTS_WITH_LENGTH);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
}

#[test]
fn batch_over_references() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn posts_of(users: Vec<&User>) -> Vec<Vec<Post>> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| u.posts.clone()).collect()
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), posts_of);
    });
    assert_eq!(text, POSTS);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_returning_a_result() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Result<Vec<Vec<Post>>, String> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        Ok(users.iter().map(|u| u.posts.clone()).collect())
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), batch);
    });
    assert_eq!(text, POSTS);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

/// The one error fails every row, each at its own path.
#[test]
fn batch_that_fails() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Result<Vec<Vec<Post>>, String> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        Err("the store is down".into())
    }

    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), batch);
    });
    assert_eq!(text, r#"[{"posts":null},{"posts":null}]"#);
    assert_eq!(errors, [r#"the store is down @ ["users",0,"posts"]"#, r#"the store is down @ ["users",1,"posts"]"#]);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_with_a_result_per_row() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Vec<Result<Vec<Post>, String>> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| u.checked_posts().map(<[Post]>::to_vec)).collect()
    }

    let (text, errors) = users_with(&Context::new(), |b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), batch);
    });
    assert_eq!(text, SIGNED_POSTS);
    assert_eq!(errors, [ANONYMOUS_POSTS]);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_with_context() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>, cx: FieldCx<'_>) -> Vec<Vec<Post>> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        let first = cx.args::<First>().0;
        users.iter().map(|u| u.posts[..first].to_vec()).collect()
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), batch).args(First(1));
    });
    assert_eq!(text, FIRST_POSTS);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_over_references_with_context_returning_a_result() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>, cx: FieldCx<'_>) -> Result<Vec<Vec<Post>>, String> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        let first = cx.args::<First>().0;
        Ok(users.iter().map(|u| u.posts[..first].to_vec()).collect())
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "posts", post.list(), batch).args(First(1));
    });
    assert_eq!(text, FIRST_POSTS);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_of_objects() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Vec<Post> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| u.posts[0].clone()).collect()
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "first", post.object(), batch);
    });
    assert_eq!(text, r#"[{"first":{"title":"Notes"}},{"first":{"title":"Boats"}}]"#);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_of_optional_objects() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Vec<Option<Post>> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| u.pinned().cloned()).collect()
    }

    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), batch);
    });
    assert_eq!(text, PINNED);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_of_leaves() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Vec<i64> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        users.iter().map(|u| u.id * 10).collect()
    }

    let text = users(|b, user| {
        b.field(user, "score", Ty::INT, batch);
    });
    assert_eq!(text, r#"[{"score":10},{"score":20}]"#);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

#[test]
fn batch_of_leaves_that_fails() {
    /// The ids of the users of every call.
    static CALLS: Mutex<Vec<Vec<i64>>> = Mutex::new(Vec::new());

    async fn batch(users: Vec<&User>) -> Result<Vec<i64>, String> {
        CALLS.lock().unwrap().push(users.iter().map(|u| u.id).collect());
        pause().await;
        Err("the store is down".into())
    }

    let (text, errors) = users_with(&Context::new(), |b, user| {
        b.field(user, "score", Ty::INT, batch);
    });
    assert_eq!(text, r#"[{"score":null},{"score":null}]"#);
    assert_eq!(errors, [r#"the store is down @ ["users",0,"score"]"#, r#"the store is down @ ["users",1,"score"]"#]);
    assert_eq!(*CALLS.lock().unwrap(), [[1, 2]]);
}

/// Runs `{ users { posts { author { name } } } }`, with `author` declared by `field`. Three
/// posts have two authors, who are loaded in one call.
#[track_caller]
fn check_authors(field: impl FnOnce(&mut OperationBuilder, At<Post>, At<User>)) {
    let loader = UserById::default();
    let calls = Arc::clone(&loader.0);
    let (text, errors) = users_with(&Context::new().with(loader), |b, user| {
        let (post, author) = (b.position::<Post>(), b.position::<User>());
        b.field(user, "posts", post.list(), User::posts);
        field(b, post, author);
        b.field(author, "name", Ty::STRING, User::name);
    });
    assert_eq!(
        text,
        r#"[{"posts":[{"author":{"name":"Ada"}},{"author":{"name":"Bob"}}]},{"posts":[{"author":{"name":"Ada"}}]}]"#
    );
    assert_eq!(errors, [""; 0]);
    assert_eq!(*calls.lock().unwrap(), [[1, 2]]);
}

#[test]
fn load_from_a_fn_item() {
    check_authors(|b, post, user| {
        b.field(post, "author", user.object(), author);
    });
}

#[test]
fn load_from_a_closure() {
    check_authors(|b, post, user| {
        b.field(post, "author", user.object(), |p: &Post, users: Lookup<UserById>| users.one(p.author));
    });
}

// ---- A kernel written by hand -----------------------------------------------------------

/// The pinned post of every user of the frame.
struct PinnedPosts;

impl EffectKernel for PinnedPosts {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            match frame.row(row).get::<User>().pinned() {
                Some(post) => drop(frame.at(row).one(post)),
                None => drop(frame.at(row).null()),
            }
        }
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<User>())
    }

    fn child(&self) -> Option<RowType> {
        Some(RowType::of::<Post>())
    }
}

#[test]
fn effect_kernel_by_value() {
    let text = users(|b, user| {
        let post = titled(b);
        b.field(user, "pinned", post.object(), PinnedPosts);
    });
    assert_eq!(text, PINNED);
}

// ---- Forms together ---------------------------------------------------------------------

/// Pure fields of objects with an effect below them: their objects are gathered into frames
/// in the resolve phase, one frame per position, instead of being written in place.
#[test]
fn pure_objects_are_gathered_when_an_effect_is_below() {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    let (post, pinned) = (titled(&mut b), titled(&mut b));
    b.field(query, "users", user.list(), |r: &Root| r.users);
    b.field(user, "posts", post.list(), User::posts);
    b.field(user, "pinned", pinned.object(), User::pinned);
    b.field(post, "length", Ty::INT, Post::length);
    b.field(pinned, "length", Ty::INT, Post::length);

    let (response, frames) = common::run_counted(&b.build(), query, &Root { users: &USERS }, &Context::new(), 0);
    assert_eq!(
        String::from_utf8(response.data).unwrap(),
        concat!(
            r#"{"users":["#,
            r#"{"posts":[{"title":"Notes","length":5},{"title":"Engines","length":7}],"pinned":{"title":"Engines","length":7}},"#,
            r#"{"posts":[{"title":"Boats","length":5}],"pinned":null}"#,
            r#"]}"#
        )
    );
    assert_eq!(response.errors, []);
    let frames = |pos: Pos| frames[pos.index()];
    assert_eq!((frames(user.pos()), frames(post.pos()), frames(pinned.pos())), (1, 1, 1));
}

/// Fields are written in the order they were declared, whenever each was resolved.
#[test]
fn mixed_forms_keep_declaration_order() {
    async fn batch(users: Vec<&User>) -> Vec<Vec<Post>> {
        users.iter().map(|u| u.posts.clone()).collect()
    }

    let (text, errors) = users_with(&Context::new().with("hello").with(UserById::default()), |b, user| {
        let (post, address, me) = (titled(b), b.position::<Address>(), b.position::<User>());
        b.field(address, "city", Ty::STRING, by_ref(|a: &Address| &a.city));
        b.field(me, "id", Ty::INT, |u: &User| u.id);

        b.field(user, "score", Ty::INT, User::score);
        b.field(user, "id", Ty::INT, |u: &User| u.id);
        b.field(user, "batch", post.list(), batch);
        b.field(user, "address", address.object(), User::address);
        b.field(user, "greeting", Ty::STRING, greeting);
        b.field(user, "nick", Ty::STRING, User::nick);
        b.field(user, "me", me.object(), |u: &User, users: Lookup<UserById>| users.one(u.id));
        b.field(user, "first", post.list(), first_posts).args(First(1));
        b.field(user, "found", post.object(), User::find_pinned);
        b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
        b.field(user, "kernel", post.object(), PinnedPosts);
        b.field(user, "prefix", Ty::STRING, prefix).args(First(2));
    });
    assert_eq!(
        text,
        concat!(
            r#"[{"score":10,"id":1,"batch":[{"title":"Notes"},{"title":"Engines"}],"address":{"city":"London"},"#,
            r#""greeting":"hello Ada","nick":"countess","me":{"id":1},"first":[{"title":"Notes"}],"#,
            r#""found":{"title":"Engines"},"name":"Ada","kernel":{"title":"Engines"},"prefix":"Ad"},"#,
            r#"{"score":20,"id":2,"batch":[{"title":"Boats"}],"address":{"city":"Paris"},"#,
            r#""greeting":"hello Bob","nick":null,"me":{"id":2},"first":[{"title":"Boats"}],"#,
            r#""found":null,"name":"Bob","kernel":null,"prefix":"Bo"}]"#
        )
    );
    assert_eq!(errors, [""; 0]);
}
