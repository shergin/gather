//! The rules for input, once, for every form a value comes in.
//!
//! A default in a schema, a literal in a document and the value of a variable in a request
//! are checked by the same walk of a value against a type. What differs is how the value is
//! read, which is [`Input`]. The same walk makes the value that the type's rules say was
//! given ([`Schema::coerce`]).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;

use manifold_syntax::{TypeKind, ValueKind};

use crate::build::article;
use crate::schema::{Schema, TypeDefinition};
use crate::ty::{TypeId, TypeRef};
use crate::value::Value;

/// What a value is, as the rules for input see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape<'a> {
    Null,
    /// An integer, as it is written.
    Int(&'a str),
    /// A number with a fraction, an exponent or both, as it is written.
    Float(&'a str),
    /// A string, in a form that has enum values of its own: its text is
    /// [`Input::string`].
    String,
    /// A string, in a form that has no enum values, as JSON has none: where an enum is
    /// expected it names a value.
    Text(&'a str),
    Boolean(bool),
    /// The name of an enum value.
    Enum(&'a str),
    /// A list, with the number of its items.
    List(usize),
    /// An input object, with the number of the fields it gives.
    Object(usize),
    /// A variable, by its name without the `$`. Its value is not known when this is read.
    Variable(&'a str),
}

/// A name or a number of a value, for a message: cut where it is longer than a message
/// should quote, since a value can be as long as its document.
fn brief(text: &str) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(40) {
        Some((cut, _)) => format!("{}...", &text[..cut]).into(),
        None => text.into(),
    }
}

impl Shape<'_> {
    /// What a message calls a value of this shape.
    fn describe(self) -> &'static str {
        match self {
            Shape::Null => "null",
            Shape::Int(_) => "an integer",
            Shape::Float(_) => "a number with a fraction or an exponent",
            Shape::String | Shape::Text(_) => "a string",
            Shape::Boolean(_) => "a boolean",
            Shape::Enum(_) => "an enum value",
            Shape::List(_) => "a list",
            Shape::Object(_) => "an object",
            Shape::Variable(_) => "a variable",
        }
    }
}

/// A value that the rules for input can read, in whatever form it comes: a [`Value`] of a
/// schema, or a value written in a document.
///
/// It is a handle, cheap to copy. Written with `{}` it is the value as the language writes
/// it, for a message.
pub trait Input<'a>: Copy + fmt::Display {
    fn shape(self) -> Shape<'a>;

    /// The text of a string, and `None` for any other value.
    fn string(self) -> Option<Cow<'a, str>>;

    /// The item at `index` of a list, counted from 0.
    fn item(self, index: usize) -> Option<Self>;

    /// The name and the value of the field at `index` of an object, counted from 0, in the
    /// order they are given. A name may come twice.
    fn field(self, index: usize) -> Option<(&'a str, Self)>;
}

impl<'a> Input<'a> for &'a Value {
    fn shape(self) -> Shape<'a> {
        match self {
            Value::Null => Shape::Null,
            Value::Int(text) => Shape::Int(text),
            Value::Float(text) => Shape::Float(text),
            Value::String(_) => Shape::String,
            Value::Boolean(value) => Shape::Boolean(*value),
            Value::Enum(name) => Shape::Enum(name),
            Value::List(items) => Shape::List(items.len()),
            Value::Object(fields) => Shape::Object(fields.len()),
        }
    }

    fn string(self) -> Option<Cow<'a, str>> {
        match self {
            Value::String(text) => Some(Cow::Borrowed(text)),
            _ => None,
        }
    }

    fn item(self, index: usize) -> Option<Self> {
        match self {
            Value::List(items) => items.get(index),
            _ => None,
        }
    }

    fn field(self, index: usize) -> Option<(&'a str, Self)> {
        match self {
            Value::Object(fields) => fields.get(index).map(|(name, value)| (&**name, value)),
            _ => None,
        }
    }
}

