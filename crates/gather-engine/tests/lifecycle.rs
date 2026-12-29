//! A request that is dropped, panics, or moves between threads.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use common::*;
use gather_engine::*;

struct Item {
    id: i64,
    gate: Arc<Gate>,
    drops: Drops,
    _token: Token,
}

impl Item {
    fn new(id: i64, gate: &Arc<Gate>, drops: &Drops) -> Item {
        Item { id, gate: gate.clone(), drops: drops.clone(), _token: drops.token() }
    }
}

struct Root(Vec<Item>);

fn root(gate: &Arc<Gate>, drops: &Drops) -> Root {
    Root([1, 2].map(|id| Item::new(id, gate, drops)).into())
}

/// `id`, after the gate of the row. Holds a token while it waits.
fn slow_id(fails: bool) -> impl EffectKernel {
    effect(move |frame, _| {
        frame.each(
            |row| {
                let item: &Item = row.get();
                let token = item.drops.token();
                async move {
                    let _token = token;
                    item.gate.wait(item.id).await;
                    assert!(!(fails && item.id == 20), "row 20 fails");
                    item.id
                }
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
        );
    })
}

/// `{ items { id copy { id } } }`: `copy` is a kept value, and every `id` waits.
fn plan(fails: bool) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, item, copy) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>());
    schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.0[..])).child(item);
    schema.effect(item, "id", Ty::INT, slow_id(false));
    let copies = effect(|frame, _| {
        for row in 0..frame.len() {
            let item = frame.row(row).get::<Item>();
            let copy = frame.scope().keep(Item::new(item.id * 10, &item.gate, &item.drops));
            let _ = frame.at(row).one(copy);
        }
    });
    schema.effect(item, "copy", Ty::OBJECT, copies).child(copy);
    schema.effect(copy, "id", Ty::INT, slow_id(fails));
    (schema.finish(), query)
}

const EVENTS: [i64; 4] = [2, 20, 1, 10];
const EXPECTED: &str = r#"{"items":[{"id":1,"copy":{"id":10}},{"id":2,"copy":{"id":20}}]}"#;
/// The two items, their two copies and four futures.
const TOKENS: usize = 8;

/// Dropped before its first poll, and after each number of events.
#[test]
fn dropping_the_request_drops_every_value_and_future_once() {
    let (ready, query) = plan(false);
    for events in 0..=EVENTS.len() {
        let (gate, drops) = (Gate::new(), Drops::default());
        let root = root(&gate, &drops);
        let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
        request.expect_parked();
        assert_eq!(drops.get(), [0; TOKENS]);
        for &event in &EVENTS[..events] {
            gate.open(event);
            if event != EVENTS[3] {
                request.expect_parked();
            }
        }
        if events == EVENTS.len() {
            check(&request.expect_done(), EXPECTED, &[]);
        }
        drop(request);
        assert_eq!(drops.get()[..2], [0, 0], "the root is the caller's");
        assert_eq!(drops.get()[2..], [1; TOKENS - 2]);
        // Late events find nothing to wake.
        EVENTS.iter().for_each(|&event| gate.open(event));
        drop(root);
        assert_eq!(drops.get(), [1; TOKENS]);
    }
}

#[test]
fn a_request_that_is_never_polled_starts_nothing() {
    let (ready, query) = plan(false);
    let (gate, drops) = (Gate::new(), Drops::default());
    let root = root(&gate, &drops);
    drop(ready.execute(query, &root, Request::default()));
    assert_eq!(drops.get(), [0, 0]);
}

#[test]
fn a_panic_in_one_future_drops_everything_once() {
    let (ready, query) = plan(true);
    let (gate, drops) = (Gate::new(), Drops::default());
    let root = root(&gate, &drops);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    request.expect_parked();
    gate.open(20);
    assert!(catch_unwind(AssertUnwindSafe(|| request.poll())).is_err());
    drop(request);
    drop(root);
    assert_eq!(drops.get(), [1; TOKENS]);
}

/// A copy that remembers where it was when it was kept.
struct Copy {
    id: usize,
    address: Mutex<usize>,
    _token: Token,
}

