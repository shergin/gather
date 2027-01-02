//! Rules of types: every way that an object of a type comes into a response, each a test of its own,
//! with a rule that asks about the object and with one that asks about the request. What a rule says
//! no to is nowhere in the response, and what need not run for it does not.
//!
//! How a rule is written is in `rule_forms`, what directives say in `directive_rules`, the entities of
//! a federated graph in `federation_rules`, and what the macros write in `derive_rules`.

mod rule_kit;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use manifold::engine::Yield;
use manifold::*;
use rule_kit::*;

// ---- The schema -------------------------------------------------------------------------

// What only its owner may see, and the staff.
#[derive(Object, Clone)]
struct Secret {
    id: i32,
    text: String,
}

// What everybody may.
#[derive(Object, Clone)]
struct Notice {
    id: i32,
}

fn secret(id: i32) -> Secret {
    Secret { id, text: format!("hush {id}") }
}

#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node {
    Secret(Secret),
    Notice(Notice),
}

#[derive(Union)]
enum Found {
    Notice(Notice),
    Secret(Secret),
}

#[derive(Object)]
struct Query {
    // Members of a struct are lent, and need no resolver.
    kept: Option<Secret>,
    strict: Option<Vec<Secret>>,
    shared: Option<Arc<Secret>>,
    all_shared: Vec<Option<Arc<Secret>>>,
    holders: Vec<Holder>,
}

// Two of these may have one secret.
#[derive(Object)]
struct Holder {
    of: i32,
}

#[derive(Object)]
struct Mutation;

#[derive(Object)]
struct Subscription;

struct SecretById;

impl Loader for SecretById {
    type Key = i32;
    type Value = Secret;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Secret>> {
        ids.iter().map(|id| Loaded::Found(secret(*id))).collect()
    }
}

/// The secrets of two owners, for each key.
struct SecretsUpTo(Ran);

impl Loader for SecretsUpTo {
    type Key = i32;
    type Value = Vec<Secret>;

    async fn load(&self, most: &[i32]) -> Vec<Loaded<Vec<Secret>>> {
        self.0.add(format!("up to {most:?}"));
        most.iter().map(|most| Loaded::Found((1..=*most).map(secret).collect())).collect()
    }
}

struct NodeById(Ran);

impl Loader for NodeById {
    type Key = i32;
    type Value = Node;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Node>> {
        self.0.add(format!("nodes {ids:?}"));
        ids.iter().map(|id| Loaded::Found(if *id > 5 { Node::Notice(Notice { id: *id }) } else { Node::Secret(secret(*id)) })).collect()
    }
}

#[resolvers]
impl Query {
    fn one(&self, id: i32, ran: &Ran) -> Option<Secret> {
        ran.add(format!("one {id}"));
        Some(secret(id))
    }

    fn sure(&self, id: i32, ran: &Ran) -> Secret {
        ran.add(format!("sure {id}"));
        secret(id)
    }

    async fn awaited(&self, id: i32, ran: &Ran) -> Result<Option<Secret>, String> {
        ran.add(format!("awaited {id}"));
        Pause(2).await;
        Ok(Some(secret(id)))
    }

    fn list(&self, ran: &Ran) -> Vec<Option<Secret>> {
        ran.add("list");
        vec![Some(secret(1)), None, Some(secret(2)), Some(secret(1))]
    }

    fn lists(&self, ran: &Ran) -> Vec<Option<Vec<Secret>>> {
        ran.add("lists");
        vec![Some(vec![secret(1)]), Some(vec![secret(1), secret(2)]), Some(vec![])]
    }

    fn loose_lists(&self) -> Vec<Vec<Option<Secret>>> {
        vec![vec![Some(secret(2))], vec![Some(secret(1)), Some(secret(2))]]
    }

    fn lent(&self, ran: &Ran) -> Vec<Option<&Secret>> {
        ran.add("lent");
        self.strict.iter().flatten().map(Some).collect()
    }

    fn node(&self, id: i32, ran: &Ran) -> Option<Node> {
        ran.add(format!("node {id}"));
        Some(Node::Secret(secret(id)))
    }

    fn nodes(&self) -> Vec<Option<Node>> {
        vec![Some(Node::Secret(secret(2))), Some(Node::Notice(Notice { id: 7 })), Some(Node::Secret(secret(1)))]
    }

    fn found(&self, ran: &Ran) -> Vec<Option<Found>> {
        ran.add("found");
        vec![Some(Found::Secret(secret(1))), Some(Found::Notice(Notice { id: 7 })), Some(Found::Secret(secret(2)))]
    }

    fn loaded(&self, id: i32, secrets: Lookup<LoggedById>) -> Load<LoggedById> {
        secrets.load(id)
    }

    fn up_to(&self, most: i32, secrets: Lookup<SecretsUpTo>) -> Load<SecretsUpTo> {
        secrets.load(most)
    }

    fn loaded_node(&self, id: i32, nodes: Lookup<NodeById>) -> Load<NodeById> {
        nodes.load(id)
    }

    /// Awaits a load of what the field is then resolved with.
    async fn joined(&self, id: i32, secrets: Lookup<'_, LoggedById>) -> Result<Option<Secret>, Failure> {
        Ok(secrets.get(id).await?.map(|found| (*found).clone()))
    }
}

/// [`SecretById`] with a word about each call.
struct LoggedById(Ran);

impl Loader for LoggedById {
    type Key = i32;
    type Value = Secret;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Secret>> {
        self.0.add(format!("load {ids:?}"));
        SecretById.load(ids).await
    }
}

#[resolvers]
impl Holder {
    fn secret(&self, secrets: Lookup<LoggedById>) -> Load<LoggedById> {
        secrets.load(self.of)
    }

    fn sure(&self, secrets: Lookup<LoggedById>) -> Find<LoggedById> {
        secrets.find(self.of)
    }

    async fn batched(all: Vec<&Self>, ran: &Ran) -> Vec<Option<Secret>> {
        ran.add(format!("batched {}", all.len()));
        all.iter().map(|holder| Some(secret(holder.of))).collect()
    }
}

#[resolvers]
impl Mutation {
    fn change(&self, id: i32, ran: &Ran) -> Option<Secret> {
        ran.add(format!("changed {id}"));
        Some(secret(id))
    }

