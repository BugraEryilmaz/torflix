//! Finding, checking and adding sources for a catalog title, and opening a
//! saved source as the target of a quality switch. Everything here blocks:
//! run it on a worker.
//!
//! Torznab endpoints and feeds can carry keys in their URLs, so they live in
//! the OS credential store as one JSON secret, never in the database or the
//! logs. PeerTube instances and the Archive switch are device settings.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_core::policy::release::{Candidate, Locator, Preferences, Verified, Want};
use torflix_core::policy::torrent::{TorrentFile, choose_video, named_video};
use torflix_core::{DeviceSettings, ProfileSettings};
use torflix_player::Source;
use torflix_providers::Http;
use torflix_providers::matching::{EpisodeWant, episode_mismatch};
use torflix_providers::search::{Endpoint, FeedSource, Fetched, Request, Sources};
use torflix_store::{NewSource, NewTorrent};
use torflix_torrent::{Cache, Cancel, Engine, Metainfo};

use crate::Config;
use crate::platform::credentials::{Credentials, Storage};
use crate::torrents;

/// The credential that holds the viewer's Torznab endpoints and feeds.
pub const SECRET: &str = "sources";

/// Verification reads at most this much of the start of a file.
const VERIFY_BYTES: usize = 2 << 20;
/// Verification gives up after this long without the bytes it needs.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedEndpoint {
    pub label: String,
    pub url: String,
    #[serde(default)]
    pub key: Option<String>,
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
            .torznab
            .iter()
            .map(|e| Endpoint {
                label: e.label.clone(),
                url: e.url.clone(),
                key: e.key.clone(),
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
        episode: episode.and_then(|e| Some((e.season, e.number?))),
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
    let mut errors = Vec::new();
    for locator in &candidate.locators {
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        let found = match locator {
            Locator::Magnet(link) => torrents::resolve(link, config, device, cancel),
            Locator::File(path) => torrents::resolve(path, config, device, cancel),
            Locator::Torrent(url) => match torflix_providers::search::fetch_torrent(http, url) {
                Ok(Fetched::Torrent(bytes)) => torrents::read(&bytes, config, device),
                Ok(Fetched::Magnet(link)) => torrents::resolve(&link, config, device, cancel),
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
/// as another show's or another episode's title. Otherwise it is not this
/// episode's release, and the error says why.
pub fn video_for(
    candidate: &Candidate,
    files: &[TorrentFile],
    title: &CatalogTitle,
    episode: Option<&CatalogEpisode>,
) -> Result<Option<usize>, String> {
    let number = episode.and_then(|e| Some((e.season, e.number?)));
    let chosen =
        named_video(files, candidate.file.as_deref()).or_else(|| choose_video(files, number));
    let (true, Some(episode), Some(number)) = (candidate.pack, episode, number) else {
        return Ok(chosen);
    };
    let label = format!("S{:02}E{:02}", number.0, number.1);
    let Some(file) = chosen else {
        return Err(format!("The season pack holds no file named {label}"));
    };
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
            "The season pack's {label} is not this episode: {why}"
        )),
    }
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

/// Read the start of file `file` through the engine and check it is the
/// container its name says. Measures the rate while reading.
pub fn verify(
    metainfo: &Metainfo,
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Verified {
    match verify_inner(metainfo, file, config, device, limit, cancel) {
        Ok(rate_bps) => Verified::Readable { rate_bps },
        Err(why) => Verified::Failed(why),
    }
}

fn verify_inner(
    metainfo: &Metainfo,
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Result<u64, String> {
    let torrents::Streaming {
        stream,
        engine: _engine,
        cache: _cache,
        ..
    } = torrents::open_stream(&metainfo.bytes, file, config, device, limit, cancel)?;
    let name = stream.name.clone();
    let interrupt = stream.interrupt();
    let done = Arc::new(AtomicBool::new(false));
    let watchdog = {
        let done = done.clone();
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            while !done.load(Ordering::Acquire) {
                if started.elapsed() >= VERIFY_TIMEOUT || cancel.is_cancelled() {
                    interrupt();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let started = Instant::now();
    let mut reader = stream.into_reader();
    let wanted = VERIFY_BYTES.min(metainfo.files[file].size as usize);
    let mut head = vec![0; wanted];
    let mut read = 0;
    let result = loop {
        if read >= wanted {
            break Ok(());
        }
        match reader.read(&mut head[read..]) {
            Ok(0) => break Ok(()),
            Ok(n) => read += n,
            Err(e) => {
                break Err(if cancel.is_cancelled() {
                    "Cancelled".to_owned()
                } else if started.elapsed() >= VERIFY_TIMEOUT {
                    format!(
                        "no data in {} s: peers or the web seed did not send it",
                        VERIFY_TIMEOUT.as_secs()
                    )
                } else {
                    e.to_string()
                });
            }
        }
    };
    done.store(true, Ordering::Release);
    let _ = watchdog.join();
    result?;
    container_ok(&name, &head[..read])?;
    let seconds = started.elapsed().as_secs_f64().max(0.001);
    Ok((read as f64 * 8. / seconds) as u64)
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
            Some(Verified::Readable { rate_bps }) => Some((torflix_store::now_ms(), *rate_bps)),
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
        let verified = verify(&metainfo, file, &config, &device, 2048, &cancel);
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
            status: Box::new(|_| String::new()),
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
            }],
            feeds: vec![SavedFeed {
                label: "Blender".into(),
                url: "https://video.blender.org/feeds/videos.xml".into(),
            }],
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
        };
        assert_eq!(work_title(&title, Some(&episode)), "Show S01E02 · Lies");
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
        // Listed as a pack, but the episode is not in it.
        let error = video(&files(&["Bosch.S04E02.1080p.mkv"])).unwrap_err();
        assert!(error.contains("no file named S04E01"), "{error}");
        // Another show's season 4, with its own first episode.
        let error = video(&files(&["Bosch.Legacy.S04E01.1080p.mkv"])).unwrap_err();
        assert!(error.contains("different show"), "{error}");
        let error = video(&files(&["S04E01 - The Smugglers.mkv"])).unwrap_err();
        assert!(error.contains("different episode title"), "{error}");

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
}
