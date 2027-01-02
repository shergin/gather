//! `Loaded::one_by_key`, `Loaded::all_by_key` and `Loaded::fail_all`: rows that come in any order, put
//! where their keys are, and loaders that are written with them.

mod kit;

use std::fmt::Debug;
use std::hash::Hash;

use kit::{Calls, check, text};
use manifold::Loaded::{Failed, Found, Missing};
use manifold::*;

/// What a key fails with that is there a second time.
fn twice() -> Failure {
    Failure::from("rows are found by key, and this key is there twice").of_kind(ErrorKind::Mistake)
}

// ---- By hand ----------------------------------------------------------------------------

/// A row: its key, and a number that no other row of a test has.
type Row<K> = (K, usize);

fn key_of<K: Clone>(row: &Row<K>) -> K {
    row.0.clone()
}

/// Rows with these keys, numbered from 0.
fn rows<K: Copy>(keys: &[K]) -> Vec<Row<K>> {
    keys.iter().copied().zip(0..).collect()
}

/// Each row goes to its key, in whatever order they come.
#[test]
fn one_row_for_each_key() {
    assert_eq!(Loaded::one_by_key(&[7, 8, 9], rows(&[7, 8, 9]), key_of), [Found((7, 0)), Found((8, 1)), Found((9, 2))]);
    assert_eq!(Loaded::one_by_key(&[7, 8, 9], rows(&[9, 7, 8]), key_of), [Found((7, 1)), Found((8, 2)), Found((9, 0))]);
    // A key without a row is missing, and a row without a key is dropped.
    assert_eq!(Loaded::one_by_key(&[7, 8, 9], rows(&[9, 5, 7]), key_of), [Found((7, 2)), Missing, Found((9, 0))]);
    // Of two rows with one key the first is taken.
    assert_eq!(Loaded::one_by_key(&[7, 8], rows(&[8, 7, 8, 7]), key_of), [Found((7, 1)), Found((8, 0))]);
}

/// Each key has all its rows, in the order in which they come, whatever is between them.
#[test]
fn all_rows_for_each_key() {
    assert_eq!(Loaded::all_by_key(&[7, 8], rows(&[8, 7, 8, 8, 7]), key_of), [Found(vec![(7, 1), (7, 4)]), Found(vec![(8, 0), (8, 2), (8, 3)])]);
    // A key without a row has an empty list, and a row without a key is dropped.
    assert_eq!(Loaded::all_by_key(&[7, 8, 9], rows(&[9, 5, 7, 9]), key_of), [Found(vec![(7, 2)]), Found(vec![]), Found(vec![(9, 0), (9, 3)])]);
}

/// No rows, no keys, and neither.
#[test]
fn nothing_to_put_in_order() {
    assert_eq!(Loaded::one_by_key(&[7, 8], rows(&[]), key_of), [Missing, Missing]);
    assert_eq!(Loaded::all_by_key(&[7, 8], rows(&[]), key_of), [Found(vec![]), Found(vec![])]);
    assert_eq!(Loaded::one_by_key(&[], rows(&[7, 8]), key_of), []);
    assert_eq!(Loaded::all_by_key(&[], rows(&[7, 8]), key_of), []);
    assert_eq!(Loaded::one_by_key(&[], rows::<i32>(&[]), key_of), []);
    assert_eq!(Loaded::<i32>::fail_all::<i32>(&[], "no"), []);
}

/// A key that is there again fails there, each time, and has its rows where it is first. It fails also
/// where it has no rows.
#[test]
fn a_key_that_is_there_twice() {
    let keys = [7, 8, 7, 9, 7, 9];
    assert_eq!(Loaded::one_by_key(&keys, rows(&[8, 7, 7]), key_of), [Found((7, 1)), Found((8, 0)), Failed(twice()), Missing, Failed(twice()), Failed(twice())]);
    assert_eq!(Loaded::all_by_key(&keys, rows(&[8, 7, 7]), key_of), [Found(vec![(7, 1), (7, 2)]), Found(vec![(8, 0)]), Failed(twice()), Found(vec![]), Failed(twice()), Failed(twice())]);
}

