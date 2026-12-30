//! Occurrences and their conditions, hidden and needed fields, effects that provide several
//! fields.

mod common;

use std::sync::Arc;
use std::task::Poll;

use common::*;
use gather::*;
use gather_engine::Needed;

const X: u64 = 1;
const Y: u64 = 2;

#[derive(Default)]
struct Row {
    ran: Calls,
}

async fn a_effect(row: &Row) -> i64 {
    row.ran.record(&[1]);
    1
}
fn one(_: &Row) -> i64 {
    1
}
fn two(_: &Row) -> i64 {
    2
}

// ---- Key order and repeated occurrences -------------------------------------------------

#[test]
fn key_order_follows_the_first_included_occurrence() {
    for effect in [true, false] {
        // { a @include(if: $x)  b  a }
        let mut b = Operation::builder();
        let query = b.position();
        let a = if effect { b.field(query, "a", Ty::INT, a_effect) } else { b.field(query, "a", Ty::INT, one) };
        let a = a.when(When::bit(0)).id();
        b.field(query, "b", Ty::INT, two);
        b.also(a, When::ALWAYS);
        let built = b.build();
        for (conditions, expected) in [(0, r#"{"b":2,"a":1}"#), (X, r#"{"a":1,"b":2}"#)] {
            let ran = Calls::default();
            check(&run_with(&built, query, &Row { ran: ran.clone() }, &Context::new(), conditions), expected, &[]);
            assert_eq!(ran.get().len(), usize::from(effect), "`a` runs once");
        }
    }
}

/// `{ a @include(if: $x)  b  a @include(if: $y) }`: under neither condition `a` is absent and
/// does not run.
#[test]
fn two_conditional_occurrences() {
    let mut b = Operation::builder();
    let query = b.position();
    let a = b.field(query, "a", Ty::INT, a_effect).when(When::bit(0)).id();
    b.field(query, "b", Ty::INT, two);
    b.also(a, When::bit(1));
    let built = b.build();
    for (conditions, expected, runs) in
        [(0, r#"{"b":2}"#, 0), (X, r#"{"a":1,"b":2}"#, 1), (Y, r#"{"b":2,"a":1}"#, 1), (X | Y, r#"{"a":1,"b":2}"#, 1)]
    {
        let ran = Calls::default();
        check(&run_with(&built, query, &Row { ran: ran.clone() }, &Context::new(), conditions), expected, &[]);
        assert_eq!(ran.get().len(), runs);
    }
}

// ---- Needs ------------------------------------------------------------------------------

struct Product {
    id: i64,
    ran: Calls,
    gate: Arc<Gate>,
}

struct Products(Vec<Product>);

/// Product 1 weighs 10, product 2 fails, product 3 has no weight.
async fn weight(p: &Product) -> Result<Option<i64>, String> {
    p.ran.record(&[p.id]);
    match p.id {
        2 => Err("scale broken".into()),
        3 => Ok(None),
        id => Ok(Some(id * 10)),
    }
}

async fn slow_weight(p: &Product) -> Result<Option<i64>, String> {
    p.gate.wait(p.id).await;
    weight(p).await
}

/// `shippingEstimate`: twice the weight, 0 without one. Records the frame it started on.
struct Estimate;

impl EffectKernel for Estimate {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        frame.row(0).get::<Product>().ran.record(&[-1]);
        for row in 0..frame.len() {
            let weight = match frame.need(0, row) {
                Needed::Value(json) => std::str::from_utf8(json.as_bytes()).unwrap().parse::<i64>().expect("a value, not null"),
                Needed::Null => 0,
                // The row is failed already.
                Needed::Failed => continue,
                Needed::Object => panic!("a weight is a leaf"),
            };
            let _ = frame.at(row).leaf(|sink| (weight * 2).emit(sink));
        }
    }
}

fn products(ids: &[i64]) -> (Products, Calls, Arc<Gate>) {
    let (ran, gate) = (Calls::default(), Arc::<Gate>::default());
    let row = |&id: &i64| Product { id, ran: ran.clone(), gate: gate.clone() };
    (Products(ids.iter().map(row).collect()), ran.clone(), gate.clone())
}

fn product_plan(fields: impl FnOnce(&mut OperationBuilder, At<Product>)) -> (Operation, At<Products>) {
    let mut b = Operation::builder();
    let (query, product) = (b.position(), b.position());
    b.field(query, "products", product.list(), by_ref(|r: &Products| &r.0[..]));
    fields(&mut b, product);
    (b.build(), query)
}

/// `{ products { weight @include(if: $x)  shippingEstimate } }`, in both orders.
#[test]
fn a_needed_sibling_excluded_by_include_still_runs() {
    for needed_first in [true, false] {
        let (built, query) = product_plan(|b, product| {
            let selected = |b: &mut OperationBuilder| b.field(product, "weight", Ty::INT, weight).when(When::bit(0)).id();
            let before = needed_first.then(|| selected(b));
            let estimate = b.field(product, "est", Ty::INT, Estimate).id();
            let needed = before.unwrap_or_else(|| selected(b));
            b.needs(estimate, needed);
        });
        let (rows, ran, _) = products(&[1, 4]);
        check(&run_with(&built, query, &rows, &Context::new(), 0), r#"{"products":[{"est":20},{"est":80}]}"#, &[]);
        assert_eq!(ran.flat(), [1, 4, -1]);
        let (rows, ran, _) = products(&[1]);
        let expected = if needed_first { r#"{"products":[{"weight":10,"est":20}]}"# } else { r#"{"products":[{"est":20,"weight":10}]}"# };
        check(&run_with(&built, query, &rows, &Context::new(), X), expected, &[]);
        assert_eq!(ran.flat(), [1, -1]);
    }
}

/// The needed field was never selected: it runs, and is not in the output. If the dependent is
/// excluded, neither runs.
#[test]
fn a_hidden_needed_field_runs_and_is_not_written() {
    let (built, query) = product_plan(|b, product| {
        let weight = b.field(product, "weight", Ty::INT, weight).hidden().id();
        let estimate = b.field(product, "est", Ty::INT, Estimate).when(When::bit(0)).id();
        b.needs(estimate, weight);
        b.field(product, "id", Ty::INT, |p: &Product| p.id);
    });
    let (rows, ran, _) = products(&[1, 3]);
    let expected = r#"{"products":[{"est":20,"id":1},{"est":0,"id":3}]}"#;
    check(&run_with(&built, query, &rows, &Context::new(), X), expected, &[]);
    assert_eq!(ran.flat(), [1, 3, -1]);
    let (rows, ran, _) = products(&[1, 3]);
    check(&run_with(&built, query, &rows, &Context::new(), 0), r#"{"products":[{"id":1},{"id":3}]}"#, &[]);
    assert_eq!(ran.flat(), []);
}

/// What `need` says about each outcome of a nullable leaf. A null that was encoded is still a
/// null, and a failure is still a failure, though both are written as `null`.
#[test]
fn a_need_tells_null_failure_and_value_apart() {
    struct Tell;
    impl EffectKernel for Tell {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            for row in 0..frame.len() {
                let told = match frame.need(0, row) {
                    Needed::Null => "null".to_owned(),
                    Needed::Failed => continue,
                    Needed::Value(json) => format!("value {}", std::str::from_utf8(json.as_bytes()).unwrap()),
                    Needed::Object => "object".to_owned(),
                };
                let _ = frame.at(row).leaf(|sink| told.emit(sink));
            }
        }
    }
    for ty in [Ty::INT, Ty::INT.non_null()] {
        let (built, query) = product_plan(|b, product| {
            let weight = b.field(product, "weight", ty, weight).hidden().id();
            let told = b.field(product, "told", Ty::STRING, Tell).id();
            b.needs(told, weight);
        });
        // For a non-null field a null is itself a failure.
        let failed = [1, 2].map(|row| format!(r#"`told` could not be resolved because `weight` failed @ ["products",{row},"told"]"#));
        let (third, failed) = if ty == Ty::INT { (r#""null""#, &failed[..1]) } else { ("null", &failed[..]) };
        let expected = format!(r#"{{"products":[{{"told":"value 10"}},{{"told":null}},{{"told":{third}}}]}}"#);
        check(&run(&built, query, &products(&[1, 2, 3]).0), &expected, &failed.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

/// A failed requirement that is not in the output has no path of its own. The dependent fails
/// at its own path, for that row only.
#[test]
fn a_failed_need_fails_the_dependent_at_its_own_path() {
    let error = r#"`est` could not be resolved because `weight` failed @ ["products",1,"est"]"#;
    for (ty, expected) in [
        (Ty::INT, r#"{"products":[{"est":20},{"est":null},{"est":0}]}"#),
        (Ty::INT.non_null(), r#"{"products":[{"est":20},null,{"est":0}]}"#),
    ] {
        let (built, query) = product_plan(|b, product| {
            let weight = b.field(product, "weight", Ty::INT, weight).hidden().id();
            let estimate = b.field(product, "est", ty, Estimate).id();
            b.needs(estimate, weight);
        });
        check(&run(&built, query, &products(&[1, 2, 3]).0), expected, &[error]);
    }
}

/// The dependent starts once, when the whole column is there.
#[test]
fn a_dependent_waits_for_the_whole_needed_column() {
    let (built, query) = product_plan(|b, product| {
        let weight = b.field(product, "weight", Ty::INT, slow_weight).id();
        let estimate = b.field(product, "est", Ty::INT, Estimate).id();
        b.needs(estimate, weight);
    });
    let (rows, ran, gate) = products(&[1, 4]);
    let mut task = Task::new(built.execute(query, &rows, Request::default()));
    task.expect_parked();
    gate.open(4);
    task.expect_parked();
    assert_eq!(ran.flat(), [4], "`est` must not start on half a column");
    gate.open(1);
    check(&task.expect_done(), r#"{"products":[{"weight":10,"est":20},{"weight":40,"est":80}]}"#, &[]);
    assert_eq!(ran.flat(), [4, 1, -1]);
}

/// Needs chain: `est2` needs `est`, which needs `weight`. Only `est2` is selected.
#[test]
fn needs_chain_through_hidden_fields() {
    let (built, query) = product_plan(|b, product| {
        let last = b.field(product, "est2", Ty::INT, Estimate).id();
        let middle = b.field(product, "est", Ty::INT, Estimate).hidden().id();
        let first = b.field(product, "weight", Ty::INT, weight).hidden().id();
        b.needs(last, middle);
        b.needs(middle, first);
    });
    check(&run(&built, query, &products(&[1]).0), r#"{"products":[{"est2":40}]}"#, &[]);
}

// ---- Conditions on effects --------------------------------------------------------------

struct People {
    users: Vec<User>,
}

fn people() -> People {
    People { users: [1, 2].map(|id| User { id, name: format!("u{id}") }).to_vec() }
}

async fn stamp(_: &People) -> i64 {
    7
}

/// `{ stamp  users { name  hello @include(if: $x) } }`. What is stored is decided per plan, so
/// the users are gathered into a frame whether or not `hello` is included, unless the list
/// itself is excluded.
#[test]
fn an_excluded_effect_does_not_run() {
    for on_list in [false, true] {
        let mut b = Operation::builder();
        let (query, user) = (b.position(), b.position());
        b.field(query, "stamp", Ty::INT, stamp);
        let users = b.field(query, "users", user.list(), by_ref(|r: &People| &r.users[..]));
        if on_list {
            // The whole field is conditional, and so is everything below it.
            users.when(When::bit(0));
        }
        b.field(user, "name", Ty::STRING, user_name);
        b.field(user, "hello", Ty::STRING, hello).when(When::bit(0));
        let built = b.build();

        let ran = Ran::default();
        let context = Context::new().with(ran.clone());
        let (response, frames) = run_counted(&built, query, &people(), &context, 0);
        check(&response, if on_list { r#"{"stamp":7}"# } else { r#"{"stamp":7,"users":[{"name":"u1"},{"name":"u2"}]}"# }, &[]);
        assert_eq!(frames[user.pos().index()], usize::from(!on_list));
        assert_eq!(ran.0.flat(), []);

        let (response, frames) = run_counted(&built, query, &people(), &context, X);
        check(&response, r#"{"stamp":7,"users":[{"name":"u1","hello":"hi 1"},{"name":"u2","hello":"hi 2"}]}"#, &[]);
        assert_eq!(frames[user.pos().index()], 1);
        assert_eq!(ran.0.flat(), [1, 2]);
    }
}

/// With the only effect switched off nothing is waited for: the first poll completes the request.
#[test]
fn a_request_whose_effects_are_all_excluded_is_only_written() {
    let mut b = Operation::builder();
    let query = b.position();
    b.field(query, "a", Ty::INT, a_effect).when(When::bit(0));
    b.field(query, "b", Ty::INT, two).when(When::bit(1));
    let built = b.build();
    for (conditions, expected) in [(0, "{}"), (Y, r#"{"b":2}"#), (X, r#"{"a":1}"#)] {
        let (row, context) = (Row::default(), Context::new());
        let request = Request { conditions, ..Request::new(&context) };
        let Poll::Ready(response) = Task::new(built.execute(query, &row, request)).poll() else {
            panic!("the request waited");
        };
        check(&response, expected, &[]);
    }
}

/// `{ users @include(if: $x) { hello }  stamp  users { hello } }`: a pure list whose children
/// are gathered, in two places.
#[test]
fn a_gathered_list_with_two_occurrences() {
    let mut b = Operation::builder();
    let (query, user) = (b.position(), b.position());
    let users = b.field(query, "users", user.list(), by_ref(|r: &People| &r.users[..])).when(When::bit(0)).id();
    b.field(query, "stamp", Ty::INT, stamp);
    b.also(users, When::ALWAYS);
    b.field(user, "hello", Ty::STRING, hello);
    let built = b.build();
    let list = r#""users":[{"hello":"hi 1"},{"hello":"hi 2"}]"#;
    for (conditions, expected) in [(0, format!(r#"{{"stamp":7,{list}}}"#)), (X, format!(r#"{{{list},"stamp":7}}"#))] {
        let ran = Ran::default();
        let (response, frames) = run_counted(&built, query, &people(), &Context::new().with(ran.clone()), conditions);
        check(&response, &expected, &[]);
        assert_eq!((frames[user.pos().index()], ran.0.flat()), (1, vec![1, 2]));
    }
}

// ---- One effect, several fields ---------------------------------------------------------

/// Fills `inStock` and `reviewCount` in one call, and records which it was asked for.
struct Gateway;

impl EffectKernel for Gateway {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        let ids: Vec<i64> = (0..frame.len()).map(|row| frame.row(row).get::<Product>().id).collect();
        let ran = frame.row(0).get::<Product>().ran.clone();
        let asked = [i64::from(frame.wanted()), i64::from(frame.provided(0).wanted())];
        frame.once(
            async move {
                ran.record(&asked);
                Pause(2).await;
                ids.iter().map(|id| (id % 2 == 1, id * 100)).collect::<Vec<_>>()
            },
            |frame, results| {
                for (row, (in_stock, reviews)) in results.into_iter().enumerate() {
                    if frame.wanted() {
                        let _ = frame.at(row).leaf(|sink| in_stock.emit(sink));
                    }
                    let mut provided = frame.provided(0);
                    let _ = if reviews == 200 { provided.at(row).fail("no reviews") } else { provided.at(row).leaf(|sink| reviews.emit(sink)) };
                }
            },
        );
    }
}

#[test]
fn one_call_fills_the_selected_ones_of_two_fields() {
    let (built, query) = product_plan(|b, product| {
        let own = b.field(product, "inStock", Ty::BOOLEAN, Gateway).when(When::bit(0)).id();
        b.field(product, "id", Ty::INT, |p: &Product| p.id);
        b.provided(product, "reviewCount", Ty::INT, own).when(When::bit(1));
    });
    let error = &[r#"no reviews @ ["products",1,"reviewCount"]"#][..];
    for (conditions, expected, errors, calls) in [
        (
            X | Y,
            r#"{"products":[{"inStock":true,"id":1,"reviewCount":100},{"inStock":false,"id":2,"reviewCount":null}]}"#,
            error,
            vec![vec![1, 1]],
        ),
        (X, r#"{"products":[{"inStock":true,"id":1},{"inStock":false,"id":2}]}"#, &[], vec![vec![1, 0]]),
        (Y, r#"{"products":[{"id":1,"reviewCount":100},{"id":2,"reviewCount":null}]}"#, error, vec![vec![0, 1]]),
        (0, r#"{"products":[{"id":1},{"id":2}]}"#, &[], vec![]),
    ] {
        let (rows, ran, _) = products(&[1, 2]);
        check(&run_with(&built, query, &rows, &Context::new(), conditions), expected, errors);
        assert_eq!(ran.get(), calls);
    }
}

/// An effect needs a field that another effect provides, and that nobody selected.
#[test]
fn a_provided_field_can_be_needed() {
    let (built, query) = product_plan(|b, product| {
        let own = b.field(product, "inStock", Ty::BOOLEAN, Gateway).hidden().id();
        let reviews = b.provided(product, "reviewCount", Ty::INT, own).hidden().id();
        let estimate = b.field(product, "est", Ty::INT, Estimate).id();
        b.needs(estimate, reviews);
    });
    let (rows, ran, _) = products(&[1, 3]);
    check(&run(&built, query, &rows), r#"{"products":[{"est":200},{"est":600}]}"#, &[]);
    assert_eq!(ran.get(), [vec![0, 1], vec![-1]]);
}

/// Reads its need like `Estimate` and also provides the weight's double as a second field.
struct NeedsAndProvides;

impl EffectKernel for NeedsAndProvides {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let found = matches!(frame.need(0, row), Needed::Value(_));
            if frame.wanted() {
                let _ = frame.at(row).leaf(|sink| found.emit(sink));
            }
            let _ = frame.provided(0).at(row).leaf(|sink| found.emit(sink));
        }
    }
}

/// The effect runs for a provided field only; what the effect needs must still be computed.
#[test]
fn an_effect_that_runs_only_for_a_provided_field_gets_its_needs() {
    let (built, query) = product_plan(|b, product| {
        let weight = b.field(product, "weight", Ty::INT, weight).hidden().id();
        let own = b.field(product, "own", Ty::BOOLEAN, NeedsAndProvides).when(When::bit(0)).id();
        b.provided(product, "other", Ty::BOOLEAN, own);
        b.needs(own, weight);
    });
    let run = |conditions| run_with(&built, query, &products(&[1]).0, &Context::new(), conditions);
    check(&run(X), r#"{"products":[{"own":true,"other":true}]}"#, &[]);
    check(&run(0), r#"{"products":[{"other":true}]}"#, &[]);
}
