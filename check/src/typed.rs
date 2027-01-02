//! Fields resolved through the typed crate: functions that take a parent and typed parameters and
//! return what the crate accepts, and loaders. They compute the same outcomes as the kernels of
//! [`render`](crate::render), so the response must be the same too.

use std::any::type_name;
use std::borrow::Cow;
use std::future::Future;
use std::sync::Arc;

use manifold::engine::{Context, Enumeration, FieldCx, FieldId, FieldRef, Flow, KernelSet, ObjectId, Plan, PlanBuilder, Pos, RowType, RuleKernel, Sink, When};
use manifold::{Args, At, Declared, ErrorKind, Failure, Json, Load, Loaded, Loader, Lookup, Operation, OperationBuilder, Output, OutputRef, Resolver, Resource, Ty, Typed, any_of};
use manifold::{List, Object, OneOf};

use crate::cover::{Point, hit};
use crate::model::{Field, Kind, Obj, Outcome, Via};
use crate::render::{Given, Known, Mode, Spec, write};
use crate::rig::{Class, Desk, Key, Run, Shared, Wait};

impl Resource for Shared {}

impl Typed for Obj {
    fn object(&self) -> ObjectId {
        Obj::object(self)
    }
}

/// Whether the typed crate has a resolver that yields what `field` yields, for every object.
pub fn can_resolve(field: &Field) -> bool {
    let seen = &field.seen;
    // A resolver reports one field, reads no other, and says of an object only what its type
    // lets it. There is no form for text with errors inside, and none here for more than two lists.
    let linked = field.links.provides || !field.links.needs.is_empty() || field.links.provided_by.is_some();
    // The objects of a shared field may be more than its value has.
    let shared = field.shared && field.ty.depth() > 0;
    let deep = field.ty.kind == Kind::Object && field.ty.depth() > 2;
    !linked && !shared && !deep && !field.special && !seen.irregular && !seen.text_errors && !(seen.unplanned && !field.is_abstract())
}

impl Given {
    /// Whether a batch resolver may return a wrong number of results: not if an effect needs the
    /// field, which would then fail as well.
    fn may_miscount(&self, run: &Run) -> bool {
        !run.model().positions[self.position].fields[self.field].links.needed
    }
}

/// Whether `field` can be resolved by a load. Nobody but the engine knows when that reports, so
/// it is not for a field that an effect needs.
pub fn can_load(field: &Field) -> bool {
    field.ty.kind == Kind::Object && field.ty.depth() == 0 && !field.links.needed
}

/// Whether `field` can be resolved by the load of a list. A loader finds no nulls and no failures in one, and
/// where it finds none at all the list is empty.
pub fn can_load_list(field: &Field) -> bool {
    let seen = &field.seen;
    let linked = field.links.provides || !field.links.needs.is_empty() || field.links.provided_by.is_some() || field.links.needed;
    let plain = !field.special && !seen.irregular && !seen.text_errors && !seen.has_nulls() && !seen.failing_items;
    field.ty.kind == Kind::Object && field.ty.depth() == 1 && !linked && plain && !(seen.unplanned && !field.is_abstract())
}

/// Whether `field` can be resolved by a resolver that awaits loads. One that fails fails the whole
/// list.
pub fn can_get(field: &Field) -> bool {
    field.ty.kind == Kind::Object && field.ty.depth() < 2 && !field.seen.failing_items && !field.links.needed
}

/// Whether a loader can find the objects of `field`: by a load as data, or for a resolver that
/// awaits it.
pub fn can_key(field: &Field) -> bool {
    can_resolve(field) && (can_load(field) || can_get(field))
}

// ---- Builders ---------------------------------------------------------------------------

/// What takes resolvers and makes a plan of them.
pub enum Builder {
    /// The typed crate's own.
    Own(OperationBuilder),
    /// The engine's, for a plan with rules before its positions: the typed crate's has no way to give one.
    /// That one still makes the positions as resolvers and types name them, each with the same number.
    Lowered(Box<OperationBuilder>, KernelSet, PlanBuilder, Vec<Pos>),
}

/// What a [`Builder`] made.
pub enum Built {
    Own(Operation),
    Lowered(KernelSet, Plan),
}

impl Builder {
    /// `ruled` says that positions will have rules.
    pub fn new(ruled: bool) -> Builder {
        if ruled { Builder::Lowered(Box::new(Operation::builder()), KernelSet::new(), PlanBuilder::new(), Vec::new()) } else { Builder::Own(Operation::builder()) }
    }

    /// A position of the plan, and what the typed crate calls it.
    pub fn position(&mut self, object: ObjectId) -> (Pos, At<Obj>) {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderPositionOf);
                let at = builder.position_of::<Obj>(object);
                (at.pos(), at)
            }
            Builder::Lowered(builder, _, plan, places) => {
                let pos = plan.position(object, RowType::of::<Obj>());
                places.push(pos);
                (pos, builder.position_of::<Obj>(object))
            }
        }
    }

    pub fn rules(&mut self, at: Pos, rules: Vec<RuleKernel>) {
        match self {
            Builder::Own(_) => unreachable!("a plan with such rules is made by the engine's builder"),
            Builder::Lowered(_, _, plan, _) => plan.rules(at, rules),
        }
    }

    pub fn enumeration(&mut self, name: &str, values: impl Iterator<Item = &'static str>) -> Ty {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderEnumeration);
                builder.enumeration(name, values)
            }
            Builder::Lowered(_, _, plan, _) => plan.enumeration(Enumeration::new(name, values)),
        }
    }

    pub fn field<D: Declared, Form>(&mut self, at: At<Obj>, key: &str, ty: D, resolver: impl Resolver<Obj, D::Kind, Form>) -> FieldRef<'_> {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderField);
                builder.field(at, key, ty, resolver)
            }
            Builder::Lowered(_, kernels, plan, places) => {
                let kernel = kernels.add(resolver.kernel());
                let field = plan.field(kernels, places[at.pos().index()], key, ty.ty(), kernel);
                ty.children().into_iter().fold(field, |field, child| field.child(places[child.index()]))
            }
        }
    }

    pub fn provided(&mut self, at: At<Obj>, key: &str, ty: Ty, by: FieldId) -> FieldRef<'_> {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderProvided);
                builder.provided(at, key, ty, by)
            }
            Builder::Lowered(_, _, plan, places) => plan.provided(places[at.pos().index()], key, ty, by),
        }
    }

    pub fn also(&mut self, field: FieldId, when: When) {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderAlso);
                builder.also(field, when);
            }
            Builder::Lowered(_, _, plan, _) => plan.also(field, when),
        }
    }

    pub fn needs(&mut self, effect: FieldId, needed: FieldId) {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderNeeds);
                builder.needs(effect, needed);
            }
            Builder::Lowered(_, _, plan, _) => plan.needs(effect, needed),
        }
    }

    pub fn build(self) -> Built {
        match self {
            Builder::Own(builder) => {
                hit(Point::BuilderBuild);
                Built::Own(builder.build())
            }
            Builder::Lowered(_, kernels, plan, _) => Built::Lowered(kernels, plan.build()),
        }
    }
}

