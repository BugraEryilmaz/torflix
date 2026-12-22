//! Offline downloads: one file of a torrent fetched into a partial folder
//! beside its destination, verified piece by piece, then moved into its own
//! folder with the subtitles kept for it and a details file. Downloads live
//! outside the media cache and are never trimmed.

use std::path::{Path, PathBuf};

use serde::Serialize;
use torflix_core::DeviceSettings;
use torflix_core::policy::download::{State, check_space};
use torflix_store::{Download, DownloadFile, Store, SubtitleMatch, WorkContext};
use torflix_torrent::{Cancel, Downloaded, promote, verify_file};

use crate::Config;
use crate::subtitles::tagged_name;
use crate::torrents;

/// The details file saved beside each download's video.
pub const DETAILS: &str = "torflix.json";

/// Where downloads go unless the viewer chose a folder.
pub fn default_root() -> PathBuf {
    let dirs = directories::UserDirs::new();
    dirs.as_ref()
        .and_then(|d| d.video_dir().map(|v| v.join("Torflix")))
        .or_else(|| {
            dirs.as_ref()
                .map(|d| d.home_dir().join("Torflix Downloads"))
        })
        .unwrap_or_else(|| PathBuf::from("Torflix Downloads"))
}

pub fn root(device: &DeviceSettings) -> PathBuf {
    device.download_folder.clone().unwrap_or_else(default_root)
}

/// How a job ended, other than completing.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    Cancelled,
    Failed(String),
}

#[derive(Serialize)]
struct Details<'a> {
    title: &'a str,
    info_hash: &'a str,
    file_index: usize,
    file_name: &'a str,
    size: u64,
    imdb: Option<&'a str>,
    season: Option<u32>,
    episode: Option<u32>,
    original_language: Option<&'a str>,
    subtitles: Vec<&'a str>,
}

/// Fetch, verify and commit one download. Blocks until it completes, fails
/// or `cancel` stops it. `progress` reports verified bytes.
pub fn run(
    store: &Store,
    config: &Config,
    device: &DeviceSettings,
    download: &Download,
    cancel: &Cancel,
    mut progress: impl FnMut(&Downloaded),
) -> Result<Download, Stopped> {
    let failed = |e: String| Stopped::Failed(e);
    let hash = download.info_hash.clone();
    let metainfo = store
        .run_blocking(move |r| r.metainfo(&hash))
        .map_err(|e| failed(format!("{e:#}")))?;
    let partial = download.partial();
    std::fs::create_dir_all(&partial)
        .map_err(|e| failed(format!("Cannot write to the download folder: {e}")))?;
    let free = torflix_torrent::free_space(&download.root)
        .map_err(|e| failed(format!("Cannot read the download drive's free space: {e}")))?;
    check_space(
        download.size,
        download.done,
        free,
        device.free_space_floor_mib.saturating_mul(1 << 20),
    )
    .map_err(failed)?;

    // Pieces already played into the cache need not be fetched again.
    let entry = config.folder().join(&download.info_hash);
    let mut resume_from = download.done;
    if resume_from == 0 && entry.is_dir() {
        match promote(&entry, &partial, &metainfo, download.file) {
            Ok(bytes) if bytes > 0 => log::info!("Promoted {} MiB from the cache", bytes >> 20),
            Ok(_) => {}
            Err(e) => log::warn!("Cannot promote cached pieces: {e:#}"),
        }
    }
    if cancel.is_cancelled() {
        return Err(Stopped::Cancelled);
    }
    let engine = torrents::engine(config, device).map_err(failed)?;
    let mut attempt = 0;
    let video = loop {
        let fetched = engine.download_file(
            &metainfo,
            download.file,
            config.peers.clone(),
            &partial,
            resume_from,
            cancel,
            &mut progress,
        );
        let path = match fetched {
            Ok(path) => path,
            Err(_) if cancel.is_cancelled() => return Err(Stopped::Cancelled),
            Err(e) => return Err(failed(torrents::describe(e))),
        };
        let verified = verify_file(&partial, &metainfo, download.file)
            .map_err(|e| failed(format!("Cannot verify the download: {e:#}")))?;
        if verified.ok() {
            break path;
        }
        // Data saved before a restart can be short or damaged: fetch it all.
        attempt += 1;
        if attempt > 1 {
            return Err(failed(format!(
                "{} pieces failed verification",
                verified.failed.len()
            )));
        }
        log::warn!(
            "{} pieces failed verification, fetching again",
            verified.failed.len()
        );
        resume_from = 0;
    };
    drop(engine);
    commit(store, download, &video).map_err(failed)
}

