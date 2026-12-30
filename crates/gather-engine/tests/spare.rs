//! Working memory that a thread keeps from one request for the next: nothing of a request may
//! show in the ones that follow it. Every request here is compared with the same request on a
//! thread of its own, which has nothing kept, and has a budget it just fits in, so that
//! anything left over from another request would also show as a budget that runs out.
//!
//! How many allocations this saves is tested in `benches/tests/spare.rs`: counting them takes
//! an allocator, and an allocator takes `unsafe`.

mod common;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use common::*;
use gather_engine::*;

/// More requests in flight than a thread keeps sets for.
const MANY: usize = 12;

// ---- Objects ----------------------------------------------------------------------------

struct Item {
    id: i64,
    name: String,
    kids: Vec<Item>,
}

/// A tree of `depth` levels below `id`, `fan` items each, with names of `name` letters.
fn tree(id: i64, depth: usize, fan: i64, name: usize) -> Item {
    let kids = if depth == 0 { 0 } else { fan };
    let kids = (0..kids).map(|at| tree(id * fan + at + 1, depth - 1, fan, name)).collect();
    let letter = char::from(b'a' + (id % 26) as u8);
    Item { id, name: String::from(letter).repeat(name), kids }
}

// ---- Kernels ----------------------------------------------------------------------------

/// Where a kernel panics.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    /// In a future that was woken.
    Future,
    /// In an effect that starts.
    Start,
    /// While a list inside a list is filled.
    Fill,
}

/// How the resolvers of one request behave.
#[derive(Default)]
struct Pace {
    /// What an item's futures wait for, by the item's id. Without one they give way a few
    /// times instead.
    gate: Option<Arc<Gate>>,
    /// The item at which something panics.
    panics: Option<(Spot, i64)>,
}

impl Pace {
    fn gated(gate: &Arc<Gate>) -> Context {
        Context::new().with(Pace { gate: Some(gate.clone()), panics: None })
    }

    fn at(&self, spot: Spot, item: &Item) {
        assert!(self.panics != Some((spot, item.id)), "{spot:?} at {}", item.id);
    }

    async fn wait(&self, item: &Item) {
        match &self.gate {
            Some(gate) => gate.wait(item.id).await,
            None => yield_times(item.id as usize % 3).await,
        }
        self.at(Spot::Future, item);
    }
}

