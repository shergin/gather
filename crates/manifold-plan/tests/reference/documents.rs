//! Random documents for any schema, valid but for a few, and random values for their
//! variables.
//!
//! They are made to be merged and conditioned: few keys that come often, fragments that are
//! spread again and again, and few variables for `@skip` and `@include`, so that conditions
//! repeat, imply each other and rule each other out.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use manifold_schema::{FieldDefinition, InputValueDefinition, OperationType, Schema, TypeDefinition, TypeId, TypeKind, TypeRef, Value};

use crate::common::Random;

/// A named fragment that was written.
struct Written {
    name: String,
    on: TypeId,
    /// How deep the fields in it nest at most.
    depth: usize,
}

struct Variable {
    name: String,
    ty: TypeRef,
    default: Option<String>,
}

struct Writer<'a> {
    schema: &'a Schema,
    random: Random,
    fragments: Vec<Written>,
    definitions: String,
    variables: Vec<Variable>,
    /// The variables that are used, by their numbers.
    used: BTreeSet<usize>,
    /// How many of the variables are for `@skip` and `@include`: the first ones.
    conditions: usize,
    /// One in how many selections has a condition.
    conditioned: usize,
    keys: HashMap<String, Stands>,
    /// Whether a key may stand for two things. On two object types it may, and elsewhere the
    /// document is not valid.
    loose: bool,
}

/// What a key stands for.
struct Stands {
    field: String,
    ty: TypeRef,
    arguments: Vec<(String, String)>,
}

/// A random document with one operation, a query or a mutation.
pub fn document(schema: &Schema, seed: u64) -> String {
    let mut writer = Writer::new(schema, seed);
    let operation = if writer.random.once_in(4) { OperationType::Mutation } else { OperationType::Query };
    let root = schema.root(operation).expect("the schema has the root");
    let mut set = String::new();
    writer.set(root, 4, &mut set);
    writer.finish(operation, set, seed)
}

/// A random document with one subscription. Its one root field is selected once or twice, as it
/// stands or in a fragment, and under no condition.
pub fn subscription(schema: &Schema, seed: u64) -> String {
    let mut writer = Writer::new(schema, seed);
    let mut set = String::new();
    writer.subscription(schema.root(OperationType::Subscription).expect("the schema has the root"), &mut set);
    writer.finish(OperationType::Subscription, set, seed)
}

impl<'a> Writer<'a> {
    fn new(schema: &'a Schema, seed: u64) -> Self {
        let mut random = Random::new(seed);
        let boolean = TypeRef::new(TypeId::BOOLEAN);
        let conditions = 1 + random.below(4);
        let variables = (0..conditions).map(|number| {
            let (ty, default) = random.pick(&[(boolean.non_null(), None), (boolean.non_null(), None), (boolean.non_null(), Some("true")), (boolean, Some("false")), (boolean, Some("true"))]);
            Variable { name: format!("c{number}"), ty, default: default.map(str::to_owned) }
        });
        let variables = variables.collect();
        let conditioned = random.pick(&[2, 3, 3, 5, 20]);
        let loose = random.once_in(5);
        Writer { schema, random, fragments: Vec::new(), definitions: String::new(), variables, used: BTreeSet::new(), conditions, conditioned, keys: HashMap::new(), loose }
    }

    fn finish(self, operation: OperationType, set: String, seed: u64) -> String {
        let mut text = operation.as_str().to_owned();
        if !self.used.is_empty() {
            text.push('(');
            for variable in self.used.iter().map(|number| &self.variables[*number]) {
                write!(text, "${}: {}", variable.name, self.schema.written(variable.ty)).expect("a string takes text");
                if let Some(default) = &variable.default {
                    write!(text, " = {default}").expect("a string takes text");
                }
                text.push(' ');
            }
            text.push(')');
        }
        scattered(&format!("{text}{set}{}", self.definitions), &mut Random::new(!seed))
    }

