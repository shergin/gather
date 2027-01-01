//! The document: what a text says, kept as flat tables, and the readers that walk them.
//!
//! A record is one thing the grammar names, with the spans of its names and the runs of its
//! children. The children of one parent stand side by side in their table, so a run is two
//! numbers. Nothing in a record points into memory: a document can be moved, cloned and
//! sent as it is.

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::ops::Deref;
use std::str::FromStr;

use crate::error::{Budget, Error};
use crate::span::{Location, Span};
use crate::{parse, text};

// ---------------------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------------------

/// Neighbours in one table: the children of one parent.
#[derive(Clone, Copy, Default)]
pub(crate) struct Run {
    start: u32,
    end: u32,
}

impl Run {
    /// A table has fewer records than its text has bytes, so its numbers fit a span's.
    pub(crate) fn new(start: usize, end: usize) -> Run {
        Run { start: start as u32, end: end as u32 }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.end == self.start
    }
}

#[derive(Clone, Copy)]
pub(crate) struct StringRecord {
    /// The string with its quotes.
    pub(crate) span: Span,
    pub(crate) block: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct TypeRecord {
    pub(crate) span: Span,
    pub(crate) name: Span,
    /// The number of list wrappers.
    pub(crate) depth: u8,
    /// Bit `n` says that level `n` is non-null. Level 0 is the outermost, and level `depth`
    /// is the named type.
    pub(crate) non_null: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum ValueData {
    /// The span is the variable's name, without the `$`.
    Variable(Span),
    Int,
    Float,
    String {
        block: bool,
    },
    Boolean(bool),
    Null,
    Enum,
    /// Items, in the table of values.
    List(Run),
    /// Fields, in the table of object fields.
    Object(Run),
}

#[derive(Clone, Copy)]
pub(crate) struct ValueRecord {
    pub(crate) span: Span,
    pub(crate) data: ValueData,
}

/// A name and a value: an argument, or a field of an input object.
#[derive(Clone)]
pub(crate) struct EntryRecord {
    pub(crate) span: Span,
    pub(crate) name: Span,
    pub(crate) value: ValueRecord,
}

#[derive(Clone)]
pub(crate) struct DirectiveRecord {
    pub(crate) span: Span,
    pub(crate) name: Span,
    pub(crate) arguments: Run,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionKind {
    Field,
    FragmentSpread,
    InlineFragment,
}

#[derive(Clone)]
pub(crate) struct SelectionRecord {
    pub(crate) span: Span,
    pub(crate) kind: SelectionKind,
    /// A field's alias.
    pub(crate) alias: Option<Span>,
    /// A field's name, the name of the fragment that is spread, or the type an inline
    /// fragment is on.
    pub(crate) name: Option<Span>,
    pub(crate) arguments: Run,
    pub(crate) directives: Run,
    /// `None` where no selection set is written, which is not the same as an empty one.
    pub(crate) selections: Option<Run>,
}

#[derive(Clone)]
pub(crate) struct VariableRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) ty: TypeRecord,
    pub(crate) default: Option<ValueRecord>,
    pub(crate) directives: Run,
}

#[derive(Clone)]
pub(crate) struct OperationRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    /// Whether `query`, `mutation` or `subscription` is written. A selection set on its own
    /// is a query too.
    pub(crate) keyword: bool,
    pub(crate) ty: OperationType,
    pub(crate) name: Option<Span>,
    pub(crate) variables: Run,
    pub(crate) directives: Run,
    pub(crate) selections: Run,
}

#[derive(Clone)]
pub(crate) struct FragmentRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) on: Span,
    pub(crate) directives: Run,
    pub(crate) selections: Run,
}

#[derive(Clone)]
pub(crate) struct SchemaRecord {
    pub(crate) span: Span,
    pub(crate) extension: bool,
    pub(crate) description: Option<StringRecord>,
    pub(crate) directives: Run,
    pub(crate) roots: Run,
}

#[derive(Clone)]
pub(crate) struct RootRecord {
    pub(crate) span: Span,
    pub(crate) operation: OperationType,
    pub(crate) name: Span,
}

#[derive(Clone)]
pub(crate) struct TypeDefinitionRecord {
    pub(crate) span: Span,
    pub(crate) extension: bool,
    pub(crate) kind: TypeKind,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    /// The interfaces an object or interface type implements, or the members of a union.
    pub(crate) names: Run,
    pub(crate) directives: Run,
    /// Fields, enum values or input fields, each in the table of its kind.
    pub(crate) children: Run,
}

