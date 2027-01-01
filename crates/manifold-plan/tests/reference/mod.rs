//! Shared by the differential tests: a second executor, written the way the specification
//! states execution, and what is needed to hold planned execution against it. The data that
//! both read and the kernels over it are in `data`; random documents and variables are in
//! `documents`.
//!
//! The reference walks a bound operation. It shares nothing with the planner: it collects
//! fields, reads `@skip` and `@include` and makes arguments and variables itself, for every
//! object anew. Of the library it uses the bound operation, the schema, and `Schema::coerce`
//! for the value of a literal. The schema it is given has no checks of its scalars: it holds
//! values to the rules of [`rule`] itself, once they are made.
//!
//! A test file that includes this includes `common` as well.

#![allow(dead_code)]

mod data;
mod documents;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use manifold_engine::{ErrorKind, PathStep, Response};
use manifold_plan::*;
use manifold_schema::{Json as FromJson, OperationType, Schema, TypeId, TypeKind, TypeRef, Value};

pub use data::*;
#[allow(unused_imports)]
pub use documents::*;

// ---- JSON -------------------------------------------------------------------------------

/// A JSON value, with the members of an object in the order they come. Numbers are equal if
/// they are the same number, however they are written.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Boolean(bool),
    Number(f64),
    String(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Reads a text that has to be JSON.
    #[track_caller]
    pub fn read(text: &str) -> Json {
        let mut reader = Reader { text, at: 0 };
        let value = reader.value();
        reader.space();
        assert_eq!(reader.at, text.len(), "something follows the value in {text}");
        value
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Boolean(value) => write!(f, "{value}"),
            Json::Number(value) => write!(f, "{value}"),
            Json::String(text) => write!(f, "{text:?}"),
            Json::List(items) => {
                f.write_str("[")?;
                for (number, item) in items.iter().enumerate() {
                    write!(f, "{}{item}", if number > 0 { "," } else { "" })?;
                }
                f.write_str("]")
            }
            Json::Object(members) => {
                f.write_str("{")?;
                for (number, (key, value)) in members.iter().enumerate() {
                    write!(f, "{}{key:?}:{value}", if number > 0 { "," } else { "" })?;
                }
                f.write_str("}")
            }
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn space(&mut self) {
        while self.text[self.at..].starts_with([' ', '\n', '\r', '\t']) {
            self.at += 1;
        }
    }

    /// Whether `token` comes next, which is then read.
    fn takes(&mut self, token: &str) -> bool {
        self.space();
        let there = self.text[self.at..].starts_with(token);
        self.at += if there { token.len() } else { 0 };
        there
    }

    #[track_caller]
    fn expect(&mut self, token: &str) {
        assert!(self.takes(token), "expected `{token}` at byte {} of {}", self.at, self.text);
    }

    #[track_caller]
    fn value(&mut self) -> Json {
        for (word, value) in [("null", Json::Null), ("true", Json::Boolean(true)), ("false", Json::Boolean(false))] {
            if self.takes(word) {
                return value;
            }
        }
        if self.takes("[") {
            let mut items = Vec::new();
            while !self.takes("]") {
                if !items.is_empty() {
                    self.expect(",");
                }
                items.push(self.value());
            }
            return Json::List(items);
        }
        if self.takes("{") {
            let mut members = Vec::new();
            while !self.takes("}") {
                if !members.is_empty() {
                    self.expect(",");
                }
                let key = self.string();
                self.expect(":");
                members.push((key, self.value()));
            }
            return Json::Object(members);
        }
        if self.text[self.at..].starts_with('"') {
            return Json::String(self.string());
        }
        let rest = &self.text[self.at..];
        let len = rest.find(|c: char| !matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E')).unwrap_or(rest.len());
        let number = rest[..len].parse().unwrap_or_else(|_| panic!("no value at byte {} of {}", self.at, self.text));
        self.at += len;
        Json::Number(number)
    }

    #[track_caller]
    fn string(&mut self) -> String {
        self.expect("\"");
        let (mut made, mut units) = (String::new(), Vec::new());
        loop {
            let c = self.text[self.at..].chars().next().unwrap_or_else(|| panic!("a string has no end in {}", self.text));
            self.at += c.len_utf8();
            if c == '\\' && self.text[self.at..].starts_with('u') {
                units.push(u16::from_str_radix(&self.text[self.at + 1..self.at + 5], 16).expect("four hexadecimal digits"));
                self.at += 5;
                continue;
            }
            made.push_str(&String::from_utf16(&std::mem::take(&mut units)).expect("a character"));
            match c {
                '"' => return made,
                '\\' => {
                    let escaped = self.text.as_bytes()[self.at];
                    self.at += 1;
                    made.push(match escaped {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'"' | b'\\' | b'/' => escaped as char,
                        other => panic!("`\\{}` is no escape", other as char),
                    });
                }
                c => {
                    assert!(c >= ' ', "a control character stands in a string of {}", self.text);
                    made.push(c);
                }
            }
        }
    }
}

// ---- What comes of a request ------------------------------------------------------------

/// What the reference says of the message of an error.
#[derive(Clone, Debug)]
pub enum Message {
    /// The data failed with it: it is this one.
    Is(String),
    /// The library words it, and it starts like this.
    Starts(String),
    /// The library words it.
    Any,
}

/// An execution error, as the reference raises it.
#[derive(Clone, Debug)]
pub struct Raised {
    pub path: Vec<PathStep>,
    pub kind: ErrorKind,
    pub message: Message,
    /// Where the field is written that the error is at.
    pub place: Written,
}

/// Where a field is written: a line and a column, both from 1.
pub type At = (u32, u32);

/// The place of a field by two readings. They are the same unless the first selection of the
/// field has a condition, or stands under one, that leaves it out for the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    /// By the specification: the first of the selections that were collected for the request.
    pub collected: At,
    /// By the library, which finds places with the plan, for every request: the first of the
    /// selections that some request can have.
    pub planned: At,
}

/// The line and the column of the byte at `offset`, counted from what stands before it.
fn at(source: &str, offset: u32) -> At {
    let before = source[..offset as usize].replace("\r\n", "\n").replace('\r', "\n");
    let line = before.rsplit('\n').next().expect("a text has a last line");
    (1 + before.matches('\n').count() as u32, 1 + line.chars().count() as u32)
}

/// The path as it stands in a response: `["me","friends",1]`.
fn written(path: &[PathStep]) -> String {
    let steps = path.iter().map(|step| match step {
        PathStep::Key(key) => Json::String(key.clone()),
        PathStep::Index(index) => Json::Number(*index as f64),
    });
    Json::List(steps.collect()).to_string()
}

impl Raised {
    /// Whether `message` is what the reference says it to be.
    pub fn says(&self, message: &str) -> bool {
        match &self.message {
            Message::Is(is) => is == message,
            Message::Starts(start) => message.starts_with(start),
            Message::Any => true,
        }
    }

    fn is(&self, error: &manifold_engine::Error) -> bool {
        self.says(&error.message) && self.path == error.path && self.kind == error.kind && error.place.map(|place| (place.line, place.column)) == Some(self.place.planned)
    }
}

/// What the reference makes of a request: `data`, and the errors in the order they are
/// raised.
pub struct Expected {
    pub data: Json,
    pub errors: Vec<Raised>,
    /// The variables that were null where a selection was collected, each with the directive
    /// it was given for: `skip` or `include`.
    pub null_conditions: BTreeSet<(&'static str, String)>,
}

/// Holds the response of planned execution against the reference's. Says what is different,
/// if anything is.
///
/// `data` is to be the same, the order of keys included. The errors are to be the same in the
/// same order, which the specification leaves open and the engine promises. Their places are to
/// be those the library promises ([`Written::planned`]).
pub fn compare(response: &Response, expected: &Expected) -> Result<(), String> {
    let text = std::str::from_utf8(&response.data).map_err(|_| "the response is not UTF-8".to_owned())?;
    let data = Json::read(text);
    let mut paths = HashSet::new();
    let once = response.errors.iter().all(|error| paths.insert(written(&error.path)));
    let same = response.errors.len() == expected.errors.len() && expected.errors.iter().zip(&response.errors).all(|(raised, error)| raised.is(error));
    if data == expected.data && same && once && response.cut.is_none() && response.unlisted == 0 {
        return Ok(());
    }
    let mut said = String::new();
    if data != expected.data {
        said += &format!("the data differs:\n  planned   {data}\n  reference {}\n", expected.data);
    }
    if !once {
        said += "two errors have one path\n";
    }
    said += "errors, planned:\n";
    for error in &response.errors {
        said += &format!("  {} {:?} {} {:?}\n", written(&error.path), error.kind, error.message, error.place);
    }
    said += "errors, reference:\n";
    for raised in &expected.errors {
        said += &format!("  {} {:?} {:?} {:?}\n", written(&raised.path), raised.kind, raised.message, raised.place);
    }
    Err(said)
}

// ---- Scalars of a schema's own ----------------------------------------------------------

/// Whether `value` is one of the scalar named `scalar`: an `Even` is an even integer, and a
/// `Range` an object with a `from` that is not past its `to`. Any other scalar takes anything.
pub fn rule(scalar: &str, value: &Value) -> bool {
    let number = |name: &str| value.get(name).and_then(Value::as_i32);
    match scalar {
        "Even" => value.as_i32().is_some_and(|number| number % 2 == 0),
        "Range" => matches!((number("from"), number("to")), (Some(from), Some(to)) if from <= to),
        _ => true,
    }
}

/// Whether every value for a scalar in `value`, which was made for type `ty`, is one by its
/// rule.
fn ruled(schema: &Schema, ty: TypeRef, value: &Value) -> bool {
    let named = schema.type_definition(ty.named());
    match (value, ty.item()) {
        (Value::Null, _) => true,
        (Value::List(items), Some(item)) => items.iter().all(|value| ruled(schema, item, value)),
        (_, Some(_)) => panic!("{value} was made for a list"),
        (Value::Object(fields), None) if named.kind() == TypeKind::InputObject => {
            fields.iter().all(|(name, value)| ruled(schema, named.input_field(name).expect("a field of the type").ty(), value))
        }
        _ => rule(named.name(), value),
    }
}

// ---- Variables --------------------------------------------------------------------------

/// The values of an operation's variables, by name.
pub type Variables = BTreeMap<String, Value>;

/// `CoerceVariableValues`. `given` is what the request gives, as JSON has it. `None` is a
/// request error.
pub fn coerce_variables(schema: &Schema, operation: Operation<'_>, given: &[(String, Value)]) -> Option<Variables> {
    let mut coerced = Variables::new();
    for variable in operation.variables() {
        let value = given.iter().find(|(name, _)| name == variable.name()).map(|(_, value)| value);
        let made = match (value, variable.default_value()) {
            (None, Some(default)) => schema.coerce(default, variable.ty(), &|_| None).ok()?,
            (None, None) if !variable.ty().is_nullable() => return None,
            (None, None) => continue,
            (Some(Value::Null), _) if !variable.ty().is_nullable() => return None,
            (Some(Value::Null), _) => Some(Value::Null),
            (Some(value), _) => schema.coerce(FromJson(value), variable.ty(), &|_| None).ok()?,
        };
        let made = made.expect("a value without variables is made");
        if !ruled(schema, variable.ty(), &made) {
            return None;
        }
        coerced.insert(variable.name().to_owned(), made);
    }
    Some(coerced)
}

// ---- Execution --------------------------------------------------------------------------

/// An execution error that travels up. It is listed already.
struct Propagated;

/// The collected fields map: the response names in order, each with its field set.
#[derive(Default)]
struct Collected<'a>(Vec<(&'a str, Vec<Field<'a>>)>);

impl<'a> Collected<'a> {
    fn add(&mut self, name: &'a str, fields: impl IntoIterator<Item = Field<'a>>) {
        let at = self.0.iter().position(|(there, _)| *there == name).unwrap_or_else(|| {
            self.0.push((name, Vec::new()));
            self.0.len() - 1
        });
        self.0[at].1.extend(fields);
    }

    fn append(&mut self, more: Collected<'a>) {
        for (name, fields) in more.0 {
            self.add(name, fields);
        }
    }
}

/// What the conditions on the way to a selection ask: variables, each with whether it has to be
/// true.
type Asks<'a> = BTreeSet<(&'a str, bool)>;

/// `asks` and what a selection's own `@skip` and `@include` ask. `None` if no request has the
/// selection.
fn asking<'a>(asks: &Asks<'a>, skip: Option<&'a Condition>, include: Option<&'a Condition>) -> Option<Asks<'a>> {
    let mut asks = asks.clone();
    for (condition, holds) in [(skip, false), (include, true)] {
        match condition {
            Some(Condition::Constant(value)) if *value != holds => return None,
            Some(Condition::Variable(name)) => _ = asks.insert((name, holds)),
            _ => {}
        }
    }
    let both = asks.iter().any(|(name, holds)| asks.contains(&(name, !holds)));
    (!both).then_some(asks)
}

