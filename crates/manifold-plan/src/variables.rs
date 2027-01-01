//! The variables of one request: what it gives for them, made into values of the types the
//! operation defines them with.

use std::collections::HashMap;
use std::sync::Arc;

use manifold_schema::{Json, Schema, Value};

use crate::error::{Error, ErrorList};
use crate::json;
use crate::operation::VariableDefinition;

/// The values of an operation's variables for one request, each a value of the type the
/// operation defines the variable with ([`Schema::coerce`] says in what form).
///
/// A variable is in the set if the request gave it a value, null included, or if its
/// definition has a default. One that is in neither way has no value, which is not the
/// same as null: an argument it is given for takes its own default.
///
/// A set is made for the operation that is to run, before anything runs: what is wrong with
/// a request's variables is wrong with the request. It then goes into the request's
/// context, where what makes the arguments of fields finds it.
///
/// ```
/// use manifold_plan::{Budget, OperationSet, VariableSet};
/// use manifold_schema::Schema;
///
/// let schema: Schema = "type Query { users(first: Int = 10, after: ID): [String] }".parse().unwrap();
/// let document = "query ($first: Int = 5, $after: ID) { users(first: $first, after: $after) }".parse().unwrap();
/// let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap();
/// let operation = set.operation(None).unwrap();
///
/// let variables = VariableSet::read(&schema, operation.variables(), r#"{ "after": 7 }"#).unwrap();
/// assert_eq!(variables.get("first").unwrap().as_i32(), Some(5));
/// assert_eq!(variables.get("after").unwrap().as_str(), Some("7"));
///
/// let errors = VariableSet::read(&schema, operation.variables(), r#"{ "first": "many" }"#).unwrap_err();
/// assert_eq!(errors[0].message(), "variable `$first`: `\"many\"` is not a value of `Int`: a string is not a value of `Int`");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableSet {
    /// In the order of their names. A value is shared with the arguments it is given for.
    values: Vec<(Box<str>, Arc<Value>)>,
}

impl VariableSet {
    /// How deep the value of a variable may nest: a list in a list is two deep. A request
    /// that gives a deeper one is refused.
    pub const MAX_DEPTH: usize = Value::MAX_DEPTH;

    /// Reads what a request gives for its variables, the text of a JSON object or of
    /// `null`, and makes of it the values of the variables that `definitions` defines: the
    /// variables of the operation that is to run ([`Operation::variables`],
    /// [`OperationPlan::variables`]). Every error comes back, one for each variable that
    /// something is wrong with, said of where the variable is defined.
    ///
    /// A request that gives no variables gives `null`, or `{}`: the set is still to be
    /// made, since it is where the defaults of the operation's variables come in.
    ///
    /// [`Operation::variables`]: crate::Operation::variables
    /// [`OperationPlan::variables`]: crate::OperationPlan::variables
    ///
    /// A member of the object that is no variable of the operation is passed over. One that
    /// comes twice is refused. A number is an integer if it has no fraction, however it is
    /// written: `1.0` and `1e2` are values of `Int`. That goes by its digits, which are
    /// kept. (An exponent that would write a number out longer than 400 digits is not
    /// written out, and the number is then no integer.)
    ///
    /// Text that is not JSON is one error, which says the line and column of the text where
    /// the reading stopped: at what is wrong, or just past it.
    ///
    /// The work is in proportion to the text, and to what the schema's defaults add for
    /// each input object in it ([`Schema::MAX_DEFAULT_SIZE`] bounds that for one). The
    /// length of the text is the caller's to bound.
    pub fn read(schema: &Schema, definitions: &[VariableDefinition], json: &str) -> Result<VariableSet, ErrorList> {
        let wrong = |problem: String| ErrorList::new(vec![Error::new(problem)]);
        // The object is a level over the values in it.
        let given = match json::read(json, VariableSet::MAX_DEPTH + 1) {
            Ok(Value::Object(given)) => given,
            Ok(Value::Null) => Vec::new(),
            Ok(_) => return Err(wrong("the variables of a request are a JSON object".to_owned())),
            Err(json::Wrong { problem, location }) => {
                let (line, column) = (location.line, location.column);
                return Err(wrong(match problem {
                    Some(problem) => format!("the variables of the request are not JSON: {problem}, at line {line}, column {column}"),
                    None => format!("a variable of the request nests deeper than {} levels, at line {line}, column {column}", VariableSet::MAX_DEPTH),
                }));
            }
        };
        VariableSet::coerce(schema, definitions, &given)
    }

