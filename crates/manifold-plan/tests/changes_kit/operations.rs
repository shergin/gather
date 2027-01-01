//! Operations for the comparison of two schemas: one for each thing that an operation can use of
//! a schema, what an operation touches of its schema, and what is different between two bindings
//! of one document.

use std::collections::{BTreeSet, HashSet, VecDeque};

use manifold_plan::{Operation, OperationSet, Selection, SelectionSet};
use manifold_schema::{Change, DirectiveDefinition, DirectiveLocation, FieldDefinition, InputValueDefinition, List, OperationType, Schema, TypeDefinition, TypeId, TypeKind, TypeRef};
use manifold_syntax as syntax;

use super::schemas::constant;
use crate::common::{Random, parse};

const OPERATIONS: [(OperationType, &str); 3] = [(OperationType::Query, "queries"), (OperationType::Mutation, "mutations"), (OperationType::Subscription, "subscriptions")];

// ---- One operation for everything -------------------------------------------------------

/// A document with one operation, which uses something of a schema and as little else as it can.
pub struct Asked {
    /// What it uses, by the coordinates of a schema, with the arguments and the input fields that
    /// it leaves out. What an operation of some type uses by being one is `queries`, `mutations`
    /// or `subscriptions`, and a directive is used where it is applied, as `@tag on FIELD`.
    pub about: Vec<String>,
    pub text: String,
    /// Whether what it gives is a constant because no variable can stand there.
    pub constant: bool,
}

/// An operation for each thing that one can use of `schema`: each root type, each field where it
/// can be selected, each argument with every kind of value, each fragment where it can be
/// spread, each directive at every location. So what none of them is about, no operation uses.
/// And each field of an interface beside the same field of an object type, under one key.
///
/// The last ones are those of the other two cases that are passed over: a variable of each type
/// that can be given, inside a value of a custom scalar, and at the root of a subscription a
/// fragment on each type that the root is not of.
pub fn catalogue(schema: &Schema) -> Vec<Asked> {
    let mut catalogue = Catalogue { schema, asked: Vec::new(), expanded: HashSet::new(), any: None };
    for place in catalogue.places() {
        catalogue.at(&place);
    }
    // Where a variable is defined, no variable can stand, so that what is given there is the least.
    for last in [false, true] {
        for directive in schema.directive_definitions().iter().filter(|directive| !directive.is_built_in()) {
            for location in directive.locations().filter(|location| (*location == DirectiveLocation::VariableDefinition) == last) {
                catalogue.directive(directive, location);
            }
        }
    }
    catalogue.inside_custom_scalars();
    catalogue.beside_the_root_of_subscriptions();
    catalogue.asked
}

/// Where the fields of a type can be selected, and the way there.
struct Place<'a> {
    ty: TypeDefinition<'a>,
    operation: OperationType,
    /// At the root of a subscription, where one field is selected and nothing else.
    alone: bool,
    before: String,
    after: String,
}

/// A value that can be given in some place.
struct Value {
    /// The definition of the variable in it, if there is one.
    variable: String,
    text: String,
    about: Vec<String>,
}

struct Catalogue<'a> {
    schema: &'a Schema,
    asked: Vec<Asked>,
    /// The input objects that were given with each of their fields already: once is enough.
    expanded: HashSet<TypeId>,
    /// An operation that gives a custom scalar with the variable `$v` inside, and `%v` where that
    /// is defined, if there is one.
    any: Option<String>,
}

fn braced(variable: &str) -> String {
    if variable.is_empty() { String::new() } else { format!("({variable})") }
}

/// Whether some object is of both types.
fn overlap(schema: &Schema, a: TypeDefinition<'_>, b: TypeDefinition<'_>) -> bool {
    schema.types().iter().any(|ty| ty.kind() == TypeKind::Object && a.is_possible(ty.id()) && b.is_possible(ty.id()))
}

impl<'a> Catalogue<'a> {
    fn ask(&mut self, about: Vec<String>, text: String) {
        self.asked.push(Asked { about, text, constant: false });
    }

