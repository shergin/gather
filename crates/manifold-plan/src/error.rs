//! What is wrong with a document for a schema: every reason, together.

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use manifold_engine::Error as Failed;
use manifold_syntax::{Location, Span};

/// One thing that is wrong with a document for the schema it was bound to, with a request
/// for an operation of it, or with the code that is given for a schema.
///
/// An error of a document says where in its text it is, and so does an error of a request's
/// variables: where the variable is defined. An error that is not about the text, such as an
/// operation that the document does not have, says nothing of a place.
///
/// Two errors are equal if they say the same of the same place.
#[derive(Clone, Debug)]
pub struct Error {
    message: String,
    place: Option<(Span, Location)>,
    failure: Option<Arc<Failed>>,
}

impl PartialEq for Error {
    fn eq(&self, other: &Error) -> bool {
        // A failure may have kept a value of any type, which cannot be compared.
        (&self.message, &self.place) == (&other.message, &other.place)
    }
}

impl Eq for Error {}

impl Error {
    /// A message quotes names and values of the document, which can be as long as the
    /// document. One that is longer than a message should be has its middle cut out: what is
    /// wrong is said at its end, and what it is about at its start.
    pub(crate) fn new(message: impl Into<String>) -> Error {
        const HALF: usize = 150;
        let mut message = message.into();
        if message.chars().nth(2 * HALF).is_some() {
            let head = message.char_indices().nth(HALF).map_or(0, |(at, _)| at);
            let tail = message.char_indices().nth_back(HALF - 1).map_or(0, |(at, _)| at);
            // A new text, so that what the long one took is given back.
            message = format!("{}...{}", &message[..head], &message[tail..]);
        }
        Error { message, place: None, failure: None }
    }

    /// Says which part of the text the error is about. Its line and column are found later,
    /// for all errors together ([`locate`]).
    pub(crate) fn at(mut self, span: Span) -> Error {
        self.place = Some((span, Location { line: 1, column: 1 }));
        self
    }

    /// Says which part of the text the error is about, where its line and column are known
    /// already.
    pub(crate) fn placed(mut self, span: Span, location: Location) -> Error {
        self.place = Some((span, location));
        self
    }

    /// Keeps the engine's error that this one says.
    pub(crate) fn of(mut self, failure: Failed) -> Error {
        self.failure = Some(Arc::new(failure));
        self
    }

    /// The error of the engine's that this one was made of, if a subscription could not be
    /// opened ([`Step::Source`](crate::Step::Source)): the resolver that opens it failed, its
    /// arguments could not be made, or the request had not the points for it, which its kind
    /// says (`ErrorKind::Cut`). It has the value that a failure came from
    /// ([`Error::source`](manifold_engine::Error::source)). Nothing else that a request is
    /// refused for has one, and nor has a subscription that was stopped before it opened.
    pub fn failure(&self) -> Option<&Failed> {
        self.failure.as_deref()
    }

    /// What is wrong, without where.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The part of the text this is about.
    pub fn span(&self) -> Option<Span> {
        self.place.map(|(span, _)| span)
    }

    /// Where [`span`](Error::span) starts.
    pub fn location(&self) -> Option<Location> {
        self.place.map(|(_, location)| location)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        match self.place {
            Some((_, location)) => write!(f, ", at line {}, column {}", location.line, location.column),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Error {}

/// Finds the line and column of every error, in one walk through the text.
pub(crate) fn locate(errors: &mut [Error], source: &str) {
    locate_places(errors.iter_mut().filter_map(|error| error.place.as_mut()).collect(), source);
}

/// Finds the line and column of where each span starts, in one walk through the text.
pub(crate) fn locate_places(mut places: Vec<&mut (Span, Location)>, source: &str) {
    places.sort_by_key(|(span, _)| span.start);
    let bytes = source.as_bytes();
    let (mut at, mut location) = (0, Location { line: 1, column: 1 });
    for (span, found) in places {
        // As `Location::of` has it: an offset past the end is the end, and one inside a
        // character is that character.
        let mut target = (span.start as usize).min(bytes.len());
        while !source.is_char_boundary(target) {
            target -= 1;
        }
        for (offset, &byte) in bytes[at..target].iter().enumerate() {
            let ends = byte == b'\n' || (byte == b'\r' && bytes.get(at + offset + 1) != Some(&b'\n'));
            if ends {
                location = Location { line: location.line.saturating_add(1), column: 1 };
            } else if byte & 0xc0 != 0x80 {
                location.column = location.column.saturating_add(1);
            }
        }
        at = target;
        *found = location;
    }
}

/// Everything that is wrong, with a document for a schema or with what else was checked
/// whole, in the order it was found. There is at least one error in it. It reads as a slice
/// of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorList {
    errors: Vec<Error>,
}

impl ErrorList {
    pub(crate) fn new(errors: Vec<Error>) -> ErrorList {
        debug_assert!(!errors.is_empty());
        ErrorList { errors }
    }
}

impl Deref for ErrorList {
    type Target = [Error];

    fn deref(&self) -> &[Error] {
        &self.errors
    }
}

impl IntoIterator for ErrorList {
    type Item = Error;
    type IntoIter = std::vec::IntoIter<Error>;

    fn into_iter(self) -> Self::IntoIter {
        self.errors.into_iter()
    }
}

impl<'a> IntoIterator for &'a ErrorList {
    type Item = &'a Error;
    type IntoIter = std::slice::Iter<'a, Error>;

    fn into_iter(self) -> Self::IntoIter {
        self.errors.iter()
    }
}

/// One error on each line.
impl fmt::Display for ErrorList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (number, error) in self.errors.iter().enumerate() {
            if number > 0 {
                f.write_str("\n")?;
            }
            error.fmt(f)?;
        }
        Ok(())
    }
}

impl std::error::Error for ErrorList {}

/// What binding a document, or planning an operation of it, may use. A document that would
/// use more is refused, with an error that says so.
///
/// There is no bound unless one is given: `Budget { work: 100_000, ..Budget::UNLIMITED }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// How much there may be to look at: every selection where it is written, and again for
    /// every merged selection set it is compared in and for every operation that reaches it.
    /// A document can be small and ask for much, by spreading one fragment in many places.
    /// Planning looks at every selection once for each position it is selected in, and
    /// counts every position it makes or finds again ([`KernelMap::plan`] says what else).
    ///
    /// [`KernelMap::plan`]: crate::KernelMap::plan
    ///
    /// Merging in particular can ask for work that doubles with each level of a document
    /// built for that, a few kilobytes long. With no bound it is done: give one for any
    /// document that comes from outside.
    pub work: usize,
    /// How many errors are reported. What is wrong beyond them is not looked for.
    pub errors: usize,
}

impl Budget {
    /// No bound on anything.
    pub const UNLIMITED: Budget = Budget { work: usize::MAX, errors: usize::MAX };
}

impl Default for Budget {
    fn default() -> Self {
        Budget::UNLIMITED
    }
}
