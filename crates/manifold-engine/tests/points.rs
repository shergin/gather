//! Points: what the work of a request costs in the terms of its schema, and a budget of them.
//! The other limits are in `limits.rs`.

mod common;

use std::sync::{Arc, Mutex};
use std::task::Poll;

use common::*;
use manifold_engine::*;

const SPENT: &str = "the request had not enough points left";
const STOPPED: &str = "the request was stopped";
const FULL: &str = "the request had gathered as many objects as its budget allows";

/// Every object of these tests.
struct Node {
    id: i64,
    kids: Vec<Node>,
}

/// An object with a kid for each of `ids`.
fn node(id: i64, ids: &[i64]) -> Node {
    Node { id, kids: ids.iter().map(|&id| Node { id, kids: vec![] }).collect() }
}

/// The error of field `name` that was not resolved because of `why`.
fn cut(name: &str, why: &str, path: &str) -> String {
    format!("Cut: field `{name}` was not resolved: {why} @ {path}")
}

/// The error of field `name` of the root.
fn root_cut(name: &str, why: &str) -> String {
    cut(name, why, &format!(r#"["{name}"]"#))
}

/// The error of field `name` of kid `kid`.
fn kid_cut(kid: usize, name: &str, why: &str) -> String {
    cut(name, why, &format!(r#"["kids",{kid},"{name}"]"#))
}

/// Compares the whole response. Every error is listed.
#[track_caller]
fn answers(response: &Response, data: &str, errors: &[String], why: Option<Cut>, spent: u64) {
    let found: Vec<String> = response.errors.iter().map(|error| format!("{:?}: {} @ {}", error.kind, error.message, error.path_json())).collect();
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), data);
    assert_eq!(found, errors);
    assert_eq!((response.cut, response.spent, response.unlisted), (why, spent, 0));
}

fn points(points: u64) -> Request<'static> {
    Request::default().budget(Budget { points, ..Budget::UNLIMITED })
}

// ---- Kernels ----------------------------------------------------------------------------

/// `kids`, pure.
fn kids() -> impl PureKernel {
    list(|n: &Node| &n.kids[..])
}

/// The id of every row, at once. Logs `name` when it is called.
fn call(log: &Log, name: i64) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, _| {
        log.push(name);
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Node>().id;
            let _ = frame.at(row).leaf(|s| s.int(id));
        }
    })
}

/// `{ kids { <fields> } }`.
fn kids_plan(item: Ty, fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "kids", item.list(), kids()).child(kid);
    fields(&mut schema, kid);
    (schema.build(), root)
}

// ---- What is spent ----------------------------------------------------------------------

/// Cost times parents, over the effects that started. A bound that is not reached changes
/// nothing.
#[test]
fn what_is_spent_is_the_cost_of_every_parent() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.effect(root, "own", Ty::INT, call(&log, 1)).cost(7);
    schema.pure(root, "kids", Ty::OBJECT.list(), kids()).child(kid);
    schema.effect(kid, "a", Ty::INT, call(&log, 2)).cost(2);
    schema.effect(kid, "b", Ty::INT, call(&log, 3)).cost(5).cost(0);
    schema.effect(kid, "c", Ty::INT, call(&log, 4));
    let (ready, tree) = (schema.build(), node(9, &[1, 2, 3]));
    let whole = r#"{"own":9,"kids":[{"a":1,"b":1,"c":1},{"a":2,"b":2,"c":2},{"a":3,"b":3,"c":3}]}"#;
    for request in [Request::default(), points(13), points(1_000)] {
        answers(&ready.run_with(root, &tree, request), whole, &[], None, 7 + 3 * 2);
    }
    assert_eq!(log.get(), [1, 2, 3, 4].repeat(3));
}

/// A plan without costs spends nothing, and needs no points.
#[test]
fn what_has_no_cost_is_free() {
    let log = Log::default();
    let (effects, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.effect(kid, "a", Ty::INT, call(&log, 1));
        schema.effect(kid, "b", Ty::INT, call(&log, 2)).cost(0);
    });
    let tree = node(0, &[1, 2]);
    for request in [Request::default(), points(0)] {
        answers(&effects.run_with(root, &tree, request), r#"{"kids":[{"a":1,"b":1},{"a":2,"b":2}]}"#, &[], None, 0);
    }
    // Nothing is resolved here at all.
    let (pure, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "id", Ty::INT, leaf(|n: &Node, s| s.int(n.id)));
    });
    answers(&pure.run_with(root, &tree, points(0)), r#"{"kids":[{"id":1},{"id":2}]}"#, &[], None, 0);
}

