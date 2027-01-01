//! What an observer is told of a request: which pieces of work there are, what runs inside them and
//! when they end, and that none of it shows in what the request does.

mod common;

use std::any::type_name;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context as TaskContext, Poll, Waker};

use common::*;
use manifold_engine::*;

// ---- An observer ------------------------------------------------------------------------

/// What an observer is told of a piece of work, by the number of the piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Told {
    Starts(usize),
    Enters(usize),
    Leaves(usize),
    Ends(usize),
}

use Told::*;

#[derive(Default)]
struct Notes {
    /// The pieces of work that are followed, as they were told of.
    works: Vec<(WorkKind, String, usize)>,
    told: Vec<Told>,
    /// Those that run just now, the innermost last.
    inside: Vec<usize>,
    /// What kernels and futures said of themselves as they ran: the name of the work that each
    /// should be a part of, and the one that it was inside of.
    ran: Vec<(String, Option<usize>)>,
}

/// Notes of what an observer is told. A clone shares them.
#[derive(Clone, Default)]
struct Watch(Arc<Mutex<Notes>>);

impl Watch {
    fn notes(&self) -> MutexGuard<'_, Notes> {
        // A kernel that panics leaves the notes as they are.
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Something runs that should be a part of the work called `name`.
    fn ran(&self, name: &str) {
        let mut notes = self.notes();
        let innermost = notes.inside.last().copied();
        notes.ran.push((name.to_owned(), innermost));
    }

    /// Each piece of work as `Effect name 3`, in the order in which they started.
    fn works(&self) -> Vec<String> {
        self.notes().works.iter().map(|(kind, name, size)| format!("{kind:?} {name} {size}")).collect()
    }

    /// The pieces that have started and not ended.
    fn open(&self) -> Vec<String> {
        let (works, notes) = (self.works(), self.notes());
        works.into_iter().enumerate().filter(|(number, _)| !notes.told.contains(&Ends(*number))).map(|(_, work)| work).collect()
    }

    /// Checks what holds for every request that is over, if all of its work was followed: there is
    /// one operation, which starts first and ends last. Everything else starts and runs inside a
    /// part of it, and not inside other work. Each piece runs when it starts, ends once, and
    /// does not run after that. What kernels and futures said of themselves is so.
    #[track_caller]
    fn check(&self) {
        let notes = self.notes();
        let (works, told) = (&notes.works, &notes.told);
        let kinds: Vec<WorkKind> = works.iter().map(|(kind, ..)| *kind).collect();
        assert_eq!(kinds.iter().filter(|kind| **kind == WorkKind::Operation).count(), 1, "{works:?}");
        assert_eq!((kinds[0], told[0], told[1]), (WorkKind::Operation, Starts(0), Enters(0)));
        assert_eq!(told.last(), Some(&Ends(0)));
        let (mut inside, mut ended) = (Vec::new(), vec![false; works.len()]);
        for (at, what) in told.iter().enumerate() {
            match *what {
                Starts(0) => {}
                Starts(number) => assert_eq!((&inside[..], told[at + 1]), (&[0][..], Enters(number)), "{number} starts: {works:?} {told:?}"),
                Enters(number) => {
                    assert!(!ended[number], "{number} runs after its end: {works:?} {told:?}");
                    assert_eq!(inside, if number == 0 { &[][..] } else { &[0] }, "{number} runs: {works:?} {told:?}");
                    inside.push(number);
                }
                Leaves(number) => assert_eq!(inside.pop(), Some(number)),
                Ends(number) => assert!(!std::mem::replace(&mut ended[number], true), "{number} ends twice"),
            }
        }
        assert_eq!(ended, vec![true; works.len()], "{works:?} {told:?}");
        for (name, innermost) in &notes.ran {
            let found = innermost.map(|number| &works[number].1);
            assert_eq!(found, Some(name), "{:?}", notes.ran);
        }
    }
}

/// An observer that takes notes of the work that `follows` says yes to, and calls each part of it
/// so many times.
struct Follows {
    watch: Watch,
    follows: fn(&Work<'_>) -> bool,
    calls: usize,
}

impl Follows {
    fn all(watch: &Watch) -> Follows {
        Follows { watch: watch.clone(), follows: |_| true, calls: 1 }
    }
}

impl Observer for Follows {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        if !(self.follows)(&work) {
            return None;
        }
        let mut notes = self.watch.notes();
        let number = notes.works.len();
        notes.works.push((work.kind, work.name.to_owned(), work.size));
        notes.told.push(Starts(number));
        Some(Arc::new(Piece { watch: &self.watch, number, calls: self.calls }))
    }
}

struct Piece<'w> {
    watch: &'w Watch,
    number: usize,
    calls: usize,
}

impl Span for Piece<'_> {
    fn run(&self, part: &mut dyn FnMut()) {
        /// Leaves the work also when the part panics.
        struct Leave<'p, 'w>(&'p Piece<'w>);
        impl Drop for Leave<'_, '_> {
            fn drop(&mut self) {
                let mut notes = self.0.watch.notes();
                notes.inside.pop();
                notes.told.push(Leaves(self.0.number));
            }
        }
        {
            let mut notes = self.watch.notes();
            notes.inside.push(self.number);
            notes.told.push(Enters(self.number));
        }
        let _leave = Leave(self);
        (0..self.calls).for_each(|_| part());
    }
}

impl Drop for Piece<'_> {
    fn drop(&mut self) {
        self.watch.notes().told.push(Ends(self.number));
    }
}

// ---- Kernels ----------------------------------------------------------------------------

struct Item {
    id: i64,
}

struct Root {
    left: Vec<Item>,
    right: Vec<Item>,
}

fn items(ids: &[i64]) -> Vec<Item> {
    ids.iter().map(|&id| Item { id }).collect()
}

fn root(left: &[i64], right: &[i64]) -> Root {
    Root { left: items(left), right: items(right) }
}

/// What the kernels share with a test: a context value.
#[derive(Default)]
struct World {
    gate: Gate,
    watch: Watch,
    /// What was started, in order: kernels with their rows, and calls with what they are for.
    started: Mutex<Vec<String>>,
    /// The place that panics when it is come to.
    panics: Option<&'static str>,
    asked: Arc<Asked>,
}

/// How often batchers were asked for their names and for what waits.
#[derive(Default)]
struct Asked {
    names: AtomicUsize,
    waiting: AtomicUsize,
}

