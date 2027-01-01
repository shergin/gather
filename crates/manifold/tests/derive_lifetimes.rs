//! Methods of a `#[resolvers]` block that name lifetimes of their own and take arguments by
//! name: their results are borrowed from a context value, from what a loader found, from the
//! object or from an argument.

mod derive_kit;

use derive_kit::check_schema;
use futures::executor::block_on;
use manifold::*;

#[derive(Object, Debug)]
struct Book {
    title: String,
    pages: i32,
}

#[derive(Object)]
struct Review {
    text: String,
    stars: i32,
}

/// Where the data is, a context value.
struct Shelf {
    books: Vec<Book>,
}

impl Resource for Shelf {}

/// Another context value.
struct Labels {
    prefix: String,
}

impl Resource for Labels {}

/// A context value that borrows, for good, what it has.
struct Names<'a>(&'a [&'a str]);

impl Resource for Names<'static> {}

/// The reviews of a book: of 0 there is no list, and of a negative one the lookup fails. No
/// `Clone` is asked of what it finds.
struct ReviewsOf;

impl Loader for ReviewsOf {
    type Key = i32;
    type Value = Vec<Review>;

    async fn load(&self, books: &[i32]) -> Vec<Loaded<Vec<Review>>> {
        let find = |&book: &i32| match book {
            0 => Loaded::Missing,
            ..0 => Loaded::Failed(format!("no reviews of {book}").into()),
            _ => Loaded::Found((1..=3).map(|stars| Review { text: format!("{book}/{stars}"), stars }).collect()),
        };
        books.iter().map(find).collect()
    }
}

#[derive(Object)]
struct Query {
    name: String,
}

const REVIEW: &str = "type Review {\n  text: String!\n  stars: Int!\n}";
const BOOK: &str = "type Book {\n  title: String!\n  pages: Int!\n}";

/// The reply to `document`, with everything in the context that a method here takes.
#[track_caller]
fn ask(document: &str) -> String {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build().unwrap_or_else(|error| panic!("{error}")).serve().query(Query { name: "ada".to_owned() }).build().unwrap();
    let book = |title: &str, pages| Book { title: title.to_owned(), pages };
    let shelf = Shelf { books: vec![book("Notes", 40), book("Letters", 300), book("Tides", 120)] };
    let context = Context::new().with(shelf).with(Labels { prefix: "no".to_owned() }).with(ReviewsOf).with(Names(&["one", "two"]));
    assert_eq!(service.lacking(&context), [""; 0]);
    String::from_utf8(block_on(service.execute(document, None, None, Request::new(&context))).to_json()).unwrap()
}

#[track_caller]
fn check(document: &str, data: &str) {
    assert_eq!(ask(document), format!(r#"{{"data":{data}}}"#));
}

#[resolvers]
// Some name a lifetime that could be left out.
#[allow(clippy::needless_lifetimes)]
impl Query {
    // From a context value, with one argument and with several.
    fn titles<'a>(&self, first: i32, shelf: &'a Shelf) -> Vec<&'a str> {
        shelf.books.iter().take(first as usize).map(|book| &*book.title).collect()
    }

    fn book<'a>(&self, title: &str, shelf: &'a Shelf) -> Option<&'a Book> {
        shelf.books.iter().find(|book| book.title == title)
    }

    fn books<'shelf>(
        &self,
        #[graphql(default = 0)] skip: u32,
        /// How many at most.
        #[graphql(default = 2)]
        first: u32,
        shelf: &'shelf Shelf,
        part: Option<&str>,
        not: &[String],
    ) -> Vec<&'shelf Book> {
        let wanted = |book: &&Book| part.is_none_or(|part| book.title.contains(part)) && !not.contains(&book.title);
        shelf.books.iter().filter(wanted).skip(skip as usize).take(first as usize).collect()
    }

    fn slice<'a>(&self, from: i32, shelf: &'a Shelf) -> Result<&'a [Book], String> {
        shelf.books.get(from as usize..).ok_or_else(|| format!("there is no book {from}"))
    }

    async fn later<'a>(&self, at: i32, shelf: &'a Shelf) -> Option<&'a Book> {
        shelf.books.get(at as usize)
    }

    // From what a loader found.
    async fn reviews<'a>(&self, book: i32, reviews: Lookup<'a, ReviewsOf>) -> Result<Vec<&'a Review>, Failure> {
        Ok(reviews.get(book).await?.into_iter().flatten().collect())
    }

    async fn best<'a>(&self, book: i32, #[graphql(default = 3)] stars: i32, reviews: Lookup<'a, ReviewsOf>) -> Result<Option<&'a Review>, Failure> {
        Ok(reviews.get(book).await?.and_then(|reviews| reviews.iter().find(|review| review.stars == stars)))
    }

    // From the object, from an argument, and from nothing.
    fn own<'a>(&'a self, from: i32) -> &'a str {
        &self.name[from as usize..]
    }

    fn argument<'a>(&self, text: &'a str, or: Option<&'a str>, of: &'a [String]) -> Vec<&'a str> {
        [text].into_iter().chain(or).chain(of.iter().map(String::as_str)).collect()
    }

    fn fixed<'a>(&self, of: i32, _shelf: &'a Shelf) -> &'static str {
        if of == 0 { "none" } else { "some" }
    }

    // Two lifetimes, apart and with one bound by the other: in the brackets or after them.
    fn both<'a, 'b>(&'b self, n: i32, shelf: &'a Shelf) -> Option<&'a Book> {
        shelf.books.get(n as usize + self.name.len() - 3)
    }

    fn either<'a, 'b: 'a>(&self, long: bool, shelf: &'b Shelf, labels: &'a Labels) -> &'a str {
        if long { &shelf.books[1].title } else { &labels.prefix }
    }

    async fn either_later<'a, 'b>(&'a self, n: Option<i32>, reviews: Lookup<'b, ReviewsOf>, labels: &'a Labels) -> Result<&'a str, Failure>
    where
        'b: 'a,
    {
        let Some(n) = n else { return Ok(&labels.prefix) };
        Ok(reviews.get(n).await?.map_or(&self.name, |reviews| &reviews[0].text))
    }

    fn many<'a, 'b: 'a + 'c, 'c>(&'c self, n: i32, shelf: &'b Shelf, _labels: &'a Labels) -> &'c str {
        shelf.books.get(n as usize).map_or(&self.name, |book| &book.title)
    }

    // `'static` in the type of a parameter, and in that of the result, stays what it is.
    fn borrower<'a>(&self, at: i32, names: &'a Names<'static>) -> &'a str {
        names.0[at as usize]
    }

    async fn borrower_later<'a>(&self, at: Option<i32>, names: &'a Names<'static>, shelf: &'a Shelf) -> Vec<&'a str> {
        at.map(|at| names.0[at as usize]).into_iter().chain([&*shelf.books[0].title]).collect()
    }

    fn for_good<'a>(&self, at: i32, names: &'a Names<'static>, _shelf: &'a Shelf) -> Result<&'static str, String> {
        names.0.get(at as usize).copied().ok_or_else(|| format!("there is no name {at}"))
    }

    // One that is named and one that is left out.
    fn left_out<'a>(&self, n: i32, shelf: &'a Shelf, labels: &Labels, _cx: FieldCx<'_>) -> Vec<&'a str> {
        if labels.prefix.is_empty() { vec![] } else { vec![&shelf.books[n as usize].title] }
    }
}

