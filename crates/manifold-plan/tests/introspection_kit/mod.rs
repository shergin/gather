//! For the tests of introspection: a kernel map for any schema, what the introspection query of
//! tools has to be answered with as the readers of the schema say it, and a generator of
//! random schemas.
//!
//! A test file that includes this includes `common`, `plan_kit` and `reference` as well.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::Arc;

use manifold_engine::{Context, FieldCx, Flow, Kernel, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::{Budget, Error, KernelMap, KernelMapBuilder, OperationPlan, OperationSet, VariableSet};
use manifold_schema::{EnumValueDefinition, FieldDefinition, InputValueDefinition, OperationType, Schema, TypeDefinition, TypeKind, TypeRef, Value};

use crate::common::Random;
use crate::plan_kit::{Answered, block_on};
use crate::reference::Json;

// ---- A map for any schema ---------------------------------------------------------------

/// An object of whichever object type, with nothing in it.
pub struct Nothing;

/// Resolves any field to null.
struct Null;

impl PureKernel for Null {
    fn row_type(&self) -> RowType {
        RowType::of::<Nothing>()
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.null()
    }
}

/// A map in which every field of every object type is null.
pub fn nulls(schema: &Arc<Schema>) -> KernelMapBuilder {
    let mut map = KernelMap::builder(schema.clone());
    for ty in schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()) {
        map.rows::<Nothing>(ty.id());
        for field in ty.fields() {
            map.pure(field.id(), Null);
            if schema.root(OperationType::Subscription).is_some_and(|root| root.id() == ty.id()) {
                map.source(field.id(), Kernel::Pure(Box::new(Null)));
            }
        }
    }
    map
}

/// The plan of the only operation of `text`, or why there is none.
#[track_caller]
pub fn plan(map: &KernelMap, text: &str) -> Result<OperationPlan, Error> {
    let document = text.parse().unwrap_or_else(|error| panic!("{error}\nin the document:\n{text}"));
    let set = OperationSet::bind(map.schema(), &document, Budget::UNLIMITED).unwrap_or_else(|errors| panic!("{errors}\nin the document:\n{text}"));
    map.plan(set.operation(None).expect("there is one operation"), Budget::UNLIMITED)
}

/// Runs a plan of a map made by [`nulls`], for a request without variables.
#[track_caller]
pub fn run(map: &KernelMap, plan: &OperationPlan) -> Answered {
    let variables = VariableSet::read(map.schema(), plan.variables(), "{}").unwrap_or_else(|errors| panic!("{errors}"));
    let context = Context::new();
    let response = block_on(plan.execute(map, &Nothing, variables, Request::new(&context)));
    let errors = response.errors.iter().map(|error| format!("{} at {}", error.message, error.path_json())).collect();
    Answered { data: String::from_utf8(response.data).expect("a response is UTF-8"), errors }
}

// ---- What the readers say ---------------------------------------------------------------

fn text(text: &str) -> Json {
    Json::String(text.to_owned())
}

fn optional(given: Option<&str>) -> Json {
    given.map_or(Json::Null, text)
}

fn object<const N: usize>(members: [(&str, Json); N]) -> Json {
    Json::Object(members.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}

/// The list of what `each` makes of `items` if there is to be a list, and null if not.
fn list<T>(there: bool, items: impl IntoIterator<Item = T>, each: impl FnMut(T) -> Json) -> Json {
    if there { Json::List(items.into_iter().map(each).collect()) } else { Json::Null }
}

/// The types that a schema says it has: all of them, but for the built-in scalars that no
/// field, argument or input field is of.
pub fn listed(schema: &Schema) -> Vec<TypeDefinition<'_>> {
    let of_types = schema.types().iter().flat_map(|ty| {
        let of_fields = ty.fields().iter().flat_map(|field| std::iter::once(field.ty()).chain(field.arguments().iter().map(|argument| argument.ty())));
        of_fields.chain(ty.input_fields().iter().map(|field| field.ty()))
    });
    let of_directives = schema.directive_definitions().iter().flat_map(|directive| directive.arguments().iter().map(|argument| argument.ty()));
    let referred: BTreeSet<usize> = of_types.chain(of_directives).map(|ty| ty.named().index()).collect();
    schema.types().iter().filter(|ty| !BUILT_IN.contains(&ty.name()) || referred.contains(&ty.id().index())).collect()
}

