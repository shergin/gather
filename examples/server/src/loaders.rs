//! Lookups by key. What the objects of a request ask of one loader goes out in one call.

use std::sync::Arc;

use manifold::{Id, Loaded, Loader};

use crate::schema::{Author, Book, Reader, Review};
use crate::store::{Store, Tables};

pub struct AuthorById(pub Arc<Store>);
pub struct BookById(pub Arc<Store>);
pub struct ReaderById(pub Arc<Store>);
pub struct ReviewsByBook(pub Arc<Store>);

/// Finds a row for each key. What a load finds is a row and not an `Arc` of one, so these rows
/// are copied.
fn find<V: Clone>(store: &Store, ids: &[Id], row: impl for<'t> Fn(&'t Tables, &Id) -> Option<&'t Arc<V>>) -> Vec<Loaded<V>> {
    let found = |row: Option<&Arc<V>>| row.map_or(Loaded::Missing, |row| Loaded::Found(V::clone(row)));
    store.look_up(|tables| ids.iter().map(|id| found(row(tables, id))).collect())
}

impl Loader for AuthorById {
    type Key = Id;
    type Value = Author;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Author>> {
        find(&self.0, ids, Tables::author)
    }
}

impl Loader for BookById {
    type Key = Id;
    type Value = Book;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Book>> {
        find(&self.0, ids, Tables::book)
    }
}

impl Loader for ReaderById {
    type Key = Id;
    type Value = Reader;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Reader>> {
        find(&self.0, ids, Tables::reader)
    }
}

/// All the reviews of a book. Its values are not rows, so it is asked from `async` methods.
impl Loader for ReviewsByBook {
    type Key = Id;
    type Value = Vec<Arc<Review>>;
    const COST: u32 = 1;

    async fn load(&self, books: &[Id]) -> Vec<Loaded<Vec<Arc<Review>>>> {
        self.0.look_up(|tables| {
            let of = |book: &Id| tables.reviews.iter().filter(|review| review.book_id == *book).cloned().collect();
            books.iter().map(|book| Loaded::Found(of(book))).collect()
        })
    }
}
