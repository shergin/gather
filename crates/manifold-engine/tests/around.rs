//! When what waited for company starts: at once, or, if the request is patient, after it has gone
//! around, which is to wake itself and return to its executor once. Each test counts the polls of the request and
//! its wake-ups, and says what was started in which poll. So do the tests of futures that yield,
//! for which the request returns to its executor as well.

mod common;

use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use common::*;
use manifold_engine::*;

// ---- An executor of one task ------------------------------------------------------------

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, SeqCst);
    }
}

/// Runs a request one poll at a time.
struct Turns<'f> {
    request: Pin<Box<dyn Future<Output = Response> + Send + 'f>>,
    wakes: Arc<Wakes>,
    /// What each poll came to, so far.
    seen: Vec<Seen>,
    response: Option<Response>,
}

/// What a poll came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// Pending, and the request did not wake itself: it waits for something outside.
    Parked,
    /// Pending, and the request woke itself, once.
    Around,
    Done,
}
use Seen::*;

impl<'f> Turns<'f> {
    fn new(request: impl Future<Output = Response> + Send + 'f) -> Self {
        Turns { request: Box::pin(request), wakes: Arc::default(), seen: Vec::new(), response: None }
    }

    /// Polls once. A poll that nothing asked for is a mistake of the test, but for the first.
    #[track_caller]
    fn poll(&mut self) -> Seen {
        let woken = self.wakes.0.swap(0, SeqCst);
        assert!(woken > 0 || self.seen.is_empty(), "nothing woke the request");
        let waker = Waker::from(self.wakes.clone());
        let poll = self.request.as_mut().poll(&mut TaskContext::from_waker(&waker));
        let seen = match (poll, self.wakes.0.load(SeqCst)) {
            (Poll::Ready(response), 0) => {
                self.response = Some(response);
                Done
            }
            (Poll::Pending, 0) => Parked,
            (Poll::Pending, 1) => Around,
            (poll, wakes) => panic!("a poll left the request {} and woke it {wakes} times", if poll.is_ready() { "ready" } else { "pending" }),
        };
        self.seen.push(seen);
        seen
    }

    fn is_woken(&self) -> bool {
        self.wakes.0.load(SeqCst) > 0
    }

    #[track_caller]
    fn ends_with(self, data: &str, seen: &[Seen]) {
        check(&self.response.expect("the request is ready"), data, &[]);
        assert_eq!(self.seen, seen);
    }
}

// ---- What the requests do ---------------------------------------------------------------

struct Item {
    id: i64,
}

struct Root {
    items: Vec<Item>,
    others: Vec<Item>,
}

fn root(items: &[i64], others: &[i64]) -> Root {
    let all = |ids: &[i64]| ids.iter().map(|&id| Item { id }).collect();
    Root { items: all(items), others: all(others) }
}

/// The events that futures wait for, and the calls that batchers made.
#[derive(Clone, Default)]
struct World {
    gate: Arc<Gate>,
    calls: Arc<Mutex<Vec<Vec<i64>>>>,
    /// How often futures that yield were polled with a waker of their own, all together.
    polls: Arc<AtomicUsize>,
    /// The waker of each such poll, by row.
    wakers: Arc<Mutex<Vec<(i64, Waker)>>>,
}

impl World {
    fn open(&self, name: i64) {
        self.gate.open(name);
    }

    fn calls(&self) -> Vec<Vec<i64>> {
        self.calls.lock().unwrap().clone()
    }

    fn polls(&self) -> usize {
        self.polls.load(SeqCst)
    }

    /// Wakes the future of row `id` as something outside the request does.
    fn wake(&self, id: i64) {
        let waker = self.wakers.lock().unwrap().iter().rev().find(|(row, _)| *row == id).expect("the future was polled").1.clone();
        waker.wake();
    }

