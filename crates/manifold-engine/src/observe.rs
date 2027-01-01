//! What an observer is told of a request: the pieces of work that it is made of, each as it
//! starts, goes on and ends.

use std::sync::Arc;

use crate::plan::Pos;

/// Told what a request does, as it does it ([`Request::observer`](crate::Request::observer)):
/// for a host that times what a request waits for, and draws it.
///
/// What it is told of follows the operation and not the size of the result: there is a call
/// for a frame and for a piece of work, and none for a row.
///
/// ```
/// use std::sync::{Arc, Mutex};
/// use std::time::{Duration, Instant};
///
/// use manifold_engine::{Observer, Span, Work};
///
/// /// How long each piece of work took, by its name.
/// #[derive(Default)]
/// struct Times(Mutex<Vec<(String, Duration)>>);
///
/// impl Observer for Times {
///     fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
///         Some(Arc::new(Timed { times: self, name: work.name.to_owned(), start: Instant::now() }))
///     }
/// }
///
/// struct Timed<'a> { times: &'a Times, name: String, start: Instant }
///
/// impl Span for Timed<'_> {}
///
/// /// The work has ended.
/// impl Drop for Timed<'_> {
///     fn drop(&mut self) {
///         self.times.0.lock().unwrap().push((std::mem::take(&mut self.name), self.start.elapsed()));
///     }
/// }
/// ```
pub trait Observer: Send + Sync {
    /// A frame of `rows` rows was opened at `pos`.
    fn frame(&self, pos: Pos, rows: usize) {
        let _ = (pos, rows);
    }

    /// A piece of work starts. What this returns is kept for as long as the work goes on, and
    /// dropped when it has ended: when it is done, and also when the request is cut short or
    /// dropped, or a kernel panics. With `None` nothing more is heard of this work.
    ///
    /// It is called where the request runs, and is not to wait for anything.
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let _ = work;
        None
    }
}

/// A piece of work, as it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Work<'a> {
    pub kind: WorkKind,
    /// What it is called: see [`WorkKind`].
    pub name: &'a str,
    /// How many things it is for: see [`WorkKind`].
    pub size: usize,
}

/// What a piece of work is.
///
/// The operation is around everything else. Effects and batches are beside each other in it:
/// what an effect yields is gathered with what others did before anything below it starts,
/// so no effect starts another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WorkKind {
    /// A plan, from the first poll of the request to its written response. Its name is the
    /// plan's ([`PlanBuilder::name`](crate::PlanBuilder::name)), and its size 1. Pure fields are
    /// computed in it, and are no work of their own: they wait for nothing.
    Operation,
    /// The effect of one field on one frame. Its name is the field's
    /// ([`FieldRef::name`](crate::FieldRef::name)), and its size the number of rows of the
    /// frame. It has ended when everything it spawned has. That may be before all its rows
    /// have a result: a field that only gives a batcher its keys is done when it has.
    Effect,
    /// What a batcher started in one go. Its name is the batcher's
    /// ([`Batcher::name`](crate::Batcher::name)), and its size what was waiting
    /// ([`Batcher::waiting`](crate::Batcher::waiting)): for a loader, a call with so many
    /// keys. One that the request had not the points for starts nothing, and ends at once.
    Batch,
}

/// A piece of work that goes on. An observer makes one for work that it follows
/// ([`Observer::work`]), and is told that the work has ended by its drop.
pub trait Span: Send + Sync {
    /// Runs a part of the work, by calling `part` once. Work runs in parts: the first when it
    /// starts, and one each time that something it waits for has come. An observer that has
    /// something to put in place around the work, so that what a resolver does of its own is
    /// seen as done inside it, does that here:
    ///
    /// ```text
    /// fn run(&self, part: &mut dyn FnMut()) {
    ///     self.span.in_scope(part)
    /// }
    /// ```
    ///
    /// A part is run once, whatever this does: if it was not called it is run afterwards, and
    /// calling it again does nothing. A panic in it is the request's, and comes out of `part`:
    /// it is to be let through, and not caught here.
    fn run(&self, part: &mut dyn FnMut()) {
        part();
    }
}

/// A span that is kept, if there is an observer and it follows the work.
pub(crate) type Kept<'s> = Option<Arc<dyn Span + 's>>;

/// Runs a part of the work that `span` is for, if anyone follows it.
#[inline]
pub(crate) fn part<R>(span: &Kept<'_>, part: impl FnOnce() -> R) -> R {
    match span {
        Some(span) => surrounded(&**span, part),
        None => part(),
    }
}

fn surrounded<R>(span: &dyn Span, part: impl FnOnce() -> R) -> R {
    let (mut part, mut result) = (Some(part), None);
    let mut once = || {
        if let Some(part) = part.take() {
            result = Some(part());
        }
    };
    span.run(&mut once);
    // The work does not depend on who looks on.
    once();
    result.expect("a part of the work panicked, and its span did not let the panic through")
}
