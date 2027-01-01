//! What a resolver fails with: a message, or a [`Failure`] that also keeps the value it came from.

use std::fmt;
use std::sync::Arc;

mod common;

use common::{block_on, check, run};
use manifold::*;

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
    Denied { code }.into()
}

/// Runs `{ users { <fields> } }` over users 1, 2 and 3.
fn users(fields: impl FnOnce(&mut OperationBuilder, At<User>)) -> Response {
    let mut b = Operation::builder();
    let (query, user) = (b.position::<Root>(), b.position::<User>());
    b.field(query, "users", user.list(), by_ref(|root: &Root| &root.users));
    fields(&mut b, user);
    run(&b.build(), query, &Root { users: [1, 2, 3].map(|id| User { id }).into() })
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
    fn plan(b: &mut OperationBuilder, field: impl FnOnce(&mut OperationBuilder, At<User>)) {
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
    let run = |add: fn(&mut OperationBuilder, At<Pair>, At<User>)| {
        let mut b = Operation::builder();
        let (query, user) = (b.position::<Pair>(), b.position::<User>());
        b.field(user, "id", Ty::INT, |user: &User| user.id);
        add(&mut b, query, user);
        run(&b.build(), query, &Pair([1, 2].map(|id| User { id })))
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

/// What a resolver fails with is kept as it is, with no `Failure` in between. A text is a message,
/// and there is nothing else to keep of it.
#[test]
fn an_error_that_is_not_a_failure_is_kept() {
    async fn batch(_: Vec<&User>) -> Result<Vec<i64>, Denied> {
        Err(Denied { code: 4 })
    }
    let response = users(|b, user| {
        b.field(user, "text", Ty::INT, |_: &User| Err::<i64, _>("no"));
        b.field(user, "denied", Ty::INT, |user: &User| Err::<i64, _>(Denied { code: user.id }));
        b.field(user, "batch", Ty::INT, batch);
    });
    assert_eq!(codes(&response), [None, Some(1), Some(4), None, Some(2), Some(4), None, Some(3), Some(4)]);
    assert!(response.errors.iter().step_by(3).all(|error| error.source.is_none()));
    let messages: Vec<&str> = response.errors[..3].iter().map(|error| &*error.message).collect();
    assert_eq!(messages, ["no", "denied with 1", "denied with 4"]);
}

// ---- Loads ------------------------------------------------------------------------------

/// Fails for keys below 0, and has nobody for the rest.
struct Nobody;

impl Loader for Nobody {
    type Key = i64;
    type Value = User;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        keys.iter().map(|key| if *key < 0 { Loaded::Failed(denied(*key)) } else { Loaded::Missing }).collect()
    }
}

struct Tree {
    key: i64,
    below: Vec<Tree>,
}

fn by_key(tree: &Tree, loads: Lookup<Nobody>) -> Load<Nobody> {
    loads.load(tree.key)
}

async fn get(tree: &Tree, loads: Lookup<'_, Nobody>) -> Result<i64, Failure> {
    let user = loads.get(tree.key).await?;
    Ok(user.map_or(0, |user| user.id))
}

/// Runs `{ trees { load { id } get trees { load { id } get } } }`: two frames that ask for the same
/// keys, the second when the first has its answers.
fn trees(root: &Tree) -> Response {
    let mut b = Operation::builder();
    let (query, one, two, found) = (b.position::<Tree>(), b.position::<Tree>(), b.position::<Tree>(), b.position::<User>());
    b.field(found, "id", Ty::INT, |user: &User| user.id);
    b.field(query, "trees", one.list(), by_ref(|tree: &Tree| &tree.below));
    for at in [one, two] {
        b.field(at, "load", found.object(), by_key);
        b.field(at, "get", Ty::INT, get);
    }
    async fn below(tree: &Tree) -> Vec<Tree> {
        tree.below.iter().map(|tree| Tree { key: tree.key, below: vec![] }).collect()
    }
    b.field(one, "trees", two.list(), below);
    let context = Context::new().with(Nobody);
    block_on(b.build().execute(query, root, Request::new(&context)))
}

/// Everybody who asked for the key has the error with the one value: by a load as data and by an
/// awaited one, in the frame that asked first and in a later one.
#[test]
fn a_failed_load_shares_its_value_with_everybody_who_asked() {
    let leaf = |key| Tree { key, below: vec![] };
    let root = Tree { key: 0, below: vec![Tree { key: -1, below: vec![leaf(-1), leaf(1)] }, leaf(-1), leaf(-2)] };
    let response = trees(&root);
    let data = concat!(
        r#"{"trees":[{"load":null,"get":null,"trees":[{"load":null,"get":null},{"load":null,"get":0}]},"#,
        r#"{"load":null,"get":null,"trees":[]},{"load":null,"get":null,"trees":[]}]}"#
    );
    let places =
        [("0,\"load\"", -1), ("0,\"get\"", -1), ("0,\"trees\",0,\"load\"", -1), ("0,\"trees\",0,\"get\"", -1), ("1,\"load\"", -1), ("1,\"get\"", -1), ("2,\"load\"", -2), ("2,\"get\"", -2)];
    let errors = places.map(|(place, code)| format!("denied with {code} @ [\"trees\",{place}]"));
    check(&response, data, &errors.each_ref().map(|error| &**error));
    assert_eq!(codes(&response), places.map(|(_, code)| Some(code)));
    let sources: Vec<&engine::Source> = response.errors.iter().flat_map(|error| &error.source).collect();
    assert!(sources[..6].iter().all(|source| Arc::ptr_eq(source, sources[0])));
    assert!(Arc::ptr_eq(sources[6], sources[7]));
    assert!(!Arc::ptr_eq(sources[0], sources[6]));
}

/// The loader says of what kind its failure is, as any kernel does. A plain message keeps nothing.
#[test]
fn a_failed_load_has_the_kind_that_its_loader_gave() {
    struct Broken;
    impl Loader for Broken {
        type Key = i64;
        type Value = User;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            keys.iter().map(|_| Loaded::Failed(Failure::from("down").kind(ErrorKind::Unrepresentable))).collect()
        }
    }
    async fn wait(user: &User, loads: Lookup<'_, Broken>) -> Result<i64, Failure> {
        loads.get(user.id).await.map(|_| 0)
    }
    let mut b = Operation::builder();
    let (query, found) = (b.position::<User>(), b.position::<User>());
    b.field(query, "one", found.object(), |user: &User, loads: Lookup<Broken>| -> Load<Broken> { loads.load(user.id) });
    b.field(query, "get", Ty::INT, wait);
    b.field(query, "no_key", found.object(), |_: &User, loads: Lookup<Broken>| -> Load<Broken> { loads.fail("no key") });
    b.field(query, "denied", found.object(), |_: &User, loads: Lookup<Broken>| -> Load<Broken> { loads.fail(denied(3).kind(ErrorKind::Mistake)) });
    b.field(found, "id", Ty::INT, |user: &User| user.id);
    let context = Context::new().with(Broken);
    let response = block_on(b.build().execute(query, &User { id: 1 }, Request::new(&context)));
    let errors = [r#"down @ ["one"]"#, r#"down @ ["get"]"#, r#"no key @ ["no_key"]"#, r#"denied with 3 @ ["denied"]"#];
    check(&response, r#"{"one":null,"get":null,"no_key":null,"denied":null}"#, &errors);
    let found: Vec<_> = response.errors.iter().map(|error| (error.kind, error.source::<Denied>())).collect();
    assert_eq!(found, [(ErrorKind::Unrepresentable, None), (ErrorKind::Unrepresentable, None), (ErrorKind::Failed, None), (ErrorKind::Mistake, Some(&Denied { code: 3 }))]);
}
