# manifold-plan

Binding and planning for [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust:
a document, checked against a schema by every validation rule of the specification and resolved to
it, and its operations made into plans that the engine runs.

`manifold-syntax` reads a document, `manifold-schema` holds a schema, and `manifold-engine` runs a
plan. This crate is what is between them. It follows the September 2026 edition of the GraphQL
specification. The `manifold` crate, the typed layer for writing resolvers, is built on it.

## Binding

```rust
use manifold_plan::{Budget, Input, OperationSet, Selection};
use manifold_schema::Schema;
use manifold_syntax::Document;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema: Schema = "
        type Query { user(id: ID!): User }
        type User { name: String! posts(first: Int = 10): [Post!]! }
        type Post { title: String }
    "
    .parse()?;

    // Names become numbers of the schema.
    let document: Document = "query Author($id: ID!) { author: user(id: $id) { name } }".parse()?;
    let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED)?;
    let operation = set.operation(Some("Author"))?;
    assert_eq!(operation.variables()[0].name(), "id");
    for selection in operation.selection_set().selections() {
        let Selection::Field(field) = selection else { continue };
        assert_eq!(field.key(), "author");
        assert_eq!(schema.field(field.definition()).name(), "user");
        assert_eq!(field.arguments()[0].value(), &Input::Variable("id".into()));
    }

    // What is wrong, and where.
    let document: Document = "{ user(id: 1) { name name: posts { title } } }".parse()?;
    let errors = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap_err();
    assert!(errors[0].message().contains("cannot be merged"));
    assert_eq!(errors[0].location().unwrap().column, 22);
    Ok(())
}
```

- **Check.** A document is checked by every validation rule of the specification before its
  operations are handed out, so an `OperationSet` that exists is valid for its schema. All errors
  come back together, and one about the text says where in it.
- **Resolve.** Fields, arguments, directives and types are numbers of the schema. A field is that of
  the type it is written in: in an interface, the interface's.
- **Keep the shape.** Selections, arguments and directives stay in the order they are written, and
  values stay as they are written. A fragment that is spread in several places is one selection set.
  Nothing is merged and no value is coerced: that is checked to be possible here, and done when an
  operation is planned.

## Planning and executing

```rust
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{Context, FieldCx, Flow, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, Budget, KernelMap, OperationSet, VariableSet};
use manifold_schema::Schema;

struct World {
    users: Vec<User>,
}

struct User {
    name: String,
}

/// Resolves `Query.user`.
struct UserById;

impl PureKernel for UserById {
    fn row_type(&self) -> RowType {
        RowType::of::<World>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let id = cx.args::<ArgumentSet>().get("id").and_then(|id| id.as_str());
        let user = id.and_then(|id| row.get::<World>().users.get(id.parse::<usize>().ok()?));
        match user {
            Some(user) => out.one(user),
            None => out.null(),
        }
    }
}

/// Resolves `User.name`.
struct UserName;

impl PureKernel for UserName {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|sink| sink.str(&row.get::<User>().name))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema: Arc<Schema> = Arc::new("type Query { user(id: ID!): User } type User { name: String! }".parse()?);

    // The code of the schema, made once.
    let query = schema.type_named("Query").unwrap();
    let user = schema.type_named("User").unwrap();
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<World>(query.id()).rows::<User>(user.id());
    map.pure(query.field("user").unwrap().id(), UserById);
    map.pure(user.field("name").unwrap().id(), UserName);
    let map = map.build()?;

    // The plan of an operation, made once for a document. It does not need the document after.
    let document = "query ($id: ID!, $brief: Boolean = false) {
        user(id: $id) { __typename @skip(if: $brief) name }
    }"
    .parse()?;
    let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED)?;
    let plan = map.plan(set.operation(None)?, Budget::UNLIMITED)?;

    // A request brings its variables.
    let world = World { users: vec![User { name: "Ada".to_owned() }, User { name: "Bob".to_owned() }] };
    let context = Context::new();
    for (json, data) in [
        (r#"{ "id": 1 }"#, r#"{"user":{"__typename":"User","name":"Bob"}}"#),
        (r#"{ "id": "0", "brief": true }"#, r#"{"user":{"name":"Ada"}}"#),
    ] {
        let variables = VariableSet::read(&schema, plan.variables(), json)?;
        let response = pin!(plan.execute(&map, &world, variables, Request::new(&context)));
        // With pure kernels alone there is nothing to wait for. Otherwise, any executor will do.
        let Poll::Ready(response) = response.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };
        assert_eq!(String::from_utf8(response.data)?, data);
        assert!(response.errors.is_empty());
    }

    // What is wrong with a request's variables is known before anything runs.
    let errors = VariableSet::read(&schema, plan.variables(), "{}").unwrap_err();
    assert_eq!(errors[0].message(), "variable `$id` of type `ID!` is given no value");
    Ok(())
}
```

**A kernel map** is the code of a schema. For every object type it has the Rust type that its
objects are rows of, and for every field of an object type the kernel that resolves it: a
`PureKernel` or an `EffectKernel` of `manifold-engine`. `KernelMapBuilder::build` checks it whole,
and says everything that is missing or does not fit. A field that nothing resolves yet can be said
to be missing (`KernelMapBuilder::missing`): it fails for whoever selects it. A field that is
selected through an interface is resolved by the kernel of the object's own type. A kernel that
yields objects for a field of an interface or a union says of which type each is, with `object_id`.
`__typename` needs no kernel.

**Rules** say who may read something, and are `RuleKernel`s of `manifold-engine`.
`KernelMapBuilder::field_rule` gives one to a field of an object type, and
`KernelMapBuilder::type_rule` to an object type: it is asked about each object of the type, in
whichever way one is reached. One of a type that asks about the request is asked before each field
that is declared as the type too. A plan has the rules in it, and never what they said.

**A plan** says what the engine is to do for one operation. It has a position for each object type
that can appear at each place in the response, with the fields that are selected there, in the order
of the response: fragments are gone into, and selections of one field are merged. The same
selections for the same type are one position. `@skip` and `@include` with constants are settled in
the plan. With variables they are conditions, which each request settles. A plan prints as text, one
line for each field, with what its conditions ask.

**Variables** are read from the JSON text of a request (`VariableSet::read`), or taken from values
that are read already (`VariableSet::coerce`), and made into values of their types. Every error
comes back, before anything runs. A variable with no value is not the same as one that is null. One
that is null where `@skip` or `@include` asks for it is not true: it does not skip, and it does not
include.

**Arguments** are what a kernel reads as an `ArgumentSet`: values of the types the schema gives
them, with the defaults of the object's own field filled in. Those that depend on no variable are
made with the plan, and the others in each request, when the field is first reached. If an argument
that cannot be null comes out null or without a value, the field fails and its kernel is not called.

**Introspection** is answered from the schema, with nothing to write: `__schema`, `__type` and every
field of the types they lead to. `KernelMapBuilder::introspection(false)` turns it off, for a schema
that is not to be read by whoever can send a query: an operation that selects `__schema` or `__type`
is then refused when it is planned. `__typename` is answered either way.

**Executing** a plan answers with the engine's `Response`: the JSON text of `data`, and the errors,
each with its path in the response and the line and the column of its field in the document. A field
that is selected several times is where the first selection is that the request includes, in the
order in which fields are collected. The fields of a mutation's root run one after another. `Request`
has the context, the budget, the stop and the observer of a request, as `manifold-engine` documents
them.

**An observer** is told of the work of a request by names that the plan has from the document and
the schema. The operation is called by its kind and its name, `query Books`, or `query` if it has
none. The effect of a field is called by the field's type and name in the schema, `Book.reviews`,
whatever alias the document gives it. A field that is selected through an interface is called by the
type of the object.

## Serving requests

A `Service` takes all of these steps, from what a client sends to what it is sent back.

```rust
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{FieldCx, Flow, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, KernelMap, Reply, Service, Step};
use manifold_schema::Schema;

/// The object that queries start at.
struct Greeter {
    greeting: String,
}

/// Resolves `Query.hello`.
struct Hello;

impl PureKernel for Hello {
    fn row_type(&self) -> RowType {
        RowType::of::<Greeter>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        match cx.args::<ArgumentSet>().get("name").and_then(|name| name.as_str()) {
            Some("") => out.fail("a name has a letter"),
            Some(name) => out.leaf(|sink| sink.str(&format!("{}, {name}", row.get::<Greeter>().greeting))),
            None => out.null(),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema: Arc<Schema> = Arc::new("type Query { hello(name: String!): String }".parse()?);
    let query = schema.query_type();
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Greeter>(query.id());
    map.pure(query.field("hello").unwrap().id(), Hello);
    let service = Service::builder(map.build()?).query(Greeter { greeting: "Hello".to_owned() }).build()?;

    // A request: a document, the name of an operation if it has several, and variables.
    let answer = |document: &str, variables: Option<&str>| -> Reply {
        let reply = pin!(service.execute(document, None, variables, Request::default()));
        // With pure kernels alone there is nothing to wait for. Otherwise, any executor will do.
        let Poll::Ready(reply) = reply.poll(&mut TaskContext::from_waker(Waker::noop())) else { unreachable!() };
        reply
    };
    let document = "query ($name: String!) { hello(name: $name) }";
    let reply = answer(document, Some(r#"{ "name": "Ada" }"#));
    assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"hello":"Hello, Ada"}}"#);

    // A field that fails is null, and the error says where, in the document and in the response.
    let reply = answer(document, Some(r#"{ "name": "" }"#));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        r#"{"errors":[{"message":"a name has a letter","locations":[{"line":1,"column":26}],"path":["hello"]}],"data":{"hello":null}}"#
    );

    // A request that is wrong is refused before anything runs.
    let reply = answer("{ goodbye }", None);
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        r#"{"errors":[{"message":"type `Query` has no field `goodbye`","locations":[{"line":1,"column":3}]}]}"#
    );
    let Reply::Refused(refusal) = reply else { unreachable!() };
    assert_eq!(refusal.step, Step::Validation);
    Ok(())
}
```

A subscription is started with `Service::subscribe`, and `execute` refuses it. A field of the
subscription type has two kernels. The one that every field has resolves it for one event, which it
finds in the context as an `Event`. The other is its source (`KernelMapBuilder::source`): it is run
once, when a subscription starts, with the field's arguments, and hands an `EventSource` to the
`Opening` that it finds in the context. If it fails instead, the subscription is refused, at
`Step::Source`. So is one whose request was stopped before it had opened, with an error that says
so. If the stop was there from the start, the source is not run. The error of a source that failed
has the engine's error, `Error::failure`, with the value that the kernel failed with and the place
of the field. It has one too if the field's arguments could not be made, and if the request had not
the points for what the source asked for, which is of kind `Cut`. A subscription that has opened
ends when the request is stopped. `Subscription::next` then asks the source for an event, runs the
operation for it, and gives the reply, until the source has ended.
Each event is a run of its own, with the whole budget of the `Request`. For an observer the opening
is an operation too, of the same name. A query or a mutation is taken by `subscribe` as well, and
has one reply.

A reply is `Refused`, with the step that refused the request and every error found there, or
`Answered`, with the engine's `Response`. `Service::prepare` and `Service::run` are the two halves
of `execute`, for a caller that has to know which kind of operation it is before it runs.

`Reply::to_json` writes the reply as a GraphQL response. `Reply::to_json_with` writes it with
`extensions`, of two kinds. Either is an object, and a value that is none is not written.

- Those of an error are what a function makes of the engine's `Error`. It is asked about each error
  that is listed for an operation that ran, and about the one that a subscription could not be
  opened for. It can read the value that a kernel failed with (`Error::source`), and the kind of the
  error. Every other error of a request that was refused is this library's own, and has none.
- Those of the response are a value, which is written after its `errors` and its `data`.

```rust
use manifold_engine::ErrorKind;
use manifold_plan::{Reply, Value};

/// What a kernel fails with. What it displays is the message of the error.
struct Problem {
    code: &'static str,
}

/// A response whose errors have codes, and which says how long it took.
fn respond(reply: &Reply, milliseconds: u32) -> Vec<u8> {
    let code = |error: &manifold_engine::Error| {
        let code = match error.kind {
            ErrorKind::Cut => "CUT_SHORT",
            ErrorKind::Denied => "FORBIDDEN",
            _ => error.source::<Problem>()?.code,
        };
        Some([("code", code)].into())
    };
    let took = Value::from([("milliseconds", milliseconds)]);
    reply.to_json_with(&code, Some(&took))
}
```

`Refusal::errors_json_with` writes the errors of a refusal alone, as an array, for a protocol whose
message has room for nothing else.

`json::parse` reads any other JSON that a client sends, such as the payload that a WebSocket starts
with, as a `Value`. `Value::get` finds a member of an object by its name, and `Value::as_str` reads
a string. How long the text may be is the caller's to bound.

A service bounds what a document may cost before it runs: the length and the tokens of its text, and
the work of checking and of planning it. The defaults are for documents that come from outside, and
the builder changes them. The length of the variables, and what an operation may use while it runs,
are the caller's to bound, the second with the `Request`.

Plans are kept by the text of the document and the name of the operation, so a document that comes
again is not read, checked or planned again. The cache has room for a number of plans and for a
weight, an estimate of the bytes they take, both set with `ServiceBuilder::cache`. The plan that was
used longest ago goes first, and one that would take more than an eighth of the room is not kept.

## Bounds

A small document can ask for much work, by spreading fragments in fragments and by selecting through
types that many object types can be. `OperationSet::bind` and `KernelMap::plan` each take a
`Budget`. Give one for documents that come from outside. Work is counted in selections and, in
planning, in positions, with more for long combinations of conditions. In every document, fields
nest at most 128 levels deep.

## What it does not do

- `@skip` and `@include` can be given variables in at most 63 combinations in one operation.
- Objects and lists nest at most 128 levels deep in a response, a type has at most 7 list wrappers,
  and one object has at most 65535 fields. An operation that goes beyond any of these is refused
  when it is planned.
- What a kernel writes for a custom scalar is not checked: only the code of the scalar knows what
  its values are. What a request gives for one is held to the scalar's check, if the schema gave
  it one (`manifold_schema::TypeDraft::check`).
- Kernels are written by hand against `manifold-engine`. There is no typed layer over them here.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code. Its dependencies are the parser, the
type system and the engine of the same project, and `hifijson`, which reads the JSON of variables.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
