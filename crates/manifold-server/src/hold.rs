//! What a future is held to: no panic out of it, and a time.

use std::future::{Future, pending, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use manifold_engine::Stop;
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::body::Panic;

/// How long the server waits for a client to be done with a connection that it has nothing more
/// to hear from: to answer a close, or to have sent the rest of what nobody reads.
pub(crate) const FAREWELL: Duration = Duration::from_secs(5);

/// Awaits `future`, and says so if it panicked. A future that panicked is not polled again,
/// and is dropped where this returns.
///
/// What the future shared with others may be left as the panic found it: a lock that it held
/// is poisoned, as it is by a panic on a thread.
pub(crate) async fn contained<F: Future>(future: F) -> Result<F::Output, Panic> {
    let mut future = pin!(future);
    poll_fn(|cx| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(cx))) {
        Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
        Ok(Poll::Pending) => Poll::Pending,
        Err(_) => Poll::Ready(Err(Panic)),
    })
    .await
}

/// When `time` is over, counted from `start`. `None` if that is further off than a clock
/// can say: never.
pub(crate) fn after(start: Instant, time: Duration) -> Option<Instant> {
    start.checked_add(time)
}

/// Waits until `deadline`, and for ever if there is none.
pub(crate) async fn at(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

/// Awaits `future` until `deadline`. `None` if the deadline came first: the future is dropped.
pub(crate) async fn within<F: Future>(deadline: Option<Instant>, future: F) -> Option<F::Output> {
    match deadline {
        Some(deadline) => timeout_at(deadline, future).await.ok(),
        None => Some(future.await),
    }
}

/// Awaits a request that `stop` stops. If `deadline` comes first the request is stopped, and
/// awaited still: a request that is stopped answers with what it has.
pub(crate) async fn until<F: Future>(deadline: Option<Instant>, stop: &Stop, future: F) -> F::Output {
    let mut future = pin!(future);
    match within(deadline, future.as_mut()).await {
        Some(output) => output,
        None => {
            stop.now();
            future.await
        }
    }
}

/// Waits until the handler was told to wind down.
pub(crate) async fn wound_down(down: &mut watch::Receiver<bool>) {
    // The sender is the handler's, and whoever waits here holds the handler.
    if down.wait_for(|down| *down).await.is_err() {
        pending::<()>().await;
    }
}
