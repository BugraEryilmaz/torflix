//! Source search across every enabled provider at once: the Internet
//! Archive, PeerTube instances, the viewer's Torznab endpoints and feeds.
//! Each provider runs on its own thread and reports as soon as it answers,
//! so a slow one never holds up the rest. Results are core candidates with
//! provenance and a match confidence; ranking is the core's job.
//!
//! Endpoint and feed URLs can carry keys, so they never appear in events,
//! errors or logs. Providers are named by their label instead.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::health::Outcome;
use torflix_core::policy::release::{Candidate, Confidence, Locator, Provenance};
use torflix_core::settings::{LANGUAGES, normalize_language};

use crate::archive::Archive;
use crate::matching::{
    EpisodeWant, contains_title, episode_mismatch, mismatch, season_pack, year_beyond, year_in,
};
use crate::peertube::PeerTube;
use crate::torznab::{self, Item, Query, Torznab};
use crate::{Error, Failure, Http, Result, Source};

/// A Torznab endpoint the viewer runs or belongs to.
#[derive(Clone, Debug)]
pub struct Endpoint {
    /// The viewer's name for it, safe to show and log.
    pub label: String,
    pub url: String,
    pub key: Option<String>,
}

/// An RSS feed of torrents.
#[derive(Clone, Debug)]
pub struct FeedSource {
    pub label: String,
    pub url: String,
}

/// The enabled providers.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub archive: bool,
    /// PeerTube instance host names.
    pub peertube: Vec<String>,
    pub torznab: Vec<Endpoint>,
    pub feeds: Vec<FeedSource>,
}

/// The movie or episode to find releases of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub kind: Option<TitleKind>,
    /// The film's or the show's title.
    pub title: String,
    /// The film's year, or the year the series began.
    pub year: Option<i32>,
    /// With the "tt" prefix.
    pub imdb: Option<String>,
    pub episode: Option<(u32, u32)>,
    pub episode_name: Option<String>,
    pub runtime_minutes: Option<u32>,
}

/// What one provider reported.
#[derive(Debug)]
pub enum Event {
    Results {
        provider: String,
        candidates: Vec<Candidate>,
        elapsed: Duration,
    },
    Failed {
        provider: String,
        message: String,
        outcome: Outcome,
        elapsed: Duration,
    },
    /// Every provider answered, or the deadline passed.
    Done,
}

/// Archive items whose files are fetched, at most.
const ARCHIVE_ITEMS: usize = 4;
/// Files kept from one Archive item, at most.
const ARCHIVE_FILES: usize = 2;
/// PeerTube videos whose torrents are fetched per instance, at most.
const PEERTUBE_VIDEOS: usize = 3;
/// Each request of a season's search for packs, at most. Its query and
/// text fallback together stay well inside the app's 75 s search deadline.
const PACK_TIMEOUT: Duration = Duration::from_secs(25);
/// A `.torrent` file larger than this is refused.
const TORRENT_MAX_BYTES: u64 = 16 << 20;

type Job = Box<dyn FnOnce(&Http, &Request) -> Result<Vec<Candidate>> + Send>;

/// Search every provider in `sources` that `skip` does not exclude. Events
/// arrive as providers answer, then `Done`. A provider still running at the
/// deadline is reported as failed and its late results are dropped.
pub fn search(
    http: Arc<Http>,
    sources: Sources,
    request: Request,
    deadline: Duration,
    skip: impl Fn(&str) -> bool + Send + 'static,
) -> mpsc::Receiver<Event> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut jobs: Vec<(String, Job)> = Vec::new();
        if sources.archive {
            jobs.push(("archive".into(), Box::new(archive)));
        }
        for host in sources.peertube {
            jobs.push((
                format!("peertube:{host}"),
                Box::new(move |http, request| peertube(http, &host, request)),
            ));
        }
        for endpoint in sources.torznab {
            jobs.push((
                format!("torznab:{}", endpoint.label),
                Box::new(move |http, request| torznab_endpoint(http, &endpoint, request)),
            ));
        }
        for feed in sources.feeds {
            jobs.push((
                format!("feed:{}", feed.label),
                Box::new(move |http, request| feed_source(http, &feed, request)),
            ));
        }
        jobs.retain(|(name, _)| !skip(name));
        let (done, finished) = mpsc::channel::<Event>();
        let mut waiting: Vec<String> = Vec::new();
        for (name, job) in jobs {
            waiting.push(name.clone());
            let (http, request, done) = (http.clone(), request.clone(), done.clone());
            std::thread::spawn(move || {
                let started = Instant::now();
                let event = match job(&http, &request) {
                    Ok(mut candidates) => {
                        for candidate in &mut candidates {
                            candidate.title = request.title.clone();
                        }
                        Event::Results {
                            provider: name,
                            candidates,
                            elapsed: started.elapsed(),
                        }
                    }
                    // A search that finds nothing is an answer.
                    Err(Error {
                        failure: Failure::NotFound,
                        ..
                    }) => Event::Results {
                        provider: name,
                        candidates: Vec::new(),
                        elapsed: started.elapsed(),
                    },
                    Err(e) => {
                        let (message, outcome) = if private(&name) {
                            let message = private_message(&e);
                            let outcome = match outcome(&e) {
                                Outcome::Failed(_) => Outcome::Failed(message.clone()),
                                other => other,
                            };
                            (message, outcome)
                        } else {
                            (e.to_string(), outcome(&e))
                        };
                        Event::Failed {
                            provider: name,
                            message,
                            outcome,
                            elapsed: started.elapsed(),
                        }
                    }
                };
                let _ = done.send(event);
            });
        }
        drop(done);
        let started = Instant::now();
        let end = started + deadline;
        while !waiting.is_empty() {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(event) = finished.recv_timeout(left) else {
                break;
            };
            if let Event::Results { provider, .. } | Event::Failed { provider, .. } = &event {
                waiting.retain(|w| w != provider);
            }
            if send.send(event).is_err() {
                return;
            }
        }
        for provider in waiting {
            let message = format!("No answer within {} s", deadline.as_secs());
            let _ = send.send(Event::Failed {
                provider,
                outcome: Outcome::Failed(message.clone()),
                message,
                elapsed: started.elapsed(),
            });
        }
        let _ = send.send(Event::Done);
    });
    receive
}

