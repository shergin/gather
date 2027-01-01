//! The schema: what a type system says, kept as flat tables, and the readers that walk them.
//!
//! The children of one parent stand side by side in their table: the fields of a type, the
//! arguments of a field, the values of an enum. A parent holds a run, which is two numbers,
//! and a second run of the same children sorted by name, for finding one.

use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;
use std::sync::Arc;

use manifold_syntax::{DirectiveLocation, Document, OperationType, TypeKind};

use crate::build::SchemaBuilder;
use crate::error::ErrorList;
use crate::ty::{DirectiveId, EnumValueId, FieldId, InputValueId, TypeId, TypeRef};
use crate::value::Value;

// ---------------------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------------------

/// Neighbours in one table: the children of one parent.
#[derive(Clone, Copy, Default)]
pub(crate) struct Run {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Run {
    pub(crate) fn new(start: usize, end: usize) -> Run {
        let number = |index: usize| u32::try_from(index).expect("a schema has fewer than 2^32 things of a kind");
        Run { start: number(start), end: number(end) }
    }

    pub(crate) fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    pub(crate) fn iter(self) -> std::ops::Range<u32> {
        self.start..self.end
    }
}

/// What says whether a value is one of a custom scalar's, and what is wrong with one that
/// is not.
pub(crate) type Check = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct TypeRecord {
    pub(crate) name: Box<str>,
    pub(crate) kind: TypeKind,
    /// False for a type that was named and never defined. Such a schema is not handed out;
    /// the checks read the flag to say so once, and not once for each use of the type.
    pub(crate) defined: bool,
    pub(crate) built_in: bool,
    pub(crate) description: Option<Box<str>>,
    /// The directives applied to the type.
    pub(crate) directives: Run,
    /// The interfaces the type says it implements, in the list of types.
    pub(crate) interfaces: Run,
    /// The members of a union, or the object types that implement an interface, in the list
    /// of types.
    pub(crate) possible: Run,
    pub(crate) fields: Run,
    pub(crate) values: Run,
    pub(crate) inputs: Run,
    /// The fields, values or input fields, whichever the kind has, sorted by name.
    pub(crate) by_name: Run,
    /// The possible types again, sorted by number, for finding one.
    pub(crate) possible_sorted: Run,
    pub(crate) one_of: bool,
    pub(crate) specified_by: Option<Box<str>>,
    /// For a scalar of the schema's own: what checks the values given for it, if anything
    /// does.
    pub(crate) check: Option<Check>,
}

#[derive(Clone)]
pub(crate) struct FieldRecord {
    pub(crate) name: Box<str>,
    pub(crate) parent: TypeId,
    pub(crate) description: Option<Box<str>>,
    pub(crate) directives: Run,
    pub(crate) deprecation: Option<Box<str>>,
    pub(crate) ty: TypeRef,
    pub(crate) arguments: Run,
    pub(crate) by_name: Run,
}

#[derive(Clone)]
pub(crate) struct InputValueRecord {
    pub(crate) name: Box<str>,
    pub(crate) description: Option<Box<str>>,
    pub(crate) directives: Run,
    pub(crate) deprecation: Option<Box<str>>,
    pub(crate) ty: TypeRef,
    pub(crate) default: Option<Value>,
    /// How deep the default nests as it is made, with the defaults of the fields it leaves
    /// out filled in. Measured once the schema is known to be right.
    pub(crate) default_depth: u8,
}

#[derive(Clone)]
pub(crate) struct EnumValueRecord {
    pub(crate) name: Box<str>,
    pub(crate) description: Option<Box<str>>,
    pub(crate) directives: Run,
    pub(crate) deprecation: Option<Box<str>>,
}

#[derive(Clone)]
pub(crate) struct DirectiveRecord {
    pub(crate) name: Box<str>,
    pub(crate) defined: bool,
    pub(crate) built_in: bool,
    pub(crate) description: Option<Box<str>>,
    /// The directives applied to the definition.
    pub(crate) directives: Run,
    pub(crate) deprecation: Option<Box<str>>,
    pub(crate) arguments: Run,
    pub(crate) by_name: Run,
    pub(crate) repeatable: bool,
    /// One bit for each location, in the order of [`DirectiveLocation::ALL`].
    pub(crate) locations: u32,
}

/// A directive where it is applied.
#[derive(Clone)]
pub(crate) struct AppliedRecord {
    pub(crate) directive: DirectiveId,
    pub(crate) arguments: Run,
}

#[derive(Clone)]
pub(crate) struct AppliedArgument {
    pub(crate) name: Box<str>,
    pub(crate) value: Value,
}

pub(crate) fn location_bit(location: DirectiveLocation) -> u32 {
    1 << location as u32
}

// ---------------------------------------------------------------------------------------
// The schema
// ---------------------------------------------------------------------------------------

/// A GraphQL schema: its types and directives, and the types its operations start at.
///
/// A schema is data and nothing else. It holds no code and knows no Rust type, so one schema
/// serves whatever resolves it, and a tool that resolves nothing can hold one too. It is
/// built in code with a [`SchemaBuilder`], read from the type system's language, or both;
/// either way it is checked whole before it is handed out, and what exists is valid.
///
/// What it hands out are readers: small `Copy` values that borrow the schema. The things of
/// a schema also have numbers ([`TypeId`], [`FieldId`] and so on), dense from 0, for tables
/// kept beside it.
///
/// Every schema has the five scalars and five directives that the specification defines,
/// and the types of introspection. They are marked as built in, and are left out when the
/// schema is written.
///
/// ```
/// use manifold_schema::Schema;
///
/// let schema: Schema = "type Query { user(id: ID!): User } type User { name: String! }".parse()?;
///
/// let user = schema.query_type().field("user").unwrap();
/// assert_eq!(schema.written(user.ty()).to_string(), "User");
/// assert_eq!(schema.written(user.argument("id").unwrap().ty()).to_string(), "ID!");
/// # Ok::<(), manifold_schema::ErrorList>(())
/// ```
///
/// Written with `{}`, a schema is the text of a type system that says the same.
#[derive(Clone)]
pub struct Schema {
    pub(crate) types: Vec<TypeRecord>,
    pub(crate) fields: Vec<FieldRecord>,
    pub(crate) inputs: Vec<InputValueRecord>,
    pub(crate) enum_values: Vec<EnumValueRecord>,
    pub(crate) directives: Vec<DirectiveRecord>,
    pub(crate) applied: Vec<AppliedRecord>,
    pub(crate) applied_arguments: Vec<AppliedArgument>,
    /// Lists of types: first every type once, in order, then the interfaces of each type and
    /// the possible types of each abstract one.
    pub(crate) type_lists: Vec<TypeId>,
    /// Children sorted by name, as numbers in the table of their kind; and the possible types
    /// of each abstract type sorted by number.
    pub(crate) sorted: Vec<u32>,
    pub(crate) type_names: HashMap<Box<str>, TypeId>,
    pub(crate) directive_names: HashMap<Box<str>, DirectiveId>,
    /// The root types, in the order of query, mutation, subscription.
    pub(crate) roots: [Option<TypeId>; 3],
    /// The meta-fields of introspection, in the order of [`MetaField`]. They stand after the
    /// fields of every type, in no type's run.
    pub(crate) meta: [FieldId; 3],
    pub(crate) description: Option<Box<str>>,
    /// The directives applied to the schema itself.
    pub(crate) schema_directives: Run,
}

/// A field of introspection that no type lists and a selection can still name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetaField {
    /// `__typename: String!`, in any object, interface or union type.
    Typename,
    /// `__schema: __Schema!`, in the query type.
    Schema,
    /// `__type(name: String!): __Type`, in the query type.
    Type,
}

