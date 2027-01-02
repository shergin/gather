//! The sink: where a value becomes bytes, and where the declared type is enforced.
//!
//! The sink knows the declared type of the value being written, level by level, so `null`
//! and errors are decided here and not by the value. A kernel writes a leaf by calling
//! [`Sink::str`], [`Sink::int`] and so on; whatever it calls, the result respects the
//! declared type or becomes an error with a path.

use std::any::{Any, TypeId};
use std::fmt::{self, Display};
use std::sync::Arc;

use crate::json::{is_json, trim, write_float, write_int, write_json_str};
use crate::ty::{Enumeration, Kinds, Ty};

/// A non-null violation travelling up to the nearest nullable level.
///
/// Only the sink makes one, after it has recorded the error that caused it. A kernel passes
/// on the one it was given:
///
/// ```compile_fail,E0423
/// let made_up = manifold_engine::Bubble(());
/// ```
#[derive(Debug)]
pub struct Bubble(());

impl Bubble {
    pub(crate) const fn new() -> Self {
        Bubble(())
    }
}

/// `Ok` if the value was written, `Err` if a non-null violation is travelling up.
pub type Flow = Result<(), Bubble>;

/// What kind of thing an error of a response is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// A kernel failed the value: a resolver returned an error, a load failed, a field that
    /// this one needs failed.
    Failed,
    /// A rule said no: the field, or the object that would be here, is not for this request to
    /// read. Every error that a rule fails with is of this kind, and has what it failed with as its
    /// source ([`RuleKernel`](crate::RuleKernel)).
    Denied,
    /// A null where the declared type has none.
    Null,
    /// A leaf that its declared type cannot represent: an `Int` outside the 32-bit range,
    /// a `Float` that is not finite.
    Unrepresentable,
    /// A mistake of a kernel or of a plan, not of the data: a value of another shape or
    /// kind than the declared type, no value or more than one, text that is not JSON, an
    /// object of a type the field was not planned for, a field that nothing resolved.
    Mistake,
    /// The request was cut short before the value was there: it was stopped, or it had
    /// spent its budget ([`Cut`](crate::Cut)).
    Cut,
}

/// The value a failure came from, as its kernel handed it over ([`Failure`]).
pub type Source = Arc<dyn Any + Send + Sync>;

/// What a kernel fails a value with: the value that says what went wrong, and its text as the
/// message.
///
/// Anything that can be displayed and owns what it has is a failure, by `into()` or `?`, and
/// as the `E` of the `Result<T, E>` that a resolver returns. It is kept
/// ([`Error::source`](crate::Error::source)), for the layer that writes the response to make
/// extensions of, or to log. The engine does not look at it. One failure given to many
/// values, as when a whole batch fails, keeps one value that they all share.
///
/// A failure made of a text, a `String` or a `&'static str`, has it as its message and keeps
/// nothing else: there is no more to say.
///
/// A failure is of kind [`ErrorKind::Failed`] unless its kernel says otherwise
/// ([`Failure::of_kind`]): a kernel that finds a mistake of its own, or that delivers a subtree
/// itself and so applies the engine's rules inside it, says what kind of error it found.
///
/// A resolver that is handed a failure, as one is that waits for a load, may look at what it
/// is and go on: [`kind`](Failure::kind) says whether the load failed or was never made
/// ([`ErrorKind::Cut`]), and [`source`](Failure::source) gives back the value that the loader
/// failed with.
///
/// A failure is not itself an error type: if it could be displayed, it could not also be
/// made from everything that can. Code that is handed one and fails with something else
/// reads its [`message`](Failure::message). `?` turns it into a boxed error, which is the same
/// failure again when a resolver fails with it, or into a `String`, which keeps the message and
/// nothing else:
///
/// ```
/// use manifold_engine::Failure;
///
/// fn looked_up() -> Result<u32, Failure> {
///     Err("no such user".into())
/// }
///
/// fn as_text() -> Result<u32, String> {
///     Ok(looked_up()? + 1)
/// }
///
/// fn as_error() -> Result<u32, Box<dyn std::error::Error + Send + Sync>> {
///     Ok(looked_up()? + 1)
/// }
///
/// assert_eq!(as_text(), Err("no such user".to_owned()));
/// assert_eq!(as_error().unwrap_err().to_string(), "no such user");
/// ```
#[derive(Clone)]
pub struct Failure {
    pub(crate) message: String,
    pub(crate) kind: ErrorKind,
    pub(crate) source: Option<Source>,
}

