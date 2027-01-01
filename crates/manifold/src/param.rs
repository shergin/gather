//! Typed parameters: what a resolver takes besides its parent, found by type.
//!
//! | A parameter of type | Is |
//! |---|---|
//! | `&T`, `T: Resource` | the request's context value of type `T` |
//! | `Args<A>` | the field's arguments |
//! | `Lookup<L>` | the request's handle to loader `L`, a small value |
//! | `FieldCx` | what the engine tells a kernel about its field, through which all of the above can be read |
//!
//! A resolver takes up to four of them after its parent, in any order.
//!
//! `Args` and `Lookup` have a lifetime. A plain `fn` and a closure may leave it out; an
//! `async fn` has to write it, as Rust requires there: `Args<'_, Size>`, `Lookup<'_, ById>`.
//!
//! Each parameter type works in two phases. `describe` runs when a plan is built and records
//! what the resolver needs, so that a missing context value or loader is reported when a
//! request starts, and arguments of the wrong type when the plan is built, never from
//! inside a resolver. `fetch` runs per call.
//!
//! The second half of this module is the function shapes: the helper traits that say "a
//! function of a borrowed parent and such parameters, whose result, or whose `Send` future,
//! may borrow from any of them".

use std::any::Any;
use std::future::Future;

use manifold_engine::{FieldCx, Manifest};

use crate::load::{Loader, Lookup};

/// A context value that a resolver may take by reference: `cdn: &Cdn`.
///
/// A type opts in, so that `&T` as a parameter cannot be mistaken for anything else.
///
/// What a resolver returns may be borrowed from a context value, where the data of a schema
/// lives if it is not in the objects. The method then names the lifetime that the two
/// share, as Rust has it for a result that is not borrowed from `self`:
///
/// ```
/// use manifold::{Context, Object, Request, Resource, Schema, resolvers};
///
/// struct Shelf { titles: Vec<String> }
///
/// impl Resource for Shelf {}
///
/// #[derive(Object)]
/// struct Query;
///
/// #[resolvers]
/// impl Query {
///     fn titles<'a>(&self, first: i32, shelf: &'a Shelf) -> Vec<&'a str> {
///         shelf.titles.iter().take(first.max(0) as usize).map(String::as_str).collect()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let service = b.build()?.serve().query(Query).build()?;
///
/// let context = Context::new().with(Shelf { titles: vec!["Notes".into(), "Letters".into()] });
/// assert!(service.lacking(&Context::new()).iter().any(|lacking| lacking.contains("Shelf")));
/// assert!(service.lacking(&context).is_empty());
///
/// let reply = pollster(service.execute("{ titles(first: 1) }", None, None, Request::new(&context)));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"titles":["Notes"]}}"#);
/// # Ok(())
/// # }
/// #
/// # fn pollster<F: std::future::Future>(future: F) -> F::Output {
/// #     let mut future = std::pin::pin!(future);
/// #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
/// #     loop {
/// #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
/// #             return value;
/// #         }
/// #     }
/// # }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a context value",
    label = "a parameter `&{Self}` is looked up among the request's context values",
    note = "implement `Resource` for `{Self}` if it is one",
    note = "if it is an argument, an input object say, take it by value: `{Self}` and not `&{Self}`",
    note = "if it is all of the field's arguments, take it as `Args<{Self}>`"
)]
pub trait Resource: Any + Send + Sync {}

/// A context value that is shared is one where it is kept in an `Arc`: a store that the
/// request's loaders hold too is given to the context as it is, and taken as `&Arc<Store>`.
impl<T: Resource> Resource for std::sync::Arc<T> {}

/// The field's arguments, as a resolver takes them: `Args(size): Args<Size>`.
///
/// Arguments are one struct per field, so that two arguments of the same type cannot be
/// swapped. The wrapper tells them from a context value.
///
/// A plan gives a field its arguments in one of two ways, and the resolver cannot tell
/// which. `.args(value)` gives the same arguments to every request. `.args_from(recipe)`
/// gives a [`Recipe`](crate::Recipe): plain data kept with the plan, from which the arguments
/// are made for each request, once, when the field is first resolved. What the recipe
/// reads of a request, its variables above all, it finds in the context. A recipe that
/// cannot make them for a request says why, and the field fails with that: the resolver is
/// not called.
///
/// ```
/// use futures::executor::block_on;
/// use manifold::{Args, Context, Failure, Manifest, Operation, Recipe, Request, Ty};
///
/// struct Shop { prices: Vec<i64> }
/// struct First(usize);
///
/// /// The request's variables, as some layer above made them.
/// struct Variables { first: usize }
///
/// /// The plan's side of `prices(first: $first)`: where the argument comes from.
/// struct FirstFromVariable;
///
/// impl Recipe for FirstFromVariable {
///     type Args = First;
///
///     fn describe(&self, manifest: &mut Manifest) {
///         manifest.context::<Variables>();
///     }
///
///     fn make(&self, context: &Context) -> Result<First, Failure> {
///         Ok(First(context.get::<Variables>().expect("checked before the request ran").first))
///     }
/// }
///
/// fn prices(shop: &Shop, Args(First(first)): Args<First>) -> Vec<i64> {
///     shop.prices.iter().take(*first).copied().collect()
/// }
///
/// let mut b = Operation::builder();
/// let shop = b.position::<Shop>();
/// b.field(shop, "prices", Ty::INT.list(), prices).args_from(FirstFromVariable);
/// let operation = b.build();
///
/// let root = Shop { prices: vec![3, 5, 8] };
/// for (first, expected) in [(1, "[3]"), (2, "[3,5]")] {
///     let context = Context::new().with(Variables { first });
///     let response = block_on(operation.execute(shop, &root, Request::new(&context)));
///     assert_eq!(response.data, format!(r#"{{"prices":{expected}}}"#).into_bytes());
/// }
/// ```
pub struct Args<'a, A>(pub &'a A);

/// Something a resolver may take as a parameter, found by its type.
///
/// The type implementing this is the parameter as it is written, at any lifetime; `Item` is
/// the same type at the lifetime of one call.
pub trait Param {
    type Item<'a>;

    /// Records, when a plan is built, what the parameter needs.
    fn describe(manifest: &mut Manifest);

    /// The parameter's value for one call.
    fn fetch<'a>(cx: FieldCx<'a>) -> Self::Item<'a>;
}

impl Param for FieldCx<'_> {
    type Item<'a> = FieldCx<'a>;

    fn describe(_: &mut Manifest) {}

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> FieldCx<'a> {
        cx
    }
}

impl<T: Resource> Param for &T {
    type Item<'a> = &'a T;

    fn describe(manifest: &mut Manifest) {
        manifest.context::<T>();
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> &'a T {
        cx.context::<T>()
    }
}

impl<A: Any> Param for Args<'_, A> {
    type Item<'a> = Args<'a, A>;

    fn describe(manifest: &mut Manifest) {
        manifest.args::<A>();
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> Args<'a, A> {
        Args(cx.args::<A>())
    }
}

impl<L: Loader> Param for Lookup<'_, L> {
    type Item<'a> = Lookup<'a, L>;

    fn describe(manifest: &mut Manifest) {
        manifest.context_as::<L>("loader");
    }

    #[inline]
    fn fetch<'a>(cx: FieldCx<'a>) -> Lookup<'a, L> {
        Lookup::of(cx)
    }
}

/// The parameters of a resolver, as a tuple of [`Param`]s.
pub trait ParamList {
    fn describe(manifest: &mut Manifest);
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
            fn describe(manifest: &mut Manifest) {
                let _ = &manifest;
                $($X::describe(manifest);)*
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
