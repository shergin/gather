//! What the tests of rules share: who is asking, a list of what ran, and a request as a whole:
//! its errors with their kind, its data, and what ran for it.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../schema_kit/mod.rs"]
mod schema_kit;

use std::fmt;
use std::sync::{Arc, Mutex};

use manifold::*;
pub use schema_kit::*;

/// Who is asking.
pub struct Viewer {
    pub id: i32,
    pub staff: bool,
}

impl Resource for Viewer {}

/// Number 1, and none of the staff.
pub const ADA: Viewer = Viewer { id: 1, staff: false };
pub const STAFF: Viewer = Viewer { id: 0, staff: true };

/// What ran for a request, in order: resolvers, loaders and rules that say so.
#[derive(Clone, Default)]
pub struct Ran(Arc<Mutex<Vec<String>>>);

impl Resource for Ran {}

impl Ran {
    pub fn add(&self, what: impl Into<String>) {
        self.0.lock().unwrap().push(what.into());
    }

    /// What there is since this was asked last.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// What a rule fails with, if it is no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Forbidden,
    Unknown(i32),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Forbidden => f.write_str("forbidden"),
            Problem::Unknown(code) => write!(f, "the answer was {code}"),
        }
    }
}

/// A context with who is asking, and the list of what runs for them.
pub fn context(viewer: Viewer) -> (Context, Ran) {
    let ran = Ran::default();
    (Context::new().with(viewer).with(ran.clone()), ran)
}

/// The response to a request that is answered.
#[track_caller]
pub fn answered(service: &Service, context: &Context, document: &str) -> Response {
    match block_on(service.execute(document, None, None, Request::new(context))) {
        Reply::Answered(response) => response,
        Reply::Refused(refusal) => panic!("`{document}` is refused: {refusal:?}"),
    }
}

/// Checks a request as a whole: its errors, which are all a rule's, each as its message, the
/// column of its field and its path; its data; and what ran for it.
#[track_caller]
pub fn denied(service: &Service, viewer: Viewer, document: &str, errors: &[(&str, u32, &str)], data: &str, ran: &[&str]) {
    let (context, list) = context(viewer);
    let response = answered(service, &context, document);
    for error in &response.errors {
        assert_eq!(error.kind, ErrorKind::Denied, "{document}: {}", error.message);
    }
    let text = String::from_utf8(Reply::Answered(response).to_json()).unwrap();
    let expected = if errors.is_empty() { format!(r#"{{"data":{data}}}"#) } else { failed(errors, data) };
    assert_eq!(text, expected, "{document}");
    assert_eq!(list.take(), ran, "what ran for {document}");
}

/// Checks a request that is answered in full, and what ran for it.
#[track_caller]
pub fn allowed(service: &Service, viewer: Viewer, document: &str, data: &str, ran: &[&str]) {
    denied(service, viewer, document, &[], data, ran);
}
