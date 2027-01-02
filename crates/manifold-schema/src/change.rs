//! What is different between two schemas, for the clients of the first.

use std::collections::HashSet;
use std::fmt;

use manifold_syntax::{DirectiveLocation, OperationType, TypeKind};

use crate::build::article;
use crate::schema::*;
use crate::ty::{TypeId, TypeRef};
use crate::value::Value;

/// What a change does to a client of the schema that was there before.
///
/// It is said for every operation that was valid, and for no one client: the schema does not
/// know which operations its clients send.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Impact {
    /// Nothing. An operation that was valid is valid, means what it meant, and is answered
    /// with what it could be answered with before. What was added is in reach of new
    /// operations only, and a description or a deprecation is for who writes them.
    Safe,
    /// Every operation that was valid is valid, and one of them may be answered with
    /// something that could not come before, or mean something else: an enum has a new
    /// value, an interface or a union a new object type, an argument another default.
    Dangerous,
    /// An operation that was valid is refused, or is answered with a value of another type.
    Breaking,
}

impl fmt::Display for Impact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Impact::Safe => "safe",
            Impact::Dangerous => "dangerous",
            Impact::Breaking => "breaking",
        })
    }
}

/// One difference between two schemas ([`Schema::changes_to`]).
///
/// Written with `{}` it is what it does and what it is: `breaking: field `User.name` is gone`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    impact: Impact,
    coordinate: Option<String>,
    message: String,
}

impl Change {
    /// What it does to a client of the first schema.
    pub fn impact(&self) -> Impact {
        self.impact
    }

    /// What is different, by its coordinate in the schema: `User` for a type, `User.name` for
    /// a field, an input field or an enum value, `User.posts(first:)` for an argument, `@key`
    /// and `@key(fields:)` for a directive and its argument. `None` for what is different
    /// about the schema itself: where its operations start, and its description.
    pub fn coordinate(&self) -> Option<&str> {
        self.coordinate.as_deref()
    }

    /// What is different about it, in a sentence that names it.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.impact, self.message)
    }
}

impl Schema {
    /// Every difference between this schema and `next`, each with what it does to a client
    /// of this one: none if the two say the same. The order of types, of fields and of
    /// anything else that has a name is no difference; that of the directives applied to one
    /// thing is.
    ///
    /// For a server that takes the place of another, or the next version of one: the schema
    /// that clients depend on is kept as a text, and a test says that the schema of the code
    /// breaks none of them.
    ///
    /// ```
    /// use manifold_schema::{Impact, Schema};
    ///
    /// let contract: Schema = "
    ///     type Query { user(id: ID!): User }
    ///     type User { name: String  role: Role! }
    ///     enum Role { ADMIN  GUEST }
    /// ".parse()?;
    /// let schema: Schema = "
    ///     type Query { user(id: ID!, now: Boolean): User }
    ///     type User { role: Role!  name: String! }
    ///     enum Role { ADMIN  GUEST  ROBOT }
    /// ".parse()?;
    ///
    /// let changes = contract.changes_to(&schema);
    /// assert!(changes.iter().all(|change| change.impact() < Impact::Breaking), "{changes:#?}");
    ///
    /// let changes: Vec<String> = changes.iter().map(|change| change.to_string()).collect();
    /// assert_eq!(changes, [
    ///     "safe: argument `Query.user(now:)` is new",
    ///     "safe: field `User.name` is of type `String!`, and was of type `String`",
    ///     "dangerous: value `Role.ROBOT` is new",
    /// ]);
    /// # Ok::<(), manifold_schema::ErrorList>(())
    /// ```
    ///
    /// What a change does is judged by the type system, and by nothing that is known of the
    /// clients. A value taken out of an enum breaks them only if they can give one, and a new
    /// one is dangerous only if they can get it: an enum may be read only, or written only.
    /// Where it cannot be told whether an operation minds, as with a type that nothing leads
    /// to, the change is said to do more than it does. What introspection answers does not
    /// count.
    ///
    /// Three cases are passed over, in which an operation that was valid is refused and the
    /// change is not said to be breaking. To say so of them would be to say it of changes that
    /// hardly ever break anything:
    ///
    /// - A field becomes non-null, which is safe, and an operation selects it beside a nullable
    ///   field of another type under one name: of its interface, say, or of another object type.
    /// - A value is gone from an enum that is only read, which is safe, and an operation gives it
    ///   all the same: as a variable inside a value of a custom scalar, which takes any.
    /// - The type that subscriptions start at is of an interface or a union that it was not of,
    ///   which is dangerous, and a fragment on that one, which applied to nothing, has a second
    ///   root field.
    pub fn changes_to(&self, next: &Schema) -> Vec<Change> {
        let mut comparison = Comparison { old: self, new: next, reach: Reach::of(self), changes: Vec::new() };
        comparison.schemas();
        comparison.changes
    }
}

