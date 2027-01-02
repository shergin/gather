//! A schema and its code, built together.
//!
//! [`SchemaBuilder`] is where the typed side meets a schema: a type is declared with the
//! Rust type of its rows, and a field with its type and the resolver that answers it, as it
//! is written. What comes out is a [`Schema`]: the schema as data, and a kernel for every
//! field of every object type, ready to answer requests.
//!
//! Everything a derive writes for a type is a call of this builder.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use manifold_engine::{self as engine, AnyRow, Flow, Kernel, Yield};
use manifold_plan::{ArgumentSet, KernelMap, KernelMapBuilder, OperationType, ServiceBuilder, object_id};
use manifold_schema::{self as data, DirectiveLocation, TypeId, TypeKind, TypeRef, Value};

use crate::directive::{Directive, Known};
use crate::resolve::{Leaf, List, Member, Object, OneOf, Resolver, Typed};
use crate::rule::{self, DirectiveRule, Rule, RuleList, RuleRecipe, Standing};
use crate::types::OutputType;

/// The kind of an input object, as a type that a value is given for: an argument, or a
/// field of another input object.
pub struct InputObject;

/// A kind of type, as far as a builder has to tell kinds apart: what a list of it is.
pub trait Kinded {
    /// The kind of a list of this kind. A list of leaves is a leaf, which the engine writes
    /// as a whole; a list of objects is a list.
    type Listed;
}

impl Kinded for Leaf {
    type Listed = Leaf;
}

impl<C> Kinded for Object<C> {
    type Listed = List<Object<C>>;
}

impl<C> Kinded for OneOf<C> {
    type Listed = List<OneOf<C>>;
}

impl Kinded for Member {
    type Listed = List<Member>;
}

impl<K> Kinded for List<K> {
    type Listed = List<List<K>>;
}

impl Kinded for InputObject {
    type Listed = InputObject;
}

/// A kind of type that a value can be given for: a scalar, an enum or an input object,
/// under any wrappers.
pub trait InputKind {}

impl InputKind for Leaf {}

impl InputKind for InputObject {}

/// The kind of an abstract type: an interface, which fields are declared on and no kernel
/// resolves, or a union. (A builder does not tell the two apart by their kind: a field
/// declared on a union is refused when the schema is built.)
pub trait Declares {}

impl<C> Declares for OneOf<C> {}

impl Declares for Member {}

/// A kind of type that a rule can be asked about: an object type, or an interface for the object types that
/// implement it.
#[diagnostic::on_unimplemented(
    message = "no rule stands before a type of this kind",
    note = "a rule is for an object type or an interface, as the builder returned it, and not for a list of one"
)]
pub trait Ruled {
    /// What the objects are rows of, if they are all rows of one Rust type, and `()` otherwise: there is no
    /// object then that one rule could ask about.
    type Rows;
}

impl<P> Ruled for Object<P> {
    type Rows = P;
}

impl<C> Ruled for OneOf<C> {
    type Rows = C;
}

impl Ruled for Member {
    type Rows = ();
}

/// A type of a schema that is being built, as something refers to it: a named type under
/// list and non-null wrappers, with the kind of field it makes (`K`), which carries the Rust
/// type of its rows where it has rows.
///
/// A type is nullable until it is said not to be: `user.non_null()`, `post.list()`,
/// `post.non_null().list().non_null()` for `[Post!]!`.
///
/// It belongs to the builder that made it; using it with another panics. The built-in
/// scalars belong to every builder ([`INT`], [`FLOAT`], [`STRING`], [`BOOLEAN`], [`ID`]).
pub struct Type<K> {
    ty: TypeRef,
    /// The number of the builder, or 0 for a type every builder has.
    builder: u32,
    kind: PhantomData<fn() -> K>,
}

impl<K> Clone for Type<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for Type<K> {}

impl<K> fmt::Debug for Type<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Type({:?})", self.ty)
    }
}

impl<K> Type<K> {
    /// The number of the named type in the schema.
    pub fn id(self) -> TypeId {
        self.ty.named()
    }

    /// The type as the schema writes it.
    pub fn written(self) -> TypeRef {
        self.ty
    }

    /// The same type, non-null at its outermost level.
    pub fn non_null(self) -> Self {
        Type { ty: self.ty.non_null(), ..self }
    }

    /// The same type, nullable at its outermost level.
    pub fn or_null(self) -> Self {
        Type { ty: self.ty.or_null(), ..self }
    }

    /// A nullable list of this type.
    pub fn list(self) -> Type<K::Listed>
    where
        K: Kinded,
    {
        Type { ty: self.ty.list(), builder: self.builder, kind: PhantomData }
    }
}

impl<P: AnyRow> Type<Object<P>> {
    /// A row of this object type as an object that says so. A field of an interface or a
    /// union yields a row as it is, unless another of its object types has rows of the same
    /// Rust type: then this says which is meant ([`Member`]). Nothing here can check that
    /// the type is one of the schema the field is in.
    pub fn of(self, row: &P) -> engine::Object<'_> {
        engine::Object::from(row).of(object_id(self.id()))
    }
}

const fn built_in(ty: TypeId) -> Type<Leaf> {
    Type { ty: TypeRef::new(ty), builder: 0, kind: PhantomData }
}

/// The built-in scalar `Int`, nullable.
pub const INT: Type<Leaf> = built_in(TypeId::INT);
/// The built-in scalar `Float`, nullable.
pub const FLOAT: Type<Leaf> = built_in(TypeId::FLOAT);
/// The built-in scalar `String`, nullable.
pub const STRING: Type<Leaf> = built_in(TypeId::STRING);
/// The built-in scalar `Boolean`, nullable.
pub const BOOLEAN: Type<Leaf> = built_in(TypeId::BOOLEAN);
/// The built-in scalar `ID`, nullable.
pub const ID: Type<Leaf> = built_in(TypeId::ID);

const BUILT_IN: [Type<Leaf>; 5] = [INT, FLOAT, STRING, BOOLEAN, ID];

/// A Rust type that is the rows of one object type, and says so itself: the type's name, and
/// its fields with what resolves them. A derive writes this for a struct; by hand it is a
/// name and a list of [`SchemaBuilder::field`] calls.
///
/// Such a type is the type of a field that returns it, by reference or by value
/// ([`OutputType`]). So `T: ObjectType` is all that a type with parameters asks of one:
/// a `Vec<T>` is then a list of objects, and derived, the type is a type of the schema for
/// each `T`, with the name of that in front of its own.
///
/// A builder is told of such a type by [`SchemaBuilder::register`], once, however many
/// fields are of it.
///
/// ```
/// use manifold::{Object, ObjectType, OutputType, STRING, Schema, SchemaBuilder, Type, by_ref, object_type};
///
/// struct User { name: String }
///
/// impl ObjectType for User {
///     const NAME: &'static str = "User";
///
///     fn fields(schema: &mut SchemaBuilder, user: Type<Object<User>>) {
///         schema.field(user, "name", STRING.non_null(), by_ref(|user: &User| &user.name));
///     }
/// }
///
/// impl OutputType for User {
///     type Kind = Object<User>;
///
///     fn ty(schema: &mut SchemaBuilder) -> Type<Object<User>> {
///         object_type::<User>(schema)
///     }
/// }
///
/// #[derive(Object)]
/// struct Page<T: ObjectType> { items: Vec<T>, next: Option<String> }
///
/// let mut b = Schema::builder();
/// let user = b.register::<User>();
/// assert_eq!(user.id(), b.register::<User>().id());
/// assert_eq!(Page::<User>::NAME, "UserPage");
/// ```
#[diagnostic::on_unimplemented(message = "`{Self}` is not the rows of an object type", note = "a struct that is an object type derives `Object`")]
pub trait ObjectType: AnyRow + Sized + OutputType<Kind = Object<Self>> {
    /// The name of the object type in a schema.
    const NAME: &'static str;

    /// Adds the type's fields to `schema`, on the object type `this`.
    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Self>>);
}

/// A Rust enum that is an enum of a schema, and says so itself: the enum's name, its values,
/// and which value of the one is which value of the other. `derive(Enum)` writes this, with
/// what makes the type the result of a field and an argument
/// ([`OutputType`](crate::OutputType), [`InputType`](crate::InputType),
/// [`Output`](crate::Output)).
///
/// A builder is told of such a type by [`SchemaBuilder::register_enum`], once, however many
/// fields and arguments are of it.
///
/// ```
/// use manifold::{EnumType, Leaf, Schema, SchemaBuilder, Type};
///
/// #[derive(Debug, PartialEq)]
/// enum Color { Red, Green }
///
/// impl EnumType for Color {
///     const NAME: &'static str = "Color";
///
///     fn values(schema: &mut SchemaBuilder, color: Type<Leaf>) {
///         let _ = schema.data().ty(color.id()).value("RED").description("The colour of a rose.");
///         schema.data().ty(color.id()).value("GREEN");
///     }
///
///     fn name(&self) -> &'static str {
///         match self {
///             Color::Red => "RED",
///             Color::Green => "GREEN",
///         }
///     }
///
///     fn named(name: &str) -> Option<Color> {
///         match name {
///             "RED" => Some(Color::Red),
///             "GREEN" => Some(Color::Green),
///             _ => None,
///         }
///     }
/// }
///
/// let mut b = Schema::builder();
/// let color = b.register_enum::<Color>();
/// assert_eq!(color.id(), b.register_enum::<Color>().id());
/// assert_eq!(Color::named(Color::Green.name()), Some(Color::Green));
/// ```
///
/// Derived, the enum is the type of the fields that return it and of the arguments that are
/// read as it:
///
/// ```
/// use manifold::{Enum, Object, Request, Schema, resolvers};
///
/// #[derive(Enum, Clone, Copy, PartialEq)]
/// enum Color { Red, DarkBlue }
///
/// #[derive(Object)]
/// struct Query { favourite: Color }
///
/// #[resolvers]
/// impl Query {
///     fn all(&self) -> Vec<Color> {
///         vec![Color::Red, Color::DarkBlue]
///     }
///
///     fn is_favourite(&self, #[graphql(default = Color::Red)] color: Color) -> bool {
///         self.favourite == color
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let service = b.build()?.serve().query(Query { favourite: Color::DarkBlue }).build()?;
///
/// let document = "{ favourite all isFavourite(color: DARK_BLUE) red: isFavourite }";
/// let reply = pollster(service.execute(document, None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"favourite":"DARK_BLUE","all":["RED","DARK_BLUE"],"isFavourite":true,"red":false}}"#);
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
pub trait EnumType: Sized + 'static {
    /// The name of the enum in a schema.
    const NAME: &'static str;

    /// Adds the enum's values to `schema`, on the enum `this`, in their order, each with
    /// what is said of it: `schema.data().ty(this.id()).value("RED")`.
    fn values(schema: &mut SchemaBuilder, this: Type<Leaf>);

    /// The name of this value, which is one of those that [`values`](EnumType::values) adds.
    fn name(&self) -> &'static str;

    /// The value of this name, if the enum has one.
    fn named(name: &str) -> Option<Self>;
}

