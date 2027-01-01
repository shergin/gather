//! The gate: who is let in, what their requests run with, and what the gate is told.

mod serve_kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use http::{Response, StatusCode};
use manifold::{Budget, Context};
use manifold_server::{Admission, Body, Gate, Handler, Peer, plain};
use serve_kit::{COMPLETE, Door, Kit, Script, Step, Viewer, Whole, asking, by, endpoint, events, listen, ms, next, post, posted, soon, stopped, tick, viewer};
use tokio::time::{Instant, sleep};

fn refusal() -> Response<Body> {
    Response::builder().status(StatusCode::UNAUTHORIZED).header("www-authenticate", "Bearer").header("x-reason", "a stranger").body(Body::from("say who you are")).unwrap()
}

#[tokio::test]
async fn resolvers_read_the_context_that_the_gate_gives() {
    let kit = Kit::new();
    kit.ask(by("Ada", post("{ viewer }"))).await.is(200, r#"{"data":{"viewer":"Ada"}}"#);
    kit.ask(by("Bob", post("{ viewer }"))).await.is(200, r#"{"data":{"viewer":"Bob"}}"#);
}

#[tokio::test]
async fn every_event_of_a_subscription_reads_the_context_of_its_request() {
    let kit = Kit::new();
    let response = soon(kit.handler.handle(by("Ada", events(r#"subscription { listen(to: "a") { viewer } }"#)))).await;
    let mut pieces = serve_kit::Pieces::of(response);
    for number in [1, 2] {
        kit.hub.send("a", number);
        assert_eq!(pieces.next().await, next(r#"{"data":{"listen":{"viewer":"Ada"}}}"#));
    }
}

#[tokio::test]
async fn a_context_is_a_gate_that_lets_everyone_in_with_itself() {
    let handler = Handler::builder(endpoint().0).gate(Context::new().with(Viewer("everyone".to_owned()))).build();
    Whole::of(soon(handler.handle(post("{ viewer }"))).await).await.is(200, r#"{"data":{"viewer":"everyone"}}"#);
}

#[tokio::test]
async fn the_gate_sees_the_head_with_its_extensions() {
    let seen = Arc::new(Mutex::new(None));
    let door = Door::new().admitting({
        let seen = seen.clone();
        move |head| {
            *seen.lock().unwrap() = Some((head.method.clone(), head.uri.clone(), head.headers.clone(), head.extensions.get::<u64>().copied()));
            async { Ok(Admission::default()) }
        }
    });
    let mut request = by("Ada", post("{ hello }"));
    request.extensions_mut().insert(7_u64);
    let (method, uri, headers) = (request.method().clone(), request.uri().clone(), request.headers().clone());
    Kit::with(door, |handler| handler).ask(request).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
    assert_eq!(*seen.lock().unwrap(), Some((method, uri, headers, Some(7))));
}

#[tokio::test]
async fn a_gate_that_refuses_is_answered_with_its_response() {
    let kit = Kit::with(Door::new().admitting(|_| async { Err(refusal()) }), |handler| handler);
    for request in [post("mutation { add(by: 1) }"), events(&listen("a"))] {
        let answer = kit.ask(request).await;
        answer.is(401, "say who you are");
        assert_eq!((answer.header("www-authenticate"), answer.header("x-reason"), answer.headers.len()), (Some("Bearer"), Some("a stranger"), 2));
    }
    // Nothing ran, and there is no reply to be told of.
    assert_eq!((kit.hub.opened("a"), kit.replies()), (0, vec![]));
}

/// Whatever the body is, or becomes of it: it is for nothing but that the client hears the answer.
#[tokio::test]
async fn a_body_does_not_matter_when_the_gate_refuses() {
    let kit = Kit::with(Door::new().admitting(|_| async { Err(refusal()) }), |handler| handler.body(2));
    for steps in [vec![], vec![Step::Fail], vec![Step::Data("no JSON"), Step::Trailers], vec![Step::Data("{}"), Step::Fail]] {
        kit.ask(posted(Script::new(steps))).await.is(401, "say who you are");
    }
}

#[tokio::test(start_paused = true)]
async fn the_gate_is_asked_before_the_body_is_read() {
    let body = Script::new([Step::Data("{}")]);
    let polled = body.polled();
    let door = Door::new().admitting(move |_| {
        let polled = polled.clone();
        async move {
            sleep(ms(100)).await;
            assert_eq!(polled.load(SeqCst), 0);
            Ok(Admission::default())
        }
    });
    assert_eq!(Kit::with(door, |handler| handler).ask(posted(body)).await.status, 422);
}

#[tokio::test(start_paused = true)]
async fn a_gate_that_does_not_answer_in_time_is_given_up() {
    let kit = Kit::with(Door::new().admitting(|_| std::future::pending()), |handler| handler.time(ms(700)));
    let start = Instant::now();
    kit.ask(post("{ hello }")).await.says(503, "the server could not say in time whether it takes this request");
    assert_eq!(start.elapsed(), ms(700));
}

#[tokio::test(start_paused = true)]
async fn a_gate_that_answers_just_in_time_is_heard() {
    let late = |_: &_| async {
        sleep(ms(699)).await;
        Ok(viewer("Ada"))
    };
    Kit::with(Door::new().admitting(late), |handler| handler.time(ms(700))).ask(post("{ viewer }")).await.is(200, r#"{"data":{"viewer":"Ada"}}"#);
}

#[tokio::test]
async fn the_budget_is_the_handlers_unless_the_gate_says_otherwise() {
    let door = Door::new().admitting(|head| {
        let admission = viewer("Ada");
        let free = head.headers.contains_key("x-free");
        async move { Ok(if free { admission.budget(Budget::UNLIMITED) } else { admission }) }
    });
    let kit = Kit::with(door, |handler| handler.budget(Budget { bytes: 10, ..Budget::UNLIMITED }));
    let answer = kit.ask(post("{ hello }")).await;
    assert_eq!(answer.status, 294);
    assert!(answer.body.ends_with(r#""data":null}"#), "{}", answer.body);

    let mut request = post("{ hello }");
    request.headers_mut().insert("x-free", "yes".parse().unwrap());
    kit.ask(request).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
}

#[tokio::test]
async fn a_gate_may_give_less_of_a_budget_than_the_handler() {
    let door = Door::new().admitting(|_| async { Ok(viewer("Ada").budget(Budget { bytes: 10, ..Budget::UNLIMITED })) });
    let kit = Kit::with(door, |handler| handler);
    assert_eq!(kit.ask(post("{ hello }")).await.status, 294);
}

#[tokio::test(start_paused = true)]
async fn the_time_of_an_admission_is_in_place_of_the_handlers() {
    for (given, slow, taken) in [(ms(300), 1_000, ms(300)), (ms(5_000), 2_000, ms(2_000))] {
        let kit = Kit::with(Door::new().admitting(move |_| async move { Ok(viewer("Ada").time(given)) }), |handler| handler.time(ms(1_000)));
        let start = Instant::now();
        let answer = kit.ask(post(&format!("{{ slow(millis: {slow}) }}"))).await;
        assert_eq!((start.elapsed(), answer.status), (taken, if given < ms(1_000) { 294 } else { 200 }));
    }
}

#[tokio::test(start_paused = true)]
async fn a_gate_that_took_longer_than_the_time_it_gives_leaves_none() {
    let door = Door::new().admitting(|_| async {
        sleep(ms(500)).await;
        Ok(viewer("Ada").time(ms(200)))
    });
    let start = Instant::now();
    let answer = Kit::with(door, |handler| handler).ask(post("{ hello slow(millis: 100) }")).await;
    answer.is(294, &format!(r#"{{"errors":[{}],"data":{{"hello":"hello, world","slow":null}}}}"#, stopped(9, "slow")));
    assert_eq!(start.elapsed(), ms(500));
}

#[tokio::test]
async fn the_gate_is_told_once_of_each_answer() {
    let kit = Kit::new();
    kit.ask(by("Ada", post("{ hello }"))).await;
    kit.ask(by("Bob", post("{ hello(name: \"Bob\") }"))).await;
    assert_eq!(kit.replies(), [r#"Ada: {"data":{"hello":"hello, world"}}"#, r#"Bob: {"data":{"hello":"hello, Bob"}}"#]);
}

#[tokio::test]
async fn the_gate_is_told_of_a_refusal_by_the_service() {
    let kit = Kit::new();
    let answer = kit.ask(by("Ada", post("{ nothing }"))).await;
    assert_eq!((answer.status, kit.replies()), (422, vec![format!("Ada: {}", answer.body)]));

    // In a stream too.
    let kit = Kit::new();
    let answer = kit.ask(by("Ada", events("{ nothing }"))).await;
    let [reply] = &kit.replies()[..] else { panic!("one reply is sent") };
    assert_eq!(answer.body, next(reply.strip_prefix("Ada: ").unwrap()) + COMPLETE);
}

#[tokio::test]
async fn the_gate_is_not_told_of_what_the_endpoint_refused() {
    let kit = Kit::new();
    let mut wrong = post("{ hello }");
    *wrong.method_mut() = http::Method::PUT;
    let mut untyped = post("{ hello }");
    untyped.headers_mut().remove("content-type");
    let mut statuses = vec![kit.ask(wrong).await.status, kit.ask(untyped).await.status];
    statuses.push(kit.ask(posted("{".to_owned())).await.status);
    statuses.push(kit.ask(posted("{}".to_owned())).await.status);
    assert_eq!((statuses, kit.replies()), (vec![405, 415, 400, 422], vec![]));
}

#[tokio::test]
async fn the_gate_is_told_of_the_answer_to_each_event_when_it_is_made() {
    let kit = Kit::new();
    let mut pieces = serve_kit::Pieces::of(soon(kit.handler.handle(by("Ada", events(&listen("a"))))).await);
    assert!(kit.replies().is_empty());
    for number in 1..=3 {
        kit.hub.send("a", number);
        assert_eq!(pieces.next().await, tick(number));
        assert_eq!(kit.replies().len(), number as usize);
    }
    kit.hub.end("a");
    assert_eq!(pieces.rest().await, [COMPLETE]);
    assert_eq!(kit.replies(), [1, 2, 3].map(|number| format!(r#"Ada: {{"data":{{"listen":{{"number":{number}}}}}}}"#)));
}

/// Is asked for a request, and says nothing of a WebSocket or a reply.
struct Least(AtomicUsize);

impl Gate for Least {
    async fn admit(&self, _head: &http::request::Parts) -> Result<Admission, Response<Body>> {
        self.0.fetch_add(1, SeqCst);
        Ok(viewer("Ada"))
    }
}

#[tokio::test]
async fn a_gate_says_no_more_than_who_is_let_in() {
    let handler = Handler::builder(endpoint().0).gate(Least(AtomicUsize::new(0))).build();
    Whole::of(soon(handler.handle(posted(asking("{ viewer }")))).await).await.is(200, r#"{"data":{"viewer":"Ada"}}"#);
    assert_eq!(handler.gate().0.load(SeqCst), 1);
}

#[tokio::test]
async fn a_subscription_that_is_asked_for_as_one_response_is_not_told_of() {
    let kit = Kit::new();
    let answer = kit.ask(post(&listen("a"))).await;
    assert_eq!((answer.status, kit.replies(), kit.hub.opened("a")), (422, vec![], 0));
    assert!(answer.body.contains("`Accept: text/event-stream`"), "{}", answer.body);
}

#[tokio::test]
async fn a_handler_that_is_called_directly_knows_no_peer() {
    let door = Door::new().admitting(|head| {
        assert_eq!(head.extensions.get::<Peer>(), None);
        async { Ok(Admission::default()) }
    });
    assert_eq!(Kit::with(door, |handler| handler).ask(post("{ hello }")).await.status, 200);
}

#[tokio::test]
async fn a_plain_response_has_a_status_and_a_sentence() {
    Whole::of(plain(StatusCode::IM_A_TEAPOT, "short and stout")).await.says(418, "short and stout");
    Whole::of(plain(StatusCode::TOO_MANY_REQUESTS, format!("wait {} seconds", 5))).await.says(429, "wait 5 seconds");
}
