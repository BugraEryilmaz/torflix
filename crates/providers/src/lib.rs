//! Provider adapters. Each adapter calls one free provider directly and
//! normalizes its answer: TMDB and TVmaze for metadata and schedules, the
//! Internet Archive and PeerTube for torrent sources, OpenSubtitles and
//! SubDL for subtitles, and a Torznab endpoint or RSS feed the user brings.
//! `meta` builds catalog records from TMDB and TVmaze, and `search` queries
//! every enabled source provider at once. Keys are passed in by the caller
//! and never logged.
pub mod archive;
pub mod catalog;
pub mod matching;
pub mod meta;
pub mod metainfo;
pub mod opensubtitles;
pub mod peertube;
pub mod search;
pub mod subdl;
pub mod subtitles;
pub mod tmdb;
pub mod torznab;
pub mod tvmaze;

use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::de::DeserializeOwned;

pub const USER_AGENT: &str = concat!("Torflix v", env!("CARGO_PKG_VERSION"));

/// How long a call may take unless the request sets its own limit.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// How a provider call failed, in the terms the app needs to react to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Missing, wrong or revoked key.
    Unauthorized,
    /// Too many requests. Retry after the given number of seconds if known.
    RateLimited(Option<u64>),
    NotFound,
    /// Any other HTTP status.
    Status(u16),
    /// No HTTP response: DNS, TLS or connection.
    Network(String),
    /// No complete response within this limit.
    Timeout(Duration),
    /// A response the adapter could not read.
    Parse(String),
}

