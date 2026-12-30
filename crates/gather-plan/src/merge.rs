//! Whether the fields that share a key can be merged: the specification's rule "Field
//! Selection Merging".
//!
//! Two fields under one key in one selection set end up as one value in the response, so
//! they have to agree. The rule has two halves, and each is checked for a selection set by
//! grouping its fields, never by comparing every pair:
//!
//! - *Shape.* Whatever objects they apply to, two fields under one key have to be of types
//!   of one shape: the same lists and non-nulls, and the same scalar or enum at the end. If
//!   they are of types with fields, what is selected of the two together has to hold to the
//!   same rule.
//! - *Sameness.* Two fields that can apply to one object have to be the same field with the
//!   same arguments, and what is selected of the two together has to hold to this rule. Two
//!   fields written in different object types never apply to one object.
//!
//! A selection set that was checked is not checked again, and neither is a merged one: the
//! sets a fragment brings are the same sets wherever the fragment is spread.

use std::collections::{BTreeMap, HashMap, HashSet};

use gather_schema::{Schema, TypeId, TypeKind, TypeRef};
use gather_syntax::Span;

use crate::error::Error;
use crate::operation::{FieldRecord, OperationSet, SelectionRecord};

/// A field with the type of the selection set it is written in.
type Member<'a> = (&'a FieldRecord, TypeId);

struct Merger<'a, 'e> {
    schema: &'a Schema,
    set: &'a OperationSet,
    errors: &'e mut Vec<Error>,
    work: &'e mut usize,
    max_errors: usize,
    /// The fields a conflict was reported at, so that one conflict is one error.
    reported: HashSet<(u32, u32)>,
}

/// Checks every selection set of `set`. Returns false if the work ran out before it was done.
pub(crate) fn check(schema: &Schema, set: &OperationSet, errors: &mut Vec<Error>, work: &mut usize, max_errors: usize) -> bool {
    let mut merger = Merger { schema, set, errors, work, max_errors, reported: HashSet::new() };
    // Every selection set by itself, and from there every set that merging makes. A merged
    // set is the list of the sets it is made of. The set of a fragment is not checked by
    // itself: its fields are among those of every set it is spread in.
    let mut spread = vec![false; set.sets.len()];
    for selection in &set.selections {
        if let SelectionRecord::Fragment(fragment) = selection {
            spread[fragment.set as usize] = true;
        }
    }
    let alone = |id: &u32| set.sets[*id as usize].parent.is_some() && !spread[*id as usize];
    let all: Vec<Vec<u32>> = (0..set.sets.len() as u32).filter(alone).map(|id| vec![id]).collect();
    for same in [false, true] {
        let mut seen: HashSet<Vec<u32>> = all.iter().cloned().collect();
        let mut open = all.clone();
        while let Some(sets) = open.pop() {
            let Some(merged) = merger.members(&sets).and_then(|members| merger.groups(members, same)) else {
                return false;
            };
            for merged in merged {
                if merged.len() > 1 && seen.insert(merged.clone()) {
                    open.push(merged);
                }
            }
        }
    }
    true
}

