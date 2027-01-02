//! Manifold, a GraphQL engine for your Rust rewrite.
//!
//! This crate is the typed side of the engine: a schema written as Rust types, resolvers as
//! they are written, the parameters they take, the values they return, and loads. It lowers
//! all of that to the kernels of [`manifold_engine`], and hands the schema to the crates that
//! read documents, plan operations and answer requests.
//!
//! A struct is an object type, its fields are fields, and the methods of an `impl` block
//! are fields with resolvers:
//!
//! ```
//! use manifold::{Object, Request, Schema, resolvers};
//!
//! #[derive(Object)]
//! struct Query { users: Vec<User> }
//!
//! #[derive(Object)]
//! struct User { name: String, karma: i32 }
//!
//! #[resolvers]
//! impl Query {
//!     /// The users with the most karma.
//!     fn top(&self, #[graphql(default = 1)] first: i32) -> Vec<&User> {
//!         let mut users: Vec<&User> = self.users.iter().collect();
//!         users.sort_by_key(|user| -user.karma);
//!         users.truncate(first.max(0) as usize);
//!         users
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut b = Schema::builder();
//! b.register::<Query>();
//! let schema = b.build()?;
//!
//! let users = vec![User { name: "Ada".into(), karma: 7 }, User { name: "Bob".into(), karma: 9 }];
//! let service = schema.serve().query(Query { users }).build()?;
//! let reply = pollster(service.execute("{ top { name } users { karma } }", None, None, Request::default()));
//! assert_eq!(reply.to_json(), br#"{"data":{"top":[{"name":"Bob"}],"users":[{"karma":7},{"karma":9}]}}"#);
//! # Ok(())
//! # }
//! #
//! # fn pollster<F: std::future::Future>(future: F) -> F::Output {
//! #     let mut future = std::pin::pin!(future);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     loop {
//! #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
//! #             return value;
//! #         }
//! #     }
//! # }
//! ```
//!
//! Everything a derive writes is a call of [`SchemaBuilder`], which can be used by hand:
//! types with the Rust types of their rows, and fields with their resolvers
//! ([`SchemaBuilder::field`]). [`resolve`] lists the forms a resolver takes, and [`param`]
//! what it may take besides its parent.
//!
//! A schema may also be files in the schema language ([`SchemaBuilder::files`]). They are what is
//! served then, and the Rust types are held to them.
//!
//! What serves a schema comes with a feature, and so does what makes it a part of a federated
//! graph. None is on by default: this crate brings no runtime unless it is asked to.
//!
//! | Feature | Module | What it is |
//! |---|---|---|
//! | `http` | `manifold::http` | GraphQL over HTTP, server-sent events and WebSockets with no I/O, for a server that is there already |
//! | `server` | `manifold::server` | a server on tokio and hyper; it turns `http` on |
//! | `federation` | `manifold::federation` | a schema as a subgraph of a federated graph: entities, found by their keys |
//!
//! # Scalars of other crates
//!
//! The types of some common crates are scalars, in what a field returns and in what an argument is,
//! each crate with the feature of its name: `chrono` 0.4, `jiff` 1, `rust_decimal` 1, `time` 0.3,
//! `url` 2 and `uuid` 1. `std::time::Duration` needs none.
//!
//! ```
//! use chrono::{DateTime, Utc};
//! use manifold::{Object, Schema};
//! use uuid::Uuid;
//!
//! // cargo add manifold --features chrono,uuid
//! #[derive(Object)]
//! struct Query { id: Uuid, started: Option<DateTime<Utc>> }
//!
//! let mut b = Schema::builder();
//! b.register::<Query>();
//! let schema = b.build()?;
//! assert!(schema.definition().to_string().starts_with("type Query {\n  id: UUID!\n  started: Time\n}"));
//! # Ok::<(), manifold::SchemaError>(())
//! ```
//!
//! | Scalar | Written as | Types |
//! |---|---|---|
//! | `Time` | `"2027-01-02T15:04:05.25Z"`, with an offset, `+01:00`, where the value has one | `chrono::DateTime<Utc>` and `DateTime<FixedOffset>`, `jiff::Timestamp`, `time::OffsetDateTime` and `UtcDateTime` |
//! | `Date` | `"2027-01-02"` | `chrono::NaiveDate`, `jiff::civil::Date`, `time::Date` |
//! | `Duration` | `"P1DT2H30M"`, with days of 24 hours. Weeks are read too, and years and months are not | `std::time::Duration`, `chrono::TimeDelta`, which is also `chrono::Duration`, `jiff::SignedDuration`, `time::Duration` |
//! | `UUID` | `"550e8400-e29b-41d4-a716-446655440000"` | `uuid::Uuid` |
//! | `URL` | `"https://example.com/"` | `url::Url` |
//! | `Decimal` | `"12.50"`. A number is read too, with all its digits | `rust_decimal::Decimal` |
//!
//! A scalar is the same one whichever type has its values, so a schema may have several of them. A
//! time without an offset is none: a resolver says which moment it is, with `and_utc()`. A scalar
//! gets another name with [`SchemaBuilder::register_scalar_as`]. Where a default is written for an
//! argument, it is the text: `#[graphql(default = "PT30S")]`. For a type that is not here, or another way to
//! write one that is, there is [`ScalarType`].
//!
//! # By hand
//!
//! Under a schema there is the plan of one operation, which can be put together by hand
//! too, one field at a time, with [`OperationBuilder`], and run with
//! [`Operation::execute`]:
//!
//! ```
//! use manifold::{Operation, Request, Ty, by_ref};
//!
//! struct User { id: i64, name: String, posts: Vec<Post> }
//! struct Post { title: String }
//!
//! impl User {
//!     fn posts(&self) -> &[Post] { &self.posts }
//!     async fn karma(&self) -> i64 { 42 }
//! }
//!
//! let mut b = Operation::builder();
//! let (user, post) = (b.position::<User>(), b.position::<Post>());
//! b.field(user, "id", Ty::INT, |u: &User| u.id);
//! b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
//! b.field(user, "posts", post.list(), User::posts);
//! b.field(user, "karma", Ty::INT, User::karma);
//! b.field(post, "title", Ty::STRING, by_ref(|p: &Post| &p.title));
//! let operation = b.build();
//!
//! let ada = User { id: 1, name: "Ada".into(), posts: vec![Post { title: "Notes".into() }] };
//! let response = pollster(operation.execute(user, &ada, Request::default()));
//! assert_eq!(response.data, br#"{"id":1,"name":"Ada","posts":[{"title":"Notes"}],"karma":42}"#);
//!
//! # fn pollster<F: std::future::Future>(future: F) -> F::Output {
//! #     let mut future = std::pin::pin!(future);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     loop {
//! #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
//! #             return value;
//! #         }
//! #     }
//! # }
//! ```

