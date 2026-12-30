//! A request and several threads. A request is one task, but its polls and its end may each be
//! on another thread, and what it keeps follows it.

mod kit;

use std::pin::Pin;
use std::sync::Arc;
use std::task::{self, Poll, Waker};

use kit::*;
use gather::*;

struct Row {
    id: i64,
    gate: Arc<Gate>,
    token: Token,
}

struct Root(Vec<Row>);

fn root(ids: impl IntoIterator<Item = i64>, gate: &Arc<Gate>, tally: &Tally) -> Root {
    Root(ids.into_iter().map(|id| Row { id, gate: gate.clone(), token: tally.token("root") }).collect())
}

/// Waits twice, on the row's id and on ten more, and holds a token meanwhile.
async fn slow(row: &Row) -> i64 {
    let _token = row.token.tally.token("value");
    row.gate.wait(row.id).await;
    let _another = row.token.tally.token("value");
    row.gate.wait(row.id + 10).await;
    row.id
}

/// An owned object, which the request keeps, once the row's id is open.
async fn copy(row: &Row) -> Row {
    row.gate.wait(row.id).await;
    Row { id: row.id * 100, gate: row.gate.clone(), token: row.token.tally.token("value") }
}

async fn user_after_a_wait(row: &Row, users: Lookup<'_, UserById>) -> Result<String, Failure> {
    row.gate.wait(row.id).await;
    Ok(users.get(row.id).await?.unwrap().name.clone())
}

/// `{ rows { slow copy { id slow } user } }`
fn plan() -> Op<Root> {
    let mut b = Operation::builder();
    let (query, row, copied) = (b.position::<Root>(), b.position::<Row>(), b.position::<Row>());
    b.field(query, "rows", row.list(), by_ref(|r: &Root| &r.0[..]));
    b.field(row, "slow", Ty::INT, slow);
    b.field(row, "copy", copied.object(), copy);
    b.field(copied, "id", Ty::INT, |row: &Row| row.id);
    b.field(copied, "slow", Ty::INT, slow);
    b.field(row, "user", Ty::STRING, user_after_a_wait);
    Op::new(b, query)
}

/// Every event the request waits for, in an order that mixes rows and fields.
const EVENTS: [i64; 8] = [2, 1, 12, 100, 200, 11, 210, 110];

type Running<'f> = Pin<Box<dyn Future<Output = Response> + Send + 'f>>;

/// Polls `request` once on a new thread.
fn poll_elsewhere(request: &mut Running<'_>) -> Poll<Response> {
    std::thread::scope(|scope| scope.spawn(|| request.as_mut().poll(&mut task::Context::from_waker(Waker::noop()))).join().unwrap())
}

/// Every poll is on another thread, and in between futures are parked, frames
/// are open and objects are kept. The first thread polls now and then too. The request is
/// dropped after each number of events, on a thread that never polled it.
#[test]
fn a_request_that_moves_between_threads() {
    let op = plan();
    let row = |id: i64| {
        let copied = id * 100;
        format!(r#"{{"slow":{id},"copy":{{"id":{copied},"slow":{copied}}},"user":"u{id}"}}"#)
    };
    let expected = format!(r#"{{"rows":[{},{}]}}"#, row(1), row(2));
    for events in 0..=EVENTS.len() {
        let (gate, tally) = (Arc::<Gate>::default(), Tally::default());
        let data = Context::new().with(UserById::default());
        let rows = root([1, 2], &gate, &tally);
        let mut request: Running<'_> = Box::pin(op.start(&rows, Request::new(&data)));
        assert!(poll_elsewhere(&mut request).is_pending());
        let mut response = None;
        for (step, &event) in EVENTS[..events].iter().enumerate() {
            assert!(response.is_none(), "the request finished early");
            gate.open(event);
            let poll =
                if step % 3 == 2 { request.as_mut().poll(&mut task::Context::from_waker(Waker::noop())) } else { poll_elsewhere(&mut request) };
            if let Poll::Ready(done) = poll {
                response = Some(done);
            }
        }
        std::thread::scope(|scope| {
            scope.spawn(move || drop(request));
        });
        assert_eq!(response.is_some(), events == EVENTS.len());
        if let Some(response) = response {
            check(&response, &expected, &[]);
        }
        drop(rows);
        assert!(tally.drops().len() >= 4, "no future was started");
        tally.assert_each_dropped_once();
        // Late events find nothing to wake.
        EVENTS.iter().for_each(|&event| gate.open(event));
    }
}

/// A request that nobody polled has no driver yet.
#[test]
fn a_request_dropped_on_another_thread_before_its_first_poll() {
    let op = plan();
    let (tally, data) = (Tally::default(), Context::new().with(UserById::default()));
    let rows = root([1, 2], &Arc::default(), &tally);
    let request: Running<'_> = Box::pin(op.start(&rows, Request::new(&data)));
    std::thread::scope(|scope| {
        scope.spawn(move || drop(request));
    });
    // The rows are the caller's, and are all there was.
    assert_eq!(tally.drops(), [0, 0]);
    drop(rows);
    assert_eq!(tally.drops(), [1, 1]);
}
