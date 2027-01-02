//! Random schemas and random changes of them, both as outlines: what a text of a schema says,
//! kept so that a part of it can be changed. An outline need not be a schema, and a change that
//! leaves none is not made. What is done to one on purpose, as code that is held to it, is in
//! `code`.

mod code;

use std::fmt;

use manifold_schema::{DirectiveLocation, Schema, TypeId, TypeKind, TypeRef};

use crate::common::Random;

#[allow(unused_imports)]
pub use code::*;

/// What can be said of anything, and does nothing to an operation.
#[derive(Clone, Default)]
struct Said {
    description: Option<&'static str>,
    deprecated: Option<&'static str>,
    marks: Vec<&'static str>,
}

/// An argument, or a field of an input object.
#[derive(Clone)]
struct Given {
    name: String,
    ty: String,
    default: Option<String>,
    said: Said,
}

#[derive(Clone)]
struct Field {
    name: String,
    ty: String,
    arguments: Vec<Given>,
    said: Said,
}

#[derive(Clone)]
struct Type {
    name: String,
    kind: TypeKind,
    said: Said,
    /// The interfaces it implements, or the members of a union.
    of: Vec<String>,
    fields: Vec<Field>,
    given: Vec<Given>,
    values: Vec<(String, Said)>,
    one_of: bool,
    url: Option<&'static str>,
}

#[derive(Clone)]
struct Directive {
    name: String,
    arguments: Vec<Given>,
    repeatable: bool,
    locations: Vec<DirectiveLocation>,
    said: Said,
}

/// A text of a schema, in parts.
#[derive(Clone)]
pub struct Outline {
    said: Said,
    /// The types that queries, mutations and subscriptions start at.
    roots: [Option<String>; 3],
    types: Vec<Type>,
    directives: Vec<Directive>,
    /// The directives that code can have a rule for: they are applied to object types, to interfaces and
    /// to the fields of both, and to nothing else.
    rules: Vec<Directive>,
}

const SCALARS: [&str; 5] = ["Int", "Float", "String", "Boolean", "ID"];

/// The locations that are not in operations: where the directives of every outline, which say
/// nothing to a client, can be applied.
const IN_SCHEMAS: &str =
    "SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION";

// ---- The text ---------------------------------------------------------------------------

impl Said {
    fn before(&self) -> String {
        self.description.map_or(String::new(), |text| format!("{text:?} "))
    }

    fn after(&self) -> String {
        let deprecated = self.deprecated.map_or(String::new(), |reason| format!(" @deprecated(reason: {reason:?})"));
        self.marks.iter().fold(deprecated, |text, mark| format!("{text} {mark}"))
    }
}

impl fmt::Display for Given {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let default = self.default.as_ref().map_or(String::new(), |default| format!(" = {default}"));
        write!(f, "{}{}: {}{default}{}", self.said.before(), self.name, self.ty, self.said.after())
    }
}

fn arguments(given: &[Given]) -> String {
    match given {
        [] => String::new(),
        given => format!("({})", given.iter().map(Given::to_string).collect::<Vec<_>>().join(" ")),
    }
}

/// What a type has, in braces, which are left out if it has nothing.
fn braced(parts: &[String]) -> String {
    if parts.is_empty() { String::new() } else { format!(" {{ {} }}", parts.join(" ")) }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{} {}", self.said.before(), self.kind.keyword(), self.name)?;
        if self.kind != TypeKind::Union && !self.of.is_empty() {
            write!(f, " implements {}", self.of.join(" & "))?;
        }
        write!(f, "{}", self.said.after())?;
        match self.kind {
            TypeKind::Scalar => match self.url {
                Some(url) => writeln!(f, " @specifiedBy(url: {url:?})"),
                None => writeln!(f),
            },
            TypeKind::Union if self.of.is_empty() => writeln!(f),
            TypeKind::Union => writeln!(f, " = {}", self.of.join(" | ")),
            TypeKind::Enum => {
                let values: Vec<String> = self.values.iter().map(|(name, said)| format!("{}{name}{}", said.before(), said.after())).collect();
                writeln!(f, "{}", braced(&values))
            }
            TypeKind::InputObject => {
                let given: Vec<String> = self.given.iter().map(Given::to_string).collect();
                writeln!(f, "{}{}", if self.one_of { " @oneOf" } else { "" }, braced(&given))
            }
            TypeKind::Object | TypeKind::Interface => {
                let one = |field: &Field| format!("{}{}{}: {}{}", field.said.before(), field.name, arguments(&field.arguments), field.ty, field.said.after());
                writeln!(f, "{}", braced(&self.fields.iter().map(one).collect::<Vec<_>>()))
            }
        }
    }
}

