//! The two baselines that build a value tree and then serialize it.
//!
//! * `boxed`: one boxed future per field per object, joined per object.
//! * `sync`: pure fields are called directly; async fields are boxed, polled once in
//!   place, and queued only if pending.
//!
//! Both are optimized as far as the approach allows: field lists and encoded keys are
//! computed ahead, stored strings are borrowed, short owned strings are inline, objects
//! are exact-size `Vec`s that the join writes into directly, and pending fields go into
//! one flat `Vec` instead of a `FuturesUnordered` node each. There is no error handling
//! at all, which also favours these two.

// Borrows strings of the leaked store, and pins futures in place in a boxed slice.
#![allow(unsafe_code)]

use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll};

use compact_str::CompactString;
use gather_engine::json::{write_int, write_json_str};

use crate::loader::Loader;

pub type Key = &'static [u8];
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub enum Value {
    Null,
    Int(i64),
    /// Borrowed from the store.
    Str(&'static str),
    /// Copied out of a resolver's result, inline up to 24 bytes.
    Owned(CompactString),
    List(Vec<Value>),
    Object(Vec<(Key, Value)>),
}

/// A string that lives in the store.
pub fn stored(s: &str) -> Value {
    // SAFETY: only called on strings of the leaked store, which is never freed.
    Value::Str(unsafe { std::mem::transmute::<&str, &'static str>(s) })
}

pub fn owned(s: &str) -> Value {
    Value::Owned(CompactString::new(s))
}

type SyncField<P> = Box<dyn Fn(&P) -> Value + Send + Sync>;
type AsyncField<P> = Box<dyn for<'a> Fn(&'a P, &'a Loader) -> Fut<'a, Value> + Send + Sync>;

enum Field<P> {
    Sync(SyncField<P>),
    Async(AsyncField<P>),
}

/// A compiled selection set on objects of type `P`. Leaked, so that field closures can
/// hold their child selection as a plain reference.
pub struct Sel<P: 'static>(Vec<(Key, Field<P>)>);

impl<P: 'static> Sel<P> {
    pub fn new() -> Self {
        Sel(Vec::new())
    }

    pub fn sync(mut self, key: &str, f: impl Fn(&P) -> Value + Send + Sync + 'static) -> Self {
        self.0.push((encode(key), Field::Sync(Box::new(f))));
        self
    }

    pub fn r#async(
        mut self,
        key: &str,
        f: impl for<'a> Fn(&'a P, &'a Loader) -> Fut<'a, Value> + Send + Sync + 'static,
    ) -> Self {
        self.0.push((encode(key), Field::Async(Box::new(f))));
        self
    }

    pub fn leak(self) -> &'static Self {
        Box::leak(Box::new(self))
    }
}

fn encode(key: &str) -> Key {
    format!("\"{key}\":").into_bytes().leak()
}

pub fn serialize(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Int(v) => write_int(out, *v),
        Value::Str(s) => write_json_str(out, s),
        Value::Owned(s) => write_json_str(out, s),
        Value::List(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serialize(item, out);
            }
            out.push(b']');
        }
        Value::Object(fields) => {
            out.push(b'{');
            for (i, (key, value)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(key);
                serialize(value, out);
            }
            out.push(b'}');
        }
    }
}

/// `{ <key>: <root value> }`, serialized. Shared by both executors.
pub fn finish(value: Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    serialize(&value, &mut out);
    out
}

// ---- boxed: a future per field ---------------------------------------------------------

pub mod boxed {
    use super::*;

    /// Where a finished child future leaves its value.
    trait Place {
        fn place(&mut self, value: Value);
    }
    impl Place for Value {
        fn place(&mut self, value: Value) {
            *self = value;
        }
    }
    impl Place for (Key, Value) {
        fn place(&mut self, value: Value) {
            self.1 = value;
        }
    }

    /// Joins futures, writing results in place. Re-polls all unfinished children on each
    /// wake, as `try_join_all` does up to 30 children.
    struct Join<F, T> {
        futures: Box<[Option<F>]>,
        out: Vec<T>,
        left: usize,
    }

    impl<F, T> Join<F, T> {
        fn new(futures: Box<[Option<F>]>, out: Vec<T>) -> Self {
            Join { left: futures.len(), futures, out }
        }
    }

    impl<F, T> Unpin for Join<F, T> {}

