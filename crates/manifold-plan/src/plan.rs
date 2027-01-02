//! Planning: an operation and the code of its schema, made into a plan that the engine
//! runs.
//!
//! A plan has a position for every place in the response where objects of one object type
//! appear under one merged selection. The planner does when a plan is made what the
//! specification's `CollectFields` does while a request runs: for an object type and the
//! selection sets that apply to its objects, it works out which fields are selected, in
//! which order, with the fragments that apply to the type gone into. What it cannot know
//! then, the values that `@skip` and `@include` are given in variables, it leaves as
//! conditions for a request to settle.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use manifold_engine::{Context, Error as ExecutionError, FieldId as PlanField, Place, Plan, PlanBuilder, Pos, Request, Response, Row, Ty, When, execute, execute_serial};
use manifold_schema::{FieldDefinition, InputValueDefinition, InputValueId, MetaField, OperationType, Schema, TypeId, TypeKind, TypeRef, Value};
use manifold_syntax::{Location, Span};

use crate::arguments::{ArgumentRecipe, ArgumentSet, Source};
use crate::error::{Budget, Error, locate, locate_places};
use crate::kernels::{KernelMap, is_nobody, object_id, objects_of};
use crate::operation::{Condition, FieldRecord, Input, Operation, OperationSet, SelectionRecord, VariableDefinition};
use crate::subscription::{Event, EventSource, Opening};
use crate::variables::VariableSet;

/// One thing that a condition asks of a request: that a variable is true, or that it is
/// false.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Literal {
    /// The variable, by its number among those the operation defines.
    variable: u32,
    /// What it has to be.
    holds: bool,
}

/// What the engine is to do for one operation, with what a request needs to run it: the
/// variables the operation defines, and what each of the plan's conditions asks of them.
///
/// An observer of a request ([`Request::observer`]) is told of the operation by what it is and
/// its name, `query Books`, or `query` if it has none, and of the effect of a field by its
/// type and name in the schema, `Book.reviews`.
///
/// It is made once for an operation ([`KernelMap::plan`]) and serves every request that
/// runs the operation: it holds nothing of a request. It does not need the document it was
/// made from, which can be let go.
///
/// A request brings its variables ([`VariableSet`]), made for [`variables`], and an object
/// to start at: one of the type the operation starts at, as the kernel map has its rows.
///
/// [`variables`]: OperationPlan::variables
pub struct OperationPlan {
    plan: Plan,
    root: Pos,
    /// For a subscription: the plan that opens it, which has its root field alone, with the
    /// kernel that makes the source of its events; where that plan starts; and where the
    /// field is written, which is where an error of opening is.
    open: Option<(Plan, Pos, (Span, Location))>,
    operation: OperationType,
    variables: Box<[VariableDefinition]>,
    /// The plan's condition number `n` holds for a request if everything in entry `n` does.
    conditions: Box<[Box<[Literal]>]>,
    /// How much work it took to make.
    work: usize,
}

impl OperationPlan {
    /// The variables the operation defines: what a request's [`VariableSet`] is made for.
    pub fn variables(&self) -> &[VariableDefinition] {
        &self.variables
    }

    pub fn operation_type(&self) -> OperationType {
        self.operation
    }

    /// The plan, as the engine has it.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The position the operation starts at.
    pub fn root(&self) -> Pos {
        self.root
    }

    /// How much work planning took, in the units of [`Budget::work`]: a measure of how large
    /// the plan is, for what keeps plans and has room for only so much. A unit leaves about
    /// a kilobyte in a plan, as an upper estimate: a field of a position, or that much of
    /// the values of arguments.
    pub fn work(&self) -> usize {
        self.work
    }

    /// About how many bytes the plan takes, by that estimate.
    pub fn weight(&self) -> usize {
        self.work.saturating_mul(BYTES_OF_WORK)
    }