/// The id, after a wait.
fn id() -> impl EffectKernel {
    effect(|frame, cx| {
        let pace: &Pace = cx.context();
        frame.each(
            |row| {
                let item: &Item = row.get();
                async move {
                    pace.wait(item).await;
                    item.id
                }
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
        );
    })
}

/// The name, stored. Every item whose id ends in 7 fails instead.
fn name() -> impl EffectKernel {
    effect(|frame, _| {
        for row in 0..frame.len() {
            let item: &Item = frame.row(row).get();
            let _ = if item.id % 10 == 7 { frame.at(row).fail("no name") } else { frame.at(row).leaf(|s| s.str(&item.name)) };
        }
    })
}

/// The id that the field before it reported, in a string.
fn label() -> impl EffectKernel {
    effect(|frame, cx| {
        for row in 0..frame.len() {
            cx.context::<Pace>().at(Spot::Start, frame.row(row).get());
            let Needed::Value(id) = frame.need(0, row) else { panic!("an id is an integer") };
            let label = format!("#{}", std::str::from_utf8(id.as_bytes()).unwrap());
            let _ = frame.at(row).leaf(|s| s.str(&label));
        }
    })
}

/// The kids, after a wait.
fn kids() -> impl EffectKernel {
    effect(|frame, cx| {
        let pace: &Pace = cx.context();
        frame.each(
            |row| {
                let item: &Item = row.get();
                async move {
                    pace.wait(item).await;
                    &item.kids[..]
                }
            },
            |frame, row, kids| drop(all(frame.at(row), kids)),
        );
    })
}

/// The kids in lists of two, filled item by item.
fn pairs() -> impl EffectKernel {
    effect(|frame, cx| {
        let pace: &Pace = cx.context();
        for row in 0..frame.len() {
            let item: &Item = frame.row(row).get();
            let _ = frame.at(row).list(|pairs| {
                item.kids.chunks(2).try_for_each(|pair| {
                    pairs.item().list(|items| {
                        pair.iter().try_for_each(|kid| {
                            items.item().one(kid)?;
                            pace.at(Spot::Fill, kid);
                            Ok(())
                        })
                    })
                })
            });
        }
    })
}

// ---- Requests -----------------------------------------------------------------------------

/// Position and number of rows of each frame, in the order they opened.
#[derive(Default)]
struct Opened(Mutex<Vec<(usize, usize)>>);

impl Observer for Opened {
    fn frame(&self, pos: Pos, rows: usize) {
        self.0.lock().unwrap().push((pos.index(), rows));
    }
}

/// A plan with an object to run it on.
struct Form {
    ready: Ready,
    query: Pos,
    root: Item,
    serial: bool,
}

impl Form {
    /// `{ id label name0 … kids { … } pairs { id name } }`, `depth` levels of it.
    fn new(depth: usize, names: usize, root: Item) -> Form {
        let mut schema = Schema::new();
        let query = schema.position::<Item>();
        let mut at = query;
        for level in 0..=depth {
            let known = schema.effect(at, "id", Ty::INT, id()).cost(1).id();
            let label = schema.effect(at, "label", Ty::STRING, label()).id();
            schema.plan.needs(label, known);
            for number in 0..names {
                schema.effect(at, &format!("name{number}"), Ty::STRING, name());
            }
            if level < depth {
                let (kid, paired) = (schema.position::<Item>(), schema.position::<Item>());
                schema.effect(at, "kids", Ty::OBJECT.list(), kids()).child(kid);
                schema.effect(at, "pairs", Ty::OBJECT.list().list(), pairs()).child(paired);
                schema.effect(paired, "id", Ty::INT, id());
                schema.effect(paired, "name", Ty::STRING, name());
                at = kid;
            }
        }
        Form { ready: schema.build(), query, root, serial: false }
    }

    /// The same as a serial operation, `{ first: kids { … } id second: pairs { … } … }`: some
    /// root fields have effects and one has none.
    fn serial(root: Item) -> Form {
        let mut schema = Schema::new();
        let query = schema.position::<Item>();
        for number in 0..3 {
            let (kid, paired) = (schema.position::<Item>(), schema.position::<Item>());
            schema.effect(query, &format!("kids{number}"), Ty::OBJECT.list(), kids()).child(kid);
            schema.pure(query, &format!("id{number}"), Ty::INT, leaf(|item: &Item, s| s.int(item.id)));
            schema.effect(query, &format!("pairs{number}"), Ty::OBJECT.list().list(), pairs()).child(paired);
            schema.effect(kid, "id", Ty::INT, id()).cost(2);
            schema.effect(paired, "name", Ty::STRING, name());
        }
        Form { ready: schema.build(), query, root, serial: true }
    }

    /// `{ id name }`, computed while it is written: nothing is stored.
    fn pure(root: Item) -> Form {
        let mut schema = Schema::new();
        let query = schema.position::<Item>();
        schema.pure(query, "id", Ty::INT, leaf(|item: &Item, s| s.int(item.id)));
        schema.pure(query, "name", Ty::STRING, leaf(|item: &Item, s| s.str(&item.name)));
        Form { ready: schema.build(), query, root, serial: false }
    }

    fn start<'a>(&'a self, request: Request<'a>) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        match self.serial {
            true => Box::pin(self.ready.execute_serial(self.query, &self.root, request)),
            false => Box::pin(self.ready.execute(self.query, &self.root, request)),
        }
    }

    fn answer(&self, budget: Budget) -> Answer {
        let (context, frames) = (Context::new().with(Pace::default()), Opened::default());
        let response = block_on(self.start(Request::new(&context).budget(budget).observer(&frames)));
        Answer::new(response, &frames)
    }

    /// The ids of all items.
    fn ids(&self) -> Vec<i64> {
        fn add(item: &Item, ids: &mut Vec<i64>) {
            ids.push(item.id);
            item.kids.iter().for_each(|kid| add(kid, ids));
        }
        let mut ids = Vec::new();
        add(&self.root, &mut ids);
        ids
    }
}

/// All that can be seen of a request.
#[derive(PartialEq, Debug)]
struct Answer {
    data: String,
    errors: Vec<Error>,
    cut: Option<Cut>,
    unlisted: usize,
    spent: u64,
    frames: Vec<(usize, usize)>,
}

