//! Rust types as GraphQL types: what the type of a field is that returns a value of a Rust
//! type, and what the type of an argument is that is read as one.
//!
//! A schema that is written by hand says the type of each field ([`SchemaBuilder::field`]).
//! A derive cannot ask its author, so it asks the Rust type: [`OutputType`] for what a
//! resolver returns, [`InputType`] for what it takes as an argument.

use std::sync::Arc;

use manifold_engine::{Flow, Sink};
use manifold_schema::Value;

use crate::load::{Find, Load, Loader};
use crate::output::{Output, OutputRef};
use crate::resolve::{Leaf, Member, Object};
use crate::schema::InterfaceType;
use crate::schema::{BOOLEAN, EnumType, FLOAT, ID, INT, InputKind, InputObject, InputObjectType, Kinded, ObjectType, STRING, ScalarType, SchemaBuilder, Type, UnionType};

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
    note = "a struct that is an object type derives `Object`, an enum `Enum`, a scalar of your own `Scalar`, an enum of rows `Union` or `Interface`",
    note = "a type of `chrono`, `jiff`, `rust_decimal`, `time`, `url` or `uuid` is a scalar with the feature of `manifold` that has the crate's name; a local time is given its offset first"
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
leaf_output!(i32 => INT, u32 => INT, i64 => INT, f64 => FLOAT, f32 => FLOAT, bool => BOOLEAN, String => STRING, str => STRING, Id => ID);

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

/// A load is what its loader finds, or nothing: a method that returns `Load<L>` resolves a
/// field of the type that the loader's values have as the result of a field. Nothing is null,
/// so the type is nullable; and where it is a list nothing is an empty list, so it stays as it
/// is: a loader of `User`s makes a `User`, one of `Vec<Review>`s a `[Review!]!`.
impl<L: Loader> OutputType for Load<L>
where
    L::Value: OutputType,
{
    type Kind = <L::Value as OutputType>::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
        let found = L::Value::ty(schema);
        if found.written().depth() > 0 { found } else { found.or_null() }
    }
}

/// The same of what is always there: the type as the loader's values have it, `User!` for a loader
/// of `User`s.
impl<L: Loader> OutputType for Find<L>
where
    L::Value: OutputType,
{
    type Kind = <L::Value as OutputType>::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
        L::Value::ty(schema)
    }
}

/// A stream of events is what one event is: a method that returns `EventStream<T>` opens a
/// subscription to a field of the type that a `T` is.
impl<T: OutputType> OutputType for crate::subscribe::EventStream<T> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema)
    }
}

/// The type of a field that returns rows of the object type `T`: the type itself, non-null.
/// A derive writes `OutputType` for an object type with this.
pub fn object_type<T: ObjectType>(schema: &mut SchemaBuilder) -> Type<Object<T>> {
    schema.register::<T>().non_null()
}

/// The type of a field that returns a value of the union `U`: the union itself, non-null. A
/// derive writes `OutputType` for a union with this.
pub fn union_type<U: UnionType>(schema: &mut SchemaBuilder) -> Type<Member> {
    schema.register_union::<U>().non_null()
}

/// The type of a field that returns a value of the interface `I`: the interface itself,
/// non-null. A derive writes `OutputType` for an interface with this.
pub fn interface_type<I: InterfaceType>(schema: &mut SchemaBuilder) -> Type<Member> {
    schema.register_interface::<I>().non_null()
}

/// The type of a field or an argument that is a value of the enum `T`: the enum itself,
/// non-null. A derive writes `OutputType` and `InputType` for an enum with this.
pub fn enum_type<T: EnumType>(schema: &mut SchemaBuilder) -> Type<Leaf> {
    schema.register_enum::<T>().non_null()
}

/// Reads what an argument has as a value of the enum `T`. A derive writes
/// [`InputType::read`] for an enum with this.
pub fn read_enum<T: EnumType>(value: Option<&Value>) -> Result<T, String> {
    let name = value.and_then(Value::as_enum).ok_or_else(|| format!("it is not a value of `{}`", T::NAME))?;
    T::named(name).ok_or_else(|| format!("`{}` has no value `{name}`", T::NAME))
}

