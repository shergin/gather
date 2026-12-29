//! Resolvers as they are written.
//!
//! A resolver is handed over as it is, and its form is read from its signature. Three
//! things are read, and they combine freely:
//!
//! * **Its first parameter and whether it is `async` say when it runs.**
//!
//!   | Written as | Runs |
//!   |---|---|
//!   | `fn(&P, ..)` | pure: the writer calls it for each object |
//!   | `async fn(&P, ..)` | effect: one future per object of a frame |
//!   | `async fn(Vec<&P>, ..)` | effect: one call per frame, with every parent |
//!   | `fn(&P, ..) -> Load<L>` | effect: a load written as data |
//!
//!   After the parent a resolver takes up to four more parameters, each found by its type
//!   ([`crate::param`]).
//!
//! * **The field's declared kind says what it yields**, and with that what it may return for
//!   one object:
//!
//!   | Declared as | May return |
//!   |---|---|
//!   | a leaf | `T: Output` |
//!   | an object | `&C`, `Option<&C>`, `C`, `Option<C>` |
//!   | a list of objects | `&[C]`, `&Vec<C>`, `Option` of either, `Vec<C>`, `Option<Vec<C>>`; `Vec<&C>` and `Vec<Option<&C>>` for objects that do not lie together, or with null items |
//!   | a whole subtree as JSON text (a leaf, to the engine) | [`Json`](crate::Json) |
//!
//!   A field of an abstract type takes the same forms. Its objects are of several object
//!   types that share one Rust type, and each says which it is ([`Typed`]).
//!
//!   A resolver called once per frame returns a `Vec` of these, one per parent and in order.
//!
//! * **`Result` says it can fail.** For a leaf, `Output` covers it. For objects, the field
//!   becomes `null` for that object, with an error at its path. Around a batch's `Vec`, the
//!   error fails every row of the frame.
//!
//! A value that is an `EffectKernel` or a `PureKernel`, written by hand, is taken as it is,
//! whatever the field is declared as.
//!
//! `fn` items and methods are accepted as they are. So are closures and `async` closures,
//! with two limits that come from how Rust infers a closure's signature when it is not
//! passed to a plain `Fn` bound: the parameters must be annotated, and a closure that returns
//! a borrow of its argument has to go through [`by_ref`]. `by_ref` is for a synchronous
//! closure of the parent alone that returns `&T`.
//!
//! A closure of another borrowing shape gets its signature the same way, from an identity
//! function that states it. This matters for a closure that captures, which cannot be
//! written as a `fn`:
//!
//! ```
//! # struct Row { name: Option<String> }
//! fn finds<F: for<'a> Fn(&'a Row) -> Option<&'a String>>(f: F) -> F { f }
//!
//! let field = "name".to_owned();
//! let resolver = finds(move |row: &Row| if field == "name" { row.name.as_ref() } else { None });
//! # let _ = resolver;
//! ```
//!
//! An `async` closure that captures does not work: Rust gives it no `Fn` implementation.
//! Write a plain closure that returns an `async move` block which owns what it needs, or a
//! boxed future when the block has to borrow the parent.
//!
//! # What does not fit does not compile
//!
//! A closure that returns a borrow of its argument, as it is:
//!
//! ```compile_fail
//! # use gather::{Builder, Ty};
//! # struct User { name: String }
//! # let mut b = Builder::new();
//! # let user = b.position::<User>();
//! b.field(user, "name", Ty::STRING, |u: &User| &u.name);
//! ```
//!
//! A resolver for rows of another type:
//!
//! ```compile_fail,E0277
//! # use gather::{Builder, Ty};
//! # struct User { id: i64 }
//! # struct Post { id: i64 }
//! # let mut b = Builder::new();
//! # let post = b.position::<Post>();
//! b.field(post, "id", Ty::INT, |u: &User| u.id);
//! ```
//!
//! Objects where the field declares a leaf, objects of another type than the position they
//! are sent to, or a list where the field declares one object:
//!
//! ```compile_fail,E0277
//! # use gather::{Builder, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Builder::new();
//! # let user = b.position::<User>();
//! b.field(user, "posts", Ty::INT, User::posts);
//! ```
//!
//! ```compile_fail,E0277
//! # use gather::{Builder, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Builder::new();
//! # let user = b.position::<User>();
//! b.field(user, "posts", user.list(), User::posts);
//! ```
//!
//! ```compile_fail,E0277
//! # use gather::{Builder, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Builder::new();
//! # let (user, post) = (b.position::<User>(), b.position::<Post>());
//! b.field(user, "posts", post.object(), User::posts);
//! ```
//!
//! A batch that takes its parents as a slice. It takes them as a `Vec`, which is its to keep
//! while it runs:
//!
//! ```compile_fail,E0277
//! # use gather::{Builder, Ty};
//! # struct User { id: i64 }
//! async fn ids(users: &[&User]) -> Vec<i64> { users.iter().map(|u| u.id).collect() }
//! # let mut b = Builder::new();
//! # let user = b.position::<User>();
//! b.field(user, "id", Ty::INT, ids);
//! ```

