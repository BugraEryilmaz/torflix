//! Torznab endpoints and plain RSS feeds. The user supplies the endpoint, an
//! indexer they run or are a member of, and its key; Torflix ships no
//! indexer list. A feed is fetched once and matched locally.
//!
//! Both answer RSS 2.0. Torznab adds `torznab:attr` elements for seeders,
//! peers, the info hash and the title's IDs, and reports failures as
//! `<error code=".." description=".."/>`. `t=caps` says what an endpoint can
//! be asked, such as a series by its ID.
use std::sync::Arc;
use std::time::{Duration, Instant};

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::matching::height_in;
use reqwest::blocking::RequestBuilder;

use crate::{Error, Failure, Http, Result, Source};

const NAME: &str = "torznab";
const FEED: &str = "feed";
/// Newznab categories.
/// How long a Torznab endpoint or feed may take to answer. A local Jackett
/// or Prowlarr answers only once its slowest indexer has, which can take
/// well over the usual limit.
pub const INDEXER_TIMEOUT: Duration = Duration::from_secs(60);

const MOVIES: &str = "2000";
const TV: &str = "5000";

/// How long what an endpoint supports is taken to stay so.
const CAPS_KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// How long an endpoint that did not say is left before it is asked again.
const CAPS_RETRY: Duration = Duration::from_secs(30 * 60);
/// A longer answer to `t=caps` is refused.
const CAPS_MAX_BYTES: u64 = 1 << 20;

/// A catalog whose IDs name a series, in the order they are asked by: those
/// that indexers most often state on their releases come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IdKind {
    Tvdb,
    Tmdb,
    /// Some indexers state an episode's own IMDb ID, not its series'.
    Imdb,
    TvMaze,
}

impl IdKind {
    pub const ALL: [Self; 4] = [Self::Tvdb, Self::Tmdb, Self::Imdb, Self::TvMaze];

    /// The search parameter, and the attribute of an item.
    fn parameter(self) -> &'static str {
        match self {
            Self::Tvdb => "tvdbid",
            Self::Tmdb => "tmdbid",
            Self::Imdb => "imdbid",
            Self::TvMaze => "tvmazeid",
        }
    }
}

/// The ID of a series. IMDb's is kept without its "tt".
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SeriesId {
    pub kind: IdKind,
    pub number: u64,
}

impl SeriesId {
    /// None for what is no ID: indexers write 0 for one they do not know.
    pub fn new(kind: IdKind, value: &str) -> Option<Self> {
        let number = value.trim().trim_start_matches("tt").parse().ok()?;
        (number > 0).then_some(Self { kind, number })
    }
}

/// What an endpoint says it can be asked. Only what Torflix knows by name is
/// kept, so nothing else the endpoint sent can be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// The IDs its series search takes.
    pub series_ids: Vec<IdKind>,
}

/// What is known of an endpoint's capabilities, and until when.
#[derive(Debug)]
pub(crate) struct Learned {
    caps: Capabilities,
    until: Instant,
    /// Its answer by ID took so long that one by name after it may be late.
    slow: bool,
}

/// One RSS item.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub title: String,
    /// A `.torrent` URL from the enclosure or link.
    pub torrent: Option<String>,
    pub magnet: Option<String>,
    /// The item's web page, from `comments` or a URL `guid`.
    pub page: Option<String>,
    pub size: Option<u64>,
    pub published: Option<String>,
    pub seeders: Option<u32>,
    pub peers: Option<u32>,
    /// Lowercase hex.
    pub info_hash: Option<String>,
    /// With the "tt" prefix.
    pub imdb: Option<String>,
    /// Every ID it states for its title.
    pub ids: Vec<SeriesId>,
    /// The video height, when the feed states it apart from the title.
    pub height: Option<u32>,
    /// The indexer behind an aggregating endpoint: Jackett's
    /// `jackettindexer` or Prowlarr's `prowlarrindexer`.
    pub indexer: Option<String>,
    // Raw text, placed by `finish`.
    link: Option<String>,
    guid: Option<String>,
    size_text: Option<String>,
}

