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
//! | a name of the enum, at a field of an enum | the name `n` places further among those of the enum, and around |
//! | a boolean | the other one if `n` is odd |
//! | a failure | the message, `#` and `n` |
//! | anything at a field of objects | a failure if `n` leaves 3 when it is divided by 4 |
//!
//! It does the same to the items of a list. Nulls, text and mistakes are what they are. Whether a
//! needed field failed is told by what it yields under its own argument, and the message for it is
//! the engine's, which no argument changes.
//!
//! The arguments of a field are made for each request, and that may fail: a recipe may refuse the
//! variables that are even, or those that are odd. Then the field fails with what the recipe says, and
//! the same for every object of the request, whatever the object holds. No kernel is called for it and
//! nothing is charged. An effect answers its own field and those it provides in one call, so all of them
//! fail in the same way if the recipe of one does: that of its own field, or else the first of those of
//! the provided fields that the request wants. That comes before needs: such an effect fails with this
//! also where a field that it needs failed. To an effect that needs one of these fields it is a field that failed like any other.
//!
//! Arguments are made the first time that their field is resolved in a scope, just before its kernel
//! would be called. They are made once, and not for a field that does not run or that no object asks for.
//! Those of a provided field are made with those of the effect that provides it, if the request wants
//! the field and no recipe before it failed. If the request does not want it, they are made when the
//! effect asks for them, and to ask where they cannot be made is a mistake that panics.
//!
//! Rules. A rule is a question about the request or about an object, and its answer is yes, or no and why.
//! Several are asked in order until one says no. That is an error of kind `Denied`, whatever the rule says of
//! its kind.
//!
//! * Of the rules before a field, those about the request are asked first, once in a scope, and then the
//!   field's arguments are made. A no is one more reason why there are none: what is said above of a recipe
//!   that fails holds for it, for the effect, for the fields that one provides, and for who needs them.
//! * Those about the object that the field is of are asked after that, about each object by itself, and about
//!   all objects of a frame before the kernel is called. Where one says no the field fails, whatever the object
//!   holds and whatever became of what the field needs, and so do the fields that its effect provides. No
//!   kernel is called with that object, and nothing is charged for it. Where no object is left, no kernel is
//!   called at all. A provided field has no such rules of its own.
//! * The rules before a position are asked about every object that arrives there. One that is told no is not
//!   there: the error is in its place, which is null or violated as by any other failure. Nothing of it or
//!   below it is resolved, and it takes no room of the budget. If the object was all that the field held, an
//!   effect that needs the field reads that it failed.
//! * An object that the field was not planned for is a mistake, and no rule is asked about it.
//! * An object that is told no cannot be filed. A kernel that was to hand over its row hands over the object
//!   itself then, and is told for it what it would be told for any other.
//! * Where the root is told no, `data` is null, the error has no path, and nothing runs.
//!
//! Shared rows: an object is written at every path that leads to it, and the errors below it are
//! recorded at each of them. An object that no result refers to is not written.
//!
//! Loads. What a loader finds is one object, or a list of them. Nothing found is a null, and where a list is
//! declared a list without items. Under one key of a loader that is shared there is one result for all
//! fields that are alike: declared as the same type, but for whether the whole may be null, with objects
//! that go to the same positions. Its objects are rows once, are taken once from the budget, and the work
//! below them is done once, however many objects and fields have the result. Fields that are not alike have
//! the same found for them again, with rows of their own.
//!
//! Fields of abstract types: an object is written at the position for its object type. One of a
//! type that the field was not planned for is an error at the object's place, which names the type
//! and the field. So is an object where one is declared and the field has no position at all, and a row that was
//! filed for another field and is at a position that this field has not. So is one that does not say its type where the field has several positions.
//!
//! Leaves. What a kernel writes is held to the declared type:
//!
//! | Written | Taken for |
//! |---|---|
//! | a string | `String`, `ID`, custom scalar, and an enum that has a value of that name |
//! | an integer | `Int` in its 32-bit range, `Float`, `ID` as a string, custom scalar |
//! | a float | `Float`, custom scalar; finite |
//! | a boolean | `Boolean`, custom scalar |
//!
//! Anything else is an error that names the value's kind and the type declared there, as is a leaf
//! where a list or an object is declared.
//!
//! Enums. A string where an enum is declared is the name of one of its values, letter for letter. One
//! that is not is an error that quotes the string, its first 40 characters and `...` if it has more, and
//! names the enum. A message that names a declared type calls an enum by its name. What an enum of the
//! plan has says nothing about another one, whatever they are called. JSON text is not held to the names.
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
//! * Where a plan has rules about the objects that a field holds, or about anything of them or below them,
//!   also if it is never asked for, they come as objects. Any text but `null` is an error there, whether it is
//!   JSON or not.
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
//! | `Denied` | whatever a rule says no with |
//! | `Null` | a null where none may be |
//! | `Unrepresentable` | an integer out of the range of an `Int`, a float that is not finite |
//! | `Cut` | a field that the request did not get to, and a response that is too long |
//! | `Mistake` | everything else: another kind or shape than declared, a string that an enum has not, no value, two values, text that is not JSON, an object of no possible type or of none it says, a field that was not reported, a wrong number of results |
//!
//! A kernel may say of a failure that it is of any kind, wherever it gives it: for a field, an item,
//! a leaf, a key, or with text. A kernel that delivers a field of objects as text says of each error
//! inside what it would have been.
//!
//! Kept values. An error keeps the value it came from if the kernel or the rule that failed gave it one, and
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
//!
//! # Limits
//!
//! A request may have a budget of points, of objects, of bytes and of errors, and may be stopped. What it had
//! resolved by the time it was cut short is known to the rig, which sees every result handed over;
//! [`Progress`] is what it says. From that the response follows:
//!
//! * A *stored* field is one that an effect resolves, or a pure one with a stored field somewhere
//!   below it. One of an object that the response gets to, for which the request had no result when
//!   it was cut short, is an error of kind `Cut` that names the field and the reason, and is then
//!   null or a violation like any other error. A field that its effect did not report is such a
//!   field too. All other fields are what they are without limits.
//! * Work that costs more points than are left does not start, see below. The request is *closed* then: no
//!   effect starts from there on, and no batch, whatever it costs. What has started goes on to its end.
//! * What makes the request *over* is the first of these. An object more than the budget allows: the field
//!   that it was handed over for has no result, and none has a field that is given an object or a
//!   list after that. A stop, which counts from the next time the request looks, and it looks between any two
//!   units of its work. More bytes encoded for stored values than the response may have. And a batcher that
//!   holds on to what the points were not there for.
//! * After that no object is taken, whatever room is left: one that is filed gets no row. No rule is asked
//!   about such an object, nor before a stored field. No kernel is called for a stored field, no future is
//!   polled, and what was in flight is dropped. A future that is given to `once` then is dropped unpolled, and
//!   its callback does not run. What is computed while the response is written is asked about as ever.
//! * Bytes. The response is refused, and `data` is null, if what is written is longer than the
//!   budget where an object starts, after a root field of a serial operation, or at the end; or if
//!   more than that was encoded for stored values. Where an object starts counts what a violation
//!   would have taken back later. The error stands at that object or that root field, and at the
//!   root if it is found at the end or for stored values, but for a serial operation at the root
//!   field whose values were too many. Errors recorded before stay, unless the response was not
//!   begun.
//! * Errors. The first errors are listed, as many as the budget says, in document order. The others
//!   are counted. Nothing else changes.
//! * `cut` says why the response lacks something. It is `Bytes` if and only if the response was
//!   refused. Otherwise it is `Stop`, `Points` or `Objects`, if and only if there
//!   is an error of kind `Cut`, listed or not. Otherwise it is `None`, and the response is the one
//!   without limits, but for the errors that are not listed. Of a request that was closed and then over it
//!   is what made it over, and so is the reason that every missing field names. But a stop that took
//!   nothing away leaves the points as the reason: one that found nothing in flight, and no object that is in
//!   no frame yet.
//! * A serial operation has one budget of points and one of objects. After a cut no root field runs, a pure one
//!   neither, and each is an error of kind `Cut`. Nor does one after a root field that made the
//!   response too long, or whose violation reached the root. A stop between two of them, or while
//!   one is written, is seen before the next.
//!
//! * A request that is over is ready in the poll in which that happened, whatever is in flight. One that is
//!   closed is ready when nothing is in flight any more.
//!
//! Closed requests. What is in flight is not dropped, and what it brings is taken like anything else: its
//! objects, within the budget, are rows of frames, and the pure fields that are stored are computed for
//! them. The effects of these frames do not start, and neither do those that waited for a field they need.
//! Each of these is a field that the request did not get to, and so is one of an effect whose arguments
//! cannot be made.
//!
//! * When nothing can run, each batcher that holds something is told that it will not start, in the place of
//!   being released: once, and again if it is asked for something again. One that holds nothing is told
//!   nothing. What becomes of the rows is the batcher's to say. It may leave them, and then their fields are
//!   ones that the request did not get to. It may fail them, with an error of kind `Cut`, or answer them.
//! * If it still holds some of them, the request is over, with the points as the reason.
//! * A loader lets go of its keys. A field that is a load as data is one that the request did not get to. A
//!   resolver that awaits the answer is told so, with a failure of kind `Cut`, and so is one that asks for a
//!   key after that. It goes on: it may fail with what it was told, which is then the error of its field, or
//!   do without and have its result like any other. A key that was sent before the request was closed has its
//!   answer.
//! * So nothing hangs, and a request that is closed and not over ends with nothing in flight.
//!
//! Points. Work is charged for before it starts, and nothing else is:
//!
//! * the effect of a field on a frame: what the plan says that the field costs, for every parent in the
//!   frame that no rule said no to, also for those that fail for a field that is needed. A pure field costs
//!   nothing, nor does a provided one, nor one whose arguments could not be made;
//! * the call of a loader: what a key costs, for every key of the call, each once if the loader is shared;
//! * what a kernel, a task or a batcher charges by itself.
//!
//! What was spent is the sum of the charges, with a budget of points or without. The rig makes the same
//! charges in the same order, from the starts that it sees, and `spent` is that sum in every response.
//! With a budget:
//!
//! * A charge that the points left do not cover is refused. Nothing is charged for it, the work does not
//!   start, and the request is closed. So is every charge after that, or after the request was over,
//!   however little is asked for.
//! * No request spends more than its budget, nor more than it spends without limits. One whose budget
//!   covers that is not cut short for points.
//! * The effects that need nothing start in the order of their fields when their frame is opened, and a
//!   stop is not looked at in between. The refused one is the first of them that did not start, on any
//!   frame, and the points did not cover it. The others start when nothing else can run, as do the calls
//!   of loaders.
//! * Nobody is told of an effect that was refused its points. The rig finds it out when the engine has gone
//!   past it: when something else starts that waited, when the request returns to its executor, or when it
//!   ends. Where it does not know which rows a frame has, it does not know either whether an effect
//!   has what it needs. Then it takes the engine's word, if there is an effect that may have been refused:
//!   when a charge is refused that the points cover, or when a batcher is told that it will not start.
//! * If the request was stopped as well, or had stored too much, before it got to such work, it is not
//!   known which came first. Either may be the reason then, and the response is held to the one or the
//!   other, whole.
//!
//! Beyond that, all of this is exact, with one exception. An object may be several rows, of which some have a
//! result for a field and some have none, and the rig does not know which row is where. Such a field
//! is taken from the response: it has a result unless there is a `Cut` error at its path.
//! Everything else in the response is held to that.
//!
//! Where events happen on other threads, and a stop may come at any time, all of this holds as well, but for
//! one thing. Nobody knows when a stop was seen, or whether it was: of a request that was closed it is the
//! reason if it took something away, and of another one it may be or not.