use std::fmt::Display;
use std::marker::PhantomData;

use gather_engine::{AnyRow, EffectKernel, FieldCx, Flow, Frame, Kernel, Needs, ObjectId, PureKernel, Row, RowType, Yield};

use crate::load::{Load, LoadField, Loader};
use crate::output::Output;
use crate::param::{AsyncCall, BatchCall, Call, ParamList};

// ---------------------------------------------------------------------------------------
// Kinds of field.
// ---------------------------------------------------------------------------------------

/// The kind of a field declared with a leaf type.
pub struct Leaf;

/// The kind of a field declared to yield one object whose row is `C`.
pub struct Object<C>(PhantomData<fn() -> C>);

/// The kind of a field declared to yield a list of objects whose rows are `C`.
pub struct ListOf<C>(PhantomData<fn() -> C>);

/// The kind of a field of an abstract type that yields one object: any of several object
/// types, all with rows of the Rust type `C`, each object naming its own ([`Typed`]).
pub struct OneOf<C>(PhantomData<fn() -> C>);

/// The kind of a field of an abstract type that yields a list of objects.
pub struct ListOfAny<C>(PhantomData<fn() -> C>);

/// A row that knows which object type it is. This is what a field of an abstract type
/// yields: an interface or a union whose object types share one Rust type, as the objects of
/// a schema built at run time do.
pub trait Typed: AnyRow {
    fn object(&self) -> ObjectId;
}

/// A kind of field: [`Leaf`], [`Object`], [`ListOf`], [`OneOf`] or [`ListOfAny`].
pub trait Kind {
    /// The row type of the field's objects, if it yields objects.
    fn child() -> Option<RowType>;
}

impl Kind for Leaf {
    fn child() -> Option<RowType> {
        None
    }
}

impl<C: 'static> Kind for Object<C> {
    fn child() -> Option<RowType> {
        Some(RowType::of::<C>())
    }
}

impl<C: 'static> Kind for ListOf<C> {
    fn child() -> Option<RowType> {
        Some(RowType::of::<C>())
    }
}

impl<C: 'static> Kind for OneOf<C> {
    fn child() -> Option<RowType> {
        Some(RowType::of::<C>())
    }
}

impl<C: 'static> Kind for ListOfAny<C> {
    fn child() -> Option<RowType> {
        Some(RowType::of::<C>())
    }
}

/// A kind of field that yields objects: every kind but [`Leaf`].
pub trait Objects: Kind {}

impl<C: 'static> Objects for Object<C> {}

impl<C: 'static> Objects for ListOf<C> {}

impl<C: 'static> Objects for OneOf<C> {}

impl<C: 'static> Objects for ListOfAny<C> {}

// ---------------------------------------------------------------------------------------
// What a resolver may return.
// ---------------------------------------------------------------------------------------

/// How a result is read. Like a resolver's [`form`], never written out and always inferred:
/// the markers only keep the implementations below apart.
pub mod how {
    use std::marker::PhantomData;

    /// The value itself.
    pub struct Plain;
    /// Objects by reference.
    pub struct Lent;
    /// `Result<T, E>`: `T` read as `How`, or an error at the field.
    pub struct Tried<How = Plain>(PhantomData<fn() -> How>);
    /// `Vec<R>`: one result per parent, each read as `How`.
    pub struct Rows<How = Plain>(PhantomData<fn() -> How>);
}

/// What a resolver may return for one object, for a field of kind `K`.
///
/// * A leaf: any [`Output`], which covers `Option` and `Result` by itself.
/// * An object: `&C` or `Option<&C>`; or `C` or `Option<C>`, by value.
/// * A list of objects: `&[C]`, `&Vec<C>` or `Option<&[C]>`; or `Vec<C>` or
///   `Option<Vec<C>>`, by value.
/// * `Result` of any of the object forms: an error fails the field for that object.
///
/// The same result serves a pure resolver and an effect. Where it ends up, in the response
/// or in a frame, is the engine's business.
pub trait Yielded<K, How = how::Plain>: Sized {
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a;
}

