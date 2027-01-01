//! Recipes that cannot make the arguments for a request: what fails, where it is written, and what
//! does not run and is not paid for. Recipes that can are in `arguments.rs`.

mod common;

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use common::*;
use manifold_engine::*;

struct Root(Vec<Row>);

struct Row {
    id: i64,
}

fn root(ids: impl IntoIterator<Item = i64>) -> Root {
    Root(ids.into_iter().map(|id| Row { id }).collect())
}

/// The variables of a request, some of them null.
struct Variables(Vec<Option<i64>>);

fn variables(values: &[Option<i64>]) -> Context {
    Context::new().with(Variables(values.to_vec()))
}

/// The arguments of the fields here.
struct Times(i64);

/// Why they could not be made: the variable with this number is null.
#[derive(Debug, PartialEq)]
struct IsNull(usize);

impl fmt::Display for IsNull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "variable {} is null", self.0)
    }
}

/// Takes the argument from the variable with number `index`, and fails if that is null. Counts how
/// often it was asked.
#[derive(Clone, Default)]
struct FromVariable {
    index: usize,
    asked: Arc<AtomicUsize>,
}

impl FromVariable {
    fn number(index: usize) -> Self {
        FromVariable { index, ..Self::default() }
    }

    fn asked(&self) -> usize {
        self.asked.load(SeqCst)
    }
}

impl Recipe for FromVariable {
    type Args = Times;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Variables>();
    }

    fn make(&self, context: &Context) -> Result<Times, Failure> {
        self.asked.fetch_add(1, SeqCst);
        let variables = context.get::<Variables>().expect("it was checked before the request ran");
        variables.0[self.index].map(Times).ok_or_else(|| Failure::from(IsNull(self.index)))
    }
}

// ---- Kernels ----------------------------------------------------------------------------

/// The ways to resolve a field to `id` times the argument.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// A pure field, which the writer computes.
    Written,
    /// An effect that answers when it starts.
    AtOnce,
    /// An effect with one future for the frame.
    Later,
    /// An effect with a future for each row.
    Each,
    /// An effect that leaves the rows with a batcher.
    Batched,
}

const EFFECTS: [Way; 4] = [Way::AtOnce, Way::Later, Way::Each, Way::Batched];
const WAYS: [Way; 5] = [Way::Written, Way::AtOnce, Way::Later, Way::Each, Way::Batched];

fn write_all<'s>(frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
    for row in 0..frame.len() {
        let id = frame.row(row).get::<Row>().id;
        let _ = frame.at(row).leaf(|s| s.int(id * cx.args::<Times>().0));
    }
}

/// Holds frames until the request has nothing else to run.
#[derive(Default)]
struct Queue(Mutex<Vec<Target>>);

impl Batcher for Queue {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let asked = std::mem::take(&mut *self.0.lock().unwrap());
        for target in &asked {
            let mut frame = scope.frame(*target);
            let cx = frame.cx();
            write_all(&mut frame, cx);
        }
        !asked.is_empty()
    }
}

/// Adds a field to `at` that is resolved in the way `way`, and logs a 1 for each call of its kernel.
fn add<'b>(schema: &'b mut Schema, at: Pos, key: &str, ty: Ty, way: Way, calls: &Log) -> FieldRef<'b> {
    let calls = calls.clone();
    match way {
        Way::Written => {
            let kernel = pure_fn(move |row: &Row, cx, out| {
                calls.push(1);
                out.leaf(|s| s.int(row.id * cx.args::<Times>().0))
            });
            schema.pure(at, key, ty, kernel)
        }
        Way::AtOnce => {
            let kernel = effect(move |frame, cx| {
                calls.push(1);
                write_all(frame, cx);
            });
            schema.effect(at, key, ty, kernel)
        }
        Way::Later => {
            let kernel = effect(move |frame, cx| {
                calls.push(1);
                frame.once(yield_times(3), move |frame, ()| write_all(frame, cx));
            });
            schema.effect(at, key, ty, kernel)
        }
        Way::Each => {
            let kernel = effect(move |frame, cx| {
                calls.push(1);
                let work = |row: manifold_engine::Row<'_>| {
                    let id = row.get::<Row>().id;
                    async move {
                        yield_times(id as usize).await;
                        id * cx.args::<Times>().0
                    }
                };
                frame.each(work, |frame, row, value| _ = frame.at(row).leaf(|s| s.int(value)));
            });
            schema.effect(at, key, ty, kernel)
        }
        Way::Batched => {
            let kernel = effect(move |frame, cx| {
                calls.push(1);
                cx.batcher(Queue::default).0.lock().unwrap().push(frame.target());
            });
            schema.effect(at, key, ty, kernel)
        }
    }
}

