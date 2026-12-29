//! Compares `gather` with depth-first baselines: a hand-written control (`direct-depth`) and
//! two executors that build a value tree (`tree-sync`, `tree-boxed`). The plans of `gather`
//! are in `gather.rs`; the scenarios for what its store and driver do, with their baselines,
//! are in `driver_scenarios.rs`.
//!
//! `cargo bench -p gather-benches --bench exec [-- <scenario>]` prints one TSV row per
//! scenario, size and executor: allocator calls, bytes, output size, then every timing
//! sample in nanoseconds per operation. `SAMPLES` and `SAMPLE_MS` set the effort.
//! Run one scenario per process for numbers to keep: the heap left behind by a 10,000-row
//! case can shift the small cases that follow it.
//!
//! `PROFILE_EXECUTOR=<name> [PROFILE_N=1] [PROFILE_SECS=10] … -- <scenario>` instead runs
//! that one case in a loop, untimed, after printing the process id for a profiler to attach.
//!
//! `COUNT_EXECUTOR=<name> COUNT_ITERS=<iterations> [COUNT_N=1] … -- <scenario>` instead runs
//! that one case once, checked, and then exactly `COUNT_ITERS` times, for `icount.sh` to count
//! instructions from outside. With `COUNT_ITERS=0` it does only the setup and the checked run.

mod alloc;
#[cfg(feature = "attribution")]
mod attribution;
mod clock;
mod data;
mod direct;
mod driver_scenarios;
mod flow;
mod gather;
mod loader;
mod tree;

use std::hint::black_box;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use data::*;
use flow::{Bubble, Flow};
use gather_engine::json::{write_int, write_json_str};
use tree::{Value, owned, stored};

#[global_allocator]
static ALLOC: alloc::Counting = alloc::Counting;

/// The same for every executor. Makes no system call per suspension, which would add the same
/// constant to all of them and hide differences.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    // `(resolvers only)` suspends once per object, one after another.
    for _ in 0..1_000_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("stuck: nothing in this benchmark waits on the outside world");
}

pub(crate) struct Case {
    executor: &'static str,
    /// Returns the response body, or nothing for `(resolvers only)`.
    run: Box<dyn Fn() -> Vec<u8>>,
}

pub(crate) fn case(executor: &'static str, run: impl Fn() -> Vec<u8> + 'static) -> Case {
    Case { executor, run: Box::new(run) }
}

fn tree_case<R: Copy + Sync + 'static>(executor: &'static str, root: R, sel: &'static tree::Sel<R>) -> Case {
    match executor {
        "tree-boxed" => case(executor, move || {
            let (loader, root) = (loader::Loader::default(), black_box(root));
            tree::finish(block_on(loader::drive(&loader, tree::boxed::object(sel, &root, &loader))))
        }),
        _ => case(executor, move || {
            let (loader, root) = (loader::Loader::default(), black_box(root));
            tree::finish(block_on(loader::drive(&loader, tree::sync::object_async(sel, &root, &loader))))
        }),
    }
}

/// `tree-sync` on an operation with no async field: no executor future at all.
fn tree_pure_case(root: Root, sel: &'static tree::Sel<Root>) -> Case {
    case("tree-sync", move || tree::finish(tree::sync::object(sel, &black_box(root))))
}

fn direct_case<R: Copy + Sync + 'static>(root: R, sel: &'static direct::Sel<R>) -> Case {
    case("direct-depth", move || {
        let (ctx, root) = (direct::Ctx::new(), black_box(root));
        block_on(loader::drive(&ctx.loader, direct::object_async(sel, &root, &ctx)));
        ctx.finish()
    })
}

fn direct_pure_case(root: Root, sel: &'static direct::Sel<Root>) -> Case {
    case("direct-depth", move || {
        let mut out = Vec::with_capacity(256);
        direct::object(sel, &black_box(root), &mut out).unwrap();
        out
    })
}

fn resolver_only<F: Future<Output = ()>>(run: impl Fn() -> F + 'static) -> Case {
    case("(resolvers only)", move || {
        block_on(run());
        Vec::new()
    })
}

fn int(v: i64, out: &mut Vec<u8>) -> Flow {
    write_int(out, v);
    Ok(())
}
fn text(s: &str, out: &mut Vec<u8>) -> Flow {
    write_json_str(out, s);
    Ok(())
}

// ---- flat, async-leaf -------------------------------------------------------------------

