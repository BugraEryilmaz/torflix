//! PeerTube: search one instance's own videos, then read each video's
//! torrent files. Each resolution has its own torrent. No key.
use serde::Deserialize;

use crate::{Http, Result, Source};

const NAME: &str = "peertube";

pub struct PeerTube<'a> {
    http: &'a Http,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Hit {
    pub uuid: String,
    pub name: String,
    pub duration: u32,
    #[serde(rename = "isLive", default)]
    pub live: bool,
    channel: Option<Channel>,
}

#[derive(Debug, Clone, Deserialize)]
struct Channel {
    host: String,
}

impl Hit {
    /// The instance that hosts the video, as an index reports it.
    pub fn host(&self) -> Option<&str> {
        Some(&self.channel.as_ref()?.host)
    }
}

#[derive(Deserialize)]
struct Search {
    total: u64,
    data: Vec<Hit>,
}

#[derive(Deserialize)]
struct Video {
    name: String,
    duration: u32,
    #[serde(rename = "publishedAt")]
    published: Option<String>,
    language: Option<Label>,
    licence: Option<Licence>,
    #[serde(default)]
    files: Vec<VideoFile>,
    #[serde(rename = "streamingPlaylists", default)]
    playlists: Vec<Playlist>,
}

#[derive(Deserialize)]
struct Label {
    id: Option<String>,
}

/// PeerTube numbers its licences. Unset is `{id: null, label: "Unknown"}`.
#[derive(Deserialize)]
struct Licence {
    id: Option<u32>,
    label: String,
}

#[derive(Deserialize)]
struct Playlist {
    #[serde(default)]
    files: Vec<VideoFile>,
}

#[derive(Deserialize)]
struct VideoFile {
    resolution: Resolution,
    size: Option<u64>,
    #[serde(rename = "torrentUrl")]
    torrent: Option<String>,
}

#[derive(Deserialize)]
struct Resolution {
    id: u32,
}

impl<'a> PeerTube<'a> {
    pub fn new(http: &'a Http) -> Self {
        Self { http }
    }

    /// Videos hosted on `host` itself, not federated copies.
    pub fn search(&self, host: &str, query: &str, count: u32) -> Result<(u64, Vec<Hit>)> {
        let request = self
            .http
            .client()
            .get(format!("https://{host}/api/v1/search/videos"))
            .query(&[
                ("search", query),
                ("count", &count.to_string()),
                ("searchTarget", "local"),
            ]);
        let found: Search = self.http.json(NAME, request)?;
        Ok((found.total, found.data))
    }

    /// Videos from many instances, through a search index such as
    /// search.joinpeertube.org. Each hit names its host.
    pub fn search_index(&self, index: &str, query: &str, count: u32) -> Result<(u64, Vec<Hit>)> {
        let request = self
            .http
            .client()
            .get(format!("https://{index}/api/v1/search/videos"))
            .query(&[("search", query), ("count", &count.to_string())]);
        let found: Search = self.http.json(NAME, request)?;
        Ok((found.total, found.data))
    }

    /// One source per resolution that has a torrent, highest first. Web
    /// video files come before HLS fragments of the same resolution.
    pub fn sources(&self, host: &str, uuid: &str) -> Result<Vec<Source>> {
        let body = self.http.send(
            NAME,
            self.http
                .client()
                .get(format!("https://{host}/api/v1/videos/{uuid}")),
        )?;
        sources_from(host, uuid, &body)
    }
}

/// The torrent sources in a video record.
pub(crate) fn sources_from(host: &str, uuid: &str, body: &[u8]) -> Result<Vec<Source>> {
    Ok(convert(host, uuid, crate::parse(NAME, body)?))
}

fn convert(host: &str, uuid: &str, video: Video) -> Vec<Source> {
    let mut sources: Vec<Source> = video
        .files
        .iter()
        .chain(video.playlists.iter().flat_map(|p| &p.files))
        .filter(|f| f.resolution.id > 0)
        .filter_map(|f| {
            Some(Source {
                provider: NAME,
                host: host.to_owned(),
                title: video.name.clone(),
                page: format!("https://{host}/w/{uuid}"),
                torrent: f.torrent.clone()?,
                // The torrent names its file after the video title, not
                // the file URL. The caller reads the name from the torrent.
                file: String::new(),
                size: f.size,
                height: Some(f.resolution.id),
                seconds: Some(video.duration),
                language: video.language.as_ref().and_then(|l| l.id.clone()),
                published: video.published.clone(),
                license: video
                    .licence
                    .as_ref()
                    .filter(|l| l.id.is_some())
                    .map(|l| l.label.clone()),
            })
        })
        .collect();
    sources.sort_by_key(|s| std::cmp::Reverse(s.height));
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_fixture() {
        let video: Video = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/peertube-video.json"),
        )
        .unwrap();
        let sources = convert("video.blender.org", "x", video);
        assert!(!sources.is_empty());
        assert!(sources.windows(2).all(|w| w[0].height >= w[1].height));
        assert!(sources.iter().all(|s| s.torrent.ends_with(".torrent")));
    }

    #[test]
    fn search_fixture() {
        let found: Search = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/peertube-search.json"),
        )
        .unwrap();
        assert!(found.total >= found.data.len() as u64);
    }
}
