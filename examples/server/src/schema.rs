//! The schema: a Rust type for each of its types, and their resolvers.

use std::fmt;
use std::sync::Arc;

use manifold::{Args, Arguments, Enum, EventStream, Failure, Id, InputObject, Interface, Load, Lookup, Maybe, Object, SchemaBuilder, Union, resolvers};
use tokio::sync::broadcast::error::RecvError;

use crate::app::Shelf;
use crate::date::Date;
use crate::loaders::{AuthorById, BookById, BooksByAuthor, LoansByReader, ReaderById, ReviewsByBook};
use crate::rules::{Role, Viewer, borrower, for_role, has_role, librarian, own};
use crate::store::Store;

/// Gives `b` every type of the library, and the rule that its directive stands for.
pub fn register(b: &mut SchemaBuilder) {
    b.directive("hasRole", has_role);
    b.register::<Query>();
    b.register::<Mutation>();
    b.register::<Subscription>();
}

// ---- Objects ----------------------------------------------------------------------------

#[derive(Object)]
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
        authors.load(self.author_id.clone())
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

#[derive(Object)]
pub struct Author {
    pub id: Id,
    pub name: String,
    pub born: Date,
}

#[resolvers]
impl Author {
    /// What the library has of them.
    fn books(&self, books: Lookup<BooksByAuthor>) -> Load<BooksByAuthor> {
        books.load(self.id.clone())
    }
}

/// Someone who borrows books.
#[derive(Object)]
pub struct Reader {
    pub id: Id,
    pub name: String,
    /// For the reader and for librarians only.
    #[graphql(rule = own)]
    pub email: Option<String>,
    #[graphql(skip)]
    pub librarian: bool,
}

#[resolvers]
impl Reader {
    /// What they have at home. For the reader and for librarians only.
    // As a `Load` the field would be `[Loan!]!`, and a no would take the whole reader with it.
    #[graphql(rule = own)]
    async fn loans<'a>(&self, loans: Lookup<'a, LoansByReader>) -> Result<Option<&'a Vec<Arc<Loan>>>, Failure> {
        loans.get(self.id.clone()).await
    }
}

/// A book that a reader has at home. For the reader and for librarians only.
#[derive(Object)]
#[graphql(rule = borrower)]
pub struct Loan {
    pub id: Id,
    /// The day it has to be back.
    pub due: Date,
    #[graphql(skip)]
    pub book_id: Id,
    #[graphql(skip)]
    pub reader_id: Id,
}

#[resolvers]
impl Loan {
    fn book(&self, books: Lookup<BookById>) -> Load<BookById> {
        books.load(self.book_id.clone())
    }

    fn reader(&self, readers: Lookup<ReaderById>) -> Load<ReaderById> {
        readers.load(self.reader_id.clone())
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
        books.load(self.book_id.clone())
    }

    fn reader(&self, readers: Lookup<ReaderById>) -> Load<ReaderById> {
        readers.load(self.reader_id.clone())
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
    Loan(Arc<Loan>),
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
        book.or_else(|| tables.author(&id).cloned().map(Node::Author))
            .or_else(|| tables.reader(&id).cloned().map(Node::Reader))
            .or_else(|| tables.review(&id).cloned().map(Node::Review))
            .or_else(|| tables.loan(&id).cloned().map(Node::Loan))
    }

