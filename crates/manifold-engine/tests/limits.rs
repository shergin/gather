//! What bounds a request: a stop from outside, a budget of objects, bytes and errors, and the
//! depth of a plan. The budget of points has a file of its own, `points.rs`.

mod common;

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use common::*;
use manifold_engine::*;

const STOPPED: &str = "the request was stopped";
const FULL: &str = "the request had gathered as many objects as its budget allows";

/// Every object of these tests.
#[derive(Clone)]
struct Node {
    id: i64,
    kids: Vec<Node>,
}

fn node(id: i64, kids: Vec<Node>) -> Node {
    Node { id, kids }
}

fn leaves(ids: impl IntoIterator<Item = i64>) -> Vec<Node> {
    ids.into_iter().map(|id| node(id, vec![])).collect()
}

/// The error of field `name` that was not resolved because of `why`.
fn cut(name: &str, why: &str, path: &str) -> String {
    format!("Cut: field `{name}` was not resolved: {why} @ {path}")
}

fn too_large(budget: usize, path: &str) -> String {
    format!("Cut: the response is larger than its budget of {budget} bytes @ {path}")
}

fn errors(response: &Response) -> Vec<String> {
    response.errors.iter().map(|error| format!("{:?}: {} @ {}", error.kind, error.message, error.path_json())).collect()
}

fn data(response: &Response) -> &str {
    std::str::from_utf8(&response.data).unwrap()
}

/// Compares the whole response. Every error is listed.
#[track_caller]
fn answers(response: &Response, expected: &str, expected_errors: &[String], why: Option<Cut>) {
    assert_eq!(data(response), expected);
    assert_eq!(errors(response), expected_errors);
    assert_eq!(response.cut, why);
    assert_eq!(response.unlisted, 0);
}

fn objects(objects: usize) -> Request<'static> {
    Request::default().budget(Budget { objects, ..Budget::UNLIMITED })
}

fn bytes(bytes: usize) -> Request<'static> {
    Request::default().budget(Budget { bytes, ..Budget::UNLIMITED })
}

// ---- Kernels ----------------------------------------------------------------------------

/// `id`, pure. Logs every object it is computed for.
fn id(log: &Log) -> impl PureKernel + use<> {
    let log = log.clone();
    leaf(move |n: &Node, s| {
        log.push(n.id);
        s.int(n.id)
    })
}

/// `kids`, pure, item by item.
fn one_by_one() -> impl PureKernel {
    list(|n: &Node| &n.kids[..])
}

/// `kids`, pure, all together.
fn together() -> impl PureKernel {
    pure_fn(|n: &Node, _, out| out.list(|items| items.extend(&n.kids)))
}

/// The id, by an effect that logs every row it runs for.
fn mark(log: &Log) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect_leaf(move |n: &Node, s| {
        log.push(n.id);
        s.int(n.id)
    })
}

/// The id, once the gate opens for it. Logs every poll of every future.
fn slow(gate: &Arc<Gate>, polls: &Log) -> impl EffectKernel + use<> {
    let (gate, polls) = (gate.clone(), polls.clone());
    effect(move |frame, _| {
        frame.each(
            |row| {
                let (id, gate, polls) = (row.get::<Node>().id, gate.clone(), polls.clone());
                logged(id, polls, async move {
                    gate.wait(id).await;
                    id
                })
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
        );
    })
}

/// `future`, which logs `id` whenever it is polled.
async fn logged<T>(id: i64, polls: Log, future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|cx| {
        polls.push(id);
        future.as_mut().poll(cx)
    })
    .await
}

/// Reports the id at once, and stops the request.
fn stopping(stop: &Arc<Stop>) -> impl EffectKernel + use<> {
    let stop = stop.clone();
    effect(move |frame, _| {
        stop.now();
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Node>().id;
            let _ = frame.at(row).leaf(|s| s.int(id));
        }
    })
}

/// `{ kids { <fields> } }`, `kids` pure and nullable, its items of type `item`.
fn kids_plan(item: Ty, fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "kids", item.list(), one_by_one()).child(kid);
    fields(&mut schema, kid);
    (schema.build(), root)
}

// ---- Stop -------------------------------------------------------------------------------

#[test]
fn a_stop_says_whether_it_is_set() {
    static STOP: Stop = Stop::new();
    assert!(!STOP.is_set());
    STOP.now();
    STOP.now();
    assert!(STOP.is_set());
    assert!(!Stop::default().is_set());
}

#[test]
fn what_a_cut_says() {
    let said = [Cut::Stop, Cut::Points, Cut::Objects, Cut::Bytes].map(|cut| cut.to_string());
    assert_eq!(said, [STOPPED, "the request had not enough points left", FULL, "the response is larger than its budget allows"]);
    assert_eq!(Budget::default(), Budget { points: u64::MAX, objects: usize::MAX, bytes: usize::MAX, errors: usize::MAX });
}

#[test]
fn a_stop_before_the_first_poll_starts_nothing() {
    let (starts, ids) = (Log::default(), Log::default());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.pure(root, "id", Ty::INT, id(&ids));
    schema.effect(root, "mark", Ty::INT, mark(&starts));
    let (ready, stop, one) = (schema.build(), Stop::new(), node(1, vec![]));

    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    stop.now();
    let Poll::Ready(response) = request.poll() else { panic!("a stopped request answers on its first poll") };
    answers(&response, r#"{"id":1,"mark":null}"#, &[cut("mark", STOPPED, r#"["mark"]"#)], Some(Cut::Stop));
    assert_eq!(starts.get(), [0i64; 0]);
    assert_eq!(ids.get(), [1], "a pure field that is not stored is computed as ever");
}

/// A stop is not looked at where nothing is resolved: such a request does all it has to in
/// one poll.
#[test]
fn a_plan_that_stores_nothing_is_not_stopped() {
    let ids = Log::default();
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "id", Ty::INT, id(&ids));
    });
    let (stop, tree) = (Stop::new(), node(0, leaves([1, 2])));
    stop.now();
    answers(&ready.run_with(root, &tree, Request::default().stop(&stop)), r#"{"kids":[{"id":1},{"id":2}]}"#, &[], None);
}

