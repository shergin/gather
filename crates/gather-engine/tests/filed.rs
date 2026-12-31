//! Rows that were filed, handed to other fields than the one they were filed through. A field
//! holds a row that is at one of its positions, and to be handed any other is an error of the
//! field. How several rows share a child is in `sharing.rs`.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use gather_engine::*;

struct User {
    id: i64,
}

struct Root(Vec<User>);

/// Two parents.
fn root() -> Root {
    Root(vec![User { id: 1 }, User { id: 2 }])
}

const NOWHERE: &str = "an object was returned for field `v`, which was planned for none: it has no position for one";
const ELSEWHERE: &str = "a row was returned for field `v` that was filed for another field: it is at a position that this field has not";

/// The object that is filed, once for all parents.
const FILED: i64 = 5;

/// Where a kernel leaves a row for another to find.
type Left = Arc<Mutex<Option<RowId>>>;

#[track_caller]
fn found(left: &Left) -> RowId {
    left.lock().unwrap().expect("a row was filed before")
}

/// How field `v` comes to have a row that field `own` filed.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// The effect of `own` provides `v`.
    Provided,
    /// `v` is an effect that needs `own`, and finds the row where that left it.
    Another,
    /// `v` is pure and finds it there: when it is written if nothing below it is stored, and
    /// before that if something is.
    Pure,
}

const WAYS: [Way; 3] = [Way::Provided, Way::Another, Way::Pure];

/// Which positions `v` has.
#[derive(Clone, Copy, Debug)]
enum Has {
    None,
    /// One, and it is not the row's.
    Other,
    /// Two, and neither is.
    Others,
    /// The one of `own`.
    Same,
    /// That one between two others.
    Among,
}