/// What the readers of `schema` say, in the shape that the introspection query of tools asks
/// for.
pub fn described(schema: &Schema) -> Json {
    let root = |operation| schema.root(operation).map_or(Json::Null, |ty| object([("name", text(ty.name()))]));
    let directives = schema.directive_definitions().iter().map(|directive| {
        object([
            ("name", text(directive.name())),
            ("description", optional(directive.description())),
            ("isRepeatable", Json::Boolean(directive.is_repeatable())),
            ("locations", list(true, directive.locations(), |location| text(location.as_str()))),
            ("args", list(true, directive.arguments(), |argument| input_value(schema, argument))),
            ("isDeprecated", Json::Boolean(directive.is_deprecated())),
            ("deprecationReason", optional(directive.deprecation())),
        ])
    });
    let answer = object([
        ("description", optional(schema.description())),
        ("queryType", root(OperationType::Query)),
        ("mutationType", root(OperationType::Mutation)),
        ("subscriptionType", root(OperationType::Subscription)),
        ("types", list(true, listed(schema), |ty| full_type(schema, ty))),
        ("directives", Json::List(directives.collect())),
    ]);
    object([("__schema", answer)])
}

fn full_type(schema: &Schema, ty: TypeDefinition<'_>) -> Json {
    let kind = ty.kind();
    let has_fields = matches!(kind, TypeKind::Object | TypeKind::Interface);
    object([
        ("kind", text(kind_name(kind))),
        ("name", text(ty.name())),
        ("description", optional(ty.description())),
        ("specifiedByURL", optional(ty.specified_by_url())),
        ("isOneOf", if kind == TypeKind::InputObject { Json::Boolean(ty.is_one_of()) } else { Json::Null }),
        ("fields", list(has_fields, ty.fields(), |field| self::field(schema, field))),
        ("inputFields", list(kind == TypeKind::InputObject, ty.input_fields(), |field| input_value(schema, field))),
        ("interfaces", list(has_fields, ty.interfaces(), |interface| type_ref(schema, TypeRef::new(interface.id())))),
        ("enumValues", list(kind == TypeKind::Enum, ty.values(), enum_value)),
        ("possibleTypes", list(matches!(kind, TypeKind::Interface | TypeKind::Union), ty.possible_types(), |object| type_ref(schema, TypeRef::new(object.id())))),
    ])
}

fn kind_name(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::Scalar => "SCALAR",
        TypeKind::Object => "OBJECT",
        TypeKind::Interface => "INTERFACE",
        TypeKind::Union => "UNION",
        TypeKind::Enum => "ENUM",
        TypeKind::InputObject => "INPUT_OBJECT",
    }
}

fn field(schema: &Schema, field: FieldDefinition<'_>) -> Json {
    object([
        ("name", text(field.name())),
        ("description", optional(field.description())),
        ("args", list(true, field.arguments(), |argument| input_value(schema, argument))),
        ("type", type_ref(schema, field.ty())),
        ("isDeprecated", Json::Boolean(field.is_deprecated())),
        ("deprecationReason", optional(field.deprecation())),
    ])
}

fn input_value(schema: &Schema, input: InputValueDefinition<'_>) -> Json {
    object([
        ("name", text(input.name())),
        ("description", optional(input.description())),
        ("type", type_ref(schema, input.ty())),
        ("defaultValue", input.default_value().map_or(Json::Null, |value| Json::String(value.to_string()))),
        ("isDeprecated", Json::Boolean(input.is_deprecated())),
        ("deprecationReason", optional(input.deprecation())),
    ])
}

