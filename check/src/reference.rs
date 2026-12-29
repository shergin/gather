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

use gather_engine::PathStep;

use crate::json::Value;
use crate::model::{Kind, Model, Node, Outcome, Type};

/// An error of the response.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub message: String,
    pub path: Vec<PathStep>,
}

/// What a response has to be.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    pub data: Value,
    pub errors: Vec<Failed>,
}

/// A violation on its way to the nearest nullable level. Its error is recorded.
struct Violation;

pub fn execute(model: &Model) -> Expected {
    let mut walk = Walk { model, path: Vec::new(), errors: Vec::new() };
    let data = walk.object(model.root, &model.data.node).unwrap_or(Value::Null);
    Expected { data, errors: walk.errors }
}

struct Walk<'m> {
    model: &'m Model,
    path: Vec<PathStep>,
    errors: Vec<Failed>,
}

impl Walk<'_> {
    fn object(&mut self, position: usize, node: &Node) -> Result<Value, Violation> {
        let position = &self.model.positions[position];
        let mut included = Vec::new();
        let mut members = Vec::new();
        for entry in &position.entries {
            let Some(when) = entry.when else { continue };
            if !when.holds(self.model.conditions) || included.contains(&entry.field) {
                continue;
            }
            included.push(entry.field);
            let field = &position.fields[entry.field];
            self.path.push(PathStep::Key(field.key.clone()));
            let value = self.value(&field.ty, 0, field.child, &node.outcomes[entry.field], &node.children[entry.field], false);
            self.path.pop();
            members.push((field.key.clone(), value?));
        }
        Ok(Value::Object(members))
    }

    /// The value at one level of a declared type. `children` are the objects that `outcome`
    /// names by number.
    fn value(&mut self, ty: &Type, level: usize, child: Option<usize>, outcome: &Outcome, children: &[crate::model::Obj], is_item: bool) -> Result<Value, Violation> {
        let nullable = !ty.non_null[level];
        let produced = match outcome {
            Outcome::Null if nullable => return Ok(Value::Null),
            Outcome::Null => self.fail(if is_item { "a non-null list item resolved to null" } else { "a non-null field resolved to null" }.to_owned()),
            Outcome::Error(message) => self.fail(message.clone()),
            Outcome::List(items) => {
                assert!(level < ty.depth(), "the model has a list where none is declared");
                self.list(ty, level + 1, child, items, children)
            }
            Outcome::Object(index) => {
                assert!(level == ty.depth(), "the model has an object where a list is declared");
                self.object(child.expect("the model has an object where a leaf is declared"), &children[*index].node)
            }
            Outcome::Int(value) => match (ty.kind, i32::try_from(*value)) {
                (Kind::Int, Err(_)) => self.fail(format!("Int cannot represent the value {value}")),
                _ => Ok(Value::Int(*value)),
            },
            Outcome::Float(value) if value.is_finite() => Ok(Value::Float(*value)),
            Outcome::Float(value) => self.fail(format!("Float cannot represent the value {value}")),
            Outcome::Str(value) => Ok(Value::Str(value.clone())),
            Outcome::Bool(value) => Ok(Value::Bool(*value)),
        };
        match produced {
            Err(Violation) if nullable => Ok(Value::Null),
            produced => produced,
        }
    }

    fn list(&mut self, ty: &Type, level: usize, child: Option<usize>, items: &[Outcome], children: &[crate::model::Obj]) -> Result<Value, Violation> {
        let mut values = Vec::new();
        for (index, item) in items.iter().enumerate() {
            self.path.push(PathStep::Index(index));
            let value = self.value(ty, level, child, item, children, true);
            self.path.pop();
            values.push(value?);
        }
        Ok(Value::List(values))
    }

    /// Records an error at the current path.
    fn fail(&mut self, message: String) -> Result<Value, Violation> {
        self.errors.push(Failed { message, path: self.path.clone() });
        Err(Violation)
    }
}
