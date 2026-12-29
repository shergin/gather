//! What a resolver fails with: a message, or a [`Failure`] that also keeps the value it came from.

use std::fmt;
use std::sync::Arc;

mod common;

use common::{block_on, check, run};
use gather::*;

struct Root {
    users: Vec<User>,
}

struct User {
    id: i64,
}

/// The application's error.
#[derive(Debug, PartialEq)]
struct Denied {
    code: i64,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "denied with {}", self.code)
    }
}

fn denied(code: i64) -> Failure {
    Failure::of(Denied { code })
}

/// Runs `{ users { <fields> } }` over users 1, 2 and 3.
fn users(fields: impl FnOnce(&mut Builder, At<User>)) -> Response {
    let mut b = Builder::new();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), by_ref(|root: &Root| &root.users));
    fields(&mut b, user);
    run(&b.finish(), query, &Root { users: [1, 2, 3].map(|id| User { id }).into() })
}

/// The codes of the values that the errors keep. All of the errors are a kernel's.
#[track_caller]
fn codes(response: &Response) -> Vec<Option<i64>> {
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Failed));
    response.errors.iter().map(|error| error.source().map(|denied: &Denied| denied.code)).collect()
}

#[test]
fn a_leaf_that_fails_keeps_its_value() {
    fn even(user: &User) -> Result<i64, Failure> {
        if user.id % 2 == 0 { Ok(user.id) } else { Err(denied(user.id)) }
    }
    let errors = [r#"denied with 1 @ ["users",0,"even"]"#, r#"denied with 3 @ ["users",2,"even"]"#];
    let data = r#"{"users":[{"even":null},{"even":2},{"even":null}]}"#;
    let pure = users(|b, user| _ = b.field(user, "even", Ty::INT, even));
    let awaited = users(|b, user| _ = b.field(user, "even", Ty::INT, async |user: &User| even(user)));
    for response in [pure, awaited] {
        check(&response, data, &errors);
        assert_eq!(codes(&response), [Some(1), Some(3)]);
    }
}

/// Each item of a list of leaves is a result of its own.
#[test]
fn a_leaf_in_a_list_that_fails_keeps_its_value() {
    let response = users(|b, user| _ = b.field(user, "x", Ty::INT.list(), |user: &User| vec![Ok(user.id), Err(denied(-user.id))]));
    assert_eq!(codes(&response), [Some(-1), Some(-2), Some(-3)]);
    assert_eq!(response.errors[1].path_json(), r#"["users",1,"x",1]"#);
}

#[test]
fn an_object_that_fails_keeps_its_value() {
    fn me(user: &User) -> Result<&User, Failure> {
        if user.id == 2 { Err(denied(2)) } else { Ok(user) }
    }
    fn plan(b: &mut Builder, field: impl FnOnce(&mut Builder, At<User>)) {
        let me = b.position::<User>();
        b.field(me, "id", Ty::INT, |user: &User| user.id);
        field(b, me);
    }
    let pure = users(|b, user| plan(b, |b, at| _ = b.field(user, "me", at.object(), me)));
    let awaited = users(|b, user| plan(b, |b, at| _ = b.field(user, "me", at.object(), async |user: &User| me(user).map(|user| User { id: user.id }))));
    for response in [pure, awaited] {
        check(&response, r#"{"users":[{"me":{"id":1}},{"me":null},{"me":{"id":3}}]}"#, &[r#"denied with 2 @ ["users",1,"me"]"#]);
        assert_eq!(codes(&response), [Some(2)]);
    }
}

#[test]
fn an_item_that_fails_keeps_its_value() {
    struct Pair([User; 2]);
    fn both(pair: &Pair) -> Vec<Result<&User, Failure>> {
        vec![Ok(&pair.0[0]), Err(denied(pair.0[1].id))]
    }
    async fn both_later(pair: &Pair) -> Vec<Result<&User, Failure>> {
        both(pair)
    }
    let run = |add: fn(&mut Builder, At<Pair>, At<User>)| {
        let mut b = Builder::new();
        let (query, user) = (b.position::<Pair>(), b.position::<User>());
        b.field(user, "id", Ty::INT, |user: &User| user.id);
        add(&mut b, query, user);
        run(&b.finish(), query, &Pair([1, 2].map(|id| User { id })))
    };
    let pure = run(|b, query, user| _ = b.field(query, "both", user.list(), both));
    let awaited = run(|b, query, user| _ = b.field(query, "both", user.list(), both_later));
    for response in [pure, awaited] {
        check(&response, r#"{"both":[{"id":1},null]}"#, &[r#"denied with 2 @ ["both",1]"#]);
        assert_eq!(codes(&response), [Some(2)]);
    }
}

/// The batch failed once. Every row has the error, and all of them have the one value.
#[test]
fn the_rows_of_a_failed_batch_share_its_value() {
    async fn batch(_: Vec<&User>) -> Result<Vec<i64>, Failure> {
        Err(denied(7))
    }
    let response = users(|b, user| _ = b.field(user, "x", Ty::INT, batch));
    assert_eq!(codes(&response), [Some(7); 3]);
    let sources: Vec<&engine::Source> = response.errors.iter().flat_map(|error| &error.source).collect();
    assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0])));
    assert_eq!(Arc::strong_count(sources[0]), 3);
}