/// Torznab endpoints and feeds the viewer brings. Their addresses can
/// carry keys, and their replies can echo them.
fn private(provider: &str) -> bool {
    provider.starts_with("torznab:") || provider.starts_with("feed:")
}

/// A private provider's failure, from its kind alone: nothing the endpoint
/// sent back is kept, shown or saved.
fn private_message(error: &Error) -> String {
    match &error.failure {
        Failure::Unauthorized => "The key was refused".into(),
        Failure::RateLimited(_) => "Too many requests".into(),
        Failure::NotFound => "Not found".into(),
        Failure::Status(status) => format!("HTTP {status}"),
        Failure::Network(_) => "No answer: a network error".into(),
        Failure::Timeout(limit) => format!("No answer within {} s", limit.as_secs()),
        Failure::Parse(_) => "Unreadable response".into(),
    }
}

/// How a failed call counts for provider health.
pub fn outcome(error: &Error) -> Outcome {
    match &error.failure {
        Failure::Unauthorized => Outcome::Unauthorized,
        Failure::RateLimited(wait) => Outcome::RateLimited(*wait),
        Failure::NotFound => Outcome::Ok,
        _ => Outcome::Failed(error.to_string()),
    }
}

/// How likely `name` is the requested movie or episode, and why not.
pub fn confidence(name: &str, request: &Request) -> (Confidence, Option<String>) {
    match request.episode {
        Some(episode) => {
            if season_pack(name, &request.title, episode.0) {
                return (
                    Confidence::Medium,
                    Some("a season pack; the episode is chosen from its files".into()),
                );
            }
            let want = EpisodeWant {
                show: &request.title,
                year: request.year.unwrap_or(0),
                episode,
                name: request.episode_name.as_deref(),
            };
            match episode_mismatch(name, &want) {
                Some(why) => (Confidence::Low, Some(why.into())),
                None if contains_title(name, &request.title) => (Confidence::High, None),
                None => (
                    Confidence::Medium,
                    Some("the show's name is not in it".into()),
                ),
            }
        }
        None => {
            let found = year_beyond(name, &request.title, request.year);
            if let Some(why) = mismatch(name, &request.title, request.year, found, None, None) {
                return (Confidence::Low, Some(why.into()));
            }
            match (request.year, found) {
                (Some(_), None) => (Confidence::Medium, Some("no year in the name".into())),
                _ => (Confidence::High, None),
            }
        }
    }
}

/// A magnet link or an http(s) `.torrent` URL the viewer pasted.
pub fn manual(input: &str) -> Option<Candidate> {
    let input = input.trim();
    let (locator, name, host) = if input.to_ascii_lowercase().starts_with("magnet:") {
        let locator = Locator::Magnet(input.to_owned());
        locator.info_hash()?;
        let name = query_value(input, "dn")
            .map(|n| decode(&n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Magnet link".into());
        (locator, name, "magnet".to_owned())
    } else if input.starts_with("http://") || input.starts_with("https://") {
        let rest = input.split_once("://")?.1;
        let host = rest.split(['/', '?', '#']).next()?.to_owned();
        if host.is_empty() {
            return None;
        }
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        let name = path
            .rsplit('/')
            .next()
            .map(decode)
            .filter(|n| !n.is_empty() && *n != host)
            .unwrap_or_else(|| "Torrent link".into());
        (Locator::Torrent(input.to_owned()), name, host)
    } else {
        return None;
    };
    let mut candidate = Candidate::new(
        name,
        locator,
        Provenance {
            provider: "manual".into(),
            host,
            ..Default::default()
        },
    );
    candidate.confidence = Confidence::Medium;
    candidate.doubt = Some("added by you".into());
    Some(candidate)
}

/// What a torrent link led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// A `.torrent` file that parses.
    Torrent(Vec<u8>),
    /// A magnet link the server redirected to.
    Magnet(String),
}

/// Download a `.torrent` file, at most 16 MiB, and check it parses. Jackett
/// and Prowlarr answer a download link for a magnet-only indexer with a
/// redirect to the magnet, which is returned instead. The URL never appears
/// in the error.
pub fn fetch_torrent(http: &Http, url: &str) -> Result<Fetched> {
    let reply = http.exchange("torrent", http.client().get(url), TORRENT_MAX_BYTES)?;
    if (300..400).contains(&reply.status)
        && let Some(magnet) = reply.location.as_ref().filter(|l| {
            l.get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("magnet:"))
        })
    {
        return Ok(Fetched::Magnet(format!("magnet:{}", &magnet[7..])));
    }
    let body = crate::classify("torrent", reply)?;
    crate::metainfo::Metainfo::parse(&body).map_err(|e| Error {
        provider: "torrent",
        failure: Failure::Parse(format!("not a torrent file: {e}")),
        body: String::new(),
    })?;
    Ok(Fetched::Torrent(body))
}

