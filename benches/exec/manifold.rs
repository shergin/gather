//! `manifold`: one function per scenario. The main executor is called `manifold`; `tables.py`
//! looks for that name. Variants are called `manifold (…)`:
//!
//! * `manifold (batch)`: one resolver call per frame, where `manifold` makes one per row.
//! * `manifold (unshared)`: the loader without deduplication: a row per parent, as the
//!   baselines' DataLoader does.
//! * `manifold (Loader)`: a loader, where `manifold` calls the baselines' per-object resolver.
//! * `manifold (two positions)`: `load-two` with a position of its own for each `author`.

use std::hint::black_box;
use std::sync::OnceLock;

use manifold::{At, Context, EffectKernel, FieldCx, Frame, List, Loaded, Loader, Lookup, Object, ObjectId, Operation, OperationBuilder, Request, Resolver, RowType, Ty, by_ref};

use crate::data::*;
use crate::{Case, case, clock};

/// An operation and its root position, whose rows are `R`.
type Plan<R> = (&'static Operation, At<R>);

fn finish<R>(b: OperationBuilder, query: At<R>) -> Plan<R> {
    (Box::leak(Box::new(b.build())), query)
}

fn run<R: Copy + Send + Sync + 'static>(executor: &'static str, root: R, (operation, query): Plan<R>) -> Case {
    let request = Request::new(loaders());
    case(executor, move || {
        let root = black_box(root);
        let response = crate::block_on(operation.execute(query, &root, request));
        assert!(response.errors.is_empty());
        response.data
    })
}

// ---- flat, async-leaf -------------------------------------------------------------------

fn item_fields(b: &mut OperationBuilder, item: At<Item>) {
    b.field(item, "id", Ty::INT, |i: &Item| i.id);
    b.field(item, "a", Ty::INT, |i: &Item| i.a);
    b.field(item, "b", Ty::INT, |i: &Item| i.b);
    b.field(item, "c", Ty::INT, |i: &Item| i.c);
    b.field(item, "name", Ty::STRING, by_ref(|i: &Item| &i.name));
    b.field(item, "title", Ty::STRING, by_ref(|i: &Item| &i.title));
}

pub fn flat(root: Root) -> Vec<Case> {
    let mut b = Operation::builder();
    let (query, item) = (b.position(), b.position());
    b.field(query, "items", item.list(), |r: &Root| r.items);
    item_fields(&mut b, item);
    vec![run("manifold", root, finish(b, query))]
}

pub fn async_leaf(root: Root) -> Vec<Case> {
    let mut b = Operation::builder();
    let (query, item) = (b.position(), b.position());
    b.field(query, "items", item.list(), |r: &Root| r.items);
    item_fields(&mut b, item);
    b.field(item, "score", Ty::INT, score);
    vec![run("manifold", root, finish(b, query))]
}

// ---- nested-pure, async-list, async-list-yield ------------------------------------------

fn post_fields(b: &mut OperationBuilder, post: At<Post>) {
    b.field(post, "id", Ty::INT, |p: &Post| p.id);
    b.field(post, "title", Ty::STRING, by_ref(|p: &Post| &p.title));
}

/// `users` is pure, `posts` is the given resolver over `User` rows.
fn posts_plan<Form>(posts: impl Resolver<User, List<Object<Post>>, Form>) -> Plan<Root> {
    let mut b = Operation::builder();
    let (query, user, post) = (b.position(), b.position(), b.position());
    b.field(query, "users", user.list(), |r: &Root| r.users);
    b.field(user, "id", Ty::INT, |u: &User| u.id);
    b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
    b.field(user, "posts", post.list(), posts);
    post_fields(&mut b, post);
    finish(b, query)
}

pub fn nested_pure(root: Root) -> Vec<Case> {
    vec![run("manifold", root, posts_plan(by_ref(|u: &User| u.posts.as_slice())))]
}

async fn posts_batch(users: Vec<&User>) -> Vec<Vec<Post>> {
    users.iter().map(|u| u.posts.clone()).collect()
}

async fn posts_batch_slow(users: Vec<&User>) -> Vec<Vec<Post>> {
    // One suspension for the batch.
    let first = posts_of_slow(users[0]).await;
    std::iter::once(first).chain(users[1..].iter().map(|u| u.posts.clone())).collect()
}

pub fn async_list(root: Root) -> Vec<Case> {
    vec![run("manifold", root, posts_plan(posts_of)), run("manifold (batch)", root, posts_plan(posts_batch))]
}

pub fn async_list_yield(root: Root) -> Vec<Case> {
    vec![run("manifold", root, posts_plan(posts_of_slow)), run("manifold (batch)", root, posts_plan(posts_batch_slow))]
}