/// A Rust type that is a scalar of a schema's own, and says so itself: the scalar's name,
/// how a value that a request gives is read as it, and how it is written. `derive(Scalar)`
/// writes what makes such a type the result of a field and an argument
/// ([`OutputType`](crate::OutputType), [`InputType`](crate::InputType),
/// [`Output`](crate::Output)); this is written by hand, since only the type knows what its
/// values are.
///
/// What is given for the scalar is read when a request is checked, before anything runs: a
/// variable or a value in the document that [`read`](ScalarType::read) refuses is refused
/// with the request, and with what `read` says is wrong. (A value that is written with a
/// variable inside it, for a scalar that takes lists or objects, is read when the variable
/// has its value: what `read` refuses then is an error of the field.)
///
/// ```
/// use manifold::engine::{Flow, Sink};
/// use manifold::{Object, Reply, Request, Scalar, ScalarType, Schema, Value, resolvers};
///
/// /// A whole number of cents.
/// #[derive(Scalar, Clone)]
/// struct Cents(i64);
///
/// impl ScalarType for Cents {
///     const NAME: &'static str = "Cents";
///
///     fn read(value: &Value) -> Result<Cents, String> {
///         value.as_i32().map(|cents| Cents(cents.into())).ok_or("it is not a whole number of cents".to_owned())
///     }
///
///     fn write(&self, sink: &mut Sink) -> Flow {
///         sink.int(self.0)
///     }
/// }
///
/// #[derive(Object)]
/// struct Query { price: Cents }
///
/// #[resolvers]
/// impl Query {
///     fn doubled(&self, price: Cents) -> Cents {
///         Cents(price.0 * 2)
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let service = b.build()?.serve().query(Query { price: Cents(250) }).build()?;
///
/// let document = "query ($price: Cents!) { price doubled(price: $price) }";
/// let reply = pollster(service.execute(document, None, Some(r#"{ "price": 4 }"#), Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"price":250,"doubled":8}}"#);
///
/// // What the scalar does not read is refused with the request, and nothing runs.
/// let reply = pollster(service.execute(document, None, Some(r#"{ "price": "a lot" }"#), Request::default()));
/// assert!(matches!(reply, Reply::Refused(_)));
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
///
/// The types of some common crates are scalars already, each with a feature
/// ([the list](crate#scalars-of-other-crates)).
pub trait ScalarType: Sized + 'static {
    /// The name of the scalar in a schema, unless the schema gives it another
    /// ([`SchemaBuilder::register_scalar_as`]).
    const NAME: &'static str;

    /// The URL of the text that says what the scalar's values are and how they are written. The
    /// schema says it with `@specifiedBy`, and a client finds it by introspection.
    ///
    /// Two Rust types that have one name and one such URL are one scalar, and a schema may have
    /// both. What one of the two reads is a value of it then, and where that is given to the other,
    /// which does not read it, it is an error of the field.
    const SPECIFIED_BY: Option<&'static str> = None;

    /// The scalar's description. `derive(Scalar)` takes it from the documentation of the type,
    /// which comes before this.
    const DESCRIPTION: Option<&'static str> = None;

    /// Reads a value that was given for the scalar, or says what is wrong with it. The
    /// value is as it was given: a number, a string, a list or an object of the schema's
    /// language, and not null.
    fn read(value: &Value) -> Result<Self, String>;

    /// Writes the value: one leaf, as any of the sink's leaves, or as JSON.
    fn write(&self, sink: &mut engine::Sink) -> engine::Flow;
}

/// A Rust enum that is a union of a schema, and says so itself: the union's name, its object
/// types, and which of them a value is an object of. `derive(Union)` writes this for an enum
/// whose values each hold a row of one object type, by reference or by value, and makes the
/// enum the type of a field that returns it ([`OutputType`](crate::OutputType)).
///
/// A field of the union then returns a value of the enum, alone or in an `Option`, a
/// `Result` or a `Vec`, where without one it returns the rows themselves, each made the
/// engine's object ([`Member`]). By reference the enum is taken as well, as a struct that
/// keeps one lends it: `&Found`, `&[Found]`, `Vec<&Found>`.
///
/// A builder is told of such a type by [`SchemaBuilder::register_union`], once.
///
/// ```
/// use manifold::{Object, Request, Schema, Union, resolvers};
///
/// #[derive(Object)]
/// struct User { name: String }
///
/// #[derive(Object)]
/// struct Post { title: String }
///
/// /// What a search finds.
/// #[derive(Union)]
/// enum Found<'a> {
///     User(&'a User),
///     Post(&'a Post),
/// }
///
/// #[derive(Object)]
/// struct Query {
///     #[graphql(skip)]
///     users: Vec<User>,
///     #[graphql(skip)]
///     posts: Vec<Post>,
/// }
///
/// #[resolvers]
/// impl Query {
///     fn search(&self, word: &str) -> Vec<Found<'_>> {
///         let users = self.users.iter().filter(|user| user.name.contains(word)).map(Found::User);
///         users.chain(self.posts.iter().filter(|post| post.title.contains(word)).map(Found::Post)).collect()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let query = Query { users: vec![User { name: "Ada".into() }], posts: vec![Post { title: "Adages".into() }, Post { title: "Notes".into() }] };
/// let service = b.build()?.serve().query(query).build()?;
///
/// let document = r#"{ search(word: "Ada") { __typename ... on User { name } ... on Post { title } } }"#;
/// let reply = pollster(service.execute(document, None, None, Request::default()));
/// assert_eq!(
///     String::from_utf8(reply.to_json())?,
///     r#"{"data":{"search":[{"__typename":"User","name":"Ada"},{"__typename":"Post","title":"Adages"}]}}"#
/// );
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
pub trait UnionType: Sized + OutputType<Kind = Member> {
    /// The name of the union in a schema.
    const NAME: &'static str;

    /// Adds the union's object types to `schema`, on the union `this`
    /// ([`SchemaBuilder::member`]).
    fn members(schema: &mut SchemaBuilder, this: Type<Member>);

    /// Yields the object that this value is: a row of one of the union's object types, as
    /// a field of the union yields one ([`Yielded`](crate::Yielded) for [`Member`]).
    fn yield_object<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a;

    /// The same of a value that is lent: the row that it holds is lent in turn.
    fn lend_object<'a>(&'a self, out: Yield<'_, 'a>) -> Flow;
}

/// A Rust enum that is an interface of a schema, and says so itself: the interface's name,
/// the object types that implement it, its fields, and which object a value holds.
/// `derive(Interface)` writes this for an enum whose values each hold a row of one object
/// type, by reference or by value, and makes the enum the type of a field that returns it
/// ([`OutputType`](crate::OutputType)).
///
/// The fields of the interface are fields that its object types have, by name: the
/// interface has each as the first of its object types has it, with that type, those
/// arguments, that description and that deprecation ([`SchemaBuilder::declare_like`]). The
/// others have it as the specification lets an object type have a field of its interface:
/// with a type that can stand for the interface's, `Int!` for `Int`, and with arguments
/// besides that need not be given. So the object type that has the field most loosely
/// goes first; a schema in which one of the others does not fit is refused.
///
/// A builder is told of such a type by [`SchemaBuilder::register_interface`], once.
///
/// ```
/// use manifold::{Interface, Object, Request, Schema, resolvers};
///
/// #[derive(Object)]
/// struct User { id: i32, name: String }
///
/// #[derive(Object)]
/// struct Post { id: i32, title: String }
///
/// /// What has an id.
/// #[derive(Interface)]
/// #[graphql(fields = ["id"])]
/// enum Node<'a> {
///     User(&'a User),
///     Post(&'a Post),
/// }
///
/// #[derive(Object)]
/// struct Query {
///     #[graphql(skip)]
///     users: Vec<User>,
///     #[graphql(skip)]
///     posts: Vec<Post>,
/// }
///
/// #[resolvers]
/// impl Query {
///     fn node(&self, id: i32) -> Option<Node<'_>> {
///         let user = self.users.iter().find(|user| user.id == id).map(Node::User);
///         user.or_else(|| self.posts.iter().find(|post| post.id == id).map(Node::Post))
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let schema = b.build()?;
/// let node = schema.definition().type_named("Node").unwrap();
/// assert_eq!(schema.definition().written(node.field("id").unwrap().ty()).to_string(), "Int!");
///
/// let query = Query { users: vec![User { id: 1, name: "Ada".into() }], posts: vec![Post { id: 2, title: "Notes".into() }] };
/// let service = schema.serve().query(query).build()?;
/// let document = "{ a: node(id: 1) { id ... on User { name } } b: node(id: 2) { id __typename } c: node(id: 3) { id } }";
/// let reply = pollster(service.execute(document, None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"a":{"id":1,"name":"Ada"},"b":{"id":2,"__typename":"Post"},"c":null}}"#);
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
pub trait InterfaceType: Sized + OutputType<Kind = Member> {
    /// The name of the interface in a schema.
    const NAME: &'static str;

