//! TMDB v3: identity, movie release dates by region and season episode lists.
//! Accepts either a v3 API key or an API read access token.
use serde::Deserialize;

use crate::{Episode, Http, Kind, Result};

const BASE: &str = "https://api.themoviedb.org/3";
const NAME: &str = "tmdb";

pub struct Tmdb<'a> {
    http: &'a Http,
    key: String,
}

/// TMDB release types, in its numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseKind {
    Premiere = 1,
    Limited = 2,
    Theatrical = 3,
    Digital = 4,
    Physical = 5,
    Tv = 6,
}

impl ReleaseKind {
    fn from(n: u8) -> Option<Self> {
        use ReleaseKind::*;
        Some(match n {
            1 => Premiere,
            2 => Limited,
            3 => Theatrical,
            4 => Digital,
            5 => Physical,
            6 => Tv,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Release {
    pub country: String,
    pub kind: ReleaseKind,
    pub date: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Title {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub original_language: String,
    pub date: Option<String>,
    pub imdb: Option<String>,
    pub tvdb: Option<u64>,
    pub runtime: Option<u32>,
    pub status: String,
    /// Movies only.
    pub releases: Vec<Release>,
    /// Series only: season numbers, 0 for specials.
    pub seasons: Vec<u32>,
    pub next_episode: Option<(u32, u32, String)>,
}

#[derive(Deserialize)]
struct Find {
    movie_results: Vec<Id>,
    tv_results: Vec<Id>,
}

#[derive(Deserialize)]
struct Id {
    id: u64,
}

#[derive(Deserialize)]
struct Search {
    results: Vec<Id>,
}

#[derive(Deserialize)]
struct Details {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    original_language: String,
    release_date: Option<String>,
    first_air_date: Option<String>,
    runtime: Option<u32>,
    #[serde(default)]
    episode_run_time: Vec<u32>,
    status: Option<String>,
    #[serde(default)]
    seasons: Vec<SeasonSummary>,
    next_episode_to_air: Option<Ep>,
    external_ids: Option<ExternalIds>,
    release_dates: Option<ReleaseDates>,
}

#[derive(Deserialize)]
struct SeasonSummary {
    season_number: u32,
}

#[derive(Deserialize)]
struct ExternalIds {
    imdb_id: Option<String>,
    tvdb_id: Option<u64>,
}

#[derive(Deserialize)]
struct ReleaseDates {
    results: Vec<CountryReleases>,
}

#[derive(Deserialize)]
struct CountryReleases {
    iso_3166_1: String,
    release_dates: Vec<RawRelease>,
}

#[derive(Deserialize)]
struct RawRelease {
    release_date: String,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
struct Season {
    episodes: Vec<Ep>,
}

#[derive(Deserialize)]
struct Ep {
    season_number: u32,
    episode_number: u32,
    #[serde(default)]
    name: String,
    air_date: Option<String>,
}

impl<'a> Tmdb<'a> {
    pub fn new(http: &'a Http, key: String) -> Self {
        Self { http, key }
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let mut request = self.http.client().get(format!("{BASE}{path}")).query(query);
        // Read access tokens are JWTs; v3 keys are 32 hex digits.
        request = if self.key.starts_with("eyJ") {
            request.bearer_auth(&self.key)
        } else {
            request.query(&[("api_key", &self.key)])
        };
        self.http.json(NAME, request)
    }

    /// Resolve an IMDb ID to a TMDB ID.
    pub fn find(&self, imdb: &str, kind: Kind) -> Result<Option<u64>> {
        let found: Find = self.get(&format!("/find/{imdb}"), &[("external_source", "imdb_id")])?;
        let results = match kind {
            Kind::Movie => found.movie_results,
            Kind::Series => found.tv_results,
        };
        Ok(results.first().map(|r| r.id))
    }

    pub fn search(&self, kind: Kind, query: &str, year: Option<i32>) -> Result<Option<u64>> {
        let year = year.map(|y| y.to_string()).unwrap_or_default();
        let (path, year_key) = match kind {
            Kind::Movie => ("/search/movie", "year"),
            Kind::Series => ("/search/tv", "first_air_date_year"),
        };
        let found: Search = self.get(path, &[("query", query), (year_key, &year)])?;
        Ok(found.results.first().map(|r| r.id))
    }

    pub fn details(&self, kind: Kind, id: u64) -> Result<Title> {
        let d: Details = match kind {
            Kind::Movie => self.get(
                &format!("/movie/{id}"),
                &[("append_to_response", "external_ids,release_dates")],
            )?,
            Kind::Series => self.get(
                &format!("/tv/{id}"),
                &[("append_to_response", "external_ids")],
            )?,
        };
        Ok(convert(kind, d))
    }

    /// Episodes of one season. Season 0 holds specials.
    pub fn season(&self, id: u64, season: u32) -> Result<Vec<Episode>> {
        let s: Season = self.get(&format!("/tv/{id}/season/{season}"), &[])?;
        Ok(s.episodes
            .into_iter()
            .map(|e| Episode {
                season: e.season_number,
                number: Some(e.episode_number),
                name: e.name,
                date: e.air_date.and_then(|d| d.parse().ok()),
                stamp: None,
                special: e.season_number == 0,
            })
            .collect())
    }
}

fn convert(kind: Kind, d: Details) -> Title {
    let mut releases: Vec<Release> = d
        .release_dates
        .map(|r| r.results)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|c| {
            let country = c.iso_3166_1;
            c.release_dates.into_iter().filter_map(move |r| {
                Some(Release {
                    country: country.clone(),
                    kind: ReleaseKind::from(r.kind)?,
                    date: r.release_date.get(..10)?.to_owned(),
                    note: r.note,
                })
            })
        })
        .collect();
    releases.sort_by(|a, b| a.date.cmp(&b.date));
    Title {
        id: d.id,
        kind,
        name: d.title.or(d.name).unwrap_or_default(),
        original_language: d.original_language,
        date: d
            .release_date
            .or(d.first_air_date)
            .filter(|d| !d.is_empty()),
        imdb: d
            .external_ids
            .as_ref()
            .and_then(|e| e.imdb_id.clone())
            .filter(|i| !i.is_empty()),
        tvdb: d.external_ids.and_then(|e| e.tvdb_id),
        runtime: d
            .runtime
            .or(d.episode_run_time.first().copied())
            .filter(|&r| r > 0),
        status: d.status.unwrap_or_default(),
        releases,
        seasons: d.seasons.iter().map(|s| s.season_number).collect(),
        next_episode: d.next_episode_to_air.map(|e| {
            (
                e.season_number,
                e.episode_number,
                e.air_date.unwrap_or_default(),
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_fixture() {
        let d: Details =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-movie.json")).unwrap();
        let t = convert(Kind::Movie, d);
        assert_eq!(
            (t.id, t.imdb.as_deref(), t.runtime),
            (1, Some("tt0000001"), Some(151))
        );
        // Sorted by date, unknown release types dropped, dates cut to days.
        let releases: Vec<_> = t
            .releases
            .iter()
            .map(|r| (r.country.as_str(), r.kind, r.date.as_str()))
            .collect();
        assert_eq!(
            releases,
            vec![
                ("FR", ReleaseKind::Premiere, "2023-05-21"),
                ("FR", ReleaseKind::Theatrical, "2023-08-23"),
                ("US", ReleaseKind::Limited, "2023-10-13"),
                ("US", ReleaseKind::Digital, "2023-12-22"),
            ]
        );
    }

    #[test]
    fn season_fixture() {
        let s: Season =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-season.json")).unwrap();
        assert!(s.episodes.iter().all(|e| e.season_number == 0));
        assert!(s.episodes[1].air_date.is_none());
    }
}
