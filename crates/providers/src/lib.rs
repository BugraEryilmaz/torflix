//! Phase 0C provider adapters. Each adapter calls one free provider directly
//! and normalizes its answer: TMDB and TVmaze for metadata and schedules,
//! the Internet Archive and PeerTube for torrent sources, OpenSubtitles and
//! SubDL for subtitles, and a Torznab endpoint or RSS feed the user brings.
//! Keys are passed in by the caller and never logged.
pub mod archive;
pub mod catalog;
pub mod matching;
pub mod metainfo;
pub mod opensubtitles;
pub mod peertube;
pub mod subdl;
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
    /// No HTTP response: DNS, TLS, connection or timeout.
    Network(String),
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

/// A blocking HTTP client that records every call and classifies failures.
pub struct Http {
    client: Client,
    calls: Mutex<Vec<Call>>,
    /// Write each response body here, numbered, for picking test fixtures.
    save: Option<PathBuf>,
}

impl Http {
    pub fn new(save: Option<PathBuf>) -> anyhow::Result<Self> {
        if let Some(dir) = &save {
            std::fs::create_dir_all(dir)?;
        }
        Ok(Self {
            client: Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(30))
                .build()?,
            calls: Mutex::default(),
            save,
        })
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    /// Send a request and return the body of a successful response. A rate
    /// limited request is retried twice after the wait the provider asks for,
    /// capped at 10 s.
    pub fn send(&self, provider: &'static str, request: RequestBuilder) -> Result<Vec<u8>> {
        let mut request = request;
        let mut attempt = 0;
        loop {
            let retry = request.try_clone();
            match self.send_once(provider, request) {
                Err(Error {
                    failure: Failure::RateLimited(wait),
                    ..
                }) if attempt < 2 && retry.is_some() => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_secs(wait.unwrap_or(2).clamp(1, 10)));
                    request = retry.unwrap();
                }
                result => return result,
            }
        }
    }

    fn send_once(&self, provider: &'static str, request: RequestBuilder) -> Result<Vec<u8>> {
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
                self.calls.lock().unwrap().push(call);
                return Err(error(
                    Failure::Network(e.without_url().to_string()),
                    String::new(),
                ));
            }
        };
        let status = response.status().as_u16();
        call.status = Some(status);
        call.quota = quota(&response);
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.trim().parse().ok());
        let body = response.bytes();
        call.elapsed = start.elapsed();
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(call);
            calls.len()
        };
        let body = body
            .map_err(|e| error(Failure::Network(e.without_url().to_string()), String::new()))?
            .to_vec();
        // A login response carries a session token, so it is never saved.
        if let Some(dir) = self.save.as_ref().filter(|_| !path.ends_with("/login")) {
            let _ = std::fs::write(
                dir.join(format!("{index:04}-{provider}-{status}.body")),
                &body,
            );
        }
        let failure = match status {
            200..=299 => return Ok(body),
            401 | 403 => Failure::Unauthorized,
            404 => Failure::NotFound,
            429 => Failure::RateLimited(retry_after),
            s => Failure::Status(s),
        };
        Err(error(failure, excerpt(&body)))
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

fn excerpt(body: &[u8]) -> String {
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
}
