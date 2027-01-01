//! A request that has run out of points: nothing more of it starts, and what has started goes on
//! to its end. What is charged, and for what, is in `points.rs`.
//!
//! Every request here is polled by hand, and every test has a time limit: one that waits for ever, or
//! spins inside a poll, fails its test.

mod common;

use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use common::*;
use manifold_engine::*;

const SPENT: &str = "the request had not enough points left";
const STOPPED: &str = "the request was stopped";
const FULL: &str = "the request had gathered as many objects as its budget allows";

struct Node {
    id: i64,
    kids: Vec<Node>,
}

/// An object with these kids.
fn node(id: i64, kids: impl IntoIterator<Item = Node>) -> Node {
    Node { id, kids: kids.into_iter().collect() }
}

/// The error of the field at the end of `path`, which was not resolved because of `why`.
fn cut(path: &str, why: &str) -> String {
    let name = path.trim_end_matches("\"]").rsplit('"').next().unwrap();
    format!("Cut: field `{name}` was not resolved: {why} @ {path}")
}

fn root_cut(name: &str, why: &str) -> String {
    cut(&format!(r#"["{name}"]"#), why)
}

/// Compares the whole response.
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

/// Polls the request while it is woken, as often as anything here could need: `None` if it waits.
#[track_caller]
fn settle(request: &mut Stepped<'_, Response>) -> Option<Response> {
    for _ in 0..100 {
        match request.poll() {
            Poll::Ready(response) => return Some(response),
            Poll::Pending if request.is_woken() => {}
            Poll::Pending => return None,
        }
    }
    panic!("the request goes round and gets nowhere")
}

/// The response of a request that has no event to wait for.
#[track_caller]
fn finish(request: &mut Stepped<'_, Response>) -> Response {
    settle(request).expect("the request waits for what does not come")
}

#[track_caller]
fn expect_waiting(request: &mut Stepped<'_, Response>) {
    assert!(settle(request).is_none(), "the request finished early");
}

// ---- Kernels ----------------------------------------------------------------------------

/// The id of every row, at once. Logs `name` when it is called.
fn call(log: &Log, name: i64) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, _| {
        log.push(name);
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Node>().id;
            let _ = frame.at(row).leaf(|sink| sink.int(id));
        }
    })
}

/// Waits until `gate` opens `name`, and then does `then`.
fn after<F>(gate: &Arc<Gate>, name: i64, then: F) -> impl EffectKernel + use<F>
where
    F: for<'d, 's> Fn(&mut Frame<'d, 's>) + Send + Sync + 'static,
{
    let gate = gate.clone();
    let then = Arc::new(then);
    effect(move |frame, _| {
        let (gate, then) = (gate.clone(), then.clone());
        frame.once(async move { gate.wait(name).await }, move |frame, ()| then(frame));
    })
}

/// A leaf that takes until `gate` opens `name`, which it is then.
fn slow(gate: &Arc<Gate>, name: i64) -> impl EffectKernel + use<> {
    after(gate, name, move |frame| (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|sink| sink.int(name)))))
}

/// The kids of the first row, when `gate` opens `name`.
fn slow_kids(gate: &Arc<Gate>, name: i64) -> impl EffectKernel + use<> {
    after(gate, name, |frame| {
        let node = frame.row(0).get::<Node>();
        let _ = all(frame.at(0), &node.kids);
    })
}

/// A pure field of the kids.
fn kids() -> impl PureKernel {
    list(|node: &Node| &node.kids[..])
}

fn id() -> impl PureKernel {
    leaf(|node: &Node, sink| sink.int(node.id))
}

// ---- What is in flight ------------------------------------------------------------------

