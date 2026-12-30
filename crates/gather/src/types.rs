//! Rust types as GraphQL types: what the type of a field is that returns a value of a Rust
//! type, and what the type of an argument is that is read as one.
//!
//! A schema that is written by hand says the type of each field ([`SchemaBuilder::field`]).
//! A derive cannot ask its author, so it asks the Rust type: [`OutputType`] for what a
//! resolver returns, [`InputType`] for what it takes as an argument.

use std::sync::Arc;

use gather_engine::{Flow, Sink};
use gather_schema::Value;

use crate::output::{Output, OutputRef};
use crate::resolve::{Leaf, Object};
use crate::schema::{BOOLEAN, FLOAT, ID, INT, InputKind, Kinded, ObjectType, STRING, SchemaBuilder, Type};

/// A Rust type as the type of a field that returns it.
///
/// A type that is not an `Option` is non-null. `Vec<T>` and `[T]` are lists, a reference, a
/// `Box` and an `Arc` are what they point at, and a `Result` is what it is when it is `Ok`:
/// `Result<Vec<Post>, E>` is `[Post!]!`, `Option<&str>` is `String`.
///
/// This says what type a field has, and not that a value of the Rust type resolves it:
/// that is for [`Yielded`](crate::Yielded) to say, which lists the forms. They are nearly the
/// same. A resolver may return a value of these types, and a struct may keep one as a field
/// that is lent as it is, with two exceptions for what is kept: a `Result`, which is what a
/// resolver comes to and not what a row holds, and a reference to an object, alone or in a
/// container, which lent again is a reference to a reference. The same two hold for what
/// is returned in an `Arc` or as a boxed slice, which the engine reads by reference too.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no GraphQL type as the result of a field",
    note = "a struct that is an object type derives `Object`; a leaf of your own implements `OutputType` with `Kind = Leaf`"
)]
pub trait OutputType {
    /// The kind of field that a value of this type makes: a leaf, an object, a list.
    type Kind;

    /// The type of a field that returns this. What it refers to that the schema does not
    /// have yet is added to it.
    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind>;
}

macro_rules! leaf_output {
    ($($t:ty => $ty:expr),*) => {$(
        impl OutputType for $t {
            type Kind = Leaf;

            fn ty(_: &mut SchemaBuilder) -> Type<Leaf> {
                $ty.non_null()
            }
        }
    )*};
}
leaf_output!(i32 => INT, u32 => INT, i64 => INT, f64 => FLOAT, bool => BOOLEAN, String => STRING, str => STRING, Id => ID);

impl<T: OutputType> OutputType for Option<T> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema).or_null()
    }
}

impl<T: OutputType, E> OutputType for Result<T, E> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema)
    }
}

impl<T: OutputType> OutputType for Vec<T>
where
    T::Kind: Kinded,
{
    type Kind = <T::Kind as Kinded>::Listed;

    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
        T::ty(schema).list().non_null()
    }
}

impl<T: OutputType> OutputType for [T]
where
    T::Kind: Kinded,
{
    type Kind = <T::Kind as Kinded>::Listed;

    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
        T::ty(schema).list().non_null()
    }
}

macro_rules! pointer_output {
    ($($pointer:ty),*) => {$(
        impl<T: OutputType + ?Sized> OutputType for $pointer {
            type Kind = T::Kind;

            fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
                T::ty(schema)
            }
        }
    )*};
}
pointer_output!(&T, Box<T>, Arc<T>);

/// The type of a field that returns rows of the object type `T`: the type itself, non-null.
/// A derive writes `OutputType` for an object type with this.
pub fn object_type<T: ObjectType>(schema: &mut SchemaBuilder) -> Type<Object<T>> {
    schema.register::<T>().non_null()
}

/// A Rust type as the type of an argument that is read as it, and how it is read.
///
/// A type that is not an `Option` is non-null. An `Option` is `None` for an argument that is
/// null or not given.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no GraphQL type as an argument",
    note = "a parameter of a resolver that is no argument is a reference to a context value, `Args<A>`, a `Lookup<L>` or the `FieldCx`"
)]
pub trait InputType: Sized {
    /// The kind of type: a leaf or an input object.
    type Kind: InputKind;

    /// The type of an argument that is read as this.
    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind>;

    /// Reads what an argument has: its value, which is one of the type that
    /// [`ty`](InputType::ty) says, or `None` if it has none.
    fn read(value: Option<&Value>) -> Result<Self, String>;
}