/// Which named types the clients of a schema give values of, and which they get values of.
struct Reach {
    given: HashSet<TypeId>,
    got: HashSet<TypeId>,
}

impl Reach {
    fn of(schema: &Schema) -> Reach {
        let (mut given, mut got) = (HashSet::new(), HashSet::new());
        for ty in schema.types().iter().filter(|ty| !ty.is_built_in()) {
            for field in ty.fields() {
                got.insert(field.ty().named());
                given.extend(field.arguments().iter().map(|argument| argument.ty().named()));
            }
            given.extend(ty.input_fields().iter().map(|field| field.ty().named()));
        }
        for directive in schema.directive_definitions().iter().filter(|directive| is_for_clients(*directive)) {
            given.extend(directive.arguments().iter().map(|argument| argument.ty().named()));
        }
        Reach { given, got }
    }
}

/// Whether a directive can be applied at `location` by who writes an operation: the others
/// are for who writes a schema.
fn is_in_operations(location: DirectiveLocation) -> bool {
    use DirectiveLocation::*;
    matches!(location, Query | Mutation | Subscription | Field | FragmentDefinition | FragmentSpread | InlineFragment | VariableDefinition)
}

fn is_for_clients(directive: DirectiveDefinition<'_>) -> bool {
    directive.locations().any(is_in_operations)
}

/// What a type is called by its kind in a message.
pub(crate) fn called(ty: TypeDefinition<'_>) -> &'static str {
    match ty.kind() {
        TypeKind::Scalar => "scalar",
        TypeKind::Object => "type",
        TypeKind::Interface => "interface",
        TypeKind::Union => "union",
        TypeKind::Enum => "enum",
        TypeKind::InputObject => "input object",
    }
}

/// What a thing with a name is in both schemas, as what is compared of every such thing.
struct Said<'a> {
    description: Option<&'a str>,
    deprecation: Option<&'a str>,
    directives: List<'a, Directive<'a>>,
}

macro_rules! said {
    ($thing:expr) => {
        Said { description: $thing.description(), deprecation: $thing.deprecation(), directives: $thing.directives() }
    };
}

struct Comparison<'a> {
    old: &'a Schema,
    new: &'a Schema,
    /// What the clients of the first schema give and get.
    reach: Reach,
    changes: Vec<Change>,
}

impl<'a> Comparison<'a> {
    fn change(&mut self, impact: Impact, coordinate: &str, message: String) {
        self.changes.push(Change { impact, coordinate: Some(coordinate.to_owned()), message });
    }