impl World {
    /// Something runs at `place`, which should be a part of the work called `name`.
    fn at(&self, name: &str, place: &str) {
        self.watch.ran(name);
        assert!(self.panics != Some(place), "{place} panics");
    }

    fn starts(&self, what: &str, ids: impl IntoIterator<Item = i64>) {
        self.started.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(format!("{what} {:?}", ids.into_iter().collect::<Vec<_>>()));
    }

    /// Pending until `event` is opened. Each of its polls should be a part of the work called `name`.
    async fn wait(&self, name: &str, place: &str, event: i64) {
        let mut waits = pin!(self.gate.wait(event));
        poll_fn(|cx| {
            self.at(name, place);
            waits.as_mut().poll(cx)
        })
        .await
    }
}

fn ids(frame: &Frame<'_, '_>) -> Vec<i64> {
    (0..frame.len()).map(|row| frame.row(row).get::<Item>().id).collect()
}

fn write_ids(frame: &mut Frame<'_, '_>) {
    for row in 0..frame.len() {
        let id = frame.row(row).get::<Item>().id;
        let _ = frame.at(row).leaf(|s| s.int(id));
    }
}

/// The id of every row, at once.
fn now(name: &'static str) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        world.at(name, name);
        world.starts(name, ids(frame));
        write_ids(frame);
    })
}

/// The id of each row, after the event that the row's id is, `sign` times.
fn each(name: &'static str, sign: i64) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        world.starts(name, ids(frame));
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.wait(name, "a future", sign * id).await;
                    id
                }
            },
            move |frame, row, id| {
                world.at(name, "what follows a future");
                let _ = frame.at(row).leaf(|s| s.int(id));
            },
        );
    })
}

/// The id of every row, when event `one` and then event `two` have happened: a future, and another
/// one that its callback starts.
fn chain(name: &'static str, one: i64, two: i64) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        world.starts(name, ids(frame));
        frame.once(world.wait(name, "a future", one), move |frame, ()| {
            world.at(name, "what follows a future");
            frame.once(world.wait(name, "a second future", two), move |frame, ()| {
                world.at(name, "what follows a future");
                write_ids(frame);
            });
        });
    })
}

/// Collects rows, and answers each with its id after the event `EVENT`, or at once if that is 0.
/// It charges a point for each row.
struct Batch<const EVENT: i64> {
    rows: Mutex<Vec<(Target, usize, i64)>>,
    asked: Arc<Asked>,
}

const NAMES: [&str; 2] = ["at once", "later"];

impl<const EVENT: i64> Batch<EVENT> {
    const NAME: &str = NAMES[(EVENT != 0) as usize];

    fn of<'s>(cx: FieldCx<'s>) -> &'s Self {
        cx.batcher(|| Batch { rows: Mutex::default(), asked: cx.context::<World>().asked.clone() })
    }

    fn ask(&self, target: Target, row: usize, id: i64) {
        self.rows.lock().unwrap().push((target, row, id));
    }
}

impl<const EVENT: i64> Batcher for Batch<EVENT> {
    fn waiting(&self) -> usize {
        self.asked.waiting.fetch_add(1, SeqCst);
        self.rows.lock().unwrap().len()
    }

    fn name(&self) -> &str {
        self.asked.names.fetch_add(1, SeqCst);
        Self::NAME
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let rows = self.rows.lock().unwrap().len();
        if rows == 0 || !scope.charge(rows as u64) {
            return false;
        }
        let rows = std::mem::take(&mut *self.rows.lock().unwrap());
        let world: &'s World = scope.context();
        world.at(Self::NAME, "a batcher");
        world.starts(Self::NAME, rows.iter().map(|(.., id)| *id));
        let fill = move |scope: &mut Scope<'_, 's>| {
            for (target, row, id) in rows {
                let _ = scope.frame(target).at(row).leaf(|s| s.int(id));
            }
        };
        if EVENT == 0 {
            fill(scope);
        } else {
            scope.once(world.wait(Self::NAME, "a batcher's future", EVENT), move |scope, ()| {
                world.at(Self::NAME, "what follows a batcher's future");
                fill(scope);
            });
        }
        true
    }
}

/// Collects rows, and answers each at once with an object, whose id is below 0.
#[derive(Default)]
struct Leads(Mutex<Vec<(Target, usize, i64)>>);

impl Batcher for Leads {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn name(&self) -> &str {
        "leads"
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let rows = std::mem::take(&mut *self.0.lock().unwrap());
        if rows.is_empty() {
            return false;
        }
        let world: &World = scope.context();
        world.at("leads", "a batcher");
        world.starts("leads", rows.iter().map(|(.., id)| *id));
        for (target, row, id) in rows {
            let item = scope.keep(Item { id: -id });
            let _ = scope.frame(target).at(row).one(item);
        }
        true
    }
}

/// Asks the batcher for the id of every row at once.
fn ask<const EVENT: i64>(name: &'static str) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        world.at(name, name);
        world.starts(name, ids(frame));
        for row in 0..frame.len() {
            Batch::<EVENT>::of(cx).ask(frame.target(), row, frame.row(row).get::<Item>().id);
        }
    })
}

/// Asks the batcher for the id of each row, after the event that `sign` times the id is.
fn ask_after<const EVENT: i64>(name: &'static str, sign: i64) -> impl EffectKernel {
    effect(move |frame, cx| {
        let world = cx.context::<World>();
        world.starts(name, ids(frame));
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.wait(name, "a future", sign * id).await;
                    id
                }
            },
            move |frame, row, id| {
                world.at(name, "what follows a future");
                Batch::<EVENT>::of(cx).ask(frame.target(), row, id);
            },
        );
    })
}

/// `{ left { <fields> } }`, in a plan called `query Left`.
fn left(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    schema.plan.name("query Left");
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "left", Ty::OBJECT.list(), list(|r: &Root| &r.left[..])).child(item);
    fields(&mut schema, item);
    (schema.build(), query)
}

/// A request for `world`, which is in `context`, with an observer.
fn watched<'r>(context: &'r Context, observer: &'r Follows) -> Request<'r> {
    Request::new(context).observer(observer)
}

fn world(context: &Context) -> &World {
    context.get().unwrap()
}

// ---- The operation ----------------------------------------------------------------------