impl<'a> Input<'a> for manifold_syntax::Value<'a> {
    fn shape(self) -> Shape<'a> {
        match self.kind() {
            ValueKind::Variable(name) => Shape::Variable(name.as_str()),
            ValueKind::Int(text) => Shape::Int(text),
            ValueKind::Float(text) => Shape::Float(text),
            ValueKind::String(_) => Shape::String,
            ValueKind::Boolean(value) => Shape::Boolean(value),
            ValueKind::Null => Shape::Null,
            ValueKind::Enum(name) => Shape::Enum(name),
            ValueKind::List(items) => Shape::List(items.len()),
            ValueKind::Object(fields) => Shape::Object(fields.len()),
        }
    }

    fn string(self) -> Option<Cow<'a, str>> {
        match self.kind() {
            ValueKind::String(string) => Some(string.value()),
            _ => None,
        }
    }

    fn item(self, index: usize) -> Option<Self> {
        match self.kind() {
            ValueKind::List(items) => items.get(index),
            _ => None,
        }
    }

    fn field(self, index: usize) -> Option<(&'a str, Self)> {
        match self.kind() {
            ValueKind::Object(fields) => fields.get(index).map(|field| (field.name().as_str(), field.value())),
            _ => None,
        }
    }
}

/// A value as JSON gives it, for the rules of input. JSON has no enum values: a string
/// stands where one is expected, and names it. The values of a request's variables come
/// this way.
///
/// Whatever read the JSON has decided what its numbers are: an [`Int`](Value::Int) is an
/// integer here as anywhere.
#[derive(Clone, Copy, Debug)]
pub struct Json<'a>(pub &'a Value);

impl fmt::Display for Json<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<'a> Input<'a> for Json<'a> {
    fn shape(self) -> Shape<'a> {
        match self.0 {
            Value::String(text) => Shape::Text(text),
            other => other.shape(),
        }
    }

    fn string(self) -> Option<Cow<'a, str>> {
        self.0.string()
    }

    fn item(self, index: usize) -> Option<Self> {
        self.0.item(index).map(Json)
    }

    fn field(self, index: usize) -> Option<(&'a str, Self)> {
        self.0.field(index).map(|(name, value)| (name, Json(value)))
    }
}

/// A variable where a value of some type is expected.
#[derive(Clone, Copy, Debug)]
pub struct Usage<'a, V> {
    /// The name of the variable, without the `$`.
    pub name: &'a str,
    /// The variable, as the value it was read as.
    pub at: V,
    /// The type expected where the variable stands.
    pub ty: TypeRef,
    /// Whether the argument or input field the variable is given for has a default, which
    /// stands in if the variable has no value.
    pub has_default: bool,
    /// Whether the variable is given for a field of a `@oneOf` input object, where null is
    /// no value.
    pub one_of: bool,
}

/// Why a value is not one of the type it stands for.
#[derive(Clone, Debug)]
pub struct Mismatch<V> {
    /// The value that is wrong: the one that was checked, or one inside it.
    pub at: V,
    /// What is wrong with it, with the way to it from the value that was checked.
    pub problem: String,
}

/// What a walk does about the variables it meets, which is also what the walk is for.
enum Variables<'h, 'a, 'v, V> {
    /// Their values are not known: the walk checks, and asks about each variable where it
    /// stands.
    Ask(&'h mut dyn FnMut(Usage<'a, V>) -> Result<(), String>),
    /// Their values are known: the walk makes the value.
    Read(&'h dyn Fn(&str) -> Option<&'v Value>),
}

/// One walk of a value against a type. It checks, and where the values of variables are
/// known it also makes the value: so what is made is what was checked, by the same code.
struct Walk<'s, 'h, 'a, 'v, V> {
    schema: &'s Schema,
    variables: Variables<'h, 'a, 'v, V>,
    /// For the walk that measures a default, when a schema is built.
    measuring: Option<Measuring<'h>>,
}

/// How deep and how large a default is as it is made, with the defaults of the fields it
/// leaves out filled in, and theirs.
#[derive(Clone, Copy)]
pub(crate) struct Measure {
    pub(crate) depth: u8,
    /// How many values it is made of. What is given for a custom scalar is one.
    pub(crate) size: usize,
}

/// What is known of a default from measuring it.
#[derive(Clone, Copy)]
pub(crate) enum Measured {
    Known(Measure),
    /// It came out deeper than this many levels, which were all there were when it was
    /// tried. With more it may fit.
    Deeper(u8),
}

/// What a walk that measures keeps: how what it walks comes out, and what is known so far of
/// the defaults it comes by, each by the number of what it is the default of.
struct Measuring<'h> {
    known: &'h RefCell<Vec<Option<Measured>>>,
    size: usize,
    /// The least depth that was left anywhere.
    lowest: usize,
}