impl Failure {
    /// The same failure, of kind `kind`.
    pub fn of_kind(self, kind: ErrorKind) -> Self {
        Failure { kind, ..self }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// What kind of error this is where it fails a field.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The value that the failure came from, if it is an `E`.
    pub fn source<E: Any>(&self) -> Option<&E> {
        self.source.as_deref().and_then(|source| source.downcast_ref())
    }
}

impl<E: Display + Any + Send + Sync> From<E> for Failure {
    fn from(error: E) -> Self {
        // A failure that was boxed on its way here, by `?` say, is itself again.
        let boxed = (&error as &dyn Any).downcast_ref::<Box<dyn std::error::Error + Send + Sync>>();
        if let Some(Boxed(failure)) = boxed.and_then(|boxed| boxed.downcast_ref()) {
            return failure.clone();
        }
        let message = error.to_string();
        let is_text = [TypeId::of::<String>(), TypeId::of::<&'static str>()].contains(&TypeId::of::<E>());
        Failure { message, kind: ErrorKind::Failed, source: (!is_text).then(|| Arc::new(error) as Source) }
    }
}

impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Failure").field("message", &self.message).field("kind", &self.kind).field("source", &self.source.is_some()).finish()
    }
}

/// Two failures are equal if they say the same thing, of the same kind, and keep the same
/// value or none.
impl PartialEq for Failure {
    fn eq(&self, other: &Self) -> bool {
        let same_source = match (&self.source, &other.source) {
            (None, None) => true,
            (Some(mine), Some(theirs)) => Arc::ptr_eq(mine, theirs),
            _ => false,
        };
        self.message == other.message && self.kind == other.kind && same_source
    }
}

impl Eq for Failure {}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.message
    }
}

impl From<Failure> for Box<dyn std::error::Error + Send + Sync> {
    fn from(failure: Failure) -> Self {
        Box::new(Boxed(failure))
    }
}

/// A failure as an error of the standard library's.
#[derive(Debug)]
struct Boxed(Failure);

impl Display for Boxed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl std::error::Error for Boxed {}

/// The start of `text`, if it is long: for a message that quotes what a kernel wrote.
fn brief(text: &str) -> std::borrow::Cow<'_, str> {
    const MOST: usize = 40;
    match text.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}...", &text[..end]).into(),
        None => text.into(),
    }
}

/// An error as it is raised: before it has a place.
#[derive(Clone)]
pub(crate) struct Raised {
    pub(crate) message: String,
    pub(crate) kind: ErrorKind,
    pub(crate) source: Option<Source>,
}

impl Raised {
    pub(crate) fn new(kind: ErrorKind, message: impl Display) -> Self {
        Raised { message: message.to_string(), kind, source: None }
    }
}

impl From<Failure> for Raised {
    fn from(failure: Failure) -> Self {
        Raised { message: failure.message, kind: failure.kind, source: failure.source }
    }
}

/// One step of a response path: a response key of the plan (an index into its key table),
/// a key that is not the plan's (an index into the sink's own), or a list index.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Seg(u32);

/// A path step, told apart.
pub(crate) enum Step {
    Index(usize),
    /// A response key of the plan.
    Key(u32),
    /// A key inside a value that a kernel delivered whole: one of the sink's own.
    Foreign(u32),
}

/// One step of a path below a stored field: a list index, or a key inside a value that a
/// kernel delivered whole.
pub(crate) enum Rel {
    Index(usize),
    Key(Box<str>),
}

