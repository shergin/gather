//! The data, in memory. It stands for a database: what is asked of it is shared, each row in
//! an `Arc`, and nothing is locked while a request waits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use manifold::{Id, Resource};
use tokio::sync::broadcast;

use crate::schema::{Author, Book, Genre, Loan, Problem, Reader, Review};

/// The store. Resolvers take it from the context and each loader holds it for itself, all of
/// them as one `Arc<Store>`.
pub struct Store {
    tables: RwLock<Tables>,
    lookups: AtomicUsize,
    added: broadcast::Sender<Arc<Review>>,
}

impl Resource for Store {}

pub struct Tables {
    pub authors: Vec<Arc<Author>>,
    pub books: Vec<Arc<Book>>,
    pub readers: Vec<Arc<Reader>>,
    pub reviews: Vec<Arc<Review>>,
    pub loans: Vec<Arc<Loan>>,
}

impl Store {
    pub fn new(tables: Tables) -> Store {
        Store { tables: RwLock::new(tables), lookups: AtomicUsize::new(0), added: broadcast::Sender::new(64) }
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Tables> {
        self.tables.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Tables> {
        self.tables.write().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The rows of a table that are `wanted`, as one query of a database finds them: in the order
    /// of the table, whatever they were asked for by, and with nothing in the place of one that is
    /// not there.
    pub fn select<V>(&self, table: fn(&Tables) -> &[Arc<V>], wanted: impl Fn(&V) -> bool) -> Vec<Arc<V>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        table(&self.read()).iter().filter(|row| wanted(row)).cloned().collect()
    }

    /// How many times [`select`](Store::select) was called.
    pub fn lookups(&self) -> usize {
        self.lookups.load(Ordering::Relaxed)
    }

    /// Keeps a review, under an id that `review` is told, and tells whoever listens.
    pub fn add_review(&self, review: impl FnOnce(Id) -> Review) -> Arc<Review> {
        let mut tables = self.write();
        let review = Arc::new(review(Id(format!("review-{}", tables.reviews.len() + 1))));
        tables.reviews.push(review.clone());
        // Told under the lock, so that reviews are heard of in their order. It fails if nobody
        // listens, and that is fine.
        let _ = self.added.send(review.clone());
        review
    }

    /// Puts what `change` makes of a review in its place. An answer that has the row as it was
    /// keeps it.
    pub fn change_review(&self, id: &Id, change: impl FnOnce(&Review) -> Result<Review, Problem>) -> Result<Arc<Review>, Problem> {
        let mut tables = self.write();
        let review = tables.reviews.iter_mut().find(|review| review.id == *id).ok_or_else(|| Problem::NotFound(id.clone()))?;
        *review = Arc::new(change(review)?);
        Ok(review.clone())
    }

    /// Keeps a loan, under an id that `loan` is told.
    pub fn add_loan(&self, loan: impl FnOnce(Id) -> Loan) -> Arc<Loan> {
        let mut tables = self.write();
        let loan = Arc::new(loan(Id(format!("loan-{}", tables.loans.len() + 1))));
        tables.loans.push(loan.clone());
        loan
    }

    /// The reviews that are added from now on. A listener that falls more than 64 behind
    /// misses the oldest of them.
    pub fn listen(&self) -> broadcast::Receiver<Arc<Review>> {
        self.added.subscribe()
    }
}

impl Tables {
    pub fn book(&self, id: &Id) -> Option<&Arc<Book>> {
        self.books.iter().find(|book| book.id == *id)
    }

    pub fn author(&self, id: &Id) -> Option<&Arc<Author>> {
        self.authors.iter().find(|author| author.id == *id)
    }

    pub fn reader(&self, id: &Id) -> Option<&Arc<Reader>> {
        self.readers.iter().find(|reader| reader.id == *id)
    }

    pub fn review(&self, id: &Id) -> Option<&Arc<Review>> {
        self.reviews.iter().find(|review| review.id == *id)
    }

    pub fn loan(&self, id: &Id) -> Option<&Arc<Loan>> {
        self.loans.iter().find(|loan| loan.id == *id)
    }

    /// The books that the example has.
    pub fn sample() -> Tables {
        let author = |id: &str, name: &str, born: &str| Arc::new(Author { id: id.into(), name: name.into(), born: born.parse().expect("a day") });
        let book = |id: &str, title: &str, genre, published: &str, author: &str| {
            let published = published.parse().expect("a day");
            Arc::new(Book { id: id.into(), title: title.into(), genre, published, author_id: author.into() })
        };
        let reader = |id: &str, name: &str, librarian| {
            let email = format!("{}@library.example", name.to_lowercase());
            Arc::new(Reader { id: id.into(), name: name.into(), email: Some(email), librarian })
        };
        let review = |id: &str, rating, text: &str, book: &str, reader: &str| {
            Arc::new(Review { id: id.into(), rating, text: text.into(), finished: None, book_id: book.into(), reader_id: reader.into() })
        };
        let loan = |id: &str, due: &str, book: &str, reader: &str| Arc::new(Loan { id: id.into(), due: due.parse().expect("a day"), book_id: book.into(), reader_id: reader.into() });
        Tables {
            authors: vec![author("author-1", "Mary Shelley", "1797-08-30"), author("author-2", "Jules Verne", "1828-02-08"), author("author-3", "Ada Lovelace", "1815-12-10")],
            books: vec![
                book("book-1", "Frankenstein", Genre::Novel, "1818-01-01", "author-1"),
                book("book-2", "The Last Man", Genre::ScienceFiction, "1826-01-23", "author-1"),
                book("book-3", "From the Earth to the Moon", Genre::ScienceFiction, "1865-10-25", "author-2"),
                book("book-4", "Notes on the Analytical Engine", Genre::Essay, "1843-09-05", "author-3"),
            ],
            readers: vec![reader("reader-1", "Ada", true), reader("reader-2", "Bob", false), reader("reader-3", "Cleo", false)],
            reviews: vec![
                review("review-1", 5, "It is alive.", "book-1", "reader-2"),
                review("review-2", 4, "", "book-1", "reader-3"),
                review("review-3", 3, "They missed.", "book-3", "reader-2"),
            ],
            loans: vec![loan("loan-1", "2027-01-15", "book-2", "reader-2"), loan("loan-2", "2027-01-22", "book-2", "reader-3")],
        }
    }

    /// How many copies of each book stand on the shelf.
    pub fn sample_shelf() -> HashMap<Id, i32> {
        [("book-1", 2), ("book-2", 0), ("book-3", 1)].map(|(book, copies)| (Id::from(book), copies)).into()
    }
}