pub(crate) fn root_index(operation: OperationType) -> usize {
    match operation {
        OperationType::Query => 0,
        OperationType::Mutation => 1,
        OperationType::Subscription => 2,
    }
}

impl Schema {
    /// A builder that holds what every schema has, and nothing else yet.
    pub fn builder() -> SchemaBuilder {
        SchemaBuilder::new()
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The directives applied to the schema itself.
    pub fn directives(&self) -> List<'_, Directive<'_>> {
        self.list(self.schema_directives)
    }

    /// Every type, in the order of their numbers, those that are built in included.
    pub fn types(&self) -> List<'_, TypeDefinition<'_>> {
        self.list(Run::new(0, self.types.len()))
    }

    /// The type with number `id`.
    ///
    /// # Panics
    ///
    /// If this schema has no such number. A number of another schema that this one has too
    /// reads as this schema's type.
    pub fn type_definition(&self, id: TypeId) -> TypeDefinition<'_> {
        assert!(id.index() < self.types.len(), "the schema has no type with this number");
        TypeDefinition { schema: self, id }
    }

    pub fn type_named(&self, name: &str) -> Option<TypeDefinition<'_>> {
        self.type_names.get(name).map(|&id| TypeDefinition { schema: self, id })
    }

    /// The field with number `id`.
    ///
    /// # Panics
    ///
    /// If this schema has no such number.
    pub fn field(&self, id: FieldId) -> FieldDefinition<'_> {
        assert!(id.index() < self.fields.len(), "the schema has no field with this number");
        FieldDefinition { schema: self, id: id.0 }
    }

    /// The argument or input field with number `id`.
    ///
    /// # Panics
    ///
    /// If this schema has no such number.
    pub fn input_value(&self, id: InputValueId) -> InputValueDefinition<'_> {
        assert!(id.index() < self.inputs.len(), "the schema has no input value with this number");
        InputValueDefinition { schema: self, id: id.0 }
    }

    /// The enum value with number `id`.
    ///
    /// # Panics
    ///
    /// If this schema has no such number.
    pub fn enum_value(&self, id: EnumValueId) -> EnumValueDefinition<'_> {
        assert!(id.index() < self.enum_values.len(), "the schema has no enum value with this number");
        EnumValueDefinition { schema: self, id: id.0 }
    }

    /// Every directive the schema defines, in the order of their numbers, those that are
    /// built in included.
    pub fn directive_definitions(&self) -> List<'_, DirectiveDefinition<'_>> {
        self.list(Run::new(0, self.directives.len()))
    }

    /// The directive with number `id`.
    ///
    /// # Panics
    ///
    /// If this schema has no such number.
    pub fn directive_definition(&self, id: DirectiveId) -> DirectiveDefinition<'_> {
        assert!(id.index() < self.directives.len(), "the schema has no directive with this number");
        DirectiveDefinition { schema: self, id: id.0 }
    }

    /// The directive named `name`, without the `@`.
    pub fn directive_named(&self, name: &str) -> Option<DirectiveDefinition<'_>> {
        self.directive_names.get(name).map(|&id| DirectiveDefinition { schema: self, id: id.0 })
    }

    /// The object type that operations of type `operation` start at, if the schema has such
    /// operations.
    pub fn root(&self, operation: OperationType) -> Option<TypeDefinition<'_>> {
        self.roots[root_index(operation)].map(|id| TypeDefinition { schema: self, id })
    }

    /// The object type that queries start at. Every schema has one.
    pub fn query_type(&self) -> TypeDefinition<'_> {
        let id = self.roots[0].expect("a schema that was built has a query type");
        TypeDefinition { schema: self, id }
    }

    /// One of the meta-fields of introspection. They are in no type's fields; a selection
    /// finds them through [`TypeDefinition::selects`].
    pub fn meta_field(&self, field: MetaField) -> FieldDefinition<'_> {
        FieldDefinition { schema: self, id: self.meta[field as usize].0 }
    }

    /// `ty` as the language writes it: `[User!]!`.
    pub fn written(&self, ty: TypeRef) -> impl fmt::Display + '_ {
        Written { schema: self, ty }
    }

    pub(crate) fn list<'a, T: Item<'a>>(&'a self, run: Run) -> List<'a, T> {
        List { schema: self, run, items: PhantomData }
    }

    /// The child named `name` among those that `by_name` lists sorted, as its number.
    fn find<'a>(&'a self, by_name: Run, name: &str, name_of: impl Fn(u32) -> &'a str) -> Option<u32> {
        let sorted = &self.sorted[by_name.start as usize..by_name.end as usize];
        let found = sorted.binary_search_by(|&child| name_of(child).cmp(name)).ok()?;
        Some(sorted[found])
    }

    fn field_named(&self, by_name: Run, name: &str) -> Option<FieldDefinition<'_>> {
        let id = self.find(by_name, name, |id| &self.fields[id as usize].name)?;
        Some(FieldDefinition { schema: self, id })
    }

    fn input_named(&self, by_name: Run, name: &str) -> Option<InputValueDefinition<'_>> {
        let id = self.find(by_name, name, |id| &self.inputs[id as usize].name)?;
        Some(InputValueDefinition { schema: self, id })
    }
}

