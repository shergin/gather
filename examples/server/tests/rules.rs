//! Who may read what: the list of it that was reviewed, and what those are answered who may not.

use manifold::server::Handler;
use manifold::{ErrorKind, Reply, Request, Schema};
use manifold_example::app::{self, App};
use manifold_example::schema::{self, Problem};

/// A field that somebody adds is not in `rules.txt`, and one that lost its rule is not as it is there.
/// Whoever writes the list anew says with that that it is meant to be so, where a review sees it.
#[test]
fn the_rules_are_those_that_were_reviewed() {
    let mut b = Schema::builder();
    schema::register(&mut b);
    let rules = b.build().unwrap().rules().to_string();
    let reviewed = include_str!("rules.txt");
    let other = |lines: &str, than: &str| lines.lines().filter(|line| !than.lines().any(|known| known == *line)).collect::<Vec<_>>().join("\n");
    assert!(rules == reviewed, "`rules.txt` has\n{}\n\nand the schema\n{}\n\nAll of it:\n{rules}", other(reviewed, &rules), other(&rules, reviewed));
}

/// What `reader` is answered, and the code of each error, which are all of rules.
async fn ask(library: &Handler<App>, reader: &str, document: &str) -> (String, Vec<&'static str>) {
    let app = library.gate();
    let context = app.context(app.store.read().reader(&reader.into()).cloned());
    let Reply::Answered(response) = library.endpoint().service().execute(document, None, None, Request::new(&context)).await else { panic!("{document} can run") };
    let code = |error: &manifold::Error| {
        assert_eq!(error.kind, ErrorKind::Denied, "{document}: {error:?}");
        error.source().map(Problem::code).unwrap()
    };
    (String::from_utf8(response.data).unwrap(), response.errors.iter().map(code).collect())
}

/// `loan-2` is a loan of reader-3.
#[tokio::test]
async fn a_loan_is_for_who_has_the_book_however_it_is_reached() {
    let library = app::sample().unwrap().build();
    let by_id = r#"{ node(id: "loan-2") { __typename id ... on Loan { due } } }"#;
    let of_reader = r#"{ node(id: "reader-3") { ... on Reader { name loans { id } } } }"#;
    let every = "{ loans { id reader { name } } }";
    let loan = r#"{"node":{"__typename":"Loan","id":"loan-2","due":"2027-01-22"}}"#;
    let loans = r#"{"node":{"name":"Cleo","loans":[{"id":"loan-2"}]}}"#;
    let all = r#"{"loans":[{"id":"loan-1","reader":{"name":"Bob"}},{"id":"loan-2","reader":{"name":"Cleo"}}]}"#;
    for (reader, document, data, codes) in [
        ("reader-3", by_id, loan, vec![]),
        ("reader-3", of_reader, loans, vec![]),
        ("reader-3", every, r#"{"loans":null}"#, vec!["FORBIDDEN"]),
        ("reader-1", by_id, loan, vec![]),
        ("reader-1", of_reader, loans, vec![]),
        ("reader-1", every, all, vec![]),
        ("reader-2", by_id, r#"{"node":null}"#, vec!["FORBIDDEN"]),
        ("reader-2", of_reader, r#"{"node":{"name":"Cleo","loans":null}}"#, vec!["FORBIDDEN"]),
        ("nobody", by_id, r#"{"node":null}"#, vec!["UNAUTHENTICATED"]),
        ("nobody", of_reader, r#"{"node":{"name":"Cleo","loans":null}}"#, vec!["UNAUTHENTICATED"]),
        ("nobody", every, r#"{"loans":null}"#, vec!["UNAUTHENTICATED"]),
    ] {
        assert_eq!(ask(&library, reader, document).await, (data.to_owned(), codes), "{reader}: {document}");
    }
}

/// The loader hears of the one reader who may see it, and of none if there is none.
#[tokio::test]
async fn what_somebody_may_not_see_is_not_looked_up() {
    let library = app::sample().unwrap().build();
    let (_, codes) = ask(&library, "nobody", r#"{ node(id: "reader-3") { ... on Reader { loans { id } } } }"#).await;
    assert_eq!((codes.len(), library.gate().store.lookups()), (1, 0));

    // Both of the book's reviewers are looked up at once, and the loans of one of them.
    let (data, codes) = ask(&library, "reader-2", r#"{ node(id: "book-1") { ... on Book { reviews { reader { name loans { book { title } } } } } } }"#).await;
    let (bob, cleo) = (r#"{"name":"Bob","loans":[{"book":{"title":"The Last Man"}}]}"#, r#"{"name":"Cleo","loans":null}"#);
    assert_eq!(data, format!(r#"{{"node":{{"reviews":[{{"reader":{bob}}},{{"reader":{cleo}}}]}}}}"#));
    assert_eq!((codes, library.gate().store.lookups()), (vec!["FORBIDDEN"], 4));
}

#[tokio::test]
async fn only_librarians_lend() {
    let library = app::sample().unwrap().build();
    let lend = r#"mutation { lend(book: "book-1", reader: "reader-2", due: "2027-02-01") { id book { title } reader { name email } } }"#;
    for (reader, code) in [("reader-2", "FORBIDDEN"), ("nobody", "UNAUTHENTICATED")] {
        assert_eq!(ask(&library, reader, lend).await, (r#"{"lend":null}"#.to_owned(), vec![code]), "{reader}");
    }
    assert_eq!(library.gate().store.read().loans.len(), 2);

    let (data, codes) = ask(&library, "reader-1", lend).await;
    assert_eq!(data, r#"{"lend":{"id":"loan-3","book":{"title":"Frankenstein"},"reader":{"name":"Bob","email":"bob@library.example"}}}"#);
    assert!(codes.is_empty(), "{codes:?}");
}
