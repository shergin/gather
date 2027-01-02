//! The code of a schema: the kernel that resolves each field of each object type, and the
//! Rust type that each object type's objects are rows of.

use std::any::Any;
use std::sync::Arc;

use manifold_engine::{
    Context, EffectKernel, Enumeration, ErrorKind, Failure, FieldCx, FieldRef, Flow, Frame, Kernel, KernelId, KernelSet, Manifest, ObjectId, PureKernel, Recipe, Requirement, Row, RowType,
    RuleKernel, Yield,
};
use manifold_schema::{FieldId, OperationType, Schema, TypeDefinition, TypeId, TypeKind};

use crate::arguments::{ArgumentRecipe, ArgumentSet};
use crate::error::{Error, ErrorList};
use crate::introspection::{self, Introspection};

/// The number the engine knows an object type by. A kernel that yields objects for a field
/// of an interface or a union says with it which type each object is of:
/// `Object::from(row).of(object_id(user))`.
pub fn object_id(object: TypeId) -> ObjectId {
    // A schema numbers its types in 32 bits.
    ObjectId(object.index() as u32)
}

/// What a kernel map has for one field.
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub(crate) kernel: KernelId,
    /// Whether the kernel is an effect.
    pub(crate) effect: bool,
    /// What the field costs, if its kernel is an effect.
    pub(crate) cost: u32,
}

/// The code of a schema, kept beside it: for every field of every object type the kernel
/// that resolves it, and for every object type the Rust type its objects are rows of. A
/// plan is made from an operation and this ([`KernelMap::plan`]).
///
/// A kernel is the engine's: a [`PureKernel`] or an [`EffectKernel`], written by hand or
/// made by a layer above. It reads its field's arguments as an [`ArgumentSet`], or as a type
/// of its own if the map is told how one is read from the set
/// ([`KernelMapBuilder::arguments`]). Kernels are given for the fields of object types only.
/// A field selected through an interface is resolved by the kernel of the object type that
/// each object turns out to be of.
///
/// `__typename` needs no kernel: the map answers it for every object type. So it does
/// `__schema` and `__type`, and every field of the types of introspection, from the schema
/// itself ([`KernelMapBuilder::introspection`] turns that off).
pub struct KernelMap {
    schema: Arc<Schema>,
    kernels: KernelSet,
    /// By the number of a field.
    fields: Box<[Option<Entry>]>,
    /// By the number of a field: how its arguments become what its kernel reads, for a
    /// kernel that does not read them by name.
    readers: Box<[Option<Box<dyn Reads>>]>,
    /// By the number of a type, for object types.
    rows: Box<[Option<RowType>]>,
    /// By the number of a type, for object types: the kernel that answers `__typename`.
    typenames: Box<[Option<KernelId>]>,
    /// By the number of a type, for object types: what has to say yes before an object of the type
    /// is there.
    type_rules: Box<[Option<Arc<[RuleKernel]>>]>,
    /// By the number of a field: what has to say yes before the field is read. Those of its own, and
    /// then those which ask about the request and stand before everything that it can return.
    field_rules: Box<[Vec<RuleKernel>]>,
    /// By the number of a field, for the fields of the subscription type: the kernel that
    /// opens a subscription to the field.
    sources: Box<[Option<Entry>]>,
    /// By the number of a type, for enums: the enum as every plan declares it, so that what
    /// a kernel writes for a field of the enum is held to the enum's values.
    enumerations: Box<[Option<Arc<Enumeration>>]>,
    /// The kernels that answer `__schema` and `__type` on the query type, and the rows that
    /// they and the kernels of the types of introspection lend their objects from. `None`
    /// if the schema is not to answer for itself.
    introspection: Option<([KernelId; 2], Arc<Introspection>)>,
}

