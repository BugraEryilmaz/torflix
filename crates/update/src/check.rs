//! Asking GitHub for the latest stable release and choosing its package for
//! this computer.

use std::io::Read;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::manifest::{self, Asset, MANIFEST, MAX_MANIFEST, SIGNATURE, TrustedKey};
use crate::{Error, Result, Target};

/// Where releases come from.
#[derive(Clone, Debug)]
pub struct Source {
    /// `https://api.github.com`, or a test server.
    pub api: String,
    /// `owner/name`.
    pub repo: String,
}

/// A verified newer release with a package for this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub version: String,
    /// The release notes, shown as text. Never acted on.
    pub notes: String,
    pub asset: Asset,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    UpToDate,
    /// The latest release has not changed since the ETag given.
    Unchanged,
    Available(Box<Available>),
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

pub fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("Torflix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| Error::Offline(e.to_string()))
}

fn offline(e: reqwest::Error) -> Error {
    Error::Offline(e.without_url().to_string())
}

/// GitHub's wait, from `Retry-After` or the rate limit reset time.
fn rate_limited(response: &Response) -> Option<u64> {
    let headers = response.headers();
    let number = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
    };
    if let Some(seconds) = number("retry-after") {
        return Some(seconds);
    }
    if number("x-ratelimit-remaining") == Some(0) {
        let now = crate::now_ms() as u64 / 1000;
        return Some(
            number("x-ratelimit-reset").map_or(60, |reset| reset.saturating_sub(now).max(1)),
        );
    }
    (response.status() == StatusCode::TOO_MANY_REQUESTS).then_some(60)
}

fn checked(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    if matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
    ) && let Some(seconds) = rate_limited(&response)
    {
        return Err(Error::RateLimited(seconds));
    }
    Err(Error::Offline(format!("GitHub answered {status}")))
}

/// A small release file, at most [`MAX_MANIFEST`] bytes.
fn small(http: &Client, url: &str) -> Result<Vec<u8>> {
    let response = checked(
        http.get(url)
            .timeout(Duration::from_secs(60))
            .send()
            .map_err(offline)?,
    )?;
    let mut bytes = Vec::new();
    response
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Offline(e.to_string()))?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(Error::Rejected(format!("{url} is too large")));
    }
    Ok(bytes)
}

/// Check for a newer stable release than `current`. `etag` is the one
/// returned last time; versions in `skip` failed here before and are not
/// offered again. Returns the result and the ETag to send next time.
pub fn check(
    http: &Client,
    source: &Source,
    current: &Version,
    target: &Target,
    keys: &[TrustedKey],
    etag: Option<&str>,
    skip: &[String],
) -> Result<(Checked, Option<String>)> {
    if keys.is_empty() {
        return Err(Error::Rejected(
            "this build has no update key, so it cannot verify releases".into(),
        ));
    }
    let url = format!(
        "{}/repos/{}/releases/latest",
        source.api.trim_end_matches('/'),
        source.repo
    );
    let mut request = http
        .get(&url)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(Duration::from_secs(30));
    if let Some(etag) = etag {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    let response = checked(request.send().map_err(offline)?)?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok((Checked::Unchanged, etag.map(str::to_owned)));
    }
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let release: Release = response
        .json()
        .map_err(|e| Error::Offline(format!("an unreadable answer: {}", e.without_url())))?;
    Ok((choose(http, release, current, target, keys, skip)?, etag))
}

fn choose(
    http: &Client,
    release: Release,
    current: &Version,
    target: &Target,
    keys: &[TrustedKey],
    skip: &[String],
) -> Result<Checked> {
    let Some(version) = release
        .tag_name
        .strip_prefix('v')
        .and_then(|v| Version::parse(v).ok())
    else {
        return Err(Error::Rejected(format!(
            "{} is not a version tag",
            release.tag_name
        )));
    };
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return Ok(Checked::UpToDate);
    }
    if version <= *current || skip.contains(&version.to_string()) {
        return Ok(Checked::UpToDate);
    }
    let find = |name: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| Error::Rejected(format!("the release has no {name}")))
    };
    let manifest_bytes = small(http, &find(MANIFEST)?.browser_download_url)?;
    let signature = small(http, &find(SIGNATURE)?.browser_download_url)?;
    let signature = String::from_utf8(signature)
        .map_err(|_| Error::Rejected("the signature is malformed".into()))?;
    let manifest = manifest::verify(&manifest_bytes, &signature, keys)?;
    if manifest.version != version.to_string() {
        return Err(Error::Rejected(format!(
            "the manifest is for {} but the release is {version}",
            manifest.version
        )));
    }
    let mut fitting = manifest.assets.into_iter().filter(|a| a.fits(target));
    let (Some(asset), None) = (fitting.next(), fitting.next()) else {
        return Err(Error::Rejected(format!(
            "it has no single package for {} {}",
            target.os, target.arch
        )));
    };
    if asset.name.contains(['/', '\\']) || asset.name.starts_with('.') {
        return Err(Error::Rejected(format!(
            "{} is not a file name",
            asset.name
        )));
    }
    let published = find(&asset.name)?;
    if published.size != asset.size {
        return Err(Error::Rejected(format!(
            "{} is {} bytes but the manifest says {}",
            asset.name, published.size, asset.size
        )));
    }
    Ok(Checked::Available(Box::new(Available {
        version: version.to_string(),
        notes: release.body.unwrap_or_default(),
        url: published.browser_download_url.clone(),
        asset,
    })))
}