    /// Every book that somebody has at home. For librarians only.
    #[graphql(rule = librarian)]
    fn loans(&self, store: &Arc<Store>) -> Option<Vec<Arc<Loan>>> {
        Some(store.read().loans.clone())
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

/// What is to be different. What is left out stays as it is.
// A `Maybe` tells null from what was left out. Here they are two things: `finished: null` takes the
// day away. The other two cannot be null, and an `Option` would take null for left out and say
// nothing. Everywhere else in this schema the two mean the same, and an `Option` is enough: a review
// is added without a day whether `finished` is null or not there.
#[derive(InputObject, Clone)]
pub struct ReviewChanges {
    /// From 1 to 5. It cannot be null.
    rating: Maybe<i32>,
    /// It cannot be null.
    text: Maybe<String>,
    /// Null takes the day away.
    finished: Maybe<Date>,
}

impl ReviewChanges {
    /// What becomes of `review`.
    fn made(self, review: &Review) -> Result<Review, Problem> {
        let mut review = review.clone();
        if let Some(rating) = not_null("rating", self.rating)? {
            review.rating = rated(rating)?;
        }
        if let Some(text) = not_null("text", self.text)? {
            review.text = text;
        }
        match self.finished {
            Maybe::Omitted => {}
            Maybe::Null => review.finished = None,
            Maybe::Given(day) => review.finished = Some(day),
        }
        Ok(review)
    }
}

/// What was given for `field`, if anything was.
fn not_null<T>(field: &'static str, given: Maybe<T>) -> Result<Option<T>, Problem> {
    match given {
        Maybe::Omitted => Ok(None),
        Maybe::Null => Err(Problem::Null(field)),
        Maybe::Given(value) => Ok(Some(value)),
    }
}

fn rated(rating: i32) -> Result<i32, Problem> {
    if (1..=5).contains(&rating) { Ok(rating) } else { Err(Problem::Invalid("a rating is from 1 to 5")) }
}

#[resolvers]
impl Mutation {
    /// Adds a review by the reader who is asking.
    #[graphql(directives = for_role(Role::Reader))]
    fn add_review(&self, review: NewReview, store: &Arc<Store>, viewer: &Viewer) -> Result<Arc<Review>, Problem> {
        let reader = viewer.known()?;
        let NewReview { book, rating, text, finished } = review;
        let rating = rated(rating)?;
        if store.read().book(&book).is_none() {
            return Err(Problem::NotFound(book));
        }
        Ok(store.add_review(|id| Review { id, rating, text, finished, book_id: book, reader_id: reader.id.clone() }))
    }

    /// Changes a part of a review, for the reader who wrote it.
    #[graphql(directives = for_role(Role::Reader))]
    fn change_review(&self, id: Id, changes: ReviewChanges, store: &Arc<Store>, viewer: &Viewer) -> Result<Arc<Review>, Problem> {
        let reader = viewer.known()?;
        store.change_review(&id, |review| {
            if review.reader_id != reader.id {
                return Err(Problem::Forbidden("this is not your review"));
            }
            changes.made(review)
        })
    }

    /// Writes down that a reader takes a book home.
    #[graphql(directives = for_role(Role::Librarian))]
    fn lend(&self, book: Id, reader: Id, due: Date, store: &Arc<Store>) -> Result<Option<Arc<Loan>>, Problem> {
        if store.read().book(&book).is_none() {
            return Err(Problem::NotFound(book));
        }
        if store.read().reader(&reader).is_none() {
            return Err(Problem::NotFound(reader));
        }
        Ok(Some(store.add_loan(|id| Loan { id, due, book_id: book, reader_id: reader })))
    }
}

// ---- Subscriptions ----------------------------------------------------------------------

/// Where subscriptions start.
#[derive(Object)]
pub struct Subscription;

#[resolvers]
impl Subscription {
    /// Each review that is added from now on: of one book, or of any if none is given.
    fn review_added(&self, book: Option<Id>, store: &Arc<Store>) -> Result<EventStream<Arc<Review>>, Problem> {
        if let Some(book) = book.as_ref().filter(|book| store.read().book(book).is_none()) {
            return Err(Problem::NotFound(book.clone()));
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

// ---- What may be wrong ------------------------------------------------------------------

/// Why a field fails. The message of the error is what it displays, and its code is read from the
/// problem itself, which the error has.
#[derive(Debug)]
pub enum Problem {
    Unauthenticated,
    Forbidden(&'static str),
    NotFound(Id),
    Invalid(&'static str),
    /// The field of this name was given null, and always has a value.
    Null(&'static str),
}

impl Problem {
    /// What a client tells problems apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Problem::Unauthenticated => "UNAUTHENTICATED",
            Problem::Forbidden(_) => "FORBIDDEN",
            Problem::NotFound(_) => "NOT_FOUND",
            Problem::Invalid(_) => "INVALID",
            Problem::Null(_) => "CANNOT_BE_NULL",
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Unauthenticated => f.write_str("this is for readers who say who they are"),
            Problem::NotFound(id) => write!(f, "there is no `{id}`"),
            Problem::Forbidden(why) | Problem::Invalid(why) => f.write_str(why),
            Problem::Null(field) => write!(f, "`{field}` cannot be null: leave it out, and it stays as it is"),
        }
    }
}
