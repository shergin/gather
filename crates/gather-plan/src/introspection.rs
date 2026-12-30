//! Introspection: a schema answers questions about itself.
//!
//! The types of introspection are object types of every schema, and to the planner and the
//! engine they are like any other: each has rows, and each of its fields a pure kernel. The
//! rows are the things of the schema, by their numbers, and the kernels read the schema's
//! own tables. A kernel map has them without being given them.
//!
//! A row has to be lent for as long as a request runs, and a kernel has nothing of its own
//! to lend that long. So every row lies in one table ([`Introspection`]) that the plan keeps
//! for each field of introspection, as its artifact.

use std::any::Any;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

use gather_engine::{FieldCx, Flow, Manifest, PureKernel, Row, RowType, Yield};
use gather_schema::{DirectiveId, EnumValueId, FieldId, InputValueDefinition, InputValueId, Schema, TypeDefinition, TypeId, TypeKind, TypeRef, Value};

use crate::arguments::ArgumentSet;

/// The row of `__Schema`: there is one.
pub(crate) struct SchemaNode;

/// A row of `__Type`: a type as it is referred to, which is a named type, a list of a type or
/// a type that is not null.
pub(crate) struct TypeNode(TypeRef);

/// A row of `__Field`.
pub(crate) struct FieldNode(FieldId);

/// A row of `__InputValue`: an argument, or a field of an input object.
pub(crate) struct InputNode(InputValueId);

/// A row of `__EnumValue`.
pub(crate) struct EnumValueNode(EnumValueId);

/// A row of `__Directive`.
pub(crate) struct DirectiveNode(DirectiveId);

/// Every row of introspection for one schema: what a kernel of introspection lends its
/// objects from.
pub(crate) struct Introspection {
    schema: Arc<Schema>,
    root: SchemaNode,
    /// The named types first, each at its number, then every list of a type and every type
    /// that is not null which the schema writes.
    types: Vec<TypeNode>,
    /// How many of them are named types.
    named: usize,
    /// For each named type, whether it is a type of the schema to one who asks. A built-in
    /// scalar is one only if something refers to it: a field, an argument or an input
    /// field.
    listed: Vec<bool>,
    /// Where each type is in `types`, as it is referred to.
    by_ref: HashMap<TypeRef, usize>,
    /// Each at its number. A number that the schema has given to nothing listed is empty.
    fields: Vec<Option<FieldNode>>,
    inputs: Vec<Option<InputNode>>,
    enum_values: Vec<Option<EnumValueNode>>,
    directives: Vec<DirectiveNode>,
}

/// Puts `row` at `index` of a table that has a place for every number.
fn place<T>(table: &mut Vec<Option<T>>, index: usize, row: T) {
    if table.len() <= index {
        table.resize_with(index + 1, || None);
    }
    table[index] = Some(row);
}

impl Introspection {
    pub(crate) fn new(schema: Arc<Schema>) -> Introspection {
        let mut tables = Introspection {
            root: SchemaNode,
            types: schema.types().iter().map(|ty| TypeNode(TypeRef::new(ty.id()))).collect(),
            named: schema.types().len(),
            listed: schema.types().iter().map(|ty| !(ty.is_built_in() && ty.kind() == TypeKind::Scalar)).collect(),
            by_ref: schema.types().iter().map(|ty| (TypeRef::new(ty.id()), ty.id().index())).collect(),
            fields: Vec::new(),
            inputs: Vec::new(),
            enum_values: Vec::new(),
            directives: schema.directive_definitions().iter().map(|directive| DirectiveNode(directive.id())).collect(),
            schema: schema.clone(),
        };
        for ty in schema.types() {
            for field in ty.fields() {
                place(&mut tables.fields, field.id().index(), FieldNode(field.id()));
                tables.refer(field.ty());
                tables.inputs(field.arguments().iter());
            }
            tables.inputs(ty.input_fields().iter());
            for value in ty.values() {
                place(&mut tables.enum_values, value.id().index(), EnumValueNode(value.id()));
            }
        }
        for directive in schema.directive_definitions() {
            tables.inputs(directive.arguments().iter());
        }
        tables
    }