/// Three rows wait; the second is resolved when the request is stopped. The others are null,
/// or what their type makes of that.
#[test]
fn a_stop_in_flight_keeps_what_was_resolved() {
    let object = Ty::OBJECT;
    let first = cut("slow", STOPPED, r#"["kids",0,"slow"]"#);
    let last = cut("slow", STOPPED, r#"["kids",2,"slow"]"#);
    let both = [first.clone(), last];
    let cases = [
        (object, Ty::INT, r#"{"kids":[{"id":1,"slow":null},{"id":2,"slow":2},{"id":3,"slow":null}]}"#, &both[..]),
        (object, Ty::INT.non_null(), r#"{"kids":[null,{"id":2,"slow":2},null]}"#, &both[..]),
        (object.non_null(), Ty::INT.non_null(), r#"{"kids":null}"#, &both[..1]),
    ];
    for (item, leaf, expected, expected_errors) in cases {
        let (gate, polls) = (Gate::new(), Log::default());
        let (ready, root) = kids_plan(item, |schema, kid| {
            schema.pure(kid, "id", Ty::INT, id(&Log::default()));
            schema.effect(kid, "slow", leaf, slow(&gate, &polls));
        });
        let (stop, tree) = (Stop::new(), node(0, leaves([1, 2, 3])));
        let mut request = Stepped::new(ready.execute(root, &tree, Request::default().stop(&stop)));
        request.expect_parked();
        gate.open(2);
        request.expect_parked();
        // Each was polled where it was made and again with its own waker, and one was woken.
        assert_eq!(polls.get(), [1, 2, 3, 1, 2, 3, 2]);

        assert!(!request.is_woken());
        stop.now();
        assert!(request.is_woken(), "a stop wakes the request that waits");
        // What is ready by now is not looked at any more.
        gate.open(1);
        let Poll::Ready(response) = request.poll() else { panic!("a stopped request answers on its next poll") };
        answers(&response, expected, expected_errors, Some(Cut::Stop));
        assert_eq!(polls.get().len(), 7, "nothing is polled after the stop");
    }
}

#[test]
fn a_non_null_field_that_was_not_resolved_can_cost_the_whole_response() {
    let (gate, stop, one) = (Gate::new(), Stop::new(), node(1, vec![]));
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "slow", Ty::INT.non_null(), slow(&gate, &Log::default()));
    let ready = schema.build();
    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    request.expect_parked();
    stop.now();
    answers(&request.expect_done(), "null", &[cut("slow", STOPPED, r#"["slow"]"#)], Some(Cut::Stop));
}

/// The waker that a stop wakes is the one of the last poll.
#[test]
fn a_stop_wakes_the_waker_of_the_last_poll() {
    let (gate, stop, one) = (Gate::new(), Stop::new(), node(1, vec![]));
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "slow", Ty::INT, slow(&gate, &Log::default()));
    let ready = schema.build();
    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    request.expect_parked();
    request.change_waker();
    assert!(request.poll().is_pending());
    stop.now();
    answers(&request.expect_done(), r#"{"slow":null}"#, &[cut("slow", STOPPED, r#"["slow"]"#)], Some(Cut::Stop));
}

/// The other thread stops the request before, while or after it goes to sleep. A stop that is
/// missed hangs.
#[test]
fn a_stop_from_another_thread_ends_the_wait() {
    for _ in 0..if cfg!(miri) { 20 } else { 2_000 } {
        let (gate, stop, one) = (Gate::new(), Stop::new(), node(1, vec![]));
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "slow", Ty::INT, slow(&gate, &Log::default()));
        let ready = schema.build();
        let response = std::thread::scope(|threads| {
            threads.spawn(|| stop.now());
            block_on_woken(ready.execute(root, &one, Request::default().stop(&stop)))
        });
        answers(&response, r#"{"slow":null}"#, &[cut("slow", STOPPED, r#"["slow"]"#)], Some(Cut::Stop));
    }
}

/// The futures in flight are dropped before the response is written.
#[test]
fn a_stop_drops_what_is_in_flight_before_anything_is_written() {
    let (gate, stop, drops) = (Gate::new(), Stop::new(), Drops::default());
    let (made, seen) = (drops.clone(), drops.clone());
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "dropped", Ty::INT, leaf(move |_: &Node, s| s.int(i64::from(seen.get().iter().sum::<u32>()))));
        let gate = gate.clone();
        let held = effect(move |frame, _| {
            frame.each(
                |row| {
                    let (id, gate, token) = (row.get::<Node>().id, gate.clone(), made.token());
                    async move {
                        gate.wait(id).await;
                        drop(token);
                    }
                },
                |frame, row, ()| drop(frame.at(row).null()),
            );
        });
        schema.effect(kid, "held", Ty::INT, held);
    });
    let tree = node(0, leaves([1, 2]));
    let mut request = Stepped::new(ready.execute(root, &tree, Request::default().stop(&stop)));
    request.expect_parked();
    assert_eq!(drops.get(), [0, 0]);
    stop.now();
    let response = request.expect_done();
    assert_eq!(data(&response), r#"{"kids":[{"dropped":2,"held":null},{"dropped":2,"held":null}]}"#);
    assert_eq!(drops.get(), [1, 1]);
}

/// A stop is seen between two units of work of one poll: what one frame's work stops, the
/// next frame does not start.
#[test]
fn a_stop_is_seen_between_units_of_work() {
    let (stop, starts) = (Arc::new(Stop::new()), Log::default());
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
    schema.effect(root, "stopping", Ty::INT, stopping(&stop));
    schema.effect(kid, "mark", Ty::INT, mark(&starts));
    let (ready, tree) = (schema.build(), node(7, leaves([1, 2])));
    let mut request = Stepped::new(ready.execute(root, &tree, Request::default().stop(&stop)));
    let Poll::Ready(response) = request.poll() else { panic!("nothing waits") };
    let expected = [cut("mark", STOPPED, r#"["kids",0,"mark"]"#), cut("mark", STOPPED, r#"["kids",1,"mark"]"#)];
    answers(&response, r#"{"kids":[{"mark":null},{"mark":null}],"stopping":7}"#, &expected, Some(Cut::Stop));
    assert_eq!(starts.get(), [0i64; 0]);
}

/// An effect that waits for a field it needs does not start once that field is there.
#[test]
fn a_stop_keeps_a_deferred_effect_from_starting() {
    let (stop, starts) = (Arc::new(Stop::new()), Log::default());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let needed = schema.effect(root, "needed", Ty::INT, stopping(&stop)).id();
    let dependent = schema.effect(root, "dependent", Ty::INT, mark(&starts)).id();
    schema.plan.needs(dependent, needed);
    let ready = schema.build();
    let response = ready.run_with(root, &node(7, vec![]), Request::default().stop(&stop));
    answers(&response, r#"{"needed":7,"dependent":null}"#, &[cut("dependent", STOPPED, r#"["dependent"]"#)], Some(Cut::Stop));
    assert_eq!(starts.get(), [0i64; 0]);
}

/// A task that woke itself runs again on the next poll, unless the request was stopped.
#[test]
fn a_stop_ends_a_task_that_yields() {
    let (stop, polls, one) = (Stop::new(), Log::default(), node(1, vec![]));
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let log = polls.clone();
    let yielding = effect(move |frame, _| frame.once(logged(1, log.clone(), yield_times(100)), |frame, ()| drop(frame.at(0).null())));
    schema.effect(root, "yielding", Ty::INT, yielding);
    let ready = schema.build();
    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    assert!(request.poll().is_pending() && request.is_woken());
    let before = polls.get().len();
    stop.now();
    let Poll::Ready(response) = request.poll() else { panic!("a stopped request answers on its next poll") };
    answers(&response, r#"{"yielding":null}"#, &[cut("yielding", STOPPED, r#"["yielding"]"#)], Some(Cut::Stop));
    assert_eq!(polls.get().len(), before);
}

/// Stops the request when it is asked for work, and has none.
struct Stopping(Arc<Stop>);

impl Batcher for Stopping {
    fn waiting(&self) -> usize {
        0
    }

    fn release(&self, _: &mut Scope<'_, '_>) -> bool {
        self.0.now();
        false
    }
}

/// The stop comes after the driver last looked and before the request goes to sleep, when
/// there is no waker yet that it could wake.
#[test]
fn a_stop_on_the_way_to_sleep_is_seen() {
    let (stop, gate, one) = (Arc::new(Stop::new()), Gate::new(), node(1, vec![]));
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let (stops, waits) = (stop.clone(), gate.clone());
    let kernel = effect(move |frame, cx| {
        cx.batcher(|| Stopping(stops.clone()));
        let gate = waits.clone();
        frame.once(async move { gate.wait(1).await }, |frame, ()| drop(frame.at(0).null()));
    });
    schema.effect(root, "slow", Ty::INT, kernel);
    let ready = schema.build();
    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    let Poll::Ready(response) = request.poll() else { panic!("the stop was not seen") };
    answers(&response, r#"{"slow":null}"#, &[cut("slow", STOPPED, r#"["slow"]"#)], Some(Cut::Stop));
}

// ---- What `cut` says --------------------------------------------------------------------

#[test]
fn a_stop_after_everything_was_resolved_cuts_nothing() {
    let stop = Arc::new(Stop::new());
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    // Objects whose fields are all pure arrive as well, and are to become a frame.
    let kernel = stopping(&stop);
    schema.effect(root, "last", Ty::INT, kernel);
    let kids = effect(|frame, _| {
        let n: &Node = frame.row(0).get();
        let _ = frame.at(0).list(|items| items.extend(&n.kids));
    });
    schema.effect(root, "kids", Ty::OBJECT.list(), kids).child(kid);
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    let ready = schema.build();
    let response = ready.run_with(root, &node(7, leaves([1])), Request::default().stop(&stop));
    assert!(stop.is_set());
    answers(&response, r#"{"last":7,"kids":[{"id":1}]}"#, &[], None);
}

/// The effect has reported all there is a place for, and goes on.
#[test]
fn a_stop_during_work_that_the_response_does_not_show_cuts_nothing() {
    let (gate, stop, one) = (Gate::new(), Stop::new(), node(1, vec![]));
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let waits = gate.clone();
    let lingering = effect(move |frame, _| {
        let _ = frame.at(0).leaf(|s| s.int(1));
        let gate = waits.clone();
        frame.once(async move { gate.wait(0).await }, |_, ()| {});
    });
    schema.effect(root, "id", Ty::INT, lingering);
    let ready = schema.build();
    let mut request = Stepped::new(ready.execute(root, &one, Request::default().stop(&stop)));
    request.expect_parked();
    stop.now();
    answers(&request.expect_done(), r#"{"id":1}"#, &[], None);
}

/// An object is lost to a field that failed. Whether the response lacks the other field for
/// the stop is what the writer met first.
#[test]
fn an_unresolved_field_below_a_null_of_another_cause_cuts_nothing() {
    let failed = r#"Failed: broken @ ["kids",0,"broken"]"#.to_string();
    let unresolved = cut("slow", STOPPED, r#"["kids",0,"slow"]"#);
    for slow_first in [false, true] {
        let gate = Gate::new();
        let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
            let broken = || effect(|frame, _| drop(frame.at(0).fail("broken")));
            if slow_first {
                schema.effect(kid, "slow", Ty::INT, slow(&gate, &Log::default()));
                schema.effect(kid, "broken", Ty::INT.non_null(), broken());
            } else {
                schema.effect(kid, "broken", Ty::INT.non_null(), broken());
                schema.effect(kid, "slow", Ty::INT, slow(&gate, &Log::default()));
            }
        });
        let (stop, tree) = (Stop::new(), node(0, leaves([1])));
        let mut request = Stepped::new(ready.execute(root, &tree, Request::default().stop(&stop)));
        request.expect_parked();
        stop.now();
        let response = request.expect_done();
        if slow_first {
            answers(&response, r#"{"kids":[null]}"#, &[unresolved.clone(), failed.clone()], Some(Cut::Stop));
        } else {
            answers(&response, r#"{"kids":[null]}"#, std::slice::from_ref(&failed), None);
        }
    }
}

// ---- Objects ----------------------------------------------------------------------------

/// `{ kids { mark } }`: `kids` by `kernel`, `mark` by an effect.
fn marked_kids(ty: Ty, kernel: impl EffectKernel + 'static, log: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.effect(root, "kids", ty, kernel).child(kid);
    schema.effect(kid, "mark", Ty::INT, mark(log));
    (schema.build(), root)
}

fn marked_pure_kids(ty: Ty, kernel: impl PureKernel + 'static, log: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "kids", ty, kernel).child(kid);
    schema.effect(kid, "mark", Ty::INT, mark(log));
    (schema.build(), root)
}

#[test]
fn a_list_fits_the_budget_or_is_not_there() {
    type Kind = fn(&Log) -> (Ready, Pos);
    let kinds: [Kind; 3] = [
        |log| marked_pure_kids(Ty::OBJECT.list(), one_by_one(), log),
        |log| marked_pure_kids(Ty::OBJECT.list(), together(), log),
        |log| {
            marked_kids(
                Ty::OBJECT.list(),
                effect(|frame, _| {
                    let n: &Node = frame.row(0).get();
                    let _ = frame.at(0).list(|items| items.extend(&n.kids));
                }),
                log,
            )
        },
    ];
    for kind in kinds {
        for budget in 0..5 {
            let log = Log::default();
            let (ready, root) = kind(&log);
            let response = ready.run_with(root, &node(0, leaves([1, 2, 3])), objects(budget));
            if budget >= 3 {
                answers(&response, r#"{"kids":[{"mark":1},{"mark":2},{"mark":3}]}"#, &[], None);
                assert_eq!(log.get(), [1, 2, 3]);
            } else {
                answers(&response, r#"{"kids":null}"#, &[cut("kids", FULL, r#"["kids"]"#)], Some(Cut::Objects));
                assert_eq!(log.get(), [0i64; 0], "nothing starts for the objects that did arrive");
            }
        }
    }
}

/// `extend` takes all or none: what is refused leaves the objects before it, but not the list
/// they are in.
#[test]
fn a_list_that_is_extended_twice_is_not_kept_in_part() {
    let log = Log::default();
    let twice = || {
        pure_fn(|n: &Node, _, out| {
            out.list(|items| {
                items.extend(&n.kids[..1])?;
                items.extend(&n.kids[1..])
            })
        })
    };
    for (budget, fits) in [(2, false), (3, true)] {
        let (ready, root) = marked_pure_kids(Ty::OBJECT.list().non_null(), twice(), &log);
        let response = ready.run_with(root, &node(0, leaves([1, 2, 3])), objects(budget));
        if fits {
            answers(&response, r#"{"kids":[{"mark":1},{"mark":2},{"mark":3}]}"#, &[], None);
        } else {
            answers(&response, "null", &[cut("kids", FULL, r#"["kids"]"#)], Some(Cut::Objects));
        }
    }
}

#[test]
fn an_empty_list_needs_no_room() {
    for kernel in [0, 1] {
        let log = Log::default();
        let ty = Ty::OBJECT.list();
        let (ready, root) = if kernel == 0 { marked_pure_kids(ty, one_by_one(), &log) } else { marked_pure_kids(ty, together(), &log) };
        answers(&ready.run_with(root, &node(0, vec![]), objects(0)), r#"{"kids":[]}"#, &[], None);
    }
}

#[test]
fn a_list_around_a_list_without_room_is_not_there_either() {
    let nested = || pure_fn(|n: &Node, _, out| out.list(|rows| n.kids.iter().try_for_each(|kid| rows.item().list(|items| items.extend(&kid.kids)))));
    let tree = node(0, vec![node(1, leaves([11, 12])), node(2, leaves([21, 22]))]);
    for budget in [3, 4] {
        let log = Log::default();
        let (ready, root) = marked_pure_kids(Ty::OBJECT.list().list(), nested(), &log);
        let response = ready.run_with(root, &tree, objects(budget));
        if budget == 4 {
            answers(&response, r#"{"kids":[[{"mark":11},{"mark":12}],[{"mark":21},{"mark":22}]]}"#, &[], None);
        } else {
            answers(&response, r#"{"kids":null}"#, &[cut("kids", FULL, r#"["kids"]"#)], Some(Cut::Objects));
            assert_eq!(log.get(), [0i64; 0]);
        }
    }
}

/// `{ kids { child { mark } } }`: every kid has one child, given by a pure field or an effect.
/// Without room for the second child, the first stays, and the third is not asked for.
#[test]
fn single_objects_come_until_the_budget_is_spent() {
    let tree = node(0, (1..=3).map(|id| node(id, leaves([id * 10]))).collect());
    for by_effect in [false, true] {
        for children in 0..=3 {
            let (log, calls) = (Log::default(), Log::default());
            let asked = calls.clone();
            let mut schema = Schema::new();
            let [root, kid, child] = [(); 3].map(|()| schema.position::<Node>());
            schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
            if by_effect {
                let ready_at_once = effect(move |frame, _| {
                    frame.each(
                        |row| {
                            let n: &Node = row.get();
                            asked.push(n.id);
                            std::future::ready(&n.kids[0])
                        },
                        |frame, row, child| drop(frame.at(row).one(child)),
                    );
                });
                schema.effect(kid, "child", Ty::OBJECT, ready_at_once).child(child);
            } else {
                let pure = object(move |n: &Node| {
                    asked.push(n.id);
                    &n.kids[0]
                });
                schema.pure(kid, "child", Ty::OBJECT, pure).child(child);
            }
            schema.effect(child, "mark", Ty::INT, mark(&log));
            let response = schema.build().run_with(root, &tree, objects(3 + children));

            let unresolved = |kid: usize| cut("child", FULL, &format!(r#"["kids",{kid},"child"]"#));
            if children == 3 {
                answers(&response, r#"{"kids":[{"child":{"mark":10}},{"child":{"mark":20}},{"child":{"mark":30}}]}"#, &[], None);
                assert_eq!((calls.get(), log.get()), (vec![1, 2, 3], vec![10, 20, 30]));
                continue;
            }
            // The objects that came are there, and their own effects have not run.
            let (mut kids, mut expected) = (Vec::new(), Vec::new());
            for kid in 0..3 {
                if kid < children {
                    kids.push(r#"{"child":{"mark":null}}"#);
                    expected.push(cut("mark", FULL, &format!(r#"["kids",{kid},"child","mark"]"#)));
                } else {
                    kids.push(r#"{"child":null}"#);
                    expected.push(unresolved(kid));
                }
            }
            answers(&response, &format!(r#"{{"kids":[{}]}}"#, kids.join(",")), &expected, Some(Cut::Objects));
            assert_eq!(calls.get(), (1..=children as i64 + 1).collect::<Vec<_>>(), "the refused row is the last one asked");
            assert_eq!(log.get(), [0i64; 0]);
        }
    }
}

/// One effect of a frame spends the budget. The next one, on the same frame, does not start.
#[test]
fn no_effect_starts_after_a_refusal() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema
        .effect(
            root,
            "kid",
            Ty::OBJECT,
            effect(|frame, _| {
                let n: &Node = frame.row(0).get();
                let _ = frame.at(0).one(&n.kids[0]);
            }),
        )
        .child(kid);
    schema.effect(root, "mark", Ty::INT, mark(&log));
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    let response = schema.build().run_with(root, &node(0, leaves([1])), objects(0));
    answers(&response, r#"{"kid":null,"mark":null}"#, &[cut("kid", FULL, r#"["kid"]"#), cut("mark", FULL, r#"["mark"]"#)], Some(Cut::Objects));
    assert_eq!(log.get(), [0i64; 0]);
}

/// `{ <first> { id } <second> { id } }`: each one kid of the root, once `gate` opens for it.
/// Every future logs its polls.
fn two_late_objects(gate: &Arc<Gate>, polls: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    for (key, name) in [("first", 1), ("second", 2)] {
        let (gate, polls) = (gate.clone(), polls.clone());
        let late = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            let gate = gate.clone();
            frame.once(logged(name, polls.clone(), async move { gate.wait(name).await }), move |frame, ()| drop(frame.at(0).one(&n.kids[0])));
        });
        schema.effect(root, key, Ty::OBJECT, late).child(kid);
    }
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    (schema.build(), root)
}

/// Two tasks are woken together, and the first one's object is refused: the second is not
/// polled any more.
#[test]
fn no_task_is_polled_after_a_refusal() {
    let (gate, polls, tree) = (Gate::new(), Log::default(), node(0, leaves([5])));
    let (ready, root) = two_late_objects(&gate, &polls);
    let mut request = Stepped::new(ready.execute(root, &tree, objects(0)));
    request.expect_parked();
    assert_eq!(polls.get(), [1, 1, 2, 2]);
    gate.open(1);
    gate.open(2);
    let expected = [cut("first", FULL, r#"["first"]"#), cut("second", FULL, r#"["second"]"#)];
    answers(&request.expect_done(), r#"{"first":null,"second":null}"#, &expected, Some(Cut::Objects));
    assert_eq!(polls.get(), [1, 1, 2, 2, 1]);
}

/// The first row's future waits, and the second row's object is refused: the first is not
/// polled a second time, and the third is not made.
#[test]
fn no_row_goes_on_after_a_refusal() {
    let (gate, polls) = (Gate::new(), Log::default());
    let mut schema = Schema::new();
    let [root, kid, child] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
    let (waits, log) = (gate.clone(), polls.clone());
    let first_waits = effect(move |frame, _| {
        frame.each(
            |row| {
                let (n, gate) = (row.get::<Node>(), waits.clone());
                logged(n.id, log.clone(), async move {
                    if n.id == 1 {
                        gate.wait(1).await;
                    }
                    n
                })
            },
            |frame, row, n| drop(frame.at(row).one(n)),
        );
    });
    schema.effect(kid, "child", Ty::OBJECT, first_waits).child(child);
    schema.pure(child, "id", Ty::INT, id(&Log::default()));
    let (ready, tree) = (schema.build(), node(0, leaves([1, 2, 3])));
    let mut request = Stepped::new(ready.execute(root, &tree, objects(3)));
    let Poll::Ready(response) = request.poll() else { panic!("the request goes no further") };
    let expected: Vec<String> = (0..3).map(|kid| cut("child", FULL, &format!(r#"["kids",{kid},"child"]"#))).collect();
    answers(&response, r#"{"kids":[{"child":null},{"child":null},{"child":null}]}"#, &expected, Some(Cut::Objects));
    assert_eq!(polls.get(), [1, 2]);
}

/// A task that logs its polls and never ends.
struct Endless(Log);

impl<'s> Task<'s> for Endless {
    fn poll(&mut self, _: &mut TaskContext<'_>, _: &mut Scope<'_, 's>) -> Poll<()> {
        self.0.push(1);
        Poll::Pending
    }
}

/// A task that was spawned in the step that cut the request short is dropped unpolled, and so
/// is one spawned beside a task whose first turn did.
#[test]
fn a_task_spawned_beside_a_refusal_is_not_polled() {
    for by_a_task in [false, true] {
        let polls = Log::default();
        let log = polls.clone();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        let kernel = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            if by_a_task {
                // Not ready where it is made, and ready when the driver takes it.
                frame.once(yield_times(1), move |frame, ()| drop(frame.at(0).one(&n.kids[0])));
            } else {
                let _ = frame.at(0).one(&n.kids[0]);
            }
            frame.scope().spawn(Box::new(Endless(log.clone())));
        });
        schema.effect(root, "kid", Ty::OBJECT, kernel).child(kid);
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
        let (ready, tree) = (schema.build(), node(0, leaves([1])));
        let mut request = Stepped::new(ready.execute(root, &tree, objects(0)));
        let Poll::Ready(response) = request.poll() else { panic!("the request goes no further") };
        answers(&response, r#"{"kid":null}"#, &[cut("kid", FULL, r#"["kid"]"#)], Some(Cut::Objects));
        assert_eq!(polls.get(), [0i64; 0]);
    }
}

/// Two positions wait for their frames. The work of the first frame is refused an object, and
/// the second frame is not opened.
#[test]
fn no_frame_opens_after_a_refusal() {
    let mut schema = Schema::new();
    let [root, left, right, below] = [(); 4].map(|()| schema.position::<Node>());
    schema.pure(root, "left", Ty::OBJECT.list(), one_by_one()).child(left);
    schema.pure(root, "right", Ty::OBJECT.list(), one_by_one()).child(right);
    schema.pure(left, "kids", Ty::OBJECT.list(), one_by_one()).child(below);
    schema.effect(right, "mark", Ty::INT, mark(&Log::default()));
    schema.effect(below, "mark", Ty::INT, mark(&Log::default()));
    let (ready, tree) = (schema.build(), node(0, vec![node(1, leaves([2]))]));
    for (budget, opened) in [(2, [1, 0, 0]), (4, [1, 1, 1])] {
        let frames = Frames::default();
        let response = ready.run_with(root, &tree, objects(budget).observer(&frames));
        assert_eq!(response.cut, (budget == 2).then_some(Cut::Objects));
        assert_eq!([left, right, below].map(|pos| frames.at(pos).len()), opened);
    }
}

/// Fills the row it was given with a kid of the root when it is released, and logs that it
/// was. `N` makes types of it, so that a scope has several.
struct Filler<const N: i64> {
    waiting: Mutex<Option<Target>>,
    log: Log,
}

impl<const N: i64> Batcher for Filler<N> {
    fn waiting(&self) -> usize {
        usize::from(self.waiting.lock().unwrap().is_some())
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let Some(target) = self.waiting.lock().unwrap().take() else { return false };
        self.log.push(N);
        let mut frame = scope.frame(target);
        let n: &'s Node = frame.row(0).get();
        let _ = frame.at(0).one(&n.kids[0]);
        true
    }
}

fn filled<const N: i64>(log: &Log) -> impl EffectKernel + use<N> {
    let log = log.clone();
    effect(move |frame, cx| {
        let batcher = cx.batcher(|| Filler::<N> { waiting: Mutex::default(), log: log.clone() });
        *batcher.waiting.lock().unwrap() = Some(frame.target());
    })
}

/// Two batchers hold work. What the first one brings is refused, and the second keeps what it
/// holds.
#[test]
fn no_batcher_is_released_after_a_refusal() {
    let tree = node(0, leaves([5]));
    let refused = [cut("a", FULL, r#"["a"]"#), cut("b", FULL, r#"["b"]"#)];
    for (budget, released) in [(0, &[1][..]), (2, &[1, 2])] {
        let log = Log::default();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema.effect(root, "a", Ty::OBJECT, filled::<1>(&log)).child(kid);
        schema.effect(root, "b", Ty::OBJECT, filled::<2>(&log)).child(kid);
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
        let response = schema.build().run_with(root, &tree, objects(budget));
        if budget == 0 {
            answers(&response, r#"{"a":null,"b":null}"#, &refused, Some(Cut::Objects));
        } else {
            answers(&response, r#"{"a":{"id":5},"b":{"id":5}}"#, &[], None);
        }
        assert_eq!(log.get(), released);
    }
}

/// Two rows of one task are ready in the same turn. The first one's object is refused, and
/// the second is not polled.
#[test]
fn no_other_row_of_a_task_is_polled_after_a_refusal() {
    let polls = Log::default();
    let log = polls.clone();
    let mut schema = Schema::new();
    let [root, kid, child] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
    let ready_in_turn = effect(move |frame, _| {
        frame.each(
            |row| {
                let (n, log) = (row.get::<Node>(), log.clone());
                async move {
                    logged(n.id, log, yield_times(1)).await;
                    n
                }
            },
            |frame, row, n| drop(frame.at(row).one(n)),
        );
    });
    schema.effect(kid, "child", Ty::OBJECT, ready_in_turn).child(child);
    schema.pure(child, "id", Ty::INT, id(&Log::default()));
    let response = schema.build().run_with(root, &node(0, leaves([1, 2])), objects(2));
    let expected = [0, 1].map(|kid| cut("child", FULL, &format!(r#"["kids",{kid},"child"]"#)));
    answers(&response, r#"{"kids":[{"child":null},{"child":null}]}"#, &expected, Some(Cut::Objects));
    assert_eq!(polls.get(), [1, 2, 1], "each where it was made, and the first again");
}

/// A filed row counts once, however many parents share it. Without room for it there is no
/// row, and handing over the object itself leaves the field unresolved.
#[test]
fn a_filed_row_counts_once() {
    for (budget, fits) in [(3, false), (4, true)] {
        let (log, filed) = (Log::default(), Arc::new(Mutex::new(Vec::new())));
        let mut schema = Schema::new();
        let [root, kid, shared] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
        let seen = filed.clone();
        let sharing = effect(move |frame, _| {
            let object: &Node = frame.scope().keep(node(9, vec![]));
            let row = frame.file(object);
            seen.lock().unwrap().push(row.is_some());
            for index in 0..frame.len() {
                let _ = frame.at(index).one(row.map_or(Object::from(object), Object::from));
            }
        });
        schema.effect(kid, "shared", Ty::OBJECT, sharing).child(shared);
        schema.effect(shared, "mark", Ty::INT, mark(&log));
        let response = schema.build().run_with(root, &node(0, leaves([1, 2, 3])), objects(budget));
        assert_eq!(*filed.lock().unwrap(), [fits]);
        if fits {
            answers(&response, r#"{"kids":[{"shared":{"mark":9}},{"shared":{"mark":9}},{"shared":{"mark":9}}]}"#, &[], None);
            assert_eq!(log.get(), [9]);
        } else {
            let expected: Vec<String> = (0..3).map(|kid| cut("shared", FULL, &format!(r#"["kids",{kid},"shared"]"#))).collect();
            answers(&response, r#"{"kids":[{"shared":null},{"shared":null},{"shared":null}]}"#, &expected, Some(Cut::Objects));
        }
    }
}

/// A list of three does not fit, and there is room for two. An object that comes after it is not
/// taken, whether it is filed or handed over.
#[test]
fn nothing_is_taken_after_a_refusal_whatever_room_is_left() {
    for (budget, fits) in [(2, false), (5, true)] {
        let filed = Arc::new(Mutex::new(Vec::new()));
        let seen = filed.clone();
        let mut schema = Schema::new();
        let [root, kid, one] = [(); 3].map(|()| schema.position::<Node>());
        let kernel = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            let _ = frame.at(0).list(|items| items.extend(&n.kids));
            let mut other = frame.provided(0);
            seen.lock().unwrap().push(other.file(&n.kids[0]).is_some());
            let _ = other.at(0).one(&n.kids[1]);
        });
        let kids = schema.effect(root, "kids", Ty::OBJECT.list(), kernel).child(kid).id();
        schema.plan.provided(root, "one", Ty::OBJECT, kids).child(one);
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
        schema.pure(one, "id", Ty::INT, id(&Log::default()));
        let response = schema.build().run_with(root, &node(0, leaves([1, 2, 3])), objects(budget));
        assert_eq!(*filed.lock().unwrap(), [fits]);
        if fits {
            answers(&response, r#"{"kids":[{"id":1},{"id":2},{"id":3}],"one":{"id":2}}"#, &[], None);
        } else {
            let expected = [cut("kids", FULL, r#"["kids"]"#), cut("one", FULL, r#"["one"]"#)];
            answers(&response, r#"{"kids":null,"one":null}"#, &expected, Some(Cut::Objects));
        }
    }
}

/// A future given to `once` after the refusal, by a frame or by its scope, is dropped unpolled,
/// and its callback does not run.
#[test]
fn once_starts_nothing_after_a_refusal() {
    for (budget, by_scope) in [(0, false), (0, true), (1, false), (1, true)] {
        let (polls, done) = (Log::default(), Log::default());
        let (log, called) = (polls.clone(), done.clone());
        let mut schema = Schema::new();
        let [root, kid] = [(); 2].map(|()| schema.position::<Node>());
        let kernel = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            let _ = frame.at(0).one(&n.kids[0]);
            let (future, called) = (logged(7, log.clone(), std::future::ready(())), called.clone());
            if by_scope {
                frame.scope().once(future, move |_, ()| called.push(8));
            } else {
                frame.once(future, move |_, ()| called.push(8));
            }
        });
        schema.effect(root, "kid", Ty::OBJECT, kernel).child(kid);
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
        let response = schema.build().run_with(root, &node(0, leaves([1])), objects(budget));
        if budget == 0 {
            answers(&response, r#"{"kid":null}"#, &[cut("kid", FULL, r#"["kid"]"#)], Some(Cut::Objects));
            assert_eq!((polls.get(), done.get()), (vec![], vec![]));
        } else {
            answers(&response, r#"{"kid":{"id":1}}"#, &[], None);
            assert_eq!((polls.get(), done.get()), (vec![7], vec![8]));
        }
    }
}

/// Counts the rows of every frame.
#[derive(Default)]
struct Rows(AtomicUsize);

impl Observer for Rows {
    fn frame(&self, _: Pos, rows: usize) {
        self.0.fetch_add(rows, SeqCst);
    }
}

/// A tree of 21 objects below the root, with every budget: no request opens frames of more
/// rows than its budget, and it is cut short exactly if the tree does not fit.
#[test]
fn no_request_holds_more_objects_than_its_budget() {
    let tree = node(0, (1..=3).map(|a| node(a, (1..=2).map(|b| node(a * 10 + b, leaves([a * 100 + b, a * 100 + b + 50]))).collect())).collect());
    for extend in [false, true] {
        let log = Log::default();
        let mut schema = Schema::new();
        let at = [(); 4].map(|()| schema.position::<Node>());
        for level in 0..3 {
            let kids = if extend { schema.pure(at[level], "kids", Ty::OBJECT.list(), together()) } else { schema.pure(at[level], "kids", Ty::OBJECT.list(), one_by_one()) };
            kids.child(at[level + 1]);
        }
        schema.effect(at[3], "mark", Ty::INT, mark(&log));
        let ready = schema.build();
        for budget in 0..=22 {
            let rows = Rows::default();
            let response = ready.run_with(at[0], &tree, objects(budget).observer(&rows));
            // The root is a row that is not counted.
            assert!(rows.0.load(SeqCst) - 1 <= budget, "{} rows with a budget of {budget}", rows.0.load(SeqCst) - 1);
            assert!(is_json(&response.data));
            assert_eq!(response.cut, (budget < 21).then_some(Cut::Objects));
            assert_eq!(response.errors.is_empty(), budget >= 21);
            assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
        }
    }
}

/// The budget is of what the resolve phase gathers. What is written in place is not kept.
#[test]
fn objects_that_are_written_in_place_are_not_counted() {
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    });
    answers(&ready.run_with(root, &node(0, leaves([1, 2])), objects(0)), r#"{"kids":[{"id":1},{"id":2}]}"#, &[], None);
}

// ---- Bytes ------------------------------------------------------------------------------

/// Where the writer notices that `{"id":1,"kids":[{"id":2},{"id":3}]}` is too long: at the
/// next object it starts, or at the end.
#[test]
fn the_writer_looks_at_every_object_and_at_the_end() {
    let whole = r#"{"id":1,"kids":[{"id":2},{"id":3}]}"#;
    let tree = node(1, leaves([2, 3]));
    for stored in [false, true] {
        let ids = Log::default();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema.pure(root, "id", Ty::INT, id(&Log::default()));
        if stored {
            let kids = effect(|frame, _| {
                let n: &Node = frame.row(0).get();
                let _ = frame.at(0).list(|items| items.extend(&n.kids));
            });
            schema.effect(root, "kids", Ty::OBJECT.list(), kids).child(kid);
        } else {
            schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
        }
        schema.pure(kid, "id", Ty::INT, id(&ids));
        let ready = schema.build();
        for budget in 0..=whole.len() + 1 {
            let before = ids.get().len();
            let response = ready.run_with(root, &tree, bytes(budget));
            let written = ids.get().split_off(before);
            let first = r#"{"id":1,"kids":["#.len();
            let second = r#"{"id":1,"kids":[{"id":2},"#.len();
            let (path, reached) = match budget {
                _ if budget >= whole.len() => {
                    answers(&response, whole, &[], None);
                    continue;
                }
                _ if budget >= second => ("[]", &[2, 3][..]),
                _ if budget >= first => (r#"["kids",1]"#, &[2][..]),
                _ => (r#"["kids",0]"#, &[][..]),
            };
            answers(&response, "null", &[too_large(budget, path)], Some(Cut::Bytes));
            assert_eq!(written, reached, "nothing is computed below the object that is too much");
        }
    }
}

/// Every level here is nullable, and none of them takes the `null`: the writer goes straight
/// up, and computes nothing on its way.
#[test]
fn no_level_catches_a_response_that_is_too_long() {
    for nested in [false, true] {
        let ids = Log::default();
        let mut schema = Schema::new();
        let [root, kid, child] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
        schema.pure(root, "after", Ty::INT, id(&ids));
        if nested {
            schema.pure(kid, "child", Ty::OBJECT, maybe(|n: &Node| n.kids.first())).child(child);
        } else {
            schema.pure(kid, "child", Ty::OBJECT.list(), one_by_one()).child(child);
        }
        schema.pure(kid, "after", Ty::INT, id(&ids));
        schema.pure(child, "id", Ty::INT, id(&ids));
        let tree = node(1, vec![node(2, leaves([3])), node(4, leaves([5]))]);
        let path = if nested { r#"["kids",0,"child"]"# } else { r#"["kids",0,"child",0]"# };
        let response = schema.build().run_with(root, &tree, bytes(12));
        answers(&response, "null", &[too_large(12, path)], Some(Cut::Bytes));
        assert_eq!(ids.get(), [0i64; 0]);
    }
}

/// The same for rows of the store, one object and a list.
#[test]
fn no_level_of_a_stored_value_catches_it_either() {
    for list in [false, true] {
        let ids = Log::default();
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        let kids = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            let _ = if list { frame.at(0).list(|items| items.extend(&n.kids)) } else { frame.at(0).one(&n.kids[0]) };
        });
        schema.effect(root, "kids", if list { Ty::OBJECT.list() } else { Ty::OBJECT }, kids).child(kid);
        schema.pure(root, "after", Ty::INT, id(&ids));
        schema.pure(kid, "id", Ty::INT, id(&ids));
        let response = schema.build().run_with(root, &node(1, leaves([2])), bytes(4));
        answers(&response, "null", &[too_large(4, if list { r#"["kids",0]"# } else { r#"["kids"]"# })], Some(Cut::Bytes));
        assert_eq!(ids.get(), [0i64; 0]);
    }
}

/// What effects encode counts while they run. Beyond the budget the writer does not run, and
/// what is in flight is dropped.
#[test]
fn the_resolve_phase_counts_what_it_encodes() {
    // The text is ten bytes with its quotes, and `slow` one more.
    for budget in [9, 10, 11] {
        let (gate, ids, one) = (Gate::new(), Log::default(), node(1, vec![]));
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "text", Ty::STRING, effect_leaf(|_: &Node, s| s.str("12345678")));
        schema.effect(root, "slow", Ty::INT, slow(&gate, &Log::default()));
        schema.pure(root, "id", Ty::INT, id(&ids));
        let ready = schema.build();
        let mut request = Stepped::new(ready.execute(root, &one, bytes(budget)));
        let response = if budget == 9 {
            let Poll::Ready(response) = request.poll() else { panic!("the request goes no further") };
            response
        } else {
            request.expect_parked();
            gate.open(1);
            request.expect_done()
        };
        // With 11 the resolve phase is content, and the writer finds the whole too long.
        answers(&response, "null", &[too_large(budget, "[]")], Some(Cut::Bytes));
        assert_eq!(ids.get().len(), usize::from(budget == 11), "budget {budget}");
    }
}

// ---- Errors -----------------------------------------------------------------------------

/// Three failures, written in place or stored. The first so many are listed and the rest are
/// counted, and the data is the same whatever the budget.
#[test]
fn errors_beyond_the_budget_are_counted() {
    for stored in [false, true] {
        let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
            let broken = |n: &Node, s: &mut Sink| s.error(format!("broken {}", n.id));
            if stored {
                schema.effect(kid, "broken", Ty::INT, effect_leaf(broken));
            } else {
                schema.pure(kid, "broken", Ty::INT, leaf(broken));
            }
        });
        let all: Vec<String> = (0..3).map(|kid| format!(r#"Failed: broken {} @ ["kids",{kid},"broken"]"#, kid + 1)).collect();
        for budget in 0..=4 {
            let request = Request::default().budget(Budget { errors: budget, ..Budget::UNLIMITED });
            let response = ready.run_with(root, &node(0, leaves([1, 2, 3])), request);
            let listed = budget.min(3);
            assert_eq!(data(&response), r#"{"kids":[{"broken":null},{"broken":null},{"broken":null}]}"#);
            assert_eq!(errors(&response), all[..listed]);
            assert_eq!((response.unlisted, response.cut), (3 - listed, None));
        }
    }
}

/// An error that is not listed still costs a non-null field its object.
#[test]
fn an_error_that_is_not_listed_bubbles_all_the_same() {
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "id", Ty::INT.non_null(), leaf(|n: &Node, s| if n.id == 1 { s.null() } else { s.int(n.id) }));
    });
    let response = ready.run_with(root, &node(0, leaves([1, 2])), Request::default().budget(Budget { errors: 0, ..Budget::UNLIMITED }));
    assert_eq!((data(&response), response.errors.len(), response.unlisted), (r#"{"kids":[null,{"id":2}]}"#, 0, 1));
}

#[test]
fn a_stop_is_told_though_its_errors_are_not_listed() {
    for budget in 0..=2 {
        let stop = Stop::new();
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "a", Ty::INT, mark(&Log::default()));
        schema.effect(root, "b", Ty::INT, mark(&Log::default()));
        stop.now();
        let request = Request::default().stop(&stop).budget(Budget { errors: budget, ..Budget::UNLIMITED });
        let response = schema.build().run_with(root, &node(0, vec![]), request);
        let all = [cut("a", STOPPED, r#"["a"]"#), cut("b", STOPPED, r#"["b"]"#)];
        assert_eq!(data(&response), r#"{"a":null,"b":null}"#);
        assert_eq!(errors(&response), all[..budget]);
        assert_eq!((response.unlisted, response.cut), (2 - budget, Some(Cut::Stop)));
    }
}

#[test]
fn a_response_that_is_too_long_is_told_though_no_error_is_listed() {
    let (ready, root) = kids_plan(Ty::OBJECT, |schema, kid| {
        schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    });
    let request = Request::default().budget(Budget { bytes: 3, errors: 0, ..Budget::UNLIMITED });
    let response = ready.run_with(root, &node(0, leaves([1, 2])), request);
    assert_eq!((data(&response), response.errors.len(), response.unlisted, response.cut), ("null", 0, 1, Some(Cut::Bytes)));
}

/// The errors before the one that ends the response stay.
#[test]
fn errors_before_the_response_got_too_long_are_listed() {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "broken", Ty::INT, leaf(|_: &Node, s| s.error("broken")));
    schema.pure(root, "kids", Ty::OBJECT.list(), one_by_one()).child(kid);
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    let response = schema.build().run_with(root, &node(0, leaves([1])), bytes(20));
    answers(&response, "null", &[r#"Failed: broken @ ["broken"]"#.to_string(), too_large(20, r#"["kids",0]"#)], Some(Cut::Bytes));
}

/// A stopped request is written, and what it has may be too long still.
#[test]
fn a_stopped_request_can_be_too_long() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "mark", Ty::INT, mark(&Log::default()));
    let stop = Stop::new();
    stop.now();
    let response = schema.build().run_with(root, &node(0, vec![]), bytes(5).stop(&stop));
    answers(&response, "null", &[cut("mark", STOPPED, r#"["mark"]"#), too_large(5, "[]")], Some(Cut::Bytes));
}

// ---- Root fields one after another ------------------------------------------------------

/// Four root fields, each an effect that waits for the gate under its number. Logs the number
/// when it starts.
fn four(gate: &Arc<Gate>, log: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    for (key, name) in [("a", 1), ("b", 2), ("c", 3), ("d", 4)] {
        let (gate, log) = (gate.clone(), log.clone());
        let step = effect(move |frame, _| {
            log.push(name);
            let gate = gate.clone();
            frame.once(async move { gate.wait(name).await }, move |frame, ()| drop(frame.at(0).leaf(|s| s.int(name))));
        });
        schema.effect(root, key, Ty::INT, step);
    }
    (schema.build(), root)
}

#[test]
fn a_stop_inside_a_root_field_keeps_the_later_ones_from_running() {
    let (gate, log, stop, one) = (Gate::new(), Log::default(), Stop::new(), node(0, vec![]));
    let (ready, root) = four(&gate, &log);
    let mut request = Stepped::new(ready.execute_serial(root, &one, Request::default().stop(&stop)));
    gate.open(1);
    request.expect_parked();
    assert_eq!(log.get(), [1, 2]);
    stop.now();
    let expected = ["b", "c", "d"].map(|key| cut(key, STOPPED, &format!(r#"["{key}"]"#)));
    answers(&request.expect_done(), r#"{"a":1,"b":null,"c":null,"d":null}"#, &expected, Some(Cut::Stop));
    assert_eq!(log.get(), [1, 2]);
}

#[test]
fn a_stop_between_two_root_fields_is_seen_before_the_next_starts() {
    let (stop, log) = (Arc::new(Stop::new()), Log::default());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "a", Ty::INT, stopping(&stop));
    schema.pure(root, "b", Ty::INT, id(&log));
    schema.effect(root, "c", Ty::INT, mark(&log));
    let response = block_on(schema.build().execute_serial(root, &node(7, vec![]), Request::default().stop(&stop)));
    let expected = [cut("b", STOPPED, r#"["b"]"#), cut("c", STOPPED, r#"["c"]"#)];
    answers(&response, r#"{"a":7,"b":null,"c":null}"#, &expected, Some(Cut::Stop));
    assert_eq!(log.get(), [0i64; 0], "a pure field does not run after the cut either");
}

/// Pure root fields have no resolve phase that would see a stop: it is seen before each.
#[test]
fn a_stop_is_seen_between_pure_root_fields() {
    for before in [true, false] {
        let (stop, log) = (Arc::new(Stop::new()), Log::default());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        let (stops, writes) = (stop.clone(), log.clone());
        schema.pure(
            root,
            "a",
            Ty::INT,
            leaf(move |n: &Node, s| {
                stops.now();
                writes.push(n.id);
                s.int(n.id)
            }),
        );
        schema.pure(root, "b", Ty::INT, id(&log));
        if before {
            stop.now();
        }
        let response = block_on(schema.build().execute_serial(root, &node(7, vec![]), Request::default().stop(&stop)));
        let expected = [cut("a", STOPPED, r#"["a"]"#), cut("b", STOPPED, r#"["b"]"#)];
        if before {
            answers(&response, r#"{"a":null,"b":null}"#, &expected, Some(Cut::Stop));
        } else {
            answers(&response, r#"{"a":7,"b":null}"#, &expected[1..], Some(Cut::Stop));
        }
        assert_eq!(log.get().len(), usize::from(!before));
    }
}

/// The first reason is the one that is told, of every field.
#[test]
fn a_stop_after_the_objects_are_spent_changes_nothing() {
    let stop = Arc::new(Stop::new());
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    let stops = stop.clone();
    let kids = effect(move |frame, _| {
        let n: &Node = frame.row(0).get();
        let _ = frame.at(0).list(|items| items.extend(&n.kids));
        stops.now();
    });
    schema.effect(root, "a", Ty::OBJECT.list(), kids).child(kid);
    schema.effect(root, "b", Ty::INT, mark(&Log::default()));
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    let (ready, tree) = (schema.build(), node(0, leaves([1])));
    let expected = [cut("a", FULL, r#"["a"]"#), cut("b", FULL, r#"["b"]"#)];
    let response = block_on(ready.execute_serial(root, &tree, objects(0).stop(&stop)));
    assert!(stop.is_set());
    answers(&response, r#"{"a":null,"b":null}"#, &expected, Some(Cut::Objects));
}

#[test]
fn a_stop_after_the_last_root_field_cuts_nothing() {
    let stop = Arc::new(Stop::new());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "a", Ty::INT, stopping(&stop));
    // The request does not include this one, so nothing of the response is missing.
    schema.effect(root, "b", Ty::INT, mark(&Log::default())).when(When::bit(0));
    let ready = schema.build();
    let one = node(7, vec![]);
    answers(&block_on(ready.execute_serial(root, &one, Request::default().stop(&stop))), r#"{"a":7}"#, &[], None);
}

#[test]
fn a_non_null_root_field_that_was_not_run_costs_the_response() {
    let (stop, log) = (Stop::new(), Log::default());
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "a", Ty::INT.non_null(), mark(&log));
    schema.effect(root, "b", Ty::INT, mark(&log));
    stop.now();
    let response = block_on(schema.build().execute_serial(root, &node(7, vec![]), Request::default().stop(&stop)));
    answers(&response, "null", &[cut("a", STOPPED, r#"["a"]"#)], Some(Cut::Stop));
    assert_eq!(log.get(), [0i64; 0]);
}

/// `a` and `b` take the kids of the root, `c` is pure.
fn lists_in_turn(log: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    for key in ["a", "b"] {
        let log = log.clone();
        let kids = effect(move |frame, _| {
            let n: &Node = frame.row(0).get();
            log.push(n.id);
            let _ = frame.at(0).list(|items| items.extend(&n.kids));
        });
        schema.effect(root, key, Ty::OBJECT.list(), kids).child(kid);
    }
    schema.pure(root, "c", Ty::INT, id(log));
    schema.pure(kid, "id", Ty::INT, id(&Log::default()));
    (schema.build(), root)
}

#[test]
fn the_objects_of_all_root_fields_count_together() {
    let tree = node(0, leaves([1, 2]));
    let unresolved = |key: &str| cut(key, FULL, &format!(r#"["{key}"]"#));
    let cases = [
        (1, r#"{"a":null,"b":null,"c":null}"#, vec![unresolved("a"), unresolved("b"), unresolved("c")], 1),
        (2, r#"{"a":[{"id":1},{"id":2}],"b":null,"c":null}"#, vec![unresolved("b"), unresolved("c")], 2),
        (3, r#"{"a":[{"id":1},{"id":2}],"b":null,"c":null}"#, vec![unresolved("b"), unresolved("c")], 2),
        (4, r#"{"a":[{"id":1},{"id":2}],"b":[{"id":1},{"id":2}],"c":0}"#, vec![], 3),
    ];
    for (budget, expected, expected_errors, runs) in cases {
        let log = Log::default();
        let (ready, root) = lists_in_turn(&log);
        let response = block_on(ready.execute_serial(root, &tree, objects(budget)));
        let why = (!expected_errors.is_empty()).then_some(Cut::Objects);
        answers(&response, expected, &expected_errors, why);
        assert_eq!(log.get().len(), runs, "budget {budget}");
    }
}

/// A field that encodes too much ends the operation where it stands. The error names it.
#[test]
fn a_root_field_that_stores_too_much_is_the_last() {
    let log = Log::default();
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "a", Ty::INT, mark(&log));
    schema.effect(root, "b", Ty::STRING, effect_leaf(|_: &Node, s| s.str("a long text, longer than the budget")));
    schema.effect(root, "c", Ty::INT, mark(&log));
    let response = block_on(schema.build().execute_serial(root, &node(7, vec![]), bytes(20)));
    answers(&response, "null", &[too_large(20, r#"["b"]"#)], Some(Cut::Bytes));
    assert_eq!(log.get(), [7]);
}

/// So does one whose objects are too long when they are written.
#[test]
fn a_root_field_that_writes_too_much_is_the_last() {
    let log = Log::default();
    let (ready, root) = lists_in_turn(&log);
    let response = block_on(ready.execute_serial(root, &node(0, leaves([1, 2])), bytes(10)));
    answers(&response, "null", &[too_large(10, r#"["a",1]"#)], Some(Cut::Bytes));
    assert_eq!(log.get(), [0]);
}

/// And one that writes a leaf that is too long, after which no object starts that would
/// notice. The last field is no exception, and neither is an effect.
#[test]
fn a_root_field_with_a_long_leaf_is_the_last() {
    for stored in [false, true] {
        for more in [false, true] {
            let log = Log::default();
            let mut schema = Schema::new();
            let root = schema.position::<Node>();
            // 14 bytes to store, and 19 to write with the key and the brace.
            let long = |_: &Node, s: &mut Sink| s.str("123456789012");
            if stored {
                schema.effect(root, "a", Ty::STRING, effect_leaf(long));
            } else {
                schema.pure(root, "a", Ty::STRING, leaf(long));
            }
            if more {
                schema.effect(root, "b", Ty::INT, mark(&log));
            }
            let (ready, one) = (schema.build(), node(7, vec![]));
            let response = block_on(ready.execute_serial(root, &one, bytes(18)));
            answers(&response, "null", &[too_large(18, r#"["a"]"#)], Some(Cut::Bytes));
            assert_eq!(log.get(), [0i64; 0]);
            // Of exactly the budget it is not too long yet.
            let response = block_on(ready.execute_serial(root, &one, bytes(19)));
            assert_eq!(errors(&response), [too_large(19, if more { r#"["b"]"# } else { "[]" })]);
            assert_eq!(log.get().len(), usize::from(more));
        }
    }
}

/// The error is at the root field, wherever in its value the length was passed.
#[test]
fn a_root_field_with_a_long_leaf_below_it_is_the_last() {
    let log = Log::default();
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "a", Ty::OBJECT, maybe(|n: &Node| n.kids.first())).child(kid);
    schema.effect(root, "b", Ty::INT, mark(&log));
    schema.pure(kid, "long", Ty::STRING, leaf(|_: &Node, s| s.str("123456789012")));
    let response = block_on(schema.build().execute_serial(root, &node(7, leaves([1])), bytes(18)));
    answers(&response, "null", &[too_large(18, r#"["a"]"#)], Some(Cut::Bytes));
    assert_eq!(log.get(), [0i64; 0]);
}

/// A root field that is lost to its own failure leaves its key behind, which is no part of the
/// response and does not make it too long.
#[test]
fn a_response_lost_to_a_failure_is_not_too_long() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.effect(root, "broken", Ty::INT.non_null(), effect(|frame, _| drop(frame.at(0).fail("broken"))));
    let response = block_on(schema.build().execute_serial(root, &node(7, vec![]), bytes(4)));
    answers(&response, "null", &[r#"Failed: broken @ ["broken"]"#.to_string()], None);
}

// ---- Depth ------------------------------------------------------------------------------

const TOO_DEEP: &str = "objects and lists nest more than 128 deep, which is as deep as a plan goes";

/// Yields `n` under `lists` lists.
fn nested<'a>(out: Yield<'_, 'a>, n: &'a Node, lists: u8) -> Flow {
    if lists == 0 { out.one(n) } else { out.list(|items| nested(items.item(), n, lists - 1)) }
}

/// Yields the number 1 under `lists` lists.
fn nested_leaf(out: Yield<'_, '_>, lists: u8) -> Flow {
    if lists == 0 { out.leaf(|s| s.int(1)) } else { out.list(|items| nested_leaf(items.item(), lists - 1)) }
}

fn in_lists(ty: Ty, lists: u8) -> Ty {
    (0..lists).fold(ty, |ty, _| ty.list())
}

/// A chain of `objects` positions. Between two of them lie `lists` lists of one item, and the
/// last has a leaf in `leaf_lists` lists. Every field yields the object it is of.
#[derive(Clone, Copy, Debug)]
struct Chain {
    objects: usize,
    lists: u8,
    leaf_lists: u8,
}

impl Chain {
    /// How deep the response nests.
    fn levels(self) -> usize {
        self.objects + (self.objects - 1) * usize::from(self.lists) + usize::from(self.leaf_lists)
    }

    /// The plan, with objects yielded by effects if `stored`, and the position of the root.
    /// Listed bottom up, what is below a position is known when the builder comes to it.
    fn build(self, stored: bool, bottom_up: bool) -> (Ready, Pos) {
        let lists = self.lists;
        let mut schema = Schema::new();
        let mut at: Vec<Pos> = (0..self.objects).map(|_| schema.position::<Node>()).collect();
        if bottom_up {
            at.reverse();
        }
        for pair in at.windows(2) {
            let ty = in_lists(Ty::OBJECT, lists);
            let field = if stored {
                let kernel = effect(move |frame, _| {
                    let n: &Node = frame.row(0).get();
                    let _ = nested(frame.at(0), n, lists);
                });
                schema.effect(pair[0], "n", ty, kernel)
            } else {
                schema.pure(pair[0], "n", ty, pure_fn(move |n: &Node, _, out| nested(out, n, lists)))
            };
            field.child(pair[1]);
        }
        let leaf_lists = self.leaf_lists;
        schema.pure(at[self.objects - 1], "n", in_lists(Ty::INT, leaf_lists), pure_fn(move |_: &Node, _, out| nested_leaf(out, leaf_lists)));
        (schema.build(), at[0])
    }

    /// Runs the plan and compares the response.
    #[track_caller]
    fn run(self, stored: bool, bottom_up: bool) {
        let (ready, root) = self.build(stored, bottom_up);
        let (open, close) = (|lists: u8| "[".repeat(lists.into()), |lists: u8| "]".repeat(lists.into()));
        let above = self.objects - 1;
        let expected = [
            format!(r#"{{"n":{}"#, open(self.lists)).repeat(above),
            format!(r#"{{"n":{}1{}}}"#, open(self.leaf_lists), close(self.leaf_lists)),
            format!("{}}}", close(self.lists)).repeat(above),
        ];
        answers(&ready.run(root, &node(1, vec![])), &expected.concat(), &[], None);
    }
}

/// The message with which `build` refuses a plan.
#[track_caller]
fn refusal<T>(build: impl FnOnce() -> T) -> String {
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(build)).err().expect("the plan is refused");
    *panic.downcast::<String>().expect("a message made of its parts")
}

/// Every object is a level, and so is every list, of objects or of leaves.
#[test]
fn a_plan_nests_as_deep_as_plans_go_and_no_deeper() {
    // The number of objects, the lists between two of them, and the lists of the last leaf.
    let deepest = [(128, 0, 0), (127, 0, 1), (121, 0, 7), (64, 1, 1), (43, 2, 1), (16, 7, 7)];
    let deeper = [(129, 0, 0), (128, 0, 1), (122, 0, 7), (65, 1, 0), (64, 1, 2), (43, 2, 2), (17, 7, 0)];
    let chain = |(objects, lists, leaf_lists)| Chain { objects, lists, leaf_lists };
    let ways = [(false, false), (true, true), (false, true), (true, false)];
    // Miri takes minutes for them all.
    for (stored, bottom_up) in ways.into_iter().take(if cfg!(miri) { 1 } else { 4 }) {
        for chain in deepest.map(chain) {
            assert_eq!(chain.levels(), Plan::MAX_DEPTH);
            chain.run(stored, bottom_up);
        }
        for chain in deeper.map(chain) {
            assert_eq!(chain.levels(), Plan::MAX_DEPTH + 1);
            assert_eq!(refusal(|| chain.build(stored, bottom_up)), TOO_DEEP, "{chain:?}");
        }
    }
}

/// The deepest plans there are, on a thread with a quarter of the stack that Rust gives one.
/// Unoptimized they need less than half of that.
#[test]
#[cfg_attr(miri, ignore = "Miri does not run on the thread's stack")]
fn the_deepest_plans_fit_a_small_stack() {
    for (objects, lists, leaf_lists) in [(128, 0, 0), (64, 1, 1), (16, 7, 7)] {
        for stored in [false, true] {
            let run = move || Chain { objects, lists, leaf_lists }.run(stored, false);
            std::thread::Builder::new().stack_size(512 << 10).spawn(run).unwrap().join().unwrap();
        }
    }
}

/// `{ <short> { ... } <long> { n { ... } } }`: both ways lead to a chain of `tail` objects, the
/// short one at once, and the long one through one more object and seven lists twice.
fn two_ways(tail: usize, short_first: bool) -> Plan {
    let mut schema = Schema::new();
    let (root, middle) = (schema.position::<Node>(), schema.position::<Node>());
    let at: Vec<Pos> = (0..tail).map(|_| schema.position::<Node>()).collect();
    let short = |schema: &mut Schema| {
        schema.pure(root, "short", Ty::OBJECT, object(|n: &Node| n)).child(at[0]);
    };
    if short_first {
        short(&mut schema);
    }
    for (from, key, to) in [(root, "long", middle), (middle, "n", at[0])] {
        schema.pure(from, key, in_lists(Ty::OBJECT, 7), pure_fn(|n: &Node, _, out| nested(out, n, 7))).child(to);
    }
    if !short_first {
        short(&mut schema);
    }
    for pair in at.windows(2) {
        schema.pure(pair[0], "n", Ty::OBJECT, object(|n: &Node| n)).child(pair[1]);
    }
    schema.pure(at[tail - 1], "id", Ty::INT, id(&Log::default()));
    schema.build().plan
}

/// The long way takes 16 levels to where the two meet.
#[test]
fn a_position_with_two_parents_counts_from_the_deeper_one() {
    for short_first in [false, true] {
        two_ways(Plan::MAX_DEPTH - 16, short_first);
        assert_eq!(refusal(|| two_ways(Plan::MAX_DEPTH - 15, short_first)), TOO_DEEP);
    }
}

/// An object of which nothing is selected is a level too.
#[test]
fn an_object_without_fields_is_a_level() {
    let build = |levels: usize| {
        let mut schema = Schema::new();
        let at: Vec<Pos> = (0..levels).map(|_| schema.position::<Node>()).collect();
        for pair in at.windows(2) {
            schema.pure(pair[0], "n", Ty::OBJECT, object(|n: &Node| n)).child(pair[1]);
        }
        schema.build()
    };
    build(Plan::MAX_DEPTH);
    assert_eq!(refusal(|| build(Plan::MAX_DEPTH + 1)), TOO_DEEP);
}

/// The last field of each position is a short way down, which does not make it less deep.
#[test]
fn a_shallow_field_hides_no_deep_one() {
    let build = |levels: usize| {
        let mut schema = Schema::new();
        let at: Vec<Pos> = (0..levels).map(|_| schema.position::<Node>()).collect();
        for pair in at.windows(2) {
            schema.pure(pair[1], "n", Ty::OBJECT, object(|n: &Node| n)).child(pair[0]);
            schema.pure(pair[1], "last", Ty::OBJECT, object(|n: &Node| n)).child(at[0]);
        }
        schema.pure(at[0], "id", Ty::INT, id(&Log::default()));
        schema.build()
    };
    build(Plan::MAX_DEPTH);
    assert_eq!(refusal(|| build(Plan::MAX_DEPTH + 1)), TOO_DEEP);
}

#[test]
fn a_cycle_is_called_one() {
    // Through three objects, and through lists.
    for lists in [0, 7] {
        let mut schema = Schema::new();
        let at = [(); 3].map(|()| schema.position::<Node>());
        for index in 0..3 {
            schema.pure(at[index], "n", in_lists(Ty::OBJECT, lists), pure_fn(move |n: &Node, _, out| nested(out, n, lists))).child(at[(index + 1) % 3]);
        }
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| schema.build())).err().expect("the plan is refused");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"positions form a cycle"));
    }
}

/// One poll is enough for a request that nothing holds up, limits or none.
#[test]
fn limits_add_no_poll() {
    let (ready, root) = marked_pure_kids(Ty::OBJECT.list(), one_by_one(), &Log::default());
    let (stop, tree) = (Stop::new(), node(0, leaves([1])));
    let request = Request::default().stop(&stop).budget(Budget { points: 0, objects: 1, bytes: 100, errors: 0 });
    let mut future = std::pin::pin!(ready.execute(root, &tree, request));
    let Poll::Ready(response) = future.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) else { panic!("nothing waits") };
    answers(&response, r#"{"kids":[{"mark":1}]}"#, &[], None);
}