    fn subscription(&mut self, root: TypeDefinition<'a>, out: &mut String) {
        let names: Vec<&str> = root.fields().iter().map(|field| field.name()).collect();
        let name = self.random.pick(&names);
        let field = root.field(name).expect("the type has the field");
        let (key, arguments) = (if self.random.once_in(3) { "a" } else { name }, self.arguments(field));
        self.keys.insert(key.to_owned(), Stands { field: name.to_owned(), ty: field.ty(), arguments: arguments.clone() });
        let given: Vec<String> = arguments.iter().map(|(name, value)| format!("{name}: {value}")).collect();
        let given = if given.is_empty() { String::new() } else { format!("({})", given.join(", ")) };
        let returns = self.schema.type_definition(field.ty().named());
        out.push_str(" {");
        for _ in 0..self.random.pick(&[1, 1, 2]) {
            let mut one = if key == name { format!(" {name}{given}") } else { format!(" {key}: {name}{given}") };
            if returns.is_composite() {
                self.set(returns, 3, &mut one);
            }
            match self.random.below(5) {
                0 => write!(out, " ... {{{one} }}"),
                1 => write!(out, " ... on {} {{{one} }}", root.name()),
                2 => {
                    let name = format!("F{}", self.fragments.len());
                    write!(self.definitions, "\nfragment {name} on {} {{{one} }}", root.name()).expect("a string takes text");
                    // It is too deep for any other place.
                    self.fragments.push(Written { name: name.clone(), on: root.id(), depth: usize::MAX });
                    write!(out, " ...{name}")
                }
                _ => write!(out, "{one}"),
            }
            .expect("a string takes text");
        }
        out.push_str(" }");
    }
}