/// A field of the response that is being executed.
struct Entered<'a> {
    /// The type of the object it is a field of.
    object: TypeId,
    key: &'a str,
    /// The first of its selections that were collected.
    first: Field<'a>,
}

struct Executor<'a> {
    operation: Operation<'a>,
    /// The text of the document.
    source: &'a str,
    /// The fields from the root down to the one that is executed.
    entered: Vec<Entered<'a>>,
    schema: &'a Schema,
    world: &'a World,
    variables: &'a Variables,
    path: Vec<PathStep>,
    errors: Vec<Raised>,
    null_conditions: BTreeSet<(&'static str, String)>,
}

/// `ExecuteRootSelectionSet`, against object `root` of `world`.
///
/// Fields are executed one after another, each to completion, in a query as in a mutation.
/// Where an error propagates out of a selection set or a list, what comes after the position
/// it came from is not executed. The specification allows that and does not ask for it.
///
/// `source` is the text of the document that `operation` is in.
pub fn execute(schema: &Schema, source: &str, operation: Operation<'_>, variables: &Variables, world: &World, root: usize) -> Expected {
    assert_ne!(operation.operation_type(), OperationType::Subscription);
    run_root(schema, source, operation, variables, world, root)
}

/// What the reference makes of a subscription.
pub enum Subscribed {
    /// The source stream was not created, for this error at the root field.
    Refused(Raised),
    Opened {
        /// The arguments of the root field, as one string.
        arguments: String,
        /// The response to each event.
        responses: Vec<Expected>,
    },
}

