//! Arguments that a recipe makes for a request: who reads them, how often they are made, and when
//! they are dropped.

mod common;

use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use common::*;
use manifold_engine::*;

struct Root(Vec<Row>);

struct Row {
    id: i64,
}

fn root(ids: impl IntoIterator<Item = i64>) -> Root {
    Root(ids.into_iter().map(|id| Row { id }).collect())
}

/// The variables of a request.
struct Variables(Vec<i64>);

fn variables(values: &[i64]) -> Context {
    Context::new().with(Variables(values.to_vec()))
}

/// The arguments of the fields here.
struct Times {
    by: i64,
    _token: Token,
}

/// Takes the argument from the variable with number `index`, and notes that it was made.
#[derive(Clone, Default)]
struct FromVariable {
    index: usize,
    /// The arguments that were made, and how often each was dropped.
    made: Drops,
}

impl FromVariable {
    fn number(index: usize) -> Self {
        FromVariable { index, made: Drops::default() }
    }

    /// How many were made.
    fn count(&self) -> usize {
        self.made.get().len()
    }
}

impl Recipe for FromVariable {
    type Args = Times;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Variables>();
    }

    fn make(&self, context: &Context) -> Result<Times, Failure> {
        let variables = context.get::<Variables>().expect("it was checked before the request ran");
        Ok(Times { by: variables.0[self.index], _token: self.made.token() })
    }
}

fn constant(by: i64) -> Times {
    Times { by, _token: Drops::default().token() }
}

fn write<'s>(frame: &mut Frame<'_, 's>, row: usize, cx: FieldCx<'s>) {
    let id = frame.row(row).get::<Row>().id;
    let _ = frame.at(row).leaf(|s| s.int(id * cx.args::<Times>().by));
}

fn write_all<'s>(frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
    (0..frame.len()).for_each(|row| write(frame, row, cx));
}

/// `id` times the argument, computed where it is written.
fn pure_times() -> impl PureKernel {
    pure_fn(|row: &Row, cx, out| out.leaf(|s| s.int(row.id * cx.args::<Times>().by)))
}

/// The same from an effect that answers at once.
fn times_at_once() -> impl EffectKernel {
    effect(write_all)
}

/// The rows whose id is a multiple of the argument.
fn multiples() -> impl PureKernel {
    pure_fn(|root: &Root, cx, out| {
        let by = cx.args::<Times>().by;
        out.list(|items| root.0.iter().filter(|row| row.id % by == 0).try_for_each(|row| items.item().one(row)))
    })
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
    schema.pure(query, "rows", Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(row);
    fields(&mut schema, row);
    (schema.build(), query)
}

// ---- Who reads them ---------------------------------------------------------------------

/// Runs `{ rows { f } }` for two requests, with a kernel for `f` that multiplies.
#[track_caller]
fn check_times(add: impl FnOnce(&mut Schema, Pos, FromVariable)) {
    let recipe = FromVariable::default();
    let (ready, at) = rows_plan(|schema, row| add(schema, row, recipe.clone()));
    for (request, (by, data)) in [(10, r#"{"rows":[{"f":10},{"f":20},{"f":30}]}"#), (-1, r#"{"rows":[{"f":-1},{"f":-2},{"f":-3}]}"#)].into_iter().enumerate() {
        check(&ready.run_with(at, &root(1..=3), Request::new(&variables(&[by]))), data, &[]);
        assert_eq!(recipe.made.get(), vec![1; request + 1]);
    }
}

#[test]
fn a_pure_kernel_reads_them_where_it_writes() {
    check_times(|schema, row, recipe| _ = schema.pure(row, "f", Ty::INT, pure_times()).args_from(recipe));
}

#[test]
fn an_effect_reads_them_at_once() {
    check_times(|schema, row, recipe| _ = schema.effect(row, "f", Ty::INT, times_at_once()).args_from(recipe));
}

#[test]
fn an_effect_reads_them_in_the_callback_of_a_future() {
    check_times(|schema, row, recipe| {
        let kernel = effect(|frame, cx| frame.once(yield_times(3), move |frame, ()| write_all(frame, cx)));
        schema.effect(row, "f", Ty::INT, kernel).args_from(recipe);
    });
}

#[test]
fn the_future_of_each_row_reads_them() {
    check_times(|schema, row, recipe| {
        let kernel = effect(|frame, cx| {
            let work = |row: manifold_engine::Row<'_>| {
                let id = row.get::<Row>().id;
                async move {
                    yield_times(id as usize).await;
                    id * cx.args::<Times>().by
                }
            };
            frame.each(work, |frame, row, value| _ = frame.at(row).leaf(|s| s.int(value)));
        });
        schema.effect(row, "f", Ty::INT, kernel).args_from(recipe);
    });
}

/// Finds the arguments through the frame that it fills, on its second poll.
struct Later {
    target: Target,
    polled: bool,
}

impl<'s> Task<'s> for Later {
    fn poll(&mut self, cx: &mut TaskContext<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        if !std::mem::replace(&mut self.polled, true) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let mut frame = scope.frame(self.target);
        let cx = frame.cx();
        write_all(&mut frame, cx);
        Poll::Ready(())
    }
}

#[test]
fn a_task_reads_them() {
    check_times(|schema, row, recipe| {
        let kernel = effect(|frame, _| {
            let task = Later { target: frame.target(), polled: false };
            frame.scope().spawn(Box::new(task));
        });
        schema.effect(row, "f", Ty::INT, kernel).args_from(recipe);
    });
}

/// Answers every row it was asked for with the arguments of the row's field.
#[derive(Default)]
struct Queue(Mutex<Vec<(Target, usize)>>);

impl Batcher for Queue {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let asked = std::mem::take(&mut *self.0.lock().unwrap());
        for (target, row) in &asked {
            let mut frame = scope.frame(*target);
            let cx = frame.cx();
            write(&mut frame, *row, cx);
        }
        !asked.is_empty()
    }
}