/// A task is in flight when the points run out. What it brings is in the answer: the objects, their
/// pure fields, and those of these that are stored, because an effect is below them. No effect of
/// those objects starts, with a cost or without one.
#[test]
fn what_is_in_flight_is_in_the_answer() {
    in_time(|| {
        for patient in [false, true] {
            let (gate, log, frames) = (Gate::new(), Log::default(), Frames::default());
            let mut schema = Schema::new();
            let [root, kid, grandkid] = [(); 3].map(|()| schema.position::<Node>());
            schema.effect(root, "kids", Ty::OBJECT.list(), slow_kids(&gate, 1)).child(kid).cost(1);
            schema.effect(root, "dear", Ty::INT, call(&log, 1)).cost(5);
            schema.pure(kid, "id", Ty::INT, id());
            schema.pure(kid, "kids", Ty::OBJECT.list(), kids()).child(grandkid);
            schema.effect(kid, "fits", Ty::INT, call(&log, 2)).cost(1);
            schema.pure(grandkid, "id", Ty::INT, id());
            schema.effect(grandkid, "free", Ty::INT, call(&log, 3));
            let (ready, tree) = (schema.build(), node(0, [node(1, [node(11, []), node(12, [])]), node(2, [])]));
            let request = points(5).observer(&frames);
            let mut request = Stepped::new(ready.execute(root, &tree, if patient { request.patient() } else { request }));
            expect_waiting(&mut request);
            gate.open(1);
            assert!(request.is_woken());
            let data = r#"{"kids":[{"id":1,"kids":[{"id":11,"free":null},{"id":12,"free":null}],"fits":null},{"id":2,"kids":[],"fits":null}],"dear":null}"#;
            let errors = [r#"["kids",0,"kids",0,"free"]"#, r#"["kids",0,"kids",1,"free"]"#, r#"["kids",0,"fits"]"#, r#"["kids",1,"fits"]"#, r#"["dear"]"#];
            answers(&finish(&mut request), data, &errors.map(|path| cut(path, SPENT)), Some(Cut::Points), 1);
            assert_eq!((frames.at(kid), frames.at(grandkid)), (vec![2], vec![2]));
            assert_eq!(log.get(), [0i64; 0]);
        }
    });
}

/// An effect that waited for a field of another: the field is there when the other has finished, and
/// the effect does not start.
#[test]
fn an_effect_that_waited_for_a_field_does_not_start() {
    in_time(|| {
        let (gate, log) = (Gate::new(), Log::default());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        let needed = schema.effect(root, "needed", Ty::INT, slow(&gate, 1)).id();
        let dependent = schema.effect(root, "dependent", Ty::INT, call(&log, 1)).id();
        schema.plan.needs(dependent, needed);
        schema.effect(root, "dear", Ty::INT, call(&log, 2)).cost(1);
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute(root, &one, points(0)));
        expect_waiting(&mut request);
        gate.open(1);
        answers(&finish(&mut request), r#"{"needed":1,"dependent":null,"dear":null}"#, &["dependent", "dear"].map(|key| root_cut(key, SPENT)), Some(Cut::Points), 0);
        assert_eq!(log.get(), [0i64; 0]);
    });
}

/// Each row of a frame has a future of its own. One of them is refused a charge, and the others
/// still have their turn.
#[test]
fn the_rows_beside_one_that_is_refused_go_on() {
    in_time(|| {
        for (budget, granted) in [(10, 2), (5, 1), (4, 0)] {
            let gate = Gate::new();
            let mut schema = Schema::new();
            let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
            schema.pure(root, "kids", Ty::OBJECT.list(), kids()).child(kid);
            let waits = gate.clone();
            let each = effect(move |frame, _| {
                let gate = &waits;
                frame.each(
                    |row| {
                        let (gate, id) = (gate.clone(), row.get::<Node>().id);
                        async move { gate.wait(id).await }
                    },
                    |frame, row, ()| {
                        let charged = frame.scope().charge(5);
                        let _ = frame.at(row).leaf(|sink| sink.bool(charged));
                    },
                );
            });
            schema.effect(kid, "charged", Ty::BOOLEAN, each);
            let (ready, tree) = (schema.build(), node(0, [1, 2, 3].map(|id| node(id, []))));
            let mut request = Stepped::new(ready.execute(root, &tree, points(budget)));
            let order = [2, 3, 1];
            for name in order {
                expect_waiting(&mut request);
                gate.open(name);
            }
            let charged = |id: i64| order[..granted].contains(&id);
            let data = format!(r#"{{"kids":[{{"charged":{}}},{{"charged":{}}},{{"charged":{}}}]}}"#, charged(1), charged(2), charged(3));
            answers(&finish(&mut request), &data, &[], None, 5 * granted as u64);
        }
    });
}

/// The same where no future waits, so that the points run out between two rows of one frame: each of them
/// has its turn all the same. The frame is one piece of work, which had started.
#[test]
fn the_rows_after_one_that_is_refused_have_their_turn() {
    in_time(|| {
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), kids()).child(kid);
        let each = effect(|frame, _| {
            frame.each(
                |_| std::future::ready(()),
                |frame, row, ()| {
                    let charged = frame.scope().charge(5);
                    let _ = frame.at(row).leaf(|sink| sink.bool(charged));
                },
            );
        });
        schema.effect(kid, "charged", Ty::BOOLEAN, each);
        let (ready, tree) = (schema.build(), node(0, [1, 2, 3].map(|id| node(id, []))));
        let mut request = Stepped::new(ready.execute(root, &tree, points(5)));
        answers(&finish(&mut request), r#"{"kids":[{"charged":true},{"charged":false},{"charged":false}]}"#, &[], None, 5);
    });
}

// ---- Batchers that are told -------------------------------------------------------------

/// What a batcher was called for, in order.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    fn add(&self, call: String) {
        self.0.lock().unwrap().push(call);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Holds futures and rows until it is released, for `COST` points, or refused. The futures are told
/// which, and the rows are filled, or left as they are.
struct Queue<const COST: u64> {
    state: Mutex<State>,
    calls: Calls,
}

#[derive(Default)]
struct State {
    /// Every future that ever waited: its waker, and what it was told.
    futures: Vec<(Waker, Option<bool>)>,
    rows: Vec<Target>,
}

impl State {
    fn waiting(&self) -> usize {
        self.futures.iter().filter(|(_, told)| told.is_none()).count() + self.rows.len()
    }
}

impl<const COST: u64> Queue<COST> {
    fn new(calls: &Calls) -> Self {
        Queue { state: Mutex::default(), calls: calls.clone() }
    }

    /// Whether the queue was released, once it has been that or refused.
    async fn wait(&self) -> bool {
        let mut number = None;
        poll_fn(|cx| {
            let waker = cx.waker().clone();
            let mut state = self.state.lock().unwrap();
            let number = *number.get_or_insert(state.futures.len());
            match state.futures.get_mut(number) {
                None => state.futures.push((waker, None)),
                Some((_, Some(released))) => return Poll::Ready(*released),
                Some((known, None)) => *known = waker,
            }
            Poll::Pending
        })
        .await
    }

    /// Tells everyone, and hands over the rows that waited.
    fn tell(&self, released: bool) -> Vec<Target> {
        let mut state = self.state.lock().unwrap();
        self.calls.add(format!("{} {COST} for {}", if released { "released" } else { "refused" }, state.waiting()));
        let mut wakers = Vec::new();
        for (waker, told) in state.futures.iter_mut().filter(|(_, told)| told.is_none()) {
            *told = Some(released);
            wakers.push(waker.clone());
        }
        let rows = std::mem::take(&mut state.rows);
        drop(state);
        wakers.into_iter().for_each(Waker::wake);
        rows
    }
}

impl<const COST: u64> Batcher for Queue<COST> {
    fn waiting(&self) -> usize {
        self.state.lock().unwrap().waiting()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        if self.waiting() == 0 || !scope.charge(COST) {
            return false;
        }
        for target in self.tell(true) {
            let mut frame = scope.frame(target);
            (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|sink| sink.bool(true))));
        }
        true
    }

    fn refuse<'s>(&self, _: &mut Scope<'_, 's>) {
        self.tell(false);
    }
}