impl Schema {
    /// Checks that `value` is a value of type `ty`, by the specification's rules for
    /// coercing input: a number in its range, a name of the enum, the fields of an input
    /// object and no others, one value where a list of them is expected.
    ///
    /// `has_default` says whether the argument or input field that `value` is given for has
    /// a default. What the value of a variable will be is not known here: `variable` is
    /// asked about each one that stands where a type is expected, with that type, and says
    /// what is wrong with it there, if anything. Inside a value for a custom scalar no type
    /// is expected, and a variable there is not asked about. What holds of such a value is
    /// that an object in it gives no field twice, and what the scalar's own check says of it
    /// ([`TypeDraft::check`](crate::TypeDraft::check)), if the scalar has one and no variable
    /// stands in the value.
    ///
    /// The first thing wrong is returned.
    ///
    /// A value is refused if what [`coerce`](Schema::coerce) makes of it would nest deeper
    /// than [`Value::MAX_DEPTH`]. A list that one value is taken as is a level of that, and
    /// so are the levels of a default that a field of an input object would be given. Where
    /// a variable is given for such a field, its default is counted, since the variable may
    /// turn out to have no value.
    pub fn fits<'a, V: Input<'a>>(&self, value: V, ty: TypeRef, has_default: bool, variable: &mut dyn FnMut(Usage<'a, V>) -> Result<(), String>) -> Result<(), Mismatch<V>> {
        let mut walk = Walk { schema: self, variables: Variables::Ask(variable), measuring: None };
        walk.at(value, ty, has_default, false, Value::MAX_DEPTH).map(|_| ())
    }

    /// Makes of `value` the value of type `ty` that it stands for, by the same rules that
    /// [`fits`](Schema::fits) checks, or says the first thing that is wrong with it.
    ///
    /// What is made is in one form, whatever form `value` came in:
    ///
    /// - an `Int` is an [`Int`](Value::Int) and a `Float` a [`Float`](Value::Float), each
    ///   written the one way its number is written; an `ID` is a string, also where an
    ///   integer was given for it;
    /// - a value of an enum is an [`Enum`](Value::Enum), also where a string named it;
    /// - one value where a list is expected is a list of that one;
    /// - an input object has its fields in the order of its type, with the default of each
    ///   field that is not given and has one;
    /// - what is given for a custom scalar is as it was given, and is held to the scalar's
    ///   check if it has one.
    ///
    /// `variable` says the value of a variable, by its name without the `$`: a value that
    /// was made for the variable's own type, or `None` if the variable has none. Such a
    /// value is put where the variable stands, as it is. Inside `value`, a variable that has
    /// no value leaves out the input field it is given for, and is null as an item of a
    /// list; one that is null, or has no value, where the type has no null is what is
    /// wrong.
    ///
    /// `None` is returned if `value` is itself a variable that has no value. Whether a
    /// default then stands in is for the caller, who knows what the value is given for.
    ///
    /// A value that passes `fits` is made, whatever its variables are, unless one of them
    /// is null or missing where it may not be, or the check of a custom scalar refuses what
    /// a value with a variable inside it came to. What is made nests no deeper than
    /// [`Value::MAX_DEPTH`], the values of variables apart, which are as they were given.
    ///
    /// `ty` is to be a type that a value can be given for: a scalar, an enum or an input
    /// object, under any wrappers. A value for a type of another kind is a mismatch that
    /// says so. (Null is made for any type that has it, and an empty list for any list.)
    pub fn coerce<'a, 'v, V: Input<'a>>(&self, value: V, ty: TypeRef, variable: &dyn Fn(&str) -> Option<&'v Value>) -> Result<Option<Value>, Mismatch<V>> {
        let mut walk = Walk { schema: self, variables: Variables::Read(variable), measuring: None };
        walk.at(value, ty, false, false, Value::MAX_DEPTH)
    }

    /// How many values a default may be made of, with the defaults of the fields it leaves
    /// out filled in, and theirs. A schema with a larger one is refused when it is built.
    ///
    /// A default can be small as it is written and large as it is made: `{}` for an input
    /// object whose fields have defaults of their own, and so on down. This bounds what one
    /// input object given in a request can come to.
    pub const MAX_DEFAULT_SIZE: usize = 65_536;