fn tree_item() -> tree::Sel<Item> {
    tree::Sel::new()
        .sync("id", |i: &Item| Value::Int(i.id))
        .sync("a", |i: &Item| Value::Int(i.a))
        .sync("b", |i: &Item| Value::Int(i.b))
        .sync("c", |i: &Item| Value::Int(i.c))
        .sync("name", |i: &Item| stored(&i.name))
        .sync("title", |i: &Item| stored(&i.title))
}

fn direct_item() -> direct::Sel<Item> {
    direct::Sel::new()
        .sync("id", |i: &Item, o| int(i.id, o))
        .sync("a", |i: &Item, o| int(i.a, o))
        .sync("b", |i: &Item, o| int(i.b, o))
        .sync("c", |i: &Item, o| int(i.c, o))
        .sync("name", |i: &Item, o| text(&i.name, o))
        .sync("title", |i: &Item, o| text(&i.title, o))
}

fn flat(root: Root) -> Vec<Case> {
    let item = tree_item().leak();
    let boxed = tree::Sel::new().r#async("items", move |r: &Root, l| Box::pin(tree::boxed::list(item, r.items, l))).leak();
    let sync = tree::Sel::new().sync("items", move |r: &Root| tree::sync::list(item, r.items)).leak();
    let d_item = direct_item().leak();
    let direct = direct::Sel::new().sync("items", move |r: &Root, o| direct::list(d_item, r.items, o)).leak();

    vec![tree_case("tree-boxed", root, boxed), tree_pure_case(root, sync), direct_pure_case(root, direct)]
}

fn async_leaf(root: Root) -> Vec<Case> {
    let item = tree_item().r#async("score", |i: &Item, _| Box::pin(async move { Value::Int(score(i).await) })).leak();
    let boxed = tree::Sel::new().r#async("items", move |r: &Root, l| Box::pin(tree::boxed::list(item, r.items, l))).leak();
    let sync = tree::Sel::new().r#async("items", move |r: &Root, l| Box::pin(tree::sync::list_async(item, r.items, l))).leak();
    let d_item = direct_item()
        .r#async("score", |i: &Item, ctx| {
            Box::pin(async move {
                let v = score(i).await;
                write_int(ctx.out(), v);
            })
        })
        .leak();
    let direct = direct::Sel::new().r#async("items", move |r: &Root, ctx| Box::pin(direct::list_async(d_item, r.items, ctx))).leak();

    let only = resolver_only(move || async move {
        for i in root.items {
            black_box(score(i).await);
        }
    });
    vec![only, tree_case("tree-boxed", root, boxed), tree_case("tree-sync", root, sync), direct_case(root, direct)]
}

// ---- nested-pure ------------------------------------------------------------------------

fn nested_pure(root: Root) -> Vec<Case> {
    let post = || tree::Sel::new().sync("id", |p: &Post| Value::Int(p.id)).sync("title", |p: &Post| stored(&p.title)).leak();
    let user = || tree::Sel::new().sync("id", |u: &User| Value::Int(u.id)).sync("name", |u: &User| stored(&u.name));
    let post = post();
    let b_user = user().r#async("posts", move |u: &User, l| Box::pin(tree::boxed::list(post, &u.posts, l))).leak();
    let boxed = tree::Sel::new().r#async("users", move |r: &Root, l| Box::pin(tree::boxed::list(b_user, r.users, l))).leak();
    let s_user = user().sync("posts", move |u: &User| tree::sync::list(post, &u.posts)).leak();
    let sync = tree::Sel::new().sync("users", move |r: &Root| tree::sync::list(s_user, r.users)).leak();
    let d_post = direct::Sel::new().sync("id", |p: &Post, o| int(p.id, o)).sync("title", |p: &Post, o| text(&p.title, o)).leak();
    let d_user = direct::Sel::new()
        .sync("id", |u: &User, o| int(u.id, o))
        .sync("name", |u: &User, o| text(&u.name, o))
        .sync("posts", move |u: &User, o| direct::list(d_post, &u.posts, o))
        .leak();
    let direct = direct::Sel::new().sync("users", move |r: &Root, o| direct::list(d_user, r.users, o)).leak();

    vec![tree_case("tree-boxed", root, boxed), tree_pure_case(root, sync), direct_pure_case(root, direct)]
}

// ---- async-list, async-list-yield -------------------------------------------------------