impl Answer {
    fn new(response: Response, frames: &Opened) -> Answer {
        let Response { data, errors, cut, unlisted, spent } = response;
        Answer { data: String::from_utf8(data).unwrap(), errors, cut, unlisted, spent, frames: frames.0.lock().unwrap().clone() }
    }
}

/// A form, the budget it just fits in, and its answer on a thread that has nothing kept.
struct Known {
    form: Form,
    budget: Budget,
    answer: Answer,
}

impl Known {
    fn new(form: Form) -> Known {
        let fresh = |budget| std::thread::scope(|scope| scope.spawn(|| form.answer(budget)).join().unwrap());
        let free = fresh(Budget::UNLIMITED);
        assert!(free.cut.is_none() && is_json(free.data.as_bytes()));
        // Every object is in one frame. A root is not counted, and a serial operation has one
        // for every field that has effects.
        let roots = free.frames.iter().filter(|(pos, _)| *pos == 0).count();
        let objects = free.frames.iter().map(|(_, rows)| rows).sum::<usize>() - roots;
        let budget = Budget { objects, points: free.spent, bytes: free.data.len(), errors: free.errors.len() };
        let answer = fresh(budget);
        assert_eq!(answer, free, "the budget is enough");
        Known { form, budget, answer }
    }

    #[track_caller]
    fn check(&self) {
        assert_eq!(self.form.answer(self.budget), self.answer);
    }
}

/// Requests of different depth, width, size and length.
fn forms() -> Vec<Known> {
    let mut forms = vec![
        Form::new(0, 0, tree(1, 0, 0, 1)),
        Form::new(1, 1, tree(3, 1, 3, 5)),
        if cfg!(miri) { Form::new(2, 1, tree(1, 2, 2, 12)) } else { Form::new(3, 2, tree(1, 3, 2, 12)) },
        Form::pure(tree(5, 0, 0, 9)),
        Form::serial(tree(2, 1, 5, 3)),
    ];
    if !cfg!(miri) {
        // Long chains and many fields, but few items; then many items, of which nothing is kept.
        forms.push(Form::new(30, 1, tree(0, 30, 1, 2)));
        forms.push(Form::new(1, 40, tree(4, 1, 2, 50)));
        forms.push(Form::new(2, 3, tree(1, 2, 18, 40)));
    }
    forms.into_iter().map(Known::new).collect()
}

// ---- One after another ----------------------------------------------------------------------

/// The answers above are compared with each other, so one is spelled out.
#[test]
fn a_form_answers_what_it_says() {
    let form = Form::new(1, 1, tree(3, 1, 3, 2));
    let items = |fields: [&str; 3]| fields.join(",");
    let kids = items([
        r##"{"id":10,"label":"#10","name0":"kk"}"##,
        r##"{"id":11,"label":"#11","name0":"ll"}"##,
        r##"{"id":12,"label":"#12","name0":"mm"}"##,
    ]);
    let data = format!(
        r##"{{"id":3,"label":"#3","name0":"dd","kids":[{kids}],"pairs":[[{{"id":10,"name":"kk"}},{{"id":11,"name":"ll"}}],[{{"id":12,"name":"mm"}}]]}}"##
    );
    let answer = form.answer(Budget::UNLIMITED);
    assert_eq!((answer.data, answer.errors.len(), answer.spent), (data, 0, 4));
}

/// Every request, after every other, on one thread.
#[test]
fn a_request_answers_the_same_after_any_other() {
    let forms = forms();
    for before in &forms {
        for after in &forms {
            before.check();
            after.check();
        }
    }
}

// ---- Together -------------------------------------------------------------------------------

