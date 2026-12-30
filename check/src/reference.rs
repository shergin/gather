//! The naive executor: a recursive function from a model to a value tree and its errors.
//!
//! It is written from the rules of the response and shares nothing with the engine but the type
//! of a path step. It is meant to be read, not to be fast.
//!
//! * An object is its included entries in order. An entry is included if its condition holds and
//!   no earlier entry of the same field was included.
//! * A null at a nullable level is `null`. At a non-null level it is an error and a violation.
//! * An error is recorded where it happened. The value is then `null` at a nullable level, and at
//!   a non-null level there is a violation, without a second error.
//! * A violation makes the nearest nullable level around it `null`. What is left of the objects
//!   and lists it passes through is not produced. Errors recorded before it stay.
//!
//! Needs and provided fields:
//!
//! * A field that an effect needs reads as *failed* if it has an error of its own or a violation
//!   that reached it, as *null* if it is null without one, and otherwise as a value or as an
//!   object. A null at a non-null field is a violation. An object or a list of objects reads as an
//!   object whatever becomes of the fields and items below it.
//! * A field that its effect did not report for a row reads as failed for that row. A field that is
//!   reported late is not one that is not reported.
//! * An object where a list or a leaf is declared is an error at once, and reads as failed. So does
//!   a list where none is declared. Below a list of the declared shape it is an item that failed.
//! * A list of leaves reads as a value, whether its kernel wrote it as one leaf or gave its items one
//!   by one.
//! * A row for which a needed field failed is failed at the effect's own field and at every field it
//!   provides, whatever the kernel would have yielded, with the engine's message for it: at each
//!   field's place, naming that field and the first needed one that failed. Needs belong to the
//!   effect, in the order they were declared.
//! * Which other fields run or are provided changes nothing in the response.
//!
//! Arguments. A field may have an argument, which is a number: one that the plan holds, or one of
//! the request's variables. It is the same for every object of the request, and changes what the
//! field yields:
//!
//! | Held | Yielded under the argument `n` |
//! |---|---|
//! | an integer, a finite float | the sum of the two; that of integers wraps around |
//! | a string | the string, `#` and `n` |
//! | a boolean | the other one if `n` is odd |
//! | a failure | the message, `#` and `n` |
//! | anything at a field of objects | a failure if `n` leaves 3 when it is divided by 4 |
//!
//! It does the same to the items of a list. Nulls, text and mistakes are what they are. Whether a
//! needed field failed is told by what it yields under its own argument, and the message for it is
//! the engine's, which no argument changes.
//!
//! Shared rows: an object is written at every path that leads to it, and the errors below it are
//! recorded at each of them. An object that no result refers to is not written.
//!
//! Fields of abstract types: an object is written at the position for its object type. One of a
//! type that the field was not planned for is an error at the object's place, which names the type
//! and the field. So is one that does not say its type where the field has several positions.
//!
//! Leaves. What a kernel writes is held to the declared type:
//!
//! | Written | Taken for |
//! |---|---|
//! | a string | `String`, `ID`, custom scalar |
//! | an integer | `Int` in its 32-bit range, `Float`, `ID` as a string, custom scalar |
//! | a float | `Float`, custom scalar; finite |
//! | a boolean | `Boolean`, custom scalar |
//!
//! Anything else is an error that names the value's kind and the type declared there, as is a leaf
//! where a list or an object is declared.
//!
//! Lists. An item is what a field may be: an object, a null, a failure, a leaf, text, or a list if the
//! type has one there. Which way an item is handed over changes nothing, and an item that a kernel
//! asks for and does not give is no item. A list where none is declared is an error in its place, and
//! its items are not looked at.
//!
//! Text:
//!
//! * JSON text stands for the value it is, whatever type is declared: it only has to respect
//!   whether the value may be null. White space around it is not part of it, and the text `null`
//!   is a null.
//! * Text that is checked has to be one JSON value, nested no deeper than `MAX_DEPTH`; anything
//!   else is an error. Text that is not checked and is blank is an error too: it is no value.
//! * Text that comes with errors of its own has them recorded in the order they were given, their
//!   paths going on from the value's. A null among such text is a failure that has its reason: at
//!   a non-null place it is a violation without another error. Text that is not JSON is an error
//!   before those that came with it.
//!
//! Mistakes of a kernel are errors at the value's place, and the message names the type declared
//! there: for an item of a list, the type of the item. A pure kernel that yields nothing is told
//! that it wrote no value, wherever its result was to go. Only a field that an effect did not
//! report is an error that names the field.
//!
//! Kinds. An error says what kind of thing it is:
//!
//! | Kind | Errors |
//! |---|---|
//! | `Failed` | a failure that a kernel gave and said nothing else of, and a field that fails because one it needs did |
//! | `Null` | a null where none may be |
//! | `Unrepresentable` | an integer out of the range of an `Int`, a float that is not finite |
//! | `Mistake` | everything else: another kind or shape than declared, no value, two values, text that is not JSON, an object of no possible type or of none it says, a field that was not reported, a wrong number of results |
//!
//! A kernel may say of a failure that it is of any kind, wherever it gives it: for a field, an item,
//! a leaf, a key, or with text. A kernel that delivers a field of objects as text says of each error
//! inside what it would have been.
//!
//! Kept values. An error keeps the value it came from if the kernel that failed gave it one, and
//! it is that very value: at every path at which the error is recorded, at every row that was given
//! the failure or asked for the key that has it, and wherever it was given. No error that is the
//! engine's keeps one.
//!
//! Wrong numbers of results. A call of a loader that returns more or fewer results than it was given
//! keys fails the field of every object that asked for one of them, and a call of a batch resolver
//! that does it fails the field of every object it was given, with an error for the mistake. What
//! was returned is not looked at.
//!
//! `execute_serial` gives the same response as `execute`.
//!
//! When work starts. None of it changes the response, and the rig holds the engine to it. Rows
//! that arrived wait to become a frame, and rows that a batcher or a loader was asked for wait to
//! be released. They start together, when nothing of the request can run: no future that was
//! woken is left to poll, and no effect has what it needs and has not started. Then:
//!
//! * The request *goes around*, which is to wake itself and to return to its executor, if all of
//!   this is so: it is patient, a wake for one of its futures was there when this poll of it began, nothing that
//!   waited has started since in this poll, it has not gone around since it last started
//!   something, a future of it is in flight, and something waits to start.
//! * Otherwise everything that waits starts at once.
//!
//! So a request that is not patient starts what waits as soon as nothing of it can run. The first
//! poll of one that is patient does not go around either, nor does a poll that nothing but the
//! request itself brought about, by going around or for a future that yielded. A future woken during
//! a poll, by another future or by an answer that is there at once, does not count for that poll or
//! for the next, also if it is woken once more in between. While a future that yielded waits for
//! the next poll, neither does a wake for another future of the same task, as those of the rows of
//! one frame are: the task runs in the next poll anyway.
//!
//! Going around costs one poll for a start at most. What arrives in the poll after it starts with
//! what waited before it. For a future that yields the request, patient or not, wakes itself and
//! returns to its executor. It polls the future in its next poll, once, whatever else woke it in
//! between, and nothing starts before that. It wakes itself for nothing else. Each root field of a
//! serial operation goes by this
//! alone: a wake for the one before it does not count.