fn query_value(url: &str, key: &str) -> Option<String> {
    url.split_once('?')?.1.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_owned())
    })
}

/// Percent-decoding with `+` as a space.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high * 16 + low) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A two-letter code from an Archive or PeerTube language field such as
/// "eng", "English" or "en; fr".
fn language_code(text: &str) -> Option<String> {
    let first = text.split([';', ',']).next()?.trim().to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(two, three, name)| {
            first == *two || first == *three || first == name.to_ascii_lowercase()
        })
        .map(|(two, _, _)| (*two).to_owned())
        .or_else(|| {
            let code = normalize_language(&first);
            (code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase())).then_some(code)
        })
}

/// An Archive or PeerTube source as a candidate. Both are web seeded.
fn from_source(source: Source, confidence: (Confidence, Option<String>)) -> Candidate {
    let mut candidate = Candidate::new(
        source.title,
        Locator::Torrent(source.torrent),
        Provenance {
            provider: source.provider.into(),
            host: source.host,
            page: Some(source.page),
            published: source.published,
            license: source.license,
            ..Default::default()
        },
    );
    candidate.file = Some(source.file).filter(|f| !f.is_empty());
    candidate.size = source.size;
    candidate.height = source.height;
    candidate.seconds = source.seconds;
    candidate.language = source.language.as_deref().and_then(language_code);
    candidate.web_seeded = true;
    (candidate.confidence, candidate.doubt) = confidence;
    candidate
}

fn archive(http: &Http, request: &Request) -> Result<Vec<Candidate>> {
    let archive = Archive::new(http);
    let items = archive.search(&request.title, 8)?;
    let movie = request.episode.is_none();
    let mut candidates = Vec::new();
    let mut fetched = 0;
    let mut first_error = None;
    for item in items {
        if fetched >= ARCHIVE_ITEMS {
            break;
        }
        let year = if movie { request.year } else { None };
        let item_year =
            year_in(&item.year).or_else(|| year_beyond(&item.title, &request.title, year));
        if mismatch(&item.title, &request.title, year, item_year, None, None).is_some() {
            continue;
        }
        fetched += 1;
        let sources = match archive.sources(&item.identifier) {
            Ok(sources) => sources,
            Err(e) => {
                log::warn!("Skipped an Archive item: {e}");
                first_error.get_or_insert(e);
                continue;
            }
        };
        let mut scored: Vec<(Source, (Confidence, Option<String>))> = sources
            .into_iter()
            .map(|s| {
                let name = if movie {
                    match item_year {
                        Some(y) => format!("{} {y}", item.title),
                        None => item.title.clone(),
                    }
                } else {
                    format!("{} {}", item.title, s.file)
                };
                let c = confidence(&name, request);
                (s, c)
            })
            .collect();
        // Originals come first; a matching episode file beats that.
        scored.sort_by_key(|(_, c)| std::cmp::Reverse(c.0));
        candidates.extend(
            scored
                .into_iter()
                .take(ARCHIVE_FILES)
                .map(|(s, c)| from_source(s, c)),
        );
    }
    match first_error {
        Some(e) if candidates.is_empty() => Err(e),
        _ => Ok(candidates),
    }
}

fn peertube(http: &Http, host: &str, request: &Request) -> Result<Vec<Candidate>> {
    let peertube = PeerTube::new(http);
    let (_, hits) = peertube.search(host, &request.title, 5)?;
    let mut candidates = Vec::new();
    for hit in hits
        .into_iter()
        .filter(|h| !h.live)
        .map(|h| {
            let c = confidence(&h.name, request);
            (h, c)
        })
        .filter(|(_, c)| c.0 != Confidence::Low)
        .take(PEERTUBE_VIDEOS)
    {
        match peertube.sources(host, &hit.0.uuid) {
            Ok(sources) => {
                candidates.extend(sources.into_iter().map(|s| from_source(s, hit.1.clone())))
            }
            Err(e) => log::warn!("Skipped a PeerTube video: {e}"),
        }
    }
    Ok(candidates)
}

/// A Torznab or feed item as a candidate, if it can be fetched.
fn from_item(item: &Item, provider: &str, label: &str, request: &Request) -> Option<Candidate> {
    let mut locators = Vec::new();
    // Anything else would be read as a local or network file path.
    if let Some(magnet) = item.magnet.as_ref().filter(|m| m.starts_with("magnet:")) {
        locators.push(Locator::Magnet(magnet.clone()));
    }
    if let Some(torrent) = &item.torrent {
        locators.push(Locator::Torrent(torrent.clone()));
    }
    let mut locators = locators.into_iter();
    let first = locators.next()?;
    let mut candidate = Candidate::new(
        item.title.clone(),
        first,
        Provenance {
            provider: provider.into(),
            // Torznab endpoints and feeds are private: any part of their
            // addresses, even a subdomain, can carry the viewer's passkey.
            // Provenance is saved, so it names them by the viewer's label.
            host: label.to_owned(),
            indexer: item.indexer.clone(),
            page: None,
            seeders: item.seeders,
            peers: item.peers,
            published: item.published.clone(),
            license: None,
        },
    );
    candidate.locators.extend(locators);
    candidate.info_hash = item.info_hash.clone().or(candidate.info_hash);
    candidate.size = item.size;
    candidate.height = item.height;
    let same_imdb = item.imdb.is_some() && item.imdb == request.imdb;
    candidate.pack = pack(&item.title, request);
    (candidate.confidence, candidate.doubt) = match confidence(&item.title, request) {
        // The indexer's IMDb ID settles a film; an episode still needs
        // its number.
        _ if same_imdb && request.episode.is_none() => (Confidence::High, None),
        // A torrent of the whole season: the episode's file is chosen by
        // its name once the file list arrives, and a pack without one is
        // passed over.
        _ if candidate.pack => match (
            year_beyond(&item.title, &request.title, request.year),
            request.year,
        ) {
            (Some(found), Some(began)) if found < began - 1 => {
                (Confidence::Low, Some("earlier than the series".into()))
            }
            _ => (Confidence::High, None),
        },
        c => c,
    };
    Some(candidate)
}