impl fmt::Display for Outline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let roots = ["query", "mutation", "subscription"].into_iter().zip(&self.roots);
        let roots: Vec<String> = roots.filter_map(|(operation, root)| Some(format!("{operation}: {}", root.as_ref()?))).collect();
        if !roots.is_empty() {
            writeln!(f, "{}schema{}{}", self.said.before(), self.said.after(), braced(&roots))?;
        }
        writeln!(f, "directive @mark on {IN_SCHEMAS}\ndirective @note(text: String) repeatable on {IN_SCHEMAS}")?;
        for directive in self.directives.iter().chain(&self.rules) {
            let locations: Vec<&str> = directive.locations.iter().map(|location| location.as_str()).collect();
            let repeatable = if directive.repeatable { " repeatable" } else { "" };
            let Directive { name, arguments: given, said, .. } = directive;
            writeln!(f, "{}directive @{name}{}{}{repeatable} on {}", said.before(), arguments(given), said.after(), locations.join(" | "))?;
        }
        self.types.iter().try_for_each(|ty| ty.fmt(f))
    }
}

// ---- Types and values as text -----------------------------------------------------------

/// The name in a type, without its lists and marks.
fn named(ty: &str) -> &str {
    ty.trim_matches(['[', ']', '!'])
}

/// A type with these levels not null, from the outermost to the named type.
fn wrapped(name: &str, strict: &[bool]) -> String {
    let (inner, lists) = strict.split_last().expect("a type has a level");
    let mark = |strict: &bool| if *strict { "!" } else { "" };
    lists.iter().rev().fold(format!("{name}{}", mark(inner)), |ty, strict| format!("[{ty}]{}", mark(strict)))
}

/// The levels of a type, as [`wrapped`] takes them.
fn levels(ty: &str) -> Vec<bool> {
    let (mut levels, mut rest) = (Vec::new(), ty);
    loop {
        levels.push(rest.ends_with('!'));
        match rest.trim_end_matches('!').strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            Some(item) => rest = item,
            None => return levels,
        }
    }
}

/// A type of one of `names`, in no list most of the time.
fn random_type(names: &[String], random: &mut Random) -> String {
    let name = &names[random.below(names.len())];
    let lists = random.pick(&[0, 0, 0, 1, 1, 2]);
    wrapped(name, &(0..=lists).map(|_| random.once_in(3)).collect::<Vec<_>>())
}

/// A type like `ty`: null or not where that is not, another list, or another of `names`.
fn varied(ty: &str, names: &[String], random: &mut Random) -> String {
    let (name, mut levels) = (named(ty), levels(ty));
    match random.below(8) {
        0..=4 => {
            let at = random.below(levels.len());
            levels[at] = !levels[at];
        }
        5 => levels.insert(0, false),
        6 if levels.len() > 1 => drop(levels.remove(0)),
        _ => return wrapped(&names[random.below(names.len())], &levels),
    }
    wrapped(name, &levels)
}

/// The type that `text` says, if `schema` has it.
fn type_ref(schema: &Schema, text: &str) -> Option<TypeRef> {
    let (inner, lists) = (TypeRef::new(schema.type_named(named(text))?.id()), levels(text));
    let strict = |ty: TypeRef, strict: bool| if strict { ty.non_null() } else { ty };
    let (last, lists) = lists.split_last()?;
    Some(lists.iter().rev().fold(strict(inner, *last), |ty, level| strict(ty.list(), *level)))
}

