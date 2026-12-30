//! The values a loader finds: they live until the request ends, whoever borrows them, and are
//! dropped once, however it ends.

mod kit;

use std::future::{Future, poll_fn};
use std::hash::{Hash, Hasher};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{self, Poll, Wake, Waker};

use kit::*;
use gather::*;

/// How often each value was dropped, by the order in which they were made.
#[derive(Clone, Default)]
struct Drops(Arc<Mutex<Vec<u32>>>);

impl Drops {
    fn value(&self, id: i64) -> Value {
        let mut drops = self.0.lock().unwrap();
        drops.push(0);
        Value { id, index: drops.len() - 1, drops: self.clone(), _heap: Box::new(id) }
    }

    fn get(&self) -> Vec<u32> {
        self.0.lock().unwrap().clone()
    }
}

/// A loaded value. It owns memory, so that Miri sees a leak or a double drop too.
struct Value {
    id: i64,
    index: usize,
    drops: Drops,
    _heap: Box<i64>,
}

impl Drop for Value {
    fn drop(&mut self) {
        self.drops.0.lock().unwrap()[self.index] += 1;
    }
}

/// Finds every key. The call whose first key is `k` waits on `k` with its values made.
struct Values {
    drops: Drops,
    calls: Calls,
    gate: Arc<Gate>,
}

impl Loader for Values {
    type Key = i64;
    type Value = Value;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<Value>> {
        self.calls.record(keys);
        let found = keys.iter().map(|&key| Loaded::Found(self.drops.value(key))).collect();
        self.gate.wait(keys[0]).await;
        found
    }
}

struct Row {
    id: i64,
    gate: Arc<Gate>,
}

struct Root(Vec<Row>);

fn rows(ids: impl IntoIterator<Item = i64>, gate: &Arc<Gate>) -> Root {
    Root(ids.into_iter().map(|id| Row { id, gate: gate.clone() }).collect())
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut OperationBuilder, At<Row>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Root>(), b.position::<Row>());
    b.field(query, "rows", row.list(), by_ref(|r: &Root| &r.0[..]));
    fields(&mut b, row);
    Op::new(b, query)
}

// ---- How long values live ---------------------------------------------------------------

/// The value for the row's id, then the one for ten more, as rows.
fn as_data() -> Op<Root> {
    rows_plan(|b, row| {
        let (value, next) = (b.position::<Value>(), b.position::<Value>());
        b.field(row, "value", value.object(), |row: &Row, values: Lookup<Values>| values.one(row.id));
        b.field(value, "id", Ty::INT, |value: &Value| value.id);
        b.field(value, "next", next.object(), |value: &Value, values: Lookup<Values>| values.one(value.id + 10));
        b.field(next, "id", Ty::INT, |value: &Value| value.id);
    })
}

/// The same two values, borrowed by a future at the same time.
fn awaited() -> Op<Root> {
    async fn sum(row: &Row, values: Lookup<'_, Values>) -> Result<i64, Failure> {
        let first = values.get(row.id).await?.unwrap();
        let second = values.get(first.id + 10).await?.unwrap();
        Ok(first.id * 100 + second.id)
    }
    rows_plan(|b, row| {
        b.field(row, "sum", Ty::INT, sum);
    })
}