#[derive(Debug, Clone)]
pub struct Error {
    pub provider: &'static str,
    pub failure: Failure,
    /// The start of the response body, for the report. Never contains keys.
    pub body: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.failure {
            Failure::Unauthorized => write!(f, "{}: unauthorized", self.provider)?,
            Failure::RateLimited(Some(s)) => {
                write!(f, "{}: rate limited, retry in {s} s", self.provider)?
            }
            Failure::RateLimited(None) => write!(f, "{}: rate limited", self.provider)?,
            Failure::NotFound => write!(f, "{}: not found", self.provider)?,
            Failure::Status(s) => write!(f, "{}: HTTP {s}", self.provider)?,
            Failure::Network(e) => write!(f, "{}: network error: {e}", self.provider)?,
            Failure::Timeout(limit) => write!(
                f,
                "{}: no answer within {} s",
                self.provider,
                limit.as_secs()
            )?,
            Failure::Parse(e) => write!(f, "{}: unreadable response: {e}", self.provider)?,
        }
        if !self.body.is_empty() {
            write!(f, " ({})", self.body)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// One HTTP call, for the report. The query string is never kept because
/// TMDB and SubDL accept keys there.
#[derive(Debug, Clone)]
pub struct Call {
    pub provider: &'static str,
    pub path: String,
    pub status: Option<u16>,
    pub elapsed: Duration,
    /// Remaining-quota headers, as sent.
    pub quota: Option<String>,
}

/// The report keeps this many of the latest calls, so a long-running app
/// does not grow the list without end.
const CALLS_KEPT: usize = 4096;

/// A blocking HTTP client that records every call and classifies failures.
pub struct Http {
    client: Client,
    /// The latest calls, at most `CALLS_KEPT`, and how many were made.
    calls: Mutex<(std::collections::VecDeque<Call>, usize)>,
    /// Write each response body here, numbered, for picking test fixtures.
    save: Option<PathBuf>,
    /// OpenSubtitles session tokens and API hosts by user name, so a login
    /// is reused for as long as this client lives.
    pub(crate) sessions: Mutex<std::collections::HashMap<String, (String, String)>>,
}

impl Http {
    pub fn new(save: Option<PathBuf>) -> anyhow::Result<Self> {
        if let Some(dir) = &save {
            std::fs::create_dir_all(dir)?;
        }
        Ok(Self {
            client: Client::builder()
                .user_agent(USER_AGENT)
                .timeout(TIMEOUT)
                // A torrent link may redirect to a magnet, which the caller
                // reads from the redirect itself.
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if !matches!(attempt.url().scheme(), "http" | "https") {
                        attempt.stop()
                    } else if attempt.previous().len() > 10 {
                        attempt.error("too many redirects")
                    } else {
                        attempt.follow()
                    }
                }))
                .build()?,
            calls: Mutex::default(),
            save,
            sessions: Mutex::default(),
        })
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// The latest calls, oldest first.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().0.iter().cloned().collect()
    }

    /// Record a call and return its number, counting from 1.
    fn record(&self, call: Call) -> usize {
        let mut calls = self.calls.lock().unwrap();
        if calls.0.len() == CALLS_KEPT {
            calls.0.pop_front();
        }
        calls.0.push_back(call);
        calls.1 += 1;
        calls.1
    }

    /// Send a request and return the body of a successful response. A rate
    /// limited request is retried twice after the wait the provider asks for,
    /// capped at 10 s.
    pub fn send(&self, provider: &'static str, request: RequestBuilder) -> Result<Vec<u8>> {
        classify(provider, self.send_reply(provider, request, u64::MAX)?)
    }

    /// Send a request, retrying a 429 like `send`, and return any HTTP
    /// response unjudged, for adapters that read error bodies themselves.
    pub(crate) fn send_reply(
        &self,
        provider: &'static str,
        request: RequestBuilder,
        max: u64,
    ) -> Result<Reply> {
        let mut request = request;
        let mut attempt = 0;
        loop {
            let retry = request.try_clone();
            let reply = self.exchange(provider, request, max)?;
            match retry {
                Some(retry) if reply.status == 429 && attempt < 2 => {
                    attempt += 1;
                    let wait = reply.retry_after.unwrap_or(2).clamp(1, 10);
                    std::thread::sleep(Duration::from_secs(wait));
                    request = retry;
                }
                _ => return Ok(reply),
            }
        }
    }

    /// Send a request whose body may not exceed `max` bytes, and return the
    /// body of a successful response. The URL never appears in errors.
    pub fn send_capped(
        &self,
        provider: &'static str,
        request: RequestBuilder,
        max: u64,
    ) -> Result<Vec<u8>> {
        let reply = self.exchange(provider, request, max)?;
        classify(provider, reply)
    }

    /// Send a conditional request. `Ok(None)` means 304 Not Modified;
    /// otherwise the body, the new ETag and the new Last-Modified.
    pub fn send_conditional(
        &self,
        provider: &'static str,
        request: RequestBuilder,
    ) -> Result<Option<Conditional>> {
        let reply = self.exchange(provider, request, u64::MAX)?;
        if reply.status == 304 {
            return Ok(None);
        }
        let (etag, modified) = (reply.etag.clone(), reply.modified.clone());
        let body = classify(provider, reply)?;
        Ok(Some(Conditional {
            body,
            etag,
            modified,
        }))
    }

    /// Execute one request and record it. Fails only without a response,
    /// or with a body over `max` bytes.
    pub(crate) fn exchange(
        &self,
        provider: &'static str,
        request: RequestBuilder,
        max: u64,
    ) -> Result<Reply> {
        let error = |failure, body: String| Error {
            provider,
            failure,
            body,
        };
        let request = request
            .build()
            .map_err(|e| error(Failure::Network(e.without_url().to_string()), String::new()))?;
        let path = format!(
            "{}{}",
            request.url().host_str().unwrap_or_default(),
            request.url().path()
        );
        let limit = request.timeout().copied().unwrap_or(TIMEOUT);
        let start = Instant::now();
        let result = self.client.execute(request);
        let mut call = Call {
            provider,
            path: path.clone(),
            status: None,
            elapsed: start.elapsed(),
            quota: None,
        };
        let response = match result {
            Ok(response) => response,
            Err(e) => {
                self.record(call);
                let failure = if e.is_timeout() {
                    Failure::Timeout(limit)
                } else {
                    Failure::Network(e.without_url().to_string())
                };
                return Err(error(failure, String::new()));
            }
        };
        let status = response.status().as_u16();
        call.status = Some(status);
        call.quota = quota(&response);
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().to_owned())
        };
        let retry_after = header("retry-after").and_then(|v| v.parse().ok());
        let etag = header("etag");
        let modified = header("last-modified");
        let location = header("location");
        let too_large = || {
            error(
                Failure::Parse(format!("the response is larger than {max} bytes")),
                String::new(),
            )
        };
        if response.content_length().is_some_and(|len| len > max) {
            call.elapsed = start.elapsed();
            self.record(call);
            return Err(too_large());
        }
        let mut body = Vec::new();
        let read = std::io::Read::read_to_end(
            &mut std::io::Read::take(response, max.saturating_add(1)),
            &mut body,
        );
        call.elapsed = start.elapsed();
        let index = self.record(call);
        read.map_err(|e| {
            let failure = if e.kind() == std::io::ErrorKind::TimedOut {
                Failure::Timeout(limit)
            } else {
                Failure::Network(e.to_string())
            };
            error(failure, String::new())
        })?;
        if body.len() as u64 > max {
            return Err(too_large());
        }
        // A login response carries a session token, so it is never saved.
        if let Some(dir) = self.save.as_ref().filter(|_| !path.ends_with("/login")) {
            let _ = std::fs::write(
                dir.join(format!("{index:04}-{provider}-{status}.body")),
                &body,
            );
        }
        Ok(Reply {
            status,
            body,
            retry_after,
            etag,
            modified,
            location,
        })
    }

    pub fn json<T: DeserializeOwned>(
        &self,
        provider: &'static str,
        request: RequestBuilder,
    ) -> Result<T> {
        let body = self.send(provider, request)?;
        parse(provider, &body)
    }
}

