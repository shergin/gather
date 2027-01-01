//! A WebSocket under load, and one whose client is not there: what is sent and what is read take
//! turns, and nobody is waited for who does not answer.

mod serve_kit;
mod wire_kit;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serve_kit::{Kit, listen, ms, soon};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use wire_kit::{Client, GONE, PING, PONG, complete, connect, data, heard, subscribe};

/// What a flood leaves of its client: the side that hears.
struct Flooding {
    hearing: SplitStream<WebSocketStream<TcpStream>>,
    over: Arc<AtomicBool>,
    saying: JoinHandle<()>,
}

/// Sends pings without a pause, until it is told that it is over.
fn flood(client: Client) -> Flooding {
    let (mut saying, hearing) = client.0.split();
    let over = Arc::new(AtomicBool::new(false));
    let saying = tokio::spawn({
        let over = over.clone();
        async move {
            while !over.load(SeqCst) {
                for _ in 0..100 {
                    saying.feed(Message::text(PING)).await.unwrap();
                }
                saying.flush().await.unwrap();
            }
        }
    });
    Flooding { hearing, over, saying }
}

impl Flooding {
    async fn hear(&mut self) -> String {
        loop {
            if let Message::Text(text) = soon(self.hearing.next()).await.unwrap().unwrap() {
                return text.to_string();
            }
        }
    }

    async fn end(self) {
        self.over.store(true, SeqCst);
        soon(self.saying).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_client_that_sends_without_a_pause_is_answered_as_it_goes() {
    let served = Kit::new().serve().await;
    let mut flooding = flood(connect(served.address).await);
    for _ in 0..5_000 {
        assert_eq!(flooding.hear().await, PONG);
    }
    assert!(!flooding.saying.is_finished());
    flooding.end().await;
}

#[tokio::test]
async fn what_is_sent_without_reading_is_answered_in_its_order() {
    // One operation too many is refused where it is read.
    let served = Kit::built(|handler| handler.operations(0)).serve().await;
    let mut client = connect(served.address).await;
    for id in 0..1_000 {
        client.say(&subscribe(&id.to_string(), "{ hello }")).await;
    }
    for id in 0..1_000 {
        let error = client.hear().await;
        assert!(error.starts_with(&format!(r#"{{"id":"{id}","type":"error""#)), "{id}: {error}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_client_that_sends_without_a_pause_does_not_keep_an_operation_past_its_time() {
    let served = Kit::built(|handler| handler.time(ms(200))).serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"{ wait(on: "never") }"#)).await;
    let mut flooding = flood(client);
    let listening = async {
        loop {
            let text = flooding.hear().await;
            if text != PONG {
                return text;
            }
        }
    };
    let answer = soon(listening).await;
    assert!(answer.ends_with(r#""data":{"wait":null}}}"#), "{answer}");
    flooding.end().await;
}

#[tokio::test]
async fn a_client_that_hears_a_great_deal_is_heard() {
    let served = Kit::new().serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "subscription { always(say: 4) }")).await;
    let always = data("1", r#"{"always":4}"#);
    assert_eq!(client.hear().await, always);
    client.say(&complete("1")).await;
    client.say(PING).await;
    let listening = async {
        loop {
            let text = client.hear().await;
            if text != always {
                return text;
            }
        }
    };
    assert_eq!(soon(listening).await, PONG);
}

/// Counts pings until there were so many.
async fn pings(client: &mut Client, count: usize, mut other: impl FnMut(Message)) {
    let mut pings = 0;
    while pings < count {
        match client.frame().await.unwrap().unwrap() {
            Message::Ping(_) => pings += 1,
            message => other(message),
        }
    }
}

#[tokio::test]
async fn a_client_that_answers_pings_stays() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(100)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    // It answers each when it is asked for the next frame.
    pings(&mut client, 10, |message| panic!("nothing else is sent, and here is {message:?}")).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_ping_goes_out_whatever_else_was_sent() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(300)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    let hub = kit.hub.clone();
    let _sending = tokio::spawn(async move {
        loop {
            hub.send("a", 1);
            sleep(ms(10)).await;
        }
    });
    let mut events = 0;
    soon(pings(&mut client, 3, |message| {
        assert_eq!(message, Message::text(heard("1", 1)));
        events += 1;
    }))
    .await;
    assert!(events > 3);
}

#[tokio::test]
async fn an_answer_that_has_arrived_is_seen_before_it_is_missed() {
    let served = Kit::built(|handler| handler.keep_alive(ms(200))).serve().await;
    let mut client = connect(served.address).await;
    for _ in 0..3 {
        pings(&mut client, 1, |_| {}).await;
        client.say(PONG).await;
        // Nothing runs in the meantime, the server neither. Then the answer is there to be read,
        // and the time of the next ping has come too.
        std::thread::sleep(ms(300));
    }
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_client_that_says_nothing_is_dropped_without_a_close() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(100)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", &listen("a"))).await;
    // The client reads nothing, and so answers no ping.
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    soon(kit.handler.idle()).await;
    assert_eq!(client.hear().await, GONE);
}

#[tokio::test]
async fn a_client_that_takes_nothing_is_dropped() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(300)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("s", &listen("a"))).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    // Answers of 4 megabytes, more than the sockets of either side hold.
    let fields: String = (0..500).map(|number| format!("a{number}: hello(name: $name) ")).collect();
    let payload = format!(r#"{{"query":"query($name: String) {{ {fields} }}","variables":{{"name":"{}"}}}}"#, "x".repeat(8_000));
    for id in 0..12 {
        // The server may be gone before the last.
        _ = soon(client.0.send(Message::text(format!(r#"{{"id":"{id}","type":"subscribe","payload":{payload}}}"#)))).await;
    }
    soon(kit.handler.idle()).await;
    assert_eq!(kit.hub.dropped("a"), 1);
}

#[tokio::test]
async fn a_ping_goes_out_while_a_source_always_has_an_event() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(300)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "subscription { always(say: 4) }")).await;
    soon(pings(&mut client, 2, |_| {})).await;
}