/// A value of type `ty`, which goes `depth` input objects deep for what need not be given.
pub fn constant(schema: &Schema, ty: TypeRef, depth: usize, random: &mut Random) -> String {
    if ty.is_nullable() && random.once_in(6) {
        return "null".to_owned();
    }
    if let Some(item) = ty.item() {
        if random.once_in(4) {
            return constant(schema, item.non_null(), depth, random);
        }
        let items: Vec<String> = (0..random.below(3)).map(|_| constant(schema, item, depth, random)).collect();
        return format!("[{}]", items.join(" "));
    }
    let ty = schema.type_definition(ty.named());
    let among: &[&str] = match ty.kind() {
        TypeKind::Enum => &ty.values().iter().map(|value| value.name()).collect::<Vec<_>>(),
        TypeKind::InputObject => {
            let mut fields: Vec<_> = ty.input_fields().iter().collect();
            random.shuffle(&mut fields);
            match ty.is_one_of() {
                true => fields.truncate(1),
                false => fields.retain(|field| field.is_required() || depth > 0 && random.maybe()),
            }
            let given = fields.iter().map(|field| {
                let of = if ty.is_one_of() { field.ty().non_null() } else { field.ty() };
                format!("{}: {}", field.name(), constant(schema, of, depth.saturating_sub(1), random))
            });
            return format!("{{{}}}", given.collect::<Vec<_>>().join(" "));
        }
        _ => match ty.id() {
            TypeId::INT => &["0", "1", "-7"],
            TypeId::FLOAT => &["1", "1.0", "2.5"],
            TypeId::BOOLEAN => &["true", "false"],
            TypeId::ID => &["1", "\"1\"", "\"x\""],
            TypeId::STRING => &["\"\"", "\"x\""],
            _ => &["1", "\"x\"", "{a: [1 X]}", "NAME"],
        },
    };
    random.pick(among).to_owned()
}

// ---- A random schema --------------------------------------------------------------------

/// The names of the fields of each interface, which no other type has of itself: a type that has
/// one of them has it for the interface.
const DECLARED: [&[&str]; 2] = [&["id", "next", "kind"], &["name", "owner", "alias"]];
const OWN: &[&str] = &["title", "size", "list", "find", "count", "best"];
const ARGUMENTS: &[&str] = &["first", "by", "of"];

fn given(name: &str, ty: String) -> Given {
    Given { name: name.to_owned(), ty, default: None, said: Said::default() }
}

fn field(name: &str, ty: &str) -> Field {
    Field { name: name.to_owned(), ty: ty.to_owned(), arguments: Vec::new(), said: Said::default() }
}

fn ty(name: &str, kind: TypeKind) -> Type {
    Type { name: name.to_owned(), kind, said: Said::default(), of: Vec::new(), fields: Vec::new(), given: Vec::new(), values: Vec::new(), one_of: false, url: None }
}

/// Some of `names`, one at least, in any order.
fn some<'n>(names: &[&'n str], most: usize, random: &mut Random) -> Vec<&'n str> {
    let mut names = names.to_vec();
    random.shuffle(&mut names);
    names.truncate(1 + random.below(most));
    names
}

impl Outline {
    /// The schema of the outline, if it is one.
    pub fn schema(&self) -> Option<Schema> {
        self.to_string().parse().ok()
    }

    /// An outline of a schema that has queries and mutations at least, and an object type for
    /// every interface, with the schema.
    pub fn random(random: &mut Random) -> (Outline, Schema) {
        loop {
            let mut outline = Outline::without_defaults(random);
            let Some(schema) = outline.schema() else { continue };
            if schema.types().iter().any(|ty| ty.is_abstract() && ty.possible_types().is_empty()) {
                continue;
            }
            for input in outline.every_given() {
                if let Some(ty) = type_ref(&schema, &input.ty).filter(|_| random.once_in(3)) {
                    input.default = Some(constant(&schema, ty, 1, random));
                }
            }
            (0..5).for_each(|_| outline.change_what_is_said(random));
            if let Some(schema) = outline.schema() {
                return (outline, schema);
            }
        }
    }