use std::borrow::Cow;
use std::collections::HashMap;

use manifold_engine::{Cut, ErrorKind, PathStep};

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
    pub cut: Option<Cut>,
    pub unlisted: usize,
    /// How long the text of the data is.
    pub size: usize,
    /// The root fields of a serial operation that the response got to. No other is run.
    pub reached: Vec<usize>,
}

impl Expected {
    /// The same, if at most `count` errors are listed.
    pub fn listing(mut self, count: usize) -> Expected {
        self.unlisted += self.errors.len().saturating_sub(count);
        self.errors.truncate(count);
        self
    }
}

/// What became of a field of an object in a request that has limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fate {
    /// It has the result that it has without limits.
    Resolved,
    /// The request was cut short before it had one, or before it was run.
    Lacking,
    /// It failed with this, because something that it waited for was not started.
    Failed(String),
}

/// What is known of a request that has limits. `root` is a root field of a serial operation, and
/// `None` for any other.
pub trait Progress {
    /// Why the request was cut short, if it was.
    fn reason(&self) -> Option<Cut>;

    /// What became of `field` of `node`, which is at `path`.
    fn fate(&self, root: Option<usize>, node: &Node, field: usize, path: &[PathStep]) -> Fate;

    /// Whether more was encoded for stored values than the response may have.
    fn too_long(&self, root: Option<usize>) -> bool;