/// The type of a field or an argument that is a value of the scalar `T`: the scalar
/// itself, non-null. A derive writes `OutputType` and `InputType` for a scalar with this.
pub fn scalar_type<T: ScalarType>(schema: &mut SchemaBuilder) -> Type<Leaf> {
    schema.register_scalar::<T>().non_null()
}

/// Reads what an argument has as a value of the scalar `T`. A derive writes
/// [`InputType::read`] for a scalar with this.
pub fn read_scalar<T: ScalarType>(value: Option<&Value>) -> Result<T, String> {
    T::read(value.ok_or_else(|| format!("it is not a value of `{}`", T::NAME))?)
}

/// The type of an argument or of a field of an input object that is read as the input
/// object `T`: the input object itself, non-null. A derive writes [`InputType`] for an input
/// object with this.
pub fn input_object_type<T: InputObjectType>(schema: &mut SchemaBuilder) -> Type<InputObject> {
    schema.register_input_object::<T>().non_null()
}

/// What an argument has, as the input object `T` to read the fields of
/// ([`Value::get`]). A derive writes [`InputType::read`] for an input object with this.
pub fn read_input_object<T: InputObjectType>(value: Option<&Value>) -> Result<&Value, String> {
    value.filter(|value| matches!(value, Value::Object(_))).ok_or_else(|| format!("it is not a value of `{}`", T::NAME))
}

/// A Rust type as the type of an argument that is read as it, and how it is read.
///
/// A type that is not an `Option` is non-null. An `Option` is `None` for an argument that is
/// null or not given, and a [`Maybe`] tells the two apart.
///
/// A request is checked against the GraphQL type before anything runs, and read as the Rust
/// type when a field's arguments are. So a value that the GraphQL type takes and the Rust
/// type does not, a negative `Int` for a `u32` or a `Float` that an `f32` has not, is an
/// error of the field and no refusal of the request. An enum and a scalar of one's own
/// refuse what they do not take with the request; an input object does as its fields do.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no GraphQL type as an argument",
    note = "what a request gives is read as a value that is owned: `String` and not `&str`, an enum that derives `Enum`, a scalar that derives `Scalar`, a struct that derives `InputObject`",
    note = "a type of `chrono`, `jiff`, `rust_decimal`, `time`, `url` or `uuid` is a scalar with the feature of `manifold` that has the crate's name",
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
    f32 => FLOAT, |value| value.as_f64().map(|number| number as f32).filter(|number| number.is_finite()), "a number that an `f32` has";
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

/// An argument, or a field of an input object, that was left out, or is null, or has a value: for
/// what an [`Option`] does not tell apart, as in a mutation that changes a part of something, where
/// what is left out stays as it is and null takes it away.
///
/// It is nullable in the schema, as an `Option` is. Where there is a default, which is written as the
/// value itself, `default = 5`, that is what is there when nothing is given, and nothing is ever
/// [`Omitted`](Maybe::Omitted). Nor is an item of a list.
///
/// ```
/// use manifold::{InputObject, Maybe, Object, Request, Schema, resolvers};
///
/// #[derive(InputObject, Clone)]
/// struct Changes { nickname: Maybe<String> }
///
/// #[derive(Object)]
/// struct Query { nickname: Option<String> }
///
/// #[resolvers]
/// impl Query {
///     /// The nickname as it would be after `changes`.
///     fn changed(&self, changes: Changes) -> Option<String> {
///         match changes.nickname {
///             Maybe::Omitted => self.nickname.clone(),
///             Maybe::Null => None,
///             Maybe::Given(name) => Some(name),
///         }
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let service = b.build()?.serve().query(Query { nickname: Some("Ada".into()) }).build()?;
///
/// let document = r#"{ a: changed(changes: {}) b: changed(changes: { nickname: null }) c: changed(changes: { nickname: "Countess" }) }"#;
/// let reply = pollster(service.execute(document, None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"a":"Ada","b":null,"c":"Countess"}}"#);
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Maybe<T> {
    /// It was not given, nor was a variable that stands for it.
    #[default]
    Omitted,
    /// It is null.
    Null,
    Given(T),
}

