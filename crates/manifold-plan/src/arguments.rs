//! The arguments of a field: the values a kernel reads, and how a plan makes them for a
//! request.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use manifold_engine::{Context, Failure, Manifest, Recipe};
use manifold_schema::{Schema, Shape, TypeRef, Value};

use crate::operation::Input;
use crate::variables::VariableSet;

/// The arguments of one field for one request, by name: each a value of the type the schema
/// defines the argument with ([`Schema::coerce`] says in what form).
///
/// A kernel reads them from what it is told of its field:
/// `cx.args::<ArgumentSet>().get("first")`. Every field of a plan has a set, an empty one if
/// the field takes no arguments. A kernel is not called for a request that its arguments
/// could not be made for: the field fails first, with what was wrong.
///
/// An argument is in the set if the operation gives it a value, null included, or if the
/// schema has a default for it. One that is in neither way has no value.
#[derive(Clone, Debug, Default)]
pub struct ArgumentSet {
    /// The names of the field's arguments, in the order the schema defines them.
    names: Arc<[Box<str>]>,
    /// What each has, beside its name.
    values: Box<[Option<Arc<Value>>]>,
}

impl ArgumentSet {
    /// The value of the argument named `name`. `None` if it has no value, or if the field
    /// has no such argument.
    pub fn get(&self, name: &str) -> Option<&Value> {
        let at = self.names.iter().position(|known| &**known == name)?;
        self.values[at].as_deref()
    }

    /// Every argument that has a value, in the order the schema defines them.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> + '_ {
        self.names.iter().zip(&self.values).filter_map(|(name, value)| Some((&**name, &**value.as_ref()?)))
    }
}

/// A set of what is given for arguments by their names, for whoever reads the arguments of something else
/// than a field: of a directive where it is applied.
impl FromIterator<(Box<str>, Value)> for ArgumentSet {
    fn from_iter<I: IntoIterator<Item = (Box<str>, Value)>>(arguments: I) -> Self {
        let (names, values): (Vec<Box<str>>, Vec<Option<Arc<Value>>>) = arguments.into_iter().map(|(name, value)| (name, Some(Arc::new(value)))).unzip();
        ArgumentSet { names: names.into(), values: values.into() }
    }
}

/// Where one argument's value comes from.
#[derive(Clone)]
pub(crate) enum Source {
    /// It is the same for every request: what the operation writes, or the schema's default,
    /// or nothing.
    Constant(Option<Arc<Value>>),
    /// The operation gives a variable for it.
    Variable {
        /// The name of the variable, without the `$`.
        name: Box<str>,
        /// What the schema has for the argument if the variable has no value.
        default: Option<Arc<Value>>,
        /// The argument's type as it is written, if it has no null.
        non_null: Option<Box<str>>,
    },
    /// The operation writes a list or an object with variables in it.
    Mixed { value: Arc<Input>, ty: TypeRef },
    /// The operation gives nothing for it, the object type's own field has no default for
    /// it, and its type, written here, has no null. An operation can be right and come to
    /// this: a selection written for an interface, whose field has a default that the
    /// object type's field lacks.
    Missing(Box<str>),
}

/// How the arguments of one field are made for a request, kept with the plan.
pub(crate) struct ArgumentRecipe {
    /// What a value with variables in it is made by.
    pub(crate) schema: Arc<Schema>,
    pub(crate) names: Arc<[Box<str>]>,
    pub(crate) sources: Box<[Source]>,
}

impl ArgumentRecipe {
    /// The arguments, if no request can change them: every one of them is the same for
    /// every request, and can be made.
    pub(crate) fn constant(&self) -> Option<ArgumentSet> {
        let constant = self.sources.iter().all(|source| matches!(source, Source::Constant(_)));
        constant.then(|| self.make_from(&VariableSet::EMPTY).ok()).flatten()
    }