macro_rules! leaf_input {
    ($($t:ty => $ty:expr, $read:expr, $what:literal);*) => {$(
        impl InputType for $t {
            type Kind = Leaf;

            fn ty(_: &mut SchemaBuilder) -> Type<Leaf> {
                $ty.non_null()
            }

            fn read(value: Option<&Value>) -> Result<Self, String> {
                value.and_then($read).ok_or_else(|| concat!("it is not ", $what).to_owned())
            }
        }
    )*};
}
leaf_input!(
    i32 => INT, Value::as_i32, "an integer of 32 bits";
    i64 => INT, |value| value.as_i32().map(i64::from), "an integer of 32 bits";
    u32 => INT, |value| value.as_i32().and_then(|number| u32::try_from(number).ok()), "an integer of 32 bits that is not negative";
    f64 => FLOAT, Value::as_f64, "a number";
    bool => BOOLEAN, Value::as_bool, "true or false";
    String => STRING, |value| value.as_str().map(str::to_owned), "a string";
    Id => ID, |value| value.as_str().map(|text| Id(text.to_owned())), "an `ID`"
);

impl<T: InputType> InputType for Option<T> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema).or_null()
    }

    fn read(value: Option<&Value>) -> Result<Self, String> {
        match value {
            None | Some(Value::Null) => Ok(None),
            given => T::read(given).map(Some),
        }
    }
}

impl<T: InputType> InputType for Vec<T>
where
    T::Kind: Kinded,
    <T::Kind as Kinded>::Listed: InputKind,
{
    type Kind = <T::Kind as Kinded>::Listed;

    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
        T::ty(schema).list().non_null()
    }

    fn read(value: Option<&Value>) -> Result<Self, String> {
        let items = value.and_then(Value::as_list).ok_or("it is not a list")?;
        items.iter().enumerate().map(|(number, item)| T::read(Some(item)).map_err(|wrong| format!("in item {}, {wrong}", number + 1))).collect()
    }
}

/// The built-in scalar `ID` as a Rust type: a string that names something, and is not for
/// reading. An integer that a request gives for an `ID` arrives as its digits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub String);

impl From<String> for Id {
    fn from(id: String) -> Id {
        Id(id)
    }
}

impl From<&str> for Id {
    fn from(id: &str) -> Id {
        Id(id.to_owned())
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Output for Id {
    #[inline]
    fn emit(self, sink: &mut Sink) -> Flow {
        sink.str(&self.0)
    }
}

impl OutputRef for Id {
    #[inline]
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        sink.str(&self.0)
    }
}

/// The fields that an `impl` block adds to an object type: the methods of the block that
/// resolve fields. The attribute `resolvers` writes this for a block, and a type that
/// derives `Object` adds them after its own, if it has such a block. A type has one such
/// block at most.
///
/// An [`ObjectType`] that is written by hand calls [`resolvers`](Resolvers::resolvers) from
/// its [`fields`](ObjectType::fields), if it has a block.
pub trait Resolvers: ObjectType {
    /// Adds the fields to `schema`, on the object type `this`.
    fn resolvers(schema: &mut SchemaBuilder, this: Type<Object<Self>>);
}

/// What `derive(Object)` writes with, and nobody else: how a derived type adds the fields of
/// its `#[resolvers]` block without being told that it has one.
///
/// A derive cannot see whether a block exists, and Rust has no way to ask whether a type
/// implements a trait. But a method call prefers a method that takes its receiver as it is
/// to one that takes a reference to it. So the derive calls `add` on a reference to a
/// [`Block`], with both traits in scope: [`WithBlock`] takes that reference as it is, and is
/// there if the type has [`Resolvers`]; [`WithoutBlock`] takes a reference to it, is always
/// there, and adds nothing.
#[doc(hidden)]
pub mod __private {
    use std::marker::PhantomData;

    use super::{Object, ObjectType, Resolvers, SchemaBuilder, Type};

    pub struct Block<T>(PhantomData<fn() -> T>);

    impl<T> Block<T> {
        pub fn new() -> Self {
            Block(PhantomData)
        }
    }

    impl<T> Default for Block<T> {
        fn default() -> Self {
            Self::new()
        }
    }

    pub trait WithBlock<T: ObjectType> {
        fn add(&self, schema: &mut SchemaBuilder, this: Type<Object<T>>);
    }

    impl<T: Resolvers> WithBlock<T> for Block<T> {
        fn add(&self, schema: &mut SchemaBuilder, this: Type<Object<T>>) {
            T::resolvers(schema, this);
        }
    }

    pub trait WithoutBlock<T: ObjectType> {
        fn add(&self, schema: &mut SchemaBuilder, this: Type<Object<T>>);
    }

    impl<T: ObjectType> WithoutBlock<T> for &Block<T> {
        fn add(&self, _: &mut SchemaBuilder, _: Type<Object<T>>) {}
    }
}
