//! Tasks: the work of a scope that is waiting for something.
//!
//! A [`Task`] is what an effect leaves behind when it cannot finish at once. The driver
//! keeps each task with a waker of its own, so a wake names the task to poll, and the
//! driver polls only what was woken.

use std::sync::atomic::{AtomicU8, Ordering::AcqRel, Ordering::Acquire};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};

use crate::frame::Scope;
use crate::observe::Kept;

/// Work in flight. Like a future, but each poll is handed the scope, so that it can report
/// what has completed.
///
/// A task is always polled with the same waker.
pub trait Task<'s>: Send {
    /// Makes progress. Returns `Ready` when the task has nothing left to do; it is not
    /// polled again.
    fn poll(&mut self, cx: &mut Context<'_>, scope: &mut Scope<'_, 's>) -> Poll<()>;
}

/// A scope's wake-up state: which tasks were woken, and how to wake the request's own task.
#[derive(Default)]
pub(crate) struct Signal {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Tasks woken since the driver last looked, in order.
    woken: Vec<u32>,
    /// The waker of the task that runs the request, while the driver waits for it.
    outer: Option<Waker>,
    /// Whether the driver has returned `Pending` and waits for `outer` to be woken.
    parked: bool,
}

impl Signal {
    fn lock(&self) -> MutexGuard<'_, State> {
        // The lock only guards plain data, so a panic while it was held leaves nothing broken.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn notify(&self, change: impl FnOnce(&mut State)) {
        // The waker is taken, not cloned: no waker's own code runs while the lock is held.
        let outer = {
            let mut state = self.lock();
            change(&mut state);
            if std::mem::take(&mut state.parked) { state.outer.take() } else { None }
        };
        // Outside the lock: a waker may run arbitrary code.
        if let Some(outer) = outer {
            outer.wake();
        }
    }

    /// Moves the tasks woken since the last call into `woken`. Returns whether there were
    /// any.
    pub(crate) fn drain(&self, woken: &mut Vec<u32>) -> bool {
        let mut state = self.lock();
        let any = !state.woken.is_empty();
        woken.append(&mut state.woken);
        any
    }

    /// Prepares to return `Pending`. Returns `false` if something happened in the meantime,
    /// in which case the driver must go on instead.
    pub(crate) fn park(&self, outer: &Waker) -> bool {
        // A waker is cloned and dropped outside the lock: either may run arbitrary code.
        let new = outer.clone();
        let old = {
            let mut state = self.lock();
            if !state.woken.is_empty() {
                return false;
            }
            state.parked = true;
            state.outer.replace(new)
        };
        drop(old);
        true
    }
}

const IDLE: u8 = 0;
const QUEUED: u8 = 1;
const POLLING: u8 = 2;
const POLLING_WOKEN: u8 = 3;
const DONE: u8 = 4;

/// The waker of one task.
pub(crate) struct Node {
    signal: Arc<Signal>,
    id: u32,
    state: AtomicU8,
}

impl Wake for Node {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let mut state = self.state.load(Acquire);
        loop {
            let next = match state {
                IDLE => QUEUED,
                // Woken during its own poll: the driver learns of it when the poll returns.
                POLLING => POLLING_WOKEN,
                DONE => return,
                // Already queued: write the same state, so that the poll this wake counts on
                // synchronizes with it and sees what the caller did before waking.
                queued => queued,
            };
            match self.state.compare_exchange_weak(state, next, AcqRel, Acquire) {
                Ok(_) => break,
                Err(actual) => state = actual,
            }
        }
        if state == IDLE {
            self.signal.notify(|signal| signal.woken.push(self.id));
        }
    }
}

impl Node {
    /// The waker of task `id`, in the state of a task that is being polled: the caller polls
    /// it next and ends that poll with [`Node::end_poll`].
    pub(crate) fn new(signal: Arc<Signal>, id: u32) -> Arc<Node> {
        Arc::new(Node { signal, id, state: AtomicU8::new(POLLING) })
    }

    /// Marks the task as being polled. A wake from here to [`Node::end_poll`] is a yield.
    pub(crate) fn begin_poll(&self) {
        self.state.swap(POLLING, AcqRel);
    }

    /// Ends a poll. Returns whether the task was woken while it was being polled. Such a
    /// task, if it is not done, stays queued: the driver has it, and a wake before its next
    /// poll adds nothing.
    pub(crate) fn end_poll(&self, done: bool) -> bool {
        if done {
            return self.state.swap(DONE, AcqRel) == POLLING_WOKEN;
        }
        let woken = self.state.compare_exchange(POLLING, IDLE, AcqRel, Acquire).is_err();
        if woken {
            // Only the driver moves a task out of this state. A swap, because a wake may
            // have written the state again since: it counts on the next poll to see what
            // its caller did, and that poll sees it through what is read here.
            self.state.swap(QUEUED, AcqRel);
        }
        woken
    }
}

pub(crate) struct Entry<'s> {
    pub(crate) task: Box<dyn Task<'s> + 's>,
    pub(crate) node: Arc<Node>,
    pub(crate) waker: Waker,
    /// The span of the work that the task is a part of, if an observer follows it.
    pub(crate) span: Kept<'s>,
}

/// The tasks of a scope that have not finished, by number. Numbers are not reused, so a
/// late wake for a finished task finds nothing.
#[derive(Default)]
pub(crate) struct Tasks<'s> {
    pub(crate) slab: Vec<Option<Entry<'s>>>,
    pub(crate) live: usize,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering::Release};

    use super::*;

    /// Under Miri, with many seeds and preemption, this finds a poll that ends with a plain
    /// store: `-Zmiri-many-seeds=0..64 -Zmiri-preemption-rate=0.3`.
    #[test]
    fn a_wake_while_a_poll_ends_is_seen_by_the_next_poll() {
        for _ in 0..100 {
            let signal = Arc::<Signal>::default();
            let node = Node::new(signal.clone(), 0);
            let (flag, go) = (AtomicBool::new(false), AtomicBool::new(false));
            // The task yields, and something outside is done and wakes it while its poll ends.
            node.wake_by_ref();
            let lost = std::thread::scope(|scope| {
                let waker = Waker::from(node.clone());
                let outside = scope.spawn(|| {
                    go.store(true, Release);
                    flag.store(true, Release);
                    waker.wake();
                });
                while !go.load(Acquire) {
                    std::hint::spin_loop();
                }
                assert!(node.end_poll(false));
                node.begin_poll();
                let seen = flag.load(Acquire);
                let woken = node.end_poll(false);
                outside.join().unwrap();
                !seen && !woken && !signal.drain(&mut Vec::new())
            });
            assert!(!lost, "the wake was lost");
        }
    }
}