macro_rules! async_list {
    ($name:ident, $posts:path) => {
        fn $name(root: Root) -> Vec<Case> {
            // The posts belong to the field's future, so a tree must copy their titles.
            let post = tree::Sel::new().sync("id", |p: &Post| Value::Int(p.id)).sync("title", |p: &Post| owned(&p.title)).leak();
            let user = || tree::Sel::new().sync("id", |u: &User| Value::Int(u.id)).sync("name", |u: &User| stored(&u.name));
            let b_user = user()
                .r#async("posts", move |u: &User, l| Box::pin(async move { tree::boxed::list(post, &$posts(u).await, l).await }))
                .leak();
            let boxed = tree::Sel::new().r#async("users", move |r: &Root, l| Box::pin(tree::boxed::list(b_user, r.users, l))).leak();
            let s_user = user()
                .r#async("posts", move |u: &User, _| Box::pin(async move { tree::sync::list(post, &$posts(u).await) }))
                .leak();
            let sync = tree::Sel::new().r#async("users", move |r: &Root, l| Box::pin(tree::sync::list_async(s_user, r.users, l))).leak();
            let d_post = direct::Sel::new().sync("id", |p: &Post, o| int(p.id, o)).sync("title", |p: &Post, o| text(&p.title, o)).leak();
            let d_user = direct::Sel::new()
                .sync("id", |u: &User, o| int(u.id, o))
                .sync("name", |u: &User, o| text(&u.name, o))
                .r#async("posts", move |u: &User, ctx| {
                    Box::pin(async move {
                        let posts = $posts(u).await;
                        let _ = direct::list(d_post, &posts, ctx.out());
                    })
                })
                .leak();
            let direct = direct::Sel::new().r#async("users", move |r: &Root, ctx| Box::pin(direct::list_async(d_user, r.users, ctx))).leak();

            let only = resolver_only(move || async move {
                for u in root.users {
                    black_box($posts(u).await);
                }
            });
            vec![
                only,
                tree_case("tree-boxed", root, boxed),
                tree_case("tree-sync", root, sync),
                direct_case(root, direct),
            ]
        }
    };
}
async_list!(async_list, posts_of);
async_list!(async_list_yield, posts_of_slow);

// ---- load -------------------------------------------------------------------------------

fn load(root: Root) -> Vec<Case> {
    let t_author = tree::Sel::new().sync("id", |a: &Author| Value::Int(a.id)).sync("name", |a: &Author| owned(&a.name)).leak();
    let post = || tree::Sel::new().sync("id", |p: &Post| Value::Int(p.id)).sync("title", |p: &Post| stored(&p.title));
    let b_post = post()
        .r#async("author", move |p: &Post, l| Box::pin(async move { tree::boxed::object(t_author, &l.load(p.author).await, l).await }))
        .leak();
    let boxed = tree::Sel::new().r#async("posts", move |r: &Root, l| Box::pin(tree::boxed::list(b_post, r.posts, l))).leak();
    let s_post = post()
        .r#async("author", move |p: &Post, l| Box::pin(async move { tree::sync::object(t_author, &l.load(p.author).await) }))
        .leak();
    let sync = tree::Sel::new().r#async("posts", move |r: &Root, l| Box::pin(tree::sync::list_async(s_post, r.posts, l))).leak();
    let d_author = direct::Sel::new().sync("id", |a: &Author, o| int(a.id, o)).sync("name", |a: &Author, o| text(&a.name, o)).leak();
    let d_post = direct::Sel::new()
        .sync("id", |p: &Post, o| int(p.id, o))
        .sync("title", |p: &Post, o| text(&p.title, o))
        .r#async("author", move |p: &Post, ctx| {
            Box::pin(async move {
                let author = ctx.loader.load(p.author).await;
                let _ = direct::object(d_author, &author, ctx.out());
            })
        })
        .leak();
    let direct = direct::Sel::new().r#async("posts", move |r: &Root, ctx| Box::pin(direct::list_async(d_post, r.posts, ctx))).leak();

    let keys: &'static [i64] = root.posts.iter().map(|p| p.author).collect::<Vec<_>>().leak();
    let only = resolver_only(move || async move {
        black_box(authors_by_id(keys).await);
    });
    vec![only, tree_case("tree-boxed", root, boxed), tree_case("tree-sync", root, sync), direct_case(root, direct)]
}

// ---- deep-single ------------------------------------------------------------------------