impl Seg {
    /// No step: the root, or the field itself in a path relative to a stored field.
    pub(crate) const NONE: Seg = Seg(u32::MAX);
    const INDEX: u32 = 1 << 31;
    const FOREIGN: u32 = 1 << 30;

    pub(crate) fn key(id: u32) -> Seg {
        assert!(id < Self::FOREIGN, "too many response keys");
        Seg(id)
    }

    #[inline]
    pub(crate) fn index(index: usize) -> Seg {
        Seg(index as u32 | Self::INDEX)
    }

    pub(crate) fn is_none(self) -> bool {
        self == Self::NONE
    }

    fn is_index(self) -> bool {
        !self.is_none() && self.0 & Self::INDEX != 0
    }

    pub(crate) fn get(self) -> Step {
        if self.0 & Self::INDEX != 0 {
            Step::Index((self.0 & !Self::INDEX) as usize)
        } else if self.0 & Self::FOREIGN != 0 {
            Step::Foreign(self.0 & !Self::FOREIGN)
        } else {
            Step::Key(self.0)
        }
    }
}

/// What the sink knows about the value it is writing: its declared type and the last step of
/// its path. Inside a list, both are the item's.
#[derive(Clone, Copy)]
pub(crate) struct Cur {
    pub(crate) ty: Ty,
    pub(crate) seg: Seg,
}

/// An error as the sink records it: a message and the steps to where it happened, innermost
/// first. The error starts with the step of the value that failed. Every enclosing object and
/// list adds its own step as the writer leaves it, so a response without errors spends
/// nothing on paths.
pub(crate) struct RawError {
    pub(crate) raised: Raised,
    pub(crate) path: Vec<Seg>,
}

/// Where values are encoded. The write phase has one, which holds the response. The resolve
/// phase has another, which holds the encoded values of stored fields.
pub struct Sink {
    pub(crate) out: Vec<u8>,
    /// Where the value being written starts. `null` and errors truncate to it, so a value
    /// that fails after writing part of itself leaves nothing behind.
    pub(crate) mark: usize,
    pub(crate) cur: Cur,
    pub(crate) errors: Vec<RawError>,
    /// Keys of error paths that are not the plan's: [`Seg`] names them by number.
    pub(crate) foreign: Vec<Box<str>>,
    /// How many errors are listed at most, and how many there were beyond that.
    pub(crate) listed: usize,
    pub(crate) unlisted: usize,
    /// How long `out` may get, and whether it got longer. Once it has, no level takes a
    /// `null` for what failed below it: the violation travels to the root.
    pub(crate) room: usize,
    pub(crate) over: bool,
    /// Whether a value is missing because the request was cut short before it was there.
    pub(crate) short: bool,
    /// The enumerations of the plan whose values are written, if it has any: what a type
    /// that is an enum is one of.
    pub(crate) enumerations: Option<Arc<[Arc<Enumeration>]>>,
}

impl Sink {
    pub(crate) fn new(capacity: usize) -> Self {
        Sink {
            out: Vec::with_capacity(capacity),
            mark: 0,
            cur: Cur { ty: Ty::OBJECT, seg: Seg::NONE },
            errors: Vec::new(),
            foreign: Vec::new(),
            listed: usize::MAX,
            unlisted: 0,
            room: usize::MAX,
            over: false,
            short: false,
            enumerations: None,
        }
    }

    /// The response is larger than it may be. Recorded once, where it was found; from here
    /// on every value fails, up to the root.
    #[cold]
    #[inline(never)]
    pub(crate) fn overflow(&mut self) -> Flow {
        if !self.over {
            self.over = true;
            self.record(Raised::new(ErrorKind::Cut, format_args!("the response is larger than its budget of {} bytes", self.room)));
        }
        Err(Bubble::new())
    }

