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
//!   | `fn(&P, ..) -> Load<L>` | effect: a load written as data, which yields what `&L::Value` does |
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
//!   | an object | `&C`, or `C` by value |
//!   | a list of objects that lie together | `&[C]`, `&Vec<C>`, or `Vec<C>` by value |
//!   | a list, item by item | a `Vec` whose items are `&C`, `Option` or `Result` of an item, or lists again: `Vec<&C>`, `Vec<Option<&C>>`, `Vec<Result<&C, E>>`, `Vec<Vec<C>>`, `Vec<&[C]>` |
//!   | any of the object forms, where there may be none | `Option` of it |
//!   | a whole subtree as JSON text (a leaf, to the engine) | [`Json`](crate::Json) |
//!
//!   A list of lists is declared as one and returned as one, to any depth. A field of an
//!   abstract type takes the same forms. Its objects are of several object types that share
//!   one Rust type, and each says which it is ([`Typed`]).
//!
//!   A resolver called once per frame returns a `Vec` of these, one per parent and in order.
//!   A `Vec` of another length is the resolver's mistake, and fails the field for every parent.
//!
//! * **`Result` says it can fail.** For a leaf, `Output` covers it. For objects, the field
//!   becomes `null` for that object, with an error at its path; for an item of a list, the
//!   item does. Around a batch's `Vec`, the error fails every row of the frame.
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
//! # use manifold::{Operation, Ty};
//! # struct User { name: String }
//! # let mut b = Operation::builder();
//! # let user = b.position::<User>();
//! b.field(user, "name", Ty::STRING, |u: &User| &u.name);
//! ```
//!
//! A resolver for rows of another type:
//!
//! ```compile_fail,E0277
//! # use manifold::{Operation, Ty};
//! # struct User { id: i64 }
//! # struct Post { id: i64 }
//! # let mut b = Operation::builder();
//! # let post = b.position::<Post>();
//! b.field(post, "id", Ty::INT, |u: &User| u.id);
//! ```
//!
//! Objects where the field declares a leaf, objects of another type than the position they
//! are sent to, or a list where the field declares one object:
//!
//! ```compile_fail,E0277
//! # use manifold::{Operation, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Operation::builder();
//! # let user = b.position::<User>();
//! b.field(user, "posts", Ty::INT, User::posts);
//! ```
//!
//! ```compile_fail,E0277
//! # use manifold::{Operation, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Operation::builder();
//! # let user = b.position::<User>();
//! b.field(user, "posts", user.list(), User::posts);
//! ```
//!
//! ```compile_fail,E0277
//! # use manifold::{Operation, Ty};
//! # struct User { posts: Vec<Post> }
//! # struct Post { id: i64 }
//! # impl User { fn posts(&self) -> &[Post] { &self.posts } }
//! # let mut b = Operation::builder();
//! # let (user, post) = (b.position::<User>(), b.position::<Post>());
//! b.field(user, "posts", post.object(), User::posts);
//! ```
//!
//! A batch that takes its parents as a slice. It takes them as a `Vec`, which is its to keep
//! while it runs:
//!
//! ```compile_fail,E0277
//! # use manifold::{Operation, Ty};
//! # struct User { id: i64 }
//! async fn ids(users: &[&User]) -> Vec<i64> { users.iter().map(|u| u.id).collect() }
//! # let mut b = Operation::builder();
//! # let user = b.position::<User>();
//! b.field(user, "id", Ty::INT, ids);
//! ```

use std::marker::PhantomData;
use std::sync::Arc;

use manifold_engine::{self as engine, AnyRow, EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, Kernel, Manifest, ObjectId, PureKernel, Row, RowType, Yield};

use crate::load::{Find, Load, LoadField, Loader};
use crate::output::Output;
use crate::param::{AsyncCall, BatchCall, Call, ParamList};
use crate::schema::{InterfaceType, ObjectType, UnionType};

// ---------------------------------------------------------------------------------------
// Kinds of field.
// ---------------------------------------------------------------------------------------

/// The kind of a field declared with a leaf type.
pub struct Leaf;

/// The kind of a field declared to yield one object whose row is `C`.
pub struct Object<C>(PhantomData<fn() -> C>);

