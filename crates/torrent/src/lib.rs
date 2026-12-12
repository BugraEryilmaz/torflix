//! Phase 0B torrent byte source. A librqbit session streams one file to a
//! synchronous reader for libmpv's stream callbacks. Reads wait for verified
//! pieces and a cancellation token releases them from any thread. Only the
//! pieces around active reads are fetched; nothing downloads in the background.
mod cache;

pub use cache::{Cache, Entry};

use std::io::{self, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, CreateTorrentOptions,
    ListenerOptions, ManagedTorrent, PeerConnectionOptions, Session, SessionOptions,
    create_torrent, spawn_utils::BlockingSpawner,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;

const VIDEO: &[&str] = &["mkv", "mp4"];

/// librqbit sends keep-alives every 120 s, whatever its options say, but
/// drops a peer after 10 s without a message by default. A stream with a full
/// read-ahead window is idle, so wait longer than one keep-alive interval.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(150);

/// A session that only talks to peers it is given. DHT, trackers, local
/// service discovery, UPnP, persistence and the HTTP API stay off.
pub struct Engine {
    session: Arc<Session>,
    runtime: Runtime,
    /// Cache folders in use. Declared last so they are released only after
    /// the runtime has dropped every task and file the session held.
    entries: Mutex<Vec<Entry>>,
}

impl Engine {
    /// `listen` accepts incoming peers, which only a seeder needs.
    /// `upload_bps` throttles this session's uploads.
    pub fn new(
        folder: &Path,
        listen: Option<SocketAddr>,
        upload_bps: Option<NonZeroU32>,
    ) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("torflix-torrent")
            .build()?;
        let session = runtime.block_on(Session::new_with_opts(
            folder.to_owned(),
            SessionOptions {
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                persistence: None,
                fastresume: false,
                listen: listen.map(|listen_addr| ListenerOptions {
                    listen_addr,
                    ..Default::default()
                }),
                ratelimits: LimitsConfig {
                    upload_bps,
                    download_bps: None,
                },
                connect: Some(ConnectionOptions {
                    peer_opts: Some(PeerConnectionOptions {
                        read_write_timeout: Some(PEER_IDLE_TIMEOUT),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ))?;
        Ok(Self {
            session,
            entries: Mutex::default(),
            runtime,
        })
    }

    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.listen_addr()
    }

    /// Create a single-file torrent for `file` and seed it from its folder.
    /// Returns the metainfo once the existing data has been verified.
    pub fn seed(&self, file: &Path) -> anyhow::Result<Vec<u8>> {
        let folder = file
            .canonicalize()?
            .parent()
            .context("file has no parent folder")?
            .to_string_lossy()
            .into_owned();
        self.runtime.block_on(async {
            let torrent = create_torrent(
                file,
                CreateTorrentOptions::default(),
                &BlockingSpawner::new(1),
            )
            .await?;
            let bytes = torrent.as_bytes()?;
            let handle = self
                .session
                .add_torrent(
                    AddTorrent::from_bytes(bytes.clone()),
                    Some(AddTorrentOptions {
                        output_folder: Some(folder),
                        overwrite: true,
                        ..Default::default()
                    }),
                )
                .await?
                .into_handle()
                .context("torrent was not added")?;
            handle.wait_until_completed().await?;
            Ok(bytes.to_vec())
        })
    }

    /// Add a `.torrent` file or magnet link and stream its largest MKV or MP4
    /// file from a locked cache folder named after the info hash. No file is
    /// selected for download, so librqbit fetches only the pieces in each
    /// stream's read-ahead window. Verified pieces already cached are reused.
    pub fn open(
        &self,
        torrent: &str,
        peers: Vec<SocketAddr>,
        cache: &Cache,
    ) -> anyhow::Result<Stream> {
        let add = || -> anyhow::Result<AddTorrent<'_>> {
            if torrent.starts_with("magnet:") {
                Ok(AddTorrent::from_url(torrent))
            } else {
                AddTorrent::from_local_filename(torrent)
            }
        };
        let options = |only_files, list_only, output_folder| AddTorrentOptions {
            list_only,
            only_files,
            output_folder,
            overwrite: true,
            initial_peers: Some(peers.clone()),
            ..Default::default()
        };
        self.runtime.block_on(async {
            let resolve = self
                .session
                .add_torrent(add()?, Some(options(None, true, None)));
            let AddTorrentResponse::ListOnly(listing) =
                tokio::time::timeout(Duration::from_secs(60), resolve)
                    .await
                    .context("timed out resolving torrent metadata")??
            else {
                bail!("torrent is already open");
            };
            let (index, name, size) = select(
                listing
                    .info
                    .iter_file_details()
                    .map(|f| (f.filename.to_vec().join("/"), f.len)),
            )
            .context("torrent has no MKV or MP4 file")?;
            let entry = cache.entry(&listing.info_hash.as_string())?;
            let folder = entry.path().to_string_lossy().into_owned();
            self.entries.lock().unwrap().push(entry);
            let handle = self
                .session
                // Reuse the fetched metainfo so a magnet is not resolved twice.
                .add_torrent(
                    AddTorrent::from_bytes(listing.torrent_bytes),
                    Some(options(Some(Vec::new()), false, Some(folder))),
                )
                .await?
                .into_handle()
                .context("torrent was not added")?;
            let stream = handle.clone().stream(index).await?;
            Ok(Stream {
                name,
                size,
                index,
                cache: cache.clone(),
                handle,
                reader: Reader {
                    stream: Box::new(stream),
                    runtime: self.runtime.handle().clone(),
                    cancel: CancellationToken::new(),
                },
            })
        })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Close peer connections and storage before the runtime stops.
        self.runtime.block_on(self.session.stop());
    }
}

/// The largest supported video file, by index.
fn select(files: impl Iterator<Item = (String, u64)>) -> Option<(usize, String, u64)> {
    files
        .enumerate()
        .filter(|(_, (name, _))| {
            Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO.contains(&e.to_ascii_lowercase().as_str()))
        })
        .max_by_key(|(_, (_, len))| *len)
        .map(|(i, (name, len))| (i, name, len))
}

pub struct Stream {
    /// Path of the selected file inside the torrent.
    pub name: String,
    pub size: u64,
    index: usize,
    cache: Cache,
    handle: Arc<ManagedTorrent>,
    reader: Reader,
}

/// Verified bytes of one file, including pieces reused from the cache.
fn verified(handle: &ManagedTorrent, index: usize) -> u64 {
    handle
        .stats()
        .file_progress
        .get(index)
        .copied()
        .unwrap_or_default()
}

impl Stream {
    /// One line for the controls panel. Counts only the streamed file.
    pub fn status(&self) -> impl Fn() -> String + Send + 'static {
        let (handle, index, size) = (self.handle.clone(), self.index, self.size);
        let cache = self.cache.clone();
        move || {
            let verified = verified(&handle, index);
            let stats = handle.stats();
            let (rate, peers) = stats.live.as_ref().map_or((0., 0), |live| {
                (
                    live.download_speed.mbps * 8. * 1.048_576,
                    live.snapshot.peer_stats.live,
                )
            });
            format!(
                "Torrent   {:.1} of {:.1} MB verified   {rate:.1} Mbit/s   {peers} {}   ·   {}",
                verified as f64 / 1e6,
                size as f64 / 1e6,
                if peers == 1 { "peer" } else { "peers" },
                cache.status(verified),
            )
        }
    }

    /// Wakes blocked and future reads. It never blocks and may run on any thread.
    pub fn interrupt(&self) -> impl Fn() + Send + Sync + 'static {
        let cancel = self.reader.cancel.clone();
        move || cancel.cancel()
    }

    pub fn into_reader(self) -> Reader {
        self.reader
    }
}