    /// Yields `times` times, not counting the first poll of the future, which is with a waker that
    /// wakes nobody.
    async fn yields(&self, id: i64, times: usize) {
        let mut left = times + 1;
        poll_fn(|cx| {
            if left <= times {
                self.polls.fetch_add(1, SeqCst);
                self.wakers.lock().unwrap().push((id, cx.waker().clone()));
            }
            if left == 0 {
                return Poll::Ready(());
            }
            left -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await
    }
}

/// Collects numbers, and answers each release at once: the row gets its number, and the event of
/// the number's negative happens.
#[derive(Default)]
struct Batch(Mutex<Vec<(i64, Target, usize)>>);

impl Batch {
    fn ask(&self, number: i64, target: Target, row: usize) {
        self.0.lock().unwrap().push((number, target, row));
    }
}

impl Batcher for Batch {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let asked = std::mem::take(&mut *self.0.lock().unwrap());
        if asked.is_empty() {
            return false;
        }
        let world: &'s World = scope.context();
        world.calls.lock().unwrap().push(asked.iter().map(|(number, ..)| *number).collect());
        for (number, target, row) in asked {
            let _ = scope.frame(target).at(row).leaf(|s| s.int(number));
            world.open(-number);
        }
        true
    }
}

/// Asks the batcher for every row at once: for ten times the row's number.
fn ask_now() -> impl EffectKernel {
    effect(|frame, cx| {
        for row in 0..frame.len() {
            cx.batcher(Batch::default).ask(10 * frame.row(row).get::<Item>().id, frame.target(), row);
        }
    })
}

/// Row `id` waits for the event `sign * id`, and asks the batcher for `id` then.
fn ask_after(sign: i64) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.gate.wait(sign * id).await;
                    id
                }
            },
            move |frame, row, id| cx.batcher(Batch::default).ask(id, frame.target(), row),
        );
    })
}

/// Row `id` waits for the event `id`, and is a leaf then.
fn leaf_after() -> impl EffectKernel {
    effect(|frame, cx| {
        let world = cx.context::<World>();
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.gate.wait(id).await;
                    id
                }
            },
            |frame, row, id| _ = frame.at(row).leaf(|s| s.int(id)),
        );
    })
}

/// Row `id` waits for the event `id`, and is an object then.
fn object_after() -> impl EffectKernel {
    effect(|frame, cx| {
        let world = cx.context::<World>();
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.gate.wait(id).await;
                    Item { id }
                }
            },
            |frame, row, item| _ = owned(frame.at(row), item),
        );
    })
}

/// `{ items { x } others { x } }`.
fn two_lists(items: impl EffectKernel + 'static, others: impl EffectKernel + 'static) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, item, other) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>());
    schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.items[..])).child(item);
    schema.pure(query, "others", Ty::OBJECT.list(), list(|r: &Root| &r.others[..])).child(other);
    schema.effect(item, "x", Ty::INT, items);
    schema.effect(other, "x", Ty::INT, others);
    (schema.build(), query)
}

/// `{ items { child { x } } others { x } }`: each child waits for the event of its parent.
fn children(x: impl EffectKernel + 'static) -> (Ready, Pos, Pos) {
    let mut schema = Schema::new();
    let (query, item, other, child) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>(), schema.position::<Item>());
    schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.items[..])).child(item);
    schema.pure(query, "others", Ty::OBJECT.list(), list(|r: &Root| &r.others[..])).child(other);
    schema.effect(item, "child", Ty::OBJECT, object_after()).child(child);
    schema.effect(other, "x", Ty::INT, leaf_after());
    schema.effect(child, "x", Ty::INT, x);
    (schema.build(), query, child)
}