/// The kind of a field of an abstract type that yields one object: any of several object
/// types, all with rows of the Rust type `C`, each object naming its own ([`Typed`]).
pub struct OneOf<C>(PhantomData<fn() -> C>);

/// The kind of a field of an abstract type that yields one object of any of several object
/// types, each with rows of a Rust type of its own: an interface or a union whose object
/// types are different structs.
///
/// A resolver returns a row of any of them, and the engine finds the object type whose rows
/// are of that Rust type: `&User`, or a `User` by value, for a type that says what it is the
/// rows of ([`ObjectType`]). A row of a type that does not say so is made the engine's
/// [`Object`](manifold_engine::Object), `Object::from(&row)`, and so is each row of a list of
/// several types: `vec![Object::from(&user), Object::from(&post)]`. Where two of the field's
/// object types have rows of one Rust type, the type cannot say which, and the object does:
/// `Object::from(&row).of(object_type)`.
///
/// A Rust enum whose values hold the rows is the union or the interface itself
/// ([`UnionType`], [`InterfaceType`]), and a resolver returns it as it would a row: by value
/// or by reference, alone or in a list.
///
/// A container is read through here as at any field of objects: an `Option`, a `Box` or an
/// `Arc` of a row is the row. So a row that is itself one of those, for an object type
/// whose rows are `Arc<Cat>`, say, is made the engine's object too.
///
/// Nothing ties the rows to the field when it is declared, as [`Object`] and [`OneOf`] do.
/// A row of a type that none of the field's object types has, or an object that names a
/// type the field was not planned for, is found when it arrives, and is an error of the
/// field. (Where the field has one object type only, there is nothing to tell apart, and a
/// row of another type is the mistake it is at any field of objects: a panic.)
pub struct Member;

/// The kind of a field declared to yield a list whose items are of kind `K`: objects, or
/// lists again.
pub struct List<K>(PhantomData<fn() -> K>);

/// A row that knows which object type it is. This is what a field of an abstract type
/// yields: an interface or a union whose object types share one Rust type, as the objects of
/// a schema built at run time do.
pub trait Typed: AnyRow {
    fn object(&self) -> ObjectId;
}

/// A kind of field: [`Leaf`], [`Object`], [`OneOf`] or a [`List`] of one of the last two.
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

impl<C: 'static> Kind for OneOf<C> {
    fn child() -> Option<RowType> {
        Some(RowType::of::<C>())
    }
}

impl Kind for Member {
    fn child() -> Option<RowType> {
        None
    }
}

impl<K: Kind> Kind for List<K> {
    fn child() -> Option<RowType> {
        K::child()
    }
}

/// A kind of field that yields objects: every kind but [`Leaf`].
pub trait Objects: Kind {}

impl<C: 'static> Objects for Object<C> {}

impl<C: 'static> Objects for OneOf<C> {}

impl Objects for Member {}

impl<K: Objects> Objects for List<K> {}

/// A kind of field whose objects a container may hold: an `Option`, a `Box` or an `Arc` of
/// one is the result that the one is, by value and by reference. Every kind that yields
/// objects is such a kind. (When a reference to anything at all was a row of a [`Member`]
/// field, a reference to a container had two readings there, and that kind was left out.)
pub trait RowKind: Objects {}

impl<C: 'static> RowKind for Object<C> {}

impl<C: 'static> RowKind for OneOf<C> {}

impl RowKind for Member {}

impl<K: RowKind> RowKind for List<K> {}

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
    /// A list item by item, each item read as `How`.
    pub struct Each<How>(PhantomData<fn() -> How>);
    /// `Option<T>`: `T` read as `How`, or no value.
    pub struct Maybe<How = Plain>(PhantomData<fn() -> How>);
    /// `Result<T, E>`: `T` read as `How`, or an error at the field.
    pub struct Tried<How = Plain>(PhantomData<fn() -> How>);
    /// A `Box` or an `Arc`: what it points at, read as `How`.
    pub struct Through<How = Plain>(PhantomData<fn() -> How>);
    /// `Vec<R>`: one result per parent, each read as `How`.
    pub struct Rows<How = Plain>(PhantomData<fn() -> How>);
    /// A value of a union as a Rust type: the object that it holds, by value or lent.
    pub struct OfUnion<How = Plain>(PhantomData<fn() -> How>);
    /// A value of an interface as a Rust type: the object that it holds, by value or lent.
    pub struct OfInterface<How = Plain>(PhantomData<fn() -> How>);
}

