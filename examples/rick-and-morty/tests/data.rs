//! The data files, read without the example. What is wrong with a snapshot shows here.

use std::collections::BTreeSet;

use serde_json::Value;

/// The rows of a file, and their numbers. These are in order and each is there once.
fn table(json: &str) -> (Vec<Value>, BTreeSet<u64>) {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap();
    let numbers: Vec<u64> = rows.iter().map(|row| row["id"].as_u64().unwrap()).collect();
    assert!(numbers.is_sorted_by(|a, b| a < b));
    (rows, numbers.into_iter().collect())
}

/// Checks what `rows` have as `field`: numbers of `others`, in order and each once, or null.
fn refer(rows: &[Value], field: &str, others: &BTreeSet<u64>) {
    for row in rows {
        let numbers: Vec<u64> = match &row[field] {
            Value::Array(numbers) => numbers.iter().map(|number| number.as_u64().unwrap()).collect(),
            Value::Null => continue,
            number => vec![number.as_u64().unwrap()],
        };
        assert!(numbers.is_sorted_by(|a, b| a < b), "`{field}` of {row}");
        assert!(numbers.iter().all(|number| others.contains(number)), "`{field}` of {row}");
    }
}

#[test]
fn every_row_is_there_and_every_reference_leads_to_one() {
    let (characters, character_numbers) = table(include_str!("../data/characters.json"));
    let (locations, location_numbers) = table(include_str!("../data/locations.json"));
    let (episodes, episode_numbers) = table(include_str!("../data/episodes.json"));
    // These are for the snapshot that is here, and change with it. One of the locations is number 0.
    assert_eq!((characters.len(), locations.len(), episodes.len()), (826, 127, 51));
    assert!(location_numbers.contains(&0));
    refer(&characters, "origin", &location_numbers);
    refer(&characters, "location", &location_numbers);
    refer(&characters, "episode", &episode_numbers);
    refer(&locations, "residents", &character_numbers);
    refer(&episodes, "characters", &character_numbers);
}