    fn without_defaults(random: &mut Random) -> Outline {
        use TypeKind::*;
        let mut types = vec![ty("Json", Scalar), ty("Date", Scalar)];
        types[1].url = random.pick(&[None, Some("https://a")]);
        for (name, values) in [("Color", &["RED", "GREEN", "BLUE"]), ("Size", &["S", "M", "L"]), ("Day", &["MON", "TUE", "WED"])] {
            let mut of = ty(name, Enum);
            of.values = some(values, 3, random).into_iter().map(|value| (value.to_owned(), Said::default())).collect();
            types.push(of);
        }
        for (at, name) in ["Point", "Filter", "Key"].into_iter().enumerate() {
            let before: Vec<String> = Outline::names(&types, Used::Given);
            let mut input = ty(name, InputObject);
            input.one_of = at == 2;
            for field in some(&["x", "y", "text", "day", "near"], 4, random) {
                let of = random_type(&before, random);
                input.given.push(given(field, if input.one_of { of.trim_end_matches('!').to_owned() } else { of }));
            }
            types.push(input);
        }

        let objects = ["Query", "Mutation", "Subscription", "User", "Post", "Bot"];
        let (interfaces, unions) = (["Node", "Named"], ["Actor", "Found"]);
        types.extend(interfaces.map(|name| ty(name, Interface)));
        types.extend(objects.map(|name| ty(name, Object)));
        for name in unions {
            let mut union = ty(name, Union);
            union.of = some(&objects, 3, random).into_iter().map(str::to_owned).collect();
            types.push(union);
        }
        let (got, gives) = (Outline::names(&types, Used::Got), Outline::names(&types, Used::Given));
        let composite = [&objects[3..], &interfaces, &unions].concat().into_iter().map(str::to_owned).collect::<Vec<_>>();
        let any_field = |name: &str, random: &mut Random| {
            // A type with fields as often as one without.
            let mut new = field(name, &random_type(if random.maybe() { &composite } else { &got }, random));
            if random.maybe() {
                new.arguments = some(ARGUMENTS, 2, random).into_iter().map(|name| given(name, random_type(&gives, random))).collect();
            }
            new
        };
        let declared = DECLARED.map(|names| some(names, 3, random).into_iter().map(|name| any_field(name, random)).collect::<Vec<_>>());
        let nested = random.maybe();
        for ty in types.iter_mut().filter(|ty| matches!(ty.kind, Object | Interface)) {
            let is = |name: &str| ty.name == name;
            let few = ["Query", "Mutation", "Subscription"].contains(&&*ty.name);
            // Whether it is or implements the one interface, and the other.
            let (mut first, mut second) = (is("Node"), is("Named"));
            if ty.kind == Object {
                (first, second) = (random.once_in(if few { 6 } else { 2 }), random.once_in(if few { 6 } else { 2 }));
            }
            first |= second && nested;
            for at in [first, second].into_iter().enumerate().filter_map(|(at, holds)| holds.then_some(at)) {
                if !is(interfaces[at]) {
                    ty.of.push(interfaces[at].to_owned());
                }
                ty.fields.extend(declared[at].iter().cloned());
            }
            if ty.kind == Object {
                for field in &mut ty.fields {
                    let stricter = random.once_in(4);
                    field.ty = wrapped(named(&field.ty), &levels(&field.ty).iter().map(|strict| *strict || stricter && random.maybe()).collect::<Vec<_>>());
                }
                ty.fields.extend(some(OWN, 4, random).into_iter().map(|name| any_field(name, random)));
            }
        }

        let mut directives = Vec::new();
        for name in ["tag", "slow", "label"] {
            let in_operations = name != "label";
            let mut locations: Vec<DirectiveLocation> = DirectiveLocation::ALL.iter().copied().filter(|location| is_in_operations(*location) == in_operations).collect();
            random.shuffle(&mut locations);
            locations.truncate(1 + random.below(5));
            let arguments = some(ARGUMENTS, 2, random).into_iter().map(|name| given(name, random_type(&gives, random))).collect();
            directives.push(Directive { name: name.to_owned(), arguments, repeatable: random.maybe(), locations, said: Said::default() });
        }
        let rules = [("own", vec![]), ("role", vec![given("of", "String!".to_owned()), given("any", "[Int]".to_owned())])].map(|(name, arguments)| {
            let locations = vec![DirectiveLocation::Object, DirectiveLocation::Interface, DirectiveLocation::FieldDefinition];
            Directive { name: name.to_owned(), repeatable: !arguments.is_empty(), arguments, locations, said: Said::default() }
        });
        let subscription = random.maybe().then(|| "Subscription".to_owned());
        Outline { said: Said::default(), roots: [Some("Query".to_owned()), Some("Mutation".to_owned()), subscription], types, directives, rules: rules.into() }
    }

    /// The names of the types that a field can be of, or that can be given.
    fn names(types: &[Type], is: Used) -> Vec<String> {
        let kind = |ty: &&Type| match (ty.kind, &is) {
            (TypeKind::Scalar | TypeKind::Enum, _) => true,
            (kind, Used::Given) => kind == TypeKind::InputObject,
            (kind, Used::Got) => kind != TypeKind::InputObject,
        };
        types.iter().filter(kind).map(|ty| ty.name.clone()).chain(SCALARS.map(str::to_owned)).collect()
    }