    /// Says on `schema` which object types implement the interface `this`
    /// ([`SchemaBuilder::implement`]) and what its fields are
    /// ([`SchemaBuilder::declare`], [`SchemaBuilder::declare_like`]).
    fn declare(schema: &mut SchemaBuilder, this: Type<Member>);

    /// Yields the object that this value is: a row of one of the object types that
    /// implement the interface, as a field of the interface yields one
    /// ([`Yielded`](crate::Yielded) for [`Member`]).
    fn yield_object<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a;

    /// The same of a value that is lent: the row that it holds is lent in turn.
    fn lend_object<'a>(&'a self, out: Yield<'_, 'a>) -> Flow;
}

/// A Rust struct that is an input object of a schema, and says so itself: the type's name,
/// and its fields. `derive(InputObject)` writes this, with how a value that a request gives
/// is read as the struct ([`InputType`](crate::InputType)).
///
/// A builder is told of such a type by [`SchemaBuilder::register_input_object`], once,
/// however many arguments and fields of other input objects are of it.
///
/// ```
/// use manifold::{InputObject, Object, Request, Schema, resolvers};
///
/// /// Which posts are wanted.
/// #[derive(InputObject, Clone)]
/// struct Filter {
///     /// A word that the title has.
///     word: Option<String>,
///     #[graphql(default = 1)]
///     min_length: i32,
/// }
///
/// #[derive(Object)]
/// struct Query { titles: Vec<String> }
///
/// #[resolvers]
/// impl Query {
///     fn posts(&self, filter: Filter) -> Vec<&str> {
///         let wanted = |title: &&String| title.len() as i32 >= filter.min_length && filter.word.as_ref().is_none_or(|word| title.contains(word));
///         self.titles.iter().filter(wanted).map(String::as_str).collect()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let schema = b.build()?;
/// assert_eq!(schema.definition().type_named("Filter").unwrap().input_fields().len(), 2);
///
/// let service = schema.serve().query(Query { titles: vec!["Notes".into(), "On".into(), "Notable".into()] }).build()?;
/// let document = r#"{ posts(filter: { word: "Not", minLength: 6 }) all: posts(filter: {}) }"#;
/// let reply = pollster(service.execute(document, None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"posts":["Notable"],"all":["Notes","On","Notable"]}}"#);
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
pub trait InputObjectType: Sized + 'static {
    /// The name of the input object in a schema.
    const NAME: &'static str;

    /// Adds the type's fields to `schema`, on the input object `this`, each with what is
    /// said of it ([`SchemaBuilder::input_field`], or the draft of the type in
    /// [`SchemaBuilder::data`]).
    fn fields(schema: &mut SchemaBuilder, this: Type<InputObject>);
}

/// The arguments of a field as one Rust value: what a resolver takes as
/// [`Args<A>`](crate::Args).
///
/// It says two things: what the arguments are, for the schema, and how the value is read
/// from the arguments a request gives, which arrive by name and as values of their declared
/// types ([`ArgumentSet`]). For a method that takes its arguments by name, `#[resolvers]`
/// writes both; for a struct of one's own `derive(Arguments)` does, or they are written by
/// hand, as below.
///
/// ```
/// use manifold::{ArgumentList, ArgumentSet, Arguments, INT, SchemaBuilder};
///
/// struct Page { first: i32, after: Option<i32> }
///
/// impl Arguments for Page {
///     fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
///         arguments.argument_or("first", INT.non_null(), 10).argument("after", INT);
///     }
///
///     fn read(arguments: &ArgumentSet) -> Result<Page, String> {
///         let first = arguments.get("first").and_then(|first| first.as_i32()).ok_or("`first` is not there")?;
///         Ok(Page { first, after: arguments.get("after").and_then(|after| after.as_i32()) })
///     }
/// }
/// ```
///
/// Derived, with a resolver that takes it:
///
/// ```
/// use manifold::{Args, Arguments, Object, Request, Schema, resolvers};
///
/// #[derive(Arguments)]
/// struct Page {
///     /// How many numbers are wanted.
///     #[graphql(default = 2)]
///     first: i32,
///     after: Option<i32>,
/// }
///
/// #[derive(Object)]
/// struct Query { numbers: Vec<i32> }
///
/// #[resolvers]
/// impl Query {
///     fn page(&self, Args(page): Args<Page>) -> Vec<i32> {
///         let after = page.after.map_or(0, |after| after as usize);
///         self.numbers.iter().skip(after).take(page.first as usize).copied().collect()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let service = b.build()?.serve().query(Query { numbers: vec![1, 2, 3, 4] }).build()?;
///
/// let reply = pollster(service.execute("{ page(after: 1) all: page(first: 10) }", None, None, Request::default()));
/// assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"page":[2,3],"all":[1,2,3,4]}}"#);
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
pub trait Arguments: Sized + Send + Sync + 'static {
    /// Says what the arguments are: each with its name and its type, and its default if it
    /// has one. `schema` is there for the types that are not built in.
    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList);

    /// Reads the value from the arguments of one request. They are values of the types that
    /// [`declare`](Arguments::declare) gave them. What this refuses fails the field, with
    /// what it says, and the resolver is not called.
    fn read(arguments: &ArgumentSet) -> Result<Self, String>;
}

/// The arguments by name are arguments as one value too: the set as it is, with nothing
/// declared for it. So a field's arguments may be declared one by one
/// ([`FieldBuilder::argument`]) and read from `Args<ArgumentSet>`.
impl Arguments for ArgumentSet {
    fn declare(_: &mut SchemaBuilder, _: &mut ArgumentList) {}

    fn read(arguments: &ArgumentSet) -> Result<Self, String> {
        Ok(arguments.clone())
    }
}

/// The arguments of one field, while they are declared.
#[derive(Default)]
pub struct ArgumentList {
    arguments: Vec<Given>,
}

impl ArgumentList {
    /// An argument that has no default.
    pub fn argument<K: InputKind>(&mut self, name: &str, ty: Type<K>) -> &mut Self {
        self.arguments.push(Given { name: name.into(), ty: ty.ty, builder: ty.builder, default: None, description: None, directives: Vec::new() });
        self
    }

    /// An argument with the value that stands where none is given.
    pub fn argument_or<K: InputKind>(&mut self, name: &str, ty: Type<K>, default: impl Into<Value>) -> &mut Self {
        self.argument(name, ty);
        self.arguments.last_mut().expect("just pushed").default = Some(default.into());
        self
    }

    /// Says what the argument named `name` is, for those who read the schema. Panics if no
    /// such argument was added.
    #[track_caller]
    pub fn describe(&mut self, name: &str, text: &str) -> &mut Self {
        named(&mut self.arguments, name).description = Some(text.into());
        self
    }

    /// Applies `directives` to the argument named `name`. Panics if no such argument was
    /// added.
    #[track_caller]
    pub fn apply(&mut self, name: &str, directives: impl IntoIterator<Item = Directive>) -> &mut Self {
        named(&mut self.arguments, name).directives.extend(directives);
        self
    }
}

/// The argument named `name`, to say more of it.
#[track_caller]
fn named<'a>(arguments: &'a mut [Given], name: &str) -> &'a mut Given {
    match arguments.iter_mut().rev().find(|argument| &*argument.name == name) {
        Some(argument) => argument,
        None => panic!("no argument named `{name}` was added before something is said of it"),
    }
}

/// An argument, or a field of an input object, as it was declared.
#[derive(Clone)]
struct Given {
    name: Box<str>,
    ty: TypeRef,
    builder: u32,
    default: Option<Value>,
    description: Option<Box<str>>,
    directives: Vec<Directive>,
}

impl Given {
    /// Gives the argument that `draft` is what was said of it.
    fn put(&self, mut draft: data::InputValueDraft<'_>, directives: Vec<Known>) {
        for known in directives {
            known.give(draft.apply(known.id()));
        }
        if let Some(default) = &self.default {
            draft = draft.default_value(default.clone());
        }
        if let Some(description) = &self.description {
            let _ = draft.description(description);
        }
    }
}

/// What says whether a value is one that a Rust type reads, and what is wrong with it if not.
type Reader = fn(&Value) -> Result<(), String>;

/// What gives a kernel map the rows of one object type.
type Rows = Box<dyn FnOnce(&mut KernelMapBuilder)>;

/// What tells a kernel map how the arguments of one field are read.
type Reads = Box<dyn FnOnce(&mut KernelMapBuilder, data::FieldId)>;

/// A field as it was declared, to be put into the schema and the kernel map when both are
/// built.
struct Declared {
    on: TypeId,
    name: Box<str>,
    ty: TypeRef,
    description: Option<Box<str>>,
    deprecation: Option<Box<str>>,
    directives: Vec<Directive>,
    arguments: Vec<Given>,
    /// What resolves it. An interface's field has none.
    kernel: Option<Kernel>,
    /// For a field of the subscription type: what opens a subscription to it.
    source: Option<Kernel>,
    /// Tells the kernel map what the kernel reads its arguments as, if not by name.
    reads: Option<Reads>,
    cost: u32,
    /// What has to say yes before the field is read.
    rules: Vec<Standing>,
}

