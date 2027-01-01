//! What a client is told of an error, from a schema of Rust types to the JSON of the reply: the
//! place of the field, and the extensions that a host makes of what a resolver failed with.

mod derive_kit;

use std::fmt;

use derive_kit::schema;
use futures::executor::block_on;
use manifold::*;

/// The error of an application.
#[derive(Clone, Debug)]
struct MyError {
    code: &'static str,
}

impl fmt::Display for MyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "it is {}", self.code)
    }
}

fn denied<T>(code: &'static str) -> Result<T, Failure> {
    Err(Failure::of(MyError { code }))
}

#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node<'a> {
    User(&'a User),
}

#[derive(Object)]
struct User {
    id: i32,
    name: String,
}

#[resolvers]
impl User {
    /// Pure, and wrong for one of them.
    fn mail(&self) -> Result<Option<String>, Failure> {
        if self.id == 2 { denied("PRIVATE") } else { Ok(Some(format!("{}@example.com", self.name))) }
    }

    async fn karma(&self) -> Result<i32, Failure> {
        denied("CLOSED")
    }

    /// The batch fails as a whole.
    async fn rank(users: Vec<&Self>) -> Result<Vec<Option<i32>>, Failure> {
        assert!(!users.is_empty());
        denied("LATE")
    }

    /// A message and nothing else.
    fn plain(&self) -> Result<Option<i32>, String> {
        Err("plainly wrong".into())
    }
}

#[derive(Object)]
struct Query {
    users: Vec<User>,
}

#[resolvers]
impl Query {
    fn node(&self) -> Option<Node<'_>> {
        self.users.last().map(Node::User)
    }

    fn page(&self, first: u32) -> Option<i32> {
        i32::try_from(first).ok()
    }
}

/// The reply to `document`, whose errors that keep a [`MyError`] say its code.
#[track_caller]
fn ask(document: &str) -> String {
    let user = |id, name: &str| User { id, name: name.into() };
    let service = schema::<Query>().serve().query(Query { users: vec![user(1, "ada"), user(2, "bob")] }).build().unwrap();
    let reply = block_on(service.execute(document, None, None, Request::default()));
    let code = |error: &Error| Some(Value::Object(vec![("code".into(), error.source::<MyError>()?.code.into())]));
    String::from_utf8(reply.to_json_with(&code, None)).unwrap()
}

#[track_caller]
fn check(document: &str, errors: &[&str], data: &str) {
    assert_eq!(ask(document), format!(r#"{{"errors":[{}],"data":{data}}}"#, errors.join(",")), "{document}");
}

#[test]
fn a_pure_resolver_that_fails() {
    check(
        "{\n  users {\n    name\n    mail\n  }\n}",
        &[r#"{"message":"it is PRIVATE","locations":[{"line":4,"column":5}],"path":["users",1,"mail"],"extensions":{"code":"PRIVATE"}}"#],
        r#"{"users":[{"name":"ada","mail":"ada@example.com"},{"name":"bob","mail":null}]}"#,
    );
}

/// The field is not nullable, so its object goes with it, and all of the list. The error is at
/// the field all the same.
#[test]
fn an_async_resolver_that_fails() {
    check("{ users { id\n karma } }", &[r#"{"message":"it is CLOSED","locations":[{"line":2,"column":2}],"path":["users",0,"karma"],"extensions":{"code":"CLOSED"}}"#], "null");
}

#[test]
fn a_batch_that_fails_as_a_whole() {
    let entry = |at: usize| format!(r#"{{"message":"it is LATE","locations":[{{"line":1,"column":11}}],"path":["users",{at},"r"],"extensions":{{"code":"LATE"}}}}"#);
    check("{ users { r: rank } }", &[&entry(0), &entry(1)], r#"{"users":[{"r":null},{"r":null}]}"#);
}

/// Through an interface, in a fragment: where the field is written, and not where it is spread.
#[test]
fn an_error_of_an_object_behind_an_interface() {
    check(
        "{ node { id ...F } }\nfragment F on User { mail plain }",
        &[
            r#"{"message":"it is PRIVATE","locations":[{"line":2,"column":22}],"path":["node","mail"],"extensions":{"code":"PRIVATE"}}"#,
            r#"{"message":"plainly wrong","locations":[{"line":2,"column":27}],"path":["node","plain"]}"#,
        ],
        r#"{"node":{"id":2,"mail":null,"plain":null}}"#,
    );
}

/// An argument that its Rust type refuses keeps no value of the application's.
#[test]
fn an_argument_that_is_refused() {
    let message = "argument `first`: it is not an integer of 32 bits that is not negative";
    check("{ a: page(first: 1)\n b: page(first: -1) }", &[&format!(r#"{{"message":"{message}","locations":[{{"line":2,"column":2}}],"path":["b"]}}"#)], r#"{"a":1,"b":null}"#);
}
