//! Shared by the tests of merging, of what a bound document says and of broken documents: a
//! source of random numbers, helpers that bind a text, a walk that holds a bound document
//! against the text it came from, and a generator of random documents that are valid.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::OnceLock;

use gather_plan::*;
use gather_schema::{DirectiveLocation, OperationType, Schema, TypeDefinition, TypeId, TypeKind, TypeRef, Value};
use gather_syntax::{self as syntax, Document, Location, ValueKind};

/// The schema that `text` says.
#[track_caller]
pub fn read(text: &str) -> Schema {
    match text.parse() {
        Ok(schema) => schema,
        Err(errors) => panic!("{errors}\nin the schema:\n{text}"),
    }
}

/// The document that `text` says.
#[track_caller]
pub fn parse(text: &str) -> Document {
    match text.parse() {
        Ok(document) => document,
        Err(error) => panic!("{error}\nin the document:\n{text}"),
    }
}

/// Binds `text` with no bound on anything.
#[track_caller]
pub fn bind(schema: &Schema, text: &str) -> Result<OperationSet, ErrorList> {
    OperationSet::bind(schema, &parse(text), Budget::UNLIMITED)
}

/// `text` is valid for `schema`. Returns its operations.
#[track_caller]
pub fn bound(schema: &Schema, text: &str) -> OperationSet {
    match bind(schema, text) {
        Ok(set) => set,
        Err(errors) => panic!("{errors}\nin the document:\n{text}"),
    }
}

/// `text` is not valid for `schema`. Returns its errors, which all point into it.
#[track_caller]
pub fn refused(schema: &Schema, text: &str) -> ErrorList {
    match bind(schema, text) {
        Ok(_) => panic!("this document is accepted, and should not be:\n{text}"),
        Err(errors) => {
            point_into(&errors, text);
            errors
        }
    }
}

/// There is an error, and each says something, about a place that is in `text`.
#[track_caller]
pub fn point_into(errors: &ErrorList, text: &str) {
    assert!(!errors.is_empty(), "a refusal has an error");
    for error in errors {
        assert!(!error.message().trim().is_empty(), "an error says something");
        assert_eq!(error.span().is_some(), error.location().is_some());
        let shown = error.to_string();
        let (Some(span), Some(location)) = (error.span(), error.location()) else {
            assert_eq!(shown, error.message());
            continue;
        };
        let (start, end) = (span.start as usize, span.end as usize);
        assert!(start < end && end <= text.len(), "{start}..{end} is not a part of a text of {} bytes: {error}", text.len());
        assert!(text.is_char_boundary(start) && text.is_char_boundary(end), "{start}..{end} cuts a character: {error}");
        assert_eq!(location, Location::of(text, span.start), "{error}");
        assert_eq!(shown, format!("{}, at line {}, column {}", error.message(), location.line, location.column));
    }
}

/// How many cases a test runs: `debug` in a debug build, `release` in a release build.
pub const fn cases(debug: u64, release: u64) -> u64 {
    if cfg!(debug_assertions) { debug } else { release }
}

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

// ---- A bound document against its text --------------------------------------------------

/// How many things of each kind a document has.
pub type Tally = BTreeMap<String, usize>;

fn count(tally: &mut Tally, label: impl Into<String>) {
    *tally.entry(label.into()).or_default() += 1;
}

struct Walk<'a> {
    schema: &'a Schema,
    fragments: HashMap<&'a str, syntax::FragmentDefinition<'a>>,
    /// The number of the set of each fragment that was met.
    numbers: HashMap<&'a str, u32>,
    seen: BTreeSet<u32>,
    tally: Tally,
}