/// Builds a schema and its code together: types with the Rust types of their rows, and
/// fields with the resolvers that answer them.
///
/// ```
/// use manifold::{STRING, Schema, by_ref};
///
/// struct Query { me: User }
/// struct User { name: String, posts: Vec<Post> }
/// struct Post { title: String }
///
/// let mut b = Schema::builder();
/// let (query, user, post) = (b.object::<Query>("Query"), b.object::<User>("User"), b.object::<Post>("Post"));
/// b.field(query, "me", user.non_null(), by_ref(|query: &Query| &query.me));
/// b.field(user, "name", STRING.non_null(), by_ref(|user: &User| &user.name));
/// b.field(user, "posts", post.non_null().list().non_null(), by_ref(|user: &User| &user.posts));
/// b.field(post, "title", STRING.non_null(), by_ref(|post: &Post| &post.title));
/// let schema = b.build()?;
///
/// assert_eq!(schema.definition().type_named("User").unwrap().fields().len(), 2);
/// # Ok::<(), manifold::SchemaError>(())
/// ```
///
/// The object type named `Query` is where queries start, and `Mutation` where mutations
/// do, unless [`query`](SchemaBuilder::query) and [`mutation`](SchemaBuilder::mutation) say
/// otherwise.
pub struct SchemaBuilder {
    number: u32,
    data: data::SchemaBuilder,
    /// The schema that files say, if there are any: what is served, and what `data` is held to.
    /// Then `data` has its types by the same numbers.
    contract: Option<data::SchemaBuilder>,
    /// What the files have and the code does not yet: an object type, or a field of one.
    missing: Vec<String>,
    /// Gives the kernel map the rows of each object type.
    rows: Vec<Rows>,
    fields: Vec<Declared>,
    /// The type of each Rust type that was registered as one, by the kind of type it was
    /// registered as: an object type, an enum, a scalar or an input object. One Rust type
    /// may be an object type and an input object.
    registered: HashMap<(std::any::TypeId, TypeKind), TypeId>,
    /// The Rust type that each type was registered as first, by the name of the type, and where
    /// it says that it is specified, if it is a scalar that says so.
    named: HashMap<Box<str>, (&'static str, Option<&'static str>)>,
    /// What reads a value of each scalar that has Rust types, of which there may be several, or
    /// `None` if the scalar was given a check.
    readers: HashMap<TypeId, Option<Vec<Reader>>>,
    /// The name of each scalar that says where it is specified, by its own name and that, and
    /// whether the name was given to it: several Rust types may be the one scalar.
    scalars: HashMap<(&'static str, &'static str), (Box<str>, bool)>,
    /// The union or the interface of each Rust type that was registered as one, by its name
    /// in the schema and its own name: such a type may borrow, and then has no identity to
    /// be known by. Two types that come to one name in the schema are two types of it, and
    /// the schema says that the name is defined twice.
    unions: HashMap<(&'static str, &'static str), TypeId>,
    /// The fields that an interface has as an object type has them: the interface, the
    /// field's name, the object type. They are declared when the schema is built, when the
    /// object type has all its fields.
    alike: Vec<(TypeId, Box<str>, TypeId)>,
    introspection: bool,
    /// The rules of types, and those that directives stand for. Each field has its own.
    rules: rule::Given,
    /// The directives that are to be defined for their rules, each with the arguments that those take.
    enforced: Vec<(Box<str>, Vec<Given>)>,
    /// The directives of the files that do nothing here.
    ignored: Vec<String>,
}

impl Default for SchemaBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaBuilder {
    pub fn new() -> Self {
        static BUILDERS: AtomicU32 = AtomicU32::new(1);
        SchemaBuilder {
            number: BUILDERS.fetch_add(1, Relaxed),
            data: data::Schema::builder(),
            contract: None,
            missing: Vec::new(),
            rows: Vec::new(),
            fields: Vec::new(),
            registered: HashMap::new(),
            named: HashMap::new(),
            readers: HashMap::new(),
            scalars: HashMap::new(),
            unions: HashMap::new(),
            alike: Vec::new(),
            introspection: true,
            rules: rule::Given::default(),
            enforced: Vec::new(),
            ignored: Vec::new(),
        }
    }

    fn handle<K>(&self, id: TypeId) -> Type<K> {
        Type { ty: TypeRef::new(id), builder: self.number, kind: PhantomData }
    }

    /// Checks that a type is one of this builder's.
    #[track_caller]
    fn own(&self, builder: u32) {
        assert!(builder == 0 || builder == self.number, "this type belongs to another builder");
    }