// ---- Leaves -----------------------------------------------------------------------------

/// The outcome of a leaf field, written with the crate's own implementations of [`Output`].
struct Answer<'a> {
    outcome: Cow<'a, Outcome>,
    form: u8,
    run: &'a Run,
}

impl Output for Answer<'_> {
    fn emit(self, sink: &mut Sink) -> Flow {
        let Answer { outcome, form, run } = self;
        let outcome = &*outcome;
        let by_ref = form & 1 == 1;
        match outcome {
            Outcome::Null if by_ref => (&None::<String>).emit(sink),
            Outcome::Null => None::<i64>.emit(sink),
            Outcome::Error(failing) => Err::<Option<bool>, Failure>(run.failure(failing, Point::KeptTyped)).emit(sink),
            Outcome::Int(value) => match (i32::try_from(*value), u32::try_from(*value), form) {
                (Ok(value), _, 1) => (&value).emit(sink),
                (Ok(value), _, 2) => Some(value).emit(sink),
                (_, Ok(value), 3) => value.emit(sink),
                (_, Ok(value), 1) => (&value).emit(sink),
                _ if by_ref => (&Some(*value)).emit(sink),
                _ => value.to_owned().emit(sink),
            },
            Outcome::Float(value) if by_ref => value.emit(sink),
            Outcome::Float(value) => Ok::<f64, String>(*value).emit(sink),
            Outcome::Str(value) => match form {
                0 => value.as_str().emit(sink),
                1 => value.emit(sink),
                2 => value.clone().emit(sink),
                _ => Some(value.as_str()).emit(sink),
            },
            Outcome::Bool(value) if by_ref => value.emit(sink),
            Outcome::Bool(value) => Some(*value).emit(sink),
            Outcome::List(items) => {
                // A list whose items are all integers or nulls is lent as it is.
                let plain: Option<Vec<Option<i64>>> = items
                    .iter()
                    .map(|item| match item {
                        Outcome::Int(value) => Some(Some(*value)),
                        Outcome::Null => Some(None),
                        _ => None,
                    })
                    .collect();
                match plain {
                    Some(plain) if form == 1 => (&plain).emit(sink),
                    Some(plain) if form == 3 => plain.as_slice().emit_ref(sink),
                    _ => items.iter().map(|outcome| Answer { outcome: Cow::Borrowed(outcome), form, run }).collect::<Vec<_>>().emit(sink),
                }
            }
            Outcome::Text(text) => match text.via {
                Via::Json => Json(&text.json).emit(sink),
                Via::Trusted => write(run, sink, outcome, 0),
            },
            Outcome::Mistake(_) => write(run, sink, outcome, 0),
            Outcome::Object(_) => unreachable!("a field of leaves yields leaves"),
        }
    }
}

// ---- Objects ----------------------------------------------------------------------------

/// What a field of one object yields.
fn one<'a>(spec: &Given, run: &Run, obj: &'a Obj) -> Result<Option<&'a Obj>, Failure> {
    match &*spec.outcome(obj) {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::Object(index) => {
            let child = &spec.objects(obj)[*index];
            spec.arrives(run, child);
            Ok(Some(child))
        }
        _ => unreachable!("the field yields one object"),
    }
}

/// What a field of a list of objects without null items yields.
fn many<'a>(spec: &Given, run: &Run, obj: &'a Obj) -> Result<Option<&'a Vec<Obj>>, Failure> {
    match &*spec.outcome(obj) {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::List(items) => {
            let children = spec.objects(obj);
            assert_eq!(items.len(), children.len(), "every item is an object");
            children.iter().for_each(|child| spec.arrives(run, child));
            Ok(Some(children))
        }
        _ => unreachable!("the field yields a list of objects"),
    }
}

/// What a field of a list of objects yields, null items and all.
fn spread<'a>(spec: &Given, run: &Run, obj: &'a Obj) -> Result<Option<Vec<Option<&'a Obj>>>, Failure> {
    match &*spec.outcome(obj) {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::List(items) => {
            let children = spec.objects(obj);
            children.iter().for_each(|child| spec.arrives(run, child));
            let item = |item: &Outcome| match item {
                Outcome::Object(index) => Some(&children[*index]),
                _ => None,
            };
            Ok(Some(items.iter().map(item).collect()))
        }
        _ => unreachable!("the field yields a list of objects"),
    }
}

/// What an item of a list of objects is.
fn item<'a>(spec: &Given, run: &Run, obj: &'a Obj, outcome: &Outcome) -> Item<'a> {
    match outcome {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTypedItem)),
        Outcome::Object(index) => {
            let child = &spec.objects(obj)[*index];
            spec.arrives(run, child);
            Ok(Some(child))
        }
        _ => unreachable!("the list has objects"),
    }
}

/// A list of objects, whatever its items are.
fn row<'a>(spec: &Given, run: &Run, obj: &'a Obj, outcome: &Outcome) -> Row<'a> {
    match outcome {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::List(items) => Ok(Some(items.iter().map(|outcome| item(spec, run, obj, outcome)).collect())),
        _ => unreachable!("the value is a list of objects"),
    }
}

/// What a field of a list of lists of objects yields.
fn grid<'a>(spec: &Given, run: &Run, obj: &'a Obj) -> Result<Option<Vec<Row<'a>>>, Failure> {
    match &*spec.outcome(obj) {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::List(rows) => Ok(Some(rows.iter().map(|outcome| row(spec, run, obj, outcome)).collect())),
        _ => unreachable!("the field yields a list of lists of objects"),
    }
}