fn deep_pure(root: Root) -> Vec<Case> {
    fn next(l: &Link) -> &Link {
        l.next.as_ref().unwrap()
    }
    let t_link = || tree::Sel::new().sync("id", |l: &Link| Value::Int(l.id)).sync("size", |l: &Link| Value::Int(l.size)).sync("name", |l: &Link| stored(&l.name));
    let d_link = || direct::Sel::new().sync("id", |l: &Link, o| int(l.id, o)).sync("size", |l: &Link, o| int(l.size, o)).sync("name", |l: &Link, o| text(&l.name, o));
    let (mut b, mut s, mut d) = (t_link().leak(), t_link().leak(), d_link().leak());
    for _ in 1..DEPTH {
        let (b1, s1, d1) = (b, s, d);
        b = t_link().r#async("next", move |l: &Link, x| Box::pin(tree::boxed::object(b1, next(l), x))).leak();
        s = t_link().sync("next", move |l: &Link| tree::sync::object(s1, next(l))).leak();
        d = d_link().sync("next", move |l: &Link, o| direct::object(d1, next(l), o)).leak();
    }
    let boxed = tree::Sel::new().r#async("chain", move |r: &Root, x| Box::pin(tree::boxed::object(b, r.chain, x))).leak();
    let sync = tree::Sel::new().sync("chain", move |r: &Root| tree::sync::object(s, r.chain)).leak();
    let direct = direct::Sel::new().sync("chain", move |r: &Root, o| direct::object(d, r.chain, o)).leak();

    vec![tree_case("tree-boxed", root, boxed), tree_pure_case(root, sync), direct_pure_case(root, direct)]
}

/// The same chain with an async resolver per level: 12 frames of one row each.
fn deep_async(root: Root) -> Vec<Case> {
    let t_node = || tree::Sel::new().sync("id", |n: &Node| Value::Int(n.id)).sync("size", |n: &Node| Value::Int(n.size)).sync("name", |n: &Node| owned(&n.name));
    let d_node = || direct::Sel::new().sync("id", |n: &Node, o| int(n.id, o)).sync("size", |n: &Node, o| int(n.size, o)).sync("name", |n: &Node, o| text(&n.name, o));
    let (mut b, mut s, mut d) = (t_node().leak(), t_node().leak(), d_node().leak());
    for level in 1..DEPTH {
        let (b1, s1, d1) = (b, s, d);
        b = t_node().r#async("next", move |n: &Node, x| Box::pin(async move { tree::boxed::object(b1, &node_by_id(n.id + 1).await, x).await })).leak();
        // The innermost selection is pure, so the executors that can tell use no future for it.
        s = t_node()
            .r#async("next", move |n: &Node, x| {
                Box::pin(async move {
                    let node = node_by_id(n.id + 1).await;
                    if level == 1 { tree::sync::object(s1, &node) } else { tree::sync::object_async(s1, &node, x).await }
                })
            })
            .leak();
        d = d_node()
            .r#async("next", move |n: &Node, ctx| {
                Box::pin(async move {
                    let node = node_by_id(n.id + 1).await;
                    if level == 1 {
                        let _ = direct::object(d1, &node, ctx.out());
                    } else {
                        direct::object_async(d1, &node, ctx).await;
                    }
                })
            })
            .leak();
    }
    let boxed = tree::Sel::new().r#async("chain", move |_: &Root, x| Box::pin(async move { tree::boxed::object(b, &node_by_id(1).await, x).await })).leak();
    let sync = tree::Sel::new().r#async("chain", move |_: &Root, x| Box::pin(async move { tree::sync::object_async(s, &node_by_id(1).await, x).await })).leak();
    let direct = direct::Sel::new().r#async("chain", move |_: &Root, ctx| Box::pin(async move { direct::object_async(d, &node_by_id(1).await, ctx).await })).leak();

    let only = resolver_only(|| async {
        for id in 1..=DEPTH as i64 {
            black_box(node_by_id(id).await);
        }
    });
    vec![only, tree_case("tree-boxed", root, boxed), tree_case("tree-sync", root, sync), direct_case(root, direct)]
}

// ---- splicing check ---------------------------------------------------------------------