#[derive(Clone)]
pub(crate) struct FieldDefinitionRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) arguments: Run,
    pub(crate) ty: TypeRecord,
    pub(crate) directives: Run,
}

#[derive(Clone)]
pub(crate) struct InputValueRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) ty: TypeRecord,
    pub(crate) default: Option<ValueRecord>,
    pub(crate) directives: Run,
}

#[derive(Clone)]
pub(crate) struct EnumValueRecord {
    pub(crate) span: Span,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) directives: Run,
}

#[derive(Clone)]
pub(crate) struct DirectiveDefinitionRecord {
    pub(crate) span: Span,
    pub(crate) extension: bool,
    pub(crate) description: Option<StringRecord>,
    pub(crate) name: Span,
    pub(crate) arguments: Run,
    pub(crate) directives: Run,
    pub(crate) repeatable: bool,
    pub(crate) locations: Run,
}

/// A definition, as the number of its record in the table of its kind.
#[derive(Clone, Copy)]
pub(crate) enum DefinitionRecord {
    Operation(u32),
    Fragment(u32),
    Schema(u32),
    Type(u32),
    Directive(u32),
}

/// The tables of a document.
#[derive(Clone, Default)]
pub(crate) struct Tree {
    pub(crate) definitions: Vec<DefinitionRecord>,
    pub(crate) operations: Vec<OperationRecord>,
    pub(crate) fragments: Vec<FragmentRecord>,
    pub(crate) variables: Vec<VariableRecord>,
    pub(crate) selections: Vec<SelectionRecord>,
    pub(crate) arguments: Vec<EntryRecord>,
    pub(crate) directives: Vec<DirectiveRecord>,
    /// The items of list values. Any other value is kept by what it belongs to.
    pub(crate) values: Vec<ValueRecord>,
    pub(crate) object_fields: Vec<EntryRecord>,
    pub(crate) schemas: Vec<SchemaRecord>,
    pub(crate) roots: Vec<RootRecord>,
    pub(crate) types: Vec<TypeDefinitionRecord>,
    pub(crate) fields: Vec<FieldDefinitionRecord>,
    /// Argument definitions and input fields.
    pub(crate) inputs: Vec<InputValueRecord>,
    pub(crate) enum_values: Vec<EnumValueRecord>,
    pub(crate) directive_definitions: Vec<DirectiveDefinitionRecord>,
    /// Implemented interfaces and union members.
    pub(crate) names: Vec<Span>,
    pub(crate) locations: Vec<DirectiveLocation>,
}

// ---------------------------------------------------------------------------------------
// The document
// ---------------------------------------------------------------------------------------

/// A GraphQL document: definitions of operations, fragments, types and directives, and
/// extensions, in the order they are written.
///
/// A document is what the grammar accepts and no more. It knows no schema, so it does not
/// say whether a name exists, whether a value fits a type, or whether a document that holds
/// both a query and a type may be executed. Those are for what reads it.
///
/// It owns a copy of its source text and a few flat tables that refer to the text by offset.
/// What it hands out are readers: small `Copy` values that borrow the document, one for each
/// thing the grammar names. A name or a number is a slice of the source text, and the value
/// of a string is made when it is asked for.
///
/// ```
/// use manifold_syntax::{Definition, Document, Selection};
///
/// let document: Document = "{ user(id: 4) { name } }".parse()?;
/// let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
/// let Some(Selection::Field(user)) = query.selection_set().get(0) else { panic!() };
/// assert_eq!(user.name(), "user");
/// assert_eq!(user.arguments().get(0).unwrap().value().to_string(), "4");
/// # Ok::<(), manifold_syntax::Error>(())
/// ```
///
/// Written with `{}`, a document is its text again in one fixed layout, with the same
/// meaning: [the printer](Document#impl-Display-for-Document) says what is kept.
#[derive(Clone)]
pub struct Document {
    source: Box<str>,
    pub(crate) tree: Tree,
}

