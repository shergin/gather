//! What a case asks for and what its data is, in the checker's own terms.
//!
//! A model says nothing of how a field is computed. [`Model::read`] makes one from the bytes of a
//! case, all data included: what a field yields for an object is looked up in the object's
//! [`Node`], by kernels and by the reference executor alike, and nothing in it changes while a
//! request runs.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use manifold_engine::{ErrorKind, ObjectId, PathStep, Ty, When};

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::json::{self, Value};
use crate::reference;
use crate::rig::Token;
use crate::typed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Str,
    Bool,
    /// Strings, and integers of any size, which are written as strings.
    Id,
    /// A custom scalar whose values are leaves of every kind.
    Custom,
    /// A custom scalar whose values are any JSON.
    Any,
    /// The names of the values of an enum.
    Enum(Enum),
    /// Objects that a kernel delivers as JSON text, at a field without a position for them.
    Whole,
    Object,
}

/// An enum: its name, and the names of its values in the order in which they are declared.
#[derive(Debug, PartialEq, Eq)]
pub struct Enumerated {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

/// The enums that a plan may declare. Some have values in common, one has a value twice, one has names
/// that JSON has to escape or that a message would cut, and one has none at all.
pub const ENUMS: [Enumerated; 7] = [
    Enumerated { name: "Color", values: &["RED", "GREEN", "BLUE"] },
    Enumerated { name: "Mood", values: &["CALM", "BLUE", "red", "BLUE", "RED_"] },
    Enumerated { name: "One", values: &["ONE"] },
    Enumerated { name: "Digit", values: &["ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE"] },
    Enumerated { name: "Odd", values: &["", "a\"b\\", "漢字", "A_NAME_OF_MORE_THAN_THE_FORTY_CHARACTERS_THAT_A_MESSAGE_QUOTES", "\n"] },
    Enumerated { name: "Never", values: &[] },
    // Another one of the same name.
    Enumerated { name: "Color", values: &["PINK", "GREEN"] },
];

/// Strings that few of the enums have, or none.
const LACKED: [&str; 10] = [
    "PINK",
    "red",
    "RED ",
    "RE",
    "REDD",
    "",
    "ONE",
    "THIS_ONE_HAS_THE_FORTY_CHARACTERS_QUOTED",
    "THIS_ONE_HAS_FORTY_ONE_OF_THEM_WHICH_IS_1",
    "é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀é漢😀",
];

/// One of the enums that a plan declares.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Enum {
    /// Its place among those of the plan.
    pub place: usize,
    pub of: &'static Enumerated,
}

/// Its values are printed with the model.
impl fmt::Debug for Enum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.place)
    }
}

/// A declared type: a named type under list wrappers.
#[derive(Clone, Debug, PartialEq)]
pub struct Type {
    pub kind: Kind,
    /// Whether each level is non-null, the outermost first. The last one is the named type.
    pub non_null: Vec<bool>,
}

impl Kind {
    /// Whether a leaf like `outcome` may be written where the kind is declared. Which strings an enum
    /// takes is another question.
    pub fn takes(self, outcome: &Outcome) -> bool {
        use Kind::*;
        match outcome {
            Outcome::Str(_) => matches!(self, Str | Id | Custom | Any | Enum(_)),
            Outcome::Int(_) => matches!(self, Int | Float | Id | Custom | Any),
            Outcome::Float(_) => matches!(self, Float | Custom | Any),
            Outcome::Bool(_) => matches!(self, Bool | Custom | Any),
            _ => false,
        }
    }
}

impl Type {
    /// The number of list wrappers.
    pub fn depth(&self) -> usize {
        self.non_null.len() - 1
    }

    /// The same type in the engine's terms. `enums` are the types of the plan's enums.
    pub fn ty(&self, enums: &[Ty]) -> Ty {
        let named = match self.kind {
            Kind::Int => Ty::INT,
            Kind::Float => Ty::FLOAT,
            Kind::Str => Ty::STRING,
            Kind::Bool => Ty::BOOLEAN,
            Kind::Id => Ty::ID,
            Kind::Custom | Kind::Any => Ty::SCALAR,
            Kind::Enum(one) => enums[one.place],
            Kind::Object | Kind::Whole => Ty::OBJECT,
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

impl Links {
    /// Whether nothing links the field with others.
    pub fn stand_alone(&self) -> bool {
        self.provided_by.is_none() && self.needs.is_empty() && !self.provides
    }
}

#[derive(Default)]
pub struct Links {
    /// The effect that reports the field in the same call as its own.
    pub provided_by: Option<usize>,
    /// What the field's effect needs, for a field that is not provided.
    pub needs: Vec<usize>,
    /// Whether the effect of another field needs this one.
    pub needed: bool,
    /// Whether the field's effect provides others.
    pub provides: bool,
}

pub struct Field {
    pub key: String,
    pub ty: Type,
    /// The positions its objects go to: one per object type if it is of an abstract type.
    pub children: Vec<usize>,
    /// Whether an effect may leave rows of it unreported.
    pub special: bool,
    /// Whether its objects are rows that it shares with others.
    pub shared: bool,
    /// The message with which it fails for every object, if it does.
    pub doomed: Option<Failing>,
    pub links: Links,
    pub argument: Option<Argument>,
    /// If the argument is a variable: its recipe fails for a request whose variable leaves this when
    /// it is divided by 2. `None` for a recipe that never fails.
    pub refuses: Option<i64>,
    /// How many points the plan says that the field costs for every parent, if an effect resolves it.
    pub cost: u32,
    /// How many points for every parent a kernel of the checker charges by itself, or its batcher.
    pub own: u32,
    /// What stands before it, in the order in which the plan is given it. Those about the request are
    /// asked first. A field that is provided has none about its object.
    pub rules: Vec<Rule>,
    pub seen: Seen,
}

/// Where the argument of a field comes from. It is a number, and what it does to the field is
/// told in [`reference`](mod@crate::reference).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    /// The plan holds it.
    Constant(i64),
    /// It is one of the request's variables, by number.
    Variable(usize),
}

/// What a rule asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    /// Who sent the request.
    Request,
    /// An object: the one that the field is of which the rule stands before, or the one that arrives at
    /// its position.
    Object,
}

/// A rule: what has to say yes before a field is read, or before an object is at a position.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// Different for every rule of a model.
    pub number: usize,
    pub about: About,
    /// Whom it says no to, a bit for each of eight: the viewers, or the objects as
    /// [`Model::viewer`] sees them, over and over.
    pub denies: u8,
}

impl Rule {
    /// What the rule fails with for `viewer` and, if it asks about one, for the object with number `id`. None
    /// if it says yes.
    fn fails(&self, viewer: usize, id: usize) -> Option<Failing> {
        let (who, at, id) = match self.about {
            About::Request => ("the viewer".to_owned(), viewer, 0),
            About::Object => (format!("#{id}"), id + viewer, id),
        };
        // Numbers that no other failure has.
        let number = usize::MAX / 2 + (self.number << 16) + id;
        (self.denies >> (at % 8) & 1 == 1).then(|| Failing { message: format!("rule {} says no to {who}", self.number), number: Some(number), kind: ErrorKind::Denied })
    }
}

impl fmt::Debug for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} about the {} ({:08b})", self.number, if self.about == About::Request { "request" } else { "object" }, self.denies)
    }
}

/// What some object of the model yields for a field.
#[derive(Clone, Copy, Debug, Default)]
pub struct Seen {
    /// The field is null.
    pub nulls: bool,
    /// The field fails.
    pub fails: bool,
    /// An item of a list is an error, at some level.
    pub failing_items: bool,
    /// An item of a list is null, at some level.
    pub null_items: bool,
    /// Text comes with errors inside.
    pub text_errors: bool,
    /// An object is of a type that the field was not planned for.
    pub unplanned: bool,
    /// Something is not of the declared shape, and one of the two is an object; or an object is
    /// given as text.
    pub irregular: bool,
}

impl Seen {
    /// Whether there is a null, at whatever level.
    pub fn has_nulls(&self) -> bool {
        self.nulls || self.null_items
    }

