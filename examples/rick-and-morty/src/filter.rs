//! The filters, and how they match text. A row has to be right in everything that a filter says.

use manifold::{EnumType, InputObject};

use crate::schema::{Character, Episode, Location};

/// Which characters are wanted. Each of these is a part of what the character has there, in small
/// or capital letters.
#[derive(InputObject, Clone, Default)]
#[graphql(name = "FilterCharacter")]
pub struct CharacterFilter {
    name: Option<String>,
    status: Option<String>,
    species: Option<String>,
    r#type: Option<String>,
    gender: Option<String>,
}

impl CharacterFilter {
    pub fn takes(&self, character: &Character) -> bool {
        has(&character.name, &self.name)
            && has(character.status.name(), &self.status)
            && has(&character.species, &self.species)
            && has(&character.r#type, &self.r#type)
            && has(character.gender.name(), &self.gender)
    }
}

/// Which locations are wanted. Each of these is a part of what the location has there, in small or
/// capital letters.
#[derive(InputObject, Clone, Default)]
#[graphql(name = "FilterLocation")]
pub struct LocationFilter {
    name: Option<String>,
    r#type: Option<String>,
    dimension: Option<String>,
}

impl LocationFilter {
    pub fn takes(&self, location: &Location) -> bool {
        has(&location.name, &self.name) && has(location.r#type.as_deref().unwrap_or_default(), &self.r#type) && has(location.dimension.as_deref().unwrap_or_default(), &self.dimension)
    }
}

/// Which episodes are wanted. Each of these is a part of what the episode has there, in small or
/// capital letters.
#[derive(InputObject, Clone, Default)]
#[graphql(name = "FilterEpisode")]
pub struct EpisodeFilter {
    name: Option<String>,
    /// The code, such as `S01E01`, or `S01` for a season.
    episode: Option<String>,
}

impl EpisodeFilter {
    pub fn takes(&self, episode: &Episode) -> bool {
        has(&episode.name, &self.name) && has(&episode.episode, &self.episode)
    }
}

/// Whether `part` is somewhere in `text`, or nothing is asked. One that begins with `male` has to
/// be where the text begins, or it would find `Female` too.
fn has(text: &str, part: &Option<String>) -> bool {
    let Some(part) = part else { return true };
    let (text, part) = (text.to_lowercase(), part.trim().to_lowercase());
    if part.starts_with("male") { text.starts_with(&part) } else { text.contains(&part) }
}