/// Reads everything `set` says through its public readers, and holds each thing against the
/// `document` it was bound from. Returns what the document has, counted by kind.
#[track_caller]
pub fn agrees(schema: &Schema, document: &Document, set: &OperationSet) -> Tally {
    assert_eq!(set.source(), document.source());
    let (mut operations, mut fragments) = (Vec::new(), HashMap::new());
    for definition in document.definitions() {
        match definition {
            syntax::Definition::Operation(operation) => operations.push(operation),
            syntax::Definition::Fragment(fragment) => drop(fragments.insert(fragment.name().as_str(), fragment)),
            _ => panic!("a definition of a type system was bound"),
        }
    }
    let mut walk = Walk { schema, fragments, numbers: HashMap::new(), seen: BTreeSet::new(), tally: Tally::new() };
    assert_eq!(set.operations().len(), operations.len());
    for (node, operation) in operations.iter().zip(set.operations()) {
        walk.operation(*node, operation);
        let found = set.operation(operation.name());
        assert!(operations.len() > 1 && operation.name().is_none() || found.is_ok_and(|found| found.span() == operation.span()));
    }
    // Every fragment is spread, so every set is reached, and the numbers have no gaps.
    assert!(walk.seen.iter().copied().eq(0..walk.seen.len() as u32), "the sets are numbered {:?}", walk.seen);
    for fragment in walk.fragments.values() {
        walk.tally.entry(format!("directive on {}", DirectiveLocation::FragmentDefinition)).and_modify(|n| *n += fragment.directives().len()).or_insert(fragment.directives().len());
    }
    walk.tally
}

impl<'a> Walk<'a> {
    fn operation(&mut self, node: syntax::OperationDefinition<'a>, operation: Operation<'a>) {
        let (ty, location) = match node.operation_type() {
            OperationType::Query => (OperationType::Query, DirectiveLocation::Query),
            OperationType::Mutation => (OperationType::Mutation, DirectiveLocation::Mutation),
            OperationType::Subscription => (OperationType::Subscription, DirectiveLocation::Subscription),
        };
        count(&mut self.tally, ty.as_str());
        assert_eq!(operation.operation_type(), ty);
        assert_eq!(operation.name(), node.name().map(|name| name.as_str()));
        assert_eq!(operation.span(), node.span());
        assert_eq!(operation.root_type(), self.schema.root(ty).expect("the operation has a root").id());
        assert!(format!("{operation:?}").contains(ty.as_str()));
        assert_eq!(operation.variables().len(), node.variable_definitions().len());
        for (node, variable) in node.variable_definitions().iter().zip(operation.variables()) {
            count(&mut self.tally, "variable definition");
            assert_eq!(variable.name(), node.name().as_str());
            assert_eq!(self.schema.written(variable.ty()).to_string(), node.ty().to_string());
            assert_eq!(variable.default_value(), node.default_value().and_then(Value::of).as_ref());
            assert_eq!(variable.span(), node.span());
            assert_eq!(operation.variable(variable.name()).map(VariableDefinition::span), Some(node.span()));
            for _ in node.directives() {
                count(&mut self.tally, format!("directive on {}", DirectiveLocation::VariableDefinition));
            }
        }
        self.directives(node.directives(), operation.directives(), None, None, location);
        self.set(node.selection_set(), operation.selection_set(), operation.root_type());
    }

