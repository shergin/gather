//! The data that both executors read, the kernels that read it for planned execution, and
//! something to run a request with.

use std::fmt::Write as _;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use manifold_engine::{EffectKernel, FieldCx, Flow, Frame, Kernel, Manifest, Object, PureKernel, Row, RowType, Yield};
use manifold_plan::*;
use manifold_schema::{OperationType, Schema, TypeDefinition, TypeId, TypeKind, TypeRef, Value};

use crate::common::Random;

/// What an object holds for a field, or for an item of a list.
#[derive(Clone, Debug)]
pub enum Held {
    Null,
    /// The value fails, with a message.
    Failure(String),
    Int(i64),
    Float(f64),
    /// A string, an `ID`, or the name of an enum value.
    Text(String),
    Boolean(bool),
    /// The JSON of a custom scalar.
    Json(String),
    /// The field's arguments, as a string.
    Echo,
    /// One of the world's objects, by its number.
    Object(usize),
    List(Vec<Held>),
    /// One of these. The field's arguments say which.
    Choice(Vec<Held>),
}

impl Held {
    pub fn text(text: &str) -> Held {
        Held::Text(text.to_owned())
    }

    pub fn fails(message: &str) -> Held {
        Held::Failure(message.to_owned())
    }
}

/// Arguments as one string.
pub fn say<'v>(arguments: impl Iterator<Item = (&'v str, &'v Value)>) -> String {
    let mut text = String::new();
    for (name, value) in arguments {
        write!(text, "{name}={value};").expect("a string takes text");
    }
    text
}

/// A number that depends on every one of `parts`.
fn mix(parts: impl IntoIterator<Item = u64>) -> u64 {
    parts.into_iter().fold(0, |made, part| Random::new(made ^ part).next())
}

/// The one of `among` that `arguments` pick.
pub fn chosen<'a>(among: &'a [Held], arguments: &str) -> &'a Held {
    &among[(mix(arguments.bytes().map(u64::from)) % among.len() as u64) as usize]
}

/// An object, of whatever type.
pub struct Node {
    pub ty: TypeId,
    /// Its number in the world.
    pub number: usize,
    /// What it holds for each field of its type, in the order of the schema.
    pub values: Vec<Held>,
}

/// All the objects there are.
pub struct World {
    pub nodes: Vec<Node>,
    /// Decides when effects answer, which is not to change what they answer.
    pub salt: u64,
}

fn object_types(schema: &Schema) -> impl Iterator<Item = TypeDefinition<'_>> {
    schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in())
}

impl World {
    /// The objects that a test writes out, each as its type and what it holds. A field that
    /// is left out fails.
    #[track_caller]
    pub fn of(schema: &Schema, objects: &[(&str, &[(&str, Held)])]) -> World {
        let mut nodes = Vec::with_capacity(objects.len());
        for (name, holds) in objects {
            let ty = schema.type_named(name).unwrap_or_else(|| panic!("there is no type `{name}`"));
            for (field, _) in *holds {
                assert!(ty.field(field).is_some(), "type `{name}` has no field `{field}`");
            }
            let held = |field: &str| holds.iter().find(|(given, _)| *given == field).map_or_else(|| Held::fails("not written out"), |(_, held)| held.clone());
            nodes.push(Node { ty: ty.id(), number: nodes.len(), values: ty.fields().iter().map(|field| held(field.name())).collect() });
        }
        World { nodes, salt: 0 }
    }

    /// Random objects of every object type of `schema`.
    pub fn random(schema: &Schema, random: &mut Random) -> World {
        let mut nodes = Vec::new();
        for ty in object_types(schema) {
            for _ in 0..1 + random.below(3) {
                nodes.push(Node { ty: ty.id(), number: nodes.len(), values: Vec::new() });
            }
        }
        // How rare trouble is in this world. In some there is none.
        let rare = random.pick(&[None, Some(120), Some(40), Some(40), Some(15)]);
        let mut maker = Maker { schema, objects: nodes.iter().map(|node| node.ty).collect(), rare, failures: 0, random };
        for node in &mut nodes {
            for field in schema.type_definition(node.ty).fields() {
                node.values.push(maker.held(field.ty(), !field.arguments().is_empty()));
            }
        }
        World { nodes, salt: random.next() }
    }

    /// The first object of type `ty`.
    #[track_caller]
    pub fn first(&self, ty: TypeId) -> usize {
        self.nodes.iter().position(|node| node.ty == ty).expect("the world has an object of the type")
    }
}

/// What whoever subscribes is told, a context value of a request that does.
pub struct Feed {
    /// For each field of the subscription type, in the order of the schema: the events of its
    /// source, each what the field holds for one answer, or the message that it is not opened
    /// with.
    pub fields: Vec<Result<Vec<Held>, String>>,
    /// The arguments that each source was opened with, as one string.
    pub opened: Mutex<Vec<String>>,
}