/// What a resolver may return for one object, for a field of kind `K`.
///
/// * A leaf: any [`Output`], which covers `Option` and `Result` by itself.
/// * An object: `&C`, or `C` by value.
/// * An object of an abstract type whose object types have rows of their own ([`Member`]):
///   a row of any of them, by reference or by value, the engine's
///   [`Object`](manifold_engine::Object), or a value of a Rust enum that is the union or the
///   interface ([`UnionType`], [`InterfaceType`]); for a list, a `Vec` of those, or rows of
///   one type together.
/// * A list of objects that lie together: `&[C]`, `&Vec<C>`, or `Vec<C>` by value.
/// * A list item by item: a `Vec` whose items are `&C`, `Option` or `Result` of an item, or
///   lists again: `Vec<&C>`, `Vec<Option<&C>>`, `Vec<Result<&C, E>>`, `Vec<Vec<C>>`,
///   `Vec<&[C]>`.
/// * `Option` of any of the object forms: `None` is no value.
/// * `Result` of any of them: an error fails the value.
/// * A `Box` or an `Arc` of an object or of a list, by value, alone or as the items of a
///   `Vec`.
/// * What a struct keeps of all this, by reference: a reference to an `Option`, a `Box` or
///   an `Arc` is what a reference to its content is, and a list of those is read item by
///   item, as a slice, a `Vec`, or a `Vec` of references to them. So `&Option<C>`,
///   `&Box<C>`, `&Vec<Option<C>>`, `&[Arc<C>]`, `Vec<&Arc<C>>` and `&Vec<Vec<C>>` are results
///   as they are. (Not a reference to a reference: `&&C`, `&Option<&C>`, `&Vec<&C>`.)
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

// One object.

impl<C: AnyRow> Yielded<Object<C>, how::Lent> for &C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(self)
    }
}

impl<C: AnyRow> Yielded<Object<C>> for C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.keep(self, |kept, out| out.one(kept))
    }
}

impl<C: Typed> Yielded<OneOf<C>, how::Lent> for &C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(engine::Object::from(self).of(self.object()))
    }
}

impl<C: Typed> Yielded<OneOf<C>> for C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.keep(self, |kept, out| <&C as Yielded<OneOf<C>, how::Lent>>::yielded(kept, out))
    }
}

// One object of an abstract type whose object types have rows of their own: the object's
// Rust type says which it is, or the object does.

impl Yielded<Member, how::Lent> for engine::Object<'_> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(self)
    }
}

impl<C: ObjectType> Yielded<Member, how::Lent> for &C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(self)
    }
}

// By value, for a type that says it is the rows of an object type: a bound that the
// engine's `Object` cannot meet, so that the two forms are told apart.
impl<C: ObjectType> Yielded<Member> for C {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.keep(self, |kept, out| out.one(kept))
    }
}

// A union or an interface as a Rust type: the value holds the object. By value, alone and
// in a list; and by reference, where the row that a value holds is lent with it. (A
// reference to such a type is not also a reference to a row: a row by reference is of a
// type that says it is an object type. Were it of any type, the two readings would both be
// there for every such enum, since the compiler chooses a form without looking at
// lifetimes, and it would ask which is meant.)
macro_rules! member_forms {
    ($kind:ident, $how:ident) => {
        impl<U: $kind> Yielded<Member, how::$how> for U {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                self.yield_object(out)
            }
        }

        impl<U: $kind> Yielded<List<Member>, how::Each<how::$how>> for Vec<U> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.into_iter().try_for_each(|object| object.yield_object(items.item())))
            }
        }

        impl<U: $kind> Yielded<Member, how::$how<how::Lent>> for &U {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                self.lend_object(out)
            }
        }

        impl<U: $kind> Yielded<List<Member>, how::Each<how::$how<how::Lent>>> for &[U] {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.iter().try_for_each(|object| object.lend_object(items.item())))
            }
        }

        impl<U: $kind> Yielded<List<Member>, how::Each<how::$how<how::Lent>>> for &Vec<U> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.iter().try_for_each(|object| object.lend_object(items.item())))
            }
        }

        impl<U: $kind> Yielded<List<Member>, how::Each<how::$how<how::Lent>>> for Vec<&U> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.into_iter().try_for_each(|object| object.lend_object(items.item())))
            }
        }
    };
}
member_forms!(UnionType, OfUnion);
member_forms!(InterfaceType, OfInterface);

