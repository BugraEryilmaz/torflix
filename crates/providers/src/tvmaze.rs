//! TVmaze: series schedules with broadcast timestamps and specials. No key.
use serde::Deserialize;
use torflix_core::catalog::ProviderEpisode;

use crate::{Episode, Failure, Http, Result};

const BASE: &str = "https://api.tvmaze.com";
const NAME: &str = "tvmaze";

pub struct Tvmaze<'a> {
    http: &'a Http,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Show {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub premiered: Option<String>,
    pub language: Option<String>,
    network: Option<Channel>,
    #[serde(rename = "webChannel")]
    web_channel: Option<Channel>,
    externals: Externals,
}

#[derive(Debug, Clone, Deserialize)]
struct Channel {
    name: String,
    country: Option<Country>,
}

#[derive(Debug, Clone, Deserialize)]
struct Country {
    timezone: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Externals {
    imdb: Option<String>,
    thetvdb: Option<u64>,
}

impl Show {
    /// The broadcaster or streaming service.
    pub fn channel(&self) -> String {
        self.network
            .as_ref()
            .or(self.web_channel.as_ref())
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }
    pub fn timezone(&self) -> Option<&str> {
        let channel = self.network.as_ref().or(self.web_channel.as_ref())?;
        Some(&channel.country.as_ref()?.timezone)
    }
    pub fn imdb(&self) -> Option<&str> {
        self.externals.imdb.as_deref()
    }
    pub fn tvdb(&self) -> Option<u64> {
        self.externals.thetvdb
    }
}

#[derive(Deserialize)]
struct Ep {
    name: String,
    season: u32,
    number: Option<u32>,
    #[serde(rename = "type", default)]
    kind: String,
    airdate: Option<String>,
    airstamp: Option<String>,
}

impl<'a> Tvmaze<'a> {
    pub fn new(http: &'a Http) -> Self {
        Self { http }
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Option<T>> {
        match self.http.json(
            NAME,
            self.http.client().get(format!("{BASE}{path}")).query(query),
        ) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.failure == Failure::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Look a show up by IMDb ID, then by TheTVDB ID.
    pub fn lookup(&self, imdb: Option<&str>, tvdb: Option<u64>) -> Result<Option<Show>> {
        if let Some(imdb) = imdb
            && let Some(show) = self.get("/lookup/shows", &[("imdb", imdb)])?
        {
            return Ok(Some(show));
        }
        match tvdb {
            Some(tvdb) => self.get("/lookup/shows", &[("thetvdb", &tvdb.to_string())]),
            None => Ok(None),
        }
    }

    pub fn search(&self, name: &str) -> Result<Option<Show>> {
        self.get("/singlesearch/shows", &[("q", name)])
    }

    /// All episodes including specials in catalog form, in broadcast order.
    pub fn provider_episodes(&self, show: u64) -> Result<Vec<ProviderEpisode>> {
        Ok(self
            .episodes(show)?
            .into_iter()
            .map(provider_episode)
            .collect())
    }

    /// All episodes including specials, in broadcast order.
    pub fn episodes(&self, show: u64) -> Result<Vec<Episode>> {
        let episodes: Vec<Ep> = self
            .get(&format!("/shows/{show}/episodes"), &[("specials", "1")])?
            .unwrap_or_default();
        Ok(episodes.into_iter().map(convert).collect())
    }
}

fn provider_episode(e: Episode) -> ProviderEpisode {
    ProviderEpisode {
        provider: NAME.into(),
        season: e.season,
        number: e.number,
        name: e.name,
        date: e.date.map(|d| d.to_string()),
        stamp_ms: e.stamp.map(|s| s.as_millisecond()),
        special: e.special,
    }
}

fn convert(e: Ep) -> Episode {
    Episode {
        special: e.kind.contains("special") || e.number.is_none(),
        season: e.season,
        number: e.number,
        name: e.name,
        date: e
            .airdate
            .filter(|d| !d.is_empty())
            .and_then(|d| d.parse().ok()),
        stamp: e.airstamp.and_then(|s| s.parse().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_fixture() {
        let episodes: Vec<Ep> = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/tvmaze-episodes.json"),
        )
        .unwrap();
        let episodes: Vec<Episode> = episodes.into_iter().map(convert).collect();
        assert!(episodes.iter().any(|e| e.special && e.number.is_none()));
        assert!(episodes.iter().all(|e| e.date.is_some()));
        assert!(episodes.iter().any(|e| e.stamp.is_some()));
        let first = provider_episode(episodes[0].clone());
        assert_eq!(first.date.as_deref(), Some("2010-07-25"));
        assert_eq!(first.stamp_ms, Some(1_280_088_000_000));
        assert_eq!(first.provider, "tvmaze");
    }
}
