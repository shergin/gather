//! Shared by the tests of the printer, of the round trip and of broken texts: a source of
//! random numbers, a rendering of a schema that shows all it says, a text that uses the whole
//! language of type systems, and a generator of random schemas that are valid.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::fmt::Display;
use std::sync::OnceLock;

use manifold_schema::*;

/// The schema that `text` says.
#[track_caller]
pub fn read(text: &str) -> Schema {
    match text.parse() {
        Ok(schema) => schema,
        Err(errors) => panic!("{errors}\nin the text:\n{text}"),
    }
}

/// How many things of each kind there are, by the label [`dump`] gives the kind.
pub type Tally = BTreeMap<String, usize>;

// ---- Random numbers ---------------------------------------------------------------------

/// A sequence of numbers that looks random and depends on its seed alone.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Random {
        Random(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from 0 up to `end`, which is left out.
    pub fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    /// True once in `n` times.
    pub fn once_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// True half of the time.
    pub fn maybe(&mut self) -> bool {
        self.once_in(2)
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for end in (1..items.len()).rev() {
            items.swap(end, self.below(end + 1));
        }
    }
}

// ---- What a schema says -----------------------------------------------------------------

/// Everything the readers of `schema` say: a line for each thing, under the thing it belongs
/// to, with its number. What is built in is shown like everything else.
///
/// Every number is shown as it is, so two schemas have the same dump only if their types,
/// fields, input values, enum values and directives are numbered alike. Printing keeps every
/// number: a schema is written in the order of its numbers, and a text gives numbers in the
/// order it defines things. What it does not keep is that something was said in an extension:
/// no reader says that, and neither does the dump.
///
/// What is absent has no line, so an absent description and an empty one differ. The ways to
/// reach one thing (by position, from the end, by number, by name) are checked against each
/// other on the way.
pub fn dump(schema: &Schema) -> String {
    Dump { schema, out: String::new(), level: 0, numbers: true }.schema()
}

/// The same without the numbers, and with what follows from their order taken out: types and
/// directive definitions are sorted by name, and so are the possible types of an interface.
/// For schemas whose types were first named in another order.
pub fn dump_without_numbers(schema: &Schema) -> String {
    Dump { schema, out: String::new(), level: 0, numbers: false }.schema()
}

/// The things of a dump, counted by kind.
pub fn tally(dump: &str) -> Tally {
    let mut tally = Tally::new();
    for line in dump.lines() {
        let label = line.split_whitespace().next().expect("a line has a label");
        count(&mut tally, label, 1);
    }
    tally
}

pub fn count(tally: &mut Tally, label: &str, more: usize) {
    match tally.get_mut(label) {
        Some(count) => *count += more,
        None => {
            tally.insert(label.to_owned(), more);
        }
    }
}

/// The things that every schema has: those of the smallest one, less its one type, its field
/// and its root.
pub fn built_in() -> &'static Tally {
    static BUILT_IN: OnceLock<Tally> = OnceLock::new();
    BUILT_IN.get_or_init(|| {
        let mut things = tally(&dump(&read("type Query { a: ID }")));
        for label in ["root", "type", "field", "type-reference"] {
            *things.get_mut(label).expect("the smallest schema has one") -= 1;
        }
        things
    })
}

/// The items of a list, after a check that each way to read the list gives the same ones.
/// Items are compared by what `$key` makes of them.
macro_rules! items {
    ($list:expr, $key:expr) => {{
        let list = $list;
        let items: Vec<_> = list.iter().collect();
        assert_eq!(list.len(), items.len());
        assert_eq!(list.is_empty(), items.is_empty());
        assert_eq!(list.iter().len(), items.len());
        assert!(list.get(items.len()).is_none());
        assert!(list.get(usize::MAX).is_none());
        let keys: Vec<_> = items.iter().copied().map($key).collect();
        assert!((0..items.len()).filter_map(|at| list.get(at)).map($key).eq(keys.iter().copied()));
        assert!(list.into_iter().rev().map($key).eq(keys.iter().copied().rev()));
        items
    }};
}

struct Dump<'a> {
    schema: &'a Schema,
    out: String,
    level: usize,
    numbers: bool,
}

impl<'a> Dump<'a> {
    /// One thing: its kind, and what it says itself.
    fn line(&mut self, label: impl Display, says: impl Display) {
        let line = format!("{:indent$}{label} {says}", "", indent = self.level * 2);
        self.out.push_str(line.trim_end());
        self.out.push('\n');
    }

    /// What `each` writes stands under the line written last.
    fn under(&mut self, each: impl FnOnce(&mut Self)) {
        self.level += 1;
        each(self);
        self.level -= 1;
    }

    /// A name, with the number of what it names if numbers are shown.
    fn numbered(&self, name: &str, index: usize) -> String {
        match self.numbers {
            true => format!("{name} #{index}"),
            false => name.to_owned(),
        }
    }

    fn schema(mut self) -> String {
        let schema = self.schema;
        self.line("schema", "");
        self.under(|dump| {
            dump.description(schema.description());
            dump.directives(schema.directives());
            for operation in [OperationType::Query, OperationType::Mutation, OperationType::Subscription] {
                if let Some(root) = schema.root(operation) {
                    dump.line("root", format!("{operation} {}", dump.numbered(root.name(), root.id().index())));
                }
            }
            assert_eq!(schema.root(OperationType::Query).map(TypeDefinition::id), Some(schema.query_type().id()));
        });

        let mut directives = items!(schema.directive_definitions(), DirectiveDefinition::id);
        for (index, directive) in directives.iter().enumerate() {
            assert_eq!(directive.id().index(), index, "the numbers of directives are dense");
            assert_eq!(schema.directive_definition(directive.id()).name(), directive.name());
            assert_eq!(schema.directive_named(directive.name()).map(DirectiveDefinition::id), Some(directive.id()));
        }
        let mut types = items!(schema.types(), TypeDefinition::id);
        for (index, ty) in types.iter().enumerate() {
            assert_eq!(ty.id().index(), index, "the numbers of types are dense");
            assert_eq!(schema.type_definition(ty.id()).name(), ty.name());
            assert_eq!(schema.type_named(ty.name()).map(TypeDefinition::id), Some(ty.id()));
        }
        assert!(schema.type_named(ABSENT).is_none() && schema.directive_named(ABSENT).is_none());

        if !self.numbers {
            directives.sort_by_key(|directive| directive.name());
            types.sort_by_key(|ty| ty.name());
        }
        directives.into_iter().for_each(|directive| self.directive_definition(directive));
        types.into_iter().for_each(|ty| self.type_definition(ty));
        self.out
    }

    fn description(&mut self, description: Option<&str>) {
        if let Some(description) = description {
            self.line("description", format!("{description:?}"));
        }
    }

    fn deprecation(&mut self, deprecation: Option<&str>, is_deprecated: bool) {
        assert_eq!(deprecation.is_some(), is_deprecated);
        if let Some(reason) = deprecation {
            self.line("deprecation", format!("{reason:?}"));
        }
    }

