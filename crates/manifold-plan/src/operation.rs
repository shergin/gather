//! The operations of a document, bound to a schema: tables with every name resolved, and the
//! readers that walk them.
//!
//! A bound document keeps the shape it was written in: a selection set holds fields and
//! fragments, and a fragment that is spread in several places is one selection set that
//! several selections refer to. Nothing is merged here. What a concrete object type selects
//! is worked out by what plans an operation.

use std::fmt;

use manifold_schema::{DirectiveId, FieldId, InputValueId, OperationType, Schema, TypeId, TypeRef, Value};
use manifold_syntax::{Document, Location, Span};

use crate::error::{Budget, Error, ErrorList};

/// The children of one parent, side by side in their table.
#[derive(Clone, Copy, Default)]
pub(crate) struct Run {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Run {
    pub(crate) fn new(start: usize, end: usize) -> Run {
        // A table has fewer records than the text has bytes, and a text is at most 4 GiB.
        Run { start: start as u32, end: end as u32 }
    }

    pub(crate) fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }
}

pub(crate) struct OperationRecord {
    pub(crate) name: Option<Box<str>>,
    pub(crate) ty: OperationType,
    pub(crate) root: TypeId,
    pub(crate) variables: Run,
    pub(crate) directives: Run,
    pub(crate) set: u32,
    pub(crate) span: Span,
}

#[derive(Default)]
pub(crate) struct SetRecord {
    /// The type whose fields the set selects. `None` only while the set is being bound.
    pub(crate) parent: Option<TypeId>,
    pub(crate) selections: Run,
}

pub(crate) enum SelectionRecord {
    Field(FieldRecord),
    Fragment(FragmentRecord),
}

pub(crate) struct FieldRecord {
    pub(crate) key: Box<str>,
    pub(crate) definition: FieldId,
    pub(crate) arguments: Run,
    pub(crate) skip: Option<Condition>,
    pub(crate) include: Option<Condition>,
    pub(crate) directives: Run,
    pub(crate) set: Option<u32>,
    pub(crate) span: Span,
}

pub(crate) struct FragmentRecord {
    /// The name of the fragment that is spread; none for an inline fragment.
    pub(crate) name: Option<Box<str>>,
    pub(crate) on: TypeId,
    pub(crate) skip: Option<Condition>,
    pub(crate) include: Option<Condition>,
    pub(crate) directives: Run,
    pub(crate) set: u32,
    pub(crate) span: Span,
}

pub(crate) struct DirectiveRecord {
    pub(crate) definition: DirectiveId,
    pub(crate) arguments: Run,
}

/// What `@skip` or `@include` is given: a constant, or a variable of the operation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Condition {
    Constant(bool),
    /// The name of the variable, without the `$`.
    Variable(Box<str>),
}

/// A value given for an argument: a constant, a variable of the operation, or a list or an
/// object with either inside.
///
/// It is the value as the document writes it, with nothing coerced: an integer given for a
/// `Float` is still an integer here, and one value given for a list is still one value.
/// Binding has checked that it can be coerced.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    /// The name of the variable, without the `$`.
    Variable(Box<str>),
    Null,
    /// An integer, as it is written.
    Int(Box<str>),
    /// A number with a fraction, an exponent or both, as it is written.
    Float(Box<str>),
    String(Box<str>),
    Boolean(bool),
    /// The name of an enum value.
    Enum(Box<str>),
    List(Vec<Input>),
    /// The fields of an input object, in the order they are written.
    Object(Vec<(Box<str>, Input)>),
}

impl Input {
    /// A value of the source text, as a value of its own.
    pub(crate) fn of(value: manifold_syntax::Value<'_>) -> Input {
        use manifold_syntax::ValueKind;
        match value.kind() {
            ValueKind::Variable(name) => Input::Variable(name.as_str().into()),
            ValueKind::Int(text) => Input::Int(text.into()),
            ValueKind::Float(text) => Input::Float(text.into()),
            ValueKind::String(string) => Input::String(string.value().into()),
            ValueKind::Boolean(value) => Input::Boolean(value),
            ValueKind::Null => Input::Null,
            ValueKind::Enum(name) => Input::Enum(name.into()),
            ValueKind::List(items) => Input::List(items.iter().map(Input::of).collect()),
            ValueKind::Object(fields) => Input::Object(fields.iter().map(|field| (field.name().as_str().into(), Input::of(field.value()))).collect()),
        }
    }

