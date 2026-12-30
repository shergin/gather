//! A plan printed for people.

mod common;

use common::*;
use gather_engine::*;

struct User;

/// The words of each line, so that spacing does not matter.
fn lines(plan: &Plan) -> Vec<String> {
    plan.to_string().lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

#[test]
fn a_plan_prints_one_line_per_position_and_field() {
    let mut schema = Schema::new();
    let (query, user, plain) = (schema.position::<User>(), schema.position::<User>(), schema.position::<User>());
    let nothing = || effect(|_, _| {});
    schema.pure(query, "users", Ty::OBJECT.non_null().list().non_null(), pure_fn(|_: &User, _, out| out.null())).child(user);
    schema.pure(query, "any", Ty::OBJECT, pure_fn(|_: &User, _, out| out.null())).child(user).child(plain);
    schema.pure(query, "plain", Ty::OBJECT, pure_fn(|_: &User, _, out| out.null())).child(plain);
    let weight = schema.effect(user, "weight", Ty::FLOAT, nothing()).when(When::bit(0).or(When::bit(2))).id();
    let est = schema.effect(user, "est", Ty::INT.non_null(), nothing()).when(When::bit(1)).id();
    schema.plan.needs(est, weight);
    schema.plan.provided(user, "tags", Ty::STRING.list(), est).when(When::NEVER);
    let plan = schema.build().plan;
    assert_eq!(plan.positions(), 3);
    let found = lines(&plan);
    let expected = [
        "P0 object 0 rows plan_display::User",
        "users: [Object!]! pure K0, gathered -> P1",
        "any: Object pure K1, gathered -> P1, P2",
        "plain: Object pure K2 -> P2",
        "P1 object 1 rows plan_display::User",
        "weight: Float effect E0 if c0|c1|c2",
        "est: Int! effect E1 needs weight if c1",
        "tags: [String] provided if never",
        "P2 object 2 rows plan_display::User",
    ];
    assert_eq!(found, expected);
}

/// A hidden field is marked, and shows the condition of the effect that needs it.
#[test]
fn a_hidden_field_is_marked() {
    let mut schema = Schema::new();
    let query = schema.position::<User>();
    let nothing = || effect(|_, _| {});
    let weight = schema.effect(query, "weight", Ty::FLOAT, nothing()).hidden().id();
    let est = schema.effect(query, "est", Ty::INT, nothing()).when(When::bit(1)).id();
    schema.plan.needs(est, weight);
    let price = schema.effect(query, "price", Ty::FLOAT, nothing()).hidden().id();
    let total = schema.effect(query, "total", Ty::INT, nothing()).id();
    schema.plan.needs(total, price);
    let expected = [
        "P0 object 0 rows plan_display::User",
        "weight: Float effect E0 if c1 hidden",
        "est: Int effect E1 needs weight if c1",
        "price: Float effect E2 hidden",
        "total: Int effect E3 needs price",
    ];
    assert_eq!(lines(&schema.build().plan), expected);
}

/// What an effect costs stands after what it needs. An effect that costs nothing says nothing.
#[test]
fn a_cost_is_shown() {
    let mut schema = Schema::new();
    let query = schema.position::<User>();
    let nothing = || effect(|_, _| {});
    let weight = schema.effect(query, "weight", Ty::FLOAT, nothing()).when(When::bit(1)).cost(5).id();
    let est = schema.effect(query, "est", Ty::INT, nothing()).when(When::bit(1)).cost(u32::MAX).id();
    schema.plan.needs(est, weight);
    schema.effect(query, "free", Ty::INT, nothing()).cost(0);
    let expected = [
        "P0 object 0 rows plan_display::User",
        "weight: Float effect E0 costs 5 if c1",
        "est: Int effect E1 needs weight costs 4294967295 if c1",
        "free: Int effect E2",
    ];
    assert_eq!(lines(&schema.build().plan), expected);
}

#[test]
fn declared_types_print_every_level() {
    let int = Ty::INT;
    for (ty, expected) in [
        (int, "Int"),
        (int.non_null(), "Int!"),
        (int.list(), "[Int]"),
        (int.non_null().list(), "[Int!]"),
        (int.list().non_null(), "[Int]!"),
        (int.non_null().list().list().non_null(), "[[Int!]]!"),
    ] {
        assert_eq!(ty.to_string(), expected);
    }
}