    /// Whether something fails, at whatever level.
    pub fn has_failures(&self) -> bool {
        self.fails || self.failing_items
    }

    /// Takes note of `outcome`, for a value under `level` lists of a field of type `ty`.
    fn see(&mut self, outcome: &Outcome, ty: &Type, level: usize) {
        let objects = ty.kind == Kind::Object;
        match outcome {
            Outcome::Null if level == 0 => self.nulls = true,
            Outcome::Null => self.null_items = true,
            Outcome::Error(_) if level == 0 => self.fails = true,
            Outcome::Error(_) => self.failing_items = true,
            Outcome::Text(text) => {
                self.text_errors |= !text.errors.is_empty();
                self.irregular |= objects;
            }
            Outcome::List(items) => {
                self.irregular |= objects && level == ty.depth();
                items.iter().for_each(|item| self.see(item, ty, level + 1));
            }
            Outcome::Object(_) => self.irregular |= level < ty.depth(),
            Outcome::Mistake(mistake) => self.irregular |= objects || matches!(mistake, Mistake::Object | Mistake::Objects),
            Outcome::Int(_) | Outcome::Float(_) | Outcome::Str(_) | Outcome::Bool(_) => self.irregular |= objects,
        }
    }
}

impl Field {
    /// Whether a pure field cannot do.
    pub fn effect_only(&self) -> bool {
        self.special || self.shared || self.links.needed || self.links.provides || !self.links.needs.is_empty()
    }

    /// Whether its objects have to say which object type they are.
    pub fn is_abstract(&self) -> bool {
        self.children.len() > 1
    }

    /// The rules before it that ask about the request or about its object, in the order in which they are
    /// asked.
    pub fn rules_about(&self, about: About) -> impl Iterator<Item = &Rule> {
        self.rules.iter().filter(move |rule| rule.about == about)
    }

    /// Whether the request has a part in its arguments, so that they are made when it runs.
    pub fn takes_variable(&self) -> bool {
        matches!(self.argument, Some(Argument::Variable(_)))
    }

    /// Whether anything is asked or made before its kernel is called for the first time in a scope.
    pub fn is_prepared(&self) -> bool {
        self.takes_variable() || self.rules_about(About::Request).next().is_some()
    }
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
    /// What every object is asked about that arrives here, in order.
    pub rules: Vec<Rule>,
}

/// What of a position is worked on, by field.
pub struct Work {
    /// Whether the field is computed: some occurrence of it is included, or an effect that
    /// starts needs it.
    pub runs: Vec<bool>,
    /// Whether the kernel of the field runs: because the field does, or one that it provides.
    pub starts: Vec<bool>,
}

impl Position {
    /// The field whose effect reports `field`.
    pub fn leader(&self, field: usize) -> usize {
        self.fields[field].links.provided_by.unwrap_or(field)
    }

    /// What is worked on if the occurrences for which `holds` are included.
    pub fn work(&self, holds: impl Fn(Condition) -> bool) -> Work {
        let count = self.fields.len();
        let mut work = Work { runs: vec![false; count], starts: vec![false; count] };
        for entry in &self.entries {
            work.runs[entry.field] |= entry.when.is_some_and(&holds);
        }
        // Needs may chain, but not for longer than there are fields.
        for _ in 0..=count {
            for field in 0..count {
                if work.runs[field] {
                    let leader = self.leader(field);
                    work.starts[leader] = true;
                    for need in &self.fields[leader].links.needs {
                        work.runs[*need] = true;
                    }
                }
            }
        }
        work
    }

    /// What is worked on for some request.
    pub fn possible_work(&self) -> Work {
        self.work(|when| when.always || when.any_of != 0)
    }
}

/// What a field yields for one object, or a list for one item. Any of them may be found where
/// another kind of value or another shape is declared: that is an error, and nothing below it is
/// looked at.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Null,
    Error(Failing),
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    List(Vec<Outcome>),
    /// An object: its index among the field's children in [`Node::children`]. It may be of a
    /// type that the field was not planned for.
    Object(usize),
    /// JSON text, whatever is declared.
    Text(Text),
    Mistake(Mistake),
}

/// What a value fails with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failing {
    pub message: String,
    /// Which of the failures that kernels and rules give it is: it says whether a value is kept, and the
    /// kind. `None` for one that is the engine's, or whose kind is known.
    pub number: Option<usize>,
    /// The kind, if there is no number. What a rule fails with is [`ErrorKind::Denied`], number or not.
    pub kind: ErrorKind,
}

impl Failing {
    /// The failure with number `number`, without a message.
    pub fn numbered(number: usize) -> Failing {
        Failing { message: String::new(), number: Some(number), kind: ErrorKind::Failed }
    }

    /// The same as a rule gives it: of the kind that its number says.
    pub fn given(&self) -> Failing {
        Failing { kind: ErrorKind::Failed, ..self.clone() }
    }
}

impl Hash for Failing {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.message, self.number).hash(state);
    }
}

/// A value as text.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub json: String,
    pub via: Via,
    /// What failed inside it.
    pub errors: Vec<(Failing, Vec<PathStep>)>,
}

/// How text is handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// Checked to be JSON.
    Json,
    Trusted,
}

/// Something that a kernel should not do, that the engine makes an error of, and that is no value
/// in the wrong place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake {
    /// A list of leaves where none is declared.
    List,
    /// A leaf or a list that is not written.
    Nothing,
    /// Two values in place of one.
    Two,
    /// An effect says nothing about the row.
    Unreported,
    /// An object that does not say which of several object types it is.
    Unnamed,
    /// One object at a field that has none, or that was planned for objects without a position for them.
    Object,
    /// A list of objects where a leaf is declared.
    Objects,
    /// A row that the same effect filed for the first object of this other field, which goes to a
    /// position that the field has not. That object is filed whatever becomes of it.
    Elsewhere(usize),
}

impl Outcome {
    /// The number of outcomes in it.
    fn size(&self) -> usize {
        match self {
            Outcome::List(items) => 1 + items.iter().map(Outcome::size).sum::<usize>(),
            _ => 1,
        }
    }
}

/// The data of one object.
pub struct Node {
    /// Different for every object of a model.
    pub id: usize,
    /// Its position, or a number that no position has.
    pub position: usize,
    /// By field of the position.
    pub outcomes: Vec<Outcome>,
    /// The objects of each field, side by side. An object that is shared is there more than
    /// once, and one that no outcome names is made and not written.
    pub children: Vec<Vec<Obj>>,
    /// The number of outcomes at and below the object, each counted wherever it is written.
    pub weight: usize,
}

/// An object as kernels are given it: the row type of every position. A copy that a kernel makes
/// has a token, which tells when it is dropped.
pub struct Obj {
    pub node: Arc<Node>,
    pub token: Option<Token>,
}

impl Obj {
    /// The object type: the number of the position.
    pub fn object(&self) -> ObjectId {
        ObjectId(self.node.position as u32)
    }
}

/// The variables of a request.
pub type Variables = [i64; 4];

/// What a key may cost: there is a type of loader for each.
pub const LOADER_COSTS: [u32; 3] = [0, 1, 3];