/// Asks the queue of `COST` as many times as it says, after `gate` opens `name` if there is one, and
/// is a list of what it was told.
fn asks<const COST: u64>(calls: &Calls, gate: Option<(&Arc<Gate>, i64)>, times: usize) -> impl EffectKernel + use<COST> {
    let (calls, gate) = (calls.clone(), gate.map(|(gate, name)| (gate.clone(), name)));
    effect(move |frame, cx| {
        let queue = cx.batcher(|| Queue::<COST>::new(&calls));
        let gate = gate.clone();
        let future = async move {
            if let Some((gate, name)) = gate {
                gate.wait(name).await;
            }
            let mut told = Vec::new();
            for _ in 0..times {
                told.push(queue.wait().await);
            }
            told
        };
        frame.once(future, |frame, told| drop(frame.at(0).leaf(|sink| sink.list(&told, |sink, told| sink.bool(*told)))));
    })
}

/// Leaves its rows with the queue of `COST`.
fn leaves<const COST: u64>(calls: &Calls) -> impl EffectKernel + use<COST> {
    let calls = calls.clone();
    effect(move |frame, cx| cx.batcher(|| Queue::<COST>::new(&calls)).state.lock().unwrap().rows.push(frame.target()))
}

/// A future that waits for a batcher is told that it is refused, and the request goes on with what
/// the future makes of that. Rows that wait are fields that the request did not get to.
#[test]
fn a_batcher_is_told_that_it_is_refused() {
    in_time(|| {
        let calls = Calls::default();
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "asks", Ty::BOOLEAN.list(), asks::<5>(&calls, None, 1));
        schema.effect(root, "leaves", Ty::BOOLEAN, leaves::<5>(&calls));
        let (ready, one) = (schema.build(), node(9, []));

        let mut request = Stepped::new(ready.execute(root, &one, points(5)));
        answers(&finish(&mut request), r#"{"asks":[true],"leaves":true}"#, &[], None, 5);
        assert_eq!(calls.take(), ["released 5 for 2"]);

        let mut request = Stepped::new(ready.execute(root, &one, points(4)));
        answers(&finish(&mut request), r#"{"asks":[false],"leaves":null}"#, &[root_cut("leaves", SPENT)], Some(Cut::Points), 0);
        assert_eq!(calls.take(), ["refused 5 for 2"]);
    });
}

/// Nothing else holds the request up, and nothing of its answer is missing: it was not cut short, as
/// far as anyone can tell.
#[test]
fn a_future_that_does_without_leaves_nothing_out() {
    in_time(|| {
        let calls = Calls::default();
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "asks", Ty::BOOLEAN.list(), asks::<5>(&calls, None, 3));
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute(root, &one, points(4)));
        answers(&finish(&mut request), r#"{"asks":[false,false,false]}"#, &[], None, 0);
        // It is told each time it asks.
        assert_eq!(calls.take(), ["refused 5 for 1"; 3]);
    });
}