impl<T: Output> Yielded<Leaf> for T {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.leaf(|sink| self.emit(sink))
    }
}

impl<C: AnyRow> Yielded<Object<C>, how::Lent> for &C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(self)
    }
}

impl<C: AnyRow> Yielded<Object<C>, how::Lent> for Option<&C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(child) => out.one(child),
            None => out.null(),
        }
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for &[C] {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.many(self)
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for &Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.many(self)
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for Option<&[C]> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.many(children),
            None => out.null(),
        }
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for Option<&Vec<C>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.many(children),
            None => out.null(),
        }
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for Vec<&C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.each(self.into_iter().map(Some))
    }
}

impl<C: AnyRow> Yielded<ListOf<C>, how::Lent> for Vec<Option<&C>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.each(self.into_iter())
    }
}

impl<C: AnyRow> Yielded<Object<C>> for C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.own(self)
    }
}

impl<C: AnyRow> Yielded<Object<C>> for Option<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(child) => out.own(child),
            None => out.null(),
        }
    }
}

impl<C: AnyRow> Yielded<ListOf<C>> for Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.own_many(self)
    }
}

impl<C: AnyRow> Yielded<ListOf<C>> for Option<Vec<C>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.own_many(children),
            None => out.null(),
        }
    }
}

// Fields of an abstract type: the same forms, with each object naming its object type.

impl<C: Typed> Yielded<OneOf<C>, how::Lent> for &C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one_of(self.object(), self)
    }
}

impl<C: Typed> Yielded<OneOf<C>, how::Lent> for Option<&C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(child) => out.one_of(child.object(), child),
            None => out.null(),
        }
    }
}

impl<C: Typed> Yielded<OneOf<C>> for C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.own_of(self.object(), self)
    }
}

impl<C: Typed> Yielded<OneOf<C>> for Option<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(child) => out.own_of(child.object(), child),
            None => out.null(),
        }
    }
}

impl<C: Typed> Yielded<ListOfAny<C>, how::Lent> for &[C] {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.many_of(self, C::object)
    }
}

impl<C: Typed> Yielded<ListOfAny<C>, how::Lent> for &Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.many_of(self, C::object)
    }
}

impl<C: Typed> Yielded<ListOfAny<C>, how::Lent> for Option<&[C]> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.many_of(children, C::object),
            None => out.null(),
        }
    }
}

impl<C: Typed> Yielded<ListOfAny<C>, how::Lent> for Option<&Vec<C>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.many_of(children, C::object),
            None => out.null(),
        }
    }
}

impl<C: Typed> Yielded<ListOfAny<C>> for Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.own_many_of(self, C::object)
    }
}

impl<C: Typed> Yielded<ListOfAny<C>> for Option<Vec<C>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(children) => out.own_many_of(children, C::object),
            None => out.null(),
        }
    }
}

impl<K: Objects, How, T: Yielded<K, How>, E: Display> Yielded<K, how::Tried<How>> for Result<T, E> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Ok(value) => value.yielded(out),
            Err(error) => out.fail(error),
        }
    }
}

/// What a batch resolver may return for the parents it was given: one result per parent, in
/// order, or one error that fails every row.
pub trait Batched<K, How>: Sized {
    fn report_all<'s>(self, frame: &mut Frame<'_, 's>)
    where
        Self: 's;
}

impl<K, How, R: Yielded<K, How>> Batched<K, how::Rows<How>> for Vec<R> {
    fn report_all<'s>(self, frame: &mut Frame<'_, 's>)
    where
        Self: 's,
    {
        assert_eq!(self.len(), frame.len(), "a batch resolver must return one result per parent");
        for (row, result) in self.into_iter().enumerate() {
            // Whatever goes wrong is stored with the row, and raised when it is written.
            let _ = result.yielded(frame.yield_at(row));
        }
    }
}

