//! Shared by the tests of the printer, of the round trip and of broken texts: a source of
//! random numbers, a rendering of a document that shows all it says, a text that uses the
//! whole grammar, and a generator of random texts that the grammar accepts.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt::Display;

use gather_syntax::*;

/// The document that `text` says.
#[track_caller]
pub fn read(text: &str) -> Document {
    match text.parse() {
        Ok(document) => document,
        Err(error) => panic!("{error}, in the text:\n{text}"),
    }
}

/// How many nodes of each kind there are, by the label [`dump`] gives the kind.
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

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

// ---- What a document says ---------------------------------------------------------------

/// Everything the readers of `document` say except where it stands in the text: a line for
/// each node, under the node it belongs to. Two documents say the same exactly if their
/// dumps are equal.
///
/// What is absent has no line, so an absent selection set and an empty one differ. A string
/// is shown by its value, and not as it is written.
pub fn dump(document: &Document) -> String {
    let mut dump = Dump { out: String::new(), level: 0 };
    for definition in items!(document.definitions()) {
        dump.definition(definition);
    }
    dump.out
}

/// The nodes of a dump, counted by kind.
pub fn tally(dump: &str) -> Tally {
    let mut tally = Tally::new();
    for line in dump.lines() {
        let label = line.split_whitespace().next().expect("a line has a label");
        *tally.entry(label.to_owned()).or_default() += 1;
    }
    tally
}

/// The items of a list, after a check that each way to read the list gives the same ones.
/// Items are compared as `Debug` shows them, which is by kind and place. Under Miri they are
/// read each way and not compared, because that takes most of the time.
macro_rules! items {
    ($list:expr) => {{
        let list = $list;
        let items: Vec<_> = list.iter().collect();
        assert_eq!(list.len(), items.len());
        assert_eq!(list.is_empty(), items.is_empty());
        assert_eq!(list.iter().len(), items.len());
        assert!(list.get(items.len()).is_none());
        let by_index: Vec<_> = (0..items.len()).filter_map(|at| list.get(at)).collect();
        let mut backwards: Vec<_> = list.into_iter().rev().collect();
        backwards.reverse();
        if !cfg!(miri) {
            let shown = format!("{items:?}");
            assert_eq!(format!("{by_index:?}"), shown);
            assert_eq!(format!("{backwards:?}"), shown);
        }
        items
    }};
}
use items;

struct Dump {
    out: String,
    level: usize,
}

impl Dump {
    /// One node: its kind, and what it says itself.
    fn node(&mut self, label: impl Display, says: impl Display) {
        let line = format!("{:indent$}{label} {says}", "", indent = self.level * 2);
        self.out.push_str(line.trim_end());
        self.out.push('\n');
    }

    /// What `each` writes stands under the node written last.
    fn under(&mut self, each: impl FnOnce(&mut Self)) {
        self.level += 1;
        each(self);
        self.level -= 1;
    }

    fn definition(&mut self, definition: Definition<'_>) {
        assert_eq!(definition.is_executable(), matches!(definition, Definition::Operation(_) | Definition::Fragment(_)));
        match definition {
            Definition::Operation(operation) => self.operation(operation),
            Definition::Fragment(fragment) => {
                self.node("fragment", format!("{} on {}", fragment.name(), fragment.type_condition()));
                self.under(|dump| {
                    dump.description(fragment.description());
                    dump.directives(fragment.directives());
                    dump.selection_set(fragment.selection_set());
                });
            }
            Definition::Schema(schema) => {
                self.node(extended(schema.is_extension(), "schema"), "");
                self.under(|dump| {
                    dump.description(schema.description());
                    dump.directives(schema.directives());
                    for root in items!(schema.root_operations()) {
                        dump.node("root", format!("{} {}", root.operation_type(), root.name()));
                    }
                });
            }
            Definition::Type(ty) => self.type_definition(ty),
            Definition::Directive(directive) => {
                let repeatable = if directive.is_repeatable() { " repeatable" } else { "" };
                let label = extended(directive.is_extension(), "directive-definition");
                self.node(label, format!("{}{repeatable}", directive.name()));
                self.under(|dump| {
                    dump.description(directive.description());
                    dump.input_values("argument-definition", directive.arguments());
                    dump.directives(directive.directives());
                    for location in items!(directive.locations()) {
                        assert_eq!(DirectiveLocation::from_name(location.as_str()), Some(location));
                        dump.node(format!("location-{location}"), "");
                    }
                });
            }
        }
    }

