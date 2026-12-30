//! `execute_serial`: the fields of the root one after another, each resolved and written
//! before the next one starts.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use common::*;
use gather_engine::*;

struct Root;

/// What a root field returns.
struct Payload(i64);

/// The state that the effects change.
#[derive(Default)]
struct Counter(AtomicI64);

struct Mutation {
    schema: Schema,
    query: Pos,
    payload: Pos,
    log: Log,
}

/// Adds `by` to the counter after waiting, and logs `by` when it starts and `-by` when it is
/// done. The payload is `by`.
fn add(by: i64, log: &Log) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, cx| {
        let counter: &Counter = cx.context();
        log.push(by);
        let log = log.clone();
        let work = async move {
            yield_times(3).await;
            counter.0.fetch_add(by, SeqCst);
            log.push(-by);
        };
        frame.once(work, move |frame, ()| {
            let payload = frame.scope().keep(Payload(by));
            let _ = frame.at(0).one(payload);
        });
    })
    .on::<Root>()
    .yields::<Payload>()
}

impl Mutation {
    /// The payload has `total`, which is pure and reads the counter when it is written.
    fn new() -> Self {
        let mut schema = Schema::new();
        let (query, payload) = (schema.position::<Root>(), schema.position::<Payload>());
        let log = Log::default();
        let writes = log.clone();
        let total = pure_fn(move |payload: &Payload, cx, out| {
            writes.push(payload.0 * 100);
            out.leaf(|s| s.int(cx.context::<Counter>().0.load(SeqCst)))
        });
        schema.pure(payload, "total", Ty::INT, total);
        Mutation { schema, query, payload, log }
    }

    fn add(&mut self, key: &str, ty: Ty, by: i64) -> FieldRef<'_> {
        let kernel = add(by, &self.log);
        self.schema.effect(self.query, key, ty, kernel).child(self.payload)
    }

    /// Runs the mutation serially. The response, and the counter afterwards.
    fn run(self, conditions: &[u32]) -> (Response, i64) {
        let context = Context::new().with(Counter::default());
        let request = conditions.iter().fold(Request::new(&context), |request, bit| request.condition(*bit));
        let response = block_on(self.schema.finish().execute_serial(self.query, &Root, request));
        (response, context.get::<Counter>().unwrap().0.load(SeqCst))
    }
}