use std::borrow::Cow;
use std::collections::HashMap;

use gather_engine::{ErrorKind, PathStep};

use crate::json::{self, Value};
use crate::model::{Failing, Kind, Mistake, Model, Node, Obj, Outcome, Text, Type, Via};

/// A request of which nothing can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quiet {
    /// It is to let company arrive before it starts what waits.
    pub patient: bool,
    /// A wake was there when this poll began, and nothing that waited has started since.
    pub woken: bool,
    /// It has gone around since it last started something.
    pub around: bool,
    /// A future is in flight.
    pub in_flight: bool,
    /// Something waits to start.
    pub waits: bool,
}

/// Whether a request that is `quiet` goes around. If not, what waits starts now.
pub fn goes_around(quiet: Quiet) -> bool {
    quiet.patient && quiet.woken && !quiet.around && quiet.in_flight && quiet.waits
}

/// An error of the response.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub message: String,
    pub path: Vec<PathStep>,
    pub kind: ErrorKind,
    /// The number of the value it keeps, if it keeps one.
    pub kept: Option<usize>,
}

/// What a response has to be.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    pub data: Value,
    pub errors: Vec<Failed>,
}

/// What an effect reads from a field it needs.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    Null,
    Failed,
    Value(Value),
    Object,
}

/// A violation on its way to the nearest nullable level. Its error is recorded.
struct Violation;