    /// Finds how deep and how large `value` is as it is made for type `ty`, where `depth`
    /// more levels may be gone into, without making it: a default, or another constant of
    /// the schema. `known` has what was found before of the defaults that are filled in, and
    /// is given what is found on the way: so a default that many others fill in is walked
    /// once, or once again when more levels are left than it was tried with, and the work is
    /// in proportion to what is written.
    pub(crate) fn measure<'a>(&self, default: &'a Value, ty: TypeRef, known: &RefCell<Vec<Option<Measured>>>, depth: usize) -> Result<Measure, Mismatch<&'a Value>> {
        let mut constant = |_: Usage<'a, &'a Value>| Err("a variable cannot stand in a constant".to_owned());
        let measuring = Measuring { known, size: 0, lowest: depth };
        let mut walk = Walk { schema: self, variables: Variables::Ask(&mut constant), measuring: Some(measuring) };
        walk.at(default, ty, false, false, depth)?;
        let Measuring { size, lowest, .. } = walk.measuring.expect("a walk keeps what it was given");
        // No more levels were gone into than there were.
        Ok(Measure { depth: (depth - lowest) as u8, size })
    }
}

impl<'a, V: Input<'a>> Walk<'_, '_, 'a, '_, V> {
    fn making(&self) -> bool {
        matches!(self.variables, Variables::Read(_))
    }

    /// Notes that only `depth` more levels are left where the walk is.
    fn reach(&mut self, depth: usize) {
        if let Some(measuring) = &mut self.measuring {
            measuring.lowest = measuring.lowest.min(depth);
        }
    }

    /// `depth` is how many more lists and objects may be gone into.
    ///
    /// A walk that only checks returns `None`. One that makes returns the value, or `None`
    /// for a variable that has no value.
    fn at(&mut self, value: V, ty: TypeRef, has_default: bool, one_of: bool, depth: usize) -> Result<Option<Value>, Mismatch<V>> {
        let schema = self.schema;
        let making = self.making();
        let wrong = |problem: String| Mismatch { at: value, problem };
        if let Some(measuring) = &mut self.measuring {
            measuring.size = measuring.size.saturating_add(1);
        }
        let shape = value.shape();
        match shape {
            Shape::Variable(name) => {
                return match &mut self.variables {
                    Variables::Ask(ask) => ask(Usage { name, at: value, ty, has_default, one_of }).map(|()| None).map_err(wrong),
                    Variables::Read(read) => match read(name) {
                        Some(Value::Null) if !ty.is_nullable() => Err(wrong(format!("variable `${}` is null, and `{}` cannot be null", brief(name), schema.written(ty)))),
                        found => Ok(found.cloned()),
                    },
                };
            }
            Shape::Null if ty.is_nullable() => return Ok(making.then_some(Value::Null)),
            Shape::Null => return Err(wrong(format!("`{}` cannot be null", schema.written(ty)))),
            _ => {}
        }
        // Going into a list or an object is a level, and a value has only so many.
        let inside = || depth.checked_sub(1).ok_or_else(|| wrong(format!("the value nests deeper than {} levels", Value::MAX_DEPTH)));
        if let Some(item) = ty.item() {
            let Shape::List(len) = shape else {
                // One value where a list is expected is a list of that one: a level, though
                // it is not written.
                let depth = inside()?;
                self.reach(depth);
                let one = self.at(value, item, false, false, depth)?;
                return Ok(one.map(|one| Value::List(vec![one])));
            };
            let depth = inside()?;
            self.reach(depth);
            let mut made = Vec::with_capacity(if making { len } else { 0 });
            for (number, inner) in (0..len).filter_map(|index| value.item(index)).enumerate() {
                let within = |mismatch: Mismatch<V>| Mismatch { problem: format!("in item {}, {}", number + 1, mismatch.problem), ..mismatch };
                match self.at(inner, item, false, false, depth).map_err(within)? {
                    Some(one) => made.push(one),
                    None if !making => {}
                    // A variable that has no value is null here: a list has no place to
                    // leave out.
                    None if item.is_nullable() => made.push(Value::Null),
                    None => return Err(within(missing(inner, format_args!("`{}` cannot be null", schema.written(item))))),
                }
            }
            return Ok(making.then_some(Value::List(made)));
        }
        let record = &schema.types[ty.named().index()];
        let named = schema.type_definition(ty.named());
        // A type that is not defined is said once, where the schema is checked. Nothing is
        // made for one.
        if !record.defined {
            return if making { Err(wrong(format!("type `{}` is not defined", record.name))) } else { Ok(None) };
        }
        match (record.kind, shape) {
            (TypeKind::Scalar, _) => match scalar(value, shape, named, making).map_err(wrong)? {
                Scalar::Made(made) => Ok(made),
                // A custom scalar reads what it likes, and only its own code knows what that
                // is: the scalar's check, if it has one.
                Scalar::Custom => {
                    let levels = plain(value, depth)?;
                    self.reach(depth - levels);
                    let made = match &self.variables {
                        Variables::Read(read) => Some(copy(value, *read)),
                        // What is not made is made for the check alone, unless a variable
                        // stands in it: what that will be, a request says.
                        Variables::Ask(_) => record.check.as_ref().filter(|_| constant(value)).map(|_| copy(value, &|_| None)),
                    };
                    if let (Some(check), Some(made)) = (&record.check, &made) {
                        check(made).map_err(wrong)?;
                    }
                    Ok(made.filter(|_| making))
                }
            },
            (TypeKind::Enum, Shape::Enum(name) | Shape::Text(name)) => match named.value(name) {
                Some(_) => Ok(making.then(|| Value::Enum(name.into()))),
                None => Err(wrong(format!("`{}` has no value `{}`", record.name, brief(name)))),
            },
            (TypeKind::InputObject, Shape::Object(len)) => {
                let depth = inside()?;
                self.reach(depth);
                self.object(value, len, named, depth)
            }
            (TypeKind::Enum | TypeKind::InputObject, other) => Err(wrong(format!("{} is not a value of `{}`, {}", other.describe(), record.name, article(record.kind)))),
            // What no value can be given for is said where the type is used. Nothing is made
            // for it.
            _ if making => Err(wrong(format!("no value can be given for `{}`, {}", record.name, article(record.kind)))),
            _ => Ok(None),
        }
    }