// ---- load -------------------------------------------------------------------------------

pub struct AuthorById;

impl Loader for AuthorById {
    type Key = i64;
    type Value = Author;
    async fn load<'a>(&'a self, keys: &'a [i64]) -> Vec<Loaded<Author>> {
        authors_by_id(keys).await.into_iter().map(Loaded::Found).collect()
    }
}

struct AuthorByIdUnshared;

impl Loader for AuthorByIdUnshared {
    type Key = i64;
    type Value = Author;
    const SHARED: bool = false;
    async fn load<'a>(&'a self, keys: &'a [i64]) -> Vec<Loaded<Author>> {
        authors_by_id(keys).await.into_iter().map(Loaded::Found).collect()
    }
}

struct NodeById;

impl Loader for NodeById {
    type Key = i64;
    type Value = Node;
    async fn load<'a>(&'a self, keys: &'a [i64]) -> Vec<Loaded<Node>> {
        nodes_by_id(keys).await.into_iter().map(Loaded::Found).collect()
    }
}

/// A context with every loader of this benchmark.
pub fn loaders() -> &'static Context {
    static LOADERS: OnceLock<Context> = OnceLock::new();
    LOADERS.get_or_init(|| Context::new().with(AuthorById).with(AuthorByIdUnshared).with(NodeById))
}

fn author_fields(b: &mut OperationBuilder, author: At<Author>) {
    b.field(author, "id", Ty::INT, |a: &Author| a.id);
    b.field(author, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
}

/// `posts` is pure, `author` is the given resolver over `Post` rows.
fn author_plan<Form>(author_of: impl Resolver<Post, Object<Author>, Form>) -> Plan<Root> {
    let mut b = Operation::builder();
    let (query, post, author) = (b.position(), b.position(), b.position());
    b.field(query, "posts", post.list(), |r: &Root| r.posts);
    post_fields(&mut b, post);
    b.field(post, "author", author.object(), author_of);
    author_fields(&mut b, author);
    finish(b, query)
}

pub fn load(root: Root) -> Vec<Case> {
    vec![
        run("manifold", root, author_plan(|p: &Post, authors: Lookup<AuthorById>| authors.load(p.author))),
        run("manifold (unshared)", root, author_plan(|p: &Post, authors: Lookup<AuthorByIdUnshared>| authors.load(p.author))),
    ]
}

// ---- deep-single ------------------------------------------------------------------------

pub fn deep_pure(root: Root) -> Vec<Case> {
    let mut b = Operation::builder();
    let query = b.position();
    let links: Vec<At<Link>> = (0..DEPTH).map(|_| b.position()).collect();
    b.field(query, "chain", links[0].object(), |r: &Root| r.chain);
    for (i, &at) in links.iter().enumerate() {
        b.field(at, "id", Ty::INT, |l: &Link| l.id);
        b.field(at, "size", Ty::INT, |l: &Link| l.size);
        b.field(at, "name", Ty::STRING, by_ref(|l: &Link| &l.name));
        if let Some(next) = links.get(i + 1) {
            b.field(at, "next", next.object(), by_ref(|l: &Link| &**l.next.as_ref().unwrap()));
        }
    }
    vec![run("manifold", root, finish(b, query))]
}

/// `chain` and every `next` are effects: `first` at the root, `next()` at each level below it.
fn chain_plan<First, Next, N>(first: impl Resolver<Root, Object<Node>, First>, next: impl Fn() -> N) -> Plan<Root>
where
    N: Resolver<Node, Object<Node>, Next>,
{
    let mut b = Operation::builder();
    let query = b.position();
    let nodes: Vec<At<Node>> = (0..DEPTH).map(|_| b.position()).collect();
    b.field(query, "chain", nodes[0].object(), first);
    for (i, &at) in nodes.iter().enumerate() {
        b.field(at, "id", Ty::INT, |n: &Node| n.id);
        b.field(at, "size", Ty::INT, |n: &Node| n.size);
        b.field(at, "name", Ty::STRING, by_ref(|n: &Node| &n.name));
        if let Some(child) = nodes.get(i + 1) {
            b.field(at, "next", child.object(), next());
        }
    }
    finish(b, query)
}

pub fn deep_async(root: Root) -> Vec<Case> {
    // The resolver the baselines call, once per object.
    let main = chain_plan(|_: &Root| node_by_id(1), || |n: &Node| node_by_id(n.id + 1));
    let loader = chain_plan(|_: &Root, nodes: Lookup<NodeById>| nodes.load(1), || |n: &Node, nodes: Lookup<NodeById>| nodes.load(n.id + 1));
    vec![run("manifold", root, main), run("manifold (Loader)", root, loader)]
}

// ---- staggered, staggered-each ----------------------------------------------------------

pub fn staggered(root: TimedRoot) -> Case {
    let mut b = Operation::builder();
    let (query, item) = (b.position(), b.position());
    b.field(query, "items", item.list(), |r: &TimedRoot| r.items);
    b.field(item, "id", Ty::INT, |i: &Timed| i.id);
    b.field(item, "name", Ty::STRING, by_ref(|i: &Timed| &i.name));
    b.field(item, "score", Ty::INT, timed_score);
    let (operation, query) = finish(b, query);
    // As `run`, on the clock and without a context.
    case("manifold", move || {
        let root = black_box(root);
        let response = clock::block_on(operation.execute(query, &root, Request::default()));
        assert!(response.errors.is_empty());
        response.data
    })
}

// ---- mixed ------------------------------------------------------------------------------

const POST: ObjectId = ObjectId(0);
const PHOTO: ObjectId = ObjectId(1);
const EVENT: ObjectId = ObjectId(2);

/// The root's `feed`: a list that mixes concrete types, reported item by item, each as the
/// object type that it is of.
pub struct Feed {
    pub post: ObjectId,
    pub photo: ObjectId,
    pub event: ObjectId,
}

impl EffectKernel for Feed {
    // Checked against the position's row type when the plan is built.
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<FeedRoot>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let root = frame.row(row).get::<FeedRoot>();
            let _ = frame.at(row).list(|list| {
                root.feed.iter().try_for_each(|entry| match entry {
                    Entry::Post(e) => list.item().one(manifold_engine::Object::from(e).of(self.post)),
                    Entry::Photo(e) => list.item().one(manifold_engine::Object::from(e).of(self.photo)),
                    Entry::Event(e) => list.item().one(manifold_engine::Object::from(e).of(self.event)),
                })
            });
        }
    }
}