impl KernelMap {
    pub fn builder(schema: Arc<Schema>) -> KernelMapBuilder {
        let types = schema.types().len();
        // Which numbers are those of fields that take a kernel.
        let mut own = Vec::new();
        for field in resolved(&schema).flat_map(|ty| ty.fields()) {
            if own.len() <= field.id().index() {
                own.resize(field.id().index() + 1, false);
            }
            own[field.id().index()] = true;
        }
        let mut builder = KernelMapBuilder {
            schema,
            kernels: KernelSet::new(),
            fields: vec![None; own.len()],
            sources: vec![None; own.len()],
            readers: Vec::new(),
            own,
            said: Vec::new(),
            missing: Vec::new(),
            rows: vec![None; types],
            typenames: vec![None; types],
            type_rules: vec![Vec::new(); types],
            field_rules: Vec::new(),
            entries: None,
            introspection: true,
            errors: Vec::new(),
        };
        // The types of introspection have their rows and their kernels from the start.
        for (name, rows) in introspection::row_types() {
            if let Some(ty) = builder.schema.type_named(name).map(|ty| ty.id()) {
                builder.give_rows(ty, rows, name);
            }
        }
        introspection::install(&mut builder);
        builder
    }

    /// The schema this is the code of.
    pub fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    /// The kernels, as the engine takes them when it executes a plan.
    pub fn kernels(&self) -> &KernelSet {
        &self.kernels
    }

    /// What `context` lacks of the values that the schema's kernels and rules need, whichever
    /// fields a request selects: each as a sentence, and none if it has them all. What one of them
    /// reads and does not say in its manifest is not known here.
    pub fn lacking(&self, context: &Context) -> Vec<String> {
        let mut lacking = self.kernels.lacking(context);
        let of_types = self.type_rules.iter().flatten().flat_map(|rules| rules.iter());
        for rule in of_types.chain(self.field_rules.iter().flatten()) {
            let mut manifest = Manifest::default();
            rule.describe(&mut manifest);
            for one in manifest.lacking(context) {
                if !lacking.contains(&one) {
                    lacking.push(one);
                }
            }
        }
        lacking
    }

    /// What has to say yes before an object of type `object` is there, if anything does.
    pub(crate) fn rules_of_type(&self, object: TypeId) -> Option<&Arc<[RuleKernel]>> {
        self.type_rules.get(object.index())?.as_ref()
    }

    /// What has to say yes before `field` is read.
    pub(crate) fn rules_of_field(&self, field: FieldId) -> &[RuleKernel] {
        self.field_rules.get(field.index()).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn field(&self, field: FieldId) -> Option<Entry> {
        self.fields.get(field.index()).copied().flatten()
    }

    /// The kernel that opens a subscription to `field`, a field of the subscription type.
    pub(crate) fn source(&self, field: FieldId) -> Option<Entry> {
        self.sources.get(field.index()).copied().flatten()
    }

    pub(crate) fn rows(&self, object: TypeId) -> Option<RowType> {
        self.rows.get(object.index()).copied().flatten()
    }

    /// How the arguments of `field` become what its kernel reads, if that is not the set
    /// by name.
    pub(crate) fn reader(&self, field: FieldId) -> Option<&dyn Reads> {
        self.readers.get(field.index())?.as_deref()
    }

    pub(crate) fn enumeration(&self, ty: TypeId) -> Option<&Arc<Enumeration>> {
        self.enumerations.get(ty.index())?.as_ref()
    }

    pub(crate) fn typename(&self, object: TypeId) -> Option<KernelId> {
        self.typenames.get(object.index()).copied().flatten()
    }

    /// The kernels that answer `__schema` and `__type`, in that order, if the schema answers
    /// for itself.
    pub(crate) fn entries(&self) -> Option<[KernelId; 2]> {
        self.introspection.as_ref().map(|(entries, _)| *entries)
    }

    /// What every field of introspection is given as its artifact.
    pub(crate) fn introspection(&self) -> Option<&Arc<Introspection>> {
        self.introspection.as_ref().map(|(_, rows)| rows)
    }
}

/// The object types that a kernel map has code for: all but the ones every schema has for
/// introspection.
fn resolved(schema: &Schema) -> impl Iterator<Item = TypeDefinition<'_>> {
    schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in())
}

