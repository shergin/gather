//! Scenarios for what the store and the driver do. Each has the depth-first control,
//! `tree-sync` and `gather`.
//!
//! * `staggered`, `staggered-each`: a per-row async field whose rows finish at different times.
//! * `mixed`: one list of three concrete types, whose `owner` loads meet at one position.
//! * `load-two`: one loader reached from two positions.

use std::hint::black_box;

use gather_engine::json::write_int;

use crate::clock;
use crate::data::*;
use crate::tree::{Value, owned, stored};
use crate::{Case, case, direct, direct_case, gather, int, loader, text, tree, tree_case};

// ---- staggered, staggered-each ----------------------------------------------------------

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

fn staggered_by(n: usize, due: fn(usize) -> u64) -> Vec<Case> {
    let items: Vec<_> =
        (0..n).map(|i| Timed { id: i as i64, name: format!("item-{i}"), score: (i * 138) as i64, due: due(i) }).collect();
    let root = TimedRoot { items: items.leak() };

    let t_item = tree::Sel::new()
        .sync("id", |i: &Timed| Value::Int(i.id))
        .sync("name", |i: &Timed| stored(&i.name))
        .r#async("score", |i: &Timed, _| Box::pin(async move { Value::Int(timed_score(i).await) }))
        .leak();
    let t_root = tree::Sel::new()
        .r#async("items", move |r: &TimedRoot, l| Box::pin(tree::sync::list_async(t_item, r.items, l)))
        .leak();
    let d_item = direct::Sel::new()
        .sync("id", |i: &Timed, o| int(i.id, o))
        .sync("name", |i: &Timed, o| text(&i.name, o))
        .r#async("score", |i: &Timed, ctx| {
            Box::pin(async move {
                let v = timed_score(i).await;
                write_int(ctx.out(), v);
            })
        })
        .leak();
    let d_root = direct::Sel::new()
        .r#async("items", move |r: &TimedRoot, ctx| Box::pin(direct::list_async(d_item, r.items, ctx)))
        .leak();

    // As `tree_case` and `direct_case`, on the clock.
    vec![
        case("tree-sync", move || {
            let (loader, root) = (loader::Loader::default(), black_box(root));
            tree::finish(clock::block_on(loader::drive(&loader, tree::sync::object_async(t_root, &root, &loader))))
        }),
        case("direct-depth", move || {
            let (ctx, root) = (direct::Ctx::new(), black_box(root));
            clock::block_on(loader::drive(&ctx.loader, direct::object_async(d_root, &root, &ctx)));
            ctx.finish()
        }),
        gather::staggered(root),
    ]
}

/// 64 waves: row `i` finishes at step `1 + i % 64`, so every row suspends at least once.
pub fn staggered(n: usize) -> Vec<Case> {
    staggered_by(n, |i| 1 + i as u64 % 64)
}

/// Every row at its own time: row `i` finishes at step `1 + i`, so every row suspends.
pub fn staggered_each(n: usize) -> Vec<Case> {
    staggered_by(n, |i| 1 + i as u64)
}

// ---- mixed ------------------------------------------------------------------------------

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
/// `gather` has a position per concrete type.
pub enum Entry {
    Post(PostEntry),
    Photo(PhotoEntry),
    Event(EventEntry),
}

impl Entry {
    fn id(&self) -> i64 {
        match self {
            Entry::Post(e) => e.id,
            Entry::Photo(e) => e.id,
            Entry::Event(e) => e.id,
        }
    }

    fn label(&self) -> &str {
        match self {
            Entry::Post(e) => &e.title,
            Entry::Photo(e) => &e.caption,
            Entry::Event(e) => &e.venue,
        }
    }

    fn owner(&self) -> i64 {
        match self {
            Entry::Post(e) => e.owner,
            Entry::Photo(e) => e.owner,
            Entry::Event(e) => e.owner,
        }
    }
}

#[derive(Clone, Copy)]
pub struct FeedRoot {
    pub feed: &'static [Entry],
}

fn tree_author() -> &'static tree::Sel<Author> {
    tree::Sel::new().sync("id", |a: &Author| Value::Int(a.id)).sync("name", |a: &Author| owned(&a.name)).leak()
}

fn direct_author() -> &'static direct::Sel<Author> {
    direct::Sel::new().sync("id", |a: &Author, o| int(a.id, o)).sync("name", |a: &Author, o| text(&a.name, o)).leak()
}