    fn set(&mut self, node: syntax::SelectionSet<'a>, set: SelectionSet<'a>, parent: TypeId) {
        assert_eq!(set.parent(), parent);
        assert!(self.seen.insert(set.id()), "set {} stands in two places", set.id());
        assert!(format!("{set:?}").contains(&set.id().to_string()));
        assert_eq!(set.selections().len(), node.len());
        for (node, selection) in node.iter().zip(set.selections()) {
            match (node, selection) {
                (syntax::Selection::Field(node), Selection::Field(field)) => self.field(node, field, parent),
                (syntax::Selection::FragmentSpread(node), Selection::Fragment(fragment)) => {
                    count(&mut self.tally, "fragment spread");
                    let name = node.name().as_str();
                    let definition = self.fragments[name];
                    assert_eq!(self.schema.type_definition(fragment.on()).name(), definition.type_condition().as_str());
                    assert_eq!(fragment.name(), Some(name));
                    assert_eq!(fragment.span(), node.span());
                    self.directives(node.directives(), fragment.directives(), fragment.skip(), fragment.include(), DirectiveLocation::FragmentSpread);
                    let inner = fragment.selection_set();
                    match self.numbers.insert(name, inner.id()) {
                        Some(before) => {
                            count(&mut self.tally, "fragment spread again");
                            assert_eq!(before, inner.id(), "fragment `{name}` has two sets");
                        }
                        None => self.set(definition.selection_set(), inner, fragment.on()),
                    }
                }
                (syntax::Selection::InlineFragment(node), Selection::Fragment(fragment)) => {
                    match node.type_condition() {
                        Some(on) => {
                            count(&mut self.tally, "inline fragment on a type");
                            assert_eq!(self.schema.type_definition(fragment.on()).name(), on.as_str());
                        }
                        None => {
                            count(&mut self.tally, "inline fragment on no type");
                            assert_eq!(fragment.on(), parent);
                        }
                    }
                    assert_eq!(fragment.name(), None);
                    assert_eq!(fragment.span(), node.span());
                    assert!(format!("{fragment:?}").starts_with("Fragment"));
                    self.directives(node.directives(), fragment.directives(), fragment.skip(), fragment.include(), DirectiveLocation::InlineFragment);
                    self.set(node.selection_set(), fragment.selection_set(), fragment.on());
                }
                (node, selection) => panic!("{node:?} was bound as {selection:?}"),
            }
        }
    }

    fn field(&mut self, node: syntax::Field<'a>, field: Field<'a>, parent: TypeId) {
        count(&mut self.tally, if node.alias().is_some() { "field with an alias" } else { "field" });
        let definition = self.schema.field(field.definition());
        assert_eq!(Some(definition.id()), self.schema.type_definition(parent).selects(node.name().as_str()).map(|field| field.id()));
        assert_eq!(definition.name(), node.name().as_str());
        if definition.is_meta() {
            count(&mut self.tally, definition.name());
        }
        assert_eq!(field.key(), node.response_key().as_str());
        assert_eq!(field.span(), node.span());
        assert!(format!("{field:?}").contains(field.key()));
        self.arguments(node.arguments(), field.arguments());
        for (node, argument) in node.arguments().iter().zip(field.arguments()) {
            assert_eq!(definition.argument(node.name().as_str()).map(|defined| defined.id()), Some(argument.definition()));
        }
        self.directives(node.directives(), field.directives(), field.skip(), field.include(), DirectiveLocation::Field);
        match (node.selection_set(), field.selection_set()) {
            (Some(node), Some(set)) => self.set(node, set, definition.ty().named()),
            (None, None) => assert!(self.schema.type_definition(definition.ty().named()).is_leaf()),
            (node, set) => panic!("{node:?} was bound as {set:?}"),
        }
    }

    fn directives(
        &mut self,
        nodes: syntax::List<'a, syntax::Directive<'a>>,
        directives: impl ExactSizeIterator<Item = Directive<'a>>,
        skip: Option<&Condition>,
        include: Option<&Condition>,
        location: DirectiveLocation,
    ) {
        let mut directives = directives;
        let (mut skipped, mut included) = (None, None);
        for node in nodes {
            let condition = || match node.arguments().get(0).expect("a condition has an argument").value().kind() {
                ValueKind::Boolean(value) => Condition::Constant(value),
                ValueKind::Variable(name) => Condition::Variable(name.as_str().into()),
                other => panic!("{other:?} is a condition"),
            };
            match node.name().as_str() {
                "skip" => skipped = Some(condition()),
                "include" => included = Some(condition()),
                name => {
                    count(&mut self.tally, format!("directive on {location}"));
                    let directive = directives.next().expect("the directive is on record");
                    assert_eq!(self.schema.directive_definition(directive.definition()).name(), name);
                    assert!(format!("{directive:?}").starts_with("Directive"));
                    self.arguments(node.arguments(), directive.arguments());
                }
            }
        }
        assert_eq!(directives.len(), 0);
        for (name, found, expected) in [("@skip", skip, skipped), ("@include", include, included)] {
            assert_eq!(found, expected.as_ref());
            if let Some(condition) = expected {
                count(&mut self.tally, format!("{name} with a {}", if matches!(condition, Condition::Constant(_)) { "constant" } else { "variable" }));
            }
        }
    }