    /// Every type whose fields can be selected, each by a shortest way.
    fn places(&self) -> Vec<Place<'a>> {
        let schema = self.schema;
        let mut waiting: VecDeque<Place<'a>> = VecDeque::new();
        for (operation, _) in OPERATIONS {
            if let Some(ty) = schema.root(operation) {
                waiting.push_back(Place { ty, operation, alone: operation == OperationType::Subscription, before: String::new(), after: String::new() });
            }
        }
        let (mut seen, mut places) = (HashSet::new(), Vec::new());
        while let Some(place) = waiting.pop_front() {
            if !seen.insert((place.ty.id(), place.alone)) {
                continue;
            }
            let mut way = |ty: TypeDefinition<'a>, step: String| {
                let Place { operation, before, after, .. } = &place;
                waiting.push_back(Place { ty, operation: *operation, alone: false, before: format!("{before}{step} {{ "), after: format!(" }}{after}") });
            };
            for field in place.ty.fields() {
                let ty = schema.type_definition(field.ty().named());
                if ty.is_composite() {
                    way(ty, format!("{}{}", field.name(), self.arguments(field.arguments(), "", "")));
                }
            }
            for ty in self.beside(&place) {
                way(ty, format!("... on {}", ty.name()));
            }
            places.push(place);
        }
        places
    }

    /// The types that a fragment in `place` can be on.
    fn beside(&self, place: &Place<'a>) -> Vec<TypeDefinition<'a>> {
        let can = |ty: &TypeDefinition<'a>| !place.alone && ty.id() != place.ty.id() && ty.is_composite() && !ty.is_built_in() && overlap(self.schema, place.ty, *ty);
        self.schema.types().iter().filter(can).collect()
    }

    /// The arguments that have to be given, and `value` for the one named `name`.
    fn arguments(&self, defined: List<'a, InputValueDefinition<'a>>, name: &str, value: &str) -> String {
        let least = |argument: InputValueDefinition<'a>| match argument.name() == name {
            true => Some(format!("{name}: {value}")),
            false => argument.is_required().then(|| format!("{}: {}", argument.name(), self.least(argument.ty()))),
        };
        match defined.iter().filter_map(least).collect::<Vec<_>>() {
            given if given.is_empty() => String::new(),
            given => format!("({})", given.join(", ")),
        }
    }

    /// The coordinates of what need not be given, where `at` makes one of a name.
    fn left_out(&self, defined: List<'a, InputValueDefinition<'a>>, at: impl Fn(&str) -> String) -> Vec<String> {
        defined.iter().filter(|input| !input.is_required()).map(|input| at(input.name())).collect()
    }

    /// The least that can be given for a type, and is not null.
    fn least(&self, ty: TypeRef) -> String {
        if ty.is_list() {
            return "[]".to_owned();
        }
        let ty = self.schema.type_definition(ty.named());
        match (ty.kind(), ty.id()) {
            (TypeKind::Enum, _) => ty.values().get(0).expect("an enum has a value").name().to_owned(),
            (TypeKind::InputObject, _) => self.object(ty, "", ""),
            (_, TypeId::INT | TypeId::FLOAT | TypeId::ID) => "1".to_owned(),
            (_, TypeId::BOOLEAN) => "true".to_owned(),
            (_, TypeId::STRING) => "\"x\"".to_owned(),
            _ => "{a: 1}".to_owned(),
        }
    }

    /// An input object with the fields that have to be given, and `value` for the one named
    /// `name`.
    fn object(&self, ty: TypeDefinition<'a>, name: &str, value: &str) -> String {
        if ty.is_one_of() {
            if !name.is_empty() {
                return format!("{{{name}: {value}}}");
            }
            // One that does not lead back here, as the schema is sure to have.
            let ends = |field: &InputValueDefinition<'a>| field.ty().is_list() || self.schema.type_definition(field.ty().named()).kind() != TypeKind::InputObject;
            let fields = ty.input_fields();
            let field = fields.iter().find(ends).or(fields.get(0)).expect("an input object has a field");
            return format!("{{{}: {}}}", field.name(), self.least(field.ty()));
        }
        let arguments = self.arguments(ty.input_fields(), name, value);
        format!("{{{}}}", arguments.trim_start_matches('(').strip_suffix(')').unwrap_or(""))
    }

    /// What can be given where `ty` is expected, one of every kind: a variable of each type that
    /// can stand there, null at every level, each value of an enum, and an input object with
    /// each of its fields.
    fn values(&mut self, ty: TypeRef, has_default: bool, one_of: bool) -> Vec<Value> {
        let named = self.schema.type_definition(ty.named());
        let name = named.name().to_owned();
        let mut values = Vec::new();
        let mut variable = |ty: TypeRef, default: &str| {
            values.push(Value { variable: format!("$v: {}{default}", self.schema.written(ty)), text: "$v".to_owned(), about: vec![name.clone()] });
        };
        if one_of {
            variable(ty.non_null(), "");
        } else {
            variable(ty, "");
            if !ty.is_nullable() {
                variable(ty.or_null(), &format!(" = {}", self.least(ty)));
                if has_default {
                    variable(ty.or_null(), "");
                }
            }
        }
        let depth = ty.depth();
        let listed = |text: &str, depth: u8| format!("{}{text}{}", "[".repeat(depth.into()), "]".repeat(depth.into()));
        for level in (0..=depth).filter(|level| ty.nullable(*level) && !(one_of && *level == 0)) {
            values.push(Value { variable: String::new(), text: listed("null", level), about: Vec::new() });
        }
        let mut inner = Vec::new();
        let mut literal = |variable: String, text: String, more: Vec<String>| inner.push(Value { variable, text, about: [vec![name.clone()], more].concat() });
        match named.kind() {
            TypeKind::Enum => named.values().iter().for_each(|value| literal(String::new(), value.name().to_owned(), vec![format!("{name}.{}", value.name())])),
            TypeKind::InputObject => {
                literal(String::new(), self.object(named, "", ""), self.left_out(named.input_fields(), |field| format!("{name}.{field}")));
                if self.expanded.insert(named.id()) {
                    for field in named.input_fields() {
                        for Value { variable, text, about } in self.values(field.ty(), field.default_value().is_some(), named.is_one_of()) {
                            literal(variable, self.object(named, field.name(), &text), [vec![format!("{name}.{}", field.name())], about].concat());
                        }
                    }
                    if !named.is_one_of() {
                        let all: Vec<String> = named.input_fields().iter().map(|field| format!("{}: {}", field.name(), self.least(field.ty()))).collect();
                        literal(String::new(), format!("{{{}}}", all.join(", ")), Vec::new());
                    }
                }
            }
            _ => literal(String::new(), self.least(TypeRef::new(named.id())), Vec::new()),
        }
        if depth > 0 {
            // One value for a list of it.
            values.push(Value { variable: String::new(), text: self.least(TypeRef::new(named.id())), about: vec![name.clone()] });
        }
        values.extend(inner.into_iter().map(|value| Value { text: listed(&value.text, depth), ..value }));
        values
    }

    fn at(&mut self, place: &Place<'a>) {
        let Place { ty, operation, before, after, .. } = place;
        let name = ty.name();
        let called = OPERATIONS.iter().find(|(known, _)| known == operation).expect("there are three").1.to_owned();
        let text = |variable: &str, selected: &str| format!("{operation}{} {{ {before}{selected}{after} }}", braced(variable));
        if !place.alone {
            self.ask(vec![called.clone(), name.to_owned()], text("", "__typename"));
        }
        for field in ty.fields() {
            let at = format!("{name}.{}", field.name());
            let returns = self.schema.type_definition(field.ty().named());
            let inside = if returns.is_composite() { " { __typename }" } else { "" };
            let select = |arguments: String| format!("{}{arguments}{inside}", field.name());
            let mut about = self.left_out(field.arguments(), |argument| format!("{at}({argument}:)"));
            about.extend([&called, name, &at, returns.name()].map(str::to_owned));
            self.ask(about, text("", &select(self.arguments(field.arguments(), "", ""))));
            for argument in field.arguments() {
                if let Some(inside) = self.inside(argument).filter(|_| self.any.is_none()) {
                    self.any = Some(text("%v", &select(self.arguments(field.arguments(), argument.name(), &inside))));
                }
                for value in self.values(argument.ty(), argument.default_value().is_some(), false) {
                    let about = [vec![format!("{at}({}:)", argument.name())], value.about].concat();
                    self.ask(about, text(&value.variable, &select(self.arguments(field.arguments(), argument.name(), &value.text))));
                }
            }
        }
        for on in self.beside(place) {
            self.ask(vec![name.to_owned(), on.name().to_owned()], text("", &format!("... on {} {{ __typename }}", on.name())));
        }
        for object in ty.possible_types() {
            for (one, other) in ty.fields().iter().filter_map(|field| Some((field, object.field(field.name())?))).filter(|(one, other)| one.ty() == other.ty()) {
                // The same arguments for both: what either needs.
                let needed = other.arguments().iter().filter(|argument| argument.is_required() || one.argument(argument.name()).is_some_and(|one| one.is_required()));
                let given = needed.map(|argument| format!("{}: {}", argument.name(), self.least(argument.ty()))).collect::<Vec<_>>().join(", ");
                let inside = if self.schema.type_definition(one.ty().named()).is_composite() { " { __typename }" } else { "" };
                let selected = format!("{}{}{inside}", one.name(), braced(&given));
                let about = [name, object.name()].map(|ty| format!("{ty}.{}", one.name())).to_vec();
                self.ask(about, text("", &format!("{selected} ... on {} {{ {selected} }}", object.name())));
            }
        }
    }

    /// Everything of `directive` at `location`, if there is an operation with such a place.
    fn directive(&mut self, directive: DirectiveDefinition<'a>, location: DirectiveLocation) {
        let Some(place) = self.place_of(location) else { return };
        let at = format!("@{}", directive.name());
        let asked = |about: Vec<String>, variable: &str, applied: &str| Asked {
            about: [about, vec![format!("{at} on {location}")]].concat(),
            text: place.replace("%v", &braced(variable)).replace("%d", applied),
            constant: !place.contains("%v"),
        };
        let once = format!("{at}{}", self.arguments(directive.arguments(), "", ""));
        let mut about = self.left_out(directive.arguments(), |argument| format!("{at}({argument}:)"));
        about.push(at.clone());
        self.asked.push(asked(about, "", &once));
        if directive.is_repeatable() {
            self.asked.push(asked(vec![at.clone()], "", &format!("{once} {once}")));
        }
        for argument in directive.arguments() {
            if let Some(inside) = self.inside(argument).filter(|_| self.any.is_none() && place.contains("%v")) {
                self.any = Some(asked(Vec::new(), "%v", &format!("{at}{}", self.arguments(directive.arguments(), argument.name(), &inside))).text);
            }
            for value in self.values(argument.ty(), argument.default_value().is_some(), false) {
                if value.variable.is_empty() || place.contains("%v") {
                    let about = [vec![format!("{at}({}:)", argument.name())], value.about].concat();
                    self.asked.push(asked(about, &value.variable, &format!("{at}{}", self.arguments(directive.arguments(), argument.name(), &value.text))));
                }
            }
        }
    }

    /// A value for `argument` with the variable `$v` inside, if it is of a custom scalar.
    fn inside(&self, argument: InputValueDefinition<'a>) -> Option<String> {
        let ty = self.schema.type_definition(argument.ty().named());
        let depth = argument.ty().depth().into();
        (ty.kind() == TypeKind::Scalar && !ty.is_built_in()).then(|| format!("{}{{it: $v}}{}", "[".repeat(depth), "]".repeat(depth)))
    }

    /// A variable of each type that can be given, inside a value of a custom scalar, where any
    /// can stand. Each value of the type is given as its default, in which no variable can be.
    fn inside_custom_scalars(&mut self) {
        let Some(any) = self.any.take() else { return };
        for ty in self.schema.types().iter().filter(|ty| ty.is_input() && !ty.is_built_in()) {
            let about = vec![ty.name().to_owned()];
            self.asked.push(Asked { about, text: any.replace("%v", &format!("$v: {}", ty.name())), constant: true });
            for value in self.values(TypeRef::new(ty.id()), false, false).into_iter().filter(|value| value.variable.is_empty()) {
                let text = any.replace("%v", &format!("$v: {} = {}", ty.name(), value.text));
                self.asked.push(Asked { about: value.about, text, constant: true });
            }
        }
    }

    /// For each type that subscriptions do not start at an object of: a fragment on it beside the
    /// one field of a subscription, in one on a type that they do. It applies to nothing.
    fn beside_the_root_of_subscriptions(&mut self) {
        let schema = self.schema;
        let Some((root, field)) = schema.root(OperationType::Subscription).and_then(|root| Some((root, root.fields().get(0)?))) else { return };
        let selected = |field: FieldDefinition<'a>| {
            let inside = if schema.type_definition(field.ty().named()).is_composite() { " { __typename }" } else { "" };
            format!("{}{}{inside}", field.name(), self.arguments(field.arguments(), "", ""))
        };
        let (of, others): (Vec<_>, Vec<_>) = schema.types().iter().filter(|ty| ty.is_abstract()).partition(|ty| ty.is_possible(root.id()));
        let mut asked = Vec::new();
        for other in others {
            let Some(of) = of.iter().find(|of| overlap(schema, **of, other)) else { continue };
            let inside = other.fields().get(0).map_or("__typename".to_owned(), selected);
            asked.push((other.name().to_owned(), format!("subscription {{ {} ... on {} {{ ... on {} {{ other: {inside} }} }} }}", selected(field), of.name(), other.name())));
        }
        asked.into_iter().for_each(|(about, text)| self.ask(vec![about], text));
    }

    /// A document with a place for a directive at `location`, which is `%d` in it, and one for the
    /// definition of a variable, `%v`, if the directive can be given one.
    fn place_of(&self, location: DirectiveLocation) -> Option<String> {
        let schema = self.schema;
        let query = schema.query_type().name();
        Some(match location {
            DirectiveLocation::Query => "query%v %d { __typename }".to_owned(),
            DirectiveLocation::Mutation => schema.root(OperationType::Mutation).map(|_| "mutation%v %d { __typename }".to_owned())?,
            DirectiveLocation::Subscription => {
                let field = schema.root(OperationType::Subscription)?.fields().get(0)?;
                let inside = if schema.type_definition(field.ty().named()).is_composite() { " { __typename }" } else { "" };
                format!("subscription%v %d {{ {}{}{inside} }}", field.name(), self.arguments(field.arguments(), "", ""))
            }
            DirectiveLocation::Field => "query%v { __typename %d }".to_owned(),
            DirectiveLocation::InlineFragment => "query%v { ... %d { __typename } }".to_owned(),
            DirectiveLocation::FragmentSpread => format!("query%v {{ ...F %d }} fragment F on {query} {{ __typename }}"),
            DirectiveLocation::FragmentDefinition => format!("query%v {{ ...F }} fragment F on {query} %d {{ __typename }}"),
            DirectiveLocation::VariableDefinition => "query($c: Boolean! %d) { __typename @skip(if: $c) }".to_owned(),
            _ => return None,
        })
    }
}