    fn schemas(&mut self) {
        let (old, new) = (self.old, self.new);
        for (operation, called) in [(OperationType::Query, "queries"), (OperationType::Mutation, "mutations"), (OperationType::Subscription, "subscriptions")] {
            let (impact, message) = match (old.root(operation), new.root(operation)) {
                (Some(was), Some(is)) if was.name() != is.name() => (Impact::Breaking, format!("{called} start at `{}`, and started at `{}`", is.name(), was.name())),
                (Some(_), None) => (Impact::Breaking, format!("there are no {called} any more")),
                (None, Some(is)) => (Impact::Safe, format!("there are {called} now, which start at `{}`", is.name())),
                _ => continue,
            };
            self.changes.push(Change { impact, coordinate: None, message });
        }
        if let Some(message) = described("the schema", old.description(), new.description()) {
            self.changes.push(Change { impact: Impact::Safe, coordinate: None, message });
        }
        if !are_applied_alike(old.directives(), new.directives()) {
            self.changes.push(Change { impact: Impact::Safe, coordinate: None, message: "the schema has other directives applied to it".to_owned() });
        }

        // What the specification defines is the same in both, but for what is applied to it.
        for was in old.types().iter().filter(|ty| ty.is_built_in()) {
            let Some(is) = new.type_named(was.name()) else { continue };
            self.applied(was.name(), &format!("{} `{}`", called(was), was.name()), was.directives(), is.directives());
        }
        for was in old.directive_definitions().iter().filter(|directive| directive.is_built_in()) {
            let (name, Some(is)) = (format!("@{}", was.name()), new.directive_named(was.name())) else { continue };
            self.applied(&name, &format!("directive `{name}`"), was.directives(), is.directives());
        }

        for was in old.types().iter().filter(|ty| !ty.is_built_in()) {
            match new.type_named(was.name()) {
                Some(is) => self.types(was, is),
                None => self.change(Impact::Breaking, was.name(), format!("{} `{}` is gone", called(was), was.name())),
            }
        }
        for is in new.types().iter().filter(|ty| !ty.is_built_in() && old.type_named(ty.name()).is_none()) {
            self.change(Impact::Safe, is.name(), format!("{} `{}` is new", called(is), is.name()));
        }

        for was in old.directive_definitions().iter().filter(|directive| !directive.is_built_in()) {
            let name = format!("@{}", was.name());
            match new.directive_named(was.name()) {
                Some(is) => self.directives(was, is, &name),
                None => self.change(for_clients(was, Impact::Breaking), &name, format!("directive `{name}` is gone")),
            }
        }
        for is in new.directive_definitions().iter().filter(|directive| !directive.is_built_in() && old.directive_named(directive.name()).is_none()) {
            let name = format!("@{}", is.name());
            self.change(Impact::Safe, &name, format!("directive `{name}` is new"));
        }
    }