/// `Subscribe`: `CreateSourceEventStream`, and `ExecuteSubscriptionEvent` for each event that
/// `feed` has for the root field.
///
/// The initial value of an event's execution is object `root` with the event as what it holds
/// for the root field.
pub fn subscribe(schema: &Schema, source: &str, operation: Operation<'_>, variables: &Variables, world: &World, root: usize, feed: &Feed) -> Subscribed {
    assert_eq!(operation.operation_type(), OperationType::Subscription);
    let ty = operation.root_type();
    let mut executor = Executor::new(schema, source, operation, variables, world);
    let collected = executor.collect_fields(ty, operation.selection_set(), &mut HashSet::new());
    let [(key, fields)] = &collected.0[..] else { panic!("a subscription has one field at its root") };
    executor.entered.push(Entered { object: ty, key, first: fields[0] });
    let name = schema.field(fields[0].definition()).name();
    let at = schema.type_definition(ty).fields().iter().position(|field| field.name() == name).expect("the subscription type has the field");
    let refused = |mut executor: Executor<'_>, message| {
        executor.raise(ErrorKind::Failed, message);
        Subscribed::Refused(executor.errors.remove(0))
    };
    let arguments = match executor.coerce_argument_values(ty, fields[0]) {
        Ok(arguments) => say(arguments.iter().map(|(name, value)| (*name, value))),
        Err(argument) => return refused(executor, Message::Starts(format!("argument `{argument}`"))),
    };
    let events = match &feed.fields[at] {
        Ok(events) => events,
        Err(message) => return refused(executor, Message::Is(message.clone())),
    };
    let responses = events.iter().map(|event| {
        let mut nodes: Vec<Node> = world.nodes.iter().map(|node| Node { ty: node.ty, number: node.number, values: node.values.clone() }).collect();
        nodes[root].values[at] = event.clone();
        run_root(schema, source, operation, variables, &World { nodes, salt: world.salt }, root)
    });
    Subscribed::Opened { arguments, responses: responses.collect() }
}