impl FromStr for Schema {
    type Err = ErrorList;

    /// Reads a schema from the text of a type system: definitions and extensions, in any
    /// order.
    fn from_str(source: &str) -> Result<Schema, ErrorList> {
        let document: Document = source.parse()?;
        let mut builder = Schema::builder();
        builder.document(&document);
        builder.build()
    }
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schema").field("types", &self.types.len()).field("directives", &self.directives.len()).finish_non_exhaustive()
    }
}

struct Written<'a> {
    schema: &'a Schema,
    ty: TypeRef,
}

impl fmt::Display for Written<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let depth = self.ty.depth();
        for _ in 0..depth {
            f.write_str("[")?;
        }
        f.write_str(&self.schema.types[self.ty.named().index()].name)?;
        if !self.ty.nullable(depth) {
            f.write_str("!")?;
        }
        for level in (0..depth).rev() {
            f.write_str(if self.ty.nullable(level) { "]" } else { "]!" })?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------------------

mod sealed {
    use super::Schema;

    /// Something a schema makes from a number.
    pub trait Made<'a>: Copy {
        fn at(schema: &'a Schema, index: u32) -> Self;
    }
}

use sealed::Made;

/// What a [`List`] can hold: the readers of this crate, and nothing else. The trait is
/// here to be named in a bound, by code that is generic over lists.
pub trait Item<'a>: Made<'a> {}

impl<'a, T: Made<'a>> Item<'a> for T {}

/// The children of one parent, in the order they were given: the fields of a type, the
/// arguments of a field, the values of an enum.
///
/// A list is two numbers and a borrow of the schema, so it is `Copy`, and so is what it
/// holds. It can be indexed, and it can be walked more than once.
///
/// What a list can hold is fixed by this crate: [`Item`] names it, for code that is generic
/// over lists.
pub struct List<'a, T> {
    schema: &'a Schema,
    run: Run,
    items: PhantomData<fn() -> T>,
}