fn enum_value(value: EnumValueDefinition<'_>) -> Json {
    object([
        ("name", text(value.name())),
        ("description", optional(value.description())),
        ("isDeprecated", Json::Boolean(value.is_deprecated())),
        ("deprecationReason", optional(value.deprecation())),
    ])
}

/// How many `ofType` the introspection query of tools has in each other.
const NESTED: usize = 9;

fn type_ref(schema: &Schema, ty: TypeRef) -> Json {
    chain(schema, &schema.written(ty).to_string(), NESTED)
}

/// The type that is written `written`, as `kind`, `name` and `left` levels of `ofType`. It is
/// taken apart as text: what ends in `!` is not null, and what is in brackets is a list.
pub fn chain(schema: &Schema, written: &str, left: usize) -> Json {
    let (kind, name, inner) = if let Some(inner) = written.strip_suffix('!') {
        ("NON_NULL", Json::Null, Some(inner))
    } else if let Some(inner) = written.strip_prefix('[') {
        ("LIST", Json::Null, Some(inner.strip_suffix(']').expect("a list ends")))
    } else {
        (kind_name(schema.type_named(written).expect("the type is of the schema").kind()), text(written), None)
    };
    let Some(left) = left.checked_sub(1) else {
        assert!(inner.is_none(), "`{written}` is left where the query ends");
        return object([("kind", text(kind)), ("name", name)]);
    };
    object([("kind", text(kind)), ("name", name), ("ofType", inner.map_or(Json::Null, |inner| chain(schema, inner, left)))])
}

/// Every default of the schema, each with what it is the default of.
pub fn defaults(schema: &Schema) -> Vec<(String, &Value)> {
    let of_types = schema.types().iter().flat_map(|ty| {
        let arguments = ty.fields().iter().flat_map(|field| field.arguments().iter());
        arguments.chain(ty.input_fields().iter()).map(move |input| (ty.name(), input))
    });
    let of_directives = schema.directive_definitions().iter().flat_map(|directive| directive.arguments().iter().map(move |input| (directive.name(), input)));
    of_types.chain(of_directives).filter_map(|(of, input)| Some((format!("{of}, {}", input.name()), input.default_value()?))).collect()
}

/// The first place where `answer` is not `expected`, with what is there.
pub fn difference(answer: &Json, expected: &Json) -> Option<String> {
    fn walk(at: &str, answer: &Json, expected: &Json) -> Option<String> {
        match (answer, expected) {
            (Json::Object(ours), Json::Object(theirs)) if ours.iter().map(|(key, _)| key).eq(theirs.iter().map(|(key, _)| key)) => {
                ours.iter().zip(theirs).find_map(|((key, ours), (_, theirs))| walk(&format!("{at}.{key}"), ours, theirs))
            }
            (Json::List(ours), Json::List(theirs)) if ours.len() == theirs.len() => {
                ours.iter().zip(theirs).enumerate().find_map(|(index, (ours, theirs))| walk(&format!("{at}[{index}]"), ours, theirs))
            }
            _ if answer == expected => None,
            _ => Some(format!("at {at} the answer has\n{answer}\nand it should be\n{expected}")),
        }
    }
    walk("data", answer, expected)
}

// ---- Random schemas ---------------------------------------------------------------------

/// A named type of a random schema, by its number among those of its kind.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    /// `String`, `Int`, `Float`, `Boolean` and `ID`.
    BuiltIn(usize),
    Scalar(usize),
    Enum(usize),
    Input(usize),
    Interface(usize),
    Object(usize),
    Union(usize),
}

const BUILT_IN: [&str; 5] = ["String", "Int", "Float", "Boolean", "ID"];