    /// Every argument and every field of an input object that can have a default.
    fn every_given(&mut self) -> Vec<&mut Given> {
        let mut every = Vec::new();
        for ty in &mut self.types {
            every.extend(ty.fields.iter_mut().flat_map(|field| &mut field.arguments));
            if !ty.one_of {
                every.extend(&mut ty.given);
            }
        }
        every.extend(self.directives.iter_mut().flat_map(|directive| &mut directive.arguments));
        every
    }
}

/// What a type is used for.
enum Used {
    Given,
    Got,
}

/// Whether who writes an operation applies a directive there.
pub fn is_in_operations(location: DirectiveLocation) -> bool {
    use DirectiveLocation::*;
    [Query, Mutation, Subscription, Field, FragmentDefinition, FragmentSpread, InlineFragment, VariableDefinition].contains(&location)
}

// ---- A random change --------------------------------------------------------------------

impl Outline {
    /// The outline after `count` random changes, each of which leaves a schema that `keeps`,
    /// with the schema.
    pub fn changed(&self, count: usize, random: &mut Random, keeps: impl Fn(&Schema) -> bool) -> (Outline, Schema) {
        let mut now = (self.clone(), self.schema().expect("the outline is one of a schema"));
        for _ in 0..count {
            now = loop {
                let mut next = now.0.clone();
                next.change(&now.1, random);
                if let Some(schema) = next.schema().filter(|schema| next.to_string() != now.0.to_string() && keeps(schema)) {
                    break (next, schema);
                }
            };
        }
        now
    }

    /// Changes one thing, or the same thing of every type that has it. What is left need not be a
    /// schema. `schema` is what the outline says before.
    fn change(&mut self, schema: &Schema, random: &mut Random) {
        match random.below(32) {
            0 => self.change_root(random),
            1 | 2 => self.remove_type(random),
            3 | 4 => self.add_type(random),
            5 | 6 => self.change_kind(random),
            7..=11 => self.change_field(schema, random),
            12 | 13 => self.change_argument(schema, random),
            14 | 15 => self.change_lists(random),
            16 | 17 => self.change_values(random),
            18..=22 => self.change_input_object(schema, random),
            23..=26 => self.change_directive(schema, random),
            27 => {
                let urls = [None, Some("https://a"), Some("https://b")];
                let url = random.pick(&urls);
                self.types.iter_mut().filter(|ty| ty.kind == TypeKind::Scalar).for_each(|ty| ty.url = url);
            }
            28..=30 => self.change_what_is_said(random),
            _ => self.shuffle(random),
        }
    }

    fn of_kind(&self, kinds: &[TypeKind]) -> Vec<usize> {
        (0..self.types.len()).filter(|at| kinds.contains(&self.types[*at].kind)).collect()
    }

    /// A type of one of these kinds, by its place, if there is one.
    fn pick(&self, kinds: &[TypeKind], random: &mut Random) -> Option<usize> {
        let there = self.of_kind(kinds);
        (!there.is_empty()).then(|| random.pick(&there))
    }

    fn change_root(&mut self, random: &mut Random) {
        let free: Vec<usize> = self.of_kind(&[TypeKind::Object]).into_iter().filter(|at| !self.roots.contains(&Some(self.types[*at].name.clone()))).collect();
        let at = random.pick(&[0, 1, 1, 2, 2]);
        self.roots[at] = match free.is_empty() || at > 0 && random.maybe() {
            true => None,
            false => Some(self.types[random.pick(&free)].name.clone()),
        };
    }

    /// Removes a type, with everything that is of it.
    fn remove_type(&mut self, random: &mut Random) {
        let name = self.types.remove(random.below(self.types.len())).name;
        let other = |ty: &str| named(ty) != name;
        for ty in &mut self.types {
            ty.of.retain(|listed| *listed != name);
            ty.fields.retain(|field| other(&field.ty));
            ty.fields.iter_mut().for_each(|field| field.arguments.retain(|argument| other(&argument.ty)));
            ty.given.retain(|field| other(&field.ty));
        }
        self.directives.iter_mut().for_each(|directive| directive.arguments.retain(|argument| other(&argument.ty)));
        self.roots.iter_mut().filter(|root| root.as_ref() == Some(&name)).for_each(|root| *root = None);
    }