    /// The length of the text that `field` of `node` is delivered as, objects and all, if it is.
    fn text(&self, node: &Node, field: usize) -> Option<usize>;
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
    Walk { overrides: Some(overrides), ..Walk::new(model) }.response()
}

/// Like [`execute`], for a request that got as far as `progress` says and whose response has at most
/// `bytes` bytes.
pub fn execute_within(model: &Model, progress: &dyn Progress, serial: bool, bytes: usize) -> Expected {
    let mut walk = Walk { progress: Some(progress), serial, bytes, ..Walk::new(model) };
    if !serial && progress.too_long(None) {
        // The response was not begun.
        let _ = walk.overflow();
        return Expected { data: Value::Null, errors: walk.errors, cut: Some(Cut::Bytes), unlisted: 0, size: 4, reached: Vec::new() };
    }
    walk.response()
}

/// How many bytes are stored for `field` of `node`. `text` is the length of the text that its kernel
/// delivers it as, if it does.
pub fn stored_size(model: &Model, node: &Node, field: usize, text: Option<usize>) -> usize {
    let declared = &model.positions[node.position].fields[field];
    let mut walk = Walk::new(model);
    if text.is_some() || declared.children.is_empty() {
        // A null and a violation are stored as such.
        return match walk.field(node, field) {
            Ok(Value::Null) | Err(Violation) => 0,
            Ok(_) => text.unwrap_or(walk.size),
        };
    }
    /// The text among the items of lists. Objects are rows, and everything else has no text.
    fn held<'m>(walk: &mut Walk<'m>, at: &At<'m>, level: usize, outcome: &Outcome) -> usize {
        match outcome {
            Outcome::List(items) if level < at.ty.depth() => items.iter().map(|item| held(walk, at, level + 1, item)).sum(),
            Outcome::Text(_) => {
                walk.size = 0;
                match walk.value(at, level, outcome, level > 0) {
                    Ok(Value::Null) | Err(Violation) => 0,
                    Ok(_) => walk.size,
                }
            }
            _ => 0,
        }
    }
    let at = At::new(model, node, field);
    held(&mut walk, &at, 0, &outcome(model, node, field))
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
    let arrives = |child: &Node| declared.children.contains(&child.position) && model.barred(child).is_none();
    let objects = match &*outcome {
        Outcome::Object(index) => !lists && arrives(&node.children[field][*index].node),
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
/// cannot be started for its arguments, is kept from the object by a rule or needs a field that failed.
fn outcome<'m>(model: &'m Model, node: &'m Node, field: usize) -> Cow<'m, Outcome> {
    if let Some(failing) = model.unmade(node.position, field).or_else(|| model.denied(node, field)) {
        return Cow::Owned(Outcome::Error(failing));
    }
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

/// What a recipe that refuses variables that leave `refuses`, if it refuses any, fails with for the
/// variable `argument`, if it does.
pub fn no_arguments(refuses: Option<i64>, argument: i64) -> Option<Failing> {
    // Numbers that neither the model nor `under` gives.
    let number = usize::MAX - 64 - argument.rem_euclid(64) as usize;
    (refuses? == argument.rem_euclid(2)).then(|| Failing { message: format!("no arguments from {argument}"), ..Failing::numbered(number) })
}

/// What a field of `kind` that holds `held` yields under its argument, if it has one.
pub fn under(argument: Option<i64>, kind: Kind, held: &Outcome) -> Cow<'_, Outcome> {
    let Some(argument) = argument else { return Cow::Borrowed(held) };
    if kind == Kind::Object && refuses(argument) {
        // Failures that the model holds are numbered from 0.
        let number = usize::MAX - argument.rem_euclid(64) as usize;
        return Cow::Owned(Outcome::Error(Failing { message: format!("no objects under {argument}"), ..Failing::numbered(number) }));
    }
    Cow::Owned(changed(argument, kind, held))
}

fn changed(argument: i64, kind: Kind, held: &Outcome) -> Outcome {
    if let (Kind::Enum(one), Outcome::Str(value)) = (kind, held)
        && let Some(place) = one.of.values.iter().position(|name| name == value)
    {
        let count = one.of.values.len() as i64;
        return Outcome::Str(one.of.values[(place as i64 + argument.rem_euclid(count)).rem_euclid(count) as usize].to_owned());
    }
    match held {
        Outcome::Int(value) => Outcome::Int(value.wrapping_add(argument)),
        Outcome::Float(value) => Outcome::Float(if value.is_finite() { value + argument as f64 } else { *value }),
        Outcome::Str(value) => Outcome::Str(format!("{value}#{argument}")),
        Outcome::Bool(value) => Outcome::Bool(*value != (argument.rem_euclid(2) == 1)),
        Outcome::Error(failing) => Outcome::Error(Failing { message: format!("{}#{argument}", failing.message), ..failing.clone() }),
        Outcome::List(items) => Outcome::List(items.iter().map(|item| changed(argument, kind, item)).collect()),
        held => held.clone(),
    }
}

/// Whether an effect that needs `field` of `node` finds that it failed.
fn fails(model: &Model, node: &Node, field: usize) -> bool {
    need(model, node, field, false) == Need::Failed
}

/// What is said of a second value.
const SECOND: &str = "the resolver wrote more than one value";

/// What is said of text where rules are to be asked.
pub const UNASKED: &str = "the resolver delivered text, and there are rules about what is in it that would not be asked";

/// What is said of an object of type `object` at the field `key`, which was not planned for it.
fn unplanned(object: usize, key: &str) -> String {
    format!("an object of type {object} is not a possible type of field `{key}`")
}

/// What an error says of the reason.
pub fn reads(cut: Cut) -> &'static str {
    match cut {
        Cut::Stop => "the request was stopped",
        Cut::Points => "the request had not enough points left",
        Cut::Objects => "the request had gathered as many objects as its budget allows",
        Cut::Bytes => unreachable!("a response that is too long does not say of a field that it is missing"),
    }
}