    /// Defines a type of the code.
    fn define(&mut self, kind: TypeKind, name: &str) -> data::TypeDraft<'_> {
        self.data().define(kind, name)
    }

    /// Takes the schema from files: each a name, which an error in it is to have, and its text in
    /// the type system's language. In what order they come, and what is in which, says nothing.
    ///
    /// The schema that is built is then the one of the files, with their descriptions, defaults
    /// and directives, and the Rust types are what stands behind it. They are added as they are
    /// without files, and say nothing of the schema that the files do not: whatever does not fit
    /// is an error of [`build`](SchemaBuilder::build), all of it together, each with its place in
    /// the files:
    ///
    /// - a field, an argument, a value of an enum, or an object type of a union or an interface
    ///   that only the one or only the other has, and a Rust type that the files do not have;
    /// - a field that may be null where the files say that it is not. The other way round it fits:
    ///   `String` for a nullable `String`;
    /// - an argument, or a field of an input object, that does not take null where the files let
    ///   it be null or left out. A nullable one is read by an `Option`, also if it has a default,
    ///   since null can be given for it;
    /// - a default that the files do not have. In Rust it need not be said again;
    /// - a directive that the files apply and that has no rule ([`directive`](SchemaBuilder::directive)), unless
    ///   it is said to be [`ignored`](SchemaBuilder::ignored).
    ///
    /// Descriptions, deprecations and directives of the Rust types are not looked at, nor are the
    /// fields that an interface has there.
    ///
    /// ```
    /// use manifold::{Id, Object, Schema, resolvers};
    ///
    /// let user = r#"
    ///     type Query { user(id: ID!): User }
    ///     "Somebody who writes."
    ///     type User { id: ID!  name: String }
    /// "#;
    /// let post = "
    ///     extend type User { posts(first: Int! = 10): [Post!]! }
    ///     type Post { title: String! }
    /// ";
    ///
    /// #[derive(Object)]
    /// struct Query;
    ///
    /// #[resolvers]
    /// impl Query {
    ///     fn user(&self, id: Id) -> Option<User> {
    ///         (id.0 == "1").then(|| User { id, name: "Ada".into(), posts: vec![Post { title: "Notes".into() }] })
    ///     }
    /// }
    ///
    /// #[derive(Object)]
    /// struct User { id: Id, name: String, #[graphql(skip)] posts: Vec<Post> }
    ///
    /// #[resolvers]
    /// impl User {
    ///     fn posts(&self, first: u32) -> &[Post] {
    ///         &self.posts[..self.posts.len().min(first as usize)]
    ///     }
    /// }
    ///
    /// #[derive(Object)]
    /// struct Post { title: String }
    ///
    /// let mut b = Schema::builder();
    /// b.files([("user.graphql", user), ("post.graphql", post)]);
    /// b.register::<Query>();
    /// let schema = b.build()?;
    /// assert_eq!(schema.definition().type_named("User").unwrap().description(), Some("Somebody who writes."));
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    ///
    /// The files come first: the types that they have are known by them from then on. What is
    /// returned is the schema of the files as data, as [`data`](SchemaBuilder::data) is the one of
    /// the Rust types, for what else there is to say of it: to define a directive that they use, or
    /// to let an extension of what nothing defines be its definition, as some tools do
    /// ([`extensions_define`](data::SchemaBuilder::extensions_define)).
    ///
    /// # Panics
    ///
    /// If this builder has been given a type already.
    #[track_caller]
    pub fn files<N: AsRef<str>, T: AsRef<str>>(&mut self, files: impl IntoIterator<Item = (N, T)>) -> &mut data::SchemaBuilder {
        let contract = self.contract.get_or_insert_with(data::Schema::builder);
        // A type that the code has besides took a number that the next one of the files would have.
        assert!(contract.names().len() >= self.data.names().len(), "the files of a schema come before the Rust types that stand behind it");
        contract.files(files)
    }

    /// Says what the [`files`](SchemaBuilder::files) have and the Rust types do not yet: an object
    /// type, by its name, or a field of one, `User.posts`. So a server can run before all of it is
    /// written, with the whole schema for its clients to see. What is missing fails for who asks
    /// for it, with an error that says so, and the rest is answered.
    ///
    /// An object type that is missing has no Rust type. The unions and the interfaces that it is
    /// in go without it. Types that only missing fields lead to need not be named.
    ///
    /// A directive whose [rule](SchemaBuilder::directive) is missing is named with its `@`, `@hasRole`. What the
    /// files apply it to is then kept from everybody, until it has one.
    ///
    /// This is a list of what is left to do, and is held to that: what is missing and not named is
    /// an error of [`build`](SchemaBuilder::build), and so is what is named and is there.
    ///
    /// ```
    /// use manifold::{Object, Request, Schema};
    ///
    /// #[derive(Object)]
    /// struct Query { name: String }
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut b = Schema::builder();
    /// b.files([("schema.graphql", "type Query { name: String! search: [Found] } union Found = Book type Book { title: String }")]);
    /// b.missing(["Query.search"]);
    /// b.register::<Query>();
    /// let service = b.build()?.serve().query(Query { name: "Ada".into() }).build()?;
    ///
    /// let reply = pollster(service.execute("{ name search { __typename } }", None, None, Request::default()));
    /// assert_eq!(
    ///     String::from_utf8(reply.to_json())?,
    ///     r#"{"errors":[{"message":"nothing resolves `Query.search` yet","locations":[{"line":1,"column":8}],"path":["search"]}],"data":{"name":"Ada","search":null}}"#
    /// );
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
    pub fn missing<N: AsRef<str>>(&mut self, names: impl IntoIterator<Item = N>) -> &mut Self {
        self.missing.extend(names.into_iter().map(|name| name.as_ref().to_owned()));
        self
    }

    /// An object type named `name`, whose objects are rows of the Rust type `P`.
    pub fn object<P: AnyRow>(&mut self, name: &str) -> Type<Object<P>> {
        let id = self.define(TypeKind::Object, name).id();
        self.rows.push(Box::new(move |map| _ = map.rows::<P>(id)));
        self.handle(id)
    }

    /// The type named `name`, if another Rust type than `T` is that already. This is then said
    /// to be wrong, once, and nothing is to be added for `T`: it would be said of each value
    /// and field that the two have in common.
    fn taken<T: ?Sized>(&mut self, name: &str) -> Option<TypeId> {
        let rust = std::any::type_name::<T>();
        let (other, _) = *self.named.entry(name.into()).or_insert((rust, None));
        if other == rust {
            return None;
        }
        self.data.refuse(format!("type `{name}` is two Rust types, `{other}` and `{rust}`: one of them has to have another name"));
        Some(self.data.named(name))
    }

    /// The object type that the Rust type `T` is the rows of, with the fields `T` says it
    /// has. The first time this is asked for a type, the type is added to the schema; after
    /// that, the same type is returned.
    pub fn register<T: ObjectType>(&mut self) -> Type<Object<T>> {
        if let Some(&id) = self.registered.get(&(std::any::TypeId::of::<T>(), TypeKind::Object)) {
            return self.handle(id);
        }
        if let Some(id) = self.taken::<T>(T::NAME) {
            self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::Object), id);
            return self.handle(id);
        }
        let this = self.object::<T>(T::NAME);
        // Known before its fields are added, which may be of this very type.
        self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::Object), this.id());
        T::fields(self, this);
        this
    }

    /// An interface named `name`, whose object types have rows of Rust types of their own.
    /// A field of this type yields a row of any of them ([`Member`]).
    pub fn interface(&mut self, name: &str) -> Type<Member> {
        let id = self.define(TypeKind::Interface, name).id();
        self.handle(id)
    }

    /// An interface named `name`, whose object types all have rows of the Rust type `C`,
    /// each row saying which of them it is ([`Typed`]).
    pub fn interface_of<C: Typed>(&mut self, name: &str) -> Type<OneOf<C>> {
        let id = self.define(TypeKind::Interface, name).id();
        self.handle(id)
    }

    /// A union named `name`, whose object types have rows of Rust types of their own. They
    /// are added with [`member`](SchemaBuilder::member). A field of this type yields a row
    /// of any of them ([`Member`]).
    pub fn union(&mut self, name: &str) -> Type<Member> {
        let id = self.define(TypeKind::Union, name).id();
        self.handle(id)
    }

    /// The union that the Rust type `U` is the values of, with the object types `U` says it
    /// has. The first time this is asked for a type, the union is added to the schema; after
    /// that, the same one is returned.
    pub fn register_union<U: UnionType>(&mut self) -> Type<Member> {
        if let Some(&id) = self.unions.get(&(U::NAME, std::any::type_name::<U>())) {
            return self.handle(id);
        }
        if let Some(id) = self.taken::<U>(U::NAME) {
            self.unions.insert((U::NAME, std::any::type_name::<U>()), id);
            return self.handle(id);
        }
        let this = self.union(U::NAME);
        // Known before its object types are added, which may have fields of this very type.
        self.unions.insert((U::NAME, std::any::type_name::<U>()), this.id());
        U::members(self, this);
        this
    }

    /// The interface that the Rust type `I` is the values of, with the object types and the
    /// fields `I` says it has. The first time this is asked for a type, the interface is
    /// added to the schema; after that, the same one is returned.
    pub fn register_interface<I: InterfaceType>(&mut self) -> Type<Member> {
        if let Some(&id) = self.unions.get(&(I::NAME, std::any::type_name::<I>())) {
            return self.handle(id);
        }
        if let Some(id) = self.taken::<I>(I::NAME) {
            self.unions.insert((I::NAME, std::any::type_name::<I>()), id);
            return self.handle(id);
        }
        let this = self.interface(I::NAME);
        // Known before its object types are added, which may have fields of this very type.
        self.unions.insert((I::NAME, std::any::type_name::<I>()), this.id());
        I::declare(self, this);
        this
    }

    /// A union named `name`, whose object types all have rows of the Rust type `C`, each row
    /// saying which of them it is ([`Typed`]). They are added with
    /// [`member`](SchemaBuilder::member).
    pub fn union_of<C: Typed>(&mut self, name: &str) -> Type<OneOf<C>> {
        let id = self.define(TypeKind::Union, name).id();
        self.handle(id)
    }

    /// Says that the object type `object` is one of the union `union`:
    /// `b.member(result, user).member(result, post)`.
    #[track_caller]
    pub fn member<U: Declares, P>(&mut self, union: Type<U>, object: Type<Object<P>>) -> &mut Self {
        self.own(union.builder);
        self.own(object.builder);
        let _ = self.data.ty(union.id()).member(object.id());
        self
    }

    /// Says that the type `ty`, an object type or an interface, implements `interface`:
    /// `b.implement(user, node)`.
    #[track_caller]
    pub fn implement<K, I: Declares>(&mut self, ty: Type<K>, interface: Type<I>) -> &mut Self {
        self.own(ty.builder);
        self.own(interface.builder);
        let _ = self.data.ty(ty.id()).implement(interface.id());
        self
    }

    /// A scalar of the schema's own, named `name`. What a resolver writes for it is whatever
    /// its code makes of it, and so is what a request gives for it, unless the scalar is
    /// given a check ([`check`](SchemaBuilder::check)).
    pub fn scalar(&mut self, name: &str) -> Type<Leaf> {
        let id = self.define(TypeKind::Scalar, name).id();
        self.handle(id)
    }

    /// Gives the scalar `scalar` the code that says whether a value is one of its values,
    /// and what is wrong with one that is not. What a request gives for the scalar is then
    /// held to it before anything runs, and so is what the schema itself has for it as a
    /// default. It takes the place of what the scalar's Rust types read, if it has any. For a type
    /// that is not a scalar of the schema's own, this is an error of the schema.
    #[track_caller]
    pub fn check(&mut self, scalar: Type<Leaf>, check: impl Fn(&Value) -> Result<(), String> + Send + Sync + 'static) -> &mut Self {
        self.own(scalar.builder);
        // From now on it is for this to say, also when another Rust type of the scalar is added.
        self.readers.insert(scalar.id(), None);
        let _ = self.data.ty(scalar.id()).check(check);
        self
    }

    /// The scalar that the Rust type `T` is the values of, read as `T` reads them. The
    /// first time this is asked for a type, the scalar is added to the schema; after that,
    /// the same one is returned.
    pub fn register_scalar<T: ScalarType>(&mut self) -> Type<Leaf> {
        let name = match T::SPECIFIED_BY {
            // Another Rust type of the scalar may have been given another name for it.
            Some(url) => self.scalars.entry((T::NAME, url)).or_insert_with(|| (T::NAME.into(), false)).0.clone(),
            None => T::NAME.into(),
        };
        self.add_scalar::<T>(&name)
    }

    /// The scalar that the values of the Rust type `T` are of, under another name than the type
    /// has for it: for a type of another crate, whose name is neither its own nor the
    /// application's to say.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use manifold::{Object, Schema};
    ///
    /// #[derive(Object)]
    /// struct Query { uptime: Duration }
    ///
    /// let mut b = Schema::builder();
    /// b.register_scalar_as::<Duration>("TimeSpan");
    /// b.register::<Query>();
    /// let schema = b.build()?;
    /// assert!(schema.definition().to_string().contains("uptime: TimeSpan!"));
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    ///
    /// It comes before the types that have a value of `T` in them, and after the
    /// [`files`](SchemaBuilder::files), if there are any. Other Rust types that are
    /// [the same scalar](ScalarType::SPECIFIED_BY) have the name too, the first if several were given,
    /// unless they are given one of their own. Once a type has used the name that the scalar has by
    /// itself, to give it another is an error of [`build`](SchemaBuilder::build).
    ///
    /// A Rust type has one name in a schema. For two scalars with values of one Rust type, one of
    /// them has a type of your own.
    pub fn register_scalar_as<T: ScalarType>(&mut self, name: &str) -> Type<Leaf> {
        let said = T::SPECIFIED_BY.map(|url| self.scalars.entry((T::NAME, url)).or_insert_with(|| (name.into(), true)));
        // A name that nobody gave is there because a Rust type of the scalar was used.
        let used = said.filter(|(_, given)| !*given).map(|(used, _)| used.to_string());
        let own = self.registered.get(&(std::any::TypeId::of::<T>(), TypeKind::Scalar)).map(|&id| self.data.name(id).to_owned());
        if let Some(known) = own.or(used).filter(|known| known != name) {
            let rust = std::any::type_name::<T>();
            self.data.refuse(format!("`{rust}` is the scalar `{known}` already, and cannot be `{name}` too: another name is given before the scalar is used"));
            return self.add_scalar::<T>(&known);
        }
        self.add_scalar::<T>(name)
    }

    pub(crate) fn is_built_in(&self, scalar: Type<Leaf>) -> bool {
        BUILT_IN.iter().any(|ty| ty.id() == scalar.id())
    }

    /// The scalar of the Rust type `T`, which is added as `name` if the type has none yet.
    fn add_scalar<T: ScalarType>(&mut self, name: &str) -> Type<Leaf> {
        let (key, rust) = ((std::any::TypeId::of::<T>(), TypeKind::Scalar), std::any::type_name::<T>());
        if let Some(&id) = self.registered.get(&key) {
            return self.handle(id);
        }
        if let Some(built_in) = BUILT_IN.iter().find(|ty| self.data.name(ty.id()) == name) {
            self.data.refuse(format!("`{name}` is built in, and `{rust}` is no type of it: a field returns one that is, as an `Id` is for `ID`"));
            self.registered.insert(key, built_in.id());
            return self.handle(built_in.id());
        }
        let same = T::SPECIFIED_BY.is_some() && self.named.get(name).is_some_and(|(_, specified)| *specified == T::SPECIFIED_BY);
        let taken = if same { None } else { self.taken::<T>(name) };
        let id = match (taken, same) {
            (Some(id), _) => id,
            (None, true) => self.data.named(name),
            (None, false) => {
                self.named.insert(name.into(), (rust, T::SPECIFIED_BY));
                let mut draft = self.define(TypeKind::Scalar, name);
                if let Some(url) = T::SPECIFIED_BY {
                    draft = draft.specified_by(url);
                }
                if let Some(description) = T::DESCRIPTION {
                    draft = draft.description(description);
                }
                draft.id()
            }
        };
        // Whichever type comes first: what another one reads is not to be refused for it.
        if let (None, Some(readers)) = (taken, self.readers.entry(id).or_insert_with(|| Some(Vec::new()))) {
            readers.push(|value| T::read(value).map(drop));
            let readers = readers.clone();
            let _ = self.data.ty(id).check(move |value| {
                let refused = readers[0](value);
                if refused.is_ok() || readers[1..].iter().any(|read| read(value).is_ok()) { Ok(()) } else { refused }
            });
        }
        self.registered.insert(key, id);
        self.handle(id)
    }

    /// The enum that the Rust type `T` is the values of, with the values `T` says it has.
    /// The first time this is asked for a type, the enum is added to the schema; after
    /// that, the same one is returned.
    pub fn register_enum<T: EnumType>(&mut self) -> Type<Leaf> {
        if let Some(&id) = self.registered.get(&(std::any::TypeId::of::<T>(), TypeKind::Enum)) {
            return self.handle(id);
        }
        if let Some(id) = self.taken::<T>(T::NAME) {
            self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::Enum), id);
            return self.handle(id);
        }
        let id = self.define(TypeKind::Enum, T::NAME).id();
        self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::Enum), id);
        let this = self.handle(id);
        T::values(self, this);
        this
    }

    /// An enum named `name`, with `values`. A resolver returns the name of one of them as a
    /// string, and a name that the enum has not is an error of the field.
    pub fn enumeration<'v>(&mut self, name: &str, values: impl IntoIterator<Item = &'v str>) -> Type<Leaf> {
        let mut draft = self.define(TypeKind::Enum, name);
        for value in values {
            draft.value(value);
        }
        let id = draft.id();
        self.handle(id)
    }

    /// An input object named `name`. Its fields are added with
    /// [`input_field`](SchemaBuilder::input_field).
    pub fn input_object(&mut self, name: &str) -> Type<InputObject> {
        let id = self.define(TypeKind::InputObject, name).id();
        self.handle(id)
    }

    /// The input object that the Rust type `T` is read from, with the fields `T` says it
    /// has. The first time this is asked for a type, the input object is added to the
    /// schema; after that, the same one is returned.
    pub fn register_input_object<T: InputObjectType>(&mut self) -> Type<InputObject> {
        if let Some(&id) = self.registered.get(&(std::any::TypeId::of::<T>(), TypeKind::InputObject)) {
            return self.handle(id);
        }
        if let Some(id) = self.taken::<T>(T::NAME) {
            self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::InputObject), id);
            return self.handle(id);
        }
        let this = self.input_object(T::NAME);
        // Known before its fields are added, which may be of this very type.
        self.registered.insert((std::any::TypeId::of::<T>(), TypeKind::InputObject), this.id());
        T::fields(self, this);
        this
    }

    /// Adds a field to the input object `on`, with the value that stands where none is
    /// given, if it has one.
    #[track_caller]
    pub fn input_field<K: InputKind>(&mut self, on: Type<InputObject>, name: &str, ty: Type<K>, default: Option<Value>) -> &mut Self {
        self.own(on.builder);
        self.own(ty.builder);
        let mut draft = self.data.ty(on.id());
        let field = draft.input_field(name, ty.ty);
        if let Some(default) = default {
            let _ = field.default_value(default);
        }
        self
    }

    /// Says what the type is, for those who read the schema.
    #[track_caller]
    pub fn describe<K>(&mut self, ty: Type<K>, text: &str) -> &mut Self {
        self.own(ty.builder);
        let _ = self.data.ty(ty.id()).description(text);
        self
    }

    /// Applies `directives` to the type, after those that it has.
    #[track_caller]
    pub fn apply<K>(&mut self, ty: Type<K>, directives: impl IntoIterator<Item = Directive>) -> &mut Self {
        self.own(ty.builder);
        for known in Known::all(&mut self.data, directives) {
            known.give(self.data.ty(ty.id()).apply(known.id()));
        }
        self
    }

    /// Says what has to say yes before an object of the type `on` is there, besides what was said before: a
    /// function of the object and of context values, or of context values alone ([`crate::rule`]).
    ///
    /// The rule is asked about each object of the type, however one is reached: as itself, in a list, as one of
    /// an interface or a union, from a load, as an event of a subscription, as an entity of a federated graph,
    /// or as the object that an operation starts at. Where it says no there is an error of kind
    /// [`ErrorKind::Denied`](crate::ErrorKind) and no object, not even its `__typename`. One that asks about
    /// the request is asked before each field that is declared as the type too, and then nothing is looked up.
    /// So is one that stands before every object type that a field of an interface or a union can return.
    ///
    /// Given for an interface it holds for each object type that implements it. A union has no rules: they
    /// stand before the fields that return it, or before its object types.
    #[track_caller]
    pub fn rule<K: Ruled, Form>(&mut self, on: Type<K>, rule: impl Rule<K::Rows, Form>) -> &mut Self {
        self.own(on.builder);
        match rule.recipe().standing() {
            Ok(rule) => self.rules.types.push((on.id(), rule)),
            Err(wrong) => _ = self.data.refuse(wrong),
        }
        self
    }

    /// Says what the directive named `name` means, without the `@`: `rule` has to say yes before whatever
    /// the schema applies it to is read. The rule asks about the request, and takes the arguments that the
    /// directive is applied with as one value ([`Args`](crate::Args)) whose type says what they are
    /// ([`Arguments`]).
    ///
    /// The directive can then be applied to an object type and to a field of one, and to an interface and a
    /// field of one, where it holds for each object type that implements the interface. In the schema of
    /// [`files`](SchemaBuilder::files), which defines the directive itself, it has to have those arguments.
    /// In one that Rust types make, this defines it, and a derive applies it
    /// (`#[graphql(directives = [..])]`).
    ///
    /// ```
    /// use manifold::{Args, Arguments, Context, Enum, Object, Request, Resource, Schema, resolvers};
    ///
    /// const LIBRARY: &str = "
    ///     directive @hasRole(role: Role!) on FIELD_DEFINITION | OBJECT
    ///     enum Role { READER LIBRARIAN }
    ///     type Query { books: Int!  loans: Int @hasRole(role: LIBRARIAN) }
    /// ";
    ///
    /// #[derive(Enum, Clone, Copy, PartialEq, PartialOrd)]
    /// enum Role { Reader, Librarian }
    ///
    /// struct Viewer { role: Role }
    /// impl Resource for Viewer {}
    ///
    /// #[derive(Arguments)]
    /// struct HasRole { role: Role }
    ///
    /// fn has_role(Args(asked): Args<HasRole>, viewer: &Viewer) -> bool {
    ///     viewer.role >= asked.role
    /// }
    ///
    /// #[derive(Object)]
    /// struct Query { books: i32, loans: i32 }
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut b = Schema::builder();
    /// b.files([("library.graphql", LIBRARY)]);
    /// b.directive("hasRole", has_role);
    /// b.register::<Query>();
    /// let service = b.build()?.serve().query(Query { books: 12, loans: 3 }).build()?;
    ///
    /// let context = Context::new().with(Viewer { role: Role::Reader });
    /// let reply = pollster(service.execute("{ books loans }", None, None, Request::new(&context)));
    /// assert_eq!(
    ///     String::from_utf8(reply.to_json())?,
    ///     r#"{"errors":[{"message":"not allowed","locations":[{"line":1,"column":9}],"path":["loans"]}],"data":{"books":12,"loans":null}}"#
    /// );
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
    ///
    /// A directive that only says something, and does nothing, is defined through
    /// [`data`](SchemaBuilder::data) and not with this. In files it is [`ignored`](SchemaBuilder::ignored).
    pub fn directive<Form>(&mut self, name: &str, rule: impl Rule<(), Form>) -> &mut Self {
        self.enforce(name, None, rule.recipe());
        self
    }

    /// Says what the directive named `name` means where it is applied to the object type `on` or to a field
    /// of it, for a directive that asks about the object: `rule` takes a reference to it first. Applied to the
    /// type it asks about the object itself, and applied to a field about the object that has the field.
    ///
    /// This is said for each object type that the schema applies the directive to, or to an interface that it
    /// implements. One that there is no rule for is an error of the schema.
    #[track_caller]
    pub fn directive_on<P, Form>(&mut self, on: Type<Object<P>>, name: &str, rule: impl Rule<P, Form>) -> &mut Self {
        self.own(on.builder);
        self.enforce(name, Some(on.id()), rule.recipe());
        self
    }

    fn enforce(&mut self, name: &str, on: Option<TypeId>, recipe: RuleRecipe) {
        let name = name.strip_prefix('@').unwrap_or(name);
        if recipe.arguments > 1 {
            self.data.refuse(format!("rule `{}` of `@{name}` takes the arguments of its directive more than once", recipe.name));
            return;
        }
        let mut list = ArgumentList::default();
        (recipe.declare)(self, &mut list);
        for argument in &list.arguments {
            self.own(argument.builder);
        }
        match self.enforced.iter().find(|(known, _)| **known == *name) {
            None => self.enforced.push((name.into(), list.arguments)),
            Some((_, known)) => {
                let twice = self.rules.directives.iter().any(|rule| *rule.name == *name && (rule.on == on || rule.on.is_none() || on.is_none()));
                if twice {
                    let what = on.map_or("every type".to_owned(), |on| format!("`{}`", self.data.name(on)));
                    self.data.refuse(format!("directive `@{name}` is given a rule for {what}, and has one already: it has one for every type, or one for each"));
                    return;
                }
                let same = known.len() == list.arguments.len() && known.iter().zip(&list.arguments).all(|(a, b)| a.name == b.name && a.ty == b.ty && a.default == b.default);
                if !same {
                    self.data.refuse(format!("the rules of directive `@{name}` take different arguments"));
                    return;
                }
            }
        }
        self.rules.directives.push(DirectiveRule { name: name.into(), on, recipe });
    }

    /// Says which directives of the [`files`](SchemaBuilder::files) do nothing here: those that are for
    /// somebody else who reads the schema, a tool or a client, and those that were for the server that the
    /// files were written for. The names may come with their `@`.
    ///
    /// A directive that the files apply, and that has no rule ([`directive`](SchemaBuilder::directive)), has to
    /// be named here or be [`missing`](SchemaBuilder::missing). Otherwise a permission that is written in the
    /// files could be lost, and nothing would tell. What a directive of a client would do is not done either.
    ///
    /// The list is exact: what the files do not define, or what has a rule, is an error of
    /// [`build`](SchemaBuilder::build). In a [subgraph](crate::federation) the directives of the federation
    /// need not be named.
    pub fn ignored<N: AsRef<str>>(&mut self, names: impl IntoIterator<Item = N>) -> &mut Self {
        self.ignored.extend(names.into_iter().map(|name| name.as_ref().to_owned()));
        self
    }

    /// Adds a field to the object type `on`, of type `ty`, answered by `resolver`.
    ///
    /// The resolver is taken as it is written: a function of the parent that is pure or
    /// `async`, for one object or for all of a frame, or a load. Its form is read from its
    /// signature ([`crate::resolve`] lists the forms). What it may return follows from the
    /// kind of `ty`: a leaf, one object, a list. A resolver for rows of another type, or one
    /// that returns what the field is not declared as, does not compile.
    ///
    /// What is returned adds to the field: its arguments, what it is, what it costs.
    #[track_caller]
    pub fn field<P, K, Form>(&mut self, on: Type<Object<P>>, name: &str, ty: Type<K>, resolver: impl Resolver<P, K, Form>) -> FieldBuilder<'_, P> {
        self.declared(on.builder, on.id(), name, ty, Some(resolver.kernel()))
    }

    /// Adds a field to the subscription type `on`, of type `ty`, which `open` opens a
    /// subscription to: a resolver like any other, pure or `async`, of the object that
    /// subscriptions start at, that returns the [`EventStream`](crate::EventStream) of one
    /// subscription, or a `Result` of it. It is called once when a subscription starts, and
    /// each event of its stream is then the value of the field for one answer: of the type
    /// `ty`, and resolved further by what the operation selects of it.
    ///
    /// A resolver that returns a stream of events that do not resolve a field of the kind
    /// of `ty` does not compile.
    #[track_caller]
    pub fn subscribe<P, K, Form>(&mut self, on: Type<Object<P>>, name: &str, ty: Type<K>, open: impl crate::subscribe::Opener<P, K, Form>) -> FieldBuilder<'_, P> {
        let (opens, resolves) = open.kernels();
        let field = self.declared(on.builder, on.id(), name, ty, Some(resolves));
        field.schema.fields[field.field].source = Some(opens);
        field
    }

    /// Adds a field to the interface `on`, of type `ty`. Nothing answers it there: each
    /// object type that implements the interface has the field too, with a resolver.
    #[track_caller]
    pub fn declare<I: Declares + Ruled, K>(&mut self, on: Type<I>, name: &str, ty: Type<K>) -> FieldBuilder<'_, I::Rows> {
        self.declared(on.builder, on.id(), name, ty, None)
    }

    /// Adds to the interface `on` the field named `name` as the object type `like` has it:
    /// of that type, with those arguments, and with what is said of it there. The object
    /// type may be given the field before this or after it; if it never is, the schema is
    /// refused when it is built.
    ///
    /// So an interface whose fields are fields of its object types says each of them once,
    /// where it is resolved.
    #[track_caller]
    pub fn declare_like<I: Declares, P>(&mut self, on: Type<I>, name: &str, like: Type<Object<P>>) -> &mut Self {
        self.own(like.builder);
        self.declare_as(on, name, like.id())
    }

    /// [`declare_like`](SchemaBuilder::declare_like), for an object type that is known by
    /// its number in the schema and not by the Rust type of its rows: what a derive has of
    /// the object types of an interface.
    #[track_caller]
    pub fn declare_as<I: Declares>(&mut self, on: Type<I>, name: &str, like: TypeId) -> &mut Self {
        self.own(on.builder);
        self.alike.push((on.id(), name.into(), like));
        self
    }

    #[track_caller]
    fn declared<P, K>(&mut self, builder: u32, on: TypeId, name: &str, ty: Type<K>, kernel: Option<Kernel>) -> FieldBuilder<'_, P> {
        self.own(builder);
        self.own(ty.builder);
        self.fields.push(Declared {
            on,
            name: name.into(),
            ty: ty.ty,
            description: None,
            deprecation: None,
            directives: Vec::new(),
            arguments: Vec::new(),
            kernel,
            source: None,
            reads: None,
            cost: 0,
            rules: Vec::new(),
        });
        let field = self.fields.len() - 1;
        FieldBuilder { schema: self, field, rows: PhantomData }
    }

    /// Says that queries start at the object type `root`. Without this they start at the
    /// one named `Query`.
    #[track_caller]
    pub fn query<P>(&mut self, root: Type<Object<P>>) -> &mut Self {
        self.own(root.builder);
        self.data.root(OperationType::Query, root.id());
        self
    }

    /// Says that mutations start at the object type `root`. Without this they start at the
    /// one named `Mutation`, if there is one.
    #[track_caller]
    pub fn mutation<P>(&mut self, root: Type<Object<P>>) -> &mut Self {
        self.own(root.builder);
        self.data.root(OperationType::Mutation, root.id());
        self
    }

    /// Says that subscriptions start at the object type `root`. Without this they start at
    /// the one named `Subscription`, if there is one. Its fields are added with
    /// [`subscribe`](SchemaBuilder::subscribe).
    #[track_caller]
    pub fn subscription<P>(&mut self, root: Type<Object<P>>) -> &mut Self {
        self.own(root.builder);
        self.data.root(OperationType::Subscription, root.id());
        self
    }

    /// Says whether the schema answers for itself: the fields `__schema` and `__type`. It does
    /// unless this says not, and a request that selects one of them is then refused before
    /// anything runs. `__typename` is answered either way.
    ///
    /// This is for a schema that is nobody's to read but its own clients'. It keeps the schema
    /// from being read off in one request, and hides nothing: a document that is refused
    /// still says which field its type does not have.
    pub fn introspection(&mut self, answered: bool) -> &mut Self {
        self.introspection = answered;
        self
    }

    /// The schema as data, while it is built: for what this builder has no word for, such
    /// as directives of the schema's own. With [`files`](SchemaBuilder::files) it is what the Rust
    /// types say, and is held to the schema of the files, which `files` returns.
    pub fn data(&mut self) -> &mut data::SchemaBuilder {
        // Whatever is named here may be a type of the files, and those have their numbers first.
        if let Some(contract) = &self.contract {
            let known = self.data.names().len();
            contract.names().skip(known).for_each(|name| _ = self.data.named(name));
        }
        &mut self.data
    }

    /// Checks the schema and its code whole, and hands them out. Everything that is wrong
    /// with the schema comes back together, or with [`files`](SchemaBuilder::files) everything in
    /// which the Rust types do not fit it; if nothing is, everything that is wrong with the
    /// code for it: an object type's field that is declared by an interface and has no
    /// resolver, rows of one type yielded where another type's are due, a resolver that
    /// takes its arguments as another type than its field has them.
    pub fn build(mut self) -> Result<Schema, SchemaError> {
        self.lower();
        self.finish()
    }

    /// The schema of the files, if there are any, and what of it is said to be missing.
    #[cfg(feature = "federation")]
    pub(crate) fn contract(&mut self) -> Option<(&mut data::SchemaBuilder, &[String])> {
        Some((self.contract.as_mut()?, &self.missing))
    }

    /// Whether a rule was given for the directive named `name`.
    #[cfg(feature = "federation")]
    pub(crate) fn enforces(&self, name: &str) -> bool {
        self.enforced.iter().any(|(known, _)| **known == *name)
    }

    /// Says that the directives `names` of the files are somebody else's to enforce, but for those that are
    /// given a rule here all the same, or are said to be missing.
    #[cfg(feature = "federation")]
    pub(crate) fn ignore_others(&mut self, names: Vec<String>) {
        let said = |name: &String| self.enforces(name) || self.missing.iter().any(|missing| missing.strip_prefix('@') == Some(name));
        let others: Vec<String> = names.into_iter().filter(|name| !said(name)).collect();
        self.ignored.extend(others);
    }

    /// Whether the directive named `directive` is applied to a field with something given for
    /// `argument`. It is asked before the fields are lowered.
    #[cfg(feature = "federation")]
    pub(crate) fn gives(&self, directive: &str, argument: &str) -> bool {
        self.fields.iter().flat_map(|field| &field.directives).any(|applied| applied.gives(directive, argument))
    }

    /// Gives the schema as data every field that was declared, with its arguments and its
    /// directives: the last thing it is told.
    pub(crate) fn lower(&mut self) {
        // The fields of an interface are for the schema alone, and that of files has its own.
        let alike = std::mem::take(&mut self.alike);
        for (interface, name, like) in alike.into_iter().filter(|_| self.contract.is_none()) {
            match self.fields.iter().find(|field| field.on == like && field.name == name) {
                Some(field) => {
                    // What is said of the field goes with it, its deprecation too: an object
                    // type may not deprecate a field that its interface does not. Its
                    // directives do not: what one means is known of the field it is applied to.
                    let (ty, description, deprecation, mut arguments) = (field.ty, field.description.clone(), field.deprecation.clone(), field.arguments.clone());
                    for argument in &mut arguments {
                        argument.directives.clear();
                    }
                    self.fields.push(Declared {
                        on: interface,
                        name,
                        ty,
                        description,
                        deprecation,
                        directives: Vec::new(),
                        arguments,
                        kernel: None,
                        source: None,
                        reads: None,
                        cost: 0,
                        rules: Vec::new(),
                    });
                }
                None => {
                    let message =
                        format!("interface `{}` has field `{name}` as `{}` has it, and `{}` has no such field", self.data.name(interface), self.data.name(like), self.data.name(like));
                    self.data.refuse(message);
                }
            }
        }
        for (name, arguments) in std::mem::take(&mut self.enforced) {
            let of_arguments: Vec<_> = arguments.iter().map(|argument| Known::all(&mut self.data, argument.directives.iter().cloned())).collect();
            let mut draft = self.data().directive(&name).location(DirectiveLocation::Object).location(DirectiveLocation::Interface).location(DirectiveLocation::FieldDefinition);
            for (argument, directives) in arguments.iter().zip(of_arguments) {
                argument.put(draft.argument(&argument.name, argument.ty), directives);
            }
            let directive = draft.id();
            for rule in self.rules.directives.iter().filter(|rule| rule.name == name) {
                self.data.enforce(directive, rule.on);
            }
        }
        for field in &mut self.fields {
            let directives = Known::all(&mut self.data, field.directives.drain(..));
            let of_arguments: Vec<_> = field.arguments.iter_mut().map(|argument| Known::all(&mut self.data, argument.directives.drain(..))).collect();
            let mut on = self.data.ty(field.on);
            let mut draft = on.field(&field.name, field.ty);
            for known in directives {
                known.give(draft.apply(known.id()));
            }
            for (argument, directives) in field.arguments.iter().zip(of_arguments) {
                argument.put(draft.argument(&argument.name, argument.ty), directives);
            }
            if let Some(description) = &field.description {
                draft = draft.description(description);
            }
            if let Some(reason) = &field.deprecation {
                let _ = draft.deprecated(reason);
            }
        }
    }

    /// Builds the schema, which has every field, and then its code.
    pub(crate) fn finish(mut self) -> Result<Schema, SchemaError> {
        let held = self.contract.is_some();
        let mut rules = self.rules;
        rules.missing = self.missing.iter().filter_map(|name| name.strip_prefix('@')).map(Box::from).collect();
        let schema = match self.contract {
            Some(contract) => {
                self.ignored.iter().for_each(|name| _ = self.data.ignore(name));
                self.data.build_as(contract, self.missing)
            }
            None => {
                let mut data = self.data;
                for (names, what) in [(&self.missing, "missing"), (&self.ignored, "ignored")] {
                    names.iter().for_each(|name| _ = data.refuse(format!("`{name}` is said to be {what}, and there are no files that have it")));
                }
                data.build()
            }
        };
        let schema = Arc::new(schema.map_err(SchemaError::Schema)?);
        let mut map = KernelMap::builder(schema.clone());
        map.introspection(self.introspection);
        for rows in self.rows {
            rows(&mut map);
        }
        if held {
            // What the files have and the code has not was said to be missing, or is a type that
            // nothing in the code leads to.
            let has: HashSet<(TypeId, &str)> = self.fields.iter().map(|field| (field.on, &*field.name)).collect();
            let objects = schema.types().into_iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in());
            for field in objects.flat_map(|ty| ty.fields()).filter(|field| !has.contains(&(field.parent().id(), field.name()))) {
                map.missing(field.id());
            }
        }
        for field in self.fields {
            // The schema was built from these very fields, or holds them to its own.
            let on = schema.type_definition(field.on);
            let Some(id) = on.field(&field.name).map(|field| field.id()) else {
                // It is of an interface, whose fields the files say. A rule of it would hold for nothing.
                if !field.rules.is_empty() {
                    map.refuse(format!("field `{}.{}` has a rule in the code, and is not in the schema", on.name(), field.name));
                }
                continue;
            };
            if !field.rules.is_empty() {
                rules.fields.entry((field.on, field.name)).or_default().extend(field.rules);
            }
            if let Some(kernel) = field.kernel {
                map.kernel(id, kernel);
                if let Some(reads) = field.reads {
                    reads(&mut map, id);
                }
            }
            if let Some(source) = field.source {
                map.source(id, source);
            }
            // A cost where nothing resolves the field is a mistake, and the map says so.
            if field.cost != 0 {
                map.cost(id, field.cost);
            }
        }
        let rules = rules.give(&mut map, &schema);
        Ok(Schema { kernels: map.build().map_err(SchemaError::Code)?, rules })
    }
}

