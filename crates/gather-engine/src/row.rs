//! Rows: the objects of a response, with their Rust type erased.
//!
//! The engine never knows the Rust type of an object. It carries objects as [`Row`]s and
//! hands them to kernels, which name the type they expect and get it back checked. A wrong
//! type is a panic with both names, never a wrong read.

use std::any::{Any, TypeId, type_name};

/// Anything that can be a row: a value that is `'static` and can be shared between threads.
/// Implemented for every such type; nothing implements it by hand.
pub trait AnyRow: Any + Send + Sync {
    /// The name of the value's type, for messages.
    fn row_type_name(&self) -> &'static str;
}

impl<T: Any + Send + Sync> AnyRow for T {
    fn row_type_name(&self) -> &'static str {
        type_name::<T>()
    }
}

/// One object with its type erased.
#[derive(Clone, Copy)]
pub struct Row<'a>(&'a dyn AnyRow);

impl<'a> Row<'a> {
    #[inline]
    pub fn of<T: AnyRow>(value: &'a T) -> Self {
        Row(value)
    }

    /// The object, if it is a `T`.
    #[inline]
    pub fn try_get<T: Any>(self) -> Option<&'a T> {
        let any: &'a dyn Any = self.0;
        any.downcast_ref()
    }

    /// The object. Panics if it is not a `T`.
    #[inline]
    #[track_caller]
    pub fn get<T: Any>(self) -> &'a T {
        match self.try_get() {
            Some(value) => value,
            None => mismatch(self.type_name(), type_name::<T>()),
        }
    }

    /// The name of the object's Rust type.
    pub fn type_name(self) -> &'static str {
        AnyRow::row_type_name(self.0)
    }

    /// Whether the object is of type `ty`.
    #[inline]
    pub(crate) fn is_of(self, ty: &RowType) -> bool {
        let any: &dyn Any = self.0;
        any.type_id() == ty.id
    }

    /// The object's Rust type, as the type of a row.
    pub fn row_type(self) -> RowType {
        let any: &dyn Any = self.0;
        RowType { id: any.type_id(), name: self.type_name() }
    }
}

impl<'a, T: AnyRow> From<&'a T> for Row<'a> {
    fn from(value: &'a T) -> Self {
        Row(value)
    }
}

impl<'a> From<&'a dyn AnyRow> for Row<'a> {
    fn from(value: &'a dyn AnyRow) -> Self {
        Row(value)
    }
}

#[cold]
#[track_caller]
fn mismatch(is: &str, read: &str) -> ! {
    panic!("row type mismatch: the row is `{is}`, read as `{read}`")
}

/// A Rust type as the type of the rows of a position: what a plan records so that a kernel
/// for another type is refused when the plan is built, and rows of another type when they
/// arrive.
#[derive(Clone, Copy)]
pub struct RowType {
    id: TypeId,
    name: &'static str,
}

impl RowType {
    #[inline]
    pub fn of<T: Any>() -> Self {
        RowType { id: TypeId::of::<T>(), name: type_name::<T>() }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

impl PartialEq for RowType {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RowType {}

impl std::fmt::Debug for RowType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
