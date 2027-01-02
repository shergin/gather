//! The schema: what this server has of the graph, and how the router finds it.

use std::sync::Arc;

use manifold::federation::{Subgraph, external, overrides, reference, requires, shareable};
use manifold::{Failure, Id, Load, Lookup, Object, Schema, SchemaError, resolvers};

use crate::store::{ProductById, ReviewByAuthor, ReviewById, ReviewsByProduct, Store};

/// The schema with its entities, and its text. Each entity is found by a loader, and the function
/// beside it makes the loader's key of what the router sends.
pub fn subgraph() -> Result<Subgraph, SchemaError> {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    Subgraph::builder()
        // `discontinued` is not in the key of the entity, and comes with it if the router was asked
        // for `acceptsReviews`, which requires it.
        .entity::<ProductById>("id", |product| Ok((product.read("id")?, product.read("discontinued")?)))
        .entity::<ReviewById>("id", |review| review.read("id"))
        // A second key of the same type: an account has one review of a product.
        .entity::<ReviewByAuthor>("product { id } author { id }", |review| Ok((review.within("product")?.read("id")?, review.within("author")?.read("id")?)))
        .build(b, query)
}

/// Something that the shop sells.
#[derive(Object)]
pub struct Product {
    pub id: Id,
    /// Whether it is no longer sold.
    // The subgraph `products` knows, and the router brings it from there.
    #[graphql(directives = external())]
    pub discontinued: Option<bool>,
    /// Whether a moderator has closed its reviews.
    #[graphql(skip)]
    pub closed: bool,
}

#[resolvers]
impl Product {
    /// What customers say of it, the newest first.
    fn reviews(&self, reviews: Lookup<ReviewsByProduct>) -> Load<ReviewsByProduct> {
        reviews.load(self.id.clone())
    }

    /// The mean of what its reviews give it, if it has any.
    // `products` has this field too, and the router asks it here from now on. To move it bit by bit,
    // `overrides("products").argument("label", "percent(5)")` takes one request of twenty, and the
    // number goes up with each release until the label is left out.
    #[graphql(directives = overrides("products"))]
    async fn rating(&self, reviews: Lookup<'_, ReviewsByProduct>) -> Result<Option<f64>, Failure> {
        let reviews = reviews.get(self.id.clone()).await?.map_or(&[][..], Vec::as_slice);
        let sum: i32 = reviews.iter().map(|review| review.stars).sum();
        Ok((!reviews.is_empty()).then(|| f64::from(sum) / reviews.len() as f64))
    }

    /// Whether a new review of it is taken: not if it is no longer sold, or a moderator has
    /// closed its reviews.
    #[graphql(directives = requires("discontinued"))]
    fn accepts_reviews(&self) -> Option<bool> {
        self.discontinued.map(|discontinued| !discontinued && !self.closed)
    }
}

/// What a customer says of a product.
#[derive(Object)]
pub struct Review {
    pub id: Id,
    /// From 1 to 5.
    pub stars: i32,
    pub text: String,
    pub pictures: Vec<Picture>,
    pub author: Account,
    #[graphql(skip)]
    pub product_id: Id,
}

#[resolvers]
impl Review {
    fn product(&self, products: Lookup<ProductById>) -> Load<ProductById> {
        products.load((self.product_id.clone(), None))
    }
}

/// Someone who buys at the shop.
// Only referred to: the subgraph that has the accounts finds one by the id that is given here.
#[derive(Object)]
#[graphql(directives = reference("id"))]
pub struct Account {
    pub id: Id,
}

/// A picture, and what it shows.
// `products` has the same type for pictures of its own, so either may answer for its fields.
#[derive(Object)]
#[graphql(directives = shareable())]
pub struct Picture {
    pub url: String,
    pub alt: Option<String>,
}

/// Where queries start.
#[derive(Object)]
pub struct Query;

#[resolvers]
impl Query {
    /// The reviews of all products, the newest first.
    fn latest_reviews(&self, #[graphql(default = 10)] first: u32, store: &Arc<Store>) -> Vec<Arc<Review>> {
        store.reviews().take(first as usize).cloned().collect()
    }
}