/// Two calls of two keys each. The request is dropped before the first returns, between them,
/// or after it has finished.
#[test]
fn loaded_values_are_dropped_once_when_the_request_ends() {
    let data_json = r#"{"rows":[{"value":{"id":1,"next":{"id":11}}},{"value":{"id":2,"next":{"id":12}}}]}"#;
    let forms = [(as_data(), data_json), (awaited(), r#"{"rows":[{"sum":111},{"sum":212}]}"#)];
    for (op, json) in &forms {
        for calls_returned in 0..=2 {
            let (drops, calls, gate) = (Drops::default(), Calls::default(), Arc::<Gate>::default());
            let data = Context::new().with(Values { drops: drops.clone(), calls: calls.clone(), gate: gate.clone() });
            let root = rows([1, 2], &gate);
            let mut task = op.task(&root, &data);
            task.expect_parked();
            assert_eq!(drops.get(), [0; 2]);
            if calls_returned > 0 {
                gate.open(1);
                task.expect_parked();
                assert_eq!(calls.get(), [[1, 2], [11, 12]]);
                assert_eq!(drops.get(), [0; 4], "a value was dropped while the request runs");
            }
            if calls_returned > 1 {
                gate.open(11);
                check(&task.expect_done(), json, &[]);
                assert_eq!(drops.get(), [1; 4], "values go when the request is done, not with its future");
            }
            drop(task);
            assert_eq!(drops.get(), vec![1; if calls_returned == 0 { 2 } else { 4 }]);
        }
    }
}

/// The call that returns the wrong number of results: its values belong to no key.
#[test]
fn values_that_are_not_used_are_dropped_too() {
    struct Extra(Drops);
    impl Loader for Extra {
        type Key = i64;
        type Value = Value;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Value>> {
            (0..=keys.len() as i64).map(|id| Loaded::Found(self.0.value(id))).collect()
        }
    }
    async fn id(row: &Row, values: Lookup<'_, Extra>) -> Result<Option<i64>, Failure> {
        Ok(values.get(row.id).await?.map(|value| value.id))
    }
    let op = rows_plan(|b, row| {
        b.field(row, "id", Ty::INT, id);
    });
    let drops = Drops::default();
    let response = op.run_with(&rows([1], &Arc::default()), &Context::new().with(Extra(drops.clone())));
    check(
        &response,
        r#"{"rows":[{"id":null}]}"#,
        &[r#"loader `load_values::values_that_are_not_used_are_dropped_too::Extra` returned 2 results for 1 keys @ ["rows",0,"id"]"#],
    );
    assert_eq!(drops.get(), [1, 1]);
}

// ---- Which value a `get` finds ----------------------------------------------------------

/// Asks twice for one key, the second time long after it was answered. Other calls return in
/// between, so the answer is not simply the latest value.
#[test]
fn a_key_that_was_found_before_is_answered_without_a_call() {
    async fn twice(row: &Row, values: Lookup<'_, Values>) -> Result<bool, Failure> {
        let first = values.get(1).await?.unwrap();
        row.gate.wait(100 + row.id).await;
        let own = values.get(row.id).await?.unwrap();
        let again = values.get(1).await?.unwrap();
        Ok(std::ptr::eq(first, again) && (first.id, own.id) == (1, row.id))
    }
    let op = rows_plan(|b, row| {
        b.field(row, "same", Ty::BOOLEAN, twice);
    });
    let (drops, calls, gate) = (Drops::default(), Calls::default(), Arc::<Gate>::default());
    // The loader's own waits are not what this test is about.
    [1, 2, 3].into_iter().for_each(|key| gate.open(key));
    let data = Context::new().with(Values { drops: drops.clone(), calls: calls.clone(), gate: gate.clone() });
    let root = rows([1, 2, 3], &gate);
    let mut task = op.task(&root, &data);
    task.expect_parked();
    assert_eq!(calls.get(), [[1]]);
    // Row 1 asks only for what is known.
    for (row, expected) in [(1, vec![1]), (3, vec![1, 3])] {
        gate.open(100 + row);
        task.expect_parked();
        assert_eq!(calls.flat(), expected);
    }
    gate.open(102);
    check(&task.expect_done(), r#"{"rows":[{"same":true},{"same":true},{"same":true}]}"#, &[]);
    assert_eq!(calls.get(), [[1], [3], [2]]);
    assert_eq!(drops.get(), [1; 3]);
}

/// The first call asks for 1 and 2, the second for 3 and 4. A row waits for values of both.
#[test]
fn calls_that_return_out_of_order() {
    async fn both(row: &Row, values: Lookup<'_, Values>, cx: FieldCx<'_>) -> Result<i64, Failure> {
        let ran = cx.context::<Ran>();
        let first = values.get(row.id);
        let second = async {
            row.gate.wait(100).await;
            values.get(row.id + 2).await
        };
        let first = async {
            let value = first.await;
            ran.0.record(&[row.id]);
            value
        };
        let second = async {
            let value = second.await;
            ran.0.record(&[row.id + 2]);
            value
        };
        let (first, second) = futures::join!(first, second);
        Ok(first?.unwrap().id * 10 + second?.unwrap().id)
    }
    let op = rows_plan(|b, row| {
        b.field(row, "both", Ty::INT, both);
    });
    for (order, answered) in [([1, 3], [1, 2, 3, 4]), ([3, 1], [3, 4, 1, 2])] {
        let (drops, calls, gate, ran) = (Drops::default(), Calls::default(), Arc::<Gate>::default(), Ran::default());
        let data = Context::new().with(Values { drops: drops.clone(), calls: calls.clone(), gate: gate.clone() }).with(ran.clone());
        let root = rows([1, 2], &gate);
        let mut task = op.task(&root, &data);
        task.expect_parked();
        gate.open(100);
        task.expect_parked();
        assert_eq!(calls.get(), [[1, 2], [3, 4]]);
        gate.open(order[0]);
        task.expect_parked();
        assert_eq!(ran.0.flat(), answered[..2], "the call that returned is not waited for");
        gate.open(order[1]);
        check(&task.expect_done(), r#"{"rows":[{"both":13},{"both":24}]}"#, &[]);
        assert_eq!(ran.0.flat(), answered);
        assert_eq!(drops.get(), [1; 4]);
    }
}

/// Keys that were not found leave no value, so a value's index is not its key's.
#[test]
fn values_next_to_keys_without_one() {
    async fn name(row: &Row, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        Ok(users.get(row.id).await?.map(|user| user.name.clone()))
    }
    let op = rows_plan(|b, row| {
        b.field(row, "name", Ty::STRING, name);
    });
    let response = op.run_with(&rows([0, 5, -1, 6], &Arc::default()), &Context::new().with(UserById::default()));
    let expected = r#"{"rows":[{"name":null},{"name":"u5"},{"name":null},{"name":"u6"}]}"#;
    check(&response, expected, &[r#"lookup of -1 failed @ ["rows",2,"name"]"#]);
}

/// Each loader has a queue of its own, also if the types of keys and values are the same.
#[test]
fn two_loaders_used_through_get() {
    #[derive(Default)]
    struct Shouting(Calls);
    impl Loader for Shouting {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            self.0.record(keys);
            keys.iter().map(|&id| Loaded::Found(User { id, name: format!("U{id}!") })).collect()
        }
    }
    async fn names(row: &Row, users: Lookup<'_, UserById>, shouting: Lookup<'_, Shouting>) -> Result<String, Failure> {
        let user = users.get(row.id).await?.unwrap();
        let (loud, next) = futures::join!(shouting.get(row.id), users.get(row.id + 1));
        Ok(format!("{} {} {}", user.name, loud?.unwrap().name, next?.unwrap().name))
    }
    let op = rows_plan(|b, row| {
        b.field(row, "names", Ty::STRING, names);
    });
    let (users, shouting) = (UserById::default(), Shouting::default());
    let calls = [users.calls.clone(), shouting.0.clone()];
    let response = op.run_with(&rows([1, 2], &Arc::default()), &Context::new().with(users).with(shouting));
    check(&response, r#"{"rows":[{"names":"u1 U1! u2"},{"names":"u2 U2! u3"}]}"#, &[]);
    assert_eq!(calls.map(|calls| calls.get()), [vec![vec![1, 2], vec![3]], vec![vec![1, 2]]]);
}

// ---- What the queue holds ---------------------------------------------------------------

/// A key that is counted, as every copy of it is.
struct Key(i64, Token);

impl Key {
    fn new(id: i64, tally: &Tally) -> Self {
        Key(id, tally.token("key"))
    }
}

impl Clone for Key {
    fn clone(&self) -> Self {
        Key::new(self.0, &self.1.tally)
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

/// The waker of a poll that a resolver makes itself. The queue holds it until it is answered.
struct Counted(Waker, #[expect(dead_code, reason = "counts its drop")] Token);

impl Wake for Counted {
    fn wake(self: Arc<Self>) {
        self.0.wake_by_ref();
    }
}

struct Tallied {
    tally: Tally,
    gate: Arc<Gate>,
}

struct Found {
    id: i64,
    _token: Token,
}

/// The call whose first key is `k` waits on `k` with its values made.
impl Loader for Tallied {
    type Key = Key;
    type Value = Found;
    async fn load(&self, keys: &[Key]) -> Vec<Loaded<Found>> {
        let _token = self.tally.token("call");
        let found = keys.iter().map(|key| Loaded::Found(Found { id: key.0, _token: self.tally.token("value") })).collect();
        self.gate.wait(keys[0].0).await;
        found
    }
}

/// Keys, their copies, values, the call and the wakers left with the queue go when the
/// request does: before its first poll, while a first or a second call is out, or at its end.
/// With few keys, which are compared, and with many, which are hashed.
#[test]
fn a_request_dropped_with_a_call_in_flight_drops_everything_once() {
    async fn sum(row: &Row, found: Lookup<'_, Tallied>, cx: FieldCx<'_>) -> Result<i64, Failure> {
        let tally = &cx.context::<Tallied>().tally;
        let mut sum = 0;
        for id in [row.id, row.id + 100] {
            let mut get = pin!(found.get(Key::new(id, tally)));
            let value = poll_fn(|cx| {
                let waker = Waker::from(Arc::new(Counted(cx.waker().clone(), tally.token("waker"))));
                get.as_mut().poll(&mut task::Context::from_waker(&waker))
            });
            sum += value.await?.unwrap().id;
        }
        Ok(sum)
    }
    let op = rows_plan(|b, row| {
        let found = b.position::<Found>();
        b.field(row, "sum", Ty::INT, sum);
        b.field(row, "found", found.object(), |row: &Row, found: Lookup<Tallied>, cx: FieldCx<'_>| {
            found.one(Key::new(row.id, &cx.context::<Tallied>().tally))
        });
        b.field(found, "id", Ty::INT, |found: &Found| found.id);
    });
    for distinct in [2, 30] {
        for polls in 0..=3 {
            let (tally, gate) = (Tally::default(), Arc::<Gate>::default());
            let data = Context::new().with(Tallied { tally: tally.clone(), gate: gate.clone() });
            let root = rows((1..=distinct).chain(1..=distinct), &gate);
            let mut task = op.task(&root, &data);
            let mut response = None;
            for step in 0..polls {
                match step {
                    1 => gate.open(1),
                    2 => gate.open(101),
                    _ => {}
                }
                if let Poll::Ready(done) = task.settle() {
                    response = Some(done);
                }
            }
            assert_eq!(tally.made("value"), [0, 1, 2, 2][polls] * distinct as usize);
            assert_eq!(tally.made("call"), polls.min(2));
            assert_eq!(response.is_some(), polls == 3, "with {polls} polls");
            drop(task);
            if polls > 0 {
                assert!(tally.made("waker") > 0);
                tally.assert_each_dropped_once();
            }
            if let Some(response) = response {
                let row = |id| format!(r#"{{"sum":{},"found":{{"id":{id}}}}}"#, id * 2 + 100);
                let half = (1..=distinct).map(row).collect::<Vec<_>>().join(",");
                check(&response, &format!(r#"{{"rows":[{half},{half}]}}"#), &[]);
            }
            // Late events find nothing to wake.
            [1, 101].into_iter().for_each(|name| gate.open(name));
        }
    }
}
