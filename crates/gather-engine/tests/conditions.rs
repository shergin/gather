//! Occurrences and their conditions, hidden and needed fields, and effects that provide
//! several fields.

mod common;

use std::sync::Arc;

use common::*;
use gather_engine::*;

fn when(conditions: &[u32]) -> Request<'static> {
    conditions.iter().fold(Request::default(), |request, bit| request.condition(*bit))
}

struct Row {
    log: Log,
}

// ---- Occurrences ------------------------------------------------------------------------

fn a(schema: &mut Schema, query: Pos, effectful: bool) -> FieldRef<'_> {
    fn write(row: &Row, s: &mut Sink) -> Flow {
        row.log.push(1);
        s.int(1)
    }
    if effectful { schema.effect(query, "a", Ty::INT, effect_leaf(write)) } else { schema.pure(query, "a", Ty::INT, leaf(write)) }
}

fn b(schema: &mut Schema, query: Pos) {
    schema.pure(query, "b", Ty::INT, leaf(|_: &Row, s| s.int(2)));
}

/// `{ a @include(if: $x)  b  a }`
#[test]
fn a_field_is_emitted_at_its_first_included_occurrence_and_runs_once() {
    for effectful in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Row>();
        let field = a(&mut schema, query, effectful).when(When::bit(0)).id();
        b(&mut schema, query);
        schema.plan.also(field, When::ALWAYS);
        let ready = schema.finish();
        for (conditions, expected) in [(&[][..], r#"{"b":2,"a":1}"#), (&[0], r#"{"a":1,"b":2}"#)] {
            let row = Row { log: Log::default() };
            check(&ready.run_with(query, &row, when(conditions)), expected, &[]);
            assert_eq!(row.log.get(), [1], "`a` runs once");
        }
    }
}