fn xs(numbers: &[i64]) -> String {
    let rows: Vec<String> = numbers.iter().map(|x| format!(r#"{{"x":{x}}}"#)).collect();
    format!("[{}]", rows.join(","))
}

fn both(items: &[i64], others: &[i64]) -> String {
    format!(r#"{{"items":{},"others":{}}}"#, xs(items), xs(others))
}

/// A request, patient or not.
fn asking(context: &Context, patient: bool) -> Request<'_> {
    if patient { Request::new(context).patient() } else { Request::new(context) }
}

// ---- At once, patient or not ------------------------------------------------------------

/// Nothing woke a request that is polled for the first time.
#[test]
fn the_first_poll_starts_what_waits() {
    for patient in [false, true] {
        let (ready, query) = two_lists(ask_now(), leaf_after());
        let (world, root) = (World::default(), root(&[1, 2], &[9]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        assert_eq!(request.poll(), Parked);
        assert_eq!(world.calls(), [[10, 20]]);
        world.open(9);
        request.poll();
        request.ends_with(&both(&[10, 20], &[9]), &[Parked, Done]);
    }
}

/// The last thing in flight has arrived: nobody can come any more.
#[test]
fn a_wake_with_nothing_else_in_flight_starts_what_waits() {
    for patient in [false, true] {
        let (ready, query) = two_lists(ask_after(1), leaf_after());
        let (world, root) = (World::default(), root(&[1], &[]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        request.poll();
        world.open(1);
        request.poll();
        assert_eq!(world.calls(), [[1]]);
        request.ends_with(&both(&[1], &[]), &[Parked, Done]);
    }
}

/// There is nothing that company could join.
#[test]
fn a_wake_with_nothing_waiting_parks_the_request() {
    for patient in [false, true] {
        // The batcher is there, and is empty by then.
        let (ready, query) = two_lists(ask_now(), leaf_after());
        let (world, root) = (World::default(), root(&[1], &[2, 3]));
        let context = Context::new().with(world.clone());
        let frames = Frames::default();
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient).observer(&frames)));
        request.poll();
        let opened = frames.total();
        world.open(2);
        assert_eq!(request.poll(), Parked);
        assert!(!request.is_woken());
        assert_eq!((world.calls(), frames.total()), (vec![vec![10]], opened));
        world.open(3);
        request.poll();
        request.ends_with(&both(&[10], &[2, 3]), &[Parked, Parked, Done]);
    }
}

/// What was released is answered at once, and that wakes futures of the request. Nothing came
/// from outside, so what they ask for goes out in the same poll, whatever else is in flight.
#[test]
fn a_wake_by_the_requests_own_work_is_not_news() {
    for patient in [false, true] {
        let mut schema = Schema::new();
        let (query, item, other) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>());
        schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.items[..])).child(item);
        schema.pure(query, "others", Ty::OBJECT.list(), list(|r: &Root| &r.others[..])).child(other);
        schema.effect(item, "x", Ty::INT, ask_now());
        // Ready when the batcher has answered for `x`.
        schema.effect(item, "y", Ty::INT, ask_after(-10));
        schema.effect(other, "x", Ty::INT, leaf_after());
        let ready = schema.build();
        let (world, root) = (World::default(), root(&[1, 2], &[9]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        assert_eq!(request.poll(), Parked);
        assert_eq!(world.calls(), [[10, 20], [1, 2]]);
        world.open(9);
        request.poll();
        request.ends_with(r#"{"items":[{"x":10,"y":1},{"x":20,"y":2}],"others":[{"x":9}]}"#, &[Parked, Done]);
    }
}

/// A future that woke itself is polled in the next poll of the request, as it always was. That poll
/// is not one that something outside brought about.
#[test]
fn a_yield_is_not_news() {
    for patient in [false, true] {
        let yields = effect(|frame, cx| {
            frame.each(
                |row| {
                    let id = row.get::<Item>().id;
                    async move {
                        // The first of these is over in the poll in which the future starts.
                        yield_times(2).await;
                        id
                    }
                },
                move |frame, row, id| cx.batcher(Batch::default).ask(id, frame.target(), row),
            );
        });
        let (ready, query) = two_lists(yields, leaf_after());
        let (world, root) = (World::default(), root(&[1, 2], &[9]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        assert_eq!(request.poll(), Around);
        assert!(world.calls().is_empty());
        assert_eq!(request.poll(), Parked);
        assert_eq!(world.calls(), [[1, 2]]);
        world.open(9);
        request.poll();
        request.ends_with(&both(&[1, 2], &[9]), &[Around, Parked, Done]);
    }
}

// ---- At once, if the request is not patient ---------------------------------------------

/// A request is not patient unless it is told to be. It does not go back to its executor for what
/// it asks for after a wake, whatever else is in flight.
#[test]
fn a_wake_starts_what_waits_at_once() {
    let (ready, query) = two_lists(ask_after(1), leaf_after());
    let (world, root) = (World::default(), root(&[1, 2], &[9]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context)));
    assert_eq!(request.poll(), Parked);
    world.open(1);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1]]);
    world.open(2);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1], [2]]);
    world.open(9);
    request.poll();
    request.ends_with(&both(&[1, 2], &[9]), &[Parked, Parked, Parked, Done]);
}