pub struct Model {
    pub positions: Arc<Vec<Position>>,
    pub root: usize,
    pub conditions: u64,
    pub variables: Variables,
    pub data: Obj,
    /// The number of objects.
    pub nodes: usize,
    /// Whether an object is written at several places.
    pub shares: bool,
    /// Of which failures the error keeps a value: a bit for each number, over and over.
    pub kept: u32,
    /// Of which kinds kernels say that failures are: two bits for each number, over and over.
    pub kinds: u32,
    /// Whether a kernel that gives a failure again gives a clone of it, and not another like it.
    pub repeats: bool,
    /// What a key costs: of the loader that is not shared, and of the one that is.
    pub loads: [u32; 2],
    /// The objects by number.
    pub catalog: Vec<Arc<Node>>,
    /// By object: the number that loaders know it by. It is the object's own, or that of an object
    /// at another position: then the two are what one key finds. The object whose number it is has
    /// its own.
    pub keys: Vec<usize>,
    /// By key and position: what the key's object is there, if that is another object.
    pub others: Arc<HashMap<(usize, usize), Obj>>,
    /// The enums that the plan declares, in order. One may be there twice.
    pub enums: Vec<&'static Enumerated>,
    /// Who sent the request, one of eight.
    pub viewer: usize,
    /// By position: whether a rule stands before its objects, or before anything of them or below them. A
    /// position that is not in the list has none.
    pub guarded: Vec<bool>,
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
                link: choices.pick(&[0, 0, 60, 130]),
                share: choices.pick(&[0, 0, 60, 160]),
                any: choices.pick(&[0, 0, 60, 130]),
                mistake: choices.pick(&[0, 0, 0, 25]),
            },
            choices,
            conditions,
            positions: Vec::new(),
            pool: Vec::new(),
            nodes: 0,
            values: 0,
            shared: 0,
            failures: 0,
        };
        let root = reader.position(0);
        let node = reader.node(root);
        let (positions, nodes, shares) = (reader.positions, reader.nodes, reader.shared > 0);
        if nodes >= 100 {
            hit(Point::ManyNodes);
        }
        Model {
            positions: Arc::new(positions),
            root,
            conditions,
            variables: [0; 4],
            kept: 0,
            kinds: 0,
            repeats: false,
            loads: [0; 2],
            catalog: catalog(&node, nodes),
            keys: (0..nodes).collect(),
            others: Arc::default(),
            enums: Vec::new(),
            viewer: 0,
            guarded: Vec::new(),
            data: Obj { node, token: None },
            nodes,
            shares,
        }
    }

    /// Gives fields their arguments, and the request its variables. This is read after everything
    /// else in a case: four variables, and eight decisions that the fields share in turns.
    pub fn read_arguments(&mut self, choices: &mut Choices<'_>) {
        if choices.byte().is_multiple_of(4) {
            return;
        }
        self.variables = [(); 4].map(|()| i64::from(choices.byte() as i8));
        let decisions = [(); 8].map(|()| choices.byte());
        let requests = [self.variables, self.other_variables()];
        let positions = Arc::get_mut(&mut self.positions).expect("the model was just made");
        for (index, field) in positions.iter_mut().flat_map(|position| &mut position.fields).enumerate() {
            let decision = decisions[index % decisions.len()];
            let argument = match decision % 4 {
                0 => continue,
                1 => {
                    hit(Point::ArgumentConstant);
                    Argument::Constant(i64::from(decision >> 2))
                }
                _ => {
                    hit(Point::ArgumentVariable);
                    Argument::Variable(usize::from(decision >> 2) % 4)
                }
            };
            field.argument = Some(argument);
            field.seen.fails |= field.ty.kind == Kind::Object && requests.iter().any(|variables| reference::refuses(argument.of(variables)));
        }
    }

    /// Says which failures keep a value, and of which kinds they are. This is read after everything else in a case, too.
    pub fn read_kept(&mut self, choices: &mut Choices<'_>) {
        self.kept = choices.bits();
        self.repeats = choices.byte() % 2 == 1;
        self.kinds = choices.bits();
    }

    /// Says what fields and loaders cost. This is read after everything else in a case, limits and all: a
    /// price for each loader, and eight decisions that the fields share in turns.
    pub fn read_costs(&mut self, choices: &mut Choices<'_>) {
        const COSTS: [u32; 16] = [0, 1, 0, 2, 0, 1, 0, 3, 0, 5, 0, 1, 0, 40, 0, 1];
        const OWN: [u32; 16] = [0, 1, 0, 2, 0, 0, 1, 0, 0, 7, 0, 0, 1, 0, 0, 3];
        self.loads = [(); 2].map(|()| choices.pick(&[0, 1, 3, 1]));
        let decisions = [(); 8].map(|()| choices.byte());
        let positions = Arc::get_mut(&mut self.positions).expect("the model was just made");
        for (index, field) in positions.iter_mut().flat_map(|position| &mut position.fields).enumerate() {
            let decision = usize::from(decisions[index % decisions.len()]);
            field.cost = COSTS[decision % 16];
            field.own = OWN[decision >> 4];
        }
    }

    /// Says which recipes fail, and for which variables. This is read after everything else in a case,
    /// keys and all: whether any does, and eight decisions that the fields share in turns.
    pub fn read_recipes(&mut self, choices: &mut Choices<'_>) {
        if !choices.odds(150) {
            return;
        }
        let decisions = [(); 8].map(|()| choices.byte());
        let positions = Arc::get_mut(&mut self.positions).expect("the model was just made");
        for (index, field) in positions.iter_mut().flat_map(|position| &mut position.fields).enumerate() {
            let decision = i64::from(decisions[index % decisions.len()] % 4);
            if decision < 2 && matches!(field.argument, Some(Argument::Variable(_))) {
                hit(Point::RecipeRefuses);
                field.refuses = Some(decision);
            }
        }
    }

    /// Makes enums of leaf fields, and names of what they hold. This is read last of all: whether there
    /// are any, which ones the plan declares, eight decisions that the leaf fields share in turns, and
    /// eight that the leaves share.
    ///
    /// Nulls, failures, mistakes, text, and leaves where lists are declared stay what they are.
    pub fn read_enums(&mut self, choices: &mut Choices<'_>) {
        if !choices.odds(150) {
            return;
        }
        let count = 1 + choices.below(4);
        self.enums = (0..count).map(|_| &ENUMS[choices.below(ENUMS.len())]).collect();
        let wrong = choices.pick(&[0, 10, 40, 120]);
        let fields = [(); 8].map(|()| choices.byte());
        let leaves = [(); 8].map(|()| choices.byte());
        let positions = Arc::get_mut(&mut self.positions).expect("the model was just made");
        let leaf_fields = positions.iter_mut().flat_map(|position| &mut position.fields).filter(|field| !matches!(field.ty.kind, Kind::Object | Kind::Whole));
        for (found, field) in leaf_fields.enumerate() {
            let decision = usize::from(fields[found % fields.len()]) + found / fields.len();
            if decision % 4 == 3 {
                continue;
            }
            let place = (decision >> 2) % count;
            hit(match field.ty.depth() {
                0 => Point::EnumField,
                1 => Point::EnumList,
                _ => Point::EnumLists,
            });
            if field.links.provided_by.is_some() {
                hit(Point::EnumProvided);
            }
            if field.links.needed {
                hit(Point::EnumNeeded);
            }
            field.ty.kind = Kind::Enum(Enum { place, of: self.enums[place] });
        }
        if count > 1 {
            hit(Point::SeveralEnums);
        }
        let mut naming = Naming { positions: &self.positions, leaves, wrong, count: 0, known: HashMap::new() };
        self.data.node = naming.node(&self.data.node);
        for node in &mut self.catalog {
            *node = naming.node(node);
        }
        let others = self.others.iter().map(|(at, obj)| (*at, Obj { node: naming.node(&obj.node), token: None })).collect();
        self.others = Arc::new(others);
    }

    /// Puts rules before fields and positions. This is read last of all: whether there are any, who sends the
    /// request, how many things have some, and eight decisions and eight answers that the fields and the
    /// positions share in turns.
    pub fn read_rules(&mut self, choices: &mut Choices<'_>) {
        use About::{Object, Request};
        /// What the rules ask about that stand before one thing.
        const LISTS: [&[About]; 8] = [&[Object], &[Request], &[Object], &[Object, Object], &[Request, Object], &[Object, Request, Object], &[Object], &[Request, Request]];
        /// Whom they say no to.
        const OBJECTS: [u8; 8] = [0x01, 0x11, 0x24, 0x55, 0x00, 0xfe, 0xff, 0x42];
        const VIEWERS: [u8; 8] = [0x00, 0x11, 0x0f, 0x55, 0x00, 0x81, 0xff, 0x24];
        if !choices.odds(210) {
            return;
        }
        self.viewer = choices.below(8);
        let (of_fields, of_positions) = choices.pick(&[(70, 0), (0, 90), (40, 60), (120, 40), (60, 140), (0, 50), (30, 0), (200, 0)]);
        let decisions = [(); 8].map(|()| choices.byte());
        let answers = [(); 8].map(|()| choices.byte());
        let (mut things, mut count) = (0, 0);
        let mut rules = |rate: u8, takes: &dyn Fn(About) -> bool| -> Vec<Rule> {
            let (turn, round) = (things % decisions.len(), things / decisions.len());
            things += 1;
            // The decisions are others each time around.
            if decisions[turn].wrapping_add((round * 83) as u8) <= 255 - rate {
                return Vec::new();
            }
            let list = LISTS[usize::from(answers[(turn + round) % answers.len()] % 8)];
            let rule = |about: &About| {
                let (number, answer) = (count, usize::from(answers[(count + count / answers.len()) % answers.len()] >> 3));
                count += 1;
                let denies = if *about == Object { OBJECTS[answer % 8] } else { VIEWERS[answer % 8] };
                Rule { number, about: *about, denies: denies.rotate_left((number + answer / 8) as u32 % 8) }
            };
            list.iter().filter(|about| takes(**about)).map(rule).collect()
        };
        let positions = Arc::get_mut(&mut self.positions).expect("the model was just made");
        for (index, position) in positions.iter_mut().enumerate() {
            // A rule that says no to the root leaves nothing of the case, so few have one there.
            position.rules = rules(if index == self.root { of_positions / 4 } else { of_positions }, &|_| true);
        }
        for field in positions.iter_mut().flat_map(|position| &mut position.fields) {
            let is_provided = field.links.provided_by.is_some();
            field.rules = rules(of_fields, &|about| about == Request || !is_provided);
        }
        self.guard();
        let fields = || self.positions.iter().flat_map(|position| &position.fields);
        for (holds, point) in [
            (fields().any(|field| !field.rules.is_empty()), Point::RuledField),
            (self.positions.iter().any(|position| !position.rules.is_empty()), Point::RuledPosition),
            (self.positions.iter().any(|position| position.rules.len() > 1) || fields().any(|field| field.rules.len() > 1), Point::SeveralRules),
        ] {
            if holds {
                hit(point);
            }
        }
    }

    /// Finds out below which positions there are rules, once they are all there.
    pub fn guard(&mut self) {
        let ruled = |position: &Position| !position.rules.is_empty() || position.fields.iter().any(|field| !field.rules.is_empty());
        self.guarded = self.positions.iter().map(ruled).collect();
        // No path goes through more positions than there are.
        for _ in 0..self.positions.len() {
            for (index, position) in self.positions.iter().enumerate() {
                self.guarded[index] |= position.fields.iter().flat_map(|field| &field.children).any(|child| self.guarded[*child]);
            }
        }
    }

    /// Whether any rule stands before anything.
    pub fn has_rules(&self) -> bool {
        self.guarded.contains(&true)
    }

    /// Whether a rule is asked about the objects of `field` of `position`, or about anything below them, so that
    /// they may not be delivered as text.
    pub fn is_guarded(&self, position: usize, field: usize) -> bool {
        self.positions[position].fields[field].children.iter().any(|child| self.guarded.get(*child) == Some(&true))
    }

    /// What keeps `node` from being where it arrives, if a rule does: what the first of those of its position
    /// fails with that says no.
    pub fn barred(&self, node: &Node) -> Option<Failing> {
        self.positions.get(node.position)?.rules.iter().find_map(|rule| rule.fails(self.viewer, node.id))
    }

    /// What the rules about `node` fail `field` with, or the field whose effect reports it, if one says no.
    pub fn denied(&self, node: &Node, field: usize) -> Option<Failing> {
        let position = &self.positions[node.position];
        position.fields[position.leader(field)].rules_about(About::Object).find_map(|rule| rule.fails(self.viewer, node.id))
    }

    /// What `rule` fails with in this request, and for the object with number `id` if it asks about one.
    pub fn asked(&self, rule: &Rule, id: usize) -> Option<Failing> {
        rule.fails(self.viewer, id)
    }

    /// Whether anything has a cost.
    pub fn has_costs(&self) -> bool {
        self.loads != [0; 2] || self.positions.iter().flat_map(|position| &position.fields).any(|field| field.cost > 0 || field.own > 0)
    }

    /// Has loaders know objects by the keys of others, so that one key finds objects at several
    /// positions. This is read after everything else in a case, costs and all: eight decisions that
    /// the objects share in turns.
    ///
    /// A loader returns the key's own object, which says that it is of its own type. So only fields
    /// with one position for their objects may have another in its place.
    pub fn read_keys(&mut self, choices: &mut Choices<'_>) {
        /// At most this many keys are looked at for one object.
        const ENOUGH_KEYS: usize = 200;
        if !choices.odds(230) {
            return;
        }
        let decisions = [(); 8].map(|()| choices.byte());
        // By object: the positions with a field that has it and can be a load as data, a bit for each,
        // whether a loader can find it for some field that has it, and whether some field that has it
        // is of an abstract type.
        let mut parents = vec![0_u64; self.nodes];
        let (mut loadable, mut named) = (vec![false; self.nodes], vec![false; self.nodes]);
        // The objects that a loader can find, about as they are asked for: level by level, and of the
        // objects of one position on a level field by field.
        let mut found = Vec::new();
        let mut seen = vec![false; self.nodes];
        let mut level = vec![&self.data.node];
        while !level.is_empty() {
            let mut below = Vec::new();
            for (index, position) in self.positions.iter().enumerate() {
                let nodes: Vec<&Arc<Node>> = level.iter().copied().filter(|node| node.position == index).collect();
                for (number, field) in position.fields.iter().enumerate() {
                    let loads = typed::can_key(field);
                    for child in nodes.iter().flat_map(|node| &node.children[number]) {
                        let id = child.node.id;
                        parents[id] |= u64::from(loads && typed::can_load(field)) << index;
                        loadable[id] |= loads;
                        named[id] |= field.is_abstract();
                        if !std::mem::replace(&mut seen[id], true) {
                            found.push(id);
                            below.push(&child.node);
                        }
                    }
                }
            }
            level = below;
        }
        found.retain(|id| loadable[*id] && self.catalog[*id].position < self.positions.len());
        // Only a load as data makes the object a row that others share.
        let is_row = |id: &usize| parents[*id] != 0;
        let first = found.iter().find(|id| is_row(id)).map(|id| self.catalog[*id].position);
        let mut others = HashMap::new();
        let mut is_key = vec![false; self.nodes];
        for (index, (at, id)) in found.iter().copied().enumerate().filter(|(_, id)| !named[*id]).enumerate() {
            let decision = usize::from(decisions[(index + index / decisions.len()) % decisions.len()]);
            if decision % 8 == 0 || is_key[id] {
                continue;
            }
            let position = self.catalog[id].position;
            let fits = |key: &usize| self.catalog[*key].position != position && self.keys[*key] == *key && !others.contains_key(&(*key, position));
            let pick = |from: &[usize], likes: &dyn Fn(&usize) -> bool| {
                let start = ((decision >> 3) + index) % from.len().max(1);
                from[start..].iter().chain(&from[..start]).copied().take(ENOUGH_KEYS).find(|key| likes(key) && fits(key))
            };
            let any = || pick(&found, &is_row).or_else(|| pick(&found, &|_| true));
            let key = match decision >> 3 & 3 {
                0 => any(),
                // Where the loader's objects go first, one whose key was a row elsewhere before.
                1 | 2 if is_row(&id) && Some(position) == first => pick(&found[..at], &is_row).or_else(any),
                // Fields of one frame ask for the keys of objects that have parents at one position.
                _ => pick(&found, &|key| parents[*key] & parents[id] != 0).or_else(any),
            };
            let Some(key) = key else { continue };
            hit(Point::SharedKey);
            is_key[key] = true;
            self.keys[id] = key;
            others.insert((key, position), Obj { node: self.catalog[id].clone(), token: None });
        }
        self.others = Arc::new(others);
    }

    /// Whether two fields, each by position and field, can share what a loader found: they are declared as the
    /// same type, but for whether the whole may be null, and their objects go to the same positions, in
    /// whatever order the plan is given them.
    pub fn is_alike(&self, one: (usize, usize), other: (usize, usize)) -> bool {
        let [one, other] = [one, other].map(|(position, field)| &self.positions[position].fields[field]);
        // No field has a position twice.
        let same_positions = one.children.len() == other.children.len() && one.children.iter().all(|child| other.children.contains(child));
        one.ty.kind == other.ty.kind && one.ty.non_null[1..] == other.ty.non_null[1..] && same_positions
    }

    /// What the plan says that `field` of `position` is called, if it says so: for every other field.
    pub fn name(&self, position: usize, field: usize) -> Option<String> {
        (position + field).is_multiple_of(2).then(|| format!("Type{position}.{}", self.positions[position].fields[field].key))
    }

    /// What an observer is told that `field` of `position` is called.
    pub fn called(&self, position: usize, field: usize) -> Cow<'_, str> {
        self.name(position, field).map_or_else(|| Cow::Borrowed(&*self.positions[position].fields[field].key), Cow::Owned)
    }

    /// The number that loaders know object `id` by.
    pub fn key(&self, id: usize) -> usize {
        self.keys[id]
    }

    /// Whether loaders know some object by the key of another.
    pub fn shares_keys(&self) -> bool {
        !self.others.is_empty()
    }

    /// What `obj` is at `position`: itself, or the object that its key finds there.
    pub fn at<'a>(&'a self, obj: &'a Obj, position: usize) -> &'a Obj {
        if obj.node.position == position {
            return obj;
        }
        self.others.get(&(self.keys[obj.node.id], position)).unwrap_or(obj)
    }

    /// The number of the object that `key` finds at `position`, if it finds one there.
    pub fn found(&self, key: usize, position: usize) -> Option<usize> {
        if self.catalog[key].position == position { Some(key) } else { self.others.get(&(key, position)).map(|obj| obj.node.id) }
    }

    /// Whether the error of `failing` keeps the value it came from: the number of that value.
    pub fn keeps(&self, failing: &Failing) -> Option<usize> {
        failing.number.filter(|number| self.kept >> (number % 32) & 1 == 1)
    }

    /// The kind of the error of `failing`.
    pub fn kind(&self, failing: &Failing) -> ErrorKind {
        const KINDS: [ErrorKind; 4] = [ErrorKind::Failed, ErrorKind::Null, ErrorKind::Unrepresentable, ErrorKind::Mistake];
        if failing.kind == ErrorKind::Denied {
            return ErrorKind::Denied;
        }
        failing.number.map_or(failing.kind, |number| KINDS[(self.kinds >> (2 * (number % 16)) & 3) as usize])
    }

    /// The variables of another request for the same plan: every one is another number.
    fn other_variables(&self) -> Variables {
        self.variables.map(|variable| variable + 1)
    }

    /// The same model for a request with other variables and of another viewer, if any field takes a variable
    /// or any rule is there to ask.
    pub fn with_other_variables(&self) -> Option<Model> {
        let varies = self.has_rules() || self.positions.iter().flat_map(|position| &position.fields).any(Field::takes_variable);
        varies.then(|| Model {
            positions: self.positions.clone(),
            variables: self.other_variables(),
            data: Obj { node: self.data.node.clone(), token: None },
            catalog: self.catalog.clone(),
            keys: self.keys.clone(),
            others: self.others.clone(),
            enums: self.enums.clone(),
            viewer: (self.viewer + 1) % 8,
            guarded: self.guarded.clone(),
            ..*self
        })
    }

    /// The argument that `field` of `position` has in the request.
    pub fn argument(&self, position: usize, field: usize) -> Option<i64> {
        self.positions[position].fields[field].argument.map(|argument| argument.of(&self.variables))
    }

    /// What `field` of `position` fails with for the whole request, if it does: what the first of its rules
    /// about the request says no with, or else what its recipe fails with.
    pub fn refusal(&self, position: usize, field: usize) -> Option<Failing> {
        let planned = &self.positions[position].fields[field];
        let forbidden = planned.rules_about(About::Request).find_map(|rule| rule.fails(self.viewer, 0));
        forbidden.or_else(|| reference::no_arguments(planned.refuses, self.argument(position, field)?))
    }

    /// The field whose rules or whose recipe fails `field` of `position` for the whole request, if one does:
    /// that of the effect that reports it, which may be its own, or else the first that the same effect
    /// provides and the request wants.
    pub fn refusing(&self, position: usize, field: usize) -> Option<usize> {
        let planned = &self.positions[position];
        let leader = planned.leader(field);
        if self.refusal(position, leader).is_some() {
            return Some(leader);
        }
        let first = (0..planned.fields.len()).filter(|other| planned.fields[*other].links.provided_by == Some(leader) && self.refusal(position, *other).is_some());
        let mut first = first.peekable();
        first.peek()?;
        let work = planned.work(|when| when.holds(self.conditions));
        first.find(|other| work.runs[*other])
    }

    /// What `field` of `position` fails with for every object of the request, for a rule about the request or
    /// for want of arguments.
    pub fn unmade(&self, position: usize, field: usize) -> Option<Failing> {
        self.refusal(position, self.refusing(position, field)?)
    }

    /// By position and field: the field whose rules or whose recipe fails it, if one does.
    pub fn all_refusing(&self) -> Vec<Vec<Option<usize>>> {
        self.positions.iter().enumerate().map(|(index, position)| (0..position.fields.len()).map(|field| self.refusing(index, field)).collect()).collect()
    }
}

