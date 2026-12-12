//! OpenSubtitles REST API. Search needs the application's API key and a
//! named user agent. Downloads count against the viewer's own account after
//! a login, or against the IP address without one.
use serde::Deserialize;

use crate::{Http, Result, Subtitle, USER_AGENT};

const BASE: &str = "https://api.opensubtitles.com/api/v1";
const NAME: &str = "opensubtitles";

pub struct OpenSubtitles<'a> {
    http: &'a Http,
    key: String,
    /// The viewer's session token and the API host it must use.
    session: Option<(String, String)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Login {
    pub token: String,
    pub base_url: String,
    pub user: User,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub allowed_downloads: i64,
    #[serde(default)]
    pub remaining_downloads: Option<i64>,
    #[serde(default)]
    pub level: String,
}

/// What to search for. Episodes use the series IMDb ID with a season and
/// episode number.
pub struct Query<'a> {
    pub imdb: &'a str,
    pub episode: Option<(u32, u32)>,
    pub languages: &'a [&'a str],
}

#[derive(Deserialize)]
struct Search {
    data: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Attributes {
    language: Option<String>,
    download_count: Option<u64>,
    #[serde(default)]
    hearing_impaired: bool,
    #[serde(default)]
    foreign_parts_only: bool,
    #[serde(default)]
    release: String,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    file_id: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Download {
    pub link: String,
    pub remaining: i64,
    pub reset_time_utc: Option<String>,
}

impl<'a> OpenSubtitles<'a> {
    pub fn new(http: &'a Http, key: String) -> Self {
        Self {
            http,
            key,
            session: None,
        }
    }

    /// Log the viewer in. Later downloads use their account's allowance.
    pub fn login(&mut self, username: &str, password: &str) -> Result<User> {
        let request = self
            .http
            .client()
            .post(format!("{BASE}/login"))
            .header("Api-Key", &self.key)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .json(&serde_json::json!({ "username": username, "password": password }));
        let login: Login = self.http.json(NAME, request)?;
        self.session = Some((login.token, login.base_url));
        Ok(login.user)
    }

    pub fn search(&self, query: &Query) -> Result<Vec<Subtitle>> {
        // The API wants an unpadded number. It redirects requests whose
        // parameters are not sorted and lowercase, so send them that way.
        let imdb = query
            .imdb
            .trim_start_matches("tt")
            .trim_start_matches('0')
            .to_owned();
        let mut languages: Vec<String> = query.languages.iter().map(|l| l.to_lowercase()).collect();
        languages.sort();
        let mut params: Vec<(&str, String)> = vec![("languages", languages.join(","))];
        match query.episode {
            Some((season, episode)) => {
                params.push(("episode_number", episode.to_string()));
                params.push(("parent_imdb_id", imdb));
                params.push(("season_number", season.to_string()));
            }
            None => params.push(("imdb_id", imdb)),
        }
        params.sort();
        let request = self
            .http
            .client()
            .get(format!("{BASE}/subtitles"))
            .query(&params)
            .header("Api-Key", &self.key)
            .header("User-Agent", USER_AGENT);
        let found: Search = self.http.json(NAME, request)?;
        Ok(convert(found))
    }

    /// Request a download link. Each call spends one download.
    pub fn download(&self, file_id: &str) -> Result<Download> {
        let base = match &self.session {
            Some((_, host)) => format!("https://{host}/api/v1"),
            None => BASE.to_owned(),
        };
        let mut request = self
            .http
            .client()
            .post(format!("{base}/download"))
            .header("Api-Key", &self.key)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .json(&serde_json::json!({ "file_id": file_id.parse::<u64>().unwrap_or(0) }));
        if let Some((token, _)) = &self.session {
            request = request.bearer_auth(token);
        }
        self.http.json(NAME, request)
    }
}

fn convert(found: Search) -> Vec<Subtitle> {
    found
        .data
        .into_iter()
        .filter_map(|e| {
            let a = e.attributes;
            Some(Subtitle {
                provider: NAME,
                language: a.language?.to_lowercase(),
                release: a.release,
                hearing_impaired: a.hearing_impaired,
                forced: a.foreign_parts_only,
                downloads: a.download_count,
                id: a.files.first()?.file_id.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_fixture() {
        let found: Search = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/opensubtitles-search.json"),
        )
        .unwrap();
        let subs = convert(found);
        assert!(!subs.is_empty());
        assert!(
            subs.iter()
                .all(|s| !s.id.is_empty() && s.language == s.language.to_lowercase())
        );
    }
}