    fn operation(&mut self, operation: OperationDefinition<'_>) {
        let label = if operation.is_shorthand() { "shorthand" } else { "operation" };
        self.node(label, operation.operation_type());
        self.under(|dump| {
            dump.description(operation.description());
            if let Some(name) = operation.name() {
                dump.node("operation-name", name);
            }
            for variable in items!(operation.variable_definitions()) {
                dump.node("variable-definition", variable.name());
                dump.under(|dump| {
                    dump.description(variable.description());
                    dump.ty(variable.ty());
                    dump.default_value(variable.default_value());
                    dump.directives(variable.directives());
                });
            }
            dump.directives(operation.directives());
            dump.selection_set(operation.selection_set());
        });
    }

    fn selection_set(&mut self, selections: SelectionSet<'_>) {
        self.node("selection-set", selections.len());
        self.under(|dump| {
            for selection in items!(selections) {
                match selection {
                    Selection::Field(field) => {
                        dump.node("field", field.name());
                        dump.under(|dump| {
                            assert_eq!(field.response_key().as_str(), field.alias().unwrap_or(field.name()).as_str());
                            if let Some(alias) = field.alias() {
                                dump.node("alias", alias);
                            }
                            dump.arguments(field.arguments());
                            dump.directives(field.directives());
                            if let Some(selections) = field.selection_set() {
                                dump.selection_set(selections);
                            }
                        });
                    }
                    Selection::FragmentSpread(spread) => {
                        dump.node("spread", spread.name());
                        dump.under(|dump| dump.directives(spread.directives()));
                    }
                    Selection::InlineFragment(fragment) => {
                        dump.node("inline-fragment", "");
                        dump.under(|dump| {
                            if let Some(on) = fragment.type_condition() {
                                dump.node("on", on);
                            }
                            dump.directives(fragment.directives());
                            dump.selection_set(fragment.selection_set());
                        });
                    }
                }
            }
        });
    }

    fn arguments(&mut self, arguments: List<'_, Argument<'_>>) {
        for argument in items!(arguments) {
            self.node("argument", argument.name());
            self.under(|dump| dump.value(argument.value()));
        }
    }

    fn directives(&mut self, directives: List<'_, Directive<'_>>) {
        for directive in items!(directives) {
            self.node("directive", directive.name());
            self.under(|dump| dump.arguments(directive.arguments()));
        }
    }

    fn description(&mut self, description: Option<StringValue<'_>>) {
        if let Some(description) = description {
            self.string("description", description);
        }
    }

    fn string(&mut self, what: &str, string: StringValue<'_>) {
        let form = if string.is_block() { "block" } else { "quoted" };
        self.node(format!("{what}-{form}"), format!("{:?}", string.value()));
    }

    fn default_value(&mut self, default: Option<Value<'_>>) {
        if let Some(default) = default {
            self.node("default", "");
            self.under(|dump| dump.value(default));
        }
    }

    fn value(&mut self, value: Value<'_>) {
        match value.kind() {
            ValueKind::Variable(name) => self.node("value-variable", name),
            ValueKind::Int(text) => self.node("value-int", text),
            ValueKind::Float(text) => self.node("value-float", text),
            ValueKind::String(string) => self.string("value", string),
            ValueKind::Boolean(value) => self.node("value-boolean", value),
            ValueKind::Null => self.node("value-null", ""),
            ValueKind::Enum(name) => self.node("value-enum", name),
            ValueKind::List(values) => {
                self.node("value-list", values.len());
                self.under(|dump| items!(values).into_iter().for_each(|value| dump.value(value)));
            }
            ValueKind::Object(fields) => {
                self.node("value-object", fields.len());
                self.under(|dump| {
                    for field in items!(fields) {
                        dump.node("object-field", field.name());
                        dump.under(|dump| dump.value(field.value()));
                    }
                });
            }
        }
    }

    /// A type as its name, its number of list wrappers, and `?` or `!` for each level from
    /// the outermost in.
    fn ty(&mut self, ty: Type<'_>) {
        let same = ty;
        assert!(ty == same);
        let levels: String = (0..=ty.depth()).map(|level| if ty.nullable(level) { '?' } else { '!' }).collect();
        self.node("type-reference", format!("{} {} {levels}", ty.name(), ty.depth()));
    }