/// Many requests in flight on one thread, which end in the order they started, in the reverse
/// order and in others.
#[test]
fn requests_that_are_in_flight_together_do_not_meet() {
    let forms = forms();
    let (count, steps) = if cfg!(miri) { (4, &[1, 3][..]) } else { (MANY, &[1, MANY - 1, 5, 7][..]) };
    for step in steps {
        let gates: Vec<_> = (0..count).map(|_| Gate::new()).collect();
        let contexts: Vec<_> = gates.iter().map(Pace::gated).collect();
        let frames: Vec<_> = gates.iter().map(|_| Opened::default()).collect();
        let known = |at: usize| &forms[at % forms.len()];
        let mut requests: Vec<_> = (0..count)
            .map(|at| Some(Stepped::new(known(at).form.start(Request::new(&contexts[at]).budget(known(at).budget).observer(&frames[at])))))
            .collect();
        let mut responses: Vec<Option<Response>> = (0..count).map(|_| None).collect();
        // Every poll of one request is between polls of the others.
        for turn in 0.. {
            let order = (0..count).map(|at| at * step % count);
            for at in order {
                let Some(request) = &mut requests[at] else { continue };
                if let Poll::Ready(response) = request.poll() {
                    responses[at] = Some(response);
                    requests[at] = None;
                    continue;
                }
                if let Some(id) = known(at).form.ids().get(turn) {
                    gates[at].open(*id);
                }
            }
            if requests.iter().all(Option::is_none) {
                break;
            }
        }
        for (at, response) in responses.into_iter().enumerate() {
            let (response, known) = (response.unwrap(), known(at));
            // The events come in another order here, and so do the frames.
            let answer = Answer::new(response, &frames[at]);
            assert_eq!(answer.data, known.answer.data);
            assert_eq!((answer.errors, answer.cut, answer.spent), (known.answer.errors.clone(), None, known.answer.spent));
        }
    }
    forms.iter().for_each(Known::check);
}

/// A resolver that runs another request to its end inside its own poll, when it starts and
/// when it is woken.
#[test]
fn a_request_runs_inside_another() {
    let forms = Arc::new(forms());
    let mut schema = Schema::new();
    let query = schema.position::<Item>();
    let kid = schema.position::<Item>();
    let inner = forms.clone();
    let nested = effect(move |frame, _| {
        inner.iter().for_each(Known::check);
        let inner = inner.clone();
        frame.each(
            move |row| {
                let (item, inner) = (row.get::<Item>(), inner.clone());
                async move {
                    inner[item.id as usize % inner.len()].check();
                    yield_times(2).await;
                    inner[(item.id as usize + 1) % inner.len()].check();
                    item.id
                }
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
        );
    });
    schema.effect(query, "kids", Ty::OBJECT.list(), kids()).child(kid);
    schema.effect(kid, "id", Ty::INT, nested);
    schema.effect(kid, "name", Ty::STRING, name());
    let outer = Known::new(Form { ready: schema.build(), query, root: tree(1, 1, 3, 4), serial: false });
    for _ in 0..3 {
        outer.check();
    }
    assert_eq!(outer.answer.data, r#"{"kids":[{"id":4,"name":"eeee"},{"id":5,"name":"ffff"},{"id":6,"name":"gggg"}]}"#);
}

// ---- Threads ----------------------------------------------------------------------------------

/// A request that starts on one thread and ends on another takes a set from the one and leaves
/// it with the other. Both go on with other requests, before, between and after.
#[test]
fn a_request_ends_on_another_thread() {
    let forms = forms();
    let (gates, contexts): (Vec<_>, Vec<_>) = forms
        .iter()
        .map(|_| {
            let gate = Gate::new();
            let context = Pace::gated(&gate);
            (gate, context)
        })
        .unzip();
    forms.iter().for_each(Known::check);
    let started: Vec<_> = forms
        .iter()
        .zip(&contexts)
        .map(|(known, context)| {
            let mut request = known.form.start(Request::new(context).budget(known.budget));
            let poll = request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop()));
            (known, request, poll)
        })
        .collect();
    forms.iter().for_each(Known::check);
    std::thread::scope(|scope| {
        let there = scope.spawn(|| {
            forms.iter().for_each(Known::check);
            for ((known, mut request, poll), gate) in started.into_iter().zip(&gates) {
                known.form.ids().into_iter().for_each(|id| gate.open(id));
                let response = match poll {
                    Poll::Ready(response) => response,
                    Poll::Pending => block_on(request.as_mut()),
                };
                drop(request);
                assert_eq!((response.data, response.errors, response.cut), (known.answer.data.clone().into_bytes(), known.answer.errors.clone(), None));
                known.check();
            }
            forms.iter().for_each(Known::check);
        });
        forms.iter().for_each(Known::check);
        there.join().unwrap();
    });
    forms.iter().for_each(Known::check);
}

// ---- Requests that end early ------------------------------------------------------------------

/// How a request ends that does not run to its end.
#[derive(Clone, Copy, Debug)]
enum End {
    /// Dropped before its first poll, and when so many of its items have been answered.
    Unpolled,
    Dropped(usize),
    /// Dropped when it has gone back to its executor with rows that wait for a frame.
    Around,
    /// Dropped when all that is in flight gave way.
    Yielded,
    Stopped(usize),
    Points(u64),
    Objects(usize),
    Bytes(usize),
    Panic(Spot, i64),
}