/// What was woken before one poll is released together: that takes no patience.
#[test]
fn wakes_of_one_poll_are_released_together() {
    let (ready, query) = two_lists(ask_after(1), leaf_after());
    let (world, root) = (World::default(), root(&[1, 2, 3], &[]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context)));
    request.poll();
    world.open(1);
    world.open(2);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1, 2]]);
    world.open(3);
    request.poll();
    request.ends_with(&both(&[1, 2, 3], &[]), &[Parked, Parked, Done]);
}

#[test]
fn a_frame_opens_at_once_after_a_wake() {
    let (ready, query, child) = children(ask_now());
    let (world, root) = (World::default(), root(&[1, 2], &[9]));
    let context = Context::new().with(world.clone());
    let frames = Frames::default();
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).observer(&frames)));
    request.poll();
    for (id, sizes, calls) in [(1, vec![1], vec![vec![10]]), (2, vec![1, 1], vec![vec![10], vec![20]])] {
        world.open(id);
        assert_eq!(request.poll(), Parked);
        assert_eq!((frames.at(child), world.calls()), (sizes, calls));
    }
    world.open(9);
    request.poll();
    let data = r#"{"items":[{"child":{"x":10}},{"child":{"x":20}}],"others":[{"x":9}]}"#;
    request.ends_with(data, &[Parked, Parked, Parked, Done]);
}

/// The request returns to its executor for the yield, and for nothing else.
#[test]
fn a_wake_beside_a_yield_starts_what_waits_after_the_yield() {
    let (ready, query) = two_lists(yield_or_wait(), leaf_after());
    let (world, root) = (World::default(), root(&[1, 10], &[8, 9]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context)));
    assert_eq!(request.poll(), Around);
    world.open(9);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1]]);
    world.open(10);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1], [10]]);
    world.open(8);
    request.poll();
    request.ends_with(&both(&[1, 10], &[8, 9]), &[Around, Parked, Parked, Done]);
}

// ---- After going around, if the request is patient --------------------------------------

#[test]
fn a_wake_with_more_in_flight_goes_around_once() {
    let (ready, query) = two_lists(ask_after(1), leaf_after());
    let (world, root) = (World::default(), root(&[1, 2], &[]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient()));
    assert_eq!(request.poll(), Parked);
    world.open(1);
    assert_eq!(request.poll(), Around);
    assert!(world.calls().is_empty());
    // Nobody came.
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1]]);
    world.open(2);
    request.poll();
    assert_eq!(world.calls(), [[1], [2]]);
    request.ends_with(&both(&[1, 2], &[]), &[Parked, Around, Parked, Done]);
}

#[test]
fn wakes_of_two_successive_polls_are_released_together() {
    let (ready, query) = two_lists(ask_after(1), leaf_after());
    let (world, root) = (World::default(), root(&[1, 2, 3], &[]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient()));
    request.poll();
    world.open(1);
    request.poll();
    world.open(2);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1, 2]]);
    world.open(3);
    request.poll();
    assert_eq!(world.calls(), [vec![1, 2], vec![3]]);
    request.ends_with(&both(&[1, 2, 3], &[]), &[Parked, Around, Parked, Done]);
}

/// The request does not go around twice for one start, however many wakes follow each other. It
/// may again for the next.
#[test]
fn wakes_of_three_successive_polls_are_released_in_two_parts() {
    let (ready, query) = two_lists(ask_after(1), leaf_after());
    let (world, root) = (World::default(), root(&[1, 2, 3, 4], &[]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient()));
    request.poll();
    let mut calls = Vec::new();
    for id in [1, 2, 3] {
        world.open(id);
        request.poll();
        calls.push(world.calls().len());
    }
    assert_eq!(calls, [0, 1, 1]);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [vec![1, 2], vec![3]]);
    world.open(4);
    request.poll();
    assert_eq!(world.calls(), [vec![1, 2], vec![3], vec![4]]);
    request.ends_with(&both(&[1, 2, 3, 4], &[]), &[Parked, Around, Parked, Around, Parked, Done]);
}

