//! Finding, checking and adding sources for a catalog title, and opening a
//! saved source as the target of a quality switch. Everything here blocks:
//! run it on a worker.
//!
//! Torznab endpoints and feeds can carry keys in their URLs, so they live in
//! the OS credential store as one JSON secret, never in the database or the
//! logs. The indexers of a connected Jackett or Prowlarr are endpoints like
//! any other, kept in step with its list. PeerTube instances and the Archive
//! switch are device settings.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_core::policy::availability::{
    DEADLINE_MS, EARLY_MS, GRACE_MS, Probe, SAVED_SILENCE_MS, SETTLE_MS, START_NOBODY_MS,
    START_SILENCE_MS, Slow, Start, Verdict, WAVE_MS, WIDTH, bitrate, decide, keeps_up, least_slow,
    nobody_there, played_prepared, start, worth_measuring,
};
use torflix_core::policy::health::Health;
use torflix_core::policy::prefetch::TOO_SLOW;
use torflix_core::policy::release::{
    Candidate, Locator, Preferences, Ranked, Verified, Want, confident,
};
use torflix_core::policy::torrent::{TorrentFile, choose_video, named_video, sidecars};
use torflix_core::{DeviceSettings, ProfileSettings};
use torflix_media::Source;
use torflix_providers::Http;
use torflix_providers::indexers::{self, Indexer, Place, Program};
use torflix_providers::matching::{EpisodeWant, episode_mismatch};
use torflix_providers::search::{Endpoint, FeedSource, Fetched, Request, Sources};
use torflix_providers::torznab::{IdKind, SeriesId};
use torflix_store::{NewSource, NewTorrent};
use torflix_torrent::{Cache, Cancel, Engine, Metainfo};

use crate::Config;
use crate::platform::credentials::{Credentials, Storage};
use crate::torrents;

/// The credential that holds the viewer's Torznab endpoints and feeds.
pub const SECRET: &str = "sources";

/// Verification checks the container in this much of the start of a file.
const VERIFY_BYTES: usize = 2 << 20;
/// Verification gives up after this long without the bytes it needs.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(45);
/// A swarm that has sent nothing at all after this long is not sharing the
/// file now.
const FIRST_BYTE: Duration = Duration::from_secs(10);
/// As [`FIRST_BYTE`] for a search nobody waits on. A swarm's peers may
/// take a second try to connect.
const FIRST_BYTE_PATIENT: Duration = Duration::from_secs(30);
/// The rate is measured for at least this long after the first byte, and
/// no longer than [`MEASURE_MAX`]: a swarm that keeps up is known early.
const MEASURE_MIN: Duration = Duration::from_millis(1500);
const MEASURE_MAX: Duration = Duration::from_secs(6);
/// A start that arrives at least [`PLENTY`] times as fast as its file plays
/// has shown enough this long after its first byte, once its container is
/// here: most starts are of such swarms, and each would otherwise spend a
/// second being watched for nothing.
const MEASURE_SURE: Duration = Duration::from_millis(500);
const PLENTY: u64 = 3;
/// When somebody waits, a start whose container is not here this long after
/// its first byte gets company, however little its file needs: a light
/// file's trickle keeps up with its bitrate and still leaves the viewer
/// waiting for the megabytes a player opens with.
const HEAD_DUE: Duration = Duration::from_millis(2500);
/// As [`MEASURE_MIN`] and [`MEASURE_MAX`] for a search nobody waits on. A
/// thin swarm sends its first seconds in a burst and then a fraction of
/// what the file needs: read for longer, it is passed over here, and not
/// a minute into preparing it.
const MEASURE_MIN_PATIENT: Duration = Duration::from_secs(5);
const MEASURE_MAX_PATIENT: Duration = Duration::from_secs(10);

/// How long a start is waited for and read to judge its swarm.
#[derive(Clone, Copy)]
struct Patience {
    /// A swarm that sent nothing at all for this long is given up.
    silence: Duration,
    /// The rate is taken at least this long after the first byte.
    least: Duration,
    /// And at most this long.
    most: Duration,
    /// A rate of [`PLENTY`] times the bitrate is taken this soon.
    sure: Duration,
    /// The container is late after this long at most: see [`head_due`].
    head: Duration,
}

impl Patience {
    /// Somebody pressed Play and waits.
    const PLAY: Self = Self {
        silence: FIRST_BYTE,
        least: MEASURE_MIN,
        most: MEASURE_MAX,
        sure: MEASURE_SURE,
        head: HEAD_DUE,
    };
    /// A search in the background.
    const BACKGROUND: Self = Self {
        silence: FIRST_BYTE_PATIENT,
        least: MEASURE_MIN_PATIENT,
        most: MEASURE_MAX_PATIENT,
        // A burst proves nothing to a search that prepares minutes of it.
        sure: MEASURE_MIN_PATIENT,
        head: MEASURE_MAX_PATIENT,
    };
    /// A start that was far too slow, read once more for somebody who
    /// waits: it is given longer to get going.
    const AGAIN: Self = Self {
        most: MEASURE_MAX_PATIENT,
        ..Self::PLAY
    };
}
/// While measuring, at most this much is read past the start.
const MEASURE_BYTES: u64 = 96 << 20;
/// Releases one search for something to play asks at most.
pub const ASK_MAX: usize = WIDTH * 3;
/// Starts measured before settling for the least slow one.
const MEASURE_TRIES: usize = 6;
/// Starts that came nowhere near their bitrate and are read once more
/// before the viewer is told that nothing is fast enough. A lone seeder
/// often trickles for its first seconds and sends well after them, and a
/// thin swarm has nobody else to turn to.
const SECOND_LOOKS: usize = 2;
/// A start that has sent nothing after this long gets company: the next
/// release that answered is read beside it.
const HEDGE: Duration = Duration::from_secs(3);
/// A start read ahead of its turn gets company sooner. Whatever it sends is
/// kept until its turn comes, so reading the next release beside it decides
/// nothing: it only finds out sooner which of them has anybody sending. A
/// swarm that sends has usually sent its first byte by then, and reads that
/// arrive together share the line.
const EARLY_HEDGE: Duration = Duration::from_secs(2);
/// So does a start that has been arriving for this long, slower than its
/// file plays: its verdict takes [`MEASURE_MAX`], and the next release
/// need not wait for it.
const LAG: Duration = Duration::from_secs(2);

/// How long after its first byte a start may take to deliver its container
/// before another release is read beside it: the time the container takes
/// at the bitrate the file plays at, no less than [`LAG`] and no more than
/// `most`. A swarm can send plenty of a file and still not its beginning,
/// and nothing plays until that is there.
fn head_due(needed_bps: Option<u64>, most: Duration) -> Duration {
    needed_bps
        .map_or(most, |needed| {
            Duration::from_millis(VERIFY_BYTES as u64 * 8_000 / needed.max(1))
        })
        .clamp(LAG, most.max(LAG))
}
/// Starts read at the same time at most.
const READS: usize = 3;
/// A start that has had nothing for this long no longer counts among them:
/// three torrents that answer and send nothing must not keep a fourth from
/// being read until one of them is given up. A read that receives nothing
/// takes none of the line from the others.
const STALE: Duration = Duration::from_secs(3);
/// A start's rate is also taken over its last seconds: a swarm speeds up
/// as its peers connect.
const RECENT: Duration = Duration::from_secs(2);
/// An episode and a film whose runtime nobody states are taken to run this
/// long, to estimate the bitrate a file needs.
pub const EPISODE_SECONDS: u64 = 45 * 60;
pub const FILM_SECONDS: u64 = 100 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedEndpoint {
    pub label: String,
    pub url: String,
    /// None for an indexer of a connected program, whose key it is.
    #[serde(default)]
    pub key: Option<String>,
    /// The viewer turned it off: it keeps its place and is not asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// The program it belongs to no longer lists it: it keeps its place, is
    /// not asked, and is again once it is back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// A Jackett or Prowlarr whose indexers are read from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProgram {
    pub program: Program,
    /// Its own address, as [`indexers::root`] gives it.
    pub url: String,
    pub key: String,
}

impl SavedProgram {
    /// Where in this program `endpoint` leads, if to it. The same key tells
    /// it under another of the computer's names.
    pub fn holds(&self, endpoint: &SavedEndpoint) -> Option<Place> {
        let place = indexers::place(&endpoint.url)?;
        let key = endpoint.key.as_ref().or(place.key.as_ref());
        let ours = place.program == self.program
            && (indexers::same_root(&place.root, &self.url) || key == Some(&self.key));
        ours.then_some(place)
    }
}

/// What reading a program's list changed, by label.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<String>,
    /// No longer listed, or listed again.
    pub gone: Vec<String>,
    pub back: Vec<String>,
    /// Endpoints left out because they asked the same indexers once more.
    pub twice: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFeed {
    pub label: String,
    pub url: String,
}

/// Endpoints and feeds the viewer brings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub torznab: Vec<SavedEndpoint>,
    #[serde(default)]
    pub feeds: Vec<SavedFeed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<SavedProgram>,
}

impl Saved {
    pub fn load(credentials: &Credentials) -> Self {
        Self::read(credentials)
            .inspect_err(|e| log::warn!("Cannot read the saved sources: {e}"))
            .unwrap_or_default()
    }

    /// The saved sources, or why the credential store cannot read them now.
    pub fn read(credentials: &Credentials) -> Result<Self, String> {
        Ok(credentials
            .read(SECRET)?
            .and_then(|json| {
                serde_json::from_str(&json)
                    .inspect_err(|e| log::warn!("Ignoring unreadable saved sources: {e}"))
                    .ok()
            })
            .unwrap_or_default())
    }

    pub fn save(&self, credentials: &mut Credentials) -> Storage {
        let json = serde_json::to_string(self).expect("serializable");
        credentials.set(SECRET, &json)
    }

    /// The endpoints a search asks.
    pub fn asked(&self) -> impl Iterator<Item = &SavedEndpoint> {
        self.torznab.iter().filter(|e| !e.off && !e.gone)
    }

    /// The connected program that `endpoint` belongs to.
    pub fn program_of(&self, endpoint: &SavedEndpoint) -> Option<&SavedProgram> {
        self.programs.iter().find(|p| p.holds(endpoint).is_some())
    }

    /// Keep `program`, and bring its endpoints in step with the indexers it
    /// lists. One that is here already, entered by hand or read before,
    /// keeps its label and its place in the order. One not listed stays, and
    /// is not asked. New ones take the place of an endpoint that asked all of
    /// them at once, which goes, or else come last.
    pub fn connect(&mut self, program: SavedProgram, listed: &[Indexer]) -> Changes {
        let known = self.programs.iter().position(|p| {
            p.program == program.program
                && (p.key == program.key || indexers::same_root(&p.url, &program.url))
        });
        // Its address or its key may be another than before.
        let before = match known {
            Some(i) => Some(std::mem::replace(&mut self.programs[i], program.clone())),
            None => {
                self.programs.push(program.clone());
                None
            }
        };
        let mut changes = Changes::default();
        let mut seen: Vec<String> = Vec::new();
        let mut new_at = None;
        let mut kept: Vec<SavedEndpoint> = Vec::new();
        for mut endpoint in std::mem::take(&mut self.torznab) {
            let place = program
                .holds(&endpoint)
                .or_else(|| before.as_ref()?.holds(&endpoint));
            match place.map(|p| p.id) {
                None => kept.push(endpoint),
                Some(None) if listed.is_empty() => kept.push(endpoint),
                Some(None) => {
                    new_at.get_or_insert(kept.len());
                    changes.twice.push(endpoint.label);
                }
                Some(Some(id)) if seen.contains(&id) => changes.twice.push(endpoint.label),
                Some(Some(id)) => {
                    let gone = !listed.iter().any(|i| i.id == id);
                    if gone != endpoint.gone {
                        let moved = if gone {
                            &mut changes.gone
                        } else {
                            &mut changes.back
                        };
                        moved.push(endpoint.label.clone());
                    }
                    endpoint.gone = gone;
                    endpoint.url = program.program.endpoint(&program.url, &id);
                    endpoint.key = None;
                    seen.push(id);
                    kept.push(endpoint);
                }
            }
        }
        let new = listed.iter().filter(|i| !seen.contains(&i.id));
        for (at, indexer) in (new_at.unwrap_or(kept.len())..).zip(new) {
            let label = free_label(&indexer.name, &kept);
            changes.added.push(label.clone());
            let endpoint = SavedEndpoint {
                label,
                url: program.program.endpoint(&program.url, &indexer.id),
                ..Default::default()
            };
            kept.insert(at, endpoint);
        }
        self.torznab = kept;
        changes
    }

    /// Forget the program at `url` with its key, and its endpoints, which
    /// need that key.
    pub fn disconnect(&mut self, url: &str) {
        let Some(at) = self.programs.iter().position(|p| p.url == url) else {
            return;
        };
        let program = self.programs.remove(at);
        self.torznab.retain(|e| program.holds(e).is_none());
    }
}

/// `name`, or with a number after it when an endpoint has that label: health
/// and trust go by the label.
fn free_label(name: &str, taken: &[SavedEndpoint]) -> String {
    let free = |label: &String| !taken.iter().any(|e| e.label.eq_ignore_ascii_case(label));
    std::iter::once(name.to_owned())
        .chain((2..).map(|n| format!("{name} {n}")))
        .find(free)
        .expect("numbers do not run out")
}

/// The host of a URL, which is safe to show where the URL is not.
pub fn host(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Check a Torznab endpoint or feed URL before saving it.
pub fn valid_url(url: &str) -> Result<(), &'static str> {
    let url = url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Use an http:// or https:// address");
    }
    if host(url).is_empty() || url.chars().any(char::is_whitespace) {
        return Err("That address has no host");
    }
    Ok(())
}

/// What the search may use.
pub fn sources(device: &DeviceSettings, saved: &Saved) -> Sources {
    Sources {
        archive: device.archive_search,
        peertube: device.peertube_hosts.clone(),
        torznab: saved
            .asked()
            .map(|e| Endpoint {
                label: e.label.clone(),
                url: e.url.clone(),
                key: e
                    .key
                    .clone()
                    .or_else(|| Some(saved.program_of(e)?.key.clone())),
            })
            .collect(),
        feeds: saved
            .feeds
            .iter()
            .map(|f| FeedSource {
                label: f.label.clone(),
                url: f.url.clone(),
            })
            .collect(),
    }
}

/// Every provider the search would ask, for health and skip decisions.
pub fn provider_names(sources: &Sources) -> Vec<String> {
    let mut names = Vec::new();
    if sources.archive {
        names.push("archive".to_owned());
    }
    names.extend(sources.peertube.iter().map(|h| format!("peertube:{h}")));
    names.extend(
        sources
            .torznab
            .iter()
            .map(|e| format!("torznab:{}", e.label)),
    );
    names.extend(sources.feeds.iter().map(|f| format!("feed:{}", f.label)));
    names
}

/// The search for a movie, or for one episode of a series.
pub fn request(title: &CatalogTitle, episode: Option<&CatalogEpisode>) -> Request {
    Request {
        kind: Some(title.kind),
        title: title.name.clone(),
        year: title.year,
        imdb: title.id(ids::IMDB).map(str::to_owned),
        series_ids: IdKind::ALL
            .into_iter()
            .filter_map(|kind| {
                let catalog = match kind {
                    IdKind::Tvdb => ids::TVDB,
                    IdKind::Tmdb => ids::TMDB_TV,
                    IdKind::Imdb => ids::IMDB,
                    IdKind::TvMaze => ids::TVMAZE,
                };
                SeriesId::new(kind, title.id(catalog)?)
            })
            .collect(),
        episode: episode.and_then(CatalogEpisode::release_number),
        episode_name: episode.map(|e| e.name.clone()).filter(|n| !n.is_empty()),
        runtime_minutes: title.runtime,
    }
}

/// The profile's wishes. The caller adds the indexer order from
/// [`trusted`].
pub fn preferences(settings: &ProfileSettings) -> Preferences {
    Preferences {
        quality: settings.quality,
        insist: settings.insist_quality,
        hdr: settings.hdr,
        audio: settings.first_audio(),
        understood: settings.understood.clone(),
        trusted: Vec::new(),
    }
}

/// Torznab endpoints, then feeds, by label in the order Settings lists them:
/// the most trusted first.
pub fn trusted(saved: &Saved) -> Vec<String> {
    saved
        .torznab
        .iter()
        .map(|e| e.label.clone())
        .chain(saved.feeds.iter().map(|f| f.label.clone()))
        .collect()
}

pub fn want(title: &CatalogTitle) -> Want {
    Want {
        runtime_minutes: title.runtime,
        original_language: title.original_language.clone(),
        edition: None,
    }
}

/// The library title for a movie or an episode.
pub fn work_title(title: &CatalogTitle, episode: Option<&CatalogEpisode>) -> String {
    let name = match (title.kind, episode) {
        (TitleKind::Series, Some(e)) => {
            let number = match e.number {
                Some(n) => format!("S{:02}E{n:02}", e.season),
                None => format!("S{:02} special", e.season),
            };
            if e.name.is_empty() {
                format!("{} {number}", title.name)
            } else {
                format!("{} {number} · {}", title.name, e.name)
            }
        }
        _ => match title.year {
            Some(year) => format!("{} ({year})", title.name),
            None => title.name.clone(),
        },
    };
    name.chars().take(torflix_core::model::TITLE_MAX).collect()
}

/// Fetch a candidate's metainfo, trying each way it can be fetched.
pub fn resolve(
    candidate: &Candidate,
    http: &Http,
    config: &Config,
    device: &DeviceSettings,
    cancel: &Cancel,
) -> Result<Metainfo, String> {
    let engine = torrents::engine(config, device)?;
    resolve_on(&|| Ok(&engine), candidate, http, config, cancel)
}

/// As [`resolve`], through an engine that may be fetching others at the
/// same time. The engine is asked for only while it is used, so a slow
/// download of a torrent file does not keep it alive.
fn resolve_on<E: std::ops::Deref<Target = Engine>>(
    engine: &dyn Fn() -> Result<E, String>,
    candidate: &Candidate,
    http: &Http,
    config: &Config,
    cancel: &Cancel,
) -> Result<Metainfo, String> {
    let mut errors = Vec::new();
    for locator in &candidate.locators {
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        let found = match locator {
            Locator::Magnet(link) => {
                engine().and_then(|engine| torrents::resolve_on(&engine, link, config, cancel))
            }
            Locator::File(path) => {
                engine().and_then(|engine| torrents::resolve_on(&engine, path, config, cancel))
            }
            Locator::Torrent(url) => match torflix_providers::search::fetch_torrent(http, url) {
                Ok(Fetched::Torrent(bytes)) => {
                    engine().and_then(|engine| torrents::read_on(&engine, &bytes))
                }
                Ok(Fetched::Magnet(link)) => {
                    engine().and_then(|engine| torrents::resolve_on(&engine, &link, config, cancel))
                }
                Err(e) => Err(e.to_string()),
            },
        };
        match found {
            Ok(metainfo) => {
                if let Some(expected) = &candidate.info_hash
                    && *expected != metainfo.info_hash
                {
                    errors.push("the torrent is not the one listed".to_owned());
                    continue;
                }
                return Ok(metainfo);
            }
            Err(e) => errors.push(e),
        }
    }
    Err(match errors.len() {
        0 => "It names no torrent".into(),
        _ => errors.join("; "),
    })
}

/// The video of a resolved candidate that holds the wanted film or episode:
/// the file its provider named, else the episode's file by its number.
/// `Ok(None)` leaves the choice to the viewer. A season pack must hold the
/// episode under a name that passes the checks a release name does, such
/// as another show's or another episode's title. In a pack that is the
/// show's by its ID, only the number is checked. Otherwise it is not this
/// episode's release, and the error says why.
pub fn video_for(
    candidate: &Candidate,
    files: &[TorrentFile],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
) -> Result<Option<usize>, String> {
    let number = episode.and_then(CatalogEpisode::release_number);
    let chosen =
        named_video(files, candidate.file.as_deref()).or_else(|| choose_video(files, number));
    let (true, Some(episode), Some(number)) = (candidate.pack, episode, number) else {
        return Ok(chosen);
    };
    let label = format!("S{:02}E{:02}", number.0, number.1);
    let Some(file) = chosen else {
        return Err(format!("The season pack holds no file named {label}"));
    };
    if candidate.by_id {
        return Ok(Some(file));
    }
    let want = EpisodeWant {
        show: &title.name,
        year: title.year.unwrap_or(0),
        episode: number,
        name: Some(episode.name.as_str()).filter(|n| !n.is_empty()),
    };
    let path = &files[file].path;
    let name = path.rsplit('/').next().unwrap_or(path);
    match episode_mismatch(name, &want) {
        None => Ok(Some(file)),
        Some(why) => Err(format!(
            "The season pack's {label} is not this episode: {why} (“{name}”)"
        )),
    }
}

/// An engine or provider error in the viewer's words. What nobody could act
/// on, such as a deadline's internals, is left out.
pub fn plain(error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("timed out resolving") {
        "nobody answered for its torrent, so it is probably not shared any more".into()
    } else if lower.contains("no data in") || lower.contains("no answer in") {
        "nobody is sharing it right now".into()
    } else if let Some(rate) = error
        .strip_prefix(TOO_SLOW)
        .and_then(|rest| rest.strip_prefix(": "))
    {
        // "its swarm sends 1.2 of the 15.0 Mbit/s it needs"
        rate.to_owned()
    } else if lower.contains("cancelled") {
        "stopped".into()
    } else if lower.contains("not the one listed") {
        "the indexer sent a different torrent than it listed".into()
    } else if lower.contains("dns") || lower.contains("connect") || lower.contains("network") {
        "the indexer could not be reached".into()
    } else {
        let text = error.trim().trim_end_matches('.');
        let mut chars = text.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().chain(chars).collect(),
            None => "it could not be opened".into(),
        }
    }
}

/// What [`watch_start`] says when nobody sends a source that plays.
const SILENT_START: &str = "no data in";

/// Whether playback ended because its source was given up at the start,
/// so another should be found: nobody sent it, or too slowly to play.
pub fn gave_up(error: &str) -> bool {
    error.starts_with(SILENT_START) || error.starts_with(TOO_SLOW)
}