/// A field that was just added, for the rest of what is said of it. `P` is what its objects are rows of,
/// or `()` for a field of an interface whose object types have rows of their own.
pub struct FieldBuilder<'b, P = ()> {
    schema: &'b mut SchemaBuilder,
    field: usize,
    rows: PhantomData<fn() -> P>,
}

impl<P> FieldBuilder<'_, P> {
    fn declared(&mut self) -> &mut Declared {
        &mut self.schema.fields[self.field]
    }

    /// Says what the field is, for those who read the schema.
    pub fn description(mut self, text: &str) -> Self {
        self.declared().description = Some(text.into());
        self
    }

    /// Marks the field as deprecated, for `reason`.
    pub fn deprecated(mut self, reason: &str) -> Self {
        self.declared().deprecation = Some(reason.into());
        self
    }

    /// Applies `directives` to the field, after those that it has.
    pub fn apply(mut self, directives: impl IntoIterator<Item = Directive>) -> Self {
        self.declared().directives.extend(directives);
        self
    }

    /// Says what the argument named `name` is, for those who read the schema. Panics if the
    /// field has no such argument yet.
    #[track_caller]
    pub fn describe_argument(mut self, name: &str, text: &str) -> Self {
        named(&mut self.declared().arguments, name).description = Some(text.into());
        self
    }

    /// Applies `directives` to the argument named `name`. Panics if the field has no such
    /// argument yet.
    #[track_caller]
    pub fn apply_to_argument(mut self, name: &str, directives: impl IntoIterator<Item = Directive>) -> Self {
        named(&mut self.declared().arguments, name).directives.extend(directives);
        self
    }

    /// Adds an argument that the resolver reads by its name, from the
    /// [`ArgumentSet`] it takes as `Args<ArgumentSet>`.
    #[track_caller]
    pub fn argument<K: InputKind>(mut self, name: &str, ty: Type<K>) -> Self {
        self.schema.own(ty.builder);
        self.declared().arguments.push(Given { name: name.into(), ty: ty.ty, builder: ty.builder, default: None, description: None, directives: Vec::new() });
        self
    }

    /// The same, with the value that stands where none is given.
    #[track_caller]
    pub fn argument_or<K: InputKind>(mut self, name: &str, ty: Type<K>, default: impl Into<Value>) -> Self {
        self = self.argument(name, ty);
        self.declared().arguments.last_mut().expect("just pushed").default = Some(default.into());
        self
    }

    /// Gives the field the arguments that `A` says it has, which its resolver takes as
    /// `Args<A>`: one value, read once for a request. A field's arguments are read as one
    /// type: a resolver that takes another is refused when the schema is built, and telling
    /// a field this twice panics.
    #[track_caller]
    pub fn args<A: Arguments>(mut self) -> Self {
        let mut list = ArgumentList::default();
        A::declare(self.schema, &mut list);
        for argument in &list.arguments {
            self.schema.own(argument.builder);
        }
        let declared = self.declared();
        assert!(declared.reads.is_none(), "field `{}` was told already what its arguments are read as", declared.name);
        declared.arguments.extend(list.arguments);
        declared.reads = Some(Box::new(|map, field| _ = map.arguments::<A>(field, A::read)));
        self
    }

    /// Says what has to say yes before the field is read, besides what was said before: a function of the
    /// object and of context values, or of context values alone ([`crate::rule`]). A field of an interface
    /// has no object that is known here, and a rule of one holds for that field of each object type that
    /// implements the interface.
    ///
    /// Where a rule says no the field is an error of kind [`ErrorKind::Denied`](crate::ErrorKind). Its
    /// resolver is not called for the object, or for none of them if the rule asks about the request, and
    /// is not charged for. All rules of a field have to say yes, and those of its type, which are asked
    /// first ([`SchemaBuilder::rule`]).
    pub fn rule<Form>(mut self, rule: impl Rule<P, Form>) -> Self {
        match rule.recipe().standing() {
            Ok(rule) => self.declared().rules.push(rule),
            Err(wrong) => _ = self.schema.data.refuse(wrong),
        }
        self
    }

    /// Says what the field costs, in the points of a request's budget, for every object it
    /// is resolved for. For a field whose resolver is an effect: one that is `async`, or a
    /// load. A cost on any other field is refused when the schema is built.
    pub fn cost(mut self, points: u32) -> Self {
        self.declared().cost = points;
        self
    }
}

