//! The builder: a schema while it is put together.
//!
//! A builder takes anything, in any order: a type may be referred to before it is defined, a
//! field may be added to a type long after its first one. Nothing is checked while it is
//! taken, with two exceptions that could not be told later: a second definition of a name,
//! and a text that is not of a type system. [`SchemaBuilder::build`] lays what was taken out
//! in the schema's tables and checks all of it together.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use manifold_syntax::{DirectiveLocation, OperationType, Span, TypeKind};

use crate::behind::{self, Behind};
use crate::builtin;
use crate::error::{Error, ErrorList, Source, locate};
use crate::schema::*;
use crate::ty::{DirectiveId, FieldId, TypeId, TypeRef};
use crate::validate;
use crate::value::Value;

/// Where something was read from: the number of the document, and the span in it. `None`
/// for what was said in code.
pub(crate) type Origin = Option<(u32, Span)>;

/// What everything of a schema can have: a description, directives, and a place it came
/// from.
#[derive(Default)]
pub(crate) struct Meta {
    pub(crate) description: Option<Box<str>>,
    pub(crate) applied: Vec<AppliedEntry>,
    pub(crate) origin: Origin,
}

pub(crate) struct AppliedEntry {
    pub(crate) directive: DirectiveId,
    pub(crate) arguments: Vec<(Box<str>, Value)>,
    pub(crate) origin: Origin,
}

pub(crate) struct InputEntry {
    pub(crate) name: Box<str>,
    pub(crate) ty: TypeRef,
    pub(crate) default: Option<Value>,
    pub(crate) meta: Meta,
}

pub(crate) struct FieldEntry {
    pub(crate) name: Box<str>,
    pub(crate) ty: TypeRef,
    pub(crate) arguments: Vec<InputEntry>,
    pub(crate) meta: Meta,
}

pub(crate) struct EnumValueEntry {
    pub(crate) name: Box<str>,
    pub(crate) meta: Meta,
}

pub(crate) struct TypeEntry {
    pub(crate) name: Box<str>,
    /// `None` while the type has only been referred to, or extended.
    pub(crate) kind: Option<TypeKind>,
    /// What it was first extended as before anything defined it, and where.
    pub(crate) extended: Option<(TypeKind, Origin)>,
    pub(crate) built_in: bool,
    pub(crate) meta: Meta,
    /// Where the type was first referred to.
    pub(crate) mentioned: Origin,
    pub(crate) interfaces: Vec<(TypeId, Origin)>,
    pub(crate) members: Vec<(TypeId, Origin)>,
    pub(crate) fields: Vec<FieldEntry>,
    pub(crate) values: Vec<EnumValueEntry>,
    pub(crate) inputs: Vec<InputEntry>,
    /// For a built-in type: how many interfaces, members, fields, values and input fields the
    /// specification gives it. It takes no more, and no description.
    pub(crate) sealed: Option<[usize; 5]>,
    pub(crate) check: Option<Check>,
}

impl TypeEntry {
    fn sizes(&self) -> [usize; 5] {
        [self.interfaces.len(), self.members.len(), self.fields.len(), self.values.len(), self.inputs.len()]
    }
}

pub(crate) struct DirectiveEntry {
    pub(crate) name: Box<str>,
    pub(crate) defined: bool,
    pub(crate) built_in: bool,
    pub(crate) repeatable: bool,
    pub(crate) locations: u32,
    pub(crate) arguments: Vec<InputEntry>,
    pub(crate) meta: Meta,
    pub(crate) mentioned: Origin,
    /// Where it was first extended before anything defined it.
    pub(crate) extended: Option<Origin>,
    /// Whether code enforces it, and where: on everything, or on certain types.
    enforced: Option<Option<Vec<TypeId>>>,
}

/// Builds a [`Schema`]: made by [`Schema::builder`], and ended by [`build`].
///
/// A type has a number from the moment it is first named ([`named`]), defined or not, and
/// the schema keeps that number. So types can refer to each other in a circle, and a table
/// kept beside the builder stays right for the schema.
///
/// ```
/// use manifold_schema::{Schema, TypeId, TypeKind, TypeRef};
///
/// let mut b = Schema::builder();
/// let post = b.named("Post");
///
/// let mut query = b.define(TypeKind::Object, "Query");
/// query.field("posts", TypeRef::new(post).non_null().list().non_null()).argument("first", TypeRef::new(TypeId::INT)).default_value(10);
///
/// let mut post = b.define(TypeKind::Object, "Post").description("Something that was written.");
/// post.field("title", TypeRef::new(TypeId::STRING).non_null());
///
/// // Types are written in the order of their numbers, and `Post` was named first.
/// let schema = b.build()?;
/// assert_eq!(schema.to_string(), "\
/// \"\"\"Something that was written.\"\"\"
/// type Post {
///   title: String!
/// }
///
/// type Query {
///   posts(first: Int = 10): [Post!]!
/// }");
/// # Ok::<(), manifold_schema::ErrorList>(())
/// ```
///
/// [`build`]: SchemaBuilder::build
/// [`named`]: SchemaBuilder::named
pub struct SchemaBuilder {
    pub(crate) types: Vec<TypeEntry>,
    pub(crate) type_names: HashMap<Box<str>, TypeId>,
    pub(crate) directives: Vec<DirectiveEntry>,
    pub(crate) directive_names: HashMap<Box<str>, DirectiveId>,
    /// The description and the directives of the schema itself.
    pub(crate) schema: Meta,
    pub(crate) roots: [Option<(TypeId, Origin)>; 3],
    /// Whether the root types were said. If not, they are the types with the default names.
    pub(crate) roots_said: bool,
    /// Whether a text has defined the schema: only one may.
    pub(crate) schema_defined: bool,
    /// Whether an extension of a type that nothing defines is its definition.
    pub(crate) extensions_define: bool,
    pub(crate) errors: Vec<Error>,
    /// The names of the directives that are said to do nothing.
    pub(crate) ignored: Vec<String>,
    /// The texts that could not be read. What else is wrong may only follow from that.
    pub(crate) unread: Vec<Error>,
    /// What a layer above holds the schema to, once it is whole.
    checks: Vec<Verify>,
    /// The texts that were read, for saying where in them something is.
    pub(crate) sources: Vec<Source>,
}