/// The text of a random schema that is valid.
///
/// What defaults could make invalid is left out from the start: a field of an input object
/// that has to be given, or has a default, is of an input object with a smaller number, and a
/// default says nothing of the fields that lead anywhere else.
pub fn generate(seed: u64) -> String {
    let mut random = Random::new(seed);
    let mut some = |least: usize, most: usize| least + random.below(most - least + 1);
    let counts = [some(0, 2), some(1, 3), some(0, 4), some(0, 4), some(1, 6), some(0, 3)];
    let [scalars, enums, inputs, interfaces, objects, unions] = counts;
    let one_of = (0..inputs).map(|_| random.once_in(3)).collect();
    let values = (0..enums).map(|_| 1 + random.below(4)).collect();
    let mut writer = Writer { random, out: String::new(), scalars, values, one_of, input_fields: Vec::new(), interfaces, objects, unions };
    writer.schema();
    writer.out
}

/// A field of an input object that is written: its name, its type, and whether it has to be
/// given.
#[derive(Clone)]
struct Written {
    name: String,
    named: Named,
    ty: String,
    required: bool,
}

struct Writer {
    random: Random,
    out: String,
    scalars: usize,
    /// How many values each enum has.
    values: Vec<usize>,
    /// Whether each input object is `@oneOf`.
    one_of: Vec<bool>,
    /// The fields of each input object that is written.
    input_fields: Vec<Vec<Written>>,
    interfaces: usize,
    objects: usize,
    unions: usize,
}

impl Writer {
    fn schema(&mut self) {
        let (mutation, subscription) = (self.objects > 1 && self.random.maybe(), self.objects > 2 && self.random.maybe());
        self.description();
        self.out.push_str("schema { query: Object0");
        self.out.push_str(if mutation { " mutation: Object1" } else { "" });
        self.out.push_str(if subscription { " subscription: Object2" } else { "" });
        self.out.push_str(" }\n");
        for number in 0..self.scalars {
            self.description();
            write!(self.out, "scalar Scalar{number}").unwrap();
            if self.random.maybe() {
                write!(self.out, " @specifiedBy(url: \"https://example.com/{number}?a=\\\"b\\\"\")").unwrap();
            }
            self.out.push('\n');
        }
        for number in 0..self.values.len() {
            self.description();
            writeln!(self.out, "enum Enum{number} {{").unwrap();
            for value in 0..self.values[number] {
                self.description();
                write!(self.out, "V{value}").unwrap();
                self.deprecation(true);
                self.out.push('\n');
            }
            self.out.push_str("}\n");
        }
        for number in 0..self.one_of.len() {
            self.input_object(number);
        }
        self.outputs();
        for number in 0..self.unions {
            self.description();
            let mut members: Vec<usize> = (0..self.objects).collect();
            self.random.shuffle(&mut members);
            members.truncate(1 + self.random.below(self.objects));
            let members: Vec<String> = members.iter().map(|object| format!("Object{object}")).collect();
            writeln!(self.out, "union Union{number} = {}", members.join(" | ")).unwrap();
        }
        for number in 0..self.random.below(4) {
            self.description();
            write!(self.out, "directive @directive{number}").unwrap();
            self.arguments();
            self.deprecation(true);
            self.out.push_str(if self.random.maybe() { " repeatable" } else { "" });
            let mut locations = manifold_schema::DirectiveLocation::ALL.to_vec();
            self.random.shuffle(&mut locations);
            locations.truncate(1 + self.random.below(5));
            let locations: Vec<&str> = locations.iter().map(|location| location.as_str()).collect();
            writeln!(self.out, " on {}", locations.join(" | ")).unwrap();
        }
    }

    fn input_object(&mut self, number: usize) {
        self.description();
        writeln!(self.out, "input Input{number}{} {{", if self.one_of[number] { " @oneOf" } else { "" }).unwrap();
        let mut fields = Vec::new();
        for at in 0..1 + self.random.below(4) {
            self.description();
            // The first is a leaf, so that every input object has a value.
            let named = if at == 0 { self.leaf() } else { self.input() };
            let mut ty = self.wrapped(named);
            let before = !matches!(named, Named::Input(other) if other >= number);
            if self.one_of[number] || !before {
                ty = ty.trim_end_matches('!').to_owned();
            }
            write!(self.out, "f{at}: {ty}").unwrap();
            let default = !self.one_of[number] && before && self.random.maybe();
            if default {
                let value = self.value(named, &ty);
                write!(self.out, " = {value}").unwrap();
            }
            let required = ty.ends_with('!') && !default;
            self.deprecation(!required);
            self.out.push('\n');
            fields.push(Written { name: format!("f{at}"), named, ty, required });
        }
        self.out.push_str("}\n");
        self.input_fields.push(fields);
    }