    /// The whole response is refused for its size: `data` is `null`.
    pub(crate) fn refuse(&mut self) {
        self.cur = Cur { ty: Ty::OBJECT, seg: Seg::NONE };
        let _ = self.overflow();
        self.out.clear();
        self.out.extend_from_slice(b"null");
    }

    /// Starts a value of type `ty` at path step `seg`. Returns where it starts.
    #[inline]
    pub(crate) fn begin(&mut self, ty: Ty, seg: Seg) -> usize {
        self.cur = Cur { ty, seg };
        self.mark = self.out.len();
        self.mark
    }

    /// The declared type of the value being written.
    pub fn ty(&self) -> Ty {
        self.cur.ty.declared()
    }

    /// Whether a leaf of one of `kinds` may be written here: the declared type is such a
    /// leaf, and nothing has been written for this value yet.
    #[inline]
    fn takes(&self, kinds: Kinds) -> bool {
        self.cur.ty.is_leaf_of(kinds) && self.out.len() == self.mark
    }

    /// Writes one leaf value, or a list of leaves, with `write`, and holds it to having
    /// written something.
    #[inline]
    pub fn leaf(&mut self, write: impl FnOnce(&mut Sink) -> Flow) -> Flow {
        let start = self.out.len();
        write(self)?;
        if self.out.len() == start {
            return self.raise(ErrorKind::Mistake, "the resolver wrote no value");
        }
        Ok(())
    }

    /// A value that does not fit the declared type: a string where an `Int` is declared, a
    /// leaf where a list or an object is, a list where none is. This is a mistake in the
    /// resolver, not in the data, and it is reported like any other failure of the field.
    #[cold]
    #[inline(never)]
    pub(crate) fn misplaced(&mut self, what: &str) -> Flow {
        if self.out.len() != self.mark {
            return self.raise(ErrorKind::Mistake, "the resolver wrote more than one value");
        }
        let message = format!("the resolver returned {what} where the field is declared as `{}`", self.cur.ty.written(self.enumerations.as_deref().unwrap_or_default()));
        self.raise(ErrorKind::Mistake, message)
    }

    /// Writes a string, for a `String`, an `ID` or a custom scalar. For an enum it is the
    /// name of a value, and a name that the enum has not is a mistake of the resolver.
    #[inline]
    pub fn str(&mut self, s: &str) -> Flow {
        if !self.takes(Kinds::OF_STRINGS) {
            return self.name(s);
        }
        write_json_str(&mut self.out, s);
        Ok(())
    }

    /// A string where the declared type is not one that takes any string: the name of an
    /// enum's value, or a mistake. Kept out of line, off the path of every other string.
    #[inline(never)]
    fn name(&mut self, name: &str) -> Flow {
        if !self.takes(Kinds::OF_NAMES) {
            return self.misplaced("a string");
        }
        let declared = self.cur.ty.which().and_then(|which| self.enumerations.as_deref()?.get(which));
        let wrong = match declared {
            Some(enumeration) if enumeration.has(name) => None,
            Some(enumeration) => Some(format!("the resolver returned `{}`, and `{}` has no such value", brief(name), enumeration.name())),
            // A type of another plan: the builder refuses one that it can tell.
            None => Some("the field is declared as an enum that its plan does not have".to_owned()),
        };
        if let Some(wrong) = wrong {
            return self.raise(ErrorKind::Mistake, wrong);
        }
        write_json_str(&mut self.out, name);
        Ok(())
    }

    /// Writes an integer, for an `Int`, a `Float`, an `ID` or a custom scalar. For an `Int`
    /// a value outside the 32-bit range is an execution error. For an `ID` it is written as
    /// a string.
    #[inline]
    pub fn int(&mut self, v: i64) -> Flow {
        if !self.takes(Kinds::OF_INTEGERS) {
            return self.misplaced("an integer");
        }
        if self.cur.ty.is_int() {
            if i64::from(v as i32) != v {
                return self.int_out_of_range(v);
            }
        } else if self.cur.ty.is_id() {
            return self.id(v);
        }
        write_int(&mut self.out, v);
        Ok(())
    }