impl Document {
    /// How deep a document may nest: a selection set in a selection set is two deep, and so
    /// is a list in a list or an input object in one. A text that nests deeper is refused,
    /// whatever its budget ([`ErrorKind::Depth`]).
    ///
    /// The parser goes down its own stack by a few frames for each level, so it has to say
    /// where that ends. Types are not counted here; a type has at most 63 list wrappers.
    ///
    /// [`ErrorKind::Depth`]: crate::ErrorKind::Depth
    pub const MAX_DEPTH: usize = 128;

    /// Reads `source` as a document, within `budget`.
    ///
    /// The first thing that is wrong ends it: there is one error, and no document. With no
    /// bounds to give, `source.parse()` does the same.
    pub fn parse(source: &str, budget: Budget) -> Result<Document, Error> {
        let tree = parse::parse(source, budget)?;
        Ok(Document { source: source.into(), tree })
    }

    /// The text the document was read from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Every definition and extension, in the order they are written. There is at least one.
    pub fn definitions(&self) -> List<'_, Definition<'_>> {
        self.list(Run::new(0, self.tree.definitions.len()))
    }

    /// The line and column of the byte at `offset` of the source text, as a span gives it.
    pub fn location(&self, offset: u32) -> Location {
        Location::of(&self.source, offset)
    }

    fn list<'a, T: Item<'a>>(&'a self, run: Run) -> List<'a, T> {
        List { document: self, run, items: PhantomData }
    }

    fn name(&self, span: Span) -> Name<'_> {
        Name { text: span.text(&self.source), span }
    }

    fn string(&self, record: StringRecord) -> StringValue<'_> {
        StringValue { document: self, record }
    }

    fn value(&self, record: ValueRecord) -> Value<'_> {
        Value { document: self, record }
    }

    fn ty(&self, record: TypeRecord) -> Type<'_> {
        Type { document: self, record }
    }
}

impl FromStr for Document {
    type Err = Error;

    /// Reads a document with no bound on its size ([`Budget::UNLIMITED`]).
    fn from_str(source: &str) -> Result<Document, Error> {
        Document::parse(source, Budget::UNLIMITED)
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document").field("source", &self.source).finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------------------
// Lists and names
// ---------------------------------------------------------------------------------------

mod sealed {
    use super::Document;

    /// Something a document makes from a number.
    pub trait Made<'a>: Copy {
        fn at(document: &'a Document, index: u32) -> Self;
    }
}

use sealed::Made;

/// What a [`List`] can hold: the readers of this crate, and nothing else. The trait is
/// here to be named in a bound, by code that is generic over lists.
pub trait Item<'a>: Made<'a> {}

impl<'a, T: Made<'a>> Item<'a> for T {}

/// The children of one parent, in the order they are written: the arguments of a field, the
/// selections of a selection set, the items of a list value.
///
/// A list is two numbers and a borrow of the document, so it is `Copy`, and so is what it
/// holds. It can be indexed, and it can be walked more than once.
///
/// What a list can hold is fixed by this crate: [`Item`] names it, for code that is generic
/// over lists.
pub struct List<'a, T> {
    document: &'a Document,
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
        (self.run.end - self.run.start) as usize
    }

    pub fn is_empty(self) -> bool {
        self.run.is_empty()
    }
}

impl<'a, T: Item<'a>> List<'a, T> {
    /// The item at `index`, counted from 0.
    pub fn get(self, index: usize) -> Option<T> {
        let index = u32::try_from(index).ok()?.checked_add(self.run.start)?;
        (index < self.run.end).then(|| T::at(self.document, index))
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

impl<'a, T: Item<'a>> FusedIterator for Iter<'a, T> {}

impl<'a, T: Item<'a> + fmt::Debug> fmt::Debug for Iter<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Iter").field(&self.list).finish()
    }
}

/// A name as it is written, and where. It reads as a `str`.
///
/// The name of a variable comes without its `$`, and the name of a directive without its
/// `@`.
///
/// Two names are equal if they are spelled the same, wherever they are written, and a name
/// hashes as its spelling does.
#[derive(Clone, Copy)]
pub struct Name<'a> {
    text: &'a str,
    span: Span,
}

impl<'a> Name<'a> {
    pub fn as_str(self) -> &'a str {
        self.text
    }

    pub fn span(self) -> Span {
        self.span
    }
}

impl Deref for Name<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        self.text
    }
}

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for Name<'_> {}

impl Hash for Name<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl PartialEq<Name<'_>> for str {
    fn eq(&self, other: &Name<'_>) -> bool {
        self == other.text
    }
}