    impl<F: Future<Output = Value>, T: Place> Future for Join<F, T> {
        type Output = Vec<T>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Vec<T>> {
            let this = &mut *self;
            for (cell, out) in this.futures.iter_mut().zip(&mut this.out) {
                let Some(future) = cell else { continue };
                // SAFETY: the boxed slice never moves its elements; a future is dropped in
                // place by the assignment below.
                if let Poll::Ready(value) = unsafe { Pin::new_unchecked(future) }.poll(cx) {
                    out.place(value);
                    *cell = None;
                    this.left -= 1;
                }
            }
            if this.left == 0 { Poll::Ready(std::mem::take(&mut this.out)) } else { Poll::Pending }
        }
    }

    pub async fn object<'a, P: Sync>(sel: &'static Sel<P>, parent: &'a P, loader: &'a Loader) -> Value {
        let boxed = |(_, field): &'static (Key, Field<P>)| -> Option<Fut<'a, Value>> {
            Some(match field {
                Field::Sync(f) => Box::pin(async move { f(parent) }),
                Field::Async(f) => f(parent, loader),
            })
        };
        let out = sel.0.iter().map(|(key, _)| (*key, Value::Null)).collect();
        Value::Object(Join::new(sel.0.iter().map(boxed).collect(), out).await)
    }

    pub async fn list<P: Sync>(sel: &'static Sel<P>, items: &[P], loader: &Loader) -> Value {
        let out = items.iter().map(|_| Value::Null).collect();
        Value::List(Join::new(items.iter().map(|item| Some(object(sel, item, loader))).collect(), out).await)
    }
}

// ---- sync: futures only for async fields, queued only when pending ----------------------

pub mod sync {
    use super::*;

    /// An object whose fields are all pure.
    pub fn object<P>(sel: &Sel<P>, parent: &P) -> Value {
        let field = |(key, field): &(Key, Field<P>)| match field {
            Field::Sync(f) => (*key, f(parent)),
            Field::Async(_) => unreachable!("async field in a synchronous selection"),
        };
        Value::Object(sel.0.iter().map(field).collect())
    }

    pub fn list<P>(sel: &Sel<P>, items: &[P]) -> Value {
        Value::List(items.iter().map(|item| object(sel, item)).collect())
    }

    /// Pending fields of all objects of one list: object index, field index, future.
    type Queue<'a> = Vec<(u32, u32, Fut<'a, Value>)>;

    fn start<'a, P>(
        sel: &'static Sel<P>,
        parent: &'a P,
        index: usize,
        loader: &'a Loader,
        cx: &mut Context<'_>,
        queue: &mut Queue<'a>,
    ) -> Value {
        let mut object = Vec::with_capacity(sel.0.len());
        for (f, (key, field)) in sel.0.iter().enumerate() {
            let value = match field {
                Field::Sync(run) => run(parent),
                Field::Async(run) => {
                    let mut future = run(parent, loader);
                    match future.as_mut().poll(cx) {
                        Poll::Ready(value) => value,
                        Poll::Pending => {
                            queue.push((index as u32, f as u32, future));
                            Value::Null
                        }
                    }
                }
            };
            object.push((*key, value));
        }
        Value::Object(object)
    }

    fn progress(queue: &mut Queue<'_>, values: &mut [Value], cx: &mut Context<'_>) -> Poll<()> {
        queue.retain_mut(|(i, f, future)| match future.as_mut().poll(cx) {
            Poll::Ready(value) => {
                let Value::Object(object) = &mut values[*i as usize] else { unreachable!() };
                object[*f as usize].1 = value;
                false
            }
            Poll::Pending => true,
        });
        if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
    }

    /// A list of objects with async fields. All pending fields of all items share one
    /// flat queue, so an item costs no future of its own.
    pub async fn list_async<P: Sync>(sel: &'static Sel<P>, items: &[P], loader: &Loader) -> Value {
        let mut values: Vec<Value> = Vec::with_capacity(items.len());
        let mut queue = Vec::new();
        let mut started = false;
        poll_fn(|cx| {
            if started {
                return progress(&mut queue, &mut values, cx);
            }
            started = true;
            for (i, item) in items.iter().enumerate() {
                values.push(start(sel, item, i, loader, cx, &mut queue));
                if queue.len() == 1 {
                    // The first item suspended; expect the rest to do the same.
                    queue.reserve(items.len() - i);
                }
            }
            if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
        Value::List(values)
    }

    pub async fn object_async<P: Sync>(sel: &'static Sel<P>, parent: &P, loader: &Loader) -> Value {
        let mut value = [Value::Null];
        let mut queue = Vec::new();
        let mut started = false;
        poll_fn(|cx| {
            if started {
                return progress(&mut queue, &mut value, cx);
            }
            started = true;
            value = [start(sel, parent, 0, loader, cx, &mut queue)];
            if queue.is_empty() { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
        let [value] = value;
        value
    }
}
