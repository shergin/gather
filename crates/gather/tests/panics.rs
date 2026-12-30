//! Rows of the wrong type, and what is left behind when a request is dropped or panics.

mod kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::task::Poll;

use gather::resolve::how;
use gather::*;
use kit::*;

// ---- Rows of the wrong type -------------------------------------------------------------

struct Post {
    title: String,
}

fn post_title(p: &Post) -> &str {
    &p.title
}

/// Says that it yields nothing in particular, and yields numbers.
struct YieldsNumbers {
    item_by_item: bool,
}

impl EffectKernel for YieldsNumbers {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        assert_eq!((frame.len(), frame.row(0).get::<Post>().title.len()), (1, 0));
        let number = frame.scope().keep(1u64);
        if self.item_by_item {
            let _ = frame.at(0).list(|list| list.item().one(number));
        } else {
            let _ = frame.at(0).one(number);
        }
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Post>())
    }
}

fn yields_numbers(item_by_item: bool, framed: bool) -> Response {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Post>(), b.position::<User>());
    let resolver = YieldsNumbers { item_by_item };
    if item_by_item {
        b.field(query, "user", user.list(), resolver);
    } else {
        b.field(query, "user", user.object(), resolver);
    }
    b.field(user, "name", Ty::STRING, user_name);
    if framed {
        b.field(user, "hello", Ty::STRING, hello);
    }
    Op::new(b, query).run(&Post { title: String::new() })
}

#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `panics::kit::User`, the rows are `u64`")]
fn an_effect_that_yields_rows_of_the_wrong_type_panics() {
    yields_numbers(false, false);
}

#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `panics::kit::User`, the rows are `u64`")]
fn an_effect_that_yields_rows_of_the_wrong_type_into_a_frame_panics() {
    yields_numbers(false, true);
}

/// Item by item, the object is checked in the same place.
#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `panics::kit::User`, the rows are `u64`")]
fn an_effect_that_yields_items_of_the_wrong_type_panics() {
    yields_numbers(true, false);
}

#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `panics::kit::User`, the rows are `u64`")]
fn an_effect_that_yields_items_of_the_wrong_type_into_a_frame_panics() {
    yields_numbers(true, true);
}

/// Claims to be a user, and yields a number: the same mistake in a pure field. Written in
/// place, nothing checks the object on its way; the first pure kernel that reads it does.
struct Number(u8);

impl Yielded<Object<User>, how::Lent> for &Number {
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        out.one(&self.0)
    }
}

fn run_number(framed: bool) {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Number>(), b.position::<User>());
    b.field(query, "user", user.object(), by_ref(|n: &Number| n));
    b.field(user, "name", Ty::STRING, user_name);
    if framed {
        b.field(user, "hello", Ty::STRING, hello);
    }
    Op::new(b, query).run_with(&Number(7), &Context::new().with(Ran::default()));
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `u8`, read as `panics::kit::User`")]
fn a_pure_object_of_the_wrong_type_panics() {
    run_number(false);
}

/// In a frame, it is checked when it arrives.
#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `panics::kit::User`, the rows are `u8`")]
fn a_pure_object_of_the_wrong_type_into_a_frame_panics() {
    run_number(true);
}

/// Claims to resolve a field of `Post`, and lowers to a kernel that reads `User`. Implementing
/// `Resolver` by hand is how a row type that does not fit still gets past the compiler.
struct Misplaced;

impl Resolver<Post, Leaf, ()> for Misplaced {
    fn kernel(self) -> Kernel {
        Resolver::<User, Leaf, _>::kernel(user_name)
    }
}

#[test]
#[should_panic(expected = "the position holds rows of type `panics::Post`, the kernel reads `panics::kit::User`")]
fn a_pure_kernel_on_the_wrong_position_panics() {
    let mut b = Operation::builder();
    let post = b.position::<Post>();
    b.field(post, "title", Ty::STRING, post_title);
    b.field(post, "name", Ty::STRING, Misplaced);
}

/// Says that it reads users. A kernel written by hand is taken for a position of any type.
struct DeclaresUsers;