    fn arguments(&mut self, nodes: syntax::List<'a, syntax::Argument<'a>>, arguments: &[Argument]) {
        assert_eq!(nodes.len(), arguments.len());
        for (node, argument) in nodes.iter().zip(arguments) {
            count(&mut self.tally, "argument");
            assert_eq!(self.schema.input_value(argument.definition()).name(), node.name().as_str());
            self.value(node.value(), argument.value());
        }
    }

    fn value(&mut self, node: syntax::Value<'a>, input: &Input) {
        let label = match (node.kind(), input) {
            (ValueKind::Variable(name), Input::Variable(input)) if *name == **input => "variable",
            (ValueKind::Null, Input::Null) => "null",
            (ValueKind::Int(text), Input::Int(input)) if *text == **input => "integer",
            (ValueKind::Float(text), Input::Float(input)) if *text == **input => "float",
            (ValueKind::String(text), Input::String(input)) if *text.value() == **input => "string",
            (ValueKind::Boolean(value), Input::Boolean(input)) if value == *input => "boolean",
            (ValueKind::Enum(name), Input::Enum(input)) if *name == **input => "enum value",
            (ValueKind::List(nodes), Input::List(inputs)) => {
                assert_eq!(nodes.len(), inputs.len());
                nodes.iter().zip(inputs).for_each(|(node, input)| self.value(node, input));
                "list"
            }
            (ValueKind::Object(nodes), Input::Object(inputs)) => {
                assert_eq!(nodes.len(), inputs.len());
                for (node, (name, input)) in nodes.iter().zip(inputs) {
                    assert_eq!(node.name().as_str(), &**name);
                    self.value(node.value(), input);
                }
                "object"
            }
            _ => panic!("`{node}` was bound as {input:?}"),
        };
        count(&mut self.tally, label);
    }
}

// ---- Random documents that are valid ----------------------------------------------------

/// A schema with every kind of type, for [`generate`].
pub const SCHEMA: &str = r#"
    schema { query: Query mutation: Mutation subscription: Subscription }

    directive @tag(name: String!, weight: Float = 1.0, days: [Day!], filter: Filter) repeatable on
        QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
    directive @mark on
        QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION
    directive @slow(ms: Int!) on FIELD | FRAGMENT_SPREAD

    scalar Json
    scalar Date
    enum Day { MON TUE WED }

    input Filter { text: String limit: Int = 10 day: Day! = MON days: [Day!] near: Point both: [Filter!] not: Filter extra: Json }
    input Point { x: Float! y: Float! }
    input Key @oneOf { id: ID name: String at: Point }

    interface Node { id: ID! }
    interface Named { name: String }
    interface Entity implements Node & Named { id: ID! name: String related(first: Int = 5): [Node!] }

    type User implements Entity & Node & Named {
        id: ID! name: String related(first: Int = 5, day: Day): [User!]
        friends(filter: Filter, first: Int): [User!]! best: User active: Boolean! score: Float joined: Date settings(at: [String!]): Json
        posts(days: [Day!]! = [MON], after: Date): [[Post]]
    }
    type Post implements Entity & Node & Named { id: ID! name: String related(first: Int = 5): [Node!] author: User! day: Day score(of: [[Float!]!]): Int }
    type Bot implements Named { name: String owner: Named version: Int! score: Float! }
    union Actor = User | Bot
    union Result = User | Post | Bot

    type Query {
        node(id: ID!): Node nodes(ids: [ID!]!): [Node]! search(filter: Filter! = {}, limit: Int! = 3): [Result!]!
        viewer: Actor find(by: Key!): Result named(like: [String]): Named grid(cells: [[Float!]!]): [[Int!]!] again: Query
    }
    type Mutation { rename(id: ID!, name: String): User post(day: Day!, where: [Point!]): Post! }
    type Subscription { posted(by: ID, filter: Filter): Post ticks(every: Int! = 1): Int! }
