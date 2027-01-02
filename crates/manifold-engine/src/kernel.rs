//! The kernel interface: the only way user code reaches the engine.
//!
//! There are two kinds of computation, and one trait for each:
//!
//! * A [`PureKernel`] is a synchronous function of one object. It runs when the writer
//!   reaches its field, straight into the response, or earlier over a whole frame if
//!   something else needs its result. It does not know which.
//! * An [`EffectKernel`] may suspend or wants its parents together. It runs once per
//!   frame, in the resolve phase, and reports a result for each row, at once or later.
//!
//! "Effect" names when a field runs, not what it does: once per frame, and not once per
//! object as the writer passes. It does not mean a side effect. A field that only reads,
//! from a database or another service, is the usual effect.
//!
//! A [`Batcher`] is the third thing user code can be: something that collects requests from
//! many frames and is released when nothing else can run. A loader's queue is one.
//!
//! Kernels are kept in a [`KernelSet`] and named by [`KernelId`], so that a plan is
//! plain data.

use std::any::{Any, TypeId, type_name};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::frame::{Frame, Scope, Yield};
use crate::owners::KeptId;
use crate::plan::{Field, When};
use crate::row::{Row, RowType};
use crate::scope::{Context, Env};
use crate::sink::{Failure, Flow};
use crate::ty::Ty;

/// A pure field, erased: one object in, its result out.
pub trait PureKernel: Send + Sync {
    /// The row type this kernel reads. A kernel given to a position of another type is
    /// refused when the plan is built.
    fn row_type(&self) -> RowType;

    /// For a field of objects that are all of one Rust type: that type, checked likewise
    /// against the position they go to.
    fn child_type(&self) -> Option<RowType> {
        None
    }

    /// Records what the kernel needs from a request, so that it is checked before anything
    /// runs.
    fn describe(&self, manifest: &mut Manifest) {
        let _ = manifest;
    }

    /// Resolves the field for one object and hands the result to `out`.
    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow;
}

/// A field that is an effect, erased: one that runs once per frame. `start` runs once for
/// all the rows of a frame and reports through the frame, at once or from a task it spawns.
///
/// An effect is not a side effect. The word says that the field is resolved for a frame at
/// a time, because it may suspend or wants its parents together; most effects only read.
pub trait EffectKernel: Send + Sync {
    /// The row type this kernel reads, if it reads one.
    fn parent(&self) -> Option<RowType> {
        None
    }

    /// For a field of objects that are all of one Rust type: that type.
    fn child(&self) -> Option<RowType> {
        None
    }

    /// Records what the kernel needs from a request.
    fn describe(&self, manifest: &mut Manifest) {
        let _ = manifest;
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>);
}

/// Something that waits for company: it collects work from many frames and positions and
/// starts it together when the request has nothing else to run.
///
/// A scope has at most one batcher of each type, made on first use
/// ([`FieldCx::batcher`]) by a function that must not ask for a batcher itself. It is shared
/// between the driver and resolver futures, which may be polled on any thread, so it guards
/// its own state. A scope's batchers are dropped when it ends, the last one made first.
///
/// What must not be mixed in one call is the batcher's to keep apart. A batcher that serves
/// several things of one kind, the subgraphs of a gateway or one lookup under different
/// parameters, holds a queue for each and starts one call per queue.
pub trait Batcher: Any + Send + Sync {
    /// How many things are waiting to be started, and 0 if nothing is: for a loader's queue,
    /// keys. For a batcher that starts a part at a time, as many as the next part has. A [patient](crate::Request::patient) request asks, to know whether there is
    /// anything to let company arrive for. A request that is out of points asks, to know
    /// whether there is anything to refuse. And an observer is told
    /// ([`WorkKind::Batch`](crate::WorkKind::Batch)).
    fn waiting(&self) -> usize;