impl EffectKernel for DeclaresUsers {
    fn start<'s>(&'s self, _: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        unreachable!("the plan is not built");
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<User>())
    }
}

#[test]
#[should_panic(expected = "the position holds rows of type `panics::Post`, the kernel reads `panics::kit::User`")]
fn an_effect_on_the_wrong_position_panics() {
    let mut b = Operation::builder();
    let post = b.position::<Post>();
    b.field(post, "title", Ty::STRING, post_title);
    b.field(post, "hello", Ty::STRING, DeclaresUsers);
}

/// Names no parent type, so the plan can be built; reading the rows is still checked.
struct ReadsUsers;

impl EffectKernel for ReadsUsers {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        let id = frame.row(0).get::<User>().id;
        let _ = frame.at(0).leaf(|sink| id.emit(sink));
    }
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `panics::Post`, read as `panics::kit::User`")]
fn an_undeclared_effect_on_the_wrong_position_panics() {
    let mut b = Operation::builder();
    let post = b.position::<Post>();
    b.field(post, "title", Ty::STRING, post_title);
    b.field(post, "id", Ty::INT, ReadsUsers);
    Op::new(b, post).run(&Post { title: String::new() });
}

// ---- Pure kernels that lie, and rows -----------------------------------------------------

/// Says that it reads users, and reads posts.
struct Liar;

impl PureKernel for Liar {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|sink| sink.str(&row.get::<Post>().title))
    }
}

/// Runs the liar on a user, which sits in a frame if a sibling field is an effect.
fn run_liar(framed: bool) {
    let mut b = Operation::builder();
    let user = b.position::<User>();
    b.field(user, "title", Ty::STRING, Liar);
    if framed {
        b.field(user, "hello", Ty::STRING, hello);
    }
    Op::new(b, user).run_with(&User { id: 1, name: "Ada".into() }, &Context::new().with(Ran::default()));
}