/// The same document with other white space between its tokens, so that its fields are on many
/// lines, after lines that end in every way and after characters of several bytes.
fn scattered(text: &str, random: &mut Random) -> String {
    let mut out = String::new();
    let (mut in_string, mut escaped) = (false, false);
    for c in text.chars() {
        if c == ' ' && !in_string {
            out.push_str(random.pick(&[" ", " ", " ", " ", " ", " ", "\n", "\r\n", "\r", "\t", ", ", " \u{feff}", " # \u{e9} \u{1f600}\n  "]));
            continue;
        }
        in_string ^= c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    out
}

impl Stands {
    /// Whether the key can stand for `field` as it is: an object type may need arguments that
    /// an interface does not have, and take others.
    fn is(&self, field: FieldDefinition<'_>) -> bool {
        let given = |name: &str| self.arguments.iter().any(|(given, _)| given == name);
        self.field == field.name()
            && self.ty == field.ty()
            && self.arguments.iter().all(|(name, _)| field.argument(name).is_some())
            && field.arguments().iter().all(|argument| !argument.is_required() || given(argument.name()))
    }
}

impl<'a> Writer<'a> {
    fn set(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut String) {
        out.push_str(" {");
        for _ in 0..self.random.pick(&[1, 2, 2, 3, 3, 4, 5]) {
            out.push(' ');
            match self.random.below(10) {
                0..=5 => self.field(parent, depth, out),
                6 | 7 => self.inline(parent, depth, out),
                _ => self.spread(parent, depth, out),
            }
        }
        out.push_str(" }");
    }

    /// `@skip`, `@include`, both or neither, in either order.
    fn directives(&mut self, out: &mut String) {
        if !self.random.once_in(self.conditioned) {
            return;
        }
        let mut names = ["skip", "include"];
        self.random.shuffle(&mut names);
        let count = if self.random.once_in(6) { 2 } else { 1 };
        for name in &names[..count] {
            let condition = if self.random.once_in(6) {
                // More often what leaves the selection there.
                (self.random.once_in(4) == (*name == "skip")).to_string()
            } else {
                let number = self.random.below(self.conditions);
                self.used.insert(number);
                format!("${}", self.variables[number].name)
            };
            write!(out, " @{name}(if: {condition})").expect("a string takes text");
        }
    }

    fn field(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut String) {
        let leaf = |ty: TypeRef| self.schema.type_definition(ty.named()).is_leaf();
        let names: Vec<&str> = parent.fields().iter().filter(|field| depth > 0 || leaf(field.ty())).map(|field| field.name()).collect();
        let name = if names.is_empty() || self.random.once_in(10) { "__typename" } else { self.random.pick(&names) };
        let field = parent.selects(name).expect("the type has the field");
        let mut key = if self.random.once_in(3) { self.random.pick(&["a", "b", "c"]).to_owned() } else { name.to_owned() };
        // A key says the same thing wherever it stands, so that its fields can be merged. In a
        // loose document it now and then says another of the same type.
        let other = self.keys.get(&key).is_some_and(|stands| stands.ty == field.ty()) && self.loose && self.random.once_in(12);
        let arguments = if other {
            self.arguments(field)
        } else {
            if self.keys.get(&key).is_some_and(|stands| !stands.is(field)) {
                let there = self.keys.iter().filter(|(_, stands)| stands.is(field)).map(|(key, _)| key.clone()).min();
                key = there.unwrap_or_else(|| format!("k{}", self.keys.len()));
            }
            if !self.keys.contains_key(&key) {
                let arguments = self.arguments(field);
                self.keys.insert(key.clone(), Stands { field: name.to_owned(), ty: field.ty(), arguments });
            }
            self.keys[&key].arguments.clone()
        };
        if key != name {
            write!(out, "{key}: ").expect("a string takes text");
        }
        out.push_str(name);
        for (number, (name, value)) in arguments.iter().enumerate() {
            write!(out, "{}{name}: {value}", if number > 0 { ", " } else { "(" }).expect("a string takes text");
        }
        out.push_str(if arguments.is_empty() { "" } else { ")" });
        self.directives(out);
        let returns = self.schema.type_definition(field.ty().named());
        if returns.is_composite() {
            self.set(returns, depth.saturating_sub(1), out);
        }
    }

    fn overlap(&self, a: TypeDefinition<'_>, b: TypeDefinition<'_>) -> bool {
        self.schema.types().iter().any(|ty| ty.kind() == TypeKind::Object && a.is_possible(ty.id()) && b.is_possible(ty.id()))
    }

    /// A type that a fragment may be on in a selection set of `parent`.
    fn condition(&mut self, parent: TypeDefinition<'a>) -> TypeDefinition<'a> {
        let types: Vec<TypeDefinition<'a>> = self.schema.types().iter().filter(|ty| ty.is_composite() && !ty.is_built_in() && self.overlap(parent, *ty)).collect();
        self.random.pick(&types)
    }

    fn inline(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut String) {
        out.push_str("...");
        let mut on = parent;
        if !self.random.once_in(4) {
            on = self.condition(parent);
            write!(out, " on {}", on.name()).expect("a string takes text");
        }
        self.directives(out);
        self.set(on, depth.saturating_sub(1), out);
    }

    fn spread(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut String) {
        let there = (0..self.fragments.len()).filter(|&at| self.fragments[at].depth <= depth && self.overlap(parent, self.schema.type_definition(self.fragments[at].on)));
        let there: Vec<usize> = there.collect();
        let at = if there.is_empty() || self.random.once_in(4) {
            let on = self.condition(parent);
            let depth = depth.saturating_sub(1);
            let mut set = String::new();
            self.set(on, depth, &mut set);
            // Those inside it are written by now, so no fragment comes back to itself.
            let name = format!("F{}", self.fragments.len());
            write!(self.definitions, "\nfragment {name} on {}{set}", on.name()).expect("a string takes text");
            self.fragments.push(Written { name, on: on.id(), depth });
            self.fragments.len() - 1
        } else {
            self.random.pick(&there)
        };
        write!(out, "...{}", self.fragments[at].name).expect("a string takes text");
        self.directives(out);
    }

    /// The arguments that `field` needs and most of the others, in any order.
    fn arguments(&mut self, field: FieldDefinition<'a>) -> Vec<(String, String)> {
        let mut arguments: Vec<_> = field.arguments().iter().collect();
        arguments.retain(|argument| argument.is_required() || !self.random.once_in(3));
        self.random.shuffle(&mut arguments);
        arguments.iter().map(|argument| (argument.name().to_owned(), self.literal(argument.ty(), argument.default_value().is_some(), false, 2, true))).collect()
    }

    /// A variable that may stand where a value of type `ty` is expected.
    fn variable(&mut self, ty: TypeRef, has_default: bool, one_of: bool) -> String {
        let (ty, needs_default) = match self.random.below(4) {
            _ if one_of => (ty.non_null(), false),
            0 => (ty.non_null(), false),
            1 | 2 if !ty.is_nullable() => (ty.or_null(), !has_default),
            _ => (ty, false),
        };
        let fits = |variable: &Variable| variable.ty == ty && (!needs_default || variable.default.as_ref().is_some_and(|default| default != "null"));
        let there: Vec<usize> = (self.conditions..self.variables.len()).filter(|&at| fits(&self.variables[at])).collect();
        let number = if there.is_empty() || self.random.once_in(3) {
            let default = if needs_default { Some(self.literal(ty.non_null(), false, false, 2, false)) } else { self.random.once_in(3).then(|| self.literal(ty, false, false, 2, false)) };
            self.variables.push(Variable { name: format!("v{}", self.variables.len()), ty, default });
            self.variables.len() - 1
        } else {
            self.random.pick(&there)
        };
        self.used.insert(number);
        format!("${}", self.variables[number].name)
    }

    /// A value for a place of type `ty`, as the language writes it.
    fn literal(&mut self, ty: TypeRef, has_default: bool, one_of: bool, depth: usize, variables: bool) -> String {
        if variables && self.random.once_in(3) {
            return self.variable(ty, has_default, one_of);
        }
        if ty.is_nullable() && !one_of && self.random.once_in(6) {
            return "null".to_owned();
        }
        if let Some(item) = ty.item() {
            if self.random.once_in(4) {
                // One value for a list of it, in which a variable could not stand by itself.
                return self.literal(item.non_null(), false, false, depth, false);
            }
            let items: Vec<String> = (0..self.random.below(3)).map(|_| self.literal(item, false, false, depth, variables)).collect();
            return format!("[{}]", items.join(" "));
        }
        let named = self.schema.type_definition(ty.named());
        match named.kind() {
            TypeKind::Enum => {
                let values: Vec<&str> = named.values().iter().map(|value| value.name()).collect();
                self.random.pick(&values).to_owned()
            }
            TypeKind::InputObject => {
                let mut fields: Vec<_> = named.input_fields().iter().collect();
                self.random.shuffle(&mut fields);
                match named.is_one_of() {
                    true => fields.truncate(1),
                    false => fields.retain(|field| field.is_required() || depth > 0 && self.random.maybe()),
                }
                let field = |field: &InputValueDefinition<'a>| {
                    format!("{}: {}", field.name(), self.literal(field.ty(), field.default_value().is_some(), named.is_one_of(), depth.saturating_sub(1), variables))
                };
                format!("{{{}}}", fields.iter().map(field).collect::<Vec<_>>().join(" "))
            }
            _ => {
                let among: &[&str] = match ty.named() {
                    // The scalars that have a rule. A document with one that breaks it does not
                    // bind, unless a variable stands in it.
                    _ if named.name() == "Even" && self.random.once_in(80) => &["3", "\"2\""],
                    _ if named.name() == "Even" => &["0", "2", "-4"],
                    _ if named.name() == "Range" && variables && self.random.maybe() => {
                        let variable = self.variable(TypeRef::new(TypeId::INT), false, false);
                        return self.random.pick(&["{from: $ to: 3}", "{from: 0 to: $}", "{from: 1 to: 1 also: [$]}"]).replace('$', &variable);
                    }
                    _ if named.name() == "Range" => &["{from: 1 to: 2}", "{to: 7 from: 7}"],
                    TypeId::INT => &["0", "-1", "2147483647", "12"],
                    TypeId::FLOAT => &["0", "7", "1.5", "-2e3"],
                    TypeId::BOOLEAN => &["true", "false"],
                    TypeId::ID => &["1", "\"1\"", "\"\u{e9}\""],
                    TypeId::STRING => &["\"\"", "\"a # b\"", "\"\\u00e9\\n\""],
                    // Any value does for a custom scalar, and a variable may stand in it.
                    _ if variables && self.random.maybe() => {
                        let variable = self.variable(TypeRef::new(TypeId::INT), false, false);
                        return format!("{{x: {variable} y: [{variable} 1]}}");
                    }
                    _ => &["1", "{a: [1 X null] b: {}}", "\"json\"", "NAME"],
                };
                self.random.pick(among).to_owned()
            }
        }
    }
}

// ---- Values for variables ---------------------------------------------------------------

/// What a request gives for its variables: the text, and what the text says.
pub struct Given {
    pub text: String,
    pub values: Vec<(String, Value)>,
}

/// Random values for the variables that `definitions` defines, each a name, a type and
/// whether it has a default. Now and then one is wrong.
pub fn given<'d>(schema: &Schema, definitions: impl Iterator<Item = (&'d str, TypeRef, bool)>, random: &mut Random) -> Given {
    let mut giver = Giver { schema, rare: random.pick(&[None, None, Some(25)]), random };
    let mut values = Vec::new();
    for (name, ty, has_default) in definitions {
        let left_out = if ty.is_nullable() || has_default { giver.random.once_in(3) } else { giver.wrong() };
        if !left_out {
            values.push((name.to_owned(), giver.value(ty, 2)));
        }
    }
    if random.once_in(10) {
        // One that the operation does not define is passed over.
        values.push(("other".to_owned(), Value::from(1)));
    }
    random.shuffle(&mut values);
    let mut text = String::new();
    if values.is_empty() && random.maybe() {
        text.push_str("null");
    } else {
        object(values.iter().map(|(name, value)| (&**name, value)), random, &mut text);
    }
    Given { text, values }
}