"#;

/// [`SCHEMA`], read once.
pub fn schema() -> &'static Schema {
    static READ: OnceLock<Schema> = OnceLock::new();
    READ.get_or_init(|| read(SCHEMA))
}

/// One definition of a generated document, as its tokens, and which of them are a selection.
#[derive(Clone, Default)]
pub struct Text {
    pub tokens: Vec<String>,
    pub selections: Vec<Range<usize>>,
}

impl Text {
    fn push(&mut self, token: impl Into<String>) {
        self.tokens.push(token.into());
    }

    fn append(&mut self, more: Text) {
        let at = self.tokens.len();
        self.tokens.extend(more.tokens);
        self.selections.extend(more.selections.into_iter().map(|range| range.start + at..range.end + at));
    }
}

/// The variables a definition uses, by their numbers.
type Used = BTreeSet<usize>;

struct Written {
    name: String,
    on: TypeId,
    used: Used,
}

struct Generator<'a> {
    schema: &'a Schema,
    random: Random,
    definitions: Vec<Text>,
    fragments: Vec<Written>,
    /// Each variable's type, and whether its definition has to have a default. The number of
    /// a variable is its name, so it means the same in every operation.
    variables: Vec<(TypeRef, bool)>,
    /// What each key stands for, everywhere in the document: a field, its arguments and its
    /// type. So fields that share a key can always be merged.
    keys: HashMap<String, (String, String, TypeRef)>,
}

/// A random document that is valid for [`schema`], as its definitions.
pub fn generate(seed: u64) -> Vec<Text> {
    let mut generator =
        Generator { schema: schema(), random: Random::new(seed), definitions: Vec::new(), fragments: Vec::new(), variables: Vec::new(), keys: HashMap::new() };
    let operations = generator.random.pick(&[1, 1, 1, 2, 3]);
    for number in 0..operations {
        generator.operation(number, operations == 1);
    }
    let Generator { mut definitions, mut random, .. } = generator;
    random.shuffle(&mut definitions);
    definitions
}

/// The tokens as one text, with what may stand between tokens between them.
pub fn space<'a>(tokens: impl IntoIterator<Item = &'a str>, random: &mut Random) -> String {
    let mut text = String::new();
    for token in tokens {
        text.push_str(token);
        text.push_str(random.pick(&[" ", " ", " ", " ", " ", "\n", "\r\n", ", ", "\t", " # é ,{\n", "\r"]));
    }
    text
}

/// The whole of a generated document as one text.
pub fn text(definitions: &[Text], random: &mut Random) -> String {
    space(definitions.iter().flat_map(|definition| &definition.tokens).map(String::as_str), random)
}

/// `ty` with every level non-null.
fn strict(ty: TypeRef) -> TypeRef {
    (0..ty.depth()).fold(TypeRef::new(ty.named()).non_null(), |ty, _| ty.list().non_null())
}

impl<'a> Generator<'a> {
    fn operation(&mut self, number: usize, alone: bool) {
        let ty = self.random.pick(&[OperationType::Query, OperationType::Query, OperationType::Query, OperationType::Mutation, OperationType::Subscription]);
        let location = match ty {
            OperationType::Query => DirectiveLocation::Query,
            OperationType::Mutation => DirectiveLocation::Mutation,
            OperationType::Subscription => DirectiveLocation::Subscription,
        };
        let root = self.schema.root(ty).expect("the schema has every root");
        let (mut used, mut directives, mut set) = (Used::new(), Text::default(), Text::default());
        self.directives(location, &mut directives, Some(&mut used));
        match ty {
            OperationType::Subscription => self.subscription(root, &mut set, &mut used),
            _ => self.set(root, 4, &mut set, &mut used),
        }

        let mut out = Text::default();
        if self.random.once_in(8) {
            out.push("\"what it is for\"");
        }
        out.push(ty.as_str());
        if !alone || self.random.maybe() {
            out.push(format!("{}{number}", self.random.pick(&["Op", "query", "on", "fragment"])));
        }
        if !used.is_empty() {
            out.push("(");
            let mut used = Vec::from_iter(used);
            self.random.shuffle(&mut used);
            for variable in used {
                let (ty, needs_default) = self.variables[variable];
                out.push(format!("$v{variable}"));
                out.push(":");
                out.push(self.schema.written(ty).to_string());
                if needs_default || self.random.once_in(4) {
                    out.push("=");
                    match !needs_default && ty.is_nullable() && self.random.maybe() {
                        true => out.push("null"),
                        false => self.constant(ty, 2, &mut out),
                    }
                }
                self.directives(DirectiveLocation::VariableDefinition, &mut out, None);
            }
            out.push(")");
        }
        out.append(directives);
        out.append(set);
        self.definitions.push(out);
    }

