//! SubDL API. Search needs an API key in the query string. Results link to
//! ZIP archives on dl.subdl.com.
use serde::Deserialize;

use crate::{Error, Failure, Http, Result, Subtitle};

pub const NAME: &str = "subdl";
pub const DOWNLOAD_BASE: &str = "https://dl.subdl.com";

pub struct SubDl<'a> {
    http: &'a Http,
    key: String,
}

pub struct Query<'a> {
    pub imdb: &'a str,
    pub episode: Option<(u32, u32)>,
    pub languages: &'a [&'a str],
}

#[derive(Deserialize)]
struct Search {
    status: bool,
    error: Option<String>,
    #[serde(default)]
    subtitles: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    release_name: String,
    #[serde(default)]
    name: Option<String>,
    language: Option<String>,
    #[serde(default)]
    lang: String,
    url: String,
    #[serde(default)]
    hi: bool,
}

impl<'a> SubDl<'a> {
    pub fn new(http: &'a Http, key: String) -> Self {
        Self { http, key }
    }

    /// An empty list when SubDL knows the title but has no subtitles, and a
    /// NotFound error when it does not know the title.
    pub fn search(&self, query: &Query) -> Result<Vec<Subtitle>> {
        let languages: Vec<String> = query.languages.iter().map(|l| l.to_uppercase()).collect();
        let mut params: Vec<(&str, String)> = vec![
            ("api_key", self.key.clone()),
            ("imdb_id", query.imdb.to_owned()),
            ("languages", languages.join(",")),
            ("subs_per_page", "30".into()),
        ];
        match query.episode {
            Some((season, episode)) => {
                params.push(("type", "tv".into()));
                params.push(("season_number", season.to_string()));
                params.push(("episode_number", episode.to_string()));
            }
            None => params.push(("type", "movie".into())),
        }
        let request = self
            .http
            .client()
            .get("https://api.subdl.com/api/v1/subtitles")
            .query(&params);
        let found: Search = self.http.json(NAME, request)?;
        convert(found)
    }

    /// Fetch a subtitle archive and check that it is a ZIP file.
    pub fn download(&self, path: &str) -> Result<usize> {
        let body = self.http.send(
            NAME,
            self.http.client().get(format!("{DOWNLOAD_BASE}{path}")),
        )?;
        if !body.starts_with(b"PK") {
            return Err(Error {
                provider: NAME,
                failure: Failure::Parse("not a ZIP archive".into()),
                body: String::new(),
            });
        }
        Ok(body.len())
    }
}

fn convert(found: Search) -> Result<Vec<Subtitle>> {
    if !found.status {
        let message = found.error.unwrap_or_default();
        let failure = if message.to_lowercase().contains("can't find")
            || message.to_lowercase().contains("not found")
        {
            Failure::NotFound
        } else {
            Failure::Status(200)
        };
        return Err(Error {
            provider: NAME,
            failure,
            body: message,
        });
    }
    Ok(found
        .subtitles
        .into_iter()
        .map(|e| Subtitle {
            provider: NAME,
            language: e.language.map(|l| l.to_lowercase()).unwrap_or(e.lang),
            forced: e.release_name.to_lowercase().contains("forced"),
            release: e.release_name,
            hearing_impaired: e.hi,
            downloads: None,
            id: e.url,
            fps: None,
            file_name: e.name.map(|n| n.trim_start_matches("SUBDL::").to_owned()),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_fixture() {
        let found: Search =
            crate::parse(NAME, include_bytes!("../tests/fixtures/subdl-search.json")).unwrap();
        let subs = convert(found).unwrap();
        assert!(!subs.is_empty());
        assert!(subs.iter().all(|s| s.id.starts_with('/')));
        assert_eq!(subs[0].file_name.as_deref(), Some("fixture-en.zip"));
    }

    #[test]
    fn unknown_title() {
        let found: Search = crate::parse(
            NAME,
            br#"{"status":false,"error":"can't find movie or tv"}"#,
        )
        .unwrap();
        assert_eq!(convert(found).unwrap_err().failure, Failure::NotFound);
    }
}
