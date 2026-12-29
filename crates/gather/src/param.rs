//! Typed parameters: what a resolver takes besides its parent, found by type.
//!
//! | A parameter of type | Is |
//! |---|---|
//! | `&T`, `T: Resource` | the request's context value of type `T` |
//! | `Args<A>` | the field's arguments |
//! | `Loads<L>` | the request's handle to loader `L`, a small value |
//! | `FieldCx` | what the engine tells a kernel about its field, through which all of the above can be read |
//!
//! A resolver takes up to four of them after its parent, in any order.
//!
//! `Args` and `Loads` have a lifetime. A plain `fn` and a closure may leave it out; an
//! `async fn` has to write it, as Rust requires there: `Args<'_, Size>`, `Loads<'_, ById>`.
//!
//! Each parameter type works in two phases. `describe` runs when a plan is built and records
//! what the resolver needs, so that a missing context value or loader is reported when a
//! request starts, and arguments of the wrong type when the plan is finished, never from
//! inside a resolver. `fetch` runs per call.
//!
//! The second half of this module is the function shapes: the helper traits that say "a
//! function of a borrowed parent and such parameters, whose result, or whose `Send` future,
//! may borrow from any of them".

use std::any::Any;
use std::future::Future;

use gather_engine::{FieldCx, Needs};

use crate::load::{Loader, Loads};

/// A context value that a resolver may take by reference: `cdn: &Cdn`.
///
/// A type opts in, so that `&T` as a parameter cannot be mistaken for anything else.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a context value",
    label = "a parameter `&{Self}` is looked up among the request's context values",
    note = "implement `Resource` for `{Self}` if it is one",
    note = "if it is the field's arguments, take it as `Args<{Self}>` instead"
)]
pub trait Resource: Any + Send + Sync {}

/// The field's arguments, as a resolver takes them: `Args(size): Args<Size>`.
///
/// Arguments are one struct per field, so that two arguments of the same type cannot be
/// swapped. The wrapper tells them from a context value.
pub struct Args<'a, A>(pub &'a A);

/// Something a resolver may take as a parameter, found by its type.
///
/// The type implementing this is the parameter as it is written, at any lifetime; `Item` is
/// the same type at the lifetime of one call.
pub trait Param {
    type Item<'a>;

    /// Records, when a plan is built, what the parameter needs.
    fn describe(needs: &mut Needs);

    /// The parameter's value for one call.
    fn fetch<'a>(cx: FieldCx<'a>) -> Self::Item<'a>;
}

impl Param for FieldCx<'_> {
    type Item<'a> = FieldCx<'a>;

    fn describe(_: &mut Needs) {}

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> FieldCx<'a> {
        cx
    }
}

impl<T: Resource> Param for &T {
    type Item<'a> = &'a T;

    fn describe(needs: &mut Needs) {
        needs.context::<T>();
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> &'a T {
        cx.context::<T>()
    }
}

impl<A: Any> Param for Args<'_, A> {
    type Item<'a> = Args<'a, A>;

    fn describe(needs: &mut Needs) {
        needs.args::<A>();
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> Args<'a, A> {
        Args(cx.args::<A>())
    }
}

impl<L: Loader> Param for Loads<'_, L> {
    type Item<'a> = Loads<'a, L>;

    fn describe(needs: &mut Needs) {
        needs.context_as::<L>("loader");
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> Loads<'a, L> {
        Loads::of(cx)
    }
}

/// The parameters of a resolver, as a tuple of [`Param`]s.
pub trait ParamList {
    fn describe(needs: &mut Needs);
}

// ---------------------------------------------------------------------------------------
// Function shapes.
// ---------------------------------------------------------------------------------------

/// "Can be called with these arguments", without naming what it returns. This is the bound
/// from which the compiler reads a resolver's parameter types.
pub trait Takes<Args> {}

/// A synchronous function of a borrowed parent and typed parameters.
pub trait Call<'a, P: 'a, Params>: Send + Sync {
    type Out;
    fn call(&self, parent: &'a P, cx: FieldCx<'a>) -> Self::Out;
}

/// An asynchronous function of a borrowed parent and typed parameters, whose future is
/// `Send`.
pub trait AsyncCall<'a, P: 'a, Params>: Send + Sync {
    type Out;
    type Fut: Future<Output = Self::Out> + Send + 'a;
    fn call(&self, parent: &'a P, cx: FieldCx<'a>) -> Self::Fut;
}

/// An asynchronous function of all the parents of a frame and typed parameters. It is
/// handed the parents as a `Vec` of references, which is its to keep while it runs.
pub trait BatchCall<'a, P: 'a, Params>: Send + Sync {
    type Out;
    type Fut: Future<Output = Self::Out> + Send + 'a;
    fn call(&self, parents: Vec<&'a P>, cx: FieldCx<'a>) -> Self::Fut;
}