/// Hands the parent, and the row that was filed, to `v`.
type Give = for<'y, 'a> fn(&'a User, RowId, Yield<'y, 'a>) -> Flow;

/// What came of `{ parents { own { id } v { .. } name } }`.
struct Outcome {
    response: Response,
    /// The ids of the objects at the position of `own`, as the effect there ran for them.
    ran: Vec<i64>,
    frames: Vec<usize>,
}

/// Runs `{ parents { own { id } v { .. } name } }`. The objects at the position of `own` have the
/// field `id`, and those at the other positions of `v` have `other`. These are effects if `below`.
fn run(way: Way, has: Has, below: bool, ty: Ty, give: Give) -> Outcome {
    let (log, left) = (Log::default(), Left::default());
    let mut schema = Schema::new();
    let (query, parent, user) = (schema.position::<Root>(), schema.position::<User>(), schema.position::<User>());
    let others = [schema.position::<User>(), schema.position::<User>()];
    schema.pure(query, "parents", Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(parent);
    let leave = left.clone();
    let own = effect(move |frame, _| {
        let filed = frame.scope().keep(User { id: FILED });
        let filed = frame.file(filed).expect("the field has one position");
        *leave.lock().unwrap() = Some(filed);
        for row in 0..frame.len() {
            let _ = frame.at(row).one(filed);
            if let Way::Provided = way {
                let parent = frame.row(row).get::<User>();
                let _ = give(parent, filed, frame.provided(0).at(row));
            }
        }
    });
    let own = schema.effect(parent, "own", Ty::OBJECT, own).child(user).id();
    let v = match way {
        Way::Provided => schema.plan.provided(parent, "v", ty, own),
        Way::Another => {
            let kernel = effect(move |frame, _| (0..frame.len()).for_each(|row| _ = give(frame.row(row).get(), found(&left), frame.at(row))));
            schema.effect(parent, "v", ty, kernel)
        }
        Way::Pure => schema.pure(parent, "v", ty, pure_fn(move |parent: &User, _, out| give(parent, found(&left), out))),
    };
    let children: &[Pos] = match has {
        Has::None => &[],
        Has::Other => &others[..1],
        Has::Others => &others,
        Has::Same => &[user],
        Has::Among => &[others[0], user, others[1]],
    };
    let v = children.iter().fold(v, |v, child| v.child(*child)).id();
    if let Way::Another = way {
        schema.plan.needs(v, own);
    }
    schema.pure(parent, "name", Ty::INT, leaf(|user: &User, s| s.int(user.id)));
    for (at, key) in [(user, "id"), (others[0], "other"), (others[1], "other")] {
        let ran = log.clone();
        let id = move |user: &User, s: &mut Sink| {
            if key == "id" {
                ran.push(user.id);
            }
            s.int(user.id)
        };
        if below {
            schema.effect(at, key, Ty::INT, effect_leaf(id));
        } else {
            schema.pure(at, key, Ty::INT, leaf(id));
        }
    }
    let (response, frames) = schema.build().run_observed(query, &root());
    Outcome { response, ran: log.get(), frames: frames.at(user) }
}

/// The data of both parents, where each has `v`, or is null if that is `None`.
fn data(v: Option<&str>) -> String {
    let parents = [1, 2].map(|name| v.map_or("null".to_owned(), |v| format!(r#"{{"own":{{"id":{FILED}}},"v":{v},"name":{name}}}"#)));
    format!(r#"{{"parents":[{}]}}"#, parents.join(","))
}

/// Runs `give` in every way, at a field without a position and at fields with others. Each parent
/// has `v`, or is null if that is `None`, and has an error at each of the paths `errors` below `v`,
/// such as `,0`.
#[track_caller]
fn check_refused(ty: Ty, give: Give, v: Option<&str>, errors: &[&str]) {
    for (has, message) in [(Has::None, NOWHERE), (Has::Other, ELSEWHERE), (Has::Others, ELSEWHERE)] {
        for way in WAYS {
            for below in [false, true] {
                let how = format!("{ty}, {way:?}, {has:?}, effects below {below}");
                let Outcome { response, .. } = run(way, has, below, ty, give);
                assert_eq!(std::str::from_utf8(&response.data).unwrap(), data(v), "{how}");
                let found: Vec<(ErrorKind, &str, String)> = response.errors.iter().map(|error| (error.kind, &*error.message, error.path_json())).collect();
                let expected: Vec<(ErrorKind, &str, String)> =
                    [0, 1].into_iter().flat_map(|parent| errors.iter().map(move |path| (ErrorKind::Mistake, message, format!(r#"["parents",{parent},"v"{path}]"#)))).collect();
                assert_eq!(found, expected, "{how}");
            }
        }
    }
}

// ---- Rows that a field does not hold ----------------------------------------------------

#[test]
fn a_row_of_another_field_fails_the_field() {
    let give: Give = |_, filed, out| out.one(filed);
    check_refused(Ty::OBJECT, give, Some("null"), &[""]);
    check_refused(Ty::OBJECT.non_null(), give, None, &[""]);
}

#[test]
fn a_row_of_another_field_fails_its_item() {
    let give: Give = |_, filed, out| {
        out.list(|items| {
            items.item().one(filed)?;
            items.item().null()?;
            items.item().one(filed)
        })
    };
    check_refused(Ty::OBJECT.list(), give, Some("[null,null,null]"), &[",0", ",2"]);
    check_refused(Ty::OBJECT.non_null().list(), give, Some("null"), &[",0"]);
    check_refused(Ty::OBJECT.non_null().list().non_null(), give, None, &[",0"]);
}

#[test]
fn a_row_of_another_field_fails_its_item_of_a_nested_list() {
    let give: Give = |_, filed, out| {
        out.list(|items| {
            items.item().list(|inner| inner.item().one(filed))?;
            items.item().list(|_| Ok(()))?;
            items.item().list(|inner| {
                inner.item().null()?;
                inner.item().one(filed)
            })
        })
    };
    check_refused(Ty::OBJECT.list().list(), give, Some("[[null],[],[null,null]]"), &[",0,0", ",2,1"]);
    check_refused(Ty::OBJECT.list().non_null().list().non_null(), give, Some("[[null],[],[null,null]]"), &[",0,0", ",2,1"]);
    let one_each: Give = |_, filed, out| out.list(|items| (0..2).try_for_each(|_| items.item().list(|inner| inner.item().one(filed))));
    check_refused(Ty::OBJECT.non_null().list().list(), one_each, Some("[null,null]"), &[",0,0", ",1,0"]);
    check_refused(Ty::OBJECT.non_null().list().non_null().list(), one_each, Some("null"), &[",0,0"]);
    check_refused(Ty::OBJECT.non_null().list().non_null().list().non_null(), one_each, None, &[",0,0"]);
}

/// The objects that are lent in the same list are written, and the row that is not held is still
/// what it is where it was filed: its work is done once.
#[test]
fn the_items_beside_a_row_of_another_field_stand() {
    let give: Give = |parent, filed, out| {
        out.list(|items| {
            items.item().one(parent)?;
            items.item().one(filed)?;
            items.item().one(parent)
        })
    };
    let errors = [0, 1].map(|parent| format!(r#"{ELSEWHERE} @ ["parents",{parent},"v",1]"#));
    for way in WAYS {
        for below in [false, true] {
            let outcome = run(way, Has::Other, below, Ty::OBJECT.list(), give);
            let parents = [1, 2].map(|id| format!(r#"{{"own":{{"id":5}},"v":[{{"other":{id}}},null,{{"other":{id}}}],"name":{id}}}"#));
            check(&outcome.response, &format!(r#"{{"parents":[{}]}}"#, parents.join(",")), &errors.each_ref().map(String::as_str));
            assert_eq!(outcome.frames, [1], "{way:?}");
            if below {
                assert_eq!(outcome.ran, [FILED], "{way:?}");
            }
        }
    }
}

/// What is wrong with it at a field of leaves is that it is an object.
#[test]
fn a_row_at_a_field_of_leaves_is_an_object() {
    for way in WAYS {
        let outcome = run(way, Has::None, true, Ty::INT, |_, filed, out| out.one(filed));
        let errors = [0, 1].map(|parent| format!(r#"the resolver returned an object where the field is declared as `Int` @ ["parents",{parent},"v"]"#));
        check(&outcome.response, &data(Some("null")), &errors.each_ref().map(String::as_str));
    }
}

/// `{ v { child { id } } }`, where the effect of `child` returns the very object it is asked about.
/// Its position is not one that `child` has, so nothing goes round in a circle.
#[test]
fn a_row_is_not_its_own_child() {
    let left = Left::default();
    let mut schema = Schema::new();
    let (query, user, child) = (schema.position::<Root>(), schema.position::<User>(), schema.position::<User>());
    let leave = left.clone();
    let own = effect(move |frame, _| {
        let root: &Root = frame.row(0).get();
        let filed = frame.file(&root.0[0]).expect("the field has one position");
        *leave.lock().unwrap() = Some(filed);
        let _ = frame.at(0).one(filed);
    });
    schema.effect(query, "own", Ty::OBJECT, own).child(user);
    schema.pure(user, "id", Ty::INT, leaf(|user: &User, s| s.int(user.id)));
    schema.effect(user, "v", Ty::OBJECT, effect(move |frame, _| _ = frame.at(0).one(found(&left)))).child(child);
    schema.pure(child, "id", Ty::INT, leaf(|user: &User, s| s.int(user.id)));
    check(&schema.build().run(query, &root()), r#"{"own":{"id":1,"v":null}}"#, &[&format!(r#"{ELSEWHERE} @ ["own","v"]"#)]);
}

/// A request that stores nothing has no rows, and a row that a kernel kept from an earlier one is
/// none of its.
#[test]
fn a_row_from_another_request_is_not_held_where_nothing_is_stored() {
    let left = Left::default();
    let mut schema = Schema::new();
    let (query, user) = (schema.position::<Root>(), schema.position::<User>());
    let leave = left.clone();
    let own = effect(move |frame, _| {
        let root: &Root = frame.row(0).get();
        *leave.lock().unwrap() = frame.file(&root.0[0]);
        let _ = frame.at(0).null();
    });
    schema.effect(query, "own", Ty::OBJECT, own).child(user);
    check(&schema.build().run(query, &root()), r#"{"own":null}"#, &[]);

    for (planned, message) in [(false, NOWHERE), (true, ELSEWHERE)] {
        let mut schema = Schema::new();
        let (query, user) = (schema.position::<Root>(), schema.position::<User>());
        schema.pure(user, "id", Ty::INT, leaf(|user: &User, s| s.int(user.id)));
        let left = left.clone();
        let v = schema.pure(query, "v", Ty::OBJECT, pure_fn(move |_: &Root, _, out| out.one(found(&left))));
        if planned {
            v.child(user);
        }
        check(&schema.build().run(query, &root()), r#"{"v":null}"#, &[&format!(r#"{message} @ ["v"]"#)]);
    }
}

// ---- What needs such a field ------------------------------------------------------------

/// The effect that needs it finds that it failed. A list whose item failed is there, unless the
/// null went up to the list.
#[test]
fn an_effect_that_needs_the_field_finds_that_it_failed() {
    let one: Give = |_, filed, out| out.one(filed);
    let listed: Give = |_, filed, out| out.list(|items| items.item().one(filed));
    let failed = r#"{"own":{},"v":null,"reader":null}"#;
    let cases = [
        (Ty::OBJECT, one, failed, r#"["v"]"#),
        (Ty::OBJECT.list(), listed, r#"{"own":{},"v":[null],"reader":1}"#, r#"["v",0]"#),
    ];
    for (has, message) in [(false, NOWHERE), (true, ELSEWHERE)] {
        for (ty, give, data, path) in cases {
            let mut schema = Schema::new();
            let (query, user, other) = (schema.position::<User>(), schema.position::<User>(), schema.position::<User>());
            let own = effect(move |frame, _| {
                let parent = frame.row(0).get::<User>();
                let filed = frame.file(parent).expect("the field has one position");
                let _ = frame.at(0).one(filed);
                let _ = give(parent, filed, frame.provided(0).at(0));
            });
            let own = schema.effect(query, "own", Ty::OBJECT, own).child(user).id();
            let v = schema.plan.provided(query, "v", ty, own);
            let v = if has { v.child(other) } else { v }.id();
            let reader = effect(|frame, _| {
                if !matches!(frame.need(0, 0), Needed::Failed) {
                    let _ = frame.at(0).leaf(|s| s.int(1));
                }
            });
            let reader = schema.effect(query, "reader", Ty::INT, reader).id();
            schema.plan.needs(reader, v);
            let mut errors = vec![format!("{message} @ {path}")];
            if data == failed {
                errors.push(r#"`reader` could not be resolved because `v` failed @ ["reader"]"#.to_owned());
            }
            check(&schema.build().run(query, &User { id: 1 }), data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }
}

// ---- Rows that a field holds ------------------------------------------------------------

/// Two fields that have one position hold each other's rows, and so does a field of an abstract
/// type that has the position among others. All parents share the one child, and the work below it
/// is done once.
#[test]
fn a_field_with_the_position_of_the_row_holds_it() {
    let one: Give = |_, filed, out| out.one(filed);
    let twice: Give = |_, filed, out| {
        out.list(|items| {
            items.item().one(filed)?;
            items.item().one(filed)
        })
    };
    let nested: Give = |_, filed, out| out.list(|items| items.item().list(|inner| inner.item().one(filed)));
    let object = Ty::OBJECT.non_null();
    let cases = [
        (object, one, r#"{"id":5}"#),
        (object.list().non_null(), twice, r#"[{"id":5},{"id":5}]"#),
        (object.list().list(), nested, r#"[[{"id":5}]]"#),
    ];
    for has in [Has::Same, Has::Among] {
        for way in WAYS {
            for below in [false, true] {
                for (ty, give, v) in cases {
                    let how = format!("{ty}, {way:?}, {has:?}, effects below {below}");
                    let Outcome { response, ran, frames } = run(way, has, below, ty, give);
                    assert_eq!(std::str::from_utf8(&response.data).unwrap(), data(Some(v)), "{how}");
                    assert!(response.errors.is_empty(), "{how}: {:?}", response.errors);
                    assert_eq!(frames, [1], "{how}");
                    if below {
                        assert_eq!(ran, [FILED], "{how}");
                    }
                }
            }
        }
    }
}

/// Each parent has a list of the rows filed for all of them, among objects of its own, at the field
/// they were filed through.
#[test]
fn the_field_a_row_was_filed_through_holds_it_for_every_parent() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (query, parent, user) = (schema.position::<Root>(), schema.position::<User>(), schema.position::<User>());
    schema.pure(query, "parents", Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(parent);
    let kernel = effect(|frame, _| {
        let filed: Vec<RowId> = (0..frame.len())
            .map(|row| {
                let parent = frame.row(row).get::<User>();
                frame.file(parent).expect("the field has one position")
            })
            .collect();
        for row in 0..frame.len() {
            let own = frame.scope().keep(User { id: 10 + row as i64 });
            let _ = frame.at(row).list(|items| {
                filed.iter().try_for_each(|filed| items.item().one(*filed))?;
                items.item().one(own)?;
                items.item().one(filed[row])
            });
        }
    });
    schema.effect(parent, "v", Ty::OBJECT.non_null().list(), kernel).child(user);
    let ran = log.clone();
    let id = effect_leaf(move |user: &User, s| {
        ran.push(user.id);
        s.int(user.id)
    });
    schema.effect(user, "id", Ty::INT, id);
    let (response, frames) = schema.build().run_observed(query, &root());
    let expected = r#"{"parents":[{"v":[{"id":1},{"id":2},{"id":10},{"id":1}]},{"v":[{"id":1},{"id":2},{"id":11},{"id":2}]}]}"#;
    check(&response, expected, &[]);
    assert_eq!((log.get(), frames.at(user)), (vec![1, 2, 10, 11], vec![4]));
}

/// Filing a row again makes no second one: a field that holds it gives it back, and one that does
/// not has nothing to give.
#[test]
fn a_filed_row_that_is_filed_again_is_the_same_row() {
    let mut schema = Schema::new();
    let (query, user, other) = (schema.position::<User>(), schema.position::<User>(), schema.position::<User>());
    let kernel = effect(|frame, _| {
        let filed = frame.file(frame.row(0)).expect("the field has one position");
        assert_eq!(frame.file(filed), Some(filed), "the field it was filed through");
        assert_eq!(frame.provided(0).file(filed), Some(filed), "a field with the same position");
        assert_eq!(frame.provided(1).file(filed), Some(filed), "a field with that position and another");
        assert_eq!(frame.provided(2).file(filed), None, "a field without a position");
        assert_eq!(frame.provided(3).file(filed), None, "a field with another position");
        let _ = frame.at(0).one(filed);
        for index in 0..4 {
            let _ = frame.provided(index).at(0).null();
        }
    });
    let own = schema.effect(query, "own", Ty::OBJECT, kernel).child(user).id();
    let positions: [(&str, &[Pos]); 4] = [("same", &[user]), ("among", &[other, user]), ("none", &[]), ("other", &[other])];
    for (key, children) in positions {
        let field = schema.plan.provided(query, key, Ty::OBJECT, own);
        children.iter().fold(field, |field, child| field.child(*child));
    }
    schema.effect(user, "id", Ty::INT, effect_leaf(|user: &User, s| s.int(user.id)));
    schema.effect(other, "id", Ty::INT, effect_leaf(|user: &User, s| s.int(user.id)));
    let (response, frames) = schema.build().run_observed(query, &User { id: 1 });
    check(&response, r#"{"own":{"id":1},"same":null,"among":null,"none":null,"other":null}"#, &[]);
    assert_eq!((frames.at(user), frames.at(other)), (vec![1], vec![]));
}

/// A filed row is of the type it was filed as, whatever type it is said to be of afterwards: one
/// that the field has, or one that it was not planned for.
#[test]
fn a_type_named_for_a_filed_row_says_nothing() {
    let (first, second, unplanned) = (ObjectId(100), ObjectId(101), ObjectId(102));
    let mut schema = Schema::new();
    let query = schema.position::<User>();
    let children = [first, second].map(|object| schema.plan.position(object, RowType::of::<User>()));
    let kernel = effect(move |frame, _| {
        let filed = frame.file(Object::from(frame.row(0)).of(first)).expect("the field has a position for it");
        let _ = frame.at(0).list(|items| [first, second, unplanned].into_iter().try_for_each(|object| items.item().one(Object::from(filed).of(object))));
    });
    schema.effect(query, "v", Ty::OBJECT.list(), kernel).child(children[0]).child(children[1]);
    for (at, key) in children.into_iter().zip(["first", "second"]) {
        schema.pure(at, key, Ty::INT, leaf(|user: &User, s| s.int(user.id)));
    }
    check(&schema.build().run(query, &User { id: 1 }), r#"{"v":[{"first":1},{"first":1},{"first":1}]}"#, &[]);
}