fn run_root(schema: &Schema, source: &str, operation: Operation<'_>, variables: &Variables, world: &World, root: usize) -> Expected {
    let mut executor = Executor::new(schema, source, operation, variables, world);
    let collected = executor.collect_fields(operation.root_type(), operation.selection_set(), &mut HashSet::new());
    let data = executor.execute_collected_fields(collected, operation.root_type(), root);
    Expected { data: data.unwrap_or(Json::Null), errors: executor.errors, null_conditions: executor.null_conditions }
}

impl<'a> Executor<'a> {
    fn new(schema: &'a Schema, source: &'a str, operation: Operation<'a>, variables: &'a Variables, world: &'a World) -> Self {
        Executor { operation, source, entered: Vec::new(), schema, world, variables, path: Vec::new(), errors: Vec::new(), null_conditions: BTreeSet::new() }
    }

    /// Whether the argument `if` of `directive` is true, or a variable with the value true.
    /// A variable that is null is not.
    fn is_true(&mut self, directive: &'static str, condition: &Condition) -> bool {
        match condition {
            Condition::Constant(value) => *value,
            Condition::Variable(name) => {
                let value = self.variables.get(&**name);
                if value == Some(&Value::Null) {
                    self.null_conditions.insert((directive, name.to_string()));
                }
                value == Some(&Value::Boolean(true))
            }
        }
    }