    /// Whether the two say the same, whatever order the fields of their objects are in. Two
    /// selections of a field can be merged if their arguments are the same in this sense;
    /// `==` tells objects with their fields in another order apart.
    ///
    /// An object that gives a field twice, which no bound document has, is the same as
    /// nothing in particular: the answer for one is not to be relied on.
    pub fn same(&self, other: &Input) -> bool {
        match (self, other) {
            (Input::List(a), Input::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b)),
            (Input::Object(a), Input::Object(b)) => {
                let field = |name: &str| b.iter().find(|(other, _)| &**other == name);
                a.len() == b.len() && a.iter().all(|(name, value)| field(name).is_some_and(|(_, other)| value.same(other)))
            }
            (a, b) => a == b,
        }
    }
}

/// An argument of a field or of a directive, as an operation gives it.
#[derive(Clone, Debug)]
pub struct Argument {
    pub(crate) definition: InputValueId,
    pub(crate) value: Input,
}

impl Argument {
    /// Which argument of the schema this is.
    pub fn definition(&self) -> InputValueId {
        self.definition
    }

    pub fn value(&self) -> &Input {
        &self.value
    }
}

/// A variable that an operation defines.
#[derive(Clone, Debug)]
pub struct VariableDefinition {
    pub(crate) name: Box<str>,
    pub(crate) ty: TypeRef,
    pub(crate) default: Option<Value>,
    /// The definition in the text, and where it starts.
    pub(crate) place: (Span, Location),
}

impl VariableDefinition {
    /// The name, without the `$`.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn ty(&self) -> TypeRef {
        self.ty
    }

    /// The value the variable has where a request gives none. It is a value of the
    /// variable's type.
    pub fn default_value(&self) -> Option<&Value> {
        self.default.as_ref()
    }

    /// The definition in the source text.
    pub fn span(&self) -> Span {
        self.place.0
    }

    /// Where the definition starts in the source text.
    pub fn location(&self) -> Location {
        self.place.1
    }
}

/// The operations of one document, checked against a schema and resolved to it.
///
/// Binding is where a document meets a schema. Every validation rule of the specification
/// is checked, and every name is looked up: a field is the number of its definition, a type
/// condition the number of its type. A set that exists is valid for the schema it was bound
/// to, and for no other: its numbers mean nothing elsewhere.
///
/// It is made once for a document and serves every request that sends it: binding reads no
/// variable values. A request picks an operation by name ([`operation`]).
///
/// ```
/// use manifold_plan::{Budget, OperationSet, Selection};
/// use manifold_schema::Schema;
///
/// let schema: Schema = "type Query { user(id: ID!): User } type User { name: String }".parse().unwrap();
/// let document = "query ($id: ID!) { user(id: $id) { name } }".parse().unwrap();
///
/// let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap();
/// let query = set.operation(None).unwrap();
/// let Some(Selection::Field(user)) = query.selection_set().selections().next() else { panic!() };
/// assert_eq!(schema.field(user.definition()).name(), "user");
///
/// let wrong = "{ user { name } }".parse().unwrap();
/// let errors = OperationSet::bind(&schema, &wrong, Budget::UNLIMITED).unwrap_err();
/// assert_eq!(errors[0].message(), "field `Query.user` needs its argument `id`");
/// ```
///
/// [`operation`]: OperationSet::operation
pub struct OperationSet {
    pub(crate) source: Box<str>,
    pub(crate) operations: Vec<OperationRecord>,
    pub(crate) variables: Vec<VariableDefinition>,
    pub(crate) sets: Vec<SetRecord>,
    pub(crate) selections: Vec<SelectionRecord>,
    pub(crate) arguments: Vec<Argument>,
    pub(crate) directives: Vec<DirectiveRecord>,
}

impl OperationSet {
    /// How deep the fields of an operation may nest, counted through the fragments it
    /// spreads: a field in a field is two deep. Binding refuses a document that goes deeper.
    pub const MAX_DEPTH: usize = 128;

