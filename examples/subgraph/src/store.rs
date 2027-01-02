//! The data, in memory, and the loaders, which ask for it as they would ask a database: one query
//! for all the keys that a request has of them.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use manifold::{Id, Loaded, Loader, Resource};
use tokio::time::sleep;

use crate::schema::{Account, Picture, Product, Review};

pub struct Store {
    /// The oldest first.
    reviews: Vec<Arc<Review>>,
    /// The products whose reviews a moderator has closed.
    closed: Vec<Id>,
    queries: AtomicUsize,
}

impl Resource for Store {}

impl Store {
    /// Every review, the newest first.
    pub fn reviews(&self) -> impl Iterator<Item = &Arc<Review>> {
        self.reviews.iter().rev()
    }

    /// How many queries there were.
    pub fn queries(&self) -> usize {
        self.queries.load(Ordering::Relaxed)
    }

    /// Finds a row for each of `keys`, in one query. It takes its time, and a line of the log
    /// says which loader it is for.
    async fn query<K, V>(&self, loader: &str, keys: &[K], row: impl Fn(&K) -> Option<V>) -> Vec<Loaded<V>> {
        let found = keys.iter().map(|key| row(key).map_or(Loaded::Missing, Loaded::Found)).collect();
        self.queries.fetch_add(1, Ordering::Relaxed);
        sleep(Duration::from_millis(5)).await;
        eprintln!("{loader}, keys: {}", keys.len());
        found
    }

    /// The reviews that the example has.
    pub fn sample() -> Store {
        let review = |id: &str, product: &str, author: &str, stars, text: &str, pictures| {
            Arc::new(Review { id: id.into(), stars, text: text.into(), pictures, author: Account { id: author.into() }, product_id: product.into() })
        };
        let picture = Picture { url: "https://pictures.example/rust.jpg".into(), alt: Some("The same kettle, a year later".into()) };
        Store {
            reviews: vec![
                review("review-1", "kettle", "ada", 5, "It boils.", vec![]),
                review("review-2", "teapot", "ada", 4, "It pours.", vec![]),
                review("review-3", "kettle", "bob", 2, "It rusts.", vec![picture]),
            ],
            closed: vec!["teapot".into()],
            queries: AtomicUsize::new(0),
        }
    }
}

/// Finds products by their id, each with what the router knows of it: whether it is discontinued.
pub struct ProductById(pub Arc<Store>);
/// Finds the review of a product, given first, by an account.
pub struct ReviewByAuthor(pub Arc<Store>);
pub struct ReviewById(pub Arc<Store>);
/// Finds the reviews of a product, the newest first.
pub struct ReviewsByProduct(pub Arc<Store>);

impl Loader for ProductById {
    type Key = (Id, Option<bool>);
    type Value = Product;

    /// There is a product for every id: which ones the shop has is for `products` to say.
    async fn load(&self, keys: &[Self::Key]) -> Vec<Loaded<Product>> {
        let product = |(id, discontinued): &Self::Key| Product { id: id.clone(), discontinued: *discontinued, closed: self.0.closed.contains(id) };
        self.0.query("ProductById", keys, |key| Some(product(key))).await
    }
}

impl Loader for ReviewByAuthor {
    type Key = (Id, Id);
    type Value = Arc<Review>;

    async fn load(&self, keys: &[Self::Key]) -> Vec<Loaded<Arc<Review>>> {
        let wanted = |review: &Review, (product, author): &Self::Key| review.product_id == *product && review.author.id == *author;
        self.0.query("ReviewByAuthor", keys, |key| self.0.reviews().find(|review| wanted(review, key)).cloned()).await
    }
}

impl Loader for ReviewById {
    type Key = Id;
    type Value = Arc<Review>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Review>>> {
        self.0.query("ReviewById", ids, |id| self.0.reviews().find(|review| review.id == *id).cloned()).await
    }
}

impl Loader for ReviewsByProduct {
    type Key = Id;
    type Value = Vec<Arc<Review>>;

    async fn load(&self, products: &[Id]) -> Vec<Loaded<Vec<Arc<Review>>>> {
        self.0.query("ReviewsByProduct", products, |id| Some(self.0.reviews().filter(|review| review.product_id == *id).cloned().collect())).await
    }
}
