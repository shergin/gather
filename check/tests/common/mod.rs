//! Models made by hand.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::sync::Arc;

use manifold_check::model::{Condition, Entry, Field, Kind, Links, Model, Node, Obj, Outcome, Position, Seen, Type};

/// A type with the levels in `marks`, the outermost first: `!` is non-null, `?` is nullable.
pub fn ty(kind: Kind, marks: &str) -> Type {
    Type { kind, non_null: marks.chars().map(|mark| mark == '!').collect() }
}

/// A position with the fields `f0`, `f1` and so on, each emitted once.
pub fn position(fields: &[(Type, Option<usize>)]) -> Position {
    let field = |(index, (ty, child)): (usize, &(Type, Option<usize>))| Field {
        key: format!("f{index}"),
        ty: ty.clone(),
        children: child.iter().copied().collect(),
        special: false,
        shared: false,
        doomed: None,
        links: Links::default(),
        argument: None,
        refuses: None,
        cost: 0,
        own: 0,
        rules: vec![],
        seen: Seen::default(),
    };
    Position {
        fields: fields.iter().enumerate().map(field).collect(),
        entries: (0..fields.len()).map(|field| Entry { field, when: Some(Condition::ALWAYS), adds: true }).collect(),
        rules: vec![],
    }
}

/// An object of position `position` that yields `fields`, each with its objects.
pub fn object(position: usize, fields: Vec<(Outcome, Vec<Obj>)>) -> Obj {
    let (outcomes, children) = fields.into_iter().unzip();
    Obj { node: Arc::new(Node { id: 0, position, outcomes, children, weight: 1 }), token: None }
}

/// A model whose root is position 0.
pub fn model(positions: Vec<Position>, conditions: u64, data: Obj) -> Model {
    Model {
        positions: Arc::new(positions),
        root: 0,
        conditions,
        variables: [0; 4],
        kept: 0,
        kinds: 0,
        repeats: false,
        loads: [0; 2],
        data,
        nodes: 1,
        shares: false,
        catalog: vec![],
        keys: vec![0],
        others: Arc::default(),
        enums: vec![],
        viewer: 0,
        guarded: vec![],
    }
}