// What a derive writes names this crate as `::manifold`, also where it is used in this crate.
extern crate self as manifold;

/// The guide's examples, so that they are compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/guide.md")]
struct Guide;

/// The readme's example, which is a server.
#[cfg(all(doctest, feature = "server"))]
#[doc = include_str!("../../../README.md")]
struct Readme;

mod build;
mod directive;
#[cfg(feature = "federation")]
pub mod federation;
mod load;
mod output;
pub mod param;
pub mod resolve;
pub mod rule;
mod scalar;
mod schema;
pub mod subscribe;
mod types;

pub use build::{AnyTy, At, Declared, ListTy, ObjectTy, Operation, OperationBuilder, any_of};
pub use directive::Directive;
pub use load::{Find, Get, Load, Loaded, Loader, Lookup};
pub use output::{Json, Output, OutputRef};
pub use param::{Args, Param, Resource};
pub use resolve::{Leaf, List, Member, Object, OneOf, Resolver, RowKind, Typed, Yielded, by_ref};
pub use rule::{Rule, RuleList};
pub use schema::{
    ArgumentList, Arguments, BOOLEAN, Declares, EnumType, FLOAT, FieldBuilder, ID, INT, InputKind, InputObject, InputObjectType, InterfaceType, Kinded, ObjectType, Ruled, STRING,
    ScalarType, Schema, SchemaBuilder, SchemaError, Type, UnionType,
};
pub use subscribe::{EventStream, Opened, Opener};
#[doc(hidden)]
pub use types::__private;
pub use types::{Id, InputType, Maybe, OutputType, Resolvers, enum_type, input_object_type, interface_type, object_type, read_enum, read_input_object, read_scalar, scalar_type, union_type};

/// The derives. From a struct: an object type, an input object, the arguments of a field.
/// From an enum: an enum, a union, an interface. For a type that reads and writes itself:
/// what makes it a scalar. And the attribute that makes the methods of an `impl` block the
/// fields of an object type.
pub use manifold_macros::{Arguments, Enum, InputObject, Interface, Object, Scalar, Union, resolvers};
/// A schema as data: its types, fields and arguments, as [`Schema::definition`] has them
/// and [`SchemaBuilder::data`] builds them.
pub use manifold_schema as data;
/// A value of the schema's language: what an argument has, and what a default is.
pub use manifold_schema::Value;

/// What plans operations for a schema's code and answers requests: the kernel map that a
/// [`Schema`] is, as [`Schema::kernels`] has it, and what is above it.
pub use manifold_plan as plan;
/// What a schema's code is planned and served by.
pub use manifold_plan::{ArgumentSet, Refusal, Reply, Service, ServiceBuilder, Step, Subscription};

/// GraphQL over HTTP, with no server in it (the feature `http`): an
/// [`Endpoint`](manifold_http::Endpoint) takes a request and gives the response, and a
/// [`Socket`](manifold_http::Socket) says what a WebSocket is to send. The types of the crate
/// `http`, which a server hands requests over in, are `manifold::server::http`.
#[cfg(feature = "http")]
#[doc(inline)]
pub use manifold_http as http;
/// A server on tokio and hyper (the feature `server`): a
/// [`Handler`](manifold_server::Handler) answers requests with an endpoint of [`http`], and a
/// [`Server`](manifold_server::Server) listens. Its `manifold::server::http` is the crate
/// `http`, whose types it takes and gives, and not `manifold::http`.
#[cfg(feature = "server")]
#[doc(inline)]
pub use manifold_server as server;

/// The untyped core: everything a kernel, a task or a batcher written by hand needs.
pub use manifold_engine as engine;
pub use manifold_engine::{
    AnyRow, Budget, Context, Cut, EffectKernel, Enumeration, Error, ErrorKind, Failure, FieldCx, FieldId, FieldRef, Flow, Frame, Kernel, KernelSet, Manifest, Needed, ObjectId, Observer,
    PathStep, Plan, Pos, PureKernel, Recipe, Request, Response, Row, RowType, Sink, Span, Stop, Ty, When, Work, WorkKind, Yield,
};