impl PartialEq<Name<'_>> for &str {
    fn eq(&self, other: &Name<'_>) -> bool {
        *self == other.text
    }
}

impl PartialEq<str> for Name<'_> {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for Name<'_> {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl fmt::Display for Name<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.text)
    }
}

impl fmt::Debug for Name<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.text, f)
    }
}

impl<'a> Made<'a> for Name<'a> {
    fn at(document: &'a Document, index: u32) -> Self {
        document.name(document.tree.names[index as usize])
    }
}

// ---------------------------------------------------------------------------------------
// Words of the grammar
// ---------------------------------------------------------------------------------------

/// What an operation does: `query`, `mutation` or `subscription`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperationType {
    Query,
    Mutation,
    Subscription,
}

impl OperationType {
    /// The keyword.
    pub fn as_str(self) -> &'static str {
        match self {
            OperationType::Query => "query",
            OperationType::Mutation => "mutation",
            OperationType::Subscription => "subscription",
        }
    }

    pub(crate) fn of(keyword: &str) -> Option<OperationType> {
        Some(match keyword {
            "query" => OperationType::Query,
            "mutation" => OperationType::Mutation,
            "subscription" => OperationType::Subscription,
            _ => return None,
        })
    }
}

impl fmt::Display for OperationType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// Which of the six kinds of type a [`TypeDefinition`] defines or extends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    InputObject,
}

impl TypeKind {
    /// The keyword that starts a definition of this kind. For an object that is `type`.
    pub fn keyword(self) -> &'static str {
        match self {
            TypeKind::Scalar => "scalar",
            TypeKind::Object => "type",
            TypeKind::Interface => "interface",
            TypeKind::Union => "union",
            TypeKind::Enum => "enum",
            TypeKind::InputObject => "input",
        }
    }

    pub(crate) fn of(keyword: &str) -> Option<TypeKind> {
        Some(match keyword {
            "scalar" => TypeKind::Scalar,
            "type" => TypeKind::Object,
            "interface" => TypeKind::Interface,
            "union" => TypeKind::Union,
            "enum" => TypeKind::Enum,
            "input" => TypeKind::InputObject,
            _ => return None,
        })
    }
}

