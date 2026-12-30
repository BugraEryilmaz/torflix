//! Torrent work for the app: resolving an import, choosing what to save and
//! opening a saved torrent title for playback. Each job runs its own engine,
//! which stops when the job ends, so nothing transfers between jobs or
//! after quitting.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use torflix_core::DeviceSettings;
use torflix_core::policy::torrent::{default_video, provisional_title, sidecars, videos};
use torflix_media::Source;
use torflix_store::NewTorrent;
use torflix_torrent::{Cache, Cancel, Cancelled, Engine, Limits, Metainfo, free_space};

use crate::Config;
use crate::platform::redact::Sensitive;

pub const NOT_ALLOWED: &str = "Allow torrent transfers first: peers see this computer's \
                               address and receive uploads";

/// Subtitle sidecars may delay the start of playback by at most this long:
/// time enough for the ones that are saved or all but here. One that takes
/// longer is read on while the video plays.
const SIDECAR_BUDGET: Duration = Duration::from_millis(1500);
/// A sidecar read while the video plays is given up after this long.
const SIDECAR_LATE: Duration = Duration::from_secs(120);

pub fn limits(device: &DeviceSettings) -> Limits {
    Limits {
        download_bps: device.download_bps().and_then(NonZeroU32::new),
        upload_bps: device.upload_bps().and_then(NonZeroU32::new),
    }
}

/// A session for one job. Peers named on the command line keep it to
/// them. Otherwise trackers and the DHT find peers, which the viewer must
/// have allowed.
pub fn engine(config: &Config, device: &DeviceSettings) -> Result<Engine, String> {
    let folder = config.folder();
    let engine = if config.peers.is_empty() {
        if !device.torrents_allowed {
            return Err(NOT_ALLOWED.into());
        }
        Engine::public(&folder, limits(device))
    } else {
        Engine::new(&folder, None, limits(device).upload_bps)
    };
    engine.map_err(describe)
}

pub fn describe(error: anyhow::Error) -> String {
    if error.is::<Cancelled>() {
        "Cancelled".into()
    } else {
        format!("{error:#}")
    }
}

/// Resolve a magnet link or read a `.torrent` file. Blocks: run it on a worker.
pub fn resolve(
    input: &str,
    config: &Config,
    device: &DeviceSettings,
    cancel: &Cancel,
) -> Result<Metainfo, String> {
    resolve_on(&engine(config, device)?, input, config, cancel)
}

/// As [`resolve`], through an engine that may be resolving others at the
/// same time.
pub fn resolve_on(
    engine: &Engine,
    input: &str,
    config: &Config,
    cancel: &Cancel,
) -> Result<Metainfo, String> {
    let started = Instant::now();
    let metainfo = engine
        .resolve(input, config.peers.clone(), cancel)
        .map_err(describe)?;
    log::info!(
        "Resolved {} with {} files in {:.1} s",
        Sensitive(&metainfo.name),
        metainfo.files.len(),
        started.elapsed().as_secs_f64()
    );
    if default_video(&metainfo.files).is_none() {
        return Err("This torrent has no .mkv or .mp4 file".into());
    }
    Ok(metainfo)
}

/// The title an import starts with: the release name when the torrent has
/// one video, otherwise the chosen file's name.
pub fn suggested_title(metainfo: &Metainfo, file: usize) -> String {
    let single = videos(&metainfo.files).len() == 1;
    match metainfo.files.get(file) {
        Some(_) if single && !metainfo.name.is_empty() => provisional_title(&metainfo.name),
        Some(chosen) => provisional_title(&chosen.path),
        None => provisional_title(&metainfo.name),
    }
}

/// What the store saves for file `file` of `metainfo`.
pub fn chosen(metainfo: &Metainfo, file: usize) -> Option<NewTorrent> {
    let chosen = metainfo.files.get(file)?;
    Some(NewTorrent {
        info_hash: metainfo.info_hash.clone(),
        name: metainfo.name.clone(),
        metainfo: metainfo.bytes.clone(),
        file,
        path: chosen.path.clone(),
        size: chosen.size,
    })
}

/// Free space on the cache's volume, refused below the floor.
pub fn check_space(folder: &Path, floor: u64) -> Result<(), String> {
    let gb = |bytes: u64| bytes as f64 / 1e9;
    match free_space(folder) {
        Ok(free) if free < floor => Err(format!(
            "Only {:.1} GB is free on the cache drive, below the {:.1} GB floor in Settings. \
             Free some space or lower the floor.",
            gb(free),
            gb(floor)
        )),
        Ok(_) => Ok(()),
        Err(e) => {
            log::warn!("Cannot read free space: {e}");
            Ok(())
        }
    }
}

