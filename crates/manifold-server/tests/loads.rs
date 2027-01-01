//! Loads that are ready together go out together, however tokio runs the request.

mod serve_kit;
mod wire_kit;

use manifold::Context;
use manifold_server::Admission;
use serve_kit::{Door, Hub, Kit, Pieces, Squares, events, post};
use tokio::task::JoinHandle;
use wire_kit::{connect, soon, subscribe};

const TWO: &str = r#"{ a: square(on: "a") b: square(on: "b") }"#;

/// A handler whose requests load with what is returned here.
fn loading() -> (Kit, Squares) {
    let squares = Squares::default();
    let admission = Admission::new(Context::new().with(squares.clone()));
    let greeted = admission.clone();
    let door = Door::new().admitting(move |_| std::future::ready(Ok(admission.clone()))).greeting(move |_, _| std::future::ready(Ok(greeted.clone())));
    (Kit::with(door, |handler| handler), squares)
}

/// Sends to both channels, to the second from a task that runs after the request has been woken
/// by the first.
async fn feed(hub: &Hub) {
    for name in ["a", "b"] {
        hub.until(name, |channel| channel.opened == 1).await;
    }
    hub.send("a", 2);
    let hub = hub.clone();
    soon(tokio::spawn(async move { hub.send("b", 3) })).await.unwrap();
}

/// Asks for three hundred squares, of which tokio would let a task have 128 at once.
fn many() -> String {
    format!("{{ {}}}", (0..300).map(|number| format!("n{number}: squared(of: {number}, after: \"a\") ")).collect::<String>())
}

/// The sizes of the calls.
fn calls(squares: &Squares) -> Vec<usize> {
    squares.0.lock().unwrap().iter().map(Vec::len).collect()
}

fn streaming(kit: &Kit, document: &str) -> JoinHandle<Vec<String>> {
    let answering = kit.handler.handle(events(document));
    tokio::spawn(async move { Pieces::of(soon(answering).await).rest().await })
}

#[tokio::test]
async fn what_two_wakes_make_ready_is_loaded_in_one_call() {
    let (kit, squares) = loading();
    let answering = tokio::spawn(kit.handler.handle(post(TWO)));
    feed(&kit.hub).await;
    assert_eq!(soon(answering).await.unwrap().status(), 200);
    assert_eq!(calls(&squares), [2]);

    let (kit, squares) = loading();
    let answering = streaming(&kit, TWO);
    feed(&kit.hub).await;
    assert_eq!(soon(answering).await.unwrap().len(), 2);
    assert_eq!(calls(&squares), [2]);

    let (kit, squares) = loading();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", TWO)).await;
    feed(&kit.hub).await;
    client.hear().await;
    assert_eq!(calls(&squares), [2]);
}

#[tokio::test]
async fn a_request_does_not_stop_for_the_budget_that_tokio_gives_a_task() {
    // What is waited for is there from the start, or comes when the request waits for it.
    for waits in [false, true] {
        let ready = |kit: &Kit| {
            if !waits {
                kit.hub.end("a");
            }
        };
        let end = async |kit: &Kit| {
            kit.hub.until("a", |channel| channel.opened == 300).await;
            kit.hub.end("a");
        };

        let (kit, squares) = loading();
        ready(&kit);
        let answering = tokio::spawn(kit.handler.handle(post(&many())));
        end(&kit).await;
        assert_eq!(soon(answering).await.unwrap().status(), 200);
        assert_eq!(calls(&squares), [300]);

        let (kit, squares) = loading();
        ready(&kit);
        let answering = streaming(&kit, &many());
        end(&kit).await;
        assert_eq!(soon(answering).await.unwrap().len(), 2);
        assert_eq!(calls(&squares), [300]);

        let (kit, squares) = loading();
        ready(&kit);
        let served = kit.serve().await;
        let mut client = connect(served.address).await;
        client.say(&subscribe("1", &many())).await;
        end(&kit).await;
        client.hear().await;
        assert_eq!(calls(&squares), [300]);
    }
}
