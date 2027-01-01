//! The schema: a Rust type for each of its types, and their resolvers.

use std::fmt;
use std::sync::Arc;

use manifold::{Args, Arguments, Enum, EventStream, Failure, Id, InputObject, Interface, Load, Lookup, Object, Resource, Union, resolvers};
use tokio::sync::broadcast::error::RecvError;

use crate::app::Shelf;
use crate::date::Date;
use crate::loaders::{AuthorById, BookById, ReaderById, ReviewsByBook};
use crate::store::Store;

// ---- Objects ----------------------------------------------------------------------------

#[derive(Object, Clone)]
pub struct Book {
    pub id: Id,
    pub title: String,
    pub genre: Genre,
    /// The day it first came out.
    pub published: Date,
    #[graphql(skip)]
    pub author_id: Id,
}

#[resolvers]
impl Book {
    fn author(&self, authors: Lookup<AuthorById>) -> Load<AuthorById> {
        authors.one(self.author_id.clone())
    }

    /// What readers say of it, the oldest first.
    #[graphql(cost = 1)]
    async fn reviews<'a>(&self, #[graphql(default = 10)] first: u32, reviews: Lookup<'a, ReviewsByBook>) -> Result<Vec<&'a Review>, Failure> {
        let reviews = reviews.get(self.id.clone()).await?;
        Ok(reviews.into_iter().flatten().take(first as usize).map(Arc::as_ref).collect())
    }

    /// The mean of its ratings, if it has any.
    #[graphql(cost = 1)]
    async fn average_rating(&self, reviews: Lookup<'_, ReviewsByBook>) -> Result<Option<f64>, Failure> {
        let reviews = reviews.get(self.id.clone()).await?.map_or(&[][..], Vec::as_slice);
        let sum: i32 = reviews.iter().map(|review| review.rating).sum();
        Ok((!reviews.is_empty()).then(|| f64::from(sum) / reviews.len() as f64))
    }

    /// How many copies stand on the shelf now. Someone has to go and look, once for all the
    /// books that are asked about.
    #[graphql(cost = 10)]
    async fn copies_on_shelf(books: Vec<&Self>, shelf: &Shelf) -> Vec<Option<i32>> {
        shelf.count(books.iter().map(|book| &book.id)).await
    }
}

#[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Genre {
    Novel,
    ScienceFiction,
    Essay,
}

#[derive(Object, Clone)]
pub struct Author {
    pub id: Id,
    pub name: String,
    pub born: Date,
}

#[resolvers]
impl Author {
    /// What the library has of them.
    fn books(&self, store: &Arc<Store>) -> Vec<Arc<Book>> {
        store.read().books.iter().filter(|book| book.author_id == self.id).cloned().collect()
    }
}

/// Someone who borrows books.
#[derive(Object, Clone)]
pub struct Reader {
    pub id: Id,
    pub name: String,
    #[graphql(skip)]
    pub email: String,
    #[graphql(skip)]
    pub librarian: bool,
}

#[resolvers]
impl Reader {
    /// For the reader and for librarians only.
    fn email(&self, viewer: &Viewer) -> Result<Option<&str>, Failure> {
        let asking = viewer.known()?;
        if asking.id != self.id && !asking.librarian {
            return Err(Failure::of(Problem::Forbidden));
        }
        Ok(Some(&self.email))
    }
}

/// What a reader thought of a book.
#[derive(Object, Clone)]
pub struct Review {
    pub id: Id,
    /// From 1 to 5.
    pub rating: i32,
    pub text: String,
    /// The day they finished the book.
    pub finished: Option<Date>,
    #[graphql(skip)]
    pub book_id: Id,
    #[graphql(skip)]
    pub reader_id: Id,
}

#[resolvers]
impl Review {
    fn book(&self, books: Lookup<BookById>) -> Load<BookById> {
        books.one(self.book_id.clone())
    }

    fn reader(&self, readers: Lookup<ReaderById>) -> Load<ReaderById> {
        readers.one(self.reader_id.clone())
    }
}

// ---- Abstract types ---------------------------------------------------------------------

/// Whatever has an id.
#[derive(Interface)]
#[graphql(fields = ["id"])]
pub enum Node {
    Book(Arc<Book>),
    Author(Arc<Author>),
    Reader(Arc<Reader>),
    Review(Arc<Review>),
}

/// What a search finds.
#[derive(Union)]
pub enum Found {
    Book(Arc<Book>),
    Author(Arc<Author>),
}

// ---- Queries ----------------------------------------------------------------------------

/// Has nothing in it: what it answers with is in the store, a context value. This is for who
/// reads the code, and the schema says something else.
#[derive(Object)]
#[graphql(description = "Where queries start.")]
pub struct Query;

#[derive(Arguments)]
pub struct BookSearch {
    /// Which books are wanted: all of them, if this is not given.
    filter: Option<BookFilter>,
    #[graphql(default = BookOrder::Title)]
    order: BookOrder,
    /// How many of them at most.
    #[graphql(default = 10)]
    first: u32,
}

/// A book has to be right in everything that is given here.
#[derive(InputObject)]
pub struct BookFilter {
    /// A part of the title, in small or capital letters.
    title: Option<String>,
    genre: Option<Genre>,
    published: Option<Period>,
}

/// A stretch of days, with the first and the last of them.
#[derive(InputObject)]
pub struct Period {
    #[graphql(default = Date::FIRST)]
    from: Date,
    #[graphql(default = Date::LAST)]
    to: Date,
}