/// A check of a whole schema, which returns what is wrong with it.
pub(crate) type Verify = Box<dyn FnOnce(&Schema) -> Vec<String> + Send + Sync>;

impl SchemaBuilder {
    pub(crate) fn new() -> Self {
        let mut builder = SchemaBuilder {
            types: Vec::new(),
            type_names: HashMap::new(),
            directives: Vec::new(),
            directive_names: HashMap::new(),
            schema: Meta::default(),
            roots: [None; 3],
            roots_said: false,
            schema_defined: false,
            extensions_define: false,
            errors: Vec::new(),
            ignored: Vec::new(),
            unread: Vec::new(),
            checks: Vec::new(),
            sources: Vec::new(),
        };
        let definitions = builtin::DEFINITIONS.parse().expect("the specification's definitions are a document");
        builder.read(&definitions, None);
        debug_assert!(builder.errors.is_empty(), "the specification's definitions are read without error");
        debug_assert!(builtin::SCALARS.iter().all(|(id, name)| &*builder.types[id.index()].name == *name));
        debug_assert!(builtin::DIRECTIVES.iter().all(|(id, name)| &*builder.directives[id.index()].name == *name));
        for ty in &mut builder.types {
            ty.built_in = true;
            ty.sealed = Some(ty.sizes());
        }
        builder.directives.iter_mut().for_each(|directive| directive.built_in = true);
        builder
    }

    /// The location of `origin`, for an error about it.
    pub(crate) fn error(&mut self, origin: Origin, message: impl Into<String>) {
        self.errors.push(located(&self.sources, origin, message));
    }

    /// Refuses the schema for a reason that only the caller sees: something built on this
    /// builder that found what it was told to be wrong. [`build`](SchemaBuilder::build) then
    /// returns `message` among its errors.
    pub fn refuse(&mut self, message: impl Into<String>) -> &mut Self {
        self.error(None, message);
        self
    }

    /// Holds the schema to a rule of a layer above, when it is whole: what the builder was told
    /// cannot be read back from it, and a rule about several types together has nowhere else
    /// to look. [`build`](SchemaBuilder::build) calls `check` with the schema if nothing else is
    /// wrong with it, and returns what it says among its errors, if it says anything.
    ///
    /// ```
    /// use manifold_schema::Schema;
    ///
    /// let mut b = Schema::builder();
    /// b.document(&"type Query { user: User } type User { name: String }".parse().unwrap());
    /// b.verify(|schema| {
    ///     let objects = schema.types().iter().filter(|ty| !ty.is_built_in() && ty.id() != schema.query_type().id());
    ///     objects.filter(|ty| ty.field("id").is_none()).map(|ty| format!("type `{}` has no `id`", ty.name())).collect()
    /// });
    /// assert_eq!(b.build().unwrap_err()[0].message(), "type `User` has no `id`");
    /// ```
    pub fn verify(&mut self, check: impl FnOnce(&Schema) -> Vec<String> + Send + Sync + 'static) -> &mut Self {
        self.checks.push(Box::new(check));
        self
    }

