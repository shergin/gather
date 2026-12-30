//! Objects at a field of an abstract type that do not name their object type: their Rust type
//! says it, where exactly one position of the field has rows of that type. Objects that name it
//! are in `yields.rs`, with positions that share a Rust type.

mod common;

use common::*;
use gather_engine::*;

struct User {
    id: i64,
}

struct Post {
    id: i64,
}

/// Of no position here.
struct Photo;

struct Root {
    users: Vec<User>,
    posts: Vec<Post>,
    photos: Vec<Photo>,
}

fn root() -> Root {
    Root { users: vec![User { id: 1 }, User { id: 2 }], posts: vec![Post { id: 7 }, Post { id: 8 }], photos: vec![Photo, Photo] }
}

const USER: ObjectId = ObjectId(100);
const POST: ObjectId = ObjectId(101);
/// Another object type with rows of type `User`.
const ADMIN: ObjectId = ObjectId(102);
const UNPLANNED: ObjectId = ObjectId(103);

/// The positions of a field: one for each Rust type, and then two that share one.
const APART: &[ObjectId] = &[USER, POST];
const SHARED: &[ObjectId] = &[USER, ADMIN, POST];

const SILENT: &str = "the resolver did not say which type of object it returned for field `v`";

type Give = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;

/// A position for `object`, with one field that names it. The field is an effect if `below`.
fn position(schema: &mut Schema, object: ObjectId, below: bool) -> Pos {
    fn add<T: std::any::Any>(schema: &mut Schema, object: ObjectId, key: &str, below: bool, id: fn(&T) -> i64) -> Pos {
        let at = schema.plan.position(object, RowType::of::<T>());
        if below {
            schema.effect(at, key, Ty::INT, effect_leaf(move |row: &T, s| s.int(id(row))));
        } else {
            schema.pure(at, key, Ty::INT, leaf(move |row: &T, s| s.int(id(row))));
        }
        at
    }
    match object {
        USER => add(schema, object, "user", below, |user: &User| user.id),
        ADMIN => add(schema, object, "admin", below, |user: &User| user.id),
        _ => add(schema, object, "post", below, |post: &Post| post.id),
    }
}

/// Runs `{ v { .. } }`, where `v` has a position for each of `types`. It is an effect or pure, and
/// what is below it is stored or not: only a pure field with nothing stored below is written in
/// place. Returns the sizes of the frames of each position too.
fn run(ty: Ty, types: &[ObjectId], give: Give, by_effect: bool, below: bool) -> (Response, Vec<Vec<usize>>) {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let children: Vec<Pos> = types.iter().map(|object| position(&mut schema, *object, below)).collect();
    let v = if by_effect {
        schema.effect(query, "v", ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0))))
    } else {
        schema.pure(query, "v", ty, pure_fn(move |root: &Root, _, out| give(root, out)))
    };
    children.iter().fold(v, |v, child| v.child(*child));
    let (response, frames) = schema.build().run_observed(query, &root());
    (response, children.iter().map(|child| frames.at(*child)).collect())
}

/// The response is the same wherever the objects go.
#[track_caller]
fn check_everywhere(ty: Ty, types: &[ObjectId], give: Give, data: &str, errors: &[&str]) {
    for (by_effect, below) in [(false, false), (false, true), (true, false), (true, true)] {
        let (response, _) = run(ty, types, give, by_effect, below);
        let found: Vec<String> = response.errors.iter().map(|error| format!("{} @ {}", error.message, error.path_json())).collect();
        let how = format!("effect {by_effect}, effect below {below}");
        assert_eq!((std::str::from_utf8(&response.data).unwrap(), found), (data, errors.iter().map(|error| error.to_string()).collect()), "{how}");
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake), "{how}");
    }
}

// ---- Told by the Rust type --------------------------------------------------------------

#[test]
fn one_object_goes_to_the_position_with_rows_of_its_type() {
    let users: [Give; 3] = [
        |root, out| out.one(&root.users[0]),
        |root, out| out.one(Row::of(&root.users[0])),
        |_, out| out.keep(User { id: 1 }, |kept, out| out.one(kept)),
    ];
    let posts: [Give; 3] = [
        |root, out| out.one(&root.posts[0]),
        |root, out| out.one(Row::of(&root.posts[0])),
        |_, out| out.keep(Post { id: 7 }, |kept, out| out.one(kept)),
    ];
    // The order of the positions does not matter.
    for types in [APART, &[POST, USER]] {
        for ty in [Ty::OBJECT, Ty::OBJECT.non_null()] {
            users.into_iter().for_each(|give| check_everywhere(ty, types, give, r#"{"v":{"user":1}}"#, &[]));
            posts.into_iter().for_each(|give| check_everywhere(ty, types, give, r#"{"v":{"post":7}}"#, &[]));
        }
    }
}

#[test]
fn each_item_of_a_list_goes_where_its_type_says() {
    let one_by_one: Give = |root, out| {
        out.list(|items| {
            items.item().one(&root.posts[1])?;
            items.item().one(&root.users[0])?;
            items.item().null()?;
            items.item().keep(Post { id: 9 }, |kept, out| out.one(kept))?;
            items.item().one(&root.users[1])
        })
    };
    let data = r#"{"v":[{"post":8},{"user":1},null,{"post":9},{"user":2}]}"#;
    check_everywhere(Ty::OBJECT.list(), APART, one_by_one, data, &[]);
    // A list of objects of one type, and lists in a list.
    check_everywhere(Ty::OBJECT.list(), APART, |root, out| all(out, &root.posts), r#"{"v":[{"post":7},{"post":8}]}"#, &[]);
    let nested: Give = |root, out| {
        out.list(|items| {
            items.item().list(|inner| inner.extend(&root.users))?;
            items.item().list(|inner| inner.item().one(&root.posts[0]))
        })
    };
    check_everywhere(Ty::OBJECT.list().list(), APART, nested, r#"{"v":[[{"user":1},{"user":2}],[{"post":7}]]}"#, &[]);
}

#[test]
fn objects_given_together_go_where_their_type_says() {
    let lent: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.posts)?;
            items.extend(&root.users)
        })
    };
    let data = r#"{"v":[{"post":7},{"post":8},{"user":1},{"user":2}]}"#;
    for ty in [Ty::OBJECT.list(), Ty::OBJECT.non_null().list()] {
        check_everywhere(ty, APART, lent, data, &[]);
    }
    let kept: Give = |_, out| out.keep(vec![Post { id: 5 }, Post { id: 6 }], |kept, out| out.list(|items| items.extend(kept)));
    check_everywhere(Ty::OBJECT.list(), APART, kept, r#"{"v":[{"post":5},{"post":6}]}"#, &[]);
    // The objects of a type are one frame, though an item came between them.
    let broken: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.users[..1])?;
            items.extend(&root.posts)?;
            items.extend(&root.users[1..])
        })
    };
    for by_effect in [false, true] {
        let (response, frames) = run(Ty::OBJECT.list(), APART, broken, by_effect, true);
        check(&response, r#"{"v":[{"user":1},{"post":7},{"post":8},{"user":2}]}"#, &[]);
        assert_eq!(frames, [[2], [2]]);
    }
}

