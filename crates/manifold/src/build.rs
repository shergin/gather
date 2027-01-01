//! Plans built from resolvers as they are written.
//!
//! [`OperationBuilder`] puts a kernel set and a plan together, one field at a time. A position is
//! named by an [`At`], which carries the Rust type of its rows, so that a resolver for
//! another type, or objects sent to a position of another type, do not compile.

use std::any::type_name;
use std::marker::PhantomData;

use std::future::Future;

use manifold_engine::{AnyRow, Enumeration, FieldId, FieldRef, KernelSet, ObjectId, Plan, PlanBuilder, Pos, Request, Response, RowType, Ty, When};

use crate::resolve::{Leaf, List, Object, OneOf, Resolver};

/// A position together with the Rust type of its rows. It belongs to the builder that made
/// it; using it with another panics.
pub struct At<P> {
    pos: Pos,
    rows: PhantomData<fn() -> P>,
}

impl<P> Clone for At<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P> Copy for At<P> {}

impl<P> std::fmt::Debug for At<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "At<{}>({})", type_name::<P>(), self.pos.index())
    }
}

impl<P> At<P> {
    /// The position without the type of its rows.
    pub fn pos(self) -> Pos {
        self.pos
    }

    /// The declared type of a field that yields one object of this position: nullable.
    pub fn object(self) -> ObjectTy<P> {
        ObjectTy { ty: Ty::OBJECT, at: self }
    }

    /// The declared type of a field that yields a list of objects of this position:
    /// nullable, with nullable items.
    pub fn list(self) -> ListTy<ObjectTy<P>> {
        self.object().list()
    }
}

/// A field's declared type as [`OperationBuilder::field`] takes it: a leaf type, or the position of
/// the field's objects, under list and non-null wrappers.
pub trait Declared {
    /// [`Leaf`], [`Object`], [`OneOf`] or a [`List`].
    type Kind;

    fn ty(&self) -> Ty;

    /// Where the field's objects go: no position for a leaf, one for a field of objects,
    /// one per object type for a field of an abstract type.
    fn children(&self) -> Vec<Pos>;
}

/// A plain [`Ty`] declares a leaf.
impl Declared for Ty {
    type Kind = Leaf;

    fn ty(&self) -> Ty {
        *self
    }

    fn children(&self) -> Vec<Pos> {
        Vec::new()
    }
}

/// The declared type of a field that yields one object. Made by [`At::object`].
pub struct ObjectTy<C> {
    ty: Ty,
    at: At<C>,
}

impl<C> Clone for ObjectTy<C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for ObjectTy<C> {}

impl<C> ObjectTy<C> {
    /// The same type, non-null.
    pub fn non_null(self) -> Self {
        ObjectTy { ty: self.ty.non_null(), at: self.at }
    }

    /// A nullable list of this type.
    pub fn list(self) -> ListTy<Self> {
        ListTy { ty: self.ty.list(), of: self }
    }
}

impl<C> Declared for ObjectTy<C> {
    type Kind = Object<C>;

    fn ty(&self) -> Ty {
        self.ty
    }

    fn children(&self) -> Vec<Pos> {
        vec![self.at.pos]
    }
}

/// The declared type of a field that yields a list whose items are of the type `D`: objects
/// ([`At::list`], [`ObjectTy::list`], [`AnyTy::list`]) or lists again.
#[derive(Clone, Copy)]
pub struct ListTy<D> {
    ty: Ty,
    of: D,
}

impl<D> ListTy<D> {
    /// The same list, non-null.
    pub fn non_null(self) -> Self {
        ListTy { ty: self.ty.non_null(), of: self.of }
    }

    /// A nullable list of this type.
    pub fn list(self) -> ListTy<Self> {
        ListTy { ty: self.ty.list(), of: self }
    }
}

impl<D: Declared> Declared for ListTy<D> {
    type Kind = List<D::Kind>;

    fn ty(&self) -> Ty {
        self.ty
    }

    fn children(&self) -> Vec<Pos> {
        self.of.children()
    }
}

/// The declared type of a field of an abstract type that yields one object: the positions
/// its objects may go to, one per object type. Made by [`any_of`].
#[derive(Clone)]
pub struct AnyTy<C> {
    ty: Ty,
    at: Vec<At<C>>,
}

/// The declared type of a field of an abstract type: one object, nullable, of any of the
/// object types whose positions are given. The positions were made with
/// [`OperationBuilder::position_of`], each for its object type, and their rows are of one Rust type
/// that names its own object type ([`Typed`](crate::Typed)).
pub fn any_of<C>(positions: impl IntoIterator<Item = At<C>>) -> AnyTy<C> {
    AnyTy { ty: Ty::OBJECT, at: positions.into_iter().collect() }
}

impl<C> AnyTy<C> {
    /// The same type, non-null.
    pub fn non_null(self) -> Self {
        AnyTy { ty: self.ty.non_null(), at: self.at }
    }

    /// A nullable list of this type.
    pub fn list(self) -> ListTy<Self> {
        ListTy { ty: self.ty.list(), of: self }
    }
}

impl<C> Declared for AnyTy<C> {
    type Kind = OneOf<C>;

    fn ty(&self) -> Ty {
        self.ty
    }

    fn children(&self) -> Vec<Pos> {
        self.at.iter().map(|at| at.pos).collect()
    }
}

