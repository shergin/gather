//! Shared by the tests of rules: objects that a request may not read, rules that note what they are
//! asked, and a check of a whole response.
//!
//! Who may read what is the request's to say: a context value has the numbers of the objects that
//! it may not. So one plan is run for requests with different answers.
//!
//! A test file that includes this includes `common` as well.

#![allow(dead_code)]

use std::fmt;

use manifold_engine::*;

use crate::common::*;

// ---- Objects ----------------------------------------------------------------------------

/// An object of these tests.
pub struct Node {
    pub id: i64,
    pub kids: Vec<Node>,
}

/// An object with a kid for each of `kids`.
pub fn node(id: i64, kids: &[i64]) -> Node {
    Node { id, kids: kids.iter().map(|&id| node(id, &[])).collect() }
}

// ---- Who may read what ------------------------------------------------------------------

/// The numbers of the objects that a request may not read, a context value.
pub struct No(pub Vec<i64>);

pub fn no(ids: &[i64]) -> Context {
    Context::new().with(No(ids.to_vec()))
}

/// Why an object may not be read: it is somebody else's.
#[derive(Debug, PartialEq)]
pub struct NotYours(pub i64);

impl fmt::Display for NotYours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not yours", self.0)
    }
}

/// A rule about a [`Node`] that is a closure.
struct OfNode<F>(F);

impl<F: Fn(&Node, &Context) -> Result<(), Failure> + Send + Sync> ObjectRule for OfNode<F> {
    fn row_type(&self) -> RowType {
        RowType::of::<Node>()
    }

    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure> {
        (self.0)(row.get(), context)
    }
}

pub fn of_node(rule: impl Fn(&Node, &Context) -> Result<(), Failure> + Send + Sync + 'static) -> RuleKernel {
    RuleKernel::object(OfNode(rule))
}

/// A rule about the request that is a closure.
struct OfRequest<F>(F);

impl<F: Fn(&Context) -> Result<(), Failure> + Send + Sync> RequestRule for OfRequest<F> {
    fn ask(&self, context: &Context) -> Result<(), Failure> {
        (self.0)(context)
    }
}

pub fn of_request(rule: impl Fn(&Context) -> Result<(), Failure> + Send + Sync + 'static) -> RuleKernel {
    RuleKernel::request(OfRequest(rule))
}

/// Whether a request may read an object ([`No`]). Logs the object's number.
pub fn yours(asked: &Log) -> RuleKernel {
    let asked = asked.clone();
    of_node(move |node, context| {
        asked.push(node.id);
        let no = context.get::<No>().expect("a request here says what it may not read");
        if no.0.contains(&node.id) { Err(NotYours(node.id).into()) } else { Ok(()) }
    })
}

/// A rule about the request that always gives this answer. Logs `name`.
pub fn answers_with(answer: Result<(), &'static str>, name: i64, asked: &Log) -> RuleKernel {
    let asked = asked.clone();
    of_request(move |_| {
        asked.push(name);
        answer.map_err(Failure::from)
    })
}

// ---- Responses --------------------------------------------------------------------------

/// Compares the data and the errors, each as `kind: message @ [path]`, and holds the response to
/// being whole: nothing of it is missing because the request was cut short.
#[track_caller]
pub fn answers(response: &Response, data: &str, errors: &[&str]) {
    assert_eq!((said(response).as_str(), response.cut, response.unlisted), (data, None, 0), "{:#?}", listed(response));
    assert_eq!(listed(response), errors);
}

pub fn said(response: &Response) -> String {
    String::from_utf8(response.data.clone()).unwrap()
}

pub fn listed(response: &Response) -> Vec<String> {
    response.errors.iter().map(|error| format!("{:?}: {} @ {}", error.kind, error.message, error.path_json())).collect()
}

/// The error of object `id`, which the request may not read, at `path`.
pub fn denied(id: i64, path: &str) -> String {
    format!("Denied: {id} is not yours @ {path}")
}
