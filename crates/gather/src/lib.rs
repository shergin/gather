//! Gather, a GraphQL engine for Rust.
//!
//! This crate is the typed side of the engine: resolvers as they are written, the parameters
//! they take, the values they return, and loads. It lowers all of that to the kernels of
//! [`gather_engine`], whose public interface is all it uses.
//!
//! There is no schema, parser or planner yet. A plan is put together by hand with
//! [`OperationBuilder`], one field at a time, and run with [`Operation::execute`].
//!
//! ```
//! use gather::{Operation, Request, Ty, by_ref};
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

mod build;
mod load;
mod output;
pub mod param;
pub mod resolve;

pub use build::{AnyTy, At, Declared, ListTy, ObjectTy, Operation, OperationBuilder, any_of};
pub use load::{Get, Load, Loaded, Loader, Lookup};
pub use output::{Json, Output, OutputRef};
pub use param::{Args, Param, Resource};
pub use resolve::{Leaf, List, Object, OneOf, Resolver, Typed, Yielded, by_ref};

/// The untyped core: everything a kernel, a task or a batcher written by hand needs.
pub use gather_engine as engine;
pub use gather_engine::{
    AnyRow, Budget, Context, Cut, EffectKernel, Error, ErrorKind, Failure, FieldCx, FieldId, FieldRef, Flow, Frame, Kernel, KernelSet, Manifest, Needed, ObjectId, Observer, PathStep, Plan,
    Pos, PureKernel, Recipe, Request, Response, Row, RowType, Sink, Stop, Ty, When, Yield,
};
