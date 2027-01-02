//! Rules: what has to say yes before something is read.
//!
//! A rule is a question with a yes or a no for an answer. It sees nothing of what it is asked
//! about being read, and changes nothing. So a plan can say where one is asked
//! ([`FieldRef::rules`](crate::FieldRef::rules), [`PlanBuilder::rules`](crate::PlanBuilder::rules))
//! and the engine asks it: before the work that it guards, and once for as much as it can.
//!
//! * A [`RequestRule`] asks about the request alone. At a field it is asked once for a scope, before
//!   the field's arguments are made, and a no fails the field for every object.
//! * An [`ObjectRule`] asks about one object. At a field that is the object that the field is of.
//!   The objects that are told no fail there, and the field's kernel is called for the others, and
//!   charged for them alone.
//! * At a position, a rule of either kind is asked about every object that arrives, in whichever way
//!   it does. One that is told no is not there: where it would have been is an error.
//!
//! What a rule fails with is an error of kind [`ErrorKind::Denied`], whatever it was. Only a yes lets
//! anything through: a rule that could not find out what it asks has not said yes.

use std::any::Any;
use std::sync::Arc;

use crate::kernel::Manifest;
use crate::plan::Makes;
use crate::row::{Row, RowType};
use crate::scope::Context;
use crate::sink::{ErrorKind, Failure};

/// A rule that asks about a request: who sent it, above all.
pub trait RequestRule: Send + Sync {
    /// Records what the rule needs from a request, so that it is checked before anything runs.
    fn describe(&self, manifest: &mut Manifest) {
        let _ = manifest;
    }

    /// Whether what it stands before may be read: `Ok` if so, and otherwise why not.
    fn ask(&self, context: &Context) -> Result<(), Failure>;
}

/// A rule that asks about an object, for a request.
pub trait ObjectRule: Send + Sync {
    /// The rows that the rule asks about. A plan that gives it to a position of others, or to a
    /// field of one, is refused when it is built.
    fn row_type(&self) -> RowType;

    /// Records what the rule needs from a request.
    fn describe(&self, manifest: &mut Manifest) {
        let _ = manifest;
    }

    /// Whether what it stands before may be read of `row`, or may be read at all if that is the
    /// object itself: `Ok` if so, and otherwise why not.
    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure>;
}

/// A rule of either kind. It is shared and not copied: one rule may stand before many fields of
/// many plans.
#[derive(Clone)]
pub enum RuleKernel {
    Request(Arc<dyn RequestRule>),
    Object(Arc<dyn ObjectRule>),
}

impl RuleKernel {
    pub fn request(rule: impl RequestRule + 'static) -> Self {
        RuleKernel::Request(Arc::new(rule))
    }

    pub fn object(rule: impl ObjectRule + 'static) -> Self {
        RuleKernel::Object(Arc::new(rule))
    }

    /// The rows that the rule asks about, if it asks about an object.
    pub fn row_type(&self) -> Option<RowType> {
        match self {
            RuleKernel::Request(_) => None,
            RuleKernel::Object(rule) => Some(rule.row_type()),
        }
    }

    /// Records what the rule needs from a request.
    pub fn describe(&self, manifest: &mut Manifest) {
        match self {
            RuleKernel::Request(rule) => rule.describe(manifest),
            RuleKernel::Object(rule) => rule.describe(manifest),
        }
    }

    /// Whether the two are one rule, which is shared, and not two that may say the same.
    pub fn is(&self, other: &RuleKernel) -> bool {
        match (self, other) {
            (RuleKernel::Request(one), RuleKernel::Request(other)) => Arc::ptr_eq(one, other),
            (RuleKernel::Object(one), RuleKernel::Object(other)) => Arc::ptr_eq(one, other),
            _ => false,
        }
    }

    /// Asks the rule, of `row` if it is one that asks about an object.
    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure> {
        match self {
            RuleKernel::Request(rule) => rule.ask(context),
            RuleKernel::Object(rule) => rule.ask(row, context),
        }
    }
}

/// What a rule said no with, as the error that it is.
#[cold]
fn denied(failure: Failure) -> Failure {
    failure.of_kind(ErrorKind::Denied)
}

/// Asks `rules` about `row`, one after another, until one says no.
pub(crate) fn ask_all(rules: &[RuleKernel], row: Row<'_>, context: &Context) -> Result<(), Failure> {
    rules.iter().try_for_each(|rule| rule.ask(row, context)).map_err(denied)
}

/// The same, for rules that all ask about an object.
pub(crate) fn ask_of(rules: &[Arc<dyn ObjectRule>], row: Row<'_>, context: &Context) -> Result<(), Failure> {
    rules.iter().try_for_each(|rule| rule.ask(row, context)).map_err(denied)
}

/// The recipe of a field that rules stand before which ask about the request: they are asked, and
/// then the field's arguments are made, if that takes a recipe. So a no is a reason like any other
/// why a field has no arguments: found once for a scope, before the field's kernel is called and
/// before anything is paid for it.
pub(crate) struct Asking {
    pub(crate) rules: Vec<Arc<dyn RequestRule>>,
    pub(crate) then: Option<Box<dyn Makes>>,
}

impl Makes for Asking {
    fn describe(&self, manifest: &mut Manifest) {
        self.rules.iter().for_each(|rule| rule.describe(manifest));
        if let Some(recipe) = &self.then {
            recipe.describe(manifest);
        }
    }

    fn make(&self, context: &Context) -> Result<Box<dyn Any + Send + Sync>, Failure> {
        self.rules.iter().try_for_each(|rule| rule.ask(context)).map_err(denied)?;
        match &self.then {
            Some(recipe) => recipe.make(context),
            // Arguments that are the same for every request are the plan's, and are read there.
            None => Ok(Box::new(())),
        }
    }
}