    /// The name of every type that was named so far, defined or not, in the order of their
    /// numbers: the types that every schema has, and then those of this one.
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.types.iter().map(|ty| &*ty.name)
    }

    /// The name of every directive that was named so far, without the `@`, defined or not.
    pub fn directive_names(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.directives.iter().map(|directive| &*directive.name)
    }

    /// The name of the type with number `id`.
    ///
    /// # Panics
    ///
    /// If this builder gave no such number.
    pub fn name(&self, id: TypeId) -> &str {
        assert!(id.index() < self.types.len(), "the builder has no type with this number");
        &self.types[id.index()].name
    }

    /// The type named `name`, which is defined before this, after it, or never: then the
    /// schema is not built.
    pub fn named(&mut self, name: &str) -> TypeId {
        self.mention(name, None)
    }

    pub(crate) fn mention(&mut self, name: &str, origin: Origin) -> TypeId {
        if let Some(&id) = self.type_names.get(name) {
            return id;
        }
        let id = TypeId::new(self.types.len());
        self.types.push(TypeEntry {
            name: name.into(),
            kind: None,
            extended: None,
            built_in: false,
            meta: Meta::default(),
            mentioned: origin,
            interfaces: Vec::new(),
            members: Vec::new(),
            fields: Vec::new(),
            values: Vec::new(),
            inputs: Vec::new(),
            sealed: None,
            check: None,
        });
        self.type_names.insert(name.into(), id);
        id
    }

    /// Defines the type named `name` as one of `kind`. What the type has is added to the
    /// draft this returns, now or later ([`ty`](SchemaBuilder::ty)).
    ///
    /// A name can be defined once. A second definition is an error of the schema, and what
    /// is added to its draft goes to the first.
    pub fn define(&mut self, kind: TypeKind, name: &str) -> TypeDraft<'_> {
        let id = self.named(name);
        self.define_at(id, kind, None);
        TypeDraft { builder: self, id }
    }

    /// Makes `id` a type of `kind`, and says whether it was not one of any kind before.
    pub(crate) fn define_at(&mut self, id: TypeId, kind: TypeKind, origin: Origin) -> bool {
        let entry = &mut self.types[id.index()];
        if entry.kind.is_some() {
            let message = match entry.built_in {
                true => format!("type `{}` is built in, and cannot be defined", entry.name),
                false => format!("type `{}` is defined twice", entry.name),
            };
            self.error(origin, message);
            return false;
        }
        entry.kind = Some(kind);
        entry.meta.origin = origin;
        if let Some((extended, at)) = entry.extended.filter(|(extended, _)| *extended != kind) {
            // That is the one mistake, and what the extension adds is not looked at.
            entry.meta.applied.retain(|applied| applied.origin.is_none());
            entry.interfaces.retain(|(_, origin)| origin.is_none());
            entry.members.retain(|(_, origin)| origin.is_none());
            entry.fields.retain(|field| field.meta.origin.is_none());
            entry.values.retain(|value| value.meta.origin.is_none());
            entry.inputs.retain(|input| input.meta.origin.is_none());
            let message = mismatched(&self.types[id.index()].name, kind, extended);
            self.error(at, message);
        }
        true
    }

    /// The draft of the type with number `id`, to add to it.
    ///
    /// # Panics
    ///
    /// If this builder gave no such number.
    pub fn ty(&mut self, id: TypeId) -> TypeDraft<'_> {
        assert!(id.index() < self.types.len(), "the builder has no type with this number");
        TypeDraft { builder: self, id }
    }

    /// The directive named `name`, without the `@`, which is defined before this, after it,
    /// or never: then the schema is not built.
    pub fn directive_named(&mut self, name: &str) -> DirectiveId {
        self.mention_directive(name, None)
    }

    pub(crate) fn mention_directive(&mut self, name: &str, origin: Origin) -> DirectiveId {
        if let Some(&id) = self.directive_names.get(name) {
            return id;
        }
        let id = DirectiveId::new(self.directives.len());
        self.directives.push(DirectiveEntry {
            name: name.into(),
            defined: false,
            built_in: false,
            repeatable: false,
            locations: 0,
            arguments: Vec::new(),
            meta: Meta::default(),
            mentioned: origin,
            extended: None,
            enforced: None,
        });
        self.directive_names.insert(name.into(), id);
        id
    }

    /// The names of the directives that something refers to and nothing has defined so far, in
    /// the order they were first named: for a layer that knows what they are, and defines
    /// those that a schema uses.
    pub fn undefined_directives(&self) -> impl Iterator<Item = &str> + '_ {
        self.directives.iter().filter(|directive| !directive.defined).map(|directive| &*directive.name)
    }

    /// The names of the types that the directive named `name`, without the `@`, is applied to so
    /// far: for a layer that knows what it means.
    pub fn types_with<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        let directive = self.directive_names.get(name).copied();
        let has = move |ty: &&TypeEntry| ty.meta.applied.iter().any(|applied| Some(applied.directive) == directive);
        self.types.iter().filter(has).map(|ty| &*ty.name)
    }

    /// Defines the directive named `name`, without the `@`. Its arguments and locations are
    /// added to the draft this returns.
    ///
    /// A name can be defined once, and the names of the built-in directives are taken.
    pub fn directive(&mut self, name: &str) -> DirectiveDraft<'_> {
        let id = self.directive_named(name);
        self.define_directive_at(id, None);
        DirectiveDraft { entry: &mut self.directives[id.index()], id }
    }

    /// Makes `id` a defined directive, and says whether it was not one before.
    pub(crate) fn define_directive_at(&mut self, id: DirectiveId, origin: Origin) -> bool {
        let entry = &mut self.directives[id.index()];
        if entry.defined {
            let message = match entry.built_in {
                true => format!("directive `@{}` is built in, and cannot be defined", entry.name),
                false => format!("directive `@{}` is defined twice", entry.name),
            };
            self.error(origin, message);
            return false;
        }
        entry.defined = true;
        entry.meta.origin = origin;
        true
    }

    /// Says that code enforces `directive`: that there is a rule behind it, which has to say yes
    /// before what it is applied to is read. With `on` it is for that object type and its fields, and
    /// this is said again for each that there is a rule for. Without, it is for all of them.
    ///
    /// The schema is then held to it. A rule stands before an object type or a field of one, and before
    /// an interface or a field of one for each object type that implements it. Applied anywhere else,
    /// or to a type that no rule was said to be for, the directive is an error of the schema.
    ///
    /// ```
    /// use manifold_schema::{DirectiveLocation, Schema};
    ///
    /// let mut b = Schema::builder();
    /// b.document(&"type Query { user: User loan: Loan @own } type User { email: String @own } type Loan { id: ID }".parse().unwrap());
    /// let own = b.directive("own").location(DirectiveLocation::FieldDefinition).id();
    /// let user = b.named("User");
    /// b.enforce(own, Some(user));
    /// assert_eq!(b.build().unwrap_err()[0].message(), "directive `@own` is applied to field `Query.loan`, and the code has a rule for it about other types, and none about `Query`");
    /// ```
    ///
    /// # Panics
    ///
    /// If this builder gave no such number.
    pub fn enforce(&mut self, directive: DirectiveId, on: Option<TypeId>) -> &mut Self {
        assert!(directive.index() < self.directives.len(), "the builder has no directive with this number");
        let enforced = &mut self.directives[directive.index()].enforced;
        match (on, enforced) {
            (None, enforced) => *enforced = Some(None),
            (Some(ty), Some(Some(types))) => types.push(ty),
            (Some(ty), enforced @ None) => *enforced = Some(Some(vec![ty])),
            // It is for every type already.
            (Some(_), Some(None)) => {}
        }
        self
    }

    /// Says that the directive named `name` does nothing in the server that this is the code of: it is
    /// for somebody else who reads the schema, or for nobody. This is for a schema that the code is
    /// held to ([`build_as`](SchemaBuilder::build_as)), which has to define the directive, and where
    /// each that is neither enforced nor ignored is an error. A name may come with its `@`.
    pub fn ignore(&mut self, name: &str) -> &mut Self {
        self.ignored.push(name.strip_prefix('@').unwrap_or(name).to_owned());
        self
    }

    /// What code enforces, by the names of the directives.
    pub(crate) fn enforced(&self) -> HashMap<Box<str>, Behind> {
        let types = |types: &Vec<TypeId>| types.iter().map(|ty| self.types[ty.index()].name.clone()).collect();
        let behind = |directive: &DirectiveEntry| directive.enforced.as_ref().map(|on| (directive.name.clone(), Behind::Code(on.as_ref().map(types))));
        self.directives.iter().filter_map(behind).collect()
    }

    /// Says that operations of type `operation` start at the object type `ty`.
    ///
    /// A schema whose builder is told no root type has the types named `Query`, `Mutation`
    /// and `Subscription` for them, where they exist. Once one is told, only those told
    /// count.
    pub fn root(&mut self, operation: OperationType, ty: TypeId) -> &mut Self {
        self.root_at(operation, ty, None, true);
        self
    }

    /// `said` is whether this says what the root types are, as a definition of the schema
    /// does, or adds one to what they are, as an extension does.
    pub(crate) fn root_at(&mut self, operation: OperationType, ty: TypeId, origin: Origin, said: bool) {
        self.roots_said |= said;
        let root = &mut self.roots[root_index(operation)];
        if root.is_some() {
            self.error(origin, format!("the schema has two {operation} types"));
            return;
        }
        *root = Some((ty, origin));
    }

    /// Says whether an extension of a type that nothing defines is its definition. By itself it
    /// is an error, as the specification has it. This is for schemas that were written for a
    /// tool that is not strict about it: with an `extend type Query` in every file, and a
    /// `type Query` in none.
    ///
    /// ```
    /// use manifold_schema::Schema;
    ///
    /// let mut b = Schema::builder();
    /// b.files([("users.graphql", "extend type Query { users: Int }"), ("posts.graphql", "extend type Query { posts: Int }")]);
    /// b.extensions_define(true);
    /// assert_eq!(b.build()?.query_type().fields().len(), 2);
    /// # Ok::<(), manifold_schema::ErrorList>(())
    /// ```
    pub fn extensions_define(&mut self, define: bool) -> &mut Self {
        self.extensions_define = define;
        self
    }

    /// The texts that this was given, in their order.
    pub fn texts(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.sources.iter().map(|source| &*source.text)
    }

    /// Describes the schema itself.
    pub fn description(&mut self, text: &str) -> &mut Self {
        self.schema.description = Some(text.into());
        self
    }

    /// Applies `directive` to the schema itself. Its arguments are added to what this
    /// returns.
    pub fn apply(&mut self, directive: DirectiveId) -> AppliedDraft<'_> {
        AppliedDraft::push(&mut self.schema.applied, directive, None)
    }

    /// Checks everything that was said, and hands out the schema if nothing is wrong with
    /// it. If something is, every error comes back, not only the first.
    pub fn build(mut self) -> Result<Schema, ErrorList> {
        let checks = std::mem::take(&mut self.checks);
        let enforced = self.enforced();
        let Checked { schema, origins, sources } = self.checked()?;
        let mut errors = behind::check(&schema, &origins, &sources, &enforced, &HashSet::new(), false);
        if !errors.is_empty() {
            locate(&mut errors, &sources);
            return Err(ErrorList::new(errors));
        }
        verified(schema, checks, &sources)
    }

    /// The schema, which is right by the rules of the language, with where each part of it came
    /// from. What a layer above holds it to is not looked at.
    pub(crate) fn checked(mut self) -> Result<Checked, ErrorList> {
        self.read_whole()?;
        let Assembled { mut schema, origins, mut errors, sources } = Assembler::run(self);
        let (found, depths) = validate::check(&schema, &origins, &sources);
        errors.extend(found);
        if !errors.is_empty() {
            locate(&mut errors, &sources);
            return Err(ErrorList::new(errors));
        }
        for (input, depth) in depths {
            schema.inputs[input].default_depth = depth;
        }
        Ok(Checked { schema, origins, sources })
    }

    /// Nothing, if every text could be read.
    pub(crate) fn read_whole(&mut self) -> Result<(), ErrorList> {
        let mut unread = std::mem::take(&mut self.unread);
        if unread.is_empty() {
            return Ok(());
        }
        locate(&mut unread, &self.sources);
        Err(ErrorList::new(unread))
    }

    /// What layers above hold the schema to.
    pub(crate) fn take_checks(&mut self) -> Vec<Verify> {
        std::mem::take(&mut self.checks)
    }
}

