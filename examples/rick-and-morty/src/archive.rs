//! The data: three tables, read once from files that are compiled in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use manifold::{Id, ObjectType, Resource};
use serde::de::DeserializeOwned;

use crate::schema::{Character, Episode, Info, Location, Page};

/// Everything that is known. Resolvers take it from the context, and lend rows from it.
pub struct Archive {
    pub characters: Table<Character>,
    pub locations: Table<Location>,
    pub episodes: Table<Episode>,
    /// Where a character is from whose origin is not known.
    nowhere: Location,
}

impl Resource for Archive {}

impl Archive {
    pub fn open() -> serde_json::Result<Archive> {
        Ok(Archive {
            characters: Table::read(include_str!("../data/characters.json"), |character: &Character| character.id)?,
            locations: Table::read(include_str!("../data/locations.json"), |location: &Location| location.id.unwrap_or_default())?,
            episodes: Table::read(include_str!("../data/episodes.json"), |episode: &Episode| episode.id)?,
            nowhere: Location { name: "unknown".to_owned(), ..Location::default() },
        })
    }

    /// The location with this number, or the one that stands for none.
    pub fn place(&self, number: Option<u32>) -> &Location {
        number.and_then(|number| self.locations.get(number)).unwrap_or(&self.nowhere)
    }
}

/// Rows by their numbers. Each is in an `Arc`, for a page to share.
pub struct Table<T>(BTreeMap<u32, Arc<T>>);

impl<T: DeserializeOwned> Table<T> {
    fn read(json: &str, number: fn(&T) -> u32) -> serde_json::Result<Table<T>> {
        let rows: Vec<T> = serde_json::from_str(json)?;
        Ok(Table(rows.into_iter().map(|row| (number(&row), Arc::new(row))).collect()))
    }
}

impl<T: ObjectType> Table<T> {
    /// How many rows a page has.
    const PAGE: usize = 20;

    pub fn get(&self, number: u32) -> Option<&T> {
        self.0.get(&number).map(Arc::as_ref)
    }

    /// The rows with these numbers, without those that are not there.
    pub fn pick<'a>(&self, numbers: impl IntoIterator<Item = &'a u32>) -> Vec<&T> {
        numbers.into_iter().filter_map(|number| self.get(*number)).collect()
    }

    /// The row that a request names. What is not a number names none.
    pub fn find(&self, id: &Id) -> Option<&T> {
        self.get(id.0.parse().ok()?)
    }

    /// The rows that a request names, in the order of their numbers, and each once.
    pub fn find_all(&self, ids: &[Id]) -> Vec<&T> {
        let numbers: BTreeSet<u32> = ids.iter().filter_map(|id| id.0.parse().ok()).collect();
        self.pick(&numbers)
    }

    /// A page of the rows that `takes` says yes to. Without a number, or with 0 or less, it is the
    /// first one. A page that has no rows has nothing in its `Info` either.
    pub fn page(&self, number: Option<i32>, takes: impl Fn(&T) -> bool) -> Page<T> {
        let number = number.unwrap_or(1).max(1) as u32;
        // Location 0 is a row with nothing in it. It is there to be found, and the original does not
        // list it.
        let rows: Vec<&Arc<T>> = self.0.range(1..).map(|(_, row)| row).filter(|row| takes(row)).collect();
        let Some(page) = rows.chunks(Self::PAGE).nth(number as usize - 1) else {
            return Page { info: Info::default(), results: Vec::new() };
        };
        let (count, pages) = (rows.len() as u32, rows.len().div_ceil(Self::PAGE) as u32);
        let (next, prev) = ((number < pages).then_some(number + 1), (number > 1).then_some(number - 1));
        let info = Info { count: Some(count), pages: Some(pages), next, prev };
        Page { info, results: page.iter().copied().cloned().collect() }
    }
}