// Lists of them: objects of several types one by one, or rows of one type together.

impl Yielded<List<Member>, how::Each<how::Lent>> for Vec<engine::Object<'_>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|object| items.item().one(object)))
    }
}

impl<C: ObjectType> Yielded<List<Member>, how::Lent> for &[C] {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| items.extend(self))
    }
}

impl<C: ObjectType> Yielded<List<Member>, how::Lent> for &Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| items.extend(self))
    }
}

impl<C: ObjectType> Yielded<List<Member>> for Vec<C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        if self.is_empty() {
            return out.list(|_| Ok(()));
        }
        out.keep(self, |kept, out| out.list(|items| items.extend(kept)))
    }
}

impl<C: ObjectType> Yielded<List<Member>, how::Each<how::Lent>> for Vec<&C> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|object| items.item().one(object)))
    }
}

// A list of objects that lie together.

impl<C: AnyRow> Yielded<List<Object<C>>, how::Lent> for &[C] {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| items.extend(self))
    }
}

impl<C: Typed> Yielded<List<OneOf<C>>, how::Lent> for &[C] {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.iter().try_for_each(|child| <&C as Yielded<OneOf<C>, how::Lent>>::yielded(child, items.item())))
    }
}

/// The forms of a list of objects that lie together in a `Vec`, for a kind of object and the
/// rows it takes: by reference, and by value, kept as one.
macro_rules! vec_of_objects {
    ($kind:ident, $rows:ident) => {
        impl<C: $rows> Yielded<List<$kind<C>>, how::Lent> for &Vec<C> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                <&[C] as Yielded<List<$kind<C>>, how::Lent>>::yielded(self, out)
            }
        }

        impl<C: $rows> Yielded<List<$kind<C>>> for Vec<C> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                // An empty list has nothing the engine would have to keep.
                if self.is_empty() {
                    return out.list(|_| Ok(()));
                }
                out.keep(self, |kept, out| <&[C] as Yielded<List<$kind<C>>, how::Lent>>::yielded(kept, out))
            }
        }

        // Objects that do not lie together.
        impl<C: $rows> Yielded<List<$kind<C>>, how::Each<how::Lent>> for Vec<&C> {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.into_iter().try_for_each(|child| <&C as Yielded<$kind<C>, how::Lent>>::yielded(child, items.item())))
            }
        }
    };
}

vec_of_objects!(Object, AnyRow);
vec_of_objects!(OneOf, Typed);

// A list item by item: items that may be absent, items that may fail, and lists as items.

impl<K: Objects, How, T: Yielded<K, How>> Yielded<List<K>, how::Each<how::Maybe<How>>> for Vec<Option<T>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
    }
}

impl<K: Objects, How, T: Yielded<K, How>, E: Into<Failure>> Yielded<List<K>, how::Each<how::Tried<How>>> for Vec<Result<T, E>> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
    }
}

impl<K: Objects, How, T> Yielded<List<List<K>>, how::Each<How>> for Vec<Vec<T>>
where
    Vec<T>: Yielded<List<K>, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
    }
}

impl<'r, K: Objects, How, C> Yielded<List<List<K>>, how::Each<How>> for Vec<&'r [C]>
where
    &'r [C]: Yielded<List<K>, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
    }
}

// What may be absent, and what may fail.

impl<K: Objects, How, T: Yielded<K, How>> Yielded<K, how::Maybe<How>> for Option<T> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(value) => value.yielded(out),
            None => out.null(),
        }
    }
}

impl<K: Objects, How, T: Yielded<K, How>, E: Into<Failure>> Yielded<K, how::Tried<How>> for Result<T, E> {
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

// What a struct keeps, by reference. A reference to a container is read as the container of
// references is: so a field of a struct is lent as it is, whatever it is wrapped in, and so
// is a slice of it, or what a method picks out of it. Each container has forms of its own
// here, and a list one for each thing it holds, because a list of rows is not read item by
// item: its rows lie together, and go to the engine as one.

impl<'r, K: RowKind, How, T> Yielded<K, how::Maybe<How>> for &'r Option<T>
where
    &'r T: Yielded<K, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Some(value) => value.yielded(out),
            None => out.null(),
        }
    }
}