/// By `execute` and by `execute_serial`, whether anything of it is stored or not.
#[test]
fn a_run_of_a_plan_is_one_operation() {
    for (name, told) in [(Some("query Books"), "Operation query Books 1"), (None, "Operation  1")] {
        for effects in [0, 1, 3] {
            let mut schema = Schema::new();
            let query = schema.position::<Root>();
            if let Some(name) = name {
                schema.plan.name(name);
            }
            schema.pure(query, "pure", Ty::INT, leaf(|r: &Root, s| s.int(r.left.len() as i64)));
            for number in 0..effects {
                schema.effect(query, &format!("e{number}"), Ty::INT, effect_leaf(|_: &Root, s| s.int(1)));
            }
            let (ready, root) = (schema.build(), root(&[], &[]));
            assert_eq!(ready.plan.name(), name.unwrap_or(""));
            for serial in [false, true] {
                let watch = Watch::default();
                let observer = Follows::all(&watch);
                let request = Request::default().observer(&observer);
                let response = if serial { block_on(ready.execute_serial(query, &root, request)) } else { block_on(ready.execute(query, &root, request)) };
                assert!(response.errors.is_empty());
                watch.check();
                let works = [vec![told.to_owned()], (0..effects).map(|number| format!("Effect e{number} 1")).collect()].concat();
                assert_eq!(watch.works(), works);
            }
        }
    }
}

/// The root fields of a serial operation run one after another, and each has ended when the next
/// one starts.
#[test]
fn a_serial_operation_is_one_piece_of_work() {
    let mut schema = Schema::new();
    let query = schema.position::<Item>();
    schema.plan.name("mutation");
    schema.effect(query, "a", Ty::INT, chain("a", 1, 2));
    schema.pure(query, "b", Ty::INT, leaf(|i: &Item, s| s.int(i.id)));
    schema.effect(query, "c", Ty::INT, ask::<5>("c"));
    let (ready, context, item) = (schema.build(), Context::new().with(World::default()), Item { id: 9 });
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute_serial(query, &item, watched(&context, &observer)));
    for (event, open) in [(1, &["Operation mutation 1", "Effect a 1"][..]), (2, &["Operation mutation 1", "Effect a 1"]), (5, &["Operation mutation 1", "Batch later 1"])] {
        request.expect_parked();
        assert_eq!(world.watch.open(), open);
        world.gate.open(event);
    }
    check(&request.expect_done(), r#"{"a":9,"b":9,"c":9}"#, &[]);
    drop(request);
    world.watch.check();
    assert_eq!(world.watch.works(), ["Operation mutation 1", "Effect a 1", "Effect c 1", "Batch later 1"]);
}

#[test]
fn a_request_that_is_never_polled_is_no_work() {
    let (ready, query) = left(|schema, item| _ = schema.effect(item, "id", Ty::INT, now("id")));
    let (context, root) = (Context::new().with(World::default()), root(&[1], &[]));
    let observer = Follows::all(&world(&context).watch);
    drop(ready.execute(query, &root, watched(&context, &observer)));
    assert_eq!(world(&context).watch.works(), [""; 0]);
}

// ---- Effects ----------------------------------------------------------------------------

#[test]
fn an_effect_is_called_by_its_response_key_unless_it_has_a_name() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, now("a"));
        schema.effect(item, "b", Ty::INT, now("Item.b")).name("Item.b");
        // The last name stands, and the key of the response is not touched.
        schema.effect(item, "c", Ty::INT, now("")).name("Item.c").name("");
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2, 3], &[]));
    let watch = &world(&context).watch;
    let response = ready.run_with(query, &root, watched(&context, &Follows::all(watch)));
    check(&response, r#"{"left":[{"a":1,"b":1,"c":1},{"a":2,"b":2,"c":2},{"a":3,"b":3,"c":3}]}"#, &[]);
    watch.check();
    assert_eq!(watch.works(), ["Operation query Left 1", "Effect a 3", "Effect Item.b 3", "Effect  3"]);
}

/// Every frame of a position is another start, with the rows that it has.
#[test]
fn an_effect_is_told_of_for_each_frame() {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "left", Ty::OBJECT.list(), list(|r: &Root| &r.left[..])).child(item);
    let later = effect(|frame, cx| {
        let world = cx.context::<World>();
        frame.once(world.gate.wait(7), |frame, ()| {
            let right = &frame.row(0).get::<Root>().right;
            let _ = frame.at(0).list(|items| right.iter().try_for_each(|item| items.item().one(item)));
        });
    });
    schema.effect(query, "right", Ty::OBJECT.list(), later).child(item);
    schema.effect(item, "id", Ty::INT, now("id"));
    schema.effect(item, "slow", Ty::INT, each("slow", 1));
    let (ready, context, root) = (schema.build(), Context::new().with(World::default()), root(&[1, 2], &[3, 4, 5]));
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
    request.expect_parked();
    assert_eq!(world.watch.works(), ["Operation  1", "Effect right 1", "Effect id 2", "Effect slow 2"]);
    world.gate.open(7);
    request.expect_parked();
    assert_eq!(world.watch.works()[4..], ["Effect id 3", "Effect slow 3"]);
    assert_eq!(world.watch.open(), ["Operation  1", "Effect slow 2", "Effect slow 3"]);
    (1..=5).for_each(|id| world.gate.open(id));
    assert!(request.expect_done().errors.is_empty());
    drop(request);
    world.watch.check();
}

/// A list above an effect is gathered, and its kernel runs over a frame as an effect does. It is
/// no work all the same. Nor is a field that another one's effect reports.
#[test]
fn pure_and_provided_fields_are_no_work() {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "left", Ty::OBJECT.list(), list(|r: &Root| &r.left[..])).name("Query.left").child(item);
    schema.pure(item, "pure", Ty::INT, leaf(|i: &Item, s| s.int(-i.id)));
    let both = effect(|frame, _| {
        write_ids(frame);
        write_ids(&mut frame.provided(0));
    });
    let by = schema.effect(item, "own", Ty::INT, both).id();
    schema.plan.provided(item, "also", Ty::INT, by).name("Item.also");
    let (ready, watch) = (schema.build(), Watch::default());
    let response = ready.run_with(query, &root(&[1, 2], &[]), Request::default().observer(&Follows::all(&watch)));
    check(&response, r#"{"left":[{"pure":-1,"own":1,"also":1},{"pure":-2,"own":2,"also":2}]}"#, &[]);
    watch.check();
    assert_eq!(watch.works(), ["Operation  1", "Effect own 2"]);
}