impl Item {
    /// The item as a source. The file inside the torrent is left empty: the
    /// caller takes the largest video file once it has the torrent.
    pub fn source(&self, provider: &'static str) -> Option<Source> {
        let torrent = self.torrent.clone()?;
        let host = self
            .page
            .as_deref()
            .unwrap_or(&torrent)
            .split('/')
            .nth(2)
            .unwrap_or_default()
            .to_owned();
        Some(Source {
            provider,
            host,
            title: self.title.clone(),
            // Download links often carry the endpoint key or a feed passkey
            // in the query, so never show one as the page.
            page: self
                .page
                .clone()
                .unwrap_or_else(|| torrent.split('?').next().unwrap_or_default().to_owned()),
            torrent,
            file: String::new(),
            size: self.size,
            height: self.height.or_else(|| height_in(&self.title)),
            seconds: None,
            language: None,
            published: self.published.clone(),
            license: None,
        })
    }
}

/// What to ask a Torznab endpoint for.
pub enum Query<'a> {
    Movie {
        imdb: &'a str,
        title: &'a str,
    },
    Episode {
        show: &'a str,
        season: u32,
        episode: u32,
    },
    /// A whole season, which finds its packs. Indexers list a pack under
    /// the season, not under each episode it holds.
    Season {
        show: &'a str,
        season: u32,
    },
}

/// How a series is asked for.
#[derive(Debug, Clone, Copy)]
pub enum Series<'a> {
    Name(&'a str),
    Id(SeriesId),
}

/// The endpoint's address ending in `/api`. A query, which can hold the
/// key, is kept as given.
fn endpoint(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url.trim()) else {
        return url.trim().to_owned();
    };
    let path = parsed.path().trim_end_matches('/').to_owned();
    if path.ends_with("/api") {
        parsed.set_path(&path);
    } else {
        parsed.set_path(&format!("{path}/api"));
    }
    parsed.into()
}

#[derive(Clone)]
pub struct Torznab<'a> {
    http: &'a Http,
    /// The endpoint, ending in `/api`.
    url: String,
    key: Option<String>,
    /// How long each request may take.
    timeout: Duration,
}

impl<'a> Torznab<'a> {
    /// `url` is the endpoint as the indexer shows it, with or without the
    /// trailing `/api`.
    pub fn new(http: &'a Http, url: &str, key: Option<String>) -> Self {
        Self {
            http,
            url: endpoint(url),
            key,
            timeout: INDEXER_TIMEOUT,
        }
    }

    /// Give each request at most `timeout` instead of [`INDEXER_TIMEOUT`].
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Whether this is Jackett's `all`, or a filter such as `type:public`:
    /// many indexers behind one address. It says it supports what any of
    /// them does, and passes a question by ID on to the others too.
    pub fn aggregate(&self) -> bool {
        reqwest::Url::parse(&self.url).is_ok_and(|url| {
            let mut path = url.path_segments().into_iter().flatten();
            path.any(|part| part == "indexers")
                && path.next().is_some_and(|id| {
                    id == "all" || id.contains([':', '!']) || id.to_lowercase().contains("%3a")
                })
        })
    }

    /// The first of `ids` its series search takes, from what is known now.
    pub fn takes(&self, ids: &[SeriesId]) -> Option<SeriesId> {
        let known = self.http.capabilities.lock().unwrap();
        let caps = &known.get(&self.fingerprint())?.caps;
        ids.iter()
            .find(|id| caps.series_ids.contains(&id.kind))
            .copied()
    }

    /// Whether to ask by name before the ID, because both may not end in time.
    pub fn slow(&self) -> bool {
        let known = self.http.capabilities.lock().unwrap();
        known.get(&self.fingerprint()).is_some_and(|k| k.slow)
    }

    /// Remember that it answers a question by ID slowly.
    pub fn set_slow(&self) {
        let mut known = self.http.capabilities.lock().unwrap();
        if let Some(known) = known.get_mut(&self.fingerprint()) {
            known.slow = true;
        }
    }

    /// What stands for the endpoint where its capabilities are kept: its
    /// address can hold a key.
    fn fingerprint(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        self.url.hash(&mut hasher);
        hasher.finish()
    }