impl<K, How, R: Yielded<K, How>, E: Display> Batched<K, how::Tried<how::Rows<How>>> for Result<Vec<R>, E> {
    fn report_all<'s>(self, frame: &mut Frame<'_, 's>)
    where
        Self: 's,
    {
        match self {
            Ok(results) => results.report_all(frame),
            Err(error) => {
                let message = error.to_string();
                for row in 0..frame.len() {
                    frame.fail(row, &message);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Resolvers.
// ---------------------------------------------------------------------------------------

/// Something that resolves a field of `P` declared as `Kind`.
///
/// `Form` names the shape of the resolver. It exists so that the shapes can each have their
/// own implementation for every function type, and it is always inferred: exactly one shape
/// fits a given signature.
///
/// A function that takes any resolver of one field names the trait and leaves the form
/// open: `fn with_posts<Form>(posts: impl Resolver<User, ListOf<Post>, Form>)`.
#[diagnostic::on_unimplemented(
    message = "this does not resolve a field of `{P}` declared as `{Kind}`",
    label = "not a resolver for this field",
    note = "a leaf takes `fn(&{P}) -> T` or `async fn(&{P}) -> T` with `T: Output`",
    note = "an object takes a function of `&{P}` that returns `&C`, `Option<&C>`, `C` or `Option<C>`; a list takes one that returns `&[C]` or `Vec<C>` likewise; `Result` of these is accepted; a batch `async fn(Vec<&{P}>)` returns a `Vec` of them",
    note = "an `async` resolver's future must be `Send`; a resolver takes at most four parameters after its parent; a batch takes its parents as `Vec<&{P}>`",
    note = "a closure needs its parameter types written out, and `by_ref(..)` if it returns a borrow of its argument; the module `resolve` lists every form"
)]
pub trait Resolver<P, Kind, Form> {
    /// Lowers the resolver to a kernel.
    fn kernel(self) -> Kernel;
}

/// The shapes of a resolver. Never written out: see [`Resolver`]. A shape's parameters say
/// how its result is read ([`how`]) and which typed parameters it takes ([`crate::param`]).
pub mod form {
    use std::marker::PhantomData;

    /// `fn(&P, ..) -> R`.
    pub struct Pure<How, Params>(PhantomData<fn() -> (How, Params)>);
    /// `async fn(&P, ..) -> R`.
    pub struct Each<How, Params>(PhantomData<fn() -> (How, Params)>);
    /// `async fn(Vec<&P>, ..) -> R`.
    pub struct Batch<How, Params>(PhantomData<fn() -> (How, Params)>);
    /// `fn(&P, ..) -> Load<L>`.
    pub struct Loaded<L, Params>(PhantomData<fn() -> (L, Params)>);
    /// An [`EffectKernel`](gather_engine::EffectKernel) written by hand.
    pub struct Effect;
    /// A [`PureKernel`](gather_engine::PureKernel) written by hand.
    pub struct Written;
    /// A [`Kernel`](gather_engine::Kernel): a resolver lowered already.
    pub struct Lowered;
}

/// What a shim is for, in its type: a function of `&P` read as `T`.
pub(crate) type Sig<P, T> = PhantomData<fn(&P) -> T>;

struct Pure<P, K, How, Params, F>(F, Sig<P, (K, How, Params)>);

/// A pure field: a function of the parent and typed parameters. Its result may borrow from
/// any of them.
impl<P, K, How, Params, F> PureKernel for Pure<P, K, How, Params, F>
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params> + 'static,
    for<'a> <F as Call<'a, P, Params>>::Out: Yielded<K, How>,
{
    fn row_type(&self) -> RowType {
        RowType::of::<P>()
    }

    fn child_type(&self) -> Option<RowType> {
        K::child()
    }

    fn describe(&self, needs: &mut Needs) {
        Params::describe(needs);
    }

    #[inline]
    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.0.call(row.get::<P>(), cx).yielded(out)
    }
}

impl<P, K, How, Params, F> Resolver<P, K, form::Pure<How, Params>> for F
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params> + 'static,
    for<'a> <F as Call<'a, P, Params>>::Out: Yielded<K, How>,
{
    fn kernel(self) -> Kernel {
        Kernel::Pure(Box::new(Pure::<P, K, How, Params, F>(self, PhantomData)))
    }
}

struct Each<P, K, How, Params, F>(F, Sig<P, (K, How, Params)>);

/// An `async fn(&Parent, ..)` resolver, called once per row. A row is reported when its own
/// future completes.
impl<P, K, How, Params, F> EffectKernel for Each<P, K, How, Params, F>
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> AsyncCall<'a, P, Params> + 'static,
    for<'a> <F as AsyncCall<'a, P, Params>>::Out: Yielded<K, How>,
{
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<P>())
    }

