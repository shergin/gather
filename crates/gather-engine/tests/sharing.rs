//! Children shared by several rows, and several parents that feed one position.

mod common;

use common::*;
use gather_engine::*;

struct User {
    id: i64,
}

struct Post {
    owner: i64,
}

struct Root {
    posts: Vec<Post>,
    photo: Post,
}

fn root() -> Root {
    Root { posts: [7, 8, 7].map(|owner| Post { owner }).into(), photo: Post { owner: 9 } }
}

fn logged_id(log: &Log) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect_leaf(move |u: &User, s| {
        log.push(u.id);
        s.int(u.id)
    })
}

#[test]
fn rows_that_refer_to_one_filed_child_share_its_effect() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|r: &Root| &r.posts[..])).child(post);
    let owner = effect(|frame, _| {
        let mut filed: Vec<(i64, RowId)> = Vec::new();
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Post>().owner;
            let child = match filed.iter().find(|(known, _)| *known == id) {
                Some((_, child)) => *child,
                None => {
                    let user = frame.scope().keep(User { id });
                    let child = frame.file(user).expect("the field has one position");
                    filed.push((id, child));
                    child
                }
            };
            let _ = frame.at(row).one(child);
        }
    });
    schema.effect(post, "owner", Ty::OBJECT, owner.on::<Post>().yields::<User>()).child(user);
    schema.effect(user, "id", Ty::INT, logged_id(&log));
    let (response, frames) = schema.finish().run_observed(query, &root());
    check(&response, r#"{"posts":[{"owner":{"id":7}},{"owner":{"id":8}},{"owner":{"id":7}}]}"#, &[]);
    assert_eq!(log.get(), [7, 8]);
    assert_eq!(frames.at(user), [2]);
}

/// Both parents are ready at once, or one of them yields to the executor first: the frame
/// waits for whatever can still run.
#[test]
fn two_parent_positions_feed_one_frame() {
    for yields in [0, 1, 4] {
        let log = Log::default();
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let (post, photo, user) = (schema.position::<Post>(), schema.position::<Post>(), schema.position::<User>());
        schema.pure(query, "posts", Ty::OBJECT.list(), list(|r: &Root| &r.posts[..])).child(post);
        schema.pure(query, "photo", Ty::OBJECT, object(|r: &Root| &r.photo)).child(photo);
        for (at, yields) in [(post, 0), (photo, yields)] {
            let owner = effect(move |frame, _| {
                frame.each(
                    move |row| {
                        let id = row.get::<Post>().owner;
                        async move {
                            yield_times(yields).await;
                            User { id }
                        }
                    },
                    |frame, row, user| {
                        let user = frame.scope().keep(user);
                        let _ = frame.at(row).one(user);
                    },
                );
            });
            schema.effect(at, "owner", Ty::OBJECT, owner).child(user);
        }
        schema.effect(user, "id", Ty::INT, logged_id(&log));
        let (response, frames) = schema.finish().run_observed(query, &root());
        let expected = r#"{"posts":[{"owner":{"id":7}},{"owner":{"id":8}},{"owner":{"id":7}}],"photo":{"owner":{"id":9}}}"#;
        check(&response, expected, &[]);
        assert_eq!(frames.at(user), [4]);
        assert_eq!(log.get(), [7, 8, 7, 9]);
    }
}

// ---- Sharing in lists -------------------------------------------------------------------

struct Tag {
    id: i64,
}

const USER: ObjectId = ObjectId(100);
const TAG: ObjectId = ObjectId(101);
const UNPLANNED: ObjectId = ObjectId(102);

/// Two rows whose lists have an object in common, and one that has it twice.
#[test]
fn lists_that_share_an_item_file_it_once() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|r: &Root| &r.posts[..])).child(post);
    let readers = effect(|frame, _| {
        let shared = frame.scope().keep(User { id: 50 });
        let shared = frame.file(shared).expect("the field has one position");
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Post>().owner;
            let owner = frame.scope().keep(User { id });
            let _ = frame.at(row).list(|items| {
                items.item().one(shared)?;
                items.item().one(owner)?;
                items.item().null()?;
                if row == 2 { items.item().one(shared) } else { Ok(()) }
            });
        }
    });
    schema.effect(post, "readers", Ty::OBJECT.list(), readers.on::<Post>().yields::<User>()).child(user);
    schema.effect(user, "id", Ty::INT, logged_id(&log));
    let (response, frames) = schema.finish().run_observed(query, &root());
    let expected = concat!(
        r#"{"posts":[{"readers":[{"id":50},{"id":7},null]},{"readers":[{"id":50},{"id":8},null]},"#,
        r#"{"readers":[{"id":50},{"id":7},null,{"id":50}]}]}"#
    );
    check(&response, expected, &[]);
    assert_eq!(log.get(), [50, 7, 8, 7]);
    assert_eq!(frames.at(user), [4]);
}