impl Argument {
    fn of(self, variables: &Variables) -> i64 {
        match self {
            Argument::Constant(argument) => argument,
            Argument::Variable(index) => variables[index],
        }
    }
}

/// Every object at and below `root`, which are `count` at most, by number. A number that is not
/// used stands for the root.
fn catalog(root: &Arc<Node>, count: usize) -> Vec<Arc<Node>> {
    fn add(node: &Arc<Node>, found: &mut Vec<Option<Arc<Node>>>) {
        if found[node.id].is_none() {
            found[node.id] = Some(node.clone());
            node.children.iter().flatten().for_each(|child| add(&child.node, found));
        }
    }
    let mut found = vec![None; count];
    add(root, &mut found);
    found.into_iter().map(|node| node.unwrap_or_else(|| root.clone())).collect()
}

/// What makes names of the leaves that fields of enums hold.
struct Naming<'m> {
    positions: &'m [Position],
    leaves: [u8; 8],
    /// How many of the 256 bytes make a leaf that is no name of the enum.
    wrong: u8,
    /// The number of leaves so far.
    count: usize,
    /// The objects that are done, by number: one that is shared stays one.
    known: HashMap<usize, Arc<Node>>,
}

impl Naming<'_> {
    fn node(&mut self, node: &Arc<Node>) -> Arc<Node> {
        if let Some(known) = self.known.get(&node.id) {
            return known.clone();
        }
        let types = self.positions.get(node.position).map_or(&[][..], |position| &position.fields);
        let outcomes = node.outcomes.iter().enumerate().map(|(index, outcome)| self.outcome(outcome, &types[index].ty, 0)).collect();
        let children = node.children.iter().map(|objects| objects.iter().map(|obj| Obj { node: self.node(&obj.node), token: None }).collect()).collect();
        let made = Arc::new(Node { id: node.id, position: node.position, outcomes, children, weight: node.weight });
        self.known.insert(node.id, made.clone());
        made
    }

    fn outcome(&mut self, outcome: &Outcome, ty: &Type, level: usize) -> Outcome {
        let Kind::Enum(one) = ty.kind else { return outcome.clone() };
        match outcome {
            Outcome::List(items) => Outcome::List(items.iter().map(|item| self.outcome(item, ty, level + 1)).collect()),
            Outcome::Int(_) | Outcome::Float(_) | Outcome::Str(_) | Outcome::Bool(_) if level == ty.depth() => self.leaf(outcome, one.of),
            _ => outcome.clone(),
        }
    }

    fn leaf(&mut self, held: &Outcome, of: &Enumerated) -> Outcome {
        // The decisions are gone through with another step each time around.
        let decision = self.leaves[(self.count + self.count / self.leaves.len()) % self.leaves.len()];
        let pick = usize::from(decision) + self.count;
        self.count += 1;
        let made = match pick % 8 {
            _ if decision <= 255 - self.wrong && !of.values.is_empty() => Outcome::Str(of.values[pick % of.values.len()].to_owned()),
            0..=2 => Outcome::Str(LACKED[pick / 8 % LACKED.len()].to_owned()),
            3 => Outcome::Int(pick as i64),
            4 => Outcome::Float(1.5),
            5 => Outcome::Bool(pick / 8 % 2 == 1),
            _ => held.clone(),
        };
        hit(match &made {
            Outcome::Str(name) if of.values.contains(&&**name) => Point::EnumName,
            Outcome::Str(name) if name.chars().count() > 40 => Point::EnumLacksLong,
            Outcome::Str(_) => Point::EnumLacks,
            _ => Point::EnumMisfit,
        });
        made
    }
}

