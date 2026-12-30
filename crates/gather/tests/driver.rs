//! The release rule: when loads are sent, when frames are opened, and what a kernel sees.

mod kit;

use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use kit::*;
use futures::stream::{FuturesUnordered, StreamExt};
use gather::*;

/// A row with a gate its resolvers can wait on.
struct Row {
    id: i64,
    gate: Arc<Gate>,
}

struct Rows4(Vec<Row>);

fn rows(ids: impl IntoIterator<Item = i64>, gate: &Arc<Gate>) -> Rows4 {
    Rows4(ids.into_iter().map(|id| Row { id, gate: gate.clone() }).collect())
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut OperationBuilder, At<Row>)) -> Op<Rows4> {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Rows4>(), b.position::<Row>());
    b.field(query, "rows", row.list(), by_ref(|r: &Rows4| &r.0[..]));
    fields(&mut b, row);
    Op::new(b, query)
}

async fn get_name(key: i64, users: Lookup<'_, UserById>) -> Result<String, Failure> {
    Ok(users.get(key).await?.map_or("nobody".into(), |user| user.name.clone()))
}

fn users() -> (Context, Calls) {
    let users = UserById::default();
    let calls = users.calls.clone();
    (Context::new().with(users), calls)
}

// ---- When loads are released ------------------------------------------------------------

async fn io_then_load(row: &Row, users: Lookup<'_, UserById>) -> Result<String, Failure> {
    row.gate.wait(row.id).await;
    get_name(row.id, users).await
}

/// A future woken from outside asks for a key and parks again without completing.
#[test]
fn a_load_issued_after_an_await_is_dispatched() {
    let op = rows_plan(|b, row| {
        b.field(row, "name", Ty::STRING, io_then_load);
    });
    let expected = r#"{"rows":[{"name":"u1"},{"name":"u2"}]}"#;

    // Both events before the next poll: one call.
    let (gate, (data, calls)) = (Arc::<Gate>::default(), users());
    let root = rows([1, 2], &gate);
    let mut task = op.task(&root, &data);
    task.expect_parked();
    assert_eq!(calls.get().len(), 0);
    gate.open(1);
    gate.open(2);
    check(&task.expect_done(), expected, &[]);
    assert_eq!(calls.get(), [[1, 2]]);

    // One event at a time: the first key does not wait for the second event.
    let (gate, (data, calls)) = (Arc::<Gate>::default(), users());
    let root = rows([1, 2], &gate);
    let mut task = op.task(&root, &data);
    task.expect_parked();
    gate.open(2);
    task.expect_parked();
    assert_eq!(calls.get(), [[2]]);
    gate.open(1);
    check(&task.expect_done(), expected, &[]);
    assert_eq!(calls.get(), [[2], [1]]);
}

async fn many(row: &Row, users: Lookup<'_, UserById>) -> Vec<String> {
    let children: FuturesUnordered<_> = (0..3).map(|n| get_name(row.id * 10 + n, users)).collect();
    let mut names: Vec<String> = children.map(|name| name.unwrap()).collect().await;
    names.sort();
    names
}

