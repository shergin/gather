//! What a loader's queue keeps: which keys it knows, where the results are, which row a loaded
//! object is at each position, and how long the keys of a call live.

mod kit;

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use kit::*;
use manifold::*;

/// One key per row. The rows of wave `n` come when the test opens `n`.
struct Row {
    key: i64,
}

struct Wave {
    number: i64,
    keys: Vec<i64>,
    gate: Arc<Gate>,
}

struct Root(Vec<Wave>);

impl Root {
    fn new(gate: &Arc<Gate>, waves: &[&[i64]]) -> Self {
        let wave = |(number, keys): (usize, &&[i64])| Wave { number: number as i64, keys: keys.to_vec(), gate: gate.clone() };
        Root(waves.iter().enumerate().map(wave).collect())
    }
}

async fn wave_rows(wave: &Wave) -> Vec<Row> {
    wave.gate.wait(wave.number).await;
    wave.keys.iter().map(|&key| Row { key }).collect()
}

/// `{ waves { rows { <fields> } } }`
fn waves_plan(fields: impl FnOnce(&mut OperationBuilder, At<Row>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, wave, row) = (b.position::<Root>(), b.position::<Wave>(), b.position::<Row>());
    b.field(query, "waves", wave.list(), by_ref(|root: &Root| &root.0[..]));
    b.field(wave, "rows", row.list(), wave_rows);
    fields(&mut b, row);
    Op::new(b, query)
}

/// Runs the request, letting the waves come one after another.
#[track_caller]
fn run_waves(op: &Op<Root>, context: &Context, waves: &[&[i64]]) -> (Response, Frames) {
    let (gate, frames) = (Arc::<Gate>::default(), Frames::default());
    let root = Root::new(&gate, waves);
    let mut request = Stepped::new(op.start(&root, Request::new(context).observer(&frames)));
    request.expect_parked();
    for wave in 0..waves.len() - 1 {
        gate.open(wave as i64);
        request.expect_parked();
    }
    gate.open(waves.len() as i64 - 1);
    let response = request.expect_done();
    drop(request);
    (response, frames)
}