/// An effect is there for the frame, whatever becomes of its rows: also one that is left nothing to
/// do because what it needs has failed, or was never said.
#[test]
fn an_effect_that_needs_a_field_is_told_of_when_it_starts() {
    for reports in [true, false] {
        let mut schema = Schema::new();
        let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
        schema.pure(query, "left", Ty::OBJECT.list(), list(|r: &Root| &r.left[..])).child(item);
        let needy = schema.effect(item, "needy", Ty::INT, now("needy")).id();
        let needed = effect(move |frame, cx| {
            let world = cx.context::<World>();
            frame.once(world.wait("needed", "", 1), move |frame, ()| {
                for row in (0..frame.len()).filter(|_| reports) {
                    let _ = frame.at(row).fail("no");
                }
            });
        });
        let needed = schema.effect(item, "needed", Ty::INT, needed).id();
        schema.plan.needs(needy, needed);
        let (ready, context, root) = (schema.build(), Context::new().with(World::default()), root(&[1, 2], &[]));
        let world = world(&context);
        let observer = Follows::all(&world.watch);
        let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
        request.expect_parked();
        assert_eq!(world.watch.works(), ["Operation  1", "Effect needed 2"]);
        world.gate.open(1);
        let _ = request.expect_done();
        drop(request);
        world.watch.check();
        assert_eq!(world.watch.works(), ["Operation  1", "Effect needed 2", "Effect needy 2"]);
    }
}

/// A recipe that makes no arguments.
struct NoArguments;

impl Recipe for NoArguments {
    type Args = i64;

    fn make(&self, _: &Context) -> Result<i64, Failure> {
        Err("no arguments".into())
    }
}

#[test]
fn an_effect_that_does_not_start_is_not_told_of() {
    let provides = || effect(|_, _| panic!("the kernel was called"));
    let unlimited = Budget::UNLIMITED;
    let stop = Stop::new();
    stop.now();
    type Fields = fn(FieldRef<'_>);
    let cases: [(&str, Fields, Budget, Option<&Stop>); 6] = [
        ("a condition leaves it out", |field| _ = field.when(When::bit(3)), unlimited, None),
        ("there are no points for it", |field| _ = field.cost(4), Budget { points: 11, ..unlimited }, None),
        ("its arguments cannot be made", |field| _ = field.args_from(NoArguments), unlimited, None),
        ("its arguments cannot be made, and there are no points", |field| _ = field.args_from(NoArguments).cost(4), Budget { points: 11, ..unlimited }, None),
        ("the request was stopped before it began", |_| {}, unlimited, Some(&stop)),
        ("there is no room for its rows", |_| {}, Budget { objects: 2, ..unlimited }, None),
    ];
    for (why, field, budget, stop) in cases {
        let (ready, query) = left(|schema, item| field(schema.effect(item, "id", Ty::INT, provides())));
        let watch = Watch::default();
        let observer = Follows::all(&watch);
        let request = Request { stop, ..Request::default().observer(&observer).budget(budget) };
        let _ = ready.run_with(query, &root(&[1, 2, 3], &[]), request);
        watch.check();
        assert_eq!(watch.works(), ["Operation query Left 1"], "{why}");
    }
}

/// The arguments of a field that an effect provides are its arguments as well.
#[test]
fn an_effect_whose_provided_field_lacks_arguments_is_not_told_of() {
    let (ready, query) = left(|schema, item| {
        let by = schema.effect(item, "own", Ty::INT, effect(|_, _| panic!("the kernel was called"))).id();
        schema.plan.provided(item, "also", Ty::INT, by).args_from(NoArguments);
    });
    let watch = Watch::default();
    let _ = ready.run_with(query, &root(&[1], &[]), Request::default().observer(&Follows::all(&watch)));
    watch.check();
    assert_eq!(watch.works(), ["Operation query Left 1"]);
}

/// One that is refused its points cuts the request short, and those after it do not start.
#[test]
fn what_comes_after_a_cut_is_not_told_of() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, now("a")).cost(1);
        schema.effect(item, "b", Ty::INT, now("b")).cost(5);
        schema.effect(item, "c", Ty::INT, now("c"));
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
    let watch = &world(&context).watch;
    let response = ready.run_with(query, &root, watched(&context, &Follows::all(watch)).budget(Budget { points: 11, ..Budget::UNLIMITED }));
    assert_eq!((response.cut, response.spent), (Some(Cut::Points), 2));
    watch.check();
    assert_eq!(watch.works(), ["Operation query Left 1", "Effect a 2"]);
}

// ---- Batches ----------------------------------------------------------------------------

/// Two batchers, in the order in which they were made, and each again when more waits.
#[test]
fn a_batch_is_told_of_with_what_waited() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, ask::<5>("a"));
        schema.effect(item, "b", Ty::INT, ask::<0>("b"));
        schema.effect(item, "c", Ty::INT, ask::<5>("c"));
        schema.effect(item, "d", Ty::INT, ask_after::<0>("d", 1));
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2, 3], &[]));
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
    request.expect_parked();
    assert_eq!(world.watch.works()[1..], ["Effect a 3", "Effect b 3", "Effect c 3", "Effect d 3", "Batch later 6", "Batch at once 3"]);
    assert_eq!(world.watch.open(), ["Operation query Left 1", "Effect d 3", "Batch later 6"]);
    world.gate.open(3);
    world.gate.open(1);
    request.expect_parked();
    assert_eq!(world.watch.works()[7..], ["Batch at once 2"], "the other batcher has nothing waiting");
    world.gate.open(5);
    request.expect_parked();
    assert_eq!(world.watch.open(), ["Operation query Left 1", "Effect d 3"]);
    world.gate.open(2);
    check(&request.expect_done(), r#"{"left":[{"a":1,"b":1,"c":1,"d":1},{"a":2,"b":2,"c":2,"d":2},{"a":3,"b":3,"c":3,"d":3}]}"#, &[]);
    drop(request);
    world.watch.check();
    assert_eq!(world.watch.works()[8..], ["Batch at once 1"]);
}

/// Answers every frame with the ids of its rows, and has no name of its own.
#[derive(Default)]
struct Nameless(Mutex<Vec<Target>>);

impl Batcher for Nameless {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let targets = std::mem::take(&mut *self.0.lock().unwrap());
        targets.iter().for_each(|target| write_ids(&mut scope.frame(*target)));
        !targets.is_empty()
    }
}