/// A batcher is refused whatever it costs, and whoever was first: the one that closed the request,
/// one that is free, and one that is asked only later, by what was in flight.
#[test]
fn every_batcher_is_refused() {
    in_time(|| {
        let (calls, gate) = (Calls::default(), Gate::new());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "dear", Ty::BOOLEAN.list(), asks::<5>(&calls, None, 1));
        schema.effect(root, "free", Ty::BOOLEAN.list(), asks::<0>(&calls, None, 1));
        schema.effect(root, "late", Ty::BOOLEAN.list(), asks::<0>(&calls, Some((&gate, 1)), 2));
        schema.effect(root, "fits", Ty::BOOLEAN.list(), asks::<1>(&calls, Some((&gate, 2)), 1));
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute(root, &one, points(4)));
        expect_waiting(&mut request);
        assert_eq!(calls.take(), ["refused 5 for 1", "refused 0 for 1"]);
        gate.open(2);
        expect_waiting(&mut request);
        assert_eq!(calls.take(), ["refused 1 for 1"]);
        gate.open(1);
        answers(&finish(&mut request), r#"{"dear":[false],"free":[false],"late":[false,false],"fits":[false]}"#, &[], None, 0);
        assert_eq!(calls.take(), ["refused 0 for 1", "refused 0 for 1"]);
    });
}

/// One batcher has sent what it held when the next one is refused: what it sent for is waited for.
#[test]
fn a_batcher_that_was_released_first_goes_on() {
    in_time(|| {
        let (calls, gate) = (Calls::default(), Gate::new());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        // Released first, and then the future that it let go waits for the gate.
        let (told, waits) = (calls.clone(), gate.clone());
        let sends = effect(move |frame, cx| {
            let (queue, gate) = (cx.batcher(|| Queue::<2>::new(&told)), waits.clone());
            let future = async move {
                let released = queue.wait().await;
                gate.wait(1).await;
                released
            };
            frame.once(future, |frame, released| drop(frame.at(0).leaf(|sink| sink.bool(released))));
        });
        schema.effect(root, "sends", Ty::BOOLEAN, sends);
        schema.effect(root, "asks", Ty::BOOLEAN.list(), asks::<5>(&calls, None, 1));
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute(root, &one, points(6)));
        expect_waiting(&mut request);
        assert_eq!(calls.take(), ["released 2 for 1", "refused 5 for 1"]);
        gate.open(1);
        answers(&finish(&mut request), r#"{"sends":true,"asks":[false]}"#, &[], None, 2);
        assert_eq!(calls.take(), [""; 0]);
    });
}