    /// Two types of one name.
    fn types(&mut self, was: TypeDefinition<'a>, is: TypeDefinition<'a>) {
        let name = was.name();
        if was.kind() != is.kind() {
            let kind = |ty: TypeDefinition<'_>| article(ty.kind());
            // Nothing that the one has can be found in the other.
            return self.change(Impact::Breaking, name, format!("`{name}` is {}, and was {}", kind(is), kind(was)));
        }
        let what = format!("{} `{name}`", called(was));
        self.said(
            name,
            &what,
            Said { description: was.description(), deprecation: None, directives: was.directives() },
            Said { description: is.description(), deprecation: None, directives: is.directives() },
        );

        if was.is_abstract() {
            // What a fragment can be on, and what an answer can be: the members of a union and
            // the object types that implement an interface are one thing to a client. An
            // object type that is gone, or new, is so by itself as well.
            let union = was.kind() == TypeKind::Union;
            for object in was.possible_types() {
                let gone = match self.new.type_named(object.name()) {
                    Some(object) => !is.is_possible(object.id()),
                    None => false,
                };
                if gone {
                    self.change(
                        Impact::Breaking,
                        name,
                        format!("type `{}` {} any more", object.name(), if union { format!("is not in {what}") } else { format!("does not implement {what}") }),
                    );
                }
            }
            for object in is.possible_types() {
                if !was.possible_types().iter().any(|known| known.name() == object.name()) {
                    self.change(Impact::Dangerous, name, format!("type `{}` {} {what} now", object.name(), if union { "is in" } else { "implements" }));
                }
            }
        }
        if was.kind() == TypeKind::Interface {
            // No operation can tell what an interface says it implements: its object types have
            // to say the same.
            let (before, after) = (names(was.interfaces()), names(is.interfaces()));
            for interface in before.difference(&after).filter(|interface| self.new.type_named(interface).is_some()) {
                self.changes.push(Change { impact: Impact::Safe, coordinate: Some(name.to_owned()), message: format!("{what} does not implement `{interface}` any more") });
            }
            for interface in after.difference(&before).filter(|interface| self.old.type_named(interface).is_some()) {
                self.changes.push(Change { impact: Impact::Safe, coordinate: Some(name.to_owned()), message: format!("{what} implements `{interface}` now") });
            }
        }

        for field in was.fields() {
            let at = format!("{name}.{}", field.name());
            match is.field(field.name()) {
                Some(now) => self.fields(field, now, &at),
                None => self.change(Impact::Breaking, &at, format!("field `{at}` is gone")),
            }
        }
        for field in is.fields().iter().filter(|field| was.field(field.name()).is_none()) {
            let at = format!("{name}.{}", field.name());
            self.change(Impact::Safe, &at, format!("field `{at}` is new"));
        }

        let (given, got) = (self.reach.given.contains(&was.id()), self.reach.got.contains(&was.id()));
        for value in was.values() {
            let at = format!("{name}.{}", value.name());
            match is.value(value.name()) {
                Some(now) => self.said(&at, &format!("value `{at}`"), said!(value), said!(now)),
                None => self.change(if given { Impact::Breaking } else { Impact::Safe }, &at, format!("value `{at}` is gone")),
            }
        }
        for value in is.values().iter().filter(|value| was.value(value.name()).is_none()) {
            let at = format!("{name}.{}", value.name());
            self.change(if got { Impact::Dangerous } else { Impact::Safe }, &at, format!("value `{at}` is new"));
        }

        match (was.is_one_of(), is.is_one_of()) {
            (false, true) => self.change(Impact::Breaking, name, format!("{what} is given exactly one field, and was given any number")),
            (true, false) => self.change(Impact::Safe, name, format!("{what} is given any number of fields, and was given exactly one")),
            _ => {}
        }
        for field in was.input_fields() {
            let at = format!("{name}.{}", field.name());
            match is.input_field(field.name()) {
                Some(now) => self.inputs(field, now, &at, "input field", Impact::Breaking),
                None => self.change(Impact::Breaking, &at, format!("input field `{at}` is gone")),
            }
        }
        for field in is.input_fields().iter().filter(|field| was.input_field(field.name()).is_none()) {
            self.new_input(field, &format!("{name}.{}", field.name()), "input field", Impact::Breaking);
        }

        match (was.specified_by_url(), is.specified_by_url()) {
            (Some(was), Some(is)) if was != is => self.change(Impact::Dangerous, name, format!("{what} is specified by {is:?}, and was by {was:?}")),
            (Some(_), None) => self.change(Impact::Safe, name, format!("{what} does not say any more where it is specified")),
            (None, Some(is)) => self.change(Impact::Safe, name, format!("{what} is specified by {is:?} now")),
            _ => {}
        }
    }

    /// Two fields of one name, of an object or interface type.
    fn fields(&mut self, was: FieldDefinition<'a>, is: FieldDefinition<'a>, at: &str) {
        let what = format!("field `{at}`");
        // What is got may be of a type that says more: one that is non-null where the other
        // may be null.
        self.typed(at, &what, was.ty(), is.ty(), Impact::Breaking, |was, is| is.non_null_where(was));
        let argument_at = |argument: InputValueDefinition<'_>| format!("{at}({}:)", argument.name());
        for argument in was.arguments() {
            let at = argument_at(argument);
            match is.argument(argument.name()) {
                Some(now) => self.inputs(argument, now, &at, "argument", Impact::Breaking),
                None => self.change(Impact::Breaking, &at, format!("argument `{at}` is gone")),
            }
        }
        for argument in is.arguments().iter().filter(|argument| was.argument(argument.name()).is_none()) {
            self.new_input(argument, &argument_at(argument), "argument", Impact::Breaking);
        }
        self.said(at, &what, said!(was), said!(is));
    }