/// The forms of a `Box` and of an `Arc` by reference: what it points at, by reference.
macro_rules! pointer_by_reference {
    ($($pointer:ident),*) => {$(
        impl<'r, K: RowKind, How, T: ?Sized> Yielded<K, how::Through<How>> for &'r $pointer<T>
        where
            &'r T: Yielded<K, How>,
        {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                (&**self).yielded(out)
            }
        }
    )*};
}
pointer_by_reference!(Box, Arc);

/// The forms of a list of containers that is read by reference, item by item: a slice of
/// them, a `Vec` of them, and a `Vec` of references to them. `$how` is how one of them is
/// read by reference.
macro_rules! each_by_reference {
    ($container:ident, $how:ident $(, $unsized:tt $sized:ident)?) => {
        impl<'r, K: RowKind, How, T $(: $unsized $sized)?> Yielded<List<K>, how::Each<how::$how<How>>> for &'r [$container<T>]
        where
            &'r $container<T>: Yielded<K, how::$how<How>>,
        {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.iter().try_for_each(|item| item.yielded(items.item())))
            }
        }

        impl<'r, K: RowKind, How, T $(: $unsized $sized)?> Yielded<List<K>, how::Each<how::$how<How>>> for &'r Vec<$container<T>>
        where
            &'r $container<T>: Yielded<K, how::$how<How>>,
        {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                self.as_slice().yielded(out)
            }
        }

        impl<'r, K: RowKind, How, T $(: $unsized $sized)?> Yielded<List<K>, how::Each<how::$how<How>>> for Vec<&'r $container<T>>
        where
            &'r $container<T>: Yielded<K, how::$how<How>>,
        {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
            }
        }
    };
}
each_by_reference!(Option, Maybe);
each_by_reference!(Box, Through, ?Sized);
each_by_reference!(Arc, Through, ?Sized);

// The same for lists of lists.

impl<'r, K: RowKind, How, T> Yielded<List<List<K>>, how::Each<How>> for &'r [Vec<T>]
where
    &'r Vec<T>: Yielded<List<K>, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.iter().try_for_each(|item| item.yielded(items.item())))
    }
}

impl<'r, K: RowKind, How, T> Yielded<List<List<K>>, how::Each<How>> for &'r Vec<Vec<T>>
where
    &'r Vec<T>: Yielded<List<K>, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        self.as_slice().yielded(out)
    }
}

impl<'r, K: RowKind, How, T> Yielded<List<List<K>>, how::Each<How>> for Vec<&'r Vec<T>>
where
    &'r Vec<T>: Yielded<List<K>, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
    }
}

// By value. A `Box` of one thing is that thing; a `Box` of a slice, and an `Arc` of
// anything, cannot be taken apart: the engine keeps it, and reads through it.

impl<K: RowKind, How, T: Yielded<K, How>> Yielded<K, how::Through<How>> for Box<T> {
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        (*self).yielded(out)
    }
}

impl<K: RowKind, How, T: Send + Sync + 'static> Yielded<K, how::Through<How>> for Box<[T]>
where
    for<'r> &'r [T]: Yielded<K, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.keep(self, |kept, out| (&**kept).yielded(out))
    }
}

impl<K: RowKind, How, T: ?Sized + Send + Sync + 'static> Yielded<K, how::Through<How>> for Arc<T>
where
    for<'r> &'r T: Yielded<K, How>,
{
    #[inline]
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.keep(self, |kept, out| (&**kept).yielded(out))
    }
}

/// A `Vec` of them by value, item by item.
macro_rules! each_pointer {
    ($($pointer:ident),*) => {$(
        impl<K: RowKind, How, T: ?Sized> Yielded<List<K>, how::Each<how::Through<How>>> for Vec<$pointer<T>>
        where
            $pointer<T>: Yielded<K, how::Through<How>>,
        {
            #[inline]
            fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
            where
                Self: 'a,
            {
                out.list(|items| self.into_iter().try_for_each(|item| item.yielded(items.item())))
            }
        }
    )*};
}
each_pointer!(Box, Arc);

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
        if self.len() != frame.len() {
            // The resolver's mistake, and not a failure of any parent: nobody can be told
            // which result was theirs.
            let mistake = format!("a batch resolver returned {} results for {} parents", self.len(), frame.len());
            let failure = Failure::from(mistake).of_kind(ErrorKind::Mistake);
            for row in 0..frame.len() {
                let _ = frame.at(row).fail(failure.clone());
            }
            return;
        }
        for (row, result) in self.into_iter().enumerate() {
            // Whatever goes wrong is stored with the row, and raised when it is written.
            let _ = result.yielded(frame.at(row));
        }
    }
}

