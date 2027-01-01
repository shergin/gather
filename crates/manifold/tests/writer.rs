//! Null propagation per type level, stored errors with relative paths, and leaf coercion.

mod common;

use common::*;
use manifold::*;

const NAME_FAILED: &str = "boom";

#[derive(Clone)]
struct Friend {
    id: i64,
}

struct Me {
    name: String,
    friends: Vec<Friend>,
}

struct Root {
    me: Me,
}

fn root() -> Root {
    Root { me: Me { name: "A".into(), friends: [1, -1, 3].map(|id| Friend { id }).to_vec() } }
}

fn me_name(me: &Me) -> &str {
    &me.name
}

/// `{ me { name <fields> } }`, all nullable.
fn me_plan(fields: impl FnOnce(&mut OperationBuilder, At<Me>)) -> (Operation, At<Root>) {
    let mut b = Operation::builder();
    let (query, me) = (b.position::<Root>(), b.position::<Me>());
    b.field(query, "me", me.object(), by_ref(|r: &Root| &r.me));
    b.field(me, "name", Ty::STRING, me_name);
    fields(&mut b, me);
    (b.build(), query)
}

fn friend_id(f: &Friend) -> Result<i64, String> {
    if f.id < 0 { Err(NAME_FAILED.into()) } else { Ok(f.id) }
}
async fn friend_id_effect(f: &Friend) -> Result<i64, String> {
    friend_id(f)
}
async fn friends_effect(me: &Me) -> Vec<Friend> {
    me.friends.clone()
}

/// Makes the declared type of a list from the type of its items.
type MakeList = fn(ObjectTy<Friend>) -> ListTy<ObjectTy<Friend>>;

/// Every way a list of friends reaches the writer: walked in place, gathered into a frame,
/// yielded by an effect into a frame without columns, and into one with a column. `friends`
/// makes the declared type of the list from the object type.
fn friends_plans(friends: MakeList) -> Vec<(Operation, At<Root>)> {
    let mut plans = Vec::new();
    for stored_list in [false, true] {
        for stored_id in [false, true] {
            plans.push(me_plan(|b, me| {
                let friend = b.position::<Friend>();
                if stored_list {
                    b.field(me, "friends", friends(friend.object()), friends_effect);
                } else {
                    b.field(me, "friends", friends(friend.object()), by_ref(|me: &Me| &me.friends[..]));
                }
                if stored_id {
                    b.field(friend, "id", Ty::INT.non_null(), friend_id_effect);
                } else {
                    b.field(friend, "id", Ty::INT.non_null(), friend_id);
                }
            }));
        }
    }
    plans
}

// ---- Failing items in lists -------------------------------------------------------------