    fn note(&self, ran: &Ran) -> Option<Notice> {
        ran.add("noted");
        Some(Notice { id: 7 })
    }
}

#[resolvers]
impl Subscription {
    fn secrets(&self, ran: &Ran) -> EventStream<Option<Secret>> {
        ran.add("opened");
        EventStream::of([1, 2, 1].map(|id| Some(secret(id))))
    }

    fn nodes(&self) -> EventStream<Option<Node>> {
        EventStream::of([Node::Secret(secret(2)), Node::Notice(Notice { id: 7 }), Node::Secret(secret(1))].map(Some))
    }
}

/// What a schema's rule asks about.
#[derive(Clone, Copy, PartialEq, Debug)]
enum About {
    Object,
    Request,
}
use About::{Object as OfObject, Request as OfRequest};

/// A rule about a secret.
fn own(secret: &Secret, viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff || secret.id == viewer.id { Ok(()) } else { Err("not yours") }
}

/// A rule about the request.
fn staff(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff { Ok(()) } else { Err("not staff") }
}

fn query_of() -> Query {
    Query {
        kept: Some(secret(2)),
        strict: Some(vec![secret(1), secret(2)]),
        shared: Some(Arc::new(secret(2))),
        all_shared: [1, 2].map(|id| Some(Arc::new(secret(id)))).into(),
        holders: [1, 2, 2].map(|of| Holder { of }).into(),
    }
}

/// The schema with one rule of the type `Secret`.
fn service(about: About) -> Service {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Mutation>();
    b.register::<Subscription>();
    let secret = b.register::<Secret>();
    match about {
        OfObject => b.rule(secret, own),
        OfRequest => b.rule(secret, staff),
    };
    serve(built(b).serve().query(query_of()).mutation(Mutation).subscription(Subscription))
}

/// The context of Ada or of the staff, with every loader.
fn everything(viewer: Viewer) -> (Context, Ran) {
    let (context, ran) = context(viewer);
    (context.with(LoggedById(ran.clone())).with(SecretsUpTo(ran.clone())).with(NodeById(ran.clone())), ran)
}