    /// One field at the root, perhaps twice, perhaps in fragments, under no condition.
    fn subscription(&mut self, root: TypeDefinition<'a>, out: &mut Text, used: &mut Used) {
        let fields: Vec<_> = root.fields().iter().map(|field| field.name()).collect();
        let name = self.random.pick(&fields);
        let mut field = Text::default();
        self.field(root, name, 3, false, &mut field, used);
        out.push("{");
        for _ in 0..1 + self.random.below(2) {
            let start = out.tokens.len();
            match self.random.below(3) {
                0 => {
                    out.push("...");
                    if self.random.maybe() {
                        out.push("on");
                        out.push(root.name());
                    }
                    out.push("{");
                    out.append(field.clone());
                    out.push("}");
                    out.selections.push(start..out.tokens.len());
                }
                1 => {
                    let name = format!("S{}", self.definitions.len());
                    let mut fragment = Text::default();
                    ["fragment", &name, "on", root.name(), "{"].iter().for_each(|&token| fragment.push(token));
                    fragment.append(field.clone());
                    fragment.push("}");
                    self.definitions.push(fragment);
                    out.push("...");
                    out.push(name);
                    out.selections.push(start..out.tokens.len());
                }
                _ => out.append(field.clone()),
            }
        }
        out.push("}");
    }

    /// Whether some object is of both types.
    fn overlap(&self, a: TypeDefinition<'a>, b: TypeDefinition<'a>) -> bool {
        self.schema.types().iter().any(|ty| ty.kind() == TypeKind::Object && a.is_possible(ty.id()) && b.is_possible(ty.id()))
    }

    fn set(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut Text, used: &mut Used) {
        out.push("{");
        let mut written: Vec<Text> = Vec::new();
        for _ in 0..1 + self.random.below(4) {
            let mut one = Text::default();
            let choice = self.random.below(if depth == 0 { 6 } else { 10 });
            if choice == 0 && !written.is_empty() {
                one = written[self.random.below(written.len())].clone();
            } else if choice < 7 || depth == 0 {
                let mut names: Vec<&str> = parent.fields().iter().filter(|field| depth > 0 || self.schema.type_definition(field.ty().named()).is_leaf()).map(|field| field.name()).collect();
                if names.is_empty() || self.random.once_in(8) {
                    names = vec!["__typename"];
                }
                if parent.id() == self.schema.query_type().id() && depth > 0 && self.random.once_in(12) {
                    names = vec!["__schema", "__type"];
                }
                let name = self.random.pick(&names);
                self.field(parent, name, depth - depth.min(1), true, &mut one, used);
            } else {
                self.fragment(parent, depth - 1, &mut one, used);
            }
            written.push(one.clone());
            out.append(one);
        }
        out.push("}");
    }