    /// Every list a type definition can have is read, whatever the kind.
    fn type_definition(&mut self, ty: TypeDefinition<'_>) {
        self.node(extended(ty.is_extension(), ty.kind().keyword()), format!("{} {:?}", ty.name(), ty.kind()));
        self.under(|dump| {
            dump.description(ty.description());
            for name in items!(ty.implements()) {
                dump.node("implements", name);
            }
            dump.directives(ty.directives());
            for name in items!(ty.members()) {
                dump.node("member", name);
            }
            for field in items!(ty.fields()) {
                dump.node("field-definition", field.name());
                dump.under(|dump| {
                    dump.description(field.description());
                    dump.input_values("argument-definition", field.arguments());
                    dump.ty(field.ty());
                    dump.directives(field.directives());
                });
            }
            for value in items!(ty.values()) {
                dump.node("enum-value-definition", value.name());
                dump.under(|dump| {
                    dump.description(value.description());
                    dump.directives(value.directives());
                });
            }
            dump.input_values("input-field-definition", ty.input_fields());
        });
    }

    fn input_values(&mut self, label: &str, inputs: List<'_, InputValueDefinition<'_>>) {
        for input in items!(inputs) {
            self.node(label, input.name());
            self.under(|dump| {
                dump.description(input.description());
                dump.ty(input.ty());
                dump.default_value(input.default_value());
                dump.directives(input.directives());
            });
        }
    }
}

/// The label of a definition, or of the extension of the same kind.
fn extended(extension: bool, label: &str) -> String {
    format!("{}{label}", if extension { "extend-" } else { "" })
}

// ---- A text that uses the whole grammar -------------------------------------------------

/// Every production of the grammar at least once, written by hand.
pub const WHOLE: &str = r####"# every production of the grammar
"an operation" query Everything(
  $plain: Int
  "a variable" $given: [Int!]! = [1, -2, 3.5, 6.02e23] @on(a: "x"),
  $filter: Filter = {name: "\"q\" \\ \/ \b\f\n\r\t \u00e9 \u{1F600} \uD83D\uDE00", deep: {list: [[], [{}]]}}
) @live(if: $plain) {
  alias: field(int: 0, big: -123456789012345678901234567890, float: -0.0E+1, on: true, off: false, none: null, kind: RED) @skip(if: $given) @again { }
  text(block: """
    first "quoted" \ line

      second \""" line
  """, empty: "", hollow: """""")
  ...Parts @include(if: true)
  ... on Node @here { id }
  ... @here { id }
  ... { query mutation: subscription { fragment } }
}
mutation { type }
subscription Named @d { on }
query ($only: [[ID]!]) { a }
"""a fragment""" fragment Parts on Node @d { __typename }
"a schema" schema @d { query: Query mutation: Mutation, subscription: Subscription }
extend schema @d
extend schema @d(a: [1]) { query: Q }
"a scalar" scalar Date @specifiedBy(url: "https://example.com/é")
extend scalar Date @d
"""
A type.
  Indented.
"""
type User implements & Node & Named @d {
  "a field" name("an argument" first: Int = 10 @d, after: ID): String! @deprecated
  plain(a: Int b: [E!] = [RED]): [User!]
}
type Bare
extend type User implements Other
extend type User @d
extend type User { more: Int }
interface Node implements Named { id: ID! }
interface Bare2
extend interface Node @d { "of node" x: X }
"a union" union Either @d = | A | B
union Nothing
extend union Either = C
extend union Either @d
"an enum" enum Color @d { "red" RED @d GREEN enum }
enum Void
extend enum Color { BLUE }
extend enum Color @d
"an input" input Filter @d { "a name" name: String = "" @d deep: Filter }
input Vacant
extend input Filter { more: Int = 1 }
extend input Filter @d
"a directive" directive @every("an argument" a: Int = 1, b: Int) @d repeatable on
  | QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
  | SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE | INPUT_OBJECT
  | INPUT_FIELD_DEFINITION | DIRECTIVE_DEFINITION
directive @once on FIELD
extend directive @every @d
{ shorthand }
# the end"####;

// ---- Random texts -----------------------------------------------------------------------

/// A random text that the grammar accepts.
pub struct Generated {
    pub text: String,
    /// The tokens of the text, without what stands between them.
    pub tokens: Vec<String>,
    /// The nodes the text was made of, by the labels of [`dump`]. They are counted as they
    /// are written, so a reader that drops something is caught by the count.
    pub tally: Tally,
}