impl<K, How, R: Yielded<K, How>, E: Into<Failure>> Batched<K, how::Tried<how::Rows<How>>> for Result<Vec<R>, E> {
    fn report_all<'s>(self, frame: &mut Frame<'_, 's>)
    where
        Self: 's,
    {
        match self {
            Ok(results) => results.report_all(frame),
            Err(error) => {
                // One failure for every row: what it kept, they share.
                let failure: Failure = error.into();
                for row in 0..frame.len() {
                    let _ = frame.at(row).fail(failure.clone());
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
/// open: `fn with_posts<Form>(posts: impl Resolver<User, List<Object<Post>>, Form>)`.
#[diagnostic::on_unimplemented(
    message = "this does not resolve a field of `{P}` declared as `{Kind}`",
    label = "not a resolver for this field",
    note = "a leaf takes `fn(&{P}) -> T` or `async fn(&{P}) -> T` with `T: Output`",
    note = "an object takes a function of `&{P}` that returns `&C` or `C`; a list takes one that returns `&[C]` or `Vec<C>`, or a `Vec` of items: `&C`, `Option` or `Result` of an item, or lists again; `Option` and `Result` of these are accepted; a batch `async fn(Vec<&{P}>)` returns a `Vec` of them",
    note = "a field of an interface or a union whose object types are different Rust types (`Member`) takes a row, `&C` or `C`, of a type that says it is an object type (`ObjectType`, which `derive(Object)` writes); a row of any other type is made the engine's object, `Object::from(&row)`; a Rust enum that derives `Union` or `Interface` is taken by value or by reference; for a list, a `Vec` of these",
    note = "a load, `fn(&{P}, ..) -> Load<L>` or `-> Find<L>`, resolves a field that a function which returns `&L::Value` does",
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
    /// `fn(&P, ..) -> Load<L>` or `-> Find<L>`.
    pub struct Loaded<L, How, Params, Out>(PhantomData<fn() -> (L, How)>, PhantomData<fn() -> (Params, Out)>);
    /// An [`EffectKernel`](manifold_engine::EffectKernel) written by hand.
    pub struct Effect;
    /// A [`PureKernel`](manifold_engine::PureKernel) written by hand.
    pub struct Written;
    /// A [`Kernel`](manifold_engine::Kernel): a resolver lowered already.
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

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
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

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        frame.each(
            |row| self.0.call(row.get::<P>(), cx),
            |frame, row, value| {
                // Whatever goes wrong is stored with the row, and raised when it is written.
                let _ = value.yielded(frame.at(row));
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

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let parents = (0..frame.len()).map(|row| frame.row(row).get::<P>()).collect();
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
/// `Lookup<L>`, that returns `Load<L>`, or `Find<L>` for what is always there. The field is
/// resolved as by a resolver that returns a reference to what the loader found.
///
/// The two are written out, and not said of whatever is one of them: the compiler then says of a
/// function that returns neither that it is no resolver, and not what a load would have to be.
macro_rules! loaded {
    ($($out:ident),*) => {$(
        impl<P, K, L, How, Params, F> Resolver<P, K, form::Loaded<L, How, Params, $out<L>>> for F
        where
            P: 'static,
            K: Kind + 'static,
            L: Loader,
            How: 'static,
            Params: ParamList + 'static,
            F: for<'a> Call<'a, P, Params, Out = $out<L>> + 'static,
            for<'a> &'a L::Value: Yielded<K, How>,
        {
            fn kernel(self) -> Kernel {
                Kernel::Effect(Box::new(LoadField::<P, K, L, How, Params, $out<L>, F>(self, PhantomData)))
            }
        }
    )*};
}
loaded!(Load, Find);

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