/// A schema that is right, as far as the language goes.
pub(crate) struct Checked {
    pub(crate) schema: Schema,
    pub(crate) origins: Origins,
    pub(crate) sources: Vec<Source>,
}

/// Holds `schema` to what layers above ask of it, and hands it out.
pub(crate) fn verified(schema: Schema, checks: Vec<Verify>, sources: &[Source]) -> Result<Schema, ErrorList> {
    let mut errors: Vec<Error> = checks.into_iter().flat_map(|check| check(&schema)).map(Error::new).collect();
    if errors.is_empty() {
        return Ok(schema);
    }
    locate(&mut errors, sources);
    Err(ErrorList::new(errors))
}

/// What is wrong with an extension of the type `name`, which is of `kind`, as one of `extended`.
pub(crate) fn mismatched(name: &str, kind: TypeKind, extended: TypeKind) -> String {
    format!("type `{name}` is {}, and cannot be extended as {}", article(kind), article(extended))
}

/// An error about what came from `origin`. Where that is in its text is found when the
/// errors are handed out.
pub(crate) fn located(_sources: &[Source], origin: Origin, message: impl Into<String>) -> Error {
    let error = Error::new(message);
    match origin {
        Some((document, span)) => error.about(document as usize, span),
        None => error,
    }
}

// ---------------------------------------------------------------------------------------
// Drafts
// ---------------------------------------------------------------------------------------

/// A directive being applied, in a schema that is being built.
pub struct AppliedDraft<'b> {
    entry: &'b mut AppliedEntry,
}

impl<'b> AppliedDraft<'b> {
    pub(crate) fn push(applied: &'b mut Vec<AppliedEntry>, directive: DirectiveId, origin: Origin) -> Self {
        applied.push(AppliedEntry { directive, arguments: Vec::new(), origin });
        AppliedDraft { entry: applied.last_mut().expect("just pushed") }
    }

    /// Gives the argument named `name` the value `value`.
    pub fn argument(self, name: &str, value: impl Into<Value>) -> Self {
        self.entry.arguments.push((name.into(), value.into()));
        self
    }
}

/// Gives a draft what everything of a schema can have.
macro_rules! described {
    ($name:ident, $($meta:tt)+) => {
        impl<'b> $name<'b> {
            /// Says what this is, for those who read the schema.
            #[allow(unused_mut)]
            pub fn description(mut self, text: &str) -> Self {
                self.$($meta)+.description = Some(text.into());
                self
            }

            /// Applies `directive` here. Its arguments are added to what this returns.
            pub fn apply(&mut self, directive: DirectiveId) -> AppliedDraft<'_> {
                AppliedDraft::push(&mut self.$($meta)+.applied, directive, None)
            }
        }
    };
}