pub fn execute(model: &Model) -> Expected {
    execute_with(model, &HashMap::new())
}

/// Like [`execute`], where some fields fail for a mistake with a message of its own, by object and
/// field: what becomes of a field that was part of a call with a wrong number of results.
pub fn execute_with(model: &Model, overrides: &HashMap<(usize, usize), String>) -> Expected {
    let mut walk = Walk { overrides: Some(overrides), ..Walk::new(model) };
    let data = walk.object(&model.data.node).unwrap_or(Value::Null);
    Expected { data, errors: walk.errors }
}

/// The value of `field` of `node` with its errors, whose paths start below the field. `None` for a
/// violation.
pub fn part(model: &Model, node: &Node, field: usize) -> (Option<Value>, Vec<Failed>) {
    let mut walk = Walk::new(model);
    let value = walk.field(node, field).ok();
    (value, walk.errors)
}

/// What `field` of `node` holds for an effect that needs it. `whole` says that its kernel
/// delivered it as text: then objects are a value like any other.
pub fn need(model: &Model, node: &Node, field: usize, whole: bool) -> Need {
    let declared = &model.positions[node.position].fields[field];
    let outcome = outcome(model, node, field);
    let lists = declared.ty.depth() > 0;
    let objects = match &*outcome {
        Outcome::Object(index) => !lists && declared.children.contains(&node.children[field][*index].node.position),
        Outcome::List(_) => lists,
        _ => false,
    };
    if objects && declared.ty.kind == Kind::Object && !whole {
        return Need::Object;
    }
    match part(model, node, field) {
        (None, _) => Need::Failed,
        (Some(Value::Null), errors) if errors.is_empty() => Need::Null,
        (Some(Value::Null), _) => Need::Failed,
        (Some(value), _) => Need::Value(value),
    }
}

/// Whether nothing is reported for `field` of `node`, however long one waits.
pub fn is_unreported(model: &Model, node: &Node, field: usize) -> bool {
    *outcome(model, node, field) == Outcome::Mistake(Mistake::Unreported)
}

/// What `field` of `node` yields: what the data says under the field's argument, or an error if the effect that reports it
/// needs a field that failed.
fn outcome<'m>(model: &'m Model, node: &'m Node, field: usize) -> Cow<'m, Outcome> {
    let position = &model.positions[node.position];
    let needs = &position.fields[position.leader(field)].links.needs;
    match needs.iter().find(|needed| fails(model, node, **needed)) {
        None => under(model.argument(node.position, field), position.fields[field].ty.kind, &node.outcomes[field]),
        Some(failed) => {
            let (own, other) = (&position.fields[field].key, &position.fields[*failed].key);
            Cow::Owned(engines(ErrorKind::Failed, format!("`{own}` could not be resolved because `{other}` failed")))
        }
    }
}

/// A failure that no kernel gave.
fn engines(kind: ErrorKind, message: String) -> Outcome {
    Outcome::Error(Failing { message, number: None, kind })
}

/// Whether a field of objects fails under `argument`.
pub fn refuses(argument: i64) -> bool {
    argument.rem_euclid(4) == 3
}

/// What a field of `kind` that holds `held` yields under its argument, if it has one.
pub fn under(argument: Option<i64>, kind: Kind, held: &Outcome) -> Cow<'_, Outcome> {
    let Some(argument) = argument else { return Cow::Borrowed(held) };
    if kind == Kind::Object && refuses(argument) {
        // Failures that the model holds are numbered from 0.
        let number = usize::MAX - argument.rem_euclid(64) as usize;
        return Cow::Owned(Outcome::Error(Failing { message: format!("no objects under {argument}"), ..Failing::numbered(number) }));
    }
    Cow::Owned(changed(argument, held))
}