// ---- Not told by it ---------------------------------------------------------------------

/// Two positions have rows of type `User`, and one of type `Post`.
#[test]
fn a_type_that_two_positions_share_does_not_say_which() {
    let silent = &format!(r#"{SILENT} @ ["v"]"#)[..];
    check_everywhere(Ty::OBJECT, SHARED, |root, out| out.one(&root.users[0]), r#"{"v":null}"#, &[silent]);
    check_everywhere(Ty::OBJECT.non_null(), SHARED, |root, out| out.one(&root.users[0]), "null", &[silent]);
    check_everywhere(Ty::OBJECT, SHARED, |root, out| out.one(&root.posts[0]), r#"{"v":{"post":7}}"#, &[]);

    let one_by_one: Give = |root, out| {
        out.list(|items| {
            items.item().one(&root.users[0])?;
            items.item().one(&root.posts[0])
        })
    };
    let together: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.users[..1])?;
            items.extend(&root.posts[..1])
        })
    };
    let first = &format!(r#"{SILENT} @ ["v",0]"#)[..];
    for give in [one_by_one, together] {
        check_everywhere(Ty::OBJECT.list(), SHARED, give, r#"{"v":[null,{"post":7}]}"#, &[first]);
        check_everywhere(Ty::OBJECT.non_null().list(), SHARED, give, r#"{"v":null}"#, &[first]);
    }
}

#[test]
fn a_type_that_no_position_has_is_an_error() {
    let silent = &format!(r#"{SILENT} @ ["v"]"#)[..];
    check_everywhere(Ty::OBJECT, APART, |root, out| out.one(&root.photos[0]), r#"{"v":null}"#, &[silent]);
    check_everywhere(Ty::OBJECT, APART, |_, out| out.keep(Photo, |kept, out| out.one(kept)), r#"{"v":null}"#, &[silent]);
    let together: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.users[..1])?;
            items.extend(&root.photos)
        })
    };
    let errors = [1, 2].map(|index| format!(r#"{SILENT} @ ["v",{index}]"#));
    check_everywhere(Ty::OBJECT.list(), APART, together, r#"{"v":[{"user":1},null,null]}"#, &errors.each_ref().map(String::as_str));
    // None of them is given, so nothing is asked of their type.
    check_everywhere(Ty::OBJECT.list(), APART, |root, out| out.list(|items| items.extend(&root.photos[..0])), r#"{"v":[]}"#, &[]);
}

// ---- Named all the same -----------------------------------------------------------------

#[test]
fn an_object_that_names_its_type_goes_by_the_name() {
    let list: Give = |root, out| {
        out.list(|items| {
            items.item().one(Object::from(&root.users[0]).of(ADMIN))?;
            items.item().one(Object::from(&root.users[0]).of(USER))?;
            items.item().one(Object::from(&root.posts[0]).of(POST))
        })
    };
    check_everywhere(Ty::OBJECT.list(), SHARED, list, r#"{"v":[{"admin":1},{"user":1},{"post":7}]}"#, &[]);
    // Its Rust type would have said where it goes.
    let unplanned: Give = |root, out| out.one(Object::from(&root.users[0]).of(UNPLANNED));
    check_everywhere(Ty::OBJECT, APART, unplanned, r#"{"v":null}"#, &[r#"an object of type 103 is not a possible type of field `v` @ ["v"]"#]);
}

/// A user that says it is a post.
const FALSE: Give = |root, out| out.one(Object::from(&root.users[0]).of(POST));

/// Where it is written, the kernel that reads it finds out.
#[test]
#[should_panic(expected = "row type mismatch: the row is `rust_types::User`, read as `rust_types::Post`")]
fn a_written_object_that_names_the_type_of_other_rows_panics() {
    run(Ty::OBJECT, APART, FALSE, false, false);
}

/// Where it is stored, it does not arrive.
#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `rust_types::Post`, the rows are `rust_types::User`")]
fn a_stored_object_that_names_the_type_of_other_rows_panics() {
    run(Ty::OBJECT, APART, FALSE, false, true);
}

#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `rust_types::Post`, the rows are `rust_types::User`")]
fn an_effect_that_names_the_type_of_other_rows_panics() {
    run(Ty::OBJECT, APART, FALSE, true, false);
}