/// Parse `.torrent` bytes fetched from a provider.
#[cfg(any(test, feature = "testing"))]
pub fn read(bytes: &[u8], config: &Config, device: &DeviceSettings) -> Result<Metainfo, String> {
    read_on(&engine(config, device)?, bytes)
}

/// As [`read`], through an engine at hand.
pub fn read_on(engine: &Engine, bytes: &[u8]) -> Result<Metainfo, String> {
    if bytes.len() as u64 > torflix_torrent::METAINFO_MAX_BYTES {
        return Err("The torrent file is larger than 16 MiB".into());
    }
    let metainfo = engine.read(bytes).map_err(describe)?;
    if default_video(&metainfo.files).is_none() {
        return Err("This torrent has no .mkv or .mp4 file".into());
    }
    Ok(metainfo)
}

/// A stream of one file with the engine and cache it needs, which must
/// outlive every read.
pub struct Streaming {
    pub stream: torflix_torrent::Stream,
    pub files: Vec<torflix_torrent::TorrentFile>,
    pub engine: Engine,
    pub cache: Cache,
}

/// An engine and the cache it writes to. `limit` is the cache target in
/// MiB.
pub fn session(
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
) -> Result<(Engine, Cache), String> {
    let folder = config.folder();
    let target = limit
        .checked_mul(1 << 20)
        .ok_or("The cache limit is too large")?;
    // Trims what earlier sessions left, including after a crash.
    let cache = Cache::open(&folder, target).map_err(|e| e.to_string())?;
    check_space(&folder, device.free_space_floor_mib.saturating_mul(1 << 20))?;
    Ok((engine(config, device)?, cache))
}