struct Giver<'a> {
    schema: &'a Schema,
    /// How rare it is that something is wrong. In some requests nothing is.
    rare: Option<usize>,
    random: &'a mut Random,
}

impl Giver<'_> {
    fn wrong(&mut self) -> bool {
        self.rare.is_some_and(|rare| self.random.once_in(rare))
    }

    fn value(&mut self, ty: TypeRef, depth: usize) -> Value {
        if ty.is_nullable() && self.random.once_in(6) || self.wrong() {
            return Value::Null;
        }
        if self.wrong() {
            let object = Value::Object(vec![("no".into(), Value::Null)]);
            return self.random.pick(&[&Value::from(true), &Value::Int("3000000000".into()), &Value::from("nothing"), &object]).clone();
        }
        if let Some(item) = ty.item() {
            if self.random.once_in(4) {
                return self.value(item.non_null(), depth);
            }
            return Value::List((0..self.random.below(3)).map(|_| self.value(item, depth)).collect());
        }
        let named = self.schema.type_definition(ty.named());
        match named.kind() {
            TypeKind::Enum => {
                let values: Vec<&str> = named.values().iter().map(|value| value.name()).collect();
                Value::from(self.random.pick(&values))
            }
            TypeKind::InputObject => {
                let mut fields: Vec<_> = named.input_fields().iter().collect();
                self.random.shuffle(&mut fields);
                match named.is_one_of() {
                    true => fields.truncate(1),
                    false => fields.retain(|field| field.is_required() || depth > 0 && self.random.maybe()),
                }
                let ty = |field: &InputValueDefinition<'_>| if named.is_one_of() { field.ty().non_null() } else { field.ty() };
                Value::Object(fields.iter().map(|field| (field.name().into(), self.value(ty(field), depth.saturating_sub(1)))).collect())
            }
            _ => match ty.named() {
                // The scalars that have a rule, which a wrong one breaks.
                _ if named.name() == "Even" => Value::from(if self.wrong() { 5 } else { self.random.pick(&[4, 0, -8]) }),
                _ if named.name() == "Range" => {
                    let (from, to) = if self.wrong() { (3, 1) } else { self.random.pick(&[(1, 3), (0, 0), (-2, 5)]) };
                    Value::Object(vec![("to".into(), Value::from(to)), ("from".into(), Value::from(from))])
                }
                TypeId::INT => Value::from(self.random.pick(&[0, 5, -7])),
                TypeId::FLOAT if self.random.maybe() => Value::from(self.random.pick(&[2.5, -0.125])),
                TypeId::FLOAT => Value::from(3),
                TypeId::BOOLEAN => Value::from(self.random.maybe()),
                TypeId::ID if self.random.maybe() => Value::from(41),
                TypeId::ID | TypeId::STRING => Value::from(self.random.pick(&["", "one", "\u{e9} \"\\\n"])),
                _ => {
                    let object = Value::Object(vec![("k".into(), Value::Null), ("a".into(), Value::List(vec![Value::from(1), Value::from("s")]))]);
                    self.random.pick(&[&Value::from(9), &Value::from("text"), &object]).clone()
                }
            },
        }
    }
}

fn object<'v>(members: impl Iterator<Item = (&'v str, &'v Value)>, random: &mut Random, out: &mut String) {
    out.push('{');
    for (number, (name, value)) in members.enumerate() {
        out.push_str(if number > 0 { ", " } else { "" });
        string(name, out);
        out.push_str(": ");
        json(value, random, out);
    }
    out.push('}');
}

fn string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).expect("a string takes text"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Writes `value` as JSON. An integer is written as one or, now and then, with a fraction of
/// zero, which says the same.
fn json(value: &Value, random: &mut Random, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Int(text) => {
            out.push_str(text);
            out.push_str(if random.once_in(8) { ".0" } else { "" });
        }
        Value::Float(text) => out.push_str(text),
        Value::Boolean(value) => write!(out, "{value}").expect("a string takes text"),
        Value::String(text) | Value::Enum(text) => string(text, out),
        Value::List(items) => {
            out.push('[');
            for (number, item) in items.iter().enumerate() {
                out.push_str(if number > 0 { "," } else { "" });
                json(item, random, out);
            }
            out.push(']');
        }
        Value::Object(fields) => object(fields.iter().map(|(name, value)| (&**name, value)), random, out),
    }
}