impl Feed {
    /// Random events that lead to the objects of `world`.
    pub fn random(schema: &Schema, world: &World, random: &mut Random) -> Feed {
        let rare = random.pick(&[None, Some(40), Some(15)]);
        let mut maker = Maker { schema, objects: world.nodes.iter().map(|node| node.ty).collect(), rare, failures: 0, random };
        let root = schema.root(OperationType::Subscription).expect("the schema has subscriptions");
        let events = root.fields().iter().map(|field| {
            if maker.random.once_in(12) {
                return Err(format!("nobody opens `{}`", field.name()));
            }
            Ok((0..maker.random.below(5)).map(|_| maker.held(field.ty(), !field.arguments().is_empty())).collect())
        });
        Feed { fields: events.collect(), opened: Mutex::default() }
    }
}

struct Maker<'a> {
    schema: &'a Schema,
    /// The type of each object.
    objects: Vec<TypeId>,
    rare: Option<usize>,
    failures: usize,
    random: &'a mut Random,
}

impl Maker<'_> {
    /// Whether something that should not happen happens here.
    fn trouble(&mut self) -> bool {
        self.rare.is_some_and(|rare| self.random.once_in(rare))
    }

    fn held(&mut self, ty: TypeRef, arguments: bool) -> Held {
        if arguments && self.random.once_in(4) {
            return Held::Choice((0..2 + self.random.below(2)).map(|_| self.held(ty, false)).collect());
        }
        if self.trouble() {
            self.failures += 1;
            return Held::Failure(format!("failure {}", self.failures));
        }
        if ty.is_nullable() && self.random.once_in(8) || self.trouble() {
            return Held::Null;
        }
        if let Some(item) = ty.item() {
            if self.trouble() {
                return Held::text("not a list");
            }
            return Held::List((0..self.random.pick(&[0, 1, 1, 2, 2, 3])).map(|_| self.held(item, arguments)).collect());
        }
        let named = self.schema.type_definition(ty.named());
        match named.kind() {
            // What is no value of any enum here: a name, or something else than a name.
            TypeKind::Enum if self.trouble() => {
                let wrong = [Held::text("PURPLE"), Held::text("red"), Held::text(""), Held::Int(0), Held::Boolean(true)];
                wrong[self.random.below(wrong.len())].clone()
            }
            TypeKind::Enum => {
                let values: Vec<&str> = named.values().iter().map(|value| value.name()).collect();
                Held::text(self.random.pick(&values))
            }
            TypeKind::Scalar => self.scalar(named, arguments),
            kind => {
                let there = (0..self.objects.len()).filter(|&at| match kind {
                    TypeKind::Object => self.objects[at] == named.id(),
                    _ => named.is_possible(self.objects[at]),
                });
                let there: Vec<usize> = there.collect();
                Held::Object(self.random.pick(&there))
            }
        }
    }

    fn scalar(&mut self, scalar: TypeDefinition<'_>, arguments: bool) -> Held {
        let trouble = self.trouble();
        match scalar.id() {
            TypeId::INT if trouble => Held::Int(self.random.pick(&[1 << 31, -(1 << 31) - 1, 1 << 40])),
            TypeId::INT => Held::Int(self.random.pick(&[0, 7, -1, i32::MAX.into(), i32::MIN.into(), 12])),
            TypeId::FLOAT if trouble => Held::Float(self.random.pick(&[f64::NAN, f64::INFINITY])),
            TypeId::FLOAT if self.random.once_in(4) => Held::Int(self.random.pick(&[3, 1 << 40])),
            TypeId::FLOAT => Held::Float(self.random.pick(&[0.0, 0.5, -1.25e-9, 6.02e23, 4.0])),
            TypeId::BOOLEAN => Held::Boolean(self.random.maybe()),
            _ if arguments => Held::Echo,
            TypeId::ID if self.random.maybe() => Held::Int(self.random.below(100) as i64),
            TypeId::ID | TypeId::STRING => Held::text(self.random.pick(&["", "plain", "a \"quoted\"\\ \n\u{1}", "\u{e9}\u{5b57}\u{1f600}"])),
            _ => Held::Json(self.random.pick(&["1", "\"json\"", "{\"b\":[1,null,{}],\"a\":-1.5e3}", "[ ]", "false"]).to_owned()),
        }
    }
}

// ---- Kernels ----------------------------------------------------------------------------

/// How many times an effect answered at once, for a frame after a wait, and for each row
/// after a wait of its own.
#[derive(Default)]
pub struct Answers(pub [AtomicUsize; 3]);