/// The key of a row is made of it, and need not be lent: a text, a pair of columns, one of them null.
/// Rows need not be anything that is copied, and come from any iterator.
#[test]
fn keys_of_any_type() {
    #[derive(Debug, PartialEq)]
    struct Price {
        shop: String,
        book: Option<u32>,
        cents: Box<i32>,
    }
    let price = |shop: &str, book, cents| Price { shop: shop.into(), book, cents: Box::new(cents) };
    let all = || [price("b", Some(1), 10), price("a", None, 20), price("a", Some(1), 30), price("b", None, 40)].into_iter();

    let shops = ["a", "c", "b"].map(str::to_owned);
    assert_eq!(Loaded::one_by_key(&shops, all(), |price| price.shop.clone()), [Found(price("a", None, 20)), Missing, Found(price("b", Some(1), 10))]);
    let keys = [("a".to_owned(), Some(1)), ("a".to_owned(), None), ("b".to_owned(), Some(2))];
    let of = |price: &Price| (price.shop.clone(), price.book);
    assert_eq!(Loaded::one_by_key(&keys, all(), of), [Found(price("a", Some(1), 30)), Found(price("a", None, 20)), Missing]);
    assert_eq!(Loaded::all_by_key(&keys, all(), of), [Found(vec![price("a", Some(1), 30)]), Found(vec![price("a", None, 20)]), Found(vec![])]);
    // A key may be less than the row says: here the shop alone, in capitals.
    let found = Loaded::all_by_key(&["B".to_owned()], all().filter(|price| *price.cents > 10), |price| price.shop.to_uppercase());
    assert_eq!(found, [Found(vec![price("b", None, 40)])]);
}

/// The one failure for every key, of any kind, with the value that it keeps.
#[test]
fn a_back_end_that_does_not_answer() {
    assert_eq!(Loaded::<i32>::fail_all(&["a", "b"], "no answer"), [Failed("no answer".into()), Failed("no answer".into())]);
    #[derive(Debug, PartialEq)]
    struct Down(u16);
    impl std::fmt::Display for Down {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "down with {}", self.0)
        }
    }
    // A key that is there twice fails like the others.
    let failed = Loaded::<Vec<i32>>::fail_all(&[7, 7, 8], Failure::from(Down(503)).of_kind(ErrorKind::Mistake));
    let [Failed(first), Failed(second), Failed(third)] = &failed[..] else { panic!("{failed:?}") };
    assert_eq!((first.message(), first.kind(), first.source::<Down>()), ("down with 503", ErrorKind::Mistake, Some(&Down(503))));
    // Two that keep a value are equal if it is the same one, and not one like it.
    assert!(first == second && first == third && *first != Failure::from(Down(503)).of_kind(ErrorKind::Mistake));
}

// ---- Against a slow one -----------------------------------------------------------------

/// What `one_by_key` is to say, found key by key.
fn one_slowly<K: PartialEq + Clone>(keys: &[K], rows: &[Row<K>]) -> Vec<Loaded<Row<K>>> {
    let find = |(at, key): (usize, &K)| match rows.iter().find(|row| row.0 == *key) {
        _ if keys[..at].contains(key) => Failed(twice()),
        Some(row) => Found(row.clone()),
        None => Missing,
    };
    keys.iter().enumerate().map(find).collect()
}

/// The same for `all_by_key`.
fn all_slowly<K: PartialEq + Clone>(keys: &[K], rows: &[Row<K>]) -> Vec<Loaded<Vec<Row<K>>>> {
    let find = |(at, key): (usize, &K)| match keys[..at].contains(key) {
        true => Failed(twice()),
        false => Found(rows.iter().filter(|row| row.0 == *key).cloned().collect()),
    };
    keys.iter().enumerate().map(find).collect()
}

#[track_caller]
fn compare<K: Eq + Hash + Clone + Debug>(keys: &[K], of_rows: &[K]) {
    let rows: Vec<Row<K>> = of_rows.iter().cloned().zip(0..).collect();
    assert_eq!(Loaded::one_by_key(keys, rows.clone(), key_of), one_slowly(keys, &rows), "one of {rows:?} for {keys:?}");
    assert_eq!(Loaded::all_by_key(keys, rows.clone(), key_of), all_slowly(keys, &rows), "all of {rows:?} for {keys:?}");
}

