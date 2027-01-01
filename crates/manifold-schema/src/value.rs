//! Constant values: what a schema holds as defaults and as the arguments of the directives
//! applied in it.

use std::fmt;

use manifold_syntax::ValueKind;

/// A constant value, as the language writes one: no variable is in it.
///
/// A number is kept as it is written. What it becomes depends on the type it is read for,
/// and an integer of a custom scalar may be larger than any machine word.
///
/// A value made in code can hold any text where a number or a name belongs. One that the
/// language could not write, such as `1` for a [`Float`](Value::Float) or `+1` for an
/// [`Int`](Value::Int), is refused when the schema it is given to is built.
///
/// Written with `{}`, a value is the literal that says it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    Null,
    /// An integer, in the digits of the language: `-12`.
    Int(Box<str>),
    /// A number with a fraction, an exponent or both, as the language writes it: `1.5e3`.
    Float(Box<str>),
    String(Box<str>),
    Boolean(bool),
    /// The name of an enum value.
    Enum(Box<str>),
    List(Vec<Value>),
    /// The fields of an input object, in the order they are written.
    Object(Vec<(Box<str>, Value)>),
}

impl Value {
    /// How deep a value may nest: a list in a list is two deep. A deeper one is refused
    /// where a schema takes it.
    pub const MAX_DEPTH: usize = 128;

    /// The enum value named `name`.
    pub fn enumeration(name: &str) -> Value {
        Value::Enum(name.into())
    }

    /// A value of the source text, as a value of its own. `None` if a variable is in it.
    ///
    /// The syntax of a type system has no variables, so a value read from one always
    /// converts.
    pub fn of(value: manifold_syntax::Value<'_>) -> Option<Value> {
        Some(match value.kind() {
            ValueKind::Variable(_) => return None,
            ValueKind::Int(text) => Value::Int(text.into()),
            ValueKind::Float(text) => Value::Float(text.into()),
            ValueKind::String(string) => Value::String(string.value().into()),
            ValueKind::Boolean(value) => Value::Boolean(value),
            ValueKind::Null => Value::Null,
            ValueKind::Enum(name) => Value::Enum(name.into()),
            ValueKind::List(items) => Value::List(items.iter().map(Value::of).collect::<Option<_>>()?),
            ValueKind::Object(fields) => {
                let field = |field: manifold_syntax::ObjectField<'_>| Some((field.name().as_str().into(), Value::of(field.value())?));
                Value::Object(fields.iter().map(field).collect::<Option<_>>()?)
            }
        })
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The number of an [`Int`](Value::Int), if it is one of 32 bits, as a value made for
    /// the type `Int` is.
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Value::Int(text) => text.parse().ok(),
            _ => None,
        }
    }

    /// The number of a [`Float`](Value::Float) or of an [`Int`](Value::Int), if it is
    /// finite.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(text) | Value::Float(text) => text.parse().ok().filter(|number: &f64| number.is_finite()),
            _ => None,
        }
    }

    /// The text of a [`String`](Value::String), which a value made for the type `ID` is
    /// too.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Boolean(value) => Some(*value),
            _ => None,
        }
    }

    /// The name of an [`Enum`](Value::Enum) value.
    pub fn as_enum(&self) -> Option<&str> {
        match self {
            Value::Enum(name) => Some(name),
            _ => None,
        }
    }

    /// The items of a [`List`](Value::List).
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// The field named `name` of an [`Object`](Value::Object): the first, if the object
    /// gives the name more than once.
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Object(fields) => fields.iter().find(|(given, _)| &**given == name).map(|(_, value)| value),
            _ => None,
        }
    }

    /// How deep the value nests: 0 for a value that is not a list or an object, 1 for a
    /// list of such values or an empty one.
    pub(crate) fn depth(&self) -> usize {
        // An explicit stack: the value may be deeper than the stack of the thread allows.
        let mut deepest = 0;
        let mut open = vec![(self, 0)];
        while let Some((value, depth)) = open.pop() {
            // A list or an object is a level by itself, with or without anything in it.
            match value {
                Value::List(items) => open.extend(items.iter().map(|item| (item, depth + 1))),
                Value::Object(fields) => open.extend(fields.iter().map(|(_, value)| (value, depth + 1))),
                _ => continue,
            }
            deepest = deepest.max(depth + 1);
        }
        deepest
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Value {
        Value::Boolean(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Value {
        Value::Int(value.to_string().into())
    }
}

impl From<i32> for Value {
    fn from(value: i32) -> Value {
        Value::Int(value.to_string().into())
    }
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Value::from(i64::from(value))
    }
}

impl From<u64> for Value {
    /// Its digits, all of them: an integer of the language has no bound, though the type `Int`
    /// has one.
    fn from(value: u64) -> Self {
        Value::Int(value.to_string().into())
    }
}

impl From<f32> for Value {
    /// The number as an `f32` is written: `0.1`, where the `f64` equal to it has more
    /// digits.
    fn from(value: f32) -> Self {
        Value::from(value.to_string().parse::<f64>().unwrap_or(f64::from(value)))
    }
}

impl From<f64> for Value {
    /// The number as the language writes it. One that is not finite has no such form, and
    /// is refused where a schema takes the value.
    fn from(value: f64) -> Value {
        Value::Float(format!("{value:?}").into())
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Value {
        Value::String(value.into())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Value {
        Value::String(value.into())
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(items: Vec<T>) -> Value {
        Value::List(items.into_iter().map(Into::into).collect())
    }
}

/// An object, of its fields with their names: `[("code", "FORBIDDEN")]`. Where the values are of
/// several Rust types, each is made a [`Value`] first.
impl<K: Into<Box<str>>, V: Into<Value>, const N: usize> From<[(K, V); N]> for Value {
    fn from(fields: [(K, V); N]) -> Value {
        Value::Object(fields.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Value {
        value.map_or(Value::Null, Into::into)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("null"),
            Value::Int(text) | Value::Float(text) | Value::Enum(text) => f.write_str(text),
            Value::String(text) => manifold_syntax::write_string(f, text),
            Value::Boolean(value) => write!(f, "{value}"),
            Value::List(items) => {
                f.write_str("[")?;
                for (number, item) in items.iter().enumerate() {
                    if number > 0 {
                        f.write_str(", ")?;
                    }
                    item.fmt(f)?;
                }
                f.write_str("]")
            }
            Value::Object(fields) => {
                f.write_str("{")?;
                for (number, (name, value)) in fields.iter().enumerate() {
                    if number > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{name}: {value}")?;
                }
                f.write_str("}")
            }
        }
    }
}