/// Asks as Ada, who is number 1. With a rule about the object she may see the secret 1 and no other, and
/// with one about the request none. Checks the errors, each as the column of its field and its path, the
/// data, and what ran.
///
/// The staff may see all of it, and is asked for too: then there are no errors, and the secrets are there.
/// So it is the rule that keeps them back.
#[track_caller]
fn ada(about: About, document: &str, errors: &[(u32, &str)], data: &str, ran: &[&str]) {
    let service = service(about);
    let (context, list) = everything(ADA);
    let response = answered(&service, &context, document);
    for error in &response.errors {
        assert_eq!(error.kind, ErrorKind::Denied, "{document}: {}", error.message);
    }
    let text = String::from_utf8(Reply::Answered(response).to_json()).unwrap();
    let message = if about == OfObject { "not yours" } else { "not staff" };
    let errors: Vec<(&str, u32, &str)> = errors.iter().map(|(column, path)| (message, *column, *path)).collect();
    let expected = if errors.is_empty() { format!(r#"{{"data":{data}}}"#) } else { failed(&errors, data) };
    assert_eq!(text, expected, "{about:?}: {document}");
    assert!(!text.contains("hush 2"), "{text}");
    assert!(about == OfObject || !text.contains("hush") && !text.contains(r#""Secret""#), "{text}");
    assert_eq!(list.take(), ran, "{about:?}: what ran for {document}");

    let (context, _) = everything(STAFF);
    let response = answered(&service, &context, document);
    let data = String::from_utf8(response.data).unwrap();
    assert!(response.errors.is_empty() && data.contains("hush"), "{data}");
}

// ---- Fields and lists -------------------------------------------------------------------

/// A field that returns one. Only with an object at hand can a rule about it be asked, so the resolver
/// has run then, and has not where the request is asked about.
#[test]
fn an_object_of_a_field() {
    ada(OfObject, "{ one(id: 2) { __typename id text } }", &[(3, r#"["one"]"#)], r#"{"one":null}"#, &["one 2"]);
    ada(OfObject, "{ one(id: 1) { __typename id text } }", &[], r#"{"one":{"__typename":"Secret","id":1,"text":"hush 1"}}"#, &["one 1"]);
    ada(OfRequest, "{ one(id: 1) { __typename id text } }", &[(3, r#"["one"]"#)], r#"{"one":null}"#, &[]);
    for about in [OfObject, OfRequest] {
        ada(about, "{ kept { __typename text } }", &[(3, r#"["kept"]"#)], r#"{"kept":null}"#, &[]);
    }
}

/// Where the field may not be null, what is around it is.
#[test]
fn an_object_that_is_never_null() {
    ada(OfObject, "{ sure(id: 2) { text } }", &[(3, r#"["sure"]"#)], "null", &["sure 2"]);
    ada(OfRequest, "{ sure(id: 2) { text } }", &[(3, r#"["sure"]"#)], "null", &[]);
}

#[test]
fn an_object_that_is_waited_for() {
    ada(OfObject, "{ awaited(id: 2) { __typename text } }", &[(3, r#"["awaited"]"#)], r#"{"awaited":null}"#, &["awaited 2"]);
    ada(OfObject, "{ awaited(id: 1) { __typename text } }", &[], r#"{"awaited":{"__typename":"Secret","text":"hush 1"}}"#, &["awaited 1"]);
    ada(OfRequest, "{ awaited(id: 1) { __typename text } }", &[(3, r#"["awaited"]"#)], r#"{"awaited":null}"#, &[]);
}

/// A list stays as long as it is: an item that is denied is a null with an error. If it is the request
/// that is asked about, there is no list, and nobody hears how long it is.
#[test]
fn a_list() {
    ada(
        OfObject,
        "{ list { __typename text } }",
        &[(3, r#"["list",2]"#)],
        r#"{"list":[{"__typename":"Secret","text":"hush 1"},null,null,{"__typename":"Secret","text":"hush 1"}]}"#,
        &["list"],
    );
    ada(OfRequest, "{ list { __typename text } }", &[(3, r#"["list"]"#)], "null", &[]);
}

/// A list whose items are never null is not there if one of them is denied.
#[test]
fn a_list_without_nulls() {
    ada(OfObject, "{ strict { text } }", &[(3, r#"["strict",1]"#)], r#"{"strict":null}"#, &[]);
    ada(OfRequest, "{ strict { text } }", &[(3, r#"["strict"]"#)], r#"{"strict":null}"#, &[]);
}

#[test]
fn a_list_of_lists() {
    ada(OfObject, "{ lists { text } }", &[(3, r#"["lists",1,1]"#)], r#"{"lists":[[{"text":"hush 1"}],null,[]]}"#, &["lists"]);
    ada(OfRequest, "{ lists { text } }", &[(3, r#"["lists"]"#)], "null", &[]);
    ada(
        OfObject,
        "{ looseLists { __typename text } }",
        &[(3, r#"["looseLists",0,0]"#), (3, r#"["looseLists",1,1]"#)],
        r#"{"looseLists":[[null],[{"__typename":"Secret","text":"hush 1"},null]]}"#,
        &[],
    );
    ada(OfRequest, "{ looseLists { __typename text } }", &[(3, r#"["looseLists"]"#)], "null", &[]);
}

#[test]
fn objects_that_are_lent() {
    ada(OfObject, "{ lent { text } }", &[(3, r#"["lent",1]"#)], r#"{"lent":[{"text":"hush 1"},null]}"#, &["lent"]);
    ada(OfRequest, "{ lent { text } }", &[(3, r#"["lent"]"#)], "null", &[]);
}

#[test]
fn objects_in_an_arc() {
    for about in [OfObject, OfRequest] {
        ada(about, "{ shared { __typename text } }", &[(3, r#"["shared"]"#)], r#"{"shared":null}"#, &[]);
    }
    ada(OfObject, "{ allShared { text } }", &[(3, r#"["allShared",1]"#)], r#"{"allShared":[{"text":"hush 1"},null]}"#, &[]);
    ada(OfRequest, "{ allShared { text } }", &[(3, r#"["allShared"]"#)], "null", &[]);
}

/// One is denied in the one place and not in the other, under two names of one field.
#[test]
fn one_field_under_two_names() {
    ada(OfObject, "{ a: one(id: 2) { text } b: one(id: 1) { text } }", &[(3, r#"["a"]"#)], r#"{"a":null,"b":{"text":"hush 1"}}"#, &["one 2", "one 1"]);
    ada(OfRequest, "{ a: one(id: 2) { text } b: one(id: 1) { text } }", &[(3, r#"["a"]"#), (26, r#"["b"]"#)], r#"{"a":null,"b":null}"#, &[]);
}

/// Nothing is asked for what the request leaves out.
#[test]
fn a_field_that_is_left_out() {
    for about in [OfObject, OfRequest] {
        let service = service(about);
        denied(&service, ADA, "{ __typename one(id: 2) @include(if: false) { text } ... @skip(if: true) { kept { id } } }", &[], r#"{"__typename":"Query"}"#, &[]);
    }
}

// ---- Interfaces and unions --------------------------------------------------------------

/// As one of an interface it is the same object. Which type it is of is not known before it is there, and
/// another type of the interface has no such rule: so it is found and then kept back, whatever the rule
/// asks about.
#[test]
fn one_of_an_interface() {
    for about in [OfObject, OfRequest] {
        ada(about, "{ node(id: 2) { __typename id ... on Secret { text } } }", &[(3, r#"["node"]"#)], r#"{"node":null}"#, &["node 2"]);
    }
    let both = "{ nodes { __typename id ... on Secret { text } } }";
    ada(OfObject, both, &[(3, r#"["nodes",0]"#)], r#"{"nodes":[null,{"__typename":"Notice","id":7},{"__typename":"Secret","id":1,"text":"hush 1"}]}"#, &[]);
    ada(OfRequest, both, &[(3, r#"["nodes",0]"#), (3, r#"["nodes",2]"#)], r#"{"nodes":[null,{"__typename":"Notice","id":7},null]}"#, &[]);
}

/// A selection that has nothing for the type does not tell that there is one either.
#[test]
fn one_of_an_interface_that_nothing_is_asked_of() {
    let service = service(OfRequest);
    let nothing = |path: &'static str| ("not staff", 3, path);
    denied(&service, ADA, "{ nodes { ... on Notice { id } } }", &[nothing(r#"["nodes",0]"#), nothing(r#"["nodes",2]"#)], r#"{"nodes":[null,{"id":7},null]}"#, &[]);
    denied(&service, ADA, "{ found { ... on Notice { id } } }", &[nothing(r#"["found",0]"#), nothing(r#"["found",2]"#)], r#"{"found":[null,{"id":7},null]}"#, &["found"]);
}

#[test]
fn one_of_a_union() {
    let document = "{ found { __typename ... on Secret { id text } ... on Notice { id } } }";
    ada(OfObject, document, &[(3, r#"["found",2]"#)], r#"{"found":[{"__typename":"Secret","id":1,"text":"hush 1"},{"__typename":"Notice","id":7},null]}"#, &["found"]);
    ada(OfRequest, document, &[(3, r#"["found",0]"#), (3, r#"["found",2]"#)], r#"{"found":[null,{"__typename":"Notice","id":7},null]}"#, &["found"]);
}

// ---- Loads and batches ------------------------------------------------------------------

/// The loader is not called at all for who may see none.
#[test]
fn a_load() {
    ada(OfObject, "{ loaded(id: 2) { __typename text } }", &[(3, r#"["loaded"]"#)], r#"{"loaded":null}"#, &["load [2]"]);
    ada(OfObject, "{ loaded(id: 1) { __typename text } }", &[], r#"{"loaded":{"__typename":"Secret","text":"hush 1"}}"#, &["load [1]"]);
    ada(OfRequest, "{ loaded(id: 1) { __typename text } }", &[(3, r#"["loaded"]"#)], r#"{"loaded":null}"#, &[]);
}

/// Two parents have one secret, which is loaded once and is denied to both.
#[test]
fn a_load_that_two_parents_share() {
    ada(
        OfObject,
        "{ holders { of secret { __typename text } } }",
        &[(16, r#"["holders",1,"secret"]"#), (16, r#"["holders",2,"secret"]"#)],
        r#"{"holders":[{"of":1,"secret":{"__typename":"Secret","text":"hush 1"}},{"of":2,"secret":null},{"of":2,"secret":null}]}"#,
        &["load [1, 2]"],
    );
    ada(
        OfRequest,
        "{ holders { of secret { __typename text } } }",
        &[(16, r#"["holders",0,"secret"]"#), (16, r#"["holders",1,"secret"]"#), (16, r#"["holders",2,"secret"]"#)],
        r#"{"holders":[{"of":1,"secret":null},{"of":2,"secret":null},{"of":2,"secret":null}]}"#,
        &[],
    );
    // Two fields share it too, and where one may not be null its parent goes.
    ada(OfObject, "{ holders { secret { id } sure { text } } }", &[(13, r#"["holders",1,"secret"]"#), (27, r#"["holders",1,"sure"]"#)], "null", &["load [1, 2]"]);
}

#[test]
fn a_load_of_a_list() {
    ada(OfObject, "{ upTo(most: 2) { text } }", &[(3, r#"["upTo",1]"#)], "null", &["up to [2]"]);
    ada(OfObject, "{ upTo(most: 1) { text } }", &[], r#"{"upTo":[{"text":"hush 1"}]}"#, &["up to [1]"]);
    ada(OfRequest, "{ upTo(most: 1) { text } }", &[(3, r#"["upTo"]"#)], "null", &[]);
}

#[test]
fn a_load_of_one_of_an_interface() {
    for about in [OfObject, OfRequest] {
        ada(about, "{ loadedNode(id: 2) { __typename id ... on Secret { text } } }", &[(3, r#"["loadedNode"]"#)], r#"{"loadedNode":null}"#, &["nodes [2]"]);
    }
}

#[test]
fn a_load_that_a_resolver_waits_for() {
    ada(OfObject, "{ joined(id: 2) { text } }", &[(3, r#"["joined"]"#)], r#"{"joined":null}"#, &["load [2]"]);
    ada(OfRequest, "{ joined(id: 2) { text } }", &[(3, r#"["joined"]"#)], r#"{"joined":null}"#, &[]);
}

#[test]
fn a_batch() {
    ada(
        OfObject,
        "{ holders { batched { __typename text } } }",
        &[(13, r#"["holders",1,"batched"]"#), (13, r#"["holders",2,"batched"]"#)],
        r#"{"holders":[{"batched":{"__typename":"Secret","text":"hush 1"}},{"batched":null},{"batched":null}]}"#,
        &["batched 3"],
    );
    ada(
        OfRequest,
        "{ holders { batched { text } } }",
        &[(13, r#"["holders",0,"batched"]"#), (13, r#"["holders",1,"batched"]"#), (13, r#"["holders",2,"batched"]"#)],
        r#"{"holders":[{"batched":null},{"batched":null},{"batched":null}]}"#,
        &[],
    );
}

// ---- Mutations --------------------------------------------------------------------------

/// A rule is about reading. If it asks about what a mutation returns, the mutation has happened. If it
/// asks about the request, it is asked before, and nothing has.
#[test]
fn the_result_of_a_mutation() {
    ada(OfObject, "mutation { change(id: 2) { __typename text } }", &[(12, r#"["change"]"#)], r#"{"change":null}"#, &["changed 2"]);
    ada(OfObject, "mutation { change(id: 1) { __typename text } }", &[], r#"{"change":{"__typename":"Secret","text":"hush 1"}}"#, &["changed 1"]);
    ada(OfRequest, "mutation { change(id: 2) { __typename text } }", &[(12, r#"["change"]"#)], r#"{"change":null}"#, &[]);
}

/// One mutation that is denied does not keep the next from running.
#[test]
fn one_mutation_after_another() {
    let document = "mutation { a: change(id: 2) { text } note { id } b: change(id: 1) { text } }";
    ada(OfObject, document, &[(12, r#"["a"]"#)], r#"{"a":null,"note":{"id":7},"b":{"text":"hush 1"}}"#, &["changed 2", "noted", "changed 1"]);
    ada(OfRequest, document, &[(12, r#"["a"]"#), (50, r#"["b"]"#)], r#"{"a":null,"note":{"id":7},"b":null}"#, &["noted"]);
}

// ---- Subscriptions ----------------------------------------------------------------------

/// The replies to a subscription, or why it is refused, and what ran.
fn events(service: &Service, viewer: Viewer, document: &str) -> (Result<Vec<String>, String>, Vec<String>) {
    let (context, ran) = everything(viewer);
    let replies = match block_on(service.subscribe(document, None, None, Request::new(&context))) {
        Ok(mut subscription) => Ok(std::iter::from_fn(|| block_on(subscription.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()),
        Err(refusal) => Err(String::from_utf8(refusal.errors_json()).unwrap()),
    };
    (replies, ran.take())
}

/// An event is an object like any other, and one that is denied says nothing of the next.
#[test]
fn an_event_of_a_subscription() {
    let document = "subscription { secrets { __typename text } }";
    let (first, second) = (r#"{"data":{"secrets":{"__typename":"Secret","text":"hush 1"}}}"#, failed(&[("not yours", 16, r#"["secrets"]"#)], r#"{"secrets":null}"#));
    assert_eq!(events(&service(OfObject), ADA, document), (Ok(vec![first.into(), second, first.into()]), vec!["opened".to_owned()]));
    let (all, _) = events(&service(OfObject), STAFF, document);
    assert!(all.is_ok_and(|all| all.len() == 3 && all[1].contains("hush 2")));
}

/// With a rule about the request the subscription is not opened.
#[test]
fn the_opening_of_a_subscription() {
    let document = "subscription { secrets { __typename text } }";
    assert_eq!(events(&service(OfRequest), ADA, document), (Err(r#"[{"message":"not staff","locations":[{"line":1,"column":16}]}]"#.to_owned()), vec![]));
    let (all, ran) = events(&service(OfRequest), STAFF, document);
    assert!(all.is_ok_and(|all| all.len() == 3 && all[1].contains("hush 2")) && ran == ["opened"]);
}

/// One of an interface is known when the event is there.
#[test]
fn an_event_that_is_one_of_an_interface() {
    let document = "subscription { nodes { __typename id ... on Secret { text } } }";
    for (about, message, last) in [
        (OfObject, "not yours", r#"{"data":{"nodes":{"__typename":"Secret","id":1,"text":"hush 1"}}}"#.to_owned()),
        (OfRequest, "not staff", failed(&[("not staff", 16, r#"["nodes"]"#)], r#"{"nodes":null}"#)),
    ] {
        let no = failed(&[(message, 16, r#"["nodes"]"#)], r#"{"nodes":null}"#);
        assert_eq!(events(&service(about), ADA, document).0, Ok(vec![no, r#"{"data":{"nodes":{"__typename":"Notice","id":7}}}"#.to_owned(), last]), "{about:?}");
    }
}

/// Who somebody is may change while they listen. What the rule asks about the request, it asks again for
/// each event.
#[test]
fn a_request_that_changes_while_it_listens() {
    struct Badge(AtomicBool);
    impl Resource for Badge {}
    fn valid(badge: &Badge) -> bool {
        badge.0.load(SeqCst)
    }
    for of_type in [true, false] {
        let mut b = Schema::builder();
        b.register::<Query>();
        let secret = b.register::<Secret>();
        let subscription = b.object::<()>("Subscription");
        let field = b.subscribe(subscription, "secrets", secret, |_: &()| EventStream::of([1, 2, 3].map(self::secret)));
        if of_type {
            b.rule(secret, valid);
        } else {
            _ = field.rule(valid);
        }
        let service = serve(built(b).serve().query(query_of()).subscription(()));
        let context = Context::new().with(Badge(AtomicBool::new(true)));
        let mut subscription = block_on(service.subscribe("subscription { secrets { id } }", None, None, Request::new(&context))).unwrap_or_else(|refusal| panic!("{refusal:?}"));
        let mut next = |valid| {
            context.get::<Badge>().unwrap().0.store(valid, SeqCst);
            block_on(subscription.next()).map(|reply| String::from_utf8(reply.to_json()).unwrap())
        };
        assert_eq!(next(true).unwrap(), r#"{"data":{"secrets":{"id":1}}}"#);
        assert_eq!(next(false).unwrap(), failed(&[("not allowed", 16, r#"["secrets"]"#)], r#"{"secrets":null}"#));
        assert_eq!(next(true).unwrap(), r#"{"data":{"secrets":{"id":3}}}"#);
        assert_eq!(next(true), None);
        context.get::<Badge>().unwrap().0.store(false, SeqCst);
        assert!(block_on(service.subscribe("subscription { secrets { id } }", None, None, Request::new(&context))).is_err());
    }
}

// ---- Where operations start -------------------------------------------------------------

/// A rule of the type that an operation starts at is asked before any of it runs, and there are no data.
/// The error is of no field, and has neither a place nor a path. A subscription is not opened, which is
/// told where its field is.
#[test]
fn the_object_that_an_operation_starts_at() {
    struct Root(i32);
    fn of_root(root: &Root, viewer: &Viewer) -> Result<(), &'static str> {
        if viewer.staff || root.0 == viewer.id { Ok(()) } else { Err("not yours") }
    }
    let service = |about: About, on: &str, of: i32| {
        let mut b = Schema::builder();
        for name in ["Query", "Mutation", "Subscription"] {
            let ty = b.object::<Root>(name);
            if name == "Subscription" {
                b.subscribe(ty, "events", INT, |_: &Root, ran: &Ran| {
                    ran.add("opened");
                    EventStream::of([1, 2])
                });
            } else {
                b.field(ty, "a", INT, |_: &Root, ran: &Ran| {
                    ran.add("a");
                    1
                });
                b.field(ty, "b", INT, async |_: &Root, ran: &Ran| {
                    ran.add("b");
                    2
                });
            }
            if name == on {
                match about {
                    OfObject => b.rule(ty, of_root),
                    OfRequest => b.rule(ty, staff),
                };
            }
        }
        serve(built(b).serve().query(Root(of)).mutation(Root(of)).subscription(Root(of)))
    };
    for (about, message) in [(OfObject, "not yours"), (OfRequest, "not staff")] {
        let no = format!(r#"{{"errors":[{{"message":"{message}"}}],"data":null}}"#);
        for (name, operation) in [("Query", "query"), ("Mutation", "mutation")] {
            let service = service(about, name, 2);
            for document in ["{ a b }", "{ __typename }", "{ a @include(if: false) }"] {
                let (context, ran) = context(ADA);
                let response = answered(&service, &context, &format!("{operation} {document}"));
                assert_eq!(response.errors[0].kind, ErrorKind::Denied);
                assert_eq!(String::from_utf8(Reply::Answered(response).to_json()).unwrap(), no);
                assert_eq!(ran.take(), [""; 0]);
            }
            allowed(&service, STAFF, &format!("{operation} {{ a }}"), r#"{"a":1}"#, &["a"]);
            allowed(&service, STAFF, &format!("{operation} {{ b }}"), r#"{"b":2}"#, &["b"]);
            // The others are not asked about.
            let other = if operation == "query" { "mutation" } else { "query" };
            allowed(&service, ADA, &format!("{other} {{ a }}"), r#"{"a":1}"#, &["a"]);
        }
        let refused = Err(format!(r#"[{{"message":"{message}","locations":[{{"line":1,"column":16}}]}}]"#));
        assert_eq!(events(&service(about, "Subscription", 2), ADA, "subscription { events }"), (refused, vec![]), "{about:?}");
        let (all, _) = events(&service(about, "Subscription", 2), STAFF, "subscription { events }");
        assert_eq!(all.unwrap().len(), 2);
    }
    allowed(&service(OfObject, "Query", 1), ADA, "{ a }", r#"{"a":1}"#, &["a"]);
}

/// A field may return the object that queries start at, and it is asked about there as well.
#[test]
fn the_query_object_as_the_object_of_a_field() {
    struct Root {
        count: AtomicUsize,
    }
    /// Says yes the first time it is asked, and no more.
    fn once(root: &Root) -> bool {
        root.count.fetch_add(1, SeqCst) == 0
    }
    let mut b = Schema::builder();
    let query = b.object::<Root>("Query");
    b.field(query, "again", query, by_ref(|root: &Root| root));
    b.rule(query, once);
    let service = service_of(b, Root { count: AtomicUsize::new(0) });
    denied(&service, ADA, "{ __typename again { __typename } }", &[("not allowed", 14, r#"["again"]"#)], r#"{"__typename":"Query","again":null}"#, &[]);
}

fn service_of(b: SchemaBuilder, query: impl AnyRow) -> Service {
    serve(built(b).serve().query(query))
}

// ---- Interfaces that have rules ---------------------------------------------------------

/// The schema with what `say` adds to it, which may have a rule for the interface.
fn with(say: impl FnOnce(&mut SchemaBuilder)) -> Service {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Mutation>();
    say(&mut b);
    serve(built(b).serve().query(query_of()).mutation(Mutation))
}

/// A rule of an interface is one of each object type that implements it, also where that is reached as
/// itself: there is no way around the interface. About the request it is asked before a field of the
/// interface, and of a union whose every type implements it, and then nothing is looked up.
#[test]
fn a_rule_of_an_interface() {
    let service = with(|b| {
        let node = b.register_interface::<Node>();
        b.rule(node, staff);
    });
    let (ada, ran) = everything(ADA);
    for (document, path, data) in [
        ("{ one(id: 1) { __typename } }", r#"["one"]"#, r#"{"one":null}"#),
        ("{ node(id: 1) { __typename } }", r#"["node"]"#, r#"{"node":null}"#),
        ("{ loadedNode(id: 1) { id } }", r#"["loadedNode"]"#, r#"{"loadedNode":null}"#),
        ("{ found { __typename } }", r#"["found"]"#, "null"),
        ("{ nodes { ... on Notice { id } } }", r#"["nodes"]"#, "null"),
    ] {
        let response = answered(&service, &ada, document);
        let errors: Vec<(ErrorKind, &str, String)> = response.errors.iter().map(|error| (error.kind, &*error.message, error.path_json())).collect();
        assert_eq!((errors, std::str::from_utf8(&response.data).unwrap()), (vec![(ErrorKind::Denied, "not staff", path.to_owned())], data), "{document}");
        assert_eq!(ran.take(), [""; 0], "{document}");
    }
    denied(&service, ADA, "mutation { note { id } }", &[("not staff", 12, r#"["note"]"#)], r#"{"note":null}"#, &[]);
    allowed(
        &service,
        STAFF,
        "{ one(id: 1) { text } found { __typename } }",
        r#"{"one":{"text":"hush 1"},"found":[{"__typename":"Secret"},{"__typename":"Notice"},{"__typename":"Secret"}]}"#,
        &["one 1", "found"],
    );
}

/// What asks about the object is asked when there is one, also if it stands before every type of an interface.
#[test]
fn rules_that_stand_before_every_type() {
    let found = "{ found { __typename } }";
    let each = |message: &'static str| [0, 1, 2].map(|at| (message, 3, [r#"["found",0]"#, r#"["found",1]"#, r#"["found",2]"#][at]));
    let none = r#"{"found":[null,null,null]}"#;
    let of_objects = with(|b| {
        let (secret, notice) = (b.register::<Secret>(), b.register::<Notice>());
        b.rule(secret, |_: &Secret, viewer: &Viewer| viewer.staff).rule(notice, |_: &Notice, viewer: &Viewer| viewer.staff);
    });
    denied(&of_objects, ADA, found, &each("not allowed"), none, &["found"]);
    // One function that is given to each of them is two rules, which may be told apart by what they hold.
    let twice = with(|b| {
        let (secret, notice) = (b.register::<Secret>(), b.register::<Notice>());
        b.rule(secret, staff).rule(notice, staff);
    });
    denied(&twice, ADA, found, &each("not staff"), none, &["found"]);
}

/// With a rule of its own beside that of the interface, a type has both: the one is asked before the field,
/// and the other of the object.
#[test]
fn a_rule_of_an_interface_and_one_of_its_types() {
    let service = with(|b| {
        let (node, secret) = (b.register_interface::<Node>(), b.register::<Secret>());
        b.rule(node, |viewer: &Viewer| if viewer.id < 5 { Ok(()) } else { Err("above 4") });
        b.rule(secret, own);
    });
    denied(&service, ADA, "{ node(id: 2) { id } }", &[("not yours", 3, r#"["node"]"#)], r#"{"node":null}"#, &["node 2"]);
    denied(&service, Viewer { id: 5, staff: false }, "{ node(id: 5) { id } }", &[("above 4", 3, r#"["node"]"#)], r#"{"node":null}"#, &[]);
    allowed(&service, ADA, "{ node(id: 1) { id } }", r#"{"node":{"id":1}}"#, &["node 1"]);
}

/// A rule of a field of an interface is one of that field of each object type, and of no other field.
#[test]
fn a_rule_of_a_field_of_an_interface() {
    let mut b = Schema::builder();
    let (query, mutation, secret, notice) = (b.register::<Query>(), b.register::<Mutation>(), b.register::<Secret>(), b.register::<Notice>());
    let numbered = b.interface("Numbered");
    b.declare(numbered, "id", INT.non_null()).rule(staff);
    b.implement(secret, numbered).implement(notice, numbered);
    b.field(query, "numbered", numbered, |query: &Query| query.kept.clone().map(Found::Secret));
    let service = serve(built(b).serve().query(query_of()).mutation(Mutation));
    _ = mutation;
    let no = |column: u32, path: &'static str| ("not staff", column, path);
    denied(&service, ADA, "{ numbered { id } }", &[no(14, r#"["numbered","id"]"#)], r#"{"numbered":null}"#, &[]);
    allowed(&service, ADA, "{ numbered { __typename ... on Secret { text } } }", r#"{"numbered":{"__typename":"Secret","text":"hush 2"}}"#, &[]);
    denied(&service, ADA, "{ one(id: 1) { id } }", &[no(16, r#"["one","id"]"#)], r#"{"one":null}"#, &["one 1"]);
    allowed(&service, ADA, "{ one(id: 1) { text } }", r#"{"one":{"text":"hush 1"}}"#, &["one 1"]);
    denied(&service, ADA, "mutation { note { id } }", &[no(19, r#"["note","id"]"#)], r#"{"note":null}"#, &["noted"]);
    let node = [no(35, r#"["node","id"]"#)];
    denied(&service, ADA, "{ node(id: 1) { ... on Numbered { id } } }", &node, r#"{"node":null}"#, &["node 1"]);
    allowed(&service, STAFF, "{ numbered { id } }", r#"{"numbered":{"id":2}}"#, &[]);
}

/// An interface whose object types are all rows of one Rust type has an object to ask about.
#[test]
fn a_rule_about_the_rows_of_an_interface() {
    struct Shape {
        object: ObjectId,
        sides: i32,
    }
    impl Typed for Shape {
        fn object(&self) -> ObjectId {
            self.object
        }
    }
    fn few(shape: &Shape, viewer: &Viewer) -> Result<(), String> {
        if viewer.staff || shape.sides < 5 { Ok(()) } else { Err(format!("{} sides", shape.sides)) }
    }
    for of_field in [false, true] {
        let mut b = Schema::builder();
        let query = b.object::<Vec<Shape>>("Query");
        let (shape, round, square) = (b.interface_of::<Shape>("Shape"), b.object::<Shape>("Round"), b.object::<Shape>("Square"));
        for ty in [round, square] {
            b.implement(ty, shape);
            b.field(ty, "sides", INT, |shape: &Shape| shape.sides);
        }
        let sides = b.declare(shape, "sides", INT);
        if of_field {
            _ = sides.rule(few);
        } else {
            b.rule(shape, few);
        }
        b.field(query, "shapes", shape.list(), by_ref(|shapes: &Vec<Shape>| shapes));
        b.field(query, "squares", square.list(), by_ref(|shapes: &Vec<Shape>| &shapes[1..]));
        let rows = [(round.id(), 1), (square.id(), 4), (square.id(), 7)].map(|(ty, sides)| Shape { object: plan::object_id(ty), sides });
        let service = service_of(b, Vec::from(rows));
        let document = "{ shapes { __typename sides } squares { sides } }";
        if of_field {
            denied(
                &service,
                ADA,
                document,
                &[("7 sides", 23, r#"["shapes",2,"sides"]"#), ("7 sides", 41, r#"["squares",1,"sides"]"#)],
                r#"{"shapes":[{"__typename":"Round","sides":1},{"__typename":"Square","sides":4},{"__typename":"Square","sides":null}],"squares":[{"sides":4},{"sides":null}]}"#,
                &[],
            );
        } else {
            denied(
                &service,
                ADA,
                document,
                &[("7 sides", 3, r#"["shapes",2]"#), ("7 sides", 31, r#"["squares",1]"#)],
                r#"{"shapes":[{"__typename":"Round","sides":1},{"__typename":"Square","sides":4},null],"squares":[{"sides":4},null]}"#,
                &[],
            );
        }
        allowed(&service, STAFF, "{ squares { sides } }", r#"{"squares":[{"sides":4},{"sides":7}]}"#, &[]);
    }
}

/// An object type may be rows of another type than the interface says that all are. A rule about those rows
/// could not be asked of it, which is said when the schema is built.
#[test]
fn a_rule_about_rows_that_a_type_has_not() {
    struct Shape(ObjectId);
    impl Typed for Shape {
        fn object(&self) -> ObjectId {
            self.0
        }
    }
    struct Other;
    let build = |of_field: bool| {
        let mut b = Schema::builder();
        let (query, shape, other) = (b.object::<()>("Query"), b.interface_of::<Shape>("Shape"), b.object::<Other>("Other"));
        b.field(query, "other", other, |_: &()| Some(Other));
        b.implement(other, shape);
        b.field(other, "sides", INT, |_: &Other| 1);
        let sides = b.declare(shape, "sides", INT);
        if of_field {
            _ = sides.rule(|_: &Shape| true);
        } else {
            b.rule(shape, |_: &Shape| true);
        }
        code_errors(b)
    };
    let (asked, has) = (std::any::type_name::<Shape>(), std::any::type_name::<Other>());
    assert_eq!(build(false), [format!("a rule of type `Other` asks about rows of type `{asked}`, and `Other` has rows of type `{has}`")]);
    assert_eq!(build(true), [format!("a rule of field `Other.sides` asks about rows of type `{asked}`, and `Other` has rows of type `{has}`")]);
}

/// Each interface that a type implements may have rules, and they are asked before the type's own, in the
/// order in which the type names the interfaces.
#[test]
fn rules_of_several_interfaces() {
    fn say(what: &'static str) -> impl Fn(&Ran, &Viewer) -> Result<(), &'static str> {
        move |ran, viewer| {
            ran.add(what);
            if viewer.id == 9 && what == "named" { Err(what) } else { Ok(()) }
        }
    }
    let mut b = Schema::builder();
    let (query, node, named, user) = (b.object::<i32>("Query"), b.interface("Node"), b.interface("Named"), b.object::<i32>("User"));
    b.field(query, "user", user, by_ref(|id: &i32| id));
    b.rule(user, say("user")).rule(named, say("named")).rule(node, say("node"));
    b.implement(named, node).implement(user, named).implement(user, node);
    b.declare(node, "id", INT).rule(say("node.id"));
    b.declare(named, "id", INT).rule(say("named.id"));
    b.field(user, "id", INT, |id: &i32| *id).rule(say("user.id"));
    let schema = built(b);
    let names = schema.rules().iter().map(|(coordinate, rules)| (coordinate.to_owned(), rules.len())).collect::<Vec<_>>();
    assert_eq!(names, [("Query.user".to_owned(), 0), ("User".to_owned(), 3), ("User.id".to_owned(), 6)]);
    let service = serve(schema.serve().query(5));
    // Those of the type before the field that returns it, and again for the object that is there.
    let of_type = ["named", "node", "user"];
    allowed(&service, ADA, "{ user { id } }", r#"{"user":{"id":5}}"#, &[&of_type[..], &of_type, &["named.id", "node.id", "user.id"]].concat());
    denied(&service, Viewer { id: 9, staff: false }, "{ user { id } }", &[("named", 3, r#"["user"]"#)], r#"{"user":null}"#, &["named"]);
}

// ---- Several rules ----------------------------------------------------------------------

/// All have to say yes. They are asked in the order in which they are given, those about the request
/// first, until one says no, and what that one says is the error.
#[test]
fn several_rules_of_a_type_and_a_field() {
    /// Says no to a viewer of this number.
    fn no_to(id: i32, what: &'static str) -> impl Fn(&Viewer, &Ran) -> Result<(), String> {
        move |viewer, ran| {
            ran.add(what);
            if viewer.id == id { Err(format!("no to {id}")) } else { Ok(()) }
        }
    }
    /// The same for an object.
    fn none_for(id: i32, what: &'static str) -> impl Fn(&Secret, &Viewer, &Ran) -> Result<(), String> {
        move |_, viewer, ran| {
            ran.add(what);
            if viewer.id == id { Err(format!("none for {id}")) } else { Ok(()) }
        }
    }
    let mut b = Schema::builder();
    let (query, secret) = (b.object::<Secret>("Query"), b.object::<Secret>("Secret"));
    b.field(query, "secret", secret, |secret: &Secret, ran: &Ran| {
        ran.add("secret");
        Some(secret.clone())
    })
    .rule(no_to(3, "field"));
    b.rule(secret, none_for(1, "of each")).rule(secret, no_to(2, "of type"));
    b.field(secret, "text", STRING, |secret: &Secret| secret.text.clone()).rule(none_for(4, "text of each")).rule(no_to(5, "text"));
    let service = service_of(b, self::secret(7));
    let ask = |id: i32| {
        let (context, ran) = context(Viewer { id, staff: false });
        let response = answered(&service, &context, "{ secret { text } }");
        (response.errors.iter().map(|error| format!("{} {}", error.path_json(), error.message)).collect::<Vec<_>>().join(", "), ran.take().join(", "))
    };
    let (text, secret) = (r#"["secret","text"]"#, r#"["secret"]"#);
    // Of the type's rules the one about the request is asked before the field, after the field's own.
    assert_eq!(ask(3), (format!("{secret} no to 3"), "field".to_owned()));
    assert_eq!(ask(2), (format!("{secret} no to 2"), "field, of type".to_owned()));
    assert_eq!(ask(1), (format!("{secret} none for 1"), "field, of type, secret, of each".to_owned()));
    assert_eq!(ask(5), (format!("{text} no to 5"), "field, of type, secret, of each, of type, text".to_owned()));
    assert_eq!(ask(4), (format!("{text} none for 4"), "field, of type, secret, of each, of type, text, text of each".to_owned()));
    assert_eq!(ask(0).0, "");
}

// ---- What it costs ----------------------------------------------------------------------

/// What a rule keeps from running is not paid for: not by the objects that are told no, and not at all
/// where the request is.
#[test]
fn what_is_denied_is_not_charged() {
    fn own_number(holder: &Holder, viewer: &Viewer) -> bool {
        viewer.staff || holder.of == viewer.id
    }
    for (about, ada, ran) in [(OfObject, 10, &["cost 1"][..]), (OfRequest, 0, &[])] {
        let mut b = Schema::builder();
        let (query, holder) = (b.object::<Vec<Holder>>("Query"), b.object::<Holder>("Holder"));
        b.field(query, "holders", holder.list(), by_ref(|holders: &Vec<Holder>| holders));
        let field = b.field(holder, "cost", INT, async |holders: Vec<&Holder>, ran: &Ran| {
            ran.add(format!("cost {}", holders.len()));
            holders.iter().map(|holder| holder.of).collect::<Vec<i32>>()
        });
        let field = field.cost(10);
        _ = if about == OfObject { field.rule(own_number) } else { field.rule(staff) };
        let service = service_of(b, [1, 2, 3].map(|of| Holder { of }).into_iter().collect::<Vec<_>>());
        for (viewer, spent, calls) in [(ADA, ada, ran), (STAFF, 30, &["cost 3"][..])] {
            let (context, list) = context(viewer);
            let response = answered(&service, &context, "{ holders { cost } }");
            assert_eq!((response.spent, list.take()), (spent, calls.iter().map(|call| call.to_string()).collect::<Vec<_>>()), "{about:?}");
        }
    }
}

// ---- Text -------------------------------------------------------------------------------

/// A resolver that hands over the text of an object has told nobody what is in it, and no rule could be
/// asked. So its field fails, and nothing of the text is passed on, wherever below it the rule stands.
#[test]
fn an_object_as_a_text() {
    struct Written(&'static str);
    impl engine::PureKernel for Written {
        fn row_type(&self) -> engine::RowType {
            engine::RowType::of::<Query>()
        }
        fn resolve<'a>(&self, _: engine::Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
            out.raw(self.0)
        }
    }
    for about in [None, Some(OfObject), Some(OfRequest)] {
        let mut b = Schema::builder();
        let (query, holder, secret) = (b.register::<Query>(), b.register::<Holder>(), b.register::<Secret>());
        b.field(query, "writtenSecret", secret, Written(r#"{"text":"hush 1"}"#));
        b.field(query, "writtenHolder", holder, Written(r#"{"secret":{"text":"hush 1"}}"#));
        match about {
            None => {}
            Some(OfObject) => _ = b.rule(secret, own),
            Some(OfRequest) => _ = b.rule(secret, staff),
        }
        let service = serve(built(b).serve().query(query_of()));
        let (context, _) = everything(STAFF);
        for (document, name, data) in [
            ("{ writtenSecret { text } }", "writtenSecret", r#"{"writtenSecret":{"text":"hush 1"}}"#),
            ("{ writtenHolder { secret { text } } }", "writtenHolder", r#"{"writtenHolder":{"secret":{"text":"hush 1"}}}"#),
        ] {
            let response = answered(&service, &context, document);
            let (kinds, text): (Vec<ErrorKind>, _) = (response.errors.iter().map(|error| error.kind).collect(), String::from_utf8(response.data).unwrap());
            match about {
                None => assert_eq!((&*kinds, &*text), (&[][..], data)),
                Some(_) => assert_eq!((&*kinds, &*text), (&[ErrorKind::Mistake][..], &*format!(r#"{{"{name}":null}}"#)), "{about:?}"),
            }
        }
        // What has no such object below it may be a text.
        let response = answered(&service, &context, "{ writtenHolder { of } }");
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    }
}
