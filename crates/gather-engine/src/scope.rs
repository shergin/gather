//! What the parts of one execution scope share: the request's context values, and the
//! things resolver futures and the driver leave for each other.

use std::any::{Any, TypeId, type_name};
use std::sync::{Arc, Mutex, OnceLock};

use crate::kernel::Batcher;
use crate::owners::{KeptId, OwnerSet};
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

struct Registered {
    ty: TypeId,
    /// The batcher as itself, to be found again by type.
    any: Arc<dyn Any + Send + Sync>,
    batcher: Arc<dyn Batcher>,
}

/// What resolver futures and the driver share. A resolver future may be polled on any
/// thread, so everything here guards itself.
pub(crate) struct Shared {
    /// Made when the first task is kept waiting.
    signal: OnceLock<Arc<Signal>>,
    /// Made with the first batcher: most scopes have none, and a lock is not free to make.
    batchers: OnceLock<Mutex<Vec<Registered>>>,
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

    pub(crate) fn batcher<B: Batcher>(&self, make: impl FnOnce() -> B) -> Arc<B> {
        let ty = TypeId::of::<B>();
        let mut batchers = self.batchers.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(known) = batchers.iter().find(|known| known.ty == ty) {
            return Arc::clone(&known.any).downcast().unwrap_or_else(|_| unreachable!("a batcher is registered under its own type"));
        }
        let made = Arc::new(make());
        batchers.push(Registered { ty, any: made.clone(), batcher: made.clone() });
        made
    }

    /// Whether any batcher of the scope holds work that waits to be started.
    pub(crate) fn waiting(&self) -> bool {
        // A batcher is asked outside the lock: it takes its own.
        (0..).map_while(|index| self.batcher_at(index)).any(|batcher| batcher.waiting())
    }

    /// The `index`th batcher of the scope, in the order they were made.
    pub(crate) fn batcher_at(&self, index: usize) -> Option<Arc<dyn Batcher>> {
        let batchers = self.batchers.get()?.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        batchers.get(index).map(|known| Arc::clone(&known.batcher))
    }
}

/// The arguments that were made for a scope: each by its field's recipe, from the request,
/// the first time a kernel asked for them. Nothing is set up for a scope that asks for none.
pub(crate) struct Made {
    /// How many fields of the plan have a recipe.
    cells: usize,
    made: OnceLock<Box<[Cell]>>,
}

/// The arguments of one field, once they are made.
type Cell = OnceLock<Box<dyn Any + Send + Sync>>;

impl Made {
    pub(crate) const fn new(cells: usize) -> Self {
        Made { cells, made: OnceLock::new() }
    }

    /// The arguments in `cell`, made by `make` if this is the first time they are asked for.
    pub(crate) fn get(&self, cell: usize, make: impl FnOnce() -> Box<dyn Any + Send + Sync>) -> &(dyn Any + Send + Sync) {
        let made = self.made.get_or_init(|| (0..self.cells).map(|_| OnceLock::new()).collect());
        &**made[cell].get_or_init(make)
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
