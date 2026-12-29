//! Gather, a GraphQL engine for Rust.
//!
//! This crate is the typed side of the engine: resolvers as they are written, the parameters
//! they take, the values they return, and loads. It lowers all of that to the kernels of
//! [`gather_engine`], whose public interface is all it uses.
//!
//! There is no schema, parser or planner yet. A plan is put together by hand with
//! [`Builder`], one field at a time, and run with [`Prepared::execute`].
//!
//! ```
//! use gather::{Builder, Request, Ty, by_ref};
//!
//! struct User { id: i64, name: String, posts: Vec<Post> }
//! struct Post { title: String }
//!
//! impl User {
//!     fn posts(&self) -> &[Post] { &self.posts }
//!     async fn karma(&self) -> i64 { 42 }
//! }
//!
//! let mut b = Builder::new();
//! let (user, post) = (b.position::<User>(), b.position::<Post>());
//! b.field(user, "id", Ty::INT, |u: &User| u.id);
//! b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
//! b.field(user, "posts", post.list(), User::posts);
//! b.field(user, "karma", Ty::INT, User::karma);
//! b.field(post, "title", Ty::STRING, by_ref(|p: &Post| &p.title));
//! let prepared = b.finish();
//!
//! let ada = User { id: 1, name: "Ada".into(), posts: vec![Post { title: "Notes".into() }] };
//! let response = pollster(prepared.execute(user, &ada, Request::default()));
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

pub use build::{AnyListTy, AnyTy, At, Builder, Declared, ListTy, ObjectTy, Prepared, any_of};
pub use load::{Get, Load, LoadError, Loaded, Loader, Loads};
pub use output::{Json, Output, OutputRef, Raw};
pub use param::{Args, Param, Resource};
pub use resolve::{Leaf, ListOf, ListOfAny, Object, OneOf, Resolver, Typed, Yielded, by_ref};

/// The untyped core: everything a kernel, a task or a batcher written by hand needs.
pub use gather_engine as engine;
pub use gather_engine::{
    AnyRow, Context, EffectKernel, Error, FieldCx, FieldId, FieldRef, Flow, Frame, Kernel, Kernels, Needed, Needs, ObjectId, Observer, PathStep, Plan, Pos, PureKernel,
    Request, Response, Row, RowType, Sink, Ty, When, Yield,
};
