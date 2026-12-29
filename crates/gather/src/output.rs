//! `Output`: what a resolver may return for a leaf field.
//!
//! A value implements [`Output`] and drives the sink, as `serde::Serialize` drives a
//! serializer. The sink knows the declared type of the field, so `null` and errors are
//! decided there and not by the value: `Option` and `Result` only forward.

use std::fmt::Display;

use gather_engine::{Flow, Sink};

/// A Rust value that can be the result of a leaf field, or of a list of leaves.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be the value of a leaf field",
    note = "implement `Output` for it if it is a scalar of yours; a field of objects is declared with the position its objects go to"
)]
pub trait Output {
    fn emit(self, sink: &mut Sink) -> Flow;
}

/// A value that can be written through a reference: what a resolver may return a borrow of.
/// One blanket implementation makes every `&T` an [`Output`]. Separate implementations for
/// `&str`, `&Option<T>` and so on would leave a closure such as `|u: &User| &u.name` with an
/// unresolved type to search through.
pub trait OutputRef {
    fn emit_ref(&self, sink: &mut Sink) -> Flow;
}

impl<T: OutputRef + ?Sized> Output for &T {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        self.emit_ref(sink)
    }
}

impl OutputRef for str {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.str(self)
    }
}

impl OutputRef for String {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.str(self)
    }
}

impl<T: OutputRef> OutputRef for Option<T> {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        match self {
            Some(value) => value.emit_ref(sink),
            None => sink.null(),
        }
    }
}

impl<T: OutputRef> OutputRef for [T] {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.list(self, |sink, item| item.emit_ref(sink))
    }
}

impl<T: OutputRef> OutputRef for Vec<T> {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        self.as_slice().emit_ref(sink)
    }
}

impl Output for String {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.str(&self)
    }
}

macro_rules! int_output {
    ($($t:ty),*) => {$(
        impl Output for $t {
            #[inline]
            fn emit(self, sink: &mut Sink) -> Flow {
                sink.int(i64::from(self))
            }
        }
        impl OutputRef for $t {
            #[inline]
            fn emit_ref(&self, sink: &mut Sink) -> Flow {
                sink.int(i64::from(*self))
            }
        }
    )*};
}
int_output!(i32, u32, i64);

impl Output for f64 {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.float(self)
    }
}

impl OutputRef for f64 {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.float(*self)
    }
}

impl Output for bool {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.bool(self)
    }
}

impl OutputRef for bool {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.bool(*self)
    }
}

/// A leaf that is already encoded as JSON text: the form a custom scalar arrives in.
pub struct Raw<'a>(pub &'a str);

impl Output for Raw<'_> {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.raw(self.0)
    }
}

/// A whole value that is JSON text already, at a field whose subtree the resolver delivers
/// itself: an object or a list, keys and all. To the engine such a field is a leaf: it has
/// no position below it. The text is checked for being one well-formed JSON value; that it
/// has the shape the selection asks for is the resolver's to ensure.
///
/// [`Raw`] is for a scalar, and is held to the field being a leaf type; this is for a field
/// declared as an object or a list of objects.
pub struct Json<T>(pub T);

impl<T: AsRef<str>> Output for Json<T> {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.json(self.0.as_ref())
    }
}

impl<T: Output> Output for Option<T> {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        match self {
            Some(value) => value.emit(sink),
            None => sink.null(),
        }
    }
}

impl<T: Output, E: Display> Output for Result<T, E> {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        match self {
            Ok(value) => value.emit(sink),
            Err(error) => sink.error(error),
        }
    }
}

impl<T: Output> Output for Vec<T> {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.list(self, |sink, item| item.emit(sink))
    }
}