#[test]
fn the_fields_that_they_are() {
    check_schema::<Query>(&format!(
        r#"
type Query {{
  name: String!
  titles(first: Int!): [String!]!
  book(title: String!): Book
  books(
    skip: Int! = 0
    """How many at most."""
    first: Int! = 2
    part: String
    not: [String!]!
  ): [Book!]!
  slice(from: Int!): [Book!]!
  later(at: Int!): Book
  reviews(book: Int!): [Review!]!
  best(book: Int!, stars: Int! = 3): Review
  own(from: Int!): String!
  argument(text: String!, or: String, of: [String!]!): [String!]!
  fixed(of: Int!): String!
  both(n: Int!): Book
  either(long: Boolean!): String!
  eitherLater(n: Int): String!
  many(n: Int!): String!
  borrower(at: Int!): String!
  borrowerLater(at: Int): [String!]!
  forGood(at: Int!): String!
  leftOut(n: Int!): [String!]!
}}

{BOOK}

{REVIEW}"#
    ));
}

#[test]
fn results_borrowed_from_a_context_value() {
    check("{ titles(first: 2) none: titles(first: 0) }", r#"{"titles":["Notes","Letters"],"none":[]}"#);
    check(r#"{ book(title: "Tides") { pages } none: book(title: "No") { pages } }"#, r#"{"book":{"pages":120},"none":null}"#);
    check(
        r#"{ books(not: []) { title } rest: books(skip: 1, first: 5, not: []) { title } some: books(part: "es", not: ["Notes"]) { title } }"#,
        r#"{"books":[{"title":"Notes"},{"title":"Letters"}],"rest":[{"title":"Letters"},{"title":"Tides"}],"some":[{"title":"Tides"}]}"#,
    );
    check("{ slice(from: 2) { title } later(at: 1) { pages } none: later(at: 9) { pages } }", r#"{"slice":[{"title":"Tides"}],"later":{"pages":300},"none":null}"#);
    assert_eq!(ask("{ slice(from: 4) { title } }"), r#"{"errors":[{"message":"there is no book 4","locations":[{"line":1,"column":3}],"path":["slice"]}],"data":null}"#);
}

#[test]
fn results_borrowed_from_what_a_loader_found() {
    check(
        "{ reviews(book: 2) { text } none: reviews(book: 0) { text } best(book: 1) { text } worst: best(book: 1, stars: 1) { text } no: best(book: 1, stars: 9) { text } }",
        r#"{"reviews":[{"text":"2/1"},{"text":"2/2"},{"text":"2/3"}],"none":[],"best":{"text":"1/3"},"worst":{"text":"1/1"},"no":null}"#,
    );
    assert_eq!(
        ask("{ best(book: -1) { text } name }"),
        r#"{"errors":[{"message":"no reviews of -1","locations":[{"line":1,"column":3}],"path":["best"]}],"data":{"best":null,"name":"ada"}}"#
    );
}

#[test]
fn results_borrowed_from_the_object_from_an_argument_and_from_nothing() {
    check(
        r#"{ own(from: 1) argument(text: "a", or: "b", of: ["c", "d"]) alone: argument(text: "a", of: []) fixed(of: 0) }"#,
        r#"{"own":"da","argument":["a","b","c","d"],"alone":["a"],"fixed":"none"}"#,
    );
}

#[test]
fn several_lifetimes() {
    check(
        "{ both(n: 2) { title } either(long: true) short: either(long: false) eitherLater own: eitherLater(n: 0) found: eitherLater(n: 7) many(n: 1) self: many(n: 9) leftOut(n: 0) }",
        r#"{"both":{"title":"Tides"},"either":"Letters","short":"no","eitherLater":"no","own":"ada","found":"7/1","many":"Letters","self":"ada","leftOut":["Notes"]}"#,
    );
}

#[test]
fn context_values_that_are_static_inside() {
    check("{ borrower(at: 1) borrowerLater(at: 0) alone: borrowerLater forGood(at: 0) }", r#"{"borrower":"two","borrowerLater":["one","Notes"],"alone":["Notes"],"forGood":"one"}"#);
}

/// Lifetimes that a `macro_rules!` was given, each of which comes in a group of its own:
/// among a method's parameters, in the types of what it takes and in that of its result.
#[test]
fn lifetimes_that_a_macro_was_given() {
    macro_rules! block {
        ($a:lifetime $b:lifetime) => {
            #[resolvers]
            #[allow(clippy::needless_lifetimes)]
            impl Given {
                fn plain<$a>(&self, shelf: &$a Shelf) -> &$a str {
                    &shelf.books[0].title
                }

                fn named<$a>(&self, at: i32, shelf: &$a Shelf) -> Option<&$a Book> {
                    shelf.books.get(at as usize)
                }

                async fn found<$a>(&self, #[graphql(default = 1)] book: i32, reviews: Lookup<$a, ReviewsOf>) -> Result<Vec<&$a Review>, Failure> {
                    Ok(reviews.get(book).await?.into_iter().flatten().take(1).collect())
                }

                async fn found_plain<$a>(&self, reviews: Lookup<$a, ReviewsOf>) -> Result<Option<&$a Review>, Failure> {
                    Ok(reviews.get(2).await?.and_then(|reviews| reviews.last()))
                }

                fn both<$a, $b: $a>(&self, long: bool, shelf: &$b Shelf, names: &$a Names<'static>) -> &$a str {
                    if long { &shelf.books[1].title } else { names.0[0] }
                }
            }
        };
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Given;
    block!('x 'y);

    let mut b = Schema::builder();
    b.register::<Given>();
    let service = b.build().unwrap_or_else(|error| panic!("{error}")).serve().query(Given).build().unwrap();
    let shelf = Shelf { books: ["Notes", "Letters"].map(|title| Book { title: title.to_owned(), pages: 1 }).into() };
    let context = Context::new().with(shelf).with(ReviewsOf).with(Names(&["one"]));
    let document = r#"{ plain named(at: 1) { title } found { text } foundPlain { text } both(long: true) short: both(long: false) }"#;
    let reply = block_on(service.execute(document, None, None, Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"data":{"plain":"Notes","named":{"title":"Letters"},"found":[{"text":"1/1"}],"foundPlain":{"text":"2/3"},"both":"Letters","short":"one"}}"#
    );
}

/// The same where a parameter list is read token by token: in the receiver, in the objects of
/// a batch and in the types of arguments by name. What was not read there was once a field
/// that the schema silently lacked, so the schema is checked too.
#[test]
fn lifetimes_that_a_macro_gave_to_a_parameter() {
    macro_rules! block {
        ($a:lifetime $b:lifetime) => {
            #[resolvers]
            #[allow(clippy::needless_lifetimes)]
            impl Row {
                // The receiver.
                fn own<$a>(&$a self) -> i32 {
                    self.id
                }

                fn lent<$a>(&$a self, shelf: &$a Shelf) -> &$a str {
                    shelf.books.get(self.id as usize).map_or(&self.name, |book| &book.title)
                }

                fn two<$a, $b>(&$a self, shelf: &$b Shelf) -> &$b str {
                    &shelf.books[self.id as usize - 1].title
                }

                fn two_named<$a, $b: $a>(&$a self, own: bool, shelf: &$b Shelf) -> &$a str {
                    if own { &self.name } else { &shelf.books[0].title }
                }

                // The objects of a batch.
                async fn batch<$a>(all: Vec<&$a Self>) -> Vec<i32> {
                    all.iter().map(|row| row.id * 10 + all.len() as i32).collect()
                }

                async fn batch_named<$a>(all: Vec<&$a Row>) -> Vec<&$a str> {
                    all.into_iter().map(|row| &*row.name).collect()
                }

                async fn batch_found<$a>(all: Vec<&$a Self>, reviews: Lookup<$a, ReviewsOf>) -> Vec<Result<Option<&$a Review>, Failure>> {
                    let mut found = Vec::new();
                    for row in all {
                        found.push(reviews.get(row.id).await.map(|reviews| reviews.and_then(|reviews| reviews.first())));
                    }
                    found
                }

                async fn batch_two<$a, $b>(all: Vec<&$a Self>, shelf: &$b Shelf) -> Vec<&$b Book> {
                    all.iter().map(|row| &shelf.books[row.id as usize - 1]).collect()
                }

                // Arguments by name.
                fn text<$a>(&self, text: &$a str) -> &$a str {
                    text
                }

                fn maybe<$a>(&self, or: Option<&$a str>) -> Option<&$a str> {
                    or
                }

                fn slice<$a>(&self, of: &$a [i32]) -> Vec<i32> {
                    of.iter().map(|n| n * self.id).collect()
                }

                fn strings<$a>(&self, of: &$a [String]) -> Vec<&$a str> {
                    of.iter().map(String::as_str).collect()
                }

                async fn all<$a, $b: $a>(&$a self, text: &$b str, or: Option<&$a str>, of: &$b [String], shelf: &$a Shelf) -> Vec<&$a str> {
                    [&*self.name, text].into_iter().chain(or).chain(of.iter().map(String::as_str)).chain([&*shelf.books[0].title]).collect()
                }
            }
        };
    }
    #[derive(Object)]
    struct Row {
        id: i32,
        name: String,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Rows {
        rows: Vec<Row>,
    }
    block!('x 'y);

    check_schema::<Rows>(&format!(
        r#"
type Query {{
  rows: [Row!]!
}}

type Row {{
  id: Int!
  name: String!
  own: Int!
  lent: String!
  two: String!
  twoNamed(own: Boolean!): String!
  batch: Int!
  batchNamed: String!
  batchFound: Review
  batchTwo: Book!
  text(text: String!): String!
  maybe(or: String): String
  slice(of: [Int!]!): [Int!]!
  strings(of: [String!]!): [String!]!
  all(text: String!, or: String, of: [String!]!): [String!]!
}}

{REVIEW}

{BOOK}"#
    ));

    let mut b = Schema::builder();
    b.register::<Rows>();
    let rows = [(1, "ada"), (2, "bob")].map(|(id, name)| Row { id, name: name.to_owned() }).into();
    let service = b.build().unwrap_or_else(|error| panic!("{error}")).serve().query(Rows { rows }).build().unwrap();
    let shelf = Shelf { books: ["Notes", "Letters"].map(|title| Book { title: title.to_owned(), pages: 1 }).into() };
    let context = Context::new().with(shelf).with(ReviewsOf);
    let answers = |fields: &str, first: &str, second: &str| {
        let reply = block_on(service.execute(&format!("{{ rows {{ {fields} }} }}"), None, None, Request::new(&context)));
        assert_eq!(String::from_utf8(reply.to_json()).unwrap(), format!(r#"{{"data":{{"rows":[{{{first}}},{{{second}}}]}}}}"#));
    };

    answers(
        "own lent two twoNamed(own: true) other: twoNamed(own: false)",
        r#""own":1,"lent":"Letters","two":"Notes","twoNamed":"ada","other":"Notes""#,
        r#""own":2,"lent":"bob","two":"Letters","twoNamed":"bob","other":"Notes""#,
    );
    answers(
        "batch batchNamed batchFound { text } batchTwo { title }",
        r#""batch":12,"batchNamed":"ada","batchFound":{"text":"1/1"},"batchTwo":{"title":"Notes"}"#,
        r#""batch":22,"batchNamed":"bob","batchFound":{"text":"2/1"},"batchTwo":{"title":"Letters"}"#,
    );
    answers(
        r#"text(text: "a") maybe(or: "b") none: maybe slice(of: [3, 4]) strings(of: ["c", "d"])"#,
        r#""text":"a","maybe":"b","none":null,"slice":[3,4],"strings":["c","d"]"#,
        r#""text":"a","maybe":"b","none":null,"slice":[6,8],"strings":["c","d"]"#,
    );
    answers(
        r#"all(text: "a", or: "b", of: ["c"]) less: all(text: "a", of: [])"#,
        r#""all":["ada","a","b","c","Notes"],"less":["ada","a","Notes"]"#,
        r#""all":["bob","a","b","c","Notes"],"less":["bob","a","Notes"]"#,
    );
}
