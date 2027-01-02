//! What is wrong with a schema: every reason, together.

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use manifold_syntax::{Location, Span};

/// One thing that is wrong with a schema.
///
/// The message names what it is about as the language would: `User.posts` for a field,
/// `User.posts(first:)` for an argument, `@key` for a directive. Where the thing was read
/// from a text, the error also says where in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    message: String,
    place: Option<Place>,
    /// The name of the document, if it has one.
    file: Option<Arc<str>>,
}

/// A text that a schema is read from.
pub(crate) struct Source {
    pub(crate) name: Option<Arc<str>>,
    pub(crate) text: Box<str>,
}

/// Where in the texts a schema was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    document: usize,
    span: Span,
    location: Location,
}

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Error {
        Error { message: message.into(), place: None, file: None }
    }

    /// Says which part of which document the error is about. Its line and column are found
    /// later, for all errors together ([`locate`]).
    pub(crate) fn about(self, document: usize, span: Span) -> Error {
        self.at(document, span, Location { line: 1, column: 1 })
    }

    pub(crate) fn at(mut self, document: usize, span: Span, location: Location) -> Error {
        self.place = Some(Place { document, span, location });
        self
    }

    /// What is wrong, without where.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Which of the documents given to the builder this is about, counted from 0 in the
    /// order they were given. `None` for something that was not read from a text.
    pub fn document(&self) -> Option<usize> {
        self.place.map(|place| place.document)
    }

    /// The name of that document, if it was given with one ([`SchemaBuilder::files`]).
    ///
    /// [`SchemaBuilder::files`]: crate::SchemaBuilder::files
    pub fn file(&self) -> Option<&str> {
        self.file.as_deref()
    }

    /// The part of that document this is about.
    pub fn span(&self) -> Option<Span> {
        self.place.map(|place| place.span)
    }

    /// Where [`span`](Error::span) starts.
    pub fn location(&self) -> Option<Location> {
        self.place.map(|place| place.location)
    }
}

impl From<manifold_syntax::Error> for Error {
    /// A text that is not a document, as the one thing wrong with the schema it was to be.
    fn from(error: manifold_syntax::Error) -> Error {
        Error::new(error.message()).at(0, error.span(), error.location())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        match (self.place, &self.file) {
            (Some(Place { location, .. }), Some(file)) => write!(f, ", in {file} at line {}, column {}", location.line, location.column),
            (Some(Place { location, .. }), None) => write!(f, ", at line {}, column {}", location.line, location.column),
            (None, _) => Ok(()),
        }
    }
}

impl std::error::Error for Error {}

/// Finds the line and column of every error that is about a text, in one walk through each
/// text: a schema with many errors has many locations to find. And the name of the text.
pub(crate) fn locate(errors: &mut [Error], sources: &[Source]) {
    for error in errors.iter_mut() {
        error.file = error.place.and_then(|place| sources.get(place.document)?.name.clone());
    }
    let mut places: Vec<&mut Place> = errors.iter_mut().filter_map(|error| error.place.as_mut()).collect();
    places.sort_by_key(|place| (place.document, place.span.start));
    let (mut document, mut at, mut location) = (usize::MAX, 0, Location { line: 1, column: 1 });
    for place in places {
        if place.document != document {
            (document, at, location) = (place.document, 0, Location { line: 1, column: 1 });
        }
        let source = sources.get(document).map_or("", |source| &*source.text);
        let bytes = source.as_bytes();
        // As `Location::of` has it: an offset past the end is the end, and one inside a
        // character is that character.
        let mut target = (place.span.start as usize).min(bytes.len());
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
        place.location = location;
    }
}

/// Everything that is wrong with a schema, in the order it was found. There is at least one
/// error in it. It reads as a slice of them.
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

impl From<manifold_syntax::Error> for ErrorList {
    fn from(error: manifold_syntax::Error) -> ErrorList {
        ErrorList::new(vec![error.into()])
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