/// A thousand lists of keys and rows, of few keys and of many, so that any is there twice, or not at
/// all, or only among the rows.
#[test]
fn as_a_slow_one_says() {
    let mut random = 1_u64;
    let mut below = |bound: usize| {
        random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as usize % bound
    };
    let (mut missing, mut again, mut unasked) = (0, 0, 0);
    for _ in 0..if cfg!(miri) { 20 } else { 1000 } {
        let (different, keys, rows) = (1 + below(30), below(20), below(40));
        let mut some = |count| (0..count).map(|_| below(different)).collect::<Vec<usize>>();
        let (keys, rows) = (some(keys), some(rows));
        compare(&keys, &rows);
        let texts = |keys: &[usize]| keys.iter().map(|key| format!("key {key}")).collect::<Vec<_>>();
        compare(&texts(&keys), &texts(&rows));
        let pairs = |keys: &[usize]| keys.iter().map(|key| (key % 3, (key / 3) as i8)).collect::<Vec<_>>();
        compare(&pairs(&keys), &pairs(&rows));
        missing += usize::from(keys.iter().any(|key| !rows.contains(key)));
        again += usize::from((1..keys.len()).any(|at| keys[..at].contains(&keys[at])));
        unasked += usize::from(rows.iter().any(|row| !keys.contains(row)));
    }
    if !cfg!(miri) {
        assert!([missing, again, unasked].iter().all(|cases| (200..1000).contains(cases)), "{missing} {again} {unasked}");
    }
}

// ---- In a loader ------------------------------------------------------------------------

/// A back end that answers in an order of its own, with more than it was asked for, or not at all.
#[derive(Clone, Default)]
struct Back {
    calls: Calls,
    down: bool,
}

#[derive(Object, Clone)]
struct User {
    id: i32,
    name: String,
}

#[derive(Object, Clone)]
struct Review {
    #[graphql(skip)]
    of: i32,
    stars: i32,
}

impl Back {
    /// Users 1 to 5, the last one first, whoever was asked for. User 2 is there twice.
    fn users(&self, ids: &[i32]) -> Result<Vec<User>, String> {
        self.asked(ids)?;
        let user = |id, name: &str| User { id, name: format!("{name} {id}") };
        Ok(vec![user(5, "user"), user(4, "user"), user(3, "user"), user(2, "user"), user(2, "another"), user(1, "user")])
    }

    /// The reviews, with the most stars first: 2 of user 1, 1 of user 2 and 1 of user 3.
    fn reviews(&self, ids: &[i32]) -> Result<Vec<Review>, String> {
        self.asked(ids)?;
        Ok([(1, 5), (3, 4), (2, 3), (1, 1)].map(|(of, stars)| Review { of, stars }).into())
    }

    fn asked(&self, ids: &[i32]) -> Result<(), String> {
        self.calls.record(&ids.iter().map(|&id| id.into()).collect::<Vec<i64>>());
        if self.down { Err("the back end is down".to_owned()) } else { Ok(()) }
    }
}

struct Users<const SHARED: bool>(Back);

impl<const SHARED: bool> Loader for Users<SHARED> {
    type Key = i32;
    type Value = User;
    const SHARED: bool = SHARED;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<User>> {
        match self.0.users(ids) {
            Ok(users) => Loaded::one_by_key(ids, users, |user| user.id),
            Err(error) => Loaded::fail_all(ids, error),
        }
    }
}

struct ReviewsOf<const SHARED: bool>(Back);

impl<const SHARED: bool> Loader for ReviewsOf<SHARED> {
    type Key = i32;
    type Value = Vec<Review>;
    const SHARED: bool = SHARED;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Vec<Review>>> {
        match self.0.reviews(ids) {
            Ok(reviews) => Loaded::all_by_key(ids, reviews, |review| review.of),
            Err(error) => Loaded::fail_all(ids, error),
        }
    }
}

#[derive(Object)]
struct Query {
    #[graphql(skip)]
    ids: Vec<i32>,
}

#[derive(Object)]
struct Entry {
    #[graphql(skip)]
    id: i32,
}

#[resolvers]
impl Query {
    fn entries(&self) -> Vec<Option<Entry>> {
        self.ids.iter().map(|&id| Some(Entry { id })).collect()
    }
}

#[resolvers]
impl Entry {
    fn user(&self, users: Lookup<Users<true>>) -> Load<Users<true>> {
        users.load(self.id)
    }

    fn reviews(&self, reviews: Lookup<ReviewsOf<true>>) -> Load<ReviewsOf<true>> {
        reviews.load(self.id)
    }

    fn own_user(&self, users: Lookup<Users<false>>) -> Load<Users<false>> {
        users.load(self.id)
    }

    fn own_reviews(&self, reviews: Lookup<ReviewsOf<false>>) -> Load<ReviewsOf<false>> {
        reviews.load(self.id)
    }

