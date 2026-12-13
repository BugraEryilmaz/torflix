//! OpenSubtitles REST API. Search needs the application's API key and a
//! named user agent. Downloads count against the viewer's own account after
//! a login, or against the IP address without one.
use serde::Deserialize;

use crate::{Error, Failure, Http, Result, Subtitle, USER_AGENT};

const BASE: &str = "https://api.opensubtitles.com/api/v1";
pub const NAME: &str = "opensubtitles";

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
    #[serde(default)]
    fps: Option<f64>,
}

#[derive(Deserialize)]
struct File {
    file_id: u64,
    #[serde(default)]
    file_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Download {
    pub link: String,
    pub file_name: Option<String>,
    pub remaining: i64,
    pub reset_time_utc: Option<String>,
}

/// A download answer, read leniently: a refused download carries a message
/// and the reset time instead of a link.
#[derive(Deserialize, Default)]
struct DownloadReply {
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    remaining: Option<i64>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    reset_time: Option<String>,
    #[serde(default)]
    reset_time_utc: Option<String>,
}

impl<'a> OpenSubtitles<'a> {
    pub fn new(http: &'a Http, key: String) -> Self {
        Self {
            http,
            key,
            session: None,
        }
    }

    /// Reuse a session token and API host from an earlier login.
    pub fn with_session(http: &'a Http, key: String, session: Option<(String, String)>) -> Self {
        Self { http, key, session }
    }

    /// The session token and API host after a login.
    pub fn session(&self) -> Option<&(String, String)> {
        self.session.as_ref()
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

    /// Request a download link. Each call spends one download. An exhausted
    /// daily allowance is `RateLimited` with the seconds until it resets.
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
        let reply = self.http.send_reply(NAME, request, 1 << 20)?;
        read_download(
            reply.status,
            &reply.body,
            reply.retry_after,
            jiff::Timestamp::now(),
        )
    }
}

/// Judge a download answer. OpenSubtitles refuses a download over the daily
/// allowance with 406, or with a negative `remaining` and a message saying
/// how many downloads are allowed.
fn read_download(
    status: u16,
    body: &[u8],
    retry_after: Option<u64>,
    now: jiff::Timestamp,
) -> Result<Download> {
    let error = |failure| Error {
        provider: NAME,
        failure,
        body: crate::excerpt(body),
    };
    let reply: Option<DownloadReply> = serde_json::from_slice(body).ok();
    let exhausted = |r: &DownloadReply| {
        r.remaining.is_some_and(|n| n < 0)
            || r.message
                .as_deref()
                .is_some_and(|m| m.to_lowercase().contains("allowed"))
    };
    match status {
        200..=299 => {
            let Some(reply) = reply else {
                return Err(error(Failure::Parse("not a download answer".into())));
            };
            match reply.link.as_deref() {
                Some(link) if !link.is_empty() && !exhausted(&reply) => Ok(Download {
                    link: link.to_owned(),
                    file_name: reply.file_name,
                    remaining: reply.remaining.unwrap_or(0),
                    reset_time_utc: reply.reset_time_utc,
                }),
                _ if exhausted(&reply) => {
                    Err(error(Failure::RateLimited(until_reset(&reply, now))))
                }
                _ => Err(error(Failure::Parse("no download link".into()))),
            }
        }
        406 => Err(error(Failure::RateLimited(
            reply.as_ref().and_then(|r| until_reset(r, now)),
        ))),
        401 | 403 => Err(error(Failure::Unauthorized)),
        404 => Err(error(Failure::NotFound)),
        429 => Err(error(Failure::RateLimited(retry_after))),
        s => Err(error(Failure::Status(s))),
    }
}

/// Seconds until the allowance resets: from `reset_time_utc`, or else from
/// a `reset_time` such as "07 hours and 34 minutes".
fn until_reset(reply: &DownloadReply, now: jiff::Timestamp) -> Option<u64> {
    if let Some(at) = reply
        .reset_time_utc
        .as_deref()
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
    {
        return Some(at.as_second().saturating_sub(now.as_second()).max(0) as u64);
    }
    let text = reply.reset_time.as_deref()?.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut seconds = 0u64;
    let mut found = false;
    for pair in words.windows(2) {
        let Ok(n) = pair[0].parse::<u64>() else {
            continue;
        };
        let unit = match pair[1].trim_end_matches(',') {
            u if u.starts_with("hour") => 3600,
            u if u.starts_with("minute") => 60,
            u if u.starts_with("second") => 1,
            _ => continue,
        };
        seconds += n * unit;
        found = true;
    }
    found.then_some(seconds)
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
                fps: a.fps.filter(|f| *f > 0.0),
                file_name: a.files.first()?.file_name.clone(),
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
        assert_eq!(subs[0].fps, Some(23.976));
        assert_eq!(subs[0].file_name.as_deref(), Some("fixture.en.srt"));
    }

    #[test]
    fn download_answers() {
        let now: jiff::Timestamp = "2026-12-12T20:00:00Z".parse().unwrap();
        let ok = read_download(
            200,
            br#"{"link":"https://example.invalid/f.srt","file_name":"f.srt","requests":1,"remaining":19,"message":"ok","reset_time":"4 hours","reset_time_utc":"2026-12-13T00:00:00.000Z"}"#,
            None,
            now,
        )
        .unwrap();
        assert_eq!(ok.remaining, 19);
        assert_eq!(ok.file_name.as_deref(), Some("f.srt"));
        // The allowance is spent: 406 with the reset time.
        let spent = read_download(
            406,
            br#"{"requests":21,"remaining":-1,"message":"You have downloaded your allowed 20 subtitles for 24h.Your quota will be renewed in 04 hours and 00 minutes (2026-12-13 00:00:00 UTC) ","reset_time":"04 hours and 00 minutes","reset_time_utc":"2026-12-13T00:00:00.000Z"}"#,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(spent.failure, Failure::RateLimited(Some(4 * 3600)));
        // Only the spoken reset time.
        let spoken = read_download(
            200,
            br#"{"remaining":-1,"message":"You have downloaded your allowed 5 subtitles","reset_time":"07 hours and 34 minutes"}"#,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(
            spoken.failure,
            Failure::RateLimited(Some(7 * 3600 + 34 * 60))
        );
        // No reset time at all.
        assert_eq!(
            read_download(406, b"Not Acceptable", None, now)
                .unwrap_err()
                .failure,
            Failure::RateLimited(None)
        );
        assert_eq!(
            read_download(401, b"{}", None, now).unwrap_err().failure,
            Failure::Unauthorized
        );
        assert_eq!(
            read_download(429, b"", Some(1), now).unwrap_err().failure,
            Failure::RateLimited(Some(1))
        );
    }
}
