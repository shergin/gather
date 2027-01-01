//! Futures as tasks: the two usual shapes of an effect.
//!
//! * [`Frame::once`] runs one future for a whole frame.
//! * [`Frame::each`] runs one future per row, and reports each row when its own future
//!   completes, so that a slow row does not hold back a fast one.
//!
//! Both poll a future once before deciding to keep it. A future that is ready then leaves
//! no task behind. One that is not is polled again at once, with a waker of its own: its
//! first poll was with a waker that wakes nobody. A future whose first act is to yield to
//! its executor therefore goes on without having yielded.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::AcqRel};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use crate::frame::{Frame, Scope, Target};
use crate::row::Row;
use crate::tasks::Task;

impl<'s> Scope<'_, 's> {
    /// Runs one future, and hands its result to `done`: now if it is ready on its first
    /// poll, or when it completes. Once the request is cut short the future is dropped
    /// without being polled, and `done` is not called.
    pub fn once<F, D>(&mut self, future: F, done: D)
    where
        F: Future + Send + 's,
        D: FnOnce(&mut Scope<'_, 's>, F::Output) + Send + 's,
    {
        // A request that is cut short starts nothing more: the future is dropped as it is.
        if self.core.cut.is_some() {
            return;
        }
        let mut future = Box::pin(future);
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => done(self, value),
            Poll::Pending => self.spawn(Box::new(Once { future, done: Some(done) })),
        }
    }
}

struct Once<F, D> {
    future: Pin<Box<F>>,
    done: Option<D>,
}

impl<'s, F, D> Task<'s> for Once<F, D>
where
    F: Future + Send + 's,
    D: FnOnce(&mut Scope<'_, 's>, F::Output) + Send + 's,
{
    fn poll(&mut self, cx: &mut Context<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        let Poll::Ready(value) = self.future.as_mut().poll(cx) else { return Poll::Pending };
        if let Some(done) = self.done.take() {
            done(scope, value);
        }
        Poll::Ready(())
    }
}

impl<'s> Frame<'_, 's> {
    /// Runs one future for the whole frame, and hands its result to `done` with the frame:
    /// now if it is ready on its first poll, or when it completes. Once the request is cut
    /// short the future is dropped without being polled, and `done` is not called.
    pub fn once<F, D>(&mut self, future: F, done: D)
    where
        F: Future + Send + 's,
        D: FnOnce(&mut Frame<'_, 's>, F::Output) + Send + 's,
    {
        let target = self.target;
        self.scope().once(future, move |scope: &mut Scope<'_, 's>, value| done(&mut scope.frame(target), value));
    }

    /// Runs one future per row: `make` builds it from the row, and `done` is handed the
    /// frame, the row's index and the result when it completes. Each future that is not
    /// ready at once gets a waker of its own, so only the futures that were woken are polled
    /// again.
    pub fn each<F, D>(&mut self, mut make: impl FnMut(Row<'s>) -> F, done: D)
    where
        F: Future + Send + 's,
        D: Fn(&mut Frame<'_, 's>, usize, F::Output) + Send + 's,
    {
        let mut noop = Context::from_waker(Waker::noop());
        // A future is polled where it will stay if it has to wait. One that is ready leaves
        // its place to the next row's.
        let mut spare: Option<Pin<Box<Option<F>>>> = None;
        let mut waiting: Vec<Cell<F>> = Vec::new();
        for row in 0..self.len() {
            // A request that is cut short starts nothing more: the rows that are left stay
            // as they are.
            if self.core.cut.is_some() {
                break;
            }
            let future = make(self.row(row));
            let mut cell = match spare.take() {
                Some(mut cell) => {
                    cell.set(Some(future));
                    cell
                }
                None => Box::pin(Some(future)),
            };
            let poll = cell.as_mut().as_pin_mut().expect("the cell was just filled").poll(&mut noop);
            match poll {
                Poll::Ready(value) => {
                    cell.set(None);
                    spare = Some(cell);
                    done(self, row, value);
                }
                Poll::Pending => {
                    // The first future that waits makes it likely that the rest will.
                    if waiting.is_empty() {
                        waiting.reserve(self.len() - row);
                    }
                    waiting.push(Cell { row, future: cell, wake: None });
                }
            }
        }
        if !waiting.is_empty() {
            let (left, target) = (waiting.len(), self.target);
            self.scope().spawn(Box::new(Each { cells: waiting, left, done, target, ready: Arc::default(), woken: Vec::new(), started: false }));
        }
    }
}

/// One row's future, where it stays until it completes.
struct Cell<F> {
    row: usize,
    /// `None` once the future has completed.
    future: Pin<Box<Option<F>>>,
    wake: Option<(Arc<RowWaker>, Waker)>,
}

/// The cells of one [`Each`] that were woken since it last looked.
#[derive(Default)]
struct Ready {
    woken: Mutex<Vec<u32>>,
}

/// The waker of one row's future: it names the cell, then wakes the task.
struct RowWaker {
    ready: Arc<Ready>,
    cell: u32,
    queued: AtomicBool,
    task: Waker,
}

impl Wake for RowWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, AcqRel) {
            self.ready.woken.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(self.cell);
        }
        // Every time, and not only when the cell was named: the task knows whether it is
        // being polled, and a wake from the row's own poll is a yield whoever named the cell.
        self.task.wake_by_ref();
    }
}