const ENDS: [End; 19] = [
    End::Unpolled,
    End::Dropped(0),
    End::Dropped(1),
    End::Dropped(2),
    End::Dropped(4),
    End::Around,
    End::Yielded,
    End::Stopped(0),
    End::Stopped(2),
    End::Points(1),
    End::Points(3),
    End::Objects(1),
    End::Objects(5),
    End::Bytes(3),
    End::Bytes(60),
    End::Panic(Spot::Future, 4),
    End::Panic(Spot::Start, 4),
    // In the first of the lists in a list, and in the second, when the first is in the store.
    End::Panic(Spot::Fill, 5),
    End::Panic(Spot::Fill, 6),
];

/// Runs `form`, whose root is `tree(1, 2, 3, _)`, to that end.
fn end(form: &Form, how: End) {
    let (gate, stop) = (Gate::new(), Stop::new());
    let context = Pace::gated(&gate);
    let request = Request::new(&context).stop(&stop);
    let ids = form.ids();
    let budgeted = |budget| form.answer(budget).cut;
    match how {
        End::Unpolled => drop(form.start(request)),
        End::Dropped(events) | End::Stopped(events) => {
            let mut request = Stepped::new(form.start(request));
            request.expect_parked();
            for id in &ids[..events] {
                gate.open(*id);
                request.expect_parked();
            }
            if let End::Stopped(_) = how {
                stop.now();
                assert_eq!(request.expect_done().cut, Some(Cut::Stop));
            }
        }
        End::Around => {
            let mut request = Stepped::new(form.start(request.patient()));
            request.expect_parked();
            gate.open(1);
            request.expect_parked();
            // One item's kids arrive while the other items still wait.
            gate.open(4);
            assert!(request.poll().is_pending() && request.is_woken(), "a patient request goes back once");
        }
        End::Yielded => {
            let context = Context::new().with(Pace::default());
            let mut request = Stepped::new(form.start(Request::new(&context)));
            assert!(request.poll().is_pending() && request.is_woken());
        }
        End::Points(points) => assert_eq!(budgeted(Budget { points, ..Budget::UNLIMITED }), Some(Cut::Points)),
        End::Objects(objects) => assert_eq!(budgeted(Budget { objects, ..Budget::UNLIMITED }), Some(Cut::Objects)),
        End::Bytes(bytes) => assert_eq!(budgeted(Budget { bytes, ..Budget::UNLIMITED }), Some(Cut::Bytes)),
        End::Panic(spot, id) => {
            let context = Context::new().with(Pace { gate: Some(gate.clone()), panics: Some((spot, id)) });
            let mut request = Some(Stepped::new(form.start(Request::new(&context))));
            // All events have happened, so that others are woken with the one that panics.
            let run = AssertUnwindSafe(|| {
                let request = request.as_mut().unwrap();
                request.poll().is_pending().then(|| ids.iter().for_each(|id| gate.open(*id)));
                while request.poll().is_pending() {}
            });
            let panic = catch_unwind(run).unwrap_err();
            assert_eq!(*panic.downcast::<String>().unwrap(), format!("{spot:?} at {id}"));
            // Dropping what is left of the request must not panic either.
            request = None;
            assert!(request.is_none());
        }
    }
}

/// What follows a request that was dropped, stopped, cut short or panicked is as it would be
/// after nothing.
#[test]
fn a_request_that_ends_early_leaves_nothing_behind() {
    let forms = forms();
    let ended = Known::new(Form::new(2, 1, tree(1, 2, 3, 3)));
    for how in ENDS {
        // The set it leaves is the one the next request takes: once with the same plan, whose
        // positions match what could be left, and once with each of the others.
        end(&ended.form, how);
        ended.check();
        for known in &forms {
            end(&ended.form, how);
            known.check();
        }
    }
}