    /// What an observer is told that the batcher is called. Unless it says otherwise, the
    /// name of its type.
    fn name(&self) -> &str {
        type_name::<Self>()
    }

    /// Starts what was waiting, or a part of it. Called when the request is quiescent, and so
    /// again for what is left, as soon as what was started now waits itself. Returns whether
    /// anything was started.
    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool;

    /// What is waiting will not be started: the request has not the points for anything more
    /// ([`Cut::Points`](crate::Cut::Points)), and what has started goes on without it. Called in
    /// the place of [`release`](Batcher::release), and again if something waits again.
    ///
    /// A batcher that futures wait for tells them so, with a failure of kind
    /// [`ErrorKind::Cut`](crate::ErrorKind::Cut), and holds nothing any more. Rows whose fields
    /// wait for it may be left as they are: the response says of each that the request did not
    /// get to it.
    ///
    /// Unless this is written it does nothing. What is in flight may wait for what the batcher
    /// then still holds, and is dropped: the request ends where it is, as one that is stopped
    /// does.
    fn refuse<'s>(&self, scope: &mut Scope<'_, 's>) {
        let _ = scope;
    }
}

/// A kernel of either kind.
pub enum Kernel {
    Pure(Box<dyn PureKernel>),
    Effect(Box<dyn EffectKernel>),
}

/// A kernel in a [`KernelSet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KernelId {
    pub(crate) table: u32,
    pub(crate) index: u32,
    pub(crate) effect: bool,
}

/// The code of a schema: its kernels, by number. Plans refer to them and hold none.
pub struct KernelSet {
    id: u32,
    pure: Vec<Box<dyn PureKernel>>,
    effects: Vec<Box<dyn EffectKernel>>,
}

impl KernelId {
    /// Whether the kernel is an effect, and not pure.
    pub fn is_effect(self) -> bool {
        self.effect
    }
}

impl Default for KernelSet {
    fn default() -> Self {
        Self::new()
    }
}

impl KernelSet {
    pub fn new() -> Self {
        static TABLES: AtomicU32 = AtomicU32::new(1);
        KernelSet { id: TABLES.fetch_add(1, Relaxed), pure: Vec::new(), effects: Vec::new() }
    }

    pub fn add(&mut self, kernel: Kernel) -> KernelId {
        let (index, effect) = match kernel {
            Kernel::Pure(kernel) => {
                self.pure.push(kernel);
                (self.pure.len() - 1, false)
            }
            Kernel::Effect(kernel) => {
                self.effects.push(kernel);
                (self.effects.len() - 1, true)
            }
        };
        KernelId { table: self.id, index: u32::try_from(index).expect("too many kernels"), effect }
    }

    pub fn pure(&mut self, kernel: impl PureKernel + 'static) -> KernelId {
        self.add(Kernel::Pure(Box::new(kernel)))
    }

    pub fn effect(&mut self, kernel: impl EffectKernel + 'static) -> KernelId {
        self.add(Kernel::Effect(Box::new(kernel)))
    }

