//! Offline downloads: one file of a torrent fetched into a partial folder
//! beside its destination, verified piece by piece, then moved into its own
//! folder with the subtitles kept for it and a details file. Downloads live
//! outside the media cache and are never trimmed.

use std::fs::OpenOptions;
use std::io::{SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use torflix_companion::Film;
use torflix_core::policy::download::{Removal, State, check_space};
use torflix_core::{DeviceSettings, ProfileId};
use torflix_store::{Download, DownloadFile, Repo, Store, SubtitleMatch, WorkContext};
use torflix_torrent::{Cancel, Downloaded, promote, verify_file};

use crate::Config;
use crate::subtitles::tagged_name;
use crate::torrents;
use crate::words;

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

/// Bytes a second are counted over this long.
const RATE_OVER: Duration = Duration::from_secs(3);

/// Fetch one download by reading `film`, which a computer sends, and commit
/// it. What was read before is kept, and the reading goes on after it. The
/// computer checks what it torrents, and the connection what it carries.
pub fn copy(
    store: &Store,
    film: &dyn Film,
    device: &DeviceSettings,
    download: &Download,
    cancel: &Cancel,
    mut progress: impl FnMut(&Downloaded),
) -> Result<Download, Stopped> {
    let failed = |e: String| Stopped::Failed(e);
    if film.size() != download.size {
        return Err(failed("The computer has another file of it".into()));
    }
    let partial = download.partial();
    let write = |e: std::io::Error| failed(format!("Cannot write to the download folder: {e}"));
    std::fs::create_dir_all(&partial).map_err(write)?;
    let path = partial.join("copy");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(write)?;
    let mut done = file.metadata().map_err(write)?.len();
    if done > download.size {
        file.set_len(0).map_err(write)?;
        done = 0;
    }
    let free = torflix_torrent::free_space(&download.root)
        .map_err(|e| failed(format!("Cannot read the free space: {e}")))?;
    let floor = device.free_space_floor_mib.saturating_mul(1 << 20);
    check_space(download.size, done, free, floor).map_err(failed)?;

    let mut cursor = film.open(true).map_err(|e| failed(torrents::describe(e)))?;
    let halt = cursor.halt();
    // The read below may wait for the computer when the viewer gives up.
    let (over, ended) = mpsc::channel::<()>();
    let waiting = cancel.clone();
    let guard = std::thread::spawn(move || {
        while let Err(mpsc::RecvTimeoutError::Timeout) =
            ended.recv_timeout(Duration::from_millis(100))
        {
            if waiting.is_cancelled() {
                halt.stop();
                break;
            }
        }
    });
    let mut fetched = || -> std::io::Result<()> {
        cursor.seek(SeekFrom::Start(done))?;
        let mut buffer = vec![0; 1 << 20];
        let (mut since, mut then, mut rate) = (Instant::now(), done, 0.);
        while done < download.size {
            let read = cursor.read(&mut buffer)?;
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            file.write_all(&buffer[..read])?;
            done += read as u64;
            if rate == 0. || since.elapsed() >= RATE_OVER {
                rate = (done - then) as f64 / since.elapsed().as_secs_f64().max(0.001);
                (since, then) = (Instant::now(), done);
                torrents::check_space(&download.root, floor).map_err(std::io::Error::other)?;
            }
            progress(&Downloaded {
                verified: done,
                size: download.size,
                rate,
                peers: None,
                status: "From the computer".into(),
            });
        }
        file.sync_all()
    };
    let fetched = fetched();
    drop(over);
    let _ = guard.join();
    match fetched {
        _ if cancel.is_cancelled() => return Err(Stopped::Cancelled),
        Err(e) => return Err(failed(format!("The computer stopped sending it: {e}"))),
        Ok(()) => {}
    }
    drop((cursor, file));
    commit(store, download, &path).map_err(failed)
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

/// Delete a profile with everything that is its own. Answers with the
/// downloads nobody keeps any more, for [`delete_files`]. `stopping` is one
/// that runs, and is let go of by whoever stops it.
pub fn delete_profile(
    r: &Repo,
    id: ProfileId,
    stopping: Option<i64>,
) -> anyhow::Result<Vec<Download>> {
    let mut gone = Vec::new();
    for download in r.downloads()? {
        if download.kept_by(id) && Some(download.id) != stopping {
            let released = r.release_download(download.id, id, true)?;
            if released.removal == Removal::DeleteFiles {
                gone.push(released.download);
            }
        }
    }
    r.delete_profile(id)?;
    Ok(gone)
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
            State::Complete if !d.present() => Some((State::Missing, Some(GONE))),
            State::Missing if d.present() => Some((State::Complete, None)),
            _ => None,
        };
        if let Some((state, error)) = next {
            let id = d.id;
            store.run_blocking(move |r| r.set_download_state(id, state, error))?;
        }
    }
    Ok(())
}

