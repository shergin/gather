//! What the checker's models cannot say about loads: in a model an object has one position, and
//! here the objects of one loader appear at two, with different fields.

use std::future::{Future, ready};
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::engine::{Context, Cut, ErrorKind};
use manifold::{Budget, Failure, Load, Loaded, Loader, Lookup, Operation, Request, Response, Ty};
use manifold_check::choices::Rng;
use manifold_check::json::{Value, parse};

struct Item {
    id: usize,
}

/// Two keys, one for each field of loads.
struct Row {
    left: usize,
    right: usize,
}

struct Root(Vec<Row>);

/// Knows the keys that are not multiples of 5.
#[derive(Default)]
struct Items(Mutex<Vec<Vec<usize>>>);

impl Loader for Items {
    type Key = usize;
    type Value = Item;

    fn load<'a>(&'a self, keys: &'a [usize]) -> impl Future<Output = Vec<Loaded<Item>>> + Send + 'a {
        self.0.lock().unwrap().push(keys.to_vec());
        ready(keys.iter().map(|&id| if id % 5 == 0 { Loaded::Missing } else { Loaded::Found(Item { id }) }).collect())
    }
}

fn now(future: impl Future<Output = Response>) -> Response {
    match pin!(future).poll(&mut TaskContext::from_waker(Waker::noop())) {
        Poll::Ready(response) => response,
        Poll::Pending => panic!("nothing has to wait"),
    }
}

/// `{ rows { left { id } right { twice } } }`, with random keys: few or many, so that the loader's
/// queue compares them or hashes them.
#[test]
fn one_loader_feeds_two_positions() {
    let mut b = Operation::builder();
    let (root, row, left, right) = (b.position::<Root>(), b.position::<Row>(), b.position::<Item>(), b.position::<Item>());
    b.field(root, "rows", row.list(), |root: &Root| -> Vec<Row> { root.0.iter().map(|row| Row { ..*row }).collect() });
    b.field(row, "left", left.object(), |row: &Row, items: Lookup<Items>| -> Load<Items> { items.load(row.left) });
    b.field(row, "right", right.object(), |row: &Row, items: Lookup<Items>| -> Load<Items> { items.load(row.right) });
    b.field(left, "id", Ty::INT, async |item: &Item| item.id as i64);
    b.field(right, "twice", Ty::INT, |item: &Item| 2 * item.id as i64);
    let operation = b.build();
    let mut rng = Rng::new(1);
    for _ in 0..if cfg!(miri) { 5 } else { 500 } {
        let keys = 1 + rng.below(30);
        let rows: Vec<Row> = (0..rng.below(40)).map(|_| Row { left: rng.below(keys), right: rng.below(keys) }).collect();
        let object = |id: usize, key: &str, value: usize| if id.is_multiple_of(5) { Value::Null } else { Value::Object(vec![(key.into(), Value::Int(value as i64))]) };
        let expected = rows.iter().map(|row| Value::Object(vec![("left".into(), object(row.left, "id", row.left)), ("right".into(), object(row.right, "twice", 2 * row.right))]));
        let expected = Value::Object(vec![("rows".into(), Value::List(expected.collect()))]);
        let mut asked: Vec<usize> = rows.iter().flat_map(|row| [row.left, row.right]).collect();
        let context = Context::new().with(Items::default());
        let response = now(operation.execute(root, &Root(rows), Request::new(&context)));
        assert_eq!(parse(&response.data), Ok(expected));
        assert!(response.errors.is_empty());
        // One call, with every key once.
        let mut calls = context.get::<Items>().unwrap().0.lock().unwrap().clone();
        calls.iter_mut().for_each(|keys| keys.sort_unstable());
        asked.sort_unstable();
        asked.dedup();
        assert_eq!(calls, if asked.is_empty() { vec![] } else { vec![asked] });
    }
}

struct Costly;

impl Loader for Costly {
    type Key = usize;
    type Value = Item;
    const COST: u32 = 1;

    async fn load(&self, _: &[usize]) -> Vec<Loaded<Item>> {
        panic!("the request has not the points for a call")
    }
}

/// A resolver waits for a key that is never sent, so nothing would wake the request: it has to be ready
/// in the poll in which the call was refused.
#[test]
fn a_request_is_ready_when_the_call_that_a_resolver_awaits_is_refused() {
    let mut b = Operation::builder();
    let root = b.position::<Root>();
    b.field(root, "id", Ty::INT, async |_: &Root, items: Lookup<'_, Costly>| -> Result<Option<i64>, Failure> { Ok(items.get(1).await?.map(|item| item.id as i64)) });
    let operation = b.build();
    let context = Context::new().with(Costly);
    let request = Request::new(&context).budget(Budget { points: 0, ..Budget::UNLIMITED });
    let response = now(operation.execute(root, &Root(vec![]), request));
    assert_eq!((response.data.as_slice(), response.cut, response.spent), (&br#"{"id":null}"#[..], Some(Cut::Points), 0));
    assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Cut]);
}