    fn directives(&mut self, directives: List<'a, Directive<'a>>) {
        let key = |directive: Directive<'a>| (directive.definition().id(), directive.arguments().len());
        for directive in items!(directives, key) {
            assert_eq!(directive.name(), directive.definition().name());
            assert!(directive.argument(ABSENT).is_none());
            self.line("directive", self.numbered(directive.name(), directive.definition().id().index()));
            self.under(|dump| {
                for argument in items!(directive.arguments(), Argument::name) {
                    assert_eq!(directive.argument(argument.name()), Some(argument.value()));
                    dump.line("argument", argument.name());
                    dump.under(|dump| dump.value(argument.value()));
                }
            });
        }
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Null => self.line("value-null", ""),
            Value::Int(text) => self.line("value-int", text),
            Value::Float(text) => self.line("value-float", text),
            Value::String(text) => self.line("value-string", format!("{text:?}")),
            Value::Boolean(value) => self.line("value-boolean", value),
            Value::Enum(name) => self.line("value-enum", name),
            Value::List(values) => {
                self.line("value-list", values.len());
                self.under(|dump| values.iter().for_each(|value| dump.value(value)));
            }
            Value::Object(fields) => {
                self.line("value-object", fields.len());
                self.under(|dump| {
                    for (name, value) in fields {
                        dump.line("object-field", name);
                        dump.under(|dump| dump.value(value));
                    }
                });
            }
        }
    }

    /// A type as its name, its number of list wrappers, and `?` or `!` for each level from
    /// the outermost in.
    fn ty(&mut self, ty: TypeRef) {
        let named = self.schema.type_definition(ty.named());
        let mut levels = String::new();
        let mut written = named.name().to_owned();
        let mut inner = Some(ty);
        for level in 0..=ty.depth() {
            let at = inner.expect("a level for each wrapper");
            assert_eq!(at.is_nullable(), ty.nullable(level));
            assert_eq!(at.depth(), ty.depth() - level);
            assert_eq!(at.is_list(), level < ty.depth());
            levels.push(if ty.nullable(level) { '?' } else { '!' });
            inner = at.item();
        }
        assert!(inner.is_none());
        for (from_inside, level) in levels.chars().rev().enumerate() {
            if from_inside > 0 {
                written = format!("[{written}]");
            }
            if level == '!' {
                written.push('!');
            }
        }
        assert_eq!(self.schema.written(ty).to_string(), written);
        self.line("type-reference", format!("{} {} {levels}", self.numbered(named.name(), named.id().index()), ty.depth()));
    }

    fn input_values(&mut self, label: &str, inputs: List<'a, InputValueDefinition<'a>>, find: impl Fn(&str) -> Option<InputValueDefinition<'a>>) {
        assert!(find(ABSENT).is_none());
        for input in items!(inputs, InputValueDefinition::id) {
            assert_eq!(find(input.name()).map(InputValueDefinition::id), Some(input.id()));
            assert_eq!(self.schema.input_value(input.id()).name(), input.name());
            let required = if input.is_required() { "required" } else { "optional" };
            self.line(label, format!("{} {required}", self.numbered(input.name(), input.id().index())));
            self.under(|dump| {
                dump.description(input.description());
                dump.ty(input.ty());
                if let Some(default) = input.default_value() {
                    dump.line("default", "");
                    dump.under(|dump| dump.value(default));
                }
                dump.directives(input.directives());
                dump.deprecation(input.deprecation(), input.is_deprecated());
            });
        }
    }

    fn directive_definition(&mut self, directive: DirectiveDefinition<'a>) {
        let mut says = self.numbered(directive.name(), directive.id().index());
        for (holds, word) in [(directive.is_built_in(), " built-in"), (directive.is_repeatable(), " repeatable")] {
            says.push_str(if holds { word } else { "" });
        }
        self.line("directive-definition", says);
        self.under(|dump| {
            dump.description(directive.description());
            dump.input_values("argument-definition", directive.arguments(), |name| directive.argument(name));
            dump.directives(directive.directives());
            dump.deprecation(directive.deprecation(), directive.is_deprecated());
            let locations: Vec<_> = directive.locations().collect();
            let allowed: Vec<_> = DirectiveLocation::ALL.iter().copied().filter(|&location| directive.allows(location)).collect();
            assert_eq!(locations, allowed);
            for location in locations {
                dump.line(format!("location-{location}"), "");
            }
        });
    }

    /// Every list a type can have is read, whatever its kind.
    fn type_definition(&mut self, ty: TypeDefinition<'a>) {
        let mut says = self.numbered(ty.name(), ty.id().index());
        let flags = [
            (ty.is_built_in(), " built-in"),
            (ty.is_input(), " input"),
            (ty.is_output(), " output"),
            (ty.is_leaf(), " leaf"),
            (ty.is_composite(), " composite"),
            (ty.is_abstract(), " abstract"),
        ];
        for (holds, word) in flags {
            says.push_str(if holds { word } else { "" });
        }
        self.line(ty.kind().keyword(), says);
        self.under(|dump| {
            dump.description(ty.description());
            if let Some(url) = ty.specified_by_url() {
                dump.line("specified-by", format!("{url:?}"));
            }
            if ty.is_one_of() {
                dump.line("one-of", "");
            }
            dump.directives(ty.directives());
            dump.related_types(ty);

            assert!(ty.field(ABSENT).is_none() && ty.value(ABSENT).is_none());
            for field in items!(ty.fields(), FieldDefinition::id) {
                assert_eq!(ty.field(field.name()).map(FieldDefinition::id), Some(field.id()));
                assert_eq!(dump.schema.field(field.id()).name(), field.name());
                assert_eq!(field.parent().id(), ty.id());
                dump.line("field", dump.numbered(field.name(), field.id().index()));
                dump.under(|dump| {
                    dump.description(field.description());
                    dump.input_values("argument-definition", field.arguments(), |name| field.argument(name));
                    dump.ty(field.ty());
                    dump.directives(field.directives());
                    dump.deprecation(field.deprecation(), field.is_deprecated());
                });
            }
            for value in items!(ty.values(), EnumValueDefinition::id) {
                assert_eq!(ty.value(value.name()).map(EnumValueDefinition::id), Some(value.id()));
                dump.line("enum-value", dump.numbered(value.name(), value.id().index()));
                dump.under(|dump| {
                    dump.description(value.description());
                    dump.directives(value.directives());
                    dump.deprecation(value.deprecation(), value.is_deprecated());
                });
            }
            dump.input_values("input-field", ty.input_fields(), |name| ty.input_field(name));
        });
    }

    /// The interfaces of `ty` and its possible types.
    fn related_types(&mut self, ty: TypeDefinition<'a>) {
        let interfaces = items!(ty.interfaces(), TypeDefinition::id);
        let mut possible = items!(ty.possible_types(), TypeDefinition::id);
        // Each type against each other takes too long where there are thousands.
        if self.schema.types().len() <= 100 {
            for other in self.schema.types() {
                let id = other.id();
                assert_eq!(ty.implements(id), interfaces.iter().any(|interface| interface.id() == id));
                assert_eq!(ty.is_possible(id), id == ty.id() || possible.iter().any(|possible| possible.id() == id));
            }
        }
        for interface in interfaces {
            self.line("implements", self.numbered(interface.name(), interface.id().index()));
        }
        let label = if ty.kind() == TypeKind::Union { "member" } else { "possible" };
        if !self.numbers && ty.kind() == TypeKind::Interface {
            possible.sort_by_key(|possible| possible.name());
        }
        for possible in possible {
            self.line(label, self.numbered(possible.name(), possible.id().index()));
        }
    }
}

/// A name that no schema of these tests uses.
const ABSENT: &str = "absent_from_every_schema";

// ---- A text that uses the whole language ------------------------------------------------

/// Every construct of the language of type systems at least once, written by hand.
pub const WHOLE: &str = r####"# every construct
"""a schema""" schema @every(a: 1) { query: Root mutation: Change }
extend schema @again { subscription: Watch }
extend schema @again
"a directive" directive @every("an argument" a: Int = 1 @again, b: Filter, c: Any) @again repeatable on
  | QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
  | SCHEMA | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION
directive @again repeatable on SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM
  | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION
directive @old on FIELD
extend directive @old @deprecated(reason: "use \"@every\"")
extend directive @deprecated @again
extend scalar Int @again
directive @skip(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"""
A scalar.
  Indented.

\""" quoted \"""
"""
scalar Any @specifiedBy(url: "https://example.com/é")
extend scalar Any @again
type Root implements & Node & Named @every(b: {name: "x", deep: {kinds: RED}}, c: {any: [1, -2.5e3, "s", true, null, KIND, {}]}) {
  id: ID!
  "a field" name("an argument" first: Int = 10 @again, after: ID = 5): String! @deprecated
  search(by: Filter = {name: "\u00e9\n"}, one: One = {id: 1}, lists: [[Float!]!] = 1): [Either!]!
}
type Change
extend type Change { do(it: [Color!]! = [RED, GREEN]): Root }
extend type Change @again
type Watch { root: Root! }
extend type Watch implements Node { id: ID! }
interface Named implements Node { id: ID name: String @deprecated(reason: "") }
interface Node
extend interface Node @every { "of node" id: ID }
"a union" union Either @every = | Root | Change
extend union Either = Watch
extend union Either @again
"an enum" enum Color @again { "red" RED @deprecated(reason: "blood") GREEN enum }
extend enum Color @again { BLUE }
"an input" input Filter @again { "a name" name: String = "" @again deep: Filter kinds: [Color!] = GREEN }
extend input Filter @again { more: Int = 1 @deprecated }
input One @oneOf { id: ID name: String }
type Mutation { not: Any }
# the end"####;

// ---- Random schemas ---------------------------------------------------------------------

/// A definition or an extension, as the tokens it is written with.
#[derive(Clone)]
pub struct Definition {
    pub tokens: Vec<String>,
    pub is_extension: bool,
}

/// A random schema that is valid.
pub struct Generated {
    /// In the order of the text.
    pub definitions: Vec<Definition>,
    pub text: String,
    /// What the schema is made of, by the labels of [`dump`], with what is built in. It is
    /// counted as it is written, so a reader that drops something is caught by the count.
    pub things: Tally,
    /// The ways of writing that a schema does not show once it is read, counted.
    pub forms: Tally,
}

/// The schema that belongs to `seed`.
pub fn generate(seed: u64) -> Generated {
    let mut writer = Writer::new(seed);
    writer.plan();
    writer.write();
    let Writer { mut random, mut definitions, things, forms, .. } = writer;
    random.shuffle(&mut definitions);
    let text = space(&tokens(&definitions), &mut random);
    Generated { definitions, text, things, forms }
}

/// The tokens of `definitions`, one after the other.
pub fn tokens(definitions: &[Definition]) -> Vec<String> {
    definitions.iter().flat_map(|definition| definition.tokens.iter().cloned()).collect()
}

/// `tokens` as one text, with random white space, line terminators, commas, comments and
/// byte order marks around them. Where two tokens would run into one, something is always
/// between them.
pub fn space(tokens: &[String], random: &mut Random) -> String {
    let most = random.pick(&[0, 1, 1, 4]);
    let mut text = String::new();
    gap(&mut text, random, most, false);
    for (at, token) in tokens.iter().enumerate() {
        if at > 0 {
            gap(&mut text, random, most, run_together(&tokens[at - 1], token));
        }
        text.push_str(token);
    }
    gap(&mut text, random, most, false);
    text
}

/// Whether `first` and `second` need something between them.
fn run_together(first: &str, second: &str) -> bool {
    let word = |c: char| c == '_' || c == '-' || c.is_ascii_alphanumeric();
    first.starts_with(word) && second.starts_with(word) || first.ends_with('"') && second.starts_with('"')
}

/// Up to `most` pieces of what is ignored between tokens, and at least one if `needed`.
fn gap(text: &mut String, random: &mut Random, most: usize, needed: bool) {
    for _ in 0..random.below(most + 1).max(needed.into()) {
        text.push_str(random.pick(&[" ", " ", " ", "\t", "\n", "\n", "\r", "\r\n", ",", "\u{feff}", "# \"é{\n", "#\"\"\"\r\n"]));
    }
}

/// The type of a generated field or argument.
#[derive(Clone)]
struct Ty {
    named: Named,
    /// Whether each level is non-null, from the outermost to the named type.
    non_null: Vec<bool>,
}

impl Ty {
    fn is_list(&self) -> bool {
        self.non_null.len() > 1
    }
}

/// A type by its place among the generated ones of its kind.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    BuiltIn(&'static str),
    Scalar(usize),
    Enum(usize),
    Input(usize),
    Object(usize),
    Interface(usize),
    Union(usize),
}

#[derive(Clone)]
struct Input {
    name: String,
    ty: Ty,
    has_default: bool,
}

impl Input {
    fn is_required(&self) -> bool {
        self.ty.non_null[0] && !self.has_default
    }
}

struct InputObject {
    name: String,
    one_of: bool,
    fields: Vec<Input>,
}

#[derive(Clone)]
struct Field {
    name: String,
    ty: Ty,
    arguments: Vec<Input>,
    deprecated: bool,
}

/// An object or an interface.
struct Fielded {
    name: String,
    /// With every interface that these implement.
    interfaces: Vec<usize>,
    fields: Vec<Field>,
}

/// What a directive's definition may use, so that no directive uses itself.
///
/// A directive uses those applied to its definition and its arguments, and those applied in
/// the types of its arguments. `Bare` ones have no arguments and nothing applied, so they may
/// be applied anywhere, the built-in scalars and directives included. `Plain` ones have
/// arguments of built-in scalars, so what is given as a value may carry them. `Rich` ones
/// have arguments of any type, and are applied only to what no argument refers to.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Class {
    Bare,
    Plain,
    Rich,
}

struct DirectiveShape {
    name: String,
    class: Class,
    arguments: Vec<Input>,
    repeatable: bool,
    locations: Vec<DirectiveLocation>,
}

/// Which directives may be applied somewhere: those of a class up to `class`, before the one
/// numbered `before`.
#[derive(Clone, Copy)]
struct Allowed {
    class: Class,
    before: usize,
}

const ANY: Allowed = Allowed { class: Class::Rich, before: usize::MAX };
/// For what an argument of a directive may refer to.
const PLAIN: Allowed = Allowed { class: Class::Plain, before: usize::MAX };
const BARE: Allowed = Allowed { class: Class::Bare, before: usize::MAX };

/// An applied directive, or a part of a type: a field, a value, a member.
type Tokens = Vec<String>;

/// What a type definition is made of, before it is split into a definition and extensions.
#[derive(Default)]
struct Parts {
    description: Tokens,
    interfaces: Vec<Tokens>,
    directives: Vec<Tokens>,
    /// Directives that only the definition may have.
    fixed: Vec<Tokens>,
    body: Vec<Tokens>,
}

/// Plans a random schema, then writes the tokens of it.
struct Writer {
    random: Random,
    /// The tokens of what is being written.
    out: Tokens,
    definitions: Vec<Definition>,
    things: Tally,
    forms: Tally,
    /// The names of types that are taken.
    type_names: HashSet<String>,
    /// The names of what interfaces give to those that implement them.
    inherited_names: HashSet<String>,
    directives: Vec<DirectiveShape>,
    scalars: Vec<String>,
    enums: Vec<(String, Vec<String>)>,
    inputs: Vec<InputObject>,
    interfaces: Vec<Fielded>,
    objects: Vec<Fielded>,
    unions: Vec<(String, Vec<usize>)>,
    /// How many of the first objects are root types, and of which operations.
    roots: Vec<&'static str>,
    /// Whether the root types have the default names, and are found by them.
    by_default: bool,
}

