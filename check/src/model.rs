//! What a case asks for and what its data is, in the checker's own terms.
//!
//! A model says nothing of how a field is computed. [`Model::read`] makes one from the bytes of a
//! case, all data included: what a field yields for an object is looked up in the object's
//! [`Node`], by kernels and by the reference executor alike, and nothing in it changes while a
//! request runs.

use std::fmt;
use std::sync::Arc;

use gather_engine::{Ty, When};

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::rig::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Str,
    Bool,
    /// A custom scalar whose values are integers of any size.
    Long,
    Object,
}

/// A declared type: a named type under list wrappers.
#[derive(Clone, Debug, PartialEq)]
pub struct Type {
    pub kind: Kind,
    /// Whether each level is non-null, the outermost first. The last one is the named type.
    pub non_null: Vec<bool>,
}

impl Type {
    /// The number of list wrappers.
    pub fn depth(&self) -> usize {
        self.non_null.len() - 1
    }

    /// The same type in the engine's terms.
    pub fn ty(&self) -> Ty {
        let named = match self.kind {
            Kind::Int => Ty::INT,
            Kind::Float => Ty::FLOAT,
            Kind::Str => Ty::STRING,
            Kind::Bool => Ty::BOOLEAN,
            Kind::Long => Ty::SCALAR,
            Kind::Object => Ty::OBJECT,
        };
        let marked = |ty: Ty, non_null: bool| if non_null { ty.non_null() } else { ty };
        let (last, lists) = self.non_null.split_last().expect("a type has a level");
        lists.iter().rev().fold(marked(named, *last), |ty, non_null| marked(ty.list(), *non_null))
    }
}

/// The condition of one occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    pub always: bool,
    /// Any of these conditions of the request.
    pub any_of: u64,
}

impl Condition {
    pub const ALWAYS: Condition = Condition { always: true, any_of: 0 };

    pub fn holds(self, conditions: u64) -> bool {
        self.always || self.any_of & conditions != 0
    }

    /// The same condition in the engine's terms.
    pub fn when(self) -> When {
        let start = if self.always { When::ALWAYS } else { When::NEVER };
        (0..63).filter(|bit| self.any_of >> bit & 1 == 1).fold(start, |when, bit| when.or(When::bit(bit)))
    }
}

pub struct Field {
    pub key: String,
    pub ty: Type,
    /// The position its objects go to.
    pub child: Option<usize>,
    /// Whether items of its lists of objects may fail. Only an effect can say so.
    pub failing_items: bool,
}

/// A step in the making of an emission list.
pub struct Entry {
    pub field: usize,
    /// `None` where a hidden field was added: it has no occurrence there.
    pub when: Option<Condition>,
    /// Whether the field is added to the plan here. Otherwise this is one more occurrence.
    pub adds: bool,
}

#[derive(Default)]
pub struct Position {
    pub fields: Vec<Field>,
    pub entries: Vec<Entry>,
}

impl Position {
    /// Whether any occurrence of `field` has a condition that holds.
    pub fn runs(&self, field: usize, conditions: u64) -> bool {
        self.entries.iter().any(|entry| entry.field == field && entry.when.is_some_and(|when| when.holds(conditions)))
    }

    /// Whether `field` runs for any request at all.
    pub fn may_run(&self, field: usize) -> bool {
        self.entries.iter().any(|entry| entry.field == field && entry.when.is_some_and(|when| when.always || when.any_of != 0))
    }
}

/// What a field yields for one object.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Null,
    Error(String),
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    List(Vec<Outcome>),
    /// An object: its index among the field's children in [`Node::children`].
    Object(usize),
}

/// The data of one object.
pub struct Node {
    /// Different for every object of a model.
    pub id: usize,
    pub position: usize,
    /// By field of the position.
    pub outcomes: Vec<Outcome>,
    /// The objects of each field, side by side.
    pub children: Vec<Vec<Obj>>,
}

/// An object as kernels are given it: the row type of every position. A copy that a kernel makes
/// has a token, which tells when it is dropped.
pub struct Obj {
    pub node: Arc<Node>,
    pub token: Option<Token>,
}

pub struct Model {
    pub positions: Vec<Position>,
    pub root: usize,
    pub conditions: u64,
    pub data: Obj,
    /// The number of objects.
    pub nodes: usize,
}

impl Model {
    /// The most fields a position has.
    pub const MOST_FIELDS: usize = 24;

