//! A schema and its code, built together.
//!
//! [`SchemaBuilder`] is where the typed side meets a schema: a type is declared with the
//! Rust type of its rows, and a field with its type and the resolver that answers it, as it
//! is written. What comes out is a [`Schema`]: the schema as data, and a kernel for every
//! field of every object type, ready to answer requests.
//!
//! Everything a derive writes for a type is a call of this builder.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use gather_engine::{self as engine, AnyRow, Kernel};
use gather_plan::{ArgumentSet, KernelMap, KernelMapBuilder, OperationType, ServiceBuilder, object_id};
use gather_schema::{self as data, TypeId, TypeKind, TypeRef, Value};

use crate::resolve::{Leaf, List, Member, Object, OneOf, Resolver, Typed};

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

/// A Rust type that is the rows of one object type, and says so itself: the type's name, and
/// its fields with what resolves them. A derive writes this for a struct; by hand it is a
/// name and a list of [`SchemaBuilder::field`] calls.
///
/// A builder is told of such a type by [`SchemaBuilder::register`], once, however many
/// fields are of it.
///
/// ```
/// use gather::{Object, ObjectType, STRING, Schema, SchemaBuilder, Type, by_ref};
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
/// let mut b = Schema::builder();
/// let user = b.register::<User>();
/// assert_eq!(user.id(), b.register::<User>().id());
/// ```
pub trait ObjectType: AnyRow + Sized {
    /// The name of the object type in a schema.
    const NAME: &'static str;

    /// Adds the type's fields to `schema`, on the object type `this`.
    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Self>>);
}

/// The arguments of a field as one Rust value: what a resolver takes as
/// [`Args<A>`](crate::Args).
///
/// It says two things: what the arguments are, for the schema, and how the value is read
/// from the arguments a request gives, which arrive by name and as values of their declared
/// types ([`ArgumentSet`]). For a method that takes its arguments by name, `#[resolvers]`
/// writes both; for a struct of one's own they are written by hand, as below.
///
/// ```
/// use gather::{ArgumentList, ArgumentSet, Arguments, INT, SchemaBuilder};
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
        self.arguments.push(Given { name: name.into(), ty: ty.ty, builder: ty.builder, default: None, description: None });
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
        describe(&mut self.arguments, name, text);
        self
    }
}

/// Gives the argument named `name` its description.
#[track_caller]
fn describe(arguments: &mut [Given], name: &str, text: &str) {
    match arguments.iter_mut().rev().find(|argument| &*argument.name == name) {
        Some(argument) => argument.description = Some(text.into()),
        None => panic!("no argument named `{name}` was added before it is described"),
    }
}

/// An argument, or a field of an input object, as it was declared.
struct Given {
    name: Box<str>,
    ty: TypeRef,
    builder: u32,
    default: Option<Value>,
    description: Option<Box<str>>,
}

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
    arguments: Vec<Given>,
    /// What resolves it. An interface's field has none.
    kernel: Option<Kernel>,
    /// Tells the kernel map what the kernel reads its arguments as, if not by name.
    reads: Option<Reads>,
    cost: u32,
}

/// Builds a schema and its code together: types with the Rust types of their rows, and
/// fields with the resolvers that answer them.
///
/// ```
/// use gather::{STRING, Schema, by_ref};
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
/// # Ok::<(), gather::SchemaError>(())
/// ```
///
/// The object type named `Query` is where queries start, and `Mutation` where mutations
/// do, unless [`query`](SchemaBuilder::query) and [`mutation`](SchemaBuilder::mutation) say
/// otherwise.
pub struct SchemaBuilder {
    number: u32,
    data: data::SchemaBuilder,
    /// Gives the kernel map the rows of each object type.
    rows: Vec<Rows>,
    fields: Vec<Declared>,
    /// The object type of each Rust type that was registered as one.
    registered: HashMap<std::any::TypeId, TypeId>,
}

impl Default for SchemaBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaBuilder {
    pub fn new() -> Self {
        static BUILDERS: AtomicU32 = AtomicU32::new(1);
        SchemaBuilder { number: BUILDERS.fetch_add(1, Relaxed), data: data::Schema::builder(), rows: Vec::new(), fields: Vec::new(), registered: HashMap::new() }
    }

