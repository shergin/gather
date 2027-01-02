//! The reviews of a shop, as a subgraph of the shop's graph. The products are in the subgraph
//! `products`, which is an older server and not written in Rust. This one takes the reviews
//! over from it: it adds them to its products, and answers for their rating in its place.
//!
//! | Module | What it is |
//! |---|---|
//! | [`schema`] | the types, their directives, and the entities: what this example is about |
//! | [`store`] | the data, in memory, and the loaders that find the entities |

use std::error::Error;
use std::sync::Arc;

use manifold::server::{Endpoint, Handler};
use manifold::{Budget, Context};

pub mod schema;
pub mod store;

use schema::Query;
use store::{ReviewByAuthor, ReviewById, ReviewsByProduct, Store};

/// A handler that answers from `store`. Fails if something is wrong with the schema, or if a
/// request would lack something that one of its resolvers takes.
pub fn handler(store: Arc<Store>) -> Result<Handler<Context>, Box<dyn Error>> {
    let context = Context::new().with(ReviewByAuthor(store.clone())).with(ReviewById(store.clone())).with(ReviewsByProduct(store.clone())).with(store);
    let service = schema::subgraph()?.into_schema().serve().query(Query).build()?;
    let lacking = service.lacking(&context);
    if !lacking.is_empty() {
        return Err(lacking.join("\n").into());
    }
    // All errors of an answer are listed, and not 64 of them as for other clients: the router gives each to
    // the entity that it is of, and an entity that is null with no error is to it one that is not there.
    Ok(Handler::builder(Endpoint::new(service)).gate(context).budget(Budget::UNLIMITED).build())
}