const WORDS: [&str; 24] = [
    "type",
    "input",
    "on",
    "query",
    "mutation",
    "schema",
    "extend",
    "enum",
    "union",
    "scalar",
    "interface",
    "implements",
    "directive",
    "repeatable",
    "fragment",
    "id",
    "name",
    "User",
    "_",
    "_0",
    "a",
    "Z9",
    "node",
    "QUERY",
];

const BUILT_IN: [Named; 5] = [Named::BuiltIn("String"), Named::BuiltIn("Int"), Named::BuiltIn("Float"), Named::BuiltIn("Boolean"), Named::BuiltIn("ID")];

impl Writer {
    fn new(seed: u64) -> Writer {
        Writer {
            random: Random::new(seed),
            out: Vec::new(),
            definitions: Vec::new(),
            things: built_in().clone(),
            forms: Tally::new(),
            type_names: ["Query", "Mutation", "Subscription", "String", "Int", "Float", "Boolean", "ID"].map(str::to_owned).into(),
            inherited_names: HashSet::new(),
            directives: Vec::new(),
            scalars: Vec::new(),
            enums: Vec::new(),
            inputs: Vec::new(),
            interfaces: Vec::new(),
            objects: Vec::new(),
            unions: Vec::new(),
            roots: Vec::new(),
            by_default: false,
        }
    }

    // ---- The plan ----

    fn plan(&mut self) {
        for _ in 0..self.random.below(3) {
            let name = self.type_name();
            self.scalars.push(name);
        }
        for _ in 0..self.random.below(3) {
            let name = self.type_name();
            let values = (0..self.some()).map(|_| ()).collect::<Vec<_>>();
            let mut taken = HashSet::new();
            let values = values.iter().map(|()| self.fresh(&mut taken)).collect();
            self.enums.push((name, values));
        }
        self.plan_inputs();
        self.plan_directives();
        self.plan_outputs();
    }

    fn plan_inputs(&mut self) {
        let names: Vec<String> = (0..self.random.below(4)).map(|_| self.type_name()).collect();
        for (index, name) in names.iter().enumerate() {
            let one_of = self.random.once_in(4);
            let mut taken = HashSet::new();
            let mut fields = Vec::new();
            for number in 0..self.some() {
                // The first field of a `@oneOf` input object always has a value that ends.
                let named = match !(one_of && number == 0) && self.random.once_in(2) {
                    true => Named::Input(self.random.below(names.len())),
                    false => self.leaf(),
                };
                let mut ty = self.ty(named);
                // What refers to this object or a later one must not need one, or giving a
                // value would have no end.
                let ahead = matches!(named, Named::Input(other) if other >= index);
                if one_of || ahead && !ty.is_list() {
                    ty.non_null[0] = false;
                }
                // A default leads to earlier input objects only, so none leads to itself.
                let has_default = !one_of && !ahead && self.random.once_in(3);
                fields.push(Input { name: self.fresh(&mut taken), ty, has_default });
            }
            self.inputs.push(InputObject { name: name.clone(), one_of, fields });
        }
    }

    fn plan_directives(&mut self) {
        let mut taken: HashSet<String> = ["include", "skip", "deprecated", "specifiedBy", "oneOf"].map(str::to_owned).into();
        for number in 0..self.random.below(6) {
            let class = match number {
                0 => Class::Bare,
                1 | 2 => Class::Plain,
                _ => Class::Rich,
            };
            let mut arguments = Vec::new();
            let mut names = HashSet::new();
            let most = if class == Class::Bare { 0 } else { self.random.below(4) };
            for _ in 0..most {
                let named = if class == Class::Plain { self.random.pick(&BUILT_IN) } else { self.input_type() };
                let ty = self.ty(named);
                arguments.push(Input { name: self.fresh(&mut names), ty, has_default: self.random.once_in(3) });
            }
            let mut locations = DirectiveLocation::ALL.to_vec();
            self.random.shuffle(&mut locations);
            let most = self.random.pick(&[1, 4, 12, 20]);
            locations.truncate(1 + self.random.below(most));
            let shape = DirectiveShape { name: self.fresh(&mut taken), class, arguments, repeatable: self.maybe(), locations };
            self.directives.push(shape);
        }
    }

    fn plan_outputs(&mut self) {
        self.by_default = self.maybe();
        let mut roots = vec!["query"];
        for operation in ["mutation", "subscription"] {
            if self.random.once_in(3) {
                roots.push(operation);
            }
        }
        self.roots = roots;

        // Who implements whom comes first: what may stand for what depends on it.
        let interface_count = self.random.below(4);
        for index in 0..interface_count {
            let interfaces = self.some_interfaces(index);
            let name = self.type_name();
            self.interfaces.push(Fielded { name, interfaces, fields: Vec::new() });
        }
        for index in 0..self.roots.len() + self.random.below(4) {
            let name = match self.roots.get(index).copied() {
                // A mutation or subscription type may have another name if an extension says so.
                Some(operation) if self.by_default && (index == 0 || self.maybe()) || !self.by_default && self.random.once_in(3) => default_name(operation).to_owned(),
                _ => self.type_name(),
            };
            let interfaces = self.some_interfaces(interface_count);
            self.objects.push(Fielded { name, interfaces, fields: Vec::new() });
        }
        for _ in 0..self.random.below(3) {
            let mut members: Vec<usize> = (0..self.objects.len()).collect();
            self.random.shuffle(&mut members);
            members.truncate(self.some());
            let name = self.type_name();
            self.unions.push((name, members));
        }
        // A type may have a default name that no operation starts at, if the schema says
        // where operations start.
        if !self.by_default && self.maybe() {
            let name = default_name(self.random.pick(&["query", "mutation", "subscription"])).to_owned();
            if self.objects.iter().all(|object| object.name != name) {
                count(&mut self.forms, "default-name-not-root", 1);
                match self.random.below(3) {
                    0 => self.scalars.push(name),
                    1 => self.enums.push((name, vec!["query".to_owned()])),
                    _ => self.unions.push((name, vec![0])),
                }
            }
        }

        // One interface at most declares a narrower type than the interfaces it implements:
        // two could narrow one field in ways that no type can satisfy together.
        let narrowing = self.random.below(interface_count.max(1));
        for index in 0..interface_count {
            let fields = self.fields(Named::Interface(index), index == narrowing);
            self.interfaces[index].fields = fields;
        }
        for index in 0..self.objects.len() {
            let fields = self.fields(Named::Object(index), true);
            self.objects[index].fields = fields;
        }
    }

    /// Some of the first `count` interfaces, with all that these implement, in any order.
    fn some_interfaces(&mut self, count: usize) -> Vec<usize> {
        let mut chosen = Vec::new();
        for index in 0..count {
            if self.random.once_in(3) {
                chosen.push(index);
                chosen.extend(&self.interfaces[index].interfaces);
            }
        }
        chosen.sort_unstable();
        chosen.dedup();
        self.random.shuffle(&mut chosen);
        chosen
    }