    /// Two arguments, or two fields of an input object, of one name. `breaking` is what a
    /// change does that refuses what was given: less than that for what no client gives.
    fn inputs(&mut self, was: InputValueDefinition<'a>, is: InputValueDefinition<'a>, at: &str, called: &str, breaking: Impact) {
        let what = format!("{called} `{at}`");
        // What is given may be taken by a type that asks less.
        self.typed(at, &what, was.ty(), is.ty(), breaking, |was, is| was.non_null_where(is));
        self.defaults(was, is, at, &what, breaking);
        self.said(at, &what, said!(was), said!(is));
    }

    fn defaults(&mut self, was: InputValueDefinition<'a>, is: InputValueDefinition<'a>, at: &str, what: &str, breaking: Impact) {
        // What leaves it out means another value than it did, unless it could not be left out.
        let other = if breaking == Impact::Breaking { Impact::Dangerous } else { Impact::Safe };
        let (impact, message) = match (was.default_value(), is.default_value()) {
            (None, None) => return,
            (Some(before), Some(after)) => {
                // One value can be written in several ways, and its fields be in another order in
                // the schema that is new. So what the first schema made of its default is given to
                // the second, and compared there. Two that are written the same are the same: what
                // they leave out of an input object is a change of that, where it is one.
                let made = |schema: &Schema, value: &Value, ty| schema.coerce(value, ty, &|_| None).ok().flatten();
                let given = made(self.old, before, was.ty()).and_then(|before| made(self.new, &before, is.ty()));
                if before == after || given.is_some_and(|given| Some(given) == made(self.new, after, is.ty())) {
                    return;
                }
                (other, format!("{what} is `{after}` where it is not given, and was `{before}`"))
            }
            (Some(before), None) if is.is_required() => (breaking, format!("{what} has to be given, and was `{before}` where it was not")),
            (Some(before), None) => (other, format!("{what} has no default any more, which was `{before}`")),
            (None, Some(after)) if was.is_required() => (Impact::Safe, format!("{what} need not be given, and is `{after}` then")),
            (None, Some(after)) => (other, format!("{what} is `{after}` where it is not given, and had no default")),
        };
        self.change(impact, at, message);
    }

    fn new_input(&mut self, input: InputValueDefinition<'a>, at: &str, called: &str, breaking: Impact) {
        match input.is_required() {
            true => self.change(breaking, at, format!("{called} `{at}` is new, and has to be given")),
            false => self.change(Impact::Safe, at, format!("{called} `{at}` is new")),
        }
    }

    /// The types of two things of one name, which are of the same named type under the same
    /// lists, or else every client is broken; `holds` says whether one that differs in where
    /// it is null is good for what the other was good for.
    fn typed(&mut self, at: &str, what: &str, was: TypeRef, is: TypeRef, breaking: Impact, holds: impl Fn(Levels, Levels) -> bool) {
        let (before, after) = (self.old.written(was).to_string(), self.new.written(is).to_string());
        if before == after {
            return;
        }
        let named = |schema: &'a Schema, ty: TypeRef| schema.type_definition(ty.named()).name();
        let alike = named(self.old, was) == named(self.new, is) && was.depth() == is.depth() && holds(Levels(was), Levels(is));
        self.change(if alike { Impact::Safe } else { breaking }, at, format!("{what} is of type `{after}`, and was of type `{before}`"));
    }

    /// Two directives of one name, called `name`.
    fn directives(&mut self, was: DirectiveDefinition<'a>, is: DirectiveDefinition<'a>, name: &str) {
        let what = format!("directive `{name}`");
        for location in was.locations().filter(|location| !is.allows(*location)) {
            let impact = if is_in_operations(location) { Impact::Breaking } else { Impact::Safe };
            self.change(impact, name, format!("{what} cannot be applied to {location} any more"));
        }
        for location in is.locations().filter(|location| !was.allows(*location)) {
            self.change(Impact::Safe, name, format!("{what} can be applied to {location} now"));
        }
        match (was.is_repeatable(), is.is_repeatable()) {
            (true, false) => self.change(for_clients(was, Impact::Breaking), name, format!("{what} cannot be repeated any more")),
            (false, true) => self.change(Impact::Safe, name, format!("{what} can be repeated now")),
            _ => {}
        }
        let breaking = for_clients(was, Impact::Breaking);
        for argument in was.arguments() {
            let at = format!("{name}({}:)", argument.name());
            match is.argument(argument.name()) {
                Some(now) => self.inputs(argument, now, &at, "argument", breaking),
                None => self.change(breaking, &at, format!("argument `{at}` is gone")),
            }
        }
        for argument in is.arguments().iter().filter(|argument| was.argument(argument.name()).is_none()) {
            self.new_input(argument, &format!("{name}({}:)", argument.name()), "argument", breaking);
        }
        self.said(name, &what, said!(was), said!(is));
    }