#[test]
fn a_batcher_is_called_by_its_type_unless_it_says_otherwise() {
    let (ready, query) = left(|schema, item| {
        for key in ["a", "b"] {
            schema.effect(item, key, Ty::INT, effect(|frame, cx| cx.batcher(Nameless::default).0.lock().unwrap().push(frame.target())));
        }
    });
    let watch = Watch::default();
    check(&ready.run_with(query, &root(&[1], &[]), Request::default().observer(&Follows::all(&watch))), r#"{"left":[{"a":1,"b":1}]}"#, &[]);
    watch.check();
    assert!(type_name::<Nameless>().ends_with("Nameless"));
    assert_eq!(watch.works()[3..], [format!("Batch {} 2", type_name::<Nameless>())]);
}

/// The batcher asks for the points in its release, so that is a part of the batch. Nothing comes of
/// it, and nothing starts after it: not the other batcher, which holds work too.
#[test]
fn a_batch_without_the_points_starts_and_ends_at_once() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, ask::<5>("a"));
        schema.effect(item, "b", Ty::INT, ask::<0>("b"));
    });
    for (points, works, started) in [(1, &["Batch later 2"][..], 2), (3, &["Batch later 2", "Batch at once 2"], 3)] {
        let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
        let world = world(&context);
        let response = ready.run_with(query, &root, watched(&context, &Follows::all(&world.watch)).budget(Budget { points, ..Budget::UNLIMITED }));
        assert_eq!(response.cut, Some(Cut::Points));
        world.watch.check();
        assert_eq!(world.watch.works()[3..], *works);
        assert_eq!(world.started.lock().unwrap().len(), started);
        // The last one ran once, and had ended before anything else happened.
        let (last, told) = (2 + works.len(), &world.watch.notes().told);
        let at = told.iter().position(|told| *told == Starts(last)).unwrap();
        assert_eq!(told[at..][..4], [Starts(last), Enters(last), Leaves(last), Ends(last)]);
    }
}

// ---- Parts ------------------------------------------------------------------------------

/// A task that hands on to another one and to a future, and waits for an event of its own before.
struct ByHand<'s> {
    world: &'s World,
    target: Target,
    left: usize,
}

impl<'s> Task<'s> for ByHand<'s> {
    fn poll(&mut self, cx: &mut TaskContext<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        let (world, target, left) = (self.world, self.target, self.left);
        world.watch.ran("by hand");
        if pin!(world.gate.wait(left as i64)).poll(cx).is_pending() {
            return Poll::Pending;
        }
        if left > 1 {
            scope.spawn(Box::new(ByHand { world, target, left: left - 1 }));
        } else {
            scope.once(world.wait("by hand", "", 0), move |scope, ()| {
                world.watch.ran("by hand");
                write_ids(&mut scope.frame(target));
            });
        }
        Poll::Ready(())
    }
}

/// What each way to wait says of itself is checked with the rest: every poll of a future or a task
/// is a part of the work that made it, however many others made it on its behalf, and so is what is
/// done with its result.
#[test]
fn all_that_work_leaves_behind_runs_inside_it() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, each("a", 1));
        schema.effect(item, "b", Ty::INT, chain("b", 2, 1));
        schema.effect(item, "c", Ty::INT, ask_after::<3>("c", 1));
        let by_hand = effect(|frame, cx| {
            let task = ByHand { world: cx.context(), target: frame.target(), left: 3 };
            frame.scope().spawn(Box::new(task));
        });
        schema.effect(item, "d", Ty::INT, by_hand).name("by hand");
    });
    // In several orders, and one in which everything has happened before anything asks.
    for events in [&[1, 2, 3, 0][..], &[0, 3, 2, 1], &[3, 2, 0, 1], &[]] {
        let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
        let world = world(&context);
        let observer = Follows::all(&world.watch);
        if events.is_empty() {
            (0..=3).for_each(|event| world.gate.open(event));
        }
        let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
        for event in events {
            request.expect_parked();
            world.gate.open(*event);
        }
        let response = if events.is_empty() { block_on(request_of(&mut request)) } else { request.expect_done() };
        check(&response, r#"{"left":[{"a":1,"b":1,"c":1,"d":1},{"a":2,"b":2,"c":2,"d":2}]}"#, &[]);
        drop(request);
        world.watch.check();
        let notes = world.watch.notes();
        for name in ["a", "b", "c", "by hand", "later"] {
            assert!(notes.ran.iter().any(|(ran, _)| ran == name), "{name} has run");
        }
    }
}

/// The rest of a request that is polled step by step.
async fn request_of<T>(request: &mut Stepped<'_, T>) -> T {
    poll_fn(|_| request.poll()).await
}

/// Neither with the first thing that it left behind nor with the request.
#[test]
fn work_ends_with_the_last_of_what_it_left_behind() {
    let (ready, query) = left(|schema, item| {
        let two = effect(|frame, cx| {
            let world = cx.context::<World>();
            frame.each(|row| world.wait("two", "", row.get::<Item>().id), |frame, row, ()| drop(frame.at(row).null()));
            frame.once(world.wait("two", "", 3), |_, ()| {});
        });
        schema.effect(item, "two", Ty::INT, two);
        schema.effect(item, "one", Ty::INT, chain("one", 2, 4));
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
    let all = ["Operation query Left 1", "Effect two 2", "Effect one 2"];
    for (event, open) in [(1, &all[..]), (2, &all), (3, &all), (4, &[all[0], all[2]])] {
        request.expect_parked();
        assert_eq!(world.watch.open(), open, "before event {event}");
        world.gate.open(event);
    }
    assert!(request.expect_done().errors.is_empty());
    assert_eq!(world.watch.open(), [""; 0]);
    world.watch.check();
}

/// An effect that gives a batcher its rows is done with that, long before they have results.
#[test]
fn an_effect_that_asks_a_batcher_ends_when_it_has() {
    let (ready, query) = left(|schema, item| _ = schema.effect(item, "a", Ty::INT, ask::<5>("a")));
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
    request.expect_parked();
    let told = [Starts(0), Enters(0), Starts(1), Enters(1), Leaves(1), Ends(1), Starts(2), Enters(2), Leaves(2)];
    // The future of the batch is polled again as soon as it is a task, with a waker of its own.
    assert_eq!(world.watch.notes().told, [&told[..], &[Enters(2), Leaves(2), Leaves(0)]].concat());
}

/// Whatever `run` does with a part, the work is done, and done once.
#[test]
fn a_part_is_run_once_whatever_the_observer_does() {
    for calls in [0, 1, 2, 5] {
        let (ready, query) = left(|schema, item| {
            schema.effect(item, "a", Ty::INT, chain("", 1, 2));
            schema.effect(item, "b", Ty::INT, ask_after::<5>("", 1));
        });
        let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
        let world = world(&context);
        let observer = Follows { calls, ..Follows::all(&world.watch) };
        let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer)));
        for event in [1, 2, 5] {
            request.expect_parked();
            world.gate.open(event);
        }
        check(&request.expect_done(), r#"{"left":[{"a":1,"b":1},{"a":2,"b":2}]}"#, &[]);
        drop(request);
        assert_eq!(*world.started.lock().unwrap(), [" [1, 2]", " [1, 2]", "later [1]", "later [2]"], "with {calls} calls");
        let notes = world.watch.notes();
        assert!(notes.told.iter().filter(|told| matches!(told, Ends(_))).count() == notes.works.len() && notes.inside.is_empty());
    }
}

