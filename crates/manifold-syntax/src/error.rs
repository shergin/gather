//! Why a text is not a document, and what a document may use.

use std::fmt;

use crate::span::{Location, Span};

/// What a document may use. A text that would use more is refused, with an error that says
/// which bound it met ([`ErrorKind`]).
///
/// There is no bound unless one is given: `Budget { tokens: 10_000, ..Budget::UNLIMITED }`.
/// How deep a document nests is not part of a budget: [`Document::MAX_DEPTH`] holds for
/// every document.
///
/// [`Document::MAX_DEPTH`]: crate::Document::MAX_DEPTH
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Bytes the source text may have.
    pub bytes: usize,
    /// Tokens the text may have. A comment is not a token, and is counted as one: reading
    /// it is work too.
    pub tokens: usize,
}

impl Budget {
    /// No bound on anything.
    pub const UNLIMITED: Budget = Budget { bytes: usize::MAX, tokens: usize::MAX };
}

impl Default for Budget {
    fn default() -> Self {
        Budget::UNLIMITED
    }
}

/// What kind of reason a text was refused for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The text does not follow the grammar.
    Syntax,
    /// The text is longer than its budget allows ([`Budget::bytes`]), or than 4 GiB, the
    /// most a [`Span`] can address.
    Bytes,
    /// The text has more tokens than its budget allows ([`Budget::tokens`]).
    Tokens,
    /// The text nests deeper than a document may, or a type in it has more list wrappers
    /// than a type may.
    Depth,
}

/// Why a text is not a document: the first reason met, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    span: Span,
    location: Location,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, source: &str, span: Span, message: impl Into<String>) -> Error {
        Error { kind, message: message.into(), span, location: Location::of(source, span.start) }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// What is wrong, without where.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The part of the text that is wrong, or the place where something is missing. For a
    /// text that is too long it is the start of the text.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Where [`span`](Error::span) starts.
    pub fn location(&self) -> Location {
        self.location
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, at line {}, column {}", self.message, self.location.line, self.location.column)
    }
}

impl std::error::Error for Error {}