    /// How many there are, or what it is told.
    async fn count(&self, reviews: Lookup<'_, ReviewsOf<false>>) -> String {
        match reviews.get(self.id).await {
            Ok(found) => found.map_or("none".to_owned(), |reviews| reviews.len().to_string()),
            Err(failure) => failure.message().to_owned(),
        }
    }
}

/// The response to `{ entries { <fields> } }` for entries with these ids, and the calls that were made.
#[track_caller]
fn run(ids: &[i32], down: bool, fields: &str) -> (Response, Vec<Vec<i64>>) {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build().unwrap().serve().query(Query { ids: ids.into() }).build().unwrap();
    let back = Back { down, ..Back::default() };
    let context = Context::new().with(Users::<true>(back.clone())).with(ReviewsOf::<true>(back.clone())).with(Users::<false>(back.clone())).with(ReviewsOf::<false>(back.clone()));
    match kit::block_on(service.execute(&format!("{{ entries {{ {fields} }} }}"), None, None, Request::new(&context))) {
        Reply::Answered(response) => (response, back.calls.get()),
        Reply::Refused(refusal) => panic!("{refusal:?}"),
    }
}

/// The error of the field `name` of entry `entry`.
fn at(message: &str, entry: usize, name: &str) -> String {
    format!(r#"{message} @ ["entries",{entry},"{name}"]"#)
}

/// A shared loader is asked for each key once, so each entry has what there is for its key: the row, or
/// the rows in the order of the back end, null and an empty list where there is nothing.
#[test]
fn a_loader_that_is_shared() {
    let (response, calls) = run(&[2, 9, 1, 2], false, "user { name } reviews { stars }");
    let two = r#"{"user":{"name":"user 2"},"reviews":[{"stars":3}]}"#;
    let expected = format!(r#"{{"entries":[{two},{{"user":null,"reviews":[]}},{{"user":{{"name":"user 1"}},"reviews":[{{"stars":5}},{{"stars":1}}]}},{two}]}}"#);
    check(&response, &expected, &[]);
    assert_eq!(calls, [[2, 9, 1], [2, 9, 1]]);
}

/// One that is not is given a key as often as it is asked for: the first who asked has the row, and the
/// others are told, in the field and by `get`, that this is the loader's mistake.
#[test]
fn a_loader_that_is_not_shared() {
    let (response, calls) = run(&[1, 2, 1], false, "ownUser { name } ownReviews { stars }");
    let message = twice().message().to_owned();
    let errors = [at(&message, 2, "ownUser"), at(&message, 2, "ownReviews")];
    let one = r#"{"ownUser":{"name":"user 1"},"ownReviews":[{"stars":5},{"stars":1}]}"#;
    // A list may not be null, and takes its entry with it. The user's error goes with it then.
    let (data, found) = text(&response);
    assert_eq!(data, format!(r#"{{"entries":[{one},{{"ownUser":{{"name":"user 2"}},"ownReviews":[{{"stars":3}}]}},null]}}"#));
    assert!(errors.iter().any(|error| found.contains(error)) && found.iter().all(|error| errors.contains(error)), "{found:?}");
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake));
    assert_eq!(calls, [[1, 2, 1], [1, 2, 1]]);

    let (response, _) = run(&[1, 2, 1], false, "ownUser { name }");
    check(&response, r#"{"entries":[{"ownUser":{"name":"user 1"}},{"ownUser":{"name":"user 2"}},{"ownUser":null}]}"#, &[&at(&message, 2, "ownUser")]);
    let (response, calls) = run(&[1, 7, 1], false, "count");
    check(&response, &format!(r#"{{"entries":[{{"count":"2"}},{{"count":"0"}},{{"count":"{message}"}}]}}"#), &[]);
    assert_eq!(calls, [[1, 7, 1]]);
}

/// Each who asked is told that the back end did not answer.
#[test]
fn a_loader_whose_back_end_is_down() {
    let down = "the back end is down";
    let (response, calls) = run(&[1, 2, 1], true, "user { name }");
    check(&response, r#"{"entries":[{"user":null},{"user":null},{"user":null}]}"#, &[0, 1, 2].map(|entry| at(down, entry, "user")).each_ref().map(String::as_str));
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Failed));
    assert_eq!(calls, [[1, 2]]);
    let (response, _) = run(&[1, 2], true, "reviews { stars }");
    check(&response, r#"{"entries":[null,null]}"#, &[0, 1].map(|entry| at(down, entry, "reviews")).each_ref().map(String::as_str));
}