fn times_from_a_batcher() -> impl EffectKernel {
    effect(|frame, cx| cx.batcher(Queue::default).0.lock().unwrap().extend((0..frame.len()).map(|row| (frame.target(), row))))
}

#[test]
fn a_batcher_reads_them() {
    check_times(|schema, row, recipe| _ = schema.effect(row, "f", Ty::INT, times_from_a_batcher()).args_from(recipe));
}

#[test]
fn a_batcher_reads_those_of_each_field_that_asked() {
    let recipes = [FromVariable::number(0), FromVariable::number(1)];
    let (ready, at) = rows_plan(|schema, row| {
        for (key, recipe) in ["a", "b"].into_iter().zip(&recipes) {
            schema.effect(row, key, Ty::INT, times_from_a_batcher()).args_from(recipe.clone());
        }
    });
    let response = ready.run_with(at, &root(1..=2), Request::new(&variables(&[10, 100])));
    check(&response, r#"{"rows":[{"a":10,"b":100},{"a":20,"b":200}]}"#, &[]);
    assert_eq!(recipes.map(|recipe| recipe.count()), [1, 1]);
}

/// A pure list above an effect runs in the resolve phase, and so does what it reads.
#[test]
fn a_pure_kernel_gathered_above_an_effect_reads_them() {
    let (outer, inner) = (FromVariable::number(0), FromVariable::number(1));
    let mut schema = Schema::new();
    let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
    schema.pure(query, "rows", Ty::OBJECT.list(), multiples()).child(row).args_from(outer.clone());
    schema.effect(row, "f", Ty::INT, times_at_once()).args_from(inner.clone());
    let ready = schema.build();
    for (values, data) in [([2, 10], r#"{"rows":[{"f":20},{"f":40}]}"#), ([3, 1], r#"{"rows":[{"f":3}]}"#)] {
        check(&ready.run_with(query, &root(1..=4), Request::new(&variables(&values))), data, &[]);
    }
    assert_eq!((outer.made.get(), inner.made.get()), (vec![1, 1], vec![1, 1]));
}

/// The effect finds the arguments of a field it provides through that field's frame, and its own
/// through its own.
#[test]
fn an_effect_reads_those_of_a_field_it_provides() {
    let (own, provided) = (FromVariable::number(0), FromVariable::number(1));
    let (ready, at) = rows_plan(|schema, row| {
        let kernel = effect(|frame, cx| {
            write_all(frame, cx);
            let mut other = frame.provided(0);
            let cx = other.cx();
            write_all(&mut other, cx);
        });
        let by = schema.effect(row, "own", Ty::INT, kernel).args_from(own.clone()).id();
        schema.plan.provided(row, "other", Ty::INT, by).args_from(provided.clone());
    });
    let response = ready.run_with(at, &root(1..=2), Request::new(&variables(&[10, 100])));
    check(&response, r#"{"rows":[{"own":10,"other":100},{"own":20,"other":200}]}"#, &[]);
    assert_eq!((own.made.get(), provided.made.get()), (vec![1], vec![1]));
}

/// Several futures on other threads read them at a time.
#[test]
fn futures_on_other_threads_read_them() {
    let recipe = FromVariable::default();
    let (ready, at) = rows_plan(|schema, row| {
        let kernel = effect(|frame, cx| {
            let work = async move {
                std::thread::scope(|scope| {
                    let threads = [(); 4].map(|()| scope.spawn(|| std::ptr::from_ref(cx.args::<Times>()).addr()));
                    let found = threads.map(|thread| thread.join().unwrap());
                    assert_eq!(found, [found[0]; 4]);
                });
            };
            frame.once(work, move |frame, ()| write_all(frame, cx));
        });
        schema.effect(row, "f", Ty::INT, kernel).args_from(recipe.clone());
    });
    check(&ready.run_with(at, &root(1..=2), Request::new(&variables(&[10]))), r#"{"rows":[{"f":10},{"f":20}]}"#, &[]);
    assert_eq!(recipe.made.get(), [1]);
}

#[test]
fn two_requests_for_one_plan_at_a_time_have_their_own() {
    let recipe = FromVariable::default();
    let (ready, at) = rows_plan(|schema, row| {
        let kernel = effect(|frame, cx| {
            cx.args::<Times>();
            frame.once(cx.context::<Arc<Gate>>().wait(0), move |frame, ()| write_all(frame, cx));
        });
        schema.effect(row, "f", Ty::INT, kernel).args_from(recipe.clone());
    });
    let (gate, root) = (Gate::new(), root([1]));
    let contexts = [10, 100].map(|by| variables(&[by]).with(gate.clone()));
    let mut requests = contexts.each_ref().map(|context| Stepped::new(ready.execute(at, &root, Request::new(context))));
    requests.iter_mut().for_each(Stepped::expect_parked);
    assert_eq!(recipe.made.get(), [0, 0]);
    gate.open(0);
    let responses = requests.each_mut().map(Stepped::expect_done);
    check(&responses[0], r#"{"rows":[{"f":10}]}"#, &[]);
    check(&responses[1], r#"{"rows":[{"f":100}]}"#, &[]);
    drop(requests);
    assert_eq!(recipe.made.get(), [1, 1]);
}

// ---- How often they are made ------------------------------------------------------------

/// Many objects, in several frames, and more than one ask for each.
#[test]
fn they_are_made_once_however_many_ask() {
    let recipes = [0, 1, 2].map(FromVariable::number);
    let mut schema = Schema::new();
    let (query, group, row) = (schema.position::<Root>(), schema.position::<Row>(), schema.position::<Row>());
    schema.pure(query, "groups", Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(group);
    // Each group waits for an event of its own, and is a frame of its own at the position below.
    let waits = effect(|frame, cx| {
        frame.each(
            move |row| cx.context::<Arc<Gate>>().wait(row.get::<Row>().id),
            |frame, row, ()| {
                let same = frame.row(row).get::<Row>();
                let _ = frame.at(row).one(same);
            },
        );
    });
    schema.effect(group, "same", Ty::OBJECT, waits).child(row);
    schema.pure(row, "a", Ty::INT, pure_times()).args_from(recipes[0].clone());
    schema.effect(row, "b", Ty::INT, times_at_once()).args_from(recipes[1].clone());
    schema.effect(row, "c", Ty::INT, times_from_a_batcher()).args_from(recipes[2].clone());
    let ready = schema.build();
    let (gate, root, frames) = (Gate::new(), root(1..=9), Frames::default());
    let context = variables(&[1, 2, 3]).with(gate.clone());
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context).observer(&frames)));
    for id in 1..=9 {
        request.expect_parked();
        gate.open(id);
    }
    let response = request.expect_done();
    drop(request);
    let groups: Vec<String> = (1..=9).map(|id| format!(r#"{{"same":{{"a":{id},"b":{},"c":{}}}}}"#, id * 2, id * 3)).collect();
    check(&response, &format!(r#"{{"groups":[{}]}}"#, groups.join(",")), &[]);
    assert_eq!(frames.at(row), [1; 9]);
    assert_eq!(recipes.map(|recipe| recipe.made.get()), [[1], [1], [1]]);
}

/// Neither a field that is not included nor one without objects has its arguments made. Any other
/// has, also one whose kernel does not ask for them.
#[test]
fn they_are_made_for_a_field_that_is_resolved_and_for_no_other() {
    let recipes = [(); 5].map(|()| FromVariable::default());
    let [skipped, skipped_effect, silent, silent_effect, asks] = &recipes;
    let (ready, at) = rows_plan(|schema, row| {
        schema.pure(row, "skipped", Ty::INT, pure_times()).args_from(skipped.clone()).when(When::bit(0));
        schema.effect(row, "skippedEffect", Ty::INT, times_at_once()).args_from(skipped_effect.clone()).when(When::bit(0));
        schema.pure(row, "silent", Ty::INT, leaf(|row: &Row, s| s.int(row.id))).args_from(silent.clone());
        schema.effect(row, "silentEffect", Ty::INT, effect_leaf(|row: &Row, s| s.int(row.id))).args_from(silent_effect.clone());
        schema.pure(row, "asks", Ty::INT, pure_times()).args_from(asks.clone());
    });
    let context = variables(&[5]);
    check(&ready.run_with(at, &root([]), Request::new(&context)), r#"{"rows":[]}"#, &[]);
    assert_eq!(recipes.each_ref().map(FromVariable::count), [0, 0, 0, 0, 0]);
    check(&ready.run_with(at, &root([1]), Request::new(&context)), r#"{"rows":[{"silent":1,"silentEffect":1,"asks":5}]}"#, &[]);
    assert_eq!(recipes.each_ref().map(FromVariable::count), [0, 0, 1, 1, 1]);
    let response = ready.run_with(at, &root([1]), Request::new(&context).condition(0));
    check(&response, r#"{"rows":[{"skipped":5,"skippedEffect":5,"silent":1,"silentEffect":1,"asks":5}]}"#, &[]);
    assert_eq!(recipes.each_ref().map(FromVariable::count), [1, 1, 2, 2, 2]);
}

/// Three root fields lead to one position whose field has a recipe. Two of them get there.
#[test]
fn each_root_field_of_a_serial_operation_has_its_own() {
    for effects in [false, true] {
        let recipe = FromVariable::default();
        let mut schema = Schema::new();
        let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
        for key in ["one", "two"] {
            schema.pure(query, key, Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(row);
        }
        schema.pure(query, "none", Ty::OBJECT.list(), list(|_: &Root| -> &[Row] { &[] })).child(row);
        if effects {
            schema.effect(row, "f", Ty::INT, times_at_once()).args_from(recipe.clone());
        } else {
            schema.pure(row, "f", Ty::INT, pure_times()).args_from(recipe.clone());
        }
        let ready = schema.build();
        let (root, context) = (root(1..=2), variables(&[10]));
        let data = r#"{"one":[{"f":10},{"f":20}],"two":[{"f":10},{"f":20}],"none":[]}"#;
        check(&block_on(ready.execute_serial(query, &root, Request::new(&context))), data, &[]);
        assert_eq!(recipe.made.get(), [1, 1]);
        check(&ready.run_with(query, &root, Request::new(&context)), data, &[]);
        assert_eq!(recipe.made.get(), [1, 1, 1]);
    }
}

// ---- When they are dropped --------------------------------------------------------------

/// They stand until the scope ends: at the end of a request, and before the next root field of a
/// serial operation starts.
#[test]
fn they_are_dropped_when_the_scope_ends() {
    let recipe = FromVariable::default();
    let mut schema = Schema::new();
    let query = schema.position::<Row>();
    for key in ["one", "two"] {
        let made = recipe.made.clone();
        let kernel = effect(move |frame, cx| {
            let (so_far, made) = (made.get(), made.clone());
            // This field's own are there before its kernel is called, and nothing of the root
            // field before is left.
            let (own, before) = so_far.split_last().expect("they are made before the kernel is called");
            assert!(*own == 0 && before.iter().all(|drops| *drops == 1), "{so_far:?}");
            frame.once(yield_times(2), move |frame, ()| {
                write_all(frame, cx);
                assert_eq!(made.get().last(), Some(&0));
            });
        });
        schema.effect(query, key, Ty::INT, kernel).args_from(recipe.clone());
    }
    let ready = schema.build();
    let context = variables(&[10]);
    check(&block_on(ready.execute_serial(query, &Row { id: 1 }, Request::new(&context))), r#"{"one":10,"two":10}"#, &[]);
    assert_eq!(recipe.made.get(), [1, 1]);
}

#[test]
fn they_are_dropped_with_a_request_that_is_dropped_midway() {
    let recipe = FromVariable::default();
    let (ready, at) = rows_plan(|schema, row| {
        let kernel = effect(|frame, cx| {
            let args = cx.args::<Times>();
            // The future holds a borrow of them.
            let work = async move {
                std::future::pending::<()>().await;
                args.by
            };
            frame.once(work, |_, _| unreachable!("the future is never ready"));
        });
        schema.effect(row, "waits", Ty::INT, kernel).args_from(recipe.clone());
        schema.pure(row, "f", Ty::INT, pure_times()).args_from(recipe.clone());
    });
    let (root, context) = (root(1..=2), variables(&[10]));
    for serial in [false, true] {
        let already = recipe.count();
        let request = Request::new(&context);
        let mut stepped = if serial { Stepped::new(ready.execute_serial(at, &root, request)) } else { Stepped::new(ready.execute(at, &root, request)) };
        stepped.expect_parked();
        assert_eq!(recipe.made.get()[already..], [0]);
        drop(stepped);
        assert_eq!(recipe.made.get()[already..], [1]);
    }
}

/// The arguments themselves are an object here, which the writer reads.
#[test]
fn a_borrow_of_them_may_be_yielded() {
    let recipe = FromVariable::default();
    let mut schema = Schema::new();
    let (query, times) = (schema.position::<Root>(), schema.position::<Times>());
    let kernel = effect(|frame, cx: FieldCx<'_>| _ = frame.at(0).one(cx.args::<Times>()));
    schema.effect(query, "times", Ty::OBJECT, kernel).child(times).args_from(recipe.clone());
    schema.pure(times, "by", Ty::INT, leaf(|times: &Times, s| s.int(times.by)));
    let ready = schema.build();
    check(&ready.run_with(query, &root([]), Request::new(&variables(&[7]))), r#"{"times":{"by":7}}"#, &[]);
    assert_eq!(recipe.made.get(), [1]);
}

// ---- Which ones a field has -------------------------------------------------------------

#[test]
fn fields_do_not_get_the_arguments_of_others() {
    let (ready, at) = rows_plan(|schema, row| {
        schema.pure(row, "a", Ty::INT, pure_times()).args_from(FromVariable::number(2));
        schema.effect(row, "b", Ty::INT, times_at_once()).args_from(FromVariable::number(0));
        schema.pure(row, "c", Ty::INT, pure_times()).args(constant(7));
        schema.pure(row, "d", Ty::INT, pure_times()).args_from(FromVariable::number(1));
        schema.effect(row, "e", Ty::INT, times_at_once()).args_from(FromVariable::number(2));
    });
    let response = ready.run_with(at, &root([1]), Request::new(&variables(&[10, 100, 1000])));
    check(&response, r#"{"rows":[{"a":1000,"b":10,"c":7,"d":100,"e":1000}]}"#, &[]);
}

#[test]
fn the_last_arguments_given_to_a_field_stand() {
    let replaced = FromVariable::number(0);
    let (ready, at) = rows_plan(|schema, row| {
        schema.pure(row, "constant", Ty::INT, pure_times()).args_from(replaced.clone()).args(constant(7));
        schema.pure(row, "recipe", Ty::INT, pure_times()).args(constant(8)).args_from(FromVariable::number(1));
        schema.pure(row, "second", Ty::INT, pure_times()).args_from(replaced.clone()).args_from(FromVariable::number(2));
    });
    let response = ready.run_with(at, &root([1]), Request::new(&variables(&[10, 100, 1000])));
    check(&response, r#"{"rows":[{"constant":7,"recipe":100,"second":1000}]}"#, &[]);
    assert_eq!(replaced.count(), 0);
}

// ---- What is refused --------------------------------------------------------------------

/// The panic is raised by the call, also for a request that would not have the arguments made.
#[test]
#[should_panic(expected = "the request has no context value of type `arguments::Variables`, which field `f` needs")]
fn a_context_value_that_a_recipe_lacks_is_refused_before_anything_runs() {
    let (ready, at) = rows_plan(|schema, row| {
        schema.pure(row, "before", Ty::INT, pure_fn(|_: &Row, _, _| unreachable!("nothing runs")));
        schema.pure(row, "f", Ty::INT, pure_times()).args_from(FromVariable::default()).when(When::bit(0));
    });
    drop(ready.execute(at, &root([1]), Request::default()));
}

#[test]
fn a_plan_says_what_its_recipes_lack() {
    let (ready, _) = rows_plan(|schema, row| {
        schema.pure(row, "f", Ty::INT, pure_times()).args_from(FromVariable::default());
        schema.pure(row, "g", Ty::INT, pure_times()).args_from(FromVariable::default());
    });
    let lacking = "the request has no context value of type `arguments::Variables`, which field `f` needs";
    assert_eq!(ready.plan.lacking(&Context::new()).as_deref(), Some(lacking));
    assert_eq!(ready.plan.lacking(&variables(&[])), None);
}

/// What counts is what the last arguments need: those that were replaced need nothing.
#[test]
fn a_recipe_that_was_replaced_lacks_nothing() {
    let plan = |fields: fn(&mut Schema, Pos)| rows_plan(fields);
    let (constant_last, at) = plan(|schema, row| {
        schema.pure(row, "f", Ty::INT, pure_times()).args_from(FromVariable::default()).args(constant(7));
    });
    assert_eq!(constant_last.plan.lacking(&Context::new()), None);
    check(&constant_last.run(at, &root([1])), r#"{"rows":[{"f":7}]}"#, &[]);

    let (recipe_last, _) = plan(|schema, row| {
        schema.pure(row, "f", Ty::INT, pure_times()).args(constant(7)).args_from(FromVariable::default());
    });
    assert!(recipe_last.plan.lacking(&Context::new()).is_some());
}

/// Reads arguments of type `Times`, and says so.
struct Declares;

impl PureKernel for Declares {
    fn row_type(&self) -> RowType {
        RowType::of::<Row>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.args::<Times>();
    }

    fn resolve<'a>(&self, row: manifold_engine::Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|s| s.int(row.get::<Row>().id * cx.args::<Times>().by))
    }
}

/// Makes a string.
struct Text;

impl Recipe for Text {
    type Args = String;

    fn make(&self, _: &Context) -> Result<String, Failure> {
        Ok("text".into())
    }
}

#[test]
#[should_panic(expected = "field `f` takes arguments of type `arguments::Times` and was given `alloc::string::String`")]
fn a_recipe_for_arguments_of_another_type_is_refused_when_the_plan_is_built() {
    rows_plan(|schema, row| _ = schema.pure(row, "f", Ty::INT, Declares).args_from(Text));
}

#[test]
#[should_panic(expected = "field `f` takes arguments of type `arguments::Times` and was given `alloc::string::String`")]
fn the_type_that_counts_is_that_of_the_last_arguments() {
    rows_plan(|schema, row| _ = schema.pure(row, "f", Ty::INT, Declares).args(constant(1)).args_from(Text));
}

#[test]
fn a_recipe_for_arguments_of_the_declared_type_is_taken() {
    let (ready, at) = rows_plan(|schema, row| _ = schema.pure(row, "f", Ty::INT, Declares).args_from(Text).args_from(FromVariable::default()));
    check(&ready.run_with(at, &root([2]), Request::new(&variables(&[4]))), r#"{"rows":[{"f":8}]}"#, &[]);
}

/// A kernel that did not declare what it reads finds out when it asks.
#[test]
#[should_panic(expected = "field `f` has no arguments of type `arguments::Times`")]
fn arguments_of_another_type_panic_when_they_are_read() {
    let (ready, at) = rows_plan(|schema, row| _ = schema.pure(row, "f", Ty::INT, pure_times()).args_from(Text));
    ready.run(at, &root([1]));
}