/// A schema together with its code: the types, fields and arguments as data, and for every
/// field of every object type the kernel that a resolver was lowered to.
pub struct Schema {
    kernels: KernelMap,
    rules: RuleList,
}

impl Schema {
    pub fn builder() -> SchemaBuilder {
        SchemaBuilder::new()
    }

    /// The schema as data. Written with `{}`, it is the schema's text in the type system's
    /// language: `schema.definition().to_string()`.
    pub fn definition(&self) -> &Arc<data::Schema> {
        self.kernels.schema()
    }

    /// Who may read what: the rules that stand before each type and each field, and the fields that are open.
    /// A test that holds it to a text finds the field that somebody forgot.
    pub fn rules(&self) -> &RuleList {
        &self.rules
    }

    /// The code: a kernel for each field, as what plans operations has it.
    pub fn kernels(&self) -> &KernelMap {
        &self.kernels
    }

    pub fn into_kernels(self) -> KernelMap {
        self.kernels
    }

    /// A service that answers requests for this schema, once it is given the objects that
    /// its operations start at ([`ServiceBuilder::query`]).
    pub fn serve(self) -> ServiceBuilder {
        manifold_plan::Service::builder(self.kernels)
    }
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schema").finish_non_exhaustive()
    }
}

/// What is wrong with a schema that was built in code: with the schema itself, or with the
/// code that was given for it. Every reason of the one kind, together.
#[derive(Clone, Debug)]
pub enum SchemaError {
    /// The schema is not one the specification allows: a type that is not defined, a field
    /// given twice, an interface that is not implemented. Or it is the schema of files, and the
    /// Rust types do not fit it ([`SchemaBuilder::files`]).
    Schema(data::ErrorList),
    /// The schema is right and its code is not: a field without a resolver, rows of
    /// another type than a kernel reads.
    Code(manifold_plan::ErrorList),
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SchemaError::Schema(errors) => errors.fmt(f),
            SchemaError::Code(errors) => errors.fmt(f),
        }
    }
}

impl std::error::Error for SchemaError {}

// What a kernel map is given has to be all that a builder holds of a type's rows.
const _: fn() = || {
    fn any<T: Any>() {}
    any::<Schema>();
};