    pub fn read(choices: &mut Choices<'_>) -> Model {
        let conditions = {
            let byte = u64::from(choices.byte());
            // Four low conditions and the highest one there is.
            byte & 0xf | (byte >> 4 & 1) << 62
        };
        let mut reader = Reader {
            rates: Rates {
                non_null: choices.pick(&[0, 40, 100, 200]),
                null: choices.pick(&[0, 4, 24, 80]),
                error: choices.pick(&[0, 3, 12, 50]),
                condition: choices.pick(&[0, 30, 90]),
            },
            choices,
            positions: Vec::new(),
            nodes: 0,
            values: 0,
        };
        let root = reader.position(0);
        let node = reader.node(root);
        let (positions, nodes) = (reader.positions, reader.nodes);
        if nodes >= 100 {
            hit(Point::ManyNodes);
        }
        Model { positions, root, conditions, data: Obj { node, token: None }, nodes }
    }
}

/// How often things happen in one case, as numbers of bytes out of 256.
#[derive(Clone, Copy)]
struct Rates {
    non_null: u8,
    null: u8,
    error: u8,
    condition: u8,
}

struct Reader<'c, 'b> {
    choices: &'c mut Choices<'b>,
    rates: Rates,
    positions: Vec<Position>,
    nodes: usize,
    /// The number of outcomes made so far.
    values: usize,
}

const DEEPEST_POSITION: usize = 4;
const MOST_POSITIONS: usize = 10;
/// Past these many objects or outcomes, lists are empty.
const ENOUGH_NODES: usize = 500;
const ENOUGH_VALUES: usize = 4000;

/// Integers at the edges of their length and of their range.
const INTS: [i64; 16] = [9, 10, -1, -9, -10, 99, 100, 999, 1000, 65535, 99_999_999, 100_000_000, 2_147_483_647, 2_147_483_646, -2_147_483_648, -2_147_483_647];
/// Integers that no `Int` can be.
const LONGS: [i64; 8] = [2_147_483_648, -2_147_483_649, 4_294_967_296, -4_294_967_296, 9_007_199_254_740_993, i64::MAX, i64::MIN, i64::MIN + 1];
const FLOATS: [f64; 20] = [
    -0.0,
    0.1,
    1.0 / 3.0,
    5e-324,
    f64::MIN_POSITIVE,
    2.225_073_858_507_201e-308,
    f64::MAX,
    f64::MIN,
    f64::EPSILON,
    1e15,
    1e16,
    1e17,
    1e20,
    1e21,
    1e22,
    1e-5,
    1e-7,
    123_456_789_012_345_680.0,
    9_007_199_254_740_993.0,
    -1.5e300,
];

impl Reader<'_, '_> {
    /// Makes a position and those below it, and returns its number. A position is added when it
    /// is complete, so one that is found in the list has no path to the one being made.
    fn position(&mut self, depth: usize) -> usize {
        let mut position = Position::default();
        let count = match self.choices.byte() {
            0 => 0,
            byte if byte < 248 => usize::from(byte % 13).div_ceil(2),
            byte => 8 + usize::from(byte - 248) * 2,
        };
        for index in 0..count.min(Model::MOST_FIELDS) {
            let field = self.field(depth, index);
            position.fields.push(field);
            let hidden = self.choices.odds(self.rates.condition / 6);
            let when = if hidden {
                hit(Point::Hidden);
                None
            } else {
                Some(self.condition())
            };
            position.entries.push(Entry { field: index, when, adds: true });
            if self.choices.odds(self.rates.condition / 2) {
                hit(Point::Repeated);
                let entry = Entry { field: self.choices.below(index + 1), when: Some(self.condition()), adds: false };
                position.entries.push(entry);
            }
        }
        self.positions.push(position);
        self.positions.len() - 1
    }

    fn condition(&mut self) -> Condition {
        if !self.choices.odds(self.rates.condition) {
            return Condition::ALWAYS;
        }
        hit(Point::Conditional);
        let byte = u64::from(self.choices.byte());
        let any_of = byte & 0xf | (byte >> 4 & 1) << 62;
        // Now and then a condition that is always true and names bits as well.
        Condition { always: byte >> 5 == 7, any_of }
    }

