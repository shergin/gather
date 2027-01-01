//! The in-memory store and the resolvers every executor shares.
//!
//! The store is leaked, so `&'static User` stands for "a handle to data that outlives the
//! request". This lets the tree baselines borrow stored strings instead of copying them.

use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use crate::clock;

pub struct Item {
    pub id: i64,
    pub a: i64,
    pub b: i64,
    pub c: i64,
    pub name: String,
    pub title: String,
}

#[derive(Clone)]
pub struct Post {
    pub id: i64,
    pub title: String,
    pub author: i64,
}

pub struct User {
    pub id: i64,
    pub name: String,
    pub posts: Vec<Post>,
}

#[derive(Clone)]
pub struct Author {
    pub id: i64,
    pub name: String,
}

/// One link of the `deep-*` chain.
pub struct Link {
    pub id: i64,
    pub size: i64,
    pub name: String,
    pub next: Option<Box<Link>>,
}

/// A link as an async resolver returns it: owned, without its successor.
#[derive(Clone)]
pub struct Node {
    pub id: i64,
    pub size: i64,
    pub name: String,
}

pub const DEPTH: usize = 12;

/// The root object. `Copy`, because every operation takes its own.
#[derive(Clone, Copy)]
pub struct Root {
    pub items: &'static [Item],
    pub users: &'static [User],
    pub posts: &'static [Post],
    pub chain: &'static Link,
}

static AUTHORS: OnceLock<Vec<Author>> = OnceLock::new();
static NODES: OnceLock<Vec<Node>> = OnceLock::new();

pub fn build(n: usize) -> Root {
    let post = |id: usize| Post { id: id as i64, title: format!("Post title {id}"), author: (id % 1000) as i64 };
    let items = (0..n)
        .map(|i| Item { id: i as i64, a: (i * 7) as i64, b: (i * 131) as i64, c: -(i as i64) * 65_537, name: format!("item-{i}"), title: format!("The full display title of item {i}") })
        .collect::<Vec<_>>();
    let users = (0..n).map(|i| User { id: i as i64, name: format!("User {i}"), posts: (0..5).map(|p| post(i * 5 + p)).collect() }).collect::<Vec<_>>();
    AUTHORS.get_or_init(|| (0..1000).map(|id| Author { id, name: format!("Author {id}") }).collect());
    let nodes = NODES.get_or_init(|| {
        let node = |id: usize| Node { id: id as i64, size: (id * 1000) as i64, name: format!("Node {id}") };
        (0..=DEPTH).map(node).collect()
    });
    let mut chain = None;
    for node in nodes[1..].iter().rev() {
        chain = Some(Box::new(Link { id: node.id, size: node.size, name: node.name.clone(), next: chain }));
    }
    Root { items: items.leak(), users: users.leak(), posts: (0..n).map(post).collect::<Vec<_>>().leak(), chain: Box::leak(chain.unwrap()) }
}

// ---- Resolvers ------------------------------------------------------------------------

pub async fn score(item: &Item) -> i64 {
    item.a + item.b
}

pub async fn posts_of(user: &User) -> Vec<Post> {
    user.posts.clone()
}

/// The same after one suspension.
pub async fn posts_of_slow(user: &User) -> Vec<Post> {
    YieldOnce::default().await;
    user.posts.clone()
}

/// The batch function behind both the DataLoader baseline and `manifold`'s author loaders.
pub async fn authors_by_id(ids: &[i64]) -> Vec<Author> {
    let store = AUTHORS.get().unwrap();
    ids.iter().map(|&id| store[id as usize].clone()).collect()
}

pub async fn node_by_id(id: i64) -> Node {
    NODES.get().unwrap()[id as usize].clone()
}

pub async fn nodes_by_id(ids: &[i64]) -> Vec<Node> {
    let store = NODES.get().unwrap();
    ids.iter().map(|&id| store[id as usize].clone()).collect()
}

/// Suspends once, waking itself.
#[derive(Default)]
pub struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

// ---- What the scenarios in `driver_scenarios.rs` read -----------------------------------

pub struct Timed {
    pub id: i64,
    pub name: String,
    pub score: i64,
    /// The step of the clock at which `score` is known.
    pub due: u64,
}

#[derive(Clone, Copy)]
pub struct TimedRoot {
    pub items: &'static [Timed],
}

pub async fn timed_score(item: &Timed) -> i64 {
    clock::sleep(item.due).await;
    item.score
}

fn timed(n: usize, due: fn(usize) -> u64) -> TimedRoot {
    let items: Vec<_> = (0..n).map(|i| Timed { id: i as i64, name: format!("item-{i}"), score: (i * 138) as i64, due: due(i) }).collect();
    TimedRoot { items: items.leak() }
}

/// 64 waves: row `i` finishes at step `1 + i % 64`, so every row suspends at least once.
pub fn waves(n: usize) -> TimedRoot {
    timed(n, |i| 1 + i as u64 % 64)
}

/// Every row at its own time: row `i` finishes at step `1 + i`, so every row suspends.
pub fn one_by_one(n: usize) -> TimedRoot {
    timed(n, |i| 1 + i as u64)
}

pub struct PostEntry {
    pub id: i64,
    pub title: String,
    pub owner: i64,
}

pub struct PhotoEntry {
    pub id: i64,
    pub caption: String,
    pub owner: i64,
}

pub struct EventEntry {
    pub id: i64,
    pub venue: String,
    pub owner: i64,
}

/// The feed as the application stores it. The baselines have one selection over this enum;
/// `manifold` has a position per concrete type.
pub enum Entry {
    Post(PostEntry),
    Photo(PhotoEntry),
    Event(EventEntry),
}

#[derive(Clone, Copy)]
pub struct FeedRoot {
    pub feed: &'static [Entry],
}

pub fn feed(n: usize) -> FeedRoot {
    build(0); // Fills the store of authors.
    let entry = |i: usize| {
        let (id, owner) = (i as i64, (i % 1000) as i64);
        match i % 3 {
            0 => Entry::Post(PostEntry { id, title: format!("Post title {i}"), owner }),
            1 => Entry::Photo(PhotoEntry { id, caption: format!("Photo caption {i}"), owner }),
            _ => Entry::Event(EventEntry { id, venue: format!("Event venue {i}"), owner }),
        }
    };
    FeedRoot { feed: (0..n).map(entry).collect::<Vec<_>>().leak() }
}

pub struct Comment {
    pub id: i64,
    pub author: i64,
}

#[derive(Clone, Copy)]
pub struct TwoRoot {
    pub posts: &'static [Post],
    pub comments: &'static [Comment],
}

/// Half of the comments' authors are also authors of posts (up to 1,000 rows, after which
/// every author has written both).
pub fn two(n: usize) -> TwoRoot {
    let comments: Vec<_> = (0..n).map(|i| Comment { id: i as i64, author: ((i + n / 2) % 1000) as i64 }).collect();
    TwoRoot { posts: build(n).posts, comments: comments.leak() }
}