impl<T> Clone for List<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for List<'_, T> {}

impl<T> List<'_, T> {
    pub fn len(self) -> usize {
        self.run.len()
    }

    pub fn is_empty(self) -> bool {
        self.run.len() == 0
    }
}

impl<'a, T: Item<'a>> List<'a, T> {
    /// The item at `index`, counted from 0.
    pub fn get(self, index: usize) -> Option<T> {
        let index = u32::try_from(index).ok()?.checked_add(self.run.start)?;
        (index < self.run.end).then(|| T::at(self.schema, index))
    }

    pub fn iter(self) -> Iter<'a, T> {
        Iter { list: self }
    }
}

impl<'a, T: Item<'a>> IntoIterator for List<'a, T> {
    type Item = T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<'a, T: Item<'a> + fmt::Debug> fmt::Debug for List<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Walks a [`List`], from either end.
pub struct Iter<'a, T> {
    /// What is left to walk.
    list: List<'a, T>,
}

impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Iter { list: self.list }
    }
}

impl<'a, T: Item<'a>> Iterator for Iter<'a, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        let item = self.list.get(0)?;
        self.list.run.start += 1;
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.list.len(), Some(self.list.len()))
    }
}

impl<'a, T: Item<'a>> DoubleEndedIterator for Iter<'a, T> {
    fn next_back(&mut self) -> Option<T> {
        let item = self.list.get(self.list.len().checked_sub(1)?)?;
        self.list.run.end -= 1;
        Some(item)
    }
}

impl<'a, T: Item<'a>> ExactSizeIterator for Iter<'a, T> {}

