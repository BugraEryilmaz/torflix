//! Read the parts of a `.torrent` that decide whether the Phase 0B engine can
//! fetch it: files, trackers and web seeds. librqbit 9.1 ignores `url-list`,
//! so a torrent served only by web seeds has no source for it.
use std::collections::BTreeMap;

use crate::{Error, Failure, Http, Result};

#[derive(Debug, Clone)]
enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    Dict(BTreeMap<&'a [u8], Value<'a>>),
}

impl<'a> Value<'a> {
    fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self {
            Value::Dict(d) => d.get(key.as_bytes()),
            _ => None,
        }
    }
    fn text(&self) -> Option<String> {
        match self {
            Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    fn list(&self) -> &[Value<'a>] {
        match self {
            Value::List(l) => l,
            _ => &[],
        }
    }
}

/// Decode one value at `at`. Returns it and the offset after it.
fn decode(data: &[u8], at: usize, depth: u32) -> std::result::Result<(Value<'_>, usize), String> {
    if depth > 64 {
        return Err("nested too deeply".into());
    }
    let byte = *data.get(at).ok_or("truncated")?;
    match byte {
        b'i' => {
            let end = at
                + 1
                + data[at + 1..]
                    .iter()
                    .position(|&b| b == b'e')
                    .ok_or("unterminated integer")?;
            let text = std::str::from_utf8(&data[at + 1..end]).map_err(|e| e.to_string())?;
            Ok((
                Value::Int(text.parse().map_err(|_| "bad integer")?),
                end + 1,
            ))
        }
        b'l' => {
            let mut items = Vec::new();
            let mut at = at + 1;
            while data.get(at) != Some(&b'e') {
                let (item, next) = decode(data, at, depth + 1)?;
                items.push(item);
                at = next;
            }
            Ok((Value::List(items), at + 1))
        }
        b'd' => {
            let mut items = BTreeMap::new();
            let mut at = at + 1;
            while data.get(at) != Some(&b'e') {
                let (Value::Bytes(key), next) = decode(data, at, depth + 1)? else {
                    return Err("dictionary key is not a string".into());
                };
                let (value, next) = decode(data, next, depth + 1)?;
                items.insert(key, value);
                at = next;
            }
            Ok((Value::Dict(items), at + 1))
        }
        b'0'..=b'9' => {
            let colon = at
                + data[at..]
                    .iter()
                    .position(|&b| b == b':')
                    .ok_or("unterminated length")?;
            let len: usize = std::str::from_utf8(&data[at..colon])
                .map_err(|e| e.to_string())?
                .parse()
                .map_err(|_| "bad length")?;
            let end = (colon + 1)
                .checked_add(len)
                .filter(|&e| e <= data.len())
                .ok_or("truncated string")?;
            Ok((Value::Bytes(&data[colon + 1..end]), end))
        }
        _ => Err(format!("unexpected byte {byte:#x} at {at}")),
    }
}

#[derive(Debug, Clone)]
pub struct Metainfo {
    pub info_hash: [u8; 20],
    pub name: String,
    /// Path inside the torrent and length.
    pub files: Vec<(String, u64)>,
    pub piece_length: u64,
    pub trackers: Vec<String>,
    pub web_seeds: Vec<String>,
}

impl Metainfo {
    pub fn parse(data: &[u8]) -> std::result::Result<Self, String> {
        let (root, _) = decode(data, 0, 0)?;
        let info = root.get("info").ok_or("no info dictionary")?;
        // Hash the info dictionary's original bytes. Find them by decoding
        // the root's entries in order up to the info key.
        let info_hash = {
            let mut at = 1;
            loop {
                let (key, next) = decode(data, at, 1)?;
                let (_, end) = decode(data, next, 1)?;
                if matches!(key, Value::Bytes(b"info")) {
                    break sha1_smol::Sha1::from(&data[next..end]).digest().bytes();
                }
                at = end;
            }
        };
        let name = info.get("name").and_then(Value::text).unwrap_or_default();
        let files = match info.get("files") {
            Some(files) => files
                .list()
                .iter()
                .map(|f| {
                    let path: Vec<String> = f
                        .get("path")
                        .map(Value::list)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Value::text)
                        .collect();
                    (
                        format!("{name}/{}", path.join("/")),
                        f.get("length").and_then(Value::int).unwrap_or(0) as u64,
                    )
                })
                .collect(),
            None => vec![(
                name.clone(),
                info.get("length").and_then(Value::int).unwrap_or(0) as u64,
            )],
        };
        let mut trackers: Vec<String> = root
            .get("announce")
            .and_then(Value::text)
            .into_iter()
            .collect();
        for tier in root
            .get("announce-list")
            .map(Value::list)
            .unwrap_or_default()
        {
            for t in tier.list().iter().filter_map(Value::text) {
                if !trackers.contains(&t) {
                    trackers.push(t);
                }
            }
        }
        let web_seeds = match root.get("url-list") {
            Some(Value::Bytes(_)) => root
                .get("url-list")
                .and_then(Value::text)
                .into_iter()
                .collect(),
            Some(list) => list.list().iter().filter_map(Value::text).collect(),
            None => Vec::new(),
        };
        Ok(Self {
            info_hash,
            name,
            files,
            piece_length: info.get("piece length").and_then(Value::int).unwrap_or(0) as u64,
            trackers,
            web_seeds,
        })
    }

    pub fn file(&self, wanted: &str) -> Option<&(String, u64)> {
        self.files.iter().find(|(path, _)| path.ends_with(wanted))
    }

    /// Files with a video extension.
    pub fn videos(&self) -> impl Iterator<Item = &(String, u64)> {
        const VIDEO: &[&str] = &[
            "mp4", "mkv", "m4v", "webm", "mov", "avi", "mpeg", "mpg", "ogv",
        ];
        self.files.iter().filter(|(path, _)| {
            VIDEO.contains(
                &path
                    .rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .to_lowercase()
                    .as_str(),
            )
        })
    }

    /// The largest file with a video extension.
    pub fn largest_video(&self) -> Option<&(String, u64)> {
        self.videos().max_by_key(|(_, len)| *len)
    }

    pub fn hex_hash(&self) -> String {
        self.info_hash.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Download and parse a torrent.
pub fn fetch(http: &Http, provider: &'static str, url: &str) -> Result<Metainfo> {
    let body = http.send(provider, http.client().get(url))?;
    Metainfo::parse(&body).map_err(|e| Error {
        provider,
        failure: Failure::Parse(e),
        body: String::new(),
    })
}

/// Swarm counts a tracker reports without registering this client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swarm {
    pub seeders: i64,
    pub leechers: i64,
    pub completed: i64,
}

/// The HTTP scrape URL for an announce URL, if the tracker supports one.
pub fn scrape_url(announce: &str) -> Option<String> {
    if !announce.starts_with("http://") && !announce.starts_with("https://") {
        return None;
    }
    let slash = announce.rfind('/')?;
    announce[slash + 1..].starts_with("announce").then(|| {
        format!(
            "{}/scrape{}",
            &announce[..slash],
            &announce[slash + 1 + "announce".len()..]
        )
    })
}

pub fn scrape(http: &Http, announce: &str, info_hash: &[u8; 20]) -> Result<Swarm> {
    let provider = "tracker";
    let fail = |failure, body: &str| Error {
        provider,
        failure,
        body: body.to_owned(),
    };
    let url = scrape_url(announce)
        .ok_or_else(|| fail(Failure::Parse("tracker has no HTTP scrape".into()), ""))?;
    let hash: String = info_hash.iter().map(|b| format!("%{b:02X}")).collect();
    let separator = if url.contains('?') { '&' } else { '?' };
    let body = http.send(
        provider,
        http.client()
            .get(format!("{url}{separator}info_hash={hash}")),
    )?;
    let (root, _) = decode(&body, 0, 0).map_err(|e| fail(Failure::Parse(e), ""))?;
    if let Some(reason) = root.get("failure reason").and_then(Value::text) {
        return Err(fail(Failure::Status(200), &reason));
    }
    let Some(Value::Dict(files)) = root.get("files") else {
        return Err(fail(Failure::Parse("no files in scrape".into()), ""));
    };
    let entry = files
        .get(&info_hash[..])
        .ok_or_else(|| fail(Failure::NotFound, "torrent not in scrape"))?;
    let count = |key| entry.get(key).and_then(Value::int).unwrap_or(0);
    Ok(Swarm {
        seeders: count("complete"),
        leechers: count("incomplete"),
        completed: count("downloaded"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_files_trackers_and_web_seeds() {
        let data = b"d8:announce19:http://t/x/announce13:announce-listll19:http://t/x/announceel9:wss://t/see7:comment2:hi4:infod5:filesld6:lengthi5e4:pathl5:a.mkveed6:lengthi7e4:pathl3:sub5:b.srteee4:name4:pack12:piece lengthi16384e6:pieces0:e8:url-listl12:http://seed/ee";
        let m = Metainfo::parse(data).unwrap();
        assert_eq!(m.name, "pack");
        assert_eq!(
            m.files,
            vec![("pack/a.mkv".into(), 5), ("pack/sub/b.srt".into(), 7)]
        );
        assert_eq!(m.trackers, vec!["http://t/x/announce", "wss://t/s"]);
        assert_eq!(m.web_seeds, vec!["http://seed/"]);
        let info = b"d5:filesld6:lengthi5e4:pathl5:a.mkveed6:lengthi7e4:pathl3:sub5:b.srteee4:name4:pack12:piece lengthi16384e6:pieces0:e";
        assert_eq!(
            m.info_hash,
            sha1_smol::Sha1::from(&info[..]).digest().bytes()
        );
    }

    #[test]
    fn single_web_seed_string() {
        let m = Metainfo::parse(b"d4:infod6:lengthi3e4:name5:a.mp4e8:url-list6:http:/e").unwrap();
        assert_eq!(m.files, vec![("a.mp4".into(), 3)]);
        assert_eq!(m.web_seeds, vec!["http:/"]);
        assert!(m.trackers.is_empty());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Metainfo::parse(b"<html>").is_err());
        assert!(Metainfo::parse(b"d4:infod4:name99:xee").is_err());
    }

    #[test]
    fn scrape_urls() {
        assert_eq!(
            scrape_url("http://bt1.archive.org:6969/announce").as_deref(),
            Some("http://bt1.archive.org:6969/scrape")
        );
        assert_eq!(
            scrape_url("https://v.org/tracker/announce").as_deref(),
            Some("https://v.org/tracker/scrape")
        );
        assert_eq!(scrape_url("wss://v.org/tracker/socket"), None);
        assert_eq!(scrape_url("http://t/a/b"), None);
    }
}