/// What was given, if anything was: `None` for what was left out, and `Some(None)` for null. It is the
/// form in which many a database library takes the change of a column.
impl<T> From<Maybe<T>> for Option<Option<T>> {
    fn from(maybe: Maybe<T>) -> Self {
        match maybe {
            Maybe::Omitted => None,
            Maybe::Null => Some(None),
            Maybe::Given(value) => Some(Some(value)),
        }
    }
}

impl<T: InputType> InputType for Maybe<T> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema).or_null()
    }

    fn read(value: Option<&Value>) -> Result<Self, String> {
        match value {
            None => Ok(Maybe::Omitted),
            Some(Value::Null) => Ok(Maybe::Null),
            given => T::read(given).map(Maybe::Given),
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

/// What is read into a `Box` is what the box holds: for an input object that has a field of
/// its own type.
impl<T: InputType> InputType for Box<T> {
    type Kind = T::Kind;

    fn ty(schema: &mut SchemaBuilder) -> Type<T::Kind> {
        T::ty(schema)
    }

    fn read(value: Option<&Value>) -> Result<Self, String> {
        T::read(value).map(Box::new)
    }
}

/// The built-in scalar `ID` as a Rust type: a string that names something, and is not for
/// reading. An integer that a request gives for an `ID` arrives as its digits.
///
/// One is made from its text, `Id::from("1")`, and prints as it. A number is no `Id`:
/// `Id(number.to_string())`.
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

/// An `ID` as a value of the schema's language: the string that it is. For the default of
/// an argument that is read as one.
impl From<Id> for Value {
    fn from(id: Id) -> Value {
        Value::String(id.0.into())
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
///
/// A method that takes `&self` is called for one object. An `async` function of the block
/// that takes `Vec<&Self>` first is a batch: it is called once, with every object that
/// waits for the field, and returns one result for each, in order.
///
/// ```
/// use manifold::{Object, Request, Schema, resolvers};
///
/// #[derive(Object)]
/// struct Post { title: String }
///
/// #[derive(Object)]
/// struct Query { posts: Vec<Post> }
///
/// #[resolvers]
/// impl Post {
///     /// How long the title is: one call for all the posts of a request.
///     #[graphql(cost = 1)]
///     async fn title_length(posts: Vec<&Self>) -> Vec<i32> {
///         posts.iter().map(|post| post.title.len() as i32).collect()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let post = |title: &str| Post { title: title.into() };
/// let service = b.build()?.serve().query(Query { posts: vec![post("Notes"), post("Letters")] }).build()?;
/// let reply = pollster(service.execute("{ posts { titleLength } }", None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"posts":[{"titleLength":5},{"titleLength":7}]}}"#);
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
    message = "`{Self}` has no `#[resolvers]` block that is for every type it is derived for",
    label = "a block for some of them is not enough",
    note = "a block has the parameters of its struct, with their bounds: `impl<T: ObjectType> Page<T>`"
)]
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
/// `Block`, with both traits in scope: `WithBlock` takes that reference as it is, and is
/// there if the type has [`Resolvers`]; `WithoutBlock` takes a reference to it, is always
/// there, and adds nothing.
#[doc(hidden)]
pub mod __private {
    use std::marker::PhantomData;

    use manifold_engine::{Flow, Yield};

    use super::{Object, ObjectType, Resolvers, SchemaBuilder, Type};
    use crate::directive::{Directive, Known};
    use crate::resolve::how;

    /// What has a name in a schema, for the name of a type that it is a parameter of.
    #[diagnostic::on_unimplemented(
        message = "`{Self}` has no name in a schema, and the name of a type with parameters has those of its parameters",
        note = "a parameter that is a type of the schema says so: `T: ObjectType`, `T: UnionType` or `T: InterfaceType`",
        note = "for one that is none, the struct is given a name without it: `#[graphql(name = \"Query\")]`"
    )]
    pub trait Named<Kind> {
        const NAME: &'static str;
    }

    pub struct OfObject;
    pub struct OfUnion;
    pub struct OfInterface;

    impl<T: ObjectType> Named<OfObject> for T {
        const NAME: &'static str = T::NAME;
    }

    impl<T: crate::UnionType> Named<OfUnion> for T {
        const NAME: &'static str = T::NAME;
    }

    impl<T: crate::InterfaceType> Named<OfInterface> for T {
        const NAME: &'static str = T::NAME;
    }

    /// The name of an object type that has parameters, put together from its parts while the
    /// program is compiled: the names of the parameters are constants of their types, which
    /// no literal can be written with.
    pub struct Name {
        text: [u8; Name::LONGEST],
        length: usize,
    }

    impl Name {
        const LONGEST: usize = 256;

        pub const fn of<const N: usize>(parts: [&str; N]) -> Name {
            let mut name = Name { text: [0; Name::LONGEST], length: 0 };
            let mut at = 0;
            while at < N {
                let part = parts[at].as_bytes();
                let mut from = 0;
                while from < part.len() {
                    assert!(name.length < Name::LONGEST, "the name of this object type, with those of its parameters, is longer than 256 bytes");
                    name.text[name.length] = part[from];
                    name.length += 1;
                    from += 1;
                }
                at += 1;
            }
            name
        }

        pub const fn text(&'static self) -> &'static str {
            match std::str::from_utf8(self.text.split_at(self.length).0) {
                Ok(text) => text,
                Err(_) => panic!("the parts of a name are text, and so is the name"),
            }
        }
    }

    /// The scalar that a derive is for, with the documentation of its type. One that is called as
    /// what is built in has been refused, and there is no more to say of it.
    pub fn documented<T: crate::ScalarType>(schema: &mut SchemaBuilder, documentation: &str) -> Type<crate::Leaf> {
        let ty = super::scalar_type::<T>(schema);
        if !schema.is_built_in(ty) {
            schema.describe(ty, documentation);
        }
        ty
    }

    /// The directives that a derive is given for a value of an enum or a field of an input
    /// object, which it adds to the schema as data.
    pub fn known(schema: &mut SchemaBuilder, directives: impl IntoIterator<Item = Directive>) -> Vec<Known> {
        Known::all(schema.data(), directives)
    }

    /// What a value of a union or an interface may hold: a row of an object type, by
    /// reference, by value, or in an `Arc` or a `Box`, and nothing else around it. An
    /// `Option` or a list has a GraphQL type too, and is no one row.
    #[diagnostic::on_unimplemented(
        message = "`{Self}` is not a row of an object type",
        note = "a value of a union or an interface holds a row by reference or by value: `User(&'a User)`, `Post(Post)`",
        note = "a row that is shared or boxed is held as it is: `User(Arc<User>)`, `Post(Box<Post>)`"
    )]
    pub trait Held<How> {
        type Row: ObjectType;

        fn row(&self) -> &Self::Row;
    }

    impl<T: ObjectType> Held<how::Plain> for T {
        type Row = T;

        fn row(&self) -> &T {
            self
        }
    }

    impl<T: ObjectType> Held<how::Lent> for &T {
        type Row = T;

        fn row(&self) -> &T {
            self
        }
    }

    // A row that is shared, or boxed: what a store keeps, and hands out without copying.
    impl<T: ObjectType> Held<how::Through> for std::sync::Arc<T> {
        type Row = T;

        fn row(&self) -> &T {
            self
        }
    }

    impl<T: ObjectType> Held<how::Through> for Box<T> {
        type Row = T;

        fn row(&self) -> &T {
            self
        }
    }

    /// Holds a derive to values that hold rows.
    pub fn holds_a_row<T: Held<How>, How>() {}

    /// Yields the row that a lent value holds.
    pub fn lend_row<'a, T: Held<How>, How>(held: &'a T, out: Yield<'_, 'a>) -> Flow {
        out.one(held.row())
    }

    /// `It` is `U`, whatever `Self` is, and is not known to be before `Self` is.
    pub trait Pick<U: ?Sized> {
        type It: ?Sized;
    }

    impl<T: ?Sized, U: ?Sized> Pick<U> for T {
        type It = U;
    }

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