    /// The interfaces and the objects. Every one has fields of its own, and those of the
    /// interfaces it implements word for word, each with a description of its own.
    fn outputs(&mut self) {
        // The interfaces that each interface implements, those that it implements through
        // others included, and the texts of its own fields.
        let mut implemented: Vec<BTreeSet<usize>> = Vec::new();
        let mut own: Vec<Vec<String>> = Vec::new();
        for number in 0..self.interfaces + self.objects {
            let is_interface = number < self.interfaces;
            let mut implements = BTreeSet::new();
            for (interface, through) in implemented.iter().enumerate() {
                if self.random.once_in(3) {
                    implements.insert(interface);
                    implements.extend(through);
                }
            }
            self.description();
            match is_interface {
                true => write!(self.out, "interface Interface{number}").unwrap(),
                false => write!(self.out, "type Object{}", number - self.interfaces).unwrap(),
            }
            let mut order: Vec<usize> = implements.iter().copied().collect();
            self.random.shuffle(&mut order);
            for (at, interface) in order.iter().enumerate() {
                write!(self.out, "{}Interface{interface}", if at == 0 { " implements " } else { " & " }).unwrap();
            }
            self.out.push_str(" {\n");
            let mut fields = Vec::new();
            for at in 0..1 + self.random.below(4) {
                let start = std::mem::take(&mut self.out);
                write!(self.out, "f{number}_{at}").unwrap();
                self.arguments();
                let named = self.output();
                let ty = self.wrapped(named);
                write!(self.out, ": {ty}").unwrap();
                self.deprecation(true);
                fields.push(std::mem::replace(&mut self.out, start));
            }
            let mut all: Vec<String> = order.iter().flat_map(|interface| own[*interface].clone()).chain(fields.clone()).collect();
            self.random.shuffle(&mut all);
            for field in all {
                self.description();
                self.out.push_str(&field);
                self.out.push('\n');
            }
            self.out.push_str("}\n");
            if is_interface {
                implemented.push(implements);
                own.push(fields);
            }
        }
    }

    /// The arguments of a field or a directive, in parentheses, if it has any.
    fn arguments(&mut self) {
        let count = self.random.below(4);
        for at in 0..count {
            self.out.push_str(if at == 0 { "(" } else { ", " });
            self.description();
            let named = self.input();
            let ty = self.wrapped(named);
            write!(self.out, "a{at}: {ty}").unwrap();
            let default = self.random.maybe();
            if default {
                let value = self.value(named, &ty);
                write!(self.out, " = {value}").unwrap();
            }
            self.deprecation(default || !ty.ends_with('!'));
        }
        self.out.push_str(if count > 0 { ")" } else { "" });
    }

    fn leaf(&mut self) -> Named {
        match self.random.below(4) {
            0 if self.scalars > 0 => Named::Scalar(self.random.below(self.scalars)),
            1 => Named::Enum(self.random.below(self.values.len())),
            _ => Named::BuiltIn(self.random.below(BUILT_IN.len())),
        }
    }

    fn input(&mut self) -> Named {
        if !self.one_of.is_empty() && self.random.maybe() { Named::Input(self.random.below(self.one_of.len())) } else { self.leaf() }
    }

    fn output(&mut self) -> Named {
        match self.random.below(5) {
            0 | 1 => Named::Object(self.random.below(self.objects)),
            2 if self.interfaces > 0 => Named::Interface(self.random.below(self.interfaces)),
            3 if self.unions > 0 => Named::Union(self.random.below(self.unions)),
            _ => self.leaf(),
        }
    }