pub fn mixed(n: usize) -> Vec<Case> {
    build(0); // Fills the store of authors.
    let entry = |i: usize| {
        let (id, owner) = (i as i64, (i % 1000) as i64);
        match i % 3 {
            0 => Entry::Post(PostEntry { id, title: format!("Post title {i}"), owner }),
            1 => Entry::Photo(PhotoEntry { id, caption: format!("Photo caption {i}"), owner }),
            _ => Entry::Event(EventEntry { id, venue: format!("Event venue {i}"), owner }),
        }
    };
    let root = FeedRoot { feed: (0..n).map(entry).collect::<Vec<_>>().leak() };

    let t_author = tree_author();
    let t_entry = tree::Sel::new()
        .sync("id", |e: &Entry| Value::Int(e.id()))
        .sync("label", |e: &Entry| stored(e.label()))
        .r#async("owner", move |e: &Entry, l| Box::pin(async move { tree::sync::object(t_author, &l.load(e.owner()).await) }))
        .leak();
    let t_root = tree::Sel::new()
        .r#async("feed", move |r: &FeedRoot, l| Box::pin(tree::sync::list_async(t_entry, r.feed, l)))
        .leak();
    let d_author = direct_author();
    let d_entry = direct::Sel::new()
        .sync("id", |e: &Entry, o| int(e.id(), o))
        .sync("label", |e: &Entry, o| text(e.label(), o))
        .r#async("owner", move |e: &Entry, ctx| {
            Box::pin(async move {
                let owner = ctx.loader.load(e.owner()).await;
                let _ = direct::object(d_author, &owner, ctx.out());
            })
        })
        .leak();
    let d_root = direct::Sel::new()
        .r#async("feed", move |r: &FeedRoot, ctx| Box::pin(direct::list_async(d_entry, r.feed, ctx)))
        .leak();

    vec![
        tree_case("tree-sync", root, t_root),
        direct_case(root, d_root),
        gather::mixed(root),
    ]
}

// ---- load-two ---------------------------------------------------------------------------

pub struct Comment {
    pub id: i64,
    pub author: i64,
}

#[derive(Clone, Copy)]
pub struct TwoRoot {
    pub posts: &'static [Post],
    pub comments: &'static [Comment],
}

pub fn load_two(n: usize) -> Vec<Case> {
    // Half of the comments' authors are also authors of posts (up to 1,000 rows, after which
    // every author has written both).
    let comments: Vec<_> = (0..n).map(|i| Comment { id: i as i64, author: ((i + n / 2) % 1000) as i64 }).collect();
    let root = TwoRoot { posts: build(n).posts, comments: comments.leak() };

    let t_author = tree_author();
    let t_post = tree::Sel::new()
        .sync("id", |p: &Post| Value::Int(p.id))
        .r#async("author", move |p: &Post, l| Box::pin(async move { tree::sync::object(t_author, &l.load(p.author).await) }))
        .leak();
    let t_comment = tree::Sel::new()
        .sync("id", |c: &Comment| Value::Int(c.id))
        .r#async("author", move |c: &Comment, l| Box::pin(async move { tree::sync::object(t_author, &l.load(c.author).await) }))
        .leak();
    let t_root = tree::Sel::new()
        .r#async("posts", move |r: &TwoRoot, l| Box::pin(tree::sync::list_async(t_post, r.posts, l)))
        .r#async("comments", move |r: &TwoRoot, l| Box::pin(tree::sync::list_async(t_comment, r.comments, l)))
        .leak();
    let d_author = direct_author();
    let d_post = direct::Sel::new()
        .sync("id", |p: &Post, o| int(p.id, o))
        .r#async("author", move |p: &Post, ctx| {
            Box::pin(async move {
                let author = ctx.loader.load(p.author).await;
                let _ = direct::object(d_author, &author, ctx.out());
            })
        })
        .leak();
    let d_comment = direct::Sel::new()
        .sync("id", |c: &Comment, o| int(c.id, o))
        .r#async("author", move |c: &Comment, ctx| {
            Box::pin(async move {
                let author = ctx.loader.load(c.author).await;
                let _ = direct::object(d_author, &author, ctx.out());
            })
        })
        .leak();
    let d_root = direct::Sel::new()
        .r#async("posts", move |r: &TwoRoot, ctx| Box::pin(direct::list_async(d_post, r.posts, ctx)))
        .r#async("comments", move |r: &TwoRoot, ctx| Box::pin(direct::list_async(d_comment, r.comments, ctx)))
        .leak();

    let mut cases = vec![tree_case("tree-sync", root, t_root), direct_case(root, d_root)];
    cases.extend(gather::load_two(root));
    cases
}