/// Gives a draft `deprecated`, for what the built-in directive may be applied to.
macro_rules! deprecable {
    ($name:ident) => {
        impl<'b> $name<'b> {
            /// Marks this as deprecated, for `reason`: applies `@deprecated`.
            pub fn deprecated(mut self, reason: &str) -> Self {
                self.apply(DirectiveId::DEPRECATED).argument("reason", reason);
                self
            }
        }
    };
}

/// A type of a schema that is being built.
pub struct TypeDraft<'b> {
    builder: &'b mut SchemaBuilder,
    id: TypeId,
}

described!(TypeDraft, entry().meta);

impl<'b> TypeDraft<'b> {
    pub(crate) fn entry(&mut self) -> &mut TypeEntry {
        &mut self.builder.types[self.id.index()]
    }

    /// The number of the type.
    pub fn id(&self) -> TypeId {
        self.id
    }

    /// Says that the type, an object or an interface, implements `interface`.
    pub fn implement(mut self, interface: TypeId) -> Self {
        self.entry().interfaces.push((interface, None));
        self
    }

    /// Adds the object type `object` to the members of the type, a union.
    pub fn member(mut self, object: TypeId) -> Self {
        self.entry().members.push((object, None));
        self
    }

    /// Adds a field to the type, an object or an interface.
    pub fn field(&mut self, name: &str, ty: TypeRef) -> FieldDraft<'_> {
        let fields = &mut self.entry().fields;
        fields.push(FieldEntry { name: name.into(), ty, arguments: Vec::new(), meta: Meta::default() });
        FieldDraft { entry: fields.last_mut().expect("just pushed") }
    }

    /// Adds a value to the type, an enum.
    pub fn value(&mut self, name: &str) -> EnumValueDraft<'_> {
        let values = &mut self.entry().values;
        values.push(EnumValueEntry { name: name.into(), meta: Meta::default() });
        EnumValueDraft { entry: values.last_mut().expect("just pushed") }
    }

    /// Adds a field to the type, an input object.
    pub fn input_field(&mut self, name: &str, ty: TypeRef) -> InputValueDraft<'_> {
        InputValueDraft::push(&mut self.entry().inputs, name, ty)
    }

    /// Makes the type, an input object, one of which exactly one field is given: applies
    /// `@oneOf`.
    pub fn one_of(mut self) -> Self {
        self.apply(DirectiveId::ONE_OF);
        self
    }

    /// Says where the type, a scalar, is specified: applies `@specifiedBy`.
    pub fn specified_by(mut self, url: &str) -> Self {
        self.apply(DirectiveId::SPECIFIED_BY).argument("url", url);
        self
    }

    /// Gives the type, a scalar of the schema's own, the code that says whether a value is
    /// one of its values, and what is wrong with one that is not. Whatever is given for the
    /// scalar is then held to it, wherever a value is checked or made
    /// ([`Schema::fits`], [`Schema::coerce`]): a default of the schema when the schema is
    /// built, what a document writes when the document is checked, the value of a variable
    /// when a request is read.
    ///
    /// `check` is handed the value as it is made, which is as it was given, in the one form
    /// that every value is made in: a number as its text, a string of JSON as a string. A
    /// value with a variable inside it is checked once the variable has its value. What a
    /// variable brings is as deep as it was given, so such a value may nest deeper than
    /// [`Value::MAX_DEPTH`], by as much again at most: a check that goes down a value by
    /// calling itself has that to reckon with.
    ///
    /// A value that stands for a whole variable is not checked where the variable is put
    /// in: it was checked when the variable was read, for the variable's own type.
    ///
    /// A scalar has one check: a second one takes the place of the first. A scalar without
    /// a check takes whatever it is given. A check that panics is not caught, here or by
    /// anything that reads a request.
    ///
    /// ```
    /// use manifold_schema::{Schema, TypeId, TypeKind, TypeRef, Value};
    ///
    /// let mut b = Schema::builder();
    /// let even = b.define(TypeKind::Scalar, "Even").check(|value| match value.as_i32() {
    ///     Some(number) if number % 2 == 0 => Ok(()),
    ///     _ => Err("it is not an even integer".to_owned()),
    /// });
    /// let even = TypeRef::new(even.id());
    /// let mut query = b.define(TypeKind::Object, "Query");
    /// query.field("half", TypeRef::new(TypeId::INT)).argument("of", even);
    /// let schema = b.build()?;
    ///
    /// let no_variable = |_: &str| None;
    /// assert_eq!(schema.coerce(&Value::from(4), even, &no_variable).unwrap(), Some(Value::from(4)));
    /// assert_eq!(schema.coerce(&Value::from(3), even, &no_variable).unwrap_err().problem, "it is not an even integer");
    /// # Ok::<(), manifold_schema::ErrorList>(())
    /// ```
    pub fn check(mut self, check: impl Fn(&Value) -> Result<(), String> + Send + Sync + 'static) -> Self {
        self.entry().check = Some(Arc::new(check));
        self
    }
}

/// A field of a type, in a schema that is being built.
pub struct FieldDraft<'b> {
    entry: &'b mut FieldEntry,
}

described!(FieldDraft, entry.meta);
deprecable!(FieldDraft);

impl<'b> FieldDraft<'b> {
    /// Adds an argument to the field.
    pub fn argument(&mut self, name: &str, ty: TypeRef) -> InputValueDraft<'_> {
        InputValueDraft::push(&mut self.entry.arguments, name, ty)
    }
}

/// An argument of a field or of a directive, or a field of an input object, in a schema
/// that is being built.
pub struct InputValueDraft<'b> {
    entry: &'b mut InputEntry,
}

described!(InputValueDraft, entry.meta);
deprecable!(InputValueDraft);