/// Each field starts, finishes and is written before the next one starts, and a pure field
/// below it sees what its effect left and nothing of the later ones.
#[test]
fn root_fields_are_resolved_and_written_one_after_another() {
    let mut mutation = Mutation::new();
    mutation.add("a", Ty::OBJECT, 1);
    mutation.add("b", Ty::OBJECT, 2);
    mutation.add("c", Ty::OBJECT, 3);
    let log = mutation.log.clone();
    let (response, total) = mutation.run(&[]);
    check(&response, r#"{"a":{"total":1},"b":{"total":3},"c":{"total":6}}"#, &[]);
    assert_eq!(log.get(), [1, -1, 100, 2, -2, 200, 3, -3, 300]);
    assert_eq!(total, 6);
}

/// The same plan run as a query: everything is resolved, then everything is written.
#[test]
fn a_query_writes_after_every_field_is_resolved() {
    let mut mutation = Mutation::new();
    mutation.add("a", Ty::OBJECT, 1);
    mutation.add("b", Ty::OBJECT, 2);
    let context = Context::new().with(Counter::default());
    let (query, log) = (mutation.query, mutation.log.clone());
    let response = mutation.schema.finish().run_with(query, &Root, Request::new(&context));
    check(&response, r#"{"a":{"total":3},"b":{"total":3}}"#, &[]);
    assert_eq!(log.get(), [1, 2, -1, -2, 100, 200]);
}

/// The request waits for an event between two fields: the later one has not started.
#[test]
fn a_waiting_field_holds_back_the_next() {
    let (gate, log) = (Gate::new(), Log::default());
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for name in [1, 2] {
        let (gate, log) = (gate.clone(), log.clone());
        let wait = effect(move |frame, _| {
            log.push(name);
            let gate = gate.clone();
            frame.once(async move { gate.wait(name).await }, move |frame, ()| drop(frame.at(0).leaf(|s| s.int(name))));
        });
        schema.effect(query, &format!("f{name}"), Ty::INT, wait);
    }
    let ready = schema.finish();
    let mut request = Stepped::new(ready.execute_serial(query, &Root, Request::default()));
    request.expect_parked();
    // The second event comes too early to start anything.
    gate.open(2);
    request.expect_parked();
    assert_eq!(log.get(), [1]);
    gate.open(1);
    check(&request.expect_done(), r#"{"f1":1,"f2":2}"#, &[]);
    assert_eq!(log.get(), [1, 2]);
}

// ---- Failure ----------------------------------------------------------------------------

fn failing(log: &Log) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, _| {
        log.push(7);
        let _ = frame.at(0).fail("refused");
    })
}

#[test]
fn a_nullable_field_that_fails_leaves_the_others_intact() {
    let mut mutation = Mutation::new();
    mutation.add("a", Ty::OBJECT, 1);
    let kernel = failing(&mutation.log);
    mutation.schema.effect(mutation.query, "bad", Ty::OBJECT, kernel).child(mutation.payload);
    mutation.add("b", Ty::OBJECT.non_null(), 2);
    let (response, total) = mutation.run(&[]);
    check(&response, r#"{"a":{"total":1},"bad":null,"b":{"total":3}}"#, &[r#"refused @ ["bad"]"#]);
    assert_eq!(total, 3);
}

/// Everything before the failure has happened, and nothing after it does.
#[test]
fn a_non_null_field_that_fails_stops_the_operation() {
    let mut mutation = Mutation::new();
    mutation.add("a", Ty::OBJECT, 1);
    let kernel = failing(&mutation.log);
    mutation.schema.effect(mutation.query, "bad", Ty::OBJECT.non_null(), kernel).child(mutation.payload);
    mutation.add("b", Ty::OBJECT, 2);
    let log = mutation.log.clone();
    let (response, total) = mutation.run(&[]);
    check(&response, "null", &[r#"refused @ ["bad"]"#]);
    assert_eq!(log.get(), [1, -1, 100, 7]);
    assert_eq!(total, 1);
}

/// The violation comes from a field below the root field, while that is written.
#[test]
fn a_violation_below_a_non_null_field_stops_the_operation() {
    let mut mutation = Mutation::new();
    let strict = leaf(|_: &Payload, s| s.null());
    mutation.schema.pure(mutation.payload, "strict", Ty::INT.non_null(), strict);
    mutation.add("a", Ty::OBJECT, 1);
    mutation.add("b", Ty::OBJECT.non_null(), 2);
    mutation.add("c", Ty::OBJECT, 3);
    let (response, total) = mutation.run(&[]);
    let null = |key| format!(r#"a non-null field resolved to null @ ["{key}","strict"]"#);
    check(&response, "null", &[&null("a"), &null("b")]);
    assert_eq!(total, 3);
}

// ---- Conditions -------------------------------------------------------------------------

#[test]
fn an_excluded_root_field_does_not_run() {
    for (conditions, expected, total) in [
        (&[][..], r#"{"b":{"total":2}}"#, 2),
        (&[0][..], r#"{"a":{"total":1},"b":{"total":3}}"#, 3),
        (&[1][..], r#"{"b":{"total":2},"c":{"total":6}}"#, 6),
    ] {
        let mut mutation = Mutation::new();
        mutation.add("a", Ty::OBJECT, 1).when(When::bit(0));
        mutation.add("b", Ty::OBJECT, 2);
        mutation.add("c", Ty::OBJECT, 4).when(When::bit(1));
        let (response, counted) = mutation.run(conditions);
        check(&response, expected, &[]);
        assert_eq!(counted, total);
    }
}

/// A field that is selected twice runs once, where its first included occurrence stands.
#[test]
fn a_root_field_with_two_occurrences_runs_once() {
    for (conditions, expected) in [
        (&[0][..], r#"{"a":{"total":1},"b":{"total":3}}"#),
        (&[1][..], r#"{"b":{"total":2},"a":{"total":3}}"#),
        (&[0, 1][..], r#"{"a":{"total":1},"b":{"total":3}}"#),
        (&[][..], r#"{"b":{"total":2}}"#),
    ] {
        let mut mutation = Mutation::new();
        let a = mutation.add("a", Ty::OBJECT, 1).when(When::bit(0)).id();
        mutation.add("b", Ty::OBJECT, 2);
        mutation.schema.plan.also(a, When::bit(1));
        let (response, _) = mutation.run(conditions);
        check(&response, expected, &[]);
    }
}

#[test]
fn a_root_without_included_fields_is_an_empty_object() {
    let mut mutation = Mutation::new();
    mutation.add("a", Ty::OBJECT, 1).when(When::bit(0));
    let (response, total) = mutation.run(&[]);
    check(&response, "{}", &[]);
    assert_eq!(total, 0);
}

// ---- Scopes -----------------------------------------------------------------------------

/// Counts how many of it were made and dropped, and how often each was released.
#[derive(Clone, Default)]
struct Made(Arc<Mutex<Vec<&'static str>>>);

struct Queue(Made, Mutex<Vec<Target>>);

impl Batcher for Queue {
    fn waiting(&self) -> bool {
        !self.1.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let waiting = std::mem::take(&mut *self.1.lock().unwrap());
        for target in &waiting {
            let _ = scope.frame(*target).at(0).leaf(|s| s.int(1));
        }
        !waiting.is_empty()
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().push("dropped");
    }
}

/// Each root field has batchers and kept values of its own, dropped before the next starts.
#[test]
fn each_root_field_has_a_scope_of_its_own() {
    let (made, drops) = (Made::default(), Drops::default());
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for key in ["a", "b"] {
        let (made, drops) = (made.clone(), drops.clone());
        let ask = effect(move |frame, cx| {
            // What the field before this one kept is gone.
            assert!(drops.get().iter().all(|count| *count == 1));
            frame.scope().keep(drops.token());
            let queue = cx.batcher(|| {
                made.0.lock().unwrap().push("made");
                Queue(made.clone(), Mutex::default())
            });
            queue.1.lock().unwrap().push(frame.target());
        });
        schema.effect(query, key, Ty::INT, ask);
    }
    let ready = schema.finish();
    let response = block_on(ready.execute_serial(query, &Root, Request::default()));
    check(&response, r#"{"a":1,"b":1}"#, &[]);
    assert_eq!(*made.0.lock().unwrap(), ["made", "dropped", "made", "dropped"]);
    assert_eq!(drops.get(), [1, 1]);
}

/// Only the root's frame is opened for the one field. The observer sees one root frame per
/// stored field, and none for a pure one.
#[test]
fn a_frame_of_the_root_is_opened_per_stored_field() {
    let mut mutation = Mutation::new();
    mutation.schema.effect(mutation.payload, "id", Ty::INT, effect_leaf(|p: &Payload, s| s.int(p.0)));
    mutation.add("a", Ty::OBJECT, 1);
    mutation.schema.pure(mutation.query, "pure", Ty::INT, leaf(|_: &Root, s| s.int(5)));
    mutation.add("b", Ty::OBJECT, 2);
    let (query, payload) = (mutation.query, mutation.payload);
    let (ready, context, frames) = (mutation.schema.finish(), Context::new().with(Counter::default()), Frames::default());
    let response = block_on(ready.execute_serial(query, &Root, Request::new(&context).observer(&frames)));
    check(&response, r#"{"a":{"total":1,"id":1},"pure":5,"b":{"total":3,"id":2}}"#, &[]);
    assert_eq!((frames.at(query), frames.at(payload)), (vec![1, 1], vec![1, 1]));
}

/// Pure fields between effects are computed in their turn, without a store. One of objects
/// with an effect below it is gathered, in a scope of its own.
#[test]
fn pure_root_fields_take_their_turn() {
    let mut mutation = Mutation::new();
    let count = || pure_fn(|_: &Root, cx, out| out.leaf(|s| s.int(cx.context::<Counter>().0.load(SeqCst))));
    let (query, gathered) = (mutation.query, mutation.schema.position::<Root>());
    mutation.schema.pure(query, "before", Ty::INT, count());
    mutation.add("a", Ty::OBJECT, 1);
    mutation.schema.pure(query, "between", Ty::INT, count());
    mutation.schema.pure(query, "self", Ty::OBJECT, object(|r: &Root| r)).child(gathered);
    let slow = effect(|frame, cx| {
        let counter: &Counter = cx.context();
        frame.once(yield_times(2), |frame, ()| drop(frame.at(0).leaf(|s| s.int(counter.0.fetch_add(10, SeqCst)))));
    });
    mutation.schema.effect(gathered, "slow", Ty::INT, slow);
    mutation.schema.pure(query, "after", Ty::INT, count());
    let (response, _) = mutation.run(&[]);
    check(&response, r#"{"before":0,"a":{"total":1},"between":1,"self":{"slow":1},"after":11}"#, &[]);
}

/// A plan in which nothing is stored completes on its first poll.
#[test]
fn a_pure_plan_never_waits() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    schema.pure(query, "a", Ty::INT, leaf(|_: &Root, s| s.int(1)));
    schema.pure(query, "b", Ty::INT.non_null(), leaf(|_: &Root, s| s.int(2)));
    let ready = schema.finish();
    let mut request = Stepped::new(ready.execute_serial(query, &Root, Request::default()));
    let std::task::Poll::Ready(response) = request.poll() else { panic!("nothing to wait for") };
    check(&response, r#"{"a":1,"b":2}"#, &[]);
}

/// Dropped while the second field waits: the first field's values are gone already, and the
/// second's go with the request.
#[test]
fn dropping_a_serial_request_drops_every_value_once() {
    let (gate, drops) = (Gate::new(), Drops::default());
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for name in [1, 2, 3] {
        let (gate, drops) = (gate.clone(), drops.clone());
        let wait = effect(move |frame, _| {
            frame.scope().keep(drops.token());
            let gate = gate.clone();
            frame.once(async move { gate.wait(name).await }, |frame, ()| drop(frame.at(0).null()));
        });
        schema.effect(query, &format!("f{name}"), Ty::INT, wait);
    }
    let ready = schema.finish();
    let mut request = Stepped::new(ready.execute_serial(query, &Root, Request::default()));
    request.expect_parked();
    gate.open(1);
    request.expect_parked();
    assert_eq!(drops.get(), [1, 0]);
    drop(request);
    assert_eq!(drops.get(), [1, 1]);
}

// ---- Plans that are refused -------------------------------------------------------------

/// The message with which `execute_serial` panics when it is called. It is never polled.
#[track_caller]
fn refusal(schema: Schema, at: Pos) -> String {
    let ready = schema.finish();
    let called = catch_unwind(AssertUnwindSafe(|| drop(ready.execute_serial(at, &Root, Request::default()))));
    // What is refused as a mutation is a good query.
    drop(ready.execute(at, &Root, Request::default()));
    *called.expect_err("the plan was accepted").downcast::<String>().unwrap()
}

fn refused(field: &str) -> String {
    format!("root field `{field}` needs, provides or is provided by another field: it cannot be resolved by itself, as a serial operation requires")
}

#[test]
fn a_root_field_that_needs_another_is_refused() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let first = schema.effect(query, "first", Ty::INT, effect(|_, _| {})).id();
    let second = schema.effect(query, "second", Ty::INT, effect(|_, _| {})).id();
    schema.plan.needs(second, first);
    assert_eq!(refusal(schema, query), refused("second"));
}

#[test]
fn a_root_field_that_provides_another_is_refused() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let gateway = schema.effect(query, "gateway", Ty::INT, effect(|_, _| {})).id();
    schema.plan.provided(query, "other", Ty::INT, gateway);
    assert_eq!(refusal(schema, query), refused("gateway"));
}

/// Only the fields of the root have to stand alone.
#[test]
fn needs_below_the_root_are_accepted() {
    let mut mutation = Mutation::new();
    let weight = mutation.schema.effect(mutation.payload, "weight", Ty::INT, effect_leaf(|p: &Payload, s| s.int(p.0))).id();
    let double = effect(|frame, _| {
        let Needed::Value(json) = frame.need(0, 0) else { panic!("the weight is a value") };
        let weight: i64 = std::str::from_utf8(json.as_bytes()).unwrap().parse().unwrap();
        let _ = frame.at(0).leaf(|s| s.int(2 * weight));
        let _ = frame.provided(0).at(0).leaf(|s| s.int(3 * weight));
    });
    let double = mutation.schema.effect(mutation.payload, "double", Ty::INT, double).id();
    mutation.schema.plan.needs(double, weight);
    mutation.schema.plan.provided(mutation.payload, "triple", Ty::INT, double);
    mutation.add("a", Ty::OBJECT, 5);
    let (response, _) = mutation.run(&[]);
    check(&response, r#"{"a":{"total":5,"weight":5,"double":10,"triple":15}}"#, &[]);
}

/// The checks of `execute` are made here too, when the call is made.
#[test]
fn a_mistaken_call_is_refused_like_one_of_execute() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    schema.pure(query, "a", Ty::INT, leaf(|_: &Root, s| s.int(1)));
    let ready = schema.finish();
    let foreign = Schema::new().position::<Root>();
    let message = |call: &dyn Fn()| {
        let panic = catch_unwind(AssertUnwindSafe(call)).expect_err("the call was accepted");
        panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string())).unwrap()
    };
    assert_eq!(message(&|| drop(ready.execute_serial(foreign, &Root, Request::default()))), "this position belongs to another plan");
    let rows = message(&|| drop(ready.execute_serial(query, &Payload(1), Request::default())));
    assert!(rows.starts_with("rows do not match the position's type"), "{rows}");
}