/// The plan can be built, as the kernel names the right type. This was undefined behaviour
/// when a kernel cast its rows itself.
#[test]
#[should_panic(expected = "row type mismatch: the row is `panics::kit::User`, read as `panics::Post`")]
fn a_pure_kernel_that_lies_about_its_row_type_panics() {
    run_liar(false);
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `panics::kit::User`, read as `panics::Post`")]
fn the_same_in_a_frame_panics() {
    run_liar(true);
}

/// Says that it yields users, and yields posts.
struct ListsPosts;

impl PureKernel for ListsPosts {
    fn row_type(&self) -> RowType {
        RowType::of::<Post>()
    }

    fn child_type(&self) -> Option<RowType> {
        Some(RowType::of::<User>())
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.list(|items| items.item().one(row.get::<Post>()))
    }
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `panics::Post`, read as `panics::kit::User`")]
fn a_pure_kernel_that_lies_about_its_child_type_panics() {
    let mut b = Operation::builder();
    let (post, user) = (b.position::<Post>(), b.position::<User>());
    b.field(post, "users", user.list(), ListsPosts);
    b.field(user, "name", Ty::STRING, user_name);
    Op::new(b, post).run(&Post { title: String::new() });
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `u64`, read as `i64`")]
fn a_row_read_as_the_wrong_type_panics() {
    Row::of(&1u64).get::<i64>();
}

/// Reads the row after the last one.
struct ReadsTooFar;

impl EffectKernel for ReadsTooFar {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        frame.row(frame.len());
    }
}

#[test]
#[should_panic(expected = "row out of range")]
fn a_row_past_the_end_panics() {
    let mut b = Operation::builder();
    let post = b.position::<Post>();
    b.field(post, "id", Ty::INT, ReadsTooFar);
    Op::new(b, post).run(&Post { title: String::new() });
}

// ---- Positions and fields of another plan ------------------------------------------------

fn itself(u: &User) -> &User {
    u
}

/// A plan with one position and two effects on it. Two of these are alike in everything but
/// their identity: the handles of one would do in the other.
struct Users {
    b: OperationBuilder,
    user: At<User>,
    first: FieldId,
    second: FieldId,
}

fn users() -> Users {
    let mut b = Operation::builder();
    let user = b.position::<User>();
    let first = b.field(user, "first", Ty::STRING, hello).id();
    let second = b.field(user, "second", Ty::STRING, hello).id();
    Users { b, user, first, second }
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_field_at_a_position_of_another_plan_panics() {
    let mut here = users();
    here.b.field(users().user, "name", Ty::STRING, user_name);
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_field_of_objects_at_a_position_of_another_plan_panics() {
    let mut here = users();
    here.b.field(here.user, "itself", users().user.object(), itself);
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_child_position_of_another_plan_panics() {
    let mut here = users();
    here.b.field(here.user, "itself", here.user.object(), itself).child(users().user.pos());
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_provided_field_at_a_position_of_another_plan_panics() {
    let mut here = users();
    here.b.provided(users().user, "third", Ty::STRING, here.first);
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_provided_field_of_objects_at_a_position_of_another_plan_panics() {
    let mut here = users();
    here.b.provided(here.user, "third", users().user.object(), here.first);
}

#[test]
#[should_panic(expected = "this field belongs to another plan")]
fn a_field_provided_by_a_field_of_another_plan_panics() {
    let mut here = users();
    here.b.provided(here.user, "third", Ty::STRING, users().first);
}

#[test]
#[should_panic(expected = "this field belongs to another plan")]
fn another_occurrence_of_a_field_of_another_plan_panics() {
    let mut here = users();
    here.b.also(users().first, When::ALWAYS);
}

#[test]
#[should_panic(expected = "this field belongs to another plan")]
fn needs_of_an_effect_of_another_plan_panics() {
    let mut here = users();
    here.b.needs(users().first, here.second);
}

#[test]
#[should_panic(expected = "this field belongs to another plan")]
fn a_needed_field_of_another_plan_panics() {
    let mut here = users();
    here.b.needs(here.first, users().second);
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn a_root_position_of_another_plan_panics() {
    let op = || {
        let mut b = Operation::builder();
        let user = b.position::<User>();
        b.field(user, "name", Ty::STRING, user_name);
        Op::new(b, user)
    };
    let (here, other) = (op(), op());
    let ada = User { id: 1, name: "Ada".into() };
    block_on(here.operation.execute(other.at, &ada, Request::default()));
}

// ---- Requests dropped or panicking midway -----------------------------------------------

/// Panics when dropped, if armed and nothing is unwinding already.
struct Bomb(bool);

impl Drop for Bomb {
    fn drop(&mut self) {
        if self.0 && !std::thread::panicking() {
            panic!("bomb in a destructor");
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    None,
    /// Row 1's future panics on its first poll.
    FirstPoll,
    /// Row 1's future panics when it is polled again.
    LaterPoll,
    /// Dropping row 1's future panics, after it completed on its first poll.
    FutureDropAtOnce,
    /// The same, after it was parked.
    FutureDropLater,
    /// Dropping child row 1 panics, at the end of the request.
    RowDrop,
    /// The loader's future panics after it was parked.
    Loader,
    /// A pure field panics in the write phase.
    Write,
}

struct Shared {
    tally: Tally,
    gate: Arc<Gate>,
    fault: Fault,
}

struct Query {
    shared: Arc<Shared>,
    _token: Token,
}

struct Item {
    id: i64,
    shared: Arc<Shared>,
    _bomb: Bomb,
    _token: Token,
}

struct Value {
    id: i64,
    shared: Arc<Shared>,
    _token: Token,
}

/// Gate names. Item futures wait on their id.
const LOADER: i64 = 100;
const VALUE: i64 = 200;

async fn items(query: &Query) -> Vec<Item> {
    let shared = &query.shared;
    let item = |id| Item {
        id,
        shared: shared.clone(),
        _bomb: Bomb(id == 1 && shared.fault == Fault::RowDrop),
        _token: shared.tally.token("item"),
    };
    (0..3).map(item).collect()
}

/// One item that stays alive until the request ends.
async fn wait_item(item: &Item) -> i64 {
    let (shared, faulty) = (&item.shared, item.id == 1);
    let _token = shared.tally.token("future");
    if faulty && shared.fault == Fault::FirstPoll {
        panic!("first poll");
    }
    let _bomb = Bomb(faulty && matches!(shared.fault, Fault::FutureDropAtOnce | Fault::FutureDropLater));
    if !(faulty && shared.fault == Fault::FutureDropAtOnce) {
        shared.gate.wait(item.id).await;
    }
    if faulty && shared.fault == Fault::LaterPoll {
        panic!("later poll");
    }
    item.id
}

/// The result is an owned row that needs dropping, and hangs on a future that may panic.
async fn copy_item(item: &Item) -> Item {
    let _token = item.shared.tally.token("future");
    item.shared.gate.wait(item.id).await;
    Item { id: item.id + 10, shared: item.shared.clone(), _bomb: Bomb(false), _token: item.shared.tally.token("copy") }
}

/// The keys own memory too.
struct ValueByKey(Arc<Shared>);

impl Loader for ValueByKey {
    type Key = String;
    type Value = Value;
    async fn load(&self, keys: &[String]) -> Vec<Loaded<Value>> {
        let _token = self.0.tally.token("call");
        let value = |key: &String| Value { id: key.len() as i64, shared: self.0.clone(), _token: self.0.tally.token("value") };
        let values: Vec<_> = keys.iter().map(|key| Loaded::Found(value(key))).collect();
        self.0.gate.wait(LOADER).await;
        if self.0.fault == Fault::Loader {
            panic!("loader");
        }
        values
    }
}

fn key(id: i64) -> String {
    "k".repeat(id as usize + 1)
}

async fn awaited(item: &Item, values: Lookup<'_, ValueByKey>) -> i64 {
    let _token = item.shared.tally.token("future");
    values.get(key(item.id + 1)).await.map_or(0, |value| value.unwrap().id)
}

async fn wait_value(value: &Value) -> i64 {
    let _token = value.shared.tally.token("future");
    value.shared.gate.wait(VALUE).await;
    value.id
}

fn value_id(value: &Value) -> i64 {
    assert!(value.shared.fault != Fault::Write, "write");
    value.id
}

/// `{ items { wait copy { id } load { id wait } awaited } }`
fn faulty_plan() -> Op<Query> {
    let mut b = Operation::builder();
    let (query, item, copy, value) = (b.position::<Query>(), b.position::<Item>(), b.position::<Item>(), b.position::<Value>());
    b.field(query, "items", item.list(), items);
    b.field(item, "wait", Ty::INT, wait_item);
    b.field(item, "copy", copy.object(), copy_item);
    b.field(copy, "id", Ty::INT, |item: &Item| item.id);
    b.field(item, "load", value.object(), |item: &Item, values: Lookup<ValueByKey>| values.one(key(item.id)));
    b.field(value, "id", Ty::INT, value_id);
    b.field(value, "wait", Ty::INT, wait_value);
    b.field(item, "awaited", Ty::INT, awaited);
    Op::new(b, query)
}

/// The order in which the events of a request happen.
const EVENTS: [i64; 5] = [1, LOADER, 0, 2, VALUE];

/// Runs a request up to `events` events. Whatever happens, the request is then dropped, and
/// late events must find nothing to do. Returns the response or the panic's message, and the
/// message of a panic from dropping the request.
fn run_faulty(fault: Fault, events: usize) -> (Option<Result<Response, String>>, Option<String>, Tally) {
    let op = faulty_plan();
    let (tally, gate) = (Tally::default(), Arc::<Gate>::default());
    let shared = Arc::new(Shared { tally: tally.clone(), gate: gate.clone(), fault });
    let data = Context::new().with(ValueByKey(shared.clone()));
    let root = Query { _token: tally.token("root"), shared };
    let mut task = op.task(&root, &data);
    let message = |panic: Box<dyn std::any::Any + Send>| match panic.downcast::<String>() {
        Ok(message) => *message,
        Err(panic) => panic.downcast_ref::<&str>().expect("a message").to_string(),
    };
    let mut outcome = None;
    for step in 0..=events {
        if step > 0 {
            gate.open(EVENTS[step - 1]);
        }
        match catch_unwind(AssertUnwindSafe(|| task.settle())) {
            Ok(Poll::Pending) => continue,
            Ok(Poll::Ready(response)) => outcome = Some(Ok(response)),
            Err(panic) => outcome = Some(Err(message(panic))),
        }
        break;
    }
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(task))).err().map(message);
    // The root is the caller's. The request has not dropped it.
    assert_eq!(tally.drops()[0], 0);
    drop(root);
    // Wakers may outlive the request.
    EVENTS.iter().for_each(|&event| gate.open(event));
    (outcome, dropped, tally)
}

#[test]
fn dropping_the_request_mid_resolve_drops_everything_once() {
    for events in 0..=EVENTS.len() {
        let (outcome, dropped, tally) = run_faulty(Fault::None, events);
        assert!(dropped.is_none());
        tally.assert_each_dropped_once();
        assert_eq!((tally.made("item"), tally.made("value")), (3, 4), "the request stopped before it got anywhere");
        let Some(outcome) = outcome else {
            assert!(events < EVENTS.len(), "the request hangs");
            continue;
        };
        assert_eq!(events, EVENTS.len());
        let item = |id| {
            format!(
                r#"{{"wait":{id},"copy":{{"id":{}}},"load":{{"id":{},"wait":{}}},"awaited":{}}}"#,
                id + 10,
                id + 1,
                id + 1,
                id + 2
            )
        };
        check(&outcome.unwrap(), &format!(r#"{{"items":[{},{},{}]}}"#, item(0), item(1), item(2)), &[]);
    }
}

/// Runs a request whose fault shows while it is polled.
#[track_caller]
fn expect_panic(fault: Fault, message: &str) -> Tally {
    let (outcome, dropped, tally) = run_faulty(fault, EVENTS.len());
    match outcome {
        Some(Err(found)) => assert_eq!(found, message),
        Some(Ok(_)) => panic!("{fault:?} did not show"),
        None => panic!("the request hangs"),
    }
    assert_eq!(dropped, None);
    tally.assert_each_dropped_once();
    tally
}

#[test]
fn a_panic_in_one_rows_future_drops_everything_once() {
    // Row 0 is parked, row 2 was never started.
    assert_eq!(expect_panic(Fault::FirstPoll, "first poll").made("future"), 2);
    // Every future of the frame is parked.
    expect_panic(Fault::LaterPoll, "later poll");
}

#[test]
fn a_panic_in_a_futures_drop_drops_everything_once() {
    expect_panic(Fault::FutureDropAtOnce, "bomb in a destructor");
    expect_panic(Fault::FutureDropLater, "bomb in a destructor");
}

/// The bomb goes off when a parked request is cancelled.
#[test]
fn a_panic_in_a_futures_drop_during_cancellation_drops_everything_once() {
    let (outcome, dropped, tally) = run_faulty(Fault::FutureDropLater, 0);
    assert!(outcome.is_none());
    assert_eq!(dropped.as_deref(), Some("bomb in a destructor"));
    tally.assert_each_dropped_once();
}

/// One child object's destructor panics when a finished request lets go of its rows. The
/// other rows are still dropped, and so is the response (which only Miri's leak check sees).
#[test]
fn a_panic_in_a_rows_drop_after_the_response_was_written_drops_everything_once() {
    expect_panic(Fault::RowDrop, "bomb in a destructor");
}

/// The same when a parked request is cancelled.
#[test]
fn a_panic_in_a_rows_drop_during_cancellation_drops_everything_once() {
    for events in 0..EVENTS.len() {
        let (outcome, dropped, tally) = run_faulty(Fault::RowDrop, events);
        assert!(outcome.is_none());
        assert_eq!(dropped.as_deref(), Some("bomb in a destructor"));
        tally.assert_each_dropped_once();
    }
}

#[test]
fn a_panic_in_a_loader_drops_everything_once() {
    let tally = expect_panic(Fault::Loader, "loader");
    assert_eq!(tally.made("value"), 4);
}

#[test]
fn a_panic_in_the_write_phase_drops_everything_once() {
    expect_panic(Fault::Write, "write");
}

// ---- Batches of another length ----------------------------------------------------------

/// The error of each of `parents` parents of a batch that returned `returned` results.
#[track_caller]
fn check_misaligned(response: &Response, field: &str, returned: usize, parents: usize) {
    let expected: Vec<String> = (0..parents).map(|row| format!("a batch resolver returned {returned} results for {parents} parents @ {field},{row}")).collect();
    let step = |step: &PathStep| match step {
        PathStep::Key(key) => key.clone(),
        PathStep::Index(index) => index.to_string(),
    };
    let found: Vec<String> = response.errors.iter().map(|error| format!("{} @ {},{}", error.message, step(&error.path[2]), step(&error.path[1]))).collect();
    assert_eq!(found, expected);
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake && error.source.is_none()));
}

/// A batch resolver that returns too few lists: the lists it did return are dropped, and the
/// request goes on.
#[test]
fn a_misaligned_batch_fails_every_parent_and_drops_its_results() {
    async fn short(items: Vec<&Item>) -> Vec<Vec<Item>> {
        let copy = |item: &&Item| vec![Item { id: 0, shared: item.shared.clone(), _bomb: Bomb(false), _token: item.shared.tally.token("copy") }];
        items.iter().skip(1).map(copy).collect()
    }
    let mut b = Operation::builder();
    let (query, item, copy) = (b.position::<Query>(), b.position::<Item>(), b.position::<Item>());
    b.field(query, "items", item.list(), items);
    b.field(item, "copies", copy.list(), short);
    b.field(copy, "id", Ty::INT, |item: &Item| item.id);
    let op = Op::new(b, query);
    let tally = Tally::default();
    let shared = Arc::new(Shared { tally: tally.clone(), gate: Arc::default(), fault: Fault::None });
    let root = Query { _token: tally.token("root"), shared };
    let response = op.run(&root);
    assert_eq!(response.data, br#"{"items":[{"copies":null},{"copies":null},{"copies":null}]}"#);
    check_misaligned(&response, "copies", 2, 3);
    assert_eq!(tally.made("copy"), 2);
    drop(root);
    tally.assert_each_dropped_once();
}

/// Runs `{ users { <field> after } }` over two users. `after` is resolved whatever becomes of
/// the field.
fn run_batch(field: impl FnOnce(&mut OperationBuilder, At<User>)) -> Response {
    struct Query(Vec<User>);

    let mut b = Operation::builder();
    let (query, user) = (b.position::<Query>(), b.position::<User>());
    b.field(query, "users", user.list(), by_ref(|q: &Query| &q.0));
    field(&mut b, user);
    b.field(user, "after", Ty::INT, async |user: &User| user.id);
    let user = |id| User { id, name: format!("u{id}") };
    Op::new(b, query).run(&Query(vec![user(1), user(2)]))
}

#[test]
fn a_misaligned_batch_of_lists_fails_every_parent() {
    async fn short(users: Vec<&User>) -> Vec<Vec<User>> {
        WakeSelf(2).await;
        users.iter().skip(1).map(|&u| vec![u.clone()]).collect()
    }
    let response = run_batch(|b, user| {
        let copy = b.position::<User>();
        b.field(copy, "id", Ty::INT, user_id);
        b.field(user, "copies", copy.list(), short);
    });
    assert_eq!(response.data, br#"{"users":[{"copies":null,"after":1},{"copies":null,"after":2}]}"#);
    check_misaligned(&response, "copies", 1, 2);
}

/// Also when the results are in a `Result`.
#[test]
fn a_misaligned_batch_of_leaves_fails_every_parent() {
    async fn short(users: Vec<&User>) -> Vec<i64> {
        WakeSelf(2).await;
        users.iter().skip(1).map(|u| u.id).collect()
    }
    async fn tried(users: Vec<&User>) -> Result<Vec<i64>, String> {
        Ok(short(users).await)
    }
    for response in [run_batch(|b, user| _ = b.field(user, "id", Ty::INT, short)), run_batch(|b, user| _ = b.field(user, "id", Ty::INT, tried))] {
        assert_eq!(response.data, br#"{"users":[{"id":null,"after":1},{"id":null,"after":2}]}"#);
        check_misaligned(&response, "id", 1, 2);
    }
}

/// One result too many is as wrong as one too few.
#[test]
fn a_misaligned_batch_of_objects_fails_every_parent() {
    async fn long(users: Vec<&User>) -> Vec<User> {
        WakeSelf(2).await;
        users.iter().chain(users.first()).map(|&u| u.clone()).collect()
    }
    let response = run_batch(|b, user| {
        let copy = b.position::<User>();
        b.field(copy, "id", Ty::INT, user_id);
        b.field(user, "copy", copy.object(), long);
    });
    assert_eq!(response.data, br#"{"users":[{"copy":null,"after":1},{"copy":null,"after":2}]}"#);
    check_misaligned(&response, "copy", 3, 2);
}

// ---- Loads ------------------------------------------------------------------------------

/// A key that cannot be compared with key 13. The queue compares keys while it is locked.
#[derive(Clone)]
struct Superstitious(i64, Arc<Token>);

impl PartialEq for Superstitious {
    fn eq(&self, other: &Self) -> bool {
        assert!(self.0 != 13 && other.0 != 13, "bad luck");
        self.0 == other.0
    }
}

impl Eq for Superstitious {}

impl std::hash::Hash for Superstitious {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

struct ByKey;

impl Loader for ByKey {
    type Key = Superstitious;
    type Value = Token;
    async fn load(&self, keys: &[Superstitious]) -> Vec<Loaded<Token>> {
        WakeSelf(2).await;
        keys.iter().map(|key| Loaded::Found(key.1.tally.token("value"))).collect()
    }
}

/// The panic unwinds through the queue. The request goes as a whole, and the next one, with
/// the same plan and the same context, has a queue of its own.
#[test]
fn a_panic_in_a_key_drops_everything_once_and_leaves_the_next_request_alone() {
    struct Root(Vec<Superstitious>);
    async fn awaited(key: &Superstitious, loads: Lookup<'_, ByKey>) -> bool {
        let _token = key.1.tally.token("future");
        loads.get(key.clone()).await.unwrap().is_some()
    }
    for as_data in [false, true] {
        let mut b = Operation::builder();
        let (query, row, value) = (b.position::<Root>(), b.position::<Superstitious>(), b.position::<Token>());
        b.field(query, "rows", row.list(), by_ref(|r: &Root| &r.0));
        b.field(value, "ok", Ty::BOOLEAN, |_: &Token| true);
        if as_data {
            b.field(row, "found", value.object(), |key: &Superstitious, loads: Lookup<ByKey>| loads.one(key.clone()));
        } else {
            b.field(row, "found", Ty::BOOLEAN, awaited);
        }
        let (op, data, tally) = (Op::new(b, query), Context::new().with(ByKey), Tally::default());
        let root = |ids: [i64; 3]| Root(ids.map(|id| Superstitious(id, Arc::new(tally.token("key")))).into());
        let panic = catch_unwind(AssertUnwindSafe(|| op.run_with(&root([1, 2, 13]), &data))).err().expect("a panic");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"bad luck"));
        tally.assert_each_dropped_once();
        let found = if as_data { r#"{"found":{"ok":true}}"# } else { r#"{"found":true}"# };
        check(&op.run_with(&root([1, 2, 1]), &data), &format!(r#"{{"rows":[{found},{found},{found}]}}"#), &[]);
        assert_eq!(tally.made("value"), 2);
        tally.assert_each_dropped_once();
    }
}