/// Exercises `direct`'s nested holes, which no timed scenario reaches: an async object that
/// suspends, holding async leaves that suspend, plus an item nulled by a violation.
fn check_nested_holes() {
    use direct::{Ctx, Sel, list_async, object_async};
    async fn slow_id(i: &Item, ctx: &Ctx) {
        YieldOnce::default().await;
        write_int(ctx.out(), i.id);
    }
    let inner = Sel::new()
        .sync("a", |i: &Item, o| int(i.a, o))
        .r#async("x", |i: &Item, ctx| Box::pin(slow_id(i, ctx)))
        .r#async("y", |i: &Item, ctx| Box::pin(slow_id(i, ctx)))
        .leak();
    let outer = Sel::new()
        .r#async("in", move |i: &Item, ctx| Box::pin(async move { YieldOnce::default().await; object_async(inner, i, ctx).await }))
        .sync("id", |i: &Item, o| int(i.id, o))
        .sync("ok", |i: &Item, o| if i.id == 1 { Err(Bubble) } else { text("yes", o) })
        .leak();
    let ctx = Ctx::new();
    block_on(list_async(outer, build(3).items, &ctx));
    let text = String::from_utf8(ctx.finish()).unwrap();
    assert_eq!(text, r#"[{"in":{"a":0,"x":0,"y":0},"id":0,"ok":"yes"},null,{"in":{"a":14,"x":2,"y":2},"id":2,"ok":"yes"}]"#);
}

// ---- Harness ----------------------------------------------------------------------------

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn time(run: &dyn Fn() -> Vec<u8>, iterations: u64) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(run());
    }
    start.elapsed().as_nanos() as f64 / iterations as f64
}

/// The one case that a single-executor mode asks for.
fn select(scenario: Option<&str>, n: usize, executor: &str) -> Result<Case, String> {
    let scenario = scenario.ok_or("this mode needs a scenario argument")?;
    let Some(&(_, make, sizes)) = SCENARIOS.iter().find(|s| s.0 == scenario) else {
        return Err(format!("no scenario {scenario}"));
    };
    // The deep scenarios ignore the number of rows, so another one would mislabel the result.
    if sizes == [1] && n != 1 {
        return Err(format!("{scenario} runs only at n=1, not n={n}"));
    }
    let mut cases = make(n);
    match cases.iter().position(|c| c.executor == executor) {
        Some(i) => Ok(cases.swap_remove(i)),
        None => {
            let names: Vec<_> = cases.iter().map(|c| c.executor).collect();
            Err(format!("{scenario} has no executor {executor}, only {names:?}"))
        }
    }
}

/// Runs one case a fixed number of times, so that a count taken from outside, less that of a
/// run with no iterations, is the cost of the iterations alone.
fn count(executor: &str, scenario: Option<&str>) -> Result<(), String> {
    // Unlike `env`, rejects a typo: a silent default would give a wrong count per operation.
    let number = |name: &str, default: Option<u64>| match std::env::var(name) {
        Ok(v) => v.parse().map_err(|_| format!("{name}={v} is not a number")),
        Err(_) => default.ok_or(format!("count mode needs {name}")),
    };
    let (n, iterations) = (number("COUNT_N", Some(1))?, number("COUNT_ITERS", None)?);
    let case = select(scenario, n as usize, executor)?;
    // Names in parentheses are floors that produce no response.
    if (case.run)().is_empty() && !executor.starts_with('(') {
        return Err(format!("{executor} produced no output"));
    }
    for _ in 0..iterations {
        drop(black_box((case.run)()));
    }
    eprintln!("counted {executor} {} n={n} iterations={iterations}", scenario.unwrap_or_default());
    Ok(())
}

/// Runs one case in a loop so that a profiler can attach to the printed process id.
fn profile(executor: &str, filter: Option<&str>) {
    let (n, secs) = (env("PROFILE_N", 1) as usize, env("PROFILE_SECS", 10));
    let case = select(filter, n, executor).unwrap_or_else(|e| panic!("{e}"));
    let scenario = filter.unwrap_or_default();
    eprintln!("profiling {scenario} n={n} {executor} for {secs} s, allocator {}, pid {}", alloc::NAME, std::process::id());
    let (start, limit) = (Instant::now(), Duration::from_secs(secs));
    // Look at the clock about once a millisecond, so that it does not show in the profile.
    let mut iterations = 1;
    while start.elapsed() < limit {
        if time(&case.run, iterations) * (iterations as f64) < 1e6 {
            iterations *= 2;
        }
    }
}

/// The case that every other one must agree with: the first real executor. Names in
/// parentheses are floors that produce no response.
fn reference(cases: &[Case]) -> Option<&Case> {
    cases.iter().find(|c| !c.executor.starts_with('('))
}