// ---- Directives in a document -----------------------------------------------------------

/// `text` with directives of the schema's own applied here and there, where they can be.
pub fn decorated(schema: &Schema, text: &str, random: &mut Random) -> String {
    let document = parse(text);
    // Where the braces of a selection set open. No comment of a document has one.
    let opens = |set: syntax::SelectionSet<'_>| text[..set.get(0).expect("a set has a selection").span().start as usize].rfind('{').expect("a set has braces");
    let mut places: Vec<(usize, DirectiveLocation)> = Vec::new();
    let mut open = Vec::new();
    for definition in document.definitions() {
        match definition {
            syntax::Definition::Operation(operation) => {
                let location = match operation.operation_type() {
                    OperationType::Query => DirectiveLocation::Query,
                    OperationType::Mutation => DirectiveLocation::Mutation,
                    OperationType::Subscription => DirectiveLocation::Subscription,
                };
                places.push((opens(operation.selection_set()), location));
                places.extend(operation.variable_definitions().iter().map(|variable| (variable.span().end as usize, DirectiveLocation::VariableDefinition)));
                open.push(operation.selection_set());
            }
            syntax::Definition::Fragment(fragment) => {
                places.push((opens(fragment.selection_set()), DirectiveLocation::FragmentDefinition));
                open.push(fragment.selection_set());
            }
            _ => panic!("the document has operations and fragments"),
        }
    }
    while let Some(set) = open.pop() {
        for selection in set {
            match selection {
                syntax::Selection::Field(field) => {
                    places.push((field.selection_set().map_or(field.span().end as usize, opens), DirectiveLocation::Field));
                    open.extend(field.selection_set());
                }
                syntax::Selection::FragmentSpread(spread) => places.push((spread.span().end as usize, DirectiveLocation::FragmentSpread)),
                syntax::Selection::InlineFragment(fragment) => {
                    places.push((opens(fragment.selection_set()), DirectiveLocation::InlineFragment));
                    open.push(fragment.selection_set());
                }
            }
        }
    }
    // From the end, so that what comes before keeps its place.
    places.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut text = text.to_owned();
    for (at, location) in places {
        for directive in schema.directive_definitions().iter().filter(|directive| !directive.is_built_in() && directive.allows(location)) {
            if !random.once_in(3) {
                continue;
            }
            let given = directive.arguments().iter().filter(|argument| argument.is_required() || random.maybe()).collect::<Vec<_>>();
            let given: Vec<String> = given.iter().map(|argument| format!("{}: {}", argument.name(), constant(schema, argument.ty(), 1, random))).collect();
            text.insert_str(at, &format!(" @{}{} ", directive.name(), braced(&given.join(", "))));
        }
    }
    text
}

// ---- What an operation touches ----------------------------------------------------------

/// The things of a schema that an operation has to do with: every one that it names, and what
/// decides how it is planned. It is more than is needed here and there, and never less.
pub struct Touched<'a> {
    schema: &'a Schema,
    /// `queries`, `mutations` or `subscriptions`.
    operation: &'static str,
    /// Types and directives by their names, and fields by their coordinates.
    things: BTreeSet<String>,
}