    fn handle<K>(&self, id: TypeId) -> Type<K> {
        Type { ty: TypeRef::new(id), builder: self.number, kind: PhantomData }
    }

    /// Checks that a type is one of this builder's.
    #[track_caller]
    fn own(&self, builder: u32) {
        assert!(builder == 0 || builder == self.number, "this type belongs to another builder");
    }

    /// An object type named `name`, whose objects are rows of the Rust type `P`.
    pub fn object<P: AnyRow>(&mut self, name: &str) -> Type<Object<P>> {
        let id = self.data.define(TypeKind::Object, name).id();
        self.rows.push(Box::new(move |map| _ = map.rows::<P>(id)));
        self.handle(id)
    }

    /// The object type that the Rust type `T` is the rows of, with the fields `T` says it
    /// has. The first time this is asked for a type, the type is added to the schema; after
    /// that, the same type is returned.
    pub fn register<T: ObjectType>(&mut self) -> Type<Object<T>> {
        if let Some(&id) = self.registered.get(&std::any::TypeId::of::<T>()) {
            return self.handle(id);
        }
        let this = self.object::<T>(T::NAME);
        // Known before its fields are added, which may be of this very type.
        self.registered.insert(std::any::TypeId::of::<T>(), this.id());
        T::fields(self, this);
        this
    }

    /// An interface named `name`, whose object types have rows of Rust types of their own.
    /// A field of this type yields a row of any of them ([`Member`]).
    pub fn interface(&mut self, name: &str) -> Type<Member> {
        let id = self.data.define(TypeKind::Interface, name).id();
        self.handle(id)
    }

    /// An interface named `name`, whose object types all have rows of the Rust type `C`,
    /// each row saying which of them it is ([`Typed`]).
    pub fn interface_of<C: Typed>(&mut self, name: &str) -> Type<OneOf<C>> {
        let id = self.data.define(TypeKind::Interface, name).id();
        self.handle(id)
    }

    /// A union named `name`, whose object types have rows of Rust types of their own. They
    /// are added with [`member`](SchemaBuilder::member). A field of this type yields a row
    /// of any of them ([`Member`]).
    pub fn union(&mut self, name: &str) -> Type<Member> {
        let id = self.data.define(TypeKind::Union, name).id();
        self.handle(id)
    }

    /// A union named `name`, whose object types all have rows of the Rust type `C`, each row
    /// saying which of them it is ([`Typed`]). They are added with
    /// [`member`](SchemaBuilder::member).
    pub fn union_of<C: Typed>(&mut self, name: &str) -> Type<OneOf<C>> {
        let id = self.data.define(TypeKind::Union, name).id();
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

    /// A scalar of the schema's own, named `name`. What a resolver writes for it, and what a
    /// request gives for it, is whatever its code makes of it.
    pub fn scalar(&mut self, name: &str) -> Type<Leaf> {
        let id = self.data.define(TypeKind::Scalar, name).id();
        self.handle(id)
    }

    /// An enum named `name`, with `values`. A resolver writes one of them as a string;
    /// that what it writes is one of them is not checked yet.
    pub fn enumeration<'v>(&mut self, name: &str, values: impl IntoIterator<Item = &'v str>) -> Type<Leaf> {
        let mut draft = self.data.define(TypeKind::Enum, name);
        for value in values {
            draft.value(value);
        }
        let id = draft.id();
        self.handle(id)
    }

    /// An input object named `name`. Its fields are added with
    /// [`input_field`](SchemaBuilder::input_field).
    pub fn input_object(&mut self, name: &str) -> Type<InputObject> {
        let id = self.data.define(TypeKind::InputObject, name).id();
        self.handle(id)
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
    pub fn field<P, K, Form>(&mut self, on: Type<Object<P>>, name: &str, ty: Type<K>, resolver: impl Resolver<P, K, Form>) -> FieldBuilder<'_> {
        self.declared(on.builder, on.id(), name, ty, Some(resolver.kernel()))
    }