macro_rules! directive_locations {
    ($($variant:ident = $name:literal,)*) => {
        /// A place where a directive may be applied, as the definition of a directive lists
        /// it after `on`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum DirectiveLocation {
            $(#[doc = concat!("`", $name, "`")] $variant,)*
        }

        impl DirectiveLocation {
            /// Every location, in the order the specification lists them.
            pub const ALL: &'static [DirectiveLocation] = &[$(DirectiveLocation::$variant,)*];

            /// The location as it is written.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(DirectiveLocation::$variant => $name,)*
                }
            }

            /// The location that is written `name`.
            pub fn from_name(name: &str) -> Option<DirectiveLocation> {
                match name {
                    $($name => Some(DirectiveLocation::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

directive_locations! {
    Query = "QUERY",
    Mutation = "MUTATION",
    Subscription = "SUBSCRIPTION",
    Field = "FIELD",
    FragmentDefinition = "FRAGMENT_DEFINITION",
    FragmentSpread = "FRAGMENT_SPREAD",
    InlineFragment = "INLINE_FRAGMENT",
    VariableDefinition = "VARIABLE_DEFINITION",
    Schema = "SCHEMA",
    Scalar = "SCALAR",
    Object = "OBJECT",
    FieldDefinition = "FIELD_DEFINITION",
    ArgumentDefinition = "ARGUMENT_DEFINITION",
    Interface = "INTERFACE",
    Union = "UNION",
    Enum = "ENUM",
    EnumValue = "ENUM_VALUE",
    InputObject = "INPUT_OBJECT",
    InputFieldDefinition = "INPUT_FIELD_DEFINITION",
    DirectiveDefinition = "DIRECTIVE_DEFINITION",
}

impl fmt::Display for DirectiveLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

impl<'a> Made<'a> for DirectiveLocation {
    fn at(document: &'a Document, index: u32) -> Self {
        document.tree.locations[index as usize]
    }
}

// ---------------------------------------------------------------------------------------
// Readers
// ---------------------------------------------------------------------------------------

fn debug(f: &mut fmt::Formatter<'_>, what: &str, span: Span) -> fmt::Result {
    write!(f, "{what}({}..{})", span.start, span.end)
}

/// Declares a reader of one record of a table: a borrow of the document and a number.
macro_rules! reader {
    ($(#[$meta:meta])* $name:ident, $table:ident, $record:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy)]
        pub struct $name<'a> {
            document: &'a Document,
            id: u32,
        }

        impl<'a> $name<'a> {
            fn record(self) -> &'a $record {
                &self.document.tree.$table[self.id as usize]
            }

            /// The part of the source text this is.
            pub fn span(self) -> Span {
                self.record().span
            }
        }

        impl<'a> Made<'a> for $name<'a> {
            fn at(document: &'a Document, index: u32) -> Self {
                $name { document, id: index }
            }
        }

        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                debug(f, stringify!($name), self.span())
            }
        }
    };
}

/// One definition or extension of a document.
#[derive(Clone, Copy, Debug)]
pub enum Definition<'a> {
    Operation(OperationDefinition<'a>),
    Fragment(FragmentDefinition<'a>),
    /// `schema`, or `extend schema`.
    Schema(SchemaDefinition<'a>),
    /// A type of any of the six kinds, or an extension of one.
    Type(TypeDefinition<'a>),
    /// `directive`, or `extend directive`.
    Directive(DirectiveDefinition<'a>),
}

impl Definition<'_> {
    /// The part of the source text this is, its description included.
    pub fn span(self) -> Span {
        match self {
            Definition::Operation(operation) => operation.span(),
            Definition::Fragment(fragment) => fragment.span(),
            Definition::Schema(schema) => schema.span(),
            Definition::Type(ty) => ty.span(),
            Definition::Directive(directive) => directive.span(),
        }
    }

    /// Whether this is an operation or a fragment, and not part of a type system.
    pub fn is_executable(self) -> bool {
        matches!(self, Definition::Operation(_) | Definition::Fragment(_))
    }
}

impl<'a> Made<'a> for Definition<'a> {
    fn at(document: &'a Document, index: u32) -> Self {
        match document.tree.definitions[index as usize] {
            DefinitionRecord::Operation(id) => Definition::Operation(OperationDefinition { document, id }),
            DefinitionRecord::Fragment(id) => Definition::Fragment(FragmentDefinition { document, id }),
            DefinitionRecord::Schema(id) => Definition::Schema(SchemaDefinition { document, id }),
            DefinitionRecord::Type(id) => Definition::Type(TypeDefinition { document, id }),
            DefinitionRecord::Directive(id) => Definition::Directive(DirectiveDefinition { document, id }),
        }
    }
}

reader! {
    /// An operation: `query Name($variable: Type) @directive { selections }`, or a selection
    /// set on its own, which is a query.
    OperationDefinition, operations, OperationRecord
}

impl<'a> OperationDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn operation_type(self) -> OperationType {
        self.record().ty
    }

    /// Whether the operation is a selection set on its own, with no `query` before it. Such
    /// an operation has no name, variables or directives.
    pub fn is_shorthand(self) -> bool {
        !self.record().keyword
    }

    pub fn name(self) -> Option<Name<'a>> {
        self.record().name.map(|span| self.document.name(span))
    }

    pub fn variable_definitions(self) -> List<'a, VariableDefinition<'a>> {
        self.document.list(self.record().variables)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    pub fn selection_set(self) -> SelectionSet<'a> {
        self.document.list(self.record().selections)
    }
}

reader! {
    /// A fragment: `fragment Name on Type @directive { selections }`.
    FragmentDefinition, fragments, FragmentRecord
}

impl<'a> FragmentDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    /// The type after `on`.
    pub fn type_condition(self) -> Name<'a> {
        self.document.name(self.record().on)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    pub fn selection_set(self) -> SelectionSet<'a> {
        self.document.list(self.record().selections)
    }
}

reader! {
    /// A variable of an operation: `$name: Type = default @directive`.
    VariableDefinition, variables, VariableRecord
}

impl<'a> VariableDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    /// The name, without the `$`.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn ty(self) -> Type<'a> {
        self.document.ty(self.record().ty)
    }

    pub fn default_value(self) -> Option<Value<'a>> {
        self.record().default.map(|record| self.document.value(record))
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }
}