/// Rows that fail one by one keep a value each.
#[test]
fn a_failed_row_of_a_batch_keeps_its_own_value() {
    async fn batch(users: Vec<&User>) -> Result<Vec<Result<i64, Failure>>, String> {
        Ok(users.iter().map(|user| if user.id == 2 { Ok(2) } else { Err(denied(user.id)) }).collect())
    }
    let response = users(|b, user| _ = b.field(user, "x", Ty::INT, batch));
    assert_eq!(codes(&response), [Some(1), Some(3)]);
}

/// What can be displayed is a message, and nothing else is kept of it.
#[test]
fn an_error_that_is_not_a_failure_gives_its_message_only() {
    async fn batch(_: Vec<&User>) -> Result<Vec<i64>, Denied> {
        Err(Denied { code: 4 })
    }
    let response = users(|b, user| {
        b.field(user, "text", Ty::INT, |_: &User| Err::<i64, _>("no"));
        b.field(user, "denied", Ty::INT, |user: &User| Err::<i64, _>(Denied { code: user.id }));
        b.field(user, "batch", Ty::INT, batch);
    });
    assert_eq!(codes(&response), [None; 9]);
    let messages: Vec<&str> = response.errors[..3].iter().map(|error| &*error.message).collect();
    assert_eq!(messages, ["no", "denied with 1", "denied with 4"]);
}

/// A lookup that fails says why with a message.
#[test]
fn a_failed_load_is_a_failure_without_a_value() {
    struct Broken;
    impl Loader for Broken {
        type Key = i64;
        type Value = User;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            keys.iter().map(|_| Loaded::Failed("down".into())).collect()
        }
    }
    let mut b = Builder::new();
    let (query, found) = (b.position::<User>(), b.position::<User>());
    b.field(query, "by_key", found.object(), |user: &User, loads: Loads<Broken>| -> Load<Broken> { loads.one(user.id) });
    b.field(query, "no_key", found.object(), |_: &User, loads: Loads<Broken>| -> Load<Broken> { loads.fail("no key") });
    b.field(found, "id", Ty::INT, |user: &User| user.id);
    let context = Context::new().with(Broken);
    let response = block_on(b.finish().execute(query, &User { id: 1 }, Request::new(&context)));
    check(&response, r#"{"by_key":null,"no_key":null}"#, &[r#"down @ ["by_key"]"#, r#"no key @ ["no_key"]"#]);
    assert_eq!(codes(&response), [None, None]);
}
