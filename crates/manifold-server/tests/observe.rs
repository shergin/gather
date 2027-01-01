//! An observer that the gate gives: what it is told of a request that is answered whole, as a stream
//! of events and over a WebSocket, and that all of it has ended when nothing runs any more.

mod serve_kit;
mod wire_kit;

use std::any::type_name;
use std::sync::{Arc, Mutex};

use manifold::{Observer, Span, Work};
use manifold_server::Panic;
use serve_kit::{Door, Kit, Pieces, Squares, listen, ms, next, post, soon, stopped, viewer};
use tokio::time::sleep;
use wire_kit::{complete, connect, data, heard, one, subscribe};

// ---- An observer ------------------------------------------------------------------------

/// Notes the pieces of work that it is told of, each as `Effect Query.wait 1`, and which of them have
/// ended.
#[derive(Default)]
struct Seen(Mutex<Vec<(String, bool)>>);

impl Observer for Seen {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let mut works = self.0.lock().unwrap();
        works.push((format!("{:?} {} {}", work.kind, work.name, work.size), false));
        Some(Arc::new(Piece { seen: self, number: works.len() - 1 }))
    }
}

struct Piece<'s> {
    seen: &'s Seen,
    number: usize,
}

impl Span for Piece<'_> {}

impl Drop for Piece<'_> {
    fn drop(&mut self) {
        self.seen.0.lock().unwrap()[self.number].1 = true;
    }
}

impl Seen {
    /// What has not ended.
    fn open(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().filter(|(_, ended)| !ended).map(|(work, _)| work.clone()).collect()
    }

    /// What started since this was last asked, all of which has ended.
    #[track_caller]
    fn take(&self) -> Vec<String> {
        assert_eq!(self.open(), [""; 0], "some work has not ended");
        std::mem::take(&mut *self.0.lock().unwrap()).into_iter().map(|(work, _)| work).collect()
    }

    /// The same, once everything has ended.
    async fn ended(&self) -> Vec<String> {
        self.until(|open| open.is_empty()).await;
        self.take()
    }

    /// Waits until what has not ended is what a test waits for.
    async fn until(&self, is: impl Fn(&[String]) -> bool) {
        let waiting = async {
            while !is(&self.open()) {
                sleep(ms(1)).await;
            }
        };
        soon(waiting).await;
    }
}

/// A handler whose gate gives every request and every connection one observer, and that observer.
fn watched() -> (Kit, Arc<Seen>) {
    let seen = Arc::<Seen>::default();
    let admission = |seen: &Arc<Seen>| viewer("Ada").observer(seen.clone());
    let (whole, socket) = (seen.clone(), seen.clone());
    let door = Door::new().admitting(move |_| std::future::ready(Ok(admission(&whole)))).greeting(move |_, _| std::future::ready(Ok(admission(&socket))));
    (Kit::with(door, |handler| handler), seen)
}

// ---- Who is told of what ----------------------------------------------------------------

#[tokio::test]
async fn a_request_that_is_answered_whole_is_one_operation() {
    let (kit, seen) = watched();
    assert_eq!(kit.ask(post("query Both { hello slow(millis: 1) }")).await.status, 200);
    assert_eq!(seen.take(), ["Operation query Both 1", "Effect Query.slow 1"]);
    assert_eq!(kit.ask(post("mutation { add(by: 1) }")).await.status, 200);
    assert_eq!(seen.take(), ["Operation mutation 1", "Effect Mutation.add 1"]);
    // Nothing runs for one that is refused.
    assert_ne!(kit.ask(post("{ nothing }")).await.status, 200);
    assert_eq!(seen.take(), [""; 0]);
}