fn id() -> impl PureKernel {
    leaf(|row: &Row, s| s.int(row.id))
}

fn rows() -> impl PureKernel {
    list(|root: &Root| &root.0)
}

/// `{ rows { <fields> } }`, where `rows` is declared as `ty`.
fn rows_plan_of(ty: Ty, fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
    schema.pure(query, "rows", ty, rows()).child(row);
    fields(&mut schema, row);
    (schema.build(), query)
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    rows_plan_of(Ty::OBJECT.list(), fields)
}

fn points(context: &Context, points: u64) -> Request<'_> {
    Request::new(context).budget(Budget { points, ..Budget::UNLIMITED })
}

// ---- Which kernels are not called -------------------------------------------------------

/// The field fails for every object, the fields beside it do not, and the same plan calls the
/// kernel for a request that has the variable.
#[test]
fn the_field_fails_for_every_object_and_its_kernel_is_not_called() {
    for way in WAYS {
        let (recipe, calls) = (FromVariable::default(), Log::default());
        let (ready, at) = rows_plan(|schema, row| {
            schema.pure(row, "id", Ty::INT, id());
            add(schema, row, "f", Ty::INT, way, &calls).args_from(recipe.clone());
            add(schema, row, "other", Ty::INT, way, &Log::default()).args(Times(10));
        });
        let root = root(1..=3);
        for round in 1..=2 {
            let data = r#"{"rows":[{"id":1,"f":null,"other":10},{"id":2,"f":null,"other":20},{"id":3,"f":null,"other":30}]}"#;
            let errors = [0, 1, 2].map(|row| format!(r#"variable 0 is null @ ["rows",{row},"f"]"#));
            let already = calls.get().len();
            let response = ready.run_with(at, &root, Request::new(&variables(&[None])));
            check(&response, data, &errors.each_ref().map(String::as_str));
            assert_eq!((response.cut, response.unlisted), (None, 0), "{way:?}");
            assert_eq!((calls.get().len(), recipe.asked()), (already, 2 * round - 1), "{way:?}");

            let data = r#"{"rows":[{"id":1,"f":5,"other":10},{"id":2,"f":10,"other":20},{"id":3,"f":15,"other":30}]}"#;
            check(&ready.run_with(at, &root, Request::new(&variables(&[Some(5)]))), data, &[]);
            // The writer calls a pure kernel for each object, the driver an effect for each frame.
            let more = if matches!(way, Way::Written) { 3 } else { 1 };
            assert_eq!((calls.get().len(), recipe.asked()), (already + more, 2 * round), "{way:?}");
        }
    }
}

/// `{ rows { self { id later } } }`: `self` is pure, and is stored for the effect below it.
#[test]
fn a_pure_field_that_is_stored_fails_and_nothing_starts_below_it() {
    let (recipe, calls, below) = (FromVariable::default(), Log::default(), Log::default());
    let mut schema = Schema::new();
    let (query, row, child) = (schema.position::<Root>(), schema.position::<Row>(), schema.position::<Row>());
    schema.pure(query, "rows", Ty::OBJECT.list(), rows()).child(row);
    let called = calls.clone();
    let kernel = pure_fn(move |row: &Row, cx, out| {
        called.push(cx.args::<Times>().0);
        out.one(row)
    });
    schema.pure(row, "self", Ty::OBJECT, kernel).child(child).args_from(recipe.clone());
    schema.pure(child, "id", Ty::INT, id());
    add(&mut schema, child, "later", Ty::INT, Way::Later, &below).args(Times(10));
    let ready = schema.build();

    let (root, frames, context) = (root(1..=2), Frames::default(), variables(&[None]));
    let response = ready.run_with(query, &root, Request::new(&context).observer(&frames));
    let errors = [r#"variable 0 is null @ ["rows",0,"self"]"#, r#"variable 0 is null @ ["rows",1,"self"]"#];
    check(&response, r#"{"rows":[{"self":null},{"self":null}]}"#, &errors);
    assert_eq!((frames.at(row), frames.at(child)), (vec![2], vec![]));
    assert_eq!((calls.get(), below.get(), recipe.asked()), (vec![], vec![], 1));

    let data = r#"{"rows":[{"self":{"id":1,"later":10}},{"self":{"id":2,"later":20}}]}"#;
    check(&ready.run_with(query, &root, Request::new(&variables(&[Some(3)]))), data, &[]);
    assert_eq!((calls.get(), below.get(), recipe.asked()), (vec![3, 3], vec![1], 2));
}

/// A field of the root that is a list is null as a whole, whether it is stored or written.
#[test]
fn a_list_fails_as_a_whole() {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
        let kernel = pure_fn(|root: &Root, cx, out| all(out, &root.0[..cx.args::<Times>().0 as usize]));
        schema.pure(query, "first", Ty::OBJECT.non_null().list(), kernel).child(row).args_from(FromVariable::default());
        let way = if stored { Way::AtOnce } else { Way::Written };
        add(&mut schema, row, "f", Ty::INT, way, &Log::default()).args(Times(10));
        let ready = schema.build();
        let root = root(1..=3);
        check(&ready.run_with(query, &root, Request::new(&variables(&[None]))), r#"{"first":null}"#, &[r#"variable 0 is null @ ["first"]"#]);
        check(&ready.run_with(query, &root, Request::new(&variables(&[Some(1)]))), r#"{"first":[{"f":10}]}"#, &[]);
    }
}

// ---- Null -------------------------------------------------------------------------------

/// The null of a non-null field takes the place of the nearest value that may be null.
#[test]
fn a_non_null_field_takes_as_much_with_it_as_it_must() {
    let object = Ty::OBJECT;
    let first = r#"variable 0 is null @ ["rows",0,"f"]"#;
    let second = r#"variable 0 is null @ ["rows",1,"f"]"#;
    let cases = [
        (object.list(), r#"{"rows":[null,null]}"#, &[first, second][..]),
        // The first item that is lost takes the list with it.
        (object.non_null().list(), r#"{"rows":null}"#, &[first]),
        (object.non_null().list().non_null(), "null", &[first]),
    ];
    for way in WAYS {
        for (ty, data, errors) in cases {
            let calls = Log::default();
            let (ready, at) = rows_plan_of(ty, |schema, row| {
                schema.pure(row, "id", Ty::INT, id());
                add(schema, row, "f", Ty::INT.non_null(), way, &calls).args_from(FromVariable::default());
            });
            check(&ready.run_with(at, &root(1..=2), Request::new(&variables(&[None]))), data, errors);
            assert_eq!(calls.get(), [0i64; 0], "{way:?} {ty}");
        }
    }
}

// ---- Fields that go together ------------------------------------------------------------

/// An effect with two fields besides its own.
fn provides_two(calls: &Log) -> impl EffectKernel + use<> {
    let calls = calls.clone();
    effect(move |frame, cx| {
        calls.push(1);
        write_all(frame, cx);
        write_all(&mut frame.provided(0), cx);
        write_all(&mut frame.provided(1), cx);
    })
}

#[test]
fn everything_an_effect_provides_fails_with_it() {
    let (recipe, calls) = (FromVariable::default(), Log::default());
    let (ready, at) = rows_plan(|schema, row| {
        let by = schema.effect(row, "own", Ty::INT, provides_two(&calls)).args_from(recipe.clone()).when(When::bit(0)).cost(3).id();
        schema.plan.provided(row, "second", Ty::INT, by);
        schema.plan.provided(row, "third", Ty::INT, by).when(When::bit(1));
    });
    let (root, null) = (root(1..=2), variables(&[None]));
    let error = |row: usize, name: &str| format!(r#"variable 0 is null @ ["rows",{row},"{name}"]"#);
    let cases: [(Request, &str, &[&str]); 3] = [
        (Request::new(&null).condition(0).condition(1), r#"{"rows":[{"own":null,"second":null,"third":null},{"own":null,"second":null,"third":null}]}"#, &["own", "second", "third"]),
        // The effect runs for what it provides alone. A field that is not wanted has no error.
        (Request::new(&null).condition(1), r#"{"rows":[{"second":null,"third":null},{"second":null,"third":null}]}"#, &["second", "third"]),
        (Request::new(&null), r#"{"rows":[{"second":null},{"second":null}]}"#, &["second"]),
    ];
    for (index, (request, data, names)) in cases.into_iter().enumerate() {
        let errors: Vec<String> = (0..2).flat_map(|row| names.iter().map(move |name| error(row, name))).collect();
        let response = ready.run_with(at, &root, request);
        check(&response, data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!((calls.get().len(), recipe.asked(), response.spent), (0, index + 1, 0));
    }
    let response = ready.run_with(at, &root, Request::new(&variables(&[Some(5)])).condition(0).condition(1));
    check(&response, r#"{"rows":[{"own":5,"second":5,"third":5},{"own":10,"second":10,"third":10}]}"#, &[]);
    assert_eq!((calls.get().len(), response.spent), (1, 6));
}

/// `{ own other @include(if: $0) }`, both filled by one effect that costs 3, where `other` has a
/// recipe of its own. The effect reads what that makes if `reads`.
fn provides_with_recipe(reads: bool, recipe: &FromVariable, calls: &Log) -> (Ready, Pos) {
    let calls = calls.clone();
    rows_plan(|schema, row| {
        let kernel = effect(move |frame, cx| {
            calls.push(1);
            write_all(frame, cx);
            let mut other = frame.provided(0);
            if other.wanted() {
                let cx = if reads { other.cx() } else { cx };
                write_all(&mut other, cx);
            }
        });
        let by = schema.effect(row, "own", Ty::INT, kernel).args(Times(10)).cost(3).id();
        schema.plan.provided(row, "other", Ty::INT, by).args_from(recipe.clone()).when(When::bit(0));
    })
}

/// One call answers both fields, so both fail, whether or not the effect would have asked for the
/// arguments that could not be made.
#[test]
fn an_effect_fails_whole_for_the_arguments_of_a_field_it_provides() {
    for reads in [true, false] {
        let (recipe, calls) = (FromVariable::default(), Log::default());
        let (ready, at) = provides_with_recipe(reads, &recipe, &calls);
        let response = ready.run_with(at, &root(1..=2), Request::new(&variables(&[None])).condition(0));
        let errors = [0, 1].map(|row| ["own", "other"].map(|key| format!(r#"variable 0 is null @ ["rows",{row},"{key}"]"#))).concat();
        check(&response, r#"{"rows":[{"own":null,"other":null},{"own":null,"other":null}]}"#, &errors.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!((calls.get().len(), recipe.asked(), response.spent), (0, 1, 0), "{reads}");

        let response = ready.run_with(at, &root(1..=2), Request::new(&variables(&[Some(5)])).condition(0));
        let data = if reads { r#"{"rows":[{"own":10,"other":5},{"own":20,"other":10}]}"# } else { r#"{"rows":[{"own":10,"other":10},{"own":20,"other":20}]}"# };
        check(&response, data, &[]);
        assert_eq!((calls.get().len(), recipe.asked(), response.spent), (1, 2, 6), "{reads}");
    }
}

#[test]
fn the_recipe_of_a_provided_field_that_is_not_wanted_is_not_asked() {
    let (recipe, calls) = (FromVariable::default(), Log::default());
    let (ready, at) = provides_with_recipe(true, &recipe, &calls);
    let response = ready.run_with(at, &root(1..=2), Request::new(&variables(&[None])));
    check(&response, r#"{"rows":[{"own":10},{"own":20}]}"#, &[]);
    assert_eq!((calls.get().len(), recipe.asked(), response.spent), (1, 0, 6));
}

/// A kernel that asks for them all the same is told why there are none.
#[test]
#[should_panic(expected = "the arguments of field `other` could not be made: variable 0 is null")]
fn asking_for_arguments_that_could_not_be_made_panics() {
    let (ready, at) = rows_plan(|schema, row| {
        let kernel = effect(|frame, _| _ = frame.provided(0).cx().args::<Times>());
        let by = schema.effect(row, "own", Ty::INT, kernel).id();
        schema.plan.provided(row, "other", Ty::INT, by).args_from(FromVariable::default()).when(When::bit(0));
    });
    ready.run_with(at, &root([1]), Request::new(&variables(&[None])));
}

/// `dependent` needs `needed`, and each has a recipe.
#[test]
fn an_effect_fails_that_needs_one_that_fails() {
    for way in EFFECTS {
        for hidden in [false, true] {
            let recipes = [0, 1].map(FromVariable::number);
            let logs = [(); 2].map(|()| Log::default());
            let (ready, at) = rows_plan(|schema, row| {
                // Reports the rows that the engine has not failed.
                let calls = logs[0].clone();
                let kernel = effect(move |frame, cx| {
                    calls.push(1);
                    if !matches!(frame.need(0, 0), Needed::Failed) {
                        write_all(frame, cx);
                    }
                });
                let dependent = schema.effect(row, "dependent", Ty::INT, kernel).args_from(recipes[0].clone()).id();
                let needed = add(schema, row, "needed", Ty::INT, way, &logs[1]).args_from(recipes[1].clone());
                let needed = if hidden { needed.hidden() } else { needed }.id();
                schema.plan.needs(dependent, needed);
            });
            let root = root([1]);
            // The data and the errors, without the needed field where it is hidden.
            let check = |values: &[Option<i64>], dependent: &str, needed: &str, errors: &[&str]| {
                let data = if hidden { format!(r#"{{"rows":[{{"dependent":{dependent}}}]}}"#) } else { format!(r#"{{"rows":[{{"dependent":{dependent},"needed":{needed}}}]}}"#) };
                let errors: Vec<&str> = errors.iter().copied().filter(|error| !hidden || error.ends_with(r#""dependent"]"#)).collect();
                check(&ready.run_with(at, &root, Request::new(&variables(values))), &data, &errors);
            };
            let needed = r#"variable 1 is null @ ["rows",0,"needed"]"#;
            let for_need = r#"`dependent` could not be resolved because `needed` failed @ ["rows",0,"dependent"]"#;
            let own = r#"variable 0 is null @ ["rows",0,"dependent"]"#;
            check(&[Some(5), None], "null", "null", &[for_need, needed]);
            assert_eq!(logs[1].get(), [0i64; 0], "{way:?}");
            // The other way round, what is needed is resolved.
            let called = logs[0].get().len();
            check(&[None, Some(7)], "null", "7", &[own]);
            assert_eq!((logs[0].get().len(), logs[1].get().len()), (called, 1), "{way:?}");
            // Its own arguments are why a field fails that fails for both.
            check(&[None, None], "null", "null", &[own, needed]);
            check(&[Some(5), Some(7)], "5", "7", &[]);
            assert_eq!(recipes.each_ref().map(FromVariable::asked), [4, 4], "{way:?}");
        }
    }
}

// ---- How often a recipe is asked --------------------------------------------------------

/// Many objects, in a frame each.
#[test]
fn a_recipe_that_fails_is_asked_once_for_all_frames() {
    let recipes = WAYS.map(|_| FromVariable::default());
    let mut schema = Schema::new();
    let (query, group, row) = (schema.position::<Root>(), schema.position::<Row>(), schema.position::<Row>());
    schema.pure(query, "groups", Ty::OBJECT.list(), rows()).child(group);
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
    let keys = ["a", "b", "c", "d", "e"];
    let calls = Log::default();
    for ((key, way), recipe) in keys.into_iter().zip(WAYS).zip(&recipes) {
        add(&mut schema, row, key, Ty::INT, way, &calls).args_from(recipe.clone());
    }
    let ready = schema.build();
    let (gate, root, frames) = (Gate::new(), root(1..=6), Frames::default());
    let context = variables(&[None]).with(gate.clone());
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context).observer(&frames)));
    for id in 1..=6 {
        request.expect_parked();
        gate.open(id);
    }
    let response = request.expect_done();
    let groups = [r#"{"same":{"a":null,"b":null,"c":null,"d":null,"e":null}}"#; 6];
    let errors: Vec<String> = (0..6).flat_map(|group| keys.map(|key| format!(r#"variable 0 is null @ ["groups",{group},"same","{key}"]"#))).collect();
    check(&response, &format!(r#"{{"groups":[{}]}}"#, groups.join(",")), &errors.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(frames.at(row), [1; 6]);
    assert_eq!(recipes.map(|recipe| recipe.asked()), [1; 5]);
    assert_eq!(calls.get(), [0i64; 0]);
}

/// Two root fields lead to one position whose field has a recipe. A third has a recipe of its own
/// that succeeds.
#[test]
fn each_root_field_of_a_serial_operation_asks_again() {
    for way in WAYS {
        let (fails, succeeds, calls) = (FromVariable::number(0), FromVariable::number(1), Log::default());
        let mut schema = Schema::new();
        let (query, row) = (schema.position::<Root>(), schema.position::<Row>());
        schema.pure(query, "one", Ty::OBJECT.list(), rows()).child(row);
        let first = pure_fn(|root: &Root, cx, out| out.leaf(|s| s.int(root.0[0].id * cx.args::<Times>().0)));
        schema.pure(query, "between", Ty::INT, first).args_from(succeeds.clone());
        schema.pure(query, "two", Ty::OBJECT.list(), rows()).child(row);
        add(&mut schema, row, "f", Ty::INT, way, &calls).args_from(fails.clone());
        let ready = schema.build();
        let (root, context) = (root(1..=2), variables(&[None, Some(7)]));
        let data = r#"{"one":[{"f":null},{"f":null}],"between":7,"two":[{"f":null},{"f":null}]}"#;
        let errors = ["one", "two"].map(|key| [0, 1].map(|row| format!(r#"variable 0 is null @ ["{key}",{row},"f"]"#))).concat();
        let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
        check(&block_on(ready.execute_serial(query, &root, Request::new(&context))), data, &errors);
        assert_eq!((fails.asked(), succeeds.asked()), (2, 1), "{way:?}");
        check(&ready.run_with(query, &root, Request::new(&context)), data, &errors);
        assert_eq!((fails.asked(), succeeds.asked()), (3, 2), "{way:?}");
        assert_eq!(calls.get(), [0i64; 0], "{way:?}");
    }
}

/// `{ a b c }`, where the arguments of `b` cannot be made.
#[test]
fn a_root_field_that_fails_leaves_the_others_alone() {
    for way in WAYS {
        for serial in [false, true] {
            let logs = [(); 3].map(|()| Log::default());
            let mut schema = Schema::new();
            let query = schema.position::<Row>();
            for (index, key) in ["a", "b", "c"].into_iter().enumerate() {
                add(&mut schema, query, key, Ty::INT, way, &logs[index]).args_from(FromVariable::number(index));
            }
            let (ready, context) = (schema.build(), variables(&[Some(1), None, Some(3)]));
            let (row, request) = (Row { id: 1 }, Request::new(&context));
            let response = if serial { block_on(ready.execute_serial(query, &row, request)) } else { ready.run_with(query, &row, request) };
            check(&response, r#"{"a":1,"b":null,"c":3}"#, &[r#"variable 1 is null @ ["b"]"#]);
            assert_eq!(logs.map(|log| log.get().len()), [1, 0, 1], "{way:?} {serial}");
        }
    }
}

/// Neither a field that is not included nor one without objects has its recipe asked.
#[test]
fn nothing_fails_for_a_field_that_is_not_resolved() {
    for way in WAYS {
        let recipe = FromVariable::default();
        let (ready, at) = rows_plan(|schema, row| {
            schema.pure(row, "id", Ty::INT, id());
            add(schema, row, "f", Ty::INT.non_null(), way, &Log::default()).args_from(recipe.clone()).when(When::bit(0));
        });
        let context = variables(&[None]);
        check(&ready.run_with(at, &root([1]), Request::new(&context)), r#"{"rows":[{"id":1}]}"#, &[]);
        check(&ready.run_with(at, &root([]), Request::new(&context).condition(0)), r#"{"rows":[]}"#, &[]);
        assert_eq!(recipe.asked(), 0, "{way:?}");
        check(&ready.run_with(at, &root([1]), Request::new(&context).condition(0)), r#"{"rows":[null]}"#, &[r#"variable 0 is null @ ["rows",0,"f"]"#]);
        assert_eq!(recipe.asked(), 1, "{way:?}");
    }
}

/// An effect that the request did not get to is an error of the cut, not of its arguments.
#[test]
fn a_recipe_is_not_asked_once_the_request_is_cut_short() {
    let recipe = FromVariable::default();
    let (ready, at) = rows_plan(|schema, row| {
        add(schema, row, "dear", Ty::INT, Way::AtOnce, &Log::default()).args(Times(1)).cost(10);
        add(schema, row, "f", Ty::INT, Way::AtOnce, &Log::default()).args_from(recipe.clone());
    });
    let response = ready.run_with(at, &root([1]), points(&variables(&[None]), 9));
    assert_eq!(response.data, br#"{"rows":[{"dear":null,"f":null}]}"#);
    assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Cut; 2]);
    assert_eq!((response.cut, response.spent, recipe.asked()), (Some(Cut::Points), 0, 0));
}

// ---- What is paid -----------------------------------------------------------------------

/// `f` costs 5 and `other` costs 4, for three objects.
#[test]
fn an_effect_whose_arguments_fail_is_not_charged_for() {
    for way in EFFECTS {
        let (ready, at) = rows_plan(|schema, row| {
            add(schema, row, "f", Ty::INT, way, &Log::default()).args_from(FromVariable::default()).cost(5);
            add(schema, row, "other", Ty::INT, way, &Log::default()).args(Times(10)).cost(4);
        });
        let root = root(1..=3);
        let (fails, succeeds) = (variables(&[None]), variables(&[Some(1)]));
        // 12 points are enough for `other` alone.
        for request in [Request::new(&fails), points(&fails, 12)] {
            let response = ready.run_with(at, &root, request);
            assert_eq!(response.data, br#"{"rows":[{"f":null,"other":10},{"f":null,"other":20},{"f":null,"other":30}]}"#);
            assert!(response.errors.iter().all(|error| error.message == "variable 0 is null"), "{:?}", response.errors);
            assert_eq!((response.errors.len(), response.cut, response.spent), (3, None, 12), "{way:?}");
        }
        let response = ready.run_with(at, &root, points(&succeeds, 27));
        check(&response, r#"{"rows":[{"f":1,"other":10},{"f":2,"other":20},{"f":3,"other":30}]}"#, &[]);
        assert_eq!((response.cut, response.spent), (None, 27), "{way:?}");
        assert_eq!(ready.run_with(at, &root, points(&succeeds, 12)).cut, Some(Cut::Points), "{way:?}");
    }
}

/// A request with no points at all may fail this way without being cut short.
#[test]
fn failing_takes_no_points() {
    let (ready, at) = rows_plan(|schema, row| _ = add(schema, row, "f", Ty::INT, Way::AtOnce, &Log::default()).args_from(FromVariable::default()).cost(5));
    let response = ready.run_with(at, &root([1]), points(&variables(&[None]), 0));
    check(&response, r#"{"rows":[{"f":null}]}"#, &[r#"variable 0 is null @ ["rows",0,"f"]"#]);
    assert_eq!((response.cut, response.spent), (None, 0));
}

/// The points are for all root fields together, and one that fails leaves them to the next.
#[test]
fn a_root_field_that_fails_leaves_its_points_to_the_next() {
    let mut schema = Schema::new();
    let query = schema.position::<Row>();
    for (index, key) in ["a", "b"].into_iter().enumerate() {
        add(&mut schema, query, key, Ty::INT, Way::Later, &Log::default()).args_from(FromVariable::number(index)).cost(5);
    }
    let (ready, context) = (schema.build(), variables(&[None, Some(2)]));
    let response = block_on(ready.execute_serial(query, &Row { id: 1 }, points(&context, 5)));
    check(&response, r#"{"a":null,"b":2}"#, &[r#"variable 0 is null @ ["a"]"#]);
    assert_eq!((response.cut, response.spent), (None, 5));
}

// ---- What the errors say ----------------------------------------------------------------

/// Runs `{ rows { f } }` for three objects.
fn run_failing(way: Way, recipe: impl Recipe<Args = Times>, request: Request<'_>) -> Response {
    let (ready, at) = rows_plan(|schema, row| _ = add(schema, row, "f", Ty::INT, way, &Log::default()).args_from(recipe));
    ready.run_with(at, &root(1..=3), request)
}

#[test]
fn the_errors_share_what_the_failure_kept() {
    for way in WAYS {
        let response = run_failing(way, FromVariable::number(1), Request::new(&variables(&[Some(1), None])));
        assert_eq!(response.errors.len(), 3, "{way:?}");
        let first = response.errors[0].source.as_ref().expect("the failure kept its value");
        for error in &response.errors {
            assert_eq!((error.kind, &*error.message, error.source::<IsNull>()), (ErrorKind::Failed, "variable 1 is null", Some(&IsNull(1))), "{way:?}");
            assert!(Arc::ptr_eq(first, error.source.as_ref().unwrap()), "{way:?}");
        }
    }
}

/// Fails with a kind of its own, and keeps nothing.
struct Mistaken;

impl Recipe for Mistaken {
    type Args = Times;

    fn make(&self, _: &Context) -> Result<Times, Failure> {
        Err(Failure::from("no such argument").of_kind(ErrorKind::Mistake))
    }
}

#[test]
fn a_recipe_says_of_what_kind_its_failure_is() {
    for way in WAYS {
        let response = run_failing(way, Mistaken, Request::default());
        let found: Vec<_> = response.errors.iter().map(|error| (error.kind, &*error.message, error.source.is_some())).collect();
        assert_eq!(found, [(ErrorKind::Mistake, "no such argument", false); 3], "{way:?}");
    }
}

#[test]
fn errors_beyond_the_budget_are_counted() {
    for way in WAYS {
        for errors in 0..=4 {
            let context = variables(&[None]);
            let request = Request::new(&context).budget(Budget { errors, ..Budget::UNLIMITED });
            let response = run_failing(way, FromVariable::default(), request);
            let listed = errors.min(3);
            let expected: Vec<String> = (0..listed).map(|row| format!(r#"variable 0 is null @ ["rows",{row},"f"]"#)).collect();
            check(&response, r#"{"rows":[{"f":null},{"f":null},{"f":null}]}"#, &expected.iter().map(String::as_str).collect::<Vec<_>>());
            assert_eq!((response.unlisted, response.cut), (3 - listed, None), "{way:?}");
        }
    }
}
