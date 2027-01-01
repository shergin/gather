//! What the tests of the macros share: the schema of a type as text, one request to it, and
//! the context value and hand-written arguments that their resolvers take.

#![allow(dead_code)]

use std::any::type_name;

use futures::executor::block_on;
use manifold::*;

/// The schema that has the type `T` and what it refers to. Queries start at the type named
/// `Query`.
#[track_caller]
pub fn schema<T: ObjectType>() -> Schema {
    let mut b = Schema::builder();
    b.register::<T>();
    b.build().unwrap_or_else(|error| panic!("{error}"))
}

/// What is wrong with the schema of `T`.
#[track_caller]
pub fn mistake<T: ObjectType>() -> String {
    let mut b = Schema::builder();
    b.register::<T>();
    b.build().expect_err("the schema is wrong").to_string()
}

/// What is wrong with a schema that has the Rust types `A` and `B`, in that order, as its
/// type `name`.
pub fn two_rust_types<A, B>(name: &str) -> String {
    format!("type `{name}` is two Rust types, `{}` and `{}`: one of them has to have another name", type_name::<A>(), type_name::<B>())
}

#[track_caller]
pub fn check_schema<T: ObjectType>(expected: &str) {
    assert_eq!(schema::<T>().definition().to_string().trim(), expected.trim());
}

/// The description of the field `field` of the type `Query`.
#[track_caller]
pub fn description<T: ObjectType>(field: &str) -> Option<String> {
    let schema = schema::<T>();
    let field = schema.definition().type_named("Query").unwrap().field(field).expect("there is such a field");
    field.description().map(str::to_owned)
}

/// One request, for the reply as JSON.
#[track_caller]
pub fn ask_with<T: ObjectType>(root: T, document: &str, variables: Option<&str>) -> String {
    let service = schema::<T>().serve().query(root).build().unwrap_or_else(|errors| panic!("{errors}"));
    let context = Context::new().with(Mark("!"));
    let reply = block_on(service.execute(document, None, variables, Request::new(&context)));
    String::from_utf8(reply.to_json()).unwrap()
}

#[track_caller]
pub fn ask<T: ObjectType>(root: T, document: &str) -> String {
    ask_with(root, document, None)
}

/// Checks the reply to one request that has no errors: `data` is what it answers.
#[track_caller]
pub fn check<T: ObjectType>(root: T, document: &str, data: &str) {
    assert_eq!(ask(root, document), format!(r#"{{"data":{data}}}"#));
}

/// A context value: every request here has it, and it says `!`.
pub struct Mark(pub &'static str);

impl Resource for Mark {}

/// The arguments of a field as one value, written by hand.
pub struct Page {
    pub first: i32,
    pub after: Option<i32>,
}

impl Arguments for Page {
    fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        arguments.argument_or("first", INT.non_null(), 10).argument("after", INT);
    }

    fn read(arguments: &ArgumentSet) -> Result<Page, String> {
        let first = arguments.get("first").and_then(Value::as_i32).ok_or("`first` is not there")?;
        Ok(Page { first, after: arguments.get("after").and_then(Value::as_i32) })
    }
}

/// What a request is refused with before anything runs: the step that refuses it, and the
/// line, the column and the message of each error.
#[track_caller]
pub fn refused<T: ObjectType>(root: T, document: &str, variables: Option<&str>) -> String {
    let service = schema::<T>().serve().query(root).build().unwrap_or_else(|errors| panic!("{errors}"));
    let Reply::Refused(refusal) = block_on(service.execute(document, None, variables, Request::default())) else { panic!("`{document}` is answered") };
    let place = |error: &plan::Error| error.location().map_or("nowhere".to_owned(), |at| format!("{}:{}", at.line, at.column));
    let errors: Vec<String> = refusal.errors.iter().map(|error| format!("{}: {}", place(error), error.message())).collect();
    format!("{:?}: {}", refusal.step, errors.join("; "))
}
