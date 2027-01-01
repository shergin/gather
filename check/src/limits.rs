//! Limits of requests: what a case says of them, and what the rig knows of a request that has some.

use std::collections::{HashMap, HashSet};
use std::fmt;

use manifold_engine::{Budget, Cut, ErrorKind, PathStep, Response};

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::model::{Model, Node};
use crate::reference::Progress;
use crate::render::Rendering;
use crate::rig::Run;

/// A part of what the same request takes without limits.
#[derive(Clone, Copy, Debug)]
pub struct Share {
    form: u8,
    amount: u8,
}

impl Share {
    fn read(choices: &mut Choices<'_>) -> Share {
        Share { form: choices.byte() % 4, amount: choices.byte() }
    }

    pub fn of(self, total: usize) -> usize {
        let amount = usize::from(self.amount);
        match self.form {
            // Around all of it.
            0 => (total + amount % 7).saturating_sub(3),
            // Next to nothing.
            1 => amount % 8,
            _ => total * amount / 256,
        }
    }
}

/// When a request is stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    /// Before this poll, and on several threads from another one, sooner or later.
    Poll(usize),
    /// When this many kernels were called and futures polled, by the one that comes next.
    Event(usize),
}

/// The limits of one more run of a rendering. None of them is there if all bytes are zero.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub errors: Option<usize>,
    pub bytes: Option<Share>,
    pub objects: Option<Share>,
    pub halt: Option<Halt>,
    pub points: Option<Share>,
}

impl Limits {
    pub fn read(choices: &mut Choices<'_>) -> Limits {
        // One bit for each limit. Most have one, and some have several.
        let kinds = choices.pick(&[0, 1, 2, 4, 8, 4, 8, 2, 12, 5, 10, 6, 9, 15, 0, 0]);
        let mut limits = Limits::default();
        if kinds & 1 != 0 {
            limits.errors = Some(choices.below(6));
        }
        if kinds & 2 != 0 {
            limits.bytes = Some(Share::read(choices));
        }
        if kinds & 4 != 0 {
            limits.objects = Some(Share::read(choices));
        }
        if kinds & 8 != 0 {
            let form = choices.byte();
            let most = [3, 8, 24, 96][usize::from(form >> 2) % 4];
            let count = choices.below(most);
            limits.halt = Some(if form % 2 == 1 { Halt::Poll(count) } else { Halt::Event(count) });
        }
        limits
    }

    /// Reads a budget of points, for a request that may spend some. Often it is the only limit.
    pub fn read_points(&mut self, choices: &mut Choices<'_>) {
        if choices.odds(215) {
            let points = Some(Share::read(choices));
            let others = if choices.odds(130) { Limits::default() } else { *self };
            *self = Limits { points, ..others };
        }
    }

    pub fn are_there(&self) -> bool {
        self.points.is_some() || self.errors.is_some() || self.bytes.is_some() || self.objects.is_some() || self.halt.is_some()
    }

    /// The budget for a request that takes `points`, `objects` and `bytes` without one, with all errors
    /// listed.
    pub fn budget(&self, points: u64, objects: usize, bytes: usize) -> Budget {
        let share = |share: Option<Share>, total| share.map_or(usize::MAX, |share| share.of(total));
        let points = self.points.map_or(u64::MAX, |share| share.of(usize::try_from(points).expect("costs are small")) as u64);
        Budget { points, objects: share(self.objects, objects), bytes: share(self.bytes, bytes), errors: usize::MAX }
    }

    /// Notes which there are.
    pub fn count(&self) {
        let kinds = [
            (self.errors.is_some(), Point::LimitErrors),
            (self.bytes.is_some(), Point::LimitBytes),
            (self.objects.is_some(), Point::LimitObjects),
            (self.halt.is_some(), Point::LimitStop),
            (self.points.is_some(), Point::LimitPoints),
        ];
        kinds.iter().filter(|(there, _)| *there).for_each(|(_, point)| hit(*point));
        if kinds.iter().filter(|(there, _)| *there).count() > 1 {
            hit(Point::LimitSeveral);
            if self.points.is_some() {
                hit(Point::LimitPointsAnd);
            }
        }
    }
}

impl fmt::Display for Limits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "errors {:?}, bytes {:?}, objects {:?}, stopped {:?}, points {:?}", self.errors, self.bytes, self.objects, self.halt, self.points)
    }
}