/// Blocking cursor over the selected file. Reads return only verified bytes
/// and wait for missing pieces, which the read position prioritizes.
pub struct Reader {
    stream: Box<dyn File>,
    runtime: Handle,
    cancel: CancellationToken,
}

// librqbit does not export its stream type.
trait File: AsyncRead + AsyncSeek + Send + Unpin {}
impl<T: AsyncRead + AsyncSeek + Send + Unpin> File for T {}

// Not ErrorKind::Interrupted, which std read loops retry forever.
fn interrupted() -> io::Error {
    io::Error::other("torrent read cancelled")
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Self {
            stream,
            runtime,
            cancel,
        } = self;
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(interrupted()),
                read = stream.read(buf) => read,
            }
        })
    }
}

impl Seek for Reader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        if self.cancel.is_cancelled() {
            return Err(interrupted());
        }
        let Self {
            stream, runtime, ..
        } = self;
        runtime.block_on(stream.seek(position))
    }
}

/// A per-machine folder for probe pieces. Clearing it only costs a download.
pub fn default_folder() -> PathBuf {
    std::env::temp_dir().join("torflix-0b")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::time::Instant;

    #[test]
    fn selects_the_largest_video_file() {
        let files = [
            ("Show/S01E01.mkv", 700),
            ("Show/S01E02.MP4", 900),
            ("Show/sample.avi", 5000),
            ("Show/S01E02.srt", 1),
        ];
        let picked = select(files.iter().map(|(n, l)| (n.to_string(), *l)));
        assert_eq!(picked, Some((1, "Show/S01E02.MP4".into(), 900)));
        assert_eq!(select(std::iter::empty()), None);
    }

    fn fixture(dir: &Path, len: usize) -> (PathBuf, Vec<u8>) {
        let bytes: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        let path = dir.join("clip.mkv");
        std::fs::write(&path, &bytes).unwrap();
        (path, bytes)
    }

    #[test]
    fn streams_the_tail_then_the_header_from_a_local_peer() {
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 3 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, seeder.seed(&path).unwrap()).unwrap();
        let peer = seeder.listen_addr().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), vec![peer], &cache)
            .unwrap();
        assert_eq!(
            (stream.name.as_str(), stream.size),
            ("clip.mkv", bytes.len() as u64)
        );
        let mut reader = stream.into_reader();
        // An end index first, then the start, as mpv does for MP4 files.
        let mut tail = vec![0; 4096];
        reader
            .seek(SeekFrom::Start(bytes.len() as u64 - 4096))
            .unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, bytes[bytes.len() - 4096..]);
        assert_eq!(reader.read(&mut tail).unwrap(), 0);
        let mut all = Vec::new();
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_to_end(&mut all).unwrap();
        assert!(all == bytes);
    }

    #[test]
    fn fetches_only_the_read_ahead_window_into_a_locked_entry() {
        // Larger than librqbit's 32 MiB read-ahead, in 2 MiB pieces.
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 48 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, seeder.seed(&path).unwrap()).unwrap();
        let peer = seeder.listen_addr().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 0).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), vec![peer], &cache)
            .unwrap();
        let (handle, index) = (stream.handle.clone(), stream.index);
        let mut reader = stream.into_reader();
        let mut head = [0; 16];
        reader.read_exact(&mut head).unwrap();
        assert_eq!(head, bytes[..16]);
        // Wait until transfers settle. A whole-file download over loopback
        // would finish well within this time.
        let mut fetched = 0;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(500));
            let now = verified(&handle, index);
            if now == fetched {
                break;
            }
            fetched = now;
        }
        assert!((2 << 20..=34 << 20).contains(&fetched), "{fetched}");
        // The window is full, so the connection is idle. It must outlast
        // librqbit's default 10 s read timeout.
        std::thread::sleep(Duration::from_secs(12));
        let peers = handle.stats().live.map(|l| l.snapshot.peer_stats.live);
        assert_eq!(peers, Some(1));
        // Playing data may exceed the target, but trimming must leave it.
        cache.trim().unwrap();
        let folders = std::fs::read_dir(dir.path()).unwrap();
        assert_eq!(
            folders
                .filter(|e| e.as_ref().unwrap().path().is_dir())
                .count(),
            1
        );
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut head).unwrap();
        drop((reader, handle));
        drop(leecher);
        // A trim measures the closed entry after flushing it, then removes it.
        let all = Cache::open(dir.path(), u64::MAX).unwrap().trim().unwrap();
        assert!(all >= fetched, "{all} < {fetched}");
        assert_eq!(cache.trim().unwrap(), 0);
    }

    #[test]
    fn interrupt_releases_a_read_waiting_for_a_missing_piece() {
        let source = tempfile::tempdir().unwrap();
        let (path, _) = fixture(source.path(), 1 << 20);
        let seeder = Engine::new(source.path(), None, None).unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, seeder.seed(&path).unwrap()).unwrap();
        drop(seeder);

        // No peers, so the first read waits for a piece that never arrives.
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap();
        let interrupt = stream.interrupt();
        let mut reader = stream.into_reader();
        let started = Instant::now();
        let blocked = std::thread::spawn(move || {
            let result = reader.read(&mut [0; 16]);
            (result.map_err(|e| e.kind()), reader)
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!blocked.is_finished(), "read returned without data");
        interrupt();
        let (result, mut reader) = blocked.join().unwrap();
        assert_eq!(result, Err(io::ErrorKind::Other));
        assert!(started.elapsed() < Duration::from_secs(5));
        // Later reads and seeks fail at once.
        assert_eq!(
            reader.read(&mut [0; 16]).map_err(|e| e.kind()),
            Err(io::ErrorKind::Other)
        );
        assert!(reader.seek(SeekFrom::Start(0)).is_err());
    }
}