    /// Runs the operation for one request: against `root`, an object of the type the
    /// operation starts at, with `variables` and with what `request` says of the context,
    /// the budget and the rest. A query is executed as the engine executes
    /// ([`execute`](manifold_engine::execute)), a mutation one field of the root after
    /// another ([`execute_serial`](manifold_engine::execute_serial)).
    ///
    /// `kernels` is the map the plan was made from, and `variables` a set made for
    /// [`variables`](OperationPlan::variables). The variables are put into the request's
    /// context, where the plan's fields find them. What `request` says of conditions is
    /// replaced by what the variables say: `@skip` and `@include` go by whether the variable
    /// they are given is true, and one that is null is not, as the specification has it. (A
    /// variable of type `Boolean` with a default can be given for them, and a request may
    /// still say that it is null.)
    ///
    /// # Panics
    ///
    /// If `root` is not a row of the type that the kernel map has for the type the
    /// operation starts at, or `kernels` is not the map the plan was made from. The future
    /// panics, when it is first polled: nothing is looked at before.
    pub fn execute<'a>(&'a self, kernels: &'a KernelMap, root: impl Into<Row<'a>>, variables: VariableSet, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        let conditions = self.conditions(&variables);
        let context = request.context.clone().with(variables);
        self.run(&self.plan, self.root, kernels, root.into(), context, conditions, request)
    }

    /// Runs a subscription for one event of its source: [`execute`](Self::execute), with
    /// `event` in the context, where the kernel of the subscription's field finds it and
    /// makes the field's value of it. Each event is a run of its own: what one loaded or
    /// kept is gone before the next, and the request's budget is for each.
    pub fn execute_event<'a>(
        &'a self,
        kernels: &'a KernelMap,
        root: impl Into<Row<'a>>,
        variables: VariableSet,
        event: Event,
        request: Request<'a>,
    ) -> impl Future<Output = Response> + Send + 'a {
        let conditions = self.conditions(&variables);
        let context = request.context.clone().with(variables).with(event);
        self.run(&self.plan, self.root, kernels, root.into(), context, conditions, request)
    }

    /// Opens a subscription: runs the kernel that its root field has for that
    /// ([`KernelMapBuilder::source`](crate::KernelMapBuilder::source)), with the field's
    /// arguments and the request's context, and returns the source of events that the
    /// kernel handed over. If the kernel failed, or the field's arguments could not be made,
    /// the errors are returned instead: the subscription does not start.
    ///
    /// What the request's budget says of errors and bytes is for the answers to events. An
    /// opening has no answer, and is not held to it.
    ///
    /// # Panics
    ///
    /// If the operation is not a subscription, and as [`execute`](Self::execute) does.
    pub fn open<'a>(
        &'a self,
        kernels: &'a KernelMap,
        root: impl Into<Row<'a>>,
        variables: VariableSet,
        request: Request<'a>,
    ) -> impl Future<Output = Result<Box<dyn EventSource>, Vec<ExecutionError>>> + Send + 'a {
        let (plan, at, _) = self.open.as_ref().expect("only a subscription is opened");
        let opening = Opening::default();
        let context = request.context.clone().with(variables).with(opening.clone());
        // Every error is listed here: one that is not would be taken for none.
        let budget = manifold_engine::Budget { bytes: usize::MAX, errors: usize::MAX, ..request.budget };
        let running = self.run(plan, *at, kernels, root.into(), context, 0, request.budget(budget));
        async move {
            let response = running.await;
            match opening.take() {
                Some(source) if response.errors.is_empty() => Ok(source),
                // A kernel that neither failed nor handed over a source made a mistake.
                _ if response.errors.is_empty() => Err(vec![ExecutionError {
                    message: "the kernel that opens the subscription handed over no source".to_owned(),
                    path: Vec::new(),
                    kind: manifold_engine::ErrorKind::Mistake,
                    source: None,
                    place: None,
                }]),
                _ => Err(response.errors),
            }
        }
    }

    /// Checks that a request with this context brings every context value that an event is
    /// run with: what [`execute_event`](Self::execute_event) checks with each, for a caller
    /// that has to know before there is one.
    ///
    /// # Panics
    ///
    /// If it lacks one, as running the first event would.
    pub(crate) fn check_event(&self, variables: &VariableSet, context: &Context) {
        // What is asked is which types are there, so any event stands for the one to come.
        let context = context.clone().with(variables.clone()).with(Event::new(()));
        if let Some(lacking) = self.plan.lacking(&context) {
            panic!("{lacking}");
        }
    }

    /// Where the root field of a subscription is written: where an error of opening it is.
    pub(crate) fn opens_at(&self) -> Option<(Span, Location)> {
        self.open.as_ref().map(|(_, _, at)| *at)
    }

    /// Runs `plan` from `at` with a context of its own, and what `request` says of the rest.
    #[allow(clippy::too_many_arguments)]
    async fn run<'a>(&'a self, plan: &'a Plan, at: Pos, kernels: &'a KernelMap, root: Row<'a>, context: Context, conditions: u64, request: Request<'a>) -> Response {
        let mut inner = Request::new(&context).budget(request.budget);
        inner.conditions = conditions;
        if let Some(stop) = request.stop {
            inner = inner.stop(stop);
        }
        if let Some(observer) = request.observer {
            inner = inner.observer(observer);
        }
        if request.patient {
            inner = inner.patient();
        }
        match self.operation {
            OperationType::Mutation => execute_serial(kernels.kernels(), plan, at, root, inner).await,
            _ => execute(kernels.kernels(), plan, at, root, inner).await,
        }
    }

    /// Which of the plan's conditions hold for a request with these variables, as the bits
    /// the engine takes.
    fn conditions(&self, variables: &VariableSet) -> u64 {
        // What `@skip` and `@include` ask is whether a variable is true. One that is null,
        // or has no value, is not.
        let is_true = |literal: &Literal| variables.get(self.variables[literal.variable as usize].name()).and_then(Value::as_bool) == Some(true);
        let holds = |literals: &[Literal]| literals.iter().all(|literal| is_true(literal) == literal.holds);
        (0..self.conditions.len()).filter(|bit| holds(&self.conditions[*bit])).fold(0, |bits, bit| bits | 1 << bit)
    }
}

