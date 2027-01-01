//! How many errors an answer lists: 64 of them, and one more that counts the rest, unless a handler
//! or its gate has a budget of its own.

mod serve_kit;
mod wire_kit;

use manifold::Budget;
use manifold_server::{Admission, BUDGET, Handler};
use serve_kit::{Door, Kit, Pieces, Whole, endpoint, events, post, soon};
use wire_kit::{connect, one, serve, subscribe};

/// A document that asks for a list of which every item fails.
fn failing(count: usize) -> String {
    format!("{{ items(count: {count}) {{ fail }} }}")
}

/// What every way to ask gives for a document: as one response, in a stream, and over a WebSocket.
/// The handler winds down with the server that it is given here.
async fn answers<G: manifold_server::Gate>(handler: &Handler<G>, count: usize) -> [String; 4] {
    let (document, served) = (failing(count), serve(handler).await);
    let whole = Whole::of(soon(handler.handle(post(&document))).await).await;
    assert_eq!(whole.status, if count == 0 { 200 } else { 294 });
    let wired = one(served.address).await.ask(post(&document)).await.body;
    let mut stream = Pieces::of(soon(handler.handle(events(&document))).await);
    let event = stream.next().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &document)).await;
    let message = client.hear().await;
    let event = event.strip_prefix("event: next\ndata: ").and_then(|event| event.strip_suffix("\n\n")).expect("the answer is an event");
    let message = message.strip_prefix(r#"{"id":"1","type":"next","payload":"#).and_then(|message| message.strip_suffix('}')).expect("the answer is a `next`");
    [whole.body, wired, event.to_owned(), message.to_owned()]
}

/// How many errors an answer lists, each of them by its number, and what it says of the rest.
#[track_caller]
fn listed(answer: &str) -> (usize, Option<&str>) {
    let listed = answer.matches("\"message\":\"failure ").count();
    for number in 1..=listed {
        assert!(answer.contains(&format!(r#""message":"failure {number}","#)), "the first are listed: {answer}");
    }
    let rest = answer.split(r#"{"message":""#).skip(1).filter_map(|error| error.split('"').next()).find(|message| !message.starts_with("failure "));
    (listed, rest)
}

/// Checks each way to ask, and that the data is there whole.
async fn lists<G: manifold_server::Gate>(handler: &Handler<G>, count: usize, errors: usize) {
    for (way, answer) in ["a response", "over a socket", "an event", "a message"].iter().zip(answers(handler, count).await) {
        let rest = match count - errors {
            0 => None,
            1 => Some("1 more error is not listed".to_owned()),
            more => Some(format!("{more} more errors are not listed")),
        };
        assert_eq!(listed(&answer), (errors, rest.as_deref()), "{way}, {count} of them");
        assert_eq!(answer.matches(r#"{"fail":null}"#).count(), count, "{way}, {count} of them");
    }
}

#[test]
fn the_budget_of_a_handler_bounds_the_errors_and_nothing_else() {
    assert_eq!((BUDGET.errors, BUDGET.points, BUDGET.objects, BUDGET.bytes), (64, u64::MAX, usize::MAX, usize::MAX));
}

#[tokio::test]
async fn an_answer_lists_64_errors() {
    for (count, errors) in [(0, 0), (1, 1), (63, 63), (64, 64), (65, 64), (66, 64), (1_000, 64)] {
        lists(&Kit::new().handler, count, errors).await;
    }
}

/// The budget is for one answer, and each event has one.
#[tokio::test]
async fn the_answer_to_each_event_lists_as_many() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let document = |to: &str| format!(r#"subscription {{ listen(to: "{to}") {{ items(count: 65) {{ fail }} }} }}"#);
    let mut pieces = kit.stream(&document("a")).await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &document("b"))).await;
    for number in 1..=3 {
        ["a", "b"].iter().for_each(|name| kit.hub.send(name, number));
        assert_eq!(listed(&pieces.next().await), (64, Some("1 more error is not listed")));
        assert_eq!(listed(&client.hear().await), (64, Some("1 more error is not listed")));
    }
}

/// A budget that is given takes the place of that one whole. One that is to have its errors says so.
#[tokio::test]
async fn a_handler_with_a_budget_of_its_own() {
    for (budget, errors) in [
        (Budget { points: 1_000, ..BUDGET }, 64),
        (Budget { points: 1_000, ..Budget::UNLIMITED }, 1_000),
        (Budget::UNLIMITED, 1_000),
        (Budget { errors: 3, ..BUDGET }, 3),
        (Budget { errors: 100, ..BUDGET }, 100),
        (Budget { errors: 0, ..BUDGET }, 0),
    ] {
        lists(&Kit::built(|handler| handler.budget(budget)).handler, 1_000, errors).await;
    }
}

/// That of a gate takes the place of the handler's, whatever that is, for a request and for a
/// WebSocket.
#[tokio::test]
async fn a_gate_with_a_budget_of_its_own() {
    for (of_gate, errors) in
        [(None, 5), (Some(Budget { points: 1_000, ..BUDGET }), 64), (Some(Budget { points: 1_000, ..Budget::UNLIMITED }), 1_000), (Some(Budget { errors: 3, ..BUDGET }), 3)]
    {
        let admission = move || Admission { budget: of_gate, ..Admission::default() };
        let door = Door::new().admitting(move |_| async move { Ok(admission()) }).greeting(move |_, _| async move { Ok(admission()) });
        lists(&Kit::with(door, |handler| handler.budget(Budget { errors: 5, ..BUDGET })).handler, 1_000, errors).await;
    }
    // And of the one that a handler has unless it is told otherwise.
    let door = Door::new().admitting(|_| async { Ok(Admission::default().budget(Budget::UNLIMITED)) }).greeting(|_, _| async { Ok(Admission::default().budget(Budget::UNLIMITED)) });
    lists(&Kit::with(door, |handler| handler).handler, 100, 100).await;
}

#[tokio::test]
async fn a_handler_that_was_told_nothing_lists_as_many() {
    lists(&Handler::builder(endpoint().0).build(), 65, 64).await;
}
