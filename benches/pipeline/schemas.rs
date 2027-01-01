//! The scenarios of `exec` as documents over schemas. The names of the fields, their types and
//! their resolvers are those of the plans in `exec/manifold.rs`, where a field is added to a
//! position in the way that it is added to an object type here. Every type may be null, as there.

use manifold::plan::object_id;
use manifold::{INT, List, Lookup, Object, Resolver, STRING, Schema, SchemaBuilder, Type, by_ref};

use crate::data::*;
use crate::plans::{self, AuthorById, Feed};
use crate::steps::{Asked, Waits};
use crate::{Case, harness};

pub fn built(fields: impl FnOnce(&mut SchemaBuilder)) -> Schema {
    let mut b = Schema::builder();
    fields(&mut b);
    b.build().unwrap_or_else(|errors| panic!("{errors}"))
}

/// The cases for `n` rows, next to those of `exec`, whose first is the plan to compare with.
fn cases<R: Copy + Send + Sync + 'static>(n: usize, asked: Asked<R>, plans: impl IntoIterator<Item = Case>) -> Vec<Case> {
    let engine = plans.into_iter().next().expect("`exec` has a case for the scenario");
    if n == harness::SIZES[0] { asked.by_rows_and_document(engine) } else { asked.by_rows(engine) }
}

// ---- flat, async-leaf -------------------------------------------------------------------

pub fn item(b: &mut SchemaBuilder) -> Type<Object<Item>> {
    let item = b.object::<Item>("Item");
    b.field(item, "id", INT, |i: &Item| i.id);
    b.field(item, "a", INT, |i: &Item| i.a);
    b.field(item, "b", INT, |i: &Item| i.b);
    b.field(item, "c", INT, |i: &Item| i.c);
    b.field(item, "name", STRING, by_ref(|i: &Item| &i.name));
    b.field(item, "title", STRING, by_ref(|i: &Item| &i.title));
    item
}

fn items() -> Schema {
    built(|b| {
        let (query, item) = (b.object::<Root>("Query"), item(b));
        b.field(query, "items", item.list(), |r: &Root| r.items);
        b.field(item, "score", INT, score);
    })
}

pub fn flat(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(items, root, "{ items { id a b c name title } }"), plans::flat(root))
}

pub fn async_leaf(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(items, root, "{ items { id a b c name title score } }"), plans::async_leaf(root))
}

// ---- nested-pure, async-list, async-list-yield ------------------------------------------

fn post(b: &mut SchemaBuilder) -> Type<Object<Post>> {
    let post = b.object::<Post>("Post");
    b.field(post, "id", INT, |p: &Post| p.id);
    b.field(post, "title", STRING, by_ref(|p: &Post| &p.title));
    post
}

/// `users` is pure, `posts` is the given resolver over `User` rows.
fn users<Form>(posts: impl Resolver<User, List<Object<Post>>, Form>) -> Schema {
    built(|b| {
        let (query, user, post) = (b.object::<Root>("Query"), b.object::<User>("User"), post(b));
        b.field(query, "users", user.list(), |r: &Root| r.users);
        b.field(user, "id", INT, |u: &User| u.id);
        b.field(user, "name", STRING, by_ref(|u: &User| &u.name));
        b.field(user, "posts", post.list(), posts);
    })
}

const USERS: &str = "{ users { id name posts { id title } } }";

pub fn nested_pure(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(|| users(by_ref(|u: &User| u.posts.as_slice())), root, USERS), plans::nested_pure(root))
}

pub fn async_list(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(|| users(posts_of), root, USERS), plans::async_list(root))
}

pub fn async_list_yield(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(|| users(posts_of_slow), root, USERS), plans::async_list_yield(root))
}

// ---- load -------------------------------------------------------------------------------

fn author(b: &mut SchemaBuilder) -> Type<Object<Author>> {
    let author = b.object::<Author>("Author");
    b.field(author, "id", INT, |a: &Author| a.id);
    b.field(author, "name", STRING, by_ref(|a: &Author| &a.name));
    author
}

fn posts() -> Schema {
    built(|b| {
        let (query, post, author) = (b.object::<Root>("Query"), post(b), author(b));
        b.field(query, "posts", post.list(), |r: &Root| r.posts);
        b.field(post, "author", author, |p: &Post, authors: Lookup<AuthorById>| authors.load(p.author));
    })
}

pub fn load(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(posts, root, "{ posts { id title author { id name } } }"), plans::load(root))
}

// ---- deep-single ------------------------------------------------------------------------

/// `{ chain { id size name next { ... } } }`, as many levels deep as the chain is long.
fn chain() -> String {
    let inner = (1..DEPTH).fold("id size name".to_owned(), |inner, _| format!("id size name next {{ {inner} }}"));
    format!("{{ chain {{ {inner} }} }}")
}