    fn add_type(&mut self, random: &mut Random) {
        use TypeKind::*;
        let kind = random.pick(&[Object, Object, Object, Scalar, Interface, Union, Enum, InputObject]);
        let mut new = ty(&format!("New{}", self.types.len()), kind);
        match kind {
            Object => {
                if let Some(at) = self.pick(&[Interface], random).filter(|_| random.maybe()) {
                    let interface = &self.types[at];
                    (new.fields, new.of) = (interface.fields.clone(), [&interface.of[..], std::slice::from_ref(&interface.name)].concat());
                }
                if let Some(at) = self.pick(&[Union], random).filter(|_| random.maybe()) {
                    self.types[at].of.push(new.name.clone());
                }
                new.fields.push(field("size", "Int"));
            }
            Interface => new.fields.push(field("size", "Int")),
            Union => new.of.extend(self.pick(&[Object], random).map(|at| self.types[at].name.clone())),
            Enum => new.values.push(("ONE".to_owned(), Said::default())),
            InputObject => new.given.push(given("x", "Int".to_owned())),
            Scalar => {}
        }
        self.types.push(new);
    }

    /// Makes a type one of another kind under the same name, and leaves out the defaults that
    /// were values of it.
    fn change_kind(&mut self, random: &mut Random) {
        use TypeKind::*;
        let Some(at) = self.pick(&[Scalar, Enum, InputObject, Interface, Union], random) else { return };
        let (name, kind) = (self.types[at].name.clone(), self.types[at].kind);
        let mut new = ty(&name, kind);
        new.kind = match kind {
            Scalar => random.pick(&[Enum, InputObject]),
            Enum => random.pick(&[Scalar, InputObject]),
            InputObject => random.pick(&[Scalar, Enum]),
            Interface => random.pick(&[Object, Union]),
            _ => random.pick(&[Object, Interface]),
        };
        new.values = vec![("ONE".to_owned(), Said::default())];
        new.given = vec![given("x", "Int".to_owned())];
        new.fields = self.types[at].fields.clone();
        new.fields.push(field("size", "Int"));
        if kind == Interface {
            // What implemented it is a member of the union that it is now.
            for ty in self.types.iter_mut().filter(|ty| ty.of.contains(&name)) {
                ty.of.retain(|listed| *listed != name);
                if ty.kind == Object && new.kind == Union {
                    new.of.push(ty.name.clone());
                }
            }
        } else if new.kind == Interface {
            for member in &self.types[at].of.clone() {
                let member = self.types.iter_mut().find(|ty| ty.name == *member).expect("the member is there");
                member.of.push(name.clone());
                if member.fields.iter().all(|field| field.name != "size") {
                    member.fields.extend(new.fields.last().cloned());
                }
            }
        }
        self.every_given().into_iter().filter(|given| named(&given.ty) == name).for_each(|given| given.default = None);
        self.types[at] = new;
    }

    /// The types that have a field named `name`: one of them, or all.
    fn holders(&self, at: usize, name: &str, random: &mut Random) -> Vec<usize> {
        let all = (0..self.types.len()).filter(|at| self.types[*at].fields.iter().any(|field| field.name == name));
        if random.maybe() { all.collect() } else { vec![at] }
    }

    fn change_field(&mut self, schema: &Schema, random: &mut Random) {
        let (got, gives) = (Outline::names(&self.types, Used::Got), Outline::names(&self.types, Used::Given));
        let Some(at) = self.pick(&[TypeKind::Object, TypeKind::Object, TypeKind::Interface], random) else { return };
        let name = self.types[at].fields[random.below(self.types[at].fields.len())].name.clone();
        let holders = self.holders(at, &name, random);
        match random.below(6) {
            0 => holders.iter().for_each(|at| self.types[*at].fields.retain(|field| field.name != name)),
            1 => {
                let mut new = field(&format!("new{}", random.below(100)), &random_type(&got, random));
                if random.maybe() {
                    new.arguments.push(self.new_given(schema, &gives, random));
                }
                holders.iter().for_each(|at| self.types[*at].fields.push(new.clone()));
            }
            _ => {
                let was = self.types[at].fields.iter().find(|field| field.name == name).expect("the type has the field").ty.clone();
                let is = varied(&was, &got, random);
                for at in holders {
                    self.types[at].fields.iter_mut().filter(|field| field.name == name).for_each(|field| field.ty = is.clone());
                }
            }
        }
    }