impl<'b> InputValueDraft<'b> {
    pub(crate) fn push(inputs: &'b mut Vec<InputEntry>, name: &str, ty: TypeRef) -> Self {
        inputs.push(InputEntry { name: name.into(), ty, default: None, meta: Meta::default() });
        InputValueDraft { entry: inputs.last_mut().expect("just pushed") }
    }

    /// Gives the value that stands where none is given.
    pub fn default_value(self, value: impl Into<Value>) -> Self {
        self.entry.default = Some(value.into());
        self
    }
}

/// A value of an enum, in a schema that is being built.
pub struct EnumValueDraft<'b> {
    entry: &'b mut EnumValueEntry,
}

described!(EnumValueDraft, entry.meta);
deprecable!(EnumValueDraft);

/// A directive that a schema defines, while the schema is being built.
pub struct DirectiveDraft<'b> {
    entry: &'b mut DirectiveEntry,
    id: DirectiveId,
}

described!(DirectiveDraft, entry.meta);
deprecable!(DirectiveDraft);

impl<'b> DirectiveDraft<'b> {
    /// The number of the directive.
    pub fn id(&self) -> DirectiveId {
        self.id
    }

    /// Adds an argument to the directive.
    pub fn argument(&mut self, name: &str, ty: TypeRef) -> InputValueDraft<'_> {
        InputValueDraft::push(&mut self.entry.arguments, name, ty)
    }

    /// Lets the directive be applied more than once in one place.
    pub fn repeatable(self) -> Self {
        self.entry.repeatable = true;
        self
    }

    /// Lets the directive be applied at `location`. A directive needs at least one.
    pub fn location(self, location: DirectiveLocation) -> Self {
        self.entry.locations |= location_bit(location);
        self
    }
}

// ---------------------------------------------------------------------------------------
// Laying the tables out
// ---------------------------------------------------------------------------------------

/// Where each thing of an assembled schema came from, by its number.
#[derive(Default)]
pub(crate) struct Origins {
    pub(crate) types: Vec<Origin>,
    pub(crate) fields: Vec<Origin>,
    pub(crate) inputs: Vec<Origin>,
    pub(crate) enum_values: Vec<Origin>,
    pub(crate) directives: Vec<Origin>,
    /// The directives that are extended and not defined, which has been told.
    pub(crate) extended: Vec<DirectiveId>,
    pub(crate) applied: Vec<Origin>,
    /// Beside the schema's list of types: where a type is said to be implemented, or to be
    /// a member.
    pub(crate) type_lists: Vec<Origin>,
    pub(crate) roots: [Origin; 3],
    /// Whether the root types were said, and are not the types with the default names.
    pub(crate) roots_said: bool,
    pub(crate) schema: Origin,
}

pub(crate) struct Assembled {
    pub(crate) schema: Schema,
    pub(crate) origins: Origins,
    pub(crate) errors: Vec<Error>,
    pub(crate) sources: Vec<Source>,
}

/// Lays what a builder holds out in the tables of a schema, valid or not.
pub(crate) struct Assembler {
    schema: Schema,
    origins: Origins,
    errors: Vec<Error>,
    sources: Vec<Source>,
}

/// The reason an element is deprecated for, if `@deprecated` is applied to it.
fn deprecation(applied: &[AppliedEntry]) -> Option<Box<str>> {
    let deprecated = applied.iter().find(|applied| applied.directive == DirectiveId::DEPRECATED)?;
    let reason = deprecated.arguments.iter().find(|(name, _)| &**name == "reason");
    Some(match reason {
        Some((_, Value::String(reason))) => reason.clone(),
        _ => builtin::NO_REASON.into(),
    })
}

impl Assembler {
    pub(crate) fn run(builder: SchemaBuilder) -> Assembled {
        let SchemaBuilder { mut types, type_names, directives, directive_names, schema: meta, roots, roots_said, extensions_define, mut errors, sources, .. } = builder;
        // What was extended and never defined is defined by that, or is said to be wrong here,
        // and is laid out as if it were: so it is one error, and not one for each use.
        for entry in &mut types {
            let (None, Some((kind, at))) = (entry.kind, entry.extended) else { continue };
            (entry.kind, entry.meta.origin) = (Some(kind), at);
            if !extensions_define {
                let message = format!("type `{}` is extended, and is not defined: define it, or let extensions define (`extensions_define`)", entry.name);
                errors.push(located(&sources, at, message));
            }
        }
        let mut extended = Vec::new();
        for (index, entry) in directives.iter().enumerate().filter(|(_, entry)| !entry.defined) {
            if let Some(at) = entry.extended {
                extended.push(DirectiveId::new(index));
                errors.push(located(&sources, at, format!("directive `@{}` is extended, and is not defined", entry.name)));
            }
        }
        let schema = Schema {
            types: Vec::with_capacity(types.len()),
            fields: Vec::new(),
            inputs: Vec::new(),
            enum_values: Vec::new(),
            directives: Vec::with_capacity(directives.len()),
            applied: Vec::new(),
            applied_arguments: Vec::new(),
            type_lists: (0..types.len()).map(TypeId::new).collect(),
            sorted: Vec::new(),
            type_names,
            directive_names,
            roots: [None; 3],
            meta: [FieldId(0); 3],
            description: meta.description,
            schema_directives: Run::default(),
        };
        let mut assembler = Assembler { schema, origins: Origins { extended, ..Origins::default() }, errors, sources };
        assembler.origins.type_lists.resize(types.len(), None);
        assembler.origins.schema = meta.origin;
        assembler.origins.roots_said = roots_said;
        assembler.schema.schema_directives = assembler.applied(meta.applied);

        for entry in directives {
            assembler.directive(entry);
        }
        let kinds: Vec<Option<TypeKind>> = types.iter().map(|entry| entry.kind).collect();
        for (index, entry) in types.into_iter().enumerate() {
            assembler.ty(TypeId::new(index), entry);
        }
        assembler.possible_types(&kinds);

        let defaults = [(OperationType::Query, "Query"), (OperationType::Mutation, "Mutation"), (OperationType::Subscription, "Subscription")];
        for (index, (operation, name)) in defaults.into_iter().enumerate() {
            let default = assembler.schema.type_names.get(name).copied().filter(|id| kinds[id.index()].is_some());
            let (told, origin) = (roots[index].map(|(id, _)| id), roots[index].and_then(|(_, origin)| origin));
            // An extension of a schema that was never written adds to the default names.
            assembler.schema.roots[index] = match roots_said {
                true => told,
                false => told.or(default),
            };
            if let (false, Some(told), Some(default)) = (roots_said, told, default) {
                if told != default {
                    let told = &assembler.schema.types[told.index()].name;
                    let message = format!("the schema has two {operation} types: `{name}`, by its name, and `{told}`");
                    assembler.errors.push(located(&assembler.sources, origin, message));
                }
            }
            assembler.origins.roots[index] = origin;
        }
        assembler.meta_fields();
        let Assembler { schema, origins, errors, sources } = assembler;
        Assembled { schema, origins, errors, sources }
    }