#[derive(Enum, Clone, Copy)]
pub enum BookOrder {
    Title,
    OldestFirst,
    NewestFirst,
}

impl BookFilter {
    fn takes(&self, book: &Book) -> bool {
        self.title.as_ref().is_none_or(|part| contains(&book.title, part))
            && self.genre.is_none_or(|genre| book.genre == genre)
            && self.published.as_ref().is_none_or(|period| (period.from..=period.to).contains(&book.published))
    }
}

fn contains(text: &str, part: &str) -> bool {
    text.to_lowercase().contains(&part.to_lowercase())
}

#[resolvers]
impl Query {
    fn books(&self, Args(search): Args<BookSearch>, store: &Arc<Store>) -> Vec<Arc<Book>> {
        let wanted = |book: &&Arc<Book>| search.filter.as_ref().is_none_or(|filter| filter.takes(book));
        let mut books: Vec<Arc<Book>> = store.read().books.iter().filter(wanted).cloned().collect();
        match search.order {
            BookOrder::Title => books.sort_by(|a, b| a.title.cmp(&b.title)),
            BookOrder::OldestFirst => books.sort_by_key(|book| book.published),
            BookOrder::NewestFirst => books.sort_by_key(|book| std::cmp::Reverse(book.published)),
        }
        books.truncate(search.first as usize);
        books
    }

    /// The books and the authors with this in their title or name.
    fn search(&self, text: &str, store: &Arc<Store>) -> Vec<Found> {
        let tables = store.read();
        let books = tables.books.iter().filter(|book| contains(&book.title, text)).cloned().map(Found::Book);
        let authors = tables.authors.iter().filter(|author| contains(&author.name, text)).cloned().map(Found::Author);
        books.chain(authors).collect()
    }

    fn node(&self, id: Id, store: &Arc<Store>) -> Option<Node> {
        let tables = store.read();
        let book = tables.book(&id).cloned().map(Node::Book);
        book.or_else(|| tables.author(&id).cloned().map(Node::Author)).or_else(|| tables.reader(&id).cloned().map(Node::Reader)).or_else(|| tables.review(&id).cloned().map(Node::Review))
    }

    /// Who is asking, if they said so.
    fn me<'a>(&self, viewer: &'a Viewer) -> Option<&'a Reader> {
        viewer.0.as_deref()
    }
}

// ---- Mutations --------------------------------------------------------------------------

/// Where mutations start.
#[derive(Object)]
pub struct Mutation;

#[derive(InputObject, Clone)]
pub struct NewReview {
    book: Id,
    /// From 1 to 5.
    rating: i32,
    #[graphql(default = "")]
    text: String,
    finished: Option<Date>,
}

#[resolvers]
impl Mutation {
    /// Adds a review by the reader who is asking.
    fn add_review(&self, review: NewReview, store: &Arc<Store>, viewer: &Viewer) -> Result<Arc<Review>, Failure> {
        let reader = viewer.known()?;
        if !(1..=5).contains(&review.rating) {
            return Err(Failure::of(Problem::Invalid("a rating is from 1 to 5")));
        }
        if store.read().book(&review.book).is_none() {
            return Err(Failure::of(Problem::NotFound(review.book)));
        }
        let NewReview { book, rating, text, finished } = review;
        Ok(store.add_review(|id| Review { id, rating, text, finished, book_id: book, reader_id: reader.id.clone() }))
    }
}

// ---- Subscriptions ----------------------------------------------------------------------

/// Where subscriptions start.
#[derive(Object)]
pub struct Subscription;

#[resolvers]
impl Subscription {
    /// Each review that is added from now on: of one book, or of any if none is given.
    fn review_added(&self, book: Option<Id>, store: &Arc<Store>) -> Result<EventStream<Arc<Review>>, Failure> {
        if let Some(book) = book.as_ref().filter(|book| store.read().book(book).is_none()) {
            return Err(Failure::of(Problem::NotFound(book.clone())));
        }
        Ok(EventStream::unfold((store.listen(), book), async |(mut added, book)| {
            loop {
                match added.recv().await {
                    Ok(review) if book.as_ref().is_none_or(|book| review.book_id == *book) => return Some((review, (added, book))),
                    // It is of another book, or some were missed and the next one is there.
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return None,
                }
            }
        }))
    }
}

// ---- Who is asking, and what may be wrong -----------------------------------------------

/// The reader who sent the request, if it says who that is.
pub struct Viewer(pub Option<Arc<Reader>>);

impl Resource for Viewer {}

impl Viewer {
    fn known(&self) -> Result<&Reader, Failure> {
        self.0.as_deref().ok_or_else(|| Failure::of(Problem::Unauthenticated))
    }
}

/// Why a field fails. A resolver fails with `Failure::of(problem)` and not with the problem
/// itself, which would keep its message and lose its code.
#[derive(Debug)]
pub enum Problem {
    Unauthenticated,
    Forbidden,
    NotFound(Id),
    Invalid(&'static str),
}

impl Problem {
    /// What a client tells problems apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Problem::Unauthenticated => "UNAUTHENTICATED",
            Problem::Forbidden => "FORBIDDEN",
            Problem::NotFound(_) => "NOT_FOUND",
            Problem::Invalid(_) => "INVALID",
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Unauthenticated => f.write_str("this is for readers who say who they are"),
            Problem::Forbidden => f.write_str("this is not for you to see"),
            Problem::NotFound(id) => write!(f, "there is no `{id}`"),
            Problem::Invalid(why) => f.write_str(why),
        }
    }
}