    /// The fields of an object or interface: what its interfaces ask for, and its own.
    fn fields(&mut self, owner: Named, narrows: bool) -> Vec<Field> {
        let (interfaces, is_interface) = match owner {
            Named::Interface(index) => (self.interfaces[index].interfaces.clone(), true),
            Named::Object(index) => (self.objects[index].interfaces.clone(), false),
            _ => unreachable!("only an object or an interface has fields"),
        };
        let mut fields: Vec<Field> = Vec::new();
        for &interface in &interfaces {
            for declared in self.interfaces[interface].fields.clone() {
                let Some(at) = fields.iter().position(|field| field.name == declared.name) else {
                    fields.push(declared);
                    continue;
                };
                // Of two declarations, the narrower type, and the arguments of both.
                if self.stands_for(declared.ty.named, fields[at].ty.named) {
                    fields[at].ty.named = declared.ty.named;
                }
                for (level, &non_null) in declared.ty.non_null.iter().enumerate() {
                    fields[at].ty.non_null[level] |= non_null;
                }
                fields[at].deprecated &= declared.deprecated;
                for argument in declared.arguments {
                    if fields[at].arguments.iter().all(|other| other.name != argument.name) {
                        fields[at].arguments.push(argument);
                    }
                }
            }
        }
        for field in &mut fields {
            count(&mut self.forms, "inherited-field", 1);
            if narrows && self.random.once_in(2) {
                let narrower: Vec<Named> = self.outputs().into_iter().filter(|&other| self.stands_for(other, field.ty.named)).collect();
                let named = self.random.pick(&narrower);
                if named != field.ty.named {
                    count(&mut self.forms, "narrowed-field", 1);
                    field.ty.named = named;
                }
            }
            for level in &mut field.ty.non_null {
                *level |= self.random.once_in(4);
            }
            field.deprecated &= self.maybe();
            if self.random.once_in(4) {
                let argument = self.inherited_argument();
                field.arguments.push(argument);
            }
            for argument in &mut field.arguments {
                // An argument that one of the interfaces does not have can be left out: who
                // knows only that interface does not give it.
                let mut declarations = interfaces.iter().flat_map(|&at| &self.interfaces[at].fields).filter(|declared| declared.name == field.name);
                let is_in_each = declarations.all(|declared| declared.arguments.iter().any(|other| other.name == argument.name));
                argument.has_default = self.random.once_in(3) || !is_in_each && argument.ty.non_null[0];
            }
            self.random.shuffle(&mut field.arguments);
        }

        let mut taken = self.inherited_names.clone();
        let own = if fields.is_empty() { self.some() } else { self.random.below(3) };
        for _ in 0..own {
            let outputs = self.outputs();
            let named = if self.random.once_in(3) { self.leaf() } else { self.random.pick(&outputs) };
            let ty = self.ty(named);
            let name = match is_interface {
                true => self.inherited_name(),
                false => self.fresh(&mut taken),
            };
            let arguments = match self.random.once_in(3) {
                true if is_interface => (0..self.some()).map(|_| self.inherited_argument()).collect(),
                true => self.own_arguments(),
                false => Vec::new(),
            };
            fields.push(Field { name, ty, arguments, deprecated: self.random.once_in(5) });
        }
        self.random.shuffle(&mut fields);
        fields
    }

    fn own_arguments(&mut self) -> Vec<Input> {
        let mut taken = HashSet::new();
        let mut arguments = Vec::new();
        for _ in 0..self.some() {
            let named = self.input_type();
            let ty = self.ty(named);
            arguments.push(Input { name: self.fresh(&mut taken), ty, has_default: self.random.once_in(3) });
        }
        arguments
    }

    fn inherited_argument(&mut self) -> Input {
        let named = self.input_type();
        let ty = self.ty(named);
        Input { name: self.inherited_name(), ty, has_default: self.random.once_in(3) }
    }

    /// A name that nothing else has that interfaces hand down.
    fn inherited_name(&mut self) -> String {
        let mut taken = std::mem::take(&mut self.inherited_names);
        let name = self.fresh(&mut taken);
        self.inherited_names = taken;
        name
    }

    fn type_name(&mut self) -> String {
        let mut taken = std::mem::take(&mut self.type_names);
        let name = self.fresh(&mut taken);
        self.type_names = taken;
        name
    }

    /// A name that is not in `taken`, and is from now on.
    fn fresh(&mut self, taken: &mut HashSet<String>) -> String {
        let mut name = match self.maybe() {
            true => self.random.pick(&WORDS).to_owned(),
            false => {
                let mut name = String::from(self.random.pick(&['a', 'k', 'z', 'A', 'M', 'Z']));
                for _ in 0..self.random.below(8) {
                    name.push(self.random.pick(&['a', 'e', 'z', 'B', 'E', 'Z', '_', '0', '9']));
                }
                name
            }
        };
        while !taken.insert(name.clone()) {
            name.push(self.random.pick(&['a', 'x', '1', '7', 'Q']));
        }
        name
    }

    /// Between one and three.
    fn some(&mut self) -> usize {
        self.random.pick(&[1, 1, 2, 3])
    }

    fn maybe(&mut self) -> bool {
        self.random.maybe()
    }

    fn ty(&mut self, named: Named) -> Ty {
        let depth = match self.random.once_in(300) {
            true => usize::from(TypeRef::MAX_DEPTH),
            false => self.random.pick(&[0, 0, 0, 1, 1, 2, 4]),
        };
        Ty { named, non_null: (0..=depth).map(|_| self.random.once_in(3)).collect() }
    }

    /// A scalar or an enum.
    fn leaf(&mut self) -> Named {
        match self.random.below(4) {
            0 if !self.scalars.is_empty() => Named::Scalar(self.random.below(self.scalars.len())),
            1 if !self.enums.is_empty() => Named::Enum(self.random.below(self.enums.len())),
            _ => self.random.pick(&BUILT_IN),
        }
    }

    fn input_type(&mut self) -> Named {
        match !self.inputs.is_empty() && self.random.once_in(3) {
            true => Named::Input(self.random.below(self.inputs.len())),
            false => self.leaf(),
        }
    }

    fn outputs(&self) -> Vec<Named> {
        let mut outputs = BUILT_IN.to_vec();
        outputs.extend((0..self.scalars.len()).map(Named::Scalar));
        outputs.extend((0..self.enums.len()).map(Named::Enum));
        for _ in 0..3 {
            outputs.extend((0..self.objects.len()).map(Named::Object));
            outputs.extend((0..self.interfaces.len()).map(Named::Interface));
            outputs.extend((0..self.unions.len()).map(Named::Union));
        }
        outputs
    }

    /// Whether a field of type `one` may stand where `other` is declared.
    fn stands_for(&self, one: Named, other: Named) -> bool {
        one == other
            || match (one, other) {
                (Named::Object(one), Named::Interface(other)) => self.objects[one].interfaces.contains(&other),
                (Named::Interface(one), Named::Interface(other)) => self.interfaces[one].interfaces.contains(&other),
                (Named::Object(one), Named::Union(other)) => self.unions[other].1.contains(&one),
                _ => false,
            }
    }

    fn name_of(&self, named: Named) -> &str {
        match named {
            Named::BuiltIn(name) => name,
            Named::Scalar(index) => &self.scalars[index],
            Named::Enum(index) => &self.enums[index].0,
            Named::Input(index) => &self.inputs[index].name,
            Named::Object(index) => &self.objects[index].name,
            Named::Interface(index) => &self.interfaces[index].name,
            Named::Union(index) => &self.unions[index].0,
        }
    }

    // ---- The text ----

    fn put(&mut self, token: impl Into<String>) {
        self.out.push(token.into());
    }

    fn thing(&mut self, label: impl AsRef<str>) {
        count(&mut self.things, label.as_ref(), 1);
    }

    fn form(&mut self, label: impl AsRef<str>) {
        count(&mut self.forms, label.as_ref(), 1);
    }

    /// The tokens that `write` puts.
    fn written(&mut self, write: impl FnOnce(&mut Self)) -> Tokens {
        let before = std::mem::take(&mut self.out);
        write(self);
        std::mem::replace(&mut self.out, before)
    }