/// Move the verified video into the download's folder and save the
/// subtitles and details beside it.
pub fn commit(store: &Store, download: &Download, video: &Path) -> Result<Download, String> {
    let dir = download.dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create the folder: {e}"))?;
    let target = download.video();
    if std::fs::rename(video, &target).is_err() {
        std::fs::copy(video, &target).map_err(|e| format!("Cannot move the video: {e}"))?;
    }
    let work = download.work;
    let (context, matches) = match work {
        Some(work) => store
            .run_blocking(move |r| Ok((r.work_context(work)?, r.subtitle_matches(work)?)))
            .map_err(|e| format!("{e:#}"))?,
        None => (WorkContext::default(), Vec::new()),
    };
    let mut files = save_subtitles(&dir, &matches);
    let details = Details {
        title: &download.title,
        info_hash: &download.info_hash,
        file_index: download.file,
        file_name: &download.file_name,
        size: download.size,
        imdb: context.imdb.as_deref(),
        season: context.episode.map(|e| e.0),
        episode: context.episode.map(|e| e.1),
        original_language: context.original_language.as_deref(),
        subtitles: files.iter().map(|f| f.name.as_str()).collect(),
    };
    let json = serde_json::to_vec_pretty(&details).expect("plain data");
    match std::fs::write(dir.join(DETAILS), json) {
        Ok(()) => files.push(DownloadFile {
            name: DETAILS.into(),
            kind: "details".into(),
            language: None,
        }),
        Err(e) => log::warn!("Cannot save the download's details: {e}"),
    }
    let id = download.id;
    let completed = store
        .run_blocking(move |r| r.complete_download(id, &files))
        .map_err(|e| format!("{e:#}"))?;
    if let Err(e) = std::fs::remove_dir_all(download.partial()) {
        log::warn!("Cannot remove the partial download: {e}");
    }
    remove_if_empty(&download.root.join(torflix_store::PARTIAL));
    Ok(completed)
}

/// Write the subtitles kept for the work beside the video.
pub fn save_subtitles(dir: &Path, matches: &[SubtitleMatch]) -> Vec<DownloadFile> {
    let mut files: Vec<DownloadFile> = Vec::new();
    for found in matches {
        let base = tagged_name(&found.name, &found.language);
        let mut name = base.clone();
        let mut n = 2;
        // A number in front keeps the language and extension at the end.
        while files.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
            name = format!("{n} {base}");
            n += 1;
        }
        match std::fs::write(dir.join(&name), &found.body) {
            Ok(()) => files.push(DownloadFile {
                name,
                kind: "subtitle".into(),
                language: Some(found.language.clone()),
            }),
            Err(e) => log::warn!("Cannot save subtitles with the download: {e}"),
        }
    }
    files
}

fn remove_if_empty(dir: &Path) {
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Delete a download's files: the video, what was saved beside it and any
/// partial data. Other files in its folder stay.
pub fn delete_files(download: &Download) -> Result<(), String> {
    let mut failed = None;
    let mut remove = |path: PathBuf| {
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            failed = Some(format!("Cannot delete {}: {e}", path.display()));
        }
    };
    remove(download.video());
    for file in &download.files {
        remove(download.dir().join(&file.name));
    }
    let partial = download.partial();
    if partial.exists()
        && let Err(e) = std::fs::remove_dir_all(&partial)
    {
        failed = Some(format!("Cannot delete the partial download: {e}"));
    }
    remove_if_empty(&download.dir());
    remove_if_empty(&download.root.join(torflix_store::PARTIAL));
    failed.map_or(Ok(()), Err)
}

/// Whether a complete download's video is where the library says.
pub fn present(download: &Download) -> bool {
    std::fs::metadata(download.video()).is_ok_and(|m| m.is_file() && m.len() == download.size)
}

