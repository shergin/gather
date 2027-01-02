//! Rules in a subgraph: the entities that a router asks for, by a loader and by what it sends; and the
//! directives of the federation in files, which nobody has to say anything of, and may have a rule for.

#![cfg(feature = "federation")]

mod files_kit;
mod rule_kit;

use files_kit::from;
use manifold::federation::{Representation, Subgraph, authenticated, shareable, tag};
use manifold::*;
use rule_kit::*;

// ---- Entities -----------------------------------------------------------------------------

#[derive(Object)]
struct Query {
    ok: bool,
}

#[derive(Object, Clone)]
struct Secret {
    id: Id,
    text: Option<String>,
}

#[derive(Object, Clone)]
struct Note {
    id: Id,
    text: Option<String>,
}

#[derive(Object, Clone)]
struct Open {
    id: Id,
}

#[derive(Interface, Clone)]
#[graphql(fields = ["id"])]
#[allow(dead_code)]
enum Node {
    Secret(Secret),
    Note(Note),
}

fn secret(id: &str) -> Secret {
    Secret { id: id.into(), text: Some(format!("hush {id}")) }
}

struct SecretById(Ran);

impl Loader for SecretById {
    type Key = Id;
    type Value = Secret;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Secret>> {
        self.0.add(format!("load {}", ids.iter().map(|id| &*id.0).collect::<Vec<_>>().join(" ")));
        ids.iter().map(|id| Loaded::Found(secret(&id.0))).collect()
    }
}

struct NodeById(Ran);

impl Loader for NodeById {
    type Key = Id;
    type Value = Node;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Node>> {
        self.0.add("nodes");
        ids.iter().map(|id| Loaded::Found(Node::Secret(secret(&id.0)))).collect()
    }
}

fn own(id: &Id, viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff || id.0 == viewer.id.to_string() { Ok(()) } else { Err("not yours") }
}

fn staff(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff { Ok(()) } else { Err("not staff") }
}

/// A subgraph with secrets, found by a loader, notes, made of what the router sends, and something open, with
/// what `say` says of them.
fn subgraph(say: impl FnOnce(&mut SchemaBuilder)) -> Service {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    say(&mut b);
    let note = |note: Representation<'_>| {
        let id: Id = note.read("id")?;
        Ok(Note { text: Some(format!("hush {id}")), id })
    };
    let subgraph = Subgraph::builder().entity::<SecretById>("id", |secret| secret.read("id")).extension("id", note).extension("id", |open| Ok(Open { id: open.read("id")? }));
    serve(subgraph.build(b, query).unwrap_or_else(|error| panic!("{error}")).into_schema().serve().query(Query { ok: true }))
}