/// An effect that a condition leaves out, or that nothing needs, does not start.
#[test]
fn what_does_not_start_costs_nothing() {
    let log = Log::default();
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.effect(kid, "on", Ty::INT, call(&log, 1)).when(When::bit(0)).cost(2);
        schema.effect(kid, "off", Ty::INT, call(&log, 2)).when(When::bit(1)).cost(100);
        schema.effect(kid, "unasked", Ty::INT, call(&log, 3)).hidden().cost(1_000);
    });
    let tree = node(0, &[1, 2]);
    answers(&ready.run_with(root, &tree, points(4).condition(0)), r#"{"kids":[{"on":1},{"on":2}]}"#, &[], None, 4);
    assert_eq!(log.get(), [1]);
    answers(&ready.run_with(root, &tree, points(0)), r#"{"kids":[{},{}]}"#, &[], None, 0);
    assert_eq!(log.get(), [1]);
}

/// An effect that fills three fields is charged once for a parent, also when only a provided
/// field is wanted.
#[test]
fn an_effect_is_charged_once_for_all_it_provides() {
    let log = Log::default();
    let starts = log.clone();
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        let all = effect(move |frame, _| {
            starts.push(1);
            for row in 0..frame.len() {
                let _ = frame.at(row).leaf(|s| s.int(1));
                let _ = frame.provided(0).at(row).leaf(|s| s.int(2));
                let _ = frame.provided(1).at(row).leaf(|s| s.int(3));
            }
        });
        let one = schema.effect(kid, "one", Ty::INT, all).when(When::bit(0)).cost(5).id();
        schema.plan.provided(kid, "two", Ty::INT, one);
        schema.plan.provided(kid, "three", Ty::INT.non_null(), one).when(When::bit(0));
    });
    let tree = node(0, &[1, 2]);
    answers(&ready.run_with(root, &tree, points(10).condition(0)), r#"{"kids":[{"one":1,"two":2,"three":3},{"one":1,"two":2,"three":3}]}"#, &[], None, 10);
    answers(&ready.run_with(root, &tree, points(10)), r#"{"kids":[{"two":2},{"two":2}]}"#, &[], None, 10);
    assert_eq!(log.get(), [1, 1]);

    // Without the points, every field it would have filled is unresolved.
    let nulls = [kid_cut(0, "two", SPENT), kid_cut(1, "two", SPENT)];
    answers(&ready.run_with(root, &tree, points(9)), r#"{"kids":[{"two":null},{"two":null}]}"#, &nulls, Some(Cut::Points), 0);
    let response = ready.run_with(root, &tree, points(9).condition(0));
    assert_eq!(response.data, br#"{"kids":[null,null]}"#);
    assert_eq!((response.cut, response.spent), (Some(Cut::Points), 0));
    assert_eq!(log.get(), [1, 1]);
}

/// An effect that waits for a field it needs has cost nothing yet.
#[test]
fn a_waiting_effect_is_charged_when_it_starts() {
    let (gate, log, stop, tree) = (Gate::new(), Log::default(), Stop::new(), node(0, &[1, 2]));
    let waits = gate.clone();
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        let slow = effect(move |frame, _| {
            let gate = waits.clone();
            frame.once(async move { gate.wait(1).await }, |frame, ()| (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|s| s.int(5)))));
        });
        let dependent = schema.effect(kid, "dependent", Ty::INT, call(&log, 1)).cost(4).id();
        let needed = schema.effect(kid, "needed", Ty::INT, slow).cost(3).id();
        schema.plan.needs(dependent, needed);
    });

    let mut stopped = Stepped::new(ready.execute(root, &tree, Request::default().stop(&stop)));
    stopped.expect_parked();
    stop.now();
    let expected = [(0, "dependent"), (0, "needed"), (1, "dependent"), (1, "needed")].map(|(kid, name)| kid_cut(kid, name, STOPPED));
    answers(&stopped.expect_done(), r#"{"kids":[{"dependent":null,"needed":null},{"dependent":null,"needed":null}]}"#, &expected, Some(Cut::Stop), 6);
    assert_eq!(log.get(), [0i64; 0]);

    gate.open(1);
    let whole = r#"{"kids":[{"dependent":1,"needed":5},{"dependent":2,"needed":5}]}"#;
    answers(&ready.run_with(root, &tree, points(14)), whole, &[], None, 14);
    assert_eq!(log.get(), [1]);
    let expected = [0, 1].map(|kid| kid_cut(kid, "dependent", SPENT));
    answers(&ready.run_with(root, &tree, points(13)), r#"{"kids":[{"dependent":null,"needed":5},{"dependent":null,"needed":5}]}"#, &expected, Some(Cut::Points), 6);
    assert_eq!(log.get(), [1]);
}

/// The charge is for every parent in the frame, those among them for which a needed field
/// failed.
#[test]
fn a_parent_whose_need_failed_is_charged_for() {
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        let odd = effect(|frame, _| {
            for row in 0..frame.len() {
                let id = frame.row(row).get::<Node>().id;
                let _ = if id == 1 { frame.at(row).leaf(|s| s.int(id)) } else { frame.at(row).fail("no") };
            }
        });
        let needed = schema.effect(kid, "needed", Ty::INT, odd).hidden().id();
        // Reports the one row whose need is there.
        let dependent = schema.effect(kid, "dependent", Ty::INT, effect(|frame, _| drop(frame.at(0).leaf(|s| s.int(7))))).cost(4).id();
        schema.plan.needs(dependent, needed);
    });
    let response = ready.run(root, &node(0, &[1, 2]));
    assert_eq!(response.data, br#"{"kids":[{"dependent":7},{"dependent":null}]}"#);
    assert_eq!((response.errors.len(), response.cut, response.spent), (1, None, 8));
}

