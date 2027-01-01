//! What the checker's models cannot say about loads: in a model an object has one position, and
//! here the objects of one loader appear at two, with different fields.

use std::future::{Future, ready};
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::engine::{Context, Cut, ErrorKind, ObjectId};
use manifold::{Budget, Failure, FieldCx, Load, Loaded, Loader, Lookup, Operation, Request, Response, Ty, Typed, any_of};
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

/// Finds two items under every key, and nothing between them.
struct Pairs;

impl Loader for Pairs {
    type Key = usize;
    type Value = Vec<Option<Item>>;

    async fn load(&self, keys: &[usize]) -> Vec<Loaded<Vec<Option<Item>>>> {
        keys.iter().map(|key| Loaded::Found(vec![Some(Item { id: *key }), None, Some(Item { id: key + 1 })])).collect()
    }
}

/// How many items the effect below a list was given, a context value.
#[derive(Default)]
struct Seen(Mutex<Vec<usize>>);

/// `{ one { id } other { id } }`: two fields of one key, whose items go to one position. Fields that differ in
/// whether the list may be null have one list together. Those that differ in whether an item may have
/// one each, and the null is an error at one of them only.
#[test]
fn a_list_is_shared_by_fields_that_are_alike() {
    fn pair(_: &Root, pairs: Lookup<Pairs>) -> Load<Pairs> {
        pairs.load(1)
    }
    async fn id(items: Vec<&Item>, cx: FieldCx<'_>) -> Vec<i64> {
        cx.context::<Seen>().0.lock().unwrap().push(items.len());
        items.iter().map(|item| item.id as i64).collect()
    }
    let list = r#"[{"id":1},null,{"id":2}]"#;
    for (strict, seen, data) in [(false, 2, format!(r#"{{"one":{list},"other":{list}}}"#)), (true, 4, format!(r#"{{"one":{list},"other":null}}"#))] {
        let mut b = Operation::builder();
        let (root, item) = (b.position::<Root>(), b.position::<Item>());
        b.field(root, "one", item.list(), pair);
        if strict {
            b.field(root, "other", item.object().non_null().list(), pair);
        } else {
            b.field(root, "other", item.list().non_null(), pair);
        }
        b.field(item, "id", Ty::INT, id);
        let (operation, context) = (b.build(), Context::new().with(Pairs).with(Seen::default()));
        let response = now(operation.execute(root, &Root(vec![]), Request::new(&context)));
        assert_eq!((std::str::from_utf8(&response.data).unwrap(), response.errors.len()), (&*data, usize::from(strict)));
        assert_eq!(*context.get::<Seen>().unwrap().0.lock().unwrap(), [seen]);
    }
}

/// An item says of which object type it is.
impl Typed for Item {
    fn object(&self) -> ObjectId {
        ObjectId(self.id as u32)
    }
}

/// `{ one { id } other { id } }` again, with one item of an abstract type under the key of both fields. That they
/// name the positions of its object types in another order makes no difference to where the item goes.
#[test]
#[ignore = "`Frame::alike` compares the positions of two fields in the order in which they were given to the plan"]
fn the_order_of_object_types_does_not_keep_fields_from_sharing() {
    fn item(_: &Root, items: Lookup<Items>) -> Load<Items> {
        items.load(1)
    }
    async fn id(items: Vec<&Item>, cx: FieldCx<'_>) -> Vec<i64> {
        cx.context::<Seen>().0.lock().unwrap().push(items.len());
        items.iter().map(|item| item.id as i64).collect()
    }
    for swapped in [false, true] {
        let mut b = Operation::builder();
        let (root, [first, second]) = (b.position::<Root>(), [1, 2].map(|object| b.position_of::<Item>(ObjectId(object))));
        b.field(root, "one", any_of([first, second]), item);
        b.field(root, "other", any_of(if swapped { [second, first] } else { [first, second] }), item);
        b.field(first, "id", Ty::INT, id);
        let (operation, context) = (b.build(), Context::new().with(Items::default()).with(Seen::default()));
        let response = now(operation.execute(root, &Root(vec![]), Request::new(&context)));
        assert_eq!(std::str::from_utf8(&response.data).unwrap(), r#"{"one":{"id":1},"other":{"id":1}}"#);
        assert_eq!(*context.get::<Seen>().unwrap().0.lock().unwrap(), [1], "in another order: {swapped}");
    }
}
