//! Lookups by key. What the objects of a request ask of one loader goes out in one call.
//!
//! What is found is the store's own rows, each in the `Arc` that it is kept in.

use std::sync::Arc;

use manifold::{Id, Loaded, Loader};

use crate::schema::{Author, Book, Reader, Review};
use crate::store::{Store, Tables};

pub struct AuthorById(pub Arc<Store>);
pub struct BookById(pub Arc<Store>);
pub struct BooksByAuthor(pub Arc<Store>);
pub struct ReaderById(pub Arc<Store>);
pub struct ReviewsByBook(pub Arc<Store>);

/// Finds a row for each key.
fn find<V>(store: &Store, ids: &[Id], row: impl for<'t> Fn(&'t Tables, &Id) -> Option<&'t Arc<V>>) -> Vec<Loaded<Arc<V>>> {
    store.look_up(|tables| ids.iter().map(|id| row(tables, id).cloned().map_or(Loaded::Missing, Loaded::Found)).collect())
}

/// Finds the rows of a table that belong to each key: none of them, if there are none.
fn find_all<V>(store: &Store, ids: &[Id], table: fn(&Tables) -> &[Arc<V>], belongs: fn(&V) -> &Id) -> Vec<Loaded<Vec<Arc<V>>>> {
    store.look_up(|tables| {
        let of = |id: &Id| table(tables).iter().filter(|row| belongs(row) == id).cloned().collect();
        ids.iter().map(|id| Loaded::Found(of(id))).collect()
    })
}

impl Loader for AuthorById {
    type Key = Id;
    type Value = Arc<Author>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Author>>> {
        find(&self.0, ids, Tables::author)
    }
}

impl Loader for BookById {
    type Key = Id;
    type Value = Arc<Book>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Book>>> {
        find(&self.0, ids, Tables::book)
    }
}

impl Loader for BooksByAuthor {
    type Key = Id;
    type Value = Vec<Arc<Book>>;

    async fn load(&self, authors: &[Id]) -> Vec<Loaded<Vec<Arc<Book>>>> {
        find_all(&self.0, authors, |tables| &tables.books, |book| &book.author_id)
    }
}

impl Loader for ReaderById {
    type Key = Id;
    type Value = Arc<Reader>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Reader>>> {
        find(&self.0, ids, Tables::reader)
    }
}

/// The reviews of a book, the oldest first. The fields that ask it make something else of them,
/// the first few or their mean, so they are `async` methods.
impl Loader for ReviewsByBook {
    type Key = Id;
    type Value = Vec<Arc<Review>>;
    const COST: u32 = 1;

    async fn load(&self, books: &[Id]) -> Vec<Loaded<Vec<Arc<Review>>>> {
        find_all(&self.0, books, |tables| &tables.reviews, |review| &review.book_id)
    }
}