    fn object(&mut self, value: V, len: usize, object: TypeDefinition<'_>, depth: usize) -> Result<Option<Value>, Mismatch<V>> {
        let schema = self.schema;
        let making = self.making();
        let wrong = |problem: String| Mismatch { at: value, problem };
        let fields = object.input_fields();
        let first = fields.get(0).map_or(0, |field| field.id().index());
        // What each field of the type is made as, in the order of the type.
        let mut made: Vec<Option<Value>> = vec![None; if making { fields.len() } else { 0 }];
        // Whether something stands for each field, so that its default does not: a value.
        // For a walk that only checks, a variable does not count, since it may turn out to
        // have none.
        let mut stands = vec![false; fields.len()];
        let mut given: HashSet<&str> = HashSet::with_capacity(len);
        let mut only = None;
        for (name, inner) in (0..len).filter_map(|index| value.field(index)) {
            if !given.insert(name) {
                return Err(Mismatch { at: inner, problem: format!("field `{}` is given twice", brief(name)) });
            }
            let Some(field) = object.input_field(name) else {
                return Err(Mismatch { at: inner, problem: format!("`{}` has no field `{}`", object.name(), brief(name)) });
            };
            let within = |mismatch: Mismatch<V>| Mismatch { problem: format!("in field `{name}`, {}", mismatch.problem), ..mismatch };
            let one = self.at(inner, field.ty(), field.default_value().is_some(), object.is_one_of(), depth).map_err(within)?;
            let index = field.id().index() - first;
            if making {
                // A variable that has no value leaves the field to its default. With no
                // default and no null, the variable is what is wrong.
                if one.is_none() && field.is_required() {
                    return Err(within(missing(inner, format_args!("`{}` cannot be null", schema.written(field.ty())))));
                }
                stands[index] = one.is_some();
                made[index] = one;
            } else {
                stands[index] = !matches!(inner.shape(), Shape::Variable(_));
            }
            only = Some((name, inner));
        }
        if let Some(missing) = fields.iter().find(|field| field.is_required() && !given.contains(field.name())) {
            return Err(wrong(format!("field `{}` of `{}` is required", missing.name(), object.name())));
        }
        if object.is_one_of() {
            match only.filter(|_| given.len() == 1) {
                // The one field that is null is what is wrong, and not the object around it.
                Some((name, only)) if only.shape() == Shape::Null => {
                    let problem = format!("field `{name}` is null, and `{}` takes exactly one field, which is not null", object.name());
                    return Err(Mismatch { at: only, problem });
                }
                Some(_) => {}
                None => return Err(wrong(format!("`{}` takes exactly one field, which is not null", object.name()))),
            }
        }
        // A field that nothing stands for has its default, which is as deep as it is.
        for (field, stands) in fields.iter().zip(&stands) {
            let Some(default) = field.default_value().filter(|_| !stands) else { continue };
            let index = field.id().index();
            let measure = match &self.measuring {
                // A schema that is built knows how deep each of its defaults is.
                None => Measure { depth: schema.inputs[index].default_depth, size: 0 },
                Some(Measuring { known, .. }) => {
                    let found = known.borrow()[index];
                    match found {
                        Some(Measured::Known(measure)) => measure,
                        // What did not fit into more levels does not fit into these.
                        Some(Measured::Deeper(tried)) if depth <= usize::from(tried) => Measure { depth: u8::MAX, size: 0 },
                        _ => match schema.measure(default, field.ty(), known, depth) {
                            Ok(measure) => {
                                known.borrow_mut()[index] = Some(Measured::Known(measure));
                                measure
                            }
                            // Nothing else can be wrong with a default that is a value of
                            // its type, which a default that is measured is.
                            Err(_) => {
                                known.borrow_mut()[index] = Some(Measured::Deeper(depth as u8));
                                Measure { depth: u8::MAX, size: 0 }
                            }
                        },
                    }
                }
            };
            let Some(below) = depth.checked_sub(usize::from(measure.depth)) else {
                let problem = format!("the value nests deeper than {} levels with the default of field `{}` of `{}`", Value::MAX_DEPTH, field.name(), object.name());
                return Err(wrong(problem));
            };
            if let Some(measuring) = &mut self.measuring {
                measuring.size = measuring.size.saturating_add(measure.size);
                measuring.lowest = measuring.lowest.min(below);
            }
        }
        if !making {
            return Ok(None);
        }
        for (field, made) in fields.iter().zip(&mut made) {
            let Some(default) = field.default_value().filter(|_| made.is_none()) else { continue };
            let said = |mismatch: Mismatch<&Value>| wrong(format!("the default of field `{}` of `{}` cannot be filled in: {}", field.name(), object.name(), mismatch.problem));
            let none = |_: &str| None;
            let mut filling = Walk { schema, variables: Variables::Read(&none), measuring: None };
            *made = filling.at(default, field.ty(), false, false, depth).map_err(said)?;
        }
        // What is written was checked above. What a variable turned out to be is checked
        // here.
        if object.is_one_of() {
            let mut present = made.iter().flatten();
            if !matches!((present.next(), present.next()), (Some(one), None) if *one != Value::Null) {
                return Err(wrong(format!("`{}` takes exactly one field, which is not null", object.name())));
            }
        }
        let fields = fields.iter().zip(made).filter_map(|(field, made)| Some((field.name().into(), made?)));
        Ok(Some(Value::Object(fields.collect())))
    }
}