    fn field(&mut self, depth: usize, index: usize) -> Field {
        let key = if self.choices.odds(6) { format!("{}{index}", self.text()) } else { format!("f{index}") };
        let kind = match self.choices.byte() % 12 {
            0 | 1 => Kind::Int,
            2 => Kind::Float,
            3 => Kind::Str,
            4 => Kind::Bool,
            5 => Kind::Long,
            _ if depth >= DEEPEST_POSITION => Kind::Int,
            _ => Kind::Object,
        };
        let lists = match (kind, self.choices.byte()) {
            // The engine has no lists of lists of objects.
            (Kind::Object, byte) => usize::from(byte % 2),
            (_, byte) if byte < 150 => 0,
            (_, byte) if byte < 220 => 1,
            (_, byte) if byte < 250 => 2 + usize::from(byte % 2),
            (_, byte) => 4 + usize::from(byte % 4),
        };
        let non_null: Vec<bool> = (0..=lists).map(|_| self.choices.odds(self.rates.non_null)).collect();
        if non_null.contains(&true) {
            hit(Point::NonNull);
        }
        let mut failing_items = false;
        let mut child = None;
        if kind == Kind::Object {
            hit(if lists == 0 { Point::NestedObject } else { Point::ObjectList });
            failing_items = lists > 0 && self.choices.odds(self.rates.error);
            child = Some(if !self.positions.is_empty() && (self.positions.len() >= MOST_POSITIONS || self.choices.odds(50)) {
                hit(Point::SharedPosition);
                self.choices.below(self.positions.len())
            } else {
                self.position(depth + 1)
            });
        } else {
            match lists {
                0 => {}
                1 => hit(Point::LeafList),
                2 | 3 => hit(Point::NestedList),
                _ => hit(Point::DeepType),
            }
        }
        Field { key, ty: Type { kind, non_null }, child, failing_items }
    }

    fn node(&mut self, position: usize) -> Arc<Node> {
        let id = self.nodes;
        self.nodes += 1;
        let count = self.positions[position].fields.len();
        let mut outcomes = Vec::with_capacity(count);
        let mut children = Vec::with_capacity(count);
        for index in 0..count {
            let field = &self.positions[position].fields[index];
            let shape = Shape { kind: field.ty.kind, lists: field.ty.depth(), child: field.child, failing_items: field.failing_items };
            let mut objects = Vec::new();
            outcomes.push(self.outcome(shape, id, false, &mut objects));
            children.push(objects);
        }
        Arc::new(Node { id, position, outcomes, children })
    }

    fn outcome(&mut self, shape: Shape, id: usize, is_item: bool, objects: &mut Vec<Obj>) -> Outcome {
        self.values += 1;
        if self.choices.odds(self.rates.null) {
            hit(Point::NullOutcome);
            return Outcome::Null;
        }
        if (!is_item || shape.failing_items || shape.kind != Kind::Object) && self.choices.odds(self.rates.error) {
            hit(if is_item { Point::ErrorItem } else { Point::ErrorOutcome });
            return Outcome::Error(self.message());
        }
        if shape.lists > 0 {
            return Outcome::List(self.items(Shape { lists: shape.lists - 1, ..shape }, id, objects));
        }
        match shape.kind {
            Kind::Object => {
                if self.nodes >= 3 * ENOUGH_NODES {
                    return Outcome::Null;
                }
                let node = self.node(shape.child.expect("a field of objects has a child position"));
                objects.push(Obj { node, token: None });
                Outcome::Object(objects.len() - 1)
            }
            Kind::Int if self.choices.odds(self.rates.error) => {
                hit(Point::IntRange);
                Outcome::Int(self.choices.pick(&LONGS))
            }
            Kind::Int => Outcome::Int(self.int(id)),
            Kind::Long => Outcome::Int(match self.choices.byte() % 4 {
                0 | 1 => self.int(id),
                2 => self.choices.pick(&LONGS),
                _ => self.choices.word() as i64,
            }),
            Kind::Float if self.choices.odds(self.rates.error) => {
                hit(Point::NotFinite);
                Outcome::Float(self.choices.pick(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY]))
            }
            Kind::Float => Outcome::Float(self.float()),
            Kind::Str => Outcome::Str(if self.choices.byte() % 4 == 1 { format!("n{id}") } else { self.text() }),
            Kind::Bool => Outcome::Bool(self.choices.byte() % 2 == 1),
        }
    }

    fn items(&mut self, item: Shape, id: usize, objects: &mut Vec<Obj>) -> Vec<Outcome> {
        let count = match self.choices.byte() {
            byte if byte < 235 => usize::from(byte % 5),
            byte if byte < 250 => 5 + usize::from(byte - 235),
            _ => 17 + usize::from(self.choices.byte()),
        };
        let enough = self.nodes >= ENOUGH_NODES || self.values >= ENOUGH_VALUES;
        let count = if enough { 0 } else { count };
        if count >= 17 {
            hit(Point::LongList);
        }
        // A long list repeats the decisions of its first items, so that it does not use up the
        // bytes of the case.
        const PATTERN: usize = 4;
        let mut starts = [0; PATTERN];
        let mut items = Vec::with_capacity(count);
        for start in starts.iter_mut().take(count) {
            *start = self.choices.taken();
            items.push(self.outcome(item, id, true, objects));
        }
        let end = self.choices.taken();
        for index in PATTERN..count {
            self.choices.go_to(starts[index % PATTERN]);
            items.push(self.outcome(item, id, true, objects));
        }
        self.choices.go_to(end);
        items
    }

    fn int(&mut self, id: usize) -> i64 {
        match self.choices.byte() % 8 {
            0 => 0,
            1 | 2 => i64::from(self.choices.byte() as i8),
            3 | 4 => id as i64,
            5 | 6 => self.choices.pick(&INTS),
            _ => i64::from(self.choices.word() as i32),
        }
    }

    fn float(&mut self) -> f64 {
        match self.choices.byte() % 5 {
            0 => 0.0,
            1 => f64::from(self.choices.byte() as i8) / 4.0,
            2 | 3 => self.choices.pick(&FLOATS),
            _ => {
                let any = f64::from_bits(self.choices.word());
                if any.is_finite() { any } else { 1.0 }
            }
        }
    }

    fn text(&mut self) -> String {
        let form = self.choices.byte();
        let length = match form % 16 {
            0 => return String::new(),
            1..=11 => 1 + usize::from(form % 5),
            12..=14 => 6 + usize::from(form >> 4),
            _ => 40 + usize::from(form >> 4) * 20,
        };
        // Past this length the characters repeat, as the items of a long list do.
        let pattern: Vec<char> = (0..length.min(12)).map(|_| self.character()).collect();
        (0..length).map(|at| pattern[at % pattern.len()]).collect()
    }

    fn character(&mut self) -> char {
        match self.choices.byte() {
            byte @ 0..=159 => char::from(b'a' + byte % 26),
            byte @ 160..=207 => char::from(byte % 33 + if byte % 33 == 32 { 95 } else { 0 }),
            byte @ 208..=231 => ['"', '\\', '/', '<', ' ', '\'', '{', ','][usize::from(byte % 8)],
            byte => ['é', 'ß', '\u{80}', '\u{7ff}', '\u{800}', '\u{2028}', '\u{fffd}', '\u{ffff}', '😀', '\u{10ffff}', '漢', '\u{85}'][usize::from(byte % 12)],
        }
    }

    fn message(&mut self) -> String {
        if self.choices.odds(40) { self.text() } else { format!("e{}", self.choices.byte() % 16) }
    }
}