/// One failing item, under each of the four nullabilities of the list and its items.
#[test]
fn a_failing_item_nulls_the_list_not_the_parent() {
    let cases: [(MakeList, &str); 4] = [
        (|friend| friend.non_null().list(), r#"{"me":{"name":"A","friends":null}}"#),
        (|friend| friend.non_null().list().non_null(), r#"{"me":null}"#),
        (|friend| friend.list(), r#"{"me":{"name":"A","friends":[{"id":1},null,{"id":3}]}}"#),
        (|friend| friend.list().non_null(), r#"{"me":{"name":"A","friends":[{"id":1},null,{"id":3}]}}"#),
    ];
    for (friends, expected) in cases {
        for (built, query) in friends_plans(friends) {
            check(&run(&built, query, &root()), expected, &[r#"boom @ ["me","friends",1,"id"]"#]);
        }
    }
}

fn tags(_: &Me) -> Vec<Result<&'static str, String>> {
    vec![Ok("a"), Err("x".into())]
}
async fn tags_effect(me: &Me) -> Vec<Result<&'static str, String>> {
    tags(me)
}

/// The item's level decides, not the field's.
#[test]
fn the_items_nullability_decides_what_a_failing_string_nulls() {
    let string = Ty::STRING;
    for (ty, expected) in [
        (string.list().non_null(), r#"{"me":{"name":"A","tags":["a",null]}}"#),
        (string.list(), r#"{"me":{"name":"A","tags":["a",null]}}"#),
        (string.non_null().list(), r#"{"me":{"name":"A","tags":null}}"#),
        (string.non_null().list().non_null(), r#"{"me":null}"#),
    ] {
        let pure = me_plan(|b, me| {
            b.field(me, "tags", ty, tags);
        });
        let stored = me_plan(|b, me| {
            b.field(me, "tags", ty, tags_effect);
        });
        for (built, query) in [pure, stored] {
            check(&run(&built, query, &root()), expected, &[r#"x @ ["me","tags",1]"#]);
        }
    }
}

// ---- Item errors in lists from effects --------------------------------------------------

async fn scores(_: &Me) -> Vec<Result<i64, String>> {
    vec![Ok(1), Err("x".into()), Ok(3)]
}

#[test]
fn an_item_error_in_an_effect_leaf_list_keeps_its_index() {
    let error = r#"x @ ["me","scores",1]"#;
    for (ty, expected) in [
        (Ty::INT.list(), r#"{"me":{"name":"A","scores":[1,null,3]}}"#),
        (Ty::INT.non_null().list(), r#"{"me":{"name":"A","scores":null}}"#),
        (Ty::INT.non_null().list().non_null(), r#"{"me":null}"#),
    ] {
        let (built, query) = me_plan(|b, me| {
            b.field(me, "scores", ty, scores);
        });
        check(&run(&built, query, &root()), expected, &[error]);
    }
}

/// Reports `[friend 1, failed, friend 3]`, or with a null in the middle.
struct FriendItems {
    null: bool,
}

impl EffectKernel for FriendItems {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let me = frame.row(row).get::<Me>();
            let first = frame.scope().keep(Friend { id: 1 });
            let _ = frame.at(row).list(|list| {
                list.item().one(first)?;
                if self.null { list.item().null() } else { list.item().fail("x") }?;
                list.item().one(&me.friends[2])
            });
        }
    }
}

#[test]
fn a_failed_or_null_item_in_an_effect_object_list_keeps_its_index() {
    let null_item = r#"a non-null list item resolved to null @ ["me","items",1]"#;
    let failed = r#"x @ ["me","items",1]"#;
    let with_null = r#"{"me":{"name":"A","items":[{"id":1},null,{"id":3}]}}"#;
    let nulled = r#"{"me":{"name":"A","items":null}}"#;
    let nullable = |friend: ObjectTy<Friend>| friend.list();
    let strict = |friend: ObjectTy<Friend>| friend.non_null().list();
    let cases: [(MakeList, bool, &str, &[&str]); 5] = [
        (nullable, false, with_null, &[failed]),
        (strict, false, nulled, &[failed]),
        (|friend| friend.non_null().list().non_null(), false, r#"{"me":null}"#, &[failed]),
        (nullable, true, with_null, &[]),
        (strict, true, nulled, &[null_item]),
    ];
    for (items, null, expected, errors) in cases {
        // With nothing stored at the child position, and with a stored field.
        for stored in [false, true] {
            let (built, query) = me_plan(|b, me| {
                let friend = b.position::<Friend>();
                b.field(me, "items", items(friend.object()), FriendItems { null });
                if stored {
                    b.field(friend, "id", Ty::INT, friend_id_effect);
                } else {
                    b.field(friend, "id", Ty::INT, friend_id);
                }
            });
            check(&run(&built, query, &root()), expected, errors);
        }
    }
}

/// An error at a non-null level of a nested list nulls the inner list only.
#[test]
fn nested_leaf_lists_keep_both_indices() {
    fn grid(_: &Me) -> Vec<Vec<Result<i64, String>>> {
        vec![vec![Ok(1)], vec![Ok(2), Err("x".into())]]
    }
    async fn grid_effect(me: &Me) -> Vec<Vec<Result<i64, String>>> {
        grid(me)
    }
    let ty = Ty::INT.non_null().list().list();
    let pure = me_plan(|b, me| {
        b.field(me, "grid", ty, grid);
    });
    let stored = me_plan(|b, me| {
        b.field(me, "grid", ty, grid_effect);
    });
    for (built, query) in [pure, stored] {
        check(&run(&built, query, &root()), r#"{"me":{"name":"A","grid":[[1],null]}}"#, &[r#"x @ ["me","grid",1,1]"#]);
    }
}

// ---- Leaf coercion ----------------------------------------------------------------------

/// Each case as a pure field and as an effect, nullable and non-null.
macro_rules! coercion {
    ($ty:expr, $out:ty, $value:expr, $nullable:expr, $non_null:expr) => {{
        fn pure(_: &Me) -> $out {
            $value
        }
        async fn effect(_: &Me) -> $out {
            $value
        }
        let cases: [(Ty, &str, &[&str]); 2] = [($ty, $nullable.0, $nullable.1), ($ty.non_null(), $non_null.0, $non_null.1)];
        for (ty, expected, errors) in cases {
            for (built, query) in [
                me_plan(|b, me| {
                    b.field(me, "v", ty, pure);
                }),
                me_plan(|b, me| {
                    b.field(me, "v", ty, effect);
                }),
            ] {
                check(&run(&built, query, &root()), expected, errors);
            }
        }
    }};
}

const V_NULL: &str = r#"{"me":{"name":"A","v":null}}"#;
const NO_ERRORS: &[&str] = &[];
const ME_NULL: &str = r#"{"me":null}"#;

#[test]
fn a_non_finite_float_is_an_execution_error() {
    let nan: &[&str] = &[r#"Float cannot represent the value NaN @ ["me","v"]"#];
    coercion!(Ty::FLOAT, f64, f64::NAN, (V_NULL, nan), (ME_NULL, nan));
    let inf: &[&str] = &[r#"Float cannot represent the value inf @ ["me","v"]"#];
    coercion!(Ty::FLOAT, f64, f64::INFINITY, (V_NULL, inf), (ME_NULL, inf));
    let fine = (r#"{"me":{"name":"A","v":1.5}}"#, NO_ERRORS);
    coercion!(Ty::FLOAT, f64, 1.5, fine, fine);
}

#[test]
fn an_int_out_of_range_is_an_execution_error() {
    let error: &[&str] = &[r#"Int cannot represent the value 3000000000 @ ["me","v"]"#];
    coercion!(Ty::INT, i64, 3_000_000_000, (V_NULL, error), (ME_NULL, error));
    let error: &[&str] = &[r#"Int cannot represent the value -2147483649 @ ["me","v"]"#];
    coercion!(Ty::INT, i64, -2_147_483_649, (V_NULL, error), (ME_NULL, error));
    let fine = (r#"{"me":{"name":"A","v":2147483647}}"#, NO_ERRORS);
    coercion!(Ty::INT, i64, 2_147_483_647, fine, fine);
    // A custom scalar has no such range.
    let fine = (r#"{"me":{"name":"A","v":3000000000}}"#, NO_ERRORS);
    coercion!(Ty::SCALAR, i64, 3_000_000_000, fine, fine);
}

#[test]
fn a_json_null_for_a_non_null_scalar_is_an_execution_error() {
    let error: &[&str] = &[r#"a non-null field resolved to null @ ["me","v"]"#];
    coercion!(Ty::SCALAR, Json<&'static str>, Json("null"), (V_NULL, NO_ERRORS), (ME_NULL, error));
    let fine = (r#"{"me":{"name":"A","v":{"k":[null]}}}"#, NO_ERRORS);
    coercion!(Ty::SCALAR, Json<&'static str>, Json(r#"{"k":[null]}"#), fine, fine);
}

/// Coercion inside a list is judged at the item's level, with the item's path.
#[test]
fn a_coercion_error_inside_a_list_fails_its_item() {
    async fn ints(_: &Me) -> Vec<i64> {
        vec![1, 1 << 40]
    }
    let error = r#"Int cannot represent the value 1099511627776 @ ["me","v",1]"#;
    for (ty, expected) in [(Ty::INT.list(), r#"{"me":{"name":"A","v":[1,null]}}"#), (Ty::INT.non_null().list(), V_NULL)] {
        let (built, query) = me_plan(|b, me| {
            b.field(me, "v", ty, ints);
        });
        check(&run(&built, query, &root()), expected, &[error]);
    }
}