    /// What `context` lacks of the values that the kernels of this set need, whichever of
    /// them a plan has: each as a sentence, each once, and none if a request with this
    /// context would lack nothing whatever it selects. A request that selects a field whose
    /// kernel needs what its context has not panics before anything runs; this says so
    /// when a host starts, for the context it means to give its requests.
    ///
    /// What a plan's recipes for arguments need is not here: that is the plan's
    /// ([`Plan::lacking`](crate::Plan::lacking)). Nor is what a kernel reads and does not
    /// say in its manifest ([`Manifest::context`]).
    pub fn lacking(&self, context: &Context) -> Vec<String> {
        let (mut needed, mut seen) = (Vec::new(), std::collections::HashSet::new());
        // A manifest for each: two kernels may read their arguments as two types.
        for kernel in &self.pure {
            let mut manifest = Manifest::default();
            kernel.describe(&mut manifest);
            needed.extend(manifest.context);
        }
        for kernel in &self.effects {
            let mut manifest = Manifest::default();
            kernel.describe(&mut manifest);
            needed.extend(manifest.context);
        }
        needed.retain(|requirement| seen.insert(requirement.id));
        Manifest { context: needed, ..Manifest::default() }.lacking(context)
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    #[inline]
    pub(crate) fn pure_at(&self, index: u32) -> &dyn PureKernel {
        &*self.pure[index as usize]
    }

    #[inline]
    pub(crate) fn effect_at(&self, index: u32) -> &dyn EffectKernel {
        &*self.effects[index as usize]
    }
}

/// A type that a kernel asks a request or a plan for, with what it is and its name, for
/// messages.
#[derive(Clone, Copy)]
pub struct Requirement {
    pub(crate) id: TypeId,
    pub(crate) name: fn() -> &'static str,
    /// What kind of thing it is: "context value of type", "loader".
    pub(crate) what: &'static str,
}

impl Requirement {
    pub fn of<T: Any>(what: &'static str) -> Self {
        Requirement { id: TypeId::of::<T>(), name: type_name::<T>, what }
    }

    /// Whether the type that is asked for is `T`.
    pub fn is<T: Any>(&self) -> bool {
        self.id == TypeId::of::<T>()
    }

    /// Whether this asks for the type that `other` asks for.
    pub fn same_type(&self, other: &Requirement) -> bool {
        self.id == other.id
    }

    /// The name of the type that is asked for, for messages.
    pub fn type_name(&self) -> &'static str {
        (self.name)()
    }
}

/// What one kernel needs from a request, recorded when a plan is built.
#[derive(Default)]
pub struct Manifest {
    /// Context values that every request must bring.
    pub(crate) context: Vec<Requirement>,
    /// The type of the field's arguments.
    pub(crate) args: Option<Requirement>,
    /// The type of the field's artifact.
    pub(crate) artifact: Option<Requirement>,
}

impl Manifest {
    /// A context value of type `T`.
    pub fn context<T: Any>(&mut self) {
        self.context.push(Requirement::of::<T>("context value of type"));
    }

    /// A context value of type `T` that is called something else in messages, such as
    /// "loader".
    pub fn context_as<T: Any>(&mut self, what: &'static str) {
        self.context.push(Requirement::of::<T>(what));
    }

    /// Arguments of type `A`.
    #[track_caller]
    pub fn args<A: Any>(&mut self) {
        let asked = Requirement::of::<A>("arguments of type");
        if let Some(other) = self.args.replace(asked) {
            assert!(other.id == asked.id, "a resolver takes arguments of one type, not `{}` and `{}`", (other.name)(), (asked.name)());
        }
    }

    /// What `context` lacks of the values that were asked for, each as a sentence.
    pub fn lacking(&self, context: &Context) -> Vec<String> {
        let lacking = self.context.iter().filter(|requirement| !context.has(requirement.id));
        lacking.map(|requirement| format!("the context has no {} `{}`", requirement.what, (requirement.name)())).collect()
    }

    /// The type of the arguments that were asked for, if any were: what whoever gives a
    /// field its arguments checks them against before a plan is built.
    pub fn args_type(&self) -> Option<Requirement> {
        self.args
    }
}

impl Manifest {
    /// An artifact of type `T`, kept with the plan for this field
    /// ([`FieldRef::artifact`](crate::FieldRef::artifact)).
    pub fn artifact<T: Any>(&mut self) {
        self.artifact = Some(Requirement::of::<T>("an artifact of type"));
    }
}

/// What a kernel is told about the field it resolves, besides the object: the same for
/// every object of a request. Two words, passed by value.
#[derive(Clone, Copy)]
pub struct FieldCx<'r> {
    pub(crate) field: &'r Field,
    pub(crate) env: &'r Env<'r>,
}