/// The shared object fails below: each place it appears at reports the error with its own path.
#[test]
fn an_error_below_a_shared_item_is_reported_at_every_place() {
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|r: &Root| &r.posts[..])).child(post);
    let readers = effect(|frame, _| {
        let shared = frame.scope().keep(User { id: 50 });
        let shared = frame.file(shared).expect("the field has one position");
        for row in 0..frame.len() {
            let _ = frame.at(row).list(|items| items.item().one(shared));
        }
    });
    schema.effect(post, "readers", Ty::OBJECT.list(), readers).child(user);
    schema.effect(user, "id", Ty::INT.non_null(), effect_leaf(|_: &User, s| s.error("boom")));
    let errors = [0, 1, 2].map(|post| format!(r#"boom @ ["posts",{post},"readers",0,"id"]"#));
    let response = schema.finish().run(query, &root());
    check(&response, r#"{"posts":[{"readers":[null]},{"readers":[null]},{"readers":[null]}]}"#, &errors.each_ref().map(String::as_str));
}

/// Runs `{ posts { v { ... on User { id } ... on Tag { tag } } } }`, where `v` has a child
/// position for each of the two types. The response, the ids of the users and of the tags that
/// the effects below ran for, and the frames of the two positions.
fn run_abstract(ty: Ty, v: impl EffectKernel + 'static) -> (Response, [Vec<i64>; 2], [Vec<usize>; 2]) {
    let (users, tags) = (Log::default(), Log::default());
    let mut schema = Schema::new();
    let (query, post) = (schema.position::<Root>(), schema.position::<Post>());
    let user = schema.plan.position(USER, RowType::of::<User>());
    let tag = schema.plan.position(TAG, RowType::of::<Tag>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|r: &Root| &r.posts[..])).child(post);
    schema.effect(post, "v", ty, v).child(user).child(tag);
    schema.effect(user, "id", Ty::INT, logged_id(&users));
    let log = tags.clone();
    let tag_id = effect_leaf(move |t: &Tag, s| {
        log.push(t.id);
        s.int(t.id)
    });
    schema.effect(tag, "tag", Ty::INT, tag_id);
    let (response, frames) = schema.finish().run_observed(query, &root());
    (response, [users.get(), tags.get()], [frames.at(user), frames.at(tag)])
}

#[test]
fn objects_of_two_types_are_shared_at_an_abstract_field() {
    // As the one object of each row.
    let one = effect(|frame, _| {
        let user = frame.scope().keep(User { id: 1 });
        let tag = frame.scope().keep(Tag { id: 2 });
        let user = frame.file(Object::from(user).of(USER)).expect("the field has a position for users");
        let tag = frame.file(Object::from(tag).of(TAG)).expect("the field has a position for tags");
        for (row, child) in [tag, user, tag].into_iter().enumerate() {
            let _ = frame.at(row).one(child);
        }
    });
    let (response, ran, frames) = run_abstract(Ty::OBJECT, one);
    check(&response, r#"{"posts":[{"v":{"tag":2}},{"v":{"id":1}},{"v":{"tag":2}}]}"#, &[]);
    assert_eq!((ran, frames), ([vec![1], vec![2]], [vec![1], vec![1]]));

    // As items of each row's list, among items that are not shared.
    let items = effect(|frame, _| {
        let user = frame.scope().keep(User { id: 1 });
        let tag = frame.scope().keep(Tag { id: 2 });
        let (user, tag) = (frame.file(Object::from(user).of(USER)).unwrap(), frame.file(Object::from(tag).of(TAG)).unwrap());
        for row in 0..frame.len() {
            let own = frame.scope().keep(Tag { id: 10 + row as i64 });
            let _ = frame.at(row).list(|items| {
                items.item().one(tag)?;
                items.item().one(Object::from(own).of(TAG))?;
                items.item().one(user)
            });
        }
    });
    let (response, ran, frames) = run_abstract(Ty::OBJECT.list(), items);
    let expected = [10, 11, 12].map(|own| format!(r#"{{"v":[{{"tag":2}},{{"tag":{own}}},{{"id":1}}]}}"#)).join(",");
    check(&response, &format!(r#"{{"posts":[{expected}]}}"#), &[]);
    assert_eq!((ran, frames), ([vec![1], vec![2, 10, 11, 12]], [vec![1], vec![4]]));
}

/// An object of a type the field was not planned for is not filed. The kernel decides what that
/// means.
#[test]
fn an_object_of_an_unplanned_type_is_not_filed() {
    let kernel = effect(|frame, _| {
        let tag = frame.scope().keep(Tag { id: 2 });
        assert!(frame.file(Object::from(tag).of(UNPLANNED)).is_none());
        for row in 0..frame.len() {
            let _ = frame.at(row).null();
        }
    });
    let (response, ran, frames) = run_abstract(Ty::OBJECT, kernel);
    check(&response, r#"{"posts":[{"v":null},{"v":null},{"v":null}]}"#, &[]);
    assert_eq!((ran, frames), ([vec![], vec![]], [vec![], vec![]]));
}

/// A row that is filed and that no result refers to is resolved and not written.
#[test]
fn a_filed_object_nobody_refers_to_is_not_written() {
    let kernel = effect(|frame, _| {
        let user = frame.scope().keep(User { id: 1 });
        frame.file(Object::from(user).of(USER));
        for row in 0..frame.len() {
            let _ = frame.at(row).null();
        }
    });
    let (response, ran, _) = run_abstract(Ty::OBJECT, kernel);
    check(&response, r#"{"posts":[{"v":null},{"v":null},{"v":null}]}"#, &[]);
    assert_eq!(ran, [vec![1], vec![]]);
}