/// The engine's plan, and under it what each condition asks: `c0: $wide & !$brief`.
impl fmt::Display for OperationPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.plan.fmt(f)?;
        for (bit, literals) in self.conditions.iter().enumerate() {
            write!(f, "c{bit}:")?;
            for (number, literal) in literals.iter().enumerate() {
                let (and, not) = (if number > 0 { " &" } else { "" }, if literal.holds { "" } else { "!" });
                write!(f, "{and} {not}${}", self.variables[literal.variable as usize].name())?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

impl fmt::Debug for OperationPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationPlan").field("operation", &self.operation).field("positions", &self.plan.positions()).field("conditions", &self.conditions.len()).finish_non_exhaustive()
    }
}

impl KernelMap {
    /// Makes the plan of `operation`, which was bound to this map's schema.
    ///
    /// A plan has a position for each object type that can appear at each place in the
    /// response: a field of an interface or a union has one for every object type that the
    /// type can be, each with the fields that are selected for that type. Selections that
    /// apply together are merged, and the same selections for the same type are one
    /// position wherever they come up.
    ///
    /// A document can be small and its plan large, by spreading fragments in many places
    /// and by selecting through types that many object types can be. `budget.work` bounds
    /// the work of making it: a unit for every selection looked at, each again for every
    /// position it is selected in, and for every position made or found again, with more
    /// for what grows with the document in other ways (long lists of selection sets under
    /// one field, long combinations of `@skip` and `@include`, long values of arguments).
    ///
    /// The error is of the operation, for this version of the planner or for the engine:
    ///
    /// - `__schema` or `__type` is selected, and the map was told that its schema does not
    ///   answer for itself;
    /// - `@skip` and `@include` are given variables in more than 63 combinations;
    /// - objects and lists nest deeper in the response than [`Plan::MAX_DEPTH`], a type has
    ///   more than 7 list wrappers, or one object has more than 65535 fields;
    /// - the budget is spent.
    ///
    /// # Panics
    ///
    /// If a kernel asks for something of a plan that this planner does not give: arguments
    /// of another type than [`ArgumentSet`], or an artifact.
    pub fn plan(&self, operation: Operation<'_>, budget: Budget) -> Result<OperationPlan, Error> {
        let mut planner = Planner {
            map: self,
            schema: self.schema(),
            set: operation.set,
            variables: operation.variables().iter().enumerate().map(|(number, variable)| (variable.name(), number as u32)).collect(),
            builder: PlanBuilder::new(),
            work: budget.work,
            bytes: 0,
            conjunctions: vec![Rc::default()],
            known: HashMap::from([(Rc::default(), 0)]),
            bits: vec![None],
            conditions: Vec::new(),
            positions: HashMap::new(),
            constants: HashMap::new(),
            mixed: HashMap::new(),
            defaults: HashMap::new(),
            names: HashMap::new(),
            enumerations: HashMap::new(),
            root_field: None,
            subscribes: operation.operation_type() == OperationType::Subscription,
            written: Vec::new(),
        };
        // A plan keeps the defaults of its operation's variables.
        let defaults: usize = operation.variables().iter().filter_map(|variable| variable.default_value()).map(bytes_made).sum();
        let planned = planner.weigh(defaults, operation.span()).and_then(|()| planner.position(operation.root_type(), vec![(operation.selection_set().id(), 0)], 0, operation.span()));
        // A subscription has a second plan, which opens it.
        let planned = planned.and_then(|(root, _)| Ok((root, if planner.subscribes { Some(planner.open(operation)?) } else { None })));
        let (root, open) = planned.map_err(|mut error| {
            locate(std::slice::from_mut(&mut error), operation.set.source());
            error
        })?;
        let Planner { mut builder, conjunctions, conditions, work, mut written, .. } = planner;
        // An error at a field says where the field is written, which is found now, while the
        // text is there: one walk through it for every field.
        locate_places(written.iter_mut().map(|(.., place)| place).collect(), operation.set.source());
        for (field, when, (_, location)) in written {
            builder.place(field, when, Place { line: location.line, column: location.column });
        }
        builder.name(called(operation));
        Ok(OperationPlan {
            work: budget.work - work,
            plan: builder.build(),
            root,
            open,
            operation: operation.operation_type(),
            variables: operation.variables().into(),
            conditions: conditions.iter().map(|conjunction| conjunctions[*conjunction as usize].iter().copied().collect()).collect(),
        })
    }
}

/// What an observer is told that an operation is called: what it is, and its name if it has
/// one.
fn called(operation: Operation<'_>) -> String {
    let kind = operation.operation_type();
    operation.name().map_or_else(|| kind.to_string(), |name| format!("{kind} {name}"))
}

/// The selections of one field of a position: every selection of it that applies, in the
/// order they are met, each with the condition it is selected under.
struct Group<'a> {
    key: &'a str,
    nodes: Vec<(&'a FieldRecord, u32)>,
}

/// What a position is for: an object type, and the selection sets that apply to its
/// objects, each with the combination it applies under.
type Selected = (TypeId, Box<[(u32, u32)]>);