/// The length of a string as the engine writes it.
fn string_size(text: &str) -> usize {
    let size = |byte: u8| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' => 2,
        ..0x20 => 6,
        _ => 1,
    };
    2 + text.bytes().map(size).sum::<usize>()
}

/// A declared type from one level on, as messages name it.
pub fn type_name(ty: &Type, level: usize) -> String {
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
        Kind::Enum(one) => one.of.name,
        Kind::Object | Kind::Whole => "Object",
    };
    format!("{named}{}", mark(level))
}

struct Walk<'m> {
    model: &'m Model,
    overrides: Option<&'m HashMap<(usize, usize), String>>,
    path: Vec<PathStep>,
    errors: Vec<Failed>,
    /// What is known of the request, where it matters: not below a field that is delivered as text.
    progress: Option<&'m dyn Progress>,
    serial: bool,
    /// The root field of a serial operation that this is in.
    root: Option<usize>,
    reached: Vec<usize>,
    /// How long the response may be, and how long it is so far.
    bytes: usize,
    size: usize,
    /// Whether it was longer. Then no level makes a null of a violation.
    over: bool,
    /// Whether something is missing because the request was cut short.
    short: bool,
}

/// What is the same at every level of a field: its declaration, and the objects that its
/// outcomes name by number.
struct At<'m> {
    key: &'m str,
    ty: &'m Type,
    positions: &'m [usize],
    objects: &'m [Obj],
    /// Whether rules are asked about the objects or about what is below them.
    guarded: bool,
    node: &'m Node,
}