/// Watching the start of a torrent source as it plays.
pub struct StartWatch {
    done: Arc<AtomicBool>,
    verdict: Arc<Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StartWatch {
    /// Stop watching. Why the source was given up, if it was.
    pub fn finish(mut self) -> Option<String> {
        self.done.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.verdict.lock().unwrap().take()
    }
}

/// Watch the start of a torrent source as it plays. When nobody sends it,
/// or it arrives slower than the `runtime_seconds` it plays in while the
/// player waits, its reads are interrupted so that playback ends and
/// another source can take its place. With no runtime, only silence is
/// judged. A source that plays from what was prepared, with the player
/// never waiting, is not judged as a start any more once that is over: see
/// [`watch_saved`]. `limit_bps` is the viewer's own download limit in bytes a
/// second: a source is not slow because of it. While `held` is set the viewer
/// is seeing to it, and a source that ran dry is left alone.
pub fn watch_start(
    transfer: Box<dyn Fn(bool) -> torflix_torrent::Transfer + Send>,
    interrupt: Box<dyn Fn() + Send + Sync>,
    runtime_seconds: Option<u64>,
    limit_bps: Option<u32>,
    held: Arc<AtomicBool>,
) -> StartWatch {
    let done = Arc::new(AtomicBool::new(false));
    let verdict: Arc<Mutex<Option<String>>> = Arc::default();
    let thread = {
        let (done, verdict) = (done.clone(), verdict.clone());
        std::thread::spawn(move || {
            let began = Instant::now();
            let mut first: Option<Instant> = None;
            // The longest any read of the player has waited so far.
            let mut longest = 0;
            // What its engine had received before this start: one that was
            // handed over has read the beginning already, and is judged by
            // what it sends from here on.
            let before = transfer(false).received;
            while !done.load(Ordering::Acquire) {
                let mut now = transfer(false);
                now.received = now.received.saturating_sub(before);
                if first.is_none() && now.received > 0 {
                    first = Some(Instant::now());
                }
                let needed = runtime_seconds
                    .and_then(|seconds| bitrate(now.size, seconds))
                    .filter(|needed| limit_bps.is_none_or(|limit| u64::from(limit) * 8 > *needed));
                let waited = now.waiting.map(|waited| waited.as_millis() as u64);
                longest = longest.max(waited.unwrap_or(0));
                // It plays from what was prepared: the start is over, and the
                // end of what was saved, minutes later, is not judged as one.
                if first.is_none() && played_prepared(began.elapsed().as_millis() as u64, longest) {
                    let silent = Duration::from_millis(SAVED_SILENCE_MS);
                    if let Some(why) = watch_saved(&*transfer, before, silent, &held, &done) {
                        *verdict.lock().unwrap() = Some(why);
                        interrupt();
                    }
                    return;
                }
                // Not one peer is connected: nobody is there to wait for.
                if nobody_there(now.peers, now.received, waited) {
                    *verdict.lock().unwrap() = Some(format!(
                        "{SILENT_START} {} s: nobody seems to be sharing it now",
                        START_NOBODY_MS / 1000
                    ));
                    interrupt();
                    return;
                }
                let why = match start(
                    now.received,
                    first.map(|at| at.elapsed().as_millis() as u64),
                    waited,
                    needed,
                ) {
                    Start::Wait => {
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    Start::Fine => return,
                    Start::Silent => format!(
                        "{SILENT_START} {} s: nobody seems to be sharing it now",
                        START_SILENCE_MS / 1000
                    ),
                    Start::Slow {
                        rate_bps,
                        needed_bps,
                    } => format!(
                        "{TOO_SLOW}: its swarm sends {:.1} of the {:.1} Mbit/s it needs",
                        rate_bps as f64 / 1e6,
                        needed_bps as f64 / 1e6
                    ),
                };
                *verdict.lock().unwrap() = Some(why);
                interrupt();
                return;
            }
        })
    };
    StartWatch {
        done,
        verdict,
        thread: Some(thread),
    }
}

/// Watch a source that plays from what was saved until its engine sends the
/// first byte, which shows that somebody shares it. When the saved part runs
/// out, playback stands still, and nothing has come for `silent`, this
/// returns why the source is given up. `before` is what the engine had
/// received when the watch began. A wait the viewer is seeing to (`held`)
/// does not count.
fn watch_saved(
    transfer: &(dyn Fn(bool) -> torflix_torrent::Transfer + Send),
    before: u64,
    silent: Duration,
    held: &AtomicBool,
    done: &AtomicBool,
) -> Option<String> {
    let mut dry: Option<Instant> = None;
    while !done.load(Ordering::Acquire) {
        let now = transfer(false);
        if now.received > before {
            return None;
        }
        // Reading ahead can wait too, with minutes still to play.
        let stands = now.starving && now.waiting.is_some() && !held.load(Ordering::Acquire);
        dry = stands.then(|| dry.unwrap_or_else(Instant::now));
        if dry.is_some_and(|since| since.elapsed() >= silent) {
            return Some(format!(
                "{SILENT_START} {} s: nobody seems to be sharing it now",
                silent.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    None
}

/// Whether the bytes start like the container the name promises.
pub fn container_ok(name: &str, head: &[u8]) -> Result<(), String> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".mkv") {
        if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
            return Ok(());
        }
        return Err("not a Matroska file".into());
    }
    if lower.ends_with(".mp4") {
        if head.len() >= 8 && matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide")
        {
            return Ok(());
        }
        return Err("not an MP4 file".into());
    }
    Err("not an .mkv or .mp4 file".into())
}

/// How long the wanted film or episode runs, to estimate the bitrate a
/// file needs: what a provider states, else the catalog, else a usual
/// length.
pub fn runtime_seconds(candidate: &Candidate, title: &CatalogTitle) -> u64 {
    candidate
        .seconds
        .map(u64::from)
        .or(title.runtime.map(|m| u64::from(m) * 60))
        .filter(|s| *s > 0)
        .unwrap_or(match title.kind {
            TitleKind::Series => EPISODE_SECONDS,
            TitleKind::Movie => FILM_SECONDS,
        })
}

/// What became of a release that was asked for its torrent.
enum Asked {
    Pending(Instant),
    /// Its metainfo and the video file in it, until taken.
    Answered(Box<Metainfo>, usize),
    /// Taken, or failed. Why it failed, until reported.
    Over(Option<String>),
}

/// What a [`Race`] has for its caller.
pub enum Next {
    /// The release to use next: its candidate index, metainfo and video
    /// file.
    Ready(usize, Box<Metainfo>, usize),
    Waiting,
    /// None of the releases can answer any more.
    Exhausted,
}

type Answer = (usize, Result<(Metainfo, usize), String>);

/// Releases being asked for their torrents at the same time, through one
/// engine: [`WIDTH`] at first, and the next ones beside them while the
/// caller has found nothing to play. They keep being asked while the
/// caller tries the ones that have answered, until this is dropped.
pub struct Race {
    engine: Weak<Engine>,
    http: Arc<Http>,
    config: Config,
    title: CatalogTitle,
    episode: Option<CatalogEpisode>,
    /// Candidates with their index and ranking score, best first.
    picks: Vec<(usize, i64, Candidate)>,
    /// The first of `picks`, which have been asked.
    asked: Vec<Asked>,
    answered: usize,
    /// Whether a start that was read has sent a byte. Whoever reads the
    /// starts says so.
    sending: bool,
    /// When the last ones were asked.
    wave: Instant,
    send: std::sync::mpsc::Sender<Answer>,
    receive: std::sync::mpsc::Receiver<Answer>,
    racers: Cancel,
}

impl Race {
    /// A race over `picks`, candidate indexes with their ranking scores,
    /// best first. The first are asked when it is first polled.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        engine: &Arc<Engine>,
        picks: &[(usize, i64)],
        candidates: &[Candidate],
        title: &CatalogTitle,
        episode: Option<&CatalogEpisode>,
        http: &Arc<Http>,
        config: &Config,
        cancel: &Cancel,
    ) -> Self {
        let (send, receive) = std::sync::mpsc::channel();
        Self {
            engine: Arc::downgrade(engine),
            http: http.clone(),
            config: config.clone(),
            title: title.clone(),
            episode: episode.cloned(),
            picks: picks
                .iter()
                .map(|(index, score)| (*index, *score, candidates[*index].clone()))
                .collect(),
            asked: Vec::new(),
            answered: 0,
            sending: false,
            wave: Instant::now(),
            send,
            receive,
            racers: cancel.child(),
        }
    }

    /// Ask the next [`WIDTH`] releases.
    fn ask_more(&mut self) {
        let from = self.asked.len();
        for place in from..(from + WIDTH).min(self.picks.len()) {
            let candidate = self.picks[place].2.clone();
            let (engine, http, config) =
                (self.engine.clone(), self.http.clone(), self.config.clone());
            let (title, episode) = (self.title.clone(), self.episode.clone());
            let (send, cancel) = (self.send.clone(), self.racers.clone());
            std::thread::spawn(move || {
                let engine = || engine.upgrade().ok_or_else(|| "Cancelled".to_owned());
                let answer =
                    resolve_on(&engine, &candidate, &http, &config, &cancel).and_then(|metainfo| {
                        match video_for(&candidate, &metainfo.files, &title, episode.as_ref()) {
                            Ok(Some(file)) => Ok((metainfo, file)),
                            // Never played on a guess.
                            Ok(None) => Err(
                                "Its torrent holds several videos and none is clearly this one"
                                    .into(),
                            ),
                            Err(why) => Err(why),
                        }
                    });
                let _ = send.send((place, answer));
            });
            self.asked.push(Asked::Pending(Instant::now()));
        }
        self.wave = Instant::now();
    }

    /// Take in what the releases answered, give up the ones silent for
    /// too long and ask the next ones when their time has come.
    pub fn advance(&mut self) {
        while let Ok((place, answer)) = self.receive.try_recv() {
            // A release given up as silent stays given up when its torrent
            // fails after all: it is said once. One that answers late is
            // still used.
            if answer.is_err() && matches!(self.asked[place], Asked::Over(_)) {
                continue;
            }
            self.asked[place] = match answer {
                Ok((metainfo, file)) => {
                    self.answered += 1;
                    Asked::Answered(Box::new(metainfo), file)
                }
                Err(why) => Asked::Over(Some(why)),
            };
        }
        for asked in &mut self.asked {
            if let Asked::Pending(since) = asked
                && since.elapsed().as_millis() as u64 >= DEADLINE_MS
            {
                *asked = Asked::Over(Some(format!(
                    "no answer in {} s: nobody seems to be sharing it now",
                    DEADLINE_MS / 1000
                )));
            }
        }
        let live = self.asked.iter().any(|a| !matches!(a, Asked::Over(_)));
        let waited = self.wave.elapsed().as_millis() as u64;
        // Nothing has sent a byte in the time a healthy torrent takes to
        // answer and start sending: the top of the list is dead, and the
        // next ones are asked at once.
        let silent = !self.sending && waited >= SETTLE_MS;
        if self.asked.len() < self.picks.len() && (!live || silent || waited >= WAVE_MS) {
            self.ask_more();
        }
    }

    /// What [`decide`] says of the releases asked so far.
    fn verdict(&self) -> Verdict {
        let scores: Vec<i64> = self.picks[..self.asked.len()]
            .iter()
            .map(|(_, score, _)| *score)
            .collect();
        let probes: Vec<Probe> = self
            .asked
            .iter()
            .map(|asked| match asked {
                Asked::Pending(since) => Probe::Pending(since.elapsed().as_millis() as u64),
                Asked::Answered(..) => Probe::Answered,
                Asked::Over(_) => Probe::Dead,
            })
            .collect();
        decide(&scores, &probes)
    }

    /// The best-ranked release that has answered and is not among `tried`,
    /// by candidate index, whether or not its turn has come: its start can
    /// be read while better-ranked ones are still given their time. `None`
    /// while a better one was asked less than [`EARLY_MS`] ago. The release
    /// stays in the race, and [`Race::poll`] hands it out when its turn
    /// comes.
    pub fn early(&self, tried: &[usize]) -> Option<(usize, Box<Metainfo>, usize)> {
        for (place, asked) in self.asked.iter().enumerate() {
            match asked {
                Asked::Pending(since) if (since.elapsed().as_millis() as u64) < EARLY_MS => {
                    return None;
                }
                Asked::Answered(metainfo, file) if !tried.contains(&self.picks[place].0) => {
                    return Some((self.picks[place].0, metainfo.clone(), *file));
                }
                _ => {}
            }
        }
        None
    }

    /// Whether the release at candidate `index` is the one [`Race::poll`]
    /// would hand out now.
    pub fn turn(&mut self, index: usize) -> bool {
        self.advance();
        matches!(self.verdict(), Verdict::Use(place) if self.picks[place].0 == index)
    }

    /// The release at candidate `index` was used when its turn came.
    pub fn take(&mut self, index: usize) {
        let asked = self.asked.len();
        if let Some(place) = self.picks[..asked].iter().position(|(i, ..)| *i == index) {
            self.asked[place] = Asked::Over(None);
        }
    }

    /// The release to use next, if [`decide`] has settled on one: the
    /// best-ranked that has answered and was not taken before.
    pub fn poll(&mut self) -> Next {
        self.advance();
        match self.verdict() {
            Verdict::Wait => Next::Waiting,
            // `advance` asked more when none was left alive.
            Verdict::Nothing => Next::Exhausted,
            Verdict::Use(place) => {
                match std::mem::replace(&mut self.asked[place], Asked::Over(None)) {
                    Asked::Answered(metainfo, file) => {
                        Next::Ready(self.picks[place].0, metainfo, file)
                    }
                    _ => unreachable!("decide uses a release that answered"),
                }
            }
        }
    }

    /// Wait for the release to use next: its candidate index, metainfo and
    /// video file. `Ok(None)` once none of the releases can answer any
    /// more. `Err` when cancelled.
    #[allow(clippy::result_unit_err)]
    pub fn next(&mut self, cancel: &Cancel) -> Result<Option<(usize, Metainfo, usize)>, ()> {
        loop {
            if cancel.is_cancelled() {
                return Err(());
            }
            match self.poll() {
                Next::Ready(index, metainfo, file) => return Ok(Some((index, *metainfo, file))),
                Next::Exhausted => return Ok(None),
                Next::Waiting => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// The releases found to have failed since this was last asked, by
    /// candidate index, with why.
    pub fn failures(&mut self) -> Vec<(usize, String)> {
        let mut failures = Vec::new();
        for (place, asked) in self.asked.iter_mut().enumerate() {
            if let Asked::Over(why) = asked
                && let Some(why) = why.take()
            {
                failures.push((self.picks[place].0, why));
            }
        }
        failures
    }

    /// The releases still silent after the time a healthy torrent needs.
    pub fn silent(&self) -> Vec<usize> {
        self.asked
            .iter()
            .enumerate()
            .filter(|(_, asked)| {
                matches!(asked, Asked::Pending(since)
                    if since.elapsed().as_millis() as u64 >= GRACE_MS)
            })
            .map(|(place, _)| self.picks[place].0)
            .collect()
    }

    /// How many releases have been asked, and how many of them answered.
    pub fn counts(&self) -> (usize, usize) {
        (self.asked.len(), self.answered)
    }
}

impl Drop for Race {
    fn drop(&mut self) {
        self.racers.cancel();
    }
}

/// Stop an engine that others were using. They let go of it within a
/// moment of being cancelled, and it must have stopped before another
/// engine opens the same cache entries.
pub fn stop(engine: Arc<Engine>) {
    drop(unshared(engine));
}

/// An engine that others were using, once they have let go of it. One still
/// in use after five seconds stops when its last user does.
fn unshared(mut engine: Arc<Engine>) -> Option<Engine> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match Arc::try_unwrap(engine) {
            Ok(engine) => return Some(engine),
            Err(shared) if Instant::now() < until => {
                engine = shared;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                log::warn!("A torrent engine is stopping late");
                return None;
            }
        }
    }
}

/// How long the engine that chose a source stays running for the player to
/// take over. Saving the source and starting the player takes well under a
/// second.
const HANDOVER_FOR: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });

/// The engine that just chose a source for a waiting viewer, kept running
/// for the player that opens the same torrent next. Its peers are connected
/// and the start it read is checked. A new engine would look for the peers
/// again first, which takes ten seconds and more in some swarms.
struct Handover {
    /// Which one this is, of all that were left.
    turn: u64,
    /// The cache it writes to.
    folder: PathBuf,
    info_hash: String,
    /// Keeps the torrent's peers sending until the player's stream exists.
    /// It stops before the engine does.
    keep: Option<Ahead>,
    engine: Engine,
    cache: Cache,
    /// Held as long as the engine runs, and released after it has stopped:
    /// a preparation giving way.
    hold: Option<Box<dyn std::any::Any + Send>>,
}

/// The engines left running, one for a cache folder at most.
static HANDOVER: Mutex<Vec<Handover>> = Mutex::new(Vec::new());
static HANDOVERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The engine left running on `folder`, if `wanted` says it is the one.
fn handed_over(folder: &std::path::Path, wanted: impl Fn(&Handover) -> bool) -> Option<Handover> {
    let mut left = HANDOVER.lock().unwrap();
    let place = left.iter().position(|h| h.folder == folder && wanted(h))?;
    Some(left.swap_remove(place))
}

/// Stop the engine left for a player on this cache, if nobody has taken
/// it. Whoever opens an engine of their own on a cache calls this first, so
/// two engines never write the same entry: a source chosen a moment ago
/// may be the very one that is opened again.
fn stop_left(folder: &std::path::Path) {
    drop(handed_over(folder, |_| true));
}

/// Leave a running engine for the player. One left earlier on the same
/// cache that nobody took stops first, and this one stops after
/// [`HANDOVER_FOR`] when nobody takes it: the viewer stopped, or the source
/// could not be saved.
fn leave(running: Handover) {
    drop(handed_over(&running.folder, |_| true));
    let (turn, folder) = (running.turn, running.folder.clone());
    HANDOVER.lock().unwrap().push(running);
    std::thread::spawn(move || {
        std::thread::sleep(HANDOVER_FOR);
        if let Some(unclaimed) = handed_over(&folder, |h| h.turn == turn) {
            log::info!("Nobody played the source that was chosen: its engine stops");
            drop(unclaimed);
        }
    });
}

/// The engine [`choose_to_play`] left running on the cache `folder`, for
/// the player that opens the torrent `info_hash` next. One left for another
/// torrent stops here, before the player opens an engine of its own. Call
/// it with the preparations already giving way: what held them back for
/// the engine is released.
pub fn take_over(folder: &std::path::Path, info_hash: &str) -> Option<torrents::Running> {
    let Handover {
        info_hash: left,
        keep,
        engine,
        cache,
        hold,
        ..
    } = handed_over(folder, |_| true)?;
    if left != info_hash {
        return None;
    }
    drop(hold);
    Some(torrents::Running {
        engine,
        cache,
        keep: keep.map(|keep| Box::new(keep) as Box<dyn std::any::Any + Send>),
    })
}

/// Stop every engine left running for a player. For quitting.
pub fn stop_handover() {
    let left = std::mem::take(&mut *HANDOVER.lock().unwrap());
    drop(left);
}

/// How much of the end of a Matroska file is read beside its start: its
/// cues and tags are there, and a player reads them before it shows
/// anything.
const MKV_TAIL_BYTES: u64 = 1 << 20;
/// How much of an MP4's index at the end of the file is read, at most.
const MP4_TAIL_BYTES: u64 = 32 << 20;

/// Where the part at the end of a file begins that a player reads before it
/// shows anything, if it reads one. A Matroska file has its cues and tags
/// there. An MP4 has its index there, after the video, unless it was
/// written for streaming with the index first. `header` reads the 16 bytes
/// at an offset.
fn tail_start(
    name: &str,
    size: u64,
    header: &mut dyn FnMut(u64) -> Option<[u8; 16]>,
) -> Option<u64> {
    if !name.to_ascii_lowercase().ends_with(".mp4") {
        return Some(size.saturating_sub(MKV_TAIL_BYTES));
    }
    let mut at = 0u64;
    // A few boxes come before the video: the file's type, free space.
    for _ in 0..16 {
        if at.checked_add(16)? > size {
            return None;
        }
        let head = header(at)?;
        let len = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // It runs to the end of the file: nothing comes after it.
            0 => return None,
            1 => u64::from_be_bytes([
                head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
            ]),
            len => u64::from(len),
        };
        let next = at.checked_add(len).filter(|_| len >= 8)?;
        match &head[4..8] {
            b"moov" => return None,
            b"mdat" => return (next < size).then_some(next),
            _ => at = next,
        }
    }
    None
}

/// How much of the file a chosen source is read on from its start, at
/// most, until the player's stream exists.
const AHEAD_BYTES: u64 = 64 << 20;
/// How long a subtitle file beside the video is waited for.
const SUBTITLE_WAIT: Duration = Duration::from_secs(8);

/// A subtitle file beside a video: its index in the torrent, its path and
/// its language.
type Beside = (usize, String, Option<String>);

/// What a player reads before it shows anything, read into the cache on
/// streams of its own while the start of the file is measured: the end of
/// the file, the subtitle files beside it, then on from the start. It holds
/// its streams until it is dropped, which keeps the torrent's peers at work
/// between the measurement and the player. With no stream on a torrent,
/// librqbit tells every peer that it wants nothing and leaves them alone
/// for five seconds, and peers that were sending take their time before
/// they send again.
struct Ahead {
    stopped: Arc<AtomicBool>,
    cancel: Cancel,
    interrupt: Box<dyn Fn() + Send + Sync>,
    reading: Vec<std::thread::JoinHandle<()>>,
}

