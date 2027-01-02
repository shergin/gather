//! The scalars of other crates in a subgraph: a key that is one, as a router sends it, and the text that
//! the subgraph has of them.

#![cfg(feature = "federation")]

mod federation_kit;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use federation_kit::*;
use manifold::federation::*;
use manifold::*;
use uuid::Uuid;

#[derive(Object)]
struct Query {
    ok: i32,
}

/// An event, known by its number, or by when it starts and for how long it goes on.
#[derive(Object)]
struct Event {
    id: Uuid,
    starts: DateTime<Utc>,
    lasts: Duration,
    delay: Option<TimeDelta>,
}

/// The keys that the loader of events by their numbers was asked for.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Uuid>>>);

impl Loader for Events {
    type Key = Uuid;
    type Value = Event;

    async fn load(&self, ids: &[Uuid]) -> Vec<Loaded<Event>> {
        self.0.lock().unwrap().extend(ids);
        let event = |id: &Uuid| Event { id: *id, starts: DateTime::UNIX_EPOCH, lasts: Duration::from_secs(90), delay: None };
        ids.iter().map(|id| if id.is_nil() { Loaded::Missing } else { Loaded::Found(event(id)) }).collect()
    }
}

struct EventsByTime;

impl Loader for EventsByTime {
    type Key = (DateTime<Utc>, Duration);
    type Value = Event;

    async fn load(&self, times: &[(DateTime<Utc>, Duration)]) -> Vec<Loaded<Event>> {
        times.iter().map(|(starts, lasts)| Loaded::Found(Event { id: Uuid::from_u128(7), starts: *starts, lasts: *lasts, delay: Some(TimeDelta::seconds(-1)) })).collect()
    }
}

fn subgraph() -> SubgraphBuilder {
    Subgraph::builder().entity::<Events>("id", |event| event.read("id")).entity::<EventsByTime>("starts lasts", |event| Ok((event.read("starts")?, event.read("lasts")?)))
}

const ONE: &str = "550e8400-e29b-41d4-a716-446655440000";

/// The entities that `representations` name, and the keys that were loaded for them.
#[track_caller]
fn entities(selection: &str, representations: &str) -> (String, Vec<Uuid>) {
    let events = Events::default();
    let context = Context::new().with(events.clone()).with(EventsByTime);
    let reply = ask_with(&served_from(Query { ok: 1 }, subgraph()), &document(selection), Some(&format!(r#"{{"r":{representations}}}"#)), Request::new(&context));
    let loaded = events.0.lock().unwrap().clone();
    (reply, loaded)
}

/// A key is read as an argument is: two texts of one UUID are one key. One that is none is an error at
/// its place, and the others are found.
#[test]
fn a_key_that_is_a_uuid() {
    let representations = format!(
        r#"[
        {{"__typename":"Event","id":"{ONE}"}},
        {{"__typename":"Event","id":"{}"}},
        {{"__typename":"Event","id":"1"}},
        {{"__typename":"Event","id":"{}"}},
        {{"__typename":"Event","id":17}},
        {{"__typename":"Event","id":null}},
        {{"__typename":"Event","id":"00000000-0000-0000-0000-000000000000"}},
        {{"__typename":"Event","id":"é50e8400-e29b-41d4-a716-44665544000"}}
    ]"#,
        ONE.to_uppercase(),
        ONE.replace('-', "")
    );
    let wrong = "field `id` of a representation of `Event`: it is not a UUID, such as `550e8400-e29b-41d4-a716-446655440000`";
    let errors = [(wrong, 2), (wrong, 3), (wrong, 4), ("field `id` of a representation of `Event`: `UUID!` cannot be null", 5), (wrong, 7)];
    let event = format!(r#"{{"id":"{ONE}","lasts":"PT1M30S"}}"#);
    let (reply, loaded) = entities("... on Event { id lasts }", &representations);
    assert_eq!(reply, answer(&errors, &format!("[{event},{event},null,null,null,null,null,null]")));
    assert_eq!(loaded, [Uuid::parse_str(ONE).unwrap(), Uuid::nil()]);
}

/// A key of two scalars, one of which two Rust types have values of: what only the other one reads is
/// refused by the one that the key is read as.
#[test]
fn a_key_of_a_time_and_a_duration() {
    let event = |starts: &str, lasts: &str| format!(r#"{{"__typename":"Event","starts":"{starts}","lasts":"{lasts}"}}"#);
    let representations = [
        event("2027-01-02T16:04:05.50+01:00", "PT90M"),
        event("2027-01-02", "PT1S"),
        event("2027-01-02T15:04:05Z", "-PT1S"),
        event("2027-01-02T15:04:05Z", "P1M"),
        event("2027-01-02T15:04:05Z", "90"),
    ];
    let errors = [
        ("field `starts` of a representation of `Event`: it is not a time with its offset, such as `2027-01-02T15:04:05Z`", 1),
        ("field `lasts` of a representation of `Event`: it is a duration that is out of range", 2),
        ("field `lasts` of a representation of `Event`: years and months have no fixed length, and days do: `P30D`", 3),
        ("field `lasts` of a representation of `Event`: it is not a duration, such as `P1DT2H30M`", 4),
    ];
    let (reply, loaded) = entities("... on Event { starts lasts delay }", &format!("[{}]", representations.join(",")));
    assert_eq!(reply, answer(&errors, r#"[{"starts":"2027-01-02T15:04:05.5Z","lasts":"PT1H30M","delay":"-PT1S"},null,null,null,null]"#));
    assert!(loaded.is_empty());
}

/// The text of the subgraph, which a router composes, has the scalars with their specifications, and
/// under the names that they were given.
#[test]
fn the_text_of_a_subgraph() {
    let text = |name: Option<&str>| {
        let mut b = Schema::builder();
        if let Some(name) = name {
            b.register_scalar_as::<DateTime<Utc>>(name);
        }
        let query = b.register::<Query>();
        subgraph().build(b, query).unwrap_or_else(|error| panic!("{error}")).sdl().to_string()
    };
    for (given, name) in [(None, "Time"), (Some("DateTime"), "DateTime")] {
        let text = text(given);
        for part in [
            &format!("type Event @key(fields: \"id\") @key(fields: \"starts lasts\") {{\n  id: UUID!\n  starts: {name}!\n  lasts: Duration!\n  delay: Duration\n}}"),
            &format!("scalar {name} @specifiedBy(url: \"https://scalars.graphql.org/chillicream/date-time\")"),
            "scalar UUID @specifiedBy(url: \"https://scalars.graphql.org/chillicream/uuid\")",
            "scalar Duration @specifiedBy(url: \"https://scalars.graphql.org/chillicream/duration\")",
        ] {
            assert_eq!(text.matches(part).count(), 1, "`{part}` in\n{text}");
        }
    }
}