impl<'a, T: Item<'a>> std::iter::FusedIterator for Iter<'a, T> {}

impl<'a, T: Item<'a> + fmt::Debug> fmt::Debug for Iter<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Iter").field(&self.list).finish()
    }
}

// ---------------------------------------------------------------------------------------
// Readers
// ---------------------------------------------------------------------------------------

/// A named type of a schema, of any of the six kinds.
///
/// What a kind of type does not have is empty here: a scalar has no fields, and an enum
/// implements nothing.
#[derive(Clone, Copy)]
pub struct TypeDefinition<'a> {
    schema: &'a Schema,
    id: TypeId,
}

impl<'a> Made<'a> for TypeDefinition<'a> {
    /// A list of types is a run of the list of types, not of the table of types.
    fn at(schema: &'a Schema, index: u32) -> Self {
        TypeDefinition { schema, id: schema.type_lists[index as usize] }
    }
}

impl<'a> TypeDefinition<'a> {
    fn record(self) -> &'a TypeRecord {
        &self.schema.types[self.id.index()]
    }

    pub fn id(self) -> TypeId {
        self.id
    }

    pub fn kind(self) -> TypeKind {
        self.record().kind
    }

    pub fn name(self) -> &'a str {
        &self.record().name
    }

    pub fn description(self) -> Option<&'a str> {
        self.record().description.as_deref()
    }

    /// Whether the specification defines this type: one of the five scalars, or a type of
    /// introspection.
    pub fn is_built_in(self) -> bool {
        self.record().built_in
    }

    /// The directives applied to the type.
    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.schema.list(self.record().directives)
    }

    /// The interfaces an object or interface type says it implements.
    pub fn interfaces(self) -> List<'a, TypeDefinition<'a>> {
        self.schema.list(self.record().interfaces)
    }

    /// Whether the type says it implements `interface`.
    pub fn implements(self, interface: TypeId) -> bool {
        self.interfaces().iter().any(|implemented| implemented.id == interface)
    }

    /// The object types a value of this type may be: the members of a union, or the object
    /// types that implement an interface. Empty for any other kind.
    pub fn possible_types(self) -> List<'a, TypeDefinition<'a>> {
        self.schema.list(self.record().possible)
    }

    /// Whether an object of type `object` may stand where this type is declared: whether it
    /// is this type, or one of its possible types.
    pub fn is_possible(self, object: TypeId) -> bool {
        let sorted = self.record().possible_sorted;
        self.id == object || self.schema.sorted[sorted.start as usize..sorted.end as usize].binary_search(&object.0).is_ok()
    }

    /// The fields of an object or interface type.
    pub fn fields(self) -> List<'a, FieldDefinition<'a>> {
        self.schema.list(self.record().fields)
    }

    /// The field named `name`, of an object or interface type.
    pub fn field(self, name: &str) -> Option<FieldDefinition<'a>> {
        let record = self.record();
        if record.fields.len() == 0 {
            return None;
        }
        self.schema.field_named(record.by_name, name)
    }

    /// The field that a selection of `name` in this type refers to: one of the type's
    /// fields, or a meta-field of introspection where it can be selected. `__typename` can
    /// be in any object, interface or union type, `__schema` and `__type` in the query type.
    pub fn selects(self, name: &str) -> Option<FieldDefinition<'a>> {
        let schema = self.schema;
        let meta = |field| Some(schema.meta_field(field));
        match name {
            "__typename" if self.is_composite() => meta(MetaField::Typename),
            "__schema" if schema.roots[0] == Some(self.id) => meta(MetaField::Schema),
            "__type" if schema.roots[0] == Some(self.id) => meta(MetaField::Type),
            _ => self.field(name),
        }
    }

    /// The values of an enum.
    pub fn values(self) -> List<'a, EnumValueDefinition<'a>> {
        self.schema.list(self.record().values)
    }

    /// The value named `name`, of an enum.
    pub fn value(self, name: &str) -> Option<EnumValueDefinition<'a>> {
        let (schema, record) = (self.schema, self.record());
        if record.values.len() == 0 {
            return None;
        }
        let id = schema.find(record.by_name, name, |id| &schema.enum_values[id as usize].name)?;
        Some(EnumValueDefinition { schema, id })
    }

    /// The fields of an input object.
    pub fn input_fields(self) -> List<'a, InputValueDefinition<'a>> {
        self.schema.list(self.record().inputs)
    }

    /// The field named `name`, of an input object.
    pub fn input_field(self, name: &str) -> Option<InputValueDefinition<'a>> {
        let record = self.record();
        if record.inputs.len() == 0 {
            return None;
        }
        self.schema.input_named(record.by_name, name)
    }

    /// Whether this is an input object of which exactly one field is given.
    pub fn is_one_of(self) -> bool {
        self.record().one_of
    }

    /// Where a custom scalar says it is specified.
    pub fn specified_by_url(self) -> Option<&'a str> {
        self.record().specified_by.as_deref()
    }

    /// Whether a value of this type can be given: a scalar, an enum or an input object.
    pub fn is_input(self) -> bool {
        matches!(self.kind(), TypeKind::Scalar | TypeKind::Enum | TypeKind::InputObject)
    }

    /// Whether a field can be of this type: anything but an input object.
    pub fn is_output(self) -> bool {
        self.kind() != TypeKind::InputObject
    }

    /// Whether this is a scalar or an enum: a type with nothing to select in it.
    pub fn is_leaf(self) -> bool {
        matches!(self.kind(), TypeKind::Scalar | TypeKind::Enum)
    }

    /// Whether this is an object, an interface or a union: a type to select fields from.
    pub fn is_composite(self) -> bool {
        matches!(self.kind(), TypeKind::Object | TypeKind::Interface | TypeKind::Union)
    }

    /// Whether this is an interface or a union: a type that stands for object types.
    pub fn is_abstract(self) -> bool {
        matches!(self.kind(), TypeKind::Interface | TypeKind::Union)
    }
}