/// The same without nulls and failures: the objects of each inner list lie together.
fn slices<'a>(spec: &Given, run: &Run, obj: &'a Obj) -> Vec<&'a [Obj]> {
    let mut rest = spec.objects(obj).as_slice();
    let mut take = |row: Row<'a>| {
        let (taken, after) = rest.split_at(sound(row).len());
        rest = after;
        taken
    };
    sound(grid(spec, run, obj)).into_iter().map(&mut take).collect()
}

type Item<'a> = Result<Option<&'a Obj>, Failure>;
type Row<'a> = Result<Option<Vec<Item<'a>>>, Failure>;

fn sound<T>(value: Result<Option<T>, Failure>) -> T {
    value.ok().flatten().expect(PLAIN)
}

fn copies(run: &Run, objects: &[Obj]) -> Vec<Obj> {
    objects.iter().map(|object| run.copy(object)).collect()
}

const PLAIN: &str = "the field has a value for every object";

// ---- Resolvers --------------------------------------------------------------------------

/// What `rows`, the parents of a field, are at its position.
fn seen<'a>(spec: &Spec, run: &'a Run, rows: Vec<&'a Obj>) -> Vec<&'a Obj> {
    rows.into_iter().map(|row| spec.sees(run, row)).collect()
}

/// Defines a function that adds a field of one kind, resolved by functions that all return the
/// same type: a pure one, an `async` one per object, and two batches.
macro_rules! resolvers {
    ($add:ident, $kind:ty, $ret:ty, |$spec:ident, $run:ident, $obj:ident| $value:expr) => {
        fn $add<'b>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, ty: impl Declared<Kind = $kind>) -> FieldRef<'b> {
            fn read<'a>($spec: &'a Given, $run: &'a Run, $obj: &'a Obj) -> $ret {
                $value
            }

            fn pure<'a>(obj: &'a Obj, Args(spec): Args<'a, Given>, run: &'a Shared) -> $ret {
                hit(Point::TypedPure);
                let obj = spec.sees(&run.0, obj);
                spec.runs_for(&run.0, obj);
                let value = read(spec, &run.0, obj);
                spec.hands(&run.0, obj, |_| true);
                value
            }

            async fn each<'a>(obj: &'a Obj, run: &'a Shared, cx: FieldCx<'a>, Args(spec): Args<'a, Given>) -> $ret {
                hit(Point::TypedEach);
                let run = spec.enter_typed(cx, run);
                let obj = spec.sees(run, obj);
                let task = run.started_row(spec.position, spec.field, obj);
                spec.runs_for(run, obj);
                drop(run.wait_with(task, spec.way.wait(obj.node.id)).await);
                let value = read(spec, run, obj);
                run.reported(spec.field, obj);
                spec.hands(run, obj, |_| true);
                value
            }

            async fn wait<'a>(objects: &[&'a Obj], spec: &'a Given, run: &'a Run) {
                run.started(spec.position, spec.field, &objects.iter().map(|obj| obj.node.id).collect::<Vec<_>>());
                objects.iter().for_each(|obj| spec.runs_for(run, obj));
                drop(run.wait(spec.way.wait(objects[0].node.id)).await);
                objects.iter().for_each(|obj| run.reported(spec.field, obj));
            }

            async fn batch<'a>(objects: Vec<&'a Obj>, cx: FieldCx<'a>, Args(spec): Args<'a, Given>, run: &'a Shared) -> Vec<$ret> {
                hit(Point::TypedBatch);
                let run = spec.enter_typed(cx, run);
                let objects = seen(spec, run, objects);
                wait(&objects, spec, run).await;
                let values = |objects: &[&'a Obj]| objects.iter().map(|obj| read(spec, run, obj)).collect::<Vec<$ret>>();
                if spec.may_miscount(run) && run.miscounts() {
                    hit(Point::BatchMiscounts);
                    let (count, first) = (objects.len(), objects[0]);
                    let returned = if first.node.id % 2 == 0 { [&objects[..], &[first]].concat() } else { objects[1..].to_vec() };
                    run.fail_batch(spec.field, &objects, &format!("a batch resolver returned {} results for {count} parents", returned.len()));
                    return run.discarding(|| values(&returned));
                }
                let values = values(&objects);
                objects.iter().for_each(|obj| spec.hands(run, obj, |_| true));
                values
            }

            /// One error for the whole frame, if every object has the same one.
            async fn tried<'a>(objects: Vec<&'a Obj>, Args(spec): Args<'a, Given>, run: &'a Shared) -> Result<Vec<$ret>, Failure> {
                hit(Point::TypedTried);
                let objects = seen(spec, &run.0, objects);
                wait(&objects, spec, &run.0).await;
                let first = spec.outcome(objects[0]);
                objects.iter().for_each(|obj| spec.hands(&run.0, obj, |_| true));
                match &*first {
                    Outcome::Error(failing) if objects.iter().all(|obj| spec.outcome(obj) == first) => {
                        hit(Point::TypedBatchError);
                        Err(run.0.failure(failing, Point::KeptTypedBatch))
                    }
                    _ => Ok(objects.into_iter().map(|obj| read(spec, &run.0, obj)).collect()),
                }
            }

            match (spec.way.mode, spec.way.form >> 7) {
                (Mode::Pure, _) => builder.field(at, &spec.key, ty, pure),
                (Mode::TypedEach, _) => builder.field(at, &spec.key, ty, each),
                (Mode::TypedBatch, 0) => builder.field(at, &spec.key, ty, batch),
                (Mode::TypedBatch, _) => builder.field(at, &spec.key, ty, tried),
                (mode, _) => unreachable!("{mode:?} is not a form of these resolvers"),
            }
        }
    };
}