impl<'a> Touched<'a> {
    pub fn by(schema: &'a Schema, operation: Operation<'_>) -> Touched<'a> {
        let called = OPERATIONS.iter().find(|(known, _)| *known == operation.operation_type()).expect("there are three").1;
        let mut touched = Touched { schema, operation: called, things: BTreeSet::new() };
        for variable in operation.variables() {
            touched.given(variable.ty());
        }
        operation.directives().for_each(|directive| touched.directive(schema.directive_definition(directive.definition())));
        touched.got(schema.type_definition(operation.root_type()));
        touched.set(operation.selection_set(), &mut HashSet::new());
        // What is applied where a variable or a fragment is defined is not in what was bound.
        for directive in schema
            .directive_definitions()
            .iter()
            .filter(|directive| directive.allows(DirectiveLocation::VariableDefinition) && !operation.variables().is_empty() || directive.allows(DirectiveLocation::FragmentDefinition))
        {
            touched.directive(directive);
        }
        touched
    }

    /// Whether `change` is about something of this.
    pub fn is(&self, change: &Change) -> bool {
        let Some(coordinate) = change.coordinate() else { return change.message().contains(self.operation) };
        let field = coordinate.split('(').next().expect("there is a first part");
        let head = field.split('.').next().expect("there is a first part");
        // What is given is known as a whole, and of the rest each field.
        let whole = head.starts_with('@') || self.schema.type_named(head).is_some_and(TypeDefinition::is_input);
        self.things.contains(if whole { head } else { field })
    }

    fn given(&mut self, ty: TypeRef) {
        let ty = self.schema.type_definition(ty.named());
        if self.things.insert(ty.name().to_owned()) {
            ty.input_fields().iter().for_each(|field| self.given(field.ty()));
        }
    }

    fn got(&mut self, ty: TypeDefinition<'_>) {
        self.things.insert(ty.name().to_owned());
        self.things.extend(ty.possible_types().iter().map(|possible| possible.name().to_owned()));
    }

    fn directive(&mut self, directive: DirectiveDefinition<'_>) {
        self.things.insert(format!("@{}", directive.name()));
        directive.arguments().iter().for_each(|argument| self.given(argument.ty()));
    }

    fn set(&mut self, set: SelectionSet<'_>, seen: &mut HashSet<u32>) {
        let schema = self.schema;
        if !seen.insert(set.id()) {
            return;
        }
        let parent = schema.type_definition(set.parent());
        self.got(parent);
        for selection in set.selections() {
            match selection {
                Selection::Field(selected) => {
                    let name = schema.field(selected.definition()).name();
                    // Each object type has a field of its own where an interface is selected from.
                    for field in parent.possible_types().iter().chain([parent]).filter_map(|ty| ty.field(name)) {
                        self.things.insert(format!("{}.{name}", field.parent().name()));
                        field.arguments().iter().for_each(|argument| self.given(argument.ty()));
                        self.got(schema.type_definition(field.ty().named()));
                    }
                    selected.directives().for_each(|directive| self.directive(schema.directive_definition(directive.definition())));
                    if let Some(set) = selected.selection_set() {
                        self.set(set, seen);
                    }
                }
                Selection::Fragment(fragment) => {
                    self.got(schema.type_definition(fragment.on()));
                    fragment.directives().for_each(|directive| self.directive(schema.directive_definition(directive.definition())));
                    self.set(fragment.selection_set(), seen);
                }
            }
        }
    }
}