/// What the outcomes at one level of a field look like.
#[derive(Clone, Copy)]
struct Shape {
    kind: Kind,
    lists: usize,
    child: Option<usize>,
    failing_items: bool,
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.when().fmt(f)
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, position) in self.positions.iter().enumerate() {
            writeln!(f, "position {index}{}", if index == self.root { ", the root" } else { "" })?;
            for field in &position.fields {
                write!(f, "  {:?}: {} ({:?})", field.key, field.ty.ty(), field.ty.kind)?;
                if let Some(child) = field.child {
                    write!(f, " -> position {child}")?;
                }
                writeln!(f)?;
            }
            let entries = position.entries.iter().map(|entry| {
                let key = &position.fields[entry.field].key;
                match entry.when {
                    None => format!("({key:?} hidden)"),
                    Some(Condition::ALWAYS) => format!("{key:?}"),
                    Some(when) => format!("{key:?} if {when}"),
                }
            });
            writeln!(f, "  emits {}", entries.collect::<Vec<_>>().join(", "))?;
        }
        writeln!(f, "data")?;
        self.print_node(f, &self.data.node, 1)
    }
}

/// How many lines of data a report shows.
const MOST_OBJECTS: usize = 60;

impl Model {
    fn print_node(&self, f: &mut fmt::Formatter<'_>, node: &Node, indent: usize) -> fmt::Result {
        if node.id == MOST_OBJECTS {
            writeln!(f, "  ... ({} objects)", self.nodes)?;
        }
        if node.id >= MOST_OBJECTS {
            return Ok(());
        }
        let pad = "  ".repeat(indent);
        writeln!(f, "{pad}object #{} at position {}", node.id, node.position)?;
        for (index, outcome) in node.outcomes.iter().enumerate() {
            writeln!(f, "{pad}  {:?} = {outcome:?}", self.positions[node.position].fields[index].key)?;
            for child in &node.children[index] {
                self.print_node(f, &child.node, indent + 2)?;
            }
        }
        Ok(())
    }
}
