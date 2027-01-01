//! The stream of server-sent events that answers a subscription: how it ends when its request
//! is stopped.

mod http_kit;

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use http_kit::{Woken, block_on};
use manifold::{EventStream, Object, Schema, resolvers};
use manifold_engine::{Request, Stop};
use manifold_http::{Answer, Endpoint, HttpRequest};

#[derive(Object)]
struct Query {
    version: i32,
}

#[derive(Object)]
struct Subscription;

#[resolvers]
impl Subscription {
    /// One number, and then a wait without an end.
    fn number(&self) -> EventStream<i32> {
        let mut first = Some(1);
        EventStream::poll_fn(move |_| first.take().map_or(Poll::Pending, |number| Poll::Ready(Some(number))))
    }
}

/// The stream is ended as it is when the events are, and not left open: the client is told.
#[test]
fn a_stop_completes_the_stream() {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Subscription>();
    let endpoint = Endpoint::new(b.build().unwrap().serve().query(Query { version: 1 }).subscription(Subscription).build().unwrap());
    let stop = Stop::new();
    let body = br#"{ "query": "subscription { number }" }"#;
    let http = HttpRequest { method: "POST", query: "", content_type: Some("application/json"), accept: Some("text/event-stream"), body };
    let Answer::Events(mut events) = block_on(endpoint.serve(http, Request::default().stop(&stop))) else { panic!("it is not answered with events") };
    assert_eq!(block_on(events.next()).unwrap(), b"event: next\ndata: {\"data\":{\"number\":1}}\n\n");

    let woken = Arc::new(Woken::default());
    {
        let mut next = pin!(events.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        stop.now();
        assert!(woken.is_woken(), "the stop wakes who waits for the next piece");
        assert_eq!(woken.poll(next.as_mut()), Poll::Ready(Some(b"event: complete\ndata: \n\n".to_vec())));
    }
    assert_eq!(block_on(events.next()), None);
}