    fn field(&mut self, parent: TypeDefinition<'a>, name: &str, depth: usize, directives: bool, out: &mut Text, used: &mut Used) {
        let field = parent.selects(name).expect("the type has the field");
        let mut arguments = Text::default();
        self.arguments(field.arguments().iter().map(|argument| (argument.name(), argument.ty(), argument.default_value().is_some())).collect(), &mut arguments, Some(&mut *used));
        let stands = (name.to_owned(), arguments.tokens.join(" "), field.ty());
        let mut key = match self.random.below(4) {
            0 => self.random.pick(&["a", "b", "name", "id", "on", "score"]).to_owned(),
            _ => name.to_owned(),
        };
        if self.keys.get(&key).is_some_and(|other| *other != stands) {
            key = self.keys.iter().filter(|(_, other)| **other == stands).map(|(key, _)| key.clone()).min().unwrap_or(format!("k{}", self.keys.len()));
        }
        let start = out.tokens.len();
        if key != name || self.random.once_in(10) {
            out.push(key.clone());
            out.push(":");
        }
        self.keys.insert(key, stands);
        out.push(name);
        out.append(arguments);
        if directives {
            self.directives(DirectiveLocation::Field, out, Some(&mut *used));
        }
        let ty = self.schema.type_definition(field.ty().named());
        if !ty.is_leaf() {
            self.set(ty, depth, out, used);
        }
        out.selections.push(start..out.tokens.len());
    }

    /// An inline fragment, a spread of a fragment there is, or one of a new fragment.
    fn fragment(&mut self, parent: TypeDefinition<'a>, depth: usize, out: &mut Text, used: &mut Used) {
        let start = out.tokens.len();
        out.push("...");
        let types: Vec<TypeDefinition<'a>> = self.schema.types().iter().filter(|ty| ty.is_composite() && self.overlap(parent, *ty)).collect();
        let on = self.random.pick(&types);
        if self.random.maybe() {
            let on = match self.random.once_in(3) {
                true => parent,
                false => {
                    out.push("on");
                    out.push(on.name());
                    on
                }
            };
            self.directives(DirectiveLocation::InlineFragment, out, Some(&mut *used));
            self.set(on, depth, out, used);
        } else {
            let there: Vec<usize> = (0..self.fragments.len()).filter(|&at| self.overlap(parent, self.schema.type_definition(self.fragments[at].on))).collect();
            let at = match there.is_empty() || self.random.once_in(3) {
                true => {
                    let (mut body, mut inside) = (Text::default(), Used::new());
                    self.directives(DirectiveLocation::FragmentDefinition, &mut body, Some(&mut inside));
                    self.set(on, depth, &mut body, &mut inside);
                    let name = format!("F{}", self.fragments.len());
                    let mut definition = Text::default();
                    ["fragment", &name, "on", on.name()].iter().for_each(|&token| definition.push(token));
                    definition.append(body);
                    self.definitions.push(definition);
                    self.fragments.push(Written { name, on: on.id(), used: inside });
                    self.fragments.len() - 1
                }
                false => self.random.pick(&there),
            };
            out.push(self.fragments[at].name.clone());
            used.extend(&self.fragments[at].used);
            self.directives(DirectiveLocation::FragmentSpread, out, Some(used));
        }
        out.selections.push(start..out.tokens.len());
    }

    /// Some directives that may stand at `location`. Where `used` is `None`, no variable may
    /// stand in them.
    fn directives(&mut self, location: DirectiveLocation, out: &mut Text, mut used: Option<&mut Used>) {
        let mut there: Vec<_> = self.schema.directive_definitions().iter().filter(|directive| directive.allows(location)).collect();
        self.random.shuffle(&mut there);
        for directive in there {
            if !self.random.once_in(8) {
                continue;
            }
            for _ in 0..if directive.is_repeatable() { 1 + self.random.below(2) } else { 1 } {
                out.push("@");
                out.push(directive.name());
                let arguments = directive.arguments().iter().map(|argument| (argument.name(), argument.ty(), argument.default_value().is_some())).collect();
                self.arguments(arguments, out, used.as_deref_mut());
            }
        }
    }