fn links() -> Schema {
    built(|b| {
        let (query, link) = (b.object::<Root>("Query"), b.object::<Link>("Link"));
        b.field(query, "chain", link, |r: &Root| r.chain);
        b.field(link, "id", INT, |l: &Link| l.id);
        b.field(link, "size", INT, |l: &Link| l.size);
        b.field(link, "name", STRING, by_ref(|l: &Link| &l.name));
        b.field(link, "next", link, by_ref(|l: &Link| &**l.next.as_ref().unwrap()));
    })
}

fn nodes() -> Schema {
    built(|b| {
        let (query, node) = (b.object::<Root>("Query"), b.object::<Node>("Node"));
        b.field(query, "chain", node, |_: &Root| node_by_id(1));
        b.field(node, "id", INT, |n: &Node| n.id);
        b.field(node, "size", INT, |n: &Node| n.size);
        b.field(node, "name", STRING, by_ref(|n: &Node| &n.name));
        b.field(node, "next", node, |n: &Node| node_by_id(n.id + 1));
    })
}

pub fn deep_pure(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(links, root, chain()), plans::deep_pure(root))
}

pub fn deep_async(n: usize) -> Vec<Case> {
    let root = build(n);
    cases(n, Asked::new(nodes, root, chain()), plans::deep_async(root))
}

// ---- staggered, staggered-each ----------------------------------------------------------

fn timed() -> Schema {
    built(|b| {
        let (query, item) = (b.object::<TimedRoot>("Query"), b.object::<Timed>("Item"));
        b.field(query, "items", item.list(), |r: &TimedRoot| r.items);
        b.field(item, "id", INT, |i: &Timed| i.id);
        b.field(item, "name", STRING, by_ref(|i: &Timed| &i.name));
        b.field(item, "score", INT, timed_score);
    })
}

fn staggered_by(n: usize, root: TimedRoot) -> Vec<Case> {
    let asked = Asked { waits: Waits::Clock, ..Asked::new(timed, root, "{ items { id name score } }") };
    cases(n, asked, [plans::staggered(root)])
}

pub fn staggered(n: usize) -> Vec<Case> {
    staggered_by(n, waves(n))
}

pub fn staggered_each(n: usize) -> Vec<Case> {
    staggered_by(n, one_by_one(n))
}

// ---- mixed ------------------------------------------------------------------------------

fn entries() -> Schema {
    built(|b| {
        let query = b.object::<FeedRoot>("Query");
        let (post, photo, event) = (b.object::<PostEntry>("Post"), b.object::<PhotoEntry>("Photo"), b.object::<EventEntry>("Event"));
        let (entry, author) = (b.interface("Entry"), author(b));
        b.declare(entry, "id", INT);
        b.declare(entry, "label", STRING);
        b.declare(entry, "owner", author);
        b.implement(post, entry).implement(photo, entry).implement(event, entry);
        let feed = Feed { post: object_id(post.id()), photo: object_id(photo.id()), event: object_id(event.id()) };
        b.field(query, "feed", entry.list(), feed);
        b.field(post, "id", INT, |e: &PostEntry| e.id);
        b.field(post, "label", STRING, by_ref(|e: &PostEntry| &e.title));
        b.field(post, "owner", author, |e: &PostEntry, a: Lookup<AuthorById>| a.load(e.owner));
        b.field(photo, "id", INT, |e: &PhotoEntry| e.id);
        b.field(photo, "label", STRING, by_ref(|e: &PhotoEntry| &e.caption));
        b.field(photo, "owner", author, |e: &PhotoEntry, a: Lookup<AuthorById>| a.load(e.owner));
        b.field(event, "id", INT, |e: &EventEntry| e.id);
        b.field(event, "label", STRING, by_ref(|e: &EventEntry| &e.venue));
        b.field(event, "owner", author, |e: &EventEntry, a: Lookup<AuthorById>| a.load(e.owner));
    })
}

pub fn mixed(n: usize) -> Vec<Case> {
    let root = feed(n);
    cases(n, Asked::new(entries, root, "{ feed { id label owner { id name } } }"), [plans::mixed(root)])
}

// ---- load-two ---------------------------------------------------------------------------

fn posts_and_comments() -> Schema {
    built(|b| {
        let (query, post, comment, author) = (b.object::<TwoRoot>("Query"), post(b), b.object::<Comment>("Comment"), author(b));
        b.field(query, "posts", post.list(), |r: &TwoRoot| r.posts);
        b.field(query, "comments", comment.list(), |r: &TwoRoot| r.comments);
        b.field(post, "author", author, |p: &Post, a: Lookup<AuthorById>| a.load(p.author));
        b.field(comment, "id", INT, |c: &Comment| c.id);
        b.field(comment, "author", author, |c: &Comment, a: Lookup<AuthorById>| a.load(c.author));
    })
}

pub fn load_two(n: usize) -> Vec<Case> {
    let root = two(n);
    let document = "{ posts { id author { id name } } comments { id author { id name } } }";
    cases(n, Asked::new(posts_and_comments, root, document), plans::load_two(root))
}