impl<'r> FieldCx<'r> {
    /// The field's arguments: the ones the plan holds, or the ones the field's
    /// [recipe](crate::Recipe) made for this request, which stand for the rest of the
    /// scope. Panics if the field was planned with arguments of another type, or with none.
    ///
    /// A kernel is not called for a request that its field's arguments could not be made
    /// for, nor an effect for one that the arguments of a field it provides could not be
    /// made for, if the request wants that field. So there is no failure to meet here,
    /// except for the arguments of a provided field that the request does not want: to
    /// ask for those when they cannot be made panics.
    #[inline]
    #[track_caller]
    pub fn args<A: Any>(&self) -> &'r A {
        let args: Option<&'r (dyn Any + Send + Sync)> = match (&self.field.args, &self.field.recipe) {
            (Some(args), _) => Some(&**args),
            (None, Some((recipe, cell))) => match self.env.made.get(*cell as usize, || recipe.make(self.env.context)) {
                Ok(args) => Some(args),
                Err(failure) => panic!("the arguments of field `{}` could not be made: {}", self.field.name, failure.message()),
            },
            (None, None) => None,
        };
        args.and_then(|args| args.downcast_ref()).unwrap_or_else(|| panic!("field `{}` has no arguments of type `{}`", self.field.name, type_name::<A>()))
    }

    /// Why the field's arguments could not be made for this request, if its recipe says so.
    /// They are made here, if this is the first time the field is resolved in the scope.
    #[inline]
    pub(crate) fn failed(&self) -> Option<&'r Failure> {
        let (recipe, cell) = self.field.recipe.as_ref()?;
        self.env.made.get(*cell as usize, || recipe.make(self.env.context)).err()
    }

    /// What this field's kernel made of the selection below it when the plan was built
    /// ([`FieldRef::artifact`](crate::FieldRef::artifact)). Panics if the field was planned
    /// with an artifact of another type, or with none.
    #[track_caller]
    pub fn artifact<T: Any>(&self) -> &'r T {
        self.field.artifact.as_deref().and_then(|artifact| artifact.downcast_ref()).unwrap_or_else(|| panic!("field `{}` has no artifact of type `{}`", self.field.name, type_name::<T>()))
    }

    /// A context value, by type, if the request has one: for a kernel that says itself what
    /// it does without. Such a kernel does not say in its manifest that it needs the value,
    /// and so no request is held to bringing it.
    pub fn find<T: Any>(&self) -> Option<&'r T> {
        self.env.context.get()
    }

    /// A context value, by type. Panics if the request has none: when the field runs, and not
    /// before anything does, unless the kernel says in its manifest that it needs the value
    /// ([`Manifest::context`]). A resolver of the typed layers says so by taking `&T`.
    #[track_caller]
    pub fn context<T: Any>(&self) -> &'r T {
        self.env.context.get().unwrap_or_else(|| panic!("no context value of type `{}`", type_name::<T>()))
    }

    /// The declared type of the field.
    pub fn ty(&self) -> Ty {
        self.field.ty.declared()
    }

    /// Whether `when` holds for this request. A kernel that delivers a whole subtree itself
    /// has to honour the conditions of the fields in it, and asks here.
    pub fn holds(&self, when: When) -> bool {
        when.on(self.env.bits)
    }

    /// The field's response key.
    pub fn key(&self) -> &'r str {
        &self.field.name
    }

    /// The scope's batcher of type `B`, made by `make` on first use and lent until the scope
    /// ends. Panics outside the resolve phase: a field the writer computes has nothing to
    /// wait for.
    #[track_caller]
    pub fn batcher<B: Batcher>(&self, make: impl FnOnce() -> B) -> &'r B {
        self.env.shared().batcher(make)
    }

    /// A value the scope keeps, by its number. Panics if there is none of that type.
    #[track_caller]
    pub fn kept<T: Any>(&self, id: KeptId) -> &'r T {
        self.env.kept(id)
    }
}