/// How often things happen in one case, as numbers of bytes out of 256.
#[derive(Clone, Copy)]
struct Rates {
    non_null: u8,
    null: u8,
    error: u8,
    condition: u8,
    /// Needs and provided fields.
    link: u8,
    share: u8,
    /// Fields of abstract types.
    any: u8,
    mistake: u8,
}

struct Reader<'c, 'b> {
    choices: &'c mut Choices<'b>,
    rates: Rates,
    conditions: u64,
    positions: Vec<Position>,
    /// By position: the objects that fields share.
    pool: Vec<Vec<Arc<Node>>>,
    nodes: usize,
    /// The number of outcomes made so far.
    values: usize,
    /// The number of outcomes that are written because an object is shared.
    shared: usize,
    /// The number of failures made so far.
    failures: usize,
}

// Few enough that no plan nests objects and lists deeper than one may.
const DEEPEST_POSITION: usize = 4;
const MOST_POSITIONS: usize = 10;
/// Past these many objects or outcomes, lists are empty.
const ENOUGH_NODES: usize = if cfg!(miri) { 12 } else { 500 };
const ENOUGH_VALUES: usize = if cfg!(miri) { 60 } else { 4000 };
const ENOUGH_SHARED: usize = if cfg!(miri) { 60 } else { 20_000 };
/// The first number of an object type that no field is planned for.
const UNPLANNED: usize = 1000;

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
            let mut field = self.field(depth, index);
            if index > 0 && self.choices.odds(self.rates.link / 2) {
                let by = position.leader(self.choices.below(index));
                hit(Point::Provided);
                field.links.provided_by = Some(by);
                position.fields[by].links.provides = true;
            }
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
        self.link(&mut position);
        self.positions.push(position);
        self.pool.push(Vec::new());
        self.positions.len() - 1
    }

    /// Adds needs to the effects of a position.
    fn link(&mut self, position: &mut Position) {
        let count = position.fields.len();
        if self.rates.link == 0 || count < 2 {
            return;
        }
        // An effect needs fields of effects before it, or of effects after it.
        let backwards = self.choices.byte() % 2 == 1;
        for effect in 0..count {
            if position.leader(effect) != effect {
                continue;
            }
            for _ in 0..2 {
                if !self.choices.odds(self.rates.link) {
                    break;
                }
                let field = self.choices.below(count);
                let other = position.leader(field);
                let known = position.fields[effect].links.needs.contains(&field);
                if known || other == effect || (other > effect) != backwards {
                    continue;
                }
                hit(Point::Needs);
                position.fields[effect].links.needs.push(field);
                position.fields[field].links.needed = true;
                // More of them that are not reported.
                position.fields[field].special |= self.choices.odds(self.rates.mistake.saturating_mul(4));
                // A provided field is reported by an effect. Any other needed field is one.
                position.fields[other].links.needed = true;
            }
        }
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
        let kind = match self.choices.byte() % 14 {
            0 | 1 => Kind::Int,
            2 => Kind::Float,
            3 => Kind::Str,
            4 => Kind::Bool,
            5 => Kind::Custom,
            13 => Kind::Id,
            12 => {
                hit(Point::Text);
                if self.choices.byte() % 3 == 2 { Kind::Whole } else { Kind::Any }
            }
            _ if depth >= DEEPEST_POSITION => Kind::Int,
            _ => Kind::Object,
        };
        let lists = match (kind, self.choices.byte()) {
            (Kind::Object, byte) if byte < 200 => usize::from(byte % 2),
            (Kind::Object, byte) => 2 + usize::from(byte % 4 == 3),
            (_, byte) if byte < 150 => 0,
            (_, byte) if byte < 220 => 1,
            (_, byte) if byte < 250 => 2 + usize::from(byte % 2),
            (_, byte) => 4 + usize::from(byte % 4),
        };
        let non_null: Vec<bool> = (0..=lists).map(|_| self.choices.odds(self.rates.non_null)).collect();
        if non_null.contains(&true) {
            hit(Point::NonNull);
        }
        let special = self.choices.odds(self.rates.mistake);
        let mut shared = false;
        let mut children = Vec::new();
        if kind == Kind::Object {
            hit(match lists {
                0 => Point::NestedObject,
                1 => Point::ObjectList,
                _ => Point::ObjectLists,
            });
            let more = if self.choices.odds(self.rates.any) { 1 + self.choices.below(3) } else { 0 };
            for _ in 0..=more {
                let child = self.child(depth);
                if !children.contains(&child) {
                    children.push(child);
                }
            }
            let is_abstract = children.len() > 1;
            if is_abstract {
                hit(if lists < 2 { Point::Abstract } else { Point::AbstractLists });
            }
            shared = self.choices.odds(self.rates.share);
        } else {
            match lists {
                0 => {}
                1 => hit(Point::LeafList),
                2 | 3 => hit(Point::NestedList),
                _ => hit(Point::DeepType),
            }
        }
        let doomed = self.choices.odds(self.rates.error / 4).then(|| self.failing());
        Field {
            key,
            ty: Type { kind, non_null },
            children,
            special,
            shared,
            doomed,
            links: Links::default(),
            argument: None,
            refuses: None,
            cost: 0,
            own: 0,
            rules: Vec::new(),
            seen: Seen::default(),
        }
    }

    /// A position for the objects of a field: a new one, or one that other fields have.
    fn child(&mut self, depth: usize) -> usize {
        if !self.positions.is_empty() && (self.positions.len() >= MOST_POSITIONS || self.choices.odds(50)) {
            hit(Point::SharedPosition);
            self.choices.below(self.positions.len())
        } else {
            self.position(depth + 1)
        }
    }

    fn node(&mut self, position: usize) -> Arc<Node> {
        let id = self.nodes;
        self.nodes += 1;
        let count = self.positions[position].fields.len();
        let mut outcomes = Vec::with_capacity(count);
        let mut children = Vec::with_capacity(count);
        let mut weight = 1;
        for index in 0..count {
            let field = &self.positions[position].fields[index];
            let shape = Shape {
                kind: field.ty.kind,
                lists: field.ty.depth(),
                children: field.children.clone(),
                special: field.special,
                needed: field.links.needed,
                shared: field.shared,
                is_abstract: field.is_abstract(),
                elsewhere: self.elsewhere(position, index, &children),
            };
            let mut objects = Vec::new();
            let outcome = match field.doomed.clone() {
                Some(message) => Outcome::Error(message),
                None => self.outcome(&shape, shape.lists, id, false, &mut objects),
            };
            outcomes.push(outcome);
            let field = &mut self.positions[position].fields[index];
            field.seen.see(&outcomes[index], &field.ty, 0);
            field.seen.unplanned |= objects.iter().any(|object| object.node.position >= UNPLANNED);
            weight += outcomes[index].size() + objects.iter().map(|object| object.node.weight).sum::<usize>();
            if shape.shared && self.choices.odds(self.rates.share / 8) {
                hit(Point::Unwritten);
                self.object(&shape, &mut objects);
            }
            children.push(objects);
        }
        Arc::new(Node { id, position, outcomes, children, weight })
    }

    /// A field before `field` at `position` whose first object, of those in `children`, is filed by the
    /// effect that reports both, and goes to a position that `field` has not. The request wants it, or
    /// nothing would be filed.
    fn elsewhere(&self, position: usize, field: usize, children: &[Vec<Obj>]) -> Option<usize> {
        let position = &self.positions[position];
        let own = &position.fields[field];
        if own.ty.kind != Kind::Object {
            return None;
        }
        let fits = |other: &usize| {
            let first = children[*other].first().map(|first| first.node.position);
            position.fields[*other].shared
                && position.leader(*other) == position.leader(field)
                && first.is_some_and(|first| position.fields[*other].children.contains(&first) && !own.children.contains(&first))
        };
        let mut found = (0..field).filter(fits).peekable();
        found.peek()?;
        let work = position.work(|when| when.holds(self.conditions));
        found.find(|other| work.runs[*other])
    }

    /// Adds an object to `objects`, and returns its index there.
    fn object(&mut self, shape: &Shape, objects: &mut Vec<Obj>) -> usize {
        let number = self.choices.below(shape.children.len());
        let position = shape.children[number];
        let known = self.pool[position].len();
        let node = if self.choices.odds(self.rates.error / 2) {
            hit(Point::Unplanned);
            self.nodes += 1;
            Arc::new(Node { id: self.nodes - 1, position: UNPLANNED + number, outcomes: Vec::new(), children: Vec::new(), weight: 1 })
        } else if shape.shared && known > 0 && !self.choices.byte().is_multiple_of(4) {
            let node = self.pool[position][self.choices.below(known.min(256))].clone();
            if self.shared + node.weight < ENOUGH_SHARED {
                hit(Point::Shared);
                self.shared += node.weight;
                node
            } else {
                self.node(position)
            }
        } else {
            self.node(position)
        };
        if shape.shared && node.position == position && !self.pool[position].iter().any(|known| known.id == node.id) {
            self.pool[position].push(node.clone());
        }
        objects.push(Obj { node, token: None });
        objects.len() - 1
    }

    /// What a field yields at the level that has `lists` list wrappers left.
    fn outcome(&mut self, shape: &Shape, lists: usize, id: usize, is_item: bool, objects: &mut Vec<Obj>) -> Outcome {
        self.values += 1;
        if self.choices.odds(self.rates.null) {
            hit(Point::NullOutcome);
            return Outcome::Null;
        }
        if self.choices.odds(self.rates.error) {
            hit(if is_item { Point::ErrorItem } else { Point::ErrorOutcome });
            return Outcome::Error(self.failing());
        }
        if lists == 0
            && let Some(field) = shape.elsewhere
            && self.choices.odds(40)
        {
            hit(Point::Elsewhere);
            return Outcome::Mistake(Mistake::Elsewhere(field));
        }
        // A needed field with mistakes makes them often: a frame is complete if none does.
        let mistakes = if shape.needed && shape.special { self.rates.mistake.saturating_mul(3) } else { self.rates.mistake };
        // Few fields are of this kind, so mistakes at them may be made in every case.
        let mistakes = if shape.kind == Kind::Whole { mistakes.max(24) } else { mistakes };
        if self.choices.odds(mistakes)
            && let Some(mistake) = self.mistake(shape, lists, id, is_item, objects)
        {
            hit(Point::Mistake);
            return mistake;
        }
        if is_item && shape.kind == Kind::Object && self.choices.odds(12) {
            hit(Point::TextItem);
            return Outcome::Text(self.json());
        }
        if lists > 0 {
            if matches!(shape.kind, Kind::Any | Kind::Whole) && self.choices.byte() % 4 == 3 {
                return Outcome::Text(self.json());
            }
            return Outcome::List(self.items(shape, lists - 1, id, objects));
        }
        match shape.kind {
            Kind::Any | Kind::Whole => Outcome::Text(self.json()),
            Kind::Enum(_) => unreachable!("fields are made enums when the data is there"),
            Kind::Object => {
                if self.nodes >= 3 * ENOUGH_NODES {
                    return Outcome::Null;
                }
                Outcome::Object(self.object(shape, objects))
            }
            Kind::Int if self.choices.odds(self.rates.error) => {
                hit(Point::IntRange);
                Outcome::Int(self.choices.pick(&LONGS))
            }
            Kind::Int => Outcome::Int(self.int(id)),
            Kind::Custom => self.leaf(id),
            Kind::Id if self.choices.byte() % 2 == 1 => {
                hit(Point::IdInteger);
                Outcome::Int(self.long(id))
            }
            Kind::Float if self.choices.odds(self.rates.error) => {
                hit(Point::NotFinite);
                Outcome::Float(self.choices.pick(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY]))
            }
            Kind::Float if self.choices.byte() % 8 == 1 => {
                hit(Point::FloatInteger);
                Outcome::Int(self.long(id))
            }
            Kind::Float => Outcome::Float(self.float()),
            Kind::Str | Kind::Id => Outcome::Str(if self.choices.byte() % 4 == 1 { format!("n{id}") } else { self.text() }),
            Kind::Bool => Outcome::Bool(self.choices.byte() % 2 == 1),
        }
    }

    /// A leaf of any kind.
    fn leaf(&mut self, id: usize) -> Outcome {
        match self.choices.byte() % 5 {
            0 | 1 => Outcome::Int(self.long(id)),
            2 => Outcome::Str(self.text()),
            3 => Outcome::Float(self.float()),
            _ => Outcome::Bool(self.choices.byte() % 2 == 1),
        }
    }

    /// A mistake that can be made at a level with `lists` list wrappers left.
    fn mistake(&mut self, shape: &Shape, lists: usize, id: usize, is_item: bool, objects: &mut Vec<Obj>) -> Option<Outcome> {
        let leaf = shape.kind != Kind::Object;
        // An object says nothing of its type where there are several.
        if lists == 0 && shape.is_abstract && !self.choices.byte().is_multiple_of(3) {
            hit(Point::Unnamed);
            return Some(Outcome::Mistake(Mistake::Unnamed));
        }
        // One object that has no position, or a list of nothing else.
        if lists < 2 && shape.kind == Kind::Whole && !self.choices.byte().is_multiple_of(3) {
            hit(Point::Homeless);
            let object = Outcome::Mistake(Mistake::Object);
            return Some(if lists == 0 { object } else { Outcome::List(vec![object; 1 + self.choices.below(4)]) });
        }
        let mistake = match self.choices.byte() % 7 {
            // What becomes of an effect that needs the field is of more interest than the rest.
            0..=4 if shape.needed && shape.special && !is_item => Mistake::Unreported,
            0 => Mistake::Unreported,
            1 => Mistake::Two,
            2 => {
                let value = self.leaf(id);
                if lists == 0 && shape.kind.takes(&value) {
                    return None;
                }
                hit(match (lists, &value) {
                    (0, _) if !leaf || shape.kind == Kind::Whole => Point::LeafForObject,
                    (0, Outcome::Str(_)) => Point::MisfitString,
                    (0, Outcome::Int(_)) => Point::MisfitInteger,
                    (0, Outcome::Float(_)) => Point::MisfitFloat,
                    (0, _) => Point::MisfitBoolean,
                    _ => Point::LeafForList,
                });
                return Some(value);
            }
            // An object where a list is declared, and the reverse.
            5 if !leaf => {
                return (lists > 0).then(|| {
                    hit(Point::ObjectForList);
                    self.planned(shape, objects)
                });
            }
            3 | 6 if !leaf => {
                return (lists == 0).then(|| {
                    hit(Point::ListForObject);
                    Outcome::List((0..self.choices.below(3)).map(|_| self.planned(shape, objects)).collect())
                });
            }
            3 => Mistake::List,
            4 => Mistake::Nothing,
            5 => Mistake::Object,
            _ => Mistake::Objects,
        };
        let fits = match mistake {
            Mistake::Nothing | Mistake::Two => true,
            Mistake::List | Mistake::Objects => lists == 0,
            Mistake::Unnamed | Mistake::Elsewhere(_) => false,
            Mistake::Unreported => !is_item && shape.special,
            // Such a one was made above, or not.
            Mistake::Object => lists > 0 || shape.kind != Kind::Whole,
        };
        fits.then_some(Outcome::Mistake(mistake))
    }

    /// Adds an object of a type that the field was planned for.
    fn planned(&mut self, shape: &Shape, objects: &mut Vec<Obj>) -> Outcome {
        let node = self.node(shape.children[0]);
        objects.push(Obj { node, token: None });
        Outcome::Object(objects.len() - 1)
    }

    /// Text at one level of a field: JSON, or now and then something that is not.
    fn json(&mut self) -> Text {
        let value = if self.choices.odds(12) {
            // Around the limit to which checked text may be nested.
            let depth = manifold_engine::json::MAX_DEPTH - 2 + self.choices.below(5);
            hit(Point::DeepText);
            (0..depth).fold(Value::Int(1), |value, level| if level % 2 == 0 { Value::List(vec![value]) } else { Value::Object(vec![("d".into(), value)]) })
        } else {
            self.any_value(0)
        };
        let mut json = value.to_json(self.choices.byte() % 8);
        if self.choices.byte() % 8 == 1 {
            json = format!(" \r\n{json}\t ");
        }
        let via = match self.choices.byte() % 4 {
            2 => Via::Trusted,
            _ => Via::Json,
        };
        if self.choices.odds(self.rates.error) {
            hit(Point::BadText);
            json = match self.choices.byte() % 8 {
                0 => String::new(),
                1 => " \n".into(),
                // What is not checked must be JSON, or the response is none.
                _ if via != Via::Json => json,
                2 => json[..json.len() - json.chars().last().map_or(0, char::len_utf8)].into(),
                3 => format!("{json},"),
                4 => format!("{json}{json}"),
                5 => "[1,]".into(),
                // Half of a surrogate pair where the other half is not.
                _ => {
                    hit(Point::HalfPair);
                    self.choices.pick(&[r#""\ud800""#, r#""a\uDE00b""#, r#"["\ud83d\n"]"#, r#"{"\uD83Dx":1}"#, r#""\ud83d\u0041""#, r#""\ude00\ud83d""#, r#""\ud83d\ude00\udbff""#]).into()
                }
            };
        }
        let mut errors = Vec::new();
        if self.choices.byte() % 3 == 2 {
            hit(Point::TextErrors);
            for _ in 0..self.choices.below(4) {
                let steps = self.choices.below(4);
                let path = (0..steps).map(|_| if self.choices.byte() % 2 == 1 { PathStep::Index(self.choices.below(256)) } else { PathStep::Key(self.text()) }).collect();
                errors.push((self.failing(), path));
            }
        }
        // Two numbers side by side may be another number.
        debug_assert!(via == Via::Json || json::parse(json.as_bytes()).is_ok() || json.trim().is_empty());
        Text { json, via, errors }
    }

    fn any_value(&mut self, depth: usize) -> Value {
        match self.choices.byte() % 8 {
            0 => Value::Int(i64::from(self.choices.byte())),
            1 => Value::Null,
            2 => Value::Bool(self.choices.byte() % 2 == 1),
            3 => Value::Float(self.float()),
            4 | 5 if depth < 3 => Value::List((0..self.choices.below(4)).map(|_| self.any_value(depth + 1)).collect()),
            6 | 7 if depth < 3 => Value::Object((0..self.choices.below(4)).map(|_| (self.text(), self.any_value(depth + 1))).collect()),
            _ => Value::Str(self.text()),
        }
    }

    fn items(&mut self, shape: &Shape, lists: usize, id: usize, objects: &mut Vec<Obj>) -> Vec<Outcome> {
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
            items.push(self.outcome(shape, lists, id, true, objects));
        }
        let end = self.choices.taken();
        for index in PATTERN..count {
            self.choices.go_to(starts[index % PATTERN]);
            items.push(self.outcome(shape, lists, id, true, objects));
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

    /// An integer that may be larger than an `Int`.
    fn long(&mut self, id: usize) -> i64 {
        match self.choices.byte() % 4 {
            0 | 1 => self.int(id),
            2 => self.choices.pick(&LONGS),
            _ => self.choices.word() as i64,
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

    fn failing(&mut self) -> Failing {
        self.failures += 1;
        Failing { message: self.message(), ..Failing::numbered(self.failures - 1) }
    }

    fn message(&mut self) -> String {
        if self.choices.odds(40) { self.text() } else { format!("e{}", self.choices.byte() % 16) }
    }
}

/// What the outcomes of a field look like.
struct Shape {
    kind: Kind,
    lists: usize,
    children: Vec<usize>,
    special: bool,
    needed: bool,
    shared: bool,
    is_abstract: bool,
    /// The field for which the same effect files a row that this one has no position for.
    elsewhere: Option<usize>,
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.when().fmt(f)
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, of) in self.enums.iter().enumerate() {
            writeln!(f, "enum {place}, {}: {:?}", of.name, of.values)?;
        }
        for (index, position) in self.positions.iter().enumerate() {
            write!(f, "position {index}{}", if index == self.root { ", the root" } else { "" })?;
            writeln!(f, "{}", if position.rules.is_empty() { String::new() } else { format!(", with the rules {:?}", position.rules) })?;
            for field in &position.fields {
                write!(f, "  {:?}: {} ({:?})", field.key, reference::type_name(&field.ty, 0), field.ty.kind)?;
                if !field.children.is_empty() {
                    write!(f, " -> positions {:?}{}", field.children, if field.shared { ", shared" } else { "" })?;
                }
                if let Some(by) = field.links.provided_by {
                    write!(f, ", provided by {:?}", position.fields[by].key)?;
                }
                for need in &field.links.needs {
                    write!(f, ", needs {:?}", position.fields[*need].key)?;
                }
                match field.argument {
                    None => {}
                    Some(Argument::Constant(argument)) => write!(f, ", with the argument {argument}")?,
                    Some(Argument::Variable(index)) => write!(f, ", with variable {index}")?,
                }
                if let Some(rest) = field.refuses {
                    write!(f, ", which its recipe refuses if it is {}", if rest == 0 { "even" } else { "odd" })?;
                }
                if field.cost > 0 {
                    write!(f, ", costs {}", field.cost)?;
                }
                if field.own > 0 {
                    write!(f, ", charges {} by itself", field.own)?;
                }
                if !field.rules.is_empty() {
                    write!(f, ", with the rules {:?}", field.rules)?;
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
        writeln!(f, "variables {:?}{}", self.variables, if self.has_rules() { format!(", viewer {}", self.viewer) } else { String::new() })?;
        writeln!(f, "a key costs {} where a loader is not shared, and {} where it is", self.loads[0], self.loads[1])?;
        writeln!(f, "the failures that keep a value: {:#010x}, their kinds: {:#010x}{}", self.kept, self.kinds, if self.repeats { ", given again as clones" } else { "" })?;
        writeln!(f, "data")?;
        self.print_node(f, &self.data.node, 1, &mut Vec::new())
    }
}

/// How many objects a report shows.
const MOST_OBJECTS: usize = 60;

impl Model {
    fn print_node(&self, f: &mut fmt::Formatter<'_>, node: &Node, indent: usize, shown: &mut Vec<usize>) -> fmt::Result {
        let pad = "  ".repeat(indent);
        if shown.contains(&node.id) {
            return writeln!(f, "{pad}object #{}, as above", node.id);
        }
        shown.push(node.id);
        if shown.len() >= MOST_OBJECTS {
            return if shown.len() == MOST_OBJECTS { writeln!(f, "{pad}... ({} objects)", self.nodes) } else { Ok(()) };
        }
        let Some(position) = self.positions.get(node.position) else {
            return writeln!(f, "{pad}object #{} of the unplanned type {}", node.id, node.position);
        };
        write!(f, "{pad}object #{} at position {}", node.id, node.position)?;
        if self.key(node.id) != node.id {
            write!(f, ", which loaders know as #{}", self.key(node.id))?;
        }
        if let Some(failing) = self.barred(node) {
            write!(f, ", kept away: {}", failing.message)?;
        }
        writeln!(f)?;
        for (index, outcome) in node.outcomes.iter().enumerate() {
            writeln!(f, "{pad}  {:?} = {outcome:?}", position.fields[index].key)?;
            for child in &node.children[index] {
                self.print_node(f, &child.node, indent + 2, shown)?;
            }
        }
        Ok(())
    }
}