    /// Puts the meta-fields of introspection on record, after the fields of every type.
    fn meta_fields(&mut self) {
        let named = |schema: &Schema, name: &str| schema.type_names.get(name).copied().unwrap_or(TypeId::STRING);
        let parent = self.schema.roots[0].unwrap_or(TypeId::STRING);
        let fields = [
            ("__typename", TypeRef::new(TypeId::STRING).non_null(), None),
            ("__schema", TypeRef::new(named(&self.schema, "__Schema")).non_null(), None),
            ("__type", TypeRef::new(named(&self.schema, "__Type")), Some(("name", TypeRef::new(TypeId::STRING).non_null()))),
        ];
        for (index, (name, ty, argument)) in fields.into_iter().enumerate() {
            let argument = argument.map(|(name, ty)| InputEntry { name: name.into(), ty, default: None, meta: Meta::default() });
            let (arguments, by_name) = self.inputs(argument.into_iter().collect());
            self.schema.meta[index] = FieldId::new(self.schema.fields.len());
            self.origins.fields.push(None);
            self.schema.fields.push(FieldRecord { name: name.into(), parent, description: None, directives: Run::default(), deprecation: None, ty, arguments, by_name });
        }
    }

    fn applied(&mut self, applied: Vec<AppliedEntry>) -> Run {
        let start = self.schema.applied.len();
        for entry in applied {
            let first = self.schema.applied_arguments.len();
            self.schema.applied_arguments.extend(entry.arguments.into_iter().map(|(name, value)| AppliedArgument { name, value }));
            let arguments = Run::new(first, self.schema.applied_arguments.len());
            self.schema.applied.push(AppliedRecord { directive: entry.directive, arguments });
            self.origins.applied.push(entry.origin);
        }
        Run::new(start, self.schema.applied.len())
    }