    /// Checks `document` against `schema` by every validation rule of the specification, and
    /// resolves its names to the schema. If anything is wrong, every error comes back, as far
    /// as `budget` lets them be looked for.
    ///
    /// One rule waits for others: where fragments spread each other in a circle, or fields
    /// nest deeper than [`MAX_DEPTH`](OperationSet::MAX_DEPTH), whether fields can be merged
    /// is not checked, since there would be no end to it. Those errors come once the first
    /// are put right.
    pub fn bind(schema: &Schema, document: &Document, budget: Budget) -> Result<OperationSet, ErrorList> {
        crate::bind::bind(schema, document, budget)
    }

    /// The text of the document the set was bound from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Every operation of the document, in the order they are written. There is at least
    /// one.
    pub fn operations(&self) -> impl ExactSizeIterator<Item = Operation<'_>> + '_ {
        (0..self.operations.len()).map(move |id| Operation { set: self, id })
    }

    /// The operation a request asks for: the one named `name`, or the only one there is if
    /// it gives no name. The error is one of the request, and has no place in the text.
    pub fn operation(&self, name: Option<&str>) -> Result<Operation<'_>, Error> {
        let mut operations = self.operations();
        match name {
            Some(name) => operations.find(|operation| operation.name() == Some(name)).ok_or_else(|| Error::new(format!("the document has no operation named `{name}`"))),
            None if operations.len() == 1 => Ok(Operation { set: self, id: 0 }),
            None => Err(Error::new("the document has several operations: the request has to name one")),
        }
    }

    fn directives(&self, run: Run) -> impl ExactSizeIterator<Item = Directive<'_>> + '_ {
        run.range().map(move |id| Directive { set: self, id })
    }
}

impl fmt::Debug for OperationSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationSet").field("operations", &self.operations.len()).finish_non_exhaustive()
    }
}

/// One operation of a bound document.
#[derive(Clone, Copy)]
pub struct Operation<'a> {
    pub(crate) set: &'a OperationSet,
    id: usize,
}

impl<'a> Operation<'a> {
    fn record(self) -> &'a OperationRecord {
        &self.set.operations[self.id]
    }

    pub fn name(self) -> Option<&'a str> {
        self.record().name.as_deref()
    }

    pub fn operation_type(self) -> OperationType {
        self.record().ty
    }

    /// The object type the operation starts at.
    pub fn root_type(self) -> TypeId {
        self.record().root
    }

    pub fn variables(self) -> &'a [VariableDefinition] {
        &self.set.variables[self.record().variables.range()]
    }

    /// The variable named `name`, without the `$`.
    pub fn variable(self, name: &str) -> Option<&'a VariableDefinition> {
        self.variables().iter().find(|variable| &*variable.name == name)
    }

    /// The directives applied to the operation.
    pub fn directives(self) -> impl ExactSizeIterator<Item = Directive<'a>> + 'a {
        self.set.directives(self.record().directives)
    }

    pub fn selection_set(self) -> SelectionSet<'a> {
        SelectionSet { set: self.set, id: self.record().set }
    }

    /// The operation in the source text.
    pub fn span(self) -> Span {
        self.record().span
    }
}

impl fmt::Debug for Operation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Operation({} {})", self.operation_type(), self.name().unwrap_or("-"))
    }
}

/// A selection set of a bound document: the selections between one pair of braces.
///
/// A fragment's selection set is one set, however often the fragment is spread, and two
/// spreads of it give the same [`id`](SelectionSet::id).
#[derive(Clone, Copy)]
pub struct SelectionSet<'a> {
    set: &'a OperationSet,
    id: u32,
}

impl<'a> SelectionSet<'a> {
    fn record(self) -> &'a SetRecord {
        &self.set.sets[self.id as usize]
    }

    /// The number of the set among those of its document, dense from 0.
    pub fn id(self) -> u32 {
        self.id
    }

    /// The type whose fields the set selects: an object, an interface or a union.
    pub fn parent(self) -> TypeId {
        self.record().parent.expect("a set that was bound has a parent type")
    }

    /// The selections, in the order they are written.
    pub fn selections(self) -> impl ExactSizeIterator<Item = Selection<'a>> + 'a {
        let set = self.set;
        self.record().selections.range().map(move |id| match &set.selections[id] {
            SelectionRecord::Field(record) => Selection::Field(Field { set, record }),
            SelectionRecord::Fragment(record) => Selection::Fragment(Fragment { set, record }),
        })
    }
}