// ---- Two bindings of one document -------------------------------------------------------

/// What an operation selects of another type in the second schema, if it does: a field whose type
/// is another, other than by being null less often, or an operation that starts elsewhere. Both
/// sets are of one document.
pub fn of_another_type(first: (&Schema, &OperationSet), second: (&Schema, &OperationSet)) -> Option<String> {
    let (one, other) = (first.1.operation(None).expect("there is one operation"), second.1.operation(None).expect("there is one operation"));
    if let Some(different) = other_type((first.0, TypeRef::new(one.root_type())), (second.0, TypeRef::new(other.root_type()))) {
        return Some(format!("the operation starts at {different}"));
    }
    other_selection(first.0, one.selection_set(), second.0, other.selection_set(), &mut HashSet::new())
}

fn other_type((first, was): (&Schema, TypeRef), (second, is): (&Schema, TypeRef)) -> Option<String> {
    let (old, new) = (first.type_definition(was.named()), second.type_definition(is.named()));
    let loose = (0..=was.depth()).any(|level| is.nullable(level) && !was.nullable(level));
    let other = old.name() != new.name() || old.kind() != new.kind() || was.depth() != is.depth() || loose;
    other.then(|| format!("`{}`, {:?}, and was at `{}`, {:?}", second.written(is), new.kind(), first.written(was), old.kind()))
}

fn other_selection(first: &Schema, one: SelectionSet<'_>, second: &Schema, other: SelectionSet<'_>, seen: &mut HashSet<u32>) -> Option<String> {
    assert_eq!((one.id(), one.selections().len()), (other.id(), other.selections().len()), "both are of one document");
    if !seen.insert(one.id()) {
        return None;
    }
    one.selections().zip(other.selections()).find_map(|(one, other)| match (one, other) {
        (Selection::Field(one), Selection::Field(other)) => {
            let (was, is) = (first.field(one.definition()), second.field(other.definition()));
            let different = other_type((first, was.ty()), (second, is.ty())).map(|different| format!("`{}` is {different}", one.key()));
            different.or_else(|| other_selection(first, one.selection_set()?, second, other.selection_set()?, seen))
        }
        (Selection::Fragment(one), Selection::Fragment(other)) => other_selection(first, one.selection_set(), second, other.selection_set(), seen),
        _ => panic!("both are of one document"),
    })
}