/// The part ran, and its panic goes on: nothing of it runs again.
#[test]
fn a_part_that_panics_is_not_run_again() {
    for calls in [0, 1, 2] {
        let (ready, query) = left(|schema, item| {
            let fails = effect(|_, cx| {
                cx.context::<World>().starts("fails", []);
                panic!("it fails");
            });
            schema.effect(item, "a", Ty::INT, fails);
        });
        let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
        let observer = Follows { calls, ..Follows::all(&world(&context).watch) };
        assert!(catch_unwind(AssertUnwindSafe(|| ready.run_with(query, &root, watched(&context, &observer)))).is_err());
        assert_eq!(*world(&context).started.lock().unwrap(), ["fails []"]);
    }
}

/// The request moves to another thread with every poll, and its work with it.
#[test]
fn work_goes_on_on_another_thread() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, each("a", 1));
        schema.effect(item, "b", Ty::INT, ask::<5>("b"));
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Box::pin(ready.execute(query, &root, watched(&context, &observer)));
    let mut poll_elsewhere = || std::thread::scope(|scope| scope.spawn(|| request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop()))).join().unwrap());
    let mut poll = poll_elsewhere();
    for event in [5, 2, 1] {
        assert!(poll.is_pending());
        world.gate.open(event);
        poll = poll_elsewhere();
    }
    assert!(poll.is_ready());
    std::thread::scope(|scope| _ = scope.spawn(move || drop(request)));
    world.watch.check();
    assert_eq!(world.watch.works()[1..], ["Effect a 2", "Effect b 2", "Batch later 2"]);
}

/// Nobody is asked to follow anything.
#[test]
fn an_observer_may_leave_out_what_it_does_not_want() {
    struct Nothing;
    impl Observer for Nothing {}

    struct Ends<'e>(&'e AtomicUsize);
    impl Span for Ends<'_> {}
    impl Drop for Ends<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    #[derive(Default)]
    struct Counts(AtomicUsize);
    impl Observer for Counts {
        fn work(&self, _: Work<'_>) -> Option<Arc<dyn Span + '_>> {
            Some(Arc::new(Ends(&self.0)))
        }
    }

    let (ready, query) = left(|schema, item| _ = schema.effect(item, "id", Ty::INT, effect_leaf(|i: &Item, s| s.int(i.id))));
    let (root, counts) = (root(&[1], &[]), Counts::default());
    for observer in [&Nothing as &dyn Observer, &counts] {
        check(&ready.run_with(query, &root, Request::default().observer(observer)), r#"{"left":[{"id":1}]}"#, &[]);
    }
    assert_eq!(counts.0.load(SeqCst), 2);
}

// ---- A request with some of everything --------------------------------------------------

/// What happens in turn. The ids of `left` are 1 and 2, those of `right` are 3 and 4.
const EVENTS: [i64; 16] = [2, 102, 100, 200, 1, 3, 101, -2, 4, 300, -1, 103, 104, -3, -4, 301];

/// `left` is a pure list and `right` an effect, and both lead to one position. Of its fields one
/// reports at once, three wait for a batcher each, one waits for each row and then for a batcher, one
/// leads to another position, as one of the batchers does, and one needs another. The batcher that
/// leads there is the first to be released.
fn everything() -> (Ready, Pos) {
    let mut schema = Schema::new();
    schema.plan.name("query Everything");
    let (query, item, below) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>());
    let gathered = pure_fn(|root: &Root, cx, out| {
        cx.context::<World>().at("query Everything", "a pure kernel above an effect");
        all(out, &root.left)
    });
    schema.pure(query, "left", Ty::OBJECT.list(), gathered).child(item);
    let right = effect(|frame, cx| {
        let world = cx.context::<World>();
        world.starts("right", []);
        frame.once(world.wait("Query.right", "a future", 100), |frame, ()| {
            let right = &frame.row(0).get::<Root>().right;
            let _ = frame.at(0).list(|items| right.iter().try_for_each(|item| items.item().one(item)));
        });
    });
    schema.effect(query, "right", Ty::OBJECT.list(), right).name("Query.right").child(item);
    schema.effect(item, "now", Ty::INT, now("now")).cost(1);
    let lead = effect(|frame, cx| {
        let world = cx.context::<World>();
        world.starts("lead", ids(frame));
        cx.batcher(Leads::default).0.lock().unwrap().extend(ids(frame).into_iter().enumerate().map(|(row, id)| (frame.target(), row, id)));
    });
    schema.effect(item, "lead", Ty::OBJECT, lead).child(below);
    schema.effect(item, "early", Ty::INT, ask::<0>("early"));
    schema.effect(item, "late", Ty::INT, ask::<200>("late"));
    schema.effect(item, "slow", Ty::INT, ask_after::<200>("slow", 1));
    let down = effect(|frame, cx| {
        let world = cx.context::<World>();
        world.starts("down", ids(frame));
        frame.each(
            |row| {
                let id = row.get::<Item>().id;
                async move {
                    world.wait("down", "a future", 100 + id).await;
                    id
                }
            },
            |frame, row, id| {
                let kept = frame.scope().keep(Item { id: -id });
                let _ = frame.at(row).one(kept);
            },
        );
    });
    schema.effect(item, "down", Ty::OBJECT, down).child(below);
    schema.effect(below, "deep", Ty::INT, each("deep", 1));
    schema.effect(below, "deeper", Ty::INT, ask::<0>("deeper"));
    let needed = schema.effect(item, "needed", Ty::INT, chain("needed", 300, 301)).id();
    let needy = schema.effect(item, "needy", Ty::INT, now("needy")).cost(2).id();
    schema.plan.needs(needy, needed);
    let written = pure_fn(|item: &Item, cx, out| {
        cx.context::<World>().at("query Everything", "a pure kernel that the writer calls");
        out.leaf(|s| s.int(item.id))
    });
    schema.pure(item, "pure", Ty::INT, written);
    (schema.build(), query)
}