/// Open file `file` of the saved `metainfo` as a stream. `limit` is the
/// cache target in MiB.
pub fn open_stream(
    metainfo: &[u8],
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Result<Streaming, String> {
    let (engine, cache) = session(config, device, limit)?;
    let running = Running {
        engine,
        cache,
        keep: None,
    };
    stream_on(running, metainfo, file, config, cancel)
}

/// A session that is running already, for a stream of a torrent it has.
/// `keep` is whatever keeps that torrent's peers at work, and is let go
/// once the stream exists.
pub struct Running {
    pub engine: Engine,
    pub cache: Cache,
    pub keep: Option<Box<dyn std::any::Any + Send>>,
}

/// Open file `file` of `metainfo` as a stream on a session at hand.
fn stream_on(
    running: Running,
    metainfo: &[u8],
    file: usize,
    config: &Config,
    cancel: &Cancel,
) -> Result<Streaming, String> {
    let Running {
        engine,
        cache,
        keep,
    } = running;
    let files = engine.read(metainfo).map_err(describe)?.files;
    let stream = engine
        .open_file(metainfo, file, config.peers.clone(), &cache, cancel)
        .map_err(describe)?;
    drop(keep);
    Ok(Streaming {
        stream,
        files,
        engine,
        cache,
    })
}

/// The player's view of a stream.
pub fn into_source(stream: torflix_torrent::Stream) -> Source {
    told_source(stream, Arc::default())
}

/// As [`into_source`]. `short` is set while the player says that playback
/// waits for data.
fn told_source(stream: torflix_torrent::Stream, short: Arc<AtomicBool>) -> Source {
    Source {
        name: stream.name.clone(),
        size: stream.size,
        status: {
            let transfer = stream.transfer();
            Box::new(move |starving| {
                short.store(starving, Ordering::Release);
                let now = transfer(starving);
                torflix_media::Progress {
                    detail: now.describe(),
                    summary: now.summary(),
                }
            })
        },
        interrupt: Box::new(stream.interrupt()),
        reader: Box::new(stream.into_reader()),
    }
}

/// A saved torrent title, ready for the player. The engine and cache must
/// outlive the player, which owns the stream until it closes.
pub struct Opened {
    pub source: Source,
    pub subtitles: Vec<PathBuf>,
    /// Subtitle sidecars that had not arrived when the video was ready.
    pub late: Option<LateSubtitles>,
    pub engine: Engine,
    pub cache: Cache,
    /// What the stream has received, for whoever watches its start. Whether
    /// playback waits for it is as the player said last.
    pub transfer: Box<dyn Fn(bool) -> torflix_torrent::Transfer + Send>,
    /// Ends the player's reads, so a source nobody sends can be given up.
    pub interrupt: Box<dyn Fn() + Send + Sync>,
}

/// Open file `file` of the saved `metainfo` and fetch its subtitle sidecars,
/// on a session of its own. `limit` is the cache target in MiB.
#[cfg(any(test, feature = "testing"))]
pub fn open(
    metainfo: &[u8],
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Result<Opened, String> {
    open_with(None, metainfo, file, config, device, limit, cancel)
}

/// Open file `file` of the saved `metainfo` and fetch its subtitle sidecars.
/// `limit` is the cache target in MiB. The session that just chose this
/// source goes on with it when it is still `running`: its peers are
/// connected and the start it read is checked, so the player has its first
/// frame seconds sooner than through a session that looks for the peers
/// again. See [`crate::sources::take_over`].
pub fn open_on(
    running: Option<Running>,
    metainfo: &[u8],
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Result<Opened, String> {
    open_with(running, metainfo, file, config, device, limit, cancel)
}

fn open_with(
    running: Option<Running>,
    metainfo: &[u8],
    file: usize,
    config: &Config,
    device: &DeviceSettings,
    limit: u64,
    cancel: &Cancel,
) -> Result<Opened, String> {
    // A running session that cannot open it has stopped by the time a new
    // one is tried: a start never fails for having been handed over.
    let taken = running.and_then(|running| {
        stream_on(running, metainfo, file, config, cancel)
            .inspect_err(|e| log::warn!("The session that chose this source cannot open it: {e}"))
            .ok()
    });
    let Streaming {
        stream,
        files,
        engine,
        cache,
    } = match taken {
        Some(streaming) => streaming,
        None => open_stream(metainfo, file, config, device, limit, cancel)?,
    };
    // The video does not wait for its subtitle files. Those that are here
    // go to the player with it, the others when they come.
    let started = Instant::now();
    let mut subtitles = Vec::new();
    let mut late = Vec::new();
    for sidecar in sidecars(&files, file) {
        if cancel.is_cancelled() {
            break;
        }
        let path = &files[sidecar.index].path;
        let left = SIDECAR_BUDGET.saturating_sub(started.elapsed());
        let read = (!left.is_zero()).then(|| {
            stream.sidecar(
                sidecar.index,
                path,
                sidecar.language.as_deref(),
                left,
                cancel,
            )
        });
        match read {
            Some(Ok(saved)) => subtitles.push(saved),
            // Refused for what it is, not for want of time.
            Some(Err(e)) if started.elapsed() < SIDECAR_BUDGET => {
                log::warn!("Cannot read a subtitle sidecar: {}", describe(e))
            }
            _ => late.push((sidecar.index, path.clone(), sidecar.language.clone())),
        }
    }
    let late = (!late.is_empty() && !cancel.is_cancelled()).then(|| LateSubtitles {
        beside: stream.beside(),
        files: late,
    });
    let short = Arc::<AtomicBool>::default();
    Ok(Opened {
        transfer: {
            let (transfer, short) = (stream.transfer(), short.clone());
            Box::new(move |starving| transfer(starving || short.load(Ordering::Acquire)))
        },
        interrupt: Box::new(stream.interrupt()),
        source: told_source(stream, short),
        subtitles,
        late,
        engine,
        cache,
    })
}

/// Subtitle sidecars that had not arrived when their video was ready to
/// start.
pub struct LateSubtitles {
    beside: torflix_torrent::Sidecars,
    /// The index, the path in the torrent and the language of each.
    files: Vec<(usize, String, Option<String>)>,
}

impl LateSubtitles {
    /// Read them in turn and hand each to `found` once it is saved, until
    /// all are read or `cancel` ends it. The engine must outlive this call.
    pub fn read(self, cancel: &Cancel, mut found: impl FnMut(PathBuf)) {
        for (index, path, language) in &self.files {
            let read = self
                .beside
                .sidecar(*index, path, language.as_deref(), SIDECAR_LATE, cancel);
            match read {
                Ok(saved) => found(saved),
                Err(_) if cancel.is_cancelled() => return,
                Err(e) => log::warn!("Cannot read a subtitle sidecar: {}", describe(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};
    use std::net::Ipv4Addr;

    use torflix_core::WorkKind;
    use torflix_core::policy::watch::{Checkpoint, Reason};
    use torflix_store::{Db, Imported};

    use super::*;

    fn fixture(dir: &Path, name: &str, len: usize) -> Vec<u8> {
        let bytes: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(dir.join(name), &bytes).unwrap();
        bytes
    }

    fn config(peers: Vec<std::net::SocketAddr>, cache: &Path) -> Config {
        Config {
            peers,
            cache: Some(cache.to_owned()),
            limit: None,
        }
    }

    #[test]
    fn public_transfers_wait_for_the_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let device = DeviceSettings::default();
        let error = engine(&config(Vec::new(), dir.path()), &device)
            .err()
            .unwrap();
        assert_eq!(error, NOT_ALLOWED);
        let peer = (Ipv4Addr::LOCALHOST, 1).into();
        assert!(engine(&config(vec![peer], dir.path()), &device).is_ok());
    }

    /// A public engine joins the DHT through its public bootstrap servers.
    #[test]
    #[ignore = "reaches the public DHT"]
    fn public_transfers_start_once_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = DeviceSettings {
            torrents_allowed: true,
            ..DeviceSettings::default()
        };
        assert!(engine(&config(Vec::new(), dir.path()), &allowed).is_ok());
    }

    #[test]
    fn the_floor_refuses_a_full_drive() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_space(dir.path(), 0).is_ok());
        let error = check_space(dir.path(), u64::MAX).unwrap_err();
        assert!(error.contains("below the"), "{error}");
    }

    #[test]
    fn titles_and_choices_come_from_the_metainfo() {
        let metainfo = Metainfo {
            info_hash: "a".repeat(40),
            name: "Night.Train.1959.1080p.BluRay".into(),
            files: vec![
                torflix_torrent::TorrentFile::new("Night.Train.1959.1080p.BluRay/sample.mkv", 10),
                torflix_torrent::TorrentFile::new("Night.Train.1959.1080p.BluRay/x.mkv", 900),
            ],
            bytes: vec![1, 2, 3],
        };
        assert_eq!(suggested_title(&metainfo, 1), "x");
        let saved = chosen(&metainfo, 1).unwrap();
        assert_eq!((saved.file, saved.size), (1, 900));
        assert!(chosen(&metainfo, 2).is_none());
        let single = Metainfo {
            files: vec![metainfo.files[1].clone()],
            ..metainfo
        };
        assert_eq!(suggested_title(&single, 0), "Night Train (1959)");
    }

    /// The stage's pass criterion without a display: import a torrent from a
    /// local peer, read before it is complete, seek, stop, restart from the
    /// database with the cache cleared, resume from the saved position and
    /// read again from the saved metainfo alone.
    #[test]
    fn an_imported_torrent_resumes_after_restart_with_the_cache_cleared() {
        let source = tempfile::tempdir().unwrap();
        let bytes = fixture(source.path(), "Coastline.2019.1080p.mkv", 6 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let metainfo = seeder
            .seed(&source.path().join("Coastline.2019.1080p.mkv"))
            .unwrap();
        let torrent = source.path().join("coastline.torrent");
        std::fs::write(&torrent, metainfo).unwrap();
        let peer = seeder.listen_addr().unwrap();

        let data = tempfile::tempdir().unwrap();
        let cache = data.path().join("media");
        let config = config(vec![peer], &cache);
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let database = data.path().join("torflix.db");
        let resolved =
            resolve(torrent.to_str().unwrap(), &config, &device, &Cancel::new()).unwrap();
        std::fs::remove_file(&torrent).unwrap();
        let file = default_video(&resolved.files).unwrap();
        let title = suggested_title(&resolved, file);
        assert_eq!(title, "Coastline (2019)");
        let (profile, work) = {
            let mut db = Db::open(&database).unwrap();
            db.transaction(|r| {
                let profile = r.create_profile("Ada")?.id;
                let imported = r.add_torrent(&chosen(&resolved, file).unwrap(), &title, true)?;
                let Imported::Added(work) = imported else {
                    panic!("new import")
                };
                // Importing it again finds the same title.
                let again = r.add_torrent(&chosen(&resolved, file).unwrap(), "Other", false)?;
                assert_eq!(again, Imported::Existing(work.clone()));
                Ok((profile, work))
            })
            .unwrap()
        };
        let WorkKind::Torrent {
            info_hash, file, ..
        } = work.kind.clone()
        else {
            panic!("a torrent work");
        };

        // First session: start before the download is complete, seek, stop.
        let opened = open(
            &resolved.bytes,
            file,
            &config,
            &device,
            2048,
            &Cancel::new(),
        )
        .unwrap();
        assert_eq!(opened.source.size, bytes.len() as u64);
        let mut reader = opened.source.reader;
        let mut head = vec![0; 4096];
        reader.read_exact(&mut head).unwrap();
        assert!(head == bytes[..4096]);
        reader.seek(SeekFrom::Start(5 << 20)).unwrap();
        reader.read_exact(&mut head).unwrap();
        assert!(head == bytes[5 << 20..(5 << 20) + 4096]);
        drop(reader);
        drop(opened.engine);
        {
            let mut db = Db::open(&database).unwrap();
            db.transaction(|r| {
                r.start_playback(profile, work.id)?;
                r.checkpoint(
                    profile,
                    work.id,
                    0,
                    &Checkpoint {
                        position_ms: 61_000,
                        duration_ms: Some(600_000),
                        completed: false,
                        reason: Reason::Stopped,
                    },
                )
            })
            .unwrap();
        }

        // Restart with the disposable cache gone.
        std::fs::remove_dir_all(&cache).unwrap();
        let mut db = Db::open(&database).unwrap();
        let (progress, saved) = db
            .transaction(|r| Ok((r.start_playback(profile, work.id)?, r.metainfo(&info_hash)?)))
            .unwrap();
        assert_eq!(progress.position_ms, 61_000);
        let opened = open(&saved, file, &config, &device, 2048, &Cancel::new()).unwrap();
        let mut reader = opened.source.reader;
        reader.seek(SeekFrom::Start(3 << 20)).unwrap();
        reader.read_exact(&mut head).unwrap();
        assert!(head == bytes[3 << 20..(3 << 20) + 4096]);
        drop(reader);
        drop(opened.engine);
        drop(seeder);
    }

    /// A subtitle file beside the video that has not arrived does not hold
    /// the start. The stream opens without it, and it is handed over when
    /// it comes.
    #[test]
    fn a_late_subtitle_file_does_not_hold_the_start() {
        let source = tempfile::tempdir().unwrap();
        let folder = source.path().join("Coastline.2019.1080p");
        std::fs::create_dir(&folder).unwrap();
        // Whichever of the two comes first in the torrent, the subtitle
        // file shares a piece with about 2 MiB of video.
        let video = fixture(&folder, "Coastline.2019.1080p.mkv", (8 << 20) - (100 << 10));
        let subtitle = b"1\n00:00:01,000 --> 00:00:02,000\nHello\n\n".repeat(40);
        std::fs::write(folder.join("Coastline.2019.1080p.en.srt"), &subtitle).unwrap();
        // This seeder needs five seconds for a piece.
        let seeder = Engine::new(
            source.path(),
            Some((Ipv4Addr::LOCALHOST, 0).into()),
            NonZeroU32::new(384 << 10),
        )
        .unwrap();
        let metainfo = seeder.seed(&folder).unwrap();
        let data = tempfile::tempdir().unwrap();
        let config = config(
            vec![seeder.listen_addr().unwrap()],
            &data.path().join("media"),
        );
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let files = Engine::new(data.path(), None, None)
            .unwrap()
            .read(&metainfo)
            .unwrap()
            .files;
        let file = default_video(&files).unwrap();
        assert_eq!(sidecars(&files, file).len(), 1);

        let started = Instant::now();
        let opened = open(&metainfo, file, &config, &device, 2048, &Cancel::new()).unwrap();
        let took = started.elapsed();
        assert!(
            took < Duration::from_secs(4),
            "the start waited {took:?} for a subtitle file"
        );
        assert_eq!(opened.source.size, video.len() as u64);
        assert!(opened.subtitles.is_empty());

        // It comes while the video plays.
        let mut found = Vec::new();
        opened
            .late
            .expect("the subtitle file is still to come")
            .read(&Cancel::new(), |path| found.push(path));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].to_string_lossy().ends_with(".en.srt"),
            "{:?}",
            found[0]
        );
        assert!(std::fs::read(&found[0]).unwrap() == subtitle);
        drop(opened.source);
        drop(opened.engine);
        drop(seeder);
    }
}