// ---- What the rig knows -----------------------------------------------------------------

/// What a kernel hands over for a field of one object, as far as a budget of objects is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Something that is stored whatever the budget is.
    Plain,
    /// One object that is not a row yet.
    One,
    /// A list in which objects may be.
    List,
}

/// What became of a field, at the rows of one object.
#[derive(Clone, Copy, Default)]
struct Marks {
    resolved: usize,
    refused: usize,
}

/// Where a request was cut short.
#[derive(Clone, Copy)]
struct End {
    /// The root field of a serial operation that it was in.
    root: Option<usize>,
    /// Whether the work of that root field, or of the request, was done.
    writing: bool,
}

/// What a request has gathered, and what of it was refused. A `root` is a root field of a serial
/// operation, and `None` for any other.
#[derive(Default)]
pub struct Meter {
    /// Whether the request has limits. If not, only objects are counted.
    pub on: bool,
    /// The objects that were taken.
    pub gathered: usize,
    /// The rows of all frames but those of the root.
    pub framed: usize,
    pub budget: usize,
    /// How many bytes the response may have.
    bytes: usize,
    /// How many objects there is room for, as long as none was refused.
    room: usize,
    /// How many points the request may have, how many are left, and how many were charged.
    pub bound: u64,
    rest: u64,
    pub spent: u64,
    /// Set when objects or points were refused, whichever came first. No object is taken after
    /// that and nothing is charged, whatever is left.
    refused: Option<(Cut, End)>,
    /// Whether points may have been refused where nobody saw it: work is left that the points do not
    /// cover, and something else may have ended the request before its turn.
    unsure: bool,
    /// Set when the request was stopped on its own thread.
    stopped: Option<End>,
    /// By root field, object and field.
    marks: HashMap<(Option<usize>, usize, usize), Marks>,
    /// Where the rows are whose field fails for want of arguments, by root field, object and field: the
    /// number of the frame, or 0 if it is known that the field was resolved there. No kernel is called.
    unmade: HashMap<(Option<usize>, usize, usize), usize>,
    /// How many frames were opened.
    frames: usize,
    /// By root field and object: how many rows it is.
    rows: HashMap<(Option<usize>, usize), usize>,
    /// By root field: how much was encoded for stored values.
    stored: HashMap<Option<usize>, usize>,
    /// The root fields that were run, and the last one.
    entered: HashSet<usize>,
    last: Option<usize>,
    /// While the list is handed over that is the first thing refused: how many of its objects
    /// there is still room for. Only to note how it was refused.
    left: Option<usize>,
}

impl Meter {
    pub fn new(on: bool, budget: Budget) -> Meter {
        Meter { on, budget: budget.objects, bytes: budget.bytes, room: budget.objects, bound: budget.points, rest: budget.points, ..Meter::default() }
    }

    /// Whether something was refused, which cuts the request short.
    pub fn is_full(&self) -> bool {
        self.refused.is_some()
    }

    /// What was refused first.
    pub fn refusal(&self) -> Option<Cut> {
        self.refused.map(|(cut, _)| cut)
    }

    /// Whether `points` are there.
    pub fn covers(&self, points: u64) -> bool {
        points <= self.rest
    }

    /// The engine started work that costs `points`, so it has charged them. Returns whether they
    /// were there.
    pub fn pays(&mut self, points: u64) -> bool {
        let covered = self.refused.is_none() && self.covers(points);
        self.rest = self.rest.saturating_sub(points);
        self.spent += points;
        covered
    }

    /// A kernel or a batcher asks for `points`. Returns what it should be told.
    pub fn charges(&mut self, root: Option<usize>, points: u64) -> bool {
        if self.is_full() {
            return false;
        }
        if self.covers(points) {
            return self.pays(points);
        }
        self.refuses_points(root);
        false
    }

    /// Work was not started for want of points.
    pub fn refuses_points(&mut self, root: Option<usize>) {
        self.refuses(Cut::Points, root);
    }

    /// Whether something may have ended the request before it got to work that was left.
    pub fn may_have_ended(&self) -> bool {
        self.stopped.is_some() || self.has_stored_too_much()
    }

    /// Points may have been refused.
    pub fn is_unsure(&mut self) {
        self.unsure = true;
    }

    /// Whether `count` more objects are taken.
    fn fits(&self, count: usize) -> bool {
        !self.is_full() && count <= self.room
    }

