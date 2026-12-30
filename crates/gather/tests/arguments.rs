//! `Args<A>` whose value a recipe makes from the request: with each form of resolver, and on other
//! threads.

mod kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::task::{self, Poll, Waker};

use gather::*;
use kit::*;

struct Row {
    id: i64,
}

struct Root(Vec<Row>);

fn root(ids: impl IntoIterator<Item = i64>) -> Root {
    Root(ids.into_iter().map(|id| Row { id }).collect())
}

/// The request's variables.
struct Variables {
    by: i64,
}

fn context(by: i64) -> Context {
    Context::new().with(Variables { by })
}

struct Times {
    by: i64,
}

/// `(by: $by)`, plus a number that tells fields apart. Counts how often it is used.
#[derive(Clone, Default)]
struct FromVariable {
    plus: i64,
    made: Arc<AtomicUsize>,
}

impl FromVariable {
    fn plus(plus: i64) -> Self {
        FromVariable { plus, ..Self::default() }
    }

    fn count(&self) -> usize {
        self.made.load(SeqCst)
    }
}

impl Recipe for FromVariable {
    type Args = Times;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Variables>();
    }

    fn make(&self, context: &Context) -> Times {
        self.made.fetch_add(1, SeqCst);
        Times { by: context.get::<Variables>().expect("it was checked before the request ran").by + self.plus }
    }
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut OperationBuilder, At<Row>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Root>(), b.position::<Row>());
    b.field(query, "rows", row.list(), by_ref(|r: &Root| &r.0[..]));
    fields(&mut b, row);
    Op::new(b, query)
}