/// A [`KernelMap`] while it is put together. What is wrong with it is said when it is
/// built, all at once.
pub struct KernelMapBuilder {
    schema: Arc<Schema>,
    kernels: KernelSet,
    fields: Vec<Option<Entry>>,
    sources: Vec<Option<Entry>>,
    readers: Vec<Option<Box<dyn Reads>>>,
    /// By the number of a field: whether it is a field of an object type that takes a
    /// kernel.
    own: Vec<bool>,
    /// What each kernel said of itself, to be checked when every type has its rows.
    said: Vec<(FieldId, Says)>,
    /// The fields that nothing resolves yet.
    missing: Vec<FieldId>,
    rows: Vec<Option<RowType>>,
    typenames: Vec<Option<KernelId>>,
    type_rules: Vec<Vec<RuleKernel>>,
    field_rules: Vec<Vec<RuleKernel>>,
    /// The kernels that answer `__schema` and `__type`, once the query type has its rows.
    entries: Option<[KernelId; 2]>,
    /// Whether the schema is to answer for itself.
    introspection: bool,
    errors: Vec<Error>,
}

/// What a kernel says of itself, read before it is put away.
struct Says {
    /// The row type it reads, if it says.
    reads: Option<RowType>,
    /// The row type of the objects it yields, if they are of one.
    yields: Option<RowType>,
    /// The type it reads its arguments as, if it reads any.
    arguments: Option<Requirement>,
}

/// What a kernel asks for as its arguments.
fn asked(describe: impl FnOnce(&mut Manifest)) -> Option<Requirement> {
    let mut manifest = Manifest::default();
    describe(&mut manifest);
    manifest.args_type()
}

impl KernelMapBuilder {
    /// The schema the map is for.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Refuses the map for a reason that only the caller sees: something that puts one together and found
    /// what it was given to be wrong. [`build`](KernelMapBuilder::build) then returns `message` among its
    /// errors.
    pub fn refuse(&mut self, message: impl Into<String>) -> &mut Self {
        self.errors.push(Error::new(message));
        self
    }

    /// Says that the objects of object type `object` are rows of Rust type `R`: what the
    /// kernels of its fields read, and what a kernel yields for a field of that type.
    pub fn rows<R: Any>(&mut self, object: TypeId) -> &mut Self {
        // Nothing here depends on `R` but what it is the rows of: the rest is compiled once.
        self.rows_of(object, RowType::of::<R>())
    }

