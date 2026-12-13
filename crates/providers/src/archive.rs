//! Internet Archive: advanced search for film items, then each item's file
//! list. Every item has one `_archive.torrent` covering all its files. No key.
use serde::Deserialize;
use serde_json::Value;

use crate::matching::words;
use crate::{Http, Result, Source};

const NAME: &str = "archive";
const VIDEO: &[&str] = &[
    "mp4", "mkv", "m4v", "webm", "mov", "avi", "mpeg", "mpg", "ogv",
];

pub struct Archive<'a> {
    http: &'a Http,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub identifier: String,
    #[serde(default, deserialize_with = "text")]
    pub title: String,
    #[serde(default, deserialize_with = "text")]
    pub year: String,
    pub downloads: Option<u64>,
}

/// Archive fields can be a string, a number or a list of strings.
fn text<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(flat(&Value::deserialize(d)?))
}

fn flat(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(flat).collect::<Vec<_>>().join("; "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    response: Docs,
}

#[derive(Deserialize)]
struct Docs {
    docs: Vec<Item>,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    metadata: serde_json::Map<String, Value>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    name: String,
    #[serde(default)]
    source: String,
    #[serde(default, deserialize_with = "text")]
    size: String,
    #[serde(default, deserialize_with = "text")]
    height: String,
    #[serde(default, deserialize_with = "text")]
    length: String,
}

/// Seconds from "5743.21", "95:43" or "1:35:43".
fn seconds(length: &str) -> Option<u32> {
    if length.contains(':') {
        length.split(':').try_fold(0u32, |acc, part| {
            Some(acc * 60 + part.trim().parse::<f64>().ok()? as u32)
        })
    } else {
        length.trim().parse::<f64>().ok().map(|s| s as u32)
    }
}

impl<'a> Archive<'a> {
    pub fn new(http: &'a Http) -> Self {
        Self { http }
    }

    /// Film items whose title contains the query words, most downloaded first.
    pub fn search(&self, query: &str, rows: u32) -> Result<Vec<Item>> {
        let q = format!("title:({}) AND mediatype:(movies)", words(query).join(" "));
        let rows = rows.to_string();
        let request = self
            .http
            .client()
            .get("https://archive.org/advancedsearch.php")
            .query(&[
                ("q", q.as_str()),
                ("fl[]", "identifier"),
                ("fl[]", "title"),
                ("fl[]", "year"),
                ("fl[]", "downloads"),
                ("sort[]", "downloads desc"),
                ("rows", &rows),
                ("output", "json"),
            ]);
        let found: SearchResponse = self.http.json(NAME, request)?;
        Ok(found.response.docs)
    }

    /// The item's video files as sources, largest first. All share the
    /// item's torrent, which also holds every other file of the item.
    pub fn sources(&self, item: &str) -> Result<Vec<Source>> {
        let url = format!("https://archive.org/metadata/{item}");
        let body = self.http.send(NAME, self.http.client().get(url))?;
        sources_from(item, &body)
    }
}

/// The video sources in an item's metadata response.
pub(crate) fn sources_from(item: &str, body: &[u8]) -> Result<Vec<Source>> {
    Ok(convert(item, crate::parse(NAME, body)?))
}

fn convert(item: &str, meta: Metadata) -> Vec<Source> {
    let field = |key: &str| meta.metadata.get(key).map(flat).filter(|s| !s.is_empty());
    let torrent = format!("{item}_archive.torrent");
    if !meta.files.iter().any(|f| f.name == torrent) {
        return Vec::new();
    }
    let mut sources: Vec<Source> = meta
        .files
        .iter()
        .filter(|f| {
            let ext = f.name.rsplit('.').next().unwrap_or_default().to_lowercase();
            VIDEO.contains(&ext.as_str()) && !f.name.contains(".thumbs/")
        })
        .map(|f| Source {
            provider: NAME,
            host: "archive.org".into(),
            title: field("title").unwrap_or_else(|| item.to_owned()),
            page: format!("https://archive.org/details/{item}"),
            torrent: format!("https://archive.org/download/{item}/{torrent}"),
            file: f.name.clone(),
            size: f.size.parse().ok(),
            height: f.height.parse().ok(),
            seconds: seconds(&f.length),
            language: field("language"),
            published: field("publicdate").or_else(|| field("addeddate")),
            license: field("licenseurl"),
        })
        .collect();
    // Originals before derivatives, then larger first.
    sources.sort_by_key(|s| {
        let derivative = meta
            .files
            .iter()
            .any(|f| f.name == s.file && f.source == "derivative");
        (derivative, std::cmp::Reverse(s.size.unwrap_or(0)))
    });
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        assert_eq!(seconds("5743.21"), Some(5743));
        assert_eq!(seconds("95:43"), Some(5743));
        assert_eq!(seconds("1:35:43"), Some(5743));
        assert_eq!(seconds(""), None);
    }

    #[test]
    fn metadata_fixture() {
        let meta: Metadata = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/archive-metadata.json"),
        )
        .unwrap();
        let sources = convert("Night.Of.The.Living.Dead_1080p", meta);
        assert!(!sources.is_empty());
        assert!(sources[0].torrent.ends_with("_archive.torrent"));
        assert!(sources.iter().all(|s| !s.file.contains(".thumbs/")));
    }

    #[test]
    fn search_fixture() {
        let found: SearchResponse = crate::parse(
            NAME,
            include_bytes!("../tests/fixtures/archive-search.json"),
        )
        .unwrap();
        assert!(!found.response.docs.is_empty());
    }
}