    /// An argument or an input field that has to be given once in a while.
    fn new_given(&self, schema: &Schema, names: &[String], random: &mut Random) -> Given {
        let mut new = given(&format!("new{}", random.below(100)), random_type(names, random));
        match random.below(3) {
            0 => new.default = type_ref(schema, &new.ty).map(|ty| constant(schema, ty, 1, random)),
            1 => new.ty = new.ty.trim_end_matches('!').to_owned(),
            _ => new.ty = format!("{}!", new.ty.trim_end_matches('!')),
        }
        new
    }

    /// Changes one of `all`, or puts one in, or takes one out. Returns what is in its place, by
    /// the name of what was there.
    fn change_given(&self, schema: &Schema, all: &[Given], random: &mut Random) -> (String, Option<Given>) {
        let gives = Outline::names(&self.types, Used::Given);
        if all.is_empty() || random.once_in(3) {
            let new = self.new_given(schema, &gives, random);
            return (new.name.clone(), Some(new));
        }
        let mut one = all[random.below(all.len())].clone();
        let name = one.name.clone();
        match random.below(6) {
            0 => return (name, None),
            1 | 2 => one.ty = varied(&one.ty, &gives, random),
            3 if one.default.is_some() => one.default = None,
            3 => one.ty = wrapped(named(&one.ty), &levels(&one.ty).iter().map(|strict| strict ^ random.maybe()).collect::<Vec<_>>()),
            _ => one.default = type_ref(schema, &one.ty).map(|ty| constant(schema, ty, 1, random)),
        }
        (name, Some(one))
    }

    fn change_argument(&mut self, schema: &Schema, random: &mut Random) {
        let Some(at) = self.pick(&[TypeKind::Object, TypeKind::Interface], random) else { return };
        let changed = self.types[at].fields[random.below(self.types[at].fields.len())].clone();
        let (name, now) = self.change_given(schema, &changed.arguments, random);
        for at in self.holders(at, &changed.name, random) {
            self.types[at].fields.iter_mut().filter(|field| field.name == changed.name).for_each(|field| put(&mut field.arguments, &name, now.clone()));
        }
    }

    /// Changes which types are in a union or implement an interface, or what an interface
    /// implements.
    fn change_lists(&mut self, random: &mut Random) {
        use TypeKind::*;
        let member = random.pick(&[Object, Object, Interface]);
        let (Some(of), Some(at)) = (self.pick(&[Interface, Union], random), self.pick(&[member], random)) else { return };
        let (name, member) = (self.types[of].name.clone(), self.types[at].name.clone());
        if self.types[of].kind == Union {
            match self.types[of].of.iter().position(|listed| *listed == member) {
                Some(at) => drop(self.types[of].of.remove(at)),
                None => self.types[of].of.push(member),
            }
        } else if self.types[at].of.contains(&name) {
            self.types[at].of.retain(|listed| *listed != name);
        } else if at != of {
            // It has to have the fields, and to implement what the interface does.
            let (fields, interfaces) = (self.types[of].fields.clone(), self.types[of].of.clone());
            let all: Vec<usize> = (0..self.types.len()).filter(|other| *other == at || self.types[*other].kind != Union && self.types[*other].of.contains(&member)).collect();
            for at in all {
                let ty = &mut self.types[at];
                for interface in interfaces.iter().chain([&name]).filter(|interface| **interface != ty.name) {
                    if !ty.of.contains(interface) {
                        ty.of.push(interface.clone());
                    }
                }
                for field in &fields {
                    if ty.fields.iter().all(|there| there.name != field.name) {
                        ty.fields.push(field.clone());
                    }
                }
            }
        }
    }

    fn change_values(&mut self, random: &mut Random) {
        let Some(at) = self.pick(&[TypeKind::Enum], random) else { return };
        let values = &mut self.types[at].values;
        match random.maybe() {
            true => values.insert(random.below(values.len() + 1), (format!("NEW{}", random.below(100)), Said::default())),
            false => drop(values.remove(random.below(values.len()))),
        }
    }