/// More values than the first one and the first two buckets of the owners hold. Every copy is
/// where it was kept when an effect reads it, after all the others were kept and after a wait.
#[test]
fn many_kept_values_stay_where_they_are_and_are_dropped_once() {
    struct Many(usize, Arc<Gate>);
    let drops = Drops::default();
    let mut schema = Schema::new();
    let (query, copy) = (schema.position::<Many>(), schema.position::<Copy>());
    let made = drops.clone();
    let copies = effect(move |frame, _| {
        let count = frame.row(0).get::<Many>().0;
        let copies: Vec<&Copy> = (0..count).map(|id| frame.scope().keep(Copy { id, address: Mutex::default(), _token: made.token() })).collect();
        copies.iter().for_each(|copy| *copy.address.lock().unwrap() = std::ptr::from_ref(*copy).addr());
        let _ = frame.at(0).list(|items| copies.into_iter().try_for_each(|copy| items.item().one(copy)));
    });
    schema.effect(query, "copies", Ty::OBJECT.list(), copies).child(copy);
    let id = effect(|frame, _| {
        frame.each(
            |row| {
                let copy: &Copy = row.get();
                async move {
                    yield_times(copy.id % 3).await;
                    assert_eq!(*copy.address.lock().unwrap(), std::ptr::from_ref(copy).addr());
                    copy.id
                }
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id as i64))),
        );
    });
    schema.effect(copy, "id", Ty::INT, id);
    let wait = effect(|frame, _| {
        let gate = &frame.row(0).get::<Many>().1;
        frame.once(gate.wait(1), |frame, ()| drop(frame.at(0).null()));
    });
    schema.effect(query, "wait", Ty::INT, wait);
    let ready = schema.finish();
    let mut dropped = 0;
    for count in if cfg!(miri) { &[8, 9, 73][..] } else { &[8, 9, 72, 73, 600] } {
        let root = Many(*count, Gate::new());
        let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
        request.expect_parked();
        assert!(drops.get()[dropped..].iter().all(|drops| *drops == 0));
        root.1.open(1);
        let ids: Vec<String> = (0..*count).map(|id| format!(r#"{{"id":{id}}}"#)).collect();
        check(&request.expect_done(), &format!(r#"{{"copies":[{}],"wait":null}}"#, ids.join(",")), &[]);
        drop(request);
        dropped += count;
        assert_eq!(drops.get(), vec![1; dropped]);
    }
}

// ---- Threads ----------------------------------------------------------------------------

#[test]
fn the_request_future_is_send() {
    fn assert_send<T: Send>(value: T) -> T {
        value
    }
    let (ready, query) = plan(false);
    let (gate, drops) = (Gate::new(), Drops::default());
    let root = root(&gate, &drops);
    drop(assert_send(ready.execute(query, &root, Request::default())));
}

/// Every poll is on another thread, and so is the drop.
#[test]
fn a_request_moves_between_threads() {
    let (ready, query) = plan(false);
    let (gate, drops) = (Gate::new(), Drops::default());
    let root = root(&gate, &drops);
    let mut request = Box::pin(ready.execute(query, &root, Request::default()));
    let mut poll_elsewhere = || {
        std::thread::scope(|scope| scope.spawn(|| request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop()))).join().unwrap())
    };
    let mut poll = poll_elsewhere();
    for event in EVENTS {
        assert!(poll.is_pending());
        gate.open(event);
        poll = poll_elsewhere();
    }
    let Poll::Ready(response) = poll else { panic!("every event has happened") };
    check(&response, EXPECTED, &[]);
    std::thread::scope(|scope| {
        scope.spawn(move || drop(request));
    });
    assert_eq!(drops.get()[2..], [1; TOKENS - 2]);
}

#[test]
fn a_request_is_woken_by_events_from_another_thread() {
    let (ready, query) = plan(false);
    for _ in 0..if cfg!(miri) { 2 } else { 200 } {
        let (gate, drops) = (Gate::new(), Drops::default());
        let root = root(&gate, &drops);
        let response = std::thread::scope(|scope| {
            scope.spawn(|| {
                for event in EVENTS {
                    gate.open(event);
                    std::thread::yield_now();
                }
            });
            block_on_woken(ready.execute(query, &root, Request::default()))
        });
        check(&response, EXPECTED, &[]);
    }
}

/// The wake-up goes to the waker of the latest poll.
#[test]
fn a_request_polled_with_a_new_waker_wakes_that_one() {
    let (ready, query) = plan(false);
    let (gate, drops) = (Gate::new(), Drops::default());
    let root = root(&gate, &drops);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    for event in EVENTS {
        request.expect_parked();
        request.change_waker();
        request.expect_parked();
        gate.open(event);
        assert!(request.is_woken());
    }
    check(&request.expect_done(), EXPECTED, &[]);
}

/// Two events, each with an atomic flag of its own and a clone of the row's waker.
#[derive(Default)]
struct Both {
    first: AtomicBool,
    second: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

/// `{ both }`, true once both events have happened.
fn both_plan() -> (Ready, Pos) {
    let mut schema = Schema::new();
    let query = schema.position::<Arc<Both>>();
    let wait = effect(|frame, _| {
        frame.each(
            |row| {
                let both: &Arc<Both> = row.get();
                std::future::poll_fn(move |cx| {
                    let mut waker = both.waker.lock().unwrap();
                    if !waker.as_ref().is_some_and(|known| known.will_wake(cx.waker())) {
                        *waker = Some(cx.waker().clone());
                    }
                    drop(waker);
                    if both.first.load(Ordering::Acquire) && both.second.load(Ordering::Acquire) { Poll::Ready(()) } else { Poll::Pending }
                })
            },
            |frame, row, ()| drop(frame.at(row).leaf(|s| s.bool(true))),
        );
    });
    schema.effect(query, "both", Ty::BOOLEAN, wait);
    (schema.finish(), query)
}

/// Two threads each set a flag and wake the same future, while the request is polled.
#[test]
fn two_wake_ups_of_one_future_are_not_lost() {
    let (ready, query) = both_plan();
    for _ in 0..if cfg!(miri) { 1 } else { 2000 } {
        let both = Arc::new(Both::default());
        let mut request = Stepped::new(ready.execute(query, &both, Request::default()));
        assert!(request.poll().is_pending());
        let waker = both.waker.lock().unwrap().clone().unwrap();
        let mut threads: Vec<_> = [false, true]
            .map(|second| {
                let (both, waker) = (both.clone(), waker.clone());
                std::thread::spawn(move || {
                    if second { &both.second } else { &both.first }.store(true, Ordering::Release);
                    waker.wake();
                })
            })
            .into();
        let response = loop {
            if request.is_woken() {
                if let Poll::Ready(response) = request.poll() {
                    break response;
                }
            } else if threads.iter().all(|thread| thread.is_finished()) {
                // Joining is what makes everything the threads did visible here.
                assert!(!threads.is_empty(), "both events have happened, and nothing will wake the request");
                threads.drain(..).for_each(|thread| thread.join().unwrap());
            }
            std::thread::yield_now();
        };
        check(&response, r#"{"both":true}"#, &[]);
        threads.into_iter().for_each(|thread| thread.join().unwrap());
    }
}

/// The second wake-up finds the future queued and does nothing more. The poll that takes the
/// future from the queue must still see what the second thread did before it. The threads are
/// put in order by relaxed flags, which make nothing else visible, so that only the engine's
/// own synchronization counts. Fails under Miri with many seeds if it is too weak:
/// `MIRIFLAGS=-Zmiri-many-seeds cargo +nightly miri test --test lifecycle queued`.
#[test]
fn a_wake_up_of_a_queued_future_is_seen_by_its_next_poll() {
    let (ready, query) = both_plan();
    let both = Arc::new(Both::default());
    let mut request = Stepped::new(ready.execute(query, &both, Request::default()));
    assert!(request.poll().is_pending());
    let waker = both.waker.lock().unwrap().clone().unwrap();
    let (first_woke, second_woke) = (AtomicBool::new(false), AtomicBool::new(false));
    let wait_for = |flag: &AtomicBool| {
        while !flag.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
    };
    let response = std::thread::scope(|scope| {
        scope.spawn(|| {
            both.first.store(true, Ordering::Release);
            waker.wake_by_ref();
            first_woke.store(true, Ordering::Relaxed);
        });
        let second = scope.spawn(|| {
            wait_for(&first_woke);
            both.second.store(true, Ordering::Release);
            waker.wake_by_ref();
            second_woke.store(true, Ordering::Relaxed);
        });
        wait_for(&second_woke);
        if let Poll::Ready(response) = request.poll() {
            return response;
        }
        second.join().unwrap();
        assert!(request.is_woken(), "both events have happened, and nothing will wake the request");
        request.expect_done()
    });
    check(&response, r#"{"both":true}"#, &[]);
}