/// Runs `{ rows { f } }` for two requests, where `f` is the id times the argument.
#[track_caller]
fn check_times(add: impl FnOnce(&mut OperationBuilder, At<Row>, FromVariable)) {
    let recipe = FromVariable::default();
    let op = rows_plan(|b, row| add(b, row, recipe.clone()));
    for (request, (by, data)) in [(10, r#"{"rows":[{"f":10},{"f":20}]}"#), (-1, r#"{"rows":[{"f":-1},{"f":-2}]}"#)].into_iter().enumerate() {
        check(&op.run_with(&root(1..=2), &context(by)), data, &[]);
        assert_eq!(recipe.count(), request + 1);
    }
}

#[test]
fn a_pure_resolver_takes_them() {
    check_times(|b, row, recipe| _ = b.field(row, "f", Ty::INT, |row: &Row, Args(times): Args<Times>| row.id * times.by).args_from(recipe));
}

#[test]
fn a_resolver_of_one_object_takes_them() {
    async fn times(row: &Row, Args(times): Args<'_, Times>) -> i64 {
        std::future::ready(()).await;
        row.id * times.by
    }
    check_times(|b, row, recipe| _ = b.field(row, "f", Ty::INT, times).args_from(recipe));
}

#[test]
fn a_batch_resolver_takes_them() {
    async fn times(rows: Vec<&Row>, Args(times): Args<'_, Times>) -> Vec<i64> {
        std::future::ready(()).await;
        rows.iter().map(|row| row.id * times.by).collect()
    }
    check_times(|b, row, recipe| _ = b.field(row, "f", Ty::INT, times).args_from(recipe));
}

/// The argument chooses the key.
#[test]
fn a_load_takes_them() {
    let recipe = FromVariable::default();
    let op = rows_plan(|b, row| {
        let user = b.position::<User>();
        b.field(row, "user", user.object(), |row: &Row, Args(times): Args<Times>, users: Lookup<UserById>| -> Load<UserById> { users.one(row.id * times.by) }).args_from(recipe.clone());
        b.field(user, "name", Ty::STRING, |user: &User| user.name.clone());
    });
    for (request, by) in [1, 2].into_iter().enumerate() {
        let users = UserById::default();
        let calls = users.calls.clone();
        let response = op.run_with(&root(1..=2), &context(by).with(users));
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(calls.get(), [vec![by, 2 * by]]);
        assert_eq!(recipe.count(), request + 1);
    }
}

/// The resolver is given nothing but `FieldCx`, and another thread is the first to ask.
#[test]
fn a_resolver_future_reads_them_on_another_thread() {
    async fn times(row: &Row, cx: FieldCx<'_>) -> i64 {
        std::future::poll_fn(|_| Poll::Ready(std::thread::scope(|scope| scope.spawn(|| cx.args::<Times>().by).join().unwrap()))).await * row.id
    }
    check_times(|b, row, recipe| _ = b.field(row, "f", Ty::INT, times).args_from(recipe));
}

/// The request itself moves to another thread between two polls.
#[test]
fn a_request_that_moves_to_another_thread_keeps_them() {
    async fn times(row: &Row, Args(times): Args<'_, Times>, gate: &GateValue) -> i64 {
        gate.0.wait(0).await;
        row.id * times.by
    }
    let recipe = FromVariable::default();
    let op = rows_plan(|b, row| {
        b.field(row, "f", Ty::INT, times).args_from(recipe.clone());
        b.field(row, "g", Ty::INT, |row: &Row, Args(times): Args<Times>| row.id * times.by).args_from(FromVariable::plus(1));
    });
    let gate = Arc::<Gate>::default();
    let (root, context) = (root(1..=2), context(10).with(GateValue(gate.clone())));
    let mut request = Box::pin(op.start(&root, Request::new(&context)));
    assert!(request.as_mut().poll(&mut task::Context::from_waker(Waker::noop())).is_pending());
    assert_eq!(recipe.count(), 1);
    gate.open(0);
    let response = std::thread::scope(|scope| scope.spawn(move || block_on(request)).join().unwrap());
    check(&response, r#"{"rows":[{"f":10,"g":11},{"f":20,"g":22}]}"#, &[]);
    assert_eq!(recipe.count(), 1);
}

struct GateValue(Arc<Gate>);

impl Resource for GateValue {}

#[test]
fn fields_with_one_resolver_take_their_own() {
    async fn later(row: &Row, Args(times): Args<'_, Times>) -> i64 {
        row.id * times.by
    }
    let op = rows_plan(|b, row| {
        b.field(row, "a", Ty::INT, later).args_from(FromVariable::plus(1));
        b.field(row, "b", Ty::INT, later).args(Times { by: 7 });
        b.field(row, "c", Ty::INT, later).args_from(FromVariable::plus(2));
        b.field(row, "d", Ty::INT, later).args_from(FromVariable::plus(3)).args(Times { by: 8 });
        b.field(row, "e", Ty::INT, later).args(Times { by: 9 }).args_from(FromVariable::plus(4));
    });
    check(&op.run_with(&root([1]), &context(10)), r#"{"rows":[{"a":11,"b":7,"c":12,"d":8,"e":14}]}"#, &[]);
}

#[test]
fn each_root_field_of_a_serial_operation_has_its_own() {
    async fn sum(root: &Root, Args(times): Args<'_, Times>) -> i64 {
        root.0.iter().map(|row| row.id * times.by).sum()
    }
    let recipe = FromVariable::default();
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Root>(), b.position::<Row>());
    b.field(query, "sum", Ty::INT, sum).args_from(recipe.clone());
    for key in ["one", "two"] {
        b.field(query, key, row.list(), by_ref(|r: &Root| &r.0[..]));
    }
    b.field(row, "f", Ty::INT, async |row: &Row, Args(times): Args<'_, Times>| row.id * times.by).args_from(recipe.clone());
    let op = Op::new(b, query);
    let context = context(10);
    let data = r#"{"sum":30,"one":[{"f":10},{"f":20}],"two":[{"f":10},{"f":20}]}"#;
    check(&op.run_serial(&root(1..=2), Request::new(&context)), data, &[]);
    assert_eq!(recipe.count(), 3);
    check(&op.run_with(&root(1..=2), &context), data, &[]);
    assert_eq!(recipe.count(), 5);
}

// ---- What is refused --------------------------------------------------------------------

const LACKING: &str = "the request has no context value of type `arguments::Variables`, which field `f` needs";

#[test]
fn a_prepared_operation_says_what_its_recipes_lack() {
    let op = rows_plan(|b, row| _ = b.field(row, "f", Ty::INT, |row: &Row, Args(times): Args<Times>| row.id * times.by).args_from(FromVariable::default()));
    assert_eq!(op.operation.check(&Request::default()), Err(LACKING.to_owned()));
    assert_eq!(op.operation.check(&Request::new(&context(1))), Ok(()));
}

#[test]
#[should_panic(expected = "the request has no context value of type `arguments::Variables`, which field `f` needs")]
fn a_request_without_what_a_recipe_reads_is_refused() {
    let op = rows_plan(|b, row| _ = b.field(row, "f", Ty::INT, |_: &Row, Args(_): Args<Times>| -> i64 { unreachable!("nothing runs") }).args_from(FromVariable::default()));
    drop(op.start(&root([1]), Request::default()));
}

#[test]
#[should_panic(expected = "field `f` takes arguments of type `arguments::Times` and was given `i64`")]
fn a_recipe_for_other_arguments_than_the_resolver_takes_is_refused() {
    struct Number;

    impl Recipe for Number {
        type Args = i64;

        fn make(&self, _: &Context) -> i64 {
            1
        }
    }
    rows_plan(|b, row| _ = b.field(row, "f", Ty::INT, |row: &Row, Args(times): Args<Times>| row.id * times.by).args_from(Number));
}