    fn define(&mut self, is_extension: bool, tokens: Tokens) {
        self.definitions.push(Definition { tokens, is_extension });
    }

    fn write(&mut self) {
        self.schema();
        for index in 0..self.directives.len() {
            self.directive_definition(index);
        }
        self.built_in();
        for index in 0..self.scalars.len() {
            let mut parts = self.described(PLAIN, DirectiveLocation::Scalar);
            if self.maybe() {
                self.thing("specified-by");
                let applied = self.written(|writer| writer.applied_with_string("specifiedBy", "url"));
                parts.directives.push(applied);
            }
            self.type_definition("scalar", self.scalars[index].clone(), parts);
        }
        for index in 0..self.enums.len() {
            let mut parts = self.described(PLAIN, DirectiveLocation::Enum);
            for value in self.enums[index].1.clone() {
                let tokens = self.written(|writer| {
                    writer.thing("enum-value");
                    writer.description();
                    writer.put(value);
                    let deprecated = writer.random.once_in(4);
                    writer.directives(PLAIN, DirectiveLocation::EnumValue, deprecated);
                });
                parts.body.push(tokens);
            }
            self.type_definition("enum", self.enums[index].0.clone(), parts);
        }
        for index in 0..self.inputs.len() {
            self.input_object(index);
        }
        for index in 0..self.interfaces.len() {
            let fields = self.interfaces[index].fields.clone();
            let interfaces = self.interfaces[index].interfaces.clone();
            self.fielded("interface", DirectiveLocation::Interface, self.interfaces[index].name.clone(), interfaces, fields);
        }
        for index in 0..self.objects.len() {
            let fields = self.objects[index].fields.clone();
            let interfaces = self.objects[index].interfaces.clone();
            count(&mut self.things, "possible", interfaces.len());
            self.fielded("type", DirectiveLocation::Object, self.objects[index].name.clone(), interfaces, fields);
        }
        for index in 0..self.unions.len() {
            let mut parts = self.described(ANY, DirectiveLocation::Union);
            for member in self.unions[index].1.clone() {
                self.thing("member");
                parts.body.push(vec![self.objects[member].name.clone()]);
            }
            self.type_definition("union", self.unions[index].0.clone(), parts);
        }
        // Nothing is left of the labels that a schema has none of.
        self.things.retain(|_, count| *count > 0);
    }

    /// The schema's own definition, where one is needed or wanted, and its extensions.
    fn schema(&mut self) {
        let mut roots = Vec::new();
        for (index, operation) in self.roots.clone().into_iter().enumerate() {
            self.thing("root");
            roots.push(vec![operation.to_owned(), ":".to_owned(), self.objects[index].name.clone()]);
        }
        self.random.shuffle(&mut roots);
        let mut directives = self.some_directives(ANY, DirectiveLocation::Schema, false);
        let defined = !self.by_default || self.random.once_in(4);
        self.form(if defined { "schema" } else { "no-schema" });
        if defined {
            let kept_roots = 1 + self.random.below(roots.len());
            let more_roots = roots.split_off(kept_roots);
            let kept = self.random.below(directives.len() + 1);
            let more_directives = directives.split_off(kept);
            let tokens = self.written(|writer| {
                writer.description();
                writer.put("schema");
                writer.out.extend(directives.into_iter().flatten());
                writer.root_operations(roots);
            });
            self.define(false, tokens);
            (roots, directives) = (more_roots, more_directives);
        } else {
            // An extension adds the root types that have no default name. It may say the
            // others too.
            let says_all = self.random.once_in(4);
            roots.retain(|root| says_all || !["Query", "Mutation", "Subscription"].contains(&root[2].as_str()));
            if !roots.is_empty() {
                self.form("roots-in-extension-only");
            }
        }
        if !roots.is_empty() || !directives.is_empty() {
            self.form("extend-schema");
            let tokens = self.written(|writer| {
                writer.put("extend");
                writer.put("schema");
                writer.out.extend(directives.into_iter().flatten());
                if !roots.is_empty() {
                    writer.root_operations(roots);
                }
            });
            self.define(true, tokens);
        }
    }

    fn root_operations(&mut self, roots: Vec<Tokens>) {
        self.put("{");
        self.out.extend(roots.into_iter().flatten());
        self.put("}");
    }

    /// What a text may say of the built-in types and directives.
    fn built_in(&mut self) {
        let extended: [(&[&str], Allowed, DirectiveLocation); 7] = [
            (&["scalar", "String"], BARE, DirectiveLocation::Scalar),
            (&["scalar", "ID"], BARE, DirectiveLocation::Scalar),
            (&["directive", "@", "deprecated"], BARE, DirectiveLocation::DirectiveDefinition),
            (&["directive", "@", "oneOf"], BARE, DirectiveLocation::DirectiveDefinition),
            (&["directive", "@", "skip"], ANY, DirectiveLocation::DirectiveDefinition),
            (&["type", "__Field"], ANY, DirectiveLocation::Object),
            (&["enum", "__TypeKind"], PLAIN, DirectiveLocation::Enum),
        ];
        for (start, allowed, location) in extended {
            if !self.random.once_in(4) {
                continue;
            }
            let directives = self.some_directives(allowed, location, false);
            if directives.is_empty() {
                continue;
            }
            self.form(format!("extend-built-in-{}", start[0]));
            let tokens = self.written(|writer| {
                writer.put("extend");
                start.iter().for_each(|&token| writer.put(token));
                writer.out.extend(directives.into_iter().flatten());
            });
            self.define(true, tokens);
        }
        // A text that defines a built-in directive itself is read as if it did not.
        if self.random.once_in(8) {
            self.form("built-in-defined");
            let tokens = ["directive", "@", "skip", "(", "if", ":", "Boolean", "!", ")", "on", "FIELD", "|", "INLINE_FRAGMENT"];
            self.define(false, tokens.map(str::to_owned).to_vec());
        }
    }

    fn directive_definition(&mut self, index: usize) {
        let shape = &self.directives[index];
        let (class, name, arguments) = (shape.class, shape.name.clone(), shape.arguments.clone());
        let (repeatable, locations) = (shape.repeatable, shape.locations.clone());
        let allowed = Allowed { class, before: index };
        self.thing("directive-definition");
        let deprecated = class != Class::Bare && self.random.once_in(4);
        let mut applied = match class {
            Class::Bare => Vec::new(),
            _ => self.some_directives(allowed, DirectiveLocation::DirectiveDefinition, deprecated),
        };
        let kept = if self.maybe() { applied.len() } else { self.random.below(applied.len() + 1) };
        let more = applied.split_off(kept);
        let tokens = self.written(|writer| {
            writer.description();
            writer.put("directive");
            writer.put("@");
            writer.put(name.clone());
            writer.arguments(&arguments, allowed);
            writer.out.extend(applied.into_iter().flatten());
            if repeatable {
                writer.form("repeatable");
                writer.put("repeatable");
            }
            writer.put("on");
            for (number, location) in locations.into_iter().enumerate() {
                if number > 0 || writer.random.once_in(3) {
                    writer.put("|");
                }
                writer.thing(format!("location-{location}"));
                writer.put(location.as_str());
            }
        });
        self.define(false, tokens);
        if !more.is_empty() {
            self.form("extend-directive");
            let start = ["extend", "directive", "@", &name].map(str::to_owned);
            self.define(true, start.into_iter().chain(more.into_iter().flatten()).collect());
        }
    }

