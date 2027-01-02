//! What `_entities` answers: the entities that a router names, each found by a loader or made of
//! what is sent, in the order they are named; and how often a loader is called for them. How
//! what is sent is read is in `federation_representation`.

#![cfg(feature = "federation")]

mod federation_kit;

use std::fmt::Debug;
use std::hash::Hash;
use std::sync::{Arc, Mutex};

use federation_kit::*;
use manifold::federation::*;
use manifold::*;

// ---- A shop ------------------------------------------------------------------------------

/// The calls that the loaders of a request got, in order: the name of each and its keys.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<String>>>);

impl Resource for Calls {}

impl Calls {
    fn record<K: Debug>(&self, name: &str, keys: &[K]) {
        let keys: Vec<String> = keys.iter().map(|key| format!("{key:?}")).collect();
        self.0.lock().unwrap().push(format!("{name} {}", keys.join(" ")).replace('"', ""));
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// What a loader finds by `key`: nothing by a key that starts with `no`, and a failure by one
/// that starts with `bad`.
fn found<T>(key: &str, make: impl FnOnce() -> T) -> Loaded<T> {
    match key {
        _ if key.starts_with("no") => Loaded::Missing,
        _ if key.starts_with("bad") => Loaded::Failed(format!("the store has lost `{key}`").into()),
        _ => Loaded::Found(make()),
    }
}

/// A loader that records each call, and waits before it answers.
macro_rules! loader {
    ($name:ident($key:ty) -> $found:ty, |$given:ident| $load:expr) => {
        struct $name(Calls);

        impl Loader for $name {
            type Key = $key;
            type Value = $found;

            async fn load(&self, keys: &[$key]) -> Vec<Loaded<$found>> {
                self.0.record(stringify!($name), &keys.iter().map(|key| Plain(key)).collect::<Vec<_>>());
                Pause(3).await;
                keys.iter().map(|$given| $load).collect()
            }
        }
    };
}

/// A key as it is recorded.
struct Plain<'a, K>(&'a K);

impl<K: Shown> Debug for Plain<'_, K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.shown())
    }
}

trait Shown {
    fn shown(&self) -> String;
}

impl Shown for Id {
    fn shown(&self) -> String {
        self.0.clone()
    }
}

impl Shown for String {
    fn shown(&self) -> String {
        self.clone()
    }
}

impl<A: Shown, B: Shown> Shown for (A, B) {
    fn shown(&self) -> String {
        format!("{}/{}", self.0.shown(), self.1.shown())
    }
}

#[derive(Object)]
struct User {
    id: Id,
    email: String,
    #[graphql(skip)]
    team: Id,
}

#[derive(Object)]
struct Product {
    sku: String,
    package: String,
    maker: Maker,
}

#[derive(Object)]
struct Maker {
    id: Id,
    country: Country,
}

#[derive(Object)]
struct Country {
    code: String,
}

#[derive(Object)]
struct Team {
    id: Id,
}

/// One that this subgraph only refers to.
#[derive(Object)]
#[graphql(directives = reference("id"))]
struct Review {
    id: Id,
}

fn user(id: &str) -> User {
    User { id: id.into(), email: format!("{id}@x"), team: format!("t{}", id.len()).into() }
}

fn product(sku: &str, package: &str) -> Product {
    Product { sku: sku.into(), package: package.into(), maker: Maker { id: "m".into(), country: Country { code: "NL".into() } } }
}

loader!(UserById(Id) -> User, |id| found(&id.0, || user(&id.0)));
loader!(UserByEmail(String) -> User, |email| found(email, || user(email.strip_suffix("@x").unwrap_or("?"))));
loader!(ProductBySku((String, String)) -> Product, |key| found(&key.0, || product(&key.0, &key.1)));
loader!(ProductByMaker((Id, String)) -> Product, |key| found(&key.0.0, || product(&format!("of {}", key.0), &key.1)));
loader!(TeamById(Id) -> Team, |id| found(&id.0, || Team { id: id.clone() }));

/// How many users each call of `User.place` was for.
#[derive(Default)]
struct Batches(Mutex<Vec<usize>>);

impl Resource for Batches {}

#[resolvers]
impl User {
    fn team(&self, teams: Lookup<TeamById>) -> Load<TeamById> {
        teams.load(self.team.clone())
    }

    fn friend(&self, users: Lookup<UserById>) -> Load<UserById> {
        users.load(format!("{}1", self.id).into())
    }

    async fn place(users: Vec<&Self>, batches: &Batches) -> Vec<String> {
        batches.0.lock().unwrap().push(users.len());
        users.iter().map(|user| format!("at {}", user.id)).collect()
    }

    fn review(&self) -> Review {
        Review { id: self.id.clone() }
    }
}

#[resolvers]
impl Product {
    fn owner(&self, users: Lookup<UserById>) -> Load<UserById> {
        users.load(self.sku.as_str().into())
    }
}

#[derive(Object)]
struct Query {
    ok: i32,
}

#[resolvers]
impl Query {
    fn user(&self, id: Id, users: Lookup<UserById>) -> Load<UserById> {
        users.load(id)
    }

    async fn email(&self, id: Id, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        Ok(users.get(id).await?.map(|user| user.email.clone()))
    }

    fn again(&self) -> Vec<&Query> {
        vec![self, self]
    }
}

struct Shop {
    service: Service,
    context: Context,
    calls: Calls,
}

impl Shop {
    fn new() -> Self {
        let subgraph = Subgraph::builder()
            .entity::<UserById>("id", |user| user.read("id"))
            .entity::<ProductBySku>("sku package", |product| Ok((product.read("sku")?, product.read("package")?)))
            .entity::<UserByEmail>("email", |user| user.read("email"))
            .entity::<TeamById>("id", |team| team.read("id"))
            .entity::<ProductByMaker>("package maker { id country { code } }", |product| {
                let maker = product.within("maker")?;
                Ok((maker.read("id")?, maker.within("country")?.read("code")?))
            });
        let calls = Calls::default();
        let context = Context::new().with(UserById(calls.clone())).with(ProductBySku(calls.clone())).with(UserByEmail(calls.clone()));
        let context = context.with(TeamById(calls.clone())).with(ProductByMaker(calls.clone())).with(Batches::default());
        Shop { service: served(subgraph), context, calls }
    }

    #[track_caller]
    fn ask(&self, document: &str, variables: Option<&str>) -> String {
        ask_with(&self.service, document, variables, Request::new(&self.context))
    }