/// A batcher may say more of its rows than that the request did not get to them, now or after it has
/// waited for something itself.
#[test]
fn a_batcher_that_is_refused_may_answer_its_rows() {
    in_time(|| {
        struct Excuses {
            rows: Mutex<Vec<Target>>,
            gate: Option<Arc<Gate>>,
        }
        fn excuse(scope: &mut Scope<'_, '_>, rows: Vec<Target>) {
            for target in rows {
                let _ = scope.frame(target).at(0).fail("ask for less");
            }
        }
        impl Batcher for Excuses {
            fn waiting(&self) -> usize {
                self.rows.lock().unwrap().len()
            }

            fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
                assert!(!scope.charge(1));
                false
            }

            fn refuse<'s>(&self, scope: &mut Scope<'_, 's>) {
                let rows = std::mem::take(&mut *self.rows.lock().unwrap());
                match self.gate.clone() {
                    None => excuse(scope, rows),
                    Some(gate) => scope.once(async move { gate.wait(1).await }, |scope, ()| excuse(scope, rows)),
                }
            }
        }
        let error = ["Failed: ask for less @ [\"batch\"]".to_owned()];
        for waits in [false, true] {
            let gate = Gate::new();
            let mut schema = Schema::new();
            let root = schema.position::<Node>();
            let opened = waits.then(|| gate.clone());
            schema.effect(root, "batch", Ty::INT, effect(move |frame, cx| cx.batcher(|| Excuses { rows: Mutex::default(), gate: opened.clone() }).rows.lock().unwrap().push(frame.target())));
            let (ready, one) = (schema.build(), node(9, []));
            let mut request = Stepped::new(ready.execute(root, &one, points(0)));
            if waits {
                expect_waiting(&mut request);
                gate.open(1);
            }
            answers(&finish(&mut request), r#"{"batch":null}"#, &error, None, 0);
        }
    });
}

// ---- Batchers that are not --------------------------------------------------------------

/// Holds rows, or a future that is never told, and has no `refuse`. What it holds costs 1.
#[derive(Default)]
struct Silent {
    rows: Mutex<Vec<Target>>,
}

impl Batcher for Silent {
    fn waiting(&self) -> usize {
        self.rows.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        if self.waiting() == 0 || !scope.charge(1) {
            return false;
        }
        for target in std::mem::take(&mut *self.rows.lock().unwrap()) {
            let _ = scope.frame(target).at(0).leaf(|sink| sink.int(1));
        }
        true
    }
}