impl Ahead {
    /// `stream` is the video, of `size` bytes. `subtitles` is another
    /// stream of the torrent and the subtitle files to read through it.
    fn read(
        stream: torflix_torrent::Stream,
        size: u64,
        signs: Arc<Signs>,
        subtitles: Option<(torflix_torrent::Stream, Vec<Beside>)>,
    ) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = Cancel::new();
        let interrupt = Box::new(stream.interrupt());
        let transfer = Arc::new(Mutex::new(stream.transfer()));
        // It begins once the start is known to be a video. With several
        // peers it begins at the first byte: the end comes from another
        // peer than the start. A single peer sends the start first, which
        // is what the source is judged by.
        let begun = {
            let (signs, over) = (signs, stopped.clone());
            move || loop {
                if over.load(Ordering::Acquire) {
                    return false;
                }
                let several = || {
                    let sample = transfer.lock().unwrap()(false);
                    sample.peers.is_some_and(|peers| peers > 1)
                };
                if signs.head.load(Ordering::Acquire)
                    || (signs.first.load(Ordering::Acquire) && several())
                {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let held = |over: &AtomicBool| {
            while !over.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut reading = Vec::new();
        if let Some((beside, files)) = subtitles {
            let (begun, over, cancel) = (begun.clone(), stopped.clone(), cancel.clone());
            reading.push(std::thread::spawn(move || {
                if !begun() {
                    return;
                }
                for (index, path, language) in &files {
                    let read =
                        beside.sidecar(*index, path, language.as_deref(), SUBTITLE_WAIT, &cancel);
                    if read.is_err() {
                        break;
                    }
                }
                held(&over);
            }));
        }
        let over = stopped.clone();
        reading.push(std::thread::spawn(move || {
            if !begun() {
                return;
            }
            let name = stream.name.clone();
            let mut reader = stream.into_reader();
            let tail = tail_start(&name, size, &mut |at| {
                let mut header = [0; 16];
                reader.seek(SeekFrom::Start(at)).ok()?;
                reader.read_exact(&mut header).ok()?;
                Some(header)
            });
            let mut scratch = vec![0; 256 << 10];
            // Whether it was read to the end of the part, or of the file.
            let mut read = |from: u64, most: u64| {
                if reader.seek(SeekFrom::Start(from)).is_err() {
                    return false;
                }
                let mut left = most;
                while left > 0 {
                    let want = scratch.len().min(left as usize);
                    match reader.read(&mut scratch[..want]) {
                        Ok(0) => break,
                        Ok(n) => left -= n as u64,
                        Err(_) => return false,
                    }
                }
                true
            };
            if tail.is_none_or(|from| read(from, MP4_TAIL_BYTES)) && read(0, AHEAD_BYTES) {
                held(&over);
            }
        }));
        Self {
            stopped,
            cancel,
            interrupt,
            reading,
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.cancel.cancel();
        (self.interrupt)();
        // Its reads end at once, and its streams with them: nothing of it
        // is left when its engine stops.
        for reading in self.reading.drain(..) {
            let _ = reading.join();
        }
    }
}

/// What [`choose`] reports while it works, for the viewer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Step {
    /// This many releases have been asked for their torrents so far.
    Asking(usize),
    /// Reading the start of this candidate.
    Measuring(usize),
    /// What reading a candidate's start showed.
    Measured(usize, Verified),
    /// A candidate's torrent failed or stayed silent when it was asked.
    Marked(usize, Verified),
    /// A candidate's start was still being read when another one played.
    /// Nothing was found wrong with it.
    Passed(usize),
}

/// The release [`choose`] settled on, read and measured.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Picked {
    /// Index into the candidates.
    pub index: usize,
    pub metainfo: Metainfo,
    pub file: usize,
    /// `Readable`, or `Slow` when nothing kept up and this came closest.
    pub verified: Verified,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Chosen {
    Play(Picked),
    /// Nothing can play now: why, in the viewer's words.
    Nothing(String),
    /// Starts arrived, and none anywhere near the rate its file plays at.
    /// The viewer reads the sentence like any other; whoever decides what
    /// to try next goes by the outcome, not by its wording.
    TooSlow(String),
    Cancelled,
}

/// What [`choose`] works with.
pub struct Fetch<'a> {
    pub http: &'a Arc<Http>,
    pub config: &'a Config,
    pub device: &'a DeviceSettings,
    /// The cache target in MiB.
    pub limit: u64,
    /// Nobody is waiting: a silent start gets longer before another is
    /// read instead.
    pub patient: bool,
}

/// What a start being read has shown so far, for whoever decides to read
/// another beside it.
#[derive(Default)]
struct Signs {
    /// Its first byte arrived.
    first: AtomicBool,
    /// The beginning of the file is read, and is a video.
    head: AtomicBool,
    /// It has been arriving for [`LAG`], slower than its file plays, or
    /// its container is later than [`head_due`].
    lagging: AtomicBool,
}

/// A start being read to see whether it plays.
struct Trial {
    /// Which read this is: a release may be read a second time.
    serial: usize,
    index: usize,
    metainfo: Box<Metainfo>,
    file: usize,
    needed: Option<u64>,
    started: Instant,
    signs: Arc<Signs>,
    cancel: Cancel,
    /// Its start was far too slow, and this reads it once more.
    again: bool,
}

/// Find the release to play without asking: the best-ranked confident one
/// whose torrent answers and whose start arrives fast enough to play.
/// Releases are asked [`WIDTH`] at a time and keep being asked while the
/// start of the best that answered is read through the same engine. A dead
/// one is passed over in seconds, and one too slow for its bitrate gives
/// way to a healthier or lighter one. When nothing keeps up, the least slow
/// plays, marked as slow, unless it is nowhere near its bitrate: then the
/// closest ones are read once more, and when they are no faster nothing
/// plays, and the page says so.
pub fn choose(
    candidates: &[Candidate],
    ranked: &[Ranked],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
    fetch: &Fetch,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Step),
) -> Chosen {
    let (chosen, session, _) = choose_running(
        candidates, ranked, title, episode, fetch, cancel, false, progress,
    );
    // Whoever plays it opens an engine of its own on the same cache.
    if let Some((engine, _)) = session {
        stop(engine);
    }
    chosen
}

/// As [`choose`], for a viewer who is waiting to watch. The engine that
/// read the chosen start stays running for the player, which takes it with
/// [`take_over`] and so begins with peers that are connected and sending.
/// `hold` is kept for as long as that engine runs.
#[allow(clippy::too_many_arguments)]
pub fn choose_to_play(
    candidates: &[Candidate],
    ranked: &[Ranked],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
    fetch: &Fetch,
    cancel: &Cancel,
    hold: Option<Box<dyn std::any::Any + Send>>,
    progress: &mut dyn FnMut(Step),
) -> Chosen {
    stop_left(&fetch.config.folder());
    let (chosen, session, keep) = choose_running(
        candidates, ranked, title, episode, fetch, cancel, true, progress,
    );
    let Some((engine, cache)) = session else {
        return chosen;
    };
    let engine = unshared(engine);
    if let (Chosen::Play(picked), Some(engine)) = (&chosen, engine) {
        let info_hash = picked.metainfo.info_hash.clone();
        // The others whose starts were read are not fetched any more.
        engine.keep_only(&info_hash);
        leave(Handover {
            turn: HANDOVERS.fetch_add(1, Ordering::Relaxed),
            folder: fetch.config.folder(),
            info_hash,
            keep,
            engine,
            cache,
            hold,
        });
    }
    chosen
}

/// The engine a choice was made with, and its cache.
type Session = (Arc<Engine>, Cache);

/// [`choose`], and the engine it used, still running. With `ahead`, what a
/// player reads first of each start that is measured is read beside it,
/// and the one of the release chosen comes back still reading.
#[allow(clippy::too_many_arguments)]
fn choose_running(
    candidates: &[Candidate],
    ranked: &[Ranked],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
    fetch: &Fetch,
    cancel: &Cancel,
    ahead: bool,
    progress: &mut dyn FnMut(Step),
) -> (Chosen, Option<Session>, Option<Ahead>) {
    let picks = picks(candidates, ranked);
    if picks.is_empty() {
        let none = "No source is left to try. Search again later.";
        return (Chosen::Nothing(none.into()), None, None);
    }
    // One engine asks them all and reads the starts, so it looks for peers
    // once.
    let (engine, cache) = match torrents::session(fetch.config, fetch.device, fetch.limit) {
        Ok((engine, cache)) => (Arc::new(engine), cache),
        Err(e) => return (Chosen::Nothing(e), None, None),
    };
    // Cancels what is still being read when a choice is made.
    let reads = cancel.child();
    let mut keep = None;
    let chosen = choose_on(
        &engine,
        &cache,
        &picks,
        candidates,
        title,
        episode,
        fetch,
        &reads,
        ahead.then_some(&mut keep),
        progress,
    );
    reads.cancel();
    let chosen = match chosen {
        _ if cancel.is_cancelled() => Chosen::Cancelled,
        chosen => chosen,
    };
    (chosen, Some((engine, cache)), keep)
}

/// How long Play waits for slow indexers once a confident source is known,
/// before it plays the best so far. Most indexers answer within a second or
/// two; one that takes ten should not hold Play.
pub const PLAY_WAIT: Duration = Duration::from_secs(4);

/// How long Play waits for an indexer nothing is known of yet. Most answer
/// well within it, and one that does not is as likely slow as quick: the
/// first Play after an indexer is added does not spend the whole of Play's
/// wait finding that out.
pub const FRESH_WAIT: Duration = Duration::from_secs(2);

/// How long Play waits for every indexer still searching while no source
/// known so far is well shared. Choosing among releases hardly anybody
/// shares takes far longer than a slow indexer's answer, and can end on one
/// too slow to play while the indexer that lists the good ones is seconds
/// away.
pub const WEAK_WAIT: Duration = Duration::from_secs(10);
/// The seeders a release is listed with from which it counts as well shared.
const WELL_SHARED: u32 = 5;

/// Whether a confident source that is well shared is known: one a site
/// serves itself, or one listed with enough seeders. Only a claim, and
/// enough to tell a list worth choosing from at once from one that is not.
pub fn well_shared(ranked: &[Ranked], candidates: &[Candidate]) -> bool {
    torflix_core::policy::release::confident(ranked).any(|r| {
        candidates.get(r.index).is_some_and(|c| {
            c.web_seeded || c.seeders().is_some_and(|seeders| seeders >= WELL_SHARED)
        })
    })
}

/// Whether Play, `waited` after the click, waits for an indexer that has
/// not answered yet. One whose answers lately took longer than Play waits
/// would not make it anyway, so Play does not spend its wait on it: every
/// start would be seconds later for nothing. One never timed is waited for
/// [`FRESH_WAIT`]. While nothing known is well shared (`shared`, see
/// [`well_shared`]) every indexer is waited for, the slow ones too, for
/// [`WEAK_WAIT`]. Its answer still joins the list when it comes.
pub fn awaited(health: Option<&Health>, waited: Duration, shared: bool) -> bool {
    let patience = match health.and_then(|health| health.answer_ms) {
        _ if !shared => WEAK_WAIT,
        Some(usual) if usual > PLAY_WAIT.as_millis() as i64 => Duration::ZERO,
        Some(_) => PLAY_WAIT,
        None => FRESH_WAIT,
    };
    waited < patience
}

/// Whether Play starts choosing now: a confident source is known, and no
/// indexer Play still waits for (see [`awaited`]) is searching. `awaiting`
/// says that one is. The choice is made on the list as it is at that
/// moment.
pub fn play_starts(ranked: &[Ranked], awaiting: bool) -> bool {
    torflix_core::policy::release::automatic(ranked).is_some() && !awaiting
}

/// The releases [`choose`] asks, in the order it asks them: candidate
/// indexes with their ranking scores, best first.
pub fn picks(candidates: &[Candidate], ranked: &[Ranked]) -> Vec<(usize, i64)> {
    confident(ranked)
        // Failed, silent or slow before: not asked again on its own.
        .filter(|r| {
            matches!(
                candidates[r.index].verified,
                None | Some(Verified::Readable { .. })
            )
        })
        .map(|r| (r.index, r.score))
        .take(ASK_MAX)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn choose_on(
    engine: &Arc<Engine>,
    cache: &Cache,
    picks: &[(usize, i64)],
    candidates: &[Candidate],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
    fetch: &Fetch,
    cancel: &Cancel,
    mut keep: Option<&mut Option<Ahead>>,
    progress: &mut dyn FnMut(Step),
) -> Chosen {
    let mut race = Race::start(
        engine,
        picks,
        candidates,
        title,
        episode,
        fetch.http,
        fetch.config,
        cancel,
    );
    let (send, receive) = std::sync::mpsc::channel::<(usize, Result<u64, String>, Option<Ahead>)>();
    let mut trials: Vec<Trial> = Vec::new();
    let mut slow: Vec<(Slow, Picked)> = Vec::new();
    let (mut announced, mut measured, mut exhausted) = (0, 0, false);
    // Starts read ahead of their turn, while better-ranked releases are
    // still given their time to answer: the releases, by candidate index,
    // the ones that arrived and wait for their turn, and the ones that did
    // not. The viewer is told of such a read when its turn comes.
    let mut early: Vec<usize> = Vec::new();
    let mut held: Vec<(usize, Picked, Option<Ahead>)> = Vec::new();
    let mut judged: Vec<(usize, Verified)> = Vec::new();
    // Every release whose start has been read, or is being read.
    let mut started: Vec<usize> = Vec::new();
    // The releases whose slow start has been read once more, or is being.
    let mut looked: Vec<usize> = Vec::new();
    let mut serials = 0;
    loop {
        if cancel.is_cancelled() {
            return Chosen::Cancelled;
        }
        let sent = |verified: &Verified| {
            matches!(verified, Verified::Readable { .. } | Verified::Slow { .. })
        };
        race.sending = !held.is_empty()
            || !slow.is_empty()
            || judged.iter().any(|(_, verified)| sent(verified))
            || trials.iter().any(|t| t.signs.first.load(Ordering::Acquire));
        race.advance();
        for (index, why) in race.failures() {
            progress(Step::Marked(index, Verified::Failed(why)));
        }
        let (asked, _) = race.counts();
        // Not over the news that a start is being read.
        if asked > announced && trials.iter().all(|t| early.contains(&t.index)) {
            announced = asked;
            progress(Step::Asking(asked));
        }
        // Another start is read when none is, or when the ones being read
        // have sent nothing for a while or arrive too slowly: a torrent
        // that answers may still have nobody who sends it fast enough.
        let silent = |t: &Trial| {
            let hedge = match early.contains(&t.index) {
                true => EARLY_HEDGE,
                false => HEDGE,
            };
            t.signs.lagging.load(Ordering::Acquire)
                || (!t.signs.first.load(Ordering::Acquire) && t.started.elapsed() >= hedge)
        };
        // A start read ahead of its turn does not hold back a release whose
        // turn has come, and neither does one being read a second time.
        let quiet = trials
            .iter()
            .filter(|t| !t.again && !early.contains(&t.index))
            .all(silent);
        let idle = trials.iter().filter(|t| !t.again).all(silent);
        // A read that has had nothing for a while gives its place to the
        // next one.
        let reading = trials
            .iter()
            .filter(|t| !t.again)
            .filter(|t| t.signs.first.load(Ordering::Acquire) || t.started.elapsed() < STALE)
            .count();
        // A start that was read ahead of its turn and arrived plays the
        // moment its turn comes.
        // So is one still being read, or one that did not arrive: its turn
        // starts nothing new, so it does not wait for a read to end.
        if quiet && let Some(index) = early.iter().copied().find(|index| race.turn(*index)) {
            race.take(index);
            early.retain(|i| *i != index);
            progress(Step::Measuring(index));
            if let Some(place) = held.iter().position(|(i, ..)| *i == index) {
                let (_, picked, reading) = held.swap_remove(place);
                progress(Step::Measured(index, picked.verified.clone()));
                return play(
                    &race,
                    &trials,
                    keep.as_deref_mut(),
                    picked,
                    reading,
                    progress,
                );
            }
            if let Some(place) = judged.iter().position(|(i, _)| *i == index) {
                progress(Step::Measured(index, judged.swap_remove(place).1));
            }
            continue;
        }
        let mut next = None;
        if quiet && !exhausted && measured < MEASURE_TRIES && reading < READS {
            next = match race.poll() {
                Next::Exhausted => {
                    exhausted = true;
                    None
                }
                // Its turn has come, and its start is being read already or
                // has been.
                Next::Ready(index, ..) if early.contains(&index) => {
                    early.retain(|i| *i != index);
                    progress(Step::Measuring(index));
                    if let Some(place) = held.iter().position(|(i, ..)| *i == index) {
                        let (_, picked, reading) = held.swap_remove(place);
                        progress(Step::Measured(index, picked.verified.clone()));
                        return play(
                            &race,
                            &trials,
                            keep.as_deref_mut(),
                            picked,
                            reading,
                            progress,
                        );
                    }
                    if let Some(place) = judged.iter().position(|(i, _)| *i == index) {
                        progress(Step::Measured(index, judged.swap_remove(place).1));
                    }
                    None
                }
                Next::Ready(index, metainfo, file) => Some((index, metainfo, file, false, false)),
                // Nobody's turn yet: better-ranked releases are given their
                // time to answer. The best one that has answered is read
                // meanwhile, so that it can play the moment they are given
                // up, instead of being read only then.
                Next::Waiting if idle => race
                    .early(&started)
                    .map(|(index, metainfo, file)| (index, metainfo, file, true, false)),
                Next::Waiting => None,
            };
        }
        // Nothing else is left to read for now, and every start that arrived
        // came nowhere near its bitrate: the closest is read once more, by
        // itself. Its seeder may only have been slow to get going, and the
        // viewer would otherwise be told there is nothing while a source
        // that plays sits in the list.
        if next.is_none()
            && quiet
            && held.is_empty()
            && looked.len() < SECOND_LOOKS
            && !trials.iter().any(|t| t.again)
        {
            let known: Vec<Slow> = slow.iter().map(|(s, _)| *s).collect();
            let closest = slow
                .iter()
                .filter(|(_, picked)| !looked.contains(&picked.index))
                .max_by_key(|(s, picked)| {
                    (
                        s.rate_bps.saturating_mul(1000) / s.needed_bps.max(1),
                        std::cmp::Reverse(picked.index),
                    )
                });
            if least_slow(&known).is_none()
                && let Some((_, picked)) = closest
            {
                looked.push(picked.index);
                next = Some((
                    picked.index,
                    Box::new(picked.metainfo.clone()),
                    picked.file,
                    false,
                    true,
                ));
            }
        }
        if let Some((index, metainfo, file, ahead_of_turn, again)) = next {
            let candidate = &candidates[index];
            let needed = bitrate(metainfo.files[file].size, runtime_seconds(candidate, title));
            if !again {
                started.push(index);
                let known: Vec<Slow> = slow.iter().map(|(s, _)| *s).collect();
                if !worth_measuring(candidate.seeders(), candidate.web_seeded, needed, &known) {
                    continue;
                }
                measured += 1;
            }
            if ahead_of_turn {
                early.push(index);
            } else {
                progress(Step::Measuring(index));
            }
            serials += 1;
            let serial = serials;
            let trial = Trial {
                serial,
                index,
                metainfo,
                file,
                needed,
                started: Instant::now(),
                signs: Arc::default(),
                cancel: cancel.child(),
                again,
            };
            let (engine, cache) = (engine.clone(), cache.clone());
            let peers = fetch.config.peers.clone();
            let bytes = trial.metainfo.bytes.clone();
            let size = trial.metainfo.files[file].size;
            let (signs, cancel) = (trial.signs.clone(), trial.cancel.clone());
            let send = send.clone();
            let patience = match (fetch.patient, again) {
                (true, _) => Patience::BACKGROUND,
                (false, true) => Patience::AGAIN,
                (false, false) => Patience::PLAY,
            };
            // Web seeds have no peers to keep at work.
            let ahead = keep.is_some() && !candidate.web_seeded;
            let beside: Vec<Beside> = if ahead {
                let files = &trial.metainfo.files;
                sidecars(files, file)
                    .into_iter()
                    .map(|s| (s.index, files[s.index].path.clone(), s.language))
                    .collect()
            } else {
                Vec::new()
            };
            std::thread::spawn(move || {
                let mut reading = None;
                let measured = engine
                    .open_file(&bytes, file, peers.clone(), &cache, &cancel)
                    .map_err(torrents::describe)
                    .and_then(|stream| {
                        if ahead {
                            let open = || {
                                engine
                                    .open_file(&bytes, file, peers.clone(), &cache, &cancel)
                                    .ok()
                            };
                            let subtitles = (!beside.is_empty())
                                .then(open)
                                .flatten()
                                .map(|stream| (stream, beside));
                            reading = open()
                                .map(|stream| Ahead::read(stream, size, signs.clone(), subtitles));
                        }
                        measure(stream, size, needed, patience, &signs, &cancel)
                    });
                // Only a start that arrived goes on being read.
                let reading = reading.filter(|_| measured.is_ok());
                // What nobody receives stops here, before this
                // thread lets go of the engine.
                drop(send.send((serial, measured, reading)));
                drop(engine);
            });
            trials.push(trial);
            continue;
        }
        if trials.is_empty() && (exhausted || measured == MEASURE_TRIES) {
            break;
        }
        let Ok((serial, measured, reading)) = receive.recv_timeout(Duration::from_millis(50))
        else {
            continue;
        };
        let Some(place) = trials.iter().position(|t| t.serial == serial) else {
            continue;
        };
        let trial = trials.swap_remove(place);
        let index = trial.index;
        if cancel.is_cancelled() {
            return Chosen::Cancelled;
        }
        let verified = judge(measured, trial.needed, fetch.device);
        if trial.again {
            progress(Step::Measured(index, verified.clone()));
            match verified {
                Verified::Readable { .. } => {
                    let picked = Picked {
                        index,
                        metainfo: *trial.metainfo,
                        file: trial.file,
                        verified,
                    };
                    return play(
                        &race,
                        &trials,
                        keep.as_deref_mut(),
                        picked,
                        reading,
                        progress,
                    );
                }
                // The better of its two readings stands.
                Verified::Slow { rate_bps, .. } => {
                    if let Some((known, picked)) =
                        slow.iter_mut().find(|(_, picked)| picked.index == index)
                        && rate_bps > known.rate_bps
                    {
                        known.rate_bps = rate_bps;
                        picked.verified = verified;
                    }
                }
                Verified::Failed(_) | Verified::Unanswered => {}
            }
            continue;
        }
        let ahead_of_turn = early.contains(&index);
        if !ahead_of_turn {
            progress(Step::Measured(index, verified.clone()));
        } else if !matches!(verified, Verified::Readable { .. }) {
            judged.push((index, verified.clone()));
        }
        let picked = Picked {
            index,
            metainfo: *trial.metainfo,
            file: trial.file,
            verified: verified.clone(),
        };
        match verified {
            // Read ahead of its turn: it plays when its turn comes, unless
            // a better-ranked release answers and plays first.
            Verified::Readable { .. } if ahead_of_turn => held.push((index, picked, reading)),
            Verified::Readable { .. } => {
                return play(
                    &race,
                    &trials,
                    keep.as_deref_mut(),
                    picked,
                    reading,
                    progress,
                );
            }
            Verified::Slow {
                rate_bps,
                needed_bps,
            } => slow.push((
                Slow {
                    seeders: candidates[index].seeders(),
                    rate_bps,
                    needed_bps,
                },
                picked,
            )),
            Verified::Failed(_) | Verified::Unanswered => {}
        }
    }
    // Whatever was read ahead of a turn that never came is told now, and a
    // start that arrived plays before one known to be slow.
    for (index, verified) in judged {
        progress(Step::Measuring(index));
        progress(Step::Measured(index, verified));
    }
    if !held.is_empty() {
        let (index, picked, reading) = held.swap_remove(0);
        progress(Step::Measuring(index));
        progress(Step::Measured(index, picked.verified.clone()));
        return play(&race, &trials, keep, picked, reading, progress);
    }
    let known: Vec<Slow> = slow.iter().map(|(s, _)| *s).collect();
    if let Some(best) = least_slow(&known) {
        return Chosen::Play(slow.swap_remove(best).1);
    }
    let (asked, answered) = race.counts();
    let what = match episode {
        Some(_) => "this episode",
        None => "this film",
    };
    // Starts that all came nowhere near their bitrate: the closest is said,
    // and none is played.
    let closest = known
        .iter()
        .max_by_key(|s| s.rate_bps.saturating_mul(1000) / s.needed_bps.max(1));
    if let Some(closest) = closest {
        return Chosen::TooSlow(format!(
            "{answered} of the {asked} best sources of {what} answered, but none sends fast \
             enough to play: the best sends {:.1} of the {:.1} Mbit/s it needs. Try again \
             later, or choose another source below.",
            closest.rate_bps as f64 / 1e6,
            closest.needed_bps as f64 / 1e6
        ));
    }
    Chosen::Nothing(if answered == 0 {
        format!(
            "Nobody is sharing {what} right now: none of the {asked} best sources answered. \
             Try again later, or choose another source below."
        )
    } else {
        format!(
            "{answered} of the {asked} best sources of {what} answered, but none sent any \
             video. Try again later, or choose another source below."
        )
    })
}

/// A choice that plays: the releases still silent and the starts still
/// being read are told, and what reads on for the player is kept.
fn play(
    race: &Race,
    trials: &[Trial],
    keep: Option<&mut Option<Ahead>>,
    picked: Picked,
    reading: Option<Ahead>,
    progress: &mut dyn FnMut(Step),
) -> Chosen {
    for index in race.silent() {
        progress(Step::Marked(index, Verified::Unanswered));
    }
    // The others being read end here too, and say so.
    for trial in trials {
        progress(Step::Passed(trial.index));
    }
    if let Some(keep) = keep {
        *keep = reading;
    }
    Chosen::Play(picked)
}

/// A measured rate against the bitrate the file plays at, when known. The
/// viewer's own download limit must not make a healthy swarm look slow.
fn judge(
    measured: Result<u64, String>,
    needed_bps: Option<u64>,
    device: &DeviceSettings,
) -> Verified {
    // What the file needs is said either way. It is judged by it unless
    // the viewer's own download limit is below it.
    let judged = needed_bps.filter(|needed| {
        device
            .download_bps()
            .is_none_or(|limit| u64::from(limit) * 8 > *needed)
    });
    match (measured, judged) {
        (Ok(rate_bps), Some(needed_bps)) if !keeps_up(rate_bps, needed_bps) => Verified::Slow {
            rate_bps,
            needed_bps,
        },
        (Ok(rate_bps), _) => Verified::Readable {
            rate_bps,
            needed_bps,
        },
        (Err(why), _) => Verified::Failed(why),
    }
}

/// Read the start of file `file` through an engine of its own, check it is
/// the container its name says, and measure how fast its swarm or web seed
/// sends it. `needed_bps` is the bitrate the file plays at, when known: a
/// start that arrives slower is `Slow`.
pub fn verify(
    metainfo: &Metainfo,
    file: usize,
    needed_bps: Option<u64>,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Verified {
    stop_left(&config.folder());
    let measured = torrents::open_stream(&metainfo.bytes, file, config, device, limit, cancel)
        .and_then(|streaming| {
            let torrents::Streaming {
                stream,
                engine: _engine,
                cache: _cache,
                ..
            } = streaming;
            measure(
                stream,
                metainfo.files[file].size,
                needed_bps,
                Patience::PLAY,
                &Arc::default(),
                cancel,
            )
        });
    judge(measured, needed_bps, device)
}

/// As [`verify`], for a release the viewer chose to play: the engine that
/// read its start stays running for the player, as after
/// [`choose_to_play`], still reading what a player reads first. A release
/// that did not answer leaves nothing. `hold` is kept while that engine
/// runs.
#[allow(clippy::too_many_arguments)]
pub fn verify_to_play(
    metainfo: &Metainfo,
    file: usize,
    needed_bps: Option<u64>,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
    hold: Option<Box<dyn std::any::Any + Send>>,
) -> Verified {
    stop_left(&config.folder());
    let torrents::Streaming {
        stream,
        engine,
        cache,
        ..
    } = match torrents::open_stream(&metainfo.bytes, file, config, device, limit, cancel) {
        Ok(streaming) => streaming,
        Err(e) => return judge(Err(e), needed_bps, device),
    };
    let size = metainfo.files[file].size;
    let signs: Arc<Signs> = Arc::default();
    let ahead = engine
        .open_file(&metainfo.bytes, file, config.peers.clone(), &cache, cancel)
        .ok()
        .map(|beside| Ahead::read(beside, size, signs.clone(), None));
    let measured = measure(stream, size, needed_bps, Patience::PLAY, &signs, cancel);
    let verified = judge(measured, needed_bps, device);
    if matches!(verified, Verified::Failed(_)) || cancel.is_cancelled() {
        // Its reads end before its engine does.
        drop(ahead);
        return verified;
    }
    leave(Handover {
        turn: HANDOVERS.fetch_add(1, Ordering::Relaxed),
        folder: config.folder(),
        info_hash: metainfo.info_hash.clone(),
        keep: ahead,
        engine,
        cache,
        hold,
    });
    verified
}

/// Whether a start that has been arriving for `seconds`, at `rate` bits per
/// second, was read long enough to judge its swarm. `head`: its container
/// has arrived. One that reaches the bitrate the file plays at is known
/// early, and one too slow to even send the start in time is given up.
fn settled(
    patience: Patience,
    head: bool,
    seconds: Duration,
    rate: u64,
    needed_bps: Option<u64>,
) -> bool {
    if head {
        let enough = needed_bps.is_none_or(|needed| rate >= needed);
        let plenty = needed_bps.is_some_and(|needed| rate >= needed.saturating_mul(PLENTY));
        (seconds >= patience.least && enough)
            || (seconds >= patience.sure && plenty)
            || seconds >= patience.most
    } else {
        seconds >= patience.most && needed_bps.is_some_and(|needed| !keeps_up(rate, needed))
    }
}

/// Why a measurement stopped.
enum Stop {
    Cancelled,
    /// Nothing arrived in time.
    Silent(Duration),
    /// The rate in bits per second, measured from the first byte.
    Measured(u64),
    /// The start came from the cache: there was nothing to measure.
    Cached,
}

/// Read the start of a stream of `size` bytes: its container, then how
/// fast it arrives, in bits per second from the first byte. Stops as soon
/// as the rate is known to reach `needed_bps`, or after the longest
/// `patience` allows. A start that stays silent for its `silence` is given up. `signs` says when
/// the first byte arrived, and when the start has lagged for [`LAG`].
fn measure(
    stream: torflix_torrent::Stream,
    size: u64,
    needed_bps: Option<u64>,
    patience: Patience,
    signs: &Arc<Signs>,
    cancel: &Cancel,
) -> Result<u64, String> {
    let silence = patience.silence;
    let name = stream.name.clone();
    let interrupt = stream.interrupt();
    let transfer = stream.transfer();
    let done = Arc::new(AtomicBool::new(false));
    let head_read = Arc::new(AtomicBool::new(false));
    let stop: Arc<Mutex<Option<Stop>>> = Arc::default();
    let watchdog = {
        let (done, head_read, stop) = (done.clone(), head_read.clone(), stop.clone());
        let (cancel, signs) = (cancel.clone(), signs.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            // When the first byte arrived, and the count then.
            let mut first: Option<(Instant, u64)> = None;
            // The counts of the last seconds.
            let mut samples: VecDeque<(Instant, u64)> = VecDeque::new();
            while !done.load(Ordering::Acquire) {
                let now = Instant::now();
                let received = transfer(false).received;
                if first.is_none() && received > 0 {
                    first = Some((now, received));
                    signs.first.store(true, Ordering::Release);
                }
                let head = head_read.load(Ordering::Acquire);
                let rate = first.map(|(since, base)| {
                    let seconds = now.duration_since(since);
                    let per = |bytes: u64, time: Duration| {
                        (bytes as f64 * 8. / time.as_secs_f64().max(0.001)) as u64
                    };
                    samples.push_back((now, received));
                    while samples
                        .front()
                        .is_some_and(|(at, _)| now.duration_since(*at) > RECENT)
                    {
                        samples.pop_front();
                    }
                    // A swarm still speeding up is judged by where it got to.
                    let recent = samples
                        .front()
                        .filter(|(at, _)| now.duration_since(*at) >= RECENT * 3 / 4)
                        .map_or(0, |(at, was)| {
                            per(received.saturating_sub(*was), now.duration_since(*at))
                        });
                    (
                        seconds,
                        per(received.saturating_sub(base), seconds).max(recent),
                    )
                });
                if let (Some((seconds, rate)), Some(needed)) = (rate, needed_bps)
                    && seconds >= LAG
                    && !keeps_up(rate, needed)
                {
                    signs.lagging.store(true, Ordering::Release);
                }
                // Whatever it sends, the beginning of the file is late.
                if let Some((seconds, _)) = rate
                    && !head
                    && seconds >= head_due(needed_bps, patience.head)
                {
                    signs.lagging.store(true, Ordering::Release);
                }
                let reason = if cancel.is_cancelled() {
                    Some(Stop::Cancelled)
                } else {
                    match rate {
                        None if head => Some(Stop::Cached),
                        None => (started.elapsed() >= silence).then_some(Stop::Silent(silence)),
                        Some((seconds, rate)) => {
                            if settled(patience, head, seconds, rate, needed_bps) {
                                Some(Stop::Measured(rate))
                            } else {
                                (!head && started.elapsed() >= VERIFY_TIMEOUT)
                                    .then_some(Stop::Silent(VERIFY_TIMEOUT))
                            }
                        }
                    }
                };
                if let Some(reason) = reason {
                    *stop.lock().unwrap() = Some(reason);
                    interrupt();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };
    let started = Instant::now();
    let mut reader = stream.into_reader();
    let wanted = VERIFY_BYTES.min(size as usize);
    let mut head = vec![0; wanted];
    let mut read = 0;
    let mut checked = None;
    let mut scratch = vec![0; 256 << 10];
    let mut total = 0u64;
    // The start, for the container check, then on while the rate is
    // measured. What is read stays in the cache for the player.
    let result = loop {
        if read < wanted {
            match reader.read(&mut head[read..]) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    read += n;
                    total += n as u64;
                }
                Err(e) => break Err(e.to_string()),
            }
            continue;
        }
        if checked.is_none() {
            checked = Some(container_ok(&name, &head[..read]));
            if matches!(checked, Some(Err(_))) {
                break Ok(());
            }
            head_read.store(true, Ordering::Release);
            signs.head.store(true, Ordering::Release);
        }
        if total >= size.min(MEASURE_BYTES) {
            break Ok(());
        }
        match reader.read(&mut scratch) {
            Ok(0) => break Ok(()),
            Ok(n) => total += n as u64,
            // The watchdog ends the measurement by interrupting the read.
            Err(_) => break Ok(()),
        }
    };
    let seconds = started.elapsed().as_secs_f64().max(0.001);
    done.store(true, Ordering::Release);
    let _ = watchdog.join();
    let stop = stop.lock().unwrap().take();
    if cancel.is_cancelled() || matches!(stop, Some(Stop::Cancelled)) {
        return Err("Cancelled".into());
    }
    if let Some(Stop::Silent(waited)) = stop {
        return Err(format!(
            "no data in {} s: it answered, and nobody sent any of the file",
            waited.as_secs()
        ));
    }
    // A start too slow to arrive in time has a rate and no container yet.
    if let (Some(Stop::Measured(rate)), false) = (&stop, head_read.load(Ordering::Acquire))
        && checked.is_none()
    {
        return Ok(*rate);
    }
    result?;
    match checked {
        Some(checked) => checked?,
        // A file shorter than the start that was asked for.
        None => container_ok(&name, &head[..read])?,
    }
    Ok(match stop {
        Some(Stop::Measured(rate)) => rate,
        // Read whole or from the cache: the rate it was read at.
        _ => (total as f64 * 8. / seconds) as u64,
    })
}

/// What the store saves for a chosen, checked candidate.
pub fn new_source(candidate: &Candidate, metainfo: &Metainfo, file: usize) -> Option<NewSource> {
    let chosen = metainfo.files.get(file)?;
    let mut named = candidate.clone();
    named.file = Some(chosen.path.clone());
    let traits = named.traits();
    let provenance: Vec<serde_json::Value> = candidate
        .provenance
        .iter()
        .map(|p| {
            serde_json::json!({
                "provider": p.provider,
                "host": p.host,
                "indexer": p.indexer,
                "page": p.page,
                "published": p.published,
                "license": p.license,
            })
        })
        .collect();
    Some(NewSource {
        torrent: NewTorrent {
            info_hash: metainfo.info_hash.clone(),
            name: metainfo.name.clone(),
            metainfo: metainfo.bytes.clone(),
            file,
            path: chosen.path.clone(),
            size: chosen.size,
        },
        quality: named.quality(),
        height: traits.height,
        hdr: traits.hdr.map(|h| h.label().to_owned()),
        edition: traits.edition,
        provenance: serde_json::Value::Array(provenance).to_string(),
        verified: match &candidate.verified {
            Some(Verified::Readable { rate_bps, .. } | Verified::Slow { rate_bps, .. }) => {
                Some((torflix_store::now_ms(), *rate_bps))
            }
            _ => None,
        },
    })
}

/// The engine and cache that serve every torrent a session opens: its
/// first source, a switch target and the source reopened after a rollback.
/// Created when the first torrent opens, and released when the session ends.
pub type Keep = Arc<Mutex<Option<(Arc<Engine>, Cache)>>>;

/// Stop a session's transfers and return idle cache usage to the target.
pub fn release(keep: &Keep) {
    let Some((engine, cache)) = keep.lock().unwrap().take() else {
        return;
    };
    drop(engine);
    match cache.trim() {
        Ok(kept) => log::info!("Cache trimmed to {} MiB", kept >> 20),
        Err(e) => log::warn!("Cache trim failed: {e}"),
    }
}

/// Where a session's source comes from, so it can be reopened.
#[derive(Clone, Debug)]
pub enum Origin {
    File(PathBuf),
    Torrent {
        info_hash: String,
        metainfo: Arc<Vec<u8>>,
        file: usize,
    },
}

/// Open `origin` for the player through the session's engine.
pub fn open_origin(
    origin: &Origin,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    keep: &Keep,
    cancel: &Cancel,
) -> Result<Source, String> {
    match origin {
        Origin::File(path) => {
            if !path.is_file() {
                return Err("Cannot find the file. Was it moved or its drive disconnected?".into());
            }
            Source::file(path).map_err(|e| e.to_string())
        }
        Origin::Torrent { metainfo, file, .. } => {
            let (engine, cache) = {
                let mut kept = keep.lock().unwrap();
                if kept.is_none() {
                    let (engine, cache) = torrents::session(config, device, limit)?;
                    *kept = Some((Arc::new(engine), cache));
                }
                let (engine, cache) = kept.as_ref().expect("set above");
                (engine.clone(), cache.clone())
            };
            let stream = engine
                .open_file(metainfo, *file, config.peers.clone(), &cache, cancel)
                .map_err(torrents::describe)?;
            Ok(torrents::into_source(stream))
        }
    }
}

/// What is on this computer of `origin`, beside the player that has it open.
/// Reads of a part that has not arrived fail at once, and nothing is fetched
/// for them. None of it is the session's: the player's own source is not
/// touched, and an engine that stops ends these reads.
pub fn on_disk(origin: &Origin, keep: &Keep) -> Result<Source, String> {
    match origin {
        Origin::File(path) => Source::file(path).map_err(|e| e.to_string()),
        Origin::Torrent {
            info_hash, file, ..
        } => {
            let kept = keep.lock().unwrap();
            let held = kept
                .as_ref()
                .and_then(|(engine, _)| engine.held(info_hash, *file))
                .ok_or("the torrent is not open")?;
            Ok(Source {
                name: held.name(),
                size: held.size(),
                reader: Box::new(held),
                interrupt: Box::new(|| {}),
                status: Box::new(|_| "On disk".into()),
            })
        }
    }
}

/// Fetch the parts of a switch target the player reads first: the header,
/// the end of the file (an MP4 index or Matroska cues) and the region
/// around `time`, estimated from the average bitrate. Stops between reads
/// at `budget`. A read still blocked well past it, with no data from peers
/// or the web seed, interrupts the source and fails: the switch is
/// abandoned and the current source keeps playing.
pub fn warm(
    source: &mut Source,
    time: f64,
    duration: Option<f64>,
    budget: Duration,
    cancel: &Cancel,
) -> Result<(), String> {
    // A single read may block this long past the budget.
    warm_within(
        source,
        time,
        duration,
        budget,
        Duration::from_secs(20),
        cancel,
    )
}

fn warm_within(
    source: &mut Source,
    time: f64,
    duration: Option<f64>,
    budget: Duration,
    stuck_after: Duration,
    cancel: &Cancel,
) -> Result<(), String> {
    const MIB: u64 = 1 << 20;
    let size = source.size;
    let started = Instant::now();
    let mut ranges = vec![(0, MIB.min(size)), (size.saturating_sub(MIB), size)];
    if let Some(duration) = duration.filter(|d| *d > 0.) {
        let at = ((time / duration).clamp(0., 1.) * size as f64) as u64;
        ranges.push((at.saturating_sub(4 * MIB), (at + 8 * MIB).min(size)));
    }
    let done = AtomicBool::new(false);
    let stuck = AtomicBool::new(false);
    let Source {
        reader, interrupt, ..
    } = source;
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                if started.elapsed() >= budget + stuck_after || cancel.is_cancelled() {
                    stuck.store(true, Ordering::Release);
                    interrupt();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let mut buffer = vec![0; 256 << 10];
        let mut result = Ok(());
        'ranges: for (start, end) in ranges {
            if let Err(e) = reader.seek(SeekFrom::Start(start)) {
                result = Err(e.to_string());
                break;
            }
            let mut at = start;
            while at < end {
                if started.elapsed() >= budget || cancel.is_cancelled() {
                    break 'ranges;
                }
                let want = buffer.len().min((end - at) as usize);
                match reader.read(&mut buffer[..want]) {
                    Ok(0) => break,
                    Ok(n) => at += n as u64,
                    Err(e) => {
                        result = Err(e.to_string());
                        break 'ranges;
                    }
                }
            }
        }
        done.store(true, Ordering::Release);
        result
    });
    if cancel.is_cancelled() {
        return Err("Cancelled".into());
    }
    if stuck.load(Ordering::Acquire) {
        return Err(format!(
            "no data in {} s: peers or the web seed did not send it",
            (budget + stuck_after).as_secs()
        ));
    }
    result?;
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    log::info!(
        "Warmed the switch target in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stage 3's pass criterion through the desktop's own pipeline, without
    /// a display: two encodes of one film come from a local peer, the second
    /// opens through the session's engine and is warmed, and the player
    /// switches to it near the confirmed time. A paused switch stays paused.
    /// A target that cannot play rolls back by reopening the current torrent
    /// through the same engine, at the same time and still paused.
    #[test]
    fn seeded_encodes_switch_through_the_shared_engine() {
        use std::net::Ipv4Addr;
        use std::sync::mpsc;

        use torflix_player::{Action, End, Options, Snapshot, Switch, SwitchStatus};

        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures");
        let seeds = tempfile::tempdir().unwrap();
        let mut seeded = Vec::new();
        for (fixture, name) in [
            ("pattern-a.mkv", "Pattern.2020.180p.mkv"),
            ("pattern-b.mkv", "Pattern.2020.360p.mkv"),
        ] {
            let folder = seeds.path().join(name.replace(".mkv", ""));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::copy(fixtures.join(fixture), folder.join(name)).unwrap();
            seeded.push(folder.join(name));
        }
        let seeder =
            Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let data = tempfile::tempdir().unwrap();
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let origins: Vec<Origin> = seeded
            .iter()
            .map(|path| {
                let bytes = seeder.seed(path).unwrap();
                let metainfo = torrents::read(&bytes, &config, &device).unwrap();
                Origin::Torrent {
                    info_hash: metainfo.info_hash,
                    metainfo: Arc::new(bytes),
                    file: 0,
                }
            })
            .collect();
        let garbage = data.path().join("Broken.mkv");
        std::fs::write(
            &garbage,
            (0..400_000u32)
                .map(|i| (i * 31 % 251) as u8)
                .collect::<Vec<_>>(),
        )
        .unwrap();

        let keep = Keep::default();
        let cancel = Cancel::new();
        let open = |origin: &Origin| open_origin(origin, &config, &device, 2048, &keep, &cancel);
        let first = open(&origins[0]).unwrap();
        let (actions, receive_actions) = mpsc::channel();
        let (switches, receive_switches) = mpsc::channel();
        let (send, snapshots) = mpsc::channel::<Snapshot>();
        let player = std::thread::spawn(move || {
            let options = Options {
                headless: true,
                read_ahead: true,
                ..Default::default()
            };
            // SAFETY: headless playback uses no host surface.
            unsafe {
                torflix_player::play(first, &options, 0, receive_actions, receive_switches, |s| {
                    let _ = send.send(s);
                })
            }
        });
        let wait = |what: &str, wanted: &dyn Fn(&Snapshot) -> bool| -> Snapshot {
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                match snapshots.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(s) if wanted(&s) => return s,
                    Ok(_) => {}
                    Err(_) => panic!("timed out waiting for {what}"),
                }
            }
        };
        // What the desktop does: open the target through the shared engine,
        // warm it at the confirmed time, and reopen the current source on
        // rollback.
        let switch = |to: &Origin, current: &Origin, time: f64, duration: Option<f64>| {
            let mut source = open(to).unwrap();
            warm(
                &mut source,
                time,
                duration,
                Duration::from_secs(12),
                &cancel,
            )
            .unwrap();
            let (current, config, device, keep, cancel) = (
                current.clone(),
                config.clone(),
                device.clone(),
                keep.clone(),
                cancel.clone(),
            );
            Switch {
                source,
                rollback: Box::new(move || {
                    open_origin(&current, &config, &device, 2048, &keep, &cancel)
                }),
                same_time: true,
                allow_different_cut: false,
                label: "target".into(),
                timeout: Duration::from_secs(30),
            }
        };
        let switched = |s: &Snapshot| match &s.switch {
            SwitchStatus::Switched { from, to, .. } => Some((*from, *to)),
            _ => None,
        };

        // Playing: 180p to 360p.
        let playing = wait("3 s of playback", &|s| s.time.is_some_and(|t| t >= 3.));
        // The seek bar's pictures come from what has arrived of the stream,
        // read beside the player.
        let picture = |source: Source| {
            let mut pictures = torflix_player::Pictures::open(source, 2.5).unwrap();
            pictures.at(2.5).unwrap()
        };
        assert_eq!(
            picture(on_disk(&origins[0], &keep).unwrap()),
            picture(Source::file(&seeded[0]).unwrap())
        );
        assert!(on_disk(&origins[1], &keep).is_err(), "not open yet");
        let target = switch(
            &origins[1],
            &origins[0],
            playing.time.unwrap(),
            playing.duration,
        );
        switches.send(target).unwrap();
        let done = wait("the playing switch", &|s| switched(s).is_some());
        let (from, to) = switched(&done).unwrap();
        eprintln!("Playing switch: {from:.3} s -> {to:.3} s");
        assert!((to - from).abs() <= 2., "resumed at {to} after {from}");
        assert_eq!(done.generation, 1);
        let later = wait("the new encode to play on", &|s| {
            s.time.is_some_and(|t| t >= to + 1.)
        });
        assert!(!later.paused);
        assert_eq!(later.height, Some(360));
        assert!(keep.lock().unwrap().is_some(), "one engine serves both");

        // Paused: back to 180p, still paused afterwards.
        actions.send(Action::Pause).unwrap();
        let paused = wait("pause", &|s| s.paused && s.time.is_some());
        let target = switch(
            &origins[0],
            &origins[1],
            paused.time.unwrap(),
            paused.duration,
        );
        switches.send(target).unwrap();
        let done = wait("the paused switch", &|s| {
            switched(s).is_some() && s.generation == 2
        });
        let (_, to) = switched(&done).unwrap();
        assert!((to - paused.time.unwrap()).abs() <= 2.);
        let settled = wait("a settled paused sample", &|s| {
            s.generation == 2 && s.time.is_some()
        });
        assert!(settled.paused, "a paused switch stays paused");
        assert_eq!(settled.height, Some(180));

        // Unreadable: rolls back through the shared engine, paused, in time.
        let before = settled.time.unwrap();
        let broken = Switch {
            source: Source::file(&garbage).unwrap(),
            ..switch(&origins[1], &origins[0], before, settled.duration)
        };
        switches.send(broken).unwrap();
        let rolled = wait("the rollback", &|s| {
            matches!(s.switch, SwitchStatus::RolledBack { .. }) && s.time.is_some()
        });
        eprintln!("Rolled back: {:?}", rolled.switch);
        // The original encode plays again, not the broken target.
        assert_eq!(rolled.height, Some(180));
        assert!((rolled.time.unwrap() - before).abs() <= 2.5);
        assert!(rolled.paused);

        actions.send(Action::Quit).unwrap();
        assert_eq!(player.join().unwrap(), Ok(End::Stopped));
        release(&keep);
        assert!(keep.lock().unwrap().is_none());
    }

    /// The add path against a real provider: search the Internet Archive,
    /// resolve the best release, choose its film and read its start through
    /// the torrent engine. Needs the network and allows public transfers, so
    /// it only runs when asked:
    /// `cargo test -p torflix-desktop live_archive -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the network and a public torrent swarm"]
    fn live_archive_release_resolves_and_verifies() {
        use torflix_core::policy::release::{Capability, automatic, merge, rank};
        use torflix_core::policy::torrent::choose_video;
        use torflix_providers::search::{Event, search};

        let http = Arc::new(Http::new(None).unwrap());
        let device = DeviceSettings {
            torrents_allowed: true,
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let data = tempfile::tempdir().unwrap();
        let config = Config {
            peers: Vec::new(),
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let title = CatalogTitle {
            kind: TitleKind::Movie,
            name: "Sprite Fright".into(),
            original_name: None,
            year: Some(2021),
            original_language: Some("en".into()),
            overview: String::new(),
            runtime: Some(10),
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: Vec::new(),
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: Vec::new(),
            network: None,
            timezone: None,
            videos: None,
        };
        let enabled = Sources {
            archive: true,
            ..Default::default()
        };
        let mut found = Vec::new();
        for event in search(
            http.clone(),
            enabled,
            request(&title, None),
            Duration::from_secs(40),
            |_| false,
        ) {
            match event {
                Event::Results { candidates, .. } => found.extend(candidates),
                Event::Failed { message, .. } => panic!("{message}"),
                Event::Done => break,
            }
        }
        let found = merge(found);
        let ranked = rank(
            &found,
            &preferences(&ProfileSettings::default()),
            &Capability {
                hdr_output: Some(false),
                display_height: Some(1080),
            },
            &want(&title),
        );
        let best = &found[automatic(&ranked).expect("a confident release").index];
        println!(
            "Best: {} [{}] from {}",
            best.name,
            best.quality(),
            best.providers()
        );
        let cancel = Cancel::new();
        let started = Instant::now();
        let metainfo = resolve(best, &http, &config, &device, &cancel).unwrap();
        let file = choose_video(&metainfo.files, None).expect("the film");
        println!(
            "Resolved in {:.1} s: {} ({} files)",
            started.elapsed().as_secs_f64(),
            metainfo.files[file].path,
            metainfo.files.len()
        );
        let needed = bitrate(metainfo.files[file].size, runtime_seconds(best, &title));
        let verified = verify(&metainfo, file, needed, &config, &device, 2048, &cancel);
        println!("Verified: {verified:?}");
        assert!(
            matches!(verified, Verified::Readable { .. }),
            "{verified:?}"
        );
        let mut checked = best.clone();
        checked.verified = Some(verified);
        let source = new_source(&checked, &metainfo, file).unwrap();
        assert!(source.verified.is_some());
        assert!(!source.provenance.contains("apikey"));
    }

    /// What the picker chooses for real titles, against the viewer's own
    /// providers, through the code Play runs. `TORFLIX_PICK_DB` names a
    /// copy of a Torflix database and `TORFLIX_PICK` lists its saved titles
    /// as `catalog` or `catalog:season:episode`, separated by commas. With
    /// `TORFLIX_PICK_PLAY=1` it also asks the best releases for their
    /// torrents and reads the start of the one it settles on, as Play does,
    /// and fails unless every title gets a source that can play.
    /// `TORFLIX_PICK_RESUME` plays each again some minutes in from its saved
    /// source, where nothing is saved, lets it play for a few seconds, and
    /// resumes it where it stopped; `TORFLIX_PICK_DEAD` starts that many of
    /// the titles from a
    /// saved source nobody shares, until another source plays. Uses the
    /// network, the OS credential store and, when playing, public swarms,
    /// so it only runs when asked:
    /// `cargo test -p torflix-desktop live_selection -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the network, the credential store and public swarms"]
    fn live_selection_report() {
        use torflix_core::policy::release::{Capability, Tier, merge, rank};
        use torflix_providers::search::{Event, search};

        let Ok(db) = std::env::var("TORFLIX_PICK_DB") else {
            println!("Set TORFLIX_PICK_DB to a copy of a Torflix database");
            return;
        };
        let store = torflix_store::Store::inline(
            torflix_store::Db::open(std::path::Path::new(&db)).unwrap(),
        );
        let credentials = Credentials::os();
        let saved = Saved::load(&credentials);
        let (mut device, settings) = store
            .run_blocking(|r| {
                let profile = r.profiles()?.first().map(|p| p.id).expect("a profile");
                Ok((r.device_settings()?, r.profile_settings(profile)?))
            })
            .unwrap();
        device.free_space_floor_mib = 0;
        let mut prefs = preferences(&settings);
        prefs.trusted = trusted(&saved);
        println!(
            "Preferences: {:?}, HDR {:?}, {} Torznab endpoints",
            prefs.quality,
            prefs.hdr,
            saved.torznab.len()
        );
        let http = Arc::new(Http::new(None).unwrap());
        let play = std::env::var("TORFLIX_PICK_PLAY").is_ok();
        let data = tempfile::tempdir().unwrap();
        let config = Config {
            peers: Vec::new(),
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let mut unplayable = Vec::new();
        // What played, to be played again later from its saved source.
        let mut played: Vec<(String, Vec<u8>, usize, Option<u32>)> = Vec::new();
        // Every title asked for, to be started again from a dead source.
        let mut picks: Vec<(String, CatalogTitle, Option<CatalogEpisode>)> = Vec::new();
        // How long each indexer's answers take, as the app remembers it
        // from one search to the next.
        let mut health: std::collections::HashMap<String, Health> = store
            .run_blocking(|r| r.health())
            .unwrap()
            .into_iter()
            .map(|health| (health.provider.clone(), health))
            .collect();
        let names = provider_names(&sources(&device, &saved));
        for pick in std::env::var("TORFLIX_PICK").unwrap_or_default().split(',') {
            let mut parts = pick.trim().split(':').map(|p| p.parse::<u32>().ok());
            let (Some(Some(catalog)), season, number) =
                (parts.next(), parts.next().flatten(), parts.next().flatten())
            else {
                continue;
            };
            let Some(entry) = store
                .run_blocking(move |r| r.catalog(i64::from(catalog)))
                .unwrap()
            else {
                println!("\nNo saved title {catalog}");
                continue;
            };
            let episode = season.zip(number).and_then(|(s, n)| {
                entry
                    .episodes
                    .iter()
                    .find(|e| e.season == s && e.number == Some(n))
            });
            let name = work_title(&entry.title, episode);
            println!("\n## {name}");
            picks.push((name.clone(), entry.title.clone(), episode.cloned()));
            // The click. The search runs beside the probe as it runs beside
            // the page, and the choice starts by Play's own rule: once a
            // confident source is known, when every indexer Play waits for
            // has answered or its wait is over, on the list as it is then.
            let click = Instant::now();
            let (answers, answered) = std::sync::mpsc::channel();
            let events = search(
                http.clone(),
                sources(&device, &saved),
                request(&entry.title, episode),
                Duration::from_secs(75),
                |_| false,
            );
            std::thread::spawn(move || {
                for event in events {
                    if answers.send(event).is_err() {
                        break;
                    }
                }
            });
            // What the title page ranks with on the owner's display, so
            // that the release it marks as the best match is this one.
            let capability = Capability {
                hdr_output: None,
                display_height: Some(1440),
            };
            let mut listed = Vec::new();
            let mut searching = true;
            let mut heard: Vec<String> = Vec::new();
            let (found, ranked) = loop {
                let found = merge(listed.clone());
                let ranked = rank(&found, &prefs, &capability, &want(&entry.title));
                let shared = well_shared(&ranked, &found);
                let awaiting = searching
                    && names.iter().any(|name| {
                        !heard.contains(name) && awaited(health.get(name), click.elapsed(), shared)
                    });
                // Without playing, the whole search is listed.
                let starts = play && play_starts(&ranked, awaiting);
                if starts || !searching {
                    break (found, ranked);
                }
                // It looks again when each of Play's waits is over.
                let wake = [FRESH_WAIT, PLAY_WAIT, WEAK_WAIT]
                    .into_iter()
                    .find(|wait| click.elapsed() < *wait)
                    .unwrap_or_default();
                let left = wake.saturating_sub(click.elapsed());
                let event = match left.is_zero() {
                    true => answered.recv().ok(),
                    false => match answered.recv_timeout(left) {
                        Ok(event) => Some(event),
                        // Play's wait is over: it looks again.
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
                    },
                };
                match event {
                    Some(Event::Results {
                        provider,
                        candidates,
                        elapsed,
                    }) => {
                        println!(
                            "  {provider}: {} in {:.1} s",
                            candidates.len(),
                            elapsed.as_secs_f64()
                        );
                        listed.extend(candidates);
                        health
                            .entry(provider.clone())
                            .or_insert_with(|| Health::new(&provider))
                            .answered(elapsed.as_millis() as i64);
                        heard.push(provider);
                    }
                    Some(Event::Failed {
                        provider, message, ..
                    }) => {
                        println!("  {provider}: failed, {message}");
                        heard.push(provider);
                    }
                    Some(Event::Done) | None => searching = false,
                }
            };
            let began = click.elapsed().as_secs_f64();
            // The ones that had not answered, with what is remembered of
            // how long their answers take.
            let late: Vec<String> = names
                .iter()
                .filter(|name| searching && !heard.contains(name))
                .map(|name| match health.get(name).and_then(|h| h.answer_ms) {
                    Some(usual) => format!("{name} (lately {:.1} s)", usual as f64 / 1e3),
                    None => format!("{name} (not timed yet)"),
                })
                .collect();
            println!(
                "  {} releases {began:.1} s after the click, {}",
                found.len(),
                if late.is_empty() {
                    "every indexer having answered".to_owned()
                } else if !well_shared(&ranked, &found) {
                    format!(
                        "nothing well shared being known and Play's longer wait being over, \
                         without {}",
                        late.join(", ")
                    )
                } else if click.elapsed() >= PLAY_WAIT {
                    format!("Play's wait being over, without {}", late.join(", "))
                } else {
                    format!(
                        "every indexer Play waits for having answered, without {}",
                        late.join(", ")
                    )
                }
            );
            let describe = |r: &Ranked| {
                let c = &found[r.index];
                let tier = match &r.tier {
                    Tier::Recommended => "ok".to_owned(),
                    Tier::Uncertain => "unsure".to_owned(),
                    Tier::Rejected(why) => format!("no: {why}"),
                };
                format!(
                    "{:>5} {:<7} {:>5} seeds {:>8} MB {}{} [{}]",
                    r.score,
                    tier,
                    c.seeders().map_or("?".into(), |n| n.to_string()),
                    c.size.map_or("?".into(), |b| (b / 1_000_000).to_string()),
                    if c.pack { "PACK " } else { "" },
                    c.name,
                    c.providers(),
                )
            };
            for (place, r) in ranked.iter().enumerate().take(10) {
                println!("  {:>2}. {}", place + 1, describe(r));
            }
            if !play {
                continue;
            }
            // What was found and every step of the choice, for showing the
            // run again on the screens. Names, sizes and counts only: never
            // a locator, which may carry an indexer's key.
            let flat = |text: &str| text.replace(['\t', '\n', '\r'], " ");
            let or_dash = |value: Option<String>| value.unwrap_or_else(|| "-".into());
            let said = |verified: &Verified| match verified {
                Verified::Readable {
                    rate_bps,
                    needed_bps,
                } => format!("readable\t{rate_bps}\t{}", needed_bps.unwrap_or(0)),
                Verified::Slow {
                    rate_bps,
                    needed_bps,
                } => format!("slow\t{rate_bps}\t{needed_bps}"),
                Verified::Unanswered => "unanswered".to_owned(),
                Verified::Failed(why) => format!("failed\t{}", flat(why)),
            };
            let mut replay = vec![format!(
                "t\t{}\t{catalog}\t{}\t{}",
                flat(&name),
                or_dash(season.map(|s| s.to_string())),
                or_dash(number.map(|n| n.to_string()))
            )];
            // The order they were ranked in, for whoever replays the run
            // to check its own ranking against.
            replay.push(format!(
                "o\t{}",
                ranked
                    .iter()
                    .filter(|r| !matches!(r.tier, Tier::Rejected(_)))
                    .map(|r| r.index.to_string())
                    .collect::<Vec<_>>()
                    .join("\t")
            ));
            // And the indexers by trust, which that ranking counted.
            replay.push(format!(
                "r\t{}",
                prefs
                    .trusted
                    .iter()
                    .map(|label| flat(label))
                    .collect::<Vec<_>>()
                    .join("\t")
            ));
            for (i, c) in found.iter().enumerate() {
                replay.push(format!(
                    "c\t{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    match c.confidence {
                        torflix_core::policy::release::Confidence::Low => "L",
                        torflix_core::policy::release::Confidence::Medium => "M",
                        torflix_core::policy::release::Confidence::High => "H",
                    },
                    u8::from(c.pack),
                    u8::from(c.web_seeded),
                    or_dash(c.size.map(|v| v.to_string())),
                    or_dash(c.height.map(|v| v.to_string())),
                    or_dash(c.seconds.map(|v| v.to_string())),
                    or_dash(c.language.clone()),
                    flat(&c.name)
                ));
                for p in &c.provenance {
                    replay.push(format!(
                        "p\t{i}\t{}\t{}\t{}\t{}\t{}",
                        flat(&p.provider),
                        flat(&p.host),
                        or_dash(p.indexer.as_deref().map(flat)),
                        or_dash(p.seeders.map(|v| v.to_string())),
                        or_dash(p.peers.map(|v| v.to_string()))
                    ));
                }
                if let Some(doubt) = &c.doubt {
                    replay.push(format!("d\t{i}\t{}", flat(doubt)));
                }
            }
            let started = Instant::now();
            let fetch = Fetch {
                http: &http,
                config: &config,
                device: &device,
                limit: 4096,
                patient: false,
            };
            // As Play does it: the engine that chooses stays running for
            // the player. `TORFLIX_PICK_COLD=1` stops it instead, to show
            // what the player's own engine costs.
            let handover = std::env::var("TORFLIX_PICK_COLD").is_err();
            let chosen = choose_as(
                handover,
                &found,
                &ranked,
                &entry.title,
                episode,
                &fetch,
                &Cancel::new(),
                &mut |step| {
                    let at = started.elapsed().as_secs_f64();
                    match step {
                        Step::Asking(n) => {
                            println!("  {at:>5.1} s  {n} asked so far");
                            replay.push(format!("s\t{at:.1}\tasking\t{n}"));
                        }
                        Step::Measuring(i) => {
                            println!("  {at:>5.1} s  reading the start of {}", found[i].name);
                            replay.push(format!("s\t{at:.1}\tmeasuring\t{i}"));
                        }
                        Step::Marked(i, verified) => {
                            println!("  {at:>5.1} s  {}: {}", told(&verified), found[i].name);
                            replay.push(format!("s\t{at:.1}\tmarked\t{i}\t{}", said(&verified)));
                        }
                        Step::Measured(i, verified) => {
                            println!(
                                "  {at:>5.1} s  read, {}: {}",
                                told(&verified),
                                found[i].name
                            );
                            replay.push(format!("s\t{at:.1}\tmeasured\t{i}\t{}", said(&verified)));
                        }
                        Step::Passed(i) => {
                            println!(
                                "  {at:>5.1} s  still being read when another played: {}",
                                found[i].name
                            );
                            replay.push(format!("s\t{at:.1}\tpassed\t{i}"));
                        }
                    }
                },
            );
            let took = started.elapsed().as_secs_f64();
            // Measured from the click, the search included.
            let from_click = click.elapsed().as_secs_f64();
            replay.push(format!(
                "k\t{began:.1}\t{from_click:.1}\t{}\t{}",
                found.len(),
                u8::from(searching)
            ));
            match &chosen {
                Chosen::Play(picked) => replay.push(format!(
                    "e\t{took:.1}\tplay\t{}\t{}",
                    picked.index,
                    said(&picked.verified)
                )),
                Chosen::Nothing(why) | Chosen::TooSlow(why) => {
                    replay.push(format!("e\t{took:.1}\tnothing\t{}", flat(why)))
                }
                Chosen::Cancelled => {}
            }
            if let Ok(folder) = std::env::var("TORFLIX_PICK_REPLAY") {
                let file = match season.zip(number) {
                    Some((s, n)) => format!("{catalog}-{s}-{n}.replay"),
                    None => format!("{catalog}.replay"),
                };
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(std::path::Path::new(&folder).join(file), replay.join("\n"))
                    .unwrap();
            }
            match chosen {
                Chosen::Play(picked) => {
                    let c = &found[picked.index];
                    let place = ranked.iter().position(|r| r.index == picked.index);
                    println!(
                        "  PLAYS {from_click:.1} s after the click (the choice took {took:.1} s): \
                         #{} {} [{}], file {} ({} MB), {}",
                        place.map_or(0, |p| p + 1),
                        c.name,
                        c.providers(),
                        picked.metainfo.files[picked.file].path,
                        picked.metainfo.files[picked.file].size / 1_000_000,
                        told(&picked.verified)
                    );
                    if !matches!(picked.verified, Verified::Readable { .. }) {
                        unplayable.push(format!("{name}: only a slow source"));
                    }
                    // What the viewer still waits for after the choice: the
                    // player opens the chosen file on the same cache, as the
                    // app does, and shows its first frame.
                    let running = if handover {
                        take_over(&config.folder(), &picked.metainfo.info_hash)
                    } else {
                        None
                    };
                    let engine = match running {
                        Some(_) => "on the engine that chose it",
                        None => "on an engine of its own",
                    };
                    played.push((
                        name.clone(),
                        picked.metainfo.bytes.clone(),
                        picked.file,
                        entry.title.runtime,
                    ));
                    match first_frame(
                        running,
                        &picked.metainfo.bytes,
                        picked.file,
                        &config,
                        &device,
                        0.,
                        0.,
                    ) {
                        Ok((open, playing)) => println!(
                            "  FIRST FRAME {:.1} s after the click: the player, {engine}, had \
                             the file open {open:.1} s after the choice and was playing \
                             {playing:.1} s after it",
                            from_click + playing
                        ),
                        Err(why) => {
                            println!("  NO FIRST FRAME: {why}");
                            unplayable.push(format!("{name}: no first frame: {why}"));
                        }
                    }
                }
                Chosen::Nothing(why) | Chosen::TooSlow(why) => {
                    println!(
                        "  NOTHING {from_click:.1} s after the click (the choice took {took:.1} \
                         s): {why}"
                    );
                    unplayable.push(format!("{name}: {why}"));
                }
                Chosen::Cancelled => unreachable!("nothing cancels it"),
            }
            // The search goes on beside the player as it does in the app,
            // which is how a slow indexer's time is learnt for next time.
            while searching {
                match answered.recv().ok() {
                    Some(Event::Results {
                        provider,
                        candidates,
                        elapsed,
                    }) => {
                        println!(
                            "  after Play had started, {provider}: {} in {:.1} s",
                            candidates.len(),
                            elapsed.as_secs_f64()
                        );
                        health
                            .entry(provider.clone())
                            .or_insert_with(|| Health::new(&provider))
                            .answered(elapsed.as_millis() as i64);
                    }
                    Some(Event::Failed {
                        provider, message, ..
                    }) => println!("  after Play had started, {provider}: failed, {message}"),
                    Some(Event::Done) | None => searching = false,
                }
            }
        }
        // Play on a title with a saved source, and Resume: the player opens
        // the saved torrent on an engine of its own, as the app does. First
        // some way into the file where nothing is saved yet, as after a
        // jump: every title's engine stopped a while ago by now. That one
        // plays for a few seconds and stops, and the title is resumed where
        // it stopped, which is what Resume and Continue watching do.
        if let Ok(minutes) = std::env::var("TORFLIX_PICK_RESUME") {
            let minutes: f64 = minutes.parse().expect("TORFLIX_PICK_RESUME is minutes");
            println!("\n# Played again from the saved source, up to {minutes} min in");
            for (name, metainfo, file, runtime) in &played {
                println!("## {name}");
                // Never past the middle of a short one.
                let at = runtime.map_or(minutes.min(4.), |r| minutes.min(f64::from(r) * 0.4));
                match first_frame(None, metainfo, *file, &config, &device, at * 60., WATCHED) {
                    Ok((open, playing)) => println!(
                        "  RESUMED {at:.0} min in: the player, on a new engine, had the file \
                         open {open:.1} s after the press and was playing {playing:.1} s after it"
                    ),
                    Err(why) => {
                        println!("  NOT RESUMED: {why}");
                        unplayable.push(format!("{name}: not resumed: {why}"));
                        continue;
                    }
                }
                let stopped = at * 60. + WATCHED;
                match first_frame(None, metainfo, *file, &config, &device, stopped, 0.) {
                    Ok((_, playing)) => println!(
                        "  RESUMED WHERE IT STOPPED, {WATCHED:.0} s on: the player, on a new \
                         engine, was playing {playing:.1} s after the press"
                    ),
                    Err(why) => {
                        println!("  NOT RESUMED WHERE IT STOPPED: {why}");
                        unplayable.push(format!("{name}: not resumed where it stopped: {why}"));
                    }
                }
            }
        }
        // Play on a title whose saved source nobody shares any more. The
        // torrent is made here from bytes nobody else has, so it finds no
        // peer. The press opens it as the player does, while the search
        // for another source starts beside it as the page starts it.
        // Measured from the press: when the saved source is given up, what
        // the search had found by then, and when another source shows its
        // first frame. The other source is chosen on a cache of its own,
        // with nothing of the earlier passes in it.
        if let Ok(count) = std::env::var("TORFLIX_PICK_DEAD") {
            let count: usize = count.parse().expect("TORFLIX_PICK_DEAD is a count");
            println!("\n# Play on a saved source nobody shares any more");
            let cold = Config {
                peers: Vec::new(),
                cache: Some(data.path().join("media-dead")),
                limit: None,
            };
            // What the title page ranks with on the owner's display, so
            // that the release it marks as the best match is this one.
            let capability = Capability {
                hdr_output: None,
                display_height: Some(1440),
            };
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
                | 1;
            for (n, (name, title, episode)) in picks.iter().take(count).enumerate() {
                println!("## {name}");
                let content: Vec<u8> = (0..4 << 20)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        seed as u8
                    })
                    .collect();
                let (seeder, torrent) =
                    seeded(data.path(), &format!("Gone.{n}.mkv"), &content, None);
                drop(seeder);
                let Locator::File(torrent) = torrent else {
                    unreachable!()
                };
                let metainfo = std::fs::read(torrent).unwrap();
                // The press.
                let press = Instant::now();
                let (answers, answered) = std::sync::mpsc::channel();
                let events = search(
                    http.clone(),
                    sources(&device, &saved),
                    request(title, episode.as_ref()),
                    Duration::from_secs(75),
                    |_| false,
                );
                std::thread::spawn(move || {
                    for event in events {
                        if answers.send(event).is_err() {
                            break;
                        }
                    }
                });
                let opened = torrents::open(
                    &metainfo,
                    0,
                    &cold,
                    &device,
                    device.cache_limit_mib,
                    &Cancel::new(),
                )
                .unwrap();
                let watch = watch_start(
                    opened.transfer,
                    opened.interrupt,
                    title.runtime.map(|m| u64::from(m) * 60),
                    device.download_bps(),
                    Arc::default(),
                );
                // What the player does first.
                let mut source = opened.source;
                let read = source.reader.read(&mut [0; 4096]);
                let gave = press.elapsed().as_secs_f64();
                let why = watch.finish();
                drop(source);
                drop(opened.engine);
                match why {
                    Some(why) if read.is_err() && gave_up(&why) => {
                        println!("  GIVEN UP {gave:.1} s after the press: {}", plain(&why));
                    }
                    other => {
                        println!("  NOT GIVEN UP after {gave:.1} s: {read:?}, {other:?}");
                        unplayable.push(format!("{name}: its dead source was not given up"));
                        continue;
                    }
                }
                // What the search has found by now, then by Play's own rule.
                let mut listed = Vec::new();
                let mut heard: Vec<String> = Vec::new();
                let mut searching = true;
                let mut arrived: Vec<Event> = answered.try_iter().collect();
                let mut known = None;
                let (found, ranked) = loop {
                    for event in arrived.drain(..) {
                        match event {
                            Event::Results {
                                provider,
                                candidates,
                                ..
                            } => {
                                listed.extend(candidates);
                                heard.push(provider);
                            }
                            Event::Failed { provider, .. } => heard.push(provider),
                            Event::Done => searching = false,
                        }
                    }
                    let found = merge(listed.clone());
                    let ranked = rank(&found, &prefs, &capability, &want(title));
                    known.get_or_insert((found.len(), heard.len()));
                    let shared = well_shared(&ranked, &found);
                    let awaiting = searching
                        && names.iter().any(|name| {
                            !heard.contains(name)
                                && awaited(health.get(name), press.elapsed(), shared)
                        });
                    if play_starts(&ranked, awaiting) || !searching {
                        break (found, ranked);
                    }
                    // It looks again soon: a wait can end with no answer.
                    match answered.recv_timeout(Duration::from_millis(250)) {
                        Ok(event) => arrived.push(event),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => searching = false,
                    }
                };
                let (releases, indexers) = known.unwrap_or_default();
                println!(
                    "  the search that started at the press had {releases} releases from \
                     {indexers} of {} indexers by then; the choice among {} began {:.1} s \
                     after the press",
                    names.len(),
                    found.len(),
                    press.elapsed().as_secs_f64()
                );
                let fetch = Fetch {
                    http: &http,
                    config: &cold,
                    device: &device,
                    limit: 4096,
                    patient: false,
                };
                let chosen = choose_to_play(
                    &found,
                    &ranked,
                    title,
                    episode.as_ref(),
                    &fetch,
                    &Cancel::new(),
                    None,
                    // The steps, timed from the press, so that a slow
                    // replacement can be told from its log.
                    &mut |step| {
                        let at = press.elapsed().as_secs_f64();
                        match step {
                            Step::Asking(n) => println!("  {at:>5.1} s  {n} asked so far"),
                            Step::Measuring(i) => {
                                println!("  {at:>5.1} s  reading the start of {}", found[i].name);
                            }
                            // The ones still silent when another plays are
                            // the rest of the list.
                            Step::Marked(_, Verified::Unanswered) => {}
                            Step::Marked(i, verified) => {
                                println!("  {at:>5.1} s  {}: {}", told(&verified), found[i].name);
                            }
                            Step::Measured(i, verified) => println!(
                                "  {at:>5.1} s  read, {}: {}",
                                told(&verified),
                                found[i].name
                            ),
                            Step::Passed(i) => println!(
                                "  {at:>5.1} s  still being read when another played: {}",
                                found[i].name
                            ),
                        }
                    },
                );
                let chose = press.elapsed().as_secs_f64();
                match chosen {
                    Chosen::Play(picked) => {
                        let running = take_over(&cold.folder(), &picked.metainfo.info_hash);
                        match first_frame(
                            running,
                            &picked.metainfo.bytes,
                            picked.file,
                            &cold,
                            &device,
                            0.,
                            0.,
                        ) {
                            Ok((_, playing)) => println!(
                                "  ANOTHER PLAYS {:.1} s after the press: {} was chosen \
                                 {chose:.1} s after it and showed its first frame {playing:.1} \
                                 s later",
                                chose + playing,
                                found[picked.index].name
                            ),
                            Err(why) => {
                                println!("  NO FIRST FRAME from another source: {why}");
                                unplayable.push(format!("{name}: no other source played: {why}"));
                            }
                        }
                    }
                    Chosen::Nothing(why) | Chosen::TooSlow(why) => {
                        println!("  NOTHING ELSE {chose:.1} s after the press: {why}");
                        unplayable.push(format!("{name}: no other source: {why}"));
                    }
                    Chosen::Cancelled => unreachable!("nothing cancels it"),
                }
            }
        }
        assert!(unplayable.is_empty(), "{unplayable:#?}");
    }

    /// A read in the live report's log: the rate its start arrived at beside
    /// the bitrate its file needs.
    fn told(verified: &Verified) -> String {
        let mbit = |bps: u64| bps as f64 / 1e6;
        match verified {
            Verified::Readable {
                rate_bps,
                needed_bps: Some(needed),
            } => format!(
                "arrived at {:.1} Mbit/s, needs {:.1}",
                mbit(*rate_bps),
                mbit(*needed)
            ),
            Verified::Readable { rate_bps, .. } => format!(
                "arrived at {:.1} Mbit/s, its length unknown",
                mbit(*rate_bps)
            ),
            Verified::Slow {
                rate_bps,
                needed_bps,
            } => format!(
                "too slow: arrived at {:.1} Mbit/s, needs {:.1}",
                mbit(*rate_bps),
                mbit(*needed_bps)
            ),
            Verified::Unanswered => "no answer yet".to_owned(),
            Verified::Failed(why) => format!("failed: {why}"),
        }
    }

    /// A player's input that notes how long each read waited, and where in
    /// the file it was.
    struct Traced {
        inner: Box<dyn torflix_player::ReadSeek>,
        at: u64,
        started: Instant,
        /// When the read began, its offset, and how long it took.
        waits: Arc<Mutex<Vec<(f64, u64, f64)>>>,
    }

    impl Read for Traced {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let began = Instant::now();
            let read = self.inner.read(buffer);
            self.waits.lock().unwrap().push((
                began.duration_since(self.started).as_secs_f64(),
                self.at,
                began.elapsed().as_secs_f64(),
            ));
            if let Ok(n) = &read {
                self.at += *n as u64;
            }
            read
        }
    }