/// Each caller has the observer that the gate gives it, and nobody has to have one.
#[tokio::test]
async fn an_observer_is_the_callers() {
    let observers = ["Ada", "Bob"].map(|name| (name, Arc::<Seen>::default()));
    let known = observers.clone();
    let door = Door::new().admitting(move |head| {
        let name = head.headers["authorization"].to_str().unwrap().to_owned();
        let observer = known.iter().find(|(known, _)| *known == name).map(|(_, seen)| seen.clone());
        std::future::ready(Ok(match observer {
            Some(observer) => viewer(&name).observer(observer),
            None => viewer(&name),
        }))
    });
    let kit = Kit::with(door, |handler| handler);
    for name in ["Ada", "Cy", "Bob"] {
        let answer = kit.ask(serve_kit::by(name, post(&format!("query Of{name} {{ viewer }}")))).await;
        answer.is(200, &format!(r#"{{"data":{{"viewer":"{name}"}}}}"#));
    }
    assert_eq!(observers.map(|(_, seen)| seen.take()), [["Operation query OfAda 1"], ["Operation query OfBob 1"]]);
}

/// The loads of two fields whose numbers come one after the other go out together all the same, and
/// are one batch.
#[tokio::test]
async fn a_call_of_a_loader_is_told_of() {
    let seen = Arc::<Seen>::default();
    let squares = Squares::default();
    let door = Door::new().admitting({
        let (seen, squares) = (seen.clone(), squares.clone());
        move |_| {
            let mut admission = viewer("Ada").observer(seen.clone());
            admission.context = admission.context.with(squares.clone());
            std::future::ready(Ok(admission))
        }
    });
    let kit = Kit::with(door, |handler| handler);
    kit.hub.end("a");
    let answer = kit.ask(post(r#"{ two: squared(of: 2, after: "a") three: squared(of: 3, after: "a") }"#)).await;
    answer.is(200, r#"{"data":{"two":4,"three":9}}"#);
    assert_eq!(*squares.0.lock().unwrap(), [[2, 3]]);
    assert_eq!(seen.take(), ["Operation query 1", "Effect Query.squared 1", "Effect Query.squared 1", &format!("Batch {} 2", type_name::<Squares>())]);
}

#[tokio::test]
async fn each_event_of_a_stream_is_an_operation() {
    let (kit, seen) = watched();
    let mut pieces = kit.stream(r#"subscription Lucky { listen(to: "a") { lucky } }"#).await;
    for number in [1, 2] {
        kit.hub.send("a", number);
        assert_eq!(pieces.next().await, next(&format!(r#"{{"data":{{"listen":{{"lucky":{number}}}}}}}"#)));
    }
    kit.hub.end("a");
    pieces.rest().await;
    // What opens a subscription is one too, and has no effect here: the resolver does not wait.
    let (operation, effect) = ("Operation subscription Lucky 1", "Effect Tick.lucky 1");
    assert_eq!(seen.take(), [operation, operation, effect, operation, effect]);

    // What has one answer is one operation, as a stream too.
    kit.stream("query Q { hello slow(millis: 1) }").await.rest().await;
    assert_eq!(seen.take(), ["Operation query Q 1", "Effect Query.slow 1"]);
}

/// The opening is an effect here, which waits.
#[tokio::test]
async fn an_opening_that_waits_is_an_operation_that_goes_on() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"subscription Later { later(to: "a") }"#)).await;
    let opening = ["Operation subscription Later 1", "Effect Subscription.later 1"];
    seen.until(|open| open == opening).await;
    kit.hub.send("a", 1);
    kit.hub.send("a", 2);
    assert_eq!(client.hear().await, data("1", r#"{"later":2}"#));
    assert_eq!(seen.ended().await, [opening[0], opening[1], opening[0]]);
}

/// The observer is the connection's: of every operation on it, and of every event.
#[tokio::test]
async fn each_operation_and_event_of_a_socket_is_told_of() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("q", "query Q { hello slow(millis: 1) }")).await;
    assert_eq!(client.hear_all(2).await, [data("q", r#"{"hello":"hello, world","slow":1}"#), complete("q")]);
    assert_eq!(seen.ended().await, ["Operation query Q 1", "Effect Query.slow 1"]);

    client.say(&subscribe("x", "{ nothing }")).await;
    assert!(client.hear().await.contains(r#""type":"error""#));
    assert_eq!(seen.take(), [""; 0]);

    client.say(&subscribe("s", r#"subscription S { listen(to: "a") { number held(by: "b") } }"#)).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    seen.ended().await;
    for number in [1, 2] {
        kit.hub.send("a", number);
        let event = ["Operation subscription S 1", "Effect Tick.held 1"];
        seen.until(|open| open == event).await;
        // The other operation is told of beside it.
        client.say(&subscribe("q", "query Beside { slow(millis: 1) }")).await;
        assert_eq!(client.hear_all(2).await, [data("q", r#"{"slow":1}"#), complete("q")]);
        assert_eq!(seen.open(), event);
        kit.hub.send("b", number);
        assert_eq!(client.hear().await, data("s", &format!(r#"{{"listen":{{"number":{number},"held":{number}}}}}"#)));
        assert_eq!(seen.ended().await, [event[0], event[1], "Operation query Beside 1", "Effect Query.slow 1"]);
    }
}

// ---- The end of work --------------------------------------------------------------------

/// A request that took too long answers with what it has, and nothing of it goes on.
#[tokio::test]
async fn work_has_ended_when_a_request_is_out_of_time() {
    let seen = Arc::<Seen>::default();
    let observer = seen.clone();
    let door = Door::new().admitting(move |_| std::future::ready(Ok(viewer("Ada").time(ms(50)).observer(observer.clone()))));
    let kit = Kit::with(door, |handler| handler);
    let answer = kit.ask(post(r#"{ wait(on: "a") }"#)).await;
    answer.is(294, &format!(r#"{{"errors":[{}],"data":{{"wait":null}}}}"#, stopped(3, "wait")));
    assert_eq!(seen.take(), ["Operation query 1", "Effect Query.wait 1"]);
}

/// The client closes the connection while the request waits, and the server drops the request.
#[tokio::test]
async fn work_ends_when_the_client_of_a_request_has_gone() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let going_on = ["Operation query 1", "Effect Query.wait 1"];
    let mut client = one(served.address).await;
    let request = tokio::spawn(async move { client.fail(post(r#"{ wait(on: "a") }"#)).await });
    seen.until(|open| open == going_on).await;
    request.abort();
    assert_eq!(seen.ended().await, going_on);
    assert_eq!(kit.hub.dropped("a"), 1);
}

#[tokio::test]
async fn work_ends_when_the_client_of_a_stream_has_gone() {
    let (kit, seen) = watched();
    let pieces = kit.stream(r#"subscription { listen(to: "a") { held(by: "b") } }"#).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    seen.ended().await;
    kit.hub.send("a", 1);
    // The body runs the request only when it is asked for the next piece.
    let mut pieces = Box::pin(async move {
        let mut pieces = pieces;
        pieces.next().await
    });
    let going_on = ["Operation subscription 1", "Effect Tick.held 1"];
    tokio::select! {
        piece = &mut pieces => panic!("{piece} came"),
        () = seen.until(|open| open == going_on) => {}
    }
    drop(pieces);
    assert_eq!(seen.take(), going_on);
}

#[tokio::test]
async fn work_ends_when_the_client_of_a_socket_has_gone() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"subscription S { listen(to: "a") { held(by: "b") } }"#)).await;
    client.say(&subscribe("2", r#"query Q { wait(on: "c") }"#)).await;
    kit.hub.send("a", 1);
    let going_on = ["Operation subscription S 1", "Effect Tick.held 1", "Operation query Q 1", "Effect Query.wait 1"];
    seen.until(|open| open.len() == 4 && going_on.iter().all(|work| open.iter().any(|open| open == work))).await;
    drop(client);
    seen.ended().await;
}

/// One operation is ended by the client, and the other goes on.
#[tokio::test]
async fn work_ends_with_the_operation_that_a_client_completes() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"query One { wait(on: "a") }"#)).await;
    client.say(&subscribe("2", r#"query Two { wait(on: "b") }"#)).await;
    seen.until(|open| open.len() == 4).await;
    client.say(&complete("1")).await;
    seen.until(|open| open == ["Operation query Two 1", "Effect Query.wait 1"]).await;
    kit.hub.send("b", 2);
    assert_eq!(client.hear_all(2).await, [data("2", r#"{"wait":2}"#), complete("2")]);
    seen.ended().await;
}

#[tokio::test]
async fn work_has_ended_when_a_resolver_panicked() {
    let (kit, seen) = watched();
    // Another field waits when it happens.
    let answer = kit.ask(post(r#"query Q { wait(on: "a") panics }"#)).await;
    assert_eq!(answer.status, 500);
    assert_eq!(seen.take(), ["Operation query Q 1", "Effect Query.wait 1", "Effect Query.panics 1"]);
    assert_eq!(kit.ask(post("{ hello }")).await.status, 200);
    assert_eq!(seen.take(), ["Operation query 1"]);

    let mut pieces: Pieces = kit.stream(r#"subscription { listen(to: "b") { lucky } }"#).await;
    kit.hub.send("b", 13);
    assert_eq!(pieces.take().await, Err(Panic));
    assert_eq!(seen.take().last().unwrap(), "Effect Tick.lucky 1");

    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("c"))).await;
    client.say(&subscribe("2", r#"{ wait(on: "d") }"#)).await;
    kit.hub.send("c", 1);
    assert_eq!(client.hear().await, heard("1", 1));
    client.say(&subscribe("3", "{ panics }")).await;
    let error = client.hear().await;
    assert!(error.starts_with(r#"{"id":"3","type":"error""#), "{error}");
    // The other operations of the connection go on, and end with it.
    assert_eq!(seen.open(), ["Operation query 1", "Effect Query.wait 1"]);
    drop(client);
    assert_eq!(seen.ended().await.last().unwrap(), "Effect Query.panics 1");
}

/// The server winds down while an event is being answered, which has its whole answer.
#[tokio::test]
async fn work_has_ended_when_the_server_has_wound_down() {
    let (kit, seen) = watched();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"subscription { listen(to: "a") { number held(by: "b") } }"#)).await;
    kit.hub.send("a", 1);
    seen.until(|open| open.len() == 2 && open[1] == "Effect Tick.held 1").await;
    kit.handler.shutdown();
    kit.hub.send("b", 2);
    assert_eq!(client.hear_all(2).await, [&data("1", r#"{"listen":{"number":1,"held":2}}"#), "1001: Going away"]);
    seen.take();
}