/// Rows that wait to become a frame go by the same rule, where no batcher was ever made.
#[test]
fn a_frame_waits_for_company_too() {
    let (ready, query, child) = children(effect_leaf(|item: &Item, s| s.int(item.id)));
    let (world, root) = (World::default(), root(&[1, 2, 3, 4], &[9]));
    let context = Context::new().with(world.clone());
    let frames = Frames::default();
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient().observer(&frames)));
    request.poll();
    let mut sizes = Vec::new();
    for id in [1, 2, 3] {
        world.open(id);
        request.poll();
        sizes.push(frames.at(child));
    }
    assert_eq!(sizes, [vec![], vec![2], vec![2]]);
    assert_eq!(request.poll(), Parked);
    assert_eq!(frames.at(child), [2, 1]);
    // Nothing is in flight after these.
    world.open(9);
    world.open(4);
    request.poll();
    assert_eq!(frames.at(child), [2, 1, 1]);
    let data = r#"{"items":[{"child":{"x":1}},{"child":{"x":2}},{"child":{"x":3}},{"child":{"x":4}}],"others":[{"x":9}]}"#;
    request.ends_with(data, &[Parked, Around, Parked, Around, Parked, Done]);
}

/// A frame opens, and its work asks a batcher. That is released in the same poll: the wakes that
/// brought the request there have been answered for.
#[test]
fn what_follows_a_start_does_not_go_around_again() {
    let (ready, query, child) = children(ask_now());
    let (world, root) = (World::default(), root(&[1, 2], &[9]));
    let context = Context::new().with(world.clone());
    let frames = Frames::default();
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient().observer(&frames)));
    request.poll();
    world.open(1);
    assert_eq!(request.poll(), Around);
    assert!(frames.at(child).is_empty());
    // This poll has news as well.
    world.open(2);
    assert_eq!(request.poll(), Parked);
    assert_eq!((frames.at(child), world.calls()), (vec![2], vec![vec![10, 20]]));
    world.open(9);
    request.poll();
    let data = r#"{"items":[{"child":{"x":10}},{"child":{"x":20}}],"others":[{"x":9}]}"#;
    request.ends_with(data, &[Parked, Around, Parked, Done]);
}

/// Each root field of a serial operation goes by the rule for itself. The wake that ends one is
/// no news to the next, which starts in the same poll.
#[test]
fn a_root_field_of_a_serial_operation_goes_around_for_itself() {
    let (ready, query) = two_lists(ask_after(1), ask_after(1));
    let (world, root) = (World::default(), root(&[1, 2], &[3, 4, 5]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute_serial(query, &root, Request::new(&context).patient()));
    // The second field finds this one there.
    world.open(3);
    request.poll();
    world.open(1);
    assert_eq!(request.poll(), Around);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1]]);
    world.open(2);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1], [2], [3]]);
    world.open(4);
    assert_eq!(request.poll(), Around);
    world.open(5);
    request.poll();
    assert_eq!(world.calls(), [vec![1], vec![2], vec![3], vec![4, 5]]);
    request.ends_with(&both(&[1, 2], &[3, 4, 5]), &[Parked, Around, Parked, Parked, Around, Done]);
}

// ---- Futures that yield -----------------------------------------------------------------

/// Row `id` yields `id % 10` times if that is not 0, or waits for the event `id`. Then it asks the
/// batcher for `id`.
fn yield_or_wait() -> impl EffectKernel {
    effect(|frame, cx| {
        let world = cx.context::<World>();
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    match id % 10 {
                        0 => world.gate.wait(id).await,
                        times => world.yields(id, times as usize).await,
                    }
                    id
                }
            },
            move |frame, row, id| cx.batcher(Batch::default).ask(id, frame.target(), row),
        );
    })
}

/// Each yield returns to the executor, and the future is polled once in each poll of the request,
/// also if something outside woke it in between. No poll of the request is left over at the end.
#[test]
fn a_future_that_yields_is_polled_once_per_poll() {
    for patient in [false, true] {
        for wakes in 0..3 {
            let (ready, query) = two_lists(yield_or_wait(), leaf_after());
            let (world, root) = (World::default(), root(&[3], &[9]));
            let context = Context::new().with(world.clone());
            let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
            for polls in 1..=3 {
                assert_eq!((request.poll(), world.polls()), (Around, polls));
                assert!(world.calls().is_empty());
                (0..wakes).for_each(|_| world.wake(3));
            }
            // The future is over, and nothing outside brought the request here.
            assert_eq!((request.poll(), world.polls()), (Parked, 4));
            assert_eq!(world.calls(), [[3]]);
            assert!(!request.is_woken());
            world.open(9);
            request.poll();
            request.ends_with(&both(&[3], &[9]), &[Around, Around, Around, Parked, Done]);
        }
    }
}