    fn rows_of(&mut self, object: TypeId, rows: RowType) -> &mut Self {
        let schema = self.schema.clone();
        let ty = (object.index() < self.rows.len()).then(|| schema.type_definition(object));
        let Some(ty) = ty.filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()) else {
            self.errors.push(Error::new("rows are given for something that is not an object type of the schema"));
            return self;
        };
        if self.rows[object.index()].is_some() {
            self.errors.push(Error::new(format!("type `{}` is given its rows twice", ty.name())));
            return self;
        }
        self.give_rows(object, rows, ty.name());
        // A query starts into introspection from an object of the query type.
        if object == schema.query_type().id() {
            let (schema, ty) = introspection::entries(rows);
            self.entries = Some([self.kernels.pure(schema), self.kernels.pure(ty)]);
        }
        self
    }

    fn give_rows(&mut self, object: TypeId, rows: RowType, name: &str) {
        self.rows[object.index()] = Some(rows);
        self.typenames[object.index()] = Some(self.kernels.pure(Typename { rows, name: name.into() }));
    }

    /// Says whether the schema answers for itself: the fields `__schema` and `__type`. It
    /// does unless this says not, and an operation that selects one of them is then refused
    /// when it is planned. `__typename` is answered either way.
    ///
    /// What a schema says of itself can be far longer than the question: types refer to
    /// each other, and a query can follow them round. The fields of introspection cost a
    /// request no points, so what bounds such an answer is the request's bound on the bytes
    /// of its response.
    pub fn introspection(&mut self, answered: bool) -> &mut Self {
        self.introspection = answered;
        self
    }

    /// Gives `field`, a field of an object type, the pure kernel that resolves it.
    pub fn pure(&mut self, field: FieldId, kernel: impl PureKernel + 'static) -> &mut Self {
        let says = Says { reads: Some(kernel.row_type()), yields: kernel.child_type(), arguments: asked(|manifest| kernel.describe(manifest)) };
        if self.admit(field, says) {
            self.fields[field.index()] = Some(Entry { kernel: self.kernels.pure(kernel), effect: false, cost: 0 });
        }
        self
    }

    /// Gives `field`, a field of an object type, the effect kernel that resolves it.
    pub fn effect(&mut self, field: FieldId, kernel: impl EffectKernel + 'static) -> &mut Self {
        let says = Says { reads: kernel.parent(), yields: kernel.child(), arguments: asked(|manifest| kernel.describe(manifest)) };
        if self.admit(field, says) {
            self.fields[field.index()] = Some(Entry { kernel: self.kernels.effect(kernel), effect: true, cost: 0 });
        }
        self
    }

    /// Gives `field`, a field of an object type, a kernel of either kind: what a layer above
    /// has when it has lowered a resolver to one.
    pub fn kernel(&mut self, field: FieldId, kernel: Kernel) -> &mut Self {
        match kernel {
            Kernel::Pure(kernel) => self.pure(field, Lowered(kernel)),
            Kernel::Effect(kernel) => self.effect(field, Lowered(kernel)),
        }
    }

    /// Gives `field`, a field of the subscription type, the kernel that opens a
    /// subscription to it. It is run once when a subscription starts, as the kernel of that
    /// field in a plan of its own: with the object that subscriptions start at, the field's
    /// arguments and the request's context. It hands the source of the subscription's
    /// events to the [`Opening`](crate::Opening) that it finds in the context, and yields
    /// nothing else: null. If it fails the field instead, the subscription is refused with
    /// what it says.
    ///
    /// The field also has a kernel like any other ([`pure`](KernelMapBuilder::pure)), which
    /// resolves it for one event: it yields what it finds in the context as the
    /// [`Event`](crate::Event).
    pub fn source(&mut self, field: FieldId, kernel: Kernel) -> &mut Self {
        let (says, effect) = match &kernel {
            Kernel::Pure(pure) => (Says { reads: Some(pure.row_type()), yields: None, arguments: asked(|manifest| pure.describe(manifest)) }, false),
            Kernel::Effect(effect) => (Says { reads: effect.parent(), yields: None, arguments: asked(|manifest| effect.describe(manifest)) }, true),
        };
        let root = self.schema.root(OperationType::Subscription).map(|root| root.id());
        let of_root = self.own.get(field.index()).is_some_and(|own| *own) && Some(self.schema.field(field).parent().id()) == root;
        if !of_root {
            self.errors.push(Error::new("a source is given to something that is not a field of the schema's subscription type"));
            return self;
        }
        if self.sources[field.index()].is_some() {
            let message = format!("field `{}` is given a source twice", self.name(field));
            self.errors.push(Error::new(message));
            return self;
        }
        self.said.push((field, says));
        let kernel = self.kernels.add(kernel);
        self.sources[field.index()] = Some(Entry { kernel, effect, cost: 0 });
        self
    }

    /// Says that the kernel of `field` reads its arguments as an `A`, and how one is read
    /// from the arguments by name. Without this a kernel reads the [`ArgumentSet`] itself.
    /// A kernel that reads another type than its field is given is refused when the map is
    /// built.
    ///
    /// The arguments are read once for a request, or once for a plan where no request can
    /// change them. Where `read` refuses them, the field fails with what it says for every
    /// object of the request, and the kernel is not called.
    pub fn arguments<A: Any + Send + Sync>(&mut self, field: FieldId, read: fn(&ArgumentSet) -> Result<A, String>) -> &mut Self {
        if !self.own.get(field.index()).is_some_and(|own| *own) {
            self.errors.push(Error::new("the arguments are said of something that is not a field of an object type of the schema"));
            return self;
        }
        if self.readers.len() <= field.index() {
            self.readers.resize_with(field.index() + 1, || None);
        }
        if self.readers[field.index()].replace(Box::new(Reader(read))).is_some() {
            let message = format!("field `{}` is told twice what its arguments are read as", self.name(field));
            self.errors.push(Error::new(message));
        }
        self
    }

    /// Says what `field` costs, in the points of a request's budget, for every object it is
    /// resolved for. For a field whose kernel is an effect, given before this. A field that
    /// fails for its arguments is not paid for.
    pub fn cost(&mut self, field: FieldId, points: u32) -> &mut Self {
        match self.fields.get_mut(field.index()).and_then(Option::as_mut) {
            Some(entry) if entry.effect => entry.cost = points,
            Some(_) => {
                let message = format!("field `{}` is not resolved by an effect, and only an effect has a cost", self.name(field));
                self.errors.push(Error::new(message));
            }
            None if self.own.get(field.index()).is_some_and(|own| *own) => {
                let message = format!("a cost is given for field `{}`, which has no kernel yet", self.name(field));
                self.errors.push(Error::new(message));
            }
            // A field of an interface, or none of the schema's.
            None => {
                let named = self.schema.types().iter().flat_map(|ty| ty.fields()).find(|known| known.id() == field);
                let what = named.map_or("something that is not a field of the schema".to_owned(), |field| {
                    format!("field `{}.{}`, which is not a field of an object type of the schema's own", field.parent().name(), field.name())
                });
                self.errors.push(Error::new(format!("a cost is given for {what}: a field costs where a kernel resolves it")));
            }
        }
        self
    }

    /// Says what has to say yes before an object of `object`, an object type, is there, besides what
    /// was said before: `rule` is asked about each that a field returns, however it is reached, as
    /// itself, in a list, or as one of an interface or a union, about each event of a subscription
    /// that is one, and about the object that an operation starts at. Where it says no there is an
    /// error and no object, not even its `__typename`.
    ///
    /// A rule that asks about the request is also asked before any field that is declared as the
    /// type, so that nothing is looked up for a request that may see none of it. Where the same rule is
    /// given for every object type of an interface or a union, it is asked before the fields of that too.
    ///
    /// It is for object types only. One that is meant for an interface is said of each object type
    /// that implements it.
    pub fn type_rule(&mut self, object: TypeId, rule: RuleKernel) -> &mut Self {
        let is_object = object.index() < self.rows.len() && {
            let ty = self.schema.type_definition(object);
            ty.kind() == TypeKind::Object && !ty.is_built_in()
        };
        match is_object {
            true => self.type_rules[object.index()].push(rule),
            false => self.errors.push(Error::new("a rule is given for something that is not an object type of the schema")),
        }
        self
    }

    /// Says what has to say yes before `field`, a field of an object type, is read, besides what was
    /// said before. A rule that asks about the request is asked before anything is done for the
    /// field. One that asks about the object is asked about each object that the field is of, and its
    /// kernel is given those that are told yes, and charged for them alone.
    ///
    /// Rules are asked in the order they are given, those about the request first. For a field of the
    /// subscription type they are asked when a subscription to it is opened, which is refused if one
    /// says no, and again for each event.
    pub fn field_rule(&mut self, field: FieldId, rule: RuleKernel) -> &mut Self {
        if !self.own.get(field.index()).is_some_and(|own| *own) {
            self.errors.push(Error::new("a rule is given for something that is not a field of an object type of the schema"));
            return self;
        }
        if self.field_rules.len() <= field.index() {
            self.field_rules.resize_with(field.index() + 1, Vec::new);
        }
        self.field_rules[field.index()].push(rule);
        self
    }

    /// Says that nothing resolves `field`, a field of an object type, yet. It is in the schema,
    /// and fails for whoever selects it, with an error that says so; a subscription to it is
    /// refused. An object type whose every field is missing needs no rows, and a service needs no
    /// object for operations that start at one. This is for a schema that is there before all of
    /// its code is.
    pub fn missing(&mut self, field: FieldId) -> &mut Self {
        match self.own.get(field.index()) {
            Some(true) => self.missing.push(field),
            _ => self.errors.push(Error::new("something is said to be missing that is not a field of an object type of the schema")),
        }
        self
    }

    /// Gives every missing field a kernel that fails, and an object type that has no others rows
    /// that there are none of.
    /// Returns which fields are missing, by their numbers.
    fn fill(&mut self) -> Vec<bool> {
        let schema = self.schema.clone();
        let mut missing = std::mem::take(&mut self.missing);
        let mut is_missing = vec![false; self.own.len()];
        missing.retain(|field| !std::mem::replace(&mut is_missing[field.index()], true));
        for ty in resolved(&schema) {
            if self.rows[ty.id().index()].is_none() && ty.fields().iter().all(|field| is_missing[field.id().index()]) {
                self.rows_of(ty.id(), RowType::of::<Nobody>());
            }
        }
        for field in missing {
            if self.fields[field.index()].is_some() || self.sources[field.index()].is_some() {
                let message = format!("field `{}` is said to be missing, and is given a kernel", self.name(field));
                self.errors.push(Error::new(message));
                continue;
            }
            let parent = schema.field(field).parent().id();
            // A type with no rows, and with code for some of its fields, is told of by itself.
            let Some(rows) = self.rows[parent.index()] else { continue };
            let kernel = Missing { rows, name: self.name(field).into() };
            self.pure(field, kernel.clone());
            if schema.root(OperationType::Subscription).is_some_and(|root| root.id() == parent) {
                self.source(field, Kernel::Pure(Box::new(kernel)));
            }
        }
        is_missing
    }

    /// `Type.field`, for a message.
    fn name(&self, field: FieldId) -> String {
        let field = self.schema.field(field);
        format!("{}.{}", field.parent().name(), field.name())
    }

    /// Checks that `field` can be given a kernel that says this of itself, as far as that
    /// can be told before every type has its rows. Returns whether it can.
    fn admit(&mut self, field: FieldId, says: Says) -> bool {
        if !self.own.get(field.index()).is_some_and(|own| *own) {
            self.errors.push(Error::new("a kernel is given for something that is not a field of an object type of the schema"));
            return false;
        }
        if self.fields[field.index()].is_some() {
            let message = format!("field `{}` is given a kernel twice", self.name(field));
            self.errors.push(Error::new(message));
            return false;
        }
        self.said.push((field, says));
        true
    }

    /// Checks the map whole, and hands it out: every object type has its rows and every
    /// field of one its kernel, each kernel reads the rows of the type its field is of and
    /// the arguments as its field is given them, and one that says what rows it yields
    /// yields those of the type its field returns.
    pub fn build(mut self) -> Result<KernelMap, ErrorList> {
        let schema = self.schema.clone();
        let is_missing = self.fill();
        for ty in resolved(&schema) {
            if self.rows[ty.id().index()].is_none() {
                self.errors.push(Error::new(format!("type `{}` is given no rows", ty.name())));
            }
            for field in ty.fields() {
                if self.fields[field.id().index()].is_none() && !is_missing[field.id().index()] {
                    self.errors.push(Error::new(format!("field `{}.{}` is given no kernel", ty.name(), field.name())));
                }
            }
        }
        // A subscription is opened by the kernel that its field has for that.
        if let Some(root) = schema.root(OperationType::Subscription) {
            for field in root.fields() {
                if self.sources[field.id().index()].is_none() && !is_missing[field.id().index()] {
                    let message = format!("field `{}.{}` is given no source: a field of the subscription type has a kernel that opens it", root.name(), field.name());
                    self.errors.push(Error::new(message));
                }
            }
        }
        for (field, says) in std::mem::take(&mut self.said) {
            let definition = schema.field(field);
            let name = self.name(field);
            let parent = self.rows[definition.parent().id().index()];
            if let (Some(reads), Some(rows)) = (says.reads, parent) {
                if reads != rows {
                    let message = format!("the kernel of field `{name}` reads rows of type `{}`, and `{}` has rows of type `{}`", reads.name(), definition.parent().name(), rows.name());
                    self.errors.push(Error::new(message));
                }
            }
            if let Some(asked) = says.arguments {
                let given = self.readers.get(field.index()).and_then(Option::as_deref).map_or(Requirement::of::<ArgumentSet>("arguments of type"), Reads::reads);
                if !asked.same_type(&given) {
                    let message = format!("the kernel of field `{name}` reads its arguments as `{}`, and the field's arguments are read as `{}`", asked.type_name(), given.type_name());
                    self.errors.push(Error::new(message));
                }
            }
            let Some(yields) = says.yields else { continue };
            let returns = schema.type_definition(definition.ty().named());
            if !returns.is_composite() {
                let message = format!("the kernel of field `{name}` yields objects, and the field is of type `{}`, which has none", returns.name());
                self.errors.push(Error::new(message));
                continue;
            }
            if objects_of(returns).next().is_none() {
                let message = format!("the kernel of field `{name}` yields objects, and no object type is of type `{}`", returns.name());
                self.errors.push(Error::new(message));
            }
            for object in objects_of(returns) {
                match self.rows[object.id().index()] {
                    // No object is of a type that nothing has rows of yet, beside others in a union or an
                    // interface.
                    Some(rows) if is_nobody(rows) && object.id() != returns.id() => {}
                    Some(rows) if is_nobody(rows) => {
                        let message = format!("the kernel of field `{name}` yields rows of type `{}`, and every field of `{}` is missing", yields.name(), object.name());
                        self.errors.push(Error::new(message));
                    }
                    Some(rows) if rows != yields => {
                        let message = format!("the kernel of field `{name}` yields rows of type `{}`, and `{}` has rows of type `{}`", yields.name(), object.name(), rows.name());
                        self.errors.push(Error::new(message));
                    }
                    _ => {}
                }
            }
        }
        self.hold_rules();
        if !self.errors.is_empty() {
            return Err(ErrorList::new(self.errors));
        }
        // A rule about the request that stands before a type is asked before each field that returns
        // it, after the field's own. So is one that stands before every type that a field of an
        // interface or a union can return.
        for field in resolved(&schema).flat_map(|ty| ty.fields()) {
            let returns = schema.type_definition(field.ty().named());
            let mut objects = objects_of(returns).filter(|object| object.id() == returns.id() || !self.rows[object.id().index()].is_some_and(is_nobody));
            let Some(first) = objects.next() else { continue };
            let mut before = self.type_rules[first.id().index()].clone();
            before.retain(|rule| matches!(rule, RuleKernel::Request(_)));
            for object in objects {
                before.retain(|rule| self.type_rules[object.id().index()].iter().any(|other| rule.is(other)));
            }
            if !before.is_empty() {
                if self.field_rules.len() <= field.id().index() {
                    self.field_rules.resize_with(field.id().index() + 1, Vec::new);
                }
                self.field_rules[field.id().index()].extend(before);
            }
        }
        // The query type has its rows, or the map would not be built.
        let introspection = self.entries.filter(|_| self.introspection).map(|entries| (entries, Arc::new(Introspection::new(schema.clone()))));
        let mut enumerations = vec![None; schema.types().len()];
        for ty in schema.types().into_iter().filter(|ty| ty.kind() == TypeKind::Enum) {
            enumerations[ty.id().index()] = Some(Arc::new(Enumeration::new(ty.name(), ty.values().into_iter().map(|value| value.name()))));
        }
        Ok(KernelMap {
            schema,
            kernels: self.kernels,
            fields: self.fields.into(),
            readers: self.readers.into(),
            rows: self.rows.into(),
            typenames: self.typenames.into(),
            type_rules: self.type_rules.into_iter().map(|rules| (!rules.is_empty()).then(|| rules.into())).collect(),
            field_rules: self.field_rules.into(),
            sources: self.sources.into(),
            enumerations: enumerations.into(),
            introspection,
        })
    }
}

