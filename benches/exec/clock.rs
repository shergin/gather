//! Simulated time for the `staggered` scenarios: a clock that moves one step whenever the
//! request cannot go on, and a future that sleeps until a given step.
//!
//! The clock is kept cheap, so that it does not hide differences between executors. Wakers
//! are filed by due step, so a step costs only the wakers it fires, never a scan of the ones
//! still asleep. Re-polling a sleeper whose waker has not changed takes no lock. Buckets keep
//! their capacity between runs, so a warm clock does not allocate.

use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

struct Clock {
    /// Steps since the run started.
    now: AtomicU64,
    /// By due step: the wakers of the sleepers due then.
    due: Mutex<Vec<Vec<Waker>>>,
}

static CLOCK: Clock = Clock { now: AtomicU64::new(0), due: Mutex::new(Vec::new()) };

/// The last step any scenario may sleep until, to turn a lost wake-up into a panic.
const LAST: u64 = 1_000_000;

impl Clock {
    fn reset(&self) {
        self.now.store(0, Relaxed);
        self.due.lock().unwrap().iter_mut().for_each(Vec::clear);
    }

    /// Moves to the next step and wakes the sleepers due at it.
    fn advance(&self) {
        let now = self.now.load(Relaxed) + 1;
        assert!(now <= LAST, "stuck: nothing is asleep that could finish this request");
        self.now.store(now, Relaxed);
        let Some(mut fired) = self.due.lock().unwrap().get_mut(now as usize).map(std::mem::take) else { return };
        // Outside the lock: a waker may run arbitrary code.
        fired.iter().for_each(Waker::wake_by_ref);
        fired.clear();
        // Give the bucket back with its capacity. Nothing files at a step that has passed.
        self.due.lock().unwrap()[now as usize] = fired;
    }
}

/// Completes once the clock has reached step `due`, counted from the start of the run.
pub struct Sleep {
    due: u64,
    /// Where this sleeper's waker is in its bucket, and which waker that is (the addresses of
    /// its data and vtable). The clock's clone keeps the waker alive, so while the sleeper is
    /// filed no other waker can have the same identity.
    filed: Option<(usize, [usize; 2])>,
}

pub fn sleep(due: u64) -> Sleep {
    Sleep { due, filed: None }
}

impl Future for Sleep {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if CLOCK.now.load(Relaxed) >= self.due {
            return Poll::Ready(());
        }
        let waker = cx.waker();
        let identity = [waker.data().addr(), std::ptr::from_ref(waker.vtable()).addr()];
        match self.filed {
            Some((_, known)) if known == identity => return Poll::Pending,
            _ => {}
        }
        let mut due = CLOCK.due.lock().unwrap();
        let step = self.due as usize;
        if due.len() <= step {
            due.resize_with(step + 1, Vec::new);
        }
        let at = match self.filed {
            Some((at, _)) => {
                due[step][at] = waker.clone();
                at
            }
            None => {
                due[step].push(waker.clone());
                due[step].len() - 1
            }
        };
        self.filed = Some((at, identity));
        Poll::Pending
    }
}

/// Runs one request from step 0. Whenever it is pending, the clock moves one step, wakes who
/// is due, and the request is polled again.
pub fn block_on<F: Future>(future: F) -> F::Output {
    CLOCK.reset();
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        CLOCK.advance();
    }
}