    /// The root fields of a serial operation that were run.
    pub fn entered(&self) -> &HashSet<usize> {
        &self.entered
    }

    /// Whether the request was stopped on its own thread.
    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// Whether more was encoded for the stored values of a scope than the response may have.
    pub fn has_stored_too_much(&self) -> bool {
        self.stored.values().any(|stored| *stored > self.bytes)
    }

    pub fn enters(&mut self, root: usize) {
        self.entered.insert(root);
        self.last = Some(root);
    }

    pub fn stops(&mut self, root: Option<usize>, writing: bool) {
        self.stopped.get_or_insert(End { root, writing });
    }

    fn refuses(&mut self, cut: Cut, root: Option<usize>) {
        self.refused.get_or_insert((cut, End { root, writing: false }));
    }

    fn takes(&mut self, root: Option<usize>, objects: &[usize]) {
        self.gathered += objects.len();
        self.room = self.room.saturating_sub(objects.len());
        if self.on {
            for object in objects {
                *self.rows.entry((root, *object)).or_default() += 1;
            }
        }
    }

    /// Something is handed over for `field` of `object`: `fresh` are its objects that are no rows
    /// yet, and `bytes` tells how much of it is encoded.
    pub fn hands(&mut self, root: Option<usize>, (object, field): (usize, usize), shape: Shape, fresh: &[usize], bytes: impl FnOnce() -> usize) {
        let (count, full) = (fresh.len(), self.is_full());
        self.left = None;
        if !self.on {
            return self.takes(root, fresh);
        }
        // No list is stored after a refusal, not even an empty one. What holds no object is.
        let taken = match shape {
            Shape::Plain => true,
            Shape::One | Shape::List => self.fits(count),
        };
        let marks = self.marks.entry((root, object, field)).or_default();
        if taken {
            marks.resolved += 1;
            self.takes(root, fresh);
            *self.stored.entry(root).or_default() += bytes();
            return;
        }
        marks.refused += 1;
        match shape {
            Shape::One if full => hit(Point::ObjectsLater),
            Shape::One => hit(Point::ObjectsOne),
            _ if !full => self.left = Some(self.room),
            _ => {}
        }
        self.refuses(Cut::Objects, root);
    }

    /// `object` was given to be filed, and it was or not. Returns whether that is wrong.
    pub fn files(&mut self, root: Option<usize>, object: usize, filed: bool) -> bool {
        let wrong = filed != self.fits(1);
        if filed {
            self.takes(root, &[object]);
        } else if self.on && !self.is_full() {
            hit(Point::ObjectsFile);
            self.refuses(Cut::Objects, root);
        }
        wrong
    }

    /// A frame is opened.
    pub fn opens(&mut self) {
        self.frames += 1;
    }

    /// `field` fails for `object` for want of arguments, if the request gets to that field of the
    /// frame that was just opened. `resolved` says that it has.
    pub fn fails(&mut self, root: Option<usize>, object: usize, field: usize, resolved: bool) {
        self.unmade.insert((root, object, field), if resolved { 0 } else { self.frames });
    }

    /// Whether the request did not get to `field` of `object`, which fails for want of arguments.
    /// `None` if it had opened the frame and work was refused after that.
    fn lacks_unmade(&self, root: Option<usize>, object: usize, field: usize) -> Option<bool> {
        match self.unmade.get(&(root, object, field)) {
            None => Some(true),
            // Nothing but a refusal keeps a field from being resolved once its frame is open, and
            // then no other frame is opened.
            Some(frame) if *frame < self.frames || !(self.is_full() || self.unsure) => Some(false),
            Some(_) => None,
        }
    }

    fn lacks(&self, root: Option<usize>, object: usize, field: usize) -> Option<bool> {
        let marks = self.marks.get(&(root, object, field)).copied().unwrap_or_default();
        let rows = self.rows.get(&(root, object)).copied().unwrap_or(1);
        match marks {
            Marks { resolved: 0, .. } => Some(true),
            Marks { resolved, refused: 0 } if resolved >= rows => Some(false),
            _ => None,
        }
    }
}

// ---- What may have happened ---------------------------------------------------------------

/// One account of a request that has limits: why its work ended, and where. On one thread there is
/// one that is right. When it was stopped from another thread nobody saw where it was then.
#[derive(Clone, Copy)]
pub struct Account(Option<(Cut, End)>);