/// The text that belongs to `seed`. It nests less deep than half of [`Document::MAX_DEPTH`].
pub fn generate(seed: u64) -> Generated {
    let mut writer = Writer { random: Random::new(seed), tokens: Vec::new(), tally: Tally::new(), open: false };
    for _ in 0..1 + writer.random.below(6) {
        writer.definition();
    }
    let text = space(&writer.tokens, &mut writer.random);
    Generated { text, tokens: writer.tokens, tally: writer.tally }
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
    if random.once_in(8) {
        text.push_str("# a comment that the end of the text ends");
    }
    text
}

/// Whether `first` and `second` need something between them.
fn run_together(first: &str, second: &str) -> bool {
    let starts = |token: &str, with: fn(char) -> bool| token.starts_with(with);
    let word = |c: char| c == '_' || c.is_ascii_alphanumeric();
    let number = |c: char| c == '-' || c.is_ascii_digit();
    let first_is_word = starts(first, word) || starts(first, number);
    first_is_word && starts(second, word) || starts(first, number) && second.starts_with('.') || first.ends_with('"') && second.starts_with('"')
}

/// Up to `most` pieces of what is ignored between tokens, and at least one if `needed`.
fn gap(text: &mut String, random: &mut Random, most: usize, needed: bool) {
    for _ in 0..random.below(most + 1).max(needed.into()) {
        match random.below(9) {
            0..=2 => text.push(' '),
            3 => text.push('\t'),
            4 => text.push('\n'),
            5 => text.push('\r'),
            6 => text.push_str("\r\n"),
            7 => text.push(random.pick(&[',', ',', '\u{feff}'])),
            _ => {
                text.push('#');
                for _ in 0..random.below(8) {
                    text.push(random.pick(&['#', ' ', '"', '\\', '{', '}', 'a', '\0', '\t', '\u{feff}', 'é', '\u{2028}', '😀']));
                }
                text.push_str(random.pick(&["\n", "\r", "\r\n"]));
            }
        }
    }
}

/// Every word that means something somewhere in the grammar.
pub const KEYWORDS: [&str; 22] = [
    "query",
    "mutation",
    "subscription",
    "fragment",
    "on",
    "true",
    "false",
    "null",
    "schema",
    "extend",
    "scalar",
    "type",
    "interface",
    "implements",
    "union",
    "enum",
    "input",
    "directive",
    "repeatable",
    "QUERY",
    "FIELD_DEFINITION",
    "INPUT_OBJECT",
];

const KINDS: [TypeKind; 6] = [TypeKind::Scalar, TypeKind::Object, TypeKind::Interface, TypeKind::Union, TypeKind::Enum, TypeKind::InputObject];

/// Writes the tokens of a random document, one method for each production.
struct Writer {
    random: Random,
    tokens: Vec<String>,
    tally: Tally,
    /// Whether the definition written last would take a `{` after it for its own.
    open: bool,
}

impl Writer {
    fn put(&mut self, token: impl Into<String>) {
        self.tokens.push(token.into());
    }

    fn count(&mut self, label: impl Into<String>) {
        *self.tally.entry(label.into()).or_default() += 1;
    }

    /// Between one and three.
    fn some(&mut self) -> usize {
        self.random.pick(&[1, 1, 2, 3])
    }

    fn maybe(&mut self) -> bool {
        self.random.once_in(2)
    }

    fn name(&mut self) {
        self.name_but(&[]);
    }

    /// Any name that is not one of `not`.
    fn name_but(&mut self, not: &[&str]) {
        let name = match self.random.below(4) {
            0 => self.random.pick(&KEYWORDS).to_owned(),
            1 => self.random.pick(&["a", "id", "_", "__typename", "_0", "e1", "Z9", "User"]).to_owned(),
            _ => {
                let mut name = String::from(self.random.pick(&['a', 'k', 'z', 'A', 'M', 'Z', '_']));
                for _ in 0..self.random.below(12) {
                    name.push(self.random.pick(&['a', 'e', 'u', 'z', 'B', 'E', 'Z', '_', '0', '5', '9']));
                }
                name
            }
        };
        let name = if not.contains(&name.as_str()) { format!("{name}_") } else { name };
        self.put(name);
    }