/// The same for the one future of a whole frame, whose waker is that of the task.
#[test]
fn a_task_of_one_future_that_yields_is_polled_once_per_poll() {
    for patient in [false, true] {
        for wakes in 0..3 {
            let once = effect(|frame, cx| {
                let world = cx.context::<World>();
                frame.once(world.yields(0, 2), |frame, ()| {
                    for row in 0..frame.len() {
                        let _ = frame.at(row).leaf(|s| s.int(7));
                    }
                });
            });
            let (ready, query) = two_lists(once, leaf_after());
            let (world, root) = (World::default(), root(&[1, 2], &[]));
            let context = Context::new().with(world.clone());
            let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
            for polls in 1..=2 {
                assert_eq!((request.poll(), world.polls()), (Around, polls));
                (0..wakes).for_each(|_| world.wake(0));
            }
            request.poll();
            assert_eq!(world.polls(), 3);
            request.ends_with(&both(&[7, 7], &[]), &[Around, Around, Done]);
        }
    }
}

/// A future that yields and then waits is not polled for the wake that came while it yielded.
#[test]
fn a_wake_after_a_yield_is_spent_by_the_next_poll() {
    for patient in [false, true] {
        let effect = effect(|frame, cx| {
            let world = cx.context::<World>();
            let wait = async move {
                world.yields(0, 1).await;
                let mut event = pin!(world.gate.wait(1));
                poll_fn(|cx| {
                    world.polls.fetch_add(1, SeqCst);
                    event.as_mut().poll(cx)
                })
                .await
            };
            frame.once(wait, |frame, ()| _ = frame.at(0).leaf(|s| s.int(7)));
        });
        let (ready, query) = two_lists(effect, leaf_after());
        let (world, root) = (World::default(), root(&[1], &[]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        assert_eq!((request.poll(), world.polls()), (Around, 1));
        world.wake(0);
        // The yield is over, and the event is waited for.
        assert_eq!((request.poll(), world.polls()), (Parked, 3));
        assert!(!request.is_woken());
        world.open(1);
        request.poll();
        assert_eq!(world.polls(), 4);
        request.ends_with(&both(&[7], &[]), &[Around, Parked, Done]);
    }
}

/// The rows of a frame share a task. While one of them has yielded, a wake for another adds
/// nothing: what both ask for goes out in the next poll, although more is in flight.
#[test]
fn a_wake_for_a_task_that_yielded_is_not_news() {
    for patient in [false, true] {
        let (ready, query) = two_lists(yield_or_wait(), leaf_after());
        let (world, root) = (World::default(), root(&[1, 10, 20], &[]));
        let context = Context::new().with(world.clone());
        let mut request = Turns::new(ready.execute(query, &root, asking(&context, patient)));
        assert_eq!(request.poll(), Around);
        world.open(10);
        assert_eq!(request.poll(), Parked);
        assert_eq!(world.calls(), [[1, 10]]);
        // Nothing has yielded now, so this is news.
        world.open(20);
        request.poll();
        assert_eq!(world.calls(), [vec![1, 10], vec![20]]);
        request.ends_with(&both(&[1, 10, 20], &[]), &[Around, Parked, Done]);
    }
}

/// A wake for another task is news as ever.
#[test]
fn a_wake_beside_a_yield_is_news() {
    let (ready, query) = two_lists(yield_or_wait(), leaf_after());
    let (world, root) = (World::default(), root(&[1, 10], &[8, 9]));
    let context = Context::new().with(world.clone());
    let mut request = Turns::new(ready.execute(query, &root, Request::new(&context).patient()));
    assert_eq!(request.poll(), Around);
    world.open(9);
    assert_eq!(request.poll(), Around);
    assert!(world.calls().is_empty());
    // Company has come.
    world.open(10);
    assert_eq!(request.poll(), Parked);
    assert_eq!(world.calls(), [[1, 10]]);
    world.open(8);
    request.poll();
    request.ends_with(&both(&[1, 10], &[8, 9]), &[Around, Around, Parked, Done]);
}