    fn change_input_object(&mut self, schema: &Schema, random: &mut Random) {
        let Some(at) = self.pick(&[TypeKind::InputObject], random) else { return };
        if random.once_in(4) {
            let ty = &mut self.types[at];
            ty.one_of ^= true;
            if ty.one_of {
                // None of its fields can be needed, or have a default.
                for field in &mut ty.given {
                    (field.ty, field.default) = (field.ty.trim_end_matches('!').to_owned(), None);
                }
            }
            return;
        }
        let (name, now) = self.change_given(schema, &self.types[at].given, random);
        put(&mut self.types[at].given, &name, now);
    }

    fn change_directive(&mut self, schema: &Schema, random: &mut Random) {
        if self.directives.is_empty() {
            return;
        }
        let at = random.below(self.directives.len());
        match random.below(8) {
            0 => drop(self.directives.remove(at)),
            1 => {
                let location = random.pick(DirectiveLocation::ALL);
                self.directives.push(Directive { name: format!("new{}", random.below(100)), arguments: Vec::new(), repeatable: false, locations: vec![location], said: Said::default() });
            }
            2 => self.directives[at].repeatable ^= true,
            3 | 4 => {
                let locations = &mut self.directives[at].locations;
                let location = random.pick(DirectiveLocation::ALL);
                match random.maybe() {
                    true if locations.len() > 1 => drop(locations.remove(random.below(locations.len()))),
                    _ if !locations.contains(&location) => locations.push(location),
                    _ => {}
                }
            }
            _ => {
                let (name, now) = self.change_given(schema, &self.directives[at].arguments, random);
                put(&mut self.directives[at].arguments, &name, now);
            }
        }
    }

    /// Changes a description, a deprecation or a directive that is applied, of anything.
    fn change_what_is_said(&mut self, random: &mut Random) {
        // With whether it can be deprecated, and whether a rule can stand before it.
        let mut all: Vec<(&mut Said, bool, bool)> = vec![(&mut self.said, false, false)];
        for ty in &mut self.types {
            let guarded = matches!(ty.kind, TypeKind::Object | TypeKind::Interface);
            all.push((&mut ty.said, false, guarded));
            for field in &mut ty.fields {
                all.push((&mut field.said, true, guarded));
                all.extend(field.arguments.iter_mut().map(|argument| (&mut argument.said, true, false)));
            }
            all.extend(ty.given.iter_mut().map(|field| (&mut field.said, true, false)));
            all.extend(ty.values.iter_mut().map(|(_, said)| (said, true, false)));
        }
        for directive in &mut self.directives {
            all.push((&mut directive.said, true, false));
            all.extend(directive.arguments.iter_mut().map(|argument| (&mut argument.said, true, false)));
        }
        let count = all.len();
        for _ in 0..8 {
            let (said, deprecable, guarded) = &mut all[random.below(count)];
            match random.below(3) {
                0 => said.description = random.pick(&[None, Some("one"), Some("other")]),
                1 if *deprecable => said.deprecated = random.pick(&[None, Some("old"), Some("bad"), Some("")]),
                _ if *guarded && random.maybe() => {
                    said.marks = random.pick(&[&["@own"][..], &["@role(of: \"a\")"], &["@own", "@mark"], &["@role(of: \"a\", any: 1)", "@own", "@role(of: \"b\")"]]).to_vec();
                }
                _ => said.marks = random.pick(&[&[][..], &["@mark"], &["@note(text: \"a\")"], &["@note", "@mark"]]).to_vec(),
            }
        }
    }

    /// Puts everything that has an order in another one.
    fn shuffle(&mut self, random: &mut Random) {
        random.shuffle(&mut self.types);
        random.shuffle(&mut self.directives);
        for ty in &mut self.types {
            random.shuffle(&mut ty.of);
            random.shuffle(&mut ty.fields);
            random.shuffle(&mut ty.given);
            random.shuffle(&mut ty.values);
            ty.fields.iter_mut().for_each(|field| random.shuffle(&mut field.arguments));
        }
        for directive in &mut self.directives {
            random.shuffle(&mut directive.arguments);
            random.shuffle(&mut directive.locations);
        }
    }
}

/// Puts `now` where the one named `name` is, or at the end if there is none.
fn put(all: &mut Vec<Given>, name: &str, now: Option<Given>) {
    match (all.iter().position(|given| given.name == name), now) {
        (Some(at), Some(now)) => all[at] = now,
        (Some(at), None) => drop(all.remove(at)),
        (None, now) => all.extend(now),
    }
}
