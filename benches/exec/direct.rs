//! `direct-depth`: the strongest depth-first design we could write, as a control.
//!
//! Pure fields write straight into the output buffer, one indirect call per field per
//! object. An async field is one boxed future per object, polled once in place. If it is
//! ready, it writes at the current end of the buffer and nothing is spliced. If not, it
//! leaves a hole; later writes go to a side buffer and are spliced in when all is done.
//! Punctuation is folded into the pre-encoded keys.

// The output buffer is shared without a run-time check: the control pays for none.
#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::future::poll_fn;
use std::ops::Range;
use std::task::Poll;

use crate::flow::{Bubble, Flow};
use crate::loader::Loader;
use crate::tree::{Fut, Key};

type SyncField<P> = Box<dyn Fn(&P, &mut Vec<u8>) -> Flow + Send + Sync>;
/// Writes through the context when it completes. Async fields are nullable here, so a
/// violation never leaves one.
type AsyncField<P> = Box<dyn for<'a> Fn(&'a P, &'a Ctx) -> Fut<'a, ()> + Send + Sync>;

enum Field<P> {
    Sync(SyncField<P>),
    Async(AsyncField<P>),
}

pub struct Sel<P: 'static>(Vec<(Key, Field<P>)>);

impl<P: 'static> Sel<P> {
    pub fn new() -> Self {
        Sel(Vec::new())
    }

    /// `{"key":` for the first field, `,"key":` for the others.
    fn key(&self, key: &str) -> Key {
        let lead = if self.0.is_empty() { '{' } else { ',' };
        format!("{lead}\"{key}\":").into_bytes().leak()
    }

    pub fn sync(mut self, key: &str, f: impl Fn(&P, &mut Vec<u8>) -> Flow + Send + Sync + 'static) -> Self {
        self.0.push((self.key(key), Field::Sync(Box::new(f))));
        self
    }

    pub fn r#async(
        mut self,
        key: &str,
        f: impl for<'a> Fn(&'a P, &'a Ctx) -> Fut<'a, ()> + Send + Sync + 'static,
    ) -> Self {
        self.0.push((self.key(key), Field::Async(Box::new(f))));
        self
    }

    pub fn leak(self) -> &'static Self {
        Box::leak(Box::new(self))
    }
}

// ---- Pure selections: no context, no futures ------------------------------------------

#[inline]
pub fn object<P>(sel: &Sel<P>, parent: &P, out: &mut Vec<u8>) -> Flow {
    for (key, field) in &sel.0 {
        out.extend_from_slice(key);
        match field {
            Field::Sync(f) => f(parent, out)?,
            Field::Async(_) => unreachable!("async field in a synchronous selection"),
        }
    }
    out.push(b'}');
    Ok(())
}

/// A list of nullable objects.
pub fn list<P>(sel: &Sel<P>, items: &[P], out: &mut Vec<u8>) -> Flow {
    out.push(b'[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        let checkpoint = out.len();
        if let Err(Bubble) = object(sel, item, out) {
            out.truncate(checkpoint);
            out.extend_from_slice(b"null");
        }
    }
    out.push(b']');
    Ok(())
}

// ---- Selections with async fields -----------------------------------------------------

#[derive(Default)]
struct Buf {
    bytes: Vec<u8>,
    /// Offset in `bytes` and hole id, in increasing offset order.
    holes: Vec<(usize, usize)>,
}

/// What was written for one hole: ranges of the side buffer, nearly always just one.
#[derive(Default)]
struct Hole {
    first: Range<usize>,
    more: Vec<Range<usize>>,
}

#[derive(Default)]
struct State {
    /// The buffer being written: the response, or the side buffer while filling a hole.
    current: Buf,
    other: Buf,
    filling: Option<usize>,
    /// Where the open chunk of the hole being filled starts.
    start: usize,
    holes: Vec<Hole>,
}

/// Per-request state.
pub struct Ctx {
    pub loader: Loader,
    state: UnsafeCell<State>,
}

// SAFETY: the state is touched only while the request's single task is being polled, and
// never through two live borrows: every accessor's borrow ends before a field is polled.
unsafe impl Sync for Ctx {}

impl Ctx {
    pub fn new() -> Self {
        let mut state = State::default();
        state.current.bytes = Vec::with_capacity(256);
        Ctx { loader: Loader::default(), state: UnsafeCell::new(state) }
    }

    #[allow(clippy::mut_from_ref)]
    fn state(&self) -> &mut State {
        // SAFETY: see `Sync` above.
        unsafe { &mut *self.state.get() }
    }

    /// The buffer to write to now. Do not hold it across a poll.
    #[allow(clippy::mut_from_ref)]
    pub fn out(&self) -> &mut Vec<u8> {
        &mut self.state().current.bytes
    }

