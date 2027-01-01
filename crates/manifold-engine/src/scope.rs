//! What the parts of one execution scope share: the request's context values, and the
//! things resolver futures and the driver leave for each other.

use std::any::{Any, TypeId, type_name};
use std::sync::{Arc, OnceLock};

use crate::kernel::Batcher;
use crate::owners::{KeptId, OwnerSet};
use crate::sink::Failure;
use crate::tasks::Signal;

/// Values that are constant for a request and that kernels read by type: the application's
/// services, the request's own data, loaders.
///
/// A context is cheap to copy: the copy shares the values. That is how a request's own
/// values are put over the application's: `shared.clone().with(viewer)`.
///
/// A value is found by its Rust type, and there is one of a type. A server that learns what
/// it has only at run time, the back ends named in a file, puts them into one value of one
/// type: a map from name to back end.
#[derive(Clone, Default)]
pub struct Context {
    values: Vec<(TypeId, Arc<dyn Any + Send + Sync>)>,
}

impl Context {
    pub const fn new() -> Self {
        Context { values: Vec::new() }
    }

    /// The context with `value` added. It is found in place of an earlier value of the same
    /// type.
    ///
    /// A clone of a context shares its values. So what every request has is made once, and
    /// what one request brings is added to a clone: `shared.clone().with(viewer)`.
    pub fn with<T: Any + Send + Sync>(mut self, value: T) -> Self {
        self.values.push((TypeId::of::<T>(), Arc::new(value)));
        self
    }

    /// The value of type `T` that was added last.
    pub fn get<T: Any>(&self) -> Option<&T> {
        let id = TypeId::of::<T>();
        self.values.iter().rev().find(|(ty, _)| *ty == id).and_then(|(_, value)| value.downcast_ref())
    }

    pub(crate) fn has(&self, id: TypeId) -> bool {
        self.values.iter().any(|(ty, _)| *ty == id)
    }
}

/// One batcher of a scope, and the one that was made after it.
struct Link<B: ?Sized> {
    ty: TypeId,
    next: OnceLock<Box<Link<dyn Batcher>>>,
    batcher: B,
}

/// What resolver futures and the driver share. A resolver future may be polled on any
/// thread, so everything here guards itself.
pub(crate) struct Shared {
    /// Made when the first task is kept waiting.
    signal: OnceLock<Arc<Signal>>,
    /// The scope's batchers, in the order they were made: a chain that only grows. So a
    /// batcher is lent for as long as the scope lives, and is found without a lock.
    batchers: OnceLock<Box<Link<dyn Batcher>>>,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Shared { signal: OnceLock::new(), batchers: OnceLock::new() }
    }

    pub(crate) fn signal(&self) -> &Arc<Signal> {
        self.signal.get_or_init(Arc::default)
    }

    /// The signal, if anything in this scope could have used it.
    pub(crate) fn signal_if_any(&self) -> Option<&Arc<Signal>> {
        self.signal.get()
    }

    /// The scope's batcher of type `B`, made by `make` if this is the first time it is asked
    /// for.
    pub(crate) fn batcher<B: Batcher>(&self, make: impl FnOnce() -> B) -> &B {
        let ty = TypeId::of::<B>();
        let mut make = Some(make);
        let mut at = &self.batchers;
        loop {
            // The end of the chain takes a new link. If another thread put one there first,
            // nothing is made here, and the look goes on from that link.
            let link = at.get_or_init(|| {
                let make = make.take().expect("a batcher is made at most once");
                Box::new(Link { ty, next: OnceLock::new(), batcher: make() })
            });
            if link.ty == ty {
                let batcher: &dyn Any = &link.batcher;
                return batcher.downcast_ref().unwrap_or_else(|| unreachable!("a batcher is kept under its own type"));
            }
            at = &link.next;
        }
    }

    /// The scope's batchers, in the order they were made. One that is made while the others
    /// are gone through is reached too.
    pub(crate) fn batchers(&self) -> impl Iterator<Item = &dyn Batcher> {
        std::iter::successors(self.batchers.get(), |link| link.next.get()).map(|link| &link.batcher)
    }

    /// Whether any batcher of the scope holds work that waits to be started.
    pub(crate) fn waiting(&self) -> bool {
        self.batchers().any(|batcher| batcher.waiting() > 0)
    }
}

/// The arguments that were made for a scope: each by its field's recipe, from the request,
/// the first time its field was resolved. Nothing is set up for a scope that resolves no
/// such field.
pub(crate) struct Made {
    /// How many fields of the plan have a recipe.
    cells: usize,
    made: OnceLock<Box<[Cell]>>,
}

/// The arguments of one field, once they are made, or why they could not be.
type Cell = OnceLock<Result<Box<dyn Any + Send + Sync>, Failure>>;

impl Made {
    pub(crate) const fn new(cells: usize) -> Self {
        Made { cells, made: OnceLock::new() }
    }

    /// The arguments in `cell`, made by `make` if this is the first time they are asked for,
    /// or why they could not be made.
    pub(crate) fn get(&self, cell: usize, make: impl FnOnce() -> Result<Box<dyn Any + Send + Sync>, Failure>) -> Result<&(dyn Any + Send + Sync), &Failure> {
        let made = self.made.get_or_init(|| (0..self.cells).map(|_| OnceLock::new()).collect());
        match made[cell].get_or_init(make) {
            Ok(args) => Ok(&**args),
            Err(failure) => Err(failure),
        }
    }
}

/// What the kernels of one scope are given to read.
pub(crate) struct Env<'r> {
    pub(crate) context: &'r Context,
    /// The request's true conditions.
    pub(crate) bits: u64,
    pub(crate) made: &'r Made,
    /// Absent when the writer runs alone.
    shared: Option<&'r Shared>,
    owners: Option<&'r OwnerSet>,
}

impl<'r> Env<'r> {
    pub(crate) fn new(context: &'r Context, bits: u64, made: &'r Made, resolving: Option<(&'r Shared, &'r OwnerSet)>) -> Self {
        Env { context, bits, made, shared: resolving.map(|(shared, _)| shared), owners: resolving.map(|(_, owners)| owners) }
    }

    /// The same, for the write phase: what was kept can still be read, and nothing can be
    /// left for a driver that has finished.
    pub(crate) fn writing(&self) -> Env<'r> {
        Env { context: self.context, bits: self.bits, made: self.made, shared: None, owners: self.owners }
    }

    #[track_caller]
    pub(crate) fn shared(&self) -> &'r Shared {
        self.shared.unwrap_or_else(|| panic!("a field the writer computes asked for something that needs the resolve phase"))
    }

    #[track_caller]
    pub(crate) fn kept<T: Any>(&self, id: KeptId) -> &'r T {
        let owners = self.owners.unwrap_or_else(|| panic!("a field the writer computes asked for a kept value"));
        owners.get(id).unwrap_or_else(|| panic!("no kept value of type `{}` under that number", type_name::<T>()))
    }
}