/// The selections between `{` and `}`, in the order they are written. There may be none.
pub type SelectionSet<'a> = List<'a, Selection<'a>>;

/// One selection of a selection set.
#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    Field(Field<'a>),
    FragmentSpread(FragmentSpread<'a>),
    InlineFragment(InlineFragment<'a>),
}

impl Selection<'_> {
    /// The part of the source text this is.
    pub fn span(self) -> Span {
        match self {
            Selection::Field(field) => field.span(),
            Selection::FragmentSpread(spread) => spread.span(),
            Selection::InlineFragment(fragment) => fragment.span(),
        }
    }
}

impl<'a> Made<'a> for Selection<'a> {
    fn at(document: &'a Document, index: u32) -> Self {
        match document.tree.selections[index as usize].kind {
            SelectionKind::Field => Selection::Field(Field { document, id: index }),
            SelectionKind::FragmentSpread => Selection::FragmentSpread(FragmentSpread { document, id: index }),
            SelectionKind::InlineFragment => Selection::InlineFragment(InlineFragment { document, id: index }),
        }
    }
}

reader! {
    /// A field of a selection set: `alias: name(argument: value) @directive { selections }`.
    Field, selections, SelectionRecord
}

impl<'a> Field<'a> {
    pub fn alias(self) -> Option<Name<'a>> {
        self.record().alias.map(|span| self.document.name(span))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name.unwrap_or_default())
    }

    /// The key the field has in a response: its alias, or its name if it has none.
    pub fn response_key(self) -> Name<'a> {
        self.alias().unwrap_or(self.name())
    }

    pub fn arguments(self) -> List<'a, Argument<'a>> {
        self.document.list(self.record().arguments)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    /// The field's selection set, if one is written. `{}` is one, with nothing in it.
    pub fn selection_set(self) -> Option<SelectionSet<'a>> {
        self.record().selections.map(|run| self.document.list(run))
    }
}

reader! {
    /// A fragment spread: `...Name @directive`.
    FragmentSpread, selections, SelectionRecord
}

impl<'a> FragmentSpread<'a> {
    /// The name of the fragment.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name.unwrap_or_default())
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }
}

reader! {
    /// An inline fragment: `... on Type @directive { selections }`, where `on Type` may be
    /// left out.
    InlineFragment, selections, SelectionRecord
}

impl<'a> InlineFragment<'a> {
    /// The type after `on`, if there is one.
    pub fn type_condition(self) -> Option<Name<'a>> {
        self.record().name.map(|span| self.document.name(span))
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    pub fn selection_set(self) -> SelectionSet<'a> {
        self.document.list(self.record().selections.unwrap_or_default())
    }
}

reader! {
    /// An argument of a field or of a directive: `name: value`.
    Argument, arguments, EntryRecord
}

impl<'a> Argument<'a> {
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn value(self) -> Value<'a> {
        self.document.value(self.record().value)
    }
}

reader! {
    /// A field of an input object value: `name: value`.
    ObjectField, object_fields, EntryRecord
}

impl<'a> ObjectField<'a> {
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn value(self) -> Value<'a> {
        self.document.value(self.record().value)
    }
}

reader! {
    /// A directive where it is applied: `@name(argument: value)`.
    Directive, directives, DirectiveRecord
}

impl<'a> Directive<'a> {
    /// The name, without the `@`.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn arguments(self) -> List<'a, Argument<'a>> {
        self.document.list(self.record().arguments)
    }
}

/// A string as it is written, quoted or as a block: a string value, or a description.
#[derive(Clone, Copy)]
pub struct StringValue<'a> {
    document: &'a Document,
    record: StringRecord,
}

impl<'a> StringValue<'a> {
    /// The string in the source text, with its quotes.
    pub fn span(self) -> Span {
        self.record.span
    }

    /// Whether it is written between triple quotes.
    pub fn is_block(self) -> bool {
        self.record.block
    }

    /// What stands between the quotes, as it is written.
    pub fn raw(self) -> &'a str {
        let quotes = if self.record.block { 3 } else { 1 };
        let whole = self.record.span.text(&self.document.source);
        whole.get(quotes..whole.len().saturating_sub(quotes)).unwrap_or_default()
    }

    /// The text the string stands for. In a quoted string the escapes are replaced. In a
    /// block string the shared indentation and the blank lines at both ends are taken off.
    ///
    /// The value is made by this call. Where that takes no work it borrows the source text:
    /// for a quoted string with no escape in it, and for a block string on one line with no
    /// `\"""` in it.
    pub fn value(self) -> Cow<'a, str> {
        match self.record.block {
            true => text::block(self.raw()),
            false => text::quoted(self.raw()),
        }
    }
}