// ---- The boundary -----------------------------------------------------------------------

/// `{ kids { a b } }`: `a` costs 2 and `b` costs 3, for three kids.
#[test]
fn a_request_has_the_points_for_a_frame_or_starts_nothing() {
    let nullable = r#"{"kids":[{"a":1,"b":null},{"a":2,"b":null},{"a":3,"b":null}]}"#;
    let every = |name: &str| [0, 1, 2].map(|kid| kid_cut(kid, name, SPENT)).to_vec();
    let both = [0, 1, 2].map(|kid| [kid_cut(kid, "a", SPENT), kid_cut(kid, "b", SPENT)]).concat();
    let none = r#"{"kids":[{"a":null,"b":null},{"a":null,"b":null},{"a":null,"b":null}]}"#;
    let whole = r#"{"kids":[{"a":1,"b":1},{"a":2,"b":2},{"a":3,"b":3}]}"#;
    let (object, required) = (Ty::OBJECT, Ty::INT.non_null());
    let cases = [
        (15, object, Ty::INT, whole, vec![], &[1, 2][..], 15),
        // One point fewer than `b` takes, and the least that `a` takes.
        (14, object, Ty::INT, nullable, every("b"), &[1], 6),
        (6, object, Ty::INT, nullable, every("b"), &[1], 6),
        // Points for two parents of three are no points for `a`.
        (5, object, Ty::INT, none, both.clone(), &[], 0),
        (0, object, Ty::INT, none, both, &[], 0),
        // The error goes up as any error does.
        (14, object, required, r#"{"kids":[null,null,null]}"#, every("b"), &[1], 6),
        (14, object.non_null(), required, r#"{"kids":null}"#, every("b")[..1].to_vec(), &[1], 6),
    ];
    for (budget, item, b, expected, expected_errors, calls, spent) in cases {
        let log = Log::default();
        let (ready, root) = kids_plan(item, |schema, kid| {
            schema.effect(kid, "a", Ty::INT, call(&log, 1)).cost(2);
            schema.effect(kid, "b", b, call(&log, 2)).cost(3);
        });
        let why = (budget < 15).then_some(Cut::Points);
        answers(&ready.run_with(root, &node(0, &[1, 2, 3]), points(budget)), expected, &expected_errors, why, spent);
        assert_eq!(log.get(), calls, "budget {budget}");
    }
}

/// The product does not wrap, and neither does the sum.
#[test]
fn the_largest_costs_are_counted_in_full() {
    let ids: Vec<i64> = (0..if cfg!(miri) { 10 } else { 1_000 }).collect();
    let (tree, frame) = (node(0, &ids), u64::from(u32::MAX) * ids.len() as u64);
    for (budget, spent, calls) in [(u64::MAX, 2 * frame, 2), (2 * frame, 2 * frame, 2), (2 * frame - 1, frame, 1), (frame - 1, 0, 0)] {
        let log = Log::default();
        let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
            schema.effect(kid, "a", Ty::INT, call(&log, 1)).cost(u32::MAX);
            schema.effect(kid, "b", Ty::INT, call(&log, 2)).cost(u32::MAX);
        });
        let response = ready.run_with(root, &tree, points(budget));
        assert_eq!((response.spent, response.cut), (spent, (calls < 2).then_some(Cut::Points)));
        assert_eq!(response.errors.len(), (2 - calls) * ids.len());
        assert_eq!(log.get(), [1, 2][..calls]);
    }
}

