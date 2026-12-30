//! The rules for input, once, for every form a value comes in.
//!
//! A default in a schema and a literal in a document are checked by the same walk of a value
//! against a type. What differs is how the value is read, which is [`Input`].

use std::collections::HashSet;
use std::fmt;

use gather_syntax::{TypeKind, ValueKind};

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
    String,
    Boolean,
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
            Shape::Float(_) => "a number",
            Shape::String => "a string",
            Shape::Boolean => "a boolean",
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
            Value::Boolean(_) => Shape::Boolean,
            Value::Enum(name) => Shape::Enum(name),
            Value::List(items) => Shape::List(items.len()),
            Value::Object(fields) => Shape::Object(fields.len()),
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

impl<'a> Input<'a> for gather_syntax::Value<'a> {
    fn shape(self) -> Shape<'a> {
        match self.kind() {
            ValueKind::Variable(name) => Shape::Variable(name.as_str()),
            ValueKind::Int(text) => Shape::Int(text),
            ValueKind::Float(text) => Shape::Float(text),
            ValueKind::String(_) => Shape::String,
            ValueKind::Boolean(_) => Shape::Boolean,
            ValueKind::Null => Shape::Null,
            ValueKind::Enum(name) => Shape::Enum(name),
            ValueKind::List(items) => Shape::List(items.len()),
            ValueKind::Object(fields) => Shape::Object(fields.len()),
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

impl Schema {
    /// Checks that `value` is a value of type `ty`, by the specification's rules for
    /// coercing input: a number in its range, a name of the enum, the fields of an input
    /// object and no others, one value where a list of them is expected.
    ///
    /// `has_default` says whether the argument or input field that `value` is given for has
    /// a default. What the value of a variable will be is not known here: `variable` is
    /// asked about each one that stands where a type is expected, with that type, and says
    /// what is wrong with it there, if anything. Inside a value for a custom scalar no type
    /// is expected, and a variable there is not asked about. All that holds of such a value
    /// is that an object in it gives no field twice.
    ///
    /// The first thing wrong is returned. A value that nests deeper than
    /// [`Value::MAX_DEPTH`] is refused as that, where it is looked into: what is given for a
    /// custom scalar is not, however deep it is.
    pub fn fits<'a, V: Input<'a>>(
        &self,
        value: V,
        ty: TypeRef,
        has_default: bool,
        variable: &mut dyn FnMut(Usage<'a, V>) -> Result<(), String>,
    ) -> Result<(), Mismatch<V>> {
        self.fits_at(value, ty, has_default, false, Value::MAX_DEPTH, variable)
    }

    /// `depth` is how many more lists and objects may be gone into.
    fn fits_at<'a, V: Input<'a>>(
        &self,
        value: V,
        ty: TypeRef,
        has_default: bool,
        one_of: bool,
        depth: usize,
        variable: &mut dyn FnMut(Usage<'a, V>) -> Result<(), String>,
    ) -> Result<(), Mismatch<V>> {
        let wrong = |problem: String| Mismatch { at: value, problem };
        let shape = value.shape();
        match shape {
            Shape::Variable(name) => return variable(Usage { name, at: value, ty, has_default, one_of }).map_err(wrong),
            Shape::Null if ty.is_nullable() => return Ok(()),
            Shape::Null => return Err(wrong(format!("`{}` cannot be null", self.written(ty)))),
            _ => {}
        }
        // Going into a list or an object is a level, and a value has only so many.
        let inside = || depth.checked_sub(1).ok_or_else(|| wrong(format!("the value nests deeper than {} levels", Value::MAX_DEPTH)));
        if let Some(item) = ty.item() {
            let Shape::List(len) = shape else {
                // One value where a list is expected is a list of that one.
                return self.fits_at(value, item, false, false, depth, variable);
            };
            let depth = inside()?;
            for (number, value) in (0..len).filter_map(|index| value.item(index)).enumerate() {
                let within = |mismatch: Mismatch<V>| Mismatch { problem: format!("in item {}, {}", number + 1, mismatch.problem), ..mismatch };
                self.fits_at(value, item, false, false, depth, variable).map_err(within)?;
            }
            return Ok(());
        }
        let record = &self.types[ty.named().index()];
        let named = self.type_definition(ty.named());
        // A type that is not defined is said once, where the schema is checked.
        if !record.defined {
            return Ok(());
        }
        match (record.kind, shape) {
            (TypeKind::Scalar, _) => {
                fits_scalar(shape, named).map_err(wrong)?;
                unique_fields(value)
            }
            (TypeKind::Enum, Shape::Enum(name)) => match named.value(name) {
                Some(_) => Ok(()),
                None => Err(wrong(format!("`{}` has no value `{}`", record.name, brief(name)))),
            },
            (TypeKind::InputObject, Shape::Object(len)) => self.fits_object(value, len, named, inside()?, variable),
            (TypeKind::Enum | TypeKind::InputObject, other) => {
                Err(wrong(format!("{} is not a value of `{}`, {}", other.describe(), record.name, article(record.kind))))
            }
            // What no value can be given for is said where the type is used.
            _ => Ok(()),
        }
    }

    fn fits_object<'a, V: Input<'a>>(
        &self,
        value: V,
        len: usize,
        object: TypeDefinition<'_>,
        depth: usize,
        variable: &mut dyn FnMut(Usage<'a, V>) -> Result<(), String>,
    ) -> Result<(), Mismatch<V>> {
        let wrong = |problem: String| Mismatch { at: value, problem };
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
            self.fits_at(inner, field.ty(), field.default_value().is_some(), object.is_one_of(), depth, variable).map_err(within)?;
            only = Some((name, inner));
        }
        if let Some(missing) = object.input_fields().iter().find(|field| field.is_required() && !given.contains(field.name())) {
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
        Ok(())
    }
}

/// A value for a custom scalar is whatever the scalar makes of it, with one thing that holds
/// for any value: an object in it gives no field twice.
fn unique_fields<'a, V: Input<'a>>(value: V) -> Result<(), Mismatch<V>> {
    if !matches!(value.shape(), Shape::List(_) | Shape::Object(_)) {
        return Ok(());
    }
    // An explicit stack: nothing has bounded how deep such a value goes.
    let mut open = vec![value];
    while let Some(value) = open.pop() {
        let inside = open.len();
        match value.shape() {
            Shape::List(len) => open.extend((0..len).filter_map(|index| value.item(index))),
            Shape::Object(len) => {
                let mut given = HashSet::with_capacity(len);
                for (name, inner) in (0..len).filter_map(|index| value.field(index)) {
                    if !given.insert(name) {
                        return Err(Mismatch { at: inner, problem: format!("field `{}` is given twice", brief(name)) });
                    }
                    open.push(inner);
                }
            }
            _ => {}
        }
        // A stack hands back what was put on it last, and what is written first is to be
        // looked at first.
        open[inside..].reverse();
    }
    Ok(())
}

fn fits_scalar(shape: Shape<'_>, scalar: TypeDefinition<'_>) -> Result<(), String> {
    match (scalar.id(), shape) {
        (TypeId::INT, Shape::Int(text)) => match text.parse::<i32>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("`{}` is not an integer of 32 bits", brief(text))),
        },
        (TypeId::FLOAT, Shape::Int(text) | Shape::Float(text)) => match text.parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(()),
            _ => Err(format!("`{}` is not a finite number", brief(text))),
        },
        (TypeId::STRING, Shape::String) | (TypeId::BOOLEAN, Shape::Boolean) => Ok(()),
        (TypeId::ID, Shape::String | Shape::Int(_)) => Ok(()),
        (TypeId::INT | TypeId::FLOAT | TypeId::STRING | TypeId::BOOLEAN | TypeId::ID, other) => {
            Err(format!("{} is not a value of `{}`", other.describe(), scalar.name()))
        }
        // A custom scalar reads what it likes, and only its own code knows what that is.
        _ => Ok(()),
    }
}