    impl Seek for Traced {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.at = self.inner.seek(to)?;
            Ok(self.at)
        }
    }

    /// [`choose_to_play`] when the engine is handed over, [`choose`] when
    /// not.
    #[allow(clippy::too_many_arguments)]
    fn choose_as(
        handover: bool,
        candidates: &[Candidate],
        ranked: &[Ranked],
        title: &CatalogTitle,
        episode: Option<&CatalogEpisode>,
        fetch: &Fetch,
        cancel: &Cancel,
        progress: &mut dyn FnMut(Step),
    ) -> Chosen {
        if handover {
            choose_to_play(
                candidates, ranked, title, episode, fetch, cancel, None, progress,
            )
        } else {
            choose(candidates, ranked, title, episode, fetch, cancel, progress)
        }
    }

    /// How long the player takes with a source that was just chosen:
    /// seconds until it has the file open, and until it plays. The saved
    /// torrent is opened as the app's player opens it, on the engine that
    /// chose it when that was left running, with no window and no sound.
    /// How many seconds the resume pass of the live report watches before
    /// it stops and resumes.
    const WATCHED: f64 = 8.;

    /// Play file `file` of a torrent from `start` seconds in a player
    /// without a window, on `running` or else on a new engine: how long
    /// until the file was open, and until the first frame. It then plays on
    /// for `watch` seconds of the film before it stops.
    fn first_frame(
        running: Option<torrents::Running>,
        metainfo: &[u8],
        file: usize,
        config: &Config,
        device: &DeviceSettings,
        start: f64,
        watch: f64,
    ) -> Result<(f64, f64), String> {
        use std::sync::mpsc;
        use torflix_player::{Action, Options, Snapshot, Switch};
        let started = Instant::now();
        let cancel = Cancel::new();
        let limit = config.limit.unwrap_or(device.cache_limit_mib);
        let opened =
            crate::torrents::open_on(running, metainfo, file, config, device, limit, &cancel)?;
        let (actions, receive_actions) = mpsc::channel();
        let (_requests, receive_requests) = mpsc::channel::<Switch>();
        let (send, snapshots) = mpsc::channel::<Snapshot>();
        let mut source = opened.source;
        let size = source.size.max(1);
        let waits: Arc<Mutex<Vec<(f64, u64, f64)>>> = Arc::default();
        // The engine's own notes beside the reads: how many peers were
        // connected and how much they had sent, ten times a second.
        let notes: Arc<Mutex<Vec<(f64, usize, u64)>>> = Arc::default();
        let noted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let noting = {
            let (notes, noted, transfer) = (notes.clone(), noted.clone(), opened.transfer);
            std::thread::spawn(move || {
                while !noted.load(Ordering::Acquire) {
                    let now = transfer(true);
                    notes.lock().unwrap().push((
                        started.elapsed().as_secs_f64(),
                        now.peers.unwrap_or(0),
                        now.received,
                    ));
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
        };
        source.reader = Box::new(Traced {
            inner: source.reader,
            at: 0,
            started,
            waits: waits.clone(),
        });
        let player = std::thread::spawn(move || {
            let options = Options {
                start,
                headless: true,
                read_ahead: true,
                ..Default::default()
            };
            // SAFETY: headless playback uses no host surface.
            unsafe {
                torflix_player::play(
                    source,
                    &options,
                    0,
                    receive_actions,
                    receive_requests,
                    |s| {
                        let _ = send.send(s);
                    },
                )
            }
        });
        let until = Instant::now() + Duration::from_secs(90);
        let (mut open, mut playing) = (None, None);
        let outcome = loop {
            match snapshots.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(snapshot) => {
                    if snapshot.loaded && open.is_none() {
                        open = Some(started.elapsed().as_secs_f64());
                    }
                    if snapshot.time.is_some_and(|time| time > start) && playing.is_none() {
                        playing = Some(started.elapsed().as_secs_f64());
                    }
                    if let Some(playing) = playing
                        && snapshot.time.is_some_and(|time| time >= start + watch)
                    {
                        break Ok((open.unwrap_or(playing), playing));
                    }
                }
                // It showed a picture and did not get through what it was
                // to watch: the start is what is measured.
                Err(_) => match playing {
                    Some(playing) => break Ok((open.unwrap_or(playing), playing)),
                    None => break Err("the player showed nothing in 90 s".to_owned()),
                },
            }
        };
        let _ = actions.send(Action::Quit);
        (opened.interrupt)();
        let ended = player.join().expect("the player thread");
        noted.store(true, Ordering::Release);
        noting.join().expect("the noting thread");
        drop(opened.engine);
        let notes = std::mem::take(&mut *notes.lock().unwrap());
        let since = if start > 0. {
            "the press"
        } else {
            "the choice"
        };
        // What the engine had at a moment: peers connected, bytes received.
        let had = |at: f64| {
            notes
                .iter()
                .rev()
                .find(|note| note.0 <= at)
                .or(notes.first())
                .map_or((0, 0), |note| (note.1, note.2))
        };
        // On an engine of its own the player has to find the peers again.
        if let (Some(peer), Some(byte)) = (
            notes.iter().find(|note| note.1 > 0),
            notes.iter().find(|note| note.2 > 0),
        ) && peer.0 >= 0.3
        {
            println!(
                "    its engine had its first peer {:.1} s after {since} and the first bytes \
                 from peers {:.1} s after it",
                peer.0, byte.0
            );
        }
        // Where the player waited for bytes: the reads that took longest.
        let mut waits = std::mem::take(&mut *waits.lock().unwrap());
        waits.sort_by(|a, b| b.2.total_cmp(&a.2));
        if let Some(first) = waits.iter().map(|w| w.1).filter(|at| *at > size / 2).min() {
            println!(
                "    it read the last {:.2} MiB of the file before the first frame",
                (size - first) as f64 / (1u64 << 20) as f64
            );
        }
        for (began, at, took) in waits.iter().take(3).filter(|w| w.2 >= 0.3) {
            let ((peers, before), (later, after)) = (had(*began), had(began + took));
            let arrived = after.saturating_sub(before);
            println!(
                "    its read {began:.1} s after {since}, {:.1}% into the file, waited {took:.1} \
                 s: {peers} peers were connected when it began and {later} when it ended, and \
                 {:.1} MiB arrived meanwhile ({:.1} Mbit/s)",
                *at as f64 * 100. / size as f64,
                arrived as f64 / (1u64 << 20) as f64,
                arrived as f64 * 8. / 1e6 / took.max(0.001)
            );
        }
        match (outcome, ended) {
            (Err(_), Err(why)) => Err(why),
            (outcome, _) => outcome,
        }
    }

    /// What is read of the end of a file beside its start: the last
    /// megabyte of a Matroska file, an MP4's index when it comes after the
    /// video, and nothing of an MP4 written for streaming.
    #[test]
    fn the_end_of_a_file_is_read_ahead_only_when_a_player_reads_it() {
        let boxes = |list: &[(&[u8; 4], u64, bool)]| {
            let mut file = Vec::new();
            for (kind, len, wide) in list {
                let start = file.len();
                if *wide {
                    file.extend(1u32.to_be_bytes());
                    file.extend(*kind);
                    file.extend(len.to_be_bytes());
                } else {
                    file.extend((*len as u32).to_be_bytes());
                    file.extend(*kind);
                }
                file.resize(start + *len as usize, 0);
            }
            file
        };
        let tail = |name: &str, file: &[u8]| {
            tail_start(name, file.len() as u64, &mut |at| {
                file.get(at as usize..at as usize + 16)?.try_into().ok()
            })
        };
        assert_eq!(
            tail_start("Film.mkv", 5 << 20, &mut |_| None),
            Some(4 << 20)
        );
        assert_eq!(tail_start("Short.mkv", 1000, &mut |_| None), Some(0));
        let streaming = boxes(&[
            (b"ftyp", 32, false),
            (b"moov", 500, false),
            (b"mdat", 4000, false),
        ]);
        assert_eq!(tail("Film.mp4", &streaming), None);
        let plain = boxes(&[
            (b"ftyp", 32, false),
            (b"free", 8, false),
            (b"mdat", 4000, false),
            (b"moov", 500, false),
        ]);
        assert_eq!(tail("Film.MP4", &plain), Some(4040));
        let large = boxes(&[
            (b"ftyp", 24, false),
            (b"mdat", 4000, true),
            (b"moov", 500, false),
        ]);
        assert_eq!(tail("Film.mp4", &large), Some(4024));
        // Video up to the end of the file, a box that says nothing, and a
        // start that cannot be read.
        let open = boxes(&[(b"ftyp", 32, false), (b"mdat", 4000, false)]);
        assert_eq!(tail("Film.mp4", &open), None);
        assert_eq!(tail("Film.mp4", &[0; 64]), None);
        assert_eq!(tail_start("Film.mp4", 1 << 20, &mut |_| None), None);
    }

    #[test]
    fn play_waits_for_indexers_that_answer_in_time_and_not_for_a_slow_one() {
        use torflix_core::policy::release::{Tier, automatic};
        let ranked = |tier: Tier| {
            vec![Ranked {
                index: 0,
                score: 300,
                tier,
                reasons: Vec::new(),
                notes: Vec::new(),
            }]
        };
        let confident = ranked(Tier::Recommended);
        assert!(automatic(&confident).is_some());
        let soon = Duration::from_millis(900);
        // Every indexer answered: Play starts at once.
        assert!(play_starts(&confident, false));
        // One it waits for has not: it waits.
        assert!(!play_starts(&confident, true));
        // Without a confident source nothing starts by itself.
        assert!(!play_starts(&ranked(Tier::Uncertain), false));
        assert!(!play_starts(&[], false));

        // Which indexers it waits for, a well shared source being known:
        // one never timed, for a shorter wait of its own, and one whose
        // answers come within the wait, until the wait is over.
        let late = PLAY_WAIT - Duration::from_millis(100);
        assert!(awaited(None, soon, true));
        assert!(!awaited(None, FRESH_WAIT, true));
        let mut health = Health::new("torznab:one");
        assert!(awaited(Some(&health), soon, true));
        assert!(!awaited(Some(&health), FRESH_WAIT, true));
        health.answered(1_300);
        assert!(awaited(Some(&health), late, true));
        assert!(!awaited(Some(&health), PLAY_WAIT, true));
        // One whose answers lately took longer would not make it anyway.
        health.answered(10_100);
        assert!(!awaited(Some(&health), soon, true));
        // With nothing well shared known it is waited for all the same,
        // and for longer: what it lists may be all that plays.
        assert!(awaited(Some(&health), PLAY_WAIT, false));
        assert!(awaited(None, PLAY_WAIT, false));
        assert!(!awaited(Some(&health), WEAK_WAIT, false));
        // A quick answer or two (the same search again, from the indexer's
        // own cache) do not make it quick,
        health.answered(0);
        health.answered(0);
        assert!(!awaited(Some(&health), soon, true));
        // but several in a row do, and it is waited for again.
        health.answered(0);
        health.answered(0);
        assert!(awaited(Some(&health), late, true));
    }

    /// A list is worth choosing from at once when a confident source on it
    /// is well shared: a few seeders are claimed, or a site serves it.
    #[test]
    fn a_list_of_barely_shared_releases_is_not_well_shared() {
        use torflix_core::policy::release::{Locator, Provenance, Tier};
        let listed = |seeders: Option<u32>, hash: char| {
            Candidate::new(
                "Film.2010.1080p.BluRay",
                Locator::Magnet(format!(
                    "magnet:?xt=urn:btih:{}",
                    hash.to_string().repeat(40)
                )),
                Provenance {
                    provider: "torznab".into(),
                    host: "torznab.example".into(),
                    indexer: None,
                    page: None,
                    seeders,
                    peers: None,
                    published: None,
                    license: None,
                },
            )
        };
        let ranked = |tiers: &[Tier]| -> Vec<Ranked> {
            tiers
                .iter()
                .enumerate()
                .map(|(index, tier)| Ranked {
                    index,
                    score: 300 - index as i64,
                    tier: tier.clone(),
                    reasons: Vec::new(),
                    notes: Vec::new(),
                })
                .collect()
        };
        let both = ranked(&[Tier::Recommended, Tier::Recommended]);
        let weak = [listed(Some(1), 'a'), listed(Some(0), 'b')];
        assert!(!well_shared(&both, &weak));
        assert!(!well_shared(
            &both,
            &[listed(None, 'a'), listed(Some(4), 'b')]
        ));
        assert!(well_shared(
            &both,
            &[listed(Some(1), 'a'), listed(Some(5), 'b')]
        ));
        // A site's own server sends it, whatever is claimed of a swarm.
        let mut served = listed(None, 'a');
        served.web_seeded = true;
        assert!(well_shared(&both, &[served, listed(Some(0), 'b')]));
        // One nothing would play by itself does not count.
        let doubted = ranked(&[Tier::Recommended, Tier::Uncertain]);
        let only = [listed(Some(1), 'a'), listed(Some(400), 'b')];
        assert!(!well_shared(&doubted, &only));
        assert!(!well_shared(&[], &weak));
    }

    #[test]
    fn a_target_with_no_data_is_abandoned() {
        use std::sync::Condvar;

        /// Blocks every read until interrupted, like a stream no peer feeds.
        struct Starved(Arc<(Mutex<bool>, Condvar)>);
        impl Read for Starved {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                let (stopped, wake) = &*self.0;
                let mut stopped = stopped.lock().unwrap();
                while !*stopped {
                    stopped = wake.wait(stopped).unwrap();
                }
                Err(std::io::Error::other("interrupted"))
            }
        }
        impl Seek for Starved {
            fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
                Ok(0)
            }
        }
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let woken = state.clone();
        let mut source = Source {
            name: "a.mkv".into(),
            size: 64 << 20,
            reader: Box::new(Starved(state)),
            interrupt: Box::new(move || {
                *woken.0.lock().unwrap() = true;
                woken.1.notify_all();
            }),
            status: Box::new(|_| torflix_player::Progress::default()),
        };
        let started = Instant::now();
        let warmed = warm_within(
            &mut source,
            10.,
            Some(100.),
            Duration::from_millis(100),
            Duration::from_millis(200),
            &Cancel::new(),
        );
        assert!(warmed.unwrap_err().contains("no data"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A thin swarm sends its first seconds in a burst. Play takes that
    /// for its answer, as somebody waits. A search in the background reads
    /// on, and only a rate that holds counts.
    #[test]
    fn a_background_search_reads_a_start_for_longer() {
        let needed = Some(20_000_000);
        let secs = Duration::from_secs_f64;
        // A burst at the bitrate, two seconds in.
        assert!(settled(Patience::PLAY, true, secs(2.), 24_000_000, needed));
        assert!(!settled(
            Patience::BACKGROUND,
            true,
            secs(2.),
            24_000_000,
            needed
        ));
        // It held for five seconds: that is an answer.
        assert!(settled(
            Patience::BACKGROUND,
            true,
            secs(5.),
            24_000_000,
            needed
        ));
        // It faded: read to the end of the window, and judged by its rate.
        assert!(!settled(
            Patience::BACKGROUND,
            true,
            secs(7.),
            6_000_000,
            needed
        ));
        assert!(settled(
            Patience::BACKGROUND,
            true,
            secs(10.),
            6_000_000,
            needed
        ));
        // A start that has not even arrived is given up when it is slow,
        // and waited for when its rate is not.
        assert!(settled(Patience::PLAY, false, secs(6.), 2_000_000, needed));
        assert!(!settled(
            Patience::PLAY,
            false,
            secs(6.),
            19_000_000,
            needed
        ));
        // With no bitrate to hold it to, the shortest read is enough.
        assert!(settled(Patience::BACKGROUND, true, secs(5.), 1, None));
    }

    /// Most starts are of swarms that send far more than the file needs.
    /// Play does not watch such a one for the whole of its shortest read.
    #[test]
    fn a_start_that_arrives_fast_is_taken_at_once() {
        let needed = Some(8_000_000);
        let secs = Duration::from_secs_f64;
        // Three times the bitrate, half a second after its first byte.
        assert!(settled(Patience::PLAY, true, secs(0.5), 24_000_000, needed));
        // Sooner than that is a burst, and so is less than three times.
        assert!(!settled(
            Patience::PLAY,
            true,
            secs(0.3),
            80_000_000,
            needed
        ));
        assert!(!settled(
            Patience::PLAY,
            true,
            secs(0.5),
            23_000_000,
            needed
        ));
        assert!(!settled(Patience::PLAY, true, secs(1.4), 9_000_000, needed));
        assert!(settled(Patience::PLAY, true, secs(1.5), 9_000_000, needed));
        // Not before its container is here, whatever it sends.
        assert!(!settled(
            Patience::PLAY,
            false,
            secs(0.5),
            80_000_000,
            needed
        ));
        // With no bitrate there is nothing to be three times of.
        assert!(!settled(Patience::PLAY, true, secs(0.5), 80_000_000, None));
        // A search nobody waits on reads on: it prepares minutes of it.
        assert!(!settled(
            Patience::BACKGROUND,
            true,
            secs(0.5),
            80_000_000,
            needed
        ));
    }

    #[test]
    fn hosts_never_show_keys() {
        assert_eq!(
            host("https://user:pw@idx.example:9117/api?apikey=s"),
            "idx.example:9117"
        );
        assert_eq!(host("http://127.0.0.1/feed"), "127.0.0.1");
        assert!(valid_url("https://idx.example/api").is_ok());
        assert!(valid_url("ftp://idx.example").is_err());
        assert!(valid_url("https:// x").is_err());
    }

    #[test]
    fn containers_are_recognized() {
        assert!(container_ok("a.mkv", &[0x1a, 0x45, 0xdf, 0xa3, 1]).is_ok());
        assert!(container_ok("a.MP4", b"\0\0\0\x18ftypisom").is_ok());
        assert!(container_ok("a.mkv", b"<html>").is_err());
        assert!(container_ok("a.avi", b"RIFF").is_err());
    }

    #[test]
    fn saved_sources_round_trip_through_the_credential_store() {
        let mut credentials = Credentials::session_only("test".into());
        assert_eq!(Saved::load(&credentials), Saved::default());
        let saved = Saved {
            torznab: vec![SavedEndpoint {
                label: "Home".into(),
                url: "http://127.0.0.1:9117/api/v2.0/indexers/x/results/torznab".into(),
                key: Some("secret".into()),
                ..Default::default()
            }],
            feeds: vec![SavedFeed {
                label: "Blender".into(),
                url: "https://video.blender.org/feeds/videos.xml".into(),
            }],
            programs: Vec::new(),
        };
        saved.save(&mut credentials);
        assert_eq!(Saved::load(&credentials), saved);
        let device = DeviceSettings::default();
        let names = provider_names(&sources(&device, &saved));
        assert_eq!(
            names,
            [
                "archive",
                "peertube:video.blender.org",
                "peertube:vod.newellijay.tv",
                "peertube:fedi.video",
                "torznab:Home",
                "feed:Blender"
            ]
        );
    }

    fn listed(ids: &[&str]) -> Vec<Indexer> {
        ids.iter()
            .map(|id| Indexer {
                id: (*id).into(),
                name: format!("The {id}"),
            })
            .collect()
    }

    fn by_hand(label: &str, url: &str, key: &str) -> SavedEndpoint {
        SavedEndpoint {
            label: label.into(),
            url: url.into(),
            key: Some(key.into()),
            ..Default::default()
        }
    }

    fn labels(saved: &Saved) -> Vec<&str> {
        saved.torznab.iter().map(|e| e.label.as_str()).collect()
    }

    fn jackett(url: &str, key: &str) -> SavedProgram {
        SavedProgram {
            program: Program::Jackett,
            url: url.into(),
            key: key.into(),
        }
    }

    /// The case that asked for this: six indexers of one Jackett entered one
    /// by one, and its `all`.
    #[test]
    fn a_connected_jackett_takes_over_what_was_entered_by_hand() {
        let at = |host: &str, id: &str| {
            format!("http://{host}:9117/api/v2.0/indexers/{id}/results/torznab")
        };
        let mut saved = Saved {
            torznab: vec![
                by_hand("Mine", &at("127.0.0.1", "a"), "k"),
                by_hand("Second", &(at("localhost", "b") + "/"), "k"),
                // Another name of the computer: the key tells it.
                by_hand("Third", &(at("desktop", "c") + "/api"), "k"),
                by_hand("All", &at("127.0.0.1", "all"), "k"),
                by_hand("Other", "https://idx.example/api", "o"),
                by_hand("Dead", &at("127.0.0.1", "d"), "k"),
                by_hand("Again", &at("127.0.0.1", "a"), "k"),
                by_hand("Fifth", &at("127.0.0.1", "e"), "k"),
            ],
            ..Default::default()
        };
        let program = jackett("http://127.0.0.1:9117", "k");
        let list = listed(&["a", "b", "c", "e", "f"]);
        let changes = saved.connect(program.clone(), &list);
        // One each, in their places, and the new one where `all` was.
        assert_eq!(
            labels(&saved),
            ["Mine", "Second", "Third", "The f", "Other", "Dead", "Fifth"]
        );
        assert_eq!(
            changes,
            Changes {
                added: vec!["The f".into()],
                gone: vec!["Dead".into()],
                back: Vec::new(),
                twice: vec!["All".into(), "Again".into()],
            }
        );
        // Each is asked at its own address with the program's key, but for
        // the one that is not set up.
        let asked = sources(&DeviceSettings::default(), &saved).torznab;
        let asked: Vec<_> = asked
            .iter()
            .map(|e| (e.label.as_str(), e.url.as_str(), e.key.as_deref()))
            .collect();
        let own = |id: &str| at("127.0.0.1", id) + "/";
        assert_eq!(
            asked,
            [
                ("Mine", own("a").as_str(), Some("k")),
                ("Second", own("b").as_str(), Some("k")),
                ("Third", own("c").as_str(), Some("k")),
                ("The f", own("f").as_str(), Some("k")),
                ("Other", "https://idx.example/api", Some("o")),
                ("Fifth", own("e").as_str(), Some("k")),
            ]
        );
        // Read again, nothing moves.
        let same = saved.clone();
        assert_eq!(saved.connect(program, &list), Changes::default());
        assert_eq!(saved, same);
        // The key is kept once.
        let mut credentials = Credentials::session_only("test".into());
        saved.save(&mut credentials);
        let json = credentials.get(SECRET).unwrap();
        assert_eq!(json.matches(r#""key":"k""#).count(), 1, "{json}");
        assert_eq!(Saved::load(&credentials), saved);
    }

    #[test]
    fn a_list_read_again_is_followed() {
        let mut saved = Saved::default();
        let program = jackett("http://127.0.0.1:9117", "k");
        saved.connect(program.clone(), &listed(&["a", "b"]));
        saved.torznab.swap(0, 1);
        saved.torznab[1].label = "Mine".into();
        saved.torznab[1].off = true;
        // One goes and one comes.
        let changes = saved.connect(program, &listed(&["b", "c"]));
        assert_eq!(labels(&saved), ["The b", "Mine", "The c"]);
        assert_eq!(changes.gone, ["Mine"]);
        assert_eq!(changes.added, ["The c"]);
        assert_eq!(saved.asked().count(), 2);
        // It is back, at another address and with another key, one at a
        // time: in its place, and as the viewer left it.
        let changes = saved.connect(jackett("http://nas:1", "k"), &listed(&["a", "b", "c"]));
        assert_eq!(changes.back, ["Mine"]);
        saved.connect(jackett("http://nas:1", "k2"), &listed(&["a", "b", "c"]));
        assert_eq!(saved.programs, [jackett("http://nas:1", "k2")]);
        assert_eq!(labels(&saved), ["The b", "Mine", "The c"]);
        assert!(saved.torznab[1].off && !saved.torznab[1].gone);
        let asked = sources(&DeviceSettings::default(), &saved).torznab;
        assert_eq!(asked.len(), 2);
        assert!(asked.iter().all(|e| e.key.as_deref() == Some("k2")));
        // A Prowlarr beside it has numbers for IDs, and a label is used once.
        let prowlarr = SavedProgram {
            program: Program::Prowlarr,
            url: "http://nas:9696".into(),
            key: "p".into(),
        };
        let one = [Indexer {
            id: "7".into(),
            name: "the B".into(),
        }];
        saved.connect(prowlarr, &one);
        assert_eq!(labels(&saved), ["The b", "Mine", "The c", "the B 2"]);
        assert_eq!(saved.torznab[3].url, "http://nas:9696/7/api");
        saved.disconnect("http://nas:1");
        assert_eq!(labels(&saved), ["the B 2"]);
        assert_eq!(saved.programs.len(), 1);
    }

    #[test]
    fn library_titles_name_the_episode() {
        let title = CatalogTitle {
            kind: TitleKind::Series,
            name: "Show".into(),
            original_name: None,
            year: Some(2017),
            original_language: None,
            overview: String::new(),
            runtime: Some(50),
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: Vec::new(),
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: vec![1],
            network: None,
            timezone: None,
            videos: None,
        };
        let episode = CatalogEpisode {
            season: 1,
            number: Some(2),
            name: "Lies".into(),
            date: None,
            stamp_ms: None,
            special: false,
            providers: Vec::new(),
            conflict: None,
            released: None,
        };
        assert_eq!(work_title(&title, Some(&episode)), "Show S01E02 · Lies");
        assert_eq!(request(&title, Some(&episode)).episode, Some((1, 2)));
        // Named as the page numbers it, searched for as its releases are.
        let split = CatalogEpisode {
            released: Some((2, 1)),
            ..episode
        };
        assert_eq!(work_title(&title, Some(&split)), "Show S01E02 · Lies");
        assert_eq!(request(&title, Some(&split)).episode, Some((2, 1)));
        let film = CatalogTitle {
            kind: TitleKind::Movie,
            ..title
        };
        assert_eq!(work_title(&film, None), "Show (2017)");
        let request = request(&film, None);
        assert_eq!((request.year, request.episode), (Some(2017), None));
    }

    #[test]
    fn a_season_pack_plays_only_a_file_that_is_the_episode() {
        let title = CatalogTitle {
            kind: TitleKind::Series,
            name: "Bosch".into(),
            original_name: None,
            year: Some(2014),
            original_language: None,
            overview: String::new(),
            runtime: Some(50),
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: Vec::new(),
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: vec![1, 2, 3, 4],
            network: None,
            timezone: None,
            videos: None,
        };
        let episode = CatalogEpisode {
            season: 4,
            number: Some(1),
            name: "Ask the Dust".into(),
            date: None,
            stamp_ms: None,
            special: false,
            providers: Vec::new(),
            conflict: None,
            released: None,
        };
        let mut pack = Candidate::new(
            "Bosch S04 1080p",
            Locator::Magnet("magnet:?xt=urn:btih:x".into()),
            Default::default(),
        );
        pack.pack = true;
        let files = |names: &[&str]| -> Vec<TorrentFile> {
            names
                .iter()
                .map(|n| {
                    let size = if n.contains("Sample") {
                        40 << 20
                    } else {
                        2 << 30
                    };
                    TorrentFile::new(format!("Bosch.S04.1080p/{n}"), size)
                })
                .collect()
        };
        let video = |files: &[TorrentFile]| video_for(&pack, files, &title, Some(&episode));

        let season = files(&[
            "Bosch.S04E02.1080p.mkv",
            "Bosch.S04E01.Sample.mkv",
            "Bosch.S04E01.1080p.mkv",
        ]);
        assert_eq!(video(&season), Ok(Some(2)));
        let titled = files(&["S04E01 - Ask the Dust.mkv"]);
        assert_eq!(video(&titled), Ok(Some(0)));
        // The same episode where the series is split into other seasons.
        let split = CatalogEpisode {
            season: 3,
            number: Some(11),
            released: Some((4, 1)),
            ..episode.clone()
        };
        assert_eq!(video_for(&pack, &season, &title, Some(&split)), Ok(Some(2)));
        // Listed as a pack, but the episode is not in it.
        let error = video(&files(&["Bosch.S04E02.1080p.mkv"])).unwrap_err();
        assert!(error.contains("no file named S04E01"), "{error}");
        // Another show's season 4, with its own first episode.
        let error = video(&files(&["Bosch.Legacy.S04E01.1080p.mkv"])).unwrap_err();
        assert!(
            error.contains("it is another series, with a longer name"),
            "{error}"
        );
        let error = video(&files(&["S04E01 - The Smugglers.mkv"])).unwrap_err();
        assert!(error.contains("different episode title"), "{error}");

        // In a pack that is the show's by its ID, its name and the episode's
        // can be in another language.
        let translated = files(&["Kommissar.Bosch.Ermittelt.S04E01.Staub.zu.Staub.mkv"]);
        assert!(video(&translated).is_err());
        let known = Candidate {
            by_id: true,
            ..pack.clone()
        };
        let video = |files: &[TorrentFile]| video_for(&known, files, &title, Some(&episode));
        assert_eq!(video(&translated), Ok(Some(0)));
        assert!(video(&files(&["Bosch.S04E02.1080p.mkv"])).is_err());

        // A release of the episode alone keeps its usual choice, and a
        // torrent of several videos without one named for it is the
        // viewer's to choose.
        let alone = Candidate {
            pack: false,
            ..pack.clone()
        };
        let two = files(&["Part.A.mkv", "Part.B.mkv"]);
        assert_eq!(video_for(&alone, &two, &title, Some(&episode)), Ok(None));
        assert_eq!(
            video_for(&alone, &season, &title, Some(&episode)),
            Ok(Some(2))
        );
    }

    #[test]
    fn a_series_is_asked_for_by_the_ids_the_catalog_has() {
        let id = |provider, value: &str| torflix_core::catalog::ExternalId::new(provider, value);
        let mut title = film();
        title.ids = vec![
            id(ids::IMDB, "tt13315324"),
            id(ids::TMDB_TV, "110492"),
            id(ids::TMDB_MOVIE, "7"),
            id(ids::TVDB, "0"),
            id(ids::TVMAZE, "50000"),
        ];
        let asked: Vec<_> = request(&title, None)
            .series_ids
            .into_iter()
            .map(|id| (id.kind, id.number))
            .collect();
        assert_eq!(
            asked,
            [
                (IdKind::Tmdb, 110492),
                (IdKind::Imdb, 13315324),
                (IdKind::TvMaze, 50000)
            ]
        );
    }

    fn film() -> CatalogTitle {
        CatalogTitle {
            kind: TitleKind::Movie,
            name: "Film".into(),
            original_name: None,
            year: Some(2020),
            original_language: None,
            overview: String::new(),
            // One minute, so a few megabytes are a high bitrate.
            runtime: Some(1),
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: Vec::new(),
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: Vec::new(),
            network: None,
            timezone: None,
            videos: None,
        }
    }

    /// A seeder of one file under `name`, optionally slowed to `upload_bps`
    /// bytes a second, and the file's torrent saved in `folder`.
    fn seeded(
        folder: &std::path::Path,
        name: &str,
        content: &[u8],
        upload_bps: Option<u32>,
    ) -> (Engine, Locator) {
        let seeds = folder.join(format!("seeds-{name}"));
        std::fs::create_dir_all(&seeds).unwrap();
        let file = seeds.join(name);
        std::fs::write(&file, content).unwrap();
        let seeder = Engine::new(
            &seeds,
            Some((std::net::Ipv4Addr::LOCALHOST, 0).into()),
            upload_bps.and_then(std::num::NonZeroU32::new),
        )
        .unwrap();
        let torrent = folder.join(format!("{name}.torrent"));
        std::fs::write(&torrent, seeder.seed(&file).unwrap()).unwrap();
        (
            seeder,
            Locator::File(torrent.to_string_lossy().into_owned()),
        )
    }

    /// Every engine on the cache at `folder` has ended. A stop returns once
    /// nothing of the engine writes any more, and waits only a moment for
    /// its threads: on a busy computer they end a little later, and the
    /// folder stays in use until then.
    fn all_ended(folder: &std::path::Path) {
        let until = Instant::now() + Duration::from_secs(10);
        while Cache::usage_at(folder).unwrap().1 > 0 {
            assert!(Instant::now() < until, "an engine still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn recommended(scores: &[i64]) -> Vec<Ranked> {
        scores
            .iter()
            .enumerate()
            .map(|(index, score)| Ranked {
                index,
                score: *score,
                tier: torflix_core::policy::release::Tier::Recommended,
                reasons: Vec::new(),
                notes: Vec::new(),
            })
            .collect()
    }

    /// What Play does for an old title: the release ranked first never
    /// answers. It is asked beside the next one and passed over in
    /// seconds, not after its timeout.
    #[test]
    fn play_passes_over_a_release_nobody_shares() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let data = tempfile::tempdir().unwrap();
        let (seeder, alive) = seeded(
            data.path(),
            "Film.2020.720p.WEB.mkv",
            &std::fs::read(fixture).unwrap(),
            None,
        );
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        // Accepts and never replies, as a tracker site that hangs does.
        let silent = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let hangs = Locator::Torrent(format!(
            "http://{}/film.torrent",
            silent.local_addr().unwrap()
        ));
        let candidates = vec![
            Candidate::new("Film 2020 1080p WEB-DL", hangs, Default::default()),
            Candidate::new("Film 2020 720p WEB", alive, Default::default()),
        ];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let started = Instant::now();
        let chosen = choose(
            &candidates,
            &recommended(&[400, 300]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| steps.push(step),
        );
        let waited = started.elapsed();
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}, after {steps:?}");
        };
        assert_eq!(picked.index, 1, "{steps:?}");
        assert!(
            matches!(picked.verified, Verified::Readable { .. }),
            "{:?}",
            picked.verified
        );
        assert!(
            waited < Duration::from_secs(15),
            "a dead release cost {waited:?}"
        );
        // The viewer is told what is going on, and the dead release is
        // marked for the list.
        assert_eq!(steps[0], Step::Asking(2));
        assert!(steps.contains(&Step::Measuring(1)), "{steps:?}");
        assert!(
            steps.contains(&Step::Marked(0, Verified::Unanswered)),
            "{steps:?}"
        );

        // With nothing but a release that cannot be fetched, the viewer is
        // told so in plain words rather than shown an engine error.
        let gone = Locator::File(data.path().join("gone.torrent").to_string_lossy().into());
        let chosen = choose(
            &[Candidate::new(
                "Film 2020 1080p WEB",
                gone,
                Default::default(),
            )],
            &recommended(&[400]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |_| {},
        );
        let Chosen::Nothing(why) = chosen else {
            panic!("{chosen:?}");
        };
        assert!(
            why.starts_with("Nobody is sharing this film right now"),
            "{why}"
        );
    }

    #[test]
    fn a_late_container_is_told_by_the_bitrate() {
        let most = Duration::from_secs(6);
        // A 2160p file sends its container in well under a second: the
        // two seconds any start gets are the least.
        assert_eq!(head_due(Some(28_000_000), most), LAG);
        // At 4 Mbit/s it takes a little over four seconds.
        let due = head_due(Some(4_000_000), most);
        assert!(
            due > Duration::from_secs(4) && due < Duration::from_secs(5),
            "{due:?}"
        );
        // A light file, or one whose bitrate is unknown, is not waited for
        // longer than a measurement takes.
        assert_eq!(head_due(Some(1_200_000), most), most);
        assert_eq!(head_due(None, most), most);
        // While somebody waits, no start is given longer than this for it:
        // a light file's trickle keeps up with its bitrate and plays nothing.
        assert_eq!(head_due(Some(1_200_000), Patience::PLAY.head), HEAD_DUE);
        assert_eq!(head_due(Some(28_000_000), Patience::PLAY.head), LAG);
        assert!(Patience::BACKGROUND.head > Patience::PLAY.head);
    }

    /// The best release answers and its swarm sends as fast as the file
    /// plays, but the beginning of the file takes long to come, and nothing
    /// plays until it has. The next release is read beside it and plays,
    /// instead of waiting the first one out.
    #[test]
    fn play_reads_another_release_when_a_start_is_late() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let data = tempfile::tempdir().unwrap();
        // 1 MiB for a film of one minute plays at 0.14 Mbit/s. Its seeder
        // uploads 0.4 Mbit/s: more than it plays at, and still 20 s for
        // the megabyte the container check reads.
        let mut thin = vec![0x1a, 0x45, 0xdf, 0xa3];
        thin.extend((0..1u32 << 20).map(|i| (i.wrapping_mul(31) % 251) as u8));
        let (slow, thin) = seeded(
            data.path(),
            "Film.2020.1080p.WEB.mkv",
            &thin,
            Some(48 << 10),
        );
        let (fast, light) = seeded(
            data.path(),
            "Film.2020.720p.WEB.mkv",
            &std::fs::read(fixture).unwrap(),
            None,
        );
        let config = Config {
            peers: vec![slow.listen_addr().unwrap(), fast.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let candidates = vec![
            Candidate::new("Film 2020 1080p WEB-DL", thin, Default::default()),
            Candidate::new("Film 2020 720p WEB", light, Default::default()),
        ];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let started = Instant::now();
        let chosen = choose(
            &candidates,
            &recommended(&[500, 300]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| steps.push(step),
        );
        let waited = started.elapsed();
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}, after {steps:?}");
        };
        // Waited out, the first would have been found readable after 20 s
        // and played.
        assert_eq!(picked.index, 1, "{steps:?}");
        assert!(matches!(picked.verified, Verified::Readable { .. }));
        assert!(waited < Duration::from_secs(18), "it took {waited:?}");
        let at = |wanted: &Step| steps.iter().position(|s| s == wanted);
        let first = at(&Step::Measuring(0)).expect("the first was read");
        let second = at(&Step::Measuring(1)).expect("the second was read beside it");
        assert!(first < second, "{steps:?}");
        // The late one kept up with its bitrate: it was never called slow.
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::Measured(0, Verified::Slow { .. }))),
            "{steps:?}"
        );
        // Its row is told what became of it: it was still being read when
        // the other played, and nothing was found wrong with it.
        assert_eq!(steps.last(), Some(&Step::Passed(0)), "{steps:?}");
    }

    /// A list whose first releases are all dead: the next ones are asked
    /// as soon as a healthy torrent would have answered, not a wave later,
    /// and a release given up as silent is reported once.
    #[test]
    fn a_dead_top_of_the_list_is_passed_in_one_settle() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let data = tempfile::tempdir().unwrap();
        let (seeder, alive) = seeded(
            data.path(),
            "Film.2020.720p.WEB.mkv",
            &std::fs::read(fixture).unwrap(),
            None,
        );
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        // Accepts and never replies, as a tracker site that hangs does.
        let silent = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut candidates: Vec<Candidate> = (0..WIDTH)
            .map(|i| {
                let hangs = Locator::Torrent(format!(
                    "http://{}/film-{i}.torrent",
                    silent.local_addr().unwrap()
                ));
                Candidate::new(
                    format!("Film 2020 1080p WEB-DL {i}"),
                    hangs,
                    Default::default(),
                )
            })
            .collect();
        candidates.push(Candidate::new(
            "Film 2020 720p WEB",
            alive,
            Default::default(),
        ));
        // The dead ones rank a little above the living one: none is worth
        // more than the time a healthy torrent takes.
        let mut scores: Vec<i64> = (0..WIDTH as i64).map(|i| 320 - i).collect();
        scores.push(300);
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let started = Instant::now();
        let mut asked_all = None;
        let chosen = choose(
            &candidates,
            &recommended(&scores),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| {
                if step == Step::Asking(WIDTH + 1) && asked_all.is_none() {
                    asked_all = Some(started.elapsed());
                }
            },
        );
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}");
        };
        assert_eq!(picked.index, WIDTH);
        let asked_all = asked_all.expect("the living one was asked");
        assert!(
            asked_all >= Duration::from_millis(SETTLE_MS)
                && asked_all < Duration::from_millis(WAVE_MS - 500),
            "asked after {asked_all:?}"
        );

        // A release given up as silent whose torrent fails after all is
        // not reported a second time.
        let (engine, _cache) = torrents::session(&config, &device, 2048).unwrap();
        let engine = Arc::new(engine);
        let mut race = Race::start(
            &engine,
            &[(0, 300)],
            &candidates,
            &film(),
            None,
            &http,
            &config,
            &Cancel::new(),
        );
        race.asked
            .push(Asked::Over(Some("no answer in 20 s".into())));
        assert_eq!(race.failures().len(), 1);
        race.send.send((0, Err("timed out".into()))).unwrap();
        race.advance();
        assert!(race.failures().is_empty());
        drop(race);
        stop(engine);
    }

    /// The best release answers, but its swarm sends a fraction of what the
    /// file needs to play. A lighter release that keeps up plays instead,
    /// and when there is no other, the slow one plays, marked as slow.
    #[test]
    fn play_gives_up_a_release_too_slow_for_its_bitrate() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let data = tempfile::tempdir().unwrap();
        // 12 MiB for a film of one minute: 1.6 Mbit/s, from a seeder that
        // uploads 0.4 Mbit/s.
        let mut heavy = vec![0x1a, 0x45, 0xdf, 0xa3];
        heavy.extend((0..12u32 << 20).map(|i| (i.wrapping_mul(31) % 251) as u8));
        let (slow, heavy) = seeded(
            data.path(),
            "Film.2020.2160p.WEB.mkv",
            &heavy,
            Some(48 << 10),
        );
        let (fast, light) = seeded(
            data.path(),
            "Film.2020.720p.WEB.mkv",
            &std::fs::read(fixture).unwrap(),
            None,
        );
        let config = Config {
            peers: vec![slow.listen_addr().unwrap(), fast.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let candidates = vec![
            Candidate::new("Film 2020 2160p WEB-DL", heavy, Default::default()),
            Candidate::new("Film 2020 720p WEB", light, Default::default()),
        ];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let chosen = choose(
            &candidates,
            &recommended(&[500, 300]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| steps.push(step),
        );
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}, after {steps:?}");
        };
        assert_eq!(picked.index, 1, "{steps:?}");
        assert!(matches!(picked.verified, Verified::Readable { .. }));
        // The heavy one was read first, and it was never found readable.
        assert_eq!(steps.get(1), Some(&Step::Measuring(0)), "{steps:?}");
        for step in &steps {
            if let Step::Measured(0, verdict) = step {
                assert!(matches!(verdict, Verified::Slow { .. }), "{steps:?}");
            }
        }
        // The light one did not wait for the heavy one's verdict: its start
        // was read beside it as soon as the heavy one lagged or stayed
        // silent.
        let at = |wanted: &dyn Fn(&Step) -> bool| steps.iter().position(wanted);
        let light = at(&|s| *s == Step::Measuring(1)).expect("the light one was read");
        if let Some(verdict) = at(&|s| matches!(s, Step::Measured(0, _))) {
            assert!(light < verdict, "{steps:?}");
        }

        // Alone, a slow one still plays: slow beats nothing, and the viewer
        // is told how slow. Another copy with a seeder of its own, which
        // owes nothing to the engine above, and may need a second try to
        // connect.
        let mut other = vec![0x1a, 0x45, 0xdf, 0xa3];
        other.extend((0..12u32 << 20).map(|i| (i.wrapping_mul(37) % 251) as u8));
        let (alone, other) = seeded(
            data.path(),
            "Film.2020.2160p.BluRay.mkv",
            &other,
            Some(110 << 10),
        );
        let config = Config {
            peers: vec![alone.listen_addr().unwrap()],
            ..config.clone()
        };
        let fetch = Fetch {
            config: &config,
            patient: true,
            ..fetch
        };
        let candidates = [Candidate::new(
            "Film 2020 2160p BluRay",
            other,
            Default::default(),
        )];
        let chosen = choose(
            &candidates,
            &recommended(&[500]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |_| {},
        );
        let Chosen::Play(picked) = chosen else {
            panic!("{chosen:?}");
        };
        let Verified::Slow {
            rate_bps,
            needed_bps,
        } = picked.verified
        else {
            panic!("{:?}", picked.verified);
        };
        assert_eq!(needed_bps / 100_000, 16, "1.6 Mbit/s");
        assert!(rate_bps < needed_bps * 3 / 4, "{rate_bps} of {needed_bps}");

        // One that sends a tenth of what the file needs is no start at all:
        // nothing plays, and the page says how far off the best was.
        let mut crawl = vec![0x1a, 0x45, 0xdf, 0xa3];
        crawl.extend((0..12u32 << 20).map(|i| (i.wrapping_mul(41) % 251) as u8));
        let (crawling, crawl) = seeded(
            data.path(),
            "Film.2020.2160p.WEB.mkv",
            &crawl,
            Some(20 << 10),
        );
        let config = Config {
            peers: vec![crawling.listen_addr().unwrap()],
            ..config.clone()
        };
        let fetch = Fetch {
            config: &config,
            ..fetch
        };
        let candidates = [Candidate::new(
            "Film 2020 2160p WEB",
            crawl,
            Default::default(),
        )];
        let chosen = choose(
            &candidates,
            &recommended(&[500]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |_| {},
        );
        let Chosen::TooSlow(why) = chosen else {
            panic!("{chosen:?}");
        };
        assert!(
            why.starts_with("1 of the 1 best sources of this film answered, but none sends fast")
                && why.contains("of the 1.7 Mbit/s it needs"),
            "{why}"
        );
    }

    /// A lone seeder trickles for its first seconds and sends well after
    /// them. Nothing else answers, so the start that was far too slow is
    /// read once more, and it plays: the page does not say that nothing is
    /// fast enough while a source that plays sits in its list.
    #[test]
    fn a_start_that_trickled_is_read_once_more() {
        let data = tempfile::tempdir().unwrap();
        // 12 MiB for a film of one minute: 1.6 Mbit/s, from a seeder that
        // uploads a tenth of it until the first verdict is in.
        let mut content = vec![0x1a, 0x45, 0xdf, 0xa3];
        content.extend((0..12u32 << 20).map(|i| (i.wrapping_mul(43) % 251) as u8));
        let (seeder, locator) = seeded(
            data.path(),
            "Film.2020.1080p.WEB.mkv",
            &content,
            Some(20 << 10),
        );
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let candidates = [Candidate::new(
            "Film 2020 1080p WEB",
            locator,
            Default::default(),
        )];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let chosen = choose(
            &candidates,
            &recommended(&[500]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| {
                if matches!(step, Step::Measured(0, Verified::Slow { .. })) {
                    seeder.set_upload_limit(None);
                }
                steps.push(step);
            },
        );
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}, after {steps:?}");
        };
        assert!(
            matches!(picked.verified, Verified::Readable { .. }),
            "{steps:?}"
        );
        // Read, found far too slow, read once more, and found readable.
        let told: Vec<&Step> = steps
            .iter()
            .filter(|s| !matches!(s, Step::Asking(_)))
            .collect();
        assert_eq!(told.len(), 4, "{steps:?}");
        assert_eq!(*told[0], Step::Measuring(0));
        assert!(matches!(told[1], Step::Measured(0, Verified::Slow { .. })));
        assert_eq!(*told[2], Step::Measuring(0));
        assert!(matches!(
            told[3],
            Step::Measured(0, Verified::Readable { .. })
        ));
    }

    /// Play hands its engine to the player. The one that read the chosen
    /// start goes on with it, still reading ahead, and the player reads
    /// the file through it. An engine left for another torrent stops when
    /// the player asks for its own, and one that nobody takes stops by
    /// itself: either way the cache is free for the next engine.
    #[test]
    fn the_engine_that_chose_a_source_plays_it() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let content = std::fs::read(fixture).unwrap();
        let data = tempfile::tempdir().unwrap();
        let (seeder, torrent) = seeded(data.path(), "Film.2020.720p.WEB.mkv", &content, None);
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let candidates = vec![Candidate::new(
            "Film 2020 720p WEB",
            torrent,
            Default::default(),
        )];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let play = || {
            let chosen = choose_to_play(
                &candidates,
                &recommended(&[500]),
                &film(),
                None,
                &fetch,
                &Cancel::new(),
                None,
                &mut |_| {},
            );
            let Chosen::Play(picked) = chosen else {
                panic!("nothing played: {chosen:?}");
            };
            picked
        };
        let folder = config.folder();
        let in_use = || Cache::usage_at(&folder).unwrap().1;

        let picked = play();
        let hash = picked.metainfo.info_hash.clone();
        assert!(in_use() > 0, "the engine that chose it is running");
        let running = take_over(&folder, &hash).expect("the engine was left for the player");
        assert!(running.keep.is_some(), "it is still reading ahead");
        let opened = torrents::open_on(
            Some(running),
            &picked.metainfo.bytes,
            picked.file,
            &config,
            &device,
            2048,
            &Cancel::new(),
        )
        .unwrap();
        let mut source = opened.source;
        let mut read = vec![0; content.len()];
        source.reader.read_exact(&mut read).unwrap();
        assert!(read == content, "the player reads the file through it");
        drop(source);
        // It is taken once, and it is the player's to stop.
        assert!(take_over(&folder, &hash).is_none());
        assert!(in_use() > 0);
        drop(opened.engine);
        all_ended(&folder);

        // A player that opens another torrent gets no engine, and the one
        // that was left has stopped before it opens its own.
        play();
        assert!(in_use() > 0);
        assert!(take_over(&folder, &"0".repeat(40)).is_none());
        assert!(take_over(&folder, &hash).is_none());
        all_ended(&folder);

        // Nobody comes for it: it stops by itself.
        play();
        assert!(in_use() > 0);
        std::thread::sleep(HANDOVER_FOR + Duration::from_secs(1));
        assert!(take_over(&folder, &hash).is_none());
        all_ended(&folder);

        // The same release is opened again while its engine is still
        // left, as when the viewer adds it from the list a moment after
        // Play chose it. The one that was left stops before the check
        // opens its own, so two engines never write the same entry: it is
        // not there to be taken once the check is done, long before it
        // would have stopped by itself.
        let picked = play();
        assert!(in_use() > 0);
        let cancel = Cancel::new();
        let checked = verify(
            &picked.metainfo,
            picked.file,
            None,
            &config,
            &device,
            2048,
            &cancel,
        );
        assert!(matches!(checked, Verified::Readable { .. }), "{checked:?}");
        assert!(take_over(&folder, &hash).is_none());
        all_ended(&folder);

        // A release the viewer chose to play hands its engine on as one
        // Play chose does, and the player reads the file through it.
        let checked = verify_to_play(
            &picked.metainfo,
            picked.file,
            None,
            &config,
            &device,
            2048,
            &cancel,
            None,
        );
        assert!(matches!(checked, Verified::Readable { .. }), "{checked:?}");
        let running = take_over(&folder, &hash).expect("its engine was left for the player");
        let opened = torrents::open_on(
            Some(running),
            &picked.metainfo.bytes,
            picked.file,
            &config,
            &device,
            2048,
            &cancel,
        )
        .unwrap();
        let mut source = opened.source;
        let mut read = vec![0; content.len()];
        source.reader.read_exact(&mut read).unwrap();
        assert!(read == content);
        drop(source);
        drop(opened.engine);
        all_ended(&folder);
    }

    /// An engine is stopped while pieces of a file are arriving, and the
    /// next one opens the same cache entry at once, as a preparation does
    /// that gives way to playback. Nothing of the first writes after it
    /// has stopped: the second reads the whole file, byte for byte.
    #[test]
    fn an_engine_stopped_while_pieces_arrive_leaves_the_cache_sound() {
        let data = tempfile::tempdir().unwrap();
        let mut content = vec![0x1a, 0x45, 0xdf, 0xa3];
        content.extend((0..6u32 << 20).map(|i| (i.wrapping_mul(29) % 251) as u8));
        // Slow enough that the first engine is stopped in the middle.
        let (seeder, torrent) = seeded(
            data.path(),
            "Film.2020.1080p.WEB.mkv",
            &content,
            Some(2 << 20),
        );
        let Locator::File(torrent) = torrent else {
            unreachable!()
        };
        let metainfo = std::fs::read(torrent).unwrap();
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let open = || torrents::open(&metainfo, 0, &config, &device, 2048, &Cancel::new()).unwrap();
        for stopped_after in [1usize << 20, 3 << 20] {
            let first = open();
            let mut source = first.source;
            let mut part = vec![0; stopped_after];
            source.reader.read_exact(&mut part).unwrap();
            assert!(part == content[..stopped_after]);
            // Its read-ahead is still arriving.
            drop(source);
            drop(first.engine);
        }
        let second = open();
        let mut source = second.source;
        let mut read = vec![0; content.len()];
        source.reader.read_exact(&mut read).unwrap();
        assert!(read == content, "the file read after two stopped engines");
        drop(source);
        drop(second.engine);
        all_ended(&config.folder());
    }

    /// A release that answers is read while a better-ranked one that stays
    /// silent is still given its time, and plays the moment that time is
    /// over: the dead first choice costs its wait, and not the read on top.
    #[test]
    fn a_release_that_answered_is_read_while_a_better_one_is_waited_for() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let data = tempfile::tempdir().unwrap();
        let (seeder, alive) = seeded(
            data.path(),
            "Film.2020.720p.WEB.mkv",
            &std::fs::read(fixture).unwrap(),
            // Slowed, so that reading its start takes a couple of seconds.
            Some(96 << 10),
        );
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        // Accepts and never replies, as a tracker site that hangs does.
        let silent = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let hangs = Locator::Torrent(format!(
            "http://{}/film.torrent",
            silent.local_addr().unwrap()
        ));
        let candidates = vec![
            Candidate::new("Film 2020 1080p WEB-DL", hangs, Default::default()),
            Candidate::new("Film 2020 720p WEB", alive, Default::default()),
        ];
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let started = Instant::now();
        let chosen = choose(
            &candidates,
            // The first is clearly better, and gets the longer wait.
            &recommended(&[400, 300]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| steps.push((started.elapsed(), step)),
        );
        let waited = started.elapsed();
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}, after {steps:?}");
        };
        assert_eq!(picked.index, 1, "{steps:?}");
        let grace = Duration::from_millis(GRACE_MS);
        assert!(
            waited + Duration::from_millis(200) >= grace,
            "the better release had its time: {waited:?}"
        );
        assert!(
            waited < grace + Duration::from_millis(700),
            "it played {waited:?} after the start, {steps:?}"
        );
        // The viewer hears of the read when its turn has come.
        let told = steps
            .iter()
            .find(|(_, step)| *step == Step::Measuring(1))
            .map(|(at, _)| *at)
            .expect("its read was told");
        assert!(told + Duration::from_millis(200) >= grace, "{steps:?}");
        drop(seeder);
    }

    /// A saved source that nobody sends any more gives way within seconds
    /// of Play, and another release plays: the player's read is interrupted
    /// with a reason the title page answers by choosing again, and the
    /// engine that reads the other release is the one that plays it. From
    /// the press to the other release being read takes well under the
    /// fifteen seconds the dead one alone used to be waited for.
    #[test]
    fn a_saved_source_nobody_sends_gives_way_and_another_plays() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let content = std::fs::read(fixture).unwrap();
        let data = tempfile::tempdir().unwrap();
        let (seeder, torrent) = seeded(data.path(), "Film.2020.720p.WEB.mkv", &content, None);
        let (living, other) = seeded(data.path(), "Film.2020.1080p.WEB.mkv", &content, None);
        let Locator::File(torrent) = torrent else {
            unreachable!()
        };
        let metainfo = std::fs::read(torrent).unwrap();
        // Its only peer has left.
        let gone = seeder.listen_addr().unwrap();
        drop(seeder);
        let config = Config {
            peers: vec![gone, living.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let started = Instant::now();
        let opened = torrents::open(&metainfo, 0, &config, &device, 2048, &Cancel::new()).unwrap();
        let watch = watch_start(
            opened.transfer,
            opened.interrupt,
            Some(60),
            None,
            Arc::default(),
        );
        // What the player does first.
        let mut source = opened.source;
        let mut head = [0; 4096];
        let read = source.reader.read(&mut head);
        let waited = started.elapsed();
        assert!(read.is_err(), "the read is interrupted: {read:?}");
        let why = watch.finish().expect("the source is given up");
        assert!(gave_up(&why), "{why}");
        assert_eq!(plain(&why), "nobody is sharing it right now");
        // No peer has it: it is given up as soon as that is plain, not
        // after the longer wait a silent peer is given.
        let nobody = Duration::from_millis(START_NOBODY_MS);
        assert!(
            waited + Duration::from_secs(1) >= nobody
                && waited < Duration::from_millis(START_SILENCE_MS - 1_000),
            "given up {waited:?} after the press"
        );
        drop(source);
        drop(opened.engine);

        // What the title page does next: it chooses among the other
        // releases, and the engine that read the chosen start plays it.
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let candidates = [Candidate::new(
            "Film 2020 1080p WEB",
            other,
            Default::default(),
        )];
        let chosen = choose_to_play(
            &candidates,
            &recommended(&[500]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            None,
            &mut |_| {},
        );
        let Chosen::Play(picked) = chosen else {
            panic!("nothing played: {chosen:?}");
        };
        let running = take_over(&config.folder(), &picked.metainfo.info_hash)
            .expect("the engine was left for the player");
        let opened = torrents::open_on(
            Some(running),
            &picked.metainfo.bytes,
            picked.file,
            &config,
            &device,
            2048,
            &Cancel::new(),
        )
        .unwrap();
        let mut source = opened.source;
        let mut read = vec![0; content.len()];
        source.reader.read_exact(&mut read).unwrap();
        let playing = started.elapsed();
        assert!(read == content, "the other release is read whole");
        assert!(
            playing < Duration::from_secs(13),
            "the other release played {playing:?} after the press"
        );
        drop(source);
        drop(opened.engine);
        drop(living);
    }

    /// A source that played from what was saved is watched until its engine
    /// is first needed. When the saved part runs out and nothing comes, it is
    /// given up like one that never started, instead of buffering forever.
    #[test]
    fn a_source_that_runs_out_of_what_was_saved_is_given_up() {
        use std::sync::atomic::AtomicU64;
        const SILENT: Duration = Duration::from_millis(600);
        /// Watch a player that waits for data all along, if `starving`. The
        /// engine sends its first byte after `sends`.
        fn watched(starving: bool, held: bool, sends: Option<Duration>) -> Option<String> {
            let done = Arc::new(AtomicBool::new(false));
            let received = Arc::new(AtomicU64::new(7));
            let ended = {
                let (done, received) = (done.clone(), received.clone());
                std::thread::spawn(move || {
                    if let Some(after) = sends {
                        std::thread::sleep(after);
                        received.store(8, Ordering::Release);
                    }
                    std::thread::sleep(SILENT * 3);
                    done.store(true, Ordering::Release);
                })
            };
            let transfer = move |_| torflix_torrent::Transfer {
                source: "Torrent",
                host: None,
                verified: 5,
                size: 10,
                rate: 0.,
                received: received.load(Ordering::Acquire),
                peers: Some(1),
                waiting: Some(Duration::from_secs(9)),
                cache: String::new(),
                starving,
            };
            let why = watch_saved(&transfer, 7, SILENT, &AtomicBool::new(held), &done);
            ended.join().unwrap();
            why
        }
        let why = watched(true, false, None).expect("the source is given up");
        assert!(gave_up(&why), "{why}");
        // It only reads ahead: there is still something to play.
        assert_eq!(watched(false, false, None), None);
        // The viewer paused, or is changing the source.
        assert_eq!(watched(true, true, None), None);
        // Somebody sends after all.
        assert_eq!(watched(true, false, Some(SILENT / 3)), None);
    }

    /// A saved source whose peer is connected and says nothing is not taken
    /// for one nobody is there for. It is given the seven seconds of a
    /// silent swarm, not the four of an empty one: a peer that has just
    /// been connected may still send. The peer here is a socket that
    /// answers the handshake and then keeps quiet.
    #[test]
    fn a_saved_source_whose_peer_says_nothing_is_given_longer() {
        use std::io::Write;
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let content = std::fs::read(fixture).unwrap();
        let data = tempfile::tempdir().unwrap();
        let (seeder, torrent) = seeded(data.path(), "Film.2020.720p.WEB.mkv", &content, None);
        let Locator::File(torrent) = torrent else {
            unreachable!()
        };
        let metainfo = std::fs::read(torrent).unwrap();
        drop(seeder);
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mute = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let over = Arc::new(AtomicBool::new(false));
        let shook = Arc::new(AtomicBool::new(false));
        let peer = {
            let (over, shook) = (over.clone(), shook.clone());
            std::thread::spawn(move || {
                // Every connection is kept open, and silent, to the end.
                let mut held = Vec::new();
                while !over.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    // The handshake: the protocol's name, eight reserved
                    // bytes, the torrent's hash and the peer's own name.
                    let mut hello = [0u8; 68];
                    if stream.read_exact(&mut hello).is_err() {
                        continue;
                    }
                    hello[20..28].fill(0);
                    hello[48..].copy_from_slice(b"-TF0001-mutemutemute");
                    if stream.write_all(&hello).is_ok() {
                        shook.store(true, Ordering::Release);
                        held.push(stream);
                    }
                }
            })
        };
        let config = Config {
            peers: vec![mute],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let started = Instant::now();
        let opened = torrents::open(&metainfo, 0, &config, &device, 2048, &Cancel::new()).unwrap();
        let watch = watch_start(
            opened.transfer,
            opened.interrupt,
            Some(60),
            None,
            Arc::default(),
        );
        let mut source = opened.source;
        let read = source.reader.read(&mut [0; 4096]);
        let waited = started.elapsed();
        assert!(read.is_err(), "the read is interrupted: {read:?}");
        let why = watch.finish().expect("the source is given up");
        assert!(gave_up(&why), "{why}");
        assert!(shook.load(Ordering::Acquire), "the peer was connected");
        assert!(
            waited + Duration::from_secs(1) >= Duration::from_millis(START_SILENCE_MS)
                && waited < Duration::from_secs(9),
            "given up {waited:?} after the press"
        );
        over.store(true, Ordering::Release);
        peer.join().unwrap();
        drop(source);
        drop(opened.engine);
    }

    /// A saved source that sends a trickle of what its file plays at gives
    /// way while the viewer waits, about ten seconds after its first byte
    /// and not twenty: with real engines, over a seeder slowed to a
    /// fraction of the bitrate.
    #[test]
    fn a_saved_source_far_too_slow_gives_way_sooner() {
        use torflix_core::policy::availability::{START_EARLY_MS, START_JUDGE_MS};
        let data = tempfile::tempdir().unwrap();
        // 6 MiB for a film of ten seconds: 5 Mbit/s, from a seeder that
        // uploads 0.2 Mbit/s, in pieces of 1 MiB so that the player's read
        // waits for its first one all the while.
        let mut heavy = vec![0x1a, 0x45, 0xdf, 0xa3];
        heavy.extend((0..6u32 << 20).map(|i| (i.wrapping_mul(31) % 251) as u8));
        let seeds = data.path().join("seeds");
        std::fs::create_dir_all(&seeds).unwrap();
        let file = seeds.join("Film.2020.1080p.WEB.mkv");
        std::fs::write(&file, &heavy).unwrap();
        let slow = Engine::new(
            &seeds,
            Some((std::net::Ipv4Addr::LOCALHOST, 0).into()),
            std::num::NonZeroU32::new(24 << 10),
        )
        .unwrap();
        let metainfo = slow.seed_pieces(&file, Some(1 << 20)).unwrap();
        let config = Config {
            peers: vec![slow.listen_addr().unwrap()],
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let started = Instant::now();
        let opened = torrents::open(&metainfo, 0, &config, &device, 2048, &Cancel::new()).unwrap();
        let watch = watch_start(
            opened.transfer,
            opened.interrupt,
            Some(10),
            None,
            Arc::default(),
        );
        // What the player does first.
        let mut source = opened.source;
        let mut head = [0; 4096];
        let read = source.reader.read(&mut head);
        let waited = started.elapsed();
        assert!(read.is_err(), "the read is interrupted: {read:?}");
        let why = watch.finish().expect("the source is given up");
        assert!(why.starts_with(TOO_SLOW), "{why}");
        assert!(gave_up(&why), "{why}");
        assert!(
            waited + Duration::from_secs(1) >= Duration::from_millis(START_EARLY_MS)
                && waited < Duration::from_millis(START_JUDGE_MS - 3_000),
            "given up {waited:?} after the press"
        );
        drop(source);
        drop(opened.engine);
        drop(slow);
    }

    /// Every release answers and none sends anything: Play ends with what
    /// happened in plain words and what to do next, and each release is
    /// marked for the list as having sent nothing. The reads run side by
    /// side, so three dead releases do not cost three waits in a row.
    #[test]
    fn play_says_so_when_every_release_stays_silent() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let content = std::fs::read(fixture).unwrap();
        let data = tempfile::tempdir().unwrap();
        let mut candidates = Vec::new();
        let mut gone = Vec::new();
        for name in [
            "Film.2020.2160p.WEB.mkv",
            "Film.2020.1080p.WEB.mkv",
            "Film.2020.720p.WEB.mkv",
        ] {
            let (seeder, torrent) = seeded(data.path(), name, &content, None);
            // Its only peer has left.
            gone.push(seeder.listen_addr().unwrap());
            drop(seeder);
            candidates.push(Candidate::new(
                name.trim_end_matches(".mkv").replace('.', " "),
                torrent,
                Default::default(),
            ));
        }
        let config = Config {
            peers: gone,
            cache: Some(data.path().join("media")),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let http = Arc::new(Http::new(None).unwrap());
        let fetch = Fetch {
            http: &http,
            config: &config,
            device: &device,
            limit: 2048,
            patient: false,
        };
        let mut steps = Vec::new();
        let started = Instant::now();
        let chosen = choose(
            &candidates,
            &recommended(&[500, 400, 300]),
            &film(),
            None,
            &fetch,
            &Cancel::new(),
            &mut |step| steps.push(step),
        );
        let waited = started.elapsed();
        let Chosen::Nothing(why) = chosen else {
            panic!("{chosen:?}, after {steps:?}");
        };
        assert_eq!(
            why,
            "3 of the 3 best sources of this film answered, but none sent any video. Try again \
             later, or choose another source below."
        );
        for index in 0..3 {
            let sent_nothing = steps.iter().any(|step| match step {
                Step::Measured(i, Verified::Failed(why))
                | Step::Marked(i, Verified::Failed(why)) => {
                    *i == index && why.starts_with("no data in")
                }
                _ => false,
            });
            assert!(sent_nothing, "release {index}: {steps:?}");
        }
        // One silent read takes ten seconds. Three in a row would take
        // thirty.
        assert!(
            waited < Duration::from_secs(22),
            "three silent releases cost {waited:?}"
        );
    }
}