impl fmt::Debug for TypeDefinition<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TypeDefinition({})", self.name())
    }
}

/// Declares a reader of one record of a table: a borrow of the schema and a number.
macro_rules! reader {
    ($(#[$meta:meta])* $name:ident, $table:ident, $record:ident, $id:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy)]
        pub struct $name<'a> {
            schema: &'a Schema,
            id: u32,
        }

        impl<'a> $name<'a> {
            fn record(self) -> &'a $record {
                &self.schema.$table[self.id as usize]
            }

            pub fn id(self) -> $id {
                $id(self.id)
            }

            pub fn name(self) -> &'a str {
                &self.record().name
            }

            pub fn description(self) -> Option<&'a str> {
                self.record().description.as_deref()
            }

            /// The directives applied here.
            pub fn directives(self) -> List<'a, Directive<'a>> {
                self.schema.list(self.record().directives)
            }

            /// Why this is deprecated, if it is: the reason `@deprecated` gives.
            pub fn deprecation(self) -> Option<&'a str> {
                self.record().deprecation.as_deref()
            }

            pub fn is_deprecated(self) -> bool {
                self.record().deprecation.is_some()
            }
        }

        impl<'a> Made<'a> for $name<'a> {
            fn at(schema: &'a Schema, index: u32) -> Self {
                $name { schema, id: index }
            }
        }

        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.name())
            }
        }
    };
}

reader! {
    /// A field of an object or interface type.
    FieldDefinition, fields, FieldRecord, FieldId
}

impl<'a> FieldDefinition<'a> {
    /// Whether this is a meta-field of introspection, which no type lists.
    pub fn is_meta(self) -> bool {
        self.schema.meta.contains(&self.id())
    }

    /// The type the field belongs to. For a meta-field that is the query type, where all of
    /// them can be selected.
    pub fn parent(self) -> TypeDefinition<'a> {
        TypeDefinition { schema: self.schema, id: self.record().parent }
    }

    pub fn ty(self) -> TypeRef {
        self.record().ty
    }

    pub fn arguments(self) -> List<'a, InputValueDefinition<'a>> {
        self.schema.list(self.record().arguments)
    }

    pub fn argument(self, name: &str) -> Option<InputValueDefinition<'a>> {
        self.schema.input_named(self.record().by_name, name)
    }
}