    /// The description and the directives of a type.
    fn described(&mut self, allowed: Allowed, location: DirectiveLocation) -> Parts {
        Parts { description: self.written(Self::description), directives: self.some_directives(allowed, location, false), ..Parts::default() }
    }

    fn input_object(&mut self, index: usize) {
        let mut parts = self.described(PLAIN, DirectiveLocation::InputObject);
        if self.inputs[index].one_of {
            self.thing("one-of");
            self.thing("directive");
            parts.fixed.push(vec!["@".to_owned(), "oneOf".to_owned()]);
        }
        for field in self.inputs[index].fields.clone() {
            let tokens = self.written(|writer| {
                writer.thing("input-field");
                writer.input_value(&field, PLAIN, DirectiveLocation::InputFieldDefinition, index);
            });
            parts.body.push(tokens);
        }
        self.type_definition("input", self.inputs[index].name.clone(), parts);
    }

    fn fielded(&mut self, keyword: &str, location: DirectiveLocation, name: String, interfaces: Vec<usize>, fields: Vec<Field>) {
        let mut parts = self.described(ANY, location);
        for interface in interfaces {
            self.thing("implements");
            parts.interfaces.push(vec![self.interfaces[interface].name.clone()]);
        }
        for field in fields {
            let tokens = self.written(|writer| {
                writer.thing("field");
                writer.description();
                writer.put(field.name);
                writer.arguments(&field.arguments, ANY);
                writer.put(":");
                writer.type_reference(&field.ty);
                writer.directives(ANY, DirectiveLocation::FieldDefinition, field.deprecated);
            });
            parts.body.push(tokens);
        }
        self.type_definition(keyword, name, parts);
    }

    /// Writes a type as a definition and up to two extensions, with its parts spread over
    /// them.
    fn type_definition(&mut self, keyword: &str, name: String, parts: Parts) {
        self.thing(keyword);
        let pieces = self.random.pick(&[1, 1, 1, 2, 3]);
        let mut spread = |items: Vec<Tokens>| {
            let mut pieces = vec![Vec::new(); pieces];
            for item in items {
                let at = self.random.below(pieces.len());
                pieces[at].push(item);
            }
            pieces
        };
        let (interfaces, directives, bodies) = (spread(parts.interfaces), spread(parts.directives), spread(parts.body));
        let mut fixed = parts.fixed;
        for (number, ((interfaces, directives), body)) in interfaces.into_iter().zip(directives).zip(bodies).enumerate() {
            let is_extension = number > 0;
            if is_extension && interfaces.is_empty() && directives.is_empty() && body.is_empty() {
                continue;
            }
            if is_extension {
                self.form(format!("extend-{keyword}"));
            }
            let tokens = self.written(|writer| {
                match is_extension {
                    true => writer.put("extend"),
                    false => writer.out.extend(parts.description.iter().cloned()),
                }
                writer.put(keyword);
                writer.put(name.clone());
                if !interfaces.is_empty() {
                    writer.put("implements");
                    writer.separated(interfaces, "&");
                }
                let mut directives = directives;
                directives.append(&mut fixed);
                writer.random.shuffle(&mut directives);
                writer.out.extend(directives.into_iter().flatten());
                match keyword {
                    _ if body.is_empty() => {}
                    "union" => {
                        writer.put("=");
                        writer.separated(body, "|");
                    }
                    _ => {
                        writer.put("{");
                        writer.out.extend(body.into_iter().flatten());
                        writer.put("}");
                    }
                }
            });
            self.define(is_extension, tokens);
        }
    }

    /// Names with `between` between them, and perhaps before the first.
    fn separated(&mut self, names: Vec<Tokens>, between: &str) {
        for (number, name) in names.into_iter().enumerate() {
            if number > 0 || self.random.once_in(3) {
                self.put(between);
            }
            self.out.extend(name);
        }
    }

    fn arguments(&mut self, arguments: &[Input], allowed: Allowed) {
        if arguments.is_empty() {
            return;
        }
        self.put("(");
        for argument in arguments {
            self.thing("argument-definition");
            self.input_value(argument, allowed, DirectiveLocation::ArgumentDefinition, usize::MAX);
        }
        self.put(")");
    }

    /// An argument, or a field of the input object numbered `owner`.
    fn input_value(&mut self, input: &Input, allowed: Allowed, location: DirectiveLocation, owner: usize) {
        self.description();
        self.put(input.name.clone());
        self.put(":");
        self.type_reference(&input.ty);
        if input.has_default {
            self.thing("default");
            self.put("=");
            self.value(&input.ty, owner, 3);
        }
        let deprecated = !input.is_required() && self.random.once_in(5);
        self.directives(allowed, location, deprecated);
    }

    fn type_reference(&mut self, ty: &Ty) {
        self.thing("type-reference");
        let depth = ty.non_null.len() - 1;
        if depth == usize::from(TypeRef::MAX_DEPTH) {
            self.form("deepest-type");
        }
        for _ in 0..depth {
            self.put("[");
        }
        self.put(self.name_of(ty.named).to_owned());
        for (from_inside, &non_null) in ty.non_null.iter().rev().enumerate() {
            if from_inside > 0 {
                self.put("]");
            }
            if non_null {
                self.put("!");
            }
        }
    }

    // ---- Applied directives ----

    fn directives(&mut self, allowed: Allowed, location: DirectiveLocation, deprecated: bool) {
        let directives = self.some_directives(allowed, location, deprecated);
        self.out.extend(directives.into_iter().flatten());
    }

    /// Directives that may be applied at `location`, in any order.
    fn some_directives(&mut self, allowed: Allowed, location: DirectiveLocation, deprecated: bool) -> Vec<Tokens> {
        let mut applied = Vec::new();
        for index in 0..self.directives.len().min(allowed.before) {
            let shape = &self.directives[index];
            if shape.class > allowed.class || !shape.locations.contains(&location) || !self.random.once_in(3) {
                continue;
            }
            let times = if self.directives[index].repeatable { self.some() } else { 1 };
            if times > 1 {
                self.form("repeated-directive");
            }
            for _ in 0..times {
                self.form(format!("applied-at-{location}"));
                let tokens = self.written(|writer| writer.applied(index));
                applied.push(tokens);
            }
        }
        if deprecated {
            self.thing("deprecation");
            let tokens = self.written(|writer| match writer.random.once_in(3) {
                true => {
                    writer.form("deprecated-without-reason");
                    writer.thing("directive");
                    writer.put("@");
                    writer.put("deprecated");
                }
                false => writer.applied_with_string("deprecated", "reason"),
            });
            applied.push(tokens);
        }
        self.random.shuffle(&mut applied);
        applied
    }

    fn applied(&mut self, index: usize) {
        self.thing("directive");
        self.put("@");
        self.put(self.directives[index].name.clone());
        let mut given = Vec::new();
        for argument in self.directives[index].arguments.clone() {
            if argument.is_required() || self.maybe() {
                let tokens = self.written(|writer| {
                    writer.thing("argument");
                    writer.put(argument.name);
                    writer.put(":");
                    writer.value(&argument.ty, usize::MAX, 3);
                });
                given.push(tokens);
            }
        }
        if !given.is_empty() {
            self.random.shuffle(&mut given);
            self.put("(");
            self.out.extend(given.into_iter().flatten());
            self.put(")");
        }
    }

    fn applied_with_string(&mut self, directive: &str, argument: &str) {
        self.thing("directive");
        self.thing("argument");
        for token in ["@", directive, "(", argument, ":"] {
            self.put(token);
        }
        self.thing("value-string");
        self.string();
        self.put(")");
    }

    // ---- Values ----