/// `{ a @include(if: $x)  b  a @include(if: $y) }`
#[test]
fn a_field_with_no_included_occurrence_does_not_run() {
    for effectful in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Row>();
        let field = a(&mut schema, query, effectful).when(When::bit(0)).id();
        b(&mut schema, query);
        schema.plan.also(field, When::bit(62));
        let ready = schema.finish();
        for (conditions, expected, runs) in [
            (&[][..], r#"{"b":2}"#, 0),
            (&[0], r#"{"a":1,"b":2}"#, 1),
            (&[62], r#"{"b":2,"a":1}"#, 1),
            (&[0, 62], r#"{"a":1,"b":2}"#, 1),
        ] {
            let row = Row { log: Log::default() };
            check(&ready.run_with(query, &row, when(conditions)), expected, &[]);
            assert_eq!(row.log.get().len(), runs);
        }
    }
}

#[test]
fn an_object_whose_fields_are_all_excluded_is_empty() {
    let mut schema = Schema::new();
    let query = schema.position::<Row>();
    let _ = a(&mut schema, query, true).when(When::bit(0));
    check(&schema.finish().run(query, &Row { log: Log::default() }), "{}", &[]);
}

/// `{ row @include(if: $x) { a }  b  row { a } }`: a gathered field with two occurrences.
#[test]
fn a_gathered_field_with_two_occurrences_runs_once() {
    struct Root(Row);
    let mut schema = Schema::new();
    let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
    let field = schema.pure(query, "row", Ty::OBJECT, object(|r: &Root| &r.0)).child(row).when(When::bit(0)).id();
    schema.pure(query, "b", Ty::INT, leaf(|_: &Root, s| s.int(2)));
    schema.plan.also(field, When::ALWAYS);
    let _ = a(&mut schema, row, true);
    let ready = schema.finish();
    for (conditions, expected) in [(&[][..], r#"{"b":2,"row":{"a":1}}"#), (&[0], r#"{"row":{"a":1},"b":2}"#)] {
        let root = Root(Row { log: Log::default() });
        check(&ready.run_with(query, &root, when(conditions)), expected, &[]);
        assert_eq!(root.0.log.get(), [1]);
    }
}

/// An excluded field of objects, and everything below it, does not run.
#[test]
fn an_excluded_field_opens_no_frame_below_it() {
    struct Root(Row);
    let mut schema = Schema::new();
    let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
    let _ = schema.pure(query, "row", Ty::OBJECT, object(|r: &Root| &r.0)).child(row).when(When::bit(0));
    let _ = a(&mut schema, row, true);
    let (ready, root, frames) = (schema.finish(), Root(Row { log: Log::default() }), Frames::default());
    check(&ready.run_with(query, &root, Request::default().observer(&frames)), "{}", &[]);
    assert_eq!((frames.at(row), root.0.log.get()), (vec![], vec![]));
}

// ---- Needs ------------------------------------------------------------------------------

struct Product {
    id: i64,
    log: Log,
    gate: Arc<Gate>,
}

struct Products(Vec<Product>);

fn products(ids: &[i64]) -> (Products, Log, Arc<Gate>) {
    let (log, gate) = (Log::default(), Gate::new());
    (Products(ids.iter().map(|&id| Product { id, log: log.clone(), gate: gate.clone() }).collect()), log, gate)
}

fn product_plan(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, product) = (schema.position::<Products>(), schema.position::<Product>());
    schema.pure(query, "products", Ty::OBJECT.list(), list(|r: &Products| &r.0[..])).child(product);
    fields(&mut schema, product);
    (schema.finish(), query)
}

/// Product 1 weighs 10, product 2 fails, product 3 has no weight.
fn weight() -> impl EffectKernel {
    effect_leaf(|p: &Product, s| {
        p.log.push(p.id);
        match p.id {
            2 => s.error("scale broken"),
            3 => s.null(),
            id => s.int(id * 10),
        }
    })
}

fn number(json: &Encoded<'_>) -> i64 {
    std::str::from_utf8(json.as_bytes()).unwrap().parse().unwrap()
}

/// Twice what it needs, 0 without it. Logs -1 when it starts.
fn estimate() -> impl EffectKernel {
    effect(|frame, _| {
        frame.row(0).get::<Product>().log.push(-1);
        for row in 0..frame.len() {
            let weight = match frame.need(0, row) {
                Needed::Value(json) => number(&json),
                Needed::Null => 0,
                // The row is failed already.
                Needed::Failed => continue,
                Needed::Object => panic!("a weight is a leaf"),
            };
            let _ = frame.at(row).leaf(|s| s.int(weight * 2));
        }
    })
    .on::<Product>()
}

/// `{ products { weight @include(if: $x)  est } }`, the two fields added in either order.
#[test]
fn a_needed_field_that_is_excluded_still_runs_and_is_not_emitted() {
    for needed_first in [true, false] {
        let (ready, query) = product_plan(|schema, product| {
            let selected = |schema: &mut Schema| schema.effect(product, "weight", Ty::INT, weight()).when(When::bit(0)).id();
            let before = needed_first.then(|| selected(schema));
            let est = schema.effect(product, "est", Ty::INT, estimate()).id();
            let needed = before.unwrap_or_else(|| selected(schema));
            schema.plan.needs(est, needed);
        });
        let (root, log, _) = products(&[1, 4]);
        check(&ready.run(query, &root), r#"{"products":[{"est":20},{"est":80}]}"#, &[]);
        assert_eq!(log.get(), [1, 4, -1]);
        let expected = if needed_first { r#"{"products":[{"weight":10,"est":20}]}"# } else { r#"{"products":[{"est":20,"weight":10}]}"# };
        check(&ready.run_with(query, &products(&[1]).0, when(&[0])), expected, &[]);
    }
}

#[test]
fn a_hidden_field_runs_only_when_an_effect_that_needs_it_does() {
    let (ready, query) = product_plan(|schema, product| {
        let weight = schema.effect(product, "weight", Ty::INT, weight()).hidden().id();
        let est = schema.effect(product, "est", Ty::INT, estimate()).when(When::bit(0)).id();
        schema.plan.needs(est, weight);
        schema.pure(product, "id", Ty::INT, leaf(|p: &Product, s| s.int(p.id)));
    });
    let (root, log, _) = products(&[1, 3]);
    check(&ready.run_with(query, &root, when(&[0])), r#"{"products":[{"est":20,"id":1},{"est":0,"id":3}]}"#, &[]);
    assert_eq!(log.get(), [1, 3, -1]);
    let (root, log, _) = products(&[1, 3]);
    check(&ready.run(query, &root), r#"{"products":[{"id":1},{"id":3}]}"#, &[]);
    assert_eq!(log.get(), []);
}

#[test]
fn a_failed_need_fails_the_dependent_at_its_own_path() {
    let error = r#"`est` could not be resolved because `weight` failed @ ["products",1,"est"]"#;
    for (ty, expected) in [
        (Ty::INT, r#"{"products":[{"est":20},{"est":null},{"est":0}]}"#),
        (Ty::INT.non_null(), r#"{"products":[{"est":20},null,{"est":0}]}"#),
    ] {
        let (ready, query) = product_plan(|schema, product| {
            let weight = schema.effect(product, "weight", Ty::INT, weight()).hidden().id();
            let est = schema.effect(product, "est", ty, estimate()).id();
            schema.plan.needs(est, weight);
        });
        check(&ready.run(query, &products(&[1, 2, 3]).0), expected, &[error]);
    }
}

/// For a non-null field, a null is itself a failure. A row for which the needed field failed is
/// failed before the effect starts.
#[test]
fn a_need_tells_null_failure_value_and_object_apart() {
    fn tell() -> impl EffectKernel {
        effect(|frame, _| {
            for row in 0..frame.len() {
                let told = match frame.need(0, row) {
                    Needed::Null => "null".to_owned(),
                    Needed::Failed => continue,
                    Needed::Value(json) => format!("value {}", number(&json)),
                    Needed::Object => "object".to_owned(),
                };
                let _ = frame.at(row).leaf(|s| s.str(&told));
            }
        })
    }
    let failed = |row| format!(r#"`told` could not be resolved because `weight` failed @ ["products",{row},"told"]"#);
    for (ty, third, errors) in [(Ty::INT, r#""null""#, vec![failed(1)]), (Ty::INT.non_null(), "null", vec![failed(1), failed(2)])] {
        let (ready, query) = product_plan(|schema, product| {
            let weight = schema.effect(product, "weight", ty, weight()).hidden().id();
            let told = schema.effect(product, "told", Ty::STRING, tell()).id();
            schema.plan.needs(told, weight);
        });
        let expected = format!(r#"{{"products":[{{"told":"value 10"}},{{"told":null}},{{"told":{third}}}]}}"#);
        check(&ready.run(query, &products(&[1, 2, 3]).0), &expected, &errors.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let (ready, query) = product_plan(|schema, product| {
        let same = schema.position::<Product>();
        let itself = effect(|frame, _| {
            let product = frame.row(0).get::<Product>();
            let _ = frame.at(0).one(product);
        });
        let itself = schema.effect(product, "self", Ty::OBJECT, itself).child(same).hidden().id();
        let told = schema.effect(product, "told", Ty::STRING, tell()).id();
        schema.plan.needs(told, itself);
    });
    check(&ready.run(query, &products(&[1]).0), r#"{"products":[{"told":"object"}]}"#, &[]);
}

/// A null at a non-null field is a failure whichever way it is reported, and at a nullable one it
/// is a null.
#[test]
fn a_null_reads_the_same_however_it_was_reported() {
    type Report = for<'d, 's> fn(&mut Frame<'d, 's>, usize);
    let ways: [Report; 4] = [
        |frame, row| drop(frame.at(row).null()),
        |frame, row| drop(frame.at(row).leaf(|s| s.null())),
        |frame, row| _ = frame.at(row).null(),
        |frame, row| drop(frame.at(row).raw("null")),
    ];
    for (way, report) in ways.into_iter().enumerate() {
        for ty in [Ty::INT, Ty::OBJECT, Ty::INT.list(), Ty::INT.non_null().list()] {
            for (ty, told) in [(ty, r#""null""#), (ty.non_null(), "null")] {
                let (ready, query) = product_plan(|schema, product| {
                    let below = schema.position::<Product>();
                    let null = effect(move |frame, _| (0..frame.len()).for_each(|row| report(frame, row)));
                    let null = schema.effect(product, "null", ty, null);
                    let null = if ty.is_object() { null.child(below) } else { null }.hidden().id();
                    let reader = schema.effect(product, "told", Ty::STRING, tell_need()).id();
                    schema.plan.needs(reader, null);
                });
                let response = ready.run(query, &products(&[1, 2]).0);
                let expected = format!(r#"{{"products":[{{"told":{told}}},{{"told":{told}}}]}}"#);
                assert_eq!(std::str::from_utf8(&response.data).unwrap(), expected, "way {way} at `{ty}`");
                let failed = "`told` could not be resolved because `null` failed";
                let errors: Vec<&str> = response.errors.iter().map(|error| &*error.message).collect();
                assert_eq!(errors, if ty.nullable(0) { vec![] } else { vec![failed; 2] }, "way {way} at `{ty}`");
            }
        }
    }
}

/// Writes what the first field that the effect needs holds for each row for which it did not fail.
fn tell(frame: &mut Frame<'_, '_>) {
    for row in 0..frame.len() {
        let told = match frame.need(0, row) {
            Needed::Null => "null".to_owned(),
            Needed::Failed => continue,
            Needed::Value(json) => format!("value {}", std::str::from_utf8(json.as_bytes()).unwrap().replace('"', "'")),
            Needed::Object => "object".to_owned(),
        };
        let _ = frame.at(row).leaf(|s| s.str(&told));
    }
}

fn tell_need() -> impl EffectKernel {
    effect(|frame, _| tell(frame))
}

/// Reports the rows with an odd id, now or after a while, and says nothing of the others.
fn odd_ones(yields: usize) -> impl EffectKernel {
    effect(move |frame, _| {
        frame.each(
            move |row| {
                let id = row.get::<Product>().id;
                async move {
                    yield_times(yields).await;
                    id
                }
            },
            |frame, row, id| {
                if id % 2 == 1 {
                    let _ = frame.at(row).leaf(|s| s.int(id));
                }
            },
        );
    })
}

/// The effect starts once nothing is left that could report the missing rows. Those are failed, and
/// it reads the value for the others.
#[test]
fn a_dependent_of_a_field_that_is_not_reported_starts_anyway() {
    for yields in [0, 2] {
        let starts = Log::default();
        let log = starts.clone();
        let (ready, query) = product_plan(|schema, product| {
            let some = schema.effect(product, "some", Ty::INT, odd_ones(yields)).id();
            let told = effect(move |frame, _| {
                log.push(frame.len() as i64);
                tell(frame);
            });
            let told = schema.effect(product, "told", Ty::STRING, told).id();
            schema.plan.needs(told, some);
        });
        let data = concat!(
            r#"{"products":[{"some":1,"told":"value 1"},{"some":null,"told":null},"#,
            r#"{"some":3,"told":"value 3"},{"some":null,"told":null}]}"#
        );
        let errors: Vec<String> = [1, 3]
            .into_iter()
            .flat_map(|row| {
                let own = format!(r#"field `some` was not resolved @ ["products",{row},"some"]"#);
                [own, format!(r#"`told` could not be resolved because `some` failed @ ["products",{row},"told"]"#)]
            })
            .collect();
        check(&ready.run(query, &products(&[1, 2, 3, 4]).0), data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(starts.get(), [4], "it starts once, on the whole frame");
    }
}

/// `last` needs `middle`, which needs a field that is not reported for the second row. `middle`
/// reports the first row once it has started, so `last` waits for it and finds that value.
fn check_chain_behind_a_field_that_is_not_reported(order: [&str; 3]) {
    let (ready, query) = product_plan(|schema, product| {
        let ids = order.map(|key| match key {
            "some" => schema.effect(product, key, Ty::INT, odd_ones(0)).hidden().id(),
            key => schema.effect(product, key, Ty::STRING, tell_need()).id(),
        });
        let find = |key: &str| ids[order.iter().position(|known| *known == key).unwrap()];
        schema.plan.needs(find("last"), find("middle"));
        schema.plan.needs(find("middle"), find("some"));
    });
    let selected: Vec<&str> = order.into_iter().filter(|key| *key != "some").collect();
    let row = |values: [&str; 2]| {
        let fields = selected.iter().map(|key| format!(r#""{key}":{}"#, values[usize::from(*key == "last")]));
        format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
    };
    let data = format!(r#"{{"products":[{},{}]}}"#, row([r#""value 1""#, r#""value 'value 1'""#]), row(["null", "null"]));
    let errors = selected.iter().map(|key| {
        let needed = if *key == "last" { "middle" } else { "some" };
        format!(r#"`{key}` could not be resolved because `{needed}` failed @ ["products",1,"{key}"]"#)
    });
    let errors: Vec<String> = errors.collect();
    check(&ready.run(query, &products(&[1, 2]).0), &data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_chain_behind_a_field_that_is_not_reported_starts_in_order() {
    check_chain_behind_a_field_that_is_not_reported(["last", "middle", "some"]);
}

#[test]
fn a_chain_declared_in_the_order_of_its_needs_starts_in_order_too() {
    check_chain_behind_a_field_that_is_not_reported(["some", "middle", "last"]);
}

#[test]
fn a_dependent_waits_for_the_whole_needed_column() {
    let (ready, query) = product_plan(|schema, product| {
        let slow = effect(|frame, _| {
            frame.each(
                |row| {
                    let p: &Product = row.get();
                    async move {
                        p.gate.wait(p.id).await;
                        p.log.push(p.id);
                        p.id
                    }
                },
                |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
            );
        });
        let weight = schema.effect(product, "weight", Ty::INT, slow).id();
        let est = schema.effect(product, "est", Ty::INT, estimate()).id();
        schema.plan.needs(est, weight);
    });
    let (root, log, gate) = products(&[1, 4]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    request.expect_parked();
    gate.open(4);
    request.expect_parked();
    assert_eq!(log.get(), [4], "`est` does not start on half a column");
    gate.open(1);
    check(&request.expect_done(), r#"{"products":[{"weight":1,"est":2},{"weight":4,"est":8}]}"#, &[]);
    assert_eq!(log.get(), [4, 1, -1]);
}

#[test]
fn needs_chain_through_hidden_fields() {
    let (ready, query) = product_plan(|schema, product| {
        let last = schema.effect(product, "est2", Ty::INT, estimate()).id();
        let middle = schema.effect(product, "est", Ty::INT, estimate()).hidden().id();
        let first = schema.effect(product, "weight", Ty::INT, weight()).hidden().id();
        schema.plan.needs(last, middle);
        schema.plan.needs(middle, first);
    });
    check(&ready.run(query, &products(&[1]).0), r#"{"products":[{"est2":40}]}"#, &[]);
}

// ---- One effect, several fields ---------------------------------------------------------

/// Fills `inStock`, and `reviews` as a provided field. Logs which of the two it was asked for.
fn gateway() -> impl EffectKernel {
    effect(|frame, _| {
        let log = &frame.row(0).get::<Product>().log;
        log.push(i64::from(frame.wanted()) * 10 + i64::from(frame.provided(0).wanted()));
        let ids: Vec<i64> = (0..frame.len()).map(|row| frame.row(row).get::<Product>().id).collect();
        frame.once(
            async move {
                yield_times(2).await;
                ids
            },
            |frame, ids| {
                for (row, id) in ids.into_iter().enumerate() {
                    if frame.wanted() {
                        let _ = frame.at(row).leaf(|s| s.bool(id % 2 == 1));
                    }
                    // What is yielded for a field that is not selected goes nowhere.
                    let mut reviews = frame.provided(0);
                    let _ = if id == 2 { reviews.at(row).fail("no reviews") } else { reviews.at(row).leaf(|s| s.int(id * 100)) };
                }
            },
        );
    })
    .on::<Product>()
}

#[test]
fn one_effect_fills_the_selected_ones_of_two_fields() {
    let (ready, query) = product_plan(|schema, product| {
        let own = schema.effect(product, "inStock", Ty::BOOLEAN, gateway()).when(When::bit(0)).id();
        schema.pure(product, "id", Ty::INT, leaf(|p: &Product, s| s.int(p.id)));
        let _ = schema.plan.provided(product, "reviews", Ty::INT, own).when(When::bit(1));
    });
    let error = &[r#"no reviews @ ["products",1,"reviews"]"#][..];
    let both = r#"{"products":[{"inStock":true,"id":1,"reviews":100},{"inStock":false,"id":2,"reviews":null}]}"#;
    for (conditions, expected, errors, calls) in [
        (&[0, 1][..], both, error, &[11][..]),
        (&[0], r#"{"products":[{"inStock":true,"id":1},{"inStock":false,"id":2}]}"#, &[], &[10]),
        (&[1], r#"{"products":[{"id":1,"reviews":100},{"id":2,"reviews":null}]}"#, error, &[1]),
        (&[], r#"{"products":[{"id":1},{"id":2}]}"#, &[], &[]),
    ] {
        let (root, log, _) = products(&[1, 2]);
        check(&ready.run_with(query, &root, when(conditions)), expected, errors);
        assert_eq!(log.get(), calls);
    }
}

#[test]
fn a_provided_field_can_be_needed() {
    let (ready, query) = product_plan(|schema, product| {
        let own = schema.effect(product, "inStock", Ty::BOOLEAN, gateway()).hidden().id();
        let reviews = schema.plan.provided(product, "reviews", Ty::INT, own).hidden().id();
        let est = schema.effect(product, "est", Ty::INT, estimate()).id();
        schema.plan.needs(est, reviews);
    });
    let (root, log, _) = products(&[1, 3]);
    check(&ready.run(query, &root), r#"{"products":[{"est":200},{"est":600}]}"#, &[]);
    assert_eq!(log.get(), [1, -1]);
}

/// What an effect needs is computed also when the effect runs for a provided field only.
#[test]
fn an_effect_that_runs_only_for_a_provided_field_gets_its_needs() {
    let (ready, query) = product_plan(|schema, product| {
        let weight = schema.effect(product, "weight", Ty::INT, weight()).hidden().id();
        let own = effect(|frame, _| {
            let found = matches!(frame.need(0, 0), Needed::Value(_));
            if frame.wanted() {
                let _ = frame.at(0).leaf(|s| s.bool(found));
            }
            let _ = frame.provided(0).at(0).leaf(|s| s.bool(found));
        });
        let own = schema.effect(product, "own", Ty::BOOLEAN, own).when(When::bit(0)).id();
        schema.plan.provided(product, "other", Ty::BOOLEAN, own);
        schema.plan.needs(own, weight);
    });
    check(&ready.run_with(query, &products(&[1]).0, when(&[0])), r#"{"products":[{"own":true,"other":true}]}"#, &[]);
    check(&ready.run(query, &products(&[1]).0), r#"{"products":[{"other":true}]}"#, &[]);
}