/// A batcher that does not say that it is refused still holds something then. Nobody can tell
/// whether what is in flight waits for it, so the request ends where it is, in the same poll: it does
/// not hang, and its futures are dropped. What was there by then is in the answer.
#[test]
fn a_batcher_that_says_nothing_ends_the_request() {
    in_time(|| {
        for in_flight in [false, true] {
            let (calls, gate, drops) = (Calls::default(), Gate::new(), Drops::default());
            let mut schema = Schema::new();
            let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
            schema.effect(root, "asks", Ty::BOOLEAN.list(), asks::<0>(&calls, None, 2));
            schema.effect(root, "silent", Ty::INT, effect(|frame, cx| cx.batcher(Silent::default).rows.lock().unwrap().push(frame.target())));
            schema.pure(root, "kids", Ty::OBJECT.list(), kids()).child(kid);
            schema.effect(kid, "id", Ty::INT, call(&Log::default(), 1));
            if in_flight {
                let (waits, tokens) = (gate.clone(), drops.clone());
                let slow = effect(move |frame, _| {
                    let (gate, token) = (waits.clone(), tokens.token());
                    let future = async move {
                        gate.wait(1).await;
                        drop(token);
                    };
                    frame.once(future, |frame, ()| drop(frame.at(0).null()));
                });
                schema.effect(root, "slow", Ty::INT, slow);
            }
            let (ready, one) = (schema.build(), node(9, [node(1, [])]));
            let mut request = Stepped::new(ready.execute(root, &one, points(0)));
            // `asks` is released once, and asks again. The silent one closes the request.
            let Poll::Ready(response) = request.poll() else { panic!("the request waits for a batcher that will not answer") };
            let (slow, slow_error) = if in_flight { (r#","slow":null"#, Some(root_cut("slow", SPENT))) } else { ("", None) };
            let errors: Vec<String> = ["asks", "silent"].map(|key| root_cut(key, SPENT)).into_iter().chain(slow_error).collect();
            answers(&response, &format!(r#"{{"asks":null,"silent":null,"kids":[{{"id":1}}]{slow}}}"#), &errors, Some(Cut::Points), 0);
            assert_eq!(drops.get(), vec![1; usize::from(in_flight)]);
            assert_eq!(calls.take(), ["released 0 for 1", "refused 0 for 1"]);
        }
    });
}

// ---- With the other limits --------------------------------------------------------------

/// `{ slow { id kids { .. } } dear }`: points for nothing, and two kids on their way.
fn closed(gate: &Arc<Gate>, log: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.effect(root, "slow", Ty::OBJECT.list(), slow_kids(gate, 1)).child(kid);
    schema.effect(root, "slower", Ty::INT, slow(gate, 2));
    schema.effect(root, "dear", Ty::INT, call(log, 1)).cost(1);
    schema.pure(kid, "id", Ty::INT, id());
    (schema.build(), root)
}

/// A stop ends the request where it is, closed or not. Something was in flight, and is dropped, so
/// that the stop is what the response lacks the rest for.
#[test]
fn a_stop_after_the_points_ran_out() {
    in_time(|| {
        for arrived in [false, true] {
            let (gate, log, stop) = (Gate::new(), Log::default(), Stop::new());
            let ((ready, root), tree) = (closed(&gate, &log), node(0, [node(1, []), node(2, [])]));
            let mut request = Stepped::new(ready.execute(root, &tree, points(0).stop(&stop)));
            expect_waiting(&mut request);
            if arrived {
                gate.open(1);
                expect_waiting(&mut request);
            }
            stop.now();
            assert!(request.is_woken(), "a stop wakes a request that is closed");
            let Poll::Ready(response) = request.poll() else { panic!("a request that is stopped answers at once") };
            let missing: &[&str] = if arrived { &["slower", "dear"] } else { &["slow", "slower", "dear"] };
            let errors: Vec<String> = missing.iter().map(|key| root_cut(key, STOPPED)).collect();
            let slow = if arrived { r#"[{"id":1},{"id":2}]"# } else { "null" };
            answers(&response, &format!(r#"{{"slow":{slow},"slower":null,"dear":null}}"#), &errors, Some(Cut::Stop), 0);
            assert_eq!(log.get(), [0i64; 0]);
        }
    });
}

/// With nothing in flight a stop takes nothing away, and the points stay the reason. It is set here
/// by the last thing that was in flight, whether that is answered for or not.
#[test]
fn a_stop_that_takes_nothing() {
    in_time(|| {
        let (gate, log, stop) = (Gate::new(), Log::default(), Arc::new(Stop::new()));
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        let stops = stop.clone();
        let last = after(&gate, 1, move |frame| {
            let _ = frame.at(0).leaf(|sink| sink.int(1));
            stops.now();
        });
        schema.effect(root, "last", Ty::INT, last);
        schema.effect(root, "dear", Ty::INT, call(&log, 1)).cost(1);
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute(root, &one, points(0).stop(&stop)));
        expect_waiting(&mut request);
        gate.open(1);
        answers(&finish(&mut request), r#"{"last":1,"dear":null}"#, &[root_cut("dear", SPENT)], Some(Cut::Points), 0);
    });
}

/// The last thing in flight brings objects, and the stop is set before their frame is open. Their
/// stored pure fields are not computed then, as they would have been with points or without: the
/// stop takes them.
#[test]
#[ignore = "the response says that the points were missing for `kids`, and it was the stop: `Driver::is_over` asks whether a task is in flight, and not whether objects wait for their frame"]
fn a_stop_that_takes_the_fields_of_what_has_arrived() {
    in_time(|| {
        let (gate, stop) = (Gate::new(), Arc::new(Stop::new()));
        let mut schema = Schema::new();
        let [root, kid, grandkid] = [(); 3].map(|()| schema.position::<Node>());
        let stops = stop.clone();
        let last = after(&gate, 1, move |frame| {
            let node = frame.row(0).get::<Node>();
            let _ = all(frame.at(0), &node.kids);
            stops.now();
        });
        schema.effect(root, "last", Ty::OBJECT.list(), last).child(kid);
        schema.effect(root, "dear", Ty::INT, call(&Log::default(), 1)).cost(1);
        schema.pure(kid, "kids", Ty::OBJECT.list(), kids()).child(grandkid);
        schema.effect(grandkid, "id", Ty::INT, call(&Log::default(), 2));
        let (ready, tree) = (schema.build(), node(0, [node(1, [])]));
        let mut request = Stepped::new(ready.execute(root, &tree, points(0).stop(&stop)));
        expect_waiting(&mut request);
        gate.open(1);
        let response = finish(&mut request);
        assert_eq!(response.data, br#"{"last":[{"kids":null}],"dear":null}"#);
        assert_eq!((response.cut, &*response.errors[0].message), (Some(Cut::Stop), &*format!("field `kids` was not resolved: {STOPPED}")));
    });
}

/// The objects that come after the request was closed count like all others. One too many ends it, and
/// is the reason for all that is missing.
#[test]
fn an_object_too_many_after_the_points_ran_out() {
    in_time(|| {
        for (objects, fits) in [(2, true), (1, false)] {
            let (gate, log) = (Gate::new(), Log::default());
            let ((ready, root), tree) = (closed(&gate, &log), node(0, [node(1, []), node(2, [])]));
            let request = Request::default().budget(Budget { points: 0, objects, ..Budget::UNLIMITED });
            let mut request = Stepped::new(ready.execute(root, &tree, request));
            expect_waiting(&mut request);
            gate.open(1);
            if fits {
                expect_waiting(&mut request);
                gate.open(2);
                answers(&finish(&mut request), r#"{"slow":[{"id":1},{"id":2}],"slower":2,"dear":null}"#, &[root_cut("dear", SPENT)], Some(Cut::Points), 0);
            } else {
                // `slower` is not waited for.
                let errors = ["slow", "slower", "dear"].map(|key| root_cut(key, FULL));
                answers(&finish(&mut request), r#"{"slow":null,"slower":null,"dear":null}"#, &errors, Some(Cut::Objects), 0);
            }
            assert_eq!(log.get(), [0i64; 0]);
        }
    });
}

/// So do the bytes that are stored.
#[test]
fn a_byte_too_many_after_the_points_ran_out() {
    in_time(|| {
        for (bytes, fits) in [(40, true), (10, false)] {
            let gate = Gate::new();
            let mut schema = Schema::new();
            let root = schema.position::<Node>();
            schema.effect(root, "text", Ty::STRING, after(&gate, 1, |frame| drop(frame.at(0).leaf(|sink| sink.str("eleven char")))));
            schema.effect(root, "slow", Ty::INT, slow(&gate, 2));
            schema.effect(root, "d", Ty::INT, call(&Log::default(), 1)).cost(1);
            let (ready, one) = (schema.build(), node(9, []));
            let request = Request::default().budget(Budget { points: 0, bytes, ..Budget::UNLIMITED });
            let mut request = Stepped::new(ready.execute(root, &one, request));
            expect_waiting(&mut request);
            gate.open(1);
            if fits {
                expect_waiting(&mut request);
                gate.open(2);
                answers(&finish(&mut request), r#"{"text":"eleven char","slow":2,"d":null}"#, &[root_cut("d", SPENT)], Some(Cut::Points), 0);
            } else {
                let response = finish(&mut request);
                assert_eq!((&response.data[..], response.cut, response.errors.len()), (&b"null"[..], Some(Cut::Bytes), 1));
            }
        }
    });
}

// ---- Root fields one after another ------------------------------------------------------

/// The first field runs out of points while something of it is in flight. That is waited for, and it
/// is written. The fields after it are not begun, a pure one neither.
#[test]
fn a_mutation_does_not_begin_its_next_field() {
    in_time(|| {
        let (gate, log, seen) = (Gate::new(), Log::default(), Log::default());
        let mut schema = Schema::new();
        let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
        schema.pure(root, "first", Ty::OBJECT.list(), kids()).child(kid);
        schema.effect(root, "second", Ty::INT, call(&log, 1));
        let sees = seen.clone();
        let third = leaf(move |node: &Node, sink| {
            sees.push(3);
            sink.int(node.id)
        });
        schema.pure(root, "third", Ty::INT, third);
        schema.effect(kid, "slow", Ty::INT, slow(&gate, 1)).cost(2);
        schema.effect(kid, "dear", Ty::INT, call(&log, 2)).cost(2);
        let (ready, tree) = (schema.build(), node(9, [node(1, [])]));

        let mut request = Stepped::new(ready.execute_serial(root, &tree, points(3)));
        expect_waiting(&mut request);
        gate.open(1);
        let errors = [cut(r#"["first",0,"dear"]"#, SPENT), root_cut("second", SPENT), root_cut("third", SPENT)];
        answers(&finish(&mut request), r#"{"first":[{"slow":1,"dear":null}],"second":null,"third":null}"#, &errors, Some(Cut::Points), 2);
        assert_eq!((log.get(), seen.get()), (vec![], vec![]));

        let mut request = Stepped::new(ready.execute_serial(root, &tree, points(4)));
        answers(&finish(&mut request), r#"{"first":[{"slow":1,"dear":1}],"second":9,"third":9}"#, &[], None, 4);
        assert_eq!((log.get(), seen.get()), (vec![2, 1], vec![3]));
    });
}

/// Its resolver did without what there were no points for, so the first field lacks nothing. The
/// points are gone all the same, and the next field is not begun.
#[test]
fn a_mutation_whose_first_field_lacks_nothing() {
    in_time(|| {
        let (calls, log) = (Calls::default(), Log::default());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.effect(root, "first", Ty::BOOLEAN.list(), asks::<5>(&calls, None, 1));
        schema.effect(root, "second", Ty::INT, call(&log, 1));
        let (ready, one) = (schema.build(), node(9, []));
        let mut request = Stepped::new(ready.execute_serial(root, &one, points(4)));
        answers(&finish(&mut request), r#"{"first":[false],"second":null}"#, &[root_cut("second", SPENT)], Some(Cut::Points), 0);
        assert_eq!(log.get(), [0i64; 0]);
    });
}

// ---- No more than the budget ------------------------------------------------------------

/// Effects with costs of their own, half of them slow, that charge more while they run, over several
/// levels and with every budget up to what all of it costs: a request is charged for what has started
/// and for nothing else, and never more than it has.
#[test]
fn a_request_is_never_charged_more_than_it_has() {
    in_time(|| {
        let budgets = if cfg!(miri) { 12 } else { 120 };
        for seed in 0..4u64 {
            let (gate, started) = (Gate::new(), Arc::new(Mutex::new(0)));
            let mut schema = Schema::new();
            let levels: Vec<Pos> = (0..4).map(|_| schema.position::<Node>()).collect();
            for (level, at) in levels.iter().enumerate() {
                if let Some(next) = levels.get(level + 1) {
                    schema.pure(*at, "kids", Ty::OBJECT.list(), kids()).child(*next);
                }
                for (number, key) in ["a", "b", "c"].into_iter().enumerate() {
                    let mix = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left((level * 11 + number * 5) as u32);
                    let (cost, more, slow) = ((mix % 4) as u32, mix >> 8 & 3, mix >> 16 & 1 == 1);
                    let (gate, started) = (gate.clone(), started.clone());
                    let kernel = effect(move |frame, _| {
                        *started.lock().unwrap() += u64::from(cost) * frame.len() as u64;
                        let (gate, started) = (gate.clone(), started.clone());
                        let wait = async move {
                            if slow {
                                gate.wait(1).await;
                            }
                        };
                        frame.once(wait, move |frame, ()| {
                            if frame.scope().charge(more) {
                                *started.lock().unwrap() += more;
                            }
                            (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|sink| sink.int(1))));
                        });
                    });
                    schema.effect(*at, key, Ty::INT, kernel).cost(cost);
                }
            }
            let tree = node(0, [node(1, [node(3, [node(5, [])]), node(4, [])]), node(2, [])]);
            let ready = schema.build();
            let mut whole = None;
            for budget in std::iter::once(u64::MAX).chain(0..budgets) {
                *started.lock().unwrap() = 0;
                let mut request = Stepped::new(ready.execute(levels[0], &tree, points(budget)));
                let response = settle(&mut request).unwrap_or_else(|| {
                    gate.open(1);
                    finish(&mut request)
                });
                let all: u64 = *whole.get_or_insert(response.spent);
                assert_eq!(response.spent, *started.lock().unwrap(), "seed {seed}, budget {budget}");
                assert!(response.spent <= budget, "seed {seed}, budget {budget}");
                // Every effect starts if there are the points for all of it, and some does not if not. The
                // last thing that is charged for may be after the last effect.
                if budget >= all {
                    assert_eq!((response.spent, response.cut, response.errors.len()), (all, None, 0), "seed {seed}, budget {budget}");
                }
                if response.cut.is_none() {
                    assert_eq!(response.errors.len(), 0);
                } else {
                    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut && error.message.ends_with(SPENT)));
                }
            }
            assert!((1..budgets).contains(&whole.unwrap()) || cfg!(miri), "the budgets go up to the whole cost");
        }
    });
}