/// The shapes for one number of parameters.
///
/// Each implementation has two bounds on the function. `Takes` is at lifetimes of its own,
/// and is there so that the compiler can read the parameter types `X` off the signature.
/// The `Fn` bound is the one the call goes through, with each parameter at the lifetime of
/// the call. A function may tie the lifetimes of its parent and parameters together, or
/// not: both bounds hold either way.
macro_rules! shapes {
    ($(($($X:ident),*))*) => {$(
        impl<F, P0, R, $($X,)*> Takes<(P0, $($X,)*)> for F where F: Fn(P0, $($X),*) -> R {}

        impl<$($X: Param,)*> ParamList for ($($X,)*) {
            fn describe(needs: &mut Needs) {
                let _ = &needs;
                $($X::describe(needs);)*
            }
        }

        impl<'a, 'p, P, F, R, $($X: Param,)*> Call<'a, P, ($($X,)*)> for F
        where
            P: 'a + 'p,
            F: Takes<(&'p P, $($X,)*)> + Fn(&'a P, $($X::Item<'a>),*) -> R + Send + Sync,
        {
            type Out = R;

            #[inline]
            fn call(&self, parent: &'a P, cx: FieldCx<'a>) -> R {
                let _ = cx;
                apply!(self, parent, $($X::fetch(cx)),*)
            }
        }

        impl<'a, 'p, P, F, Fut, $($X: Param,)*> AsyncCall<'a, P, ($($X,)*)> for F
        where
            P: 'a + 'p,
            F: Takes<(&'p P, $($X,)*)> + Fn(&'a P, $($X::Item<'a>),*) -> Fut + Send + Sync,
            Fut: Future + Send + 'a,
        {
            type Out = Fut::Output;
            type Fut = Fut;

            #[inline]
            fn call(&self, parent: &'a P, cx: FieldCx<'a>) -> Fut {
                let _ = cx;
                apply!(self, parent, $($X::fetch(cx)),*)
            }
        }

        impl<'a, 'p, P, F, Fut, $($X: Param,)*> BatchCall<'a, P, ($($X,)*)> for F
        where
            P: 'a + 'p,
            F: Takes<(Vec<&'p P>, $($X,)*)> + Fn(Vec<&'a P>, $($X::Item<'a>),*) -> Fut + Send + Sync,
            Fut: Future + Send + 'a,
        {
            type Out = Fut::Output;
            type Fut = Fut;

            #[inline]
            fn call(&self, parents: Vec<&'a P>, cx: FieldCx<'a>) -> Fut {
                let _ = cx;
                apply!(self, parents, $($X::fetch(cx)),*)
            }
        }
    )*};
}

/// Calls `f` through an explicit `Fn` bound. A function that satisfies two `Fn` bounds
/// cannot be called directly: the compiler would not know which one is meant.
macro_rules! apply {
    ($f:expr, $parent:expr $(,)?) => {{
        fn through<A, R>(f: &impl Fn(A) -> R, a: A) -> R {
            f(a)
        }
        through($f, $parent)
    }};
    ($f:expr, $parent:expr, $b:expr $(,)?) => {{
        fn through<A, B, R>(f: &impl Fn(A, B) -> R, a: A, b: B) -> R {
            f(a, b)
        }
        through($f, $parent, $b)
    }};
    ($f:expr, $parent:expr, $b:expr, $c:expr $(,)?) => {{
        fn through<A, B, C, R>(f: &impl Fn(A, B, C) -> R, a: A, b: B, c: C) -> R {
            f(a, b, c)
        }
        through($f, $parent, $b, $c)
    }};
    ($f:expr, $parent:expr, $b:expr, $c:expr, $d:expr $(,)?) => {{
        fn through<A, B, C, D, R>(f: &impl Fn(A, B, C, D) -> R, a: A, b: B, c: C, d: D) -> R {
            f(a, b, c, d)
        }
        through($f, $parent, $b, $c, $d)
    }};
    ($f:expr, $parent:expr, $b:expr, $c:expr, $d:expr, $e:expr $(,)?) => {{
        fn through<A, B, C, D, E, R>(f: &impl Fn(A, B, C, D, E) -> R, a: A, b: B, c: C, d: D, e: E) -> R {
            f(a, b, c, d, e)
        }
        through($f, $parent, $b, $c, $d, $e)
    }};
}

shapes! { () (X1) (X1, X2) (X1, X2, X3) (X1, X2, X3, X4) }