/// Whether `name` is a pack of the requested episode's season.
fn pack(name: &str, request: &Request) -> bool {
    request
        .episode
        .is_some_and(|(season, _)| season_pack(name, &request.title, season))
}

fn torznab_endpoint(http: &Http, endpoint: &Endpoint, request: &Request) -> Result<Vec<Candidate>> {
    let torznab = Torznab::new(http, &endpoint.url, endpoint.key.clone());
    let items = match (request.episode, &request.imdb) {
        (Some((season, episode)), _) => {
            let show = &request.title;
            // The season is asked at the same time, for its packs: an old
            // series is often seeded only as whole seasons. Its requests are
            // kept short so that a slow answer cannot hold the episode's own
            // results past the search's deadline.
            let (episodes, packs) = std::thread::scope(|scope| {
                let packs = scope.spawn(|| {
                    Torznab::new(http, &endpoint.url, endpoint.key.clone())
                        .timeout(PACK_TIMEOUT)
                        .search(&Query::Season { show, season })
                });
                let episodes = torznab.search(&Query::Episode {
                    show,
                    season,
                    episode,
                });
                (episodes, packs.join())
            });
            let packs: Vec<Item> = match packs {
                Ok(Ok(items)) => items
                    .into_iter()
                    .filter(|item| season_pack(&item.title, show, season))
                    .collect(),
                // Packs only add to what the episode's own search finds.
                _ => Vec::new(),
            };
            match episodes {
                Ok(mut items) => {
                    items.extend(packs);
                    items
                }
                Err(_) if !packs.is_empty() => packs,
                Err(e) => return Err(e),
            }
        }
        (None, Some(imdb)) => torznab.search(&Query::Movie {
            imdb,
            title: &request.title,
        })?,
        (None, None) => torznab.search_text(&request.title, false)?,
    };
    Ok(items
        .iter()
        .filter_map(|item| from_item(item, "torznab", &endpoint.label, request))
        .collect())
}