/// What is wrong where a variable that has no value stands and one is needed.
fn missing<'a, V: Input<'a>>(variable: V, needed: fmt::Arguments<'_>) -> Mismatch<V> {
    let name = match variable.shape() {
        Shape::Variable(name) => name,
        _ => "",
    };
    Mismatch { at: variable, problem: format!("variable `${}` has no value, and {needed}", brief(name)) }
}

/// A value for a custom scalar is whatever the scalar makes of it, with two things that hold
/// for any value: an object in it gives no field twice, and it goes no more than `depth`
/// levels deeper. Returns how many levels it does go.
fn plain<'a, V: Input<'a>>(value: V, depth: usize) -> Result<usize, Mismatch<V>> {
    if !matches!(value.shape(), Shape::List(_) | Shape::Object(_)) {
        return Ok(0);
    }
    let mut lowest = depth;
    // An explicit stack: what bounds the depth is this very walk.
    let mut open = vec![(value, depth)];
    while let Some((value, depth)) = open.pop() {
        let inside = open.len();
        let shape = value.shape();
        if !matches!(shape, Shape::List(_) | Shape::Object(_)) {
            continue;
        }
        let Some(depth) = depth.checked_sub(1) else {
            return Err(Mismatch { at: value, problem: format!("the value nests deeper than {} levels", Value::MAX_DEPTH) });
        };
        lowest = lowest.min(depth);
        match shape {
            Shape::List(len) => open.extend((0..len).filter_map(|index| value.item(index)).map(|item| (item, depth))),
            Shape::Object(len) => {
                let mut given = HashSet::with_capacity(len);
                for (name, inner) in (0..len).filter_map(|index| value.field(index)) {
                    if !given.insert(name) {
                        return Err(Mismatch { at: inner, problem: format!("field `{}` is given twice", brief(name)) });
                    }
                    open.push((inner, depth));
                }
            }
            _ => {}
        }
        // A stack hands back what was put on it last, and what is written first is to be
        // looked at first.
        open[inside..].reverse();
    }
    Ok(depth - lowest)
}

