//! The pieces of work that the observer of a request is told of, held against the rules for them:
//! which there are, that nothing runs outside of the one it is a part of, and when each ends.
//!
//! The rig tells the [`Ledger`] of two kinds of things: what the engine said to the observer, and what
//! kernels, futures and batchers saw of it. What is wrong is a sentence, which is the rig's to report.

use manifold_engine::{Work, WorkKind};

use crate::choices::Choices;
use crate::cover::{Point, hit};

/// How an observer takes what it is told: eight decisions, which the pieces of work go through in
/// turns. All zeros is an observer that follows everything and runs each part once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attention(pub [u8; 8]);

impl Attention {
    pub fn read(choices: &mut Choices<'_>) -> Attention {
        Attention([(); 8].map(|()| choices.byte()))
    }

    /// How often the observer runs each part of piece number `number`, if it follows it.
    fn calls(self, number: usize) -> Option<usize> {
        match self.0[number % self.0.len()] % 8 {
            3 | 4 => None,
            5 => Some(0),
            6 => Some(2),
            _ => Some(1),
        }
    }
}

/// Something wrong, in a sentence.
pub type Wrong = Result<(), String>;

/// A piece of work.
struct Piece {
    kind: WorkKind,
    name: String,
    size: usize,
    /// How often each of its parts is run, if it is followed.
    calls: Option<usize>,
    /// How many of its parts ran.
    parts: usize,
    /// How many futures it left behind that are not ready, and whether one of them was dropped.
    left: usize,
    interrupted: bool,
    ended: bool,
}

impl Piece {
    fn is(&self, kind: WorkKind, name: &str) -> bool {
        self.kind == kind && self.name == name
    }

    /// Whether what runs as a part of it is seen to do so.
    fn is_seen(&self) -> bool {
        self.calls.is_some_and(|calls| calls > 0)
    }
}

impl std::fmt::Display for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {:?} of size {}", self.kind, self.name, self.size)
    }
}

/// What the observer of one request was told.
#[derive(Default)]
pub struct Ledger {
    attention: Attention,
    /// In the order in which they started: the operation is the first.
    pieces: Vec<Piece>,
    /// Those that run just now and are seen to, the innermost last.
    inside: Vec<usize>,
    /// The piece that was told of last, until something is seen to start for it.
    told: Option<usize>,
    /// The piece that ran last, until something else happens.
    last: Option<usize>,
    /// The first piece that ended before a future that it left behind was ready or dropped.
    early: Option<usize>,
}

impl Ledger {
    pub fn new(attention: Attention) -> Ledger {
        Ledger { attention, ..Ledger::default() }
    }

    /// The observer is told that `work` starts. Returns the number of the piece, how often each part of
    /// it is to be run, if it is to be followed, and what is wrong.
    pub fn tells(&mut self, work: Work<'_>, operation: &str) -> (usize, Option<usize>, Wrong) {
        let number = self.pieces.len();
        let calls = self.attention.calls(number);
        let piece = Piece { kind: work.kind, name: work.name.to_owned(), size: work.size, calls, parts: 0, left: 0, interrupted: false, ended: false };
        let wrong = self.fits(&piece, operation);
        hit(match calls {
            None => Point::WorkLeftOut,
            Some(0) => Point::WorkNotRun,
            Some(1) => Point::WorkFollowed,
            Some(_) => Point::WorkRunTwice,
        });
        self.pieces.push(piece);
        // What the operation starts with is seen to run inside it, and by nobody else.
        self.told = (number > 0).then_some(number);
        (number, calls, wrong)
    }

    /// Whether `piece` may start now.
    fn fits(&mut self, piece: &Piece, operation: &str) -> Wrong {
        self.settles()?;
        if let Some(told) = self.told {
            return Err(format!("the observer was told of {piece}, and nothing had started for {}", self.pieces[told]));
        }
        let first = self.pieces.is_empty();
        if first != (piece.kind == WorkKind::Operation) {
            return Err(format!("the observer was told of {piece}, as piece number {}", self.pieces.len()));
        }
        if first && !(piece.is(WorkKind::Operation, operation) && piece.size == 1) {
            return Err(format!("the observer was told of {piece}, and the plan is called {operation:?}"));
        }
        self.stands(first, || format!("the observer was told of {piece}"))
    }

    /// Checks that nothing but the operation runs, or nothing at all if `outside`.
    fn stands(&self, outside: bool, what: impl FnOnce() -> String) -> Wrong {
        let operation = !outside && self.pieces.first().is_some_and(Piece::is_seen);
        if self.inside[..] == [0][..usize::from(operation)] {
            return Ok(());
        }
        let inside: Vec<String> = self.inside.iter().map(|number| self.pieces[*number].to_string()).collect();
        Err(format!("{}, and what ran then was {inside:?}", what()))
    }

    /// The piece that ran last has ended if it left nothing behind.
    fn settles(&mut self) -> Wrong {
        match self.last.take().map(|last| &self.pieces[last]) {
            Some(piece) if !piece.ended && piece.left == 0 => Err(format!("{piece} left nothing behind, and did not end")),
            _ => Ok(()),
        }
    }

    /// Something starts that the observer was to be told of just before: the effect or the batch called
    /// `name`, for `size` things.
    pub fn starts(&mut self, kind: WorkKind, name: &str, size: usize) -> Wrong {
        let Some(told) = self.told.take() else {
            return Err(format!("{kind:?} {name:?} of size {size} started, and the observer was not told"));
        };
        let piece = &self.pieces[told];
        if !piece.is(kind, name) || piece.size != size {
            return Err(format!("{kind:?} {name:?} of size {size} started, and the observer was told of {piece}"));
        }
        self.runs(kind, name, piece.is_seen())
    }

