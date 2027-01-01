//! A DataLoader with the best dispatch policy available: no timer, one dispatch when the
//! executor has nothing else to poll.
//!
//! Kept as light as the approach allows. A key's ticket is its index, so there is no hash
//! map and no per-key channel; values are moved out, not cloned; one waker is kept rather
//! than one per key, because every waiter lives in the same task. Real DataLoaders also
//! deduplicate keys; this one does not, and `manifold (unshared)` is `manifold` without it.
//! The mutex stays, because a loader shared by `Send` futures needs synchronisation.

use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use crate::data::{Author, authors_by_id};

/// Per-request state handed to the baselines' async fields.
#[derive(Default)]
pub struct Loader(Mutex<State>);

#[derive(Default)]
struct State {
    keys: Vec<i64>,
    /// Tickets handed out before the current batch.
    base: usize,
    values: Vec<Option<Author>>,
    waker: Option<Waker>,
}

pub struct Load<'a> {
    loader: &'a Loader,
    key: i64,
    ticket: Option<usize>,
}

impl Loader {
    pub fn load(&self, key: i64) -> Load<'_> {
        Load { loader: self, key, ticket: None }
    }
}

impl Future for Load<'_> {
    type Output = Author;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Author> {
        let mut state = self.loader.0.lock().unwrap();
        if let Some(ticket) = self.ticket {
            return match state.values.get_mut(ticket) {
                Some(value) => Poll::Ready(value.take().expect("polled after completion")),
                None => Poll::Pending,
            };
        }
        let ticket = state.base + state.keys.len();
        state.keys.push(self.key);
        if !state.waker.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
            state.waker = Some(cx.waker().clone());
        }
        drop(state);
        self.ticket = Some(ticket);
        Poll::Pending
    }
}

/// Drives `root`, dispatching collected keys whenever it can make no other progress.
pub async fn drive<T>(loader: &Loader, root: impl Future<Output = T>) -> T {
    let mut root = std::pin::pin!(root);
    loop {
        let keys = std::future::poll_fn(|cx| {
            if let Poll::Ready(value) = root.as_mut().poll(cx) {
                return Poll::Ready(Err(value));
            }
            let keys = std::mem::take(&mut loader.0.lock().unwrap().keys);
            if keys.is_empty() { Poll::Pending } else { Poll::Ready(Ok(keys)) }
        })
        .await;
        let keys = match keys {
            Ok(keys) => keys,
            Err(value) => return value,
        };
        let loaded = authors_by_id(&keys).await;
        assert_eq!(loaded.len(), keys.len());
        let mut state = loader.0.lock().unwrap();
        state.base += keys.len();
        state.values.extend(loaded.into_iter().map(Some));
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }
}