impl fmt::Debug for StringValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(f, "StringValue", self.span())
    }
}

/// A value: of an argument, a default, an item of a list or a field of an input object.
#[derive(Clone, Copy)]
pub struct Value<'a> {
    document: &'a Document,
    record: ValueRecord,
}

/// What a [`Value`] is. A number is given as it is written: what it becomes depends on the
/// type it is read for.
#[derive(Clone, Copy, Debug)]
pub enum ValueKind<'a> {
    /// `$name`, as the name without the `$`. A variable is not written where a value has to
    /// be constant: in a default value, or in a type system.
    Variable(Name<'a>),
    /// An integer of any size, as it is written.
    Int(&'a str),
    /// A number with a fraction, an exponent or both, as it is written.
    Float(&'a str),
    String(StringValue<'a>),
    Boolean(bool),
    Null,
    /// A name that is not `true`, `false` or `null`.
    Enum(&'a str),
    List(List<'a, Value<'a>>),
    Object(List<'a, ObjectField<'a>>),
}

impl<'a> Value<'a> {
    /// The part of the source text this is.
    pub fn span(self) -> Span {
        self.record.span
    }

    pub fn kind(self) -> ValueKind<'a> {
        let document = self.document;
        let text = self.record.span.text(&document.source);
        match self.record.data {
            ValueData::Variable(name) => ValueKind::Variable(document.name(name)),
            ValueData::Int => ValueKind::Int(text),
            ValueData::Float => ValueKind::Float(text),
            ValueData::String { block } => ValueKind::String(document.string(StringRecord { span: self.record.span, block })),
            ValueData::Boolean(value) => ValueKind::Boolean(value),
            ValueData::Null => ValueKind::Null,
            ValueData::Enum => ValueKind::Enum(text),
            ValueData::List(items) => ValueKind::List(document.list(items)),
            ValueData::Object(fields) => ValueKind::Object(document.list(fields)),
        }
    }
}

impl fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(f, "Value", self.span())
    }
}

impl<'a> Made<'a> for Value<'a> {
    fn at(document: &'a Document, index: u32) -> Self {
        document.value(document.tree.values[index as usize])
    }
}

/// A type where it is referred to: a named type under some list wrappers, each level of it
/// nullable or not. `[Int!]` is `Int`, one list deep, non-null at level 1.
///
/// Two of these are equal if they are the same type, wherever they are written.
#[derive(Clone, Copy)]
pub struct Type<'a> {
    document: &'a Document,
    record: TypeRecord,
}

impl<'a> Type<'a> {
    /// The part of the source text this is.
    pub fn span(self) -> Span {
        self.record.span
    }

    /// The named type inside every wrapper.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record.name)
    }

    /// The number of list wrappers.
    pub fn depth(self) -> u8 {
        self.record.depth
    }

    /// Whether level `level` may be null: whether no `!` is written there. Level 0 is the
    /// outermost, and level [`depth`](Type::depth) is the named type. There is no level
    /// past that one, and no `!` there either.
    pub fn nullable(self, level: u8) -> bool {
        self.record.non_null.checked_shr(level.into()).unwrap_or(0) & 1 == 0
    }
}

impl PartialEq for Type<'_> {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.record, other.record);
        a.depth == b.depth && a.non_null == b.non_null && self.name().as_str() == other.name().as_str()
    }
}

impl Eq for Type<'_> {}

impl fmt::Debug for Type<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(f, "Type", self.span())
    }
}

reader! {
    /// A schema definition, `schema @directive { query: Query }`, or an extension of the
    /// schema, which starts with `extend`.
    SchemaDefinition, schemas, SchemaRecord
}

impl<'a> SchemaDefinition<'a> {
    pub fn is_extension(self) -> bool {
        self.record().extension
    }

    /// An extension has none.
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    /// The root operation types between the braces. An extension may have none.
    pub fn root_operations(self) -> List<'a, RootOperationTypeDefinition<'a>> {
        self.document.list(self.record().roots)
    }
}

