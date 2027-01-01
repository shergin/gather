//! The schema, the data and the budget, put together as what a server serves.

use std::error::Error;

use manifold::server::{self, Endpoint, Handler};
use manifold::{Budget, Context, Schema};

use crate::archive::Archive;
use crate::schema::Query;

/// What one answer may use. The original bounds how deep a question goes; this bounds how long the
/// answer is. It leaves room for a page with every field as deep as the original allows, which is 2.1
/// MB at most.
pub const BUDGET: Budget = Budget { bytes: 8 << 20, ..server::BUDGET };

/// A handler that lets everyone in. Fails if something is wrong with the schema or the data, or if
/// a resolver takes what the context does not have.
pub fn handler() -> Result<Handler<Context>, Box<dyn Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query).build()?;
    let context = Context::new().with(Archive::open()?);
    let lacking = service.lacking(&context);
    if !lacking.is_empty() {
        return Err(lacking.join("\n").into());
    }
    Ok(Handler::builder(Endpoint::new(service)).gate(context).budget(BUDGET).build())
}