struct Planner<'a> {
    map: &'a KernelMap,
    schema: &'a Schema,
    set: &'a OperationSet,
    /// The number of each variable among those the operation defines, by its name.
    variables: HashMap<&'a str, u32>,
    builder: PlanBuilder,
    /// How much of the budget's work is left.
    work: usize,
    /// The bytes of values the plan keeps that are not yet counted in work: less than a
    /// unit's worth.
    bytes: usize,
    /// Every combination of `@skip` and `@include` that was met, each once, as what it asks
    /// of the variables, in order. Number 0 asks nothing, and always holds.
    conjunctions: Vec<Rc<[Literal]>>,
    known: HashMap<Rc<[Literal]>, u32>,
    /// The number the engine knows a combination by, if a field is selected under it.
    bits: Vec<Option<u32>>,
    /// The combination that each of the engine's numbers stands for.
    conditions: Vec<u32>,
    /// The position made for each thing a position is for, and how many levels of objects
    /// and lists there are from one of its objects down.
    positions: HashMap<Selected, (Pos, usize)>,
    /// What was made of each constant that the operation writes for an argument, by the
    /// argument's number in the operation's table: made once, in however many positions its
    /// selection comes up.
    constants: HashMap<usize, Option<Arc<Value>>>,
    /// Likewise each value that is written with variables in it, as it is written.
    mixed: HashMap<usize, Arc<Input>>,
    /// What was made of the default of each argument of the schema.
    defaults: HashMap<InputValueId, Option<Arc<Value>>>,
    /// The names of the arguments of each field of the schema that was planned, which every
    /// selection of the field shares.
    names: HashMap<manifold_schema::FieldId, Arc<[Box<str>]>>,
    /// The type the plan has for each enum that a field of it is of.
    enumerations: HashMap<TypeId, Ty>,
    /// The field that the operation selects at its root, if it is a subscription: its key
    /// and the first of its selections, for the plan that opens the subscription.
    root_field: Option<(&'a str, &'a FieldRecord)>,
    subscribes: bool,
    /// Where each field of the plan is written: every selection of it that can be the first
    /// that a request includes, in the order they were met when the fields of its position
    /// were collected, each with the condition it is under. Its line and column are found
    /// for all of them together, when the plan is made.
    written: Vec<(PlanField, When, (Span, Location))>,
}

/// About how many bytes a unit of work leaves in a plan: what a field of a position takes,
/// which is most of what work is counted in. What keeps plans weighs them by it
/// ([`OperationPlan::work`]), and what is made for a plan and is not a field is counted in
/// work by it: the values of arguments.
const BYTES_OF_WORK: usize = 1024;

/// About how many bytes a value takes that is kept as it is written.
fn bytes_written(value: &Input) -> usize {
    48 + match value {
        Input::Variable(text) | Input::Int(text) | Input::Float(text) | Input::String(text) | Input::Enum(text) => text.len(),
        Input::List(items) => items.iter().map(bytes_written).sum(),
        Input::Object(fields) => fields.iter().map(|(name, value)| name.len() + bytes_written(value)).sum(),
        Input::Null | Input::Boolean(_) => 0,
    }
}

/// About how many bytes a value takes that was made.
fn bytes_made(value: &Value) -> usize {
    48 + match value {
        Value::Int(text) | Value::Float(text) | Value::String(text) | Value::Enum(text) => text.len(),
        Value::List(items) => items.iter().map(bytes_made).sum(),
        Value::Object(fields) => fields.iter().map(|(name, value)| name.len() + bytes_made(value)).sum(),
        Value::Null | Value::Boolean(_) => 0,
    }
}

impl<'a> Planner<'a> {
    /// Takes `work` units from the budget, for work that is about to be done.
    fn charge(&mut self, work: usize, at: Span) -> Result<(), Error> {
        match self.work.checked_sub(work) {
            Some(left) => {
                self.work = left;
                Ok(())
            }
            None => Err(Error::new("the operation asks for more work to plan than its budget allows").at(at)),
        }
    }

    /// Counts in work `bytes` of values that the plan keeps: a unit for each
    /// [`BYTES_OF_WORK`] of them, with what is left over carried to the next.
    fn weigh(&mut self, bytes: usize, at: Span) -> Result<(), Error> {
        self.bytes = self.bytes.saturating_add(bytes);
        let units = self.bytes / BYTES_OF_WORK;
        self.bytes %= BYTES_OF_WORK;
        self.charge(units, at)
    }

    /// The number of the combination that asks `literals`. `None` if it asks a variable to
    /// be both true and false, which never holds.
    fn conjunction(&mut self, mut literals: Vec<Literal>) -> Option<u32> {
        literals.sort_unstable();
        literals.dedup();
        // The two things that can be asked of one variable are side by side.
        if literals.windows(2).any(|pair| pair[0].variable == pair[1].variable) {
            return None;
        }
        if let Some(known) = self.known.get(&literals[..]) {
            return Some(*known);
        }
        let number = self.conjunctions.len() as u32;
        let literals: Rc<[Literal]> = literals.into();
        self.conjunctions.push(literals.clone());
        self.known.insert(literals, number);
        self.bits.push(None);
        Some(number)
    }