/// The combinator polls a child only when that child's own waker fired.
#[test]
fn a_foreign_futures_unordered_completes() {
    let op = rows_plan(|b, row| {
        b.field(row, "names", Ty::STRING.list(), many);
    });
    let (gate, (data, calls)) = (Arc::<Gate>::default(), users());
    let root = rows([1, 2], &gate);
    let mut task = op.task(&root, &data);
    // Nothing external is waited for, so the request must finish without an event.
    let response = match task.settle() {
        Poll::Ready(response) => response,
        _ => panic!("the request hangs"),
    };
    check(&response, r#"{"rows":[{"names":["u10","u11","u12"]},{"names":["u20","u21","u22"]}]}"#, &[]);
    assert_eq!(calls.get(), [[10, 11, 12, 20, 21, 22]]);
}

/// Rows whose futures yield a different number of times before they ask. A future that
/// woke itself is runnable, so the request is not quiescent until the last one has asked.
#[test]
fn self_waking_futures_make_one_batch_not_four() {
    async fn yield_then_load(row: &Row, users: Lookup<'_, UserById>) -> Result<String, Failure> {
        WakeSelf(row.id as usize).await;
        get_name(row.id + 1, users).await
    }
    let op = rows_plan(|b, row| {
        b.field(row, "name", Ty::STRING, yield_then_load);
    });
    // The request yields to its executor each time its futures do, except for the wake-up of a
    // first poll, which nobody sees: the second poll follows at once. So a future that wakes
    // itself `n > 0` times asks in the request's poll number `n`, and one that does not, in the
    // first. In the second case each of the four asks in another poll of the request.
    for (yields, polls_expected) in [([0, 1, 2, 3], 3), ([0, 2, 3, 4], 4)] {
        let (gate, (data, calls)) = (Arc::<Gate>::default(), users());
        let root = rows(yields, &gate);
        let mut task = op.task(&root, &data);
        let mut polls = 1;
        let response = loop {
            match task.poll() {
                Poll::Ready(response) => break response,
                _ => assert!(task.is_woken(), "a yielding request must be woken"),
            }
            assert_eq!(calls.get().len(), 0, "a call went out while a future was runnable");
            polls += 1;
        };
        assert_eq!(polls, polls_expected);
        let keys = yields.map(|n| n + 1);
        let expected = keys.map(|key| format!(r#"{{"name":"u{key}"}}"#)).join(",");
        check(&response, &format!(r#"{{"rows":[{expected}]}}"#), &[]);
        assert_eq!(calls.get(), [keys]);
    }
}

/// A `get` that loses a race is dropped while its key is on the way.
#[test]
fn a_get_dropped_before_its_answer() {
    async fn race(row: &Row, users: Lookup<'_, UserById>) -> &'static str {
        let get = users.get(row.id);
        match futures::future::select(get, row.gate.wait(1)).await {
            futures::future::Either::Left(_) => "load",
            futures::future::Either::Right(_) => "gate",
        }
    }
    let op = rows_plan(|b, row| {
        b.field(row, "won", Ty::STRING, race);
    });
    let (gate, calls_gate) = (Arc::<Gate>::default(), Arc::<Gate>::default());
    let users = UserById { gate: Some(calls_gate.clone()), ..UserById::default() };
    let data = Context::new().with(users);
    let root = rows([5], &gate);
    let mut task = op.task(&root, &data);
    task.expect_parked();
    gate.open(1);
    // The loader's call is still out, and the request waits for it.
    task.expect_parked();
    calls_gate.open(5);
    check(&task.expect_done(), r#"{"rows":[{"won":"gate"}]}"#, &[]);
}

// ---- The first two polls of a future ----------------------------------------------------

/// A future that is ready in its poll number `ready_in`, wakes itself during its poll number
/// `wakes_in` (0: never), and keeps the waker of every poll.
struct Script {
    ready_in: usize,
    wakes_in: usize,
    wakers: Mutex<Vec<Waker>>,
}

impl Script {
    async fn run(&self) -> i64 {
        poll_fn(|cx| {
            let mut wakers = self.wakers.lock().unwrap();
            wakers.push(cx.waker().clone());
            let poll = wakers.len();
            drop(wakers);
            if poll == self.wakes_in {
                cx.waker().wake_by_ref();
            }
            if poll == self.ready_in { Poll::Ready(1) } else { Poll::Pending }
        })
        .await
    }

    fn polls(&self) -> usize {
        self.wakers.lock().unwrap().len()
    }

    /// The waker of poll number `poll`.
    fn waker(&self, poll: usize) -> Waker {
        self.wakers.lock().unwrap()[poll - 1].clone()
    }
}

/// Whether this is the standard no-op waker, told by its null data pointer: a waker of the
/// driver points to its state. `will_wake(Waker::noop())` does not tell. It also compares the
/// addresses of the vtables, and the compiler may emit the no-op one more than once.
fn is_noop(waker: &Waker) -> bool {
    waker.data().is_null()
}

/// Runs `test` on a request whose only future is a [`Script`]: once as the future of a row,
/// once as the future of a batch. The driver starts the two in different places.
fn scripted(ready_in: usize, wakes_in: usize, test: impl Fn(&Script, &mut Stepped<'_, Response>)) {
    async fn row(_: &Row, cx: FieldCx<'_>) -> i64 {
        cx.context::<Arc<Script>>().run().await
    }
    async fn batch(_: Vec<&Row>, cx: FieldCx<'_>) -> Vec<i64> {
        vec![cx.context::<Arc<Script>>().run().await]
    }
    for batched in [false, true] {
        let op = rows_plan(|b, at| {
            if batched { b.field(at, "x", Ty::INT, batch) } else { b.field(at, "x", Ty::INT, row) };
        });
        let script = Arc::new(Script { ready_in, wakes_in, wakers: Mutex::default() });
        let data = Context::new().with(script.clone());
        let root = rows([1], &Arc::default());
        test(&script, &mut op.task(&root, &data));
    }
}

#[track_caller]
fn check_scripted(poll: Poll<Response>) {
    let Poll::Ready(response) = poll else { panic!("the request is not finished") };
    check(&response, r#"{"rows":[{"x":1}]}"#, &[]);
}

#[test]
fn a_future_that_is_ready_at_once_is_polled_once() {
    scripted(1, 0, |script, task| {
        check_scripted(task.poll());
        assert_eq!(script.polls(), 1);
    });
}

#[test]
fn a_future_that_is_not_ready_is_polled_again_at_once_with_its_own_waker() {
    scripted(3, 0, |script, task| {
        assert!(task.poll().is_pending());
        assert!(!task.is_woken());
        assert_eq!(script.polls(), 2);
        assert!(is_noop(&script.waker(1)));
        assert!(!is_noop(&script.waker(2)));
    });
}

/// The accepted consequence of the no-op waker: a wake-up from the first poll is not seen, so
/// the future goes on at once, and the request does not go back to its executor in between.
#[test]
fn a_wake_up_during_the_first_poll_is_not_a_yield() {
    scripted(2, 1, |script, task| {
        check_scripted(task.poll());
        assert!(!task.is_woken());
        assert_eq!(script.polls(), 2);
    });
}

#[test]
fn a_wake_up_during_the_second_poll_is_a_yield() {
    scripted(3, 2, |script, task| {
        assert!(task.poll().is_pending());
        assert!(task.is_woken(), "a yielding request must be woken");
        // The third poll waits until the task has been back to its executor.
        assert_eq!(script.polls(), 2);
        check_scripted(task.poll());
        assert_eq!(script.polls(), 3);
    });
}

#[test]
fn a_parked_future_is_polled_again_only_when_its_own_waker_is_woken() {
    scripted(3, 0, |script, task| {
        assert!(task.poll().is_pending());
        // The executor may poll the task for reasons of its own.
        assert!(task.poll().is_pending());
        assert_eq!(script.polls(), 2);
        // The waker of the first poll is the no-op one.
        script.waker(1).wake();
        assert!(!task.is_woken());
        assert!(task.poll().is_pending());
        assert_eq!(script.polls(), 2);
        script.waker(2).wake();
        assert!(task.is_woken(), "nothing woke the task");
        check_scripted(task.poll());
        assert_eq!(script.polls(), 3);
    });
}

// ---- Slow and fast rows -----------------------------------------------------------------

#[derive(Clone)]
struct Child {
    id: i64,
}

/// Row 0's child is there at once. The others arrive when the test opens them.
async fn child_of(row: &Row) -> Child {
    if row.id > 0 {
        row.gate.wait(row.id).await;
    }
    Child { id: row.id }
}

async fn start_child(child: &Child, cx: FieldCx<'_>) -> i64 {
    cx.context::<Ran>().0.record(&[child.id]);
    child.id
}

#[test]
fn a_slow_row_does_not_delay_the_children_of_a_fast_row() {
    let mut child = None;
    let op = rows_plan(|b, row| {
        let pos = *child.insert(b.position::<Child>());
        b.field(row, "child", pos.object(), child_of);
        b.field(pos, "id", Ty::INT, start_child);
    });
    let (gate, ran) = (Arc::<Gate>::default(), Ran::default());
    let data = Context::new().with(ran.clone());
    let root = rows([0, 1], &gate);
    let frames = Frames::default();
    let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&frames)));
    task.expect_parked();
    assert_eq!(gate.waiting(), [1]);
    assert_eq!(ran.0.flat(), [0], "the effect on row 0's child must have started");
    gate.open(1);
    let response = task.expect_done();
    check(&response, r#"{"rows":[{"child":{"id":0}},{"child":{"id":1}}]}"#, &[]);
    assert_eq!(ran.0.flat(), [0, 1]);
    assert_eq!(frames.at(child.unwrap()), [1, 1]);
}

// ---- Several frames per position --------------------------------------------------------

/// Lists arrive in waves, in another order than their parents. Row numbers continue from
/// frame to frame, and every list is written where its parent is.
#[test]
fn list_children_that_arrive_in_waves_are_written_in_order() {
    async fn children(row: &Row) -> Vec<Child> {
        row.gate.wait(row.id).await;
        (0..row.id).map(|n| Child { id: row.id * 10 + n }).collect()
    }
    let mut child = None;
    let op = rows_plan(|b, row| {
        let pos = *child.insert(b.position::<Child>());
        b.field(row, "children", pos.list(), children);
        b.field(pos, "id", Ty::INT, start_child);
    });
    // Each inner list is one wave. Row 0 has no children and so opens no frame.
    for (waves, frames, order) in [
        (&[&[3, 0][..], &[1, 2]][..], &[3, 3][..], [30, 31, 32, 10, 20, 21]),
        (&[&[2], &[0], &[3], &[1]], &[2, 3, 1], [20, 21, 30, 31, 32, 10]),
        (&[&[0, 1, 2, 3]], &[6], [10, 20, 21, 30, 31, 32]),
    ] {
        let (gate, ran) = (Arc::<Gate>::default(), Ran::default());
        let data = Context::new().with(ran.clone());
        let root = rows(0..4, &gate);
        let opened = Frames::default();
        let mut task = Stepped::new(op.start(&root, Request::new(&data).observer(&opened)));
        task.expect_parked();
        let (last, first) = waves.split_last().unwrap();
        for wave in first {
            wave.iter().for_each(|&name| gate.open(name));
            task.expect_parked();
        }
        last.iter().for_each(|&name| gate.open(name));
        let response = task.expect_done();
        let expected = concat!(
            r#"{"rows":[{"children":[]},{"children":[{"id":10}]},{"children":[{"id":20},{"id":21}]},"#,
            r#"{"children":[{"id":30},{"id":31},{"id":32}]}]}"#
        );
        check(&response, expected, &[]);
        assert_eq!(ran.0.flat(), order);
        assert_eq!(opened.at(child.unwrap()), frames);
    }
}

// ---- Batches over scattered rows --------------------------------------------------------

/// A frame made of the children of several parents is not one run in memory. A batch resolver
/// over references gets them all in one call.
#[test]
fn batch_refs_over_the_children_of_several_parents() {
    async fn children(row: &Row) -> Vec<Child> {
        (0..row.id).map(|n| Child { id: row.id * 10 + n }).collect()
    }
    async fn grandchildren(parents: Vec<&Child>) -> Vec<Vec<Child>> {
        // The size of the call shows in every result.
        let result = parents.iter().map(|p| vec![Child { id: p.id }, Child { id: parents.len() as i64 }]).collect();
        WakeSelf(2).await;
        result
    }
    for below in [false, true] {
        let op = rows_plan(|b, row| {
            let (child, grandchild) = (b.position::<Child>(), b.position());
            b.field(row, "c", child.list(), children);
            b.field(child, "g", grandchild.list(), grandchildren);
            if below {
                b.field(grandchild, "id", Ty::INT, start_child);
            } else {
                b.field(grandchild, "id", Ty::INT, |c: &Child| c.id);
            }
        });
        let data = Context::new().with(Ran::default());
        let response = op.run_with(&rows([1, 0, 2], &Arc::default()), &data);
        let expected = concat!(
            r#"{"rows":[{"c":[{"g":[{"id":10},{"id":3}]}]},{"c":[]},"#,
            r#"{"c":[{"g":[{"id":20},{"id":3}]},{"g":[{"id":21},{"id":3}]}]}]}"#
        );
        check(&response, expected, &[]);
    }
}

// ---- Arguments and context data ---------------------------------------------------------

struct Times(i64);

struct Catalog {
    names: Vec<User>,
}

fn times(row: &Row, cx: FieldCx<'_>) -> i64 {
    row.id * cx.args::<Times>().0
}
async fn times_effect(row: &Row, cx: FieldCx<'_>) -> i64 {
    WakeSelf(2).await;
    row.id * cx.args::<Times>().0
}
/// The result borrows from context data, not from the parent.
fn catalog_name<'a>(row: &'a Row, cx: FieldCx<'a>) -> Option<&'a str> {
    cx.context::<Catalog>().names.iter().find(|user| user.id == row.id).map(|user| &*user.name)
}
async fn catalog_name_effect<'a>(row: &'a Row, cx: FieldCx<'a>) -> Option<&'a str> {
    WakeSelf(2).await;
    catalog_name(row, cx)
}
fn nth_user<'a>(_: &'a Row, cx: FieldCx<'a>) -> Option<&'a User> {
    cx.context::<Catalog>().names.get(cx.args::<Times>().0 as usize)
}
fn all_users<'a>(_: &'a Row, cx: FieldCx<'a>) -> &'a [User] {
    &cx.context::<Catalog>().names
}
async fn catalog_user(row: &Row, cx: FieldCx<'_>) -> User {
    cx.context::<Catalog>().names[row.id as usize - 1].clone()
}
async fn catalog_users(_: &Row, cx: FieldCx<'_>) -> Vec<User> {
    cx.context::<Catalog>().names[..cx.args::<Times>().0 as usize].to_vec()
}

/// The same resolver under two response keys has two sets of arguments.
#[test]
fn arguments_and_context_data_reach_pure_and_effect_kernels() {
    let op = rows_plan(|b, row| {
        let user = b.position();
        b.field(user, "id", Ty::INT, user_id);
        b.field(row, "x2", Ty::INT, times).args(Times(2));
        b.field(row, "x3", Ty::INT, times).args(Times(3));
        b.field(row, "e4", Ty::INT, times_effect).args(Times(4));
        b.field(row, "name", Ty::STRING, catalog_name);
        b.field(row, "nameE", Ty::STRING, catalog_name_effect);
        b.field(row, "user", user.object(), catalog_user);
        b.field(row, "first", user.list(), catalog_users).args(Times(1));
    });
    let data = Context::new().with(Catalog { names: [1, 2].map(|id| User { id, name: format!("c{id}") }).to_vec() });
    let expected = concat!(
        r#"{"rows":[{"x2":2,"x3":3,"e4":4,"name":"c1","nameE":"c1","user":{"id":1},"first":[{"id":1}]},"#,
        r#"{"x2":4,"x3":6,"e4":8,"name":"c2","nameE":"c2","user":{"id":2},"first":[{"id":1}]}]}"#
    );
    check(&op.run_with(&rows([1, 2], &Arc::default()), &data), expected, &[]);
}

#[test]
#[should_panic(expected = "field `x` has no arguments of type `driver::Times`")]
fn arguments_of_another_type_panic() {
    let op = rows_plan(|b, row| {
        b.field(row, "x", Ty::INT, times).args(2i64);
    });
    op.run(&rows([1], &Arc::default()));
}

/// Objects that live in context data, by reference: written in place, and gathered into a
/// frame that refers to them. Both rows refer to the same object.
#[test]
fn borrowed_children_from_context_data() {
    for framed in [false, true] {
        let op = rows_plan(|b, row| {
            let user = b.position();
            b.field(row, "one", user.object(), nth_user).args(Times(1));
            b.field(row, "none", user.object(), nth_user).args(Times(9));
            b.field(row, "all", user.list(), all_users);
            b.field(user, "name", Ty::STRING, user_name);
            if framed {
                b.field(user, "hello", Ty::STRING, hello);
            }
        });
        let names = [1, 2].map(|id| User { id, name: format!("c{id}") }).to_vec();
        let data = Context::new().with(Catalog { names }).with(Ran::default());
        let user = |id| if framed { format!(r#"{{"name":"c{id}","hello":"hi {id}"}}"#) } else { format!(r#"{{"name":"c{id}"}}"#) };
        let row = format!(r#"{{"one":{},"none":null,"all":[{},{}]}}"#, user(2), user(1), user(2));
        let response = op.run_with(&rows([1, 2], &Arc::default()), &data);
        check(&response, &format!(r#"{{"rows":[{row},{row}]}}"#), &[]);
    }
}

// ---- Hand-written kernels ---------------------------------------------------------------

/// Runs a future per row, and for each result one more future.
struct TwoSteps;

impl EffectKernel for TwoSteps {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        frame.each(
            |row: gather::Row<'s>| {
                let row = row.get::<Row>();
                async move {
                    if row.id < 0 {
                        row.gate.wait(row.id).await;
                    }
                    row
                }
            },
            |frame, index, row| {
                let second = async move {
                    row.gate.wait(100).await;
                    row.id
                };
                frame.once(second, move |frame, id| drop(frame.at(index).leaf(|sink| id.emit(sink))));
            },
        );
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Row>())
    }
}

/// A result may start another future, whether it came at once or after a wait. Row 0 parks
/// before row 1 is ready and starts its second future.
#[test]
fn a_result_callback_can_start_another_future() {
    let op = rows_plan(|b, row| {
        b.field(row, "id", Ty::INT, TwoSteps);
    });
    for ids in [[1, 2, 3], [-1, 2, -3], [1, -2, 3]] {
        let gate = Arc::<Gate>::default();
        let root = rows(ids, &gate);
        let mut task = Stepped::new(op.start(&root, Request::default()));
        task.expect_parked();
        for id in ids.into_iter().filter(|id| *id < 0) {
            gate.open(id);
            task.expect_parked();
        }
        gate.open(100);
        let expected = ids.map(|id| format!(r#"{{"id":{id}}}"#)).join(",");
        check(&task.expect_done(), &format!(r#"{{"rows":[{expected}]}}"#), &[]);
    }
}
