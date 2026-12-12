//! The representative titles the coverage run looks up.
use serde::Deserialize;

use crate::Kind;

#[derive(Debug, Deserialize)]
pub struct Catalog {
    pub title: Vec<Title>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Title {
    pub name: String,
    pub year: i32,
    pub kind: Kind,
    pub imdb: String,
    /// What the title is meant to exercise.
    pub why: String,
    /// The episode to find sources and subtitles for.
    pub episode: Option<(u32, u32)>,
    /// Subtitle languages besides English, as ISO 639-1 codes.
    #[serde(default)]
    pub languages: Vec<String>,
    /// Search with this instead of the name, e.g. a common local title.
    pub search: Option<String>,
}

impl Catalog {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_parses() {
        let catalog = Catalog::parse(include_str!("../catalog.toml")).unwrap();
        assert!(
            catalog
                .title
                .iter()
                .any(|t| t.kind == Kind::Series && t.episode.is_some())
        );
        assert!(catalog.title.iter().all(|t| t.imdb.starts_with("tt")));
    }
}