    /// The same as [`read`](VariableSet::read), for values that are read already: `given`
    /// has the name of each variable without the `$`, and its value as JSON would give it,
    /// with a string where an enum value is meant.
    pub fn coerce(schema: &Schema, definitions: &[VariableDefinition], given: &[(Box<str>, Value)]) -> Result<VariableSet, ErrorList> {
        let mut errors = Vec::new();
        let mut values: Vec<(Box<str>, Arc<Value>)> = Vec::with_capacity(definitions.len());
        // What is given under each name: the first, and whether there is another.
        let mut by_name: HashMap<&str, (&Value, bool)> = HashMap::with_capacity(given.len());
        for (name, value) in given {
            by_name.entry(name).and_modify(|(_, twice)| *twice = true).or_insert((value, false));
        }
        for definition in definitions {
            let name = definition.name();
            let wrong = |problem: std::fmt::Arguments<'_>| Error::new(format!("variable `${name}`{problem}")).placed(definition.span(), definition.location());
            let made = match (by_name.get(name), definition.default_value()) {
                (Some((_, true)), _) => Err(wrong(format_args!(" is given twice"))),
                (Some((value, false)), _) => match schema.coerce(Json(value), definition.ty(), &|_| None) {
                    Ok(made) => Ok(made),
                    Err(mismatch) => {
                        // A value can be as long as the request, and a message should not be.
                        let mut shown = value.to_string();
                        if let Some((cut, _)) = shown.char_indices().nth(60) {
                            shown.truncate(cut);
                            shown.push_str("...");
                        }
                        Err(wrong(format_args!(": `{shown}` is not a value of `{}`: {}", schema.written(definition.ty()), mismatch.problem)))
                    }
                },
                (None, Some(default)) => match schema.coerce(default, definition.ty(), &|_| None) {
                    Ok(made) => Ok(made),
                    Err(mismatch) => Err(wrong(format_args!(" has a default that is not a value of `{}`: {}", schema.written(definition.ty()), mismatch.problem))),
                },
                (None, None) if !definition.ty().is_nullable() => Err(wrong(format_args!(" of type `{}` is given no value", schema.written(definition.ty())))),
                (None, None) => Ok(None),
            };
            match made {
                Ok(Some(value)) => values.push((name.into(), Arc::new(value))),
                Ok(None) => {}
                Err(error) => errors.push(error),
            }
        }
        if !errors.is_empty() {
            return Err(ErrorList::new(errors));
        }
        values.sort_by(|(a, _), (b, _)| a.cmp(b));
        Ok(VariableSet { values })
    }

    /// The value of the variable named `name`, without the `$`. `None` if it has no value.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.shared(name).map(|value| &**value)
    }

    pub(crate) fn shared(&self, name: &str) -> Option<&Arc<Value>> {
        let at = self.values.binary_search_by(|(known, _)| (**known).cmp(name)).ok()?;
        Some(&self.values[at].1)
    }

    /// No variables: what a request gives if it gives none, for an operation that defines
    /// none or has a default for each.
    pub(crate) const EMPTY: VariableSet = VariableSet { values: Vec::new() };

    /// Every variable that has a value, in the order of the names.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> + '_ {
        self.values.iter().map(|(name, value)| (&**name, &**value))
    }
}
