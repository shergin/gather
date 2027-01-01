//! Binding: a document and a schema in, the document's operations out, or everything that
//! is wrong.
//!
//! One walk does both. Each selection set is read once, with the type it selects from, and
//! what is right of it goes on record while what is wrong is reported. A fragment is read
//! once, against its own type, however often it is spread.
//!
//! What cannot be known inside one definition is checked afterwards, from what the walk
//! noted: an operation's variables against their uses in the fragments it reaches, circles
//! of fragments, how deep fields nest through fragments, and whether the fields that share
//! a key can be merged ([`crate::merge`]).

use std::collections::{HashMap, HashSet};

use manifold_schema::{DirectiveId, DirectiveLocation, InputValueDefinition, List, OperationType, Schema, TypeDefinition, TypeId, TypeKind, TypeRef, Value};
use manifold_syntax::{self as syntax, Definition, Document, Location, Span, ValueKind};

use crate::error::{Budget, Error, ErrorList, locate, locate_places};
use crate::kernels::objects_of;
use crate::merge;
use crate::operation::*;

pub(crate) fn bind(schema: &Schema, document: &Document, budget: Budget) -> Result<OperationSet, ErrorList> {
    let mut binder = Binder {
        schema,
        errors: Vec::new(),
        budget,
        work: budget.work,
        exhausted: false,
        out: OperationSet {
            source: document.source().into(),
            operations: Vec::new(),
            variables: Vec::new(),
            sets: Vec::new(),
            selections: Vec::new(),
            arguments: Vec::new(),
            directives: Vec::new(),
        },
        fragments: Vec::new(),
        fragment_names: HashMap::new(),
        operations: Vec::new(),
        body: Body::default(),
    };
    binder.definitions(document);
    for index in 0..binder.fragments.len() {
        binder.fragment(index);
    }
    for index in 0..binder.operations.len() {
        binder.operation(index);
    }
    binder.unused_fragments();
    binder.variables();
    binder.subscriptions();
    // A circle of fragments has no depth, and no end to what it merges.
    if binder.acyclic() && binder.shallow() {
        let Binder { out, errors, work, exhausted, .. } = &mut binder;
        *exhausted |= !merge::check(schema, out, errors, work, budget.errors.max(1));
    }
    if binder.exhausted {
        binder.error(Error::new("the document asks for more work to check than its budget allows"));
    }
    let Binder { mut out, mut errors, .. } = binder;
    if errors.is_empty() {
        // What is wrong with a request's variables is said of where they are defined, when
        // the text may be gone.
        locate_places(out.variables.iter_mut().map(|variable| &mut variable.place).collect(), &out.source);
        return Ok(out);
    }
    locate(&mut errors, &out.source);
    Err(ErrorList::new(errors))
}

/// A variable where a value of some type is expected.
struct Usage<'a> {
    name: &'a str,
    span: Span,
    ty: TypeRef,
    has_default: bool,
    one_of: bool,
}

/// What one definition, an operation or a fragment, says of variables and of fragments.
#[derive(Default)]
struct Body<'a> {
    /// Every variable that is written, wherever.
    mentions: Vec<(&'a str, Span)>,
    /// The variables that stand where a type is known for them.
    usages: Vec<Usage<'a>>,
    /// The fragments that are spread, as their numbers.
    spreads: Vec<usize>,
}

struct FragmentInfo<'a> {
    node: syntax::FragmentDefinition<'a>,
    set: u32,
    /// The type the fragment is on, if it is one a fragment can be on.
    on: Option<TypeId>,
    body: Body<'a>,
    /// Whether anything spreads it, or nothing could.
    spread: bool,
}

struct OperationInfo<'a> {
    node: syntax::OperationDefinition<'a>,
    body: Body<'a>,
    /// The variables it defines, each once, those of a type that cannot be one included.
    declared: Vec<syntax::Name<'a>>,
    /// Their names.
    names: HashSet<&'a str>,
    /// Its number among the operations on record, if it could be bound.
    bound: Option<usize>,
}

struct Binder<'a> {
    schema: &'a Schema,
    errors: Vec<Error>,
    budget: Budget,
    /// How much of the budget's work is left.
    work: usize,
    /// Whether more work was asked for than was left.
    exhausted: bool,
    out: OperationSet,
    fragments: Vec<FragmentInfo<'a>>,
    fragment_names: HashMap<&'a str, usize>,
    operations: Vec<OperationInfo<'a>>,
    /// What the definition that is being walked says, so far.
    body: Body<'a>,
}

