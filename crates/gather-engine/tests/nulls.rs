//! Null propagation per type level, stored errors with relative paths, and coercion. Every
//! case runs with the field written in place and with its result stored.

mod common;

use common::*;
use gather_engine::*;

struct Friend {
    id: i64,
}

struct Me {
    friends: Vec<Friend>,
}

struct Root {
    me: Me,
}

fn root() -> Root {
    Root { me: Me { friends: [1, -1, 3].map(|id| Friend { id }).into() } }
}

/// Runs `{ me { name <fields> } }`, with `me` of type `me_ty`.
fn run_me(me_ty: Ty, fields: impl FnOnce(&mut Schema, Pos)) -> Response {
    let mut schema = Schema::new();
    let (query, me) = (schema.position::<Root>(), schema.position::<Me>());
    schema.pure(query, "me", me_ty, object(|r: &Root| &r.me)).child(me);
    schema.pure(me, "name", Ty::STRING, leaf(|_: &Me, s| s.str("A")));
    fields(&mut schema, me);
    schema.finish().run(query, &root())
}

type Write = fn(&Me, &mut Sink) -> Flow;

/// Runs `{ me { name v } }`, `v` a leaf of type `ty`, both ways.
#[track_caller]
fn check_leaf_in(me_ty: Ty, ty: Ty, write: Write, expected: &str, errors: &[&str]) {
    let pure = run_me(me_ty, |schema, me| {
        schema.pure(me, "v", ty, leaf(write));
    });
    check(&pure, expected, errors);
    let stored = run_me(me_ty, |schema, me| {
        schema.effect(me, "v", ty, effect_leaf(write));
    });
    check(&stored, expected, errors);
}

#[track_caller]
fn check_leaf(ty: Ty, write: Write, expected: &str, errors: &[&str]) {
    check_leaf_in(Ty::OBJECT, ty, write, expected, errors);
}

const V_NULL: &str = r#"{"me":{"name":"A","v":null}}"#;
const ME_NULL: &str = r#"{"me":null}"#;

fn item(sink: &mut Sink, value: Result<i64, &str>) -> Flow {
    match value {
        Ok(value) => sink.int(value),
        Err(error) => sink.error(error),
    }
}

// ---- One value --------------------------------------------------------------------------

#[test]
fn a_null_at_a_nullable_leaf_is_null() {
    check_leaf(Ty::INT, |_, s| s.null(), V_NULL, &[]);
}