/// Resolves one field of one object type from what the object holds, as a pure kernel or as
/// an effect.
struct Resolver {
    parent: TypeId,
    /// The place of the field among those of its type.
    field: usize,
    /// Whether an object that is yielded says its type.
    says: bool,
    /// Whether it is a field of the subscription type, whose value is the event if there is one.
    fed: bool,
    seed: u64,
    answers: Arc<Answers>,
}

/// The arguments as the kernel is given them, as one string.
fn arguments(cx: FieldCx<'_>) -> String {
    let set = cx.args::<ArgumentSet>();
    for (name, value) in set.iter() {
        assert_eq!(set.get(name), Some(value));
    }
    say(set.iter())
}

impl Resolver {
    fn held<'a>(&self, row: Row<'a>, cx: FieldCx<'a>) -> &'a Held {
        let node = row.get::<Node>();
        assert_eq!(node.ty, self.parent, "a kernel is given an object of another type than its field's");
        if let Some(event) = cx.find::<Event>().filter(|_| self.fed) {
            return event.get().expect("a source gives what a field holds");
        }
        &node.values[self.field]
    }

    fn give<'a>(&self, world: &'a World, held: &'a Held, arguments: &str, out: Yield<'_, 'a>) -> Flow {
        match held {
            Held::Null => out.null(),
            Held::Failure(message) => out.fail(message.as_str()),
            Held::Int(number) => out.leaf(|sink| sink.int(*number)),
            Held::Float(number) => out.leaf(|sink| sink.float(*number)),
            Held::Text(text) => out.leaf(|sink| sink.str(text)),
            Held::Boolean(value) => out.leaf(|sink| sink.bool(*value)),
            Held::Json(text) => out.leaf(|sink| sink.json(text)),
            Held::Echo => out.leaf(|sink| sink.str(arguments)),
            Held::Choice(among) => self.give(world, chosen(among, arguments), arguments, out),
            Held::List(items) => out.list(|list| items.iter().try_for_each(|item| self.give(world, item, arguments, list.item()))),
            Held::Object(at) => {
                let node = &world.nodes[*at];
                let object = Object::from(node);
                out.one(if self.says { object.of(object_id(node.ty)) } else { object })
            }
        }
    }
}

fn world(cx: FieldCx<'_>) -> &World {
    cx.context::<Arc<World>>()
}

impl PureKernel for Resolver {
    fn row_type(&self) -> RowType {
        RowType::of::<Node>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Arc<World>>();
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.give(world(cx), self.held(row, cx), &arguments(cx), out)
    }
}

impl EffectKernel for Resolver {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Node>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Arc<World>>();
        manifest.context::<Arc<Clock>>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let (world, clock, arguments) = (world(cx), cx.context::<Arc<Clock>>(), arguments(cx));
        let when = mix([self.seed, world.salt, frame.row(0).get::<Node>().number as u64]);
        // A result says nothing of what is above it: a stored one never travels up.
        let answer = move |frame: &mut Frame<'_, 's>, row: usize| {
            let held = self.held(frame.row(row), cx);
            let _ = self.give(world, held, &arguments, frame.at(row));
        };
        let how = [0, 0, 1, 2][(when % 4) as usize];
        self.answers.0[how].fetch_add(1, Relaxed);
        match how {
            // The rows may be answered in any order.
            0 if when & 4 == 0 => (0..frame.len()).for_each(|row| answer(frame, row)),
            0 => (0..frame.len()).rev().for_each(|row| answer(frame, row)),
            1 => frame.once(clock.wait(when >> 3 & 3), move |frame, ()| (0..frame.len()).for_each(|row| answer(frame, row))),
            _ => frame.each(|row| clock.wait(mix([when, row.get::<Node>().number as u64]) & 3), move |frame, row, ()| answer(frame, row)),
        }
    }
}

/// Opens a subscription to one field to the events that the request's [`Feed`] has for it.
struct Opener {
    parent: TypeId,
    field: usize,
    seed: u64,
}

impl Opener {
    fn open<'a>(&self, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let feed = cx.context::<Arc<Feed>>();
        feed.opened.lock().unwrap().push(arguments(cx));
        match &feed.fields[self.field] {
            Ok(events) => {
                cx.context::<Opening>().open(Given { events: events.clone().into_iter(), clock: cx.context::<Arc<Clock>>().clone(), seed: self.seed, until: None });
                out.null()
            }
            Err(message) => out.fail(message.as_str()),
        }
    }
}

impl PureKernel for Opener {
    fn row_type(&self) -> RowType {
        RowType::of::<Node>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        assert_eq!(row.get::<Node>().ty, self.parent, "a subscription starts at an object of another type");
        self.open(cx, out)
    }
}

impl EffectKernel for Opener {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Node>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        assert_eq!((frame.len(), frame.row(0).get::<Node>().ty), (1, self.parent), "a subscription starts at an object of another type, or at several");
        frame.once(cx.context::<Arc<Clock>>().wait(self.seed & 3), move |frame, ()| {
            let _ = self.open(cx, frame.at(0));
        });
    }
}