    /// `named` as it is written, under up to three lists.
    fn wrapped(&mut self, named: Named) -> String {
        let mut ty = match named {
            Named::BuiltIn(number) => BUILT_IN[number].to_owned(),
            Named::Scalar(number) => format!("Scalar{number}"),
            Named::Enum(number) => format!("Enum{number}"),
            Named::Input(number) => format!("Input{number}"),
            Named::Interface(number) => format!("Interface{number}"),
            Named::Object(number) => format!("Object{number}"),
            Named::Union(number) => format!("Union{number}"),
        };
        let lists = self.random.pick(&[0, 0, 0, 1, 1, 2, 3]);
        for level in 0..=lists {
            if level > 0 {
                ty = format!("[{ty}]");
            }
            if self.random.maybe() {
                ty.push('!');
            }
        }
        ty
    }

    /// A value of the type written `ty`, whose named type is `named`.
    fn value(&mut self, named: Named, ty: &str) -> String {
        let ty = match ty.strip_suffix('!') {
            Some(ty) => ty,
            None if self.random.once_in(5) => return "null".to_owned(),
            None => ty,
        };
        if let Some(item) = ty.strip_prefix('[') {
            let item = item.strip_suffix(']').expect("a list ends");
            let items: Vec<String> = (0..self.random.below(4)).map(|_| self.value(named, item)).collect();
            return format!("[{}]", items.join(", "));
        }
        match named {
            Named::Input(number) => self.input_object_value(number),
            Named::Enum(number) => format!("V{}", self.random.below(self.values[number])),
            Named::Scalar(_) => self.random.pick(&["{a: [1, B], c: {}}", "\"x\"", "99999999999999999999", "[]"]).to_owned(),
            Named::BuiltIn(number) => match BUILT_IN[number] {
                "Int" => self.random.pick(&["0", "-7", "2147483647"]).to_owned(),
                "Float" => self.random.pick(&["0", "-1.50", "6.02e23"]).to_owned(),
                "Boolean" => self.random.pick(&["true", "false"]).to_owned(),
                "ID" => self.random.pick(&["\"id\"", "12"]).to_owned(),
                _ => self.string(),
            },
            Named::Interface(_) | Named::Object(_) | Named::Union(_) => unreachable!("no input is of an output type"),
        }
    }

    fn input_object_value(&mut self, number: usize) -> String {
        let mut fields = self.input_fields[number].clone();
        if self.one_of[number] {
            // One field, and not null. The first is a leaf.
            fields.truncate(1);
            fields[0].ty.push('!');
        } else {
            fields.retain(|field| field.required || !matches!(field.named, Named::Input(other) if other >= number) && self.random.maybe());
            self.random.shuffle(&mut fields);
        }
        let fields: Vec<String> = fields.iter().map(|field| format!("{}: {}", field.name, self.value(field.named, &field.ty))).collect();
        format!("{{{}}}", fields.join(", "))
    }

    /// A description, or none, before what it describes.
    fn description(&mut self) {
        let said = self.random.pick(&["", "Plain.", "Two\nlines, \"quoted\"", "  indented \\ and\ttabbed", "é 本 \u{1f388}\u{2028}", "\u{1}\u{7f}\r\n", "\"\"\" inside"]);
        match self.random.below(4) {
            0 => manifold_syntax::write_string(&mut self.out, said).unwrap(),
            1 => manifold_syntax::write_block_string(&mut self.out, said, "  ").unwrap(),
            _ => return,
        }
        self.out.push(' ');
    }

    fn string(&mut self) -> String {
        let mut out = String::new();
        let said = self.random.pick(&["", "text", "a \"b\" \\ c", "line\nline", "\u{0}\u{1f}", "é 本 \u{1f388}"]);
        manifold_syntax::write_string(&mut out, said).unwrap();
        out
    }

    /// Now and then a `@deprecated`, where there `may` be one.
    fn deprecation(&mut self, may: bool) {
        if may && self.random.once_in(3) {
            self.out.push_str(" @deprecated");
            if self.random.maybe() {
                let reason = self.string();
                write!(self.out, "(reason: {reason})").unwrap();
            }
        }
    }
}