    /// `CollectFields`.
    fn collect_fields(&mut self, object: TypeId, set: SelectionSet<'a>, visited: &mut HashSet<&'a str>) -> Collected<'a> {
        let mut collected = Collected::default();
        for selection in set.selections() {
            let (skip, include) = match selection {
                Selection::Field(field) => (field.skip(), field.include()),
                Selection::Fragment(fragment) => (fragment.skip(), fragment.include()),
            };
            if skip.is_some_and(|condition| self.is_true("skip", condition)) {
                continue;
            }
            if include.is_some_and(|condition| !self.is_true("include", condition)) {
                continue;
            }
            match selection {
                Selection::Field(field) => collected.add(field.key(), [field]),
                Selection::Fragment(fragment) => {
                    if fragment.name().is_some_and(|name| !visited.insert(name)) {
                        continue;
                    }
                    if self.applies(object, fragment.on()) {
                        collected.append(self.collect_fields(object, fragment.selection_set(), visited));
                    }
                }
            }
        }
        collected
    }

    /// `DoesFragmentTypeApply`.
    fn applies(&self, object: TypeId, on: TypeId) -> bool {
        let fragment = self.schema.type_definition(on);
        match fragment.kind() {
            TypeKind::Object => object == on,
            TypeKind::Interface => self.schema.type_definition(object).interfaces().iter().any(|interface| interface.id() == on),
            TypeKind::Union => fragment.possible_types().iter().any(|possible| possible.id() == object),
            other => panic!("a fragment is on a type of kind {other:?}"),
        }
    }

    /// `ExecuteCollectedFields`.
    fn execute_collected_fields(&mut self, collected: Collected<'a>, object: TypeId, value: usize) -> Result<Json, Propagated> {
        let mut result = Vec::with_capacity(collected.0.len());
        for (name, fields) in collected.0 {
            self.path.push(PathStep::Key(name.to_owned()));
            self.entered.push(Entered { object, key: name, first: fields[0] });
            let value = self.execute_field(object, value, &fields);
            self.entered.pop();
            self.path.pop();
            result.push((name.to_owned(), value?));
        }
        Ok(Json::Object(result))
    }

    /// `ExecuteField`.
    fn execute_field(&mut self, object: TypeId, value: usize, fields: &[Field<'a>]) -> Result<Json, Propagated> {
        let (schema, world) = (self.schema, self.world);
        let name = schema.field(fields[0].definition()).name();
        let parent = schema.type_definition(object);
        let node = &world.nodes[value];
        assert_eq!(node.ty, object, "an object is executed as another type than its own");
        if name == "__typename" {
            return Ok(Json::String(parent.name().to_owned()));
        }
        let field = parent.field(name).expect("the object type has the field");
        let arguments = match self.coerce_argument_values(object, fields[0]) {
            Ok(arguments) => arguments,
            Err(argument) => {
                self.raise(ErrorKind::Failed, Message::Starts(format!("argument `{argument}`")));
                return if field.ty().is_nullable() { Ok(Json::Null) } else { Err(Propagated) };
            }
        };
        let at = parent.fields().iter().position(|there| there.id() == field.id()).expect("the field is one of the type's");
        let text = say(arguments.iter().map(|(name, value)| (*name, value)));
        self.complete_value(field.ty(), fields, &node.values[at], &text)
    }

    /// `CoerceArgumentValues`. The error is the name of the argument that is wrong.
    fn coerce_argument_values(&self, object: TypeId, field: Field<'a>) -> Result<Vec<(&'a str, Value)>, &'a str> {
        let schema = self.schema;
        let definition = schema.type_definition(object).field(schema.field(field.definition()).name()).expect("the object type has the field");
        let mut coerced = Vec::new();
        for argument in definition.arguments() {
            let given = field.arguments().iter().find(|given| schema.input_value(given.definition()).name() == argument.name()).map(|given| given.value());
            // What stands in the operation, unless it is a variable without a value.
            let value = match given {
                Some(Input::Variable(name)) => self.variables.get(&**name).map(|value| Ok(value.clone())),
                Some(literal) => Some(Err(literal)),
                None => None,
            };
            let null = matches!(value, Some(Ok(Value::Null) | Err(Input::Null)));
            let made = match (value, argument.default_value()) {
                (None, Some(default)) => schema.coerce(default, argument.ty(), &|_| None).expect("a default is a value of its type"),
                (None, None) if argument.ty().is_nullable() => None,
                (None, None) => return Err(argument.name()),
                _ if null && !argument.ty().is_nullable() => return Err(argument.name()),
                (Some(Ok(value)), _) => Some(value),
                (Some(Err(literal)), _) => schema.coerce(literal, argument.ty(), &|name| self.variables.get(name)).map_err(|_| argument.name())?,
            };
            if made.as_ref().is_some_and(|made| !ruled(schema, argument.ty(), made)) {
                return Err(argument.name());
            }
            coerced.extend(made.map(|made| (argument.name(), made)));
        }
        Ok(coerced)
    }

    fn raise(&mut self, kind: ErrorKind, message: Message) {
        let first = self.entered.last().expect("an error is at a field").first;
        let place = Written { collected: at(self.source, first.span().start), planned: at(self.source, self.first_planned().span().start) };
        self.errors.push(Raised { path: self.path.clone(), kind, message, place });
    }

    /// The first selection of the field that is executed among those that some request can have:
    /// collects the fields on the way to it once more, with what each asks of the variables in
    /// place of what they say.
    ///
    /// What all the selections of a field ask is no longer asked below it, where it is known to
    /// hold. So a selection below that asks for the opposite counts as one that can be there.
    /// That is what the library does, and no request has the selection.
    fn first_planned(&self) -> Field<'a> {
        let mut sets = vec![(self.operation.selection_set(), Asks::new())];
        let mut first = None;
        for entered in &self.entered {
            let mut selections = Vec::new();
            let mut visited = Vec::new();
            for (set, asks) in &sets {
                self.collect_planned(entered.object, *set, asks, &mut visited, &mut |field, asks| {
                    if field.key() == entered.key {
                        selections.push((field, asks));
                    }
                });
            }
            first = Some(selections.first().expect("what is collected for a request can be there").0);
            sets = selections.into_iter().filter_map(|(field, asks)| Some((field.selection_set()?, asks))).collect();
            let shared = sets.iter().map(|(_, asks)| asks.clone()).reduce(|shared, asks| &shared & &asks).unwrap_or_default();
            for (_, asks) in &mut sets {
                *asks = &*asks - &shared;
            }
        }
        first.expect("an error is at a field")
    }

    /// Hands to `found` every field that is selected of an `object` in `set`, with what it asks.
    /// `visited` has the fragments that were gone into for the same objects, and what was asked
    /// there: a second time that asks as much or more brings nothing that is new.
    fn collect_planned(&self, object: TypeId, set: SelectionSet<'a>, asks: &Asks<'a>, visited: &mut Vec<(&'a str, Asks<'a>)>, found: &mut dyn FnMut(Field<'a>, Asks<'a>)) {
        for selection in set.selections() {
            match selection {
                Selection::Field(field) => {
                    if let Some(asks) = asking(asks, field.skip(), field.include()) {
                        found(field, asks);
                    }
                }
                Selection::Fragment(fragment) => {
                    let Some(asks) = asking(asks, fragment.skip(), fragment.include()) else { continue };
                    if !self.applies(object, fragment.on()) {
                        continue;
                    }
                    if let Some(name) = fragment.name() {
                        if visited.iter().any(|(there, before)| *there == name && before.is_subset(&asks)) {
                            continue;
                        }
                        visited.push((name, asks.clone()));
                    }
                    self.collect_planned(object, fragment.selection_set(), &asks, visited, found);
                }
            }
        }
    }

    /// `CompleteValue`, with the handling of execution errors at one response position: a
    /// position that failed is null if its type allows that, and propagates if not.
    fn complete_value(&mut self, ty: TypeRef, fields: &[Field<'a>], held: &'a Held, arguments: &str) -> Result<Json, Propagated> {
        match self.complete_inner(ty, fields, held, arguments) {
            Ok(Json::Null) if !ty.is_nullable() => {
                self.raise(ErrorKind::Null, Message::Any);
                Err(Propagated)
            }
            Err(Propagated) if ty.is_nullable() => Ok(Json::Null),
            completed => completed,
        }
    }

    /// The value of a position, as if its type were nullable at the outermost level.
    fn complete_inner(&mut self, ty: TypeRef, fields: &[Field<'a>], held: &'a Held, arguments: &str) -> Result<Json, Propagated> {
        let schema = self.schema;
        match held {
            Held::Null => return Ok(Json::Null),
            Held::Choice(among) => return self.complete_inner(ty, fields, chosen(among, arguments), arguments),
            Held::Failure(message) => {
                self.raise(ErrorKind::Failed, Message::Is(message.clone()));
                return Err(Propagated);
            }
            _ => {}
        }
        if let Some(item) = ty.item() {
            let Held::List(items) = held else {
                self.raise(ErrorKind::Mistake, Message::Any);
                return Err(Propagated);
            };
            let mut completed = Vec::with_capacity(items.len());
            for (index, held) in items.iter().enumerate() {
                self.path.push(PathStep::Index(index));
                let one = self.complete_value(item, fields, held, arguments);
                self.path.pop();
                completed.push(one?);
            }
            return Ok(Json::List(completed));
        }
        if schema.type_definition(ty.named()).is_leaf() {
            return self.coerce_result(ty.named(), held, arguments);
        }
        // `ResolveAbstractType`: an object knows its type.
        let Held::Object(at) = held else { panic!("the data has {held:?} where an object belongs") };
        let object = self.world.nodes[*at].ty;
        // `CollectSubfields`.
        let mut collected = Collected::default();
        for field in fields {
            if let Some(set) = field.selection_set() {
                collected.append(self.collect_fields(object, set, &mut HashSet::new()));
            }
        }
        self.execute_collected_fields(collected, object, *at)
    }

    /// `CoerceResult`.
    fn coerce_result(&mut self, ty: TypeId, held: &Held, arguments: &str) -> Result<Json, Propagated> {
        let named = self.schema.type_definition(ty);
        if named.kind() == TypeKind::Enum {
            // "Return a value which is a legal value of the enum": the name of one.
            let message = match held {
                Held::Text(name) if named.values().iter().any(|value| value.name() == name) => return Ok(Json::String(name.clone())),
                Held::Text(name) => Message::Is(format!("the resolver returned `{name}`, and `{}` has no such value", named.name())),
                _ => Message::Any,
            };
            self.raise(ErrorKind::Mistake, message);
            return Err(Propagated);
        }
        Ok(match held {
            Held::Int(number) if ty == TypeId::ID => Json::String(number.to_string()),
            Held::Int(number) if ty == TypeId::INT && i32::try_from(*number).is_err() => {
                self.raise(ErrorKind::Unrepresentable, Message::Any);
                return Err(Propagated);
            }
            Held::Int(number) => Json::Number(*number as f64),
            Held::Float(number) if !number.is_finite() => {
                self.raise(ErrorKind::Unrepresentable, Message::Any);
                return Err(Propagated);
            }
            Held::Float(number) => Json::Number(*number),
            Held::Boolean(value) => Json::Boolean(*value),
            Held::Text(text) => Json::String(text.clone()),
            Held::Json(text) => Json::read(text),
            Held::Echo => Json::String(arguments.to_owned()),
            other => panic!("the data has {other:?} where a leaf belongs"),
        })
    }
}