fn changed(argument: i64, held: &Outcome) -> Outcome {
    match held {
        Outcome::Int(value) => Outcome::Int(value.wrapping_add(argument)),
        Outcome::Float(value) => Outcome::Float(if value.is_finite() { value + argument as f64 } else { *value }),
        Outcome::Str(value) => Outcome::Str(format!("{value}#{argument}")),
        Outcome::Bool(value) => Outcome::Bool(*value != (argument.rem_euclid(2) == 1)),
        Outcome::Error(failing) => Outcome::Error(Failing { message: format!("{}#{argument}", failing.message), ..failing.clone() }),
        Outcome::List(items) => Outcome::List(items.iter().map(|item| changed(argument, item)).collect()),
        held => held.clone(),
    }
}

/// Whether an effect that needs `field` of `node` finds that it failed.
fn fails(model: &Model, node: &Node, field: usize) -> bool {
    need(model, node, field, false) == Need::Failed
}

/// A declared type from one level on, as messages name it.
fn type_name(ty: &Type, level: usize) -> String {
    let mark = |level: usize| if ty.non_null[level] { "!" } else { "" };
    if level < ty.depth() {
        return format!("[{}]{}", type_name(ty, level + 1), mark(level));
    }
    let named = match ty.kind {
        Kind::Int => "Int",
        Kind::Float => "Float",
        Kind::Str => "String",
        Kind::Bool => "Boolean",
        Kind::Id => "ID",
        Kind::Custom | Kind::Any => "Scalar",
        Kind::Object | Kind::Whole => "Object",
    };
    format!("{named}{}", mark(level))
}

struct Walk<'m> {
    model: &'m Model,
    overrides: Option<&'m HashMap<(usize, usize), String>>,
    path: Vec<PathStep>,
    errors: Vec<Failed>,
}

/// What is the same at every level of a field: its declaration, and the objects that its
/// outcomes name by number.
struct At<'m> {
    key: &'m str,
    ty: &'m Type,
    positions: &'m [usize],
    objects: &'m [Obj],
}

impl<'m> Walk<'m> {
    fn new(model: &'m Model) -> Self {
        Walk { model, overrides: None, path: Vec::new(), errors: Vec::new() }
    }

    fn object(&mut self, node: &'m Node) -> Result<Value, Violation> {
        let position = &self.model.positions[node.position];
        let mut included = Vec::new();
        let mut members = Vec::new();
        for entry in &position.entries {
            let Some(when) = entry.when else { continue };
            if !when.holds(self.model.conditions) || included.contains(&entry.field) {
                continue;
            }
            included.push(entry.field);
            let key = &position.fields[entry.field].key;
            self.path.push(PathStep::Key(key.clone()));
            let value = self.field(node, entry.field);
            self.path.pop();
            members.push((key.clone(), value?));
        }
        Ok(Value::Object(members))
    }

    fn field(&mut self, node: &'m Node, field: usize) -> Result<Value, Violation> {
        let declared = &self.model.positions[node.position].fields[field];
        let at = At { key: &declared.key, ty: &declared.ty, positions: &declared.children, objects: &node.children[field] };
        let outcome = match self.overrides.and_then(|overrides| overrides.get(&(node.id, field))) {
            Some(message) => Cow::Owned(engines(ErrorKind::Mistake, message.clone())),
            None => outcome(self.model, node, field),
        };
        self.value(&at, 0, &outcome, false)
    }