    /// Asks for the entities that `representations` name, for what `selection` has of them:
    /// the answer as text, after which nothing else comes.
    #[track_caller]
    fn entities(&self, selection: &str, representations: &str) -> String {
        self.ask(&document(selection), Some(&format!(r#"{{"r":{representations}}}"#)))
    }
}

// ---- The entities ------------------------------------------------------------------------

/// Those of several types among each other, and of one type by several keys, one of which has
/// fields of an object in an object. Each is where its representation is.
#[test]
fn entities_in_the_order_they_are_named() {
    let shop = Shop::new();
    let representations = r#"[
        {"__typename":"Product","sku":"s1","package":"p"},
        {"__typename":"User","id":"b"},
        {"__typename":"User","email":"c@x"},
        {"id":"blue","__typename":"Team"},
        {"package":"q","maker":{"country":{"code":"NL"},"id":"m2"},"__typename":"Product"},
        {"__typename":"User","id":"a"},
        {"__typename":"Product","package":"p","sku":"s0"},
        {"__typename":"User","id":"b"}
    ]"#;
    let selection = "__typename ... on User { id email } ... on Product { sku package } ... on Team { id }";
    let expected = [
        r#"{"__typename":"Product","sku":"s1","package":"p"}"#,
        r#"{"__typename":"User","id":"b","email":"b@x"}"#,
        r#"{"__typename":"User","id":"c","email":"c@x"}"#,
        r#"{"__typename":"Team","id":"blue"}"#,
        r#"{"__typename":"Product","sku":"of m2","package":"NL"}"#,
        r#"{"__typename":"User","id":"a","email":"a@x"}"#,
        r#"{"__typename":"Product","sku":"s0","package":"p"}"#,
        r#"{"__typename":"User","id":"b","email":"b@x"}"#,
    ];
    assert_eq!(shop.entities(selection, representations), answer(&[], &format!("[{}]", expected.join(","))));
    assert_eq!(shop.calls.take(), ["UserById b a", "ProductBySku s1/p s0/p", "UserByEmail c@x", "TeamById blue", "ProductByMaker m2/NL"]);
}

/// What is wrong with one is an error at its place, and the others are answered. One that is not
/// found is null, and that is no error.
#[test]
fn what_is_wrong_with_a_representation() {
    let shop = Shop::new();
    let long = "É".repeat(70);
    let representations = format!(
        r#"[
        {{"__typename":"User","id":"a"}},
        {{"__typename":"User","id":"nobody"}},
        {{"__typename":"User","id":"bad"}},
        {{"__typename":"Person","id":"a"}},
        {{"__typename":"User","name":"a"}},
        {{"__typename":"User","id":true}},
        {{"__typename":"User","id":null}},
        {{"__typename":"Review","id":"a"}},
        {{"__typename":"Query"}},
        {{"__typename":"","id":"a"}},
        {{"__typename":"user","id":"a"}},
        {{"__typename":"{long}"}},
        {{"__typename":"Product","sku":"s"}},
        {{"__typename":"Product","package":"s","maker":{{"id":"m","country":null}}}},
        {{"__typename":"Product","package":"s","maker":[{{"id":"m","country":{{"code":"NL"}}}}]}},
        {{"__typename":"Product","package":"s","maker":{{"id":"m","country":{{"code":7}}}}}},
        {{"__typename":"User","id":"b"}}
    ]"#
    );
    let (none, cut) = ("a representation of `Product` has the fields of none of its keys: `sku package`, `package maker { id country { code } }`", "É".repeat(60));
    let errors = [
        ("the store has lost `bad`", 2),
        ("`Person` is no entity of this subgraph", 3),
        ("a representation of `User` has the fields of none of its keys: `id`, `email`", 4),
        ("field `id` of a representation of `User`: a boolean is not a value of `ID`", 5),
        ("field `id` of a representation of `User`: `ID!` cannot be null", 6),
        ("`Review` is no entity of this subgraph", 7),
        ("`Query` is no entity of this subgraph", 8),
        ("`` is no entity of this subgraph", 9),
        ("`user` is no entity of this subgraph", 10),
        (&format!("`{cut}` is no entity of this subgraph"), 11),
        (none, 12),
        (none, 13),
        (none, 14),
        ("field `code` of a representation of `Country`: an integer is not a value of `String`", 15),
    ];
    let entities = format!(r#"[{{"id":"a"}},{}{{"id":"b"}}]"#, "null,".repeat(15));
    assert_eq!(shop.entities("... on User { id }", &representations), answer(&errors, &entities));
    assert_eq!(shop.calls.take(), ["UserById a nobody bad b"]);
}

/// The first key that is whole is taken, in the order they were said: another that is there too
/// says nothing, and one that is only begun is none. What the chosen key has is not looked at
/// before, so one that cannot be read is an error, and no reason to take the next.
#[test]
fn one_key_of_several() {
    let shop = Shop::new();
    let representations = r#"[
        {"__typename":"User","email":"b@x","id":"a"},
        {"__typename":"User","email":"c@x","name":1},
        {"__typename":"User","email":"d@x","id":null},
        {"__typename":"Product","sku":"s","maker":{"id":"m","country":{"code":"NL"}},"package":"p"},
        {"__typename":"Product","sku":"s","maker":{"id":"m","country":{"code":"NL"}}},
        {"__typename":"Product","maker":{"id":"m"},"package":"p"}
    ]"#;
    let none = "a representation of `Product` has the fields of none of its keys: `sku package`, `package maker { id country { code } }`";
    let errors = [("field `id` of a representation of `User`: `ID!` cannot be null", 2), (none, 4), (none, 5)];
    let entities = r#"[{"id":"a"},{"id":"c"},null,{"sku":"s","package":"p"},null,null]"#;
    assert_eq!(shop.entities("... on User { id } ... on Product { sku package }", representations), answer(&errors, entities));
    assert_eq!(shop.calls.take(), ["UserById a", "ProductBySku s/p", "UserByEmail c@x"]);
}

#[test]
fn no_representations() {
    let shop = Shop::new();
    assert_eq!(shop.entities("__typename", "[]"), answer(&[], "[]"));
    assert_eq!(shop.calls.take(), [""; 0]);
}

/// What is not an object with the name of its type is no value of `_Any`: the request is
/// refused, and nothing is asked for.
#[test]
fn what_is_no_representation() {
    let shop = Shop::new();
    let no = "it is not an object with the name of its type as `__typename`";
    for (given, problem) in [
        ("1", no),
        (r#""User""#, no),
        ("true", no),
        ("[]", no),
        ("{}", no),
        (r#"{"id":"a"}"#, no),
        (r#"{"__typename":null,"id":"a"}"#, no),
        (r#"{"__typename":1}"#, no),
        (r#"{"__typename":["User"]}"#, no),
        (r#"{"__typeName":"User"}"#, no),
        ("null", "`_Any!` cannot be null"),
    ] {
        let reply = shop.entities("__typename", &format!(r#"[{{"__typename":"User","id":"a"}},{given}]"#));
        assert!(reply.starts_with(r#"{"errors":[{"message":"variable `$r`: "#) && reply.contains(&format!("in item 2, {problem}\"")) && !reply.contains("data"), "{given}: {reply}");
    }
    let literal = shop.ask("{ _entities(representations: [{__typename: User, id: 1}]) { __typename } }", None);
    assert!(literal.contains(no) && !literal.contains("data"), "{literal}");
    assert!(shop.ask("{ _entities { __typename } }", None).contains("needs its argument `representations`"));
    assert!(shop.entities("__typename", "null").contains("cannot be null"));
    assert_eq!(shop.calls.take(), [""; 0]);
}

/// In the document itself, whole or with a variable in them. An `ID` may be a number in either.
#[test]
fn representations_in_the_document() {
    let shop = Shop::new();
    let document = r#"query($id: ID, $more: _Any!, $none: ID) { _entities(representations: [{__typename: "User", id: "a"}, {id: 7, __typename: "User"}, {__typename: "User", id: $id}, $more, {__typename: "User", email: "e@x", id: $none}]) { ... on User { id } } }"#;
    let expected = r#"[{"id":"a"},{"id":"7"},{"id":"v"},{"id":"8"},{"id":"e"}]"#;
    assert_eq!(shop.ask(document, Some(r#"{"id":"v","more":{"__typename":"User","id":8}}"#)), answer(&[], expected));
    // One alone is a list of one.
    assert_eq!(shop.entities("... on User { id }", r#"{"__typename":"User","id":"a"}"#), answer(&[], r#"[{"id":"a"}]"#));
}

/// The field twice under two names, with fragments, beside fields of the query, and below a list
/// of two objects of the query type, each of which answers all of it.
#[test]
fn the_field_in_a_request() {
    let shop = Shop::new();
    let document = r#"query($r: [_Any!]!) {
        ok
        first: _entities(representations: $r) { type: __typename ...U ... on Team { name: id } }
        second: _entities(representations: [{__typename: "Team", id: "red"}]) { ... on _Entity { ... on Team { id } } ...U }
        user(id: "z") { ...U }
        again { _entities(representations: $r) { ...U } }
    }
    fragment U on User { id ... on User @include(if: false) { email } }"#;
    let two = r#"{"_entities":[{"id":"a"},{}]}"#;
    let expected =
        format!(r#"{{"data":{{"ok":1,"first":[{{"type":"User","id":"a"}},{{"type":"Team","name":"blue"}}],"second":[{{"id":"red"}}],"user":{{"id":"z"}},"again":[{two},{two}]}}}}"#);
    assert_eq!(shop.ask(document, Some(r#"{"r":[{"__typename":"User","id":"a"},{"__typename":"Team","id":"blue"}]}"#)), expected);
}

/// The field is not null, and each of its items may be: a wrong one takes nothing else with it,
/// but for a field of the entity that is not null.
#[test]
fn a_null_goes_no_further_than_its_entity() {
    #[derive(Object)]
    struct Thing {
        id: Id,
    }
    #[resolvers]
    impl Thing {
        async fn sure(&self) -> Result<i32, String> {
            if self.id.0 == "a" { Ok(1) } else { Err("it is not sure".to_owned()) }
        }
    }
    struct Things;
    impl Loader for Things {
        type Key = Id;
        type Value = Thing;
        async fn load(&self, ids: &[Id]) -> Vec<Loaded<Thing>> {
            ids.iter().map(|id| Loaded::Found(Thing { id: id.clone() })).collect()
        }
    }
    let service = one::<Things>("id", |thing| thing.read("id"));
    let reply = ask_with(&service, &document("... on Thing { id sure }"), Some(&named("Thing", &["a", "b", "a"])), Request::new(&Context::new().with(Things)));
    let error = r#"{"message":"it is not sure","locations":[{"line":1,"column":74}],"path":["_entities",1,"sure"]}"#;
    assert_eq!(reply, format!(r#"{{"errors":[{error}],"data":{{"_entities":[{{"id":"a","sure":1}},null,{{"id":"a","sure":1}}]}}}}"#));
}

/// What a loader or the reader of a key fails with is the error itself, with the value that it
/// was made of.
#[test]
fn a_failure_keeps_what_it_was_made_of() {
    #[derive(Debug)]
    struct Code(i32);
    impl std::fmt::Display for Code {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "code {}", self.0)
        }
    }
    struct Failing;
    impl Loader for Failing {
        type Key = Id;
        type Value = Team;
        async fn load(&self, ids: &[Id]) -> Vec<Loaded<Team>> {
            ids.iter().map(|_| Loaded::Failed(Code(1).into())).collect()
        }
    }
    let service = one::<Failing>("id", |team| match team.read::<Id>("id")? {
        Id(id) if id == "unread" => Err(Code(2).into()),
        id => Ok(id),
    });
    let (context, variables) = (Context::new().with(Failing), named("Team", &["a", "unread"]));
    let Reply::Answered(response) = block_on(service.execute(&document("__typename"), None, Some(&variables), Request::new(&context))) else { panic!("it is refused") };
    let errors: Vec<(String, i32)> = response.errors.iter().map(|error| (error.message.to_string(), error.source::<Code>().unwrap().0)).collect();
    assert_eq!(errors, [("code 1".to_owned(), 1), ("code 2".to_owned(), 2)]);
}

/// A service of a subgraph with these entities.
#[track_caller]
fn served(subgraph: SubgraphBuilder) -> Service {
    served_from(Query { ok: 1 }, subgraph)
}

/// The same with one that a loader finds.
#[track_caller]
fn one<L: Loader>(key: &str, read: impl Fn(Representation<'_>) -> Result<L::Key, Failure> + Send + Sync + 'static) -> Service
where
    L::Value: OutputType,
    <L::Value as OutputType>::Kind: EntityKind<L::Value>,
{
    served(Subgraph::builder().entity::<L>(key, read))
}

// ---- One call ----------------------------------------------------------------------------

/// A thousand of two types among each other: one call for each type, with each key once, in the
/// order they are first named. What is below them is one call for all, too.
#[test]
fn a_thousand_representations() {
    let shop = Shop::new();
    let (mut representations, mut expected, mut users, mut products) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for number in 0..1_000 {
        // Not in the order of their numbers, nor of their text.
        let key = format!("k{}", (number * 7) % 151);
        if number % 3 == 0 {
            representations.push(format!(r#"{{"__typename":"Product","sku":"{key}","package":"p"}}"#));
            expected.push(format!(r#"{{"sku":"{key}","owner":{{"id":"{key}"}}}}"#));
            products.push(key);
        } else {
            representations.push(format!(r#"{{"__typename":"User","id":"{key}"}}"#));
            expected.push(format!(r#"{{"id":"{key}","place":"at {key}","team":{{"id":"t{}"}}}}"#, key.len()));
            users.push(key);
        }
    }
    let reply = shop.entities("... on User { id place team { id } } ... on Product { sku owner { id } }", &format!("[{}]", representations.join(",")));
    assert_eq!(reply, answer(&[], &format!("[{}]", expected.join(","))));

    let once = |keys: &[String]| {
        let mut seen: Vec<String> = Vec::new();
        for key in keys {
            if !seen.contains(key) {
                seen.push(key.clone());
            }
        }
        seen
    };
    let (named, users, products) = (users.len(), once(&users), once(&products));
    assert_eq!((named, users.len(), products.len()), (666, 151, 151));
    let calls = shop.calls.take();
    let skus: Vec<String> = products.iter().map(|sku| format!("{sku}/p")).collect();
    assert_eq!(calls[..2], [format!("UserById {}", users.join(" ")), format!("ProductBySku {}", skus.join(" "))]);
    // The owners of the products are among the users, who are not asked for again.
    assert_eq!(calls[2..], ["TeamById t2 t3 t4"]);
    assert_eq!(*shop.context.get::<Batches>().unwrap().0.lock().unwrap(), [named]);
}

/// The same loader asked by other fields of the request, as data and awaited, and by a second
/// `_entities`: one call. Those below come after it, and ask for what is not known yet.
#[test]
fn a_loader_that_the_rest_of_a_request_asks_too() {
    let shop = Shop::new();
    let document = r#"query($r: [_Any!]!) {
        user(id: "q") { id }
        _entities(representations: $r) { ... on User { friend { id friend { id } } } }
        more: _entities(representations: [{__typename: "User", id: "c"}, {__typename: "User", id: "a"}]) { ... on User { id } }
        email(id: "b")
    }"#;
    let variables = named("User", &["a", "b", "a1", "a"]);
    let friends = |id: &str| format!(r#"{{"friend":{{"id":"{id}1","friend":{{"id":"{id}11"}}}}}}"#);
    let entities = ["a", "b", "a1", "a"].map(friends).join(",");
    let expected = format!(r#"{{"data":{{"user":{{"id":"q"}},"_entities":[{entities}],"more":[{{"id":"c"}},{{"id":"a"}}],"email":"b@x"}}}}"#);
    assert_eq!(shop.ask(document, Some(&variables)), expected);
    assert_eq!(shop.calls.take(), ["UserById q a b a1 c", "UserById b1 a11", "UserById b11 a111"]);
}

/// Two keys of one type may have one loader, and then are one call.
#[test]
fn one_loader_for_two_keys() {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    enum By {
        Id(Id),
        Email(String),
    }
    impl Shown for By {
        fn shown(&self) -> String {
            match self {
                By::Id(id) => id.0.clone(),
                By::Email(email) => email.clone(),
            }
        }
    }
    loader!(UserBy(By) -> User, |by| Loaded::Found(user(&by.shown())));
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    let subgraph =
        Subgraph::builder().entity::<UserBy>("email", |user| Ok(By::Email(user.read("email")?))).entity::<UserBy>("id", |user| Ok(By::Id(user.read("id")?))).build(b, query).unwrap();
    let service = serve(subgraph.into_schema().serve().query(Query { ok: 1 }));
    let calls = Calls::default();
    let context = Context::new().with(UserBy(calls.clone()));
    let variables = r#"{"r":[{"__typename":"User","id":"a"},{"__typename":"User","email":"b"},{"__typename":"User","id":"b"},{"__typename":"User","id":"a"}]}"#;
    let reply = ask_with(&service, &document("... on User { id }"), Some(variables), Request::new(&context));
    assert_eq!(reply, answer(&[], r#"[{"id":"a"},{"id":"b"},{"id":"b"},{"id":"a"}]"#));
    assert_eq!(calls.take(), ["UserBy b a b"]);
}

/// A loader that does not share gets every key as often as it is named.
#[test]
fn a_loader_that_does_not_share() {
    struct Unshared(Calls);
    impl Loader for Unshared {
        type Key = Id;
        type Value = Team;
        const SHARED: bool = false;
        async fn load(&self, ids: &[Id]) -> Vec<Loaded<Team>> {
            self.0.record("Unshared", &ids.iter().map(Plain).collect::<Vec<_>>());
            ids.iter().map(|id| Loaded::Found(Team { id: id.clone() })).collect()
        }
    }
    let service = one::<Unshared>("id", |team| team.read("id"));
    let calls = Calls::default();
    let context = Context::new().with(Unshared(calls.clone()));
    let reply = ask_with(&service, &document("... on Team { id }"), Some(&named("Team", &["a", "b", "a"])), Request::new(&context));
    assert_eq!(reply, answer(&[], r#"[{"id":"a"},{"id":"b"},{"id":"a"}]"#));
    assert_eq!(calls.take(), ["Unshared a b a"]);
}

/// Loaders that answer at different times: the field waits for all of them, whichever is last.
#[test]
fn loaders_that_answer_one_after_another() {
    #[derive(Object)]
    struct Room {
        id: Id,
    }
    struct Slow<const N: i64>(Arc<Gate>);
    macro_rules! slow {
        ($n:literal, $found:ident) => {
            impl Loader for Slow<$n> {
                type Key = Id;
                type Value = $found;
                async fn load(&self, ids: &[Id]) -> Vec<Loaded<$found>> {
                    self.0.wait($n).await;
                    ids.iter().map(|id| Loaded::Found($found { id: id.clone() })).collect()
                }
            }
        };
    }
    slow!(1, Team);
    slow!(2, Room);
    for order in [[1, 2], [2, 1]] {
        let service = served(Subgraph::builder().entity::<Slow<1>>("id", |team| team.read("id")).entity::<Slow<2>>("id", |room| room.read("id")));
        let gate = Arc::<Gate>::default();
        let context = Context::new().with(Slow::<1>(gate.clone())).with(Slow::<2>(gate.clone()));
        let document = document("... on Team { id } ... on Room { id }");
        let variables = r#"{"r":[{"__typename":"Team","id":"a"},{"__typename":"Room","id":"b"}]}"#;
        let mut request = Task::new(service.execute(&document, None, Some(variables), Request::new(&context)));
        request.expect_parked();
        assert_eq!(gate.waiting(), [1, 2], "both are called before either answers");
        gate.open(order[0]);
        request.expect_parked();
        gate.open(order[1]);
        assert_eq!(String::from_utf8(request.expect_done().to_json()).unwrap(), answer(&[], r#"[{"id":"a"},{"id":"b"}]"#));
    }
}

/// A `Float` is no key of a loader, and the representation that has one is: what the field of an
/// entity `@requires` goes to the loader in it.
#[test]
fn a_representation_as_the_key() {
    #[derive(Object)]
    struct Parcel {
        id: Id,
        #[graphql(directives = external())]
        weight: Option<f64>,
    }
    #[resolvers]
    impl Parcel {
        #[graphql(directives = requires("weight"))]
        fn postage(&self) -> Option<f64> {
            self.weight.map(|weight| weight * 2.0)
        }
    }
    struct Parcels(Calls);
    impl Loader for Parcels {
        type Key = Value;
        type Value = Parcel;
        async fn load(&self, parcels: &[Value]) -> Vec<Loaded<Parcel>> {
            self.0.record("Parcels", parcels);
            let read = |parcel: &Value| Parcel { id: parcel.get("id").and_then(Value::as_str).unwrap().into(), weight: parcel.get("weight").and_then(Value::as_f64) };
            parcels.iter().map(|parcel| Loaded::Found(read(parcel))).collect()
        }
    }
    let service = one::<Parcels>("id", |parcel| Ok(parcel.value().clone()));
    let calls = Calls::default();
    let parcel = |id: &str, more: &str| format!(r#"{{"__typename":"Parcel","id":"{id}"{more}}}"#);
    let all = [parcel("a", r#","weight":1.25"#), parcel("a", ""), parcel("b", r#","weight":3"#), parcel("a", r#","weight":1.25"#)];
    let reply = ask_with(&service, &document("... on Parcel { id postage }"), Some(&format!(r#"{{"r":[{}]}}"#, all.join(","))), Request::new(&Context::new().with(Parcels(calls.clone()))));
    assert_eq!(reply, answer(&[], r#"[{"id":"a","postage":2.5},{"id":"a","postage":null},{"id":"b","postage":6},{"id":"a","postage":2.5}]"#));
    assert_eq!(calls.take()[0].matches("__typename").count(), 3, "two that are the same are one key");
}

// ---- What a loader finds -----------------------------------------------------------------

/// A row by value, in an `Arc` and in a `Box`.
#[test]
fn a_row_in_every_form() {
    macro_rules! finds {
        ($($found:ty: $make:expr),*) => {$({
            struct Found;
            impl Loader for Found {
                type Key = Id;
                type Value = $found;
                async fn load(&self, ids: &[Id]) -> Vec<Loaded<$found>> {
                    ids.iter().map(|id| found(&id.0, || $make(Team { id: id.clone() }))).collect()
                }
            }
            let service = one::<Found>("id", |team| team.read("id"));
            let reply = ask_with(&service, &document("__typename ... on Team { id }"), Some(&named("Team", &["a", "nobody", "bad", "b"])), Request::new(&Context::new().with(Found)));
            assert_eq!(reply, answer(&[("the store has lost `bad`", 2)], r#"[{"__typename":"Team","id":"a"},null,null,{"__typename":"Team","id":"b"}]"#));
        })*};
    }
    finds!(Team: std::convert::identity, Arc<Team>: Arc::new, Box<Team>: Box::new);
}

mod media {
    use super::*;

    #[derive(Object)]
    struct Book {
        id: Id,
        pages: i32,
    }

    #[derive(Object)]
    struct Film {
        id: Id,
    }

    #[derive(Object)]
    struct Song {
        id: Id,
    }

    #[resolvers]
    impl Book {
        async fn shelf(books: Vec<&Self>, batches: &Batches) -> Vec<i32> {
            batches.0.lock().unwrap().push(books.len());
            vec![1; books.len()]
        }
    }

    /// What another subgraph has as one object.
    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Media {
        Book(Arc<Book>),
        Film(Box<Film>),
        Song(Song),
    }

    loader!(Books(Id) -> Arc<Book>, |id| found(&id.0, || Arc::new(Book { id: id.clone(), pages: 7 })));
    loader!(Films(Id) -> Film, |id| found(&id.0, || Film { id: id.clone() }));
    loader!(Songs(Id) -> Song, |id| found(&id.0, || Song { id: id.clone() }));
    loader!(MediaById(Id) -> Media, |id| found(&id.0, || match &id.0[..1] {
        "f" => Media::Film(Box::new(Film { id: id.clone() })),
        "s" => Media::Song(Song { id: id.clone() }),
        _ => Media::Book(Arc::new(Book { id: id.clone(), pages: 9 })),
    }));

    fn service(read: fn(Representation<'_>) -> Result<Id, Failure>) -> (Service, Context, Calls) {
        let subgraph = Subgraph::builder().entity::<MediaById>("id", read).entity::<Books>("id", read).entity::<Films>("id", read).entity::<Songs>("id", read);
        let calls = Calls::default();
        let context = Context::new().with(MediaById(calls.clone())).with(Books(calls.clone())).with(Films(calls.clone())).with(Songs(calls.clone()));
        (served(subgraph), context.with(Batches::default()), calls)
    }

    /// An interface is asked for by its own name, and what is found is an object of one of its
    /// types. Each of those is asked for by its name too.
    #[test]
    fn an_interface() {
        let (service, context, calls) = service(|media| media.read("id"));
        let representations = r#"{"r":[
            {"__typename":"Media","id":"b1"},
            {"__typename":"Film","id":"f1"},
            {"__typename":"Media","id":"f2"},
            {"__typename":"Media","id":"nothing"},
            {"__typename":"Book","id":"b1"},
            {"__typename":"Media","id":"s"},
            {"__typename":"Media","id":"bad"},
            {"__typename":"Song","id":"s"}
        ]}"#;
        let reply = ask_with(&service, &document("__typename ... on Media { id } ... on Book { pages shelf }"), Some(representations), Request::new(&context));
        let expected = [
            r#"{"__typename":"Book","id":"b1","pages":9,"shelf":1}"#,
            r#"{"__typename":"Film","id":"f1"}"#,
            r#"{"__typename":"Film","id":"f2"}"#,
            "null",
            r#"{"__typename":"Book","id":"b1","pages":7,"shelf":1}"#,
            r#"{"__typename":"Song","id":"s"}"#,
            "null",
            r#"{"__typename":"Song","id":"s"}"#,
        ];
        assert_eq!(reply, answer(&[("the store has lost `bad`", 6)], &format!("[{}]", expected.join(","))));
        assert_eq!(calls.take(), ["MediaById b1 f2 nothing s bad", "Books b1", "Films f1", "Songs s"]);
        // However they were found, the books are one batch.
        assert_eq!(*context.get::<Batches>().unwrap().0.lock().unwrap(), [2]);
    }

    /// Its representation has the fields of the interface, and not those of an object type.
    #[test]
    fn a_representation_of_an_interface() {
        let (service, context, _) = service(|media| media.read::<Option<i32>>("pages").map(|pages| pages.unwrap_or(0).to_string().into()));
        let representations = r#"{"r":[{"__typename":"Media","id":"b1","pages":1},{"__typename":"Book","id":"b1","pages":2}]}"#;
        let reply = ask_with(&service, &document("... on Book { id }"), Some(representations), Request::new(&context));
        assert_eq!(reply, answer(&[("`Media` has no field `pages` to read from a representation", 0)], r#"[null,{"id":"2"}]"#));
    }

    /// The other side of it: an interface of another subgraph as an object type here, which is an
    /// entity like any other.
    #[test]
    fn an_interface_object() {
        #[derive(Object)]
        #[graphql(name = "Media", directives = interface_object())]
        struct Rated {
            id: Id,
            stars: i32,
        }
        loader!(RatedById(Id) -> Rated, |id| found(&id.0, || Rated { id: id.clone(), stars: 5 }));
        let mut b = Schema::builder();
        let query = b.register::<Query>();
        let subgraph = Subgraph::builder().entity::<RatedById>("id", |media| media.read("id")).build(b, query).unwrap();
        let text = subgraph.sdl();
        assert!(text.contains(r#"federation/v2.3", import: ["@interfaceObject", "@key"]"#) && text.contains(r#"type Media @interfaceObject @key(fields: "id") {"#), "{text}");
        let service = serve(subgraph.into_schema().serve().query(Query { ok: 1 }));
        let context = Context::new().with(RatedById(Calls::default()));
        let reply = ask_with(&service, &document("__typename ... on Media { id stars }"), Some(&named("Media", &["a"])), Request::new(&context));
        assert_eq!(reply, answer(&[], r#"[{"__typename":"Media","id":"a","stars":5}]"#));
    }
}

// ---- Extensions --------------------------------------------------------------------------

mod extension {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    /// What another subgraph has, and this one says more of.
    #[derive(Object)]
    struct Item {
        id: Id,
        #[graphql(directives = external())]
        weight: Option<f64>,
        code: Option<String>,
    }

    #[resolvers]
    impl Item {
        #[graphql(directives = requires("weight"))]
        fn postage(&self) -> Option<f64> {
            self.weight.map(|weight| weight * 2.0)
        }

        fn owner(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.id.clone())
        }

        async fn shelf(items: Vec<&Self>, batches: &Batches) -> Vec<String> {
            batches.0.lock().unwrap().push(items.len());
            items.iter().map(|item| format!("for {}", item.id)).collect()
        }
    }

    fn item(item: Representation<'_>) -> Result<Item, Failure> {
        let id = item.read::<Id>("id")?;
        if id.0 == "bad" {
            return Err("it is not to be sent".into());
        }
        Ok(Item { id, weight: item.read("weight")?, code: None })
    }

    loader!(ItemByCode(String) -> Item, |code| found(code, || Item { id: format!("of {code}").into(), weight: None, code: Some(code.clone()) }));

    fn context() -> (Context, Calls) {
        let calls = Calls::default();
        (Context::new().with(UserById(calls.clone())).with(ItemByCode(calls.clone())).with(Batches::default()), calls)
    }

    /// Made of what is sent, where each is named, among entities that loaders find. What cannot
    /// be made is an error at its place.
    #[test]
    fn extensions_among_entities() {
        let service = served(Subgraph::builder().extension("id", item).entity::<UserById>("id", |user| user.read("id")).entity::<ItemByCode>("code", |item| item.read("code")));
        let (context, calls) = context();
        let representations = r#"{"r":[
            {"__typename":"Item","id":"a","weight":1.25},
            {"__typename":"User","id":"u"},
            {"__typename":"Item","code":"c"},
            {"__typename":"Item","id":"bad"},
            {"__typename":"Item","id":2},
            {"__typename":"Item","id":"b","weight":"1"},
            {"__typename":"Item","weight":1},
            {"__typename":"User","id":"nobody"},
            {"__typename":"Item","id":"a","weight":3,"code":"c"}
        ]}"#;
        let reply = ask_with(&service, &document("__typename ... on Item { id weight postage code } ... on User { id }"), Some(representations), Request::new(&context));
        let errors = [
            ("it is not to be sent", 3),
            ("field `weight` of a representation of `Item`: a string is not a value of `Float`", 5),
            ("a representation of `Item` has the fields of none of its keys: `id`, `code`", 6),
        ];
        let expected = [
            r#"{"__typename":"Item","id":"a","weight":1.25,"postage":2.5,"code":null}"#,
            r#"{"__typename":"User","id":"u"}"#,
            r#"{"__typename":"Item","id":"of c","weight":null,"postage":null,"code":"c"}"#,
            "null",
            r#"{"__typename":"Item","id":"2","weight":null,"postage":null,"code":null}"#,
            "null",
            "null",
            "null",
            r#"{"__typename":"Item","id":"a","weight":3,"postage":6,"code":null}"#,
        ];
        assert_eq!(reply, answer(&errors, &format!("[{}]", expected.join(","))));
        assert_eq!(calls.take(), ["UserById u nobody", "ItemByCode c"]);
    }

    /// Nothing is looked up for the objects themselves. What is below them is one call for all,
    /// also for those that a loader found, and whoever else asks the loader meanwhile is in it.
    #[test]
    fn what_is_below_extensions() {
        let service = served(Subgraph::builder().extension("id", item));
        let (context, calls) = context();
        let ids: Vec<String> = (0..1_000).map(|number| format!("k{}", (number * 7) % 300)).collect();
        let variables = named("Item", &ids.iter().map(String::as_str).collect::<Vec<_>>());
        let request = "query($r: [_Any!]!) { user(id: \"q\") { id } _entities(representations: $r) { ... on Item { shelf owner { id } } } }";
        let reply = ask_with(&service, request, Some(&variables), Request::new(&context));
        let expected: Vec<String> = ids.iter().map(|id| format!(r#"{{"shelf":"for {id}","owner":{{"id":"{id}"}}}}"#)).collect();
        assert_eq!(reply, format!(r#"{{"data":{{"user":{{"id":"q"}},"_entities":[{}]}}}}"#, expected.join(",")));
        assert_eq!(calls.take(), [format!("UserById q {}", ids[..300].join(" "))]);
        assert_eq!(*context.get::<Batches>().unwrap().0.lock().unwrap(), [1_000]);

        let service = served(Subgraph::builder().entity::<ItemByCode>("code", |item| item.read("code")).extension("id", item));
        let variables = r#"{"r":[{"__typename":"Item","id":"a"},{"__typename":"Item","code":"c"},{"__typename":"Item","id":"b"}]}"#;
        let reply = ask_with(&service, &document("... on Item { shelf owner { id } }"), Some(variables), Request::new(&context));
        let expected = ["a", "of c", "b"].map(|id| format!(r#"{{"shelf":"for {id}","owner":{{"id":"{id}"}}}}"#));
        assert_eq!(reply, answer(&[], &format!("[{}]", expected.join(","))));
        assert_eq!(calls.take(), ["ItemByCode c", "UserById a of c b"]);
        assert_eq!(*context.get::<Batches>().unwrap().0.lock().unwrap(), [1_000, 3]);
    }

    /// An object is made once for each representation, also where several objects of the query
    /// type answer the field, and each of those has all of them.
    #[test]
    fn how_often_an_object_is_made() {
        let made = Arc::new(AtomicUsize::new(0));
        let counted = made.clone();
        let service = served(Subgraph::builder().extension("id", move |given| {
            counted.fetch_add(1, Relaxed);
            item(given)
        }));
        let (context, calls) = context();
        let document = "query($r: [_Any!]!) { again { _entities(representations: $r) { ... on Item { id owner { id } } } } }";
        let reply = ask_with(&service, document, Some(&named("Item", &["a", "bad", "b", "a"])), Request::new(&context));
        let [a, b] = ["a", "b"].map(|id| format!(r#"{{"id":"{id}","owner":{{"id":"{id}"}}}}"#));
        let error = |row| format!(r#"{{"message":"it is not to be sent","locations":[{{"line":1,"column":31}}],"path":["again",{row},"_entities",1]}}"#);
        let row = format!(r#"{{"_entities":[{a},null,{b},{a}]}}"#);
        assert_eq!(reply, format!(r#"{{"errors":[{},{}],"data":{{"again":[{row},{row}]}}}}"#, error(0), error(1)));
        assert_eq!(made.load(Relaxed), 4);
        assert_eq!(calls.take(), ["UserById a b"]);

        assert_eq!(ask_with(&service, "{ _entities(representations: []) { __typename } }", None, Request::new(&context)), answer(&[], "[]"));
        assert_eq!(made.load(Relaxed), 4);
    }

    /// A row by value, in an `Arc` and in a `Box`.
    #[test]
    fn an_extension_in_every_form() {
        fn check<T: OutputType<Kind: EntityKind<T>> + Send + Sync + 'static>(form: fn(Item) -> T) {
            let service = served(Subgraph::builder().extension("id", move |given| item(given).map(form)));
            let reply = ask_with(&service, &document("__typename ... on Item { id }"), Some(&named("Item", &["a", "bad", "b"])), Request::new(&context().0));
            assert_eq!(reply, answer(&[("it is not to be sent", 1)], r#"[{"__typename":"Item","id":"a"},null,{"__typename":"Item","id":"b"}]"#));
        }
        check(std::convert::identity);
        check(Arc::new);
        check(Box::new);
    }

    /// An interface whose objects are made by what is sent of the interface. Of its object types
    /// one is an extension too, and the other is found by a loader.
    #[test]
    fn an_interface_as_an_extension() {
        #[derive(Interface)]
        #[graphql(fields = ["id"])]
        enum Owned {
            Item(Box<Item>),
            Team(Team),
        }
        let owned = |given: Representation<'_>| {
            let id = given.read::<Id>("id")?;
            Ok(if id.0.starts_with('t') { Owned::Team(Team { id }) } else { Owned::Item(Box::new(Item { id, weight: None, code: None })) })
        };
        let service = served(Subgraph::builder().extension("id", owned).entity::<TeamById>("id", |team| team.read("id")).extension("id", item));
        let calls = Calls::default();
        let context = Context::new().with(TeamById(calls.clone())).with(UserById(calls.clone()));
        let variables = r#"{"r":[{"__typename":"Owned","id":"t1"},{"__typename":"Item","id":"i"},{"__typename":"Owned","id":"j"},{"__typename":"Team","id":"t2"}]}"#;
        let reply = ask_with(&service, &document("__typename ... on Owned { id } ... on Item { owner { id } }"), Some(variables), Request::new(&context));
        let expected = [
            r#"{"__typename":"Team","id":"t1"}"#,
            r#"{"__typename":"Item","id":"i","owner":{"id":"i"}}"#,
            r#"{"__typename":"Item","id":"j","owner":{"id":"j"}}"#,
            r#"{"__typename":"Team","id":"t2"}"#,
        ];
        assert_eq!(reply, answer(&[], &format!("[{}]", expected.join(","))));
        assert_eq!(calls.take(), ["TeamById t2", "UserById i j"]);
    }

    /// A field of the other subgraph that is never null there is one that fails here where the
    /// router did not bring it.
    #[test]
    fn an_external_field_that_is_not_null() {
        #[derive(Object)]
        struct Parcel {
            id: Id,
            #[graphql(skip)]
            weight: Option<f64>,
        }
        #[resolvers]
        impl Parcel {
            #[graphql(directives = external())]
            fn weight(&self) -> Result<f64, &'static str> {
                self.weight.ok_or("it was not brought")
            }
        }
        let mut b = Schema::builder();
        let query = b.register::<Query>();
        let subgraph = Subgraph::builder().extension("id", |parcel| Ok(Parcel { id: parcel.read("id")?, weight: parcel.read("weight")? })).build(b, query).unwrap();
        assert!(subgraph.sdl().contains("  weight: Float! @external\n"), "{}", subgraph.sdl());
        let service = serve(subgraph.into_schema().serve().query(Query { ok: 1 }));
        let variables = r#"{"r":[{"__typename":"Parcel","id":"a","weight":1.5},{"__typename":"Parcel","id":"b"}]}"#;
        assert_eq!(ask_with(&service, &document("... on Parcel { id }"), Some(variables), Request::default()), answer(&[], r#"[{"id":"a"},{"id":"b"}]"#));
        let reply = ask_with(&service, &document("... on Parcel { weight }"), Some(variables), Request::default());
        let error = r#"{"message":"it was not brought","locations":[{"line":1,"column":72}],"path":["_entities",1,"weight"]}"#;
        assert_eq!(reply, format!(r#"{{"errors":[{error}],"data":{{"_entities":[{{"weight":1.5}},null]}}}}"#));
    }

    /// An extension asks nothing of the context. What its fields need is still lacking.
    #[test]
    fn what_an_extension_needs_of_the_context() {
        #[derive(Object)]
        struct Plain {
            id: Id,
        }
        let service = served(Subgraph::builder().extension("id", |given| Ok(Plain { id: given.read("id")? })));
        // What is lacking is for the fields of `Query` and of `User`.
        let of = |name: &str| format!("the context has no loader `federation_entities::{name}`");
        let mut own = vec![of("TeamById"), of("UserById"), "the context has no context value of type `federation_entities::Batches`".to_owned()];
        own.sort();
        let lacking = |service: &Service| {
            let mut lacking = service.lacking(&Context::new());
            lacking.sort();
            lacking
        };
        assert_eq!(lacking(&service), own);
        assert_eq!(ask_with(&service, &document("... on Plain { id }"), Some(&named("Plain", &["a"])), Request::default()), answer(&[], r#"[{"id":"a"}]"#));
        let found = served(Subgraph::builder().extension("id", item).entity::<ItemByCode>("code", |item| item.read("code")));
        assert!(lacking(&found).contains(&of("extension::ItemByCode")));
    }
}

// ---- Limits ------------------------------------------------------------------------------

const SPENT: &str = "the request had not enough points left";

/// Finds teams for 10 points each.
struct Dear(Calls);

impl Loader for Dear {
    type Key = Id;
    type Value = Team;
    const COST: u32 = 10;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Team>> {
        self.0.record("Dear", &ids.iter().map(Plain).collect::<Vec<_>>());
        ids.iter().map(|id| Loaded::Found(Team { id: id.clone() })).collect()
    }
}

/// An entity costs what its loader says, once for each key. Without the points the loader is not
/// called, and every entity that waits for it is null with an error.
#[test]
fn a_request_that_runs_out_of_points() {
    let service = one::<Dear>("id", |team| team.read("id"));
    let calls = Calls::default();
    let context = Context::new().with(Dear(calls.clone()));
    let variables = r#"{"r":[{"__typename":"Team","id":"a"},{"__typename":"Person"},{"__typename":"Team","id":"b"},{"__typename":"Team","id":"a"}]}"#;
    let ask = |points| ask_with(&service, &document("... on Team { id }"), Some(variables), Request::new(&context).budget(Budget { points, ..Budget::UNLIMITED }));
    let person = ("`Person` is no entity of this subgraph", 1);
    assert_eq!(ask(20), answer(&[person], r#"[{"id":"a"},null,{"id":"b"},{"id":"a"}]"#));
    assert_eq!(calls.take(), ["Dear a b"]);
    assert_eq!(ask(19), answer(&[(SPENT, 0), person, (SPENT, 2), (SPENT, 3)], "[null,null,null,null]"));
    assert_eq!(calls.take(), [""; 0]);
}

/// A request that is stopped while a loader runs has no `_entities`, which cannot be null.
#[test]
fn a_request_that_is_stopped() {
    struct Held(Arc<Gate>);
    impl Loader for Held {
        type Key = Id;
        type Value = Team;
        async fn load(&self, ids: &[Id]) -> Vec<Loaded<Team>> {
            self.0.wait(1).await;
            ids.iter().map(|id| Loaded::Found(Team { id: id.clone() })).collect()
        }
    }
    let service = one::<Held>("id", |team| team.read("id"));
    for stops in [false, true] {
        let (gate, stop) = (Arc::<Gate>::default(), Stop::new());
        let context = Context::new().with(Held(gate.clone()));
        let (document, variables) = (document("... on Team { id }"), named("Team", &["a"]));
        let mut request = Task::new(service.execute(&document, None, Some(&variables), Request::new(&context).stop(&stop)));
        request.expect_parked();
        if stops {
            stop.now();
            let expected = failed(&[("field `_entities` was not resolved: the request was stopped", 23, r#"["_entities"]"#)], "null");
            assert_eq!(String::from_utf8(request.expect_done().to_json()).unwrap(), expected);
        } else {
            gate.open(1);
            assert_eq!(String::from_utf8(request.expect_done().to_json()).unwrap(), answer(&[], r#"[{"id":"a"}]"#));
        }
    }
}

/// Every loader that an entity is found by is one that the context has to have, also if a request
/// names none of its entities.
#[test]
fn a_loader_that_the_context_lacks() {
    let shop = Shop::new();
    let mut lacking = shop.service.lacking(&Context::new());
    lacking.sort();
    let of = |name: &str| format!("the context has no loader `federation_entities::{name}`");
    let batches = "the context has no context value of type `federation_entities::Batches`".to_owned();
    assert_eq!(lacking, [batches, of("ProductByMaker"), of("ProductBySku"), of("TeamById"), of("UserByEmail"), of("UserById")]);
    assert_eq!(shop.service.lacking(&shop.context), [""; 0]);

    let context = Context::new().with(Dear(Calls::default()));
    let panic = panic_of(|| _ = ask_with(&shop.service, "{ _entities(representations: []) { __typename } }", None, Request::new(&context))).unwrap();
    assert_eq!(panic, "the request has no loader `federation_entities::UserById`, which field `_entities` needs");
}