    /// Adds a field to the interface `on`, of type `ty`. Nothing answers it there: each
    /// object type that implements the interface has the field too, with a resolver.
    #[track_caller]
    pub fn declare<I: Declares, K>(&mut self, on: Type<I>, name: &str, ty: Type<K>) -> FieldBuilder<'_> {
        self.declared(on.builder, on.id(), name, ty, None)
    }

    #[track_caller]
    fn declared<K>(&mut self, builder: u32, on: TypeId, name: &str, ty: Type<K>, kernel: Option<Kernel>) -> FieldBuilder<'_> {
        self.own(builder);
        self.own(ty.builder);
        self.fields.push(Declared { on, name: name.into(), ty: ty.ty, description: None, deprecation: None, arguments: Vec::new(), kernel, reads: None, cost: 0 });
        let field = self.fields.len() - 1;
        FieldBuilder { schema: self, field }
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

    /// The schema as data, while it is built: for what this builder has no word for, such
    /// as directives of the schema's own.
    pub fn data(&mut self) -> &mut data::SchemaBuilder {
        &mut self.data
    }

    /// Checks the schema and its code whole, and hands them out. Everything that is wrong
    /// with the schema comes back together; if nothing is, everything that is wrong with the
    /// code for it: an object type's field that is declared by an interface and has no
    /// resolver, rows of one type yielded where another type's are due, a resolver that
    /// takes its arguments as another type than its field has them.
    pub fn build(mut self) -> Result<Schema, SchemaError> {
        for field in &mut self.fields {
            let mut on = self.data.ty(field.on);
            let mut draft = on.field(&field.name, field.ty);
            for argument in &field.arguments {
                let mut given = draft.argument(&argument.name, argument.ty);
                if let Some(default) = &argument.default {
                    given = given.default_value(default.clone());
                }
                if let Some(description) = &argument.description {
                    let _ = given.description(description);
                }
            }
            if let Some(description) = &field.description {
                draft = draft.description(description);
            }
            if let Some(reason) = &field.deprecation {
                let _ = draft.deprecated(reason);
            }
        }
        let schema = Arc::new(self.data.build().map_err(SchemaError::Schema)?);
        let mut map = KernelMap::builder(schema.clone());
        for rows in self.rows {
            rows(&mut map);
        }
        for field in self.fields {
            // The schema was built from these very fields.
            let Some(id) = schema.type_definition(field.on).field(&field.name).map(|field| field.id()) else { continue };
            if let Some(kernel) = field.kernel {
                map.kernel(id, kernel);
                if let Some(reads) = field.reads {
                    reads(&mut map, id);
                }
            }
            // A cost where nothing resolves the field is a mistake, and the map says so.
            if field.cost != 0 {
                map.cost(id, field.cost);
            }
        }
        Ok(Schema { kernels: map.build().map_err(SchemaError::Code)? })
    }
}

/// A field that was just added, for the rest of what is said of it.
pub struct FieldBuilder<'b> {
    schema: &'b mut SchemaBuilder,
    field: usize,
}

impl FieldBuilder<'_> {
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

    /// Says what the argument named `name` is, for those who read the schema. Panics if the
    /// field has no such argument yet.
    #[track_caller]
    pub fn describe_argument(mut self, name: &str, text: &str) -> Self {
        describe(&mut self.declared().arguments, name, text);
        self
    }

    /// Adds an argument that the resolver reads by its name, from the
    /// [`ArgumentSet`] it takes as `Args<ArgumentSet>`.
    #[track_caller]
    pub fn argument<K: InputKind>(mut self, name: &str, ty: Type<K>) -> Self {
        self.schema.own(ty.builder);
        self.declared().arguments.push(Given { name: name.into(), ty: ty.ty, builder: ty.builder, default: None, description: None });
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
}

impl Schema {
    pub fn builder() -> SchemaBuilder {
        SchemaBuilder::new()
    }

    /// The schema as data.
    pub fn definition(&self) -> &Arc<data::Schema> {
        self.kernels.schema()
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
        gather_plan::Service::builder(self.kernels)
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
    /// given twice, an interface that is not implemented.
    Schema(data::ErrorList),
    /// The schema is right and its code is not: a field without a resolver, rows of
    /// another type than a kernel reads.
    Code(gather_plan::ErrorList),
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