/// The root a moved download now lives under, given the folder the viewer
/// picked: its own folder, or the folder that holds it.
pub fn found_root(download: &Download, picked: &Path) -> Option<PathBuf> {
    let holds = |dir: &Path| {
        std::fs::metadata(dir.join(&download.file_name))
            .is_ok_and(|m| m.is_file() && m.len() == download.size)
    };
    if holds(&picked.join(&download.folder)) {
        return Some(picked.to_owned());
    }
    let named = picked
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&download.folder));
    if named && holds(picked) {
        return picked.parent().map(Path::to_owned);
    }
    None
}

/// What a finished download whose files are gone says.
pub const GONE: &str = "Its drive or folder is missing. Reconnect it or choose where it moved.";

/// Completed downloads whose files are gone are marked missing, or
/// recovered when their drive is back. At startup (`requeue`), work that
/// was running is queued again.
pub fn recover(store: &Store, requeue: bool) -> anyhow::Result<()> {
    let downloads = store.run_blocking(|r| r.downloads())?;
    for d in downloads {
        let next = match d.state {
            State::Running | State::Verifying if requeue => Some((State::Queued, None)),
            State::Complete if !present(&d) => Some((State::Missing, Some(GONE))),
            State::Missing if present(&d) => Some((State::Complete, None)),
            _ => None,
        };
        if let Some((state, error)) = next {
            let id = d.id;
            store.run_blocking(move |r| r.set_download_state(id, state, error))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use torflix_core::ProfileId;

    fn sample(root: &Path) -> Download {
        Download {
            id: 7,
            work: None,
            info_hash: "ab".repeat(20),
            file: 0,
            title: "Film".into(),
            size: 4,
            root: root.to_owned(),
            folder: "Film".into(),
            file_name: "Film.mkv".into(),
            state: State::Complete,
            done: 4,
            error: None,
            created_ms: 0,
            completed_ms: None,
            owners: vec![ProfileId(1)],
            files: vec![DownloadFile {
                name: "Film.en.srt".into(),
                kind: "subtitle".into(),
                language: Some("en".into()),
            }],
        }
    }

    #[test]
    fn moved_downloads_are_found_by_their_folder_or_its_parent() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let d = sample(old.path());
        assert!(!present(&d));
        std::fs::create_dir_all(new.path().join("Film")).unwrap();
        std::fs::write(new.path().join("Film/Film.mkv"), b"abcd").unwrap();
        assert_eq!(found_root(&d, new.path()), Some(new.path().to_owned()));
        assert_eq!(
            found_root(&d, &new.path().join("Film")),
            Some(new.path().to_owned())
        );
        assert_eq!(found_root(&d, old.path()), None);
        // A file of another size is not the download.
        std::fs::write(new.path().join("Film/Film.mkv"), b"abc").unwrap();
        assert_eq!(found_root(&d, new.path()), None);
    }

    #[test]
    fn deleting_leaves_other_files_alone() {
        let root = tempfile::tempdir().unwrap();
        let d = sample(root.path());
        let dir = d.dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(d.video(), b"abcd").unwrap();
        std::fs::write(dir.join("Film.en.srt"), b"1").unwrap();
        std::fs::create_dir_all(d.partial()).unwrap();
        delete_files(&d).unwrap();
        assert!(!dir.exists(), "the empty folder goes too");
        assert!(!root.path().join(torflix_store::PARTIAL).exists());

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(d.video(), b"abcd").unwrap();
        std::fs::write(dir.join("notes.txt"), b"mine").unwrap();
        delete_files(&d).unwrap();
        assert!(dir.join("notes.txt").is_file());
        assert!(!d.video().exists());
    }

    #[test]
    fn subtitles_get_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let found = SubtitleMatch {
            provider: "subdl".into(),
            provider_id: "1".into(),
            language: "en".into(),
            forced: false,
            hearing_impaired: false,
            release: String::new(),
            name: "Film.srt".into(),
            body: b"x".to_vec(),
        };
        let files = save_subtitles(dir.path(), &[found.clone(), found]);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Film.en.srt", "2 Film.en.srt"]);
    }

    #[test]
    fn missing_drives_are_noticed_and_recovered() {
        use torflix_store::{Db, NewTorrent};
        let root = tempfile::tempdir().unwrap();
        let store = Store::inline(Db::open_in_memory().unwrap());
        let path = root.path().to_owned();
        let d = store
            .run_blocking(move |r| {
                let ada = r.create_profile("Ada")?.id;
                let torrent = NewTorrent {
                    info_hash: "d".repeat(40),
                    name: "Pack".into(),
                    metainfo: vec![1; 64],
                    file: 0,
                    path: "Pack/Film.mkv".into(),
                    size: 4,
                };
                let work = r.add_torrent(&torrent, "Film", false)?.work().id;
                let (d, _) = r.start_download(ada, work, &path)?;
                r.set_download_state(d.id, State::Running, None)?;
                Ok(d)
            })
            .unwrap();
        let state = |store: &Store| {
            let id = d.id;
            store
                .run_blocking(move |r| Ok(r.download(id)?.unwrap().state))
                .unwrap()
        };
        recover(&store, true).unwrap();
        assert_eq!(state(&store), State::Queued, "interrupted work continues");
        std::fs::create_dir_all(d.dir()).unwrap();
        std::fs::write(d.video(), b"film").unwrap();
        let id = d.id;
        store
            .run_blocking(move |r| r.complete_download(id, &[]))
            .unwrap();
        // The drive goes away.
        std::fs::rename(d.dir(), root.path().join("elsewhere")).unwrap();
        recover(&store, true).unwrap();
        assert_eq!(state(&store), State::Missing);
        // And comes back.
        std::fs::rename(root.path().join("elsewhere"), d.dir()).unwrap();
        recover(&store, true).unwrap();
        assert_eq!(state(&store), State::Complete);
    }

    /// The stage's pass criterion: a title played once into the cache is
    /// downloaded from those cached pieces with its saved captions, then,
    /// after a cold restart with the cache deleted and no peers, plays from
    /// disk with the captions the profile wants selected.
    #[test]
    fn a_download_plays_offline_with_its_captions_after_the_cache_is_cleared() {
        use std::io::Read;
        use std::net::Ipv4Addr;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use torflix_core::policy::tracks::{TrackKind, audio_tags, choose_audio, choose_subtitle};
        use torflix_core::{ProfileSettings, SubtitleMode};
        use torflix_player::{Action, Options, Request, Snapshot};
        use torflix_store::Db;
        use torflix_torrent::Engine;

        use crate::sources::{Keep, Origin, open_origin, release};
        use crate::ui::library::Source;
        use crate::ui::playback::prepare;

        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
        let seeds = tempfile::tempdir().unwrap();
        let seeded = seeds.path().join("Languages.2024.mkv");
        std::fs::copy(&fixture, &seeded).unwrap();
        let seeder =
            Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let metainfo = seeder.seed(&seeded).unwrap();
        let data = tempfile::tempdir().unwrap();
        let database = data.path().join("torflix.db");
        let cache = data.path().join("media");
        let subtitle_cache = data.path().join("cache").join("subtitles");
        let root = data.path().join("Downloads");
        let config = Config {
            peers: vec![seeder.listen_addr().unwrap()],
            cache: Some(cache.clone()),
            limit: None,
        };
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        };
        let parsed = crate::torrents::read(&metainfo, &config, &device).unwrap();
        let settings = ProfileSettings {
            audio_languages: vec!["ja".into()],
            subtitles: SubtitleMode::Always,
            subtitle_languages: vec!["fr".into()],
            ..Default::default()
        };
        let caption = SubtitleMatch {
            provider: "local".into(),
            provider_id: "Languages.fr.srt".into(),
            language: "fr".into(),
            forced: false,
            hearing_impaired: false,
            release: String::new(),
            name: "Languages.fr.srt".into(),
            body: b"1\n00:00:00,500 --> 00:00:07,000\nBonjour\n".to_vec(),
        };
        let store = Store::spawn(Db::open(&database).unwrap());
        let (profile, work) = {
            let (settings, torrent) = (
                settings.clone(),
                crate::torrents::chosen(&parsed, 0).unwrap(),
            );
            store
                .run_blocking(move |r| {
                    let profile = r.create_profile("Ada")?.id;
                    r.save_profile_settings(profile, &settings)?;
                    let work = r.add_torrent(&torrent, "Languages", false)?.work().id;
                    r.save_subtitle_match(work, &caption)?;
                    Ok((profile, work))
                })
                .unwrap()
        };

        // Played once: every piece lands in the media cache.
        let keep = Keep::default();
        let cancel = Cancel::new();
        let origin = Origin::Torrent {
            info_hash: parsed.info_hash.clone(),
            metainfo: std::sync::Arc::new(metainfo.clone()),
            file: 0,
        };
        let mut streamed = open_origin(&origin, &config, &device, 2048, &keep, &cancel).unwrap();
        let mut bytes = Vec::new();
        streamed.reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, std::fs::read(&fixture).unwrap());
        drop(streamed);
        release(&keep);

        // Downloaded with no peer left: only promotion can supply it.
        drop(seeder);
        let offline = Config {
            peers: vec![(Ipv4Addr::LOCALHOST, 9).into()],
            ..config.clone()
        };
        let (download, _) = store
            .run_blocking(move |r| r.start_download(profile, work, &root))
            .unwrap();
        let done = run(&store, &offline, &device, &download, &Cancel::new(), |_| {}).unwrap();
        assert_eq!(done.state, State::Complete);
        assert_eq!(std::fs::read(done.video()).unwrap(), bytes);
        assert!(done.dir().join("Languages.fr.srt").is_file());
        assert!(done.dir().join(DETAILS).is_file());
        assert!(!done.partial().exists());

        // Cold restart: the database reopens, the disposable cache is gone
        // and torrents are not allowed, with no peers.
        drop(store);
        std::fs::remove_dir_all(&cache).unwrap();
        let store = Store::spawn(Db::open(&database).unwrap());
        let device = DeviceSettings {
            torrents_allowed: false,
            ..device
        };
        let no_network = Config {
            peers: Vec::new(),
            ..config
        };
        let notice = |_: &str| {};
        let (prepared, source, files) = prepare(
            &store,
            Some((profile, work)),
            Source::Torrent {
                info_hash: parsed.info_hash.clone(),
                file: 0,
            },
            &subtitle_cache,
            &notice,
        );
        assert!(prepared.offline);
        assert_eq!(source, Source::File(done.video()));
        assert_eq!(files, [done.dir().join("Languages.fr.srt")]);
        let Source::File(video) = source else {
            unreachable!()
        };
        let player_source = open_origin(
            &Origin::File(video),
            &no_network,
            &device,
            2048,
            &Keep::default(),
            &Cancel::new(),
        )
        .unwrap();
        let options = Options {
            headless: true,
            audio_languages: audio_tags(&settings, None),
            subtitle_files: files,
            ..Default::default()
        };
        let (actions, receive_actions) = mpsc::channel();
        let (_requests, receive_requests) = mpsc::channel::<Request>();
        let (send, snapshots) = mpsc::channel::<Snapshot>();
        let player = std::thread::spawn(move || {
            // SAFETY: headless playback uses no host surface.
            unsafe {
                torflix_player::play(
                    player_source,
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
        let until = Instant::now() + Duration::from_secs(30);
        let mut chosen = false;
        let mut last = Snapshot::default();
        let shown = loop {
            let wait = until.saturating_duration_since(Instant::now());
            let Ok(state) = snapshots.recv_timeout(wait) else {
                panic!(
                    "no offline playback with captions: {} {:?}",
                    last.notice, last.tracks
                );
            };
            let tracks = &state.tracks;
            if !chosen && tracks.iter().any(|t| t.external) {
                chosen = true;
                let audio = choose_audio(tracks, &settings, None).unwrap();
                actions.send(Action::Audio(audio as i32)).unwrap();
                let subtitle = choose_subtitle(tracks, Some(audio), &settings).unwrap();
                actions.send(Action::Subtitles(subtitle as i32)).unwrap();
            }
            let selected = |kind| {
                tracks
                    .iter()
                    .find(|t| t.kind == kind && t.selected)
                    .cloned()
            };
            if let (Some(audio), Some(subtitle)) =
                (selected(TrackKind::Audio), selected(TrackKind::Subtitle))
                && state.time.is_some_and(|t| t > 0.5)
                && audio.spoken().as_deref() == Some("ja")
            {
                break subtitle;
            }
            last = state;
        };
        actions.send(Action::Quit).unwrap();
        player.join().unwrap().unwrap();
        assert!(shown.external, "{shown:?}");
        assert_eq!(shown.spoken().as_deref(), Some("fr"));
        assert!(!cache.exists(), "offline playback used no cache");
    }
}