#[test]
fn a_null_at_a_non_null_leaf_bubbles_to_the_nullable_parent() {
    check_leaf(Ty::INT.non_null(), |_, s| s.null(), ME_NULL, &[r#"a non-null field resolved to null @ ["me","v"]"#]);
}

#[test]
fn an_error_is_recorded_with_its_path() {
    let error = &[r#"boom @ ["me","v"]"#];
    check_leaf(Ty::INT, |_, s| s.error("boom"), V_NULL, error);
    check_leaf(Ty::INT.non_null(), |_, s| s.error("boom"), ME_NULL, error);
}

#[test]
fn a_violation_that_reaches_the_root_makes_data_null() {
    check_leaf_in(Ty::OBJECT.non_null(), Ty::INT.non_null(), |_, s| s.error("boom"), "null", &[r#"boom @ ["me","v"]"#]);
}

/// `null` and `fail` of a `Yield` and of a `Frame`, at a field of objects.
#[test]
fn a_null_or_failed_object_follows_the_same_rules() {
    let null = r#"a non-null field resolved to null @ ["me","v"]"#;
    let failed = r#"boom @ ["me","v"]"#;
    let cases: [(Ty, bool, &str, &[&str]); 4] = [
        (Ty::OBJECT, false, V_NULL, &[]),
        (Ty::OBJECT.non_null(), false, ME_NULL, &[null]),
        (Ty::OBJECT, true, V_NULL, &[failed]),
        (Ty::OBJECT.non_null(), true, ME_NULL, &[failed]),
    ];
    for (ty, fails, expected, errors) in cases {
        for gathered in [false, true] {
            let response = run_me(Ty::OBJECT, |schema, me| {
                let friend = schema.position::<Friend>();
                let v = pure_fn(move |_: &Me, _, out| if fails { out.fail("boom") } else { out.null() });
                schema.pure(me, "v", ty, v).child(friend);
                if gathered {
                    schema.effect(friend, "id", Ty::INT, effect_leaf(|f: &Friend, s| s.int(f.id)));
                }
            });
            check(&response, expected, errors);
        }
        let response = run_me(Ty::OBJECT, |schema, me| {
            let friend = schema.position::<Friend>();
            let v = effect(move |frame, _| if fails { drop(frame.at(0).fail("boom")) } else { drop(frame.at(0).null()) });
            schema.effect(me, "v", ty, v).child(friend);
        });
        check(&response, expected, errors);
    }
}

#[test]
fn errors_are_reported_in_document_order() {
    let response = run_me(Ty::OBJECT, |schema, me| {
        schema.pure(me, "a", Ty::INT, leaf(|_: &Me, s| s.error("a")));
        schema.effect(me, "b", Ty::INT, effect_leaf(|_: &Me, s| s.error("b")));
        schema.pure(me, "c", Ty::INT, leaf(|_: &Me, s| s.error("c")));
    });
    let errors = [r#"a @ ["me","a"]"#, r#"b @ ["me","b"]"#, r#"c @ ["me","c"]"#];
    check(&response, r#"{"me":{"name":"A","a":null,"b":null,"c":null}}"#, &errors);
}

/// What a kernel wrote before it failed is discarded.
#[test]
fn a_leaf_that_fails_half_way_leaves_nothing_behind() {
    fn write(_: &Me, s: &mut Sink) -> Flow {
        s.str("half")?;
        s.error("boom")
    }
    check_leaf(Ty::STRING, write, V_NULL, &[r#"boom @ ["me","v"]"#]);
}

#[test]
fn a_row_nobody_reports_is_an_error() {
    let error = r#"field `v` was not resolved @ ["me","v"]"#;
    for (ty, expected) in [(Ty::INT, V_NULL), (Ty::INT.non_null(), ME_NULL)] {
        let response = run_me(Ty::OBJECT, |schema, me| {
            schema.effect(me, "v", ty, effect(|_, _| {}));
        });
        check(&response, expected, &[error]);
    }
}

// ---- Lists ------------------------------------------------------------------------------

/// The list written in place, gathered, and yielded by an effect without and with a stored
/// field below it.
#[test]
fn a_failing_item_nulls_the_nearest_nullable_level() {
    let strict = Ty::OBJECT.non_null();
    for (ty, expected) in [
        (strict.list(), r#"{"me":{"name":"A","friends":null}}"#),
        (strict.list().non_null(), ME_NULL),
        (Ty::OBJECT.list(), r#"{"me":{"name":"A","friends":[{"id":1},null,{"id":3}]}}"#),
        (Ty::OBJECT.list().non_null(), r#"{"me":{"name":"A","friends":[{"id":1},null,{"id":3}]}}"#),
    ] {
        for (effect_list, effect_id) in [(false, false), (false, true), (true, false), (true, true)] {
            let response = run_me(Ty::OBJECT, |schema, me| {
                let friend = schema.position::<Friend>();
                if effect_list {
                    let friends = effect(|frame, _| {
                        let me = frame.row(0).get::<Me>();
                        let _ = all(frame.at(0), &me.friends);
                    });
                    schema.effect(me, "friends", ty, friends.on::<Me>().yields::<Friend>()).child(friend);
                } else {
                    schema.pure(me, "friends", ty, list(|me: &Me| &me.friends[..])).child(friend);
                }
                fn id(f: &Friend, s: &mut Sink) -> Flow {
                    if f.id < 0 { s.error("boom") } else { s.int(f.id) }
                }
                if effect_id {
                    schema.effect(friend, "id", Ty::INT.non_null(), effect_leaf(id));
                } else {
                    schema.pure(friend, "id", Ty::INT.non_null(), leaf(id));
                }
            });
            check(&response, expected, &[r#"boom @ ["me","friends",1,"id"]"#]);
        }
    }
}

#[test]
fn a_failing_item_in_a_non_null_list_of_nullable_strings_is_null() {
    fn tags(_: &Me, sink: &mut Sink) -> Flow {
        sink.list(["a", "!"], |s, tag| if tag == "!" { s.error("x") } else { s.str(tag) })
    }
    let string = Ty::STRING;
    for (ty, expected) in [
        (string.list().non_null(), r#"{"me":{"name":"A","v":["a",null]}}"#),
        (string.list(), r#"{"me":{"name":"A","v":["a",null]}}"#),
        (string.non_null().list(), V_NULL),
        (string.non_null().list().non_null(), ME_NULL),
    ] {
        check_leaf(ty, tags, expected, &[r#"x @ ["me","v",1]"#]);
    }
}

#[test]
fn an_item_error_in_a_leaf_list_keeps_its_index() {
    fn scores(_: &Me, sink: &mut Sink) -> Flow {
        sink.list([Ok(1), Err("x"), Ok(3)], item)
    }
    for (ty, expected) in [
        (Ty::INT.list(), r#"{"me":{"name":"A","v":[1,null,3]}}"#),
        (Ty::INT.non_null().list(), V_NULL),
        (Ty::INT.non_null().list().non_null(), ME_NULL),
    ] {
        check_leaf(ty, scores, expected, &[r#"x @ ["me","v",1]"#]);
    }
}

#[test]
fn a_null_item_of_a_leaf_list_follows_the_item_level() {
    fn holes(_: &Me, sink: &mut Sink) -> Flow {
        sink.list([Some(1), None], |s, v| match v {
            Some(v) => s.int(v),
            None => s.null(),
        })
    }
    check_leaf(Ty::INT.list(), holes, r#"{"me":{"name":"A","v":[1,null]}}"#, &[]);
    check_leaf(Ty::INT.non_null().list(), holes, V_NULL, &[r#"a non-null list item resolved to null @ ["me","v",1]"#]);
}

#[test]
fn a_nested_leaf_list_keeps_both_indices() {
    fn grid(_: &Me, sink: &mut Sink) -> Flow {
        sink.list([vec![Ok(1)], vec![Ok(2), Err("x")], vec![]], |s, row| s.list(row, item))
    }
    let error = &[r#"x @ ["me","v",1,1]"#];
    check_leaf(Ty::INT.list().list(), grid, r#"{"me":{"name":"A","v":[[1],[2,null],[]]}}"#, error);
    check_leaf(Ty::INT.non_null().list().list(), grid, r#"{"me":{"name":"A","v":[[1],null,[]]}}"#, error);
    check_leaf(Ty::INT.non_null().list().non_null().list(), grid, V_NULL, error);
}

#[test]
fn several_failed_items_are_all_reported() {
    fn all(_: &Me, sink: &mut Sink) -> Flow {
        sink.list([Err("a"), Ok(1), Err("b")], item)
    }
    check_leaf(Ty::INT.list(), all, r#"{"me":{"name":"A","v":[null,1,null]}}"#, &[r#"a @ ["me","v",0]"#, r#"b @ ["me","v",2]"#]);
}

// ---- Coercion ---------------------------------------------------------------------------

#[test]
fn a_float_that_is_not_finite_is_an_error() {
    let nan = &[r#"Float cannot represent the value NaN @ ["me","v"]"#];
    check_leaf(Ty::FLOAT.non_null(), |_, s| s.float(f64::NAN), ME_NULL, nan);
    check_leaf(Ty::FLOAT, |_, s| s.float(f64::NAN), V_NULL, nan);
    check_leaf(Ty::FLOAT, |_, s| s.float(f64::INFINITY), V_NULL, &[r#"Float cannot represent the value inf @ ["me","v"]"#]);
}

#[test]
fn an_integer_out_of_range_is_an_error_for_int_only() {
    let error = &[r#"Int cannot represent the value 2147483648 @ ["me","v"]"#];
    check_leaf(Ty::INT, |_, s| s.int(1 << 31), V_NULL, error);
    check_leaf(Ty::INT.non_null(), |_, s| s.int(1 << 31), ME_NULL, error);
    check_leaf(Ty::INT, |_, s| s.int(-(1 << 31) - 1), V_NULL, &[r#"Int cannot represent the value -2147483649 @ ["me","v"]"#]);
    check_leaf(Ty::INT, |_, s| s.int(-(1 << 31)), r#"{"me":{"name":"A","v":-2147483648}}"#, &[]);
    check_leaf(Ty::SCALAR, |_, s| s.int(1 << 31), r#"{"me":{"name":"A","v":2147483648}}"#, &[]);
}

#[test]
fn a_raw_null_is_checked_like_a_null() {
    check_leaf(Ty::SCALAR, |_, s| s.json(" null "), V_NULL, &[]);
    check_leaf(Ty::SCALAR.non_null(), |_, s| s.json("null"), ME_NULL, &[r#"a non-null field resolved to null @ ["me","v"]"#]);
}

#[test]
fn a_coercion_error_in_a_list_is_judged_at_the_item() {
    fn ints(_: &Me, sink: &mut Sink) -> Flow {
        sink.list([1, 1 << 40], |s, v| s.int(v))
    }
    let error = &[r#"Int cannot represent the value 1099511627776 @ ["me","v",1]"#];
    check_leaf(Ty::INT.list(), ints, r#"{"me":{"name":"A","v":[1,null]}}"#, error);
    check_leaf(Ty::INT.non_null().list(), ints, V_NULL, error);
}

/// A leaf where a list is declared, a list where none is, a leaf where an object is.
#[test]
fn a_value_of_another_shape_than_declared_is_an_error() {
    let int = &[r#"the resolver returned an integer where the field is declared as `[Int]` @ ["me","v"]"#];
    check_leaf(Ty::INT.list(), |_, s| s.int(1), V_NULL, int);
    let list = &[r#"the resolver returned a list where the field is declared as `Int!` @ ["me","v"]"#];
    check_leaf(Ty::INT.non_null(), |_, s| s.list([1], |s, v| s.int(v)), ME_NULL, list);
    let object = &[r#"the resolver returned a string where the field is declared as `Object` @ ["me","v"]"#];
    check_leaf(Ty::OBJECT, |_, s| s.str("x"), V_NULL, object);
}