    /// Combination `under` with what a selection's own `@skip` and `@include` ask. `None`
    /// if the selection is never included.
    fn and(&mut self, under: u32, skip: Option<&Condition>, include: Option<&Condition>, at: Span) -> Result<Option<u32>, Error> {
        let mut literals = Vec::new();
        for (condition, holds) in [(skip, false), (include, true)] {
            match condition {
                None => {}
                Some(Condition::Constant(value)) if *value == holds => {}
                Some(Condition::Constant(_)) => return Ok(None),
                Some(Condition::Variable(name)) => {
                    let variable = self.variables.get(&**name).copied();
                    let variable = variable.ok_or_else(|| Error::new(format!("variable `${name}` is not defined by the operation")).at(at))?;
                    literals.push(Literal { variable, holds });
                }
            }
        }
        if literals.is_empty() {
            return Ok(Some(under));
        }
        // A combination is written out whole, so a long one is that much work.
        self.charge(self.conjunctions[under as usize].len(), at)?;
        literals.extend_from_slice(&self.conjunctions[under as usize]);
        Ok(self.conjunction(literals))
    }

    /// Whether combination `weak` holds whenever `strong` does: whether it asks nothing
    /// that `strong` does not.
    fn implies(&self, strong: u32, weak: u32) -> bool {
        let strong = &self.conjunctions[strong as usize];
        self.conjunctions[weak as usize].iter().all(|literal| strong.binary_search(literal).is_ok())
    }

    /// The engine's condition for a combination.
    fn when(&mut self, conjunction: u32, at: Span) -> Result<When, Error> {
        if conjunction == 0 {
            return Ok(When::ALWAYS);
        }
        if let Some(bit) = self.bits[conjunction as usize] {
            return Ok(When::bit(bit));
        }
        let bit = self.conditions.len() as u32;
        if bit >= 63 {
            return Err(Error::new("the operation gives variables to `@skip` and `@include` in more than 63 combinations, which is as many as a plan has room for").at(at));
        }
        self.conditions.push(conjunction);
        self.bits[conjunction as usize] = Some(bit);
        Ok(When::bit(bit))
    }

    /// Takes out of the conditions of `sets` what all of them ask. The objects these sets
    /// are for are there only if one of the sets applies, and then that much holds.
    fn strip(&mut self, sets: &mut [(u32, u32)], at: Span) -> Result<(), Error> {
        // Nothing is asked by all if one asks nothing, which is the usual case.
        if sets.iter().any(|&(_, conjunction)| conjunction == 0) {
            return Ok(());
        }
        let Some(&(_, first)) = sets.first() else { return Ok(()) };
        // Every combination is read through, and written again without what is shared.
        let asked: usize = sets.iter().map(|&(_, conjunction)| self.conjunctions[conjunction as usize].len()).sum();
        self.charge(asked, at)?;
        let mut common = self.conjunctions[first as usize].to_vec();
        for &(_, conjunction) in sets.iter() {
            let asks = &self.conjunctions[conjunction as usize];
            common.retain(|literal| asks.binary_search(literal).is_ok());
        }
        if common.is_empty() {
            return Ok(());
        }
        for (_, conjunction) in sets.iter_mut() {
            let rest = self.conjunctions[*conjunction as usize].iter().filter(|literal| common.binary_search(literal).is_err()).copied().collect();
            // What is left of a combination that can hold can hold.
            *conjunction = self.conjunction(rest).unwrap_or(0);
        }
        Ok(())
    }

    fn fits(&self, levels: usize, at: Span) -> Result<(), Error> {
        if levels > Plan::MAX_DEPTH {
            return Err(Error::new(format!("objects and lists nest deeper in the response than {} levels", Plan::MAX_DEPTH)).at(at));
        }
        Ok(())
    }