    /// What is said of a thing and changes nothing for an operation.
    fn said(&mut self, at: &str, what: &str, was: Said<'a>, is: Said<'a>) {
        match (was.deprecation, is.deprecation) {
            (None, Some("")) => self.change(Impact::Safe, at, format!("{what} is deprecated now, with no reason")),
            (None, Some(reason)) => self.change(Impact::Safe, at, format!("{what} is deprecated now, for this reason: {reason}")),
            (Some(_), None) => self.change(Impact::Safe, at, format!("{what} is not deprecated any more")),
            (Some(was), Some("")) if !was.is_empty() => self.change(Impact::Safe, at, format!("{what} is deprecated with no reason now")),
            (Some(was), Some(is)) if was != is => self.change(Impact::Safe, at, format!("{what} is deprecated for another reason now: {is}")),
            _ => {}
        }
        if let Some(message) = described(what, was.description, is.description) {
            self.change(Impact::Safe, at, message);
        }
        self.applied(at, what, was.directives, is.directives);
    }

    fn applied(&mut self, at: &str, what: &str, was: List<'a, Directive<'a>>, is: List<'a, Directive<'a>>) {
        if !are_applied_alike(was, is) {
            self.change(Impact::Safe, at, format!("{what} has other directives applied to it"));
        }
    }
}

/// What a change of `directive` does that is `breaking` for who applies it: nothing to a
/// client, if it is for schemas only.
fn for_clients(directive: DirectiveDefinition<'_>, breaking: Impact) -> Impact {
    if is_for_clients(directive) { breaking } else { Impact::Safe }
}

/// What is different between two descriptions of `what`, if anything is.
fn described(what: &str, was: Option<&str>, is: Option<&str>) -> Option<String> {
    match (was, is) {
        (None, Some(_)) => Some(format!("{what} has a description now")),
        (Some(_), None) => Some(format!("{what} has no description any more")),
        (was, is) => (was != is).then(|| format!("{what} has another description")),
    }
}

fn names<'a>(types: List<'a, TypeDefinition<'a>>) -> std::collections::BTreeSet<&'a str> {
    types.iter().map(TypeDefinition::name).collect()
}

/// Whether two lists of applied directives are the same, but for those that the
/// specification defines, which are compared by what they say.
fn are_applied_alike<'a>(was: List<'a, Directive<'a>>, is: List<'a, Directive<'a>>) -> bool {
    fn own<'a>(directives: List<'a, Directive<'a>>) -> impl Iterator<Item = (&'a str, Vec<(&'a str, &'a Value)>)> {
        directives.iter().filter(|directive| !directive.definition().is_built_in()).map(|directive| {
            let mut arguments: Vec<_> = directive.arguments().iter().map(|argument| (argument.name(), argument.value())).collect();
            arguments.sort_by_key(|(name, _)| *name);
            (directive.name(), arguments)
        })
    }
    own(was).eq(own(is))
}

/// Where a type may be null, level by level.
#[derive(Clone, Copy)]
pub(crate) struct Levels(pub(crate) TypeRef);

impl Levels {
    /// Whether this type is non-null wherever `other` is, which has as many levels.
    pub(crate) fn non_null_where(self, other: Levels) -> bool {
        (0..=self.0.depth()).all(|level| other.0.nullable(level) || !self.0.nullable(level))
    }
}