/// What a request answered.
#[derive(Debug, PartialEq)]
struct Answer {
    data: String,
    errors: Vec<Error>,
    cut: Option<Cut>,
    spent: u64,
    unlisted: usize,
}

/// What came of a request, as far as anyone can tell who does not observe it.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// None for a request that was dropped.
    answer: Option<Answer>,
    /// What was started in which order, with which rows together.
    started: Vec<String>,
    /// How often the request was polled before each event.
    polls: Vec<usize>,
}

/// What a request runs with.
#[derive(Clone, Copy, Debug)]
struct Setting {
    budget: Budget,
    patient: bool,
    /// After how many events it is stopped.
    stop: Option<usize>,
    /// After how many events it is dropped.
    dropped: Option<usize>,
}

const PLAIN: Setting = Setting { budget: Budget::UNLIMITED, patient: false, stop: None, dropped: None };

/// Runs the plan with some of everything against the events in turn. Two of them happen at a time
/// where the second one is odd.
fn run(ready: &(Ready, Pos), world: &World, context: &Context, observer: Option<&dyn Observer>, setting: Setting) -> Outcome {
    let (root, stop) = (root(&[1, 2], &[3, 4]), Stop::new());
    let request = Request { observer, patient: setting.patient, ..Request::new(context).budget(setting.budget).stop(&stop) };
    let mut request = Stepped::new(ready.0.execute(ready.1, &root, request));
    let (mut answer, mut polls) = (None, Vec::new());
    let mut events = EVENTS.iter().copied().enumerate().peekable();
    loop {
        let mut count = 0;
        let done = loop {
            count += 1;
            match request.poll() {
                Poll::Ready(response) => break Some(response),
                Poll::Pending if request.is_woken() => {}
                Poll::Pending => break None,
            }
        };
        polls.push(count);
        if let Some(done) = done {
            let Response { data, errors, cut, unlisted, spent } = done;
            answer = Some(Answer { data: String::from_utf8(data).unwrap(), errors, cut, spent, unlisted });
            break;
        }
        let Some((number, event)) = events.next() else { panic!("every event has happened, and the request waits") };
        if setting.dropped == Some(number) {
            break;
        }
        if setting.stop == Some(number) {
            stop.now();
        }
        world.gate.open(event);
        if let Some((_, event)) = events.next_if(|(_, event)| event % 2 != 0) {
            world.gate.open(event);
        }
    }
    drop(request);
    Outcome { answer, started: world.started.lock().unwrap().clone(), polls }
}

/// Every way to run it: to its end, and cut short or dropped at every point.
fn settings() -> Vec<Setting> {
    let budget = |budget| Setting { budget, ..PLAIN };
    if cfg!(miri) {
        let (points, objects, bytes) = (Budget { points: 9, ..Budget::UNLIMITED }, Budget { objects: 5, ..Budget::UNLIMITED }, Budget { bytes: 100, ..Budget::UNLIMITED });
        let patient = Setting { patient: true, ..PLAIN };
        return vec![patient, budget(points), budget(objects), budget(bytes), Setting { stop: Some(5), ..PLAIN }, Setting { dropped: Some(6), ..patient }];
    }
    let events = 0..EVENTS.len();
    let plain = [
        vec![PLAIN],
        (0..40).map(|points| budget(Budget { points, ..Budget::UNLIMITED })).collect(),
        (0..10).map(|objects| budget(Budget { objects, ..Budget::UNLIMITED })).collect(),
        (0..400).step_by(19).map(|bytes| budget(Budget { bytes, ..Budget::UNLIMITED })).collect(),
        events.clone().map(|event| Setting { stop: Some(event), ..PLAIN }).collect(),
        events.map(|event| Setting { dropped: Some(event), ..PLAIN }).collect(),
    ]
    .concat();
    let patient = plain.iter().map(|setting| Setting { patient: true, ..*setting });
    plain.iter().copied().chain(patient).collect()
}

/// Makes an observer that takes notes.
type Observing = fn(&Watch) -> Follows;

fn context(panics: Option<&'static str>) -> Context {
    Context::new().with(World { panics, ..World::default() })
}

#[test]
fn an_observer_changes_nothing() {
    let ready = everything();
    let observers: [(&str, Observing); 7] = [
        ("all", Follows::all),
        ("none", |watch| Follows { follows: |_| false, ..Follows::all(watch) }),
        ("the operation", |watch| Follows { follows: |work| work.kind == WorkKind::Operation, ..Follows::all(watch) }),
        ("batches", |watch| Follows { follows: |work| work.kind == WorkKind::Batch, ..Follows::all(watch) }),
        ("some effects", |watch| Follows { follows: |work| work.kind == WorkKind::Effect && work.name.len() == 4, ..Follows::all(watch) }),
        ("all, with no part run", |watch| Follows { calls: 0, ..Follows::all(watch) }),
        ("all, with each part run twice", |watch| Follows { calls: 2, ..Follows::all(watch) }),
    ];
    let mut cuts = Vec::new();
    for setting in settings() {
        let unwatched = {
            let context = context(None);
            run(&ready, world(&context), &context, None, setting)
        };
        cuts.extend(unwatched.answer.as_ref().map(|answer| answer.cut));
        // Miri has no time for more of them.
        for (which, observer) in &observers[..if cfg!(miri) { 2 } else { observers.len() }] {
            let context = context(None);
            let observer = observer(&world(&context).watch);
            let outcome = run(&ready, world(&context), &context, Some(&observer), setting);
            assert_eq!(outcome, unwatched, "followed: {which}, with {setting:?}");
        }
    }
    for cut in [None, Some(Cut::Stop), Some(Cut::Points), Some(Cut::Objects), Some(Cut::Bytes)] {
        assert!(cuts.contains(&cut), "{cut:?}");
    }
}

/// Whether the request gets to its end, is cut short, or is dropped half way.
#[test]
fn every_span_ends_once_however_the_request_ends() {
    let ready = everything();
    for setting in settings() {
        let context = context(None);
        let world = world(&context);
        let outcome = run(&ready, world, &context, Some(&Follows::all(&world.watch)), setting);
        world.watch.check();
        // What the kernels saw start is what the observer was told of, but for a batch that had not
        // the points: the batcher was asked to start it, and did not.
        let mut works = world.watch.works().split_off(1);
        let lacked_points = outcome.answer.is_some_and(|answer| answer.cut == Some(Cut::Points));
        if lacked_points && works.len() > outcome.started.len() {
            assert!(works.pop().is_some_and(|work| work.starts_with("Batch")));
        }
        assert_eq!(works.len(), outcome.started.len(), "{works:?} {:?}", outcome.started);
        for (work, started) in works.iter().zip(&outcome.started) {
            let (name, ids) = started.split_once(" [").unwrap();
            let rows = if ids == "]" { 1 } else { ids.split(',').count() };
            let name = if name == "right" { "Query.right" } else { name };
            assert!(work.ends_with(&format!(" {name} {rows}")), "{work}, and {started} was started");
        }
    }
}