resolvers!(leaf, manifold::Leaf, Answer<'a>, |spec, run, obj| Answer { outcome: spec.outcome(obj), form: spec.way.form(obj), run });

resolvers!(lent, Object<Obj>, &'a Obj, |spec, run, obj| one(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(lent_or_null, Object<Obj>, Option<&'a Obj>, |spec, run, obj| one(spec, run, obj).expect(PLAIN));
resolvers!(lent_or_error, Object<Obj>, Result<Option<&'a Obj>, Failure>, |spec, run, obj| one(spec, run, obj));
resolvers!(owned, Object<Obj>, Obj, |spec, run, obj| run.copy(one(spec, run, obj).ok().flatten().expect(PLAIN)));
resolvers!(owned_or_null, Object<Obj>, Option<Obj>, |spec, run, obj| one(spec, run, obj).expect(PLAIN).map(|child| run.copy(child)));
resolvers!(owned_or_error, Object<Obj>, Result<Option<Obj>, Failure>, |spec, run, obj| Ok(one(spec, run, obj)?.map(|child| run.copy(child))));

resolvers!(any_lent, OneOf<Obj>, &'a Obj, |spec, run, obj| one(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(any_lent_or_null, OneOf<Obj>, Option<&'a Obj>, |spec, run, obj| one(spec, run, obj).expect(PLAIN));
resolvers!(any_lent_or_error, OneOf<Obj>, Result<Option<&'a Obj>, Failure>, |spec, run, obj| one(spec, run, obj));
resolvers!(any_owned, OneOf<Obj>, Obj, |spec, run, obj| run.copy(one(spec, run, obj).ok().flatten().expect(PLAIN)));
resolvers!(any_owned_or_null, OneOf<Obj>, Option<Obj>, |spec, run, obj| one(spec, run, obj).expect(PLAIN).map(|child| run.copy(child)));
resolvers!(any_owned_or_error, OneOf<Obj>, Result<Option<Obj>, Failure>, |spec, run, obj| Ok(one(spec, run, obj)?.map(|child| run.copy(child))));

resolvers!(slice, List<Object<Obj>>, &'a [Obj], |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(slice_or_null, List<Object<Obj>>, Option<&'a [Obj]>, |spec, run, obj| many(spec, run, obj).expect(PLAIN).map(Vec::as_slice));
resolvers!(slice_or_error, List<Object<Obj>>, Result<Option<&'a [Obj]>, Failure>, |spec, run, obj| Ok(many(spec, run, obj)?.map(Vec::as_slice)));
resolvers!(vec, List<Object<Obj>>, &'a Vec<Obj>, |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(vec_or_null, List<Object<Obj>>, Option<&'a Vec<Obj>>, |spec, run, obj| many(spec, run, obj).expect(PLAIN));
resolvers!(vec_or_error, List<Object<Obj>>, Result<Option<&'a Vec<Obj>>, Failure>, |spec, run, obj| many(spec, run, obj));
resolvers!(list, List<Object<Obj>>, Vec<Obj>, |spec, run, obj| copies(run, many(spec, run, obj).ok().flatten().expect(PLAIN)));
resolvers!(list_or_null, List<Object<Obj>>, Option<Vec<Obj>>, |spec, run, obj| many(spec, run, obj).expect(PLAIN).map(|children| copies(run, children)));
resolvers!(list_or_error, List<Object<Obj>>, Result<Option<Vec<Obj>>, Failure>, |spec, run, obj| Ok(many(spec, run, obj)?.map(|children| copies(run, children))));
resolvers!(items_or_null, List<Object<Obj>>, Option<Vec<Option<&'a Obj>>>, |spec, run, obj| spread(spec, run, obj).expect(PLAIN));
resolvers!(any_items, List<OneOf<Obj>>, Vec<Option<&'a Obj>>, |spec, run, obj| spread(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(any_items_or_null, List<OneOf<Obj>>, Option<Vec<Option<&'a Obj>>>, |spec, run, obj| spread(spec, run, obj).expect(PLAIN));
resolvers!(any_items_or_error, List<OneOf<Obj>>, Result<Option<Vec<Option<&'a Obj>>>, Failure>, |spec, run, obj| spread(spec, run, obj));
resolvers!(any_refs, List<OneOf<Obj>>, Vec<&'a Obj>, |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN).iter().collect());
resolvers!(refs, List<Object<Obj>>, Vec<&'a Obj>, |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN).iter().collect());
resolvers!(items, List<Object<Obj>>, Vec<Option<&'a Obj>>, |spec, run, obj| spread(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(items_or_error, List<Object<Obj>>, Result<Option<Vec<Option<&'a Obj>>>, Failure>, |spec, run, obj| spread(spec, run, obj));

resolvers!(any_slice, List<OneOf<Obj>>, &'a [Obj], |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(any_slice_or_null, List<OneOf<Obj>>, Option<&'a [Obj]>, |spec, run, obj| many(spec, run, obj).expect(PLAIN).map(Vec::as_slice));
resolvers!(any_slice_or_error, List<OneOf<Obj>>, Result<Option<&'a [Obj]>, Failure>, |spec, run, obj| Ok(many(spec, run, obj)?.map(Vec::as_slice)));
resolvers!(any_vec, List<OneOf<Obj>>, &'a Vec<Obj>, |spec, run, obj| many(spec, run, obj).ok().flatten().expect(PLAIN));
resolvers!(any_vec_or_null, List<OneOf<Obj>>, Option<&'a Vec<Obj>>, |spec, run, obj| many(spec, run, obj).expect(PLAIN));
resolvers!(any_vec_or_error, List<OneOf<Obj>>, Result<Option<&'a Vec<Obj>>, Failure>, |spec, run, obj| many(spec, run, obj));
resolvers!(any_list, List<OneOf<Obj>>, Vec<Obj>, |spec, run, obj| copies(run, many(spec, run, obj).ok().flatten().expect(PLAIN)));
resolvers!(any_list_or_null, List<OneOf<Obj>>, Option<Vec<Obj>>, |spec, run, obj| many(spec, run, obj).expect(PLAIN).map(|children| copies(run, children)));
resolvers!(any_list_or_error, List<OneOf<Obj>>, Result<Option<Vec<Obj>>, Failure>, |spec, run, obj| Ok(many(spec, run, obj)?.map(|children| copies(run, children))));

resolvers!(tried, List<Object<Obj>>, Vec<Result<&'a Obj, Failure>>, |spec, run, obj| sound(row(spec, run, obj, &spec.outcome(obj)))
    .into_iter()
    .map(|item| item.map(|child| child.expect(PLAIN)))
    .collect());
resolvers!(tried_owned, List<Object<Obj>>, Vec<Result<Obj, Failure>>, |spec, run, obj| sound(row(spec, run, obj, &spec.outcome(obj)))
    .into_iter()
    .map(|item| item.map(|child| run.copy(child.expect(PLAIN))))
    .collect());
resolvers!(tried_or_error, List<Object<Obj>>, Row<'a>, |spec, run, obj| row(spec, run, obj, &spec.outcome(obj)));

resolvers!(rows_of_slices, List<List<Object<Obj>>>, Vec<&'a [Obj]>, |spec, run, obj| slices(spec, run, obj));
resolvers!(rows_of_lists, List<List<Object<Obj>>>, Vec<Vec<Obj>>, |spec, run, obj| slices(spec, run, obj).into_iter().map(|row| copies(run, row)).collect());
resolvers!(rows_of_refs, List<List<Object<Obj>>>, Vec<Vec<&'a Obj>>, |spec, run, obj| slices(spec, run, obj).into_iter().map(|row| row.iter().collect()).collect());
resolvers!(rows_of_items, List<List<Object<Obj>>>, Option<Vec<Option<Vec<Option<&'a Obj>>>>>, |spec, run, obj| {
    let rows = grid(spec, run, obj).expect(PLAIN);
    rows.map(|rows| rows.into_iter().map(|row| row.expect(PLAIN).map(|row| row.into_iter().map(|item| item.expect(PLAIN)).collect())).collect())
});
resolvers!(rows_or_error, List<List<Object<Obj>>>, Result<Option<Vec<Row<'a>>>, Failure>, |spec, run, obj| grid(spec, run, obj));

resolvers!(any_tried, List<OneOf<Obj>>, Vec<Result<&'a Obj, Failure>>, |spec, run, obj| sound(row(spec, run, obj, &spec.outcome(obj)))
    .into_iter()
    .map(|item| item.map(|child| child.expect(PLAIN)))
    .collect());
resolvers!(any_tried_owned, List<OneOf<Obj>>, Vec<Result<Obj, Failure>>, |spec, run, obj| sound(row(spec, run, obj, &spec.outcome(obj)))
    .into_iter()
    .map(|item| item.map(|child| run.copy(child.expect(PLAIN))))
    .collect());
resolvers!(any_tried_or_error, List<OneOf<Obj>>, Row<'a>, |spec, run, obj| row(spec, run, obj, &spec.outcome(obj)));

resolvers!(any_rows_of_slices, List<List<OneOf<Obj>>>, Vec<&'a [Obj]>, |spec, run, obj| slices(spec, run, obj));
resolvers!(any_rows_of_lists, List<List<OneOf<Obj>>>, Vec<Vec<Obj>>, |spec, run, obj| slices(spec, run, obj).into_iter().map(|row| copies(run, row)).collect());
resolvers!(any_rows_of_refs, List<List<OneOf<Obj>>>, Vec<Vec<&'a Obj>>, |spec, run, obj| slices(spec, run, obj).into_iter().map(|row| row.iter().collect()).collect());
resolvers!(any_rows_of_items, List<List<OneOf<Obj>>>, Option<Vec<Option<Vec<Option<&'a Obj>>>>>, |spec, run, obj| {
    let rows = grid(spec, run, obj).expect(PLAIN);
    rows.map(|rows| rows.into_iter().map(|row| row.expect(PLAIN).map(|row| row.into_iter().map(|item| item.expect(PLAIN)).collect())).collect())
});
resolvers!(any_rows_or_error, List<List<OneOf<Obj>>>, Result<Option<Vec<Row<'a>>>, Failure>, |spec, run, obj| grid(spec, run, obj));

/// Adds `field` with a resolver of the kind that its way names. `children` are the positions of
/// its objects.
pub(crate) fn add<'b>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, field: &Field, children: &[At<Obj>]) -> FieldRef<'b> {
    let non_null = &field.ty.non_null;
    let form = spec.way.form;
    // Whether a null and a failure have to be told, and which of the two are.
    let told = if field.seen.fails { 2 } else { usize::from(field.seen.nulls) };
    if field.ty.kind != Kind::Object {
        return leaf(builder, at, spec, spec.ty);
    }
    let marked = field.ty.depth();
    if let [child] = *children {
        let object = if non_null[marked] { child.object().non_null() } else { child.object() };
        if marked == 0 {
            return match spec.way.mode {
                Mode::TypedLoad | Mode::TypedGet => add_load(builder, at, spec, object),
                _ => match (told, form & 1) {
                    (0, 0) => lent(builder, at, spec, object),
                    (0, _) => owned(builder, at, spec, object),
                    (1, 0) => lent_or_null(builder, at, spec, object),
                    (1, _) => owned_or_null(builder, at, spec, object),
                    (_, 0) => lent_or_error(builder, at, spec, object),
                    (_, _) => owned_or_error(builder, at, spec, object),
                },
            };
        }
        let ty = if non_null[marked - 1] { object.list().non_null() } else { object.list() };
        if matches!(spec.way.mode, Mode::TypedGet | Mode::TypedLoad) {
            return add_list_load(builder, at, spec, ty);
        }
        if marked == 2 {
            hit(Point::TypedRows);
            let ty = if non_null[0] { ty.list().non_null() } else { ty.list() };
            return match (field.seen.has_failures(), field.seen.has_nulls(), form & 3) {
                (true, _, _) | (_, true, 3) => rows_or_error(builder, at, spec, ty),
                (_, true, _) => rows_of_items(builder, at, spec, ty),
                (_, _, 0) => rows_of_slices(builder, at, spec, ty),
                (_, _, 1) => rows_of_lists(builder, at, spec, ty),
                (_, _, _) => rows_of_refs(builder, at, spec, ty),
            };
        }
        if field.seen.failing_items {
            hit(Point::TypedTriedItems);
        }
        return match (told, form & 3) {
            (0, 0 | 1) if field.seen.failing_items && !field.seen.null_items => tried(builder, at, spec, ty),
            (0, _) if field.seen.failing_items && !field.seen.null_items => tried_owned(builder, at, spec, ty),
            (_, _) if field.seen.failing_items => tried_or_error(builder, at, spec, ty),
            (0, _) if field.seen.null_items => items(builder, at, spec, ty),
            (1, _) if field.seen.null_items => items_or_null(builder, at, spec, ty),
            (_, _) if field.seen.null_items => items_or_error(builder, at, spec, ty),
            (0, 0) => slice(builder, at, spec, ty),
            (0, 1) => vec(builder, at, spec, ty),
            (0, 2) => list(builder, at, spec, ty),
            (0, _) => refs(builder, at, spec, ty),
            (1, 0) => slice_or_null(builder, at, spec, ty),
            (1, 1) => vec_or_null(builder, at, spec, ty),
            (1, _) => list_or_null(builder, at, spec, ty),
            (_, 0) => slice_or_error(builder, at, spec, ty),
            (_, 1) => vec_or_error(builder, at, spec, ty),
            (_, _) => list_or_error(builder, at, spec, ty),
        };
    }
    let any = any_of(children.iter().copied());
    let any = if non_null[marked] { any.non_null() } else { any };
    if marked == 0 {
        return match spec.way.mode {
            Mode::TypedLoad | Mode::TypedGet => add_any_load(builder, at, spec, any),
            _ => match (told, form & 1) {
                (0, 0) => any_lent(builder, at, spec, any),
                (0, _) => any_owned(builder, at, spec, any),
                (1, 0) => any_lent_or_null(builder, at, spec, any),
                (1, _) => any_owned_or_null(builder, at, spec, any),
                (_, 0) => any_lent_or_error(builder, at, spec, any),
                (_, _) => any_owned_or_error(builder, at, spec, any),
            },
        };
    }
    let ty = if non_null[marked - 1] { any.list().non_null() } else { any.list() };
    if matches!(spec.way.mode, Mode::TypedGet | Mode::TypedLoad) {
        return add_any_list_load(builder, at, spec, ty);
    }
    if marked == 2 {
        hit(Point::TypedRows);
        let ty = if non_null[0] { ty.list().non_null() } else { ty.list() };
        return match (field.seen.has_failures(), field.seen.has_nulls(), form & 3) {
            (true, _, _) | (_, true, 3) => any_rows_or_error(builder, at, spec, ty),
            (_, true, _) => any_rows_of_items(builder, at, spec, ty),
            (_, _, 0) => any_rows_of_slices(builder, at, spec, ty),
            (_, _, 1) => any_rows_of_lists(builder, at, spec, ty),
            (_, _, _) => any_rows_of_refs(builder, at, spec, ty),
        };
    }
    if field.seen.failing_items {
        hit(Point::TypedTriedItems);
    }
    match (told, form & 3) {
        (0, 0 | 1) if field.seen.failing_items && !field.seen.null_items => any_tried(builder, at, spec, ty),
        (0, _) if field.seen.failing_items && !field.seen.null_items => any_tried_owned(builder, at, spec, ty),
        (_, _) if field.seen.failing_items => any_tried_or_error(builder, at, spec, ty),
        (0, _) if field.seen.null_items => any_items(builder, at, spec, ty),
        (1, _) if field.seen.null_items => any_items_or_null(builder, at, spec, ty),
        (_, _) if field.seen.null_items => any_items_or_error(builder, at, spec, ty),
        (0, 3) => any_refs(builder, at, spec, ty),
        (0, 0) => any_slice(builder, at, spec, ty),
        (0, 1) => any_vec(builder, at, spec, ty),
        (0, _) => any_list(builder, at, spec, ty),
        (1, 0 | 3) => any_slice_or_null(builder, at, spec, ty),
        (1, 1) => any_vec_or_null(builder, at, spec, ty),
        (1, _) => any_list_or_null(builder, at, spec, ty),
        (_, 0 | 3) => any_slice_or_error(builder, at, spec, ty),
        (_, 1) => any_vec_or_error(builder, at, spec, ty),
        (_, _) => any_list_or_error(builder, at, spec, ty),
    }
}

// ---- Loads ------------------------------------------------------------------------------

/// What an observer is told that a loader is called, with what a key costs there.
pub fn loader_name(desk: Desk, cost: u32) -> &'static str {
    fn of<const SHARED: bool, const COST: u32>(many: bool) -> &'static str {
        if many { type_name::<ManyById<SHARED, COST>>() } else { type_name::<ById<SHARED, COST>>() }
    }
    match (desk.shared, cost) {
        (true, 0) => of::<true, 0>(desk.many),
        (true, 1) => of::<true, 1>(desk.many),
        (true, 3) => of::<true, 3>(desk.many),
        (false, 0) => of::<false, 0>(desk.many),
        (false, 1) => of::<false, 1>(desk.many),
        (false, 3) => of::<false, 3>(desk.many),
        (_, cost) => unreachable!("no loader costs {cost}"),
    }
}

/// Looks objects up by the number of a key. `SHARED` is the loader's.
pub struct ById<const SHARED: bool, const COST: u32> {
    pub run: Arc<Run>,
    pub wait: Wait,
}

impl<const SHARED: bool, const COST: u32> Loader for ById<SHARED, COST> {
    type Key = Key;
    type Value = Obj;

    const SHARED: bool = SHARED;
    const COST: u32 = COST;

    fn load<'a>(&'a self, keys: &'a [Key]) -> impl Future<Output = Vec<Loaded<Obj>>> + Send + 'a {
        let find = |key: &Key| match key {
            Key::Object(id) => Some(self.run.copy_of(*id)),
            _ => None,
        };
        find_all(&self.run, self.wait, Desk { shared: SHARED, many: false }, COST, keys, type_name::<Self>(), find)
    }
}

/// Looks lists of objects up.
pub struct ManyById<const SHARED: bool, const COST: u32> {
    pub run: Arc<Run>,
    pub wait: Wait,
}

impl<const SHARED: bool, const COST: u32> Loader for ManyById<SHARED, COST> {
    type Key = Key;
    type Value = Vec<Obj>;

    const SHARED: bool = SHARED;
    const COST: u32 = COST;

    fn load<'a>(&'a self, keys: &'a [Key]) -> impl Future<Output = Vec<Loaded<Vec<Obj>>>> + Send + 'a {
        let find = |key: &Key| match key {
            Key::Objects(ids) => Some(ids.iter().map(|id| self.run.copy_of(*id)).collect()),
            _ => None,
        };
        find_all(&self.run, self.wait, Desk { shared: SHARED, many: true }, COST, keys, type_name::<Self>(), find)
    }
}

/// One call of the loader called `name`, which finds under a key what `find` says.
fn find_all<'a, V: Send + 'a>(
    run: &'a Run,
    wait: Wait,
    desk: Desk,
    cost: u32,
    keys: &'a [Key],
    name: &'static str,
    find: impl Fn(&Key) -> Option<V> + Send + 'a,
) -> impl Future<Output = Vec<Loaded<V>>> + Send + 'a {
    hit(if desk.shared { Point::LoaderShared } else { Point::LoaderUnshared });
    let asks = run.loads(desk, cost, keys);
    async move {
        drop(run.wait(wait).await);
        run.is_in_batch(name);
        let answer = |key: &Key| match (key, find(key)) {
            (_, Some(found)) => {
                hit(Point::LoadedFound);
                Loaded::Found(found)
            }
            (Key::Failed(failing), None) => {
                hit(Point::LoadedFailed);
                Loaded::Failed(run.failure(failing, Point::KeptLoad))
            }
            (_, None) => {
                hit(Point::LoadedMissing);
                Loaded::Missing
            }
        };
        let mut loaded: Vec<Loaded<V>> = keys.iter().map(answer).collect();
        if run.miscounts() {
            // One result too many or too few: the whole call fails.
            hit(Point::LoaderMiscounts);
            if keys.len().is_multiple_of(2) {
                loaded.push(Loaded::Missing)
            } else {
                drop(loaded.pop())
            }
            run.fail_load(desk, asks, format!("loader `{name}` returned {} results for {} keys", loaded.len(), keys.len()));
        } else {
            run.answers(desk, keys, &asks);
        }
        loaded
    }
}

/// The key under which a loader finds what `outcome` says.
fn key_for(spec: &Spec, run: &Run, obj: &Obj, outcome: &Outcome) -> Key {
    match outcome {
        Outcome::Null => Key::Missing(obj.node.id % 3),
        Outcome::Error(failing) => Key::Failed(failing.clone()),
        Outcome::Object(index) => Key::Object(run.model().key(spec.objects(obj)[*index].node.id)),
        _ => unreachable!("a field of objects yields objects"),
    }
}

/// A load as data.
fn load<'a, const SHARED: bool, const COST: u32>(obj: &'a Obj, loads: Lookup<'a, ById<SHARED, COST>>, Args(spec): Args<'a, Given>, run: &'a Shared) -> Load<ById<SHARED, COST>> {
    hit(Point::TypedLoad);
    let (run, desk) = (&run.0, Desk { shared: SHARED, many: false });
    let obj = spec.sees(run, obj);
    run.started_row(spec.position, spec.field, obj);
    spec.runs_for(run, obj);
    let by_key = spec.way.form(obj) & 1 == 0;
    let load = match &*spec.outcome(obj) {
        Outcome::Null if !by_key => {
            hit(Point::LoadsNone);
            spec.hands(run, obj, |_| false);
            loads.none()
        }
        Outcome::Error(failing) if !by_key => {
            hit(Point::LoadsFail);
            spec.hands(run, obj, |_| false);
            loads.fail(run.failure(failing, Point::KeptLookup))
        }
        outcome => {
            hit(Point::LoadsOne);
            let key = key_for(spec, run, obj, outcome);
            run.asks(desk, &key, spec.field, obj, true);
            loads.load(key)
        }
    };
    run.asked(desk, spec.field, obj);
    load
}

/// The load of a list, as data.
fn load_list<'a, const SHARED: bool, const COST: u32>(obj: &'a Obj, loads: Lookup<'a, ManyById<SHARED, COST>>, Args(spec): Args<'a, Given>, run: &'a Shared) -> Load<ManyById<SHARED, COST>> {
    hit(Point::TypedLoadList);
    let (run, desk) = (&run.0, Desk { shared: SHARED, many: true });
    let obj = spec.sees(run, obj);
    run.started_row(spec.position, spec.field, obj);
    spec.runs_for(run, obj);
    let form = spec.way.form(obj);
    let objects = spec.objects(obj);
    let number = |item: &Outcome| match item {
        Outcome::Object(index) => objects[*index].node.id,
        _ => unreachable!("a list that is loaded is one of objects"),
    };
    let key = match &*spec.outcome(obj) {
        Outcome::List(items) if items.is_empty() && form & 1 == 1 => None,
        // What finds nothing and what finds a list of nothing come to the same.
        Outcome::List(items) if items.is_empty() && form & 2 == 2 => Some(Key::Missing(obj.node.id % 3)),
        Outcome::List(items) => Some(Key::Objects(items.iter().map(number).collect())),
        Outcome::Error(failing) => Some(Key::Failed(failing.clone())),
        _ => unreachable!("the field yields a list of objects"),
    };
    let load = match key {
        None => {
            hit(Point::LoadsNone);
            spec.hands(run, obj, |_| false);
            loads.none()
        }
        Some(key) => {
            hit(Point::LoadsOne);
            run.asks(desk, &key, spec.field, obj, true);
            loads.load(key)
        }
    };
    run.asked(desk, spec.field, obj);
    load
}

/// What a resolver is told that awaits a load which will not be made.
pub const LOST: &str = "the request had not enough points left";

/// What came of a key that a resolver awaited.
enum Awaited<'a> {
    Answered(Result<Option<&'a Obj>, Failure>),
    /// It will not be loaded, and the resolver fails with this.
    Lost(Failure),
}

/// Awaits what the loader has for `outcome`. Where it will not be asked, the resolver may take the object
/// from elsewhere, and then nothing of that shows.
async fn find<'a, const SHARED: bool, const COST: u32>(spec: &Given, run: &Run, obj: &'a Obj, loads: Lookup<'a, ById<SHARED, COST>>, outcome: &Outcome) -> Awaited<'a> {
    hit(Point::LoadsGet);
    let key = key_for(spec, run, obj, outcome);
    let desk = Desk { shared: SHARED, many: false };
    run.asks(desk, &key, spec.field, obj, false);
    let awaits = run.awaits();
    let found = loads.get(key.clone()).await;
    awaits.is_there();
    run.is_in_effect(spec.position, spec.field);
    let lost = match found {
        Err(failure) if failure.message() == LOST => failure,
        found => return Awaited::Answered(found),
    };
    if lost != Failure::from(LOST).of_kind(ErrorKind::Cut) {
        run.fault(Class::Told, format!("{} was told that a load was not made with {lost:?}", spec.name()));
    }
    run.loses(desk, &key, spec.field, obj);
    if !run.does_without(spec.position, spec.field) {
        hit(Point::GetPassedOn);
        return Awaited::Lost(lost);
    }
    hit(Point::GetHandled);
    Awaited::Answered(match outcome {
        Outcome::Null => Ok(None),
        Outcome::Error(failing) => Err(run.failure(failing, Point::KeptTyped)),
        Outcome::Object(index) => Ok(Some(&spec.objects(obj)[*index])),
        _ => unreachable!("a field of objects yields objects"),
    })
}

/// A resolver that awaits one load.
async fn get<'a, const SHARED: bool, const COST: u32>(
    obj: &'a Obj,
    Args(spec): Args<'a, Given>,
    cx: FieldCx<'a>,
    loads: Lookup<'a, ById<SHARED, COST>>,
    run: &'a Shared,
) -> Result<Option<&'a Obj>, Failure> {
    hit(Point::TypedGet);
    let run = spec.enter_typed(cx, run);
    let obj = spec.sees(run, obj);
    let task = run.started_row(spec.position, spec.field, obj);
    spec.runs_for(run, obj);
    drop(run.wait_with(task, spec.way.wait(obj.node.id)).await);
    let loads = if spec.way.reversed {
        hit(Point::LoadsOf);
        Lookup::of(cx)
    } else {
        loads
    };
    let found = match find(spec, run, obj, loads, &spec.outcome(obj)).await {
        Awaited::Answered(found) => found,
        Awaited::Lost(lost) => {
            run.fails_unstarted(spec.field, obj, LOST);
            return Err(lost);
        }
    };
    if let Ok(Some(child)) = found {
        spec.arrives(run, spec.lands(run, child));
    }
    run.reported(spec.field, obj);
    // The call may have failed as a whole.
    spec.hands(run, obj, |_| found.is_ok());
    found
}

/// A resolver that awaits a load for each item of its list, one after another.
async fn get_list<'a, const SHARED: bool, const COST: u32>(
    obj: &'a Obj,
    run: &'a Shared,
    loads: Lookup<'a, ById<SHARED, COST>>,
    Args(spec): Args<'a, Given>,
) -> Result<Option<Vec<Option<&'a Obj>>>, Failure> {
    hit(Point::TypedGet);
    let run = &*run.0;
    let obj = spec.sees(run, obj);
    run.started_row(spec.position, spec.field, obj);
    spec.runs_for(run, obj);
    let outcome = spec.outcome(obj);
    // A key that is not there, or whose lookup fails, stands for the whole list.
    let (items, is_list) = match &*outcome {
        Outcome::List(items) => (&items[..], true),
        whole => (std::slice::from_ref(whole), false),
    };
    let mut found = Vec::with_capacity(items.len());
    for item in items {
        match find(spec, run, obj, loads, item).await {
            Awaited::Answered(answer) => found.push(answer),
            Awaited::Lost(lost) => {
                run.fails_unstarted(spec.field, obj, LOST);
                return Err(lost);
            }
        }
    }
    let found = found.into_iter().collect::<Result<Vec<_>, _>>().map(|found| is_list.then_some(found));
    if let Ok(Some(found)) = &found {
        // The objects arrive when the resolver returns them.
        found.iter().flatten().for_each(|child| spec.arrives(run, spec.lands(run, child)));
    }
    run.reported(spec.field, obj);
    // The call may have failed as a whole.
    spec.hands(run, obj, |_| found.is_ok());
    found
}

/// Chooses the loader that the field is planned for: `$go::<SHARED, COST>($args)`.
macro_rules! with_loader {
    ($spec:expr, $go:ident($($arg:expr),*)) => {
        match ($spec.way.form >> 7 == 0, $spec.key_cost) {
            (true, 0) => $go::<true, 0>($($arg),*),
            (true, 1) => $go::<true, 1>($($arg),*),
            (true, 3) => $go::<true, 3>($($arg),*),
            (false, 0) => $go::<false, 0>($($arg),*),
            (false, 1) => $go::<false, 1>($($arg),*),
            (false, 3) => $go::<false, 3>($($arg),*),
            (_, cost) => unreachable!("no loader costs {cost}"),
        }
    };
}

/// Puts the loaders of a request in its context: the shared one and the other, at what a key costs.
pub fn with_loaders(context: Context, run: &Arc<Run>, waits: [Wait; 2], costs: [u32; 2]) -> Context {
    fn put<const SHARED: bool>(context: Context, run: &Arc<Run>, wait: Wait, cost: u32) -> Context {
        let run = run.clone();
        if cost > 0 {
            hit(Point::LoaderCost);
        }
        match cost {
            0 => context.with(ById::<SHARED, 0> { run: run.clone(), wait }).with(ManyById::<SHARED, 0> { run, wait }),
            1 => context.with(ById::<SHARED, 1> { run: run.clone(), wait }).with(ManyById::<SHARED, 1> { run, wait }),
            3 => context.with(ById::<SHARED, 3> { run: run.clone(), wait }).with(ManyById::<SHARED, 3> { run, wait }),
            _ => unreachable!("no loader costs {cost}"),
        }
    }
    let context = put::<true>(context, run, waits[0], costs[1]);
    put::<false>(context, run, waits[1], costs[0])
}

macro_rules! add_loads {
    ($add:ident, $kind:ty) => {
        fn $add<'b>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, ty: impl Declared<Kind = $kind>) -> FieldRef<'b> {
            fn go<'b, const SHARED: bool, const COST: u32>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, ty: impl Declared<Kind = $kind>) -> FieldRef<'b> {
                match spec.way.mode {
                    Mode::TypedLoad => builder.field(at, &spec.key, ty, load::<SHARED, COST>),
                    _ => builder.field(at, &spec.key, ty, get::<SHARED, COST>),
                }
            }
            with_loader!(spec, go(builder, at, spec, ty))
        }
    };
}

macro_rules! add_list_loads {
    ($add:ident, $kind:ty) => {
        fn $add<'b>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, ty: impl Declared<Kind = $kind>) -> FieldRef<'b> {
            fn go<'b, const SHARED: bool, const COST: u32>(builder: &'b mut Builder, at: At<Obj>, spec: &Known, ty: impl Declared<Kind = $kind>) -> FieldRef<'b> {
                match spec.way.mode {
                    Mode::TypedLoad => builder.field(at, &spec.key, ty, load_list::<SHARED, COST>),
                    _ => builder.field(at, &spec.key, ty, get_list::<SHARED, COST>),
                }
            }
            with_loader!(spec, go(builder, at, spec, ty))
        }
    };
}

add_loads!(add_load, Object<Obj>);
add_loads!(add_any_load, OneOf<Obj>);
add_list_loads!(add_list_load, List<Object<Obj>>);
add_list_loads!(add_any_list_load, List<OneOf<Obj>>);