/// The futures of one field on one frame that were not ready on their first poll.
struct Each<F, D> {
    cells: Vec<Cell<F>>,
    left: usize,
    done: D,
    target: Target,
    ready: Arc<Ready>,
    /// The cells to poll in this turn: `ready.woken`, swapped out.
    woken: Vec<u32>,
    started: bool,
}

impl<F, D> Each<F, D> {
    fn poll_cell<'s>(&mut self, index: usize, scope: &mut Scope<'_, 's>)
    where
        F: Future,
        D: Fn(&mut Frame<'_, 's>, usize, F::Output),
    {
        // Nothing goes on once the request is cut short, and a row before this one may have
        // been what cut it. The driver drops the task when it next looks.
        if scope.core.cut.is_some() {
            return;
        }
        let cell = &mut self.cells[index];
        let Some(future) = cell.future.as_mut().as_pin_mut() else {
            // A wake for a future that has completed since.
            return;
        };
        let (row_waker, waker) = cell.wake.as_ref().expect("a cell has its waker before it is polled here");
        // From here on a wake queues the cell again. A wake that found the cell queued did
        // nothing and counts on this poll to see what its caller did before waking: the swap
        // is what orders the two.
        row_waker.queued.swap(false, AcqRel);
        if let Poll::Ready(value) = future.poll(&mut Context::from_waker(waker)) {
            cell.future.set(None);
            self.left -= 1;
            (self.done)(&mut scope.frame(self.target), cell.row, value);
        }
    }
}

impl<'s, F, D> Task<'s> for Each<F, D>
where
    F: Future + Send + 's,
    D: Fn(&mut Frame<'_, 's>, usize, F::Output) + Send + 's,
{
    fn poll(&mut self, cx: &mut Context<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        if !self.started {
            // Every future was polled once, with a waker that wakes nobody. Each gets its own
            // now and is polled with it.
            self.started = true;
            for index in 0..self.cells.len() {
                let waker = Arc::new(RowWaker { ready: Arc::clone(&self.ready), cell: index as u32, queued: AtomicBool::new(false), task: cx.waker().clone() });
                self.cells[index].wake = Some((Arc::clone(&waker), Waker::from(waker)));
                self.poll_cell(index, scope);
            }
        } else {
            std::mem::swap(&mut self.woken, &mut *self.ready.woken.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
            for at in 0..self.woken.len() {
                self.poll_cell(self.woken[at] as usize, scope);
            }
            self.woken.clear();
        }
        if self.left == 0 { Poll::Ready(()) } else { Poll::Pending }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use super::*;

    /// A task's waker that counts its wakes.
    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    fn row_waker(cell: u32) -> (Arc<RowWaker>, Arc<Count>) {
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let task = Waker::from(Arc::clone(&count));
        (Arc::new(RowWaker { ready: Arc::default(), cell, queued: AtomicBool::new(false), task }), count)
    }

    #[test]
    fn a_wake_of_a_row_already_named_still_wakes_the_task() {
        let (row, count) = row_waker(7);
        for wakes in 1..=3 {
            row.wake_by_ref();
            assert_eq!(count.0.load(Relaxed), wakes, "every wake reaches the task");
            assert_eq!(*row.ready.woken.lock().unwrap(), [7], "the cell is listed once");
        }
    }

    #[test]
    fn a_wake_after_the_flag_is_cleared_names_the_row_again() {
        let (row, count) = row_waker(7);
        row.wake_by_ref();
        // What a turn of `Each` does before it polls the cell.
        row.ready.woken.lock().unwrap().clear();
        row.queued.swap(false, AcqRel);

        row.wake_by_ref();
        assert_eq!(*row.ready.woken.lock().unwrap(), [7]);
        assert_eq!(count.0.load(Relaxed), 2);
    }
}