    /// The arguments that are needed and some of the others, in any order. Each is given as
    /// its name, its type and whether it has a default.
    fn arguments(&mut self, mut arguments: Vec<(&str, TypeRef, bool)>, out: &mut Text, mut used: Option<&mut Used>) {
        arguments.retain(|&(_, ty, has_default)| !ty.is_nullable() && !has_default || self.random.maybe());
        self.random.shuffle(&mut arguments);
        if arguments.is_empty() {
            return;
        }
        out.push("(");
        for (name, ty, has_default) in arguments {
            out.push(name);
            out.push(":");
            self.value(ty, has_default, false, 2, out, used.as_deref_mut());
        }
        out.push(")");
    }

    fn constant(&mut self, ty: TypeRef, depth: usize, out: &mut Text) {
        self.value(ty.non_null(), false, false, depth, out, None);
    }

    /// A value for a place of type `ty`: a variable, if one may stand there, or a literal.
    fn value(&mut self, ty: TypeRef, has_default: bool, one_of: bool, depth: usize, out: &mut Text, mut used: Option<&mut Used>) {
        if let Some(used) = used.as_deref_mut().filter(|_| self.random.once_in(3)) {
            let variable = match self.random.below(4) {
                0 => (strict(ty), false),
                1 if !ty.is_nullable() && !one_of => (ty.or_null(), !has_default || self.random.maybe()),
                2 => (ty.non_null(), self.random.maybe()),
                _ if one_of => (ty.non_null(), false),
                _ => (ty, false),
            };
            let there: Vec<usize> = (0..self.variables.len()).filter(|&at| self.variables[at] == variable).collect();
            let number = match there.is_empty() || self.random.once_in(4) {
                true => {
                    self.variables.push(variable);
                    self.variables.len() - 1
                }
                false => self.random.pick(&there),
            };
            used.insert(number);
            out.push(format!("$v{number}"));
            return;
        }
        if ty.is_nullable() && !one_of && self.random.once_in(6) {
            out.push("null");
            return;
        }
        if let Some(item) = ty.item() {
            // One value stands for a list of it. A variable in its place would have to be of
            // the type of the list.
            if self.random.once_in(4) {
                return self.constant(item, depth, out);
            }
            out.push("[");
            for _ in 0..self.random.below(3) {
                self.value(item, false, false, depth, out, used.as_deref_mut());
            }
            out.push("]");
            return;
        }
        let named = self.schema.type_definition(ty.named());
        match (named.kind(), named.name()) {
            (TypeKind::Enum, _) => {
                let values: Vec<&str> = named.values().iter().map(|value| value.name()).collect();
                out.push(self.random.pick(&values));
            }
            (TypeKind::InputObject, _) => {
                let mut fields: Vec<_> = named.input_fields().iter().collect();
                self.random.shuffle(&mut fields);
                match named.is_one_of() {
                    true => fields.truncate(1),
                    false => fields.retain(|field| field.is_required() || depth > 0 && self.random.once_in(3)),
                }
                out.push("{");
                for field in fields {
                    out.push(field.name());
                    out.push(":");
                    self.value(field.ty(), field.default_value().is_some(), named.is_one_of(), depth.saturating_sub(1), out, used.as_deref_mut());
                }
                out.push("}");
            }
            (_, "Boolean") => out.push(self.random.pick(&["true", "false"])),
            (_, "Int") => out.push(self.random.pick(&["0", "-1", "2147483647", "12"])),
            (_, "Float") => out.push(self.random.pick(&["0", "7", "1.5", "-2e3", "0.0"])),
            (_, "ID") => out.push(self.random.pick(&["1", "\"1\"", "\"é\""])),
            (_, "String" | "Date") => out.push(self.random.pick(&["\"\"", "\"a # b\"", "\"\\u00e9\\n字\"", "\"\"\"\n  block \"quoted\"\n  é\"\"\""])),
            (_, "Json") => {
                let any = ["1", "{ a : [ 1 X null ] b : { } }", "[ [ ] true ]", "\"json\"", "1.0", "NAME"];
                self.random.pick(&any).split(' ').for_each(|token| out.push(token));
            }
            other => panic!("no value is known for {other:?}"),
        }
    }
}