impl<'m> At<'m> {
    fn new(model: &'m Model, node: &'m Node, field: usize) -> Self {
        let declared = &model.positions[node.position].fields[field];
        At { key: &declared.key, ty: &declared.ty, positions: &declared.children, objects: &node.children[field], guarded: model.is_guarded(node.position, field), node }
    }

    /// The first object of another field of the same object, if a rule says no to it.
    fn stray(&self, model: &Model, field: usize) -> Option<&'m Node> {
        let first = &*self.node.children.get(field)?.first()?.node;
        model.barred(first).map(|_| first)
    }
}

impl<'m> Walk<'m> {
    fn new(model: &'m Model) -> Self {
        Walk {
            model,
            overrides: None,
            path: Vec::new(),
            errors: Vec::new(),
            progress: None,
            serial: false,
            root: None,
            reached: Vec::new(),
            bytes: usize::MAX,
            size: 0,
            over: false,
            short: false,
        }
    }

    fn response(mut self) -> Expected {
        let data = self.arrives(&self.model.data.node);
        if data.is_err() {
            // The text `null`, which has a length like any other.
            self.size = 4;
        }
        if !self.over && self.size > self.bytes {
            // Found at the end, by nobody but the root.
            let _ = self.overflow();
        }
        let refused = self.over;
        let data = data.ok().filter(|_| !refused);
        let cut = if refused { Some(Cut::Bytes) } else { self.progress.and_then(|progress| progress.reason()).filter(|_| self.short) };
        Expected { size: if data.is_some() { self.size } else { 4 }, data: data.unwrap_or(Value::Null), errors: self.errors, cut, unlisted: 0, reached: self.reached }
    }