/// The same after more of them than a thread keeps sets for, all in flight at once.
#[test]
fn many_requests_that_are_dropped_together_leave_nothing_behind() {
    let forms = forms();
    let form = Form::new(2, 1, tree(1, 2, 3, 3));
    let gate = Gate::new();
    let context = Pace::gated(&gate);
    let mut requests: Vec<_> = (0..MANY).map(|_| Stepped::new(form.start(Request::new(&context).patient()))).collect();
    requests.iter_mut().for_each(Stepped::expect_parked);
    gate.open(1);
    requests.iter_mut().for_each(Stepped::expect_parked);
    gate.open(4);
    requests.iter_mut().for_each(|request| assert!(request.poll().is_pending()));
    drop(requests);
    // All in flight at once again, so that every set that was kept is taken.
    let context = Context::new().with(Pace::default());
    let mut requests: Vec<_> = (0..MANY).map(|at| (at, forms[at % forms.len()].form.start(Request::new(&context)))).collect();
    while !requests.is_empty() {
        requests.retain_mut(|(at, request)| match request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
            Poll::Pending => true,
            Poll::Ready(response) => {
                assert_eq!(response.data, forms[*at % forms.len()].answer.data.as_bytes());
                false
            }
        });
    }
}

// ---- Serial operations ------------------------------------------------------------------------

/// Each root field with effects is a scope that ends before the next one starts, and takes what
/// the one before it left. One that is cut short leaves as little as any.
#[test]
fn a_serial_operation_is_the_same_on_a_thread_with_memory() {
    let known = Known::new(Form::serial(tree(2, 1, 5, 3)));
    let rooted = known.answer.frames.iter().filter(|(pos, _)| *pos == 0).count();
    assert_eq!(rooted, 6, "a scope for every root field that has effects");
    for _ in 0..3 {
        known.check();
    }
    let forms = forms();
    for points in 0..known.answer.spent {
        let budget = Budget { points, ..Budget::UNLIMITED };
        let cold = std::thread::scope(|scope| scope.spawn(|| known.form.answer(budget)).join().unwrap());
        assert_eq!(cold.cut, Some(Cut::Points));
        assert_eq!(known.form.answer(budget), cold);
        forms[points as usize % forms.len()].check();
        known.check();
    }
}

// ---- The end of a thread ----------------------------------------------------------------------

/// Everything a request borrows, for as long as the program runs: a thread local cannot hold
/// what borrows from less.
struct World {
    known: Known,
    context: Context,
}

static WORLD: LazyLock<World> =
    LazyLock::new(|| World { known: Known::new(Form::new(1, 1, tree(3, 1, 3, 5))), context: Pace::gated(&Gate::new()) });

/// How many requests ended while their thread did. The tests below take turns.
static ENDED: AtomicUsize = AtomicUsize::new(0);
static TURN: Mutex<()> = Mutex::new(());

/// Holds a request, and ends it when the thread ends: the one it holds is dropped in flight,
/// and another one runs from its start to its end.
struct Last(RefCell<Option<Stepped<'static, Response>>>, Cell<bool>);

impl Drop for Last {
    fn drop(&mut self) {
        if let Some(request) = self.0.take() {
            drop(request);
            ENDED.fetch_add(1, SeqCst);
        }
        if self.1.get() {
            WORLD.known.check();
            WORLD.known.check();
            ENDED.fetch_add(1, SeqCst);
        }
    }
}

thread_local! {
    static LAST: Last = const { Last(RefCell::new(None), Cell::new(false)) };
}

/// Makes a request that waits the thread's last, and has another one run after it.
fn leave() {
    let mut request = Stepped::new(WORLD.known.form.start(Request::new(&WORLD.context)));
    request.expect_parked();
    LAST.with(|last| {
        *last.0.borrow_mut() = Some(request);
        last.1.set(true);
    });
}

/// A thread local's destructor that panics ends the process, so these tests pass by returning.
/// Which of the thread's values goes first is the order they were first used in, or the reverse:
/// one of the two tests has the engine's memory gone already when the requests end.
#[test]
fn a_request_outlives_the_memory_of_its_thread() {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    LazyLock::force(&WORLD);
    let before = ENDED.load(SeqCst);
    std::thread::spawn(|| {
        LAST.with(|_| ());
        WORLD.known.check();
        leave();
    })
    .join()
    .unwrap();
    assert_eq!(ENDED.load(SeqCst) - before, 2);
}

#[test]
fn the_memory_of_a_thread_outlives_its_requests() {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    LazyLock::force(&WORLD);
    let before = ENDED.load(SeqCst);
    std::thread::spawn(|| {
        WORLD.known.check();
        leave();
    })
    .join()
    .unwrap();
    assert_eq!(ENDED.load(SeqCst) - before, 2);
}