impl KernelMapBuilder {
    /// Checks that each rule asks about rows of the type that it stands before, or whose field it
    /// does.
    fn hold_rules(&mut self) {
        let schema = self.schema.clone();
        let mut wrong = |what: String, object: TypeId, rule: &RuleKernel| {
            let (Some(asked), Some(rows)) = (rule.row_type(), self.rows[object.index()]) else { return };
            if is_nobody(rows) {
                let name = schema.type_definition(object).name();
                self.errors.push(Error::new(format!("a rule of {what} asks about rows of type `{}`, and every field of `{name}` is missing", asked.name())));
            } else if asked != rows {
                let message = format!("a rule of {what} asks about rows of type `{}`, and `{}` has rows of type `{}`", asked.name(), schema.type_definition(object).name(), rows.name());
                self.errors.push(Error::new(message));
            }
        };
        for ty in resolved(&schema) {
            self.type_rules[ty.id().index()].iter().for_each(|rule| wrong(format!("type `{}`", ty.name()), ty.id(), rule));
            for field in ty.fields() {
                let rules = self.field_rules.get(field.id().index()).map_or(&[][..], Vec::as_slice);
                rules.iter().for_each(|rule| wrong(format!("field `{}.{}`", ty.name(), field.name()), ty.id(), rule));
            }
        }
    }
}