    fn inputs<'a>(&mut self, inputs: impl Iterator<Item = InputValueDefinition<'a>>) {
        for input in inputs {
            place(&mut self.inputs, input.id().index(), InputNode(input.id()));
            self.refer(input.ty());
        }
    }

    /// Makes a row for `ty` as it is written, and for every type inside it.
    fn refer(&mut self, mut ty: TypeRef) {
        self.listed[ty.named().index()] = true;
        while !self.by_ref.contains_key(&ty) {
            self.by_ref.insert(ty, self.types.len());
            self.types.push(TypeNode(ty));
            ty = inner(ty).unwrap_or(ty);
        }
    }

    /// The row of a type as it is referred to. Every type the schema writes has one.
    fn ty(&self, ty: TypeRef) -> Option<&TypeNode> {
        self.by_ref.get(&ty).map(|index| &self.types[*index])
    }

    fn named(&self, ty: TypeId) -> &TypeNode {
        &self.types[ty.index()]
    }

    /// The rows of the named types that are types of the schema to one who asks, in the
    /// order of their numbers.
    fn listed(&self) -> impl Iterator<Item = &TypeNode> {
        self.types[..self.named].iter().zip(&self.listed).filter(|(_, listed)| **listed).map(|(row, _)| row)
    }
}

/// The type that `ty` wraps: what a type that is not null is when it may be, or what a list
/// is a list of. `None` for a named type.
fn inner(ty: TypeRef) -> Option<TypeRef> {
    if !ty.is_nullable() { Some(ty.or_null()) } else { ty.item() }
}

/// A kernel of introspection: a function of the tables, a row of them and what the engine
/// tells of the field.
struct Answer<R, F> {
    answer: F,
    /// The rows of the objects it yields, if it yields any.
    yields: Option<RowType>,
    row: PhantomData<fn(&R)>,
}

impl<R: Any, F> PureKernel for Answer<R, F>
where
    F: for<'a> Fn(&'a Introspection, &'a R, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync,
{
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn child_type(&self) -> Option<RowType> {
        self.yields
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.artifact::<Arc<Introspection>>();
        manifest.args::<ArgumentSet>();
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        (self.answer)(cx.artifact::<Arc<Introspection>>(), row.get::<R>(), cx, out)
    }
}

/// A kernel that answers with leaves.
fn leaf<R: Any, F>(answer: F) -> impl PureKernel + 'static
where
    F: for<'a> Fn(&'a Introspection, &'a R, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
{
    Answer { answer, yields: None, row: PhantomData }
}

/// A kernel that answers with rows of type `C`.
fn rows<R: Any, C: Any, F>(answer: F) -> impl PureKernel + 'static
where
    F: for<'a> Fn(&'a Introspection, &'a R, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
{
    Answer { answer, yields: Some(RowType::of::<C>()), row: PhantomData }
}

fn text(out: Yield<'_, '_>, text: Option<&str>) -> Flow {
    match text {
        Some(text) => out.leaf(|sink| sink.str(text)),
        None => out.null(),
    }
}

fn flag(out: Yield<'_, '_>, flag: bool) -> Flow {
    out.leaf(|sink| sink.bool(flag))
}

/// A list of rows, or null where there is no such list to speak of.
fn list<'a, C: Any + Send + Sync>(out: Yield<'_, 'a>, rows: Option<impl Iterator<Item = &'a C>>) -> Flow {
    match rows {
        Some(rows) => out.list(|items| rows.into_iter().try_for_each(|row| items.item().one(row))),
        None => out.null(),
    }
}

/// Whether what is deprecated is asked for too.
fn with_deprecated(cx: FieldCx<'_>) -> bool {
    cx.args::<ArgumentSet>().get("includeDeprecated").and_then(Value::as_bool).unwrap_or(false)
}

/// The rows of the arguments or input fields in `inputs`.
fn inputs<'a>(tables: &'a Introspection, inputs: impl Iterator<Item = InputValueDefinition<'a>> + 'a, cx: FieldCx<'a>) -> impl Iterator<Item = &'a InputNode> + 'a {
    let all = with_deprecated(cx);
    inputs.filter(move |input| all || !input.is_deprecated()).filter_map(|input| tables.inputs.get(input.id().index())?.as_ref())
}