    /// The position for objects of type `object` under `sets`: selection sets that apply to
    /// them, each with the combination it applies under. The objects lie `depth` levels of
    /// objects and lists below the root. Also returns how many levels there are from one
    /// of the objects down, the object included.
    fn position(&mut self, object: TypeId, sets: Vec<(u32, u32)>, depth: usize, at: Span) -> Result<(Pos, usize), Error> {
        // A position is work, made or found again: a field of a type that many object types
        // can be asks for many, with nothing selected as well. What it is for is as long as
        // it is to look up.
        self.charge(1 + sets.len(), at)?;
        let key = (object, sets.into_boxed_slice());
        if let Some(&(pos, levels)) = self.positions.get(&key) {
            self.fits(depth + levels, at)?;
            return Ok((pos, levels));
        }
        // An object is a level, whatever is selected of it.
        self.fits(depth + 1, at)?;
        let set = self.set;

        // What is selected: the fields, each with every selection of it, and where each
        // selection stands among the others.
        let mut groups: Vec<Group<'a>> = Vec::new();
        let mut by_key: HashMap<&'a str, usize> = HashMap::new();
        let mut occurrences: Vec<(usize, u32, Span)> = Vec::new();
        // The combinations each fragment's selection set was gone into under.
        let mut visited: HashMap<u32, Vec<u32>> = HashMap::new();
        // An explicit stack: fragments spread fragments as deep as a document likes.
        let mut open = Vec::new();
        for &(top, under) in key.1.iter() {
            open.push((set.sets[top as usize].selections.range(), under));
            while let Some((rest, under)) = open.last_mut() {
                let under = *under;
                let Some(index) = rest.next() else {
                    open.pop();
                    continue;
                };
                self.charge(1, at)?;
                match &set.selections[index] {
                    SelectionRecord::Field(field) => {
                        let Some(under) = self.and(under, field.skip.as_ref(), field.include.as_ref(), field.span)? else { continue };
                        let group = *by_key.entry(&field.key).or_insert_with(|| {
                            groups.push(Group { key: &field.key, nodes: Vec::new() });
                            groups.len() - 1
                        });
                        groups[group].nodes.push((field, under));
                        occurrences.push((group, under, field.span));
                    }
                    SelectionRecord::Fragment(fragment) => {
                        let Some(under) = self.and(under, fragment.skip.as_ref(), fragment.include.as_ref(), fragment.span)? else { continue };
                        if fragment.on != object && !self.schema.type_definition(fragment.on).is_possible(object) {
                            continue;
                        }
                        // Gone into before under a combination that holds whenever this
                        // one does, its fields are there already, and ahead of here.
                        let before = visited.entry(fragment.set).or_default();
                        self.charge(before.len(), fragment.span)?;
                        if before.iter().any(|earlier| self.implies(under, *earlier)) {
                            continue;
                        }
                        before.push(under);
                        open.push((set.sets[fragment.set as usize].selections.range(), under));
                    }
                }
            }
        }
        if groups.len() > usize::from(u16::MAX) {
            return Err(Error::new(format!("an object of the response has {} fields, and a plan has room for {}", groups.len(), u16::MAX)).at(at));
        }

        let name = self.schema.type_definition(object).name();
        let rows = self.map.rows(object).ok_or_else(|| Error::new(format!("type `{name}` has no rows in the kernel map")).at(at))?;
        let pos = self.builder.position(object_id(object), rows);
        if let Some(rules) = self.map.rules_of_type(object) {
            self.builder.rules(pos, rules.clone());
        }
        let mut levels = 1;
        // The field each group was made, with the combinations it is emitted under so far.
        let mut made: Vec<Option<(PlanField, Vec<u32>)>> = groups.iter().map(|_| None).collect();
        for (group, under, span) in occurrences {
            match &mut made[group] {
                Some((field, emitted)) => {
                    // Where an earlier selection of the field is included whenever this one
                    // is, this one is never where the field is emitted. There are no more
                    // earlier ones to look through than a plan has conditions.
                    if emitted.iter().any(|earlier| self.implies(under, *earlier)) {
                        continue;
                    }
                    emitted.push(under);
                    let when = self.when(under, span)?;
                    self.builder.also(*field, when);
                    self.written.push((*field, when, (span, Location { line: 1, column: 1 })));
                }
                none => {
                    let (field, below) = self.field(pos, object, &groups[group], under, depth)?;
                    levels = levels.max(below);
                    *none = Some((field, vec![under]));
                }
            }
        }
        self.positions.insert(key, (pos, levels));
        Ok((pos, levels))
    }

    /// Adds to position `pos`, of objects of type `object` that lie `depth` levels down,
    /// the field that `group` selects, first under combination `under`. Also returns how
    /// many levels of objects and lists there are from one of those objects down through
    /// this field.
    fn field(&mut self, pos: Pos, object: TypeId, group: &Group<'a>, under: u32, depth: usize) -> Result<(PlanField, usize), Error> {
        let schema = self.schema;
        let first = group.nodes[0].0;
        let at = first.span;
        let written = schema.field(first.definition);
        let parent = schema.type_definition(object);
        // The field as the object's own type has it: that is whose kernel runs, and whose
        // arguments and defaults count.
        let (definition, kernel, cost) = if written.is_meta() {
            let is = |meta: MetaField| written.id() == schema.meta_field(meta).id();
            let kernel = match (is(MetaField::Typename), self.map.entries()) {
                (true, _) => self.map.typename(object).ok_or_else(|| Error::new(format!("type `{}` has no rows in the kernel map", parent.name())).at(at))?,
                (false, Some([schema, ty])) => match is(MetaField::Schema) {
                    true => schema,
                    false => ty,
                },
                (false, None) => return Err(Error::new(format!("field `{}` is not answered: this schema does not answer for itself", written.name())).at(at)),
            };
            (written, kernel, 0)
        } else {
            let own = parent.field(written.name()).ok_or_else(|| Error::new(format!("type `{}` has no field `{}`", parent.name(), written.name())).at(at))?;
            let entry = self.map.field(own.id()).ok_or_else(|| Error::new(format!("field `{}.{}` has no kernel", parent.name(), own.name())).at(at))?;
            (own, entry.kernel, entry.cost)
        };
        let ty = definition.ty();
        let declared = self.declared(ty, definition, at)?;
        let recipe = self.arguments(definition, first)?;

        let lists = usize::from(ty.depth());
        let mut below = 1 + lists;
        self.fits(depth + below, at)?;
        let returns = schema.type_definition(ty.named());
        let mut children = Vec::new();
        if returns.is_composite() {
            // What is selected of the field's objects: what each selection of the field
            // selects, under the combination that selection is under.
            let mut sets: Vec<(u32, u32)> = Vec::new();
            // The combinations each set is there under already: one that holds whenever
            // another does adds nothing.
            let mut there: HashMap<u32, Vec<u32>> = HashMap::new();
            for &(node, under) in &group.nodes {
                let Some(inner) = node.set else { continue };
                let before = there.entry(inner).or_default();
                self.charge(before.len(), node.span)?;
                if !before.iter().any(|earlier| self.implies(under, *earlier)) {
                    before.push(under);
                    sets.push((inner, under));
                }
            }
            self.strip(&mut sets, at)?;
            for object in objects_of(returns) {
                // No object is of a type that has no code yet, beside others in a union or an
                // interface: what the kernel says of its rows is said of those others.
                if object.id() != returns.id() && self.map.rows(object.id()).is_some_and(is_nobody) {
                    continue;
                }
                let (child, levels) = self.position(object.id(), sets.clone(), depth + 1 + lists, at)?;
                children.push(child);
                below = below.max(1 + lists + levels);
            }
        }

        // The one field at the root of a subscription is also what opens it.
        if depth == 0 && self.subscribes {
            self.root_field = Some((group.key, first));
        }
        let when = self.when(under, at)?;
        let mut field = self.builder.field(self.map.kernels(), pos, group.key, declared, kernel);
        for child in children {
            field = field.child(child);
        }
        if kernel.is_effect() {
            field = field.name(format!("{}.{}", parent.name(), definition.name()));
        }
        if cost != 0 {
            field = field.cost(cost);
        }
        field = match (self.map.reader(definition.id()), recipe.constant()) {
            // A kernel that reads its arguments as a type of its own is given that.
            (Some(reader), _) => reader.give(field, recipe),
            (None, Some(arguments)) => field.args(arguments),
            (None, None) => field.args_from(recipe),
        };
        // A field of introspection lends its objects from the rows the map keeps for them.
        if let Some(rows) = self.map.introspection().filter(|_| written.is_meta() || parent.is_built_in()) {
            field = field.artifact(rows.clone());
        }
        // What the map has for introspection, and for a type that answers its name, has none.
        field = field.rules(self.map.rules_of_field(definition.id()).iter().cloned());
        if under != 0 {
            field = field.when(when);
        }
        let field = field.id();
        self.written.push((field, when, (at, Location { line: 1, column: 1 })));
        Ok((field, below))
    }

