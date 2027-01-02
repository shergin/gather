//! What the tests of the schema builder share: requests to a service as text, and what is
//! wrong with a schema as a list of messages.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../common/mod.rs"]
mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};

#[allow(unused_imports)]
pub use common::{Gate, Pause, Task, UserById, block_on};
use manifold::*;

/// The schema, which has to be right.
#[track_caller]
pub fn built(b: SchemaBuilder) -> Schema {
    b.build().unwrap_or_else(|error| panic!("the schema is not built:\n{error}"))
}

/// A service for a schema that has to be right, with the object its queries start at.
#[track_caller]
pub fn service(b: SchemaBuilder, query: impl AnyRow) -> Service {
    serve(built(b).serve().query(query))
}

#[track_caller]
pub fn serve(service: ServiceBuilder) -> Service {
    service.build().unwrap_or_else(|errors| panic!("the service is not built:\n{errors}"))
}

/// The response to a request, as text.
#[track_caller]
pub fn ask_with(service: &Service, document: &str, variables: Option<&str>, request: Request<'_>) -> String {
    let reply = block_on(service.execute(document, None, variables, request));
    String::from_utf8(reply.to_json()).unwrap()
}

#[track_caller]
pub fn ask(service: &Service, document: &str) -> String {
    ask_with(service, document, None, Request::default())
}

/// Checks the `data` of a response without errors.
#[track_caller]
pub fn data(service: &Service, document: &str, expected: &str) {
    assert_eq!(ask(service, document), format!(r#"{{"data":{expected}}}"#), "{document}");
}

/// Checks a whole response: its errors, each as its message, the column of its field and its
/// path in JSON, and its `data`. The documents are of one line.
#[track_caller]
pub fn fails(service: &Service, document: &str, errors: &[(&str, u32, &str)], expected: &str) {
    assert_eq!(ask(service, document), failed(errors, expected), "{document}");
}

/// The text of a response with errors: the message, the column in line 1 and the path of each.
pub fn failed(errors: &[(&str, u32, &str)], data: &str) -> String {
    let errors: Vec<String> = errors.iter().map(|(message, column, path)| format!(r#"{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":{path}}}"#)).collect();
    format!(r#"{{"errors":[{}],"data":{data}}}"#, errors.join(","))
}

/// What is wrong with a schema that cannot be built as one, sorted.
#[track_caller]
pub fn schema_errors(b: SchemaBuilder) -> Vec<String> {
    match b.build() {
        Err(SchemaError::Schema(errors)) => sorted(errors.iter().map(|error| error.to_string())),
        Err(SchemaError::Code(errors)) => panic!("the code is wrong, and not the schema:\n{errors}"),
        Ok(schema) => panic!("the schema is built:\n{}", schema.definition()),
    }
}

/// What is wrong with the code of a schema that is right, sorted.
#[track_caller]
pub fn code_errors(b: SchemaBuilder) -> Vec<String> {
    match b.build() {
        Err(SchemaError::Code(errors)) => sorted(errors.iter().map(|error| error.to_string())),
        Err(SchemaError::Schema(errors)) => panic!("the schema is wrong, and not its code:\n{errors}"),
        Ok(schema) => panic!("the schema is built:\n{}", schema.definition()),
    }
}

fn sorted(messages: impl Iterator<Item = String>) -> Vec<String> {
    let mut messages: Vec<String> = messages.collect();
    messages.sort();
    messages
}

/// The message `run` panics with, if it does.
pub fn panic_of(run: impl FnOnce()) -> Option<String> {
    let payload = catch_unwind(AssertUnwindSafe(run)).err()?;
    let text = payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|text| (*text).to_owned()));
    Some(text.expect("a panic has a message"))
}
