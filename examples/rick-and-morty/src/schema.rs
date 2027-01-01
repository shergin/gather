//! The schema: a Rust type for each of its types, and their resolvers. A row of the data is an
//! object of the schema as it is, and what refers to other rows is a method that finds them.

use std::sync::Arc;

use manifold::{Enum, Id, Object, resolvers};
use serde::Deserialize;

use crate::archive::Archive;
use crate::filter::{CharacterFilter, EpisodeFilter, LocationFilter};

// ---- Rows -------------------------------------------------------------------------------

/// Someone who was in the show.
#[derive(Object, Deserialize)]
pub struct Character {
    #[graphql(skip)]
    pub id: u32,
    pub name: String,
    pub status: Status,
    pub species: String,
    /// What kind of its species it is, or an empty text.
    pub r#type: String,
    pub gender: Gender,
    #[graphql(skip)]
    pub origin: Option<u32>,
    #[graphql(skip)]
    pub location: Option<u32>,
    /// The URL of a portrait, 300 pixels wide and high.
    pub image: String,
    #[graphql(skip)]
    pub episode: Vec<u32>,
    /// When the original wrote it down.
    pub created: String,
}

#[resolvers]
impl Character {
    fn id(&self) -> Id {
        Id(self.id.to_string())
    }

    /// Where it is from.
    fn origin<'a>(&self, archive: &'a Archive) -> &'a Location {
        archive.place(self.origin)
    }

    /// Where it was seen last.
    fn location<'a>(&self, archive: &'a Archive) -> &'a Location {
        archive.place(self.location)
    }

    /// The episodes that it is in.
    fn episode<'a>(&self, archive: &'a Archive) -> Vec<&'a Episode> {
        archive.episodes.pick(&self.episode)
    }
}

#[derive(Enum, Deserialize, Clone, Copy)]
pub enum Status {
    #[graphql(name = "Alive")]
    Alive,
    #[graphql(name = "Dead")]
    Dead,
    #[graphql(name = "unknown")]
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Enum, Deserialize, Clone, Copy)]
pub enum Gender {
    #[graphql(name = "Female")]
    Female,
    #[graphql(name = "Male")]
    Male,
    #[graphql(name = "Genderless")]
    Genderless,
    #[graphql(name = "unknown")]
    #[serde(rename = "unknown")]
    Unknown,
}

/// A place of the show. Where a character is from, or was last, may not be known: that is a location
/// with a name, `unknown`, and nothing else.
#[derive(Object, Deserialize, Default)]
pub struct Location {
    #[graphql(skip)]
    pub id: Option<u32>,
    pub name: String,
    pub r#type: Option<String>,
    pub dimension: Option<String>,
    #[graphql(skip)]
    pub residents: Vec<u32>,
    /// When the original wrote it down.
    pub created: Option<String>,
}

#[resolvers]
impl Location {
    fn id(&self) -> Option<Id> {
        self.id.map(|id| Id(id.to_string()))
    }

    /// Who was seen there last.
    fn residents<'a>(&self, archive: &'a Archive) -> Vec<&'a Character> {
        archive.characters.pick(&self.residents)
    }
}

#[derive(Object, Deserialize)]
pub struct Episode {
    #[graphql(skip)]
    pub id: u32,
    pub name: String,
    /// The day it was first shown, such as `December 2, 2013`.
    #[graphql(name = "air_date")]
    pub air_date: String,
    /// Its code: `S01E01` is the first of the first season.
    pub episode: String,
    #[graphql(skip)]
    pub characters: Vec<u32>,
    /// When the original wrote it down.
    pub created: String,
}

#[resolvers]
impl Episode {
    fn id(&self) -> Id {
        Id(self.id.to_string())
    }

    /// Who is in it.
    fn characters<'a>(&self, archive: &'a Archive) -> Vec<&'a Character> {
        archive.characters.pick(&self.characters)
    }
}

// ---- Pages ------------------------------------------------------------------------------

/// Where a page is among the others. All of it is null for a page that has no results.
#[derive(Object, Default)]
pub struct Info {
    /// How many results there are on all pages.
    pub count: Option<u32>,
    pub pages: Option<u32>,
    /// The number of the next page, if there is one.
    pub next: Option<u32>,
    /// The number of the page before, if there is one.
    pub prev: Option<u32>,
}

#[derive(Object)]
#[graphql(name = "Characters")]
pub struct CharacterPage {
    info: Info,
    results: Vec<Arc<Character>>,
}

#[derive(Object)]
#[graphql(name = "Locations")]
pub struct LocationPage {
    info: Info,
    results: Vec<Arc<Location>>,
}

#[derive(Object)]
#[graphql(name = "Episodes")]
pub struct EpisodePage {
    info: Info,
    results: Vec<Arc<Episode>>,
}

// ---- Queries ----------------------------------------------------------------------------

/// Has nothing in it: what it answers with is in the archive, a context value. This is for who reads
/// the code, and the schema says something else.
#[derive(Object)]
#[graphql(description = "Where queries start. A page has 20 results, and the first page is number 1.")]
pub struct Query;

#[resolvers]
impl Query {
    fn character<'a>(&self, id: Id, archive: &'a Archive) -> Option<&'a Character> {
        archive.characters.find(&id)
    }

    /// A page of the characters that the filter takes, or of all.
    fn characters(&self, page: Option<i32>, filter: Option<CharacterFilter>, archive: &Archive) -> CharacterPage {
        let filter = filter.unwrap_or_default();
        let (info, results) = archive.characters.page(page, |character| filter.takes(character));
        CharacterPage { info, results }
    }

    /// The characters with these ids, by number. An id that is not there is left out.
    fn characters_by_ids<'a>(&self, ids: &[Id], archive: &'a Archive) -> Vec<&'a Character> {
        archive.characters.find_all(ids)
    }

    fn location<'a>(&self, id: Id, archive: &'a Archive) -> Option<&'a Location> {
        archive.locations.find(&id)
    }

    /// A page of the locations that the filter takes, or of all.
    fn locations(&self, page: Option<i32>, filter: Option<LocationFilter>, archive: &Archive) -> LocationPage {
        let filter = filter.unwrap_or_default();
        let (info, results) = archive.locations.page(page, |location| filter.takes(location));
        LocationPage { info, results }
    }

    /// The locations with these ids, by number. An id that is not there is left out.
    fn locations_by_ids<'a>(&self, ids: &[Id], archive: &'a Archive) -> Vec<&'a Location> {
        archive.locations.find_all(ids)
    }

    fn episode<'a>(&self, id: Id, archive: &'a Archive) -> Option<&'a Episode> {
        archive.episodes.find(&id)
    }

    /// A page of the episodes that the filter takes, or of all.
    fn episodes(&self, page: Option<i32>, filter: Option<EpisodeFilter>, archive: &Archive) -> EpisodePage {
        let filter = filter.unwrap_or_default();
        let (info, results) = archive.episodes.page(page, |episode| filter.takes(episode));
        EpisodePage { info, results }
    }

    /// The episodes with these ids, by number. An id that is not there is left out.
    fn episodes_by_ids<'a>(&self, ids: &[Id], archive: &'a Archive) -> Vec<&'a Episode> {
        archive.episodes.find_all(ids)
    }
}