/// The named type of a row of `__Type`, if the row is one.
fn definition<'a>(tables: &'a Introspection, row: &TypeNode) -> Option<TypeDefinition<'a>> {
    inner(row.0).is_none().then(|| tables.schema.type_definition(row.0.named()))
}

/// What a kernel map takes each kernel of introspection as: the type and the field it is of,
/// and the kernel.
pub(crate) trait Install {
    fn install(&mut self, ty: &str, field: &str, kernel: impl PureKernel + 'static);
}

/// A kernel of introspection on rows that it does not read: one of the two fields that a
/// query starts with. What its rows are is a value and not a type, so that there is one of
/// these whatever the rows of a query type are.
struct Entry<F> {
    answer: F,
    reads: RowType,
    yields: RowType,
}

impl<F> PureKernel for Entry<F>
where
    F: for<'a> Fn(&'a Introspection, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync,
{
    fn row_type(&self) -> RowType {
        self.reads
    }

    fn child_type(&self) -> Option<RowType> {
        Some(self.yields)
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.artifact::<Arc<Introspection>>();
        manifest.args::<ArgumentSet>();
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        (self.answer)(cx.artifact::<Arc<Introspection>>(), cx, out)
    }
}

fn entry<F>(reads: RowType, yields: RowType, answer: F) -> impl PureKernel + 'static
where
    F: for<'a> Fn(&'a Introspection, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
{
    Entry { answer, reads, yields }
}

/// The kernels of the two fields of introspection that a query starts with, for a query type
/// whose rows are `reads`: `__schema` and `__type`.
pub(crate) fn entries(reads: RowType) -> (impl PureKernel + 'static, impl PureKernel + 'static) {
    let schema = entry(reads, RowType::of::<SchemaNode>(), |tables, _, out| out.one(&tables.root));
    let ty = entry(reads, RowType::of::<TypeNode>(), |tables, cx, out| {
        let name = cx.args::<ArgumentSet>().get("name").and_then(Value::as_str);
        match name.and_then(|name| tables.schema.type_named(name)).filter(|ty| tables.listed[ty.id().index()]) {
            Some(ty) => out.one(tables.named(ty.id())),
            None => out.null(),
        }
    });
    (schema, ty)
}

/// Gives `map` the kernel of every field of every type of introspection.
pub(crate) fn install(map: &mut impl Install) {
    // __Schema
    map.install("__Schema", "description", leaf::<SchemaNode, _>(|tables, _, _, out| text(out, tables.schema.description())));
    map.install("__Schema", "types", rows::<SchemaNode, TypeNode, _>(|tables, _, _, out| list(out, Some(tables.listed()))));
    map.install("__Schema", "queryType", rows::<SchemaNode, TypeNode, _>(|tables, _, _, out| out.one(tables.named(tables.schema.query_type().id()))));
    for (field, operation) in [("mutationType", gather_schema::OperationType::Mutation), ("subscriptionType", gather_schema::OperationType::Subscription)] {
        map.install(
            "__Schema",
            field,
            rows::<SchemaNode, TypeNode, _>(move |tables, _, _, out| match tables.schema.root(operation) {
                Some(root) => out.one(tables.named(root.id())),
                None => out.null(),
            }),
        );
    }
    map.install(
        "__Schema",
        "directives",
        rows::<SchemaNode, DirectiveNode, _>(|tables, _, cx, out| {
            let all = with_deprecated(cx);
            let shown = tables.directives.iter().filter(move |row| all || !tables.schema.directive_definition(row.0).is_deprecated());
            list(out, Some(shown))
        }),
    );

    // __Type
    map.install(
        "__Type",
        "kind",
        leaf::<TypeNode, _>(|tables, row, _, out| {
            let kind = match definition(tables, row).map(|ty| ty.kind()) {
                None if !row.0.is_nullable() => "NON_NULL",
                None => "LIST",
                Some(TypeKind::Scalar) => "SCALAR",
                Some(TypeKind::Object) => "OBJECT",
                Some(TypeKind::Interface) => "INTERFACE",
                Some(TypeKind::Union) => "UNION",
                Some(TypeKind::Enum) => "ENUM",
                Some(TypeKind::InputObject) => "INPUT_OBJECT",
            };
            out.leaf(|sink| sink.str(kind))
        }),
    );
    map.install("__Type", "name", leaf::<TypeNode, _>(|tables, row, _, out| text(out, definition(tables, row).map(|ty| ty.name()))));
    map.install("__Type", "description", leaf::<TypeNode, _>(|tables, row, _, out| text(out, definition(tables, row).and_then(|ty| ty.description()))));
    map.install("__Type", "specifiedByURL", leaf::<TypeNode, _>(|tables, row, _, out| text(out, definition(tables, row).and_then(|ty| ty.specified_by_url()))));
    map.install(
        "__Type",
        "fields",
        rows::<TypeNode, FieldNode, _>(|tables, row, cx, out| {
            let all = with_deprecated(cx);
            let of = definition(tables, row).filter(|ty| matches!(ty.kind(), TypeKind::Object | TypeKind::Interface));
            let shown = of.map(|ty| ty.fields().iter().filter(move |field| all || !field.is_deprecated()));
            list(out, shown.map(|fields| fields.filter_map(|field| tables.fields.get(field.id().index())?.as_ref())))
        }),
    );
    map.install(
        "__Type",
        "interfaces",
        rows::<TypeNode, TypeNode, _>(|tables, row, _, out| {
            let of = definition(tables, row).filter(|ty| matches!(ty.kind(), TypeKind::Object | TypeKind::Interface));
            list(out, of.map(|ty| ty.interfaces().iter().map(|interface| tables.named(interface.id()))))
        }),
    );
    map.install(
        "__Type",
        "possibleTypes",
        rows::<TypeNode, TypeNode, _>(|tables, row, _, out| {
            let of = definition(tables, row).filter(|ty| ty.is_abstract());
            list(out, of.map(|ty| ty.possible_types().iter().map(|object| tables.named(object.id()))))
        }),
    );
    map.install(
        "__Type",
        "enumValues",
        rows::<TypeNode, EnumValueNode, _>(|tables, row, cx, out| {
            let all = with_deprecated(cx);
            let of = definition(tables, row).filter(|ty| ty.kind() == TypeKind::Enum);
            let shown = of.map(|ty| ty.values().iter().filter(move |value| all || !value.is_deprecated()));
            list(out, shown.map(|values| values.filter_map(|value| tables.enum_values.get(value.id().index())?.as_ref())))
        }),
    );
    map.install(
        "__Type",
        "inputFields",
        rows::<TypeNode, InputNode, _>(|tables, row, cx, out| {
            let of = definition(tables, row).filter(|ty| ty.kind() == TypeKind::InputObject);
            list(out, of.map(|ty| inputs(tables, ty.input_fields().iter(), cx)))
        }),
    );
    map.install(
        "__Type",
        "ofType",
        rows::<TypeNode, TypeNode, _>(|tables, row, _, out| match inner(row.0).and_then(|inner| tables.ty(inner)) {
            Some(inner) => out.one(inner),
            None => out.null(),
        }),
    );
    map.install(
        "__Type",
        "isOneOf",
        leaf::<TypeNode, _>(|tables, row, _, out| match definition(tables, row).filter(|ty| ty.kind() == TypeKind::InputObject) {
            Some(ty) => flag(out, ty.is_one_of()),
            None => out.null(),
        }),
    );

    // __Field
    map.install("__Field", "name", leaf::<FieldNode, _>(|tables, row, _, out| text(out, Some(tables.schema.field(row.0).name()))));
    map.install("__Field", "description", leaf::<FieldNode, _>(|tables, row, _, out| text(out, tables.schema.field(row.0).description())));
    map.install(
        "__Field",
        "args",
        rows::<FieldNode, InputNode, _>(|tables, row, cx, out| list(out, Some(inputs(tables, tables.schema.field(row.0).arguments().iter(), cx)))),
    );
    map.install(
        "__Field",
        "type",
        rows::<FieldNode, TypeNode, _>(|tables, row, _, out| match tables.ty(tables.schema.field(row.0).ty()) {
            Some(ty) => out.one(ty),
            None => out.null(),
        }),
    );
    map.install("__Field", "isDeprecated", leaf::<FieldNode, _>(|tables, row, _, out| flag(out, tables.schema.field(row.0).is_deprecated())));
    map.install("__Field", "deprecationReason", leaf::<FieldNode, _>(|tables, row, _, out| text(out, tables.schema.field(row.0).deprecation())));

    // __InputValue
    map.install("__InputValue", "name", leaf::<InputNode, _>(|tables, row, _, out| text(out, Some(tables.schema.input_value(row.0).name()))));
    map.install("__InputValue", "description", leaf::<InputNode, _>(|tables, row, _, out| text(out, tables.schema.input_value(row.0).description())));
    map.install(
        "__InputValue",
        "type",
        rows::<InputNode, TypeNode, _>(|tables, row, _, out| match tables.ty(tables.schema.input_value(row.0).ty()) {
            Some(ty) => out.one(ty),
            None => out.null(),
        }),
    );
    map.install(
        "__InputValue",
        "defaultValue",
        // The default as the language writes it, which is how it was given.
        leaf::<InputNode, _>(|tables, row, _, out| text(out, tables.schema.input_value(row.0).default_value().map(Value::to_string).as_deref())),
    );
    map.install("__InputValue", "isDeprecated", leaf::<InputNode, _>(|tables, row, _, out| flag(out, tables.schema.input_value(row.0).is_deprecated())));
    map.install("__InputValue", "deprecationReason", leaf::<InputNode, _>(|tables, row, _, out| text(out, tables.schema.input_value(row.0).deprecation())));

    // __EnumValue
    map.install("__EnumValue", "name", leaf::<EnumValueNode, _>(|tables, row, _, out| text(out, Some(tables.schema.enum_value(row.0).name()))));
    map.install("__EnumValue", "description", leaf::<EnumValueNode, _>(|tables, row, _, out| text(out, tables.schema.enum_value(row.0).description())));
    map.install("__EnumValue", "isDeprecated", leaf::<EnumValueNode, _>(|tables, row, _, out| flag(out, tables.schema.enum_value(row.0).is_deprecated())));
    map.install("__EnumValue", "deprecationReason", leaf::<EnumValueNode, _>(|tables, row, _, out| text(out, tables.schema.enum_value(row.0).deprecation())));

    // __Directive
    map.install("__Directive", "name", leaf::<DirectiveNode, _>(|tables, row, _, out| text(out, Some(tables.schema.directive_definition(row.0).name()))));
    map.install("__Directive", "description", leaf::<DirectiveNode, _>(|tables, row, _, out| text(out, tables.schema.directive_definition(row.0).description())));
    map.install("__Directive", "isRepeatable", leaf::<DirectiveNode, _>(|tables, row, _, out| flag(out, tables.schema.directive_definition(row.0).is_repeatable())));
    map.install(
        "__Directive",
        "locations",
        leaf::<DirectiveNode, _>(|tables, row, _, out| out.leaf(|sink| sink.list(tables.schema.directive_definition(row.0).locations(), |sink, location| sink.str(location.as_str())))),
    );
    map.install(
        "__Directive",
        "args",
        rows::<DirectiveNode, InputNode, _>(|tables, row, cx, out| list(out, Some(inputs(tables, tables.schema.directive_definition(row.0).arguments().iter(), cx)))),
    );
    map.install("__Directive", "isDeprecated", leaf::<DirectiveNode, _>(|tables, row, _, out| flag(out, tables.schema.directive_definition(row.0).is_deprecated())));
    map.install("__Directive", "deprecationReason", leaf::<DirectiveNode, _>(|tables, row, _, out| text(out, tables.schema.directive_definition(row.0).deprecation())));
}

/// The rows of each type of introspection, by the type's name.
pub(crate) fn row_types() -> [(&'static str, RowType); 6] {
    [
        ("__Schema", RowType::of::<SchemaNode>()),
        ("__Type", RowType::of::<TypeNode>()),
        ("__Field", RowType::of::<FieldNode>()),
        ("__InputValue", RowType::of::<InputNode>()),
        ("__EnumValue", RowType::of::<EnumValueNode>()),
        ("__Directive", RowType::of::<DirectiveNode>()),
    ]
}