    /// Ask what the endpoint supports, unless that is known or was asked a
    /// while ago. Nobody waits for the answer: a search uses what is known
    /// when it gets to it. What was known stands until there is an answer.
    pub fn learn(http: &Arc<Http>, url: &str, key: Option<String>) {
        let print = Torznab::new(http, url, None).fingerprint();
        {
            let mut known = http.capabilities.lock().unwrap();
            let now = Instant::now();
            let entry = known.entry(print).or_insert(Learned {
                caps: Capabilities::default(),
                until: now,
                slow: false,
            });
            if entry.until > now {
                return;
            }
            entry.until = now + CAPS_RETRY;
        }
        let (http, url) = (http.clone(), url.to_owned());
        std::thread::spawn(move || {
            if let Ok(caps) = Torznab::new(&http, &url, key).capabilities() {
                let learned = Learned {
                    caps,
                    until: Instant::now() + CAPS_KEPT,
                    slow: false,
                };
                http.capabilities.lock().unwrap().insert(print, learned);
            }
        });
    }

    /// Ask the endpoint what it supports.
    pub fn capabilities(&self) -> Result<Capabilities> {
        let request = self.request(&[("t", "caps".into())], None);
        parse_caps(&self.http.send_capped(NAME, request, CAPS_MAX_BYTES)?)
    }

    /// Ask for a series' season, or for one episode of it. Nothing found and
    /// a search the endpoint lacks are the same answer.
    pub fn series(&self, series: Series, season: u32, episode: Option<u32>) -> Result<Vec<Item>> {
        let mut params = vec![
            ("t", "tvsearch".to_owned()),
            match series {
                Series::Name(name) => ("q", name.to_owned()),
                // IMDb's have seven digits at least, and may begin with 0.
                Series::Id(id) if id.kind == IdKind::Imdb => {
                    (id.kind.parameter(), format!("{:07}", id.number))
                }
                Series::Id(id) => (id.kind.parameter(), id.number.to_string()),
            },
            ("season", season.to_string()),
        ];
        params.extend(episode.map(|episode| ("ep", episode.to_string())));
        or_none(self.get(&params, TV))
    }

    /// How long each request may take.
    pub fn limit(&self) -> Duration {
        self.timeout
    }

    /// Ask by IMDb ID or season and episode first. An endpoint that does not
    /// support that search, or finds nothing, is asked again by text: the
    /// title alone for a film, since many names carry no year.
    pub fn search(&self, query: &Query) -> Result<Vec<Item>> {
        let (items, text) = match *query {
            Query::Movie { imdb, title } => {
                let digits = imdb.trim_start_matches("tt").to_owned();
                let asked = [("t", "movie".into()), ("imdbid", digits)];
                (or_none(self.get(&asked, MOVIES))?, title.to_owned())
            }
            Query::Episode {
                show,
                season,
                episode,
            } => (
                self.series(Series::Name(show), season, Some(episode))?,
                series_text(show, season, Some(episode)),
            ),
            Query::Season { show, season } => (
                self.series(Series::Name(show), season, None)?,
                series_text(show, season, None),
            ),
        };
        if !items.is_empty() {
            return Ok(items);
        }
        self.search_text(&text, !matches!(query, Query::Movie { .. }))
    }

    /// A plain text search in the movie or TV category, for titles without
    /// an IMDb ID.
    pub fn search_text(&self, text: &str, tv: bool) -> Result<Vec<Item>> {
        self.get(
            &[("t", "search".into()), ("q", text.to_owned())],
            if tv { TV } else { MOVIES },
        )
    }