    /// The plan that opens a subscription: the field that it selects at its root, alone, as
    /// a field of nothing in particular that the kernel of its source resolves, with the
    /// field's arguments. With it, where it starts and where the field is written.
    fn open(&mut self, operation: Operation<'_>) -> Result<(Plan, Pos, (Span, Location)), Error> {
        let (schema, object) = (self.schema, operation.root_type());
        let parent = schema.type_definition(object);
        // Binding holds a subscription to one field at its root, which is none of
        // introspection.
        let Some((key, first)) = self.root_field else {
            return Err(Error::new("a subscription selects one field at its root"));
        };
        let at = first.span;
        let written = schema.field(first.definition);
        let own = parent.field(written.name()).ok_or_else(|| Error::new(format!("type `{}` has no field `{}`", parent.name(), written.name())).at(at))?;
        let no_source = || Error::new(format!("field `{}.{}` has no source: nothing opens a subscription to it", parent.name(), own.name())).at(at);
        let source = self.map.source(own.id()).ok_or_else(no_source)?;
        let rows = self.map.rows(object).ok_or_else(|| Error::new(format!("type `{}` has no rows in the kernel map", parent.name())).at(at))?;
        let recipe = self.arguments(own, first)?;
        let mut builder = PlanBuilder::new();
        builder.name(called(operation));
        let pos = builder.position(object_id(object), rows);
        if let Some(rules) = self.map.rules_of_type(object) {
            builder.rules(pos, rules.clone());
        }
        let field = builder.field(self.map.kernels(), pos, key, Ty::SCALAR, source.kernel).name(format!("{}.{}", parent.name(), own.name()));
        let field = match (self.map.reader(own.id()), recipe.constant()) {
            (Some(reader), _) => reader.give(field, recipe),
            (None, Some(arguments)) => field.args(arguments),
            (None, None) => field.args_from(recipe),
        }
        .rules(self.map.rules_of_field(own.id()).iter().cloned())
        .id();
        let location = Location::of(operation.set.source(), at.start);
        builder.place(field, When::ALWAYS, Place { line: location.line, column: location.column });
        Ok((builder.build(), pos, (at, location)))
    }

    /// The type of a field as the engine declares it.
    fn declared(&mut self, ty: TypeRef, field: FieldDefinition<'_>, at: Span) -> Result<Ty, Error> {
        let named = self.schema.type_definition(ty.named());
        let mut declared = match (named.kind(), ty.named()) {
            (TypeKind::Object | TypeKind::Interface | TypeKind::Union, _) => Ty::OBJECT,
            (TypeKind::Scalar, TypeId::INT) => Ty::INT,
            (TypeKind::Scalar, TypeId::FLOAT) => Ty::FLOAT,
            (TypeKind::Scalar, TypeId::STRING) => Ty::STRING,
            (TypeKind::Scalar, TypeId::BOOLEAN) => Ty::BOOLEAN,
            (TypeKind::Scalar, TypeId::ID) => Ty::ID,
            // The plan declares an enum once, however many of its fields are of it.
            (TypeKind::Enum, id) => match (self.enumerations.get(&id), self.map.enumeration(id)) {
                (Some(known), _) => *known,
                (None, Some(_)) if self.enumerations.len() == Plan::MAX_ENUMERATIONS => {
                    let message = format!("field `{}` is of enum `{}`, and a plan takes fields of at most {} enums", field.name(), named.name(), Plan::MAX_ENUMERATIONS);
                    return Err(Error::new(message).at(at));
                }
                (None, Some(enumeration)) => *self.enumerations.entry(id).or_insert(self.builder.enumeration(enumeration.clone())),
                // A map has every enum of its schema.
                (None, None) => Ty::SCALAR,
            },
            // What a custom scalar is written as is its kernel's to say.
            _ => Ty::SCALAR,
        };
        if ty.depth() > 7 {
            let message = format!("field `{}` is of type `{}`, and a plan takes a type with at most 7 list wrappers", field.name(), self.schema.written(ty));
            return Err(Error::new(message).at(at));
        }
        // From the named type outwards.
        for level in (0..=ty.depth()).rev() {
            if !ty.nullable(level) {
                declared = declared.non_null();
            }
            if level > 0 {
                declared = declared.list();
            }
        }
        Ok(declared)
    }