    /// Something happens that is a part of the effect or the batch called `name`. If its piece is `seen`
    /// to run, and not only perhaps, it has to run now.
    fn runs(&self, kind: WorkKind, name: &str, seen: bool) -> Wrong {
        match self.inside.last().filter(|number| **number > 0).map(|number| &self.pieces[*number]) {
            Some(piece) if piece.is(kind, name) => Ok(()),
            Some(piece) => Err(format!("a part of {kind:?} {name:?} ran inside of {piece}")),
            None if seen => Err(format!("a part of {kind:?} {name:?} ran outside of it")),
            None => Ok(()),
        }
    }

    /// Something happens that is a part of the effect or the batch called `name`.
    pub fn goes_on(&self, kind: WorkKind, name: &str) -> Wrong {
        self.runs(kind, name, self.attention == Attention::default())
    }

    /// Something happens that is a part of the operation and of no other work.
    pub fn is_outside(&self, what: impl FnOnce() -> String) -> Wrong {
        self.stands(false, what)
    }

    /// The observer runs a part of piece number `number`.
    pub fn enters(&mut self, number: usize) -> Wrong {
        let settled = self.settles();
        let piece = &mut self.pieces[number];
        piece.parts += 1;
        let wrong = if piece.ended { Err(format!("{piece} ran after it had ended")) } else { settled };
        let wrong = wrong.and_then(|()| self.stands(number == 0, || format!("a part of {} ran", self.pieces[number])));
        self.inside.push(number);
        wrong
    }

    /// The part of piece number `number` is over.
    pub fn leaves(&mut self, number: usize) -> Wrong {
        let settled = self.settles();
        self.inside.pop();
        self.last = (number > 0).then_some(number);
        settled
    }

    /// Piece number `number` has ended.
    pub fn ends(&mut self, number: usize) -> Wrong {
        let piece = &mut self.pieces[number];
        if std::mem::replace(&mut piece.ended, true) {
            return Err(format!("{piece} ended twice"));
        }
        if piece.parts > 1 {
            hit(Point::WorkParts);
        }
        if piece.left > 0 {
            self.early.get_or_insert(number);
        }
        if number > 0 {
            return Ok(());
        }
        match self.pieces.iter().find(|piece| piece.calls.is_some() && !piece.ended) {
            Some(piece) => Err(format!("the operation ended before {piece}")),
            None => Ok(()),
        }
    }

    /// The innermost piece that is seen to run: what a future that is made now is a part of.
    pub fn innermost(&self) -> Option<usize> {
        self.inside.last().copied()
    }

    /// A future that was made in `within` is pending, or not any more. `dropped` says that it never got to
    /// be ready.
    pub fn flies(&mut self, within: Option<usize>, in_flight: bool, dropped: bool) {
        if let Some(piece) = within.map(|within| &mut self.pieces[within]) {
            piece.left = if in_flight { piece.left + 1 } else { piece.left - 1 };
            piece.interrupted |= dropped;
        }
    }

    /// A future that was made in `within` is polled.
    pub fn polled(&self, within: Option<usize>) -> Wrong {
        if self.innermost() == within {
            return Ok(());
        }
        let name = |number: Option<usize>| number.map_or("nothing".to_owned(), |number| self.pieces[number].to_string());
        Err(format!("a future that was made in {} was polled in {}", name(within), name(self.innermost())))
    }

    /// The batch that the observer was told of last, if nothing was seen to start for it: its name and its
    /// size.
    pub fn not_started(&self) -> Option<(String, usize)> {
        self.told.map(|told| &self.pieces[told]).filter(|piece| piece.kind == WorkKind::Batch).map(|piece| (piece.name.clone(), piece.size))
    }

    /// That batch is right to have started nothing.
    pub fn is_refused(&mut self) {
        self.told = None;
    }

    /// Whether some work but the operation was over before all that it left behind was ready.
    pub fn was_interrupted(&self) -> bool {
        self.pieces.iter().skip(1).any(|piece| piece.interrupted)
    }

    /// Nothing is left of what ran until now: of the request, or of the scope of one root field if the
    /// operation `goes_on`. `cut` says that it was cut short, which ends work that is not done.
    pub fn is_over(&mut self, goes_on: bool, cut: bool) -> Wrong {
        self.settles()?;
        if let Some(early) = self.early.filter(|_| !cut) {
            return Err(format!("{} ended before the futures that it left behind were ready", self.pieces[early]));
        }
        if let Some(told) = self.told {
            return Err(format!("the observer was told of {}, and nothing started", self.pieces[told]));
        }
        if self.pieces.is_empty() {
            return Err("the observer was not told of an operation".to_owned());
        }
        self.has_ended(goes_on)
    }

    /// The observer was told of nothing, as is right for a request that was never polled.
    pub fn is_blank(&self) -> Wrong {
        self.pieces.first().map_or(Ok(()), |piece| Err(format!("the observer was told of {piece}, and the request was never polled")))
    }

    /// Every piece that is followed has ended, but for the operation if it `goes_on`.
    pub fn has_ended(&self, goes_on: bool) -> Wrong {
        match self.pieces.iter().skip(usize::from(goes_on)).find(|piece| piece.calls.is_some() && !piece.ended) {
            Some(piece) => Err(format!("{piece} has not ended")),
            None => Ok(()),
        }
    }
}