impl introspection::Install for KernelMapBuilder {
    fn install(&mut self, ty: &str, field: &str, kernel: impl PureKernel + 'static) {
        // Every schema has the types of introspection, with these fields.
        let Some(field) = self.schema.type_named(ty).and_then(|ty| ty.field(field)) else { return };
        let index = field.id().index();
        if self.fields.len() <= index {
            self.fields.resize(index + 1, None);
        }
        self.fields[index] = Some(Entry { kernel: self.kernels.pure(kernel), effect: false, cost: 0 });
    }
}

/// The object types that an object of type `ty` can be of: the type itself, or the possible
/// types of an interface or a union.
pub(crate) fn objects_of(ty: TypeDefinition<'_>) -> impl Iterator<Item = TypeDefinition<'_>> {
    let (itself, possible) = match ty.kind() {
        TypeKind::Object => (Some(ty), None),
        _ => (None, Some(ty.possible_types().iter())),
    };
    itself.into_iter().chain(possible.into_iter().flatten())
}

/// A kernel that is in a box already.
struct Lowered<K: ?Sized>(Box<K>);

impl PureKernel for Lowered<dyn PureKernel> {
    fn row_type(&self) -> RowType {
        self.0.row_type()
    }

    fn child_type(&self) -> Option<RowType> {
        self.0.child_type()
    }

    fn describe(&self, manifest: &mut Manifest) {
        self.0.describe(manifest);
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.0.resolve(row, cx, out)
    }
}

impl EffectKernel for Lowered<dyn EffectKernel> {
    fn parent(&self) -> Option<RowType> {
        self.0.parent()
    }

    fn child(&self) -> Option<RowType> {
        self.0.child()
    }

    fn describe(&self, manifest: &mut Manifest) {
        self.0.describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        self.0.start(frame, cx);
    }
}

/// The rows of an object type that has no code yet: there are none, but for the object that an
/// operation starts at.
pub(crate) struct Nobody;

pub(crate) fn is_nobody(rows: RowType) -> bool {
    rows == RowType::of::<Nobody>()
}

/// Fails a field that nothing resolves yet.
#[derive(Clone)]
struct Missing {
    rows: RowType,
    /// `Type.field`.
    name: Box<str>,
}

impl PureKernel for Missing {
    fn row_type(&self) -> RowType {
        self.rows
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.fail(Failure::from(format!("nothing resolves `{}` yet", self.name)).of_kind(ErrorKind::Mistake))
    }
}

/// Answers `__typename` for the objects of one type.
struct Typename {
    rows: RowType,
    name: Box<str>,
}

impl PureKernel for Typename {
    fn row_type(&self) -> RowType {
        self.rows
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        // A row is checked by the kernel that reads it. This one reads nothing of its row,
        // and would name a row of any type: one that came unnamed to a field of an abstract
        // type with this one object type, and is not a row of it.
        let rows = row.row_type();
        assert!(rows == self.rows, "row type mismatch: the row is `{}`, read as `{}`", rows.name(), self.rows.name());
        out.leaf(|sink| sink.str(&self.name))
    }
}

/// How the arguments of a field, made by name, become what its kernel reads.
pub(crate) trait Reads: Send + Sync {
    /// The type the kernel reads.
    fn reads(&self) -> Requirement;

    /// Gives a field of a plan its arguments as the kernel reads them: the ones that stand
    /// for every request, or how they are made for one.
    fn give<'p>(&self, field: FieldRef<'p>, recipe: ArgumentRecipe) -> FieldRef<'p>;
}