/// A name, the cases for a given number of rows, and the sizes to run.
type Scenario = (&'static str, fn(usize) -> Vec<Case>, &'static [usize]);

const SIZES: &[usize] = &[1, 10, 100, 1000, 10_000];

/// The baselines' cases followed by `gather`'s, on one data set.
fn both(baselines: fn(Root) -> Vec<Case>, gather: fn(Root) -> Vec<Case>, n: usize) -> Vec<Case> {
    let root = build(n);
    let mut cases = baselines(root);
    cases.extend(gather(root));
    cases
}

const SCENARIOS: &[Scenario] = &[
    ("flat", |n| both(flat, gather::flat, n), SIZES),
    ("nested-pure", |n| both(nested_pure, gather::nested_pure, n), SIZES),
    ("async-leaf", |n| both(async_leaf, gather::async_leaf, n), SIZES),
    ("async-list", |n| both(async_list, gather::async_list, n), SIZES),
    ("async-list-yield", |n| both(async_list_yield, gather::async_list_yield, n), SIZES),
    ("load", |n| both(load, gather::load, n), SIZES),
    ("deep-single-pure", |n| both(deep_pure, gather::deep_pure, n), &[1]),
    ("deep-single-async", |n| both(deep_async, gather::deep_async, n), &[1]),
    ("staggered", driver_scenarios::staggered, SIZES),
    // The depth-first control polls every unfinished row at every step: quadratic.
    ("staggered-each", driver_scenarios::staggered_each, &[1, 10, 100, 1000]),
    ("mixed", driver_scenarios::mixed, SIZES),
    ("load-two", driver_scenarios::load_two, SIZES),
];

fn main() {
    check_nested_holes();
    let filter = std::env::args().skip(1).find(|a| !a.starts_with("--"));
    if let Ok(executor) = std::env::var("PROFILE_EXECUTOR") {
        return profile(&executor, filter.as_deref());
    }
    if let Ok(executor) = std::env::var("COUNT_EXECUTOR") {
        if let Err(e) = count(&executor, filter.as_deref()) {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
        return;
    }
    #[cfg(feature = "attribution")]
    if let Ok(executor) = std::env::var("ATTRIBUTE_EXECUTOR") {
        return attribution::attribute(&executor, filter.as_deref());
    }
    if let Some(f) = &filter {
        assert!(SCENARIOS.iter().any(|s| s.0 == f), "no scenario {f}");
    }
    let (samples, sample_ns) = (env("SAMPLES", 15), env("SAMPLE_MS", 30) as f64 * 1e6);
    eprintln!("allocator: {}; {samples} samples of about {} ms", alloc::NAME, sample_ns / 1e6);

    println!("scenario\tn\texecutor\tallocs\tbytes\toutput\tsamples_ns");
    for &(name, make, sizes) in SCENARIOS {
        if filter.as_ref().is_some_and(|f| name != f) {
            continue;
        }
        for &n in sizes {
            let cases = make(n);
            let Some(reference) = reference(&cases) else { continue };
            let expected = (reference.run)();
            for case in cases.iter().filter(|c| !c.executor.starts_with('(')) {
                assert!((case.run)() == expected, "{name} n={n}: {} differs from {}", case.executor, reference.executor);
            }
            // Warm up and pick an iteration count per case.
            let iterations: Vec<u64> = cases
                .iter()
                .map(|case| {
                    let mut iterations = 1;
                    loop {
                        let ns = time(&case.run, iterations) * iterations as f64;
                        if ns >= sample_ns / 2.0 {
                            break ((iterations as f64 * sample_ns / ns) as u64).max(1);
                        }
                        iterations *= 2;
                    }
                })
                .collect();
            // Round robin with a rotating start, so that drift in clock speed or background
            // load falls on all executors alike.
            let mut times = vec![Vec::new(); cases.len()];
            for round in 0..samples as usize {
                for k in 0..cases.len() {
                    let i = (round + k) % cases.len();
                    times[i].push(time(&cases[i].run, iterations[i]));
                }
            }
            for (case, times) in cases.iter().zip(times) {
                let (calls, bytes) = alloc::count(|| drop(black_box((case.run)())));
                let times: Vec<String> = times.iter().map(|t| format!("{t:.1}")).collect();
                println!("{name}\t{n}\t{}\t{calls}\t{bytes}\t{}\t{}", case.executor, expected.len(), times.join(" "));
            }
            eprintln!("{name} n={n} done");
        }
    }
}