/// Builds a kernel set and a plan that refers to it.
pub struct OperationBuilder {
    kernels: KernelSet,
    plan: PlanBuilder,
    positions: u32,
}

impl OperationBuilder {
    /// A new position whose rows are `P`, for an object type of its own.
    pub fn position<P: AnyRow>(&mut self) -> At<P> {
        // Object types that the builder numbers itself stay clear of the ones a caller names.
        let object = ObjectId(u32::MAX - self.positions);
        self.position_of(object)
    }

    /// A new position whose rows are `P`, for objects of type `object`. A field of an
    /// abstract type has one position per object type, and each object names its own.
    pub fn position_of<P: AnyRow>(&mut self, object: ObjectId) -> At<P> {
        self.positions += 1;
        At { pos: self.plan.position(object, RowType::of::<P>()), rows: PhantomData }
    }

    /// Declares an enum called `name` with `values`, and gives the type of a field that is
    /// one of them. A resolver returns the name of a value as a string, and a name that the
    /// enum has not is an error of the field.
    #[track_caller]
    pub fn enumeration<'v>(&mut self, name: &str, values: impl IntoIterator<Item = &'v str>) -> Ty {
        self.plan.enumeration(Enumeration::new(name, values))
    }

    /// Adds a field to position `at`, declared as `ty` and resolved by `resolver`.
    ///
    /// The resolver is taken as it is written: a function of the parent that is pure or
    /// `async`, per object or per frame, or a load. Its form is read from its signature
    /// ([`crate::resolve`] lists the forms).
    ///
    /// For a field of objects, `ty` is made from the position they go to: `user.object()`,
    /// `post.list().non_null()`.
    #[track_caller]
    pub fn field<P, D, Form>(&mut self, at: At<P>, key: &str, ty: D, resolver: impl Resolver<P, D::Kind, Form>) -> FieldRef<'_>
    where
        D: Declared,
    {
        let kernel = self.kernels.add(resolver.kernel());
        let field = self.plan.field(&self.kernels, at.pos, key, ty.ty(), kernel);
        ty.children().into_iter().fold(field, FieldRef::child)
    }

    /// Adds a field whose results are reported by the effect of `by`, in the same call.
    #[track_caller]
    pub fn provided<P>(&mut self, at: At<P>, key: &str, ty: impl Declared, by: FieldId) -> FieldRef<'_> {
        let field = self.plan.provided(at.pos, key, ty.ty(), by);
        ty.children().into_iter().fold(field, FieldRef::child)
    }

    /// Another occurrence of `field` in the selection, under another condition.
    #[track_caller]
    pub fn also(&mut self, field: FieldId, when: When) {
        self.plan.also(field, when);
    }

    /// Declares that effect `effect` reads the stored result of `needed`, a field of the
    /// same position.
    #[track_caller]
    pub fn needs(&mut self, effect: FieldId, needed: FieldId) {
        self.plan.needs(effect, needed);
    }

    /// Says what the operation is called, for an observer of a request that runs it.
    pub fn name(&mut self, name: &str) {
        self.plan.name(name);
    }

    /// Completes the plan.
    #[track_caller]
    pub fn build(self) -> Operation {
        Operation { kernels: self.kernels, plan: self.plan.build() }
    }
}

/// A plan with the kernels it refers to: ready to run, any number of times.
pub struct Operation {
    kernels: KernelSet,
    plan: Plan,
}

impl Operation {
    /// A builder with no positions and no fields yet.
    pub fn builder() -> OperationBuilder {
        OperationBuilder { kernels: KernelSet::new(), plan: PlanBuilder::new(), positions: 0 }
    }

    /// Executes the plan against `root`, the single object at position `at`.
    ///
    /// A plan in which nothing is stored never creates a store: the writer runs alone, and
    /// the future completes on its first poll.
    ///
    /// The future runs on any executor. [`manifold_engine::execute`] says when work that waits
    /// for company starts, and what an executor that limits a task's work per poll does to
    /// that.
    ///
    /// The root has the type of the position's rows, or the call does not compile:
    ///
    /// ```compile_fail,E0308
    /// use manifold::{Operation, Request, Ty};
    ///
    /// struct User { id: i64 }
    /// struct Post;
    ///
    /// let mut b = Operation::builder();
    /// let user = b.position::<User>();
    /// b.field(user, "id", Ty::INT, |u: &User| u.id);
    /// let operation = b.build();
    /// drop(operation.execute(user, &Post, Request::default()));
    /// ```
    #[track_caller]
    pub fn execute<'a, R: AnyRow>(&'a self, at: At<R>, root: &'a R, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        manifold_engine::execute(&self.kernels, &self.plan, at.pos, root, request)
    }

    /// Executes the plan against `root` as a mutation does: each field of the root is
    /// resolved and written before the next one starts, each in a scope of its own.
    #[track_caller]
    pub fn execute_serial<'a, R: AnyRow>(&'a self, at: At<R>, root: &'a R, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        manifold_engine::execute_serial(&self.kernels, &self.plan, at.pos, root, request)
    }

    /// What `request` lacks of the context values and loaders this plan's resolvers take:
    /// `Err` with the message that executing would panic with. For a caller that wants to
    /// know before the first execution, as one that serves a subscription does.
    pub fn check(&self, request: &Request<'_>) -> Result<(), String> {
        self.plan.lacking(request.context).map_or(Ok(()), Err)
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn kernels(&self) -> &KernelSet {
        &self.kernels
    }
}