/// A kind of type with its article, for a message.
fn article(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::Scalar => "a scalar",
        TypeKind::Object => "an object type",
        TypeKind::Interface => "an interface",
        TypeKind::Union => "a union",
        TypeKind::Enum => "an enum",
        TypeKind::InputObject => "an input object",
    }
}

/// A type as it is written, with its name already looked up.
fn type_ref(named: TypeId, ty: syntax::Type<'_>) -> TypeRef {
    let depth = ty.depth();
    let mut reference = TypeRef::new(named);
    if !ty.nullable(depth) {
        reference = reference.non_null();
    }
    for level in (0..depth).rev() {
        reference = reference.list();
        if !ty.nullable(level) {
            reference = reference.non_null();
        }
    }
    reference
}

/// What `@skip` or `@include` is given, read from its one argument.
fn condition(arguments: &[Argument]) -> Option<Condition> {
    match arguments.first().map(Argument::value) {
        Some(Input::Boolean(value)) => Some(Condition::Constant(*value)),
        Some(Input::Variable(name)) => Some(Condition::Variable(name.clone())),
        _ => None,
    }
}

impl<'a> Binder<'a> {
    /// Reports an error, as long as the budget has room for one. The first is always kept:
    /// a document with something wrong is refused, whatever the budget.
    fn error(&mut self, error: Error) {
        if self.errors.len() < self.budget.errors.max(1) {
            self.errors.push(error);
        }
    }

    /// Counts one thing looked at against the budget.
    fn spend(&mut self) {
        match self.work.checked_sub(1) {
            Some(left) => self.work = left,
            None => self.exhausted = true,
        }
    }

    fn wrong(&mut self, span: Span, message: impl Into<String>) {
        self.error(Error::new(message).at(span));
    }

    fn new_set(&mut self) -> u32 {
        self.out.sets.push(SetRecord::default());
        (self.out.sets.len() - 1) as u32
    }

    // -----------------------------------------------------------------------------------
    // Definitions
    // -----------------------------------------------------------------------------------

    /// Sorts the definitions of the document: operations, fragments by name, and what
    /// cannot stand in a document that is executed.
    fn definitions(&mut self, document: &'a Document) {
        let mut named: HashSet<&str> = HashSet::new();
        let mut unnamed: Vec<Span> = Vec::new();
        for definition in document.definitions() {
            match definition {
                Definition::Operation(node) => {
                    match node.name() {
                        Some(name) if !named.insert(name.as_str()) => self.wrong(name.span(), format!("operation `{name}` is defined twice")),
                        Some(_) => {}
                        None => unnamed.push(node.span()),
                    }
                    self.operations.push(OperationInfo { node, body: Body::default(), declared: Vec::new(), names: HashSet::new(), bound: None });
                }
                Definition::Fragment(node) => {
                    let name = node.name();
                    // A second fragment of a name is wrong, and nothing can spread it. It is
                    // still read, for what else is wrong in it and for what it spreads.
                    let second = self.fragment_names.contains_key(name.as_str());
                    if second {
                        self.wrong(name.span(), format!("fragment `{name}` is defined twice"));
                    } else {
                        self.fragment_names.insert(name.as_str(), self.fragments.len());
                    }
                    let set = self.new_set();
                    let on = self.fragment_type(node.type_condition()).map(TypeDefinition::id);
                    self.fragments.push(FragmentInfo { node, set, on, body: Body::default(), spread: second });
                }
                other => self.wrong(other.span(), "a definition of a type system cannot stand in a document of operations"),
            }
        }
        if self.operations.len() > 1 {
            for span in unnamed {
                self.wrong(span, "an operation without a name has to be the only operation of its document");
            }
        }
    }

