//! Subscriptions: one operation, run once for each event of a source.
//!
//! The engine has no notion of a subscription, and needs none: it runs a plan against an
//! object, and a subscription is a plan that is run again whenever something happens. What
//! is new is at the one field that a subscription selects at its root. That field has two
//! kernels:
//!
//! - one that **opens** the subscription ([`KernelMapBuilder::source`]). It is run once,
//!   by a small plan that has the root field alone, with the field's arguments and the
//!   request's context, and hands over an [`EventSource`] ([`Opening::open`]);
//! - one that **resolves** the field for one event, like the kernel of any field. It finds
//!   the [`Event`] in the context of the run that is made for it, and yields what the event
//!   is: the object, the list or the leaf that the field is declared as.
//!
//! So what a source gives is the value of the subscription's field, once for each event,
//! and what the operation selects below the field is resolved from it as from any value.
//!
//! [`KernelMapBuilder::source`]: crate::KernelMapBuilder::source

use std::any::Any;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

/// One event of a subscription: a value that its source gave. It is a context value of the
/// run that is made for it, which the kernel of the subscription's field asks for
/// (`cx.context::<Event>()`) and reads as the type it knows its source to give.
pub struct Event(Box<dyn Any + Send + Sync>);

impl Event {
    pub fn new<T: Any + Send + Sync>(value: T) -> Event {
        Event(Box::new(value))
    }

    /// The event, if it is a `T`.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

/// Where a subscription's events come from: what the kernel that opens the subscription's
/// field hands over. It is asked for one event at a time, when the one before it has been
/// answered, and dropped when nobody listens any more.
///
/// A function of the task's context that gives a `Poll` is a source.
pub trait EventSource: Send {
    /// Asks for the next event: one that is there, none because the source has ended, or
    /// `Pending`, with the task woken when that changes. A source that has ended is not
    /// asked again.
    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<Event>>;
}

impl<F: FnMut(&mut TaskContext<'_>) -> Poll<Option<Event>> + Send> EventSource for F {
    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<Event>> {
        self(cx)
    }
}

/// Where the kernel that opens a subscription puts the source: a context value of the run
/// that opens one (`cx.context::<Opening>().open(source)`). A kernel that fails instead
/// fails the subscription, which is then refused with what the kernel said.
#[derive(Clone, Default)]
pub struct Opening(Arc<Mutex<Option<Box<dyn EventSource>>>>);

impl Opening {
    /// Hands over the source of the subscription that is being opened. If it is called more
    /// than once, the last source stands.
    pub fn open(&self, source: impl EventSource + 'static) {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Box::new(source));
    }

    pub(crate) fn take(&self) -> Option<Box<dyn EventSource>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
    }
}