/// A response as received, before its status is judged.
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
    pub(crate) retry_after: Option<u64>,
    etag: Option<String>,
    modified: Option<String>,
    pub(crate) location: Option<String>,
}

/// A changed response to a conditional request.
pub struct Conditional {
    pub body: Vec<u8>,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

pub(crate) fn classify(provider: &'static str, reply: Reply) -> Result<Vec<u8>> {
    let failure = match reply.status {
        200..=299 => return Ok(reply.body),
        401 | 403 => Failure::Unauthorized,
        404 => Failure::NotFound,
        429 => Failure::RateLimited(reply.retry_after),
        s => Failure::Status(s),
    };
    Err(Error {
        provider,
        failure,
        body: excerpt(&reply.body),
    })
}

pub fn parse<T: DeserializeOwned>(provider: &'static str, body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Error {
        provider,
        failure: Failure::Parse(e.to_string()),
        body: excerpt(body),
    })
}

fn quota(response: &Response) -> Option<String> {
    let parts: Vec<String> = response
        .headers()
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            name.contains("ratelimit") || name.contains("rate-limit")
        })
        .filter_map(|(name, value)| Some(format!("{}={}", name.as_str(), value.to_str().ok()?)))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

pub(crate) fn excerpt(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    match text.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Series,
}

/// One episode as a schedule provider lists it.
#[derive(Debug, Clone)]
pub struct Episode {
    pub season: u32,
    /// None for TVmaze specials, which have no number.
    pub number: Option<u32>,
    pub name: String,
    /// The local broadcast or release date.
    pub date: Option<jiff::civil::Date>,
    /// The exact broadcast time, when the provider has one.
    pub stamp: Option<jiff::Timestamp>,
    pub special: bool,
}

/// A torrent found by a search provider. Finding one says nothing yet about
/// whether a peer will serve it.
#[derive(Debug, Clone)]
pub struct Source {
    pub provider: &'static str,
    /// archive.org or the PeerTube instance host.
    pub host: String,
    pub title: String,
    pub page: String,
    pub torrent: String,
    /// The video file to play inside the torrent.
    pub file: String,
    pub size: Option<u64>,
    pub height: Option<u32>,
    pub seconds: Option<u32>,
    pub language: Option<String>,
    /// When the source was published, as opposed to when the title aired.
    pub published: Option<String>,
    /// The licence the uploader declared, if any. An upload without one may
    /// still be in the public domain, or may be an unlicensed copy.
    pub license: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Subtitle {
    pub provider: &'static str,
    /// Lowercase ISO 639-1 where the provider gives one.
    pub language: String,
    pub release: String,
    pub hearing_impaired: bool,
    pub forced: bool,
    pub downloads: Option<u64>,
    /// file_id for OpenSubtitles, a download path for SubDL.
    pub id: String,
    /// Frames per second of the video it was timed for, when listed.
    pub fps: Option<f64>,
    /// The subtitle file's name (OpenSubtitles) or archive name (SubDL).
    pub file_name: Option<String>,
}