    fn definition(&mut self) {
        let open = std::mem::take(&mut self.open);
        let extension = self.random.once_in(3);
        match self.random.below(13) {
            0..=2 => self.operation(),
            3 if open => self.operation(),
            3 => {
                self.count("shorthand");
                self.selection_set(4);
            }
            4 | 5 => {
                self.description();
                self.count("fragment");
                self.put("fragment");
                self.name_but(&["on"]);
                self.put("on");
                self.name();
                self.directives(false);
                self.selection_set(4);
            }
            6 => self.schema(extension),
            7 | 8 => self.directive_definition(extension),
            _ => self.type_definition(extension),
        }
    }

    fn operation(&mut self) {
        self.description();
        self.count("operation");
        let keyword = self.random.pick(&["query", "mutation", "subscription"]);
        self.put(keyword);
        if self.maybe() {
            self.count("operation-name");
            self.name();
        }
        if self.maybe() {
            self.put("(");
            for _ in 0..self.some() {
                self.description();
                self.count("variable-definition");
                self.put("$");
                self.name();
                self.put(":");
                self.ty();
                self.default_value();
                self.directives(true);
            }
            self.put(")");
        }
        self.directives(false);
        self.selection_set(4);
    }

    /// A selection set that has at most `room` more in it, one in the other.
    fn selection_set(&mut self, room: usize) {
        if self.random.once_in(200) {
            return self.deep_selection_set();
        }
        self.count("selection-set");
        self.put("{");
        for _ in 0..self.random.below(4) {
            match self.random.below(6) {
                0 => {
                    self.count("spread");
                    self.put("...");
                    self.name_but(&["on"]);
                    self.directives(false);
                }
                1 if room > 0 => {
                    self.count("inline-fragment");
                    self.put("...");
                    if self.maybe() {
                        self.count("on");
                        self.put("on");
                        self.name();
                    }
                    self.directives(false);
                    self.selection_set(room - 1);
                }
                _ => {
                    self.count("field");
                    if self.random.once_in(3) {
                        self.count("alias");
                        self.name();
                        self.put(":");
                    }
                    self.name();
                    self.arguments(false);
                    self.directives(false);
                    if room > 0 && self.maybe() {
                        self.selection_set(room - 1);
                    }
                }
            }
        }
        self.put("}");
    }

    fn deep_selection_set(&mut self) {
        let depth = 1 + self.random.below(20);
        for level in 0..depth {
            self.count("selection-set");
            self.put("{");
            if level + 1 < depth {
                self.count("field");
                self.name();
            }
        }
        for _ in 0..depth {
            self.put("}");
        }
    }

    fn arguments(&mut self, constant: bool) {
        if self.random.once_in(3) {
            self.put("(");
            for _ in 0..self.some() {
                self.count("argument");
                self.name();
                self.put(":");
                self.value(constant, 3);
            }
            self.put(")");
        }
    }

    fn directives(&mut self, constant: bool) {
        if self.random.once_in(4) {
            self.some_directives(constant);
        }
    }

    fn some_directives(&mut self, constant: bool) {
        for _ in 0..self.some() {
            self.count("directive");
            self.put("@");
            self.name();
            self.arguments(constant);
        }
    }

    /// A value that has at most `room` lists and objects one in the other.
    fn value(&mut self, constant: bool, room: usize) {
        if room > 0 && self.random.once_in(300) {
            return self.deep_value(constant);
        }
        match self.random.below(if room > 0 { 13 } else { 9 }) {
            0 if !constant => {
                self.count("value-variable");
                self.put("$");
                self.name();
            }
            0 | 1 => {
                self.count("value-int");
                let int = self.int();
                self.put(int);
            }
            2 => {
                self.count("value-float");
                let float = self.float();
                self.put(float);
            }
            3 | 4 => self.string("value"),
            5 => {
                self.count("value-boolean");
                let value = self.random.pick(&["true", "false"]);
                self.put(value);
            }
            6 => {
                self.count("value-null");
                self.put("null");
            }
            7 | 8 => {
                self.count("value-enum");
                self.name_but(&["true", "false", "null"]);
            }
            9 | 10 => {
                self.count("value-list");
                self.put("[");
                for _ in 0..self.random.below(4) {
                    self.value(constant, room - 1);
                }
                self.put("]");
            }
            _ => {
                self.count("value-object");
                self.put("{");
                for _ in 0..self.random.below(4) {
                    self.count("object-field");
                    self.name();
                    self.put(":");
                    self.value(constant, room - 1);
                }
                self.put("}");
            }
        }
    }

