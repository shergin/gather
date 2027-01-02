//! The example without a connection: its schema, how often it asks the store, and what the
//! server is told of a request besides the response.

use manifold::data::{Change, Impact, Schema};
use manifold::http::HttpRequest;
use manifold::server::Handler;
use manifold::{Budget, Context, Cut, Reply, Request, Response};
use manifold_example::app::{self, App};
use manifold_example::schema::{self, Mutation, Problem, Query, Subscription};

fn sample() -> Handler<App> {
    app::sample().unwrap().build()
}

async fn run(library: &Handler<App>, document: &str) -> String {
    let context = library.gate().context(None);
    let reply = library.endpoint().service().execute(document, None, None, Request::new(&context)).await;
    String::from_utf8(reply.to_json()).unwrap()
}

#[tokio::test]
async fn a_list_asks_a_loader_once() {
    let library = sample();
    let answer = run(&library, "{ books { author { name } } }").await;
    let names = ["Mary Shelley", "Jules Verne", "Ada Lovelace", "Mary Shelley"].map(|name| format!(r#"{{"author":{{"name":"{name}"}}}}"#));
    assert_eq!(answer, format!(r#"{{"data":{{"books":[{}]}}}}"#, names.join(",")));
    assert_eq!(library.gate().store.lookups(), 1);
}

#[tokio::test]
async fn two_fields_share_the_call_of_a_loader() {
    let library = sample();
    let answer = run(&library, "{ books(first: 2) { averageRating reviews { rating } } }").await;
    let books = r#"{"averageRating":4.5,"reviews":[{"rating":5},{"rating":4}]},{"averageRating":3,"reviews":[{"rating":3}]}"#;
    assert_eq!(answer, format!(r#"{{"data":{{"books":[{books}]}}}}"#));
    assert_eq!(library.gate().store.lookups(), 1);
}

/// The books of every author in one call, and a second one for what is asked of the books.
#[tokio::test]
async fn a_load_may_find_a_list() {
    let library = sample();
    let answer = run(&library, r#"{ search(text: "l") { ... on Author { name books { title author { name } } } } }"#).await;
    let mary = ["Frankenstein", "The Last Man"].map(|title| format!(r#"{{"title":"{title}","author":{{"name":"Mary Shelley"}}}}"#)).join(",");
    let jules = r#"{"title":"From the Earth to the Moon","author":{"name":"Jules Verne"}}"#;
    let ada = r#"{"title":"Notes on the Analytical Engine","author":{"name":"Ada Lovelace"}}"#;
    let authors = [("Mary Shelley", mary.as_str()), ("Jules Verne", jules), ("Ada Lovelace", ada)];
    let authors = authors.map(|(name, books)| format!(r#"{{"name":"{name}","books":[{books}]}}"#)).join(",");
    // The two books that the search finds are not authors, and come first.
    assert_eq!(answer, format!(r#"{{"data":{{"search":[{{}},{{}},{authors}]}}}}"#));
    assert_eq!(library.gate().store.lookups(), 2);
}

/// What the server gets for a body: the status, and the reply if there is one.
async fn answer(library: &Handler<App>, budget: Budget, body: &str) -> (u16, Option<Reply>) {
    let request = HttpRequest { method: "POST", query: "", content_type: Some("application/json"), accept: None, body: body.as_bytes() };
    let context = library.gate().context(None);
    let (response, reply) = library.endpoint().answer(request, Request::new(&context).budget(budget)).await;
    (response.status, reply)
}

async fn answered(library: &Handler<App>, budget: Budget, body: &str) -> Response {
    match answer(library, budget, body).await {
        (_, Some(Reply::Answered(response))) => response,
        (status, reply) => panic!("it ran, and is answered with {status} and {reply:?}"),
    }
}

/// Ten points for each book that someone goes to the shelf for, and one for each that the
/// reviews are asked of, with one more for the key that the loader is given.
#[tokio::test]
async fn the_server_is_told_what_a_request_was_charged() {
    let library = sample();
    for (body, spent) in
        [(r#"{"query":"{ books { title } }"}"#, 0), (r#"{"query":"{ books(first: 3) { copiesOnShelf } }"}"#, 30), (r#"{"query":"{ books(first: 3) { reviews { rating } } }"}"#, 6)]
    {
        let response = answered(&library, Budget::UNLIMITED, body).await;
        assert_eq!((response.spent, response.cut, response.errors.len()), (spent, None, 0), "{body}");
    }
}

#[tokio::test]
async fn the_server_is_told_that_a_request_was_cut_short() {
    let budget = Budget { points: 20, ..Budget::UNLIMITED };
    let response = answered(&sample(), budget, r#"{"query":"{ books(first: 3) { copiesOnShelf } }"}"#).await;
    assert_eq!((response.spent, response.cut, response.errors.len()), (0, Some(Cut::Points), 3));
}

/// Someone is on their way to the shelf for the first three books when there are not the points for
/// another three. What they find is in the answer.
#[tokio::test]
async fn what_was_paid_for_is_waited_for() {
    let budget = Budget { points: 50, ..Budget::UNLIMITED };
    let response = answered(&sample(), budget, r#"{"query":"{ a: books(first: 3) { copiesOnShelf } b: books(first: 3) { copiesOnShelf title } }"}"#).await;
    let titles = ["Frankenstein", "From the Earth to the Moon", "Notes on the Analytical Engine"].map(|title| format!(r#"{{"copiesOnShelf":null,"title":"{title}"}}"#)).join(",");
    assert_eq!(String::from_utf8(response.data).unwrap(), format!(r#"{{"a":[{{"copiesOnShelf":2}},{{"copiesOnShelf":1}},{{"copiesOnShelf":null}}],"b":[{titles}]}}"#));
    assert_eq!((response.spent, response.cut, response.errors.len()), (30, Some(Cut::Points), 3));
}

#[tokio::test]
async fn the_server_is_told_why_a_field_failed() {
    let library = sample();
    let response = answered(&library, Budget::UNLIMITED, r#"{"query":"{ node(id: \"reader-2\") { ... on Reader { email } } }"}"#).await;
    assert!(matches!(response.errors[0].source::<Problem>(), Some(Problem::Unauthenticated)), "{:?}", response.errors);
}

#[tokio::test]
async fn the_server_is_told_of_a_request_that_did_not_run() {
    let library = sample();
    assert!(matches!(answer(&library, Budget::UNLIMITED, r#"{"query":"{ price }"}"#).await, (422, Some(Reply::Refused(_)))));
    assert!(matches!(answer(&library, Budget::UNLIMITED, "{}").await, (422, None)));
}

/// `app::library` fails if a request would lack something. This one does not, and it is the viewer,
/// whom each request brings, that makes the context whole.
#[test]
fn a_request_lacks_nothing() {
    let library = sample();
    let service = library.endpoint().service();
    assert_eq!(service.lacking(&library.gate().context(None)), [""; 0]);
    let lacking = service.lacking(&Context::new());
    assert_eq!(lacking.len(), 9, "{lacking:#?}");
    assert!(lacking.contains(&"the context has no context value of type `manifold_example::rules::Viewer`".to_owned()), "{lacking:#?}");
    assert!(lacking.contains(&"the context has no loader `manifold_example::loaders::BookById`".to_owned()), "{lacking:#?}");
}

/// What is different between the contract, the schema that clients are written for, and the schema
/// that the types make.
fn changes() -> Vec<Change> {
    let contract: Schema = include_str!("schema.graphql").parse().unwrap();
    contract.changes_to(sample().endpoint().service().schema())
}

/// A server that takes the place of another needs this test, with the schema of the other as the
/// contract: no operation that is valid for it is refused, or answered with a value of another type.
#[test]
fn no_client_of_the_contract_is_broken() {
    let breaking: Vec<String> = changes().iter().filter(|change| change.impact() == Impact::Breaking).map(Change::to_string).collect();
    assert!(breaking.is_empty(), "the types break clients of `schema.graphql`:\n{}", breaking.join("\n"));
}

/// The contract says everything that the types do, so that what is new is held to from the day that
/// it is there.
#[test]
fn the_contract_is_what_the_types_say() {
    let changes: Vec<String> = changes().iter().map(Change::to_string).collect();
    assert!(changes.is_empty(), "`schema.graphql` is not what the types say, and is to be written anew:\n{}", changes.join("\n"));
}

/// The same types behind the contract itself, which is then what is served. They fit it as they are,
/// and every request is answered with the same bytes as by the schema that the types make.
#[tokio::test]
async fn the_types_stand_behind_the_contract() {
    let text = include_str!("schema.graphql");
    let mut b = manifold::Schema::builder();
    b.files([("schema.graphql", text)]);
    schema::register(&mut b);
    let schema = b.build().unwrap_or_else(|misfits| panic!("{misfits}"));
    assert_eq!(schema.definition().to_string(), text.trim_end());
    let held = schema.serve().query(Query).mutation(Mutation).subscription(Subscription).build().unwrap();

    // Each has a library of its own, which a mutation changes.
    let (one, other) = (sample(), sample());
    let (made, contexts) = (one.endpoint().service(), [one.gate(), other.gate()].map(|app| app.context(app.store.read().reader(&"reader-2".into()).cloned())));
    assert_eq!(held.lacking(&contexts[1]), [""; 0]);
    for document in [
        "{ books { author { name } } }",
        "{ books(first: 2) { averageRating reviews { rating } copiesOnShelf } }",
        r#"{ search(text: "l") { __typename ... on Author { name books { title author { name } } } ... on Book { genre published } } }"#,
        r#"{ books(order: OLDEST_FIRST, filter: { title: "the", published: { to: "1850-01-01" } }) { id title } }"#,
        r#"{ node(id: "reader-2") { id __typename ... on Reader { email } } other: node(id: "reader-1") { ... on Reader { name email } } none: node(id: "x") { id } me { name } }"#,
        r#"mutation { addReview(review: { book: "book-3", rating: 5 }) { id rating text finished book { title averageRating } reader { name } } }"#,
        r#"mutation { addReview(review: { book: "book-9", rating: 5 }) { id } }"#,
        r#"mutation { lend(book: "book-1", reader: "reader-2", due: "2027-02-01") { id } }"#,
        r#"{ loans { id } me { loans { id due } } node(id: "loan-2") { id } other: node(id: "reader-3") { ... on Reader { loans { id } } } }"#,
        "{ books { reviews { id rating } } }",
        r#"{ books(filter: { published: { from: "1850" } }) { id } }"#,
        "{ price }",
        r#"{ __schema { types { name description fields { name args { name defaultValue } } } } }"#,
    ] {
        let replies = [(made, &contexts[0]), (&held, &contexts[1])].map(async |(service, context)| service.execute(document, None, None, Request::new(context)).await.to_json());
        let [made, held] = replies;
        assert_eq!(String::from_utf8(held.await).unwrap(), String::from_utf8(made.await).unwrap(), "{document}");
    }
    assert_eq!(one.gate().store.lookups(), other.gate().store.lookups());

    let mut events = held.subscribe(r#"subscription { reviewAdded(book: "book-2") { rating book { title } } }"#, None, None, Request::new(&contexts[1])).await.unwrap();
    let add = r#"mutation { addReview(review: { book: "book-2", rating: 1 }) { id } }"#;
    let _ = held.execute(add, None, None, Request::new(&contexts[1])).await;
    assert_eq!(String::from_utf8(events.next().await.unwrap().to_json()).unwrap(), r#"{"data":{"reviewAdded":{"rating":1,"book":{"title":"The Last Man"}}}}"#);
}

/// What `reader` is answered who gives `changes` of a review that reader-2 wrote.
async fn change(library: &Handler<App>, reader: &str, changes: &str) -> Response {
    let app = library.gate();
    let context = app.context(app.store.read().reader(&reader.into()).cloned());
    let document = format!("mutation {{ changeReview(id: \"review-1\", changes: {changes}) {{ rating text finished }} }}");
    match library.endpoint().service().execute(&document, None, None, Request::new(&context)).await {
        Reply::Answered(response) => response,
        refused => panic!("it is a request that can run: {refused:?}"),
    }
}

/// Each change is made of what the one before it left.
#[tokio::test]
async fn what_is_left_out_stays_and_null_takes_it_away() {
    let library = sample();
    for (changes, review) in [
        ("{}", r#"{"rating":5,"text":"It is alive.","finished":null}"#),
        (r#"{ finished: "2026-12-30" }"#, r#"{"rating":5,"text":"It is alive.","finished":"2026-12-30"}"#),
        (r#"{ rating: 4, text: "" }"#, r#"{"rating":4,"text":"","finished":"2026-12-30"}"#),
        ("{ finished: null }", r#"{"rating":4,"text":"","finished":null}"#),
    ] {
        let response = change(&library, "reader-2", changes).await;
        assert!(response.errors.is_empty(), "{changes}: {:?}", response.errors);
        assert_eq!(String::from_utf8(response.data).unwrap(), format!(r#"{{"changeReview":{review}}}"#), "{changes}");
    }
}

/// It is not taken for left out, and what is right beside it is not done either.
#[tokio::test]
async fn null_for_what_cannot_be_null_is_refused() {
    let library = sample();
    for (changes, field) in [(r#"{ text: "Changed.", rating: null }"#, "rating"), ("{ rating: 1, text: null }", "text")] {
        let response = change(&library, "reader-2", changes).await;
        assert!(matches!(response.errors[0].source(), Some(Problem::Null(name)) if *name == field), "{changes}: {:?}", response.errors);
    }
    let review = run(&library, r#"{ node(id: "review-1") { ... on Review { rating text } } }"#).await;
    assert_eq!(review, r#"{"data":{"node":{"rating":5,"text":"It is alive."}}}"#);
}

/// A librarian, `reader-1`, may not do it either.
#[tokio::test]
async fn only_who_wrote_a_review_changes_it() {
    let library = sample();
    for (reader, code) in [("reader-1", "FORBIDDEN"), ("reader-3", "FORBIDDEN"), ("nobody", "UNAUTHENTICATED")] {
        let response = change(&library, reader, "{ rating: 1 }").await;
        assert_eq!(response.errors[0].source().map(Problem::code), Some(code), "{reader}: {:?}", response.errors);
    }
    assert_eq!(run(&library, r#"{ node(id: "review-1") { ... on Review { rating } } }"#).await, r#"{"data":{"node":{"rating":5}}}"#);
}