/// What is given for a custom scalar, as a value of its own, with the value of each
/// variable in it where the variable stands. A variable that has no value leaves out the
/// field it is given for, and is null as an item of a list or by itself. How deep the value
/// goes was bounded before ([`plain`]).
fn copy<'a, 'v, V: Input<'a>>(value: V, variable: &dyn Fn(&str) -> Option<&'v Value>) -> Value {
    match value.shape() {
        Shape::Null => Value::Null,
        Shape::Int(text) => Value::Int(text.into()),
        Shape::Float(text) => Value::Float(text.into()),
        Shape::String | Shape::Text(_) => Value::String(value.string().unwrap_or_default().into()),
        Shape::Boolean(value) => Value::Boolean(value),
        Shape::Enum(name) => Value::Enum(name.into()),
        Shape::Variable(name) => variable(name).cloned().unwrap_or(Value::Null),
        Shape::List(len) => Value::List((0..len).filter_map(|index| value.item(index)).map(|item| copy(item, variable)).collect()),
        Shape::Object(len) => {
            let mut fields = Vec::with_capacity(len);
            for (name, inner) in (0..len).filter_map(|index| value.field(index)) {
                match inner.shape() {
                    Shape::Variable(variable_name) => fields.extend(variable(variable_name).map(|value| (name.into(), value.clone()))),
                    _ => fields.push((name.into(), copy(inner, variable))),
                }
            }
            Value::Object(fields)
        }
    }
}

/// Whether no variable stands in `value`, so that what it is does not wait for a request.
/// How deep the value goes was bounded before ([`plain`]).
fn constant<'a, V: Input<'a>>(value: V) -> bool {
    match value.shape() {
        Shape::Variable(_) => false,
        Shape::List(len) => (0..len).filter_map(|index| value.item(index)).all(constant),
        Shape::Object(len) => (0..len).filter_map(|index| value.field(index)).all(|(_, inner)| constant(inner)),
        _ => true,
    }
}

/// What a value is for a scalar.
enum Scalar {
    /// A value of a built-in scalar: what it is made as, by a walk that makes.
    Made(Option<Value>),
    /// The scalar is not a built-in one.
    Custom,
}

/// Checks `value` for a built-in scalar, and says what it is there if `making`.
fn scalar<'a, V: Input<'a>>(value: V, shape: Shape<'a>, scalar: TypeDefinition<'_>, making: bool) -> Result<Scalar, String> {
    let string = || making.then(|| Value::String(value.string().unwrap_or_default().into()));
    Ok(Scalar::Made(match (scalar.id(), shape) {
        (TypeId::INT, Shape::Int(text)) => match text.parse::<i32>() {
            Ok(number) => making.then(|| Value::from(number)),
            Err(_) => return Err(format!("`{}` is not an integer of 32 bits", brief(text))),
        },
        (TypeId::FLOAT, Shape::Int(text) | Shape::Float(text)) => match text.parse::<f64>() {
            Ok(number) if number.is_finite() => making.then(|| Value::from(number)),
            _ => return Err(format!("`{}` is not a finite number", brief(text))),
        },
        (TypeId::STRING, Shape::String | Shape::Text(_)) | (TypeId::ID, Shape::String | Shape::Text(_)) => string(),
        (TypeId::BOOLEAN, Shape::Boolean(value)) => making.then_some(Value::Boolean(value)),
        // The digits are the text of the `ID`, as they are written.
        (TypeId::ID, Shape::Int(text)) => making.then(|| Value::String(text.into())),
        (TypeId::INT | TypeId::FLOAT | TypeId::STRING | TypeId::BOOLEAN | TypeId::ID, other) => {
            return Err(format!("{} is not a value of `{}`", other.describe(), scalar.name()));
        }
        _ => return Ok(Scalar::Custom),
    }))
}