/// A source of events that are there already, and lets each be waited for or not.
struct Given {
    events: std::vec::IntoIter<Held>,
    clock: Arc<Clock>,
    seed: u64,
    /// When the next is there, once it was asked for.
    until: Option<u64>,
}

impl EventSource for Given {
    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<Event>> {
        let ticks = mix([self.seed, self.events.len() as u64]) & 3;
        let mut wait = Wait { clock: &self.clock, ticks, until: self.until };
        let polled = Pin::new(&mut wait).poll(cx);
        self.until = wait.until.filter(|_| polled.is_pending());
        polled.map(|()| self.events.next().map(Event::new))
    }
}

/// Which fields are resolved by effects.
#[derive(Clone, Copy, Debug)]
pub enum Kinds {
    Pure,
    Effect,
    /// Each field one or the other, as the number says.
    Mixed(u64),
}

/// The kernels of `schema` over a [`World`].
pub fn kernels(schema: &Arc<Schema>, kinds: Kinds, answers: &Arc<Answers>) -> KernelMap {
    let mut map = KernelMap::builder(schema.clone());
    let mut random = Random::new(match kinds {
        Kinds::Mixed(seed) => seed,
        _ => 0,
    });
    let subscription = schema.root(OperationType::Subscription).map(|root| root.id());
    for ty in object_types(schema) {
        map.rows::<Node>(ty.id());
        let fed = subscription == Some(ty.id());
        for (at, field) in ty.fields().iter().enumerate() {
            let says = schema.type_definition(field.ty().named()).is_abstract() || random.maybe();
            let resolver = Resolver { parent: ty.id(), field: at, says, fed, seed: random.next(), answers: answers.clone() };
            let effect = match kinds {
                Kinds::Pure => false,
                Kinds::Effect => true,
                Kinds::Mixed(_) => random.maybe(),
            };
            match effect {
                true => map.effect(field.id(), resolver),
                false => map.pure(field.id(), resolver),
            };
            if fed {
                let opener = Opener { parent: ty.id(), field: at, seed: random.next() };
                // One kind of kernel or the other, whichever resolves the field.
                let kernel: Kernel = if opener.seed & 4 == 0 { Kernel::Pure(Box::new(opener)) } else { Kernel::Effect(Box::new(opener)) };
                map.source(field.id(), kernel);
            }
        }
    }
    map.build().unwrap_or_else(|errors| panic!("{errors}"))
}

// ---- Running a request ------------------------------------------------------------------

/// The time of a request, which goes on when nothing in it can run.
#[derive(Default)]
pub struct Clock(Mutex<Time>);

#[derive(Default)]
struct Time {
    now: u64,
    /// Who waits, and for when.
    waiting: Vec<(u64, Waker)>,
}

/// Ends some ticks after it is first polled, or at once if there are none to wait.
struct Wait<'c> {
    clock: &'c Clock,
    ticks: u64,
    until: Option<u64>,
}

impl Clock {
    fn wait(&self, ticks: u64) -> Wait<'_> {
        Wait { clock: self, ticks, until: None }
    }

    /// Goes on to the next time that something waits for, and wakes it. Returns whether
    /// anything waited.
    fn advance(&self) -> bool {
        let due = {
            let mut time = self.0.lock().expect("no poll panicked");
            let Some(next) = time.waiting.iter().map(|(until, _)| *until).min() else { return false };
            time.now = next;
            let (due, waiting) = std::mem::take(&mut time.waiting).into_iter().partition(|(until, _)| *until <= next);
            time.waiting = waiting;
            let due: Vec<(u64, Waker)> = due;
            due
        };
        due.into_iter().for_each(|(_, waker)| waker.wake());
        true
    }
}

impl Future for Wait<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let (clock, ticks) = (self.clock, self.ticks);
        let mut time = clock.0.lock().expect("no poll panicked");
        let until = *self.until.get_or_insert(time.now + ticks);
        if time.now >= until {
            return Poll::Ready(());
        }
        time.waiting.push((until, cx.waker().clone()));
        Poll::Pending
    }
}

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

/// Polls `future` when it is woken and only then, and lets `clock` go on when it is not.
#[track_caller]
pub fn run<F: Future>(clock: &Clock, future: F) -> F::Output {
    let woken = Arc::new(Woken(AtomicBool::new(true)));
    let waker = Waker::from(woken.clone());
    let mut future = pin!(future);
    loop {
        if woken.0.swap(false, SeqCst) {
            if let Poll::Ready(output) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
                return output;
            }
        } else {
            assert!(clock.advance(), "the request waits for nothing, and is not done");
        }
    }
}