/// Wherever the panic is, everything that was going on has ended when the request is gone, and
/// nothing of it runs any more.
#[test]
fn every_span_ends_once_when_something_panics() {
    let ready = everything();
    let places = [
        "now",
        "a future",
        "what follows a future",
        "a second future",
        "a batcher",
        "a batcher's future",
        "what follows a batcher's future",
        "a pure kernel above an effect",
        "a pure kernel that the writer calls",
    ];
    for place in places {
        for patient in if cfg!(miri) { vec![false] } else { vec![false, true] } {
            let context = context(Some(place));
            let world = world(&context);
            let observer = Follows::all(&world.watch);
            let panic = catch_unwind(AssertUnwindSafe(|| run(&ready, world, &context, Some(&observer), Setting { patient, ..PLAIN }))).expect_err(place);
            assert_eq!(panic.downcast_ref::<String>(), Some(&format!("{place} panics")));
            world.watch.check();
        }
    }
}

/// What was going on has ended when the request answers, and not only when it is dropped.
#[test]
fn a_stop_ends_what_was_going_on() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, each("a", 1));
        schema.effect(item, "b", Ty::INT, ask::<5>("b"));
    });
    let (context, root, stop) = (Context::new().with(World::default()), root(&[1, 2], &[]), Stop::new());
    let world = world(&context);
    let observer = Follows::all(&world.watch);
    let mut request = Stepped::new(ready.execute(query, &root, watched(&context, &observer).stop(&stop)));
    request.expect_parked();
    assert_eq!(world.watch.open(), ["Operation query Left 1", "Effect a 2", "Batch later 2"]);
    stop.now();
    assert_eq!(request.expect_done().cut, Some(Cut::Stop));
    assert_eq!(world.watch.open(), [""; 0]);
    world.watch.check();
}

// ---- What a batcher is asked ------------------------------------------------------------

/// A request that is not patient asks nothing, and no request asks for a name.
#[test]
fn a_request_without_an_observer_asks_batchers_for_little() {
    let ready = everything();
    for setting in settings() {
        let context = context(None);
        let world = world(&context);
        let _ = run(&ready, world, &context, None, setting);
        assert_eq!(world.asked.names.load(SeqCst), 0);
        assert!(setting.patient || world.asked.waiting.load(SeqCst) == 0, "{setting:?}");
    }
}

/// A patient one asks once when a wake has brought it to the point of starting what waits, and more
/// of it is in flight.
#[test]
fn a_patient_request_asks_what_waits_once_for_a_wake() {
    let (ready, query) = left(|schema, item| {
        schema.effect(item, "a", Ty::INT, each("a", 1));
        schema.effect(item, "b", Ty::INT, ask::<5>("b"));
    });
    let (context, root) = (Context::new().with(World::default()), root(&[1, 2], &[]));
    let world = world(&context);
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context).patient()));
    // Nothing woke it for its first poll, and after event 5 nothing of it is in flight.
    for (event, asked) in [(1, 0), (2, 1), (5, 2)] {
        request.expect_parked();
        assert_eq!(world.asked.waiting.load(SeqCst), asked, "before event {event}");
        world.gate.open(event);
    }
    let _ = request.expect_done();
    assert_eq!((world.asked.waiting.load(SeqCst), world.asked.names.load(SeqCst)), (2, 0));
}

// ---- What goes with the work ------------------------------------------------------------

/// A future that is ready when it is polled for the `polls`th time, and a value in it that notes
/// what work is open when it goes.
struct Goes {
    polls: usize,
    watch: Watch,
    open: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Future for Goes {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<()> {
        self.polls -= 1;
        if self.polls == 0 { Poll::Ready(()) } else { Poll::Pending }
    }
}

impl Drop for Goes {
    fn drop(&mut self) {
        let open = self.watch.open();
        self.open.lock().unwrap().push(open);
    }
}

/// `{ left { a } }`, whose effect leaves a [`Goes`] behind and asks for `points` then. The request
/// has none. Returns what was open when the future went.
fn open_when_it_goes(polls: usize, points: u64) -> Vec<Vec<String>> {
    let (watch, open) = (Watch::default(), Arc::new(Mutex::new(Vec::new())));
    let (ready, query) = left(|schema, item| {
        let (watch, open) = (watch.clone(), open.clone());
        let goes = effect(move |frame, _| {
            frame.once(Goes { polls, watch: watch.clone(), open: open.clone() }, |frame, ()| drop(frame.at(0).null()));
            frame.scope().charge(points);
        });
        schema.effect(item, "a", Ty::INT, goes);
    });
    let (root, observer) = (root(&[1], &[]), Follows::all(&watch));
    let request = Request::default().observer(&observer).budget(Budget { points: 0, ..Budget::UNLIMITED });
    let mut request = Stepped::new(ready.execute(query, &root, request));
    let _ = request.poll();
    drop(request);
    watch.check();
    let open = open.lock().unwrap();
    open.clone()
}

/// A future that is ready at once, and one that is dropped while it waits.
#[test]
fn a_future_goes_before_its_work_ends() {
    for polls in [1, 3] {
        assert_eq!(open_when_it_goes(polls, 0), [["Operation query Left 1", "Effect a 1"]], "ready at poll {polls}");
    }
}

/// One that is ready when it is polled as a task for the first time.
#[test]
#[ignore = "`Driver::admit` drops the span of a spawned task before the task: the one is bound after the other in its loop"]
fn a_future_that_is_ready_as_a_new_task_goes_before_its_work_ends() {
    assert_eq!(open_when_it_goes(2, 0), [["Operation query Left 1", "Effect a 1"]]);
}

/// One whose request is cut short before it is polled as a task.
#[test]
#[ignore = "`Driver::admit` drops the span of a spawned task before the task: the one is bound after the other in its loop"]
fn a_future_that_a_cut_keeps_from_being_a_task_goes_before_its_work_ends() {
    assert_eq!(open_when_it_goes(3, 1), [["Operation query Left 1", "Effect a 1"]]);
}