    fn deep_value(&mut self, constant: bool) {
        let mut closing = Vec::new();
        for _ in 0..1 + self.random.below(30) {
            if self.maybe() {
                self.count("value-list");
                self.put("[");
                closing.push("]");
            } else {
                self.count("value-object");
                self.count("object-field");
                self.put("{");
                self.name();
                self.put(":");
                closing.push("}");
            }
        }
        self.value(constant, 0);
        closing.into_iter().rev().for_each(|close| self.put(close));
    }

    fn default_value(&mut self) {
        if self.random.once_in(3) {
            self.count("default");
            self.put("=");
            self.value(true, 3);
        }
    }

    fn digits(&mut self) -> String {
        let most = self.random.pick(&[1, 3, 60]);
        (0..1 + self.random.below(most)).map(|_| self.random.pick(&['0', '1', '5', '9'])).collect()
    }

    fn int(&mut self) -> String {
        let sign = self.random.pick(&["", "", "-"]);
        match self.random.once_in(4) {
            true => format!("{sign}0"),
            false => format!("{sign}{}{}", self.random.pick(&['1', '7', '9']), self.digits()),
        }
    }

    fn float(&mut self) -> String {
        let form = self.random.below(3);
        let mut float = self.int();
        if form != 0 {
            float = format!("{float}.{}", self.digits());
        }
        if form != 1 {
            let exponent = self.random.pick(&["e", "E", "e+", "E+", "e-", "E-"]);
            float = format!("{float}{exponent}{}", self.digits());
        }
        float
    }

    fn description(&mut self) {
        if self.random.once_in(4) {
            self.string("description");
        }
    }

    fn string(&mut self, what: &str) {
        let block = self.maybe();
        self.count(format!("{what}-{}", if block { "block" } else { "quoted" }));
        let string = if block { self.block_string() } else { self.quoted_string() };
        self.put(string);
    }

    /// A character that may stand as it is in a string of either form.
    fn plain(&mut self) -> char {
        const PLAIN: [char; 24] = [
            'a', 'u', 'z', '0', ' ', ' ', '\t', '#', ',', '{', '}', '$', '/', '\'', 'é', '\u{0}', '\u{b}', '\u{7f}', '\u{9f}', '\u{a0}', '\u{2028}', '\u{feff}', '字', '😀',
        ];
        self.random.pick(&PLAIN)
    }

    fn quoted_string(&mut self) -> String {
        let mut string = String::from('"');
        for _ in 0..self.random.below(8) {
            match self.random.below(6) {
                0 => string.push_str(self.random.pick(&["\\\"", "\\\\", "\\/", "\\b", "\\f", "\\n", "\\r", "\\t"])),
                1 => string.push_str(self.random.pick(&["\\u0000", "\\u0022", "\\u005C", "\\u000a", "\\u0085", "\\u00e9", "\\uD7FF", "\\uFfFf"])),
                2 => string.push_str(self.random.pick(&["\\uD83D\\uDE00", "\\ud800\\udc00", "\\uDBFF\\uDFFF"])),
                3 => string.push_str(self.random.pick(&["\\u{0}", "\\u{A}", "\\u{1f600}", "\\u{10FFFF}", "\\u{0000000022}", "\\u{E000}"])),
                _ => string.push(self.plain()),
            }
        }
        string.push('"');
        string
    }

    fn block_string(&mut self) -> String {
        let mut inside = String::new();
        for _ in 0..self.random.below(14) {
            match self.random.below(9) {
                0 => inside.push('"'),
                1 => inside.push('\\'),
                2 => inside.push_str("\\\"\"\""),
                3 | 4 => inside.push_str(self.random.pick(&["\n", "\r", "\r\n"])),
                5 | 6 => inside.push_str(self.random.pick(&[" ", "  ", "    ", "\t"])),
                _ => inside.push(self.plain()),
            }
        }
        // Where the string would close too early, or would not close, something is put in
        // between.
        while let Some(at) = misplaced_end(&inside) {
            let between = self.random.pick(&[' ', '\n', 'x']);
            inside.insert(at, between);
        }
        format!("\"\"\"{inside}\"\"\"")
    }

    fn ty(&mut self) {
        self.count("type-reference");
        let depth = match self.random.once_in(200) {
            true => 63,
            false => self.random.pick(&[0, 0, 0, 1, 1, 2, 5]),
        };
        for _ in 0..depth {
            self.put("[");
        }
        self.name();
        for level in 0..=depth {
            if level > 0 {
                self.put("]");
            }
            if self.random.once_in(3) {
                self.put("!");
            }
        }
    }