/// A download that has brought nothing for this long gives the transfers
/// back to the background, and takes them again when data comes: one that
/// waits for hours on a swarm nobody shares does not hold new episodes up.
pub const QUIET: Duration = Duration::from_secs(30);

/// Slower than this, in bytes a second, it is bringing nothing.
pub const TRICKLE: f64 = 1024.;

/// Whether the running download holds the background's transfers: while it
/// brings data, and for [`QUIET`] after it last did.
pub struct Holding {
    flowed: Instant,
    held: bool,
}

impl Holding {
    pub fn new(now: Instant) -> Self {
        Self {
            flowed: now,
            held: true,
        }
    }

    /// The download runs at `rate` bytes a second at `now`. `Some(true)`:
    /// take the transfers. `Some(false)`: give them back.
    pub fn step(&mut self, rate: f64, now: Instant) -> Option<bool> {
        if rate >= TRICKLE {
            self.flowed = now;
        }
        let hold = now.duration_since(self.flowed) < QUIET;
        (hold != self.held).then(|| {
            self.held = hold;
            hold
        })
    }
}

/// Which copy of a title a download is, by what a viewer tells them apart by.
pub fn copy_said(d: &Download) -> String {
    let traits = torflix_core::policy::release::traits(&d.file_name);
    let (head, made) = crate::words::plain_traits(&traits);
    match (traits.height, made.is_empty()) {
        (None, _) => d.file_name.clone(),
        (_, true) => head,
        (_, false) => format!("{head} · {made}"),
    }
}

/// What a running download is doing, in a few plain words, and whether it
/// is trouble. `rate` is in bytes a second, `left` the bytes still to come,
/// `peers` the connected peers (a web seed has none) and `status` the
/// transfer's own line.
pub fn doing(rate: f64, left: u64, peers: Option<usize>, status: &str) -> (String, bool) {
    let from = match peers {
        Some(1) => "from 1 peer".to_owned(),
        Some(n) => format!("from {n} peers"),
        None => "from a web seed".to_owned(),
    };
    if rate >= TRICKLE {
        let mut parts = vec![words::rate((rate * 8.) as u64)];
        parts.extend(words::left(left, (rate * 8.) as u64));
        parts.push(from);
        return (parts.join(" · "), false);
    }
    if status.contains("Stalled") {
        return (
            "Nobody is sending it right now. It carries on by itself when someone does.".into(),
            true,
        );
    }
    // Nothing here is the viewer's to fix, so each says that it goes on
    // by itself, before a silence is long enough to be called trouble.
    let words = match peers {
        Some(0) => "Looking for someone who has it. It starts by itself when one is found.",
        Some(1) => "1 computer has it and has not sent any yet. It starts by itself.",
        Some(n) => {
            return (
                format!("{n} computers have it and have not sent any yet. It starts by itself."),
                false,
            );
        }
        None => "Waiting for the server that has it. It starts by itself.",
    };
    (words.to_owned(), false)
}

/// What a download error means for the viewer, in plain words, when it is
/// one they can fix: a full disk, or a folder Torflix may not write to.
pub fn plain_error(error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    let full = [
        "not enough space",
        "no space left",
        "disk full",
        "os error 112",
        "os error 28",
    ];
    let denied = [
        "permission denied",
        "access is denied",
        "os error 5)",
        "os error 13)",
    ];
    if full.iter().any(|w| lower.contains(w)) {
        Some("The disk is full: free up space, then press Resume in Downloads.".into())
    } else if denied.iter().any(|w| lower.contains(w)) {
        Some(
            "Torflix may not write to the download folder: choose another in Settings, then \
             press Resume in Downloads."
                .into(),
        )
    } else {
        None
    }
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
        assert!(!d.present());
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
}