impl fmt::Debug for SelectionSet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SelectionSet({})", self.id)
    }
}

/// One selection of a selection set.
#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    Field(Field<'a>),
    /// An inline fragment, or the spread of a named one.
    Fragment(Fragment<'a>),
}

/// A field that an operation selects.
#[derive(Clone, Copy)]
pub struct Field<'a> {
    set: &'a OperationSet,
    record: &'a FieldRecord,
}

impl<'a> Field<'a> {
    /// The key the field has in the response: its alias, or its name.
    pub fn key(self) -> &'a str {
        &self.record.key
    }

    /// The field of the schema that is selected, as the type the selection is written in
    /// has it. In an interface that is the interface's field: an object type that implements
    /// it has a field of the same name, with a number of its own.
    pub fn definition(self) -> FieldId {
        self.record.definition
    }

    /// The arguments that are written, in the order they are written.
    pub fn arguments(self) -> &'a [Argument] {
        &self.set.arguments[self.record.arguments.range()]
    }

    /// What `@skip` is given, if it is applied.
    pub fn skip(self) -> Option<&'a Condition> {
        self.record.skip.as_ref()
    }

    /// What `@include` is given, if it is applied.
    pub fn include(self) -> Option<&'a Condition> {
        self.record.include.as_ref()
    }

    /// The directives applied to the field, but for `@skip` and `@include`.
    pub fn directives(self) -> impl ExactSizeIterator<Item = Directive<'a>> + 'a {
        self.set.directives(self.record.directives)
    }

    /// What is selected of the field's value, where it is of an object, interface or union
    /// type.
    pub fn selection_set(self) -> Option<SelectionSet<'a>> {
        self.record.set.map(|id| SelectionSet { set: self.set, id })
    }

    /// The field in the source text.
    pub fn span(self) -> Span {
        self.record.span
    }
}

impl fmt::Debug for Field<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Field({})", self.key())
    }
}

/// An inline fragment, or the spread of a named fragment: selections that apply to the
/// objects of one type.
#[derive(Clone, Copy)]
pub struct Fragment<'a> {
    set: &'a OperationSet,
    record: &'a FragmentRecord,
}

impl<'a> Fragment<'a> {
    /// The name of the fragment, where this is the spread of a named one. An inline fragment
    /// has none.
    pub fn name(self) -> Option<&'a str> {
        self.record.name.as_deref()
    }

    /// The type the fragment is on. For an inline fragment with no type condition that is
    /// the type it is written in.
    pub fn on(self) -> TypeId {
        self.record.on
    }

    /// What `@skip` is given, if it is applied.
    pub fn skip(self) -> Option<&'a Condition> {
        self.record.skip.as_ref()
    }

    /// What `@include` is given, if it is applied.
    pub fn include(self) -> Option<&'a Condition> {
        self.record.include.as_ref()
    }

    /// The directives applied to the spread or to the inline fragment, but for `@skip` and
    /// `@include`.
    pub fn directives(self) -> impl ExactSizeIterator<Item = Directive<'a>> + 'a {
        self.set.directives(self.record.directives)
    }

    pub fn selection_set(self) -> SelectionSet<'a> {
        SelectionSet { set: self.set, id: self.record.set }
    }

    /// The spread or the inline fragment in the source text.
    pub fn span(self) -> Span {
        self.record.span
    }
}

impl fmt::Debug for Fragment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fragment({})", self.record.set)
    }
}

/// A directive applied in an operation, other than `@skip` and `@include`.
#[derive(Clone, Copy)]
pub struct Directive<'a> {
    set: &'a OperationSet,
    id: usize,
}

impl<'a> Directive<'a> {
    /// Which directive of the schema this is.
    pub fn definition(self) -> DirectiveId {
        self.set.directives[self.id].definition
    }

    /// The arguments that are written, in the order they are written.
    pub fn arguments(self) -> &'a [Argument] {
        &self.set.arguments[self.set.directives[self.id].arguments.range()]
    }
}

impl fmt::Debug for Directive<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Directive({})", self.definition().index())
    }
}
