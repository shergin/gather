//! Lookups by key. What the objects of a request ask of one loader goes out in one call.
//!
//! What is found is the store's own rows, each in the `Arc` that it is kept in. The store has an
//! order of its own for them, and a loader answers in the order of its keys: `one_by_key` and
//! `all_by_key` see to that.

use std::sync::Arc;

use manifold::{Id, Loaded, Loader};

use crate::schema::{Author, Book, Loan, Reader, Review};
use crate::store::Store;

pub struct AuthorById(pub Arc<Store>);
pub struct BookById(pub Arc<Store>);
pub struct BooksByAuthor(pub Arc<Store>);
pub struct LoansByReader(pub Arc<Store>);
pub struct ReaderById(pub Arc<Store>);
pub struct ReviewsByBook(pub Arc<Store>);

impl Loader for AuthorById {
    type Key = Id;
    type Value = Arc<Author>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Author>>> {
        let authors = self.0.select(|tables| &tables.authors, |author| ids.contains(&author.id));
        Loaded::one_by_key(ids, authors, |author| author.id.clone())
    }
}

impl Loader for BookById {
    type Key = Id;
    type Value = Arc<Book>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Book>>> {
        let books = self.0.select(|tables| &tables.books, |book| ids.contains(&book.id));
        Loaded::one_by_key(ids, books, |book| book.id.clone())
    }
}

impl Loader for BooksByAuthor {
    type Key = Id;
    type Value = Vec<Arc<Book>>;

    async fn load(&self, authors: &[Id]) -> Vec<Loaded<Vec<Arc<Book>>>> {
        let books = self.0.select(|tables| &tables.books, |book| authors.contains(&book.author_id));
        Loaded::all_by_key(authors, books, |book| book.author_id.clone())
    }
}

impl Loader for LoansByReader {
    type Key = Id;
    type Value = Vec<Arc<Loan>>;

    async fn load(&self, readers: &[Id]) -> Vec<Loaded<Vec<Arc<Loan>>>> {
        let loans = self.0.select(|tables| &tables.loans, |loan| readers.contains(&loan.reader_id));
        Loaded::all_by_key(readers, loans, |loan| loan.reader_id.clone())
    }
}

impl Loader for ReaderById {
    type Key = Id;
    type Value = Arc<Reader>;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Arc<Reader>>> {
        let readers = self.0.select(|tables| &tables.readers, |reader| ids.contains(&reader.id));
        Loaded::one_by_key(ids, readers, |reader| reader.id.clone())
    }
}

/// The reviews of a book, the oldest first. The fields that ask it make something else of them,
/// the first few or their mean, so they are `async` methods.
impl Loader for ReviewsByBook {
    type Key = Id;
    type Value = Vec<Arc<Review>>;
    const COST: u32 = 1;

    async fn load(&self, books: &[Id]) -> Vec<Loaded<Vec<Arc<Review>>>> {
        let reviews = self.0.select(|tables| &tables.reviews, |review| books.contains(&review.book_id));
        Loaded::all_by_key(books, reviews, |review| review.book_id.clone())
    }
}