    /// How the arguments of `definition` are made, as selection `node` gives them.
    fn arguments(&mut self, definition: FieldDefinition<'_>, node: &FieldRecord) -> Result<ArgumentRecipe, Error> {
        let schema = self.schema;
        let set = self.set;
        let mut sources = Vec::with_capacity(definition.arguments().len());
        for argument in definition.arguments() {
            let ty = argument.ty();
            // The selection may be written for an interface, whose argument is another
            // record of the schema with the same name.
            let given = node.arguments.range().find(|index| schema.input_value(set.arguments[*index].definition).name() == argument.name());
            sources.push(match given.map(|index| (index, &set.arguments[index].value)) {
                None => match self.default(definition, argument, node.span)? {
                    None if !ty.is_nullable() => Source::Missing(schema.written(ty).to_string().into()),
                    default => Source::Constant(default),
                },
                Some((_, Input::Variable(name))) => {
                    let non_null = (!ty.is_nullable()).then(|| schema.written(ty).to_string().into());
                    Source::Variable { name: name.clone(), default: self.default(definition, argument, node.span)?, non_null }
                }
                // What was made of it before is looked up first: to see what a value is, it
                // is read through, and it may be long.
                Some((index, value)) => match (self.constants.get(&index), self.mixed.get(&index)) {
                    (Some(made), _) => Source::Constant(made.clone()),
                    (None, Some(value)) => Source::Mixed { value: value.clone(), ty },
                    (None, None) if value.has_variable() => {
                        // What the plan keeps of a value is work in proportion to it.
                        self.weigh(bytes_written(value), node.span)?;
                        let value = Arc::new(value.clone());
                        self.mixed.insert(index, value.clone());
                        Source::Mixed { value, ty }
                    }
                    (None, None) => {
                        let wrong = |mismatch: manifold_schema::Mismatch<&Input>| {
                            let (name, field, ty) = (argument.name(), definition.name(), schema.written(ty));
                            Error::new(format!("what is given for argument `{name}` of field `{field}` is not a value of `{ty}`: {}", mismatch.problem)).at(node.span)
                        };
                        // It is counted as it is written before it is made, so that a budget
                        // stops the making, and as it is made afterwards: the defaults that
                        // are filled in can make it many times what is written.
                        let written = bytes_written(value);
                        self.weigh(written, node.span)?;
                        let made = schema.coerce(value, ty, &|_| None).map_err(wrong)?.map(Arc::new);
                        self.weigh(made.as_deref().map_or(0, bytes_made).saturating_sub(written), node.span)?;
                        self.constants.insert(index, made.clone());
                        Source::Constant(made)
                    }
                },
            });
        }
        let names = self.names.entry(definition.id()).or_insert_with(|| definition.arguments().iter().map(|argument| argument.name().into()).collect());
        Ok(ArgumentRecipe { schema: self.map.schema().clone(), names: names.clone(), sources: sources.into() })
    }

    /// The default of `argument`, an argument of `field`, as it is made.
    fn default(&mut self, field: FieldDefinition<'_>, argument: InputValueDefinition<'_>, at: Span) -> Result<Option<Arc<Value>>, Error> {
        if let Some(made) = self.defaults.get(&argument.id()) {
            return Ok(made.clone());
        }
        let made = match argument.default_value() {
            None => None,
            Some(default) => {
                let wrong = |mismatch: manifold_schema::Mismatch<&Value>| {
                    let (name, field, ty) = (argument.name(), field.name(), self.schema.written(argument.ty()));
                    Error::new(format!("the default of argument `{name}` of field `{field}` is not a value of `{ty}`: {}", mismatch.problem)).at(at)
                };
                self.schema.coerce(default, argument.ty(), &|_| None).map_err(wrong)?.map(Arc::new)
            }
        };
        // A default is the schema's, and a plan has a copy of it as it is made.
        self.weigh(made.as_deref().map_or(0, bytes_made), at)?;
        self.defaults.insert(argument.id(), made.clone());
        Ok(made)
    }
}

// What a kernel reads has to be there for the engine to hand over.
const _: fn() = || {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<ArgumentSet>();
    shared::<VariableSet>();
    shared::<OperationPlan>();
};