// ---- Nothing starts after a refusal -----------------------------------------------------

/// What comes after the refused effect is not started, however little it costs.
#[test]
fn no_effect_starts_after_a_refusal() {
    let log = Log::default();
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    for (key, name, cost) in [("before", 1, 2), ("refused", 2, 3), ("cheap", 3, 1), ("free", 4, 0)] {
        schema.effect(root, key, Ty::INT, call(&log, name)).cost(cost);
    }
    schema.pure(root, "id", Ty::INT, leaf(|n: &Node, s| s.int(n.id)));
    let expected = ["refused", "cheap", "free"].map(|key| root_cut(key, SPENT));
    let response = schema.build().run_with(root, &node(9, &[]), points(4));
    // A pure field that is not stored is computed as ever.
    answers(&response, r#"{"before":9,"refused":null,"cheap":null,"free":null,"id":9}"#, &expected, Some(Cut::Points), 2);
    assert_eq!(log.get(), [1]);
}

/// A task is in flight and a batcher holds work when the last effect of the frame is refused:
/// the task goes on to its end, and the batcher is not released.
#[test]
fn a_task_goes_on_after_a_refusal_and_a_batcher_does_not() {
    in_time(|| {
        for (budget, releases) in [(1, 1), (0, 0)] {
            let (polled, released) = (Log::default(), Log::default());
            let mut schema = Schema::new();
            let root = schema.position::<Node>();
            let log = polled.clone();
            let yielding = effect(move |frame, _| {
                let (log, mut turns) = (log.clone(), 0);
                let future = std::future::poll_fn(move |cx| {
                    log.push(1);
                    turns += 1;
                    cx.waker().wake_by_ref();
                    if turns < 3 { Poll::Pending } else { Poll::Ready(()) }
                });
                frame.once(future, |frame, ()| drop(frame.at(0).leaf(|s| s.int(1))));
            });
            schema.effect(root, "task", Ty::INT, yielding);
            schema.effect(root, "batch", Ty::INT, priced_batch(&released, &[0]));
            schema.effect(root, "last", Ty::INT, call(&Log::default(), 1)).cost(1);
            let response = schema.build().run_with(root, &node(9, &[]), points(budget));
            if budget == 1 {
                answers(&response, r#"{"task":1,"batch":9,"last":9}"#, &[], None, 1);
            } else {
                answers(&response, r#"{"task":1,"batch":null,"last":null}"#, &["batch", "last"].map(|key| root_cut(key, SPENT)), Some(Cut::Points), 0);
            }
            // Where it was made it is polled by the frame and once more with its own waker.
            assert_eq!(polled.get().len(), 3);
            assert_eq!(released.get().len(), releases);
        }
    });
}

/// Two positions wait for their frames. Between them the points run out. Both open all the same:
/// the second may have pure fields that are stored. No effect starts on it.
#[test]
fn frames_are_paid_for_one_by_one() {
    let log = Log::default();
    let mut schema = Schema::new();
    let [root, left, right] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "left", Ty::OBJECT.list(), kids()).child(left);
    schema.pure(root, "right", Ty::OBJECT.list(), kids()).child(right);
    schema.effect(left, "a", Ty::INT, call(&log, 1)).cost(1);
    schema.effect(left, "b", Ty::INT, call(&log, 2)).cost(1);
    schema.effect(right, "c", Ty::INT, call(&log, 3)).cost(1);
    schema.effect(right, "d", Ty::INT, call(&log, 4)).cost(1);
    let (ready, tree) = (schema.build(), node(0, &[1, 2]));
    // Budget, effects started.
    for (budget, starts) in [(1, 0), (3, 1), (4, 2), (7, 3), (8, 4)] {
        let (frames, before) = (Frames::default(), log.get().len());
        let response = ready.run_with(root, &tree, points(budget).observer(&frames));
        assert_eq!([left, right].map(|pos| frames.at(pos)), [[2], [2]], "budget {budget}");
        assert_eq!(log.get()[before..], [1, 2, 3, 4][..starts]);
        let cell = |started: usize, id: i64| if started < starts { id.to_string() } else { "null".to_string() };
        let side = |a: &str, at: usize, b: &str| {
            let object = |id| format!(r#"{{"{a}":{},"{b}":{}}}"#, cell(at, id), cell(at + 1, id));
            format!("[{},{}]", object(1), object(2))
        };
        let data = format!(r#"{{"left":{},"right":{}}}"#, side("a", 0, "b"), side("c", 2, "d"));
        let fields = [("left", "a", 0), ("left", "b", 1), ("right", "c", 2), ("right", "d", 3)];
        let expected: Vec<String> = [&fields[..2], &fields[2..]]
            .iter()
            .flat_map(|side| [0, 1].map(|row| (*side, row)))
            .flat_map(|(side, row)| side.iter().filter(|(.., at)| *at >= starts).map(move |(list, name, _)| cut(name, SPENT, &format!(r#"["{list}",{row},"{name}"]"#))))
            .collect();
        answers(&response, &data, &expected, (starts < 4).then_some(Cut::Points), 2 * starts as u64);
    }
}

// ---- Charges by kernels and batchers ----------------------------------------------------

/// Charges the request each of `charges`, notes what came of it, and then reports the id.
fn charging(charges: &'static [u64], covered: &Arc<Mutex<Vec<bool>>>) -> impl EffectKernel + use<> {
    let covered = covered.clone();
    effect(move |frame, _| {
        for &points in charges {
            covered.lock().unwrap().push(frame.scope().charge(points));
        }
        let id = frame.row(0).get::<Node>().id;
        let _ = frame.at(0).leaf(|s| s.int(id));
    })
}

#[test]
fn a_kernel_charges_what_its_work_comes_to() {
    let cases: [(u64, &'static [u64], &[bool], u64); 5] = [
        (7, &[3, 0, 2], &[true, true, true], 7),
        (6, &[3, 2], &[true, false], 5),
        // After the refusal there is nothing to be had, not even for nothing.
        (6, &[5, 1, 0], &[false, false, false], 2),
        (u64::MAX, &[u64::MAX - 2, 1], &[true, false], u64::MAX),
        (2, &[u64::MAX], &[false], 2),
    ];
    for (budget, charges, expected, spent) in cases {
        let (covered, log) = (Arc::default(), Log::default());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        // The cost of the field and the charges of its kernel add up.
        schema.effect(root, "charged", Ty::INT, charging(charges, &covered)).cost(2);
        schema.effect(root, "after", Ty::INT, call(&log, 1));
        let response = schema.build().run_with(root, &node(9, &[]), points(budget));
        assert_eq!(*covered.lock().unwrap(), expected, "budget {budget}");
        if expected.contains(&false) {
            // What the kernel reports all the same is there: it is a leaf.
            answers(&response, r#"{"charged":9,"after":null}"#, &[root_cut("after", SPENT)], Some(Cut::Points), spent);
            assert_eq!(log.get(), [0i64; 0]);
        } else {
            answers(&response, r#"{"charged":9,"after":9}"#, &[], None, spent);
        }
    }
}

/// As with a stop: a response that lacks nothing was not cut short.
#[test]
fn a_refusal_that_the_response_does_not_show_cuts_nothing() {
    let covered = Arc::default();
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "charged", Ty::INT, charging(&[1, 5], &covered));
    answers(&schema.build().run_with(root, &node(9, &[]), points(3)), r#"{"charged":9}"#, &[], None, 1);
    assert_eq!(*covered.lock().unwrap(), [true, false]);
}

/// Holds rows until it is released, and charges the next of `charges` before it fills them.
/// Logs every release that it had the points for.
struct PricedBatch {
    waiting: Mutex<Vec<Target>>,
    charges: Mutex<std::slice::Iter<'static, u64>>,
    log: Log,
}

impl Batcher for PricedBatch {
    fn waiting(&self) -> usize {
        self.waiting.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        if self.waiting() == 0 {
            return false;
        }
        let points = *self.charges.lock().unwrap().next().unwrap();
        if !scope.charge(points) {
            return false;
        }
        self.log.push(1);
        for target in std::mem::take(&mut *self.waiting.lock().unwrap()) {
            let mut frame = scope.frame(target);
            for row in 0..frame.len() {
                let id = frame.row(row).get::<Node>().id;
                let _ = frame.at(row).leaf(|s| s.int(id));
            }
        }
        true
    }
}

fn priced_batch(log: &Log, charges: &'static [u64]) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, cx| {
        let batch = cx.batcher(|| PricedBatch { waiting: Mutex::default(), charges: Mutex::new(charges.iter()), log: log.clone() });
        batch.waiting.lock().unwrap().push(frame.target());
    })
}

/// The second release waits for the first: its effect needs what the first one fills.
#[test]
fn a_batcher_charges_for_what_it_sends() {
    in_time(|| {
        for (budget, spent, releases) in [(9, 9, 2), (8, 4, 1), (3, 0, 0)] {
            let log = Log::default();
            let mut schema = Schema::new();
            let root = schema.position::<Node>();
            let a = schema.effect(root, "a", Ty::INT, priced_batch(&log, &[4, 5])).id();
            let b = schema.effect(root, "b", Ty::INT, priced_batch(&log, &[4, 5])).id();
            schema.plan.needs(b, a);
            let response = schema.build().run_with(root, &node(9, &[]), points(budget));
            assert_eq!(log.get().len(), releases, "budget {budget}");
            match releases {
                2 => answers(&response, r#"{"a":9,"b":9}"#, &[], None, spent),
                1 => answers(&response, r#"{"a":9,"b":null}"#, &[root_cut("b", SPENT)], Some(Cut::Points), spent),
                _ => answers(&response, r#"{"a":null,"b":null}"#, &["a", "b"].map(|key| root_cut(key, SPENT)), Some(Cut::Points), spent),
            }
        }
    });
}

/// A batcher is refused while a task waits for something that never comes. The request answers
/// all the same, in the same poll.
#[test]
fn a_refused_batcher_ends_a_request_that_waits() {
    in_time(|| {
        let (gate, log, one) = (Gate::new(), Log::default(), node(9, &[]));
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        let waits = gate.clone();
        schema.effect(
            root,
            "never",
            Ty::INT,
            effect(move |frame, _| {
                let gate = waits.clone();
                frame.once(async move { gate.wait(1).await }, |frame, ()| drop(frame.at(0).null()));
            }),
        );
        schema.effect(root, "batch", Ty::INT, priced_batch(&log, &[1]));
        let ready = schema.build();
        let mut request = Stepped::new(ready.execute(root, &one, points(0)));
        let Poll::Ready(response) = request.poll() else { panic!("a request that is cut short answers at once") };
        answers(&response, r#"{"never":null,"batch":null}"#, &["never", "batch"].map(|key| root_cut(key, SPENT)), Some(Cut::Points), 0);
        assert_eq!(log.get(), [0i64; 0]);
    });
}

/// What a callback charges when its future is done. One that is refused ends neither the request
/// nor the future beside it, whose callback is refused in its turn.
#[test]
fn a_callback_may_charge_too() {
    for (budget, spent) in [(5, 5), (4, 0)] {
        let (gate, one) = (Gate::new(), node(9, &[]));
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        for (key, name) in [("first", 1), ("second", 2)] {
            let gate = gate.clone();
            schema.effect(
                root,
                key,
                Ty::INT,
                effect(move |frame, _| {
                    let gate = gate.clone();
                    frame.once(async move { gate.wait(name).await }, |frame, ()| {
                        if frame.scope().charge(5) {
                            let _ = frame.at(0).leaf(|s| s.int(5));
                        }
                    });
                }),
            );
        }
        let ready = schema.build();
        let mut request = Stepped::new(ready.execute(root, &one, points(budget)));
        request.expect_parked();
        gate.open(1);
        request.expect_parked();
        gate.open(2);
        if budget == 5 {
            answers(&request.expect_done(), r#"{"first":5,"second":null}"#, &[root_cut("second", SPENT)], Some(Cut::Points), spent);
        } else {
            answers(&request.expect_done(), r#"{"first":null,"second":null}"#, &["first", "second"].map(|key| root_cut(key, SPENT)), Some(Cut::Points), spent);
        }
    }
}

// ---- What has a cost --------------------------------------------------------------------

#[test]
#[should_panic(expected = "field `id` is not an effect, and only an effect has a cost")]
fn a_pure_field_has_no_cost() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.pure(root, "id", Ty::INT, leaf(|n: &Node, s| s.int(n.id))).cost(1);
}

#[test]
#[should_panic(expected = "field `other` is not an effect, and only an effect has a cost")]
fn a_provided_field_has_no_cost() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let one = schema.effect(root, "one", Ty::INT, call(&Log::default(), 1)).cost(1).id();
    schema.plan.provided(root, "other", Ty::INT, one).cost(1);
}

// ---- Root fields one after another ------------------------------------------------------

/// `{ a b { id c } d e }`, one after another: `a` costs 2, `b` nothing and `c` 3 for each of two
/// kids, `d` is pure, and `e` costs 4.
#[test]
fn the_points_of_all_root_fields_count_together() {
    let b = r#"[{"c":1},{"c":2}]"#;
    let below = [0, 1].map(|kid| cut("c", SPENT, &format!(r#"["b",{kid},"c"]"#)));
    let after = |keys: &[&str]| keys.iter().map(|key| root_cut(key, SPENT)).collect::<Vec<_>>();
    let nulls = r#"[{"c":null},{"c":null}]"#;
    let cases = [
        (None, format!(r#"{{"a":9,"b":{b},"d":9,"e":9}}"#), vec![], &[1, 2, 3, 4][..], 12),
        (Some(12), format!(r#"{{"a":9,"b":{b},"d":9,"e":9}}"#), vec![], &[1, 2, 3, 4], 12),
        (Some(11), format!(r#"{{"a":9,"b":{b},"d":9,"e":null}}"#), after(&["e"]), &[1, 2, 3], 8),
        (Some(8), format!(r#"{{"a":9,"b":{b},"d":9,"e":null}}"#), after(&["e"]), &[1, 2, 3], 8),
        (Some(7), format!(r#"{{"a":9,"b":{nulls},"d":null,"e":null}}"#), [&below[..], &after(&["d", "e"])].concat(), &[1], 2),
        (Some(1), r#"{"a":null,"b":null,"d":null,"e":null}"#.to_string(), after(&["a", "b", "d", "e"]), &[], 0),
    ];
    for (budget, expected, expected_errors, runs, spent) in cases {
        let log = Log::default();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema.effect(root, "a", Ty::INT, call(&log, 1)).cost(2);
        schema.pure(root, "b", Ty::OBJECT.list(), kids()).child(kid);
        schema.effect(kid, "c", Ty::INT, call(&log, 2)).cost(3);
        let seen = log.clone();
        schema.pure(
            root,
            "d",
            Ty::INT,
            leaf(move |n: &Node, s| {
                seen.push(3);
                s.int(n.id)
            }),
        );
        schema.effect(root, "e", Ty::INT, call(&log, 4)).cost(4);
        let (ready, tree) = (schema.build(), node(9, &[1, 2]));
        let response = block_on(ready.execute_serial(root, &tree, budget.map_or(Request::default(), points)));
        answers(&response, &expected, &expected_errors, budget.is_some_and(|budget| budget < 12).then_some(Cut::Points), spent);
        assert_eq!(log.get(), runs, "budget {budget:?}");
    }
}

// ---- With the other limits --------------------------------------------------------------

/// The first reason is the one that is told.
#[test]
fn a_stop_and_a_refusal() {
    let stopping = |stop: &Arc<Stop>| {
        let stop = stop.clone();
        effect(move |frame, _| {
            stop.now();
            let _ = frame.at(0).leaf(|s| s.int(1));
        })
    };
    // The dependent effect starts in the next step, where the stop is seen first.
    let (stop, log) = (Arc::new(Stop::new()), Log::default());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let a = schema.effect(root, "a", Ty::INT, stopping(&stop)).cost(1).id();
    let b = schema.effect(root, "b", Ty::INT, call(&log, 1)).cost(5).id();
    schema.plan.needs(b, a);
    let (ready, one) = (schema.build(), node(9, &[]));
    answers(&ready.run_with(root, &one, points(1).stop(&stop)), r#"{"a":1,"b":null}"#, &[root_cut("b", STOPPED)], Some(Cut::Stop), 1);
    // Stopped before it began.
    answers(&ready.run_with(root, &one, points(0).stop(&stop)), r#"{"a":null,"b":null}"#, &["a", "b"].map(|key| root_cut(key, STOPPED)), Some(Cut::Stop), 0);

    // Here the refusal comes first: `b` starts in the step in which the stop was set.
    let stop = Arc::new(Stop::new());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "a", Ty::INT, stopping(&stop)).cost(1);
    schema.effect(root, "b", Ty::INT, call(&log, 1)).cost(5);
    answers(&schema.build().run_with(root, &one, points(1).stop(&stop)), r#"{"a":1,"b":null}"#, &[root_cut("b", SPENT)], Some(Cut::Points), 1);
    assert!(stop.is_set());
    assert_eq!(log.get(), [0i64; 0]);
}

/// An object was refused, and points are left. A charge is refused all the same, and the
/// reason stays.
#[test]
fn a_charge_after_an_object_was_refused() {
    for (objects, fits) in [(0, false), (1, true)] {
        let covered = Arc::new(Mutex::new(Vec::new()));
        let seen = covered.clone();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema
            .effect(
                root,
                "kid",
                Ty::OBJECT,
                effect(move |frame, _| {
                    let n: &Node = frame.row(0).get();
                    let _ = frame.at(0).one(&n.kids[0]);
                    let charges = [3, 100, 0].map(|points| frame.scope().charge(points));
                    seen.lock().unwrap().extend(charges);
                }),
            )
            .child(kid)
            .cost(2);
        schema.pure(kid, "id", Ty::INT, leaf(|n: &Node, s| s.int(n.id)));
        let request = Request::default().budget(Budget { points: 1_000, objects, ..Budget::UNLIMITED });
        let response = schema.build().run_with(root, &node(0, &[5]), request);
        assert_eq!(*covered.lock().unwrap(), [fits; 3]);
        if fits {
            answers(&response, r#"{"kid":{"id":5}}"#, &[], None, 105);
        } else {
            answers(&response, r#"{"kid":null}"#, &[root_cut("kid", FULL)], Some(Cut::Objects), 2);
        }
    }
}

/// A refusal is told though none of its errors is listed, and a response that is too long says
/// that instead.
#[test]
fn a_refusal_with_a_budget_of_errors_or_bytes() {
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.effect(kid, "a", Ty::INT, call(&Log::default(), 1)).cost(1);
        schema.effect(kid, "b", Ty::INT, call(&Log::default(), 2)).cost(1);
    });
    let tree = node(0, &[1, 2]);
    let run = |budget: Budget| ready.run_with(root, &tree, Request::default().budget(Budget { points: 3, ..budget }));
    let response = run(Budget { errors: 0, ..Budget::UNLIMITED });
    assert_eq!(response.data, br#"{"kids":[{"a":1,"b":null},{"a":2,"b":null}]}"#);
    assert_eq!((response.errors.len(), response.unlisted, response.cut, response.spent), (0, 2, Some(Cut::Points), 2));
    let response = run(Budget { bytes: 20, ..Budget::UNLIMITED });
    assert_eq!((&response.data[..], response.cut, response.spent), (&b"null"[..], Some(Cut::Bytes), 2));
}