fn feed_source(http: &Http, feed: &FeedSource, request: &Request) -> Result<Vec<Candidate>> {
    let items = torznab::feed(http, &feed.url)?;
    Ok(items
        .iter()
        .filter(|item| contains_title(&item.title, &request.title))
        .filter_map(|item| from_item(item, "feed", &feed.label, request))
        .filter(|c| c.confidence != Confidence::Low)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn movie(title: &str, year: i32) -> Request {
        Request {
            kind: Some(TitleKind::Movie),
            title: title.into(),
            year: Some(year),
            ..Default::default()
        }
    }

    /// A response: status, extra header lines and body.
    type Response = (u16, Vec<String>, Vec<u8>);

    /// Serve requests on a local port until the test ends. `route` sees
    /// the path and the whole request head.
    fn serve(route: impl Fn(&str, &str) -> Response + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, headers, body) = route(&path, &head);
                let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                for h in &headers {
                    out += h;
                    out += "\r\n";
                }
                if !headers.iter().any(|h| h == "X-No-Length: 1") {
                    out += &format!("Content-Length: {}\r\n", body.len());
                }
                out += "\r\n";
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        format!("http://{address}")
    }

    #[test]
    fn confidence_for_films_and_episodes() {
        let night = movie("Night of the Living Dead", 1968);
        assert_eq!(
            confidence("Night.of.the.Living.Dead.1968.1080p", &night),
            (Confidence::High, None)
        );
        assert_eq!(
            confidence("Night of the Living Dead", &night).0,
            Confidence::Medium
        );
        // The 1990 remake.
        let (c, why) = confidence("Night of the Living Dead 1990 720p", &night);
        assert_eq!(
            (c, why.as_deref()),
            (Confidence::Low, Some("different year"))
        );
        assert_eq!(
            confidence("Dawn of the Dead 1978", &night).0,
            Confidence::Low
        );

        let who = Request {
            kind: Some(TitleKind::Series),
            title: "Doctor Who".into(),
            year: Some(2005),
            episode: Some((4, 1)),
            episode_name: Some("Partners in Crime".into()),
            ..Default::default()
        };
        assert_eq!(
            confidence("Doctor.Who.2005.S04E01.720p.WEB", &who),
            (Confidence::High, None)
        );
        assert_eq!(
            confidence("S04E01 - Partners in Crime.mp4", &who).0,
            Confidence::Medium
        );
        let (c, why) = confidence("Doctor Who S04 Complete 1080p", &who);
        assert_eq!(c, Confidence::Medium);
        assert!(why.unwrap().contains("season pack"));
        assert_eq!(
            confidence("Doctor Who Confidential S04E01", &who),
            (
                Confidence::Low,
                Some("it is another series, with a longer name".into())
            )
        );
        assert_eq!(
            confidence("Doctor.Who.S04E02.720p", &who).0,
            Confidence::Low
        );
    }

    #[test]
    fn common_spellings_of_a_title_are_confident() {
        let show = |title: &str, episode| Request {
            kind: Some(TitleKind::Series),
            title: title.into(),
            episode: Some(episode),
            ..Default::default()
        };
        let mut wrong = Vec::new();
        for (title, episode, name) in [
            (
                "Grey's Anatomy",
                (20, 1),
                "Greys.Anatomy.S20E01.1080p.WEB.h264-GRP",
            ),
            (
                "Grey’s Anatomy",
                (20, 1),
                "Greys.Anatomy.S20E01.1080p.WEB.h264-GRP",
            ),
            ("Grey's Anatomy", (20, 1), "Grey.s.Anatomy.S20E01.1080p"),
            ("Shōgun", (1, 1), "Shogun.2024.S01E01.1080p.WEB.h264-GRP"),
            (
                "The Office",
                (2, 5),
                "The.Office.US.S02E05.720p.BluRay.x264-GRP",
            ),
            ("The Office", (2, 5), "the.office.us.s02e05.720p.mkv"),
            ("The Office", (2, 5), "The.Office.US.S02E05.720p-Us"),
            ("Konuşanlar", (1, 31), "Konusanlar.S01E31.1080p.WEB-DL"),
            ("Kızılcık Şerbeti", (3, 10), "Kizilcik.Serbeti.S03E10.1080p"),
            ("Istanbul", (1, 1), "İstanbul.S01E01.1080p"),
            ("This Is Us", (1, 1), "[Group] This.Is.Us.S01E01.1080p"),
            (
                "Mr. & Mrs. Smith",
                (1, 1),
                "Mr.and.Mrs.Smith.2024.S01E01.1080p.WEB-DL",
            ),
            ("Mr. & Mrs. Smith", (1, 1), "Mr.Mrs.Smith.2024.S01E01.1080p"),
            ("Will & Grace", (1, 1), "Will.and.Grace.S01E01.1080p"),
            ("Law & Order", (1, 1), "Law.and.Order.S01E01.1080p"),
            (
                "Love, Death & Robots",
                (1, 1),
                "Love.Death.and.Robots.S01E01.1080p",
            ),
        ] {
            let found = confidence(name, &show(title, episode));
            if found != (Confidence::High, None) {
                wrong.push(format!("{name} for {title}: {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        for (title, name) in [
            ("Grey's Anatomy", "Greys.Anatomy.S20.1080p.WEB.h264-GRP"),
            ("The Office", "The.Office.US.S20.1080p.BluRay"),
        ] {
            assert!(season_pack(name, title, 20), "{name}");
        }
        // A longer name is still another series.
        for (title, name) in [
            ("Grey's Anatomy", "Greys.Anatomy.B.Team.S01E01.1080p"),
            ("Chef!", "Chef's.Table.S01E01.1080p"),
            ("Chef's", "Chefs.Table.S01E01.1080p"),
            ("Law & Order", "Law.and.Order.SVU.S01E01.1080p"),
            ("Will", "Will.and.Grace.S01E01.1080p"),
            ("The Office", "The.Office.US.Superfan.S01E01.1080p"),
            // A title word, not a country.
            ("Between", "Between.Us.S01E01.1080p"),
        ] {
            assert_eq!(
                confidence(name, &show(title, (1, 1))),
                (
                    Confidence::Low,
                    Some("it is another series, with a longer name".into())
                ),
                "{name} for {title}"
            );
        }
        assert_eq!(
            confidence(
                "Schindlers.List.1993.1080p",
                &movie("Schindler's List", 1993)
            ),
            (Confidence::High, None)
        );
    }

    #[test]
    fn a_title_that_is_a_year_is_not_the_release_s_date() {
        let show = |title: &str, year| Request {
            kind: Some(TitleKind::Series),
            title: title.into(),
            year: Some(year),
            episode: Some((1, 1)),
            ..Default::default()
        };
        let judged = |name: &str, request: &Request| {
            let mut item = Item::default();
            item.title = name.into();
            item.magnet = Some(format!("magnet:?xt=urn:btih:{}", "a".repeat(40)));
            let c = from_item(&item, "torznab", "idx", request).unwrap();
            (c.confidence, c.doubt)
        };
        let runner = movie("Blade Runner 2049", 2017);
        let mut wrong = Vec::new();
        for (name, request) in [
            ("1923.S01E01.1080p.WEB.H264-GRP", show("1923", 2022)),
            ("1923.2022.S01E01.1080p", show("1923", 2022)),
            ("1923 / 1923 / S01E01 [WEBRip]", show("1923", 2022)),
            ("1923.S01.1080p", show("1923", 2022)),
            ("1883.S01E01.1080p", show("1883", 2021)),
            ("1899.S01.1080p", show("1899", 2022)),
            ("Blade.Runner.2049.2017.2160p", runner.clone()),
            (
                "Бегущий по лезвию 2049 / Blade Runner 2049 (2017)",
                runner.clone(),
            ),
            ("1917.2019.1080p", movie("1917", 2019)),
            (
                "2001.A.Space.Odyssey.1968.1080p",
                movie("2001: A Space Odyssey", 1968),
            ),
            ("2012.2009.1080p", movie("2012", 2009)),
            // A film named after the year it came out.
            ("1984.1984.1080p", movie("1984", 1984)),
        ] {
            let found = judged(name, &request);
            if found != (Confidence::High, None) {
                wrong.push(format!("{name}: {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        // A date beside the title still counts.
        for (name, request, why) in [
            (
                "1923.1991.S01E01",
                show("1923", 2022),
                "earlier than the series",
            ),
            (
                "1923.1991.S01.1080p",
                show("1923", 2022),
                "earlier than the series",
            ),
            ("1984.1956.1080p", movie("1984", 1984), "different year"),
            (
                "Blade.Runner.2049.2017.1080p",
                movie("Blade Runner", 1982),
                "different year",
            ),
        ] {
            assert_eq!(
                judged(name, &request),
                (Confidence::Low, Some(why.into())),
                "{name}"
            );
        }
        // Only the title: the date is not known.
        for (name, request) in [
            ("Blade.Runner.2049.2160p", runner),
            ("1984.1080p", movie("1984", 1984)),
        ] {
            assert_eq!(
                judged(name, &request),
                (Confidence::Medium, Some("no year in the name".into())),
                "{name}"
            );
        }
    }

    #[test]
    fn manual_links() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let magnet = manual(&format!(
            " magnet:?xt=urn:btih:{hash}&dn=Night+of%20the.Living.Dead "
        ))
        .unwrap();
        assert_eq!(magnet.name, "Night of the.Living.Dead");
        assert_eq!(magnet.info_hash.as_deref(), Some(hash));
        assert_eq!(magnet.provenance[0].provider, "manual");
        assert_eq!(magnet.provenance[0].host, "magnet");
        assert_eq!(magnet.confidence, Confidence::Medium);
        let url = manual("https://t.example/dl/Film.2019.torrent?passkey=secret").unwrap();
        assert_eq!(url.name, "Film.2019.torrent");
        assert_eq!(url.provenance[0].host, "t.example");
        assert!(matches!(&url.locators[0], Locator::Torrent(u) if u.contains("passkey")));
        assert!(manual("magnet:?dn=no-hash").is_none());
        assert!(manual("ftp://x/y.torrent").is_none());
        assert!(manual("hello").is_none());
    }

    #[test]
    fn archive_and_peertube_fixtures_become_web_seeded_candidates() {
        let night = movie("Night of the Living Dead", 1968);
        let sources = crate::archive::sources_from(
            "Night.Of.The.Living.Dead_1080p",
            &fixture("archive-metadata.json"),
        )
        .unwrap();
        let c = from_source(
            sources[0].clone(),
            confidence("Night of the Living Dead 1968", &night),
        );
        assert!(c.web_seeded);
        assert_eq!(c.confidence, Confidence::High);
        assert_eq!(c.provenance[0].provider, "archive");
        assert_eq!(c.provenance[0].host, "archive.org");
        assert!(c.file.is_some());
        assert!(matches!(&c.locators[0], Locator::Torrent(u) if u.ends_with("_archive.torrent")));

        let sintel = movie("Sintel", 2010);
        let sources = crate::peertube::sources_from(
            "video.blender.org",
            "x",
            &fixture("peertube-video.json"),
        )
        .unwrap();
        let candidates: Vec<_> = sources
            .into_iter()
            .map(|s| from_source(s, confidence("Sintel", &sintel)))
            .collect();
        assert!(!candidates.is_empty());
        assert!(
            candidates
                .iter()
                .all(|c| c.web_seeded && c.height.is_some() && c.file.is_none())
        );
        assert_eq!(language_code("English"), Some("en".into()));
        assert_eq!(language_code("fre; eng"), Some("fr".into()));
        assert_eq!(language_code("Klingon"), None);
    }

    #[test]
    fn torznab_and_feed_items_become_candidates() {
        let night = movie("Night of the Living Dead", 1968);
        let items = torznab::parse("torznab", &fixture("torznab-search.xml")).unwrap();
        let candidates: Vec<_> = items
            .iter()
            .filter_map(|i| from_item(i, "torznab", "jackett", &night))
            .collect();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].confidence, Confidence::Low, "the trailer");
        assert_eq!(candidates[1].confidence, Confidence::Medium);
        assert_eq!(candidates[1].provenance[0].host, "jackett");
        assert_eq!(candidates[1].provenance[0].seeders, Some(1));
        assert_eq!(candidates[1].info_hash, None);

        let fixture_film = Request {
            imdb: Some("tt0000001".into()),
            ..movie("Torflix Fixture Film", 1950)
        };
        let items = torznab::parse("feed", &fixture("feed.xml")).unwrap();
        let film = from_item(&items[0], "feed", "mine", &fixture_film).unwrap();
        assert_eq!(film.confidence, Confidence::High);
        assert!(matches!(film.locators[0], Locator::Magnet(_)));
        assert_eq!(
            film.info_hash.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(film.provenance[0].host, "mine");
        let show = Request {
            kind: Some(TitleKind::Series),
            title: "Fixture Show".into(),
            episode: Some((1, 2)),
            ..Default::default()
        };
        let episode = from_item(&items[1], "feed", "mine", &show).unwrap();
        assert_eq!(episode.confidence, Confidence::High);
        assert_eq!(episode.height, Some(720));
        assert_eq!(episode.provenance[0].host, "mine");

        // A feed's "magnet" that is a file path is not a way to fetch it.
        let mut path = items[0].clone();
        path.magnet = Some(r"\\attacker\share\x.torrent".into());
        path.torrent = None;
        assert!(from_item(&path, "feed", "mine", &fixture_film).is_none());
    }

    #[test]
    fn search_reports_each_provider_then_done() {
        let base = serve(|path, _| match path.split('?').next().unwrap() {
            "/good/api" => (200, Vec::new(), fixture("torznab-search.xml")),
            "/bad/api" => (200, Vec::new(), fixture("torznab-error.xml")),
            "/feed.xml" => (200, Vec::new(), fixture("feed.xml")),
            _ => (404, Vec::new(), Vec::new()),
        });
        let endpoint = |label: &str, path: &str| Endpoint {
            label: label.into(),
            url: format!("{base}{path}"),
            key: Some("secret".into()),
        };
        let sources = Sources {
            archive: false,
            peertube: Vec::new(),
            torznab: vec![
                endpoint("good", "/good"),
                endpoint("bad", "/bad"),
                endpoint("cooling", "/good"),
            ],
            feeds: vec![FeedSource {
                label: "mine".into(),
                url: format!("{base}/feed.xml"),
            }],
        };
        let request = Request {
            imdb: Some("tt0063350".into()),
            ..movie("Night of the Living Dead", 1968)
        };
        let events = search(
            Arc::new(Http::new(None).unwrap()),
            sources,
            request,
            Duration::from_secs(20),
            |provider| provider == "torznab:cooling",
        );
        let events: Vec<Event> = events.iter().collect();
        assert!(matches!(events.last(), Some(Event::Done)));
        assert_eq!(events.len(), 4, "{events:?}");
        let mut good = None;
        let mut feed = None;
        let mut bad = None;
        for event in &events {
            match event {
                Event::Results {
                    provider,
                    candidates,
                    ..
                } if provider == "torznab:good" => {
                    let title = "Night of the Living Dead";
                    assert!(candidates.iter().all(|c| c.title == title));
                    good = Some(candidates.len());
                }
                Event::Results {
                    provider,
                    candidates,
                    ..
                } if provider == "feed:mine" => feed = Some(candidates.len()),
                Event::Failed {
                    provider,
                    outcome,
                    message,
                    ..
                } if provider == "torznab:bad" => {
                    assert!(!message.contains("secret") && !message.contains("127.0.0.1"));
                    bad = Some(outcome.clone());
                }
                Event::Done => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(good, Some(2));
        assert_eq!(feed, Some(0), "no feed item is this film");
        assert_eq!(bad, Some(Outcome::Unauthorized));
    }

    /// A Torznab answer listing magnets by name, with their seeders.
    fn torznab_items(items: &[(&str, char, u32)]) -> Vec<u8> {
        let mut xml = String::from(
            r#"<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#,
        );
        for (title, hash, seeders) in items {
            let hash = hash.to_string().repeat(40);
            xml += &format!(
                r#"<item><title>{title}</title><link>magnet:?xt=urn:btih:{hash}</link><torznab:attr name="seeders" value="{seeders}"/></item>"#
            );
        }
        xml += "</channel></rss>";
        xml.into_bytes()
    }

    #[test]
    fn an_episode_search_also_finds_its_season_s_packs() {
        let base = serve(|path, _| {
            let query = path.split_once('?').map(|(_, q)| q).unwrap_or_default();
            let body = if query.contains("ep=1") {
                torznab_items(&[("Bosch S04E01 Ask the Dust 2160p AMZN WEB-DL", '1', 1)])
            } else if query.contains("season=4") {
                torznab_items(&[
                    ("Bosch S04 1080p AMZN WEB-DL DDP5.1", '2', 240),
                    ("Bosch S01-S07 Complete 720p", '3', 90),
                    // Other episodes of the season, and a spin-off, are left out.
                    ("Bosch S04E05 1080p WEB", '4', 30),
                    ("Bosch Legacy S04 1080p", '5', 300),
                ])
            } else {
                torznab_items(&[])
            };
            (200, Vec::new(), body)
        });
        let endpoint = Endpoint {
            label: "idx".into(),
            url: format!("{base}/x"),
            key: Some("secret".into()),
        };
        let request = Request {
            kind: Some(TitleKind::Series),
            title: "Bosch".into(),
            year: Some(2014),
            episode: Some((4, 1)),
            episode_name: Some("Ask the Dust".into()),
            ..Default::default()
        };
        let http = Http::new(None).unwrap();
        let found = torznab_endpoint(&http, &endpoint, &request).unwrap();
        let names: Vec<(&str, bool, Confidence)> = found
            .iter()
            .map(|c| (c.name.as_str(), c.pack, c.confidence))
            .collect();
        assert_eq!(
            names,
            [
                (
                    "Bosch S04E01 Ask the Dust 2160p AMZN WEB-DL",
                    false,
                    Confidence::High
                ),
                ("Bosch S04 1080p AMZN WEB-DL DDP5.1", true, Confidence::High),
                ("Bosch S01-S07 Complete 720p", true, Confidence::High),
            ]
        );
        assert_eq!(found[1].seeders(), Some(240));

        // A pack from before the series began is another show's.
        let item = torznab::parse("torznab", &torznab_items(&[("Bosch 1990 S04", '6', 5)]))
            .unwrap()
            .remove(0);
        let c = from_item(&item, "torznab", "idx", &request).unwrap();
        assert!(c.pack);
        assert_eq!(c.confidence, Confidence::Low);
    }

    #[test]
    fn a_slow_provider_is_reported_at_the_deadline() {
        let base = serve(|_, _| {
            std::thread::sleep(Duration::from_secs(3));
            (200, Vec::new(), fixture("feed.xml"))
        });
        let sources = Sources {
            feeds: vec![FeedSource {
                label: "slow".into(),
                url: format!("{base}/feed.xml"),
            }],
            ..Default::default()
        };
        let started = Instant::now();
        let events: Vec<Event> = search(
            Arc::new(Http::new(None).unwrap()),
            sources,
            movie("X", 2000),
            Duration::from_millis(300),
            |_| false,
        )
        .iter()
        .collect();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(matches!(&events[0], Event::Failed { provider, .. } if provider == "feed:slow"));
        assert!(matches!(events[1], Event::Done));
    }

    #[test]
    fn feeds_are_fetched_only_when_changed() {
        let base = serve(|_, head| {
            if head.to_ascii_lowercase().contains("if-none-match: \"v1\"") {
                (304, Vec::new(), Vec::new())
            } else {
                (
                    200,
                    vec![
                        "ETag: \"v1\"".into(),
                        "Last-Modified: Mon, 01 Jan 2024 00:00:00 GMT".into(),
                    ],
                    fixture("feed.xml"),
                )
            }
        });
        let http = Http::new(None).unwrap();
        let url = format!("{base}/feed.xml");
        let (items, etag, modified) = torznab::feed_conditional(&http, &url, None, None)
            .unwrap()
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(etag.as_deref(), Some("\"v1\""));
        assert_eq!(modified.as_deref(), Some("Mon, 01 Jan 2024 00:00:00 GMT"));
        let again =
            torznab::feed_conditional(&http, &url, etag.as_deref(), modified.as_deref()).unwrap();
        assert!(again.is_none());
    }

    #[test]
    fn torrent_downloads_are_capped_and_checked() {
        let torrent = b"d4:infod6:lengthi1e4:name5:a.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee".to_vec();
        let big = vec![b'x'; (TORRENT_MAX_BYTES + 1) as usize];
        let base = serve(move |path, _| match path.split('?').next().unwrap() {
            "/ok.torrent" => (200, Vec::new(), torrent.clone()),
            "/big.torrent" => (200, Vec::new(), big.clone()),
            "/sneaky.torrent" => (200, vec!["X-No-Length: 1".into()], big.clone()),
            "/page.torrent" => (200, Vec::new(), b"<html>sign in</html>".to_vec()),
            _ => (404, Vec::new(), Vec::new()),
        });
        let http = Http::new(None).unwrap();
        let Fetched::Torrent(bytes) =
            fetch_torrent(&http, &format!("{base}/ok.torrent?passkey=secret")).unwrap()
        else {
            panic!("not a torrent");
        };
        assert!(bytes.starts_with(b"d4:info"));
        for path in ["/big.torrent", "/sneaky.torrent", "/page.torrent"] {
            let url = format!("{base}{path}?passkey=secret");
            let error = fetch_torrent(&http, &url).unwrap_err().to_string();
            assert!(
                !error.contains("secret") && !error.contains("127.0.0.1"),
                "{error}"
            );
            assert!(matches!(
                fetch_torrent(&http, &url).unwrap_err().failure,
                Failure::Parse(_)
            ));
        }
    }

    #[test]
    fn a_download_link_redirecting_to_a_magnet_yields_the_magnet() {
        let magnet = format!(
            "magnet:?xt=urn:btih:{}&dn=The.Flash.S01E01&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce",
            "a".repeat(40)
        );
        let location = magnet.clone();
        let base = serve(move |path, _| match path.split('?').next().unwrap() {
            "/dl/tpb/" => (302, vec![format!("Location: {location}")], Vec::new()),
            "/dl/hop/" => (301, vec!["Location: /dl/tpb/?file=x".into()], Vec::new()),
            _ => (404, Vec::new(), Vec::new()),
        });
        let http = Http::new(None).unwrap();
        for path in ["/dl/tpb/?jackett_apikey=s&file=x", "/dl/hop/?file=x"] {
            let fetched = fetch_torrent(&http, &format!("{base}{path}")).unwrap();
            assert_eq!(fetched, Fetched::Magnet(magnet.clone()), "{path}");
        }
    }

    #[test]
    fn private_providers_keep_no_address_or_reply() {
        let echoed = Error {
            provider: "torznab",
            failure: Failure::Status(500),
            body: "bad request https://idx.example/api?apikey=s3cret".into(),
        };
        assert_eq!(private_message(&echoed), "HTTP 500");
        let slow = Error {
            provider: "torznab",
            failure: Failure::Timeout(Duration::from_secs(60)),
            body: String::new(),
        };
        assert_eq!(private_message(&slow), "No answer within 60 s");
        assert!(private("torznab:Home") && private("feed:Mine") && !private("archive"));
        let items = torznab::parse("torznab", &fixture("torznab-search.xml")).unwrap();
        assert!(items.iter().any(|i| i.page.is_some()));
        let night = movie("Night of the Living Dead", 1968);
        let candidates: Vec<_> = items
            .iter()
            .filter_map(|i| from_item(i, "torznab", "Home", &night))
            .collect();
        assert!(!candidates.is_empty());
        assert!(candidates.iter().all(|c| c.provenance[0].page.is_none()));
        assert!(candidates.iter().all(|c| c.provenance[0].host == "Home"));
    }
}