    /// Makes the arguments for a request with these variables, or says why they cannot be
    /// made for it: the first thing wrong, with the name of the argument.
    fn make_from(&self, variables: &VariableSet) -> Result<ArgumentSet, String> {
        let wrong = |name: &str, problem: fmt::Arguments<'_>| format!("argument `{name}`: {problem}");
        let values = self.names.iter().zip(&self.sources).map(|(argument, source)| match source {
            Source::Constant(value) => Ok(value.clone()),
            Source::Variable { name, default, non_null } => match (variables.shared(name), non_null) {
                (Some(value), Some(ty)) if value.is_null() => Err(wrong(argument, format_args!("variable `${name}` is null, and `{ty}` cannot be null"))),
                (Some(value), _) => Ok(Some(value.clone())),
                (None, _) if default.is_some() => Ok(default.clone()),
                (None, Some(ty)) => Err(wrong(argument, format_args!("variable `${name}` has no value, and `{ty}` cannot be null"))),
                (None, None) => Ok(None),
            },
            Source::Mixed { value, ty } => match self.schema.coerce(&**value, *ty, &|name| variables.get(name)) {
                Ok(made) => Ok(made.map(Arc::new)),
                Err(mismatch) => Err(wrong(argument, format_args!("{}", mismatch.problem))),
            },
            Source::Missing(ty) => Err(wrong(argument, format_args!("no value is given, and `{ty}` cannot be null"))),
        });
        Ok(ArgumentSet { names: self.names.clone(), values: values.collect::<Result<_, _>>()? })
    }
}

impl Recipe for ArgumentRecipe {
    type Args = ArgumentSet;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<VariableSet>();
    }

    fn make(&self, context: &Context) -> Result<ArgumentSet, Failure> {
        // A request is not run without its variables: the engine has checked that they are
        // there.
        self.make_from(context.get::<VariableSet>().unwrap_or(&VariableSet::EMPTY)).map_err(Failure::from)
    }
}

impl Input {
    /// Whether a variable is anywhere in the value.
    pub(crate) fn has_variable(&self) -> bool {
        match self {
            Input::Variable(_) => true,
            Input::List(items) => items.iter().any(Input::has_variable),
            Input::Object(fields) => fields.iter().any(|(_, value)| value.has_variable()),
            _ => false,
        }
    }
}

/// The value as the language writes it.
impl fmt::Display for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Input::Variable(name) => write!(f, "${name}"),
            Input::Null => f.write_str("null"),
            Input::Int(text) | Input::Float(text) | Input::Enum(text) => f.write_str(text),
            Input::String(text) => manifold_syntax::write_string(f, text),
            Input::Boolean(value) => write!(f, "{value}"),
            Input::List(items) => {
                f.write_str("[")?;
                for (number, item) in items.iter().enumerate() {
                    if number > 0 {
                        f.write_str(", ")?;
                    }
                    item.fmt(f)?;
                }
                f.write_str("]")
            }
            Input::Object(fields) => {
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

impl<'a> manifold_schema::Input<'a> for &'a Input {
    fn shape(self) -> Shape<'a> {
        match self {
            Input::Variable(name) => Shape::Variable(name),
            Input::Null => Shape::Null,
            Input::Int(text) => Shape::Int(text),
            Input::Float(text) => Shape::Float(text),
            Input::String(_) => Shape::String,
            Input::Boolean(value) => Shape::Boolean(*value),
            Input::Enum(name) => Shape::Enum(name),
            Input::List(items) => Shape::List(items.len()),
            Input::Object(fields) => Shape::Object(fields.len()),
        }
    }

    fn string(self) -> Option<Cow<'a, str>> {
        match self {
            Input::String(text) => Some(Cow::Borrowed(text)),
            _ => None,
        }
    }

    fn item(self, index: usize) -> Option<Self> {
        match self {
            Input::List(items) => items.get(index),
            _ => None,
        }
    }

    fn field(self, index: usize) -> Option<(&'a str, Self)> {
        match self {
            Input::Object(fields) => fields.get(index).map(|(name, value)| (&**name, value)),
            _ => None,
        }
    }
}