pub fn mixed(root: FeedRoot) -> Case {
    let mut b = Operation::builder();
    let query = b.position();
    let (post, photo, event) = (b.position_of(POST), b.position_of(PHOTO), b.position_of(EVENT));
    let author = b.position();
    b.field(query, "feed", Ty::OBJECT.list(), Feed { post: POST, photo: PHOTO, event: EVENT }).child(post.pos()).child(photo.pos()).child(event.pos());
    b.field(post, "id", Ty::INT, |e: &PostEntry| e.id);
    b.field(post, "label", Ty::STRING, by_ref(|e: &PostEntry| &e.title));
    b.field(post, "owner", author.object(), |e: &PostEntry, a: Lookup<AuthorById>| a.load(e.owner));
    b.field(photo, "id", Ty::INT, |e: &PhotoEntry| e.id);
    b.field(photo, "label", Ty::STRING, by_ref(|e: &PhotoEntry| &e.caption));
    b.field(photo, "owner", author.object(), |e: &PhotoEntry, a: Lookup<AuthorById>| a.load(e.owner));
    b.field(event, "id", Ty::INT, |e: &EventEntry| e.id);
    b.field(event, "label", Ty::STRING, by_ref(|e: &EventEntry| &e.venue));
    b.field(event, "owner", author.object(), |e: &EventEntry, a: Lookup<AuthorById>| a.load(e.owner));
    author_fields(&mut b, author);
    run("manifold", root, finish(b, query))
}

// ---- load-two ---------------------------------------------------------------------------

/// `shared`: both `author` fields yield objects of one position, so that a common author is
/// one row. Otherwise each has its own.
fn two_plan(shared: bool) -> Plan<TwoRoot> {
    let mut b = Operation::builder();
    let (query, post, comment) = (b.position(), b.position(), b.position());
    let post_author = b.position();
    author_fields(&mut b, post_author);
    let comment_author = if shared {
        post_author
    } else {
        let own = b.position();
        author_fields(&mut b, own);
        own
    };
    b.field(query, "posts", post.list(), |r: &TwoRoot| r.posts);
    b.field(query, "comments", comment.list(), |r: &TwoRoot| r.comments);
    b.field(post, "id", Ty::INT, |p: &Post| p.id);
    b.field(post, "author", post_author.object(), |p: &Post, a: Lookup<AuthorById>| a.load(p.author));
    b.field(comment, "id", Ty::INT, |c: &Comment| c.id);
    b.field(comment, "author", comment_author.object(), |c: &Comment, a: Lookup<AuthorById>| a.load(c.author));
    finish(b, query)
}

pub fn load_two(root: TwoRoot) -> Vec<Case> {
    vec![run("manifold", root, two_plan(true)), run("manifold (two positions)", root, two_plan(false))]
}
