//! The example without a connection: what it answers, against what the original answered to the same
//! documents (`record.sh`), and its schema.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use manifold::server::Handler;
use manifold::{Context, Cut, Reply, Request};
use manifold_rick_and_morty::app;
use serde_json::Value;

/// What a request is answered, with the budget that a server gives it.
async fn reply(api: &Handler<Context>, document: &str) -> Reply {
    api.endpoint().service().execute(document, None, None, Request::new(api.gate()).budget(app::BUDGET)).await
}

async fn answer(api: &Handler<Context>, document: &str) -> Value {
    serde_json::from_slice(&reply(api, document).await.to_json()).unwrap()
}

fn tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn json(path: PathBuf) -> Value {
    serde_json::from_str(&fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))).unwrap()
}

/// The names of the files in a directory that end like this, without that end. There are some.
fn names(directory: &str, end: &str) -> BTreeSet<String> {
    let files = fs::read_dir(tests().join(directory)).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap());
    let names: BTreeSet<String> = files.filter_map(|file| file.strip_suffix(end).map(str::to_owned)).collect();
    assert!(!names.is_empty(), "no {end} in {directory}");
    names
}

/// Where two values differ first, if they do, and how each begins there.
fn difference(ours: &Value, theirs: &Value, at: &str) -> Option<String> {
    let start = |value: &Value| value.to_string().chars().take(200).collect::<String>();
    match (ours, theirs) {
        (Value::Object(a), Value::Object(b)) if a.keys().eq(b.keys()) => a.iter().find_map(|(key, value)| difference(value, &b[key], &format!("{at}.{key}"))),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => (0..a.len()).find_map(|index| difference(&a[index], &b[index], &format!("{at}.{index}"))),
        _ => (ours != theirs).then(|| format!("{at} is {}, and the original has {}", start(ours), start(theirs))),
    }
}

#[tokio::test]
async fn documents_are_answered_as_the_original_answers_them() {
    let api = app::handler().unwrap();
    let documents = names("documents", ".graphql");
    assert_eq!(documents, names("answers", ".json"));
    let mut differ = Vec::new();
    for name in documents {
        let document = fs::read_to_string(tests().join(format!("documents/{name}.graphql"))).unwrap();
        let (ours, theirs) = (answer(&api, &document).await, json(tests().join(format!("answers/{name}.json"))));
        differ.extend(difference(&ours, &theirs, &name));
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// Each departure that the README lists, with the original's answer and ours. An answer that came to
/// be the same would be no departure any more.
#[tokio::test]
async fn departures_are_those_that_are_written_down() {
    let api = app::handler().unwrap();
    for name in names("departures", ".graphql") {
        let at = |end: &str| tests().join(format!("departures/{name}{end}"));
        let (ours, theirs) = (answer(&api, &fs::read_to_string(at(".graphql")).unwrap()).await, json(at(".original.json")));
        assert_ne!(ours["data"], theirs["data"], "{name}");
        assert_eq!(ours, json(at(".here.json")), "{name}");
    }
}

/// The longest answers that a page has within the depth of the original: every field of its rows, of
/// what they refer to, and of what that refers to.
#[tokio::test]
async fn every_page_is_answered_whole() {
    let api = app::handler().unwrap();
    let info = "info { count pages next prev }";
    let fields = "fragment character on Character { id name status species type gender image created }
        fragment location on Location { id name type dimension created }
        fragment episode on Episode { id name air_date episode created }";
    let located = "...location residents { ...character }";
    let character = format!("...character origin {{ {located} }} location {{ {located} }} episode {{ ...episode characters {{ ...character }} }}");
    let found = "...character origin { ...location } location { ...location } episode { ...episode }";
    let (location, episode) = (format!("...location residents {{ {found} }}"), format!("...episode characters {{ {found} }}"));
    let mut longest = 0;
    for (field, pages, row) in [("characters", 42, character), ("locations", 7, location), ("episodes", 3, episode)] {
        for page in 1..=pages {
            let reply = reply(&api, &format!("{{ {field}(page: {page}) {{ {info} results {{ {row} }} }} }} {fields}")).await;
            let Reply::Answered(response) = reply else { panic!("{reply:?}") };
            assert_eq!((response.cut, response.errors.len()), (None, 0), "page {page} of {field}");
            longest = longest.max(response.data.len());
        }
    }
    // What the budget leaves room for, and the README says.
    assert!((2_000_000..2_100_000).contains(&longest), "{longest}");
}

/// An answer that would be too long is not sent in part. Location 20 has 230 residents, and this asks
/// for all of them with each.
#[tokio::test]
async fn an_answer_that_is_too_long_is_none() {
    let document = "{ location(id: 20) { residents { location { residents { id name status species type gender image created } } } } }";
    let Reply::Answered(response) = reply(&app::handler().unwrap(), document).await else { panic!("it runs") };
    assert_eq!((response.cut, response.errors.len()), (Some(Cut::Bytes), 1));
    assert_eq!(response.data, b"null");
}

#[test]
fn the_schema_is_what_the_types_say() {
    let schema = app::handler().unwrap().endpoint().service().schema().to_string();
    assert_eq!(schema, include_str!("schema.graphql").trim_end(), "the schema is now:\n{schema}");
}