    /// Whether it answers a search at all, with this address and key: what
    /// it lists newest, whatever that is.
    pub fn check(&self) -> Result<()> {
        match self.get(&[("t", "search".into())], MOVIES) {
            Ok(_) => Ok(()),
            // It is there and took the key, and wants words to search for.
            Err(Error {
                failure: Failure::Status(400),
                ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn get(&self, params: &[(&str, String)], category: &str) -> Result<Vec<Item>> {
        parse(
            NAME,
            &self.http.send(NAME, self.request(params, Some(category)))?,
        )
    }

    fn request(&self, params: &[(&str, String)], category: Option<&str>) -> RequestBuilder {
        let mut request = self
            .http
            .client()
            .get(&self.url)
            .timeout(self.timeout)
            .query(params);
        if let Some(category) = category {
            request = request.query(&[("cat", category)]);
        }
        if let Some(key) = &self.key {
            request = request.query(&[("apikey", key)]);
        }
        request
    }
}

/// The words that stand for a season or an episode in a text search.
pub fn series_text(show: &str, season: u32, episode: Option<u32>) -> String {
    match episode {
        Some(episode) => format!("{show} S{season:02}E{episode:02}"),
        None => format!("{show} S{season:02}"),
    }
}

/// Codes 200 to 203, a search type or parameter the endpoint lacks, are no
/// items.
fn or_none(answer: Result<Vec<Item>>) -> Result<Vec<Item>> {
    match answer {
        Err(Error {
            failure: Failure::Status(400),
            ..
        }) => Ok(Vec::new()),
        answer => answer,
    }
}

/// Read an answer to `t=caps`.
fn parse_caps(body: &[u8]) -> Result<Capabilities> {
    // As in `parse`, no excerpt of the body.
    let fail = |e: String| Error {
        provider: NAME,
        failure: Failure::Parse(e),
        body: String::new(),
    };
    let text = std::str::from_utf8(body).map_err(|e| fail(e.to_string()))?;
    let mut reader = Reader::from_str(text);
    let mut caps = None;
    loop {
        match reader.read_event().map_err(|e| fail(e.to_string()))? {
            Event::Start(e) | Event::Empty(e) => match local(&e).as_str() {
                "error" if caps.is_none() => return Err(error(NAME, &e)),
                "caps" => caps = Some(Capabilities::default()),
                "tv-search" if attr(&e, "available").as_deref() == Some("yes") => {
                    let params = attr(&e, "supportedParams").unwrap_or_default();
                    let has = |kind: &IdKind| {
                        params
                            .split(',')
                            .any(|p| p.trim().eq_ignore_ascii_case(kind.parameter()))
                    };
                    if let Some(caps) = &mut caps {
                        caps.series_ids = IdKind::ALL.into_iter().filter(has).collect();
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    caps.ok_or_else(|| fail("not a list of capabilities".into()))
}

/// Fetch a plain RSS feed. Matching is the caller's job.
pub fn feed(http: &Http, url: &str) -> Result<Vec<Item>> {
    parse(FEED, &http.send(FEED, feed_request(http, url))?)
}

fn feed_request(http: &Http, url: &str) -> RequestBuilder {
    http.client().get(url).timeout(INDEXER_TIMEOUT)
}

/// Fetch a feed only if it changed since the given ETag or Last-Modified
/// value. `Ok(None)` means it did not; otherwise the items and the new
/// values to send next time.
#[allow(clippy::type_complexity)]
pub fn feed_conditional(
    http: &Http,
    url: &str,
    etag: Option<&str>,
    modified: Option<&str>,
) -> Result<Option<(Vec<Item>, Option<String>, Option<String>)>> {
    let mut request = feed_request(http, url);
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    if let Some(modified) = modified {
        request = request.header("If-Modified-Since", modified);
    }
    let Some(reply) = http.send_conditional(FEED, request)? else {
        return Ok(None);
    };
    Ok(Some((
        parse(FEED, &reply.body)?,
        reply.etag,
        reply.modified,
    )))
}

/// Read the items of an RSS or Torznab answer.
pub fn parse(provider: &'static str, body: &[u8]) -> Result<Vec<Item>> {
    // No excerpt of the body: its links can carry the key.
    let fail = |e: String| Error {
        provider,
        failure: Failure::Parse(e),
        body: String::new(),
    };
    let text = std::str::from_utf8(body).map_err(|e| fail(e.to_string()))?;
    let mut reader = Reader::from_str(text);
    let mut items = Vec::new();
    let mut item: Option<Item> = None;
    // The element whose text is being read, inside an item.
    let mut field: Option<String> = None;
    let mut channel = false;
    loop {
        match reader.read_event().map_err(|e| fail(e.to_string()))? {
            Event::Start(e) => {
                let name = local(&e);
                match name.as_str() {
                    "channel" => channel = true,
                    "item" if item.is_none() => item = Some(Item::default()),
                    _ => {
                        if let Some(it) = item.as_mut() {
                            tag(it, &name, &e);
                            // Text fields are RSS's own, unprefixed: a
                            // PeerTube feed also has media:title.
                            field = Some(String::from_utf8_lossy(e.name().as_ref()).into_owned());
                        }
                    }
                }
            }
            Event::Empty(e) => {
                let name = local(&e);
                match item.as_mut() {
                    None if name == "error" => return Err(error(provider, &e)),
                    Some(it) => tag(it, &name, &e),
                    None => {}
                }
            }
            Event::Text(t) => {
                if let (Some(it), Some(f)) = (item.as_mut(), field.as_deref()) {
                    text_field(it, f, &t.xml10_content().map_err(|e| fail(e.to_string()))?);
                }
            }
            Event::CData(t) => {
                if let (Some(it), Some(f)) = (item.as_mut(), field.as_deref()) {
                    text_field(it, f, &t.decode().map_err(|e| fail(e.to_string()))?);
                }
            }
            Event::GeneralRef(r) => {
                if let (Some(it), Some(f)) = (item.as_mut(), field.as_deref())
                    && let Some(c) = entity(&r.decode().map_err(|e| fail(e.to_string()))?)
                {
                    text_field(it, f, c.encode_utf8(&mut [0; 4]));
                }
            }
            Event::End(e) => {
                field = None;
                if e.local_name().as_ref() == b"item"
                    && let Some(it) = item.take()
                {
                    items.push(finish(it));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !channel {
        return Err(fail("not an RSS feed".into()));
    }
    Ok(items)
}

/// Read the attributes of an element inside an item.
fn tag(it: &mut Item, name: &str, e: &BytesStart) {
    match name {
        "enclosure" => {
            if let Some(url) = attr(e, "url") {
                if url.starts_with("magnet:") {
                    it.magnet.get_or_insert(url);
                } else if attr(e, "type").as_deref() == Some("application/x-bittorrent")
                    || url.contains(".torrent")
                {
                    it.torrent = Some(url);
                }
            }
            if let Some(length) = attr(e, "length").and_then(|l| l.parse().ok())
                && length > 0
            {
                it.size.get_or_insert(length);
            }
        }
        "attr" => {
            let value = attr(e, "value").unwrap_or_default();
            let name = attr(e, "name");
            let kind = match name.as_deref() {
                Some("imdb") => Some(IdKind::Imdb),
                name => IdKind::ALL
                    .into_iter()
                    .find(|kind| name == Some(kind.parameter())),
            };
            it.ids
                .extend(kind.and_then(|kind| SeriesId::new(kind, &value)));
            match name.as_deref() {
                Some("seeders") => it.seeders = value.parse().ok(),
                Some("peers") => it.peers = value.parse().ok(),
                Some("size") => it.size = value.parse().ok().or(it.size),
                Some("infohash") if !value.is_empty() => it.info_hash = Some(value.to_lowercase()),
                // Anything else would be read as a file path.
                Some("magneturl") if value.starts_with("magnet:") => it.magnet = Some(value),
                Some("imdb" | "imdbid") if !value.is_empty() => {
                    let digits = value.trim_start_matches("tt");
                    it.imdb = Some(format!("tt{digits:0>7}"));
                }
                _ => {}
            }
        }
        // PeerTube feeds list one torrent per resolution this way, named
        // <uuid>-<height>.torrent. Keep the highest.
        "peerLink" => {
            if attr(e, "type").as_deref() == Some("application/x-bittorrent")
                && let Some(url) = attr(e, "href")
            {
                let height = url
                    .strip_suffix(".torrent")
                    .and_then(|u| u.rsplit('-').next()?.parse().ok());
                if it.torrent.is_none() || height > it.height {
                    it.torrent = Some(url);
                    it.height = height;
                }
            }
        }
        _ => {}
    }
}

/// Append text to an item field. Text arrives in pieces around entity
/// references, so fields are appended to and trimmed once the item ends.
fn text_field(it: &mut Item, field: &str, value: &str) {
    let slot = match field {
        "title" => &mut it.title,
        "link" => it.link.get_or_insert_default(),
        "comments" => it.page.get_or_insert_default(),
        "guid" => it.guid.get_or_insert_default(),
        "size" => it.size_text.get_or_insert_default(),
        "pubDate" => it.published.get_or_insert_default(),
        "jackettindexer" | "prowlarrindexer" => it.indexer.get_or_insert_default(),
        _ => return,
    };
    slot.push_str(value);
}

/// Trim the text fields and place the link where it belongs.
fn finish(mut it: Item) -> Item {
    let trim = |s: &mut String| *s = s.trim().to_owned();
    trim(&mut it.title);
    for slot in [
        &mut it.page,
        &mut it.published,
        &mut it.link,
        &mut it.guid,
        &mut it.indexer,
    ] {
        if let Some(s) = slot.as_mut() {
            trim(s);
        }
        if slot.as_deref() == Some("") {
            *slot = None;
        }
    }
    if let Some(link) = it.link.take() {
        if link.starts_with("magnet:") {
            it.magnet.get_or_insert(link);
        } else if it.torrent.is_none() {
            it.torrent = Some(link);
        } else if it.page.is_none() && it.torrent.as_ref() != Some(&link) {
            it.page = Some(link);
        }
    }
    if let Some(guid) = it.guid.take()
        && guid.starts_with("http")
    {
        it.page.get_or_insert(guid);
    }
    // A page that is the download link would show its key.
    if it.page.is_some() && it.page == it.torrent {
        it.page = None;
    }
    if let Some(size) = it.size_text.take().and_then(|s| s.trim().parse().ok()) {
        it.size.get_or_insert(size);
    }
    it
}

pub(crate) fn local(e: &BytesStart) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).into_owned()
}

pub(crate) fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        (a.key.local_name().as_ref() == name.as_bytes())
            .then(|| {
                a.normalized_value(XmlVersion::Implicit1_0)
                    .ok()
                    .map(|v| v.into_owned())
            })
            .flatten()
    })
}

pub(crate) fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let code = name.strip_prefix('#')?;
            let n = match code.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => code.parse().ok()?,
            };
            char::from_u32(n)
        }
    }
}

/// Map a Torznab error element to a failure. Codes follow the Newznab API.
pub(crate) fn error(provider: &'static str, e: &BytesStart) -> Error {
    let code: u16 = attr(e, "code").and_then(|c| c.parse().ok()).unwrap_or(900);
    let description = attr(e, "description").unwrap_or_default();
    let failure = match code {
        100..=199 => Failure::Unauthorized,
        200..=299 => Failure::Status(400),
        300 => Failure::NotFound,
        500 | 501 => Failure::RateLimited(None),
        _ => Failure::Status(500),
    };
    Error {
        provider,
        failure,
        body: format!("error {code}: {description}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexers_and_feeds_get_the_longer_limit() {
        let http = Http::new(None).unwrap();
        let torznab = Torznab::new(&http, "http://127.0.0.1:9117/x", Some("k".into()));
        let request = torznab
            .request(&[("t", "search".into())], Some(MOVIES))
            .build()
            .unwrap();
        assert_eq!(request.timeout(), Some(&INDEXER_TIMEOUT));
        let request = feed_request(&http, "http://127.0.0.1/feed")
            .build()
            .unwrap();
        assert_eq!(request.timeout(), Some(&INDEXER_TIMEOUT));
        assert!(INDEXER_TIMEOUT > crate::TIMEOUT);
    }

    /// An indexer that wants words to search for is there, and took the
    /// key; one that refuses the key is not one to add as it is.
    #[test]
    fn a_check_tells_an_answer_from_a_refusal() {
        use std::io::{Read, Write};
        let ask = |line: &'static str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let served = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 2048];
                let read = stream.read(&mut buffer).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                String::from_utf8_lossy(&buffer[..read]).into_owned()
            });
            let http = Http::new(None).unwrap();
            let answer =
                Torznab::new(&http, &format!("http://{address}/api"), Some("k".into())).check();
            assert!(served.join().unwrap().contains("t=search"));
            answer.map_err(|e| e.failure)
        };
        assert_eq!(ask("400 Bad Request"), Ok(()));
        assert_eq!(ask("401 Unauthorized"), Err(Failure::Unauthorized));
        assert_eq!(ask("500 Internal Server Error"), Err(Failure::Status(500)));
    }

    #[test]
    fn a_silent_endpoint_is_a_timeout_not_a_network_error() {
        use std::io::Read;
        // Accept the connection and read the request, but never answer.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 1024];
            let _ = stream.read(&mut buffer);
            std::thread::sleep(Duration::from_secs(5));
        });
        let http = Http::new(None).unwrap();
        let limit = Duration::from_millis(300);
        let request = http
            .client()
            .get(format!("http://{address}/api"))
            .timeout(limit);
        let error = http.send(NAME, request).unwrap_err();
        assert_eq!(error.failure, Failure::Timeout(limit));
        assert_eq!(error.to_string(), "torznab: no answer within 0 s");
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn reads_jackett_results() {
        let items = parse(NAME, &fixture("torznab-search.xml")).unwrap();
        assert_eq!(items.len(), 2);
        let film = &items[1];
        assert_eq!(film.title, "Night of the Living Dead");
        assert_eq!(
            film.page.as_deref(),
            Some("https://archive.org/details/Night.Of.The.Living.Dead_1080p")
        );
        let torrent = film.torrent.as_deref().unwrap();
        assert!(torrent.starts_with("http://127.0.0.1:9117/dl/internetarchive/?"));
        assert!(torrent.contains("&path=REDACTED&"), "{torrent}");
        assert_eq!(film.size, Some(62_255_372_249));
        assert_eq!((film.seeders, film.peers), (Some(1), Some(2)));
        assert_eq!(film.info_hash, None);
        assert_eq!(film.magnet, None);
        assert_eq!(film.indexer.as_deref(), Some("Internet Archive"));
        let source = film.source(NAME).unwrap();
        assert_eq!(source.host, "archive.org");
        assert_eq!(source.file, "");
    }

    #[test]
    fn reads_prowlarr_s_indexer() {
        let body = br#"<?xml version="1.0"?><rss><channel><item>
            <title>Film.2020.1080p.WEB-DL</title>
            <link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link>
            <prowlarrindexer id="5" type="public"> 1337x </prowlarrindexer>
        </item></channel></rss>"#;
        let items = parse(NAME, body).unwrap();
        assert_eq!(items[0].indexer.as_deref(), Some("1337x"));
    }

    #[test]
    fn reads_what_an_endpoint_supports() {
        let caps = |tv: &str| {
            let body = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><caps><server title="Jackett" />
                <searching><search available="yes" supportedParams="q" />{tv}
                <movie-search available="yes" supportedParams="q,imdbid,tmdbid" /></searching>
                <categories><category id="5000" name="TV"><subcat id="5040" name="TV/HD" />
                </category></categories></caps>"#
            );
            parse_caps(body.as_bytes()).unwrap().series_ids
        };
        assert_eq!(
            caps(
                r#"<tv-search available="yes" supportedParams="q,season,ep,imdbid,tvdbid,tvmazeid,tmdbid"/>"#
            ),
            IdKind::ALL
        );
        assert_eq!(
            caps(r#"<tv-search available="yes" supportedParams="q, season, ep, TvdbId, rid"/>"#),
            [IdKind::Tvdb]
        );
        // The film search takes IMDb's IDs; that says nothing of series.
        assert_eq!(
            caps(r#"<tv-search available="yes" supportedParams="q,season,ep"/>"#),
            []
        );
        assert_eq!(
            caps(r#"<tv-search available="no" supportedParams="q,tvdbid"/>"#),
            []
        );
        assert_eq!(caps(r#"<tv-search available="yes"/>"#), []);
        assert_eq!(caps(""), []);

        let error = parse_caps(&fixture("torznab-error.xml")).unwrap_err();
        assert_eq!(error.failure, Failure::Unauthorized);
        for other in [&b"<html><body>Sign in</body></html>"[..], b"", b"\xff"] {
            let error = parse_caps(other).unwrap_err();
            assert!(matches!(error.failure, Failure::Parse(_)), "{error}");
            assert_eq!(error.body, "");
        }
    }

    #[test]
    fn reads_the_ids_of_an_item() {
        let body = br#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
            <title>Show S01E02</title><link>magnet:?xt=urn:btih:x</link>
            <torznab:attr name="tvdbid" value="81189"/><torznab:attr name="tmdbid" value="0"/>
            <torznab:attr name="imdb" value="0903747"/><torznab:attr name="tvmazeid" value=""/>
            </item></channel></rss>"#;
        let id = |kind, value| SeriesId::new(kind, value).unwrap();
        assert_eq!(
            parse(NAME, body).unwrap()[0].ids,
            [id(IdKind::Tvdb, "81189"), id(IdKind::Imdb, "tt0903747")]
        );
    }

    #[test]
    fn an_imdb_id_keeps_its_leading_zeros() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 2048];
            let read = stream.read(&mut buffer).unwrap();
            let none = "HTTP/1.1 400 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(none.as_bytes()).unwrap();
            String::from_utf8_lossy(&buffer[..read]).into_owned()
        });
        let http = Http::new(None).unwrap();
        let id = SeriesId::new(IdKind::Imdb, "tt0903747").unwrap();
        let torznab = Torznab::new(&http, &format!("http://{address}/api"), None);
        assert_eq!(torznab.series(Series::Id(id), 1, Some(2)).unwrap(), []);
        let asked = served.join().unwrap();
        assert!(asked.contains("imdbid=0903747&season=1&ep=2"), "{asked}");
    }

    #[test]
    fn tells_an_aggregate_from_one_indexer() {
        let http = Http::new(None).unwrap();
        for (path, aggregate) in [
            ("api/v2.0/indexers/all/results/torznab/", true),
            ("api/v2.0/indexers/type:public/results/torznab/api", true),
            ("api/v2.0/indexers/!status%3Afailing/results/torznab", true),
            ("api/v2.0/indexers/1337x/results/torznab/", false),
            ("api/v2.0/indexers/allanime/results/torznab/", false),
            // Prowlarr has none.
            ("12/api", false),
        ] {
            let url = format!("http://127.0.0.1:9117/{path}");
            let torznab = Torznab::new(&http, &url, None);
            assert_eq!(torznab.aggregate(), aggregate, "{path}");
        }
    }

    #[test]
    fn reads_an_error() {
        let e = parse(NAME, &fixture("torznab-error.xml")).unwrap_err();
        assert_eq!(e.failure, Failure::Unauthorized);
        assert_eq!(e.body, "error 100: Invalid API Key");
    }

    #[test]
    fn reads_a_feed() {
        let items = parse(FEED, &fixture("feed.xml")).unwrap();
        assert_eq!(items.len(), 2);
        let film = &items[0];
        assert_eq!(film.title, "Torflix Fixture Film (1950)");
        assert_eq!(film.torrent, None);
        assert_eq!(
            film.magnet.as_deref(),
            Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Fixture")
        );
        // A video enclosure is not a torrent.
        assert_eq!(film.page, None);
        assert_eq!(film.size, Some(1_048_576));
        assert_eq!(film.seeders, Some(12));
        assert_eq!(film.imdb.as_deref(), Some("tt0000001"));
        assert_eq!(
            film.info_hash.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert!(film.source(FEED).is_none());
        let episode = &items[1];
        assert_eq!(episode.title, "Fixture Show S01E02 \u{2013} Pilot & Co");
        assert_eq!(
            episode.torrent.as_deref(),
            Some("https://video.example/download/torrents/abc-720.torrent")
        );
        assert_eq!(episode.page.as_deref(), Some("https://video.example/w/abc"));
        assert_eq!(episode.source(FEED).unwrap().height, Some(720));
    }

    #[test]
    fn never_shows_a_download_link_as_the_page() {
        let xml = br#"<rss><channel><item><title>A</title>
            <link>https://t.example/dl?passkey=secret</link>
            <comments>https://t.example/dl?passkey=secret</comments>
            <enclosure url="https://t.example/dl?passkey=secret" type="application/x-bittorrent"/>
            </item></channel></rss>"#;
        let item = &parse(FEED, xml).unwrap()[0];
        assert_eq!(item.page, None);
        assert_eq!(item.source(FEED).unwrap().page, "https://t.example/dl");
    }

    #[test]
    fn rejects_other_documents() {
        let e = parse(FEED, b"<html><body>Sign in</body></html>").unwrap_err();
        assert!(matches!(e.failure, Failure::Parse(_)));
    }

    #[test]
    fn endpoints_end_in_api_and_keep_their_query() {
        assert_eq!(
            endpoint("https://idx.example/torznab/"),
            "https://idx.example/torznab/api"
        );
        assert_eq!(
            endpoint("https://idx.example/x/api"),
            "https://idx.example/x/api"
        );
        assert_eq!(
            endpoint("https://idx.example/x/api?apikey=s"),
            "https://idx.example/x/api?apikey=s"
        );
        assert_eq!(
            endpoint("https://idx.example/x/api/?apikey=s"),
            "https://idx.example/x/api?apikey=s"
        );
        assert_eq!(
            endpoint("https://idx.example/x?apikey=s"),
            "https://idx.example/x/api?apikey=s"
        );
    }
}