    /// An `ID` that is an integer: written as a string. Kept out of line, off the path of
    /// every other integer.
    #[inline(never)]
    fn id(&mut self, v: i64) -> Flow {
        self.out.push(b'"');
        write_int(&mut self.out, v);
        self.out.push(b'"');
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn int_out_of_range(&mut self, v: i64) -> Flow {
        self.raise(ErrorKind::Unrepresentable, format_args!("Int cannot represent the value {v}"))
    }

    /// Writes a float, for a `Float` or a custom scalar. A value that is not finite is an
    /// execution error.
    #[inline]
    pub fn float(&mut self, v: f64) -> Flow {
        if !self.takes(Kinds::OF_FLOATS) {
            return self.misplaced("a float");
        }
        if !v.is_finite() {
            return self.raise(ErrorKind::Unrepresentable, format_args!("Float cannot represent the value {v}"));
        }
        write_float(&mut self.out, v);
        Ok(())
    }

    /// Writes a boolean, for a `Boolean` or a custom scalar.
    #[inline]
    pub fn bool(&mut self, v: bool) -> Flow {
        if !self.takes(Kinds::OF_BOOLEANS) {
            return self.misplaced("a boolean");
        }
        self.out.extend_from_slice(if v { b"true" } else { b"false" });
        Ok(())
    }

    /// Writes a value that is JSON text already, whatever the declared type: a custom scalar
    /// that arrives encoded, or an object or a list that a kernel delivers itself, keys and
    /// all. `null` is a null and is checked like one. The text is checked for being one
    /// well-formed JSON value. That it is of the declared type, with the keys, the order and
    /// the nullability the selection asks for, is the kernel's to ensure: what the engine
    /// encodes it checks against the declared type, and what arrives encoded it checks for
    /// being JSON.
    pub fn json(&mut self, json: &str) -> Flow {
        self.splice(json, false)
    }

    /// Like [`json`](Self::json), without the check: for text from something that is trusted
    /// to produce JSON. Text that is not JSON makes a response that is not JSON.
    pub fn json_trusted(&mut self, json: &str) -> Flow {
        self.splice(json, true)
    }

    pub(crate) fn splice(&mut self, json: &str, trusted: bool) -> Flow {
        let json = trim(json);
        if json == "null" {
            return self.null();
        }
        if self.out.len() != self.mark {
            return self.raise(ErrorKind::Mistake, "the resolver wrote more than one value");
        }
        // The objects in it come to no position, where the rules would be asked about them.
        if self.cur.ty.is_guarded() {
            return self.raise(ErrorKind::Mistake, "the resolver delivered text, and there are rules about what is in it that would not be asked");
        }
        if trusted && json.is_empty() {
            return self.raise(ErrorKind::Mistake, "the resolver wrote no value");
        }
        if !trusted && !is_json(json) {
            return self.raise(ErrorKind::Mistake, "the resolver delivered text that is not JSON");
        }
        self.out.extend_from_slice(json.as_bytes());
        Ok(())
    }

    /// The value is null. At a non-null level that is an execution error, and it bubbles.
    #[inline]
    pub fn null(&mut self) -> Flow {
        if self.cur.ty.nullable(0) {
            self.out.truncate(self.mark);
            self.out.extend_from_slice(b"null");
            Ok(())
        } else {
            self.record(Raised::new(ErrorKind::Null, if self.cur.seg.is_index() { "a non-null list item resolved to null" } else { "a non-null field resolved to null" }));
            self.out.truncate(self.mark);
            Err(Bubble::new())
        }
    }

    /// The value failed. The error is recorded with its path; the value becomes `null` if
    /// its level is nullable, and bubbles otherwise.
    #[inline]
    pub fn error(&mut self, error: impl Into<Failure>) -> Flow {
        self.record(error.into().into());
        self.null_after_error()
    }

    /// An error that the engine raises itself, of `kind`.
    pub(crate) fn raise(&mut self, kind: ErrorKind, message: impl Display) -> Flow {
        self.record(Raised::new(kind, message));
        self.null_after_error()
    }

    /// `null` in place of a value whose error is already recorded.
    #[inline]
    pub(crate) fn null_after_error(&mut self) -> Flow {
        self.out.truncate(self.mark);
        if self.cur.ty.nullable(0) && !self.over {
            self.out.extend_from_slice(b"null");
            Ok(())
        } else {
            Err(Bubble::new())
        }
    }

    /// The value that starts at `start`, for which `cur` was the sink's state, was not
    /// written: whoever was to write it returned without a value and without a violation.
    #[cold]
    #[inline(never)]
    pub(crate) fn no_value(&mut self, cur: Cur, start: usize) -> Flow {
        self.cur = cur;
        self.mark = start;
        self.raise(ErrorKind::Mistake, "the resolver wrote no value")
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn record(&mut self, raised: Raised) {
        self.short |= raised.kind == ErrorKind::Cut;
        if self.errors.len() >= self.listed {
            self.unlisted += 1;
            return;
        }
        self.errors.push(RawError { raised, path: vec![self.cur.seg] });
    }

    /// Records an error that was stored with a path relative to the current value.
    #[cold]
    #[inline(never)]
    pub(crate) fn record_at(&mut self, raised: Raised, relative: &[Rel]) {
        self.short |= raised.kind == ErrorKind::Cut;
        if self.errors.len() >= self.listed {
            self.unlisted += 1;
            return;
        }
        let mut path = Vec::with_capacity(relative.len() + 1);
        for step in relative.iter().rev() {
            path.push(match step {
                Rel::Index(index) => Seg::index(*index),
                Rel::Key(key) => {
                    self.foreign.push(key.clone());
                    Seg(u32::try_from(self.foreign.len() - 1).ok().filter(|id| *id < Seg::FOREIGN).expect("too many keys in error paths") | Seg::FOREIGN)
                }
            });
        }
        path.push(self.cur.seg);
        self.errors.push(RawError { raised, path });
    }

    /// Adds `seg` to the path of every error recorded since there were `before` of them. An
    /// object or a list calls this as the writer leaves it, if anything failed inside.
    #[cold]
    #[inline(never)]
    pub(crate) fn locate(&mut self, before: usize, seg: Seg) {
        for error in &mut self.errors[before..] {
            error.path.push(seg);
        }
    }

    /// Writes a list of leaves. Each item is one level deeper in the declared type, with its
    /// own mark and its own path step. An item that bubbles makes the list `null` if the list
    /// is nullable, and bubbles further if not.
    #[inline]
    pub fn list<I: IntoIterator>(&mut self, items: I, mut each: impl FnMut(&mut Sink, I::Item) -> Flow) -> Flow {
        if self.cur.ty.depth() == 0 || self.out.len() != self.mark {
            return self.misplaced("a list");
        }
        let (list_mark, list, errors) = (self.mark, self.cur, self.errors.len());
        self.out.push(b'[');
        self.cur.ty = list.ty.item();
        let mut flow = Ok(());
        for (index, item) in items.into_iter().enumerate() {
            if index > 0 {
                self.out.push(b',');
            }
            self.cur.seg = Seg::index(index);
            self.mark = self.out.len();
            let mut written = each(self, item);
            if written.is_ok() && self.out.len() == self.mark {
                written = self.raise(ErrorKind::Mistake, "the resolver wrote no value");
            }
            if written.is_err() {
                flow = written;
                break;
            }
        }
        self.cur = list;
        self.mark = list_mark;
        if self.errors.len() != errors {
            self.locate(errors, list.seg);
        }
        match flow {
            Ok(()) => {
                self.out.push(b']');
                Ok(())
            }
            // The error that started the bubble is already recorded.
            Err(_) => self.null_after_error(),
        }
    }
}