/// Reads an `A` from the arguments by name.
struct Reader<A>(fn(&ArgumentSet) -> Result<A, String>);

impl<A: Any + Send + Sync> Reads for Reader<A> {
    fn reads(&self) -> Requirement {
        Requirement::of::<A>("arguments of type")
    }

    fn give<'p>(&self, field: FieldRef<'p>, recipe: ArgumentRecipe) -> FieldRef<'p> {
        let read = self.0;
        // Arguments that are the same for every request are read once, here. If they are
        // refused, they are refused for every request, which a recipe says when it is asked.
        match recipe.constant().map(|set| read(&set)) {
            Some(Ok(arguments)) => field.args(arguments),
            _ => field.args_from(Read { recipe, read }),
        }
    }
}

/// The recipe for arguments that a kernel reads as an `A`: made by name, then read.
struct Read<A> {
    recipe: ArgumentRecipe,
    read: fn(&ArgumentSet) -> Result<A, String>,
}

impl<A: Any + Send + Sync> Recipe for Read<A> {
    type Args = A;

    fn describe(&self, manifest: &mut Manifest) {
        self.recipe.describe(manifest);
    }

    fn make(&self, context: &Context) -> Result<A, Failure> {
        (self.read)(&self.recipe.make(context)?).map_err(Failure::from)
    }
}
