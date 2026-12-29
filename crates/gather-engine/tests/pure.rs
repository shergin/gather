//! Plans with only pure fields: the writer runs alone.

mod common;

use std::task::Poll;

use common::*;
use gather_engine::*;

struct Post {
    id: i64,
    title: &'static str,
}

struct User {
    id: i64,
    name: &'static str,
    best: Option<Post>,
    posts: Vec<Post>,
}

fn post(id: i64, title: &'static str) -> Post {
    Post { id, title }
}

fn user() -> User {
    User { id: 7, name: "Ann", best: Some(post(1, "one")), posts: vec![post(1, "one"), post(2, "two")] }
}

fn post_position(schema: &mut Schema) -> Pos {
    let at = schema.position::<Post>();
    schema.pure(at, "id", Ty::INT.non_null(), leaf(|p: &Post, s| s.int(p.id)));
    schema.pure(at, "title", Ty::STRING, leaf(|p: &Post, s| s.str(p.title)));
    at
}

/// Runs the plan with one poll and checks that no frame was opened.
#[track_caller]
fn check_written(schema: Schema, at: Pos, root: &User, expected: &str) {
    let (ready, frames) = (schema.finish(), Frames::default());
    let Poll::Ready(response) = Stepped::new(ready.execute(at, root, Request::default().observer(&frames))).poll() else {
        panic!("a pure plan is ready on its first poll");
    };
    check(&response, expected, &[]);
    assert_eq!(frames.total(), 0);
}

#[test]
fn a_flat_object_is_written_in_place() {
    let mut schema = Schema::new();
    let at = schema.position::<User>();
    schema.pure(at, "id", Ty::INT, leaf(|u: &User, s| s.int(u.id)));
    schema.pure(at, "name", Ty::STRING, leaf(|u: &User, s| s.str(u.name)));
    check_written(schema, at, &user(), r#"{"id":7,"name":"Ann"}"#);
}

#[test]
fn a_nested_object_is_written_in_place() {
    for (best, expected) in [(true, r#"{"best":{"id":1,"title":"one"},"id":7}"#), (false, r#"{"best":null,"id":7}"#)] {
        let mut schema = Schema::new();
        let at = schema.position::<User>();
        let posts = post_position(&mut schema);
        schema.pure(at, "best", Ty::OBJECT, maybe(|u: &User| u.best.as_ref())).child(posts);
        schema.pure(at, "id", Ty::INT, leaf(|u: &User, s| s.int(u.id)));
        let mut root = user();
        root.best = root.best.filter(|_| best);
        check_written(schema, at, &root, expected);
    }
}

#[test]
fn a_nested_list_is_written_in_place() {
    for (posts, expected) in [(2, r#"{"posts":[{"id":1,"title":"one"},{"id":2,"title":"two"}]}"#), (0, r#"{"posts":[]}"#)] {
        let mut schema = Schema::new();
        let at = schema.position::<User>();
        let child = post_position(&mut schema);
        schema.pure(at, "posts", Ty::OBJECT.list(), list(|u: &User| &u.posts[..])).child(child);
        let mut root = user();
        root.posts.truncate(posts);
        check_written(schema, at, &root, expected);
    }
}

#[test]
fn objects_returned_by_value_are_written_in_place() {
    let mut schema = Schema::new();
    let at = schema.position::<User>();
    let child = post_position(&mut schema);
    schema.pure(at, "one", Ty::OBJECT, pure_fn(|u: &User, _, out| owned(out, post(u.id, "made")))).child(child);
    schema.pure(at, "many", Ty::OBJECT.list(), pure_fn(|u: &User, _, out| all_owned(out, vec![post(u.id, "a"), post(8, "b")]))).child(child);
    check_written(schema, at, &user(), r#"{"one":{"id":7,"title":"made"},"many":[{"id":7,"title":"a"},{"id":8,"title":"b"}]}"#);
}

#[test]
fn an_object_without_fields_is_an_empty_object() {
    let mut schema = Schema::new();
    let (at, child) = (schema.position::<User>(), schema.position::<Post>());
    schema.pure(at, "posts", Ty::OBJECT.list(), list(|u: &User| &u.posts[..])).child(child);
    check_written(schema, at, &user(), r#"{"posts":[{},{}]}"#);

    let mut schema = Schema::new();
    let at = schema.position::<User>();
    check_written(schema, at, &user(), "{}");
}

#[test]
fn leaves_are_encoded_as_json() {
    let mut schema = Schema::new();
    let at = schema.position::<User>();
    schema.pure(at, "text", Ty::STRING, leaf(|_: &User, s| s.str("a\"\\\n\r\t\u{1}\u{1f}é😀")));
    schema.pure(at, "min", Ty::SCALAR, leaf(|_: &User, s| s.int(i64::MIN)));
    schema.pure(at, "zero", Ty::INT, leaf(|_: &User, s| s.int(0)));
    schema.pure(at, "half", Ty::FLOAT, leaf(|_: &User, s| s.float(-0.5)));
    schema.pure(at, "yes", Ty::BOOLEAN, leaf(|_: &User, s| s.bool(true)));
    schema.pure(at, "raw", Ty::SCALAR, leaf(|_: &User, s| s.json(r#"{"k":[null]}"#)));
    let expected = concat!(
        r#"{"text":"a\"\\\n\r\t\u0001\u001fé😀","min":-9223372036854775808,"zero":0,"#,
        r#""half":-0.5,"yes":true,"raw":{"k":[null]}}"#
    );
    check_written(schema, at, &user(), expected);
}

#[test]
fn a_pure_field_reads_its_arguments_and_the_context() {
    struct Times(i64);
    struct Greeting(&'static str);
    let mut schema = Schema::new();
    let at = schema.position::<User>();
    schema.pure(at, "x", Ty::INT, pure_fn(|u: &User, cx, out| out.leaf(|s| s.int(u.id * cx.args::<Times>().0)))).args(Times(3));
    schema.pure(at, "hi", Ty::STRING, pure_fn(|_: &User, cx, out| out.leaf(|s| s.str(cx.context::<Greeting>().0))));
    schema.pure(at, "key", Ty::STRING, pure_fn(|_: &User, cx, out| out.leaf(|s| s.str(cx.key()))));
    let context = Context::new().with(Greeting("hello"));
    let response = schema.finish().run_with(at, &user(), Request::new(&context));
    check(&response, r#"{"x":21,"hi":"hello","key":"key"}"#, &[]);
}