    fn leave_hole(&self) -> usize {
        let state = self.state();
        let id = state.holes.len();
        state.holes.push(Hole::default());
        state.current.holes.push((state.current.bytes.len(), id));
        id
    }

    /// Closes the open chunk of the hole being filled.
    fn close(state: &mut State, id: usize) {
        let chunk = state.start..state.current.bytes.len();
        let hole = &mut state.holes[id];
        if chunk.is_empty() {
        } else if hole.first.is_empty() {
            hole.first = chunk;
        } else {
            hole.more.push(chunk);
        }
    }

    fn enter(&self, id: usize) -> Option<usize> {
        let state = self.state();
        let outer = state.filling.replace(id);
        match outer {
            Some(outer) => Self::close(state, outer),
            None => std::mem::swap(&mut state.current, &mut state.other),
        }
        state.start = state.current.bytes.len();
        outer
    }

    fn exit(&self, id: usize, outer: Option<usize>) {
        let state = self.state();
        Self::close(state, id);
        state.filling = outer;
        state.start = state.current.bytes.len();
        if outer.is_none() {
            std::mem::swap(&mut state.current, &mut state.other);
        }
    }

    pub fn finish(self) -> Vec<u8> {
        let state = self.state.into_inner();
        if state.current.holes.is_empty() {
            return state.current.bytes;
        }
        let mut out = Vec::with_capacity(state.current.bytes.len() + state.other.bytes.len());
        splice(&state, &state.current, 0..state.current.bytes.len(), &mut out);
        out
    }
}

/// Copies `range` of `buf`, filling its holes. A hole always lies strictly inside the text
/// of the object that contains it (after a key, before `}`), hence the strict bounds.
fn splice(state: &State, buf: &Buf, range: Range<usize>, out: &mut Vec<u8>) {
    let mut at = range.start;
    let from = buf.holes.partition_point(|&(offset, _)| offset <= range.start);
    for &(offset, id) in buf.holes[from..].iter().take_while(|&&(offset, _)| offset < range.end) {
        out.extend_from_slice(&buf.bytes[at..offset]);
        at = offset;
        let hole = &state.holes[id];
        for chunk in std::iter::once(&hole.first).chain(&hole.more).filter(|chunk| !chunk.is_empty()) {
            splice(state, &state.other, chunk.clone(), out);
        }
    }
    out.extend_from_slice(&buf.bytes[at..range.end]);
}

type Queue<'a> = Vec<(usize, Fut<'a, ()>)>;

fn start<'a, P>(
    sel: &'static Sel<P>,
    parent: &'a P,
    ctx: &'a Ctx,
    cx: &mut std::task::Context<'_>,
    queue: &mut Queue<'a>,
) {
    let (checkpoint, holes, queued) = (ctx.out().len(), ctx.state().current.holes.len(), queue.len());
    for (key, field) in &sel.0 {
        ctx.out().extend_from_slice(key);
        match field {
            Field::Sync(f) => {
                if let Err(Bubble) = f(parent, ctx.out()) {
                    queue.truncate(queued);
                    ctx.state().current.holes.truncate(holes);
                    ctx.out().truncate(checkpoint);
                    ctx.out().extend_from_slice(b"null");
                    return;
                }
            }
            Field::Async(f) => {
                let mut future = f(parent, ctx);
                if future.as_mut().poll(cx).is_pending() {
                    queue.push((ctx.leave_hole(), future));
                }
            }
        }
    }
    ctx.out().push(b'}');
}

fn progress(queue: &mut Queue<'_>, ctx: &Ctx, cx: &mut std::task::Context<'_>) -> Poll<()> {
    queue.retain_mut(|(id, future)| {
        let outer = ctx.enter(*id);
        let poll = future.as_mut().poll(cx);
        ctx.exit(*id, outer);
        poll.is_pending()
    });
    if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
}

pub async fn list_async<P: Sync>(sel: &'static Sel<P>, items: &[P], ctx: &Ctx) {
    let mut queue = Vec::new();
    let mut started = false;
    poll_fn(|cx| {
        if started {
            return progress(&mut queue, ctx, cx);
        }
        started = true;
        ctx.out().push(b'[');
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                ctx.out().push(b',');
            }
            start(sel, item, ctx, cx, &mut queue);
            if queue.len() == 1 {
                // The first item suspended; expect the rest to do the same.
                let rest = items.len() - i;
                queue.reserve(rest);
                ctx.state().current.holes.reserve(rest);
                ctx.state().holes.reserve(rest);
            }
        }
        ctx.out().push(b']');
        if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
    })
    .await
}

pub async fn object_async<P: Sync>(sel: &'static Sel<P>, parent: &P, ctx: &Ctx) {
    let mut queue = Vec::new();
    let mut started = false;
    poll_fn(|cx| {
        if started {
            return progress(&mut queue, ctx, cx);
        }
        started = true;
        start(sel, parent, ctx, cx, &mut queue);
        if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
    })
    .await
}