    /// Lists the children of `run` sorted by name, as the numbers they have in their table.
    fn sorted<'a>(sorted: &mut Vec<u32>, run: Run, name_of: impl Fn(u32) -> &'a str) -> Run {
        let start = sorted.len();
        sorted.extend(run.iter());
        sorted[start..].sort_by(|&a, &b| name_of(a).cmp(name_of(b)));
        Run::new(start, sorted.len())
    }

    /// Puts input values on record, and returns them in order and sorted by name.
    fn inputs(&mut self, inputs: Vec<InputEntry>) -> (Run, Run) {
        // The directives of each go on record first, so that the input values stand side by
        // side.
        let start = self.schema.inputs.len();
        for entry in inputs {
            let deprecation = deprecation(&entry.meta.applied);
            let directives = self.applied(entry.meta.applied);
            self.origins.inputs.push(entry.meta.origin);
            self.schema.inputs.push(InputValueRecord {
                name: entry.name,
                description: entry.meta.description,
                directives,
                deprecation,
                ty: entry.ty,
                default: entry.default,
                default_depth: 0,
            });
        }
        let run = Run::new(start, self.schema.inputs.len());
        let inputs = &self.schema.inputs;
        (run, Self::sorted(&mut self.schema.sorted, run, |id| &inputs[id as usize].name))
    }

    fn directive(&mut self, entry: DirectiveEntry) {
        let deprecation = deprecation(&entry.meta.applied);
        let directives = self.applied(entry.meta.applied);
        let (arguments, by_name) = self.inputs(entry.arguments);
        self.origins.directives.push(entry.meta.origin.or(entry.mentioned));
        self.schema.directives.push(DirectiveRecord {
            name: entry.name,
            defined: entry.defined,
            built_in: entry.built_in,
            description: entry.meta.description,
            directives,
            deprecation,
            arguments,
            by_name,
            repeatable: entry.repeatable,
            locations: entry.locations,
        });
    }

    /// Refuses the parts of a type that its kind does not have.
    fn misplaced(&mut self, entry: &TypeEntry, kind: TypeKind, what: &str, has: bool, kinds: &[TypeKind]) -> bool {
        let misplaced = has && !kinds.contains(&kind);
        if misplaced && entry.kind.is_some() {
            let message = format!("type `{}` is {}, and cannot have {what}", entry.name, article(kind));
            self.errors.push(located(&self.sources, entry.meta.origin, message));
        }
        misplaced
    }

    fn ty(&mut self, id: TypeId, mut entry: TypeEntry) {
        // A type that was never defined is laid out as a scalar, and the checks say what it
        // is.
        let kind = entry.kind.unwrap_or(TypeKind::Scalar);
        if let Some(sealed) = entry.sealed.filter(|sealed| *sealed != entry.sizes() || entry.meta.description.is_some()) {
            // What was added is told by where it came from, if any of it came from a text.
            let interfaces = entry.interfaces.iter().skip(sealed[0]).map(|(_, origin)| *origin);
            let members = entry.members.iter().skip(sealed[1]).map(|(_, origin)| *origin);
            let fields = entry.fields.iter().skip(sealed[2]).map(|field| field.meta.origin);
            let values = entry.values.iter().skip(sealed[3]).map(|value| value.meta.origin);
            let inputs = entry.inputs.iter().skip(sealed[4]).map(|input| input.meta.origin);
            let origin = interfaces.chain(members).chain(fields).chain(values).chain(inputs).flatten().next();
            let message = format!("type `{}` is built in, and takes nothing but directives", entry.name);
            self.errors.push(located(&self.sources, origin, message));
            entry.meta.description = None;
            entry.interfaces.truncate(sealed[0]);
            entry.members.truncate(sealed[1]);
            entry.fields.truncate(sealed[2]);
            entry.values.truncate(sealed[3]);
            entry.inputs.truncate(sealed[4]);
        }
        let fielded = [TypeKind::Object, TypeKind::Interface];
        if self.misplaced(&entry, kind, "interfaces to implement", !entry.interfaces.is_empty(), &fielded) {
            entry.interfaces.clear();
        }
        if self.misplaced(&entry, kind, "fields", !entry.fields.is_empty(), &fielded) {
            entry.fields.clear();
        }
        if self.misplaced(&entry, kind, "members", !entry.members.is_empty(), &[TypeKind::Union]) {
            entry.members.clear();
        }
        if self.misplaced(&entry, kind, "values", !entry.values.is_empty(), &[TypeKind::Enum]) {
            entry.values.clear();
        }
        if self.misplaced(&entry, kind, "input fields", !entry.inputs.is_empty(), &[TypeKind::InputObject]) {
            entry.inputs.clear();
        }

        if entry.check.is_some() && entry.kind.is_some() && (kind != TypeKind::Scalar || entry.built_in) {
            let message = match entry.built_in {
                true => format!("type `{}` is built in, and cannot have a check of its values", entry.name),
                false => format!("type `{}` is {}, and cannot have a check of its values", entry.name, article(kind)),
            };
            self.errors.push(located(&self.sources, entry.meta.origin, message));
            entry.check = None;
        }

        let one_of = entry.meta.applied.iter().any(|applied| applied.directive == DirectiveId::ONE_OF);
        let specified = entry.meta.applied.iter().find(|applied| applied.directive == DirectiveId::SPECIFIED_BY);
        let specified_by = specified.and_then(|applied| match applied.arguments.iter().find(|(name, _)| &**name == "url") {
            Some((_, Value::String(url))) => Some(url.clone()),
            _ => None,
        });
        let directives = self.applied(entry.meta.applied);
        let interfaces = self.type_list(entry.interfaces);
        let possible = self.type_list(entry.members);

        let first = self.schema.fields.len();
        for field in entry.fields {
            let deprecation = deprecation(&field.meta.applied);
            let directives = self.applied(field.meta.applied);
            let (arguments, by_name) = self.inputs(field.arguments);
            self.origins.fields.push(field.meta.origin);
            self.schema.fields.push(FieldRecord { name: field.name, parent: id, description: field.meta.description, directives, deprecation, ty: field.ty, arguments, by_name });
        }
        let fields = Run::new(first, self.schema.fields.len());

        let first = self.schema.enum_values.len();
        for value in entry.values {
            let deprecation = deprecation(&value.meta.applied);
            let directives = self.applied(value.meta.applied);
            self.origins.enum_values.push(value.meta.origin);
            self.schema.enum_values.push(EnumValueRecord { name: value.name, description: value.meta.description, directives, deprecation });
        }
        let values = Run::new(first, self.schema.enum_values.len());

        let (inputs, inputs_by_name) = self.inputs(entry.inputs);
        // A type has children of one kind at most, so one sorted list serves.
        let schema = &mut self.schema;
        let by_name = match kind {
            TypeKind::Object | TypeKind::Interface => Self::sorted(&mut schema.sorted, fields, |id| &schema.fields[id as usize].name),
            TypeKind::Enum => Self::sorted(&mut schema.sorted, values, |id| &schema.enum_values[id as usize].name),
            _ => inputs_by_name,
        };

        self.origins.types.push(entry.meta.origin.or(entry.mentioned));
        self.schema.types.push(TypeRecord {
            name: entry.name,
            kind,
            defined: entry.kind.is_some(),
            built_in: entry.built_in,
            description: entry.meta.description,
            directives,
            interfaces,
            possible,
            fields,
            values,
            inputs,
            by_name,
            possible_sorted: Run::default(),
            one_of,
            specified_by,
            check: entry.check,
        });
    }

    fn type_list(&mut self, types: Vec<(TypeId, Origin)>) -> Run {
        let start = self.schema.type_lists.len();
        for (id, origin) in types {
            self.schema.type_lists.push(id);
            self.origins.type_lists.push(origin);
        }
        Run::new(start, self.schema.type_lists.len())
    }

    /// Gives each interface the object types that implement it.
    fn possible_types(&mut self, kinds: &[Option<TypeKind>]) {
        let mut implementers: Vec<Vec<(TypeId, Origin)>> = vec![Vec::new(); kinds.len()];
        for (index, record) in self.schema.types.iter().enumerate() {
            if kinds[index] != Some(TypeKind::Object) {
                continue;
            }
            for at in record.interfaces.iter() {
                let interface = self.schema.type_lists[at as usize];
                let listed = &mut implementers[interface.index()];
                if kinds[interface.index()] == Some(TypeKind::Interface) && listed.last().map(|(id, _)| id.index()) != Some(index) {
                    listed.push((TypeId::new(index), None));
                }
            }
        }
        for (index, objects) in implementers.into_iter().enumerate() {
            if !objects.is_empty() {
                let possible = self.type_list(objects);
                self.schema.types[index].possible = possible;
            }
        }
        // The possible types of each abstract type once more, sorted, for finding one.
        for index in 0..self.schema.types.len() {
            let possible = self.schema.types[index].possible;
            let start = self.schema.sorted.len();
            self.schema.sorted.extend(possible.iter().map(|at| self.schema.type_lists[at as usize].0));
            self.schema.sorted[start..].sort_unstable();
            self.schema.types[index].possible_sorted = Run::new(start, self.schema.sorted.len());
        }
    }
}

/// A kind of type with its article, for a message.
pub(crate) fn article(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::Scalar => "a scalar",
        TypeKind::Object => "an object type",
        TypeKind::Interface => "an interface",
        TypeKind::Union => "a union",
        TypeKind::Enum => "an enum",
        TypeKind::InputObject => "an input object",
    }
}