    /// The keywords an extension or a definition with `label` starts with.
    fn start(&mut self, extension: bool, label: &str, keyword: &str) {
        if extension {
            self.put("extend");
        } else {
            self.description();
        }
        self.count(extended(extension, label));
        self.put(keyword);
    }

    fn schema(&mut self, extension: bool) {
        self.start(extension, "schema", "schema");
        let roots = !extension || self.maybe();
        match roots {
            true => self.directives(true),
            false => self.some_directives(true),
        }
        if roots {
            self.put("{");
            for _ in 0..self.some() {
                self.count("root");
                let operation = self.random.pick(&["query", "mutation", "subscription"]);
                self.put(operation);
                self.put(":");
                self.name();
            }
            self.put("}");
        }
        self.open = !roots;
    }

    fn type_definition(&mut self, extension: bool) {
        let kind = self.random.pick(&KINDS);
        self.start(extension, kind.keyword(), kind.keyword());
        self.name();
        let implements = matches!(kind, TypeKind::Object | TypeKind::Interface) && self.maybe();
        let body = kind != TypeKind::Scalar && !self.random.once_in(4);
        if implements {
            self.put("implements");
            self.names("implements", "&");
        }
        match extension && !implements && !body {
            true => self.some_directives(true),
            false => self.directives(true),
        }
        if body {
            match kind {
                TypeKind::Scalar => {}
                TypeKind::Object | TypeKind::Interface => self.fields(),
                TypeKind::Union => {
                    self.put("=");
                    self.names("member", "|");
                }
                TypeKind::Enum => {
                    self.put("{");
                    for _ in 0..self.some() {
                        self.description();
                        self.count("enum-value-definition");
                        self.name_but(&["true", "false", "null"]);
                        self.directives(true);
                    }
                    self.put("}");
                }
                TypeKind::InputObject => self.input_values("input-field-definition", "{", "}"),
            }
        }
        self.open = !body && !matches!(kind, TypeKind::Scalar | TypeKind::Union);
    }

    /// Names with `between` between them, and perhaps before the first.
    fn names(&mut self, label: &str, between: &str) {
        for number in 0..self.some() {
            if number > 0 || self.random.once_in(3) {
                self.put(between);
            }
            self.count(label);
            self.name();
        }
    }

    fn fields(&mut self) {
        self.put("{");
        for _ in 0..self.some() {
            self.description();
            self.count("field-definition");
            self.name();
            if self.random.once_in(3) {
                self.input_values("argument-definition", "(", ")");
            }
            self.put(":");
            self.ty();
            self.directives(true);
        }
        self.put("}");
    }

    fn input_values(&mut self, label: &str, open: &str, close: &str) {
        self.put(open);
        for _ in 0..self.some() {
            self.description();
            self.count(label);
            self.name();
            self.put(":");
            self.ty();
            self.default_value();
            self.directives(true);
        }
        self.put(close);
    }

    fn directive_definition(&mut self, extension: bool) {
        self.start(extension, "directive-definition", "directive");
        self.put("@");
        self.name();
        if extension {
            return self.some_directives(true);
        }
        if self.maybe() {
            self.input_values("argument-definition", "(", ")");
        }
        self.directives(true);
        if self.maybe() {
            self.put("repeatable");
        }
        self.put("on");
        for number in 0..self.some() {
            if number > 0 || self.random.once_in(3) {
                self.put("|");
            }
            let location = self.random.pick(DirectiveLocation::ALL);
            self.count(format!("location-{location}"));
            self.put(location.as_str());
        }
    }
}

/// Where something has to be put into `inside` so that three quotes after it close the block
/// string there and no sooner, or `None` if they do.
fn misplaced_end(inside: &str) -> Option<usize> {
    let whole = format!("{inside}\"\"\"");
    let mut at = 0;
    while at < inside.len() {
        let rest = &whole[at..];
        if rest.starts_with("\"\"\"") {
            return Some(at + 1);
        }
        at += match rest.starts_with("\\\"\"\"") {
            true => 4,
            false => rest.chars().next().map_or(1, char::len_utf8),
        };
    }
    // An escape that took the closing quotes ends after `inside` does.
    (at > inside.len()).then_some(inside.len())
}