    fn child(&self) -> Option<RowType> {
        K::child()
    }

    fn describe(&self, needs: &mut Needs) {
        Params::describe(needs);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        frame.each(
            |row| self.0.call(row.get::<P>(), cx),
            |frame, row, value| {
                // Whatever goes wrong is stored with the row, and raised when it is written.
                let _ = value.yielded(frame.yield_at(row));
            },
        );
    }
}

impl<P, K, How, Params, F> Resolver<P, K, form::Each<How, Params>> for F
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> AsyncCall<'a, P, Params> + 'static,
    for<'a> <F as AsyncCall<'a, P, Params>>::Out: Yielded<K, How>,
{
    fn kernel(self) -> Kernel {
        Kernel::Effect(Box::new(Each::<P, K, How, Params, F>(self, PhantomData)))
    }
}

struct Batch<P, K, How, Params, F>(F, Sig<P, (K, How, Params)>);

/// An `async fn(Vec<&Parent>, ..)` resolver: all parents in, aligned results out, one call
/// and one future per frame.
impl<P, K, How, Params, F> EffectKernel for Batch<P, K, How, Params, F>
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> BatchCall<'a, P, Params> + 'static,
    for<'a> <F as BatchCall<'a, P, Params>>::Out: Batched<K, How>,
{
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<P>())
    }

    fn child(&self) -> Option<RowType> {
        K::child()
    }

    fn describe(&self, needs: &mut Needs) {
        Params::describe(needs);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let parents = (0..frame.len()).map(|row| frame.get::<P>(row)).collect();
        frame.once(self.0.call(parents, cx), |frame, results| results.report_all(frame));
    }
}

impl<P, K, How, Params, F> Resolver<P, K, form::Batch<How, Params>> for F
where
    P: 'static,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> BatchCall<'a, P, Params> + 'static,
    for<'a> <F as BatchCall<'a, P, Params>>::Out: Batched<K, How>,
{
    fn kernel(self) -> Kernel {
        Kernel::Effect(Box::new(Batch::<P, K, How, Params, F>(self, PhantomData)))
    }
}

/// A load written as data: a function of the parent and typed parameters, usually
/// `Loads<L>`, that returns `Load<L>`. The field's objects are the loader's values.
impl<P, C, L, Params, F> Resolver<P, Object<C>, form::Loaded<L, Params>> for F
where
    P: 'static,
    L: Loader<Value = C>,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params, Out = Load<L>> + 'static,
{
    fn kernel(self) -> Kernel {
        Kernel::Effect(Box::new(LoadField::<P, L, Params, F>::new(self, None)))
    }
}

/// A load written as data at a field of an abstract type: each loaded object says which
/// object type it is, and goes to the position for it.
impl<P, C, L, Params, F> Resolver<P, OneOf<C>, form::Loaded<L, Params>> for F
where
    P: 'static,
    C: Typed,
    L: Loader<Value = C>,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params, Out = Load<L>> + 'static,
{
    fn kernel(self) -> Kernel {
        Kernel::Effect(Box::new(LoadField::<P, L, Params, F>::new(self, Some(C::object))))
    }
}

/// A resolver that was lowered already is taken as it is, whatever the field is declared
/// as: for code that lowers resolvers in one place and declares fields in another, as code
/// that builds a schema from data does.
impl<P, K> Resolver<P, K, form::Lowered> for Kernel {
    fn kernel(self) -> Kernel {
        self
    }
}

/// A kernel written by hand is taken at its word, whatever the field is declared as. Its row
/// types are checked when the plan is built.
impl<P, K, T: EffectKernel + 'static> Resolver<P, K, form::Effect> for T {
    fn kernel(self) -> Kernel {
        Kernel::Effect(Box::new(self))
    }
}

impl<P, K, T: PureKernel + 'static> Resolver<P, K, form::Written> for T {
    fn kernel(self) -> Kernel {
        Kernel::Pure(Box::new(self))
    }
}

/// Gives a closure that returns a borrow of its argument the signature Rust does not infer
/// for it: `by_ref(|u: &User| &u.name)`. A `fn` item or a method needs no such help. It is
/// for a closure of the parent alone: one that also takes parameters and returns a borrow
/// is written as a `fn`.
pub fn by_ref<P, T: ?Sized>(f: impl for<'a> Fn(&'a P) -> &'a T + Send + Sync + 'static) -> impl for<'a> Fn(&'a P) -> &'a T + Send + Sync + 'static {
    f
}