impl<'a> Merger<'a, '_> {
    fn wrong(&mut self, span: Span, message: String) {
        if self.reported.insert((span.start, span.end)) && self.errors.len() < self.max_errors {
            self.errors.push(Error::new(message).at(span));
        }
    }

    /// The fields of `sets`, with the fragments in them opened. `None` when the budget's
    /// work is used up.
    fn members(&mut self, sets: &[u32]) -> Option<Vec<Member<'a>>> {
        let set = self.set;
        let mut members = Vec::new();
        let mut seen: HashSet<u32> = sets.iter().copied().collect();
        let mut open = sets.to_vec();
        while let Some(id) = open.pop() {
            let record = &set.sets[id as usize];
            let Some(parent) = record.parent else { continue };
            for selection in &set.selections[record.selections.start as usize..record.selections.end as usize] {
                *self.work = self.work.checked_sub(1)?;
                match selection {
                    SelectionRecord::Field(field) => members.push((field, parent)),
                    SelectionRecord::Fragment(fragment) if seen.insert(fragment.set) => open.push(fragment.set),
                    SelectionRecord::Fragment(_) => {}
                }
            }
        }
        Some(members)
    }

    /// Checks the fields of one selection set, key by key, and returns the merged sets that
    /// have to be checked for it in turn: what is selected of the fields that share a key.
    /// `None` when the budget's work is used up.
    fn groups(&mut self, mut members: Vec<Member<'a>>, same: bool) -> Option<Vec<Vec<u32>>> {
        // In the order they are written, so that of two fields that conflict the later one
        // is reported, whichever way they were reached, and errors come in one order.
        members.sort_by_key(|(field, _)| field.span.start);
        let mut numbers: HashMap<&'a str, usize> = HashMap::new();
        let mut keys: Vec<(&'a str, Vec<Member<'a>>)> = Vec::new();
        for member in members {
            let key: &'a str = &member.0.key;
            let number = *numbers.entry(key).or_insert_with(|| {
                keys.push((key, Vec::new()));
                keys.len() - 1
            });
            keys[number].1.push(member);
        }
        let mut merged = Vec::new();
        for (key, fields) in keys {
            if fields.len() == 1 {
                continue;
            }
            let classes = match same {
                false => {
                    self.shapes(key, &fields);
                    vec![fields]
                }
                true => {
                    let classes = self.classes(fields);
                    for class in &classes {
                        self.sameness(key, class);
                    }
                    classes
                }
            };
            for class in classes {
                // A field written in a type that is no object is in the class of every
                // object type, so the classes together can be more than the fields.
                *self.work = self.work.checked_sub(class.len())?;
                let mut inner: Vec<u32> = class.iter().filter_map(|(field, _)| field.set).collect();
                inner.sort_unstable();
                inner.dedup();
                merged.push(inner);
            }
        }
        Some(merged)
    }

    /// The fields under one key that can apply to one object, as classes: those written in
    /// one object type, each time with all those written in a type that is not an object.
    fn classes(&self, fields: Vec<Member<'a>>) -> Vec<Vec<Member<'a>>> {
        let is_object = |parent: TypeId| self.schema.type_definition(parent).kind() == TypeKind::Object;
        // One pass sorts the fields by the object type they are written in. Those written
        // in a type that is no object go with each.
        let mut objects: BTreeMap<TypeId, Vec<Member<'a>>> = BTreeMap::new();
        let mut others: Vec<Member<'a>> = Vec::new();
        for &member in &fields {
            match is_object(member.1) {
                true => objects.entry(member.1).or_default().push(member),
                false => others.push(member),
            }
        }
        if objects.len() <= 1 {
            return vec![fields];
        }
        let mut classes: Vec<Vec<Member<'a>>> = objects.into_values().collect();
        for class in &mut classes {
            class.extend(&others);
            class.sort_by_key(|(field, _)| field.span.start);
        }
        // The classes in the order of their first fields, as the fields are in.
        classes.sort_by_key(|class| class[0].0.span.start);
        classes
    }

    /// The types of the fields under one key have to be of one shape.
    fn shapes(&mut self, key: &str, fields: &[Member<'a>]) {
        let schema = self.schema;
        let ty = |field: &FieldRecord| schema.field(field.definition).ty();
        let first = ty(fields[0].0);
        for &(field, _) in &fields[1..] {
            if !same_shape(schema, first, ty(field)) {
                let message = format!(
                    "the fields under `{key}` cannot be merged: one is of type `{}`, and this one of type `{}`",
                    schema.written(first),
                    schema.written(ty(field))
                );
                self.wrong(field.span, message);
            }
        }
    }

    /// Fields under one key that can apply to one object have to be the same field with the
    /// same arguments.
    fn sameness(&mut self, key: &str, fields: &[Member<'a>]) {
        let schema = self.schema;
        let name = |field: &FieldRecord| schema.field(field.definition).name();
        let first = fields[0].0;
        for &(field, _) in &fields[1..] {
            if name(first) != name(field) {
                let message = format!(
                    "the fields under `{key}` cannot be merged: one is `{}`, and this one is `{}`; give one of them another alias",
                    name(first),
                    name(field)
                );
                self.wrong(field.span, message);
            } else if !self.same_arguments(first, field) {
                let message =
                    format!("the fields under `{key}` cannot be merged: `{}` is given other arguments here; give one of them an alias", name(field));
                self.wrong(field.span, message);
            }
        }
    }

    /// Whether two selections of a field give it the same arguments. They may be of the
    /// field as two types have it, so arguments are told by name.
    fn same_arguments(&self, a: &FieldRecord, b: &FieldRecord) -> bool {
        let (schema, set) = (self.schema, self.set);
        let arguments = |field: &FieldRecord| &set.arguments[field.arguments.start as usize..field.arguments.end as usize];
        let name = |argument: &crate::Argument| schema.input_value(argument.definition()).name();
        let (a, b) = (arguments(a), arguments(b));
        a.len() == b.len() && a.iter().all(|argument| b.iter().any(|other| name(other) == name(argument) && other.value().same(argument.value())))
    }
}

/// Whether two types have the same lists and non-nulls, and at the end either the same
/// scalar or enum, or both a type with fields.
fn same_shape(schema: &Schema, a: TypeRef, b: TypeRef) -> bool {
    let wrappers = a.depth() == b.depth() && (0..=a.depth()).all(|level| a.nullable(level) == b.nullable(level));
    let (named_a, named_b) = (schema.type_definition(a.named()), schema.type_definition(b.named()));
    wrappers && match named_a.is_leaf() || named_b.is_leaf() {
        true => named_a.id() == named_b.id(),
        false => true,
    }
}
