//! A WebSocket whose frames cannot be read any more: what it is closed with, and that the client
//! hears of it whatever it still sends.

mod serve_kit;
mod wire_kit;

use serve_kit::{Kit, ms, soon};
use tokio::io::AsyncWriteExt;
use tokio::time::{Instant, pause, sleep};
use tokio_tungstenite::tungstenite::Message;
use wire_kit::{Client, PING, PONG, connect, open};

const BAD_TEXT: &str = "1007: Invalid frame payload data";
const BAD_FRAME: &str = "1002: Protocol error";
const TOO_BIG: &str = "1009: Message too big";

/// A whole text frame of two bytes that are not UTF-8. Its mask is of zeros, as all are here.
const NOT_TEXT: &[u8] = &[0x81, 0x82, 0, 0, 0, 0, 0xff, 0xfe];
/// A text frame, with a bit set that means nothing.
const RESERVED: &[u8] = &[0xc1, 0x80, 0, 0, 0, 0];
/// The end of a message that did not begin.
const CONTINUES: &[u8] = &[0x80, 0x80, 0, 0, 0, 0];
/// The head of a text frame of 4 GiB, and none of them.
const ENDLESS: &[u8] = &[0x81, 0xff, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];

impl Client {
    /// Sends bytes past the frames.
    async fn write(&mut self, bytes: &[u8]) {
        soon(self.0.get_mut().write_all(bytes)).await.unwrap();
    }
}

#[tokio::test]
async fn frames_that_cannot_be_read_close_the_connection_with_the_code_for_it() {
    let served = Kit::new().serve().await;
    for (bytes, close) in [(NOT_TEXT, BAD_TEXT), (RESERVED, BAD_FRAME), (CONTINUES, BAD_FRAME), (ENDLESS, TOO_BIG)] {
        // Before the connection is acknowledged, and after.
        for mut client in [open(served.address).await, connect(served.address).await] {
            client.write(bytes).await;
            assert_eq!(client.hear().await, close, "{bytes:?}");
        }
    }
}

#[tokio::test]
async fn text_that_is_cut_between_two_frames_is_text() {
    let served = Kit::new().serve().await;
    let mut client = connect(served.address).await;
    // A `ping` with a member more, whose `é` is in two frames.
    let text = br#"{"type":"ping","e":"?"}"#;
    let at = text.iter().position(|byte| *byte == b'?').unwrap();
    let (first, second) = ([&text[..at], &[0xc3]].concat(), [&[0xa9], &text[at + 1..]].concat());
    client.write(&[&[0x01, 0x80 | first.len() as u8, 0, 0, 0, 0], &first[..]].concat()).await;
    client.write(&[&[0x80, 0x80 | second.len() as u8, 0, 0, 0, 0], &second[..]].concat()).await;
    assert_eq!(client.hear().await, PONG);
}

#[tokio::test]
async fn a_client_that_goes_on_sending_hears_the_close() {
    let served = Kit::new().serve().await;
    for (bytes, close) in [(NOT_TEXT, BAD_TEXT), (RESERVED, BAD_FRAME), (ENDLESS, TOO_BIG)] {
        let mut client = connect(served.address).await;
        client.write(bytes).await;
        // The server takes all of it, which is more than the sockets of either side hold, and
        // some of it long after the close.
        for _ in 0..10 {
            client.write(&[b'x'; 1 << 20]).await;
            sleep(ms(20)).await;
        }
        assert_eq!(client.hear().await, close);
    }
}

#[tokio::test]
async fn a_client_that_has_heard_the_close_sees_the_connection_end_at_once() {
    let served = Kit::new().serve().await;
    for (bytes, close) in [(NOT_TEXT, BAD_TEXT), (RESERVED, BAD_FRAME), (ENDLESS, TOO_BIG)] {
        let mut client = connect(served.address).await;
        let start = Instant::now();
        client.write(bytes).await;
        assert_eq!(client.hear().await, close);
        // The client answers, and waits for the server to end the connection.
        assert!(client.frame().await.is_none());
        assert!(start.elapsed() < ms(4_000), "{close}: {:?}", start.elapsed());
    }
}

#[tokio::test]
async fn a_client_whose_frames_were_broken_is_waited_for_a_little() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.write(RESERVED).await;
    assert_eq!(client.hear().await, BAD_FRAME);
    pause();
    let start = Instant::now();
    soon(kit.handler.idle()).await;
    assert!(start.elapsed() > ms(1_000) && start.elapsed() <= ms(5_010), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_client_whose_frames_were_broken_is_not_waited_for_once_it_is_gone() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    let start = Instant::now();
    client.write(RESERVED).await;
    assert_eq!(client.hear().await, BAD_FRAME);
    drop(client);
    soon(kit.handler.idle()).await;
    assert!(start.elapsed() < ms(4_000), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_connection_that_is_closed_for_what_was_said_ends_when_the_client_has_answered() {
    let kit = Kit::new();
    let served = kit.serve().await;
    for (message, close) in [(Message::text("{"), "4400: "), (Message::binary(PING), "4400: "), (Message::text(r#"{"type":"connection_init"}"#), "4429: ")] {
        let mut client = connect(served.address).await;
        let start = Instant::now();
        client.send(message).await;
        let heard = client.hear().await;
        assert!(heard.starts_with(close), "{heard}");
        // The client answers, and the server ends the connection: the client does not.
        assert!(client.frame().await.is_none());
        soon(kit.handler.idle()).await;
        assert!(start.elapsed() < ms(4_000), "{:?}", start.elapsed());
    }
}