/// Asks for entities of these types and ids, for the data, the errors, and what ran.
fn entities(service: &Service, viewer: Viewer, wanted: &[(&str, &str)]) -> (String, Vec<String>, Vec<String>) {
    let (context, ran) = context(viewer);
    let context = context.with(SecretById(ran.clone())).with(NodeById(ran.clone()));
    let wanted: Vec<String> = wanted.iter().map(|(ty, id)| format!(r#"{{"__typename":"{ty}","id":"{id}"}}"#)).collect();
    let document = "query($r: [_Any!]!) { _entities(representations: $r) { __typename ... on Secret { id text } ... on Note { id text } ... on Open { id } } }";
    let Reply::Answered(response) = block_on(service.execute(document, None, Some(&format!(r#"{{"r":[{}]}}"#, wanted.join(","))), Request::new(&context))) else { panic!("it is answered") };
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied), "{:?}", response.errors);
    let errors = response.errors.iter().map(|error| format!("{}: {}", error.path_json(), error.message)).collect();
    (String::from_utf8(response.data).unwrap(), errors, ran.take())
}

/// A router comes to an object past every field that returns it. It is asked about all the same, whether a
/// loader found it or it was made of what the router sent, and one that is denied says nothing of the others.
#[test]
fn an_entity_by_a_rule_about_the_object() {
    let service = subgraph(|b| {
        let (secret, note) = (b.register::<Secret>(), b.register::<Note>());
        b.rule(secret, |secret: &Secret, viewer: &Viewer| own(&secret.id, viewer)).rule(note, |note: &Note, viewer: &Viewer| own(&note.id, viewer));
    });
    let all = [("Secret", "1"), ("Secret", "2"), ("Note", "1"), ("Note", "2"), ("Open", "2")];
    let (data, errors, ran) = entities(&service, ADA, &all);
    assert_eq!(data, r#"{"_entities":[{"__typename":"Secret","id":"1","text":"hush 1"},null,{"__typename":"Note","id":"1","text":"hush 1"},null,{"__typename":"Open","id":"2"}]}"#);
    assert_eq!(errors, [r#"["_entities",1]: not yours"#, r#"["_entities",3]: not yours"#]);
    assert_eq!(ran, ["load 1 2"]);
    let (data, errors, _) = entities(&service, STAFF, &all);
    assert!(errors.is_empty() && !data.contains("null"), "{data}");
}

/// With a rule about the request, none of them is there. They are one of a union with others that may be read,
/// and so are found first.
#[test]
fn an_entity_by_a_rule_about_the_request() {
    let service = subgraph(|b| {
        let (secret, note) = (b.register::<Secret>(), b.register::<Note>());
        b.rule(secret, staff).rule(note, staff);
    });
    let (data, errors, _) = entities(&service, ADA, &[("Secret", "1"), ("Note", "1"), ("Open", "1")]);
    assert_eq!(data, r#"{"_entities":[null,null,{"__typename":"Open","id":"1"}]}"#);
    assert_eq!(errors, [r#"["_entities",0]: not staff"#, r#"["_entities",1]: not staff"#]);
    let (data, errors, _) = entities(&service, STAFF, &[("Secret", "1"), ("Note", "1")]);
    assert!(errors.is_empty() && data.matches("hush 1").count() == 2, "{data}");
}

/// Where one rule stands before every entity of the subgraph, nothing is looked up for who is told no.
#[test]
fn one_rule_before_every_entity() {
    let text = r#"directive @internal on OBJECT type Query { ok: Boolean } type Secret @internal @key(fields: "id") { id: ID! text: String } type Note @internal @key(fields: "id") { id: ID! text: String }"#;
    let service = |every: bool| {
        let mut b = from(&if every { text.to_owned() } else { text.replace("type Note @internal", "type Note") });
        let query = b.register::<Query>();
        b.directive("internal", staff);
        let note = |note: Representation<'_>| Ok(Note { id: note.read("id")?, text: None });
        let subgraph = Subgraph::builder().entity::<SecretById>("id", |secret| secret.read("id")).extension("id", note);
        serve(subgraph.build(b, query).unwrap_or_else(|error| panic!("{error}")).into_schema().serve().query(Query { ok: true }))
    };
    let ask = |service: &Service| {
        let (context, ran) = context(ADA);
        let document = "query($r: [_Any!]!) { _entities(representations: $r) { ... on Secret { text } } }";
        let variables = r#"{"r":[{"__typename":"Secret","id":"1"}]}"#;
        let reply = block_on(service.execute(document, None, Some(variables), Request::new(&context.with(SecretById(ran.clone())))));
        (String::from_utf8(reply.to_json()).unwrap(), ran.take())
    };
    assert_eq!(ask(&service(true)), (failed(&[("not staff", 23, r#"["_entities"]"#)], "null"), vec![]));
    assert_eq!(ask(&service(false)), (failed(&[("not staff", 23, r#"["_entities",0]"#)], r#"{"_entities":[null]}"#), vec!["load 1".to_owned()]));
}

/// An entity that is found as one of an interface is asked about as what it is.
#[test]
fn an_entity_of_an_interface() {
    for (of_interface, message) in [(true, "not staff"), (false, "not yours")] {
        let mut b = Schema::builder();
        let query = b.register::<Query>();
        let (node, secret) = (b.register_interface::<Node>(), b.register::<Secret>());
        match of_interface {
            true => b.rule(node, staff),
            false => b.rule(secret, |secret: &Secret, viewer: &Viewer| own(&secret.id, viewer)),
        };
        let note = |note: Representation<'_>| Ok(Note { id: note.read("id")?, text: None });
        let subgraph = Subgraph::builder().entity::<SecretById>("id", |secret| secret.read("id")).extension("id", note).entity::<NodeById>("id", |node| node.read("id"));
        let service = serve(subgraph.build(b, query).unwrap_or_else(|error| panic!("{error}")).into_schema().serve().query(Query { ok: true }));
        let (context, ran) = context(ADA);
        let context = context.with(SecretById(ran.clone())).with(NodeById(ran.clone()));
        let document = "query($r: [_Any!]!) { _entities(representations: $r) { __typename ... on Node { id } } }";
        let reply = block_on(service.execute(document, None, Some(r#"{"r":[{"__typename":"Node","id":"2"},{"__typename":"Secret","id":"2"}]}"#), Request::new(&context)));
        let text = String::from_utf8(reply.to_json()).unwrap();
        assert!(text.contains(message) && !text.contains(r#""id""#) && !text.contains(r#""Secret""#), "{text}");
    }
}

/// A rule of the query object stands before what a router asks for too, the text of the subgraph among it.
#[test]
fn a_rule_of_the_query_object() {
    let service = subgraph(|b| {
        let query = b.register::<Query>();
        b.rule(query, staff);
    });
    let response = answered(&service, &context(ADA).0, "{ _service { sdl } }");
    assert_eq!((response.data, &*response.errors[0].message), (b"null".to_vec(), "not staff"));
    assert!(answered(&service, &context(STAFF).0, "{ _service { sdl } }").errors.is_empty());
}

// ---- The directives of the federation in files -----------------------------------------------

/// Each directive of the federation, as files use it.
const OF_THE_FEDERATION: [&str; 20] = [
    "type Query { ok: Boolean @cacheTag(format: \"b\") }",
    "extend schema @composeDirective(name: \"@a\") type Query { ok: Boolean }",
    "type Query @context(name: \"a\") { ok: Boolean }",
    "type Query { ok: Boolean @cost(weight: 3) }",
    "type Query { ok: Boolean @external }",
    "type Query { ok: Boolean @inaccessible }",
    "type Query { ok: Boolean } type Node @interfaceObject { id: ID }",
    "type Query { ok: Boolean } type User @key(fields: \"id\", resolvable: false) { id: ID }",
    "type Query { ok: Boolean @listSize(assumedSize: 3) }",
    "type Query { ok: Boolean @override(from: \"a\", label: \"percent(1)\") }",
    "type Query { ok: Boolean @provides(fields: \"a\") }",
    "type Query { ok: Boolean @requires(fields: \"a\") }",
    "type Query @shareable { ok: Boolean } extend type Query @shareable",
    "extend schema @tag(name: \"a\") type Query { ok: Boolean @tag(name: \"b\") }",
    "type Query @extends { ok: Boolean }",
    "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.3\", import: [\"@key\"]) type Query { ok: Boolean }",
    "type Query { ok: Boolean @authenticated }",
    "type Query @authenticated { ok: Boolean }",
    "type Query { ok: Boolean @policy(policies: [[\"a\"]]) }",
    "type Query { ok: Boolean @requiresScopes(scopes: [[\"a\"]]) }",
];

/// A subgraph that is this file, with what `say` says of its directives.
fn of_file(text: &str, say: impl FnOnce(&mut SchemaBuilder)) -> Result<Subgraph, Vec<String>> {
    let mut b = from(text);
    let query = b.register::<Query>();
    say(&mut b);
    Subgraph::builder().build(b, query).map_err(|error| match error {
        SchemaError::Schema(errors) => errors.iter().map(|error| error.to_string()).collect(),
        SchemaError::Code(errors) => errors.iter().map(|error| error.to_string()).collect(),
    })
}

/// What the directive of a text is called.
fn name_of(text: &str) -> &str {
    let (_, rest) = text.split_once('@').unwrap();
    rest.split(|c: char| !c.is_alphanumeric()).next().unwrap()
}

/// What `text` is as a file, and the definitions that the library adds to it, as a file that has them itself.
fn defined(text: &str) -> String {
    let subgraph = of_file(text, |_| {}).unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
    let printed = subgraph.schema().definition().to_string();
    let of_the_federation = |definition: &&str| ["directive @", "scalar federation__", "scalar link__", "enum link__"].iter().any(|start| definition.starts_with(start));
    format!("{text}\n{}", printed.split("\n\n").filter(of_the_federation).collect::<Vec<_>>().join("\n"))
}

/// The router does what they say, or composition does. So nothing has to be said of them, whether the files
/// define them, link them, or do neither, and a field is not closed for one of them.
#[test]
fn directives_of_the_federation_need_no_word() {
    for text in OF_THE_FEDERATION {
        let linked = format!("extend schema @link(url: \"https://specs.apollo.dev/federation/v2.9\", import: [\"@{}\"]) {text}", name_of(text));
        for text in [text.to_owned(), linked, defined(text)] {
            if text.contains("directive @") && ["authenticated", "policy", "requiresScopes"].contains(&name_of(&text)) {
                continue;
            }
            let subgraph = of_file(&text, |_| {}).unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
            let service = serve(subgraph.into_schema().serve().query(Query { ok: true }));
            allowed(&service, ADA, "{ ok }", r#"{"ok":true}"#, &[]);
            // It can be said all the same.
            for name in [name_of(&text).to_owned(), format!("@{}", name_of(&text))] {
                assert!(of_file(&text, |b| _ = b.ignored([&name])).is_ok(), "{text}");
            }
        }
    }
}

/// One that the router enforces is the files' own where they define it, and then somebody has to say what is
/// behind it: a server that is no subgraph, and was written with a directive of that name.
#[test]
fn directives_of_the_router_that_the_files_define() {
    for text in OF_THE_FEDERATION.iter().filter(|text| ["authenticated", "policy", "requiresScopes"].contains(&name_of(text))) {
        let (text, name) = (defined(text), name_of(text));
        let errors = of_file(&text, |_| {}).map(drop).unwrap_err();
        assert!(errors.len() == 1 && errors[0].starts_with(&format!("directive `@{name}` is applied to ")) && errors[0].contains("the code has no rule for it"), "{errors:?}");
        assert!(of_file(&text, |b| _ = b.ignored([name])).is_ok(), "{text}");
        let closed = serve(of_file(&text, |b| _ = b.missing([format!("@{name}")])).unwrap().into_schema().serve().query(Query { ok: true }));
        let response = answered(&closed, &context(STAFF).0, "{ ok }");
        assert_eq!((response.errors[0].kind, response.errors[0].message.as_str()), (ErrorKind::Denied, &*format!("nothing enforces `@{name}` yet")));
    }
    let text = "directive @authenticated on FIELD_DEFINITION type Query { ok: Boolean @authenticated }";
    let service = serve(of_file(text, |b| _ = b.directive("authenticated", staff)).unwrap().into_schema().serve().query(Query { ok: true }));
    denied(&service, ADA, "{ ok }", &[("not staff", 3, r#"["ok"]"#)], r#"{"ok":null}"#, &[]);
}

/// A subgraph may enforce one of them itself, though the router does so too. Its definition is then the
/// federation's, and not in the files.
#[test]
fn a_rule_for_a_directive_of_the_router() {
    for text in [
        "type Query { ok: Boolean @authenticated }",
        "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@authenticated\"]) type Query { ok: Boolean @authenticated }",
    ] {
        let subgraph = of_file(text, |b| _ = b.directive("@authenticated", staff)).unwrap();
        assert_eq!(subgraph.sdl(), text);
        let service = serve(subgraph.into_schema().serve().query(Query { ok: true }));
        denied(&service, ADA, "{ ok }", &[("not staff", 3, r#"["ok"]"#)], r#"{"ok":null}"#, &[]);
        allowed(&service, STAFF, "{ ok }", r#"{"ok":true}"#, &[]);
        // Or close what it stands before.
        let closed = serve(of_file(text, |b| _ = b.missing(["@authenticated"])).unwrap().into_schema().serve().query(Query { ok: true }));
        denied(&closed, STAFF, "{ ok }", &[("nothing enforces `@authenticated` yet", 3, r#"["ok"]"#)], r#"{"ok":null}"#, &[]);
    }
}

/// A scalar of the federation as Rust has it: a text.
#[derive(Scalar, Clone)]
struct Scope(String);

impl ScalarType for Scope {
    const NAME: &'static str = "federation__Scope";

    fn read(value: &Value) -> Result<Scope, String> {
        value.as_str().map(|text| Scope(text.to_owned())).ok_or("it is not a text".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.str(&self.0)
    }
}

/// Any of these lists, and all that is in it.
#[derive(Arguments)]
struct RequiresScopes {
    scopes: Vec<Vec<Scope>>,
}

fn requires_scopes(Args(asked): Args<RequiresScopes>, viewer: &Viewer) -> bool {
    asked.scopes.iter().any(|all| all.iter().all(|scope| viewer.staff || scope.0 == "read"))
}

#[track_caller]
fn scopes_are_asked_for(text: &str) {
    let subgraph = of_file(text, |b| _ = b.directive("requiresScopes", requires_scopes)).unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
    let service = serve(subgraph.into_schema().serve().query(Query { ok: true }));
    denied(&service, ADA, "{ ok }", &[("not allowed", 3, r#"["ok"]"#)], r#"{"ok":null}"#, &[]);
    allowed(&service, STAFF, "{ ok }", r#"{"ok":true}"#, &[]);
}

const SCOPES: &str = "type Query { ok: Boolean @requiresScopes(scopes: [[\"write\", \"read\"], [\"admin\"]]) }";

/// The same for one that has arguments, where the files define it.
#[test]
fn a_rule_with_the_scopes_of_the_files() {
    scopes_are_asked_for(&defined(SCOPES));
}

/// And where they do not, so that the scalar that it takes is the federation's to define.
#[test]
fn a_rule_with_the_scopes_of_the_router() {
    scopes_are_asked_for(SCOPES);
}

/// And beside entities, whose key has a scalar of its own that the code never names.
#[test]
fn a_rule_with_the_scopes_of_the_router_beside_a_key() {
    let text = "type Query { ok: Boolean @requiresScopes(scopes: [[\"read\"]]) } type Secret @key(fields: \"id\") { id: ID! text: String @authenticated }";
    let mut b = from(text);
    let query = b.register::<Query>();
    b.directive("requiresScopes", requires_scopes).directive("authenticated", staff);
    let subgraph = Subgraph::builder().entity::<SecretById>("id", |secret| secret.read("id")).build(b, query).unwrap_or_else(|error| panic!("{error}"));
    let service = serve(subgraph.into_schema().serve().query(Query { ok: true }));
    allowed(&service, ADA, "{ ok }", r#"{"ok":true}"#, &[]);
    let (data, errors, _) = entities_of_secrets(&service, ADA);
    assert_eq!((&*data, errors), (r#"{"_entities":[{"id":"1","text":null}]}"#, vec![r#"["_entities",0,"text"]: not staff"#.to_owned()]));
}

fn entities_of_secrets(service: &Service, viewer: Viewer) -> (String, Vec<String>, Vec<String>) {
    let (context, ran) = context(viewer);
    let context = context.with(SecretById(ran.clone()));
    let document = "query($r: [_Any!]!) { _entities(representations: $r) { ... on Secret { id text } } }";
    let Reply::Answered(response) = block_on(service.execute(document, None, Some(r#"{"r":[{"__typename":"Secret","id":"1"}]}"#), Request::new(&context))) else { panic!("it is answered") };
    (String::from_utf8(response.data).unwrap(), response.errors.iter().map(|error| format!("{}: {}", error.path_json(), error.message)).collect(), ran.take())
}

/// Others that the files have are theirs, in a subgraph as anywhere.
#[test]
fn other_directives_of_the_files() {
    let text = "directive @goField(name: String) on FIELD_DEFINITION type Query { ok: Boolean @goField @shareable }";
    assert_eq!(
        of_file(text, |_| {}).map(drop).unwrap_err(),
        ["directive `@goField` is applied to field `Query.ok`, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`, in schema.graphql at line 1, column 79"]
    );
    assert!(of_file(text, |b| _ = b.ignored(["goField"])).is_ok());
}

/// What the code applies of the federation's is not held to the files, which say it themselves, but for one
/// that has a rule here.
#[test]
fn directives_of_the_federation_in_the_code() {
    #[derive(Object)]
    #[graphql(name = "Query", directives = shareable())]
    struct Applies {
        #[graphql(directives = [authenticated(), tag("a")])]
        ok: bool,
    }
    let build = |text: &str, rule: bool| {
        let mut b = from(text);
        let query = b.register::<Applies>();
        if rule {
            b.directive("authenticated", staff);
        }
        Subgraph::builder().build(b, query).map(|subgraph| subgraph.schema().rules().to_string()).map_err(|error| error.to_string())
    };
    let open = Ok("Query.ok: open\nQuery._service: open\n_Service.sdl: open\n".to_owned());
    assert_eq!(build("type Query { ok: Boolean }", false), open);
    assert_eq!(build("type Query { ok: Boolean @authenticated }", false), open);
    assert_eq!(build("type Query { ok: Boolean @authenticated }", true), open.map(|rules: String| rules.replacen("open", "@authenticated", 1)));
}

/// A rule for a directive of the router would make it one of the schema's own, which no router knows of. So it is
/// refused, and a rule that is to hold here too is given to the field.
#[test]
fn a_rule_for_a_directive_of_the_router_without_files() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        #[graphql(directives = authenticated())]
        ok: Option<bool>,
    }
    for name in ["authenticated", "requiresScopes", "policy"] {
        let mut b = Schema::builder();
        let query = b.register::<Root>();
        b.directive(name, staff);
        let wrong = Subgraph::builder().build(b, query).unwrap_err().to_string();
        let told = format!("directive `@{name}` is the federation's, and a router enforces it: a rule that is to hold here too is given to the type or the field itself");
        assert!(wrong.lines().any(|line| line == told), "{wrong}");
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Both {
        #[graphql(directives = authenticated(), rule = staff)]
        ok: Option<bool>,
    }
    let mut b = Schema::builder();
    let query = b.register::<Both>();
    let subgraph = Subgraph::builder().build(b, query).unwrap_or_else(|error| panic!("{error}"));
    assert!(subgraph.sdl().contains(r#"import: ["@authenticated"]"#));
    assert!(subgraph.schema().rules().open().all(|field| field != "Query.ok"));
}

/// In a subgraph that Rust types make a directive of the router is the router's, and nothing is closed here.
#[test]
fn a_directive_of_the_router_without_files() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        #[graphql(directives = authenticated())]
        ok: Option<bool>,
    }
    let mut b = Schema::builder();
    let query = b.register::<Root>();
    let subgraph = Subgraph::builder().build(b, query).unwrap_or_else(|error| panic!("{error}"));
    assert!(subgraph.sdl().contains("ok: Boolean @authenticated"));
    allowed(&serve(subgraph.into_schema().serve().query(Root { ok: Some(true) })), ADA, "{ ok }", r#"{"ok":true}"#, &[]);
}