    /// The response is too long.
    fn overflow(&mut self) -> Result<Value, Violation> {
        self.over = true;
        self.record(format!("the response is larger than its budget of {} bytes", self.bytes), ErrorKind::Cut, None);
        Err(Violation)
    }

    /// What becomes at a level of a value that began at `start`.
    fn level(&mut self, start: usize, nullable: bool, produced: Result<Value, Violation>) -> Result<Value, Violation> {
        match produced {
            Err(Violation) if nullable && !self.over => {
                self.size = start + 4;
                Ok(Value::Null)
            }
            Err(Violation) => {
                self.size = start;
                Err(Violation)
            }
            produced => produced,
        }
    }

    /// A leaf that is written.
    fn written(&mut self, value: Value) -> Result<Value, Violation> {
        self.size += match &value {
            Value::Str(text) => string_size(text),
            Value::Float(value) => value.to_string().len(),
            value => value.to_json(0).len(),
        };
        Ok(value)
    }

    /// An object where it is at a position: itself, or what a rule says instead.
    fn arrives(&mut self, node: &'m Node) -> Result<Value, Violation> {
        match self.model.barred(node) {
            Some(failing) => self.failed(&failing),
            None => self.object(node),
        }
    }

    fn object(&mut self, node: &'m Node) -> Result<Value, Violation> {
        if self.size > self.bytes {
            return self.overflow();
        }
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
            let is_root = self.serial && self.path.is_empty();
            if is_root {
                self.root = Some(entry.field);
                self.reached.push(entry.field);
            }
            self.path.push(PathStep::Key(key.clone()));
            // A comma or the brace, the key and a colon.
            self.size += 1 + string_size(key) + 1;
            let mut value = self.field(node, entry.field);
            if is_root && value.is_ok() && self.size > self.bytes {
                value = self.overflow();
            }
            self.path.pop();
            members.push((key.clone(), value?));
        }
        self.size += if members.is_empty() { 2 } else { 1 };
        Ok(Value::Object(members))
    }

    fn field(&mut self, node: &'m Node, field: usize) -> Result<Value, Violation> {
        let declared = &self.model.positions[node.position].fields[field];
        let at = At::new(self.model, node, field);
        let progress = self.progress;
        let start = self.size;
        if let Some(progress) = progress {
            if self.serial && self.path.len() == 1 && progress.too_long(self.root) {
                return self.overflow();
            }
            let missing = progress.reason().and_then(|cut| match progress.fate(self.root, node, field, &self.path) {
                Fate::Resolved => None,
                Fate::Lacking => Some(format!("field `{}` was not resolved: {}", declared.key, reads(cut))),
                Fate::Failed(message) => Some(message),
            });
            if let Some(message) = missing {
                self.short = true;
                self.record(message, ErrorKind::Cut, None);
                return self.level(start, !declared.ty.non_null[0], Err(Violation));
            }
        }
        if let Some(text) = progress.and_then(|progress| progress.text(node, field)) {
            // One text, in which nothing is looked at.
            let bytes = std::mem::replace(&mut self.bytes, usize::MAX);
            self.progress = None;
            let value = self.whole(node, field, &at);
            (self.progress, self.bytes) = (progress, bytes);
            if value.as_ref().is_ok_and(|value| *value != Value::Null) {
                self.size = start + text;
            }
            return value;
        }
        self.whole(node, field, &at)
    }

    fn whole(&mut self, node: &'m Node, field: usize, at: &At<'m>) -> Result<Value, Violation> {
        let outcome = match self.overrides.and_then(|overrides| overrides.get(&(node.id, field))) {
            Some(message) => Cow::Owned(engines(ErrorKind::Mistake, message.clone())),
            None => outcome(self.model, node, field),
        };
        self.value(at, 0, &outcome, false)
    }

    /// The value at one level of a declared type.
    fn value(&mut self, at: &At<'m>, level: usize, outcome: &Outcome, is_item: bool) -> Result<Value, Violation> {
        let (nullable, start) = (!at.ty.non_null[level], self.size);
        let instead = |what: &str| format!("the resolver returned {what} where the field is declared as `{}`", type_name(at.ty, level));
        let takes = level == at.ty.depth() && at.ty.kind.takes(outcome);
        let produced = match outcome {
            Outcome::Null if nullable => return self.written(Value::Null),
            Outcome::Null => self.value_is_null(is_item),
            Outcome::Error(failing) => self.failed(failing),
            Outcome::List(items) if level < at.ty.depth() => self.list(at, level + 1, items),
            Outcome::List(_) => self.mistaken(instead("a list")),
            Outcome::Object(_) if level < at.ty.depth() => self.mistaken(instead("an object")),
            Outcome::Object(index) => {
                let node = &at.objects[*index].node;
                if at.positions.contains(&node.position) { self.arrives(node) } else { self.mistaken(unplanned(node.position, at.key)) }
            }
            Outcome::Str(_) if !takes => self.mistaken(instead("a string")),
            Outcome::Int(_) if !takes => self.mistaken(instead("an integer")),
            Outcome::Float(_) if !takes => self.mistaken(instead("a float")),
            Outcome::Bool(_) if !takes => self.mistaken(instead("a boolean")),
            Outcome::Int(value) => match (at.ty.kind, i32::try_from(*value)) {
                (Kind::Int, Err(_)) => self.unrepresentable(format!("Int cannot represent the value {value}")),
                (Kind::Id, _) => self.written(Value::Str(value.to_string())),
                _ => self.written(Value::Int(*value)),
            },
            Outcome::Float(value) if value.is_finite() => self.written(Value::Float(*value)),
            Outcome::Float(value) => self.unrepresentable(format!("Float cannot represent the value {value}")),
            Outcome::Str(value) => match at.ty.kind {
                Kind::Enum(one) if !one.of.values.iter().any(|name| name == value) => {
                    let start: String = value.chars().take(40).collect();
                    let more = if value.chars().count() > 40 { "..." } else { "" };
                    self.mistaken(format!("the resolver returned `{start}{more}`, and `{}` has no such value", one.of.name))
                }
                _ => self.written(Value::Str(value.clone())),
            },
            Outcome::Bool(value) => self.written(Value::Bool(*value)),
            Outcome::Text(text) => {
                let value = self.text(text, nullable, is_item, at.guarded);
                let length = match &value {
                    Ok(Value::Null) => 4,
                    Ok(_) => text.json.trim_matches([' ', '\t', '\n', '\r']).len(),
                    Err(Violation) => 0,
                };
                self.size = start + length;
                return value;
            }
            // The first of the two is text. Where it leaves a null, the kernel goes on to the other one.
            Outcome::Mistake(Mistake::Two) if at.guarded => {
                let refused = self.mistaken(UNASKED.to_owned());
                if nullable { self.mistaken(SECOND.to_owned()) } else { refused }
            }
            Outcome::Mistake(mistake) => self.mistaken(match mistake {
                Mistake::List | Mistake::Objects => instead("a list"),
                Mistake::Object if at.ty.kind == Kind::Whole && level == at.ty.depth() => {
                    format!("an object was returned for field `{}`, which was planned for none: it has no position for one", at.key)
                }
                Mistake::Object => instead("an object"),
                // One that was not filed is handed over as it is.
                Mistake::Elsewhere(field) if let Some(stray) = at.stray(self.model, *field) => unplanned(stray.position, at.key),
                Mistake::Elsewhere(_) => format!("a row was returned for field `{}` that was filed for another field: it is at a position that this field has not", at.key),
                Mistake::Unnamed => format!("the resolver did not say which type of object it returned for field `{}`", at.key),
                Mistake::Nothing => "the resolver wrote no value".to_owned(),
                Mistake::Two => SECOND.to_owned(),
                Mistake::Unreported => format!("field `{}` was not resolved", at.key),
            }),
        };
        self.level(start, nullable, produced)
    }

    /// `guarded` says that rules are to be asked about what the text stands for.
    fn text(&mut self, text: &Text, nullable: bool, is_item: bool, guarded: bool) -> Result<Value, Violation> {
        let json = text.json.trim_matches([' ', '\t', '\n', '\r']);
        let null = |null: Result<Value, Violation>| if nullable { Ok(Value::Null) } else { null };
        let value = match json::parse(json.as_bytes()) {
            _ if guarded && json != "null" => null(self.mistaken(UNASKED.to_owned())),
            _ if text.via != Via::Json && json.is_empty() => null(self.mistaken("the resolver wrote no value".to_owned())),
            Ok(Value::Null) if nullable || !text.errors.is_empty() => null(Err(Violation)),
            Ok(Value::Null) => self.value_is_null(is_item),
            Ok(value) if text.via != Via::Json || value.depth() <= manifold_engine::json::MAX_DEPTH => Ok(value),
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
        self.size += 1;
        for (index, item) in items.iter().enumerate() {
            self.size += usize::from(index > 0);
            self.path.push(PathStep::Index(index));
            let value = self.value(at, level, item, true);
            self.path.pop();
            values.push(value?);
        }
        self.size += 1;
        Ok(Value::List(values))
    }

    fn failed(&mut self, failing: &Failing) -> Result<Value, Violation> {
        self.record(failing.message.clone(), self.model.kind(failing), self.model.keeps(failing));
        Err(Violation)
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