    /// The value at one level of a declared type.
    fn value(&mut self, at: &At<'m>, level: usize, outcome: &Outcome, is_item: bool) -> Result<Value, Violation> {
        let nullable = !at.ty.non_null[level];
        let instead = |what: &str| format!("the resolver returned {what} where the field is declared as `{}`", type_name(at.ty, level));
        let takes = level == at.ty.depth() && at.ty.kind.takes(outcome);
        let produced = match outcome {
            Outcome::Null if nullable => return Ok(Value::Null),
            Outcome::Null => self.value_is_null(is_item),
            Outcome::Error(failing) => {
                self.record(failing.message.clone(), self.model.kind(failing), self.model.keeps(failing));
                Err(Violation)
            }
            Outcome::List(items) if level < at.ty.depth() => self.list(at, level + 1, items),
            Outcome::List(_) => self.mistaken(instead("a list")),
            Outcome::Object(_) if level < at.ty.depth() => self.mistaken(instead("an object")),
            Outcome::Object(index) => {
                let node = &at.objects[*index].node;
                if at.positions.contains(&node.position) {
                    self.object(node)
                } else {
                    self.mistaken(format!("an object of type {} is not a possible type of field `{}`", node.position, at.key))
                }
            }
            Outcome::Str(_) if !takes => self.mistaken(instead("a string")),
            Outcome::Int(_) if !takes => self.mistaken(instead("an integer")),
            Outcome::Float(_) if !takes => self.mistaken(instead("a float")),
            Outcome::Bool(_) if !takes => self.mistaken(instead("a boolean")),
            Outcome::Int(value) => match (at.ty.kind, i32::try_from(*value)) {
                (Kind::Int, Err(_)) => self.unrepresentable(format!("Int cannot represent the value {value}")),
                (Kind::Id, _) => Ok(Value::Str(value.to_string())),
                _ => Ok(Value::Int(*value)),
            },
            Outcome::Float(value) if value.is_finite() => Ok(Value::Float(*value)),
            Outcome::Float(value) => self.unrepresentable(format!("Float cannot represent the value {value}")),
            Outcome::Str(value) => Ok(Value::Str(value.clone())),
            Outcome::Bool(value) => Ok(Value::Bool(*value)),
            Outcome::Text(text) => return self.text(text, nullable, is_item),
            Outcome::Mistake(mistake) => self.mistaken(match mistake {
                Mistake::List | Mistake::Objects => instead("a list"),
                Mistake::Object => instead("an object"),
                Mistake::Unnamed => format!("the resolver did not say which type of object it returned for field `{}`", at.key),
                Mistake::Nothing => "the resolver wrote no value".to_owned(),
                Mistake::Two => "the resolver wrote more than one value".to_owned(),
                Mistake::Unreported => format!("field `{}` was not resolved", at.key),
            }),
        };
        match produced {
            Err(Violation) if nullable => Ok(Value::Null),
            produced => produced,
        }
    }

    fn text(&mut self, text: &Text, nullable: bool, is_item: bool) -> Result<Value, Violation> {
        let json = text.json.trim_matches([' ', '\t', '\n', '\r']);
        let null = |null: Result<Value, Violation>| if nullable { Ok(Value::Null) } else { null };
        let value = match json::parse(json.as_bytes()) {
            _ if text.via != Via::Json && json.is_empty() => null(self.mistaken("the resolver wrote no value".to_owned())),
            Ok(Value::Null) if nullable || !text.errors.is_empty() => null(Err(Violation)),
            Ok(Value::Null) => self.value_is_null(is_item),
            Ok(value) if text.via != Via::Json || value.depth() <= gather_engine::json::MAX_DEPTH => Ok(value),
            _ => null(self.mistaken("the resolver delivered text that is not JSON".to_owned())),
        };
        for (failing, below) in &text.errors {
            let path = self.path.iter().chain(below).cloned().collect();
            self.errors.push(Failed { message: failing.message.clone(), path, kind: self.model.kind(failing), kept: self.model.keeps(failing) });
        }
        value
    }

    /// A null where none may be.
    fn value_is_null(&mut self, is_item: bool) -> Result<Value, Violation> {
        self.record(if is_item { "a non-null list item resolved to null" } else { "a non-null field resolved to null" }.to_owned(), ErrorKind::Null, None);
        Err(Violation)
    }

    fn list(&mut self, at: &At<'m>, level: usize, items: &[Outcome]) -> Result<Value, Violation> {
        let mut values = Vec::new();
        for (index, item) in items.iter().enumerate() {
            self.path.push(PathStep::Index(index));
            let value = self.value(at, level, item, true);
            self.path.pop();
            values.push(value?);
        }
        Ok(Value::List(values))
    }

    fn mistaken(&mut self, message: String) -> Result<Value, Violation> {
        self.record(message, ErrorKind::Mistake, None);
        Err(Violation)
    }

    fn unrepresentable(&mut self, message: String) -> Result<Value, Violation> {
        self.record(message, ErrorKind::Unrepresentable, None);
        Err(Violation)
    }

    /// Records an error at the current path.
    fn record(&mut self, message: String, kind: ErrorKind, kept: Option<usize>) {
        self.errors.push(Failed { message, path: self.path.clone(), kind, kept });
    }
}