    /// The type a fragment is on, which has to be one that has fields to select.
    fn fragment_type(&mut self, name: syntax::Name<'a>) -> Option<TypeDefinition<'a>> {
        match self.schema.type_named(&name) {
            Some(ty) if ty.is_composite() => Some(ty),
            Some(ty) => {
                let message = format!("a fragment cannot be on `{name}`, {}: only on an object, interface or union type", article(ty.kind()));
                self.wrong(name.span(), message);
                None
            }
            None => {
                self.wrong(name.span(), format!("type `{name}` is not defined"));
                None
            }
        }
    }

    fn fragment(&mut self, index: usize) {
        let (node, set, on) = (self.fragments[index].node, self.fragments[index].set, self.fragments[index].on);
        self.directives(node.directives(), DirectiveLocation::FragmentDefinition, false);
        match on {
            Some(on) => drop(self.selection_set(node.selection_set(), self.schema.type_definition(on), Some(set))),
            None => self.skim(node.selection_set()),
        }
        self.fragments[index].body = std::mem::take(&mut self.body);
    }

    fn operation(&mut self, index: usize) {
        let node = self.operations[index].node;
        let ty = node.operation_type();
        let location = match ty {
            OperationType::Query => DirectiveLocation::Query,
            OperationType::Mutation => DirectiveLocation::Mutation,
            OperationType::Subscription => DirectiveLocation::Subscription,
        };
        let variables = self.variable_definitions(index);
        let (_, _, directives) = self.directives(node.directives(), location, false);
        match self.schema.root(ty) {
            Some(root) => {
                let set = self.selection_set(node.selection_set(), root, None);
                self.operations[index].bound = Some(self.out.operations.len());
                let name = node.name().map(|name| name.as_str().into());
                self.out.operations.push(OperationRecord { name, ty, root: root.id(), variables, directives, set, span: node.span() });
            }
            None => {
                self.wrong(node.span(), format!("the schema has no {ty} type, and so no {ty} can be asked of it"));
                self.skim(node.selection_set());
            }
        }
        self.operations[index].body = std::mem::take(&mut self.body);
    }

    fn variable_definitions(&mut self, index: usize) -> Run {
        let schema = self.schema;
        let start = self.out.variables.len();
        for variable in self.operations[index].node.variable_definitions() {
            let name = variable.name();
            // A second definition is wrong, and is still checked for what else is wrong
            // with it.
            let first = self.operations[index].names.insert(name.as_str());
            match first {
                true => self.operations[index].declared.push(name),
                false => self.wrong(name.span(), format!("variable `${name}` is defined twice")),
            }
            self.directives(variable.directives(), DirectiveLocation::VariableDefinition, true);
            let written = variable.ty();
            let ty = match schema.type_named(&written.name()) {
                Some(named) if named.is_input() => Some(type_ref(named.id(), written)),
                Some(named) => {
                    let message = format!("variable `${name}` is of type `{}`, {}: a variable can only be a scalar, an enum or an input object", named.name(), article(named.kind()));
                    self.wrong(written.span(), message);
                    None
                }
                None => {
                    self.wrong(written.name().span(), format!("type `{}` is not defined", written.name()));
                    None
                }
            };
            let Some(ty) = ty else { continue };
            let default = variable.default_value().and_then(|value| {
                self.value(value, ty, false, true);
                Value::of(value)
            });
            if first {
                self.out.variables.push(VariableDefinition { name: name.as_str().into(), ty, default, place: (variable.span(), Location { line: 1, column: 1 }) });
            }
        }
        Run::new(start, self.out.variables.len())
    }

    // -----------------------------------------------------------------------------------
    // Selections
    // -----------------------------------------------------------------------------------

    /// Binds a selection set that selects from `parent`, and returns its number: `into` if
    /// one was set aside for it, as for a fragment, which is spread before it is read.
    fn selection_set(&mut self, node: syntax::SelectionSet<'a>, parent: TypeDefinition<'a>, into: Option<u32>) -> u32 {
        let id = into.unwrap_or_else(|| self.new_set());
        // The selections of the sets inside this one go on record first, so that those of
        // this one stand side by side.
        let mut selections = Vec::with_capacity(node.len());
        for selection in node {
            self.spend();
            let record = match selection {
                syntax::Selection::Field(field) => self.field(field, parent).map(SelectionRecord::Field),
                syntax::Selection::FragmentSpread(spread) => self.spread(spread, parent).map(SelectionRecord::Fragment),
                syntax::Selection::InlineFragment(fragment) => self.inline(fragment, parent).map(SelectionRecord::Fragment),
            };
            selections.extend(record);
        }
        let start = self.out.selections.len();
        self.out.selections.extend(selections);
        self.out.sets[id as usize] = SetRecord { parent: Some(parent.id()), selections: Run::new(start, self.out.selections.len()) };
        id
    }

    /// Reads selections that cannot be bound, for what they say of variables and fragments:
    /// those are checked for the whole document, whatever else is wrong.
    fn skim(&mut self, node: syntax::SelectionSet<'a>) {
        let mut open = vec![node];
        while let Some(set) = open.pop() {
            for selection in set {
                self.spend();
                // What a directive needs does not depend on the type it is applied in, so
                // directives are checked here as anywhere.
                match selection {
                    syntax::Selection::Field(field) => {
                        open.extend(field.selection_set());
                        for argument in field.arguments() {
                            self.mention(argument.value());
                        }
                        self.directives(field.directives(), DirectiveLocation::Field, false);
                    }
                    syntax::Selection::FragmentSpread(spread) => {
                        let name = spread.name();
                        match self.fragment_names.get(name.as_str()) {
                            Some(&index) => {
                                self.fragments[index].spread = true;
                                self.body.spreads.push(index);
                            }
                            None => self.wrong(name.span(), format!("fragment `{name}` is not defined")),
                        }
                        self.directives(spread.directives(), DirectiveLocation::FragmentSpread, false);
                    }
                    syntax::Selection::InlineFragment(fragment) => {
                        self.directives(fragment.directives(), DirectiveLocation::InlineFragment, false);
                        // With a type of its own, what is in the fragment can be bound after
                        // all, though what it is in cannot.
                        match fragment.type_condition().map(|name| self.fragment_type(name)) {
                            Some(Some(on)) => drop(self.selection_set(fragment.selection_set(), on, None)),
                            _ => open.push(fragment.selection_set()),
                        }
                    }
                }
            }
        }
    }

    fn field(&mut self, node: syntax::Field<'a>, parent: TypeDefinition<'a>) -> Option<FieldRecord> {
        let schema = self.schema;
        let name = node.name();
        let Some(definition) = parent.selects(&name) else {
            let message = match parent.kind() {
                TypeKind::Union => {
                    format!("`{}` is a union, of which only `__typename` can be selected: `{name}` belongs in a fragment on a member", parent.name())
                }
                _ => format!("type `{}` has no field `{name}`", parent.name()),
            };
            self.wrong(name.span(), message);
            for argument in node.arguments() {
                self.mention(argument.value());
            }
            self.directives(node.directives(), DirectiveLocation::Field, false);
            self.skim_inside(node.selection_set());
            return None;
        };
        let what = format!("field `{}.{name}`", parent.name());
        let arguments = self.arguments(node.arguments(), name.span(), definition.arguments(), &|name| definition.argument(name), &what, false);
        let (skip, include, directives) = self.directives(node.directives(), DirectiveLocation::Field, false);
        let ty = schema.type_definition(definition.ty().named());
        let set = match (ty.is_leaf(), node.selection_set()) {
            (true, None) => None,
            (false, Some(selections)) => Some(self.selection_set(selections, ty, None)),
            (true, Some(selections)) => {
                let message = format!("{what} is of type `{}`, {}, which has no fields to select", ty.name(), article(ty.kind()));
                self.wrong(name.span(), message);
                self.skim(selections);
                return None;
            }
            (false, None) => {
                let message = format!("{what} is of type `{}`, {}: say which of its fields are selected", ty.name(), article(ty.kind()));
                self.wrong(name.span(), message);
                return None;
            }
        };
        Some(FieldRecord { key: node.response_key().as_str().into(), definition: definition.id(), arguments, skip, include, directives, set, span: node.span() })
    }

    fn skim_inside(&mut self, set: Option<syntax::SelectionSet<'a>>) {
        if let Some(set) = set {
            self.skim(set);
        }
    }

    fn spread(&mut self, node: syntax::FragmentSpread<'a>, parent: TypeDefinition<'a>) -> Option<FragmentRecord> {
        let name = node.name();
        let (skip, include, directives) = self.directives(node.directives(), DirectiveLocation::FragmentSpread, false);
        let Some(&index) = self.fragment_names.get(name.as_str()) else {
            self.wrong(name.span(), format!("fragment `{name}` is not defined"));
            return None;
        };
        self.fragments[index].spread = true;
        self.body.spreads.push(index);
        let (set, on) = (self.fragments[index].set, self.fragments[index].on?);
        let on = self.schema.type_definition(on);
        if !self.overlap(parent, on) {
            let message = format!("fragment `{name}` is on `{}`, and is spread inside `{}`: {}", on.name(), parent.name(), why_apart(parent, on));
            self.wrong(node.span(), message);
            return None;
        }
        Some(FragmentRecord { name: Some(name.as_str().into()), on: on.id(), skip, include, directives, set, span: node.span() })
    }

    fn inline(&mut self, node: syntax::InlineFragment<'a>, parent: TypeDefinition<'a>) -> Option<FragmentRecord> {
        let (skip, include, directives) = self.directives(node.directives(), DirectiveLocation::InlineFragment, false);
        let on = match node.type_condition() {
            Some(name) => self.fragment_type(name),
            None => Some(parent),
        };
        let Some(on) = on else {
            self.skim(node.selection_set());
            return None;
        };
        let set = self.selection_set(node.selection_set(), on, None);
        if let Some(name) = node.type_condition().filter(|_| !self.overlap(parent, on)) {
            let message = format!("this fragment is on `{}`, inside `{}`: {}", on.name(), parent.name(), why_apart(parent, on));
            self.wrong(name.span(), message);
            return None;
        }
        Some(FragmentRecord { name: None, on: on.id(), skip, include, directives, set, span: node.span() })
    }

    /// Whether an object can be of both types: whether they share a possible type.
    fn overlap(&self, a: TypeDefinition<'a>, b: TypeDefinition<'a>) -> bool {
        // Of two types that stand for many, the one that stands for fewer is gone through.
        let (few, many) = match a.possible_types().len() <= b.possible_types().len() {
            true => (a, b),
            false => (b, a),
        };
        match few.kind() {
            TypeKind::Object => many.is_possible(few.id()),
            _ => few.possible_types().iter().any(|possible| many.is_possible(possible.id())),
        }
    }

    // -----------------------------------------------------------------------------------
    // Arguments, directives and values
    // -----------------------------------------------------------------------------------

    /// The arguments given to a field or to a directive, which a message calls `what` and
    /// which is written at `at`.
    fn arguments(
        &mut self,
        given: syntax::List<'a, syntax::Argument<'a>>,
        at: Span,
        defined: List<'a, InputValueDefinition<'a>>,
        find: &dyn Fn(&str) -> Option<InputValueDefinition<'a>>,
        what: &str,
        constant: bool,
    ) -> Run {
        let start = self.out.arguments.len();
        let mut names: HashSet<&str> = HashSet::with_capacity(given.len());
        for argument in given {
            let name = argument.name();
            let first = names.insert(name.as_str());
            if !first {
                self.wrong(name.span(), format!("{what} is given its argument `{name}` twice"));
            }
            let Some(input) = find(&name) else {
                // One that is given twice and does not exist is one mistake.
                if first {
                    self.wrong(name.span(), format!("{what} has no argument `{name}`"));
                }
                self.mention(argument.value());
                continue;
            };
            self.value(argument.value(), input.ty(), input.default_value().is_some(), constant);
            if first {
                self.out.arguments.push(Argument { definition: input.id(), value: Input::of(argument.value()) });
            }
        }
        for input in defined {
            if input.is_required() && !names.contains(input.name()) {
                self.wrong(at, format!("{what} needs its argument `{}`", input.name()));
            }
        }
        Run::new(start, self.out.arguments.len())
    }

    /// The directives applied at `location`: what `@skip` and `@include` are given, and the
    /// others on record.
    fn directives(&mut self, given: syntax::List<'a, syntax::Directive<'a>>, location: DirectiveLocation, constant: bool) -> (Option<Condition>, Option<Condition>, Run) {
        let (mut skip, mut include, mut records) = (None, None, Vec::new());
        let mut seen: HashSet<DirectiveId> = HashSet::new();
        for directive in given {
            let name = directive.name();
            let Some(definition) = self.schema.directive_named(&name) else {
                self.wrong(directive.span(), format!("directive `@{name}` is not defined"));
                for argument in directive.arguments() {
                    self.mention(argument.value());
                }
                continue;
            };
            if !definition.allows(location) {
                self.wrong(directive.span(), format!("directive `@{name}` cannot be applied here: it is not for {location}"));
            }
            if !seen.insert(definition.id()) && !definition.is_repeatable() {
                self.wrong(directive.span(), format!("directive `@{name}` is applied twice here, and is not repeatable"));
            }
            let what = format!("directive `@{name}`");
            let find = |name: &str| definition.argument(name);
            let arguments = self.arguments(directive.arguments(), directive.span(), definition.arguments(), &find, &what, constant);
            let given = &self.out.arguments[arguments.start as usize..arguments.end as usize];
            match definition.id() {
                DirectiveId::SKIP => skip = condition(given),
                DirectiveId::INCLUDE => include = condition(given),
                id => records.push(DirectiveRecord { definition: id, arguments }),
            }
        }
        let start = self.out.directives.len();
        self.out.directives.extend(records);
        (skip, include, Run::new(start, self.out.directives.len()))
    }

    /// A value that stands for type `ty`. What is constant in it has to be a value of that
    /// type now; its variables are noted, with the types expected of them.
    fn value(&mut self, value: syntax::Value<'a>, ty: TypeRef, has_default: bool, constant: bool) {
        self.mention(value);
        let (schema, usages) = (self.schema, &mut self.body.usages);
        let result = schema.fits(value, ty, has_default, &mut |usage| {
            if constant {
                return Err("a variable cannot stand here: the value has to be constant".to_owned());
            }
            usages.push(Usage { name: usage.name, span: usage.at.span(), ty: usage.ty, has_default: usage.has_default, one_of: usage.one_of });
            Ok(())
        });
        if let Err(mismatch) = result {
            // A value can be as long as the document, and a message should not be.
            let mut shown = value.to_string();
            if let Some((cut, _)) = shown.char_indices().nth(60) {
                shown.truncate(cut);
                shown.push_str("...");
            }
            let message = format!("`{shown}` is not a value of `{}`: {}", schema.written(ty), mismatch.problem);
            self.wrong(mismatch.at.span(), message);
        }
    }

    /// Notes every variable written in `value`.
    fn mention(&mut self, value: syntax::Value<'a>) {
        let mut open = vec![value];
        while let Some(value) = open.pop() {
            match value.kind() {
                ValueKind::Variable(name) => self.body.mentions.push((name.as_str(), value.span())),
                ValueKind::List(items) => open.extend(items),
                ValueKind::Object(fields) => open.extend(fields.iter().map(|field| field.value())),
                _ => {}
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // What is checked across definitions
    // -----------------------------------------------------------------------------------

    fn unused_fragments(&mut self) {
        for index in 0..self.fragments.len() {
            if !self.fragments[index].spread {
                let name = self.fragments[index].node.name();
                self.wrong(name.span(), format!("fragment `{name}` is never spread"));
            }
        }
    }

    /// Whether no fragment spreads itself, directly or through others. Each one that does is
    /// reported: every fragment of a circle, and not those that only lead into one.
    fn acyclic(&mut self) -> bool {
        // The fragments that can reach each other, found in one walk: a fragment spreads
        // itself exactly if it is in such a group of more than one, or spreads itself
        // outright.
        const NEW: usize = usize::MAX;
        let count = self.fragments.len();
        let (mut number, mut lowest) = (vec![NEW; count], vec![0; count]);
        let (mut waiting, mut is_waiting) = (Vec::new(), vec![false; count]);
        let mut circular = vec![false; count];
        let mut next = 0;
        for start in 0..count {
            if number[start] != NEW {
                continue;
            }
            // Each fragment that is open, with how many of its spreads were followed.
            let mut path = vec![(start, 0)];
            (number[start], lowest[start]) = (next, next);
            next += 1;
            waiting.push(start);
            is_waiting[start] = true;
            while let Some(&(fragment, followed)) = path.last() {
                if let Some(&target) = self.fragments[fragment].body.spreads.get(followed) {
                    path.last_mut().expect("the path is not empty").1 += 1;
                    circular[fragment] |= target == fragment;
                    if number[target] == NEW {
                        (number[target], lowest[target]) = (next, next);
                        next += 1;
                        waiting.push(target);
                        is_waiting[target] = true;
                        path.push((target, 0));
                    } else if is_waiting[target] {
                        lowest[fragment] = lowest[fragment].min(number[target]);
                    }
                    continue;
                }
                path.pop();
                if let Some(&(parent, _)) = path.last() {
                    lowest[parent] = lowest[parent].min(lowest[fragment]);
                }
                if lowest[fragment] == number[fragment] {
                    // Everything that waited since this fragment was opened reaches it, and
                    // it reaches them.
                    let from = waiting.iter().rposition(|&other| other == fragment).expect("an open fragment waits");
                    let group = waiting.split_off(from);
                    for &member in &group {
                        is_waiting[member] = false;
                        circular[member] |= group.len() > 1;
                    }
                }
            }
        }
        for fragment in (0..count).filter(|&fragment| circular[fragment]) {
            let name = self.fragments[fragment].node.name();
            self.wrong(name.span(), format!("fragment `{name}` spreads itself, directly or through the fragments it spreads"));
        }
        !circular.contains(&true)
    }

    /// An operation's variables against every use of a variable it reaches: in itself and
    /// in the fragments it spreads, however far.
    fn variables(&mut self) {
        let schema = self.schema;
        let mut errors = Vec::new();
        let most = self.budget.errors.max(1);
        // Which operation reached each fragment last, so that one list serves them all.
        let mut reached_by = vec![usize::MAX; self.fragments.len()];
        'operations: for (number, operation) in self.operations.iter().enumerate() {
            // Each operation looks at everything it reaches, so many operations over one
            // large fragment are much to look at. A body is counted as it is reached, with
            // what it mentions and what it spreads.
            let size = |body: &Body<'_>| 1 + body.mentions.len() + body.usages.len() + body.spreads.len();
            let mut open: Vec<usize> = Vec::new();
            let mut bodies: Vec<&Body<'_>> = Vec::new();
            let mut next = Some(&operation.body);
            while let Some(body) = next {
                match self.work.checked_sub(size(body)) {
                    Some(left) => self.work = left,
                    None => {
                        self.exhausted = true;
                        break 'operations;
                    }
                }
                bodies.push(body);
                open.extend(&body.spreads);
                next = loop {
                    match open.pop() {
                        Some(fragment) if std::mem::replace(&mut reached_by[fragment], number) == number => {}
                        Some(fragment) => break Some(&self.fragments[fragment].body),
                        None => break None,
                    }
                };
            }
            let name = operation.node.name().map_or("this operation".to_owned(), |name| format!("operation `{name}`"));
            let defined: HashMap<&str, &VariableDefinition> = operation.bound.map_or(HashMap::new(), |bound| {
                let run = self.out.operations[bound].variables;
                self.out.variables[run.start as usize..run.end as usize].iter().map(|variable| (variable.name(), variable)).collect()
            });
            // No more errors are made than the budget has room for: one operation can have
            // as many as it has uses of variables.
            let mut wrong = |span: Span, message: &dyn Fn() -> String| {
                if errors.len() < most {
                    errors.push(Error::new(message()).at(span));
                }
            };
            let mut mentioned: HashSet<&str> = HashSet::new();
            for body in &bodies {
                for &(variable, span) in &body.mentions {
                    mentioned.insert(variable);
                    if !operation.names.contains(variable) {
                        wrong(span, &|| format!("variable `${variable}` is used, and {name} does not define it"));
                    }
                }
                for usage in &body.usages {
                    let Some(&variable) = defined.get(usage.name) else { continue };
                    if !allowed(variable, usage) {
                        let (is, expected) = (schema.written(variable.ty()), schema.written(usage.ty));
                        // A variable of the right type that may be null where a value is
                        // needed is the usual mistake, and has its own words.
                        let only_null = variable.ty().is_nullable() && usage.ty.or_null().takes(variable.ty());
                        wrong(usage.span, &|| match (only_null, usage.one_of) {
                            (true, true) => format!("variable `${}` is of type `{is}` and may be null, and the field of a `@oneOf` input object never is: make it non-null", usage.name),
                            (true, false) => format!("variable `${}` is of type `{is}` and may be null, where `{expected}` is expected: make it non-null, or give it a default", usage.name),
                            (false, _) => format!("variable `${}` is of type `{is}`, and cannot stand where `{expected}` is expected", usage.name),
                        });
                    }
                }
            }
            for name in &operation.declared {
                if !mentioned.contains(name.as_str()) {
                    wrong(name.span(), &|| format!("variable `${name}` is never used"));
                }
            }
        }
        for error in errors {
            self.error(error);
        }
    }

    /// The depth of the fields of set `root`, counted through fragments, with what is known
    /// of other sets kept in `depths`.
    fn depth(&self, root: u32, depths: &mut [Option<usize>]) -> usize {
        let mut open = vec![root];
        while let Some(&set) = open.last() {
            // A set can wait more than once, for each place it is spread.
            if depths[set as usize].is_some() {
                open.pop();
                continue;
            }
            let selections = self.out.sets[set as usize].selections;
            let (mut deepest, mut waits) = (0, false);
            for selection in &self.out.selections[selections.start as usize..selections.end as usize] {
                // A field is a level of its own, and a fragment is none.
                let (inner, own) = match selection {
                    SelectionRecord::Field(field) => (field.set, 1),
                    SelectionRecord::Fragment(fragment) => (Some(fragment.set), 0),
                };
                match inner.map(|inner| (inner, depths[inner as usize])) {
                    None => deepest = deepest.max(own),
                    Some((_, Some(depth))) => deepest = deepest.max(depth + own),
                    Some((inner, None)) => {
                        open.push(inner);
                        waits = true;
                    }
                }
            }
            if !waits {
                depths[set as usize] = Some(deepest);
                open.pop();
            }
        }
        depths[root as usize].unwrap_or(0)
    }

    /// Whether no operation nests its fields deeper than a plan can go. Each one that does
    /// is reported.
    fn shallow(&mut self) -> bool {
        let mut depths = vec![None; self.out.sets.len()];
        let mut shallow = true;
        for index in 0..self.out.operations.len() {
            let (set, span) = (self.out.operations[index].set, self.out.operations[index].span);
            if self.depth(set, &mut depths) > OperationSet::MAX_DEPTH {
                self.wrong(span, format!("the fields of this operation nest deeper than {} levels", OperationSet::MAX_DEPTH));
                shallow = false;
            }
        }
        shallow
    }

    /// A subscription selects one field at its root, which is not one of introspection, and
    /// nothing there is under `@skip` or `@include`.
    ///
    /// This reads the text, not what was bound of it: a field that is wrong is still a field
    /// of the root.
    fn subscriptions(&mut self) {
        let schema = self.schema;
        for index in 0..self.operations.len() {
            if self.exhausted {
                return;
            }
            let node = self.operations[index].node;
            let root = match schema.root(OperationType::Subscription) {
                Some(root) if node.operation_type() == OperationType::Subscription => root.id(),
                _ => continue,
            };
            let mut fields: Vec<syntax::Field<'a>> = Vec::new();
            let mut keys: HashSet<&str> = HashSet::new();
            let mut spread: HashSet<usize> = HashSet::new();
            let mut open = vec![node.selection_set()];
            while let Some(set) = open.pop() {
                for selection in set {
                    self.spend();
                    let directives = match selection {
                        syntax::Selection::Field(field) => field.directives(),
                        syntax::Selection::FragmentSpread(spread) => spread.directives(),
                        syntax::Selection::InlineFragment(fragment) => fragment.directives(),
                    };
                    if directives.iter().any(|directive| matches!(directive.name().as_str(), "skip" | "include")) {
                        self.wrong(selection.span(), "`@skip` and `@include` cannot be applied at the root of a subscription");
                    }
                    // A fragment on a type that the root is not one of brings no field. One
                    // on a type that is wrong for a fragment is reported as that, and its
                    // fields count, so that it is one mistake.
                    let applies = |name: syntax::Name<'_>| schema.type_named(&name).is_none_or(|on| !on.is_composite() || on.is_possible(root));
                    match selection {
                        syntax::Selection::Field(field) if keys.insert(field.response_key().as_str()) => fields.push(field),
                        syntax::Selection::Field(_) => {}
                        syntax::Selection::FragmentSpread(named) => {
                            let fragment = self.fragment_names.get(named.name().as_str()).copied().filter(|&fragment| spread.insert(fragment));
                            let fragment = fragment.map(|fragment| self.fragments[fragment].node);
                            open.extend(fragment.filter(|fragment| applies(fragment.type_condition())).map(|fragment| fragment.selection_set()));
                        }
                        syntax::Selection::InlineFragment(fragment) if fragment.type_condition().is_none_or(applies) => {
                            open.push(fragment.selection_set());
                        }
                        syntax::Selection::InlineFragment(_) => {}
                    }
                }
            }
            match fields[..] {
                // The other fields of introspection are not fields of this root, and are
                // reported as that.
                [field] if field.name() == "__typename" => {
                    self.wrong(field.span(), "a subscription cannot select a field of introspection at its root");
                }
                [_] => {}
                _ => {
                    let message = format!("a subscription selects exactly one field at its root, and this one selects {}", fields.len());
                    self.wrong(node.span(), message);
                }
            }
        }
    }
}

/// Why no object is of both types, for two that have none in common.
fn why_apart(parent: TypeDefinition<'_>, on: TypeDefinition<'_>) -> String {
    match [on, parent].into_iter().find(|ty| objects_of(*ty).next().is_none()) {
        Some(empty) => format!("no object type implements `{}`", empty.name()),
        None => "no object is both".to_owned(),
    }
}

/// Whether a variable may stand where `usage` has it: whether its type fits the place, a
/// default on either side counting for a null.
///
/// The field of a `@oneOf` input object takes no null, and takes a variable that may be null and
/// has a default, as any place that takes no null does: so says the algorithm of the
/// specification (`IsVariableUsageAllowed`). A sentence beside it says that such a variable is
/// never allowed there.
fn allowed(variable: &VariableDefinition, usage: &Usage<'_>) -> bool {
    let needs_value = !usage.ty.is_nullable() || usage.one_of;
    if needs_value && variable.ty().is_nullable() {
        let has_default = variable.default_value().is_some_and(|default| *default != Value::Null);
        return (has_default || usage.has_default) && usage.ty.or_null().takes(variable.ty());
    }
    usage.ty.takes(variable.ty())
}
