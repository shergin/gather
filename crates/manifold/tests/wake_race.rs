//! Two events on two threads, each of which wakes the same future: whichever comes second
//! must be seen. Under Miri this explores weak memory too.

mod kit;

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::task::{self, Poll, Wake, Waker};

use kit::Op;
use manifold::*;

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst)
    }
}

#[derive(Default)]
struct Two {
    a: AtomicBool,
    b: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

/// Registers the waker of its latest poll. The first poll has the no-op waker, the second,
/// which follows at once, the future's own. That one never changes, so the wakers the two
/// threads take after the request's first poll stay the right ones.
struct Both(Arc<Two>);

impl Future for Both {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<()> {
        let mut waker = self.0.waker.lock().unwrap();
        if !waker.as_ref().is_some_and(|known| known.will_wake(cx.waker())) {
            *waker = Some(cx.waker().clone());
        }
        drop(waker);
        if self.0.a.load(Acquire) && self.0.b.load(Acquire) { Poll::Ready(()) } else { Poll::Pending }
    }
}

struct Root(Arc<Two>);

fn race(op: &Op<Root>) {
    let two = Arc::new(Two::default());
    let root = Root(two.clone());
    let mut request = pin!(op.start(&root, Request::default()));
    let flag = Arc::new(Flag(AtomicBool::new(false)));
    let waker = Waker::from(flag.clone());
    let mut cx = task::Context::from_waker(&waker);
    assert!(request.as_mut().poll(&mut cx).is_pending());
    let first = two.waker.lock().unwrap().clone().unwrap();
    let second = first.clone();
    let (one, other) = (two.clone(), two.clone());
    let threads = [
        std::thread::spawn(move || {
            one.a.store(true, Release);
            first.wake_by_ref();
        }),
        std::thread::spawn(move || {
            other.b.store(true, Release);
            second.wake_by_ref();
        }),
    ];
    let mut threads = Some(threads);
    loop {
        if flag.0.swap(false, SeqCst) {
            if request.as_mut().poll(&mut cx).is_ready() {
                threads.into_iter().flatten().for_each(|thread| thread.join().unwrap());
                return;
            }
        } else if threads.as_ref().is_none_or(|threads| threads.iter().all(|thread| thread.is_finished())) {
            if let Some(threads) = threads.take() {
                threads.into_iter().for_each(|thread| thread.join().unwrap());
                continue;
            }
            panic!("LOST WAKE: both events fired, the task is parked and nobody will wake it");
        }
        std::thread::yield_now();
    }
}

const ROUNDS: usize = if cfg!(miri) { 1 } else { 2000 };

/// The future of one row, which has a waker of its own within the frame's task.
#[test]
fn no_lost_wake() {
    async fn both(root: &Root) -> i64 {
        Both(root.0.clone()).await;
        1
    }
    let mut b = Operation::builder();
    let query = b.position::<Root>();
    b.field(query, "x", Ty::INT, both);
    let op = Op::new(b, query);
    (0..ROUNDS).for_each(|_| race(&op));
}

/// The future of a whole frame, which is a task of the driver.
#[test]
fn no_lost_wake_of_a_batch() {
    async fn both(roots: Vec<&Root>) -> Vec<i64> {
        Both(roots[0].0.clone()).await;
        vec![1]
    }
    let mut b = Operation::builder();
    let query = b.position::<Root>();
    b.field(query, "x", Ty::INT, both);
    let op = Op::new(b, query);
    (0..ROUNDS).for_each(|_| race(&op));
}