reader! {
    /// An argument of a field or of a directive, or a field of an input object.
    InputValueDefinition, inputs, InputValueRecord, InputValueId
}

impl<'a> InputValueDefinition<'a> {
    pub fn ty(self) -> TypeRef {
        self.record().ty
    }

    pub fn default_value(self) -> Option<&'a Value> {
        self.record().default.as_ref()
    }

    /// Whether a value has to be given: whether the type is non-null and there is no
    /// default.
    pub fn is_required(self) -> bool {
        !self.ty().is_nullable() && self.default_value().is_none()
    }
}

reader! {
    /// A value of an enum.
    EnumValueDefinition, enum_values, EnumValueRecord, EnumValueId
}

reader! {
    /// A directive that the schema defines.
    DirectiveDefinition, directives, DirectiveRecord, DirectiveId
}

impl<'a> DirectiveDefinition<'a> {
    /// Whether the specification defines this directive.
    pub fn is_built_in(self) -> bool {
        self.record().built_in
    }

    pub fn arguments(self) -> List<'a, InputValueDefinition<'a>> {
        self.schema.list(self.record().arguments)
    }

    pub fn argument(self, name: &str) -> Option<InputValueDefinition<'a>> {
        self.schema.input_named(self.record().by_name, name)
    }

    /// Whether the directive may be applied more than once in one place.
    pub fn is_repeatable(self) -> bool {
        self.record().repeatable
    }

    /// Whether the directive may be applied at `location`.
    pub fn allows(self, location: DirectiveLocation) -> bool {
        self.record().locations & location_bit(location) != 0
    }

    /// The locations the directive may be applied at, in the order the specification lists
    /// them.
    pub fn locations(self) -> impl Iterator<Item = DirectiveLocation> + 'a {
        DirectiveLocation::ALL.iter().copied().filter(move |&location| self.allows(location))
    }
}

/// A directive where it is applied: on a type, a field, an argument, an enum value, a
/// directive definition or the schema itself.
#[derive(Clone, Copy)]
pub struct Directive<'a> {
    schema: &'a Schema,
    id: u32,
}

impl<'a> Made<'a> for Directive<'a> {
    fn at(schema: &'a Schema, index: u32) -> Self {
        Directive { schema, id: index }
    }
}

impl<'a> Directive<'a> {
    fn record(self) -> &'a AppliedRecord {
        &self.schema.applied[self.id as usize]
    }

    /// The number of this application, among all of the schema.
    pub(crate) fn index(self) -> usize {
        self.id as usize
    }

    /// The directive that is applied.
    pub fn definition(self) -> DirectiveDefinition<'a> {
        DirectiveDefinition { schema: self.schema, id: self.record().directive.0 }
    }

    /// The name of the directive, without the `@`.
    pub fn name(self) -> &'a str {
        self.definition().name()
    }

    /// The arguments that are written, in the order they are written. An argument that is
    /// left to its default is not among them.
    pub fn arguments(self) -> List<'a, Argument<'a>> {
        self.schema.list(self.record().arguments)
    }

    /// The value written for the argument named `name`.
    pub fn argument(self, name: &str) -> Option<&'a Value> {
        self.arguments().iter().find(|argument| argument.name() == name).map(Argument::value)
    }
}

impl fmt::Debug for Directive<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Directive(@{})", self.name())
    }
}

/// An argument of a directive where it is applied: a name and a constant value.
#[derive(Clone, Copy)]
pub struct Argument<'a> {
    schema: &'a Schema,
    id: u32,
}

impl<'a> Made<'a> for Argument<'a> {
    fn at(schema: &'a Schema, index: u32) -> Self {
        Argument { schema, id: index }
    }
}

impl<'a> Argument<'a> {
    pub fn name(self) -> &'a str {
        &self.schema.applied_arguments[self.id as usize].name
    }

    pub fn value(self) -> &'a Value {
        &self.schema.applied_arguments[self.id as usize].value
    }
}

impl fmt::Debug for Argument<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Argument({}: {})", self.name(), self.value())
    }
}