/// The accounts that `meter` leaves open. `elsewhere` says that the request was stopped from
/// another thread.
pub fn accounts(meter: &Meter, elsewhere: bool) -> Vec<Account> {
    let last = meter.last;
    let mut open = match (meter.refused, meter.stopped) {
        (Some(refused), _) => return vec![Account(Some(refused))],
        (_, Some(end)) => vec![Account(Some((Cut::Stop, end)))],
        _ if elsewhere => {
            let end = |writing| Account(Some((Cut::Stop, End { root: last, writing })));
            vec![end(false), end(true), Account(None)]
        }
        _ => vec![Account(None)],
    };
    if meter.unsure {
        hit(Point::PointsUnsure);
        open.push(Account(Some((Cut::Points, End { root: last, writing: false }))));
    }
    open
}

/// A request that has limits, by one account of it.
pub struct Seen<'a> {
    pub meter: &'a Meter,
    pub account: Account,
    pub serial: bool,
    pub model: &'a Model,
    pub rendering: &'a Rendering,
    /// By position and field: whether results are stored.
    pub stored: &'a [Vec<bool>],
    /// The positions where what arrives is not known.
    pub opaque: &'a [bool],
    /// The fields for which arguments were made, or could not be, in the last scope.
    pub made: &'a HashSet<(usize, usize)>,
    pub response: &'a Response,
}

impl Progress for Seen<'_> {
    fn reason(&self) -> Option<Cut> {
        let (cut, end) = self.account.0?;
        // Only a serial operation looks again once it writes.
        (self.serial || !end.writing).then_some(cut)
    }

    fn lacks(&self, root: Option<usize>, node: &Node, field: usize, path: &[PathStep]) -> bool {
        let Some((_, end)) = self.account.0 else { return false };
        if self.serial && path.len() == 1 && !self.meter.entered.contains(&field) {
            hit(Point::CutSerial);
            if !self.stored[node.position][field] {
                hit(Point::CutSerialPure);
            }
            return true;
        }
        if end.root != root || end.writing || !self.stored[node.position][field] {
            return false;
        }
        let lacks = match self.model.refusing(node.position, field) {
            Some(refusing) => self.lacks_unmade(root, node, field, refusing),
            None => self.meter.lacks(root, node.id, field),
        };
        lacks.unwrap_or_else(|| {
            hit(Point::CutTaken);
            self.response.errors.iter().any(|error| error.kind == ErrorKind::Cut && error.path == path)
        })
    }

    fn too_long(&self, root: Option<usize>) -> bool {
        // Where something else ended the work, nobody looked after that.
        let looked = self.account.0.is_none_or(|(_, end)| end.root != root || end.writing);
        looked && self.meter.stored.get(&root).is_some_and(|stored| *stored > self.meter.bytes)
    }

    fn text(&self, node: &Node, field: usize) -> Option<usize> {
        self.rendering.text(self.model, node, field).map(|text| text.trim_matches([' ', '\t', '\n', '\r']).len())
    }
}

impl Seen<'_> {
    /// Whether the request did not get to a field whose arguments cannot be made. The rig sees the
    /// recipe of the field `refusing` fail once, and nothing of the rows. `None` if it cannot tell.
    fn lacks_unmade(&self, root: Option<usize>, node: &Node, field: usize, refusing: usize) -> Option<bool> {
        let position = &self.model.positions[node.position];
        if !self.made.contains(&(node.position, refusing)) {
            hit(Point::RefusedLacks);
            return Some(true);
        }
        hit(Point::RefusedCut);
        if self.opaque[node.position] {
            return None;
        }
        let lacks = self.meter.lacks_unmade(root, node.id, field);
        // An effect that needs others starts some time after its frame is opened.
        lacks.filter(|lacks| *lacks || position.fields[position.leader(field)].links.needs.is_empty())
    }
}

impl Run {
    /// `count` objects of a list are about to be handed over, `at_once` or as an item. Notes which
    /// of the two is refused, if it is the first that is.
    pub fn passes(&self, count: usize, at_once: bool) {
        self.with_meter(|meter, _| {
            let Some(left) = &mut meter.left else { return };
            if *left < count {
                hit(if at_once { Point::ObjectsExtend } else { Point::ObjectsItem });
                meter.left = None;
            } else {
                *left -= count;
            }
        });
    }
}