/// The response in which `row` gives each row's fields.
fn waves_json(waves: &[&[i64]], row: impl Fn(i64) -> String) -> String {
    let wave = |keys: &&[i64]| format!(r#"{{"rows":[{}]}}"#, keys.iter().map(|&key| format!("{{{}}}", row(key))).collect::<Vec<_>>().join(","));
    format!(r#"{{"waves":[{}]}}"#, waves.iter().map(wave).collect::<Vec<_>>().join(","))
}

fn by_key<L: Loader<Key = i64>>(row: &Row, loads: Lookup<L>) -> Load<L> {
    loads.load(row.key)
}

async fn name_of(row: &Row, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    Ok(users.get(row.key).await?.map(|user| user.name.clone()))
}

/// A position for users whose effect says for which of them it ran.
fn user_position(b: &mut OperationBuilder) -> At<User> {
    let user = b.position::<User>();
    b.field(user, "hello", Ty::STRING, hello);
    user
}

fn users() -> (Context, Calls, Ran) {
    let (users, ran) = (UserById::default(), Ran::default());
    let calls = users.calls.clone();
    (Context::new().with(users).with(ran.clone()), calls, ran)
}

// ---- Which keys are known ---------------------------------------------------------------

/// Up to 16 keys are compared and more are hashed. A frame of data brings all its keys at
/// once, awaited keys come one by one: the same keys go to the loader either way.
#[test]
fn distinct_keys_on_both_sides_of_the_switch_to_hashing() {
    let as_data = waves_plan(|b, row| {
        let user = user_position(b);
        b.field(row, "user", user.object(), by_key::<UserById>);
    });
    let awaited = waves_plan(|b, row| _ = b.field(row, "name", Ty::STRING, name_of));
    for distinct in [16, 17] {
        let keys: Vec<i64> = (1..=distinct).rev().collect();
        let (context, calls, ran) = users();
        let (response, _) = run_waves(&as_data, &context, &[&keys]);
        check(&response, &waves_json(&[&keys], |key| format!(r#""user":{{"hello":"hi {key}"}}"#)), &[]);
        assert_eq!((calls.get(), ran.0.flat()), (vec![keys.clone()], keys.clone()));
        let (context, calls, _) = users();
        let (response, _) = run_waves(&awaited, &context, &[&keys]);
        check(&response, &waves_json(&[&keys], |key| format!(r#""name":"u{key}""#)), &[]);
        assert_eq!(calls.get(), [keys]);
    }
}

#[test]
fn many_rows_with_one_key_are_one_key_and_one_row() {
    let mut user = None;
    let op = waves_plan(|b, row| {
        let at = *user.insert(user_position(b));
        b.field(row, "user", at.object(), by_key::<UserById>);
    });
    let (context, calls, ran) = users();
    let (response, frames) = run_waves(&op, &context, &[&[7; 40]]);
    check(&response, &waves_json(&[&[7; 40]], |_| r#""user":{"hello":"hi 7"}"#.to_owned()), &[]);
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![7]], vec![7]));
    assert_eq!(frames.at(user.unwrap()), [1]);
}

/// Every wave asks for keys of the ones before it, as data and by awaiting, among new ones.
/// The number of keys known before a wave and the size of the wave decide whether they are
/// compared, or hashed from this wave on, or were hashed before.
#[test]
fn known_keys_are_found_whichever_form_asks_and_whenever() {
    /// Awaits the key itself if it is even, and the next one if it is odd.
    async fn name(row: &Row, users: Lookup<'_, UserById>) -> Result<String, Failure> {
        Ok(users.get(row.key + row.key % 2).await?.unwrap().name.clone())
    }
    let mut user = None;
    let op = waves_plan(|b, row| {
        let at = *user.insert(user_position(b));
        b.field(row, "user", at.object(), by_key::<UserById>);
        b.field(row, "name", Ty::STRING, name);
    });
    for sizes in [[1, 8, 14], [3, 20, 30], [16, 17, 40], [30, 31, 80], [40, 40, 41]] {
        let waves = sizes.map(|size| (1..=size).rev().chain(1..=size).collect::<Vec<i64>>());
        let waves = waves.each_ref().map(|keys| &keys[..]);
        let (context, calls, ran) = users();
        let (response, frames) = run_waves(&op, &context, &waves);
        check(&response, &waves_json(&waves, |key| format!(r#""user":{{"hello":"hi {key}"}},"name":"u{}""#, key + key % 2)), &[]);
        let last = sizes[2] + sizes[2] % 2;
        assert_eq!(sorted(calls.flat()), (1..=last).collect::<Vec<_>>(), "every key is sent once");
        // A user that was only awaited so far is not a row.
        assert_eq!(sorted(ran.0.flat()), (1..=sizes[2]).collect::<Vec<_>>());
        assert_eq!(frames.at(user.unwrap()).iter().sum::<usize>(), sizes[2] as usize);
    }
}

/// How often a key of `Counting` was hashed.
static HASHED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, PartialEq, Eq)]
struct CountedKey(i64);

impl Hash for CountedKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        HASHED.fetch_add(1, Relaxed);
        self.0.hash(state);
    }
}

struct Counting;

impl Loader for Counting {
    type Key = CountedKey;
    type Value = i64;
    async fn load(&self, keys: &[CountedKey]) -> Vec<Loaded<i64>> {
        keys.iter().map(|key| Loaded::Found(key.0)).collect()
    }
}

/// A frame's keys are hashed once each, known or new, and only if there are many.
#[test]
fn a_key_is_hashed_once() {
    let op = waves_plan(|b, row| {
        let value = b.position::<i64>();
        b.field(row, "value", value.object(), |row: &Row, values: Lookup<Counting>| values.load(CountedKey(row.key)));
        b.field(value, "id", Ty::INT, |value: &i64| *value);
    });
    let distinct: Vec<i64> = (0..300).collect();
    for (keys, hashed) in [(&distinct[..10], 0), (&distinct[..], 300), (&[5; 300][..], 300)] {
        HASHED.store(0, Relaxed);
        let (response, _) = run_waves(&op, &Context::new().with(Counting), &[keys]);
        check(&response, &waves_json(&[keys], |key| format!(r#""value":{{"id":{key}}}"#)), &[]);
        assert_eq!(HASHED.load(Relaxed), hashed, "for {} rows", keys.len());
    }
}

// ---- Where the results are --------------------------------------------------------------

struct Placed {
    id: i64,
}

/// Notes where the values are that it returns, by id.
#[derive(Clone, Default)]
struct PlacedById(Arc<Mutex<Vec<(i64, usize)>>>);

impl Loader for PlacedById {
    type Key = i64;
    type Value = Placed;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<Placed>> {
        let mut results = Vec::with_capacity(keys.len() + 3);
        results.extend(keys.iter().map(|&id| if id == 0 { Loaded::Missing } else { Loaded::Found(Placed { id }) }));
        let mut places = self.0.lock().unwrap();
        for result in &results {
            if let Loaded::Found(placed) = result {
                places.push((placed.id, address(placed)));
            }
        }
        results
    }
}

fn address(placed: &Placed) -> usize {
    std::ptr::from_ref(placed).addr()
}

/// No value is moved: a field below it and a resolver that awaits it are lent the value where
/// the loader put it, also in later waves.
#[test]
fn loaded_values_stay_where_the_loader_put_them() {
    async fn awaited(row: &Row, placed: Lookup<'_, PlacedById>) -> Result<Option<String>, Failure> {
        Ok(placed.get(row.key).await?.map(|placed| address(placed).to_string()))
    }
    let op = waves_plan(|b, row| {
        let placed = b.position::<Placed>();
        b.field(row, "placed", placed.object(), by_key::<PlacedById>);
        b.field(row, "awaited", Ty::STRING, awaited);
        b.field(placed, "pure", Ty::STRING, |placed: &Placed| address(placed).to_string());
        b.field(placed, "effect", Ty::STRING, async |placed: &Placed| address(placed).to_string());
    });
    let waves: [&[i64]; 3] = [&[1, 0, 2, 1], &[2, 3], &[4, 1, 3]];
    let loader = PlacedById::default();
    let (response, _) = run_waves(&op, &Context::new().with(loader.clone()), &waves);
    let places = loader.0.lock().unwrap().clone();
    assert_eq!(places.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1, 2, 3, 4]);
    let expected = waves_json(&waves, |key| match places.iter().find(|(id, _)| *id == key) {
        Some((_, at)) => format!(r#""placed":{{"pure":"{at}","effect":"{at}"}},"awaited":"{at}""#),
        None => r#""placed":null,"awaited":null"#.to_owned(),
    });
    check(&response, &expected, &[]);
}

// ---- Which row an object is -------------------------------------------------------------

/// One loader, whose objects go to three positions. At each an object is one row, shared by
/// the parents of every wave, whichever position is the first to get an object. In a later
/// wave a position gets objects that only the others had, and new ones.
#[test]
fn an_object_is_one_row_at_every_position_it_goes_to() {
    const NAMES: [&str; 3] = ["a", "b", "c"];
    // A row asks at position `n` if this holds, so that the first use of each differs.
    fn asks(position: i64, first: i64, key: i64) -> bool {
        (key + position + first) % 3 != 0
    }
    for first in 0..3 {
        for reversed in [false, true] {
            let mut positions = Vec::new();
            let mut order = [0, 1, 2];
            if reversed {
                order.reverse();
            }
            let op = waves_plan(|b, row| {
                for position in order {
                    let user = user_position(b);
                    positions.push(user);
                    let resolver = move |row: &Row, users: Lookup<UserById>| if asks(position, first, row.key) { users.load(row.key) } else { users.none() };
                    b.field(row, NAMES[position as usize], user.object(), resolver);
                }
            });
            // The last wave's keys are numbered past what the positions had room for.
            let waves: [&[i64]; 4] = [&[1, 1], &[2, 1, 2, 3], &(1..=40).collect::<Vec<_>>(), &[40, 3, 41, 1, 41]];
            let (context, _, ran) = users();
            let (response, frames) = run_waves(&op, &context, &waves);
            let expected = waves_json(&waves, |key| {
                let field = |position: i64| match asks(position, first, key) {
                    true => format!(r#""{}":{{"hello":"hi {key}"}}"#, NAMES[position as usize]),
                    false => format!(r#""{}":null"#, NAMES[position as usize]),
                };
                order.map(field).join(",")
            });
            check(&response, &expected, &[]);
            let mut rows = Vec::new();
            for (position, at) in order.into_iter().zip(&positions) {
                let keys: Vec<i64> = (1..=41).filter(|&key| asks(position, first, key)).collect();
                assert_eq!(frames.at(*at).iter().sum::<usize>(), keys.len());
                rows.extend(keys);
            }
            assert_eq!(sorted(ran.0.flat()), sorted(rows), "an effect ran twice for one object");
        }
    }
}

const EVEN: ObjectId = ObjectId(0);
const ODD: ObjectId = ObjectId(1);
const NEGATIVE: ObjectId = ObjectId(2);

struct Number(i64);

impl Typed for Number {
    fn object(&self) -> ObjectId {
        match self.0 {
            ..0 => NEGATIVE,
            n if n % 2 == 0 => EVEN,
            _ => ODD,
        }
    }
}

struct Numbers(Calls);

impl Loader for Numbers {
    type Key = i64;
    type Value = Number;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<Number>> {
        self.0.record(keys);
        keys.iter().map(|&key| Loaded::Found(Number(key))).collect()
    }
}

/// A field of an abstract type sends each object to the position of its type, where it is one
/// row. An object of a type that has no position fails every parent that asked for it.
#[test]
fn an_abstract_field_sends_objects_to_the_position_of_their_type() {
    async fn effect(number: &Number, cx: FieldCx<'_>) -> i64 {
        cx.context::<Ran>().0.record(&[number.0]);
        number.0
    }
    for waves in [[&[1, 2, 1, 4][..], &[2, 3, 4, 1]], [&[2, 4, 2, 1], &[1, 6, 3, 2]]] {
        let mut positions = None;
        let op = waves_plan(|b, row| {
            let (even, odd) = (b.position_of::<Number>(EVEN), b.position_of::<Number>(ODD));
            b.field(even, "even", Ty::INT, effect);
            b.field(odd, "odd", Ty::INT, effect);
            b.field(row, "number", any_of([even, odd]), by_key::<Numbers>);
            positions = Some([even, odd]);
        });
        let (calls, ran) = (Calls::default(), Ran::default());
        let context = Context::new().with(Numbers(calls.clone())).with(ran.clone());
        let (response, frames) = run_waves(&op, &context, &waves);
        let number = |key| format!(r#""number":{{"{}":{key}}}"#, if key % 2 == 0 { "even" } else { "odd" });
        check(&response, &waves_json(&waves, number), &[]);
        let distinct = |rest| {
            let mut keys = sorted(waves.concat().into_iter().filter(|key| key % 2 == rest).collect());
            keys.dedup();
            keys
        };
        assert_eq!(positions.unwrap().map(|at| frames.at(at).iter().sum::<usize>()), [distinct(0).len(), distinct(1).len()]);
        assert_eq!(sorted(ran.0.flat()), sorted([distinct(0), distinct(1)].concat()));
        assert_eq!(sorted(calls.flat()), sorted(ran.0.flat()));

        let (response, _) = run_waves(&op, &context, &[&[-1, 1, -1]]);
        let expected = r#"{"waves":[{"rows":[{"number":null},{"number":{"odd":1}},{"number":null}]}]}"#;
        let error = |row| format!(r#"an object of type 2 is not a possible type of field `number` @ ["waves",0,"rows",{row},"number"]"#);
        check(&response, expected, &[&error(0), &error(2)]);
    }
}

// ---- Lists of them ----------------------------------------------------------------------

/// Under key `k`, `k` users from `100 * k` on. Key 0 is missing, and a negative one fails.
struct Members<const SHARED: bool>(Calls);

impl<const SHARED: bool> Loader for Members<SHARED> {
    type Key = i64;
    type Value = Vec<User>;
    const SHARED: bool = SHARED;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<Vec<User>>> {
        self.0.record(keys);
        let find = |&key: &i64| match key {
            0 => Loaded::Missing,
            ..0 => Loaded::Failed(format!("no members of {key}").into()),
            _ => Loaded::Found(members(key).map(|id| User { id, name: String::new() }).collect()),
        };
        keys.iter().map(find).collect()
    }
}

fn members(key: i64) -> std::ops::Range<i64> {
    100 * key..100 * key + key
}

/// The members of each row's key as JSON.
fn members_json(name: &str, key: i64) -> String {
    format!(r#""{name}":[{}]"#, members(key).map(|id| format!(r#"{{"hello":"hi {id}"}}"#)).collect::<Vec<_>>().join(","))
}

/// The members of these keys, each key once.
fn members_of(keys: &[i64]) -> Vec<i64> {
    let mut keys = sorted(keys.to_vec());
    keys.dedup();
    keys.into_iter().flat_map(members).collect()
}

/// Rows with one key share the list that was found for it, in one frame and in later ones. Two fields
/// that send their objects to one position share it too, though one of them may be null and the other
/// may not. So an effect below runs once for each object of the list. A third field has a position of
/// its own, where it runs once more for each.
#[test]
fn a_list_is_shared_by_every_row_with_its_key() {
    let mut positions = None;
    let op = waves_plan(|b, row| {
        let (user, own) = (user_position(b), user_position(b));
        b.field(row, "a", user.object().non_null().list().non_null(), by_key::<Members<true>>);
        b.field(row, "b", user.object().non_null().list(), by_key::<Members<true>>);
        b.field(row, "c", own.object().non_null().list(), by_key::<Members<true>>);
        positions = Some([user, own]);
    });
    let waves: [&[i64]; 3] = [&[2, 1, 2, 0], &[1, 3, 0], &[3, 2, 4, 4]];
    let (calls, ran) = (Calls::default(), Ran::default());
    let (response, frames) = run_waves(&op, &Context::new().with(Members::<true>(calls.clone())).with(ran.clone()), &waves);
    check(&response, &waves_json(&waves, |key| ["a", "b", "c"].map(|name| members_json(name, key)).join(",")), &[]);
    assert_eq!(calls.get(), [vec![2, 1, 0], vec![3], vec![4]]);
    let once = members_of(&waves.concat());
    assert_eq!(sorted(ran.0.flat()), sorted([&once[..], &once].concat()));
    // The frames are of the objects that came with a wave, and of none that were there.
    for position in positions.unwrap() {
        assert_eq!(frames.at(position), [3, 3, 4]);
    }
}

/// If the loader is not shared, neither is what it finds: each row has a list of its own.
#[test]
fn a_list_of_a_loader_that_is_not_shared_is_not_either() {
    let op = waves_plan(|b, row| {
        let user = user_position(b);
        b.field(row, "a", user.list(), by_key::<Members<false>>);
    });
    let waves: [&[i64]; 2] = [&[2, 1, 2], &[2]];
    let (calls, ran) = (Calls::default(), Ran::default());
    let (response, _) = run_waves(&op, &Context::new().with(Members::<false>(calls.clone())).with(ran.clone()), &waves);
    check(&response, &waves_json(&waves, |key| members_json("a", key)), &[]);
    assert_eq!(calls.get(), [vec![2, 1, 2], vec![2]]);
    assert_eq!(ran.0.flat(), [200, 201, 100, 200, 201, 200, 201]);
}

/// What was found stays shared whatever it is: nothing at all, and a failure, which each row has with
/// its own path.
#[test]
fn a_list_that_is_not_found_is_shared_as_well() {
    let op = waves_plan(|b, row| {
        let user = user_position(b);
        b.field(row, "a", user.list(), by_key::<Members<true>>);
    });
    let waves: [&[i64]; 2] = [&[-1, 0, -1], &[0, -1]];
    let (calls, ran) = (Calls::default(), Ran::default());
    let (response, _) = run_waves(&op, &Context::new().with(Members::<true>(calls.clone())).with(ran.clone()), &waves);
    let error = |wave: usize, row: usize| format!(r#"no members of -1 @ ["waves",{wave},"rows",{row},"a"]"#);
    let errors = [error(0, 0), error(0, 2), error(1, 1)];
    check(&response, &waves_json(&waves, |key| if key == 0 { r#""a":[]"#.to_owned() } else { r#""a":null"#.to_owned() }), &errors.each_ref().map(String::as_str));
    assert_eq!((calls.get(), ran.0.flat()), (vec![vec![-1, 0]], vec![]));
}

/// A list of an abstract type, whose objects lie at two positions, and lists of lists of them.
#[test]
fn lists_of_an_abstract_type_are_shared() {
    async fn effect(number: &Number, cx: FieldCx<'_>) -> i64 {
        cx.context::<Ran>().0.record(&[number.0]);
        number.0
    }
    /// Under key `k`, the lists `[k]` and `[k + 1, k + 2]`.
    struct Lists;
    impl Loader for Lists {
        type Key = i64;
        type Value = Vec<Vec<Number>>;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Vec<Vec<Number>>>> {
            keys.iter().map(|&key| Loaded::Found(vec![vec![Number(key)], vec![Number(key + 1), Number(key + 2)]])).collect()
        }
    }
    let op = waves_plan(|b, row| {
        let (even, odd) = (b.position_of::<Number>(EVEN), b.position_of::<Number>(ODD));
        b.field(even, "even", Ty::INT, effect);
        b.field(odd, "odd", Ty::INT, effect);
        b.field(row, "lists", any_of([even, odd]).list().list(), by_key::<Lists>);
    });
    let waves: [&[i64]; 2] = [&[1, 10, 1], &[10, 1]];
    let ran = Ran::default();
    let (response, _) = run_waves(&op, &Context::new().with(Lists).with(ran.clone()), &waves);
    let number = |id: i64| format!(r#"{{"{}":{id}}}"#, if id % 2 == 0 { "even" } else { "odd" });
    check(&response, &waves_json(&waves, |key| format!(r#""lists":[[{}],[{},{}]]"#, number(key), number(key + 1), number(key + 2))), &[]);
    assert_eq!(sorted(ran.0.flat()), [1, 2, 3, 10, 11, 12]);
}

// ---- Fields that are not alike ----------------------------------------------------------

/// Finds the key itself, and nothing for a negative one.
struct Itself(Calls);

impl Loader for Itself {
    type Key = i64;
    type Value = i64;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<i64>> {
        self.0.record(keys);
        keys.iter().map(|&key| if key < 0 { Loaded::Missing } else { Loaded::Found(key) }).collect()
    }
}

/// One loader at fields of several types, each of which encodes what was found in its own way. None is
/// given what another has, whichever is the first to ask, also in later frames.
#[test]
fn fields_of_several_types_with_one_loader() {
    type Written = fn(i64) -> String;
    let fields: [(&str, Ty, Written); 4] = [
        ("int", Ty::INT, |key| if key < 0 { "null".into() } else { key.to_string() }),
        ("id", Ty::ID, |key| if key < 0 { "null".into() } else { format!(r#""{key}""#) }),
        ("float", Ty::FLOAT, |key| if key < 0 { "null".into() } else { key.to_string() }),
        ("other", Ty::INT, |key| if key < 0 { "null".into() } else { key.to_string() }),
    ];
    for first in 0..fields.len() {
        let mut order = fields;
        order.rotate_left(first);
        let op = waves_plan(|b, row| {
            for (name, ty, _) in order {
                b.field(row, name, ty, by_key::<Itself>);
            }
        });
        let waves: [&[i64]; 3] = [&[5, 6, 5], &[-1, 5], &[7, -1, 6]];
        let calls = Calls::default();
        let (response, _) = run_waves(&op, &Context::new().with(Itself(calls.clone())), &waves);
        check(&response, &waves_json(&waves, |key| order.map(|(name, _, written)| format!(r#""{name}":{}"#, written(key))).join(",")), &[]);
        assert_eq!(calls.get(), [vec![5, 6], vec![-1], vec![7]]);
    }
}

/// A leaf that may be null and one that may not: what is nothing for the one is an error for the other,
/// whichever is first.
#[test]
fn a_leaf_that_may_not_be_null_beside_one_that_may() {
    for must_first in [false, true] {
        let op = waves_plan(|b, row| {
            // Each row may be null, and is where `must` is.
            let order = if must_first { ["must", "may"] } else { ["may", "must"] };
            for name in order {
                b.field(row, name, if name == "must" { Ty::INT.non_null() } else { Ty::INT }, by_key::<Itself>);
            }
        });
        let (response, _) = run_waves(&op, &Context::new().with(Itself(Calls::default())), &[&[-1, 3], &[3, -1]]);
        let three = if must_first { r#"{"must":3,"may":3}"# } else { r#"{"may":3,"must":3}"# };
        let error = |wave: usize, row: usize| format!(r#"a non-null field resolved to null @ ["waves",{wave},"rows",{row},"must"]"#);
        check(&response, &format!(r#"{{"waves":[{{"rows":[null,{three}]}},{{"rows":[{three},null]}}]}}"#), &[&error(0, 0), &error(1, 1)]);
    }
}

// ---- Room for what is found -------------------------------------------------------------

/// Five rows, and two lists that they share: the objects of a list are counted once, however many
/// rows have it. With room for one fewer the second list is not taken, and its rows are fields that the
/// request did not get to. The last row still has the first list, which takes no more room.
#[test]
fn a_shared_list_takes_room_once() {
    let op = waves_plan(|b, row| {
        let user = b.position::<User>();
        b.field(user, "id", Ty::INT, user_id);
        b.field(row, "a", user.list(), by_key::<Members<true>>);
    });
    let gate = Arc::<Gate>::default();
    gate.open(0);
    let root = Root::new(&gate, &[&[2, 2, 1, 1, 2]]);
    let context = Context::new().with(Members::<true>(Calls::default()));
    let list = |ids: &[i64]| format!(r#"{{"a":[{}]}}"#, ids.iter().map(|id| format!(r#"{{"id":{id}}}"#)).collect::<Vec<_>>().join(","));
    let (two, one) = (list(&[200, 201]), list(&[100]));
    // The wave, its five rows, and the three objects.
    for (objects, fits) in [(9, true), (8, false)] {
        let response = block_on(op.start(&root, Request::new(&context).budget(Budget { objects, ..Budget::UNLIMITED })));
        let one = if fits { one.as_str() } else { r#"{"a":null}"# };
        let error = |row: usize| format!(r#"field `a` was not resolved: the request had gathered as many objects as its budget allows @ ["waves",0,"rows",{row},"a"]"#);
        let errors = if fits { vec![] } else { vec![error(2), error(3)] };
        check(&response, &format!(r#"{{"waves":[{{"rows":[{two},{two},{one},{one},{two}]}}]}}"#), &errors.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(response.cut, (!fits).then_some(Cut::Objects));
    }
}

// ---- A call that went wrong -------------------------------------------------------------

/// The mistake is that of one call: the keys of the calls before and after it have their
/// objects, and its own keys fail again whoever asks again.
#[test]
fn a_wrong_number_of_results_is_the_mistake_of_one_call() {
    /// Returns nothing for a call whose first key is 3.
    struct Loses(Calls);
    impl Loader for Loses {
        type Key = i64;
        type Value = User;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            self.0.record(keys);
            if keys[0] == 3 { vec![] } else { keys.iter().map(|&key| find_user(key)).collect() }
        }
    }
    async fn name(row: &Row, users: Lookup<'_, Loses>) -> Result<String, Failure> {
        Ok(users.get(row.key).await?.unwrap().name.clone())
    }
    let op = waves_plan(|b, row| {
        let user = user_position(b);
        b.field(row, "user", user.object(), by_key::<Loses>);
        b.field(row, "name", Ty::STRING, name);
    });
    let (calls, ran) = (Calls::default(), Ran::default());
    let context = Context::new().with(Loses(calls.clone())).with(ran.clone());
    let waves: [&[i64]; 4] = [&[1, 2], &[2, 3, 4, 1], &[5, 3, 1], &[4, 5, 6]];
    let (response, _) = run_waves(&op, &context, &waves);
    let lost = |key| key == 3 || key == 4;
    let expected = waves_json(&waves, |key| match lost(key) {
        true => r#""user":null,"name":null"#.to_owned(),
        false => format!(r#""user":{{"hello":"hi {key}"}},"name":"u{key}""#),
    });
    let mut errors = Vec::new();
    for (wave, keys) in waves.iter().enumerate() {
        for (row, _) in keys.iter().enumerate().filter(|(_, key)| lost(**key)) {
            for field in ["user", "name"] {
                errors.push(format!(r#"loader `{}` returned 0 results for 2 keys @ ["waves",{wave},"rows",{row},"{field}"]"#, std::any::type_name::<Loses>()));
            }
        }
    }
    check(&response, &expected, &errors.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake));
    assert_eq!(calls.get(), [[1, 2].to_vec(), vec![3, 4], vec![5], vec![6]]);
    assert_eq!(ran.0.flat(), [1, 2, 5, 6]);
}

// ---- How long the keys of a call live ---------------------------------------------------

/// A key that knows its number among all the keys and copies of keys that were made.
struct Key {
    id: i64,
    number: usize,
    drops: Drops,
}

/// How often each key was dropped.
#[derive(Clone, Default)]
struct Drops(Arc<Mutex<Vec<u32>>>);

impl Drops {
    fn key(&self, id: i64) -> Key {
        let mut drops = self.0.lock().unwrap();
        drops.push(0);
        Key { id, number: drops.len() - 1, drops: self.clone() }
    }

    /// How many keys there are now.
    fn alive(&self) -> usize {
        self.0.lock().unwrap().iter().filter(|&&drops| drops == 0).count()
    }

    fn of(&self, numbers: &[usize]) -> Vec<u32> {
        let drops = self.0.lock().unwrap();
        numbers.iter().map(|&number| drops[number]).collect()
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.drops.0.lock().unwrap()[self.number] += 1;
    }
}

impl Clone for Key {
    fn clone(&self) -> Self {
        self.drops.key(self.id)
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// Notes the numbers of the keys it is given. The call whose first key is `k` waits on `k`.
#[derive(Clone, Default)]
struct Keyed {
    given: Arc<Mutex<Vec<Vec<usize>>>>,
    drops: Drops,
    gate: Arc<Gate>,
}

impl Loader for Keyed {
    type Key = Key;
    type Value = i64;
    async fn load(&self, keys: &[Key]) -> Vec<Loaded<i64>> {
        self.given.lock().unwrap().push(keys.iter().map(|key| key.number).collect());
        self.gate.wait(keys[0].id).await;
        keys.iter().map(|key| Loaded::Found(key.id)).collect()
    }
}

/// How a request ends whose second call is out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Answered,
    Stopped,
    Dropped,
}

/// The keys that a call is given are its own. They go when it returns, while the request goes
/// on, or with the request that is stopped or dropped before that.
#[test]
fn the_keys_of_a_call_go_with_the_call() {
    let op = waves_plan(|b, row| {
        let value = b.position::<i64>();
        b.field(row, "value", value.object(), |row: &Row, values: Lookup<Keyed>, cx: FieldCx<'_>| values.load(cx.context::<Keyed>().drops.key(row.key)));
        b.field(value, "id", Ty::INT, |value: &i64| *value);
    });
    for size in [3, 30] {
        for end in [End::Answered, End::Stopped, End::Dropped] {
            let (loader, waves) = (Keyed::default(), Arc::<Gate>::default());
            let context = Context::new().with(loader.clone());
            let (one, two): (Vec<i64>, Vec<i64>) = ((1..=size).chain(1..=size).collect(), (1..=size * 2).collect());
            let (root, stop) = (Root::new(&waves, &[&one, &two]), Stop::new());
            let mut request = Stepped::new(op.start(&root, Request::new(&context).stop(&stop)));
            request.expect_parked();
            waves.open(0);
            request.expect_parked();
            let given = |call: usize| loader.given.lock().unwrap()[call].clone();
            let (first, once) = (given(0), vec![1; size as usize]);
            assert_eq!(first.len(), size as usize);
            assert_eq!(loader.drops.of(&first), vec![0; size as usize], "the call is out");
            loader.gate.open(1);
            request.expect_parked();
            assert_eq!(loader.drops.of(&first), once, "the call has returned");
            // What is left is what the queue knows its keys by: a list, and an index of many.
            assert!(loader.drops.alive() <= 2 * size as usize, "{} copies of {size} keys", loader.drops.alive());
            waves.open(1);
            request.expect_parked();
            let second = given(1);
            assert_eq!(loader.drops.of(&second), vec![0; size as usize], "the call is out");
            match end {
                End::Answered => loader.gate.open(size + 1),
                End::Stopped => stop.now(),
                End::Dropped => {}
            }
            if end != End::Dropped {
                let response = request.expect_done();
                assert_eq!(response.cut, (end == End::Stopped).then_some(Cut::Stop));
                assert_eq!(response.errors.len(), if end == End::Stopped { size as usize } else { 0 });
            }
            drop(request);
            // These, and every other copy that was made.
            assert!(loader.drops.0.lock().unwrap().iter().all(|&drops| drops == 1), "{size} keys, {end:?}");
        }
    }
}