reader! {
    /// A root operation type of a schema: `query: Query`.
    RootOperationTypeDefinition, roots, RootRecord
}

impl<'a> RootOperationTypeDefinition<'a> {
    pub fn operation_type(self) -> OperationType {
        self.record().operation
    }

    /// The name of the object type.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }
}

reader! {
    /// A definition of a type of any of the six kinds, or an extension of one, which starts
    /// with `extend`.
    ///
    /// What a kind of type does not have is empty here: a scalar has no fields, and an enum
    /// implements nothing.
    TypeDefinition, types, TypeDefinitionRecord
}

impl<'a> TypeDefinition<'a> {
    pub fn is_extension(self) -> bool {
        self.record().extension
    }

    pub fn kind(self) -> TypeKind {
        self.record().kind
    }

    /// An extension has none.
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    /// The run of names or of children, if the type is of one of `kinds`.
    fn run(self, kinds: &[TypeKind], run: Run) -> Run {
        if kinds.contains(&self.record().kind) { run } else { Run::default() }
    }

    /// The interfaces after `implements`, of an object or interface type.
    pub fn implements(self) -> List<'a, Name<'a>> {
        self.document.list(self.run(&[TypeKind::Object, TypeKind::Interface], self.record().names))
    }

    /// The fields of an object or interface type.
    pub fn fields(self) -> List<'a, FieldDefinition<'a>> {
        self.document.list(self.run(&[TypeKind::Object, TypeKind::Interface], self.record().children))
    }

    /// The member types of a union.
    pub fn members(self) -> List<'a, Name<'a>> {
        self.document.list(self.run(&[TypeKind::Union], self.record().names))
    }

    /// The values of an enum.
    pub fn values(self) -> List<'a, EnumValueDefinition<'a>> {
        self.document.list(self.run(&[TypeKind::Enum], self.record().children))
    }

    /// The fields of an input object.
    pub fn input_fields(self) -> List<'a, InputValueDefinition<'a>> {
        self.document.list(self.run(&[TypeKind::InputObject], self.record().children))
    }
}

reader! {
    /// A field of an object or interface type: `name(argument: Type): Type @directive`.
    FieldDefinition, fields, FieldDefinitionRecord
}

impl<'a> FieldDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn arguments(self) -> List<'a, InputValueDefinition<'a>> {
        self.document.list(self.record().arguments)
    }

    pub fn ty(self) -> Type<'a> {
        self.document.ty(self.record().ty)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }
}

reader! {
    /// An argument of a field or of a directive where it is defined, or a field of an input
    /// object: `name: Type = default @directive`.
    InputValueDefinition, inputs, InputValueRecord
}

impl<'a> InputValueDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn ty(self) -> Type<'a> {
        self.document.ty(self.record().ty)
    }

    pub fn default_value(self) -> Option<Value<'a>> {
        self.record().default.map(|record| self.document.value(record))
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }
}

reader! {
    /// A value of an enum where it is defined: `NAME @directive`.
    EnumValueDefinition, enum_values, EnumValueRecord
}

impl<'a> EnumValueDefinition<'a> {
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }
}

reader! {
    /// A definition of a directive, `directive @name(argument: Type) repeatable on FIELD`, or
    /// an extension of one, `extend directive @name @directive`.
    DirectiveDefinition, directive_definitions, DirectiveDefinitionRecord
}

impl<'a> DirectiveDefinition<'a> {
    pub fn is_extension(self) -> bool {
        self.record().extension
    }

    /// An extension has none.
    pub fn description(self) -> Option<StringValue<'a>> {
        self.record().description.map(|record| self.document.string(record))
    }

    /// The name, without the `@`.
    pub fn name(self) -> Name<'a> {
        self.document.name(self.record().name)
    }

    /// An extension has none.
    pub fn arguments(self) -> List<'a, InputValueDefinition<'a>> {
        self.document.list(self.record().arguments)
    }

    /// The directives applied to this directive.
    pub fn directives(self) -> List<'a, Directive<'a>> {
        self.document.list(self.record().directives)
    }

    pub fn is_repeatable(self) -> bool {
        self.record().repeatable
    }

    /// The locations after `on`. An extension has none.
    pub fn locations(self) -> List<'a, DirectiveLocation> {
        self.document.list(self.record().locations)
    }
}