    /// A value of `ty`, with at most about `room` lists and objects one in the other.
    ///
    /// An input object of number `owner` or later is given no value: this is for the defaults
    /// in the input object of that number, which must not lead back to it.
    fn value(&mut self, ty: &Ty, owner: usize, room: usize) {
        self.value_at(ty, 0, owner, room);
    }

    fn value_at(&mut self, ty: &Ty, level: usize, owner: usize, room: usize) {
        if !ty.non_null[level] && self.random.once_in(6) {
            self.thing("value-null");
            return self.put("null");
        }
        if level + 1 == ty.non_null.len() {
            return self.named_value(ty.named, owner, room);
        }
        let ahead = matches!(ty.named, Named::Input(index) if index >= owner);
        // Each list that one value stands for is a level of it. An input object has fields
        // that can do the same, so it stands for a few lists only: a value has no more than
        // `Value::MAX_DEPTH` levels.
        let too_many = matches!(ty.named, Named::Input(_)) && ty.non_null.len() - level > 5;
        if !ahead && !too_many && self.random.once_in(4) {
            self.form("one-value-for-a-list");
            // A list for a custom scalar would be read as the list that is wanted here.
            let room = if matches!(ty.named, Named::Scalar(_)) { 0 } else { room };
            return self.named_value(ty.named, owner, room);
        }
        self.thing("value-list");
        self.put("[");
        let most = if room == 0 || ahead { 0 } else { self.random.below(4) };
        for _ in 0..most {
            self.value_at(ty, level + 1, owner, room - 1);
        }
        self.put("]");
    }

    /// A value of a named type, which is not null.
    fn named_value(&mut self, named: Named, owner: usize, room: usize) {
        match named {
            Named::BuiltIn("Int") => {
                let text = self.random.pick(&["0", "-0", "1", "42", "-7", "2147483647", "-2147483648"]);
                self.scalar_value("value-int", text);
            }
            Named::BuiltIn("Float") if self.random.once_in(3) => self.scalar_value("value-int", "-12345678901234567890"),
            Named::BuiltIn("Float") => {
                let text = self.random.pick(&["0.0", "-1.50", "6.02e23", "1E-9", "1e+308", "0.1e0"]);
                self.scalar_value("value-float", text);
            }
            Named::BuiltIn("Boolean") => self.boolean(),
            Named::BuiltIn("ID") if self.maybe() => self.scalar_value("value-int", "123456789012345678901234567890"),
            Named::BuiltIn(_) => {
                self.thing("value-string");
                self.string();
            }
            Named::Scalar(_) => self.any_value(room),
            Named::Enum(index) => {
                let at = self.random.below(self.enums[index].1.len());
                let name = self.enums[index].1[at].clone();
                self.scalar_value("value-enum", &name);
            }
            Named::Input(index) => self.object_value(index, owner, room),
            Named::Object(_) | Named::Interface(_) | Named::Union(_) => unreachable!("no value can be given for this type"),
        }
    }

    fn object_value(&mut self, index: usize, owner: usize, room: usize) {
        self.thing("value-object");
        self.form("input-object-value");
        let one_of = self.inputs[index].one_of;
        let mut given = Vec::new();
        for (number, field) in self.inputs[index].fields.clone().into_iter().enumerate() {
            let is_ahead = matches!(field.ty.named, Named::Input(other) if other >= owner);
            let wanted = match one_of {
                true => number == 0,
                false => field.is_required() || room > 0 && !is_ahead && self.maybe(),
            };
            if !wanted {
                continue;
            }
            let ty = match one_of {
                // The one field that is given is not null.
                true => Ty { named: field.ty.named, non_null: std::iter::once(true).chain(field.ty.non_null[1..].iter().copied()).collect() },
                false => field.ty,
            };
            let tokens = self.written(|writer| {
                writer.thing("object-field");
                writer.put(field.name);
                writer.put(":");
                writer.value(&ty, owner, room.saturating_sub(1));
            });
            given.push(tokens);
        }
        self.random.shuffle(&mut given);
        self.put("{");
        self.out.extend(given.into_iter().flatten());
        self.put("}");
    }

    fn scalar_value(&mut self, label: &str, text: &str) {
        self.thing(label);
        self.put(text);
    }

    fn boolean(&mut self) {
        let text = self.random.pick(&["true", "false"]);
        self.scalar_value("value-boolean", text);
    }

    /// Any value at all but null, for a custom scalar.
    fn any_value(&mut self, room: usize) {
        match self.random.below(if room > 0 { 8 } else { 5 }) {
            0 => self.scalar_value("value-int", "-98765432109876543210"),
            1 => self.scalar_value("value-float", "1.5e999"),
            2 => {
                self.thing("value-string");
                self.string();
            }
            3 => self.boolean(),
            4 => {
                let name = self.random.pick(&WORDS);
                self.scalar_value("value-enum", name);
            }
            5 | 6 => {
                self.thing("value-list");
                self.put("[");
                for _ in 0..self.random.below(4) {
                    self.any_value_or_null(room - 1);
                }
                self.put("]");
            }
            _ => {
                self.thing("value-object");
                self.put("{");
                let mut taken = HashSet::new();
                for _ in 0..self.random.below(4) {
                    self.thing("object-field");
                    let name = self.fresh(&mut taken);
                    self.put(name);
                    self.put(":");
                    self.any_value_or_null(room - 1);
                }
                self.put("}");
            }
        }
    }

    fn any_value_or_null(&mut self, room: usize) {
        match self.random.once_in(5) {
            true => self.scalar_value("value-null", "null"),
            false => self.any_value(room),
        }
    }

    // ---- Strings ----

    fn description(&mut self) {
        if self.random.once_in(4) {
            self.thing("description");
            self.string();
        }
    }

    fn string(&mut self) {
        let string = match self.maybe() {
            true => {
                self.form("block-string");
                self.block_string()
            }
            false => {
                self.form("quoted-string");
                self.quoted_string()
            }
        };
        self.put(string);
    }

    fn quoted_string(&mut self) -> String {
        const PIECES: [&str; 26] = [
            "a",
            "word",
            " ",
            "  ",
            "\t",
            "#",
            "{",
            "é",
            "字",
            "😀",
            "\u{2028}",
            "\u{feff}",
            "\u{a0}",
            "\\\"",
            "\\\"\\\"\\\"",
            "\\\\",
            "\\/",
            "\\n",
            "\\n",
            "\\n  ",
            "\\r",
            "\\t",
            "\\b",
            "\\u0000",
            "\\u{1F600}",
            "\\uD83D\\uDE00",
        ];
        let mut string = String::from('"');
        for _ in 0..self.random.below(9) {
            string.push_str(self.random.pick(&PIECES));
        }
        string.push('"');
        string
    }

    /// A block string. After a quote or a backslash always comes something else, so that the
    /// string does not close too early and does close.
    fn block_string(&mut self) -> String {
        const PIECES: [&str; 24] = [
            "a", "word", " ", "  ", "    ", "\t", "\n", "\n", "\n", "\n  ", "\n    ", "\r", "\r\n", "\"\n", "\"x", "\"\" ", "\\ ", "\\\n", "\\n", "\\\"\"\"", "é", "字😀", "\u{2028}",
            "\u{7}",
        ];
        let mut string = String::from("\"\"\"");
        for _ in 0..self.random.below(12) {
            string.push_str(self.random.pick(&PIECES));
        }
        string.push_str("\"\"\"");
        string
    }
}

fn default_name(operation: &str) -> &'static str {
    match operation {
        "query" => "Query",
        "mutation" => "Mutation",
        _ => "Subscription",
    }
}
