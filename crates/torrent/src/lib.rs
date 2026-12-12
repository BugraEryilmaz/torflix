//! Phase 0B torrent byte source. A librqbit session streams one file to a
//! synchronous reader for libmpv's stream callbacks. Reads wait for verified
//! pieces and a cancellation token releases them from any thread. Only the
//! pieces around active reads are fetched; nothing downloads in the background.
//! Torrents served by HTTP web seeds are read from those instead when no
//! peer is named.
mod cache;
mod webseed;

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
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ByteBufOwned, ConnectionOptions,
    CreateTorrentOptions, ListenerOptions, ManagedTorrent, PeerConnectionOptions, Session,
    SessionOptions, ValidatedTorrentMetaV1Info, create_torrent, spawn_utils::BlockingSpawner,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;

const VIDEO: &[&str] = &["mkv", "mp4"];

/// Sent to web seeds. The Internet Archive requires a descriptive agent.
const USER_AGENT: &str = concat!("Torflix v", env!("CARGO_PKG_VERSION"));

/// librqbit sends keep-alives every 120 s, whatever its options say, but
/// drops a peer after 10 s without a message by default. A stream with a full
/// read-ahead window is idle, so wait longer than one keep-alive interval.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(150);

/// A session that only talks to peers it is given. DHT, trackers, local
/// service discovery, UPnP, persistence and the HTTP API stay off.
pub struct Engine {
    session: Arc<Session>,
    runtime: Runtime,
    /// Announces to trackers, so a torrent's swarm is reachable without
    /// named peers.
    trackers: bool,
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
        Self::build(folder, listen, upload_bps, false)
    }

    /// A session that also announces to the torrent's trackers, to measure
    /// whether a public swarm can serve a provider's torrent. DHT and the
    /// rest stay off.
    pub fn with_trackers(folder: &Path) -> anyhow::Result<Self> {
        Self::build(folder, None, None, true)
    }

    fn build(
        folder: &Path,
        listen: Option<SocketAddr>,
        upload_bps: Option<NonZeroU32>,
        trackers: bool,
    ) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("torflix-torrent")
            .build()?;
        let session = runtime.block_on(Session::new_with_opts(
            folder.to_owned(),
            SessionOptions {
                dht: None,
                disable_trackers: !trackers,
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
            trackers,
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
    /// file from a cache folder named after the info hash. No file is
    /// selected for download, so librqbit fetches only the pieces in each
    /// stream's read-ahead window. Verified pieces already cached are reused.
    ///
    /// A torrent with BEP 19 web seeds is read from them when the session has
    /// no way to reach a swarm: no named peers and no tracker announces.
    /// librqbit cannot fetch from web seeds, and the Internet Archive and
    /// PeerTube rarely have peers.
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
            // A magnet resolves only through peers, so only a torrent file
            // gets here with a `url-list`.
            let seeds = if !peers.is_empty() || self.trackers {
                Vec::new()
            } else {
                webseed::web_seeds(&listing.torrent_bytes)
            };
            if !seeds.is_empty() {
                let seed = webseed::WebSeed::new(
                    layout(&listing.info),
                    seeds,
                    index,
                    entry.path(),
                    self.runtime.handle().clone(),
                    USER_AGENT,
                )?;
                self.entries.lock().unwrap().push(entry);
                return Ok(Stream {
                    name,
                    size,
                    cache: cache.clone(),
                    source: Source::Web(seed.clone()),
                    reader: Reader {
                        cancel: seed.stop(),
                        stream: Box::new(webseed::WebSeedFile::new(seed)),
                        runtime: self.runtime.handle().clone(),
                    },
                });
            }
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
                cache: cache.clone(),
                source: Source::Swarm { handle, index },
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

/// File offsets, piece hashes and padding, for reading from web seeds.
fn layout(info: &ValidatedTorrentMetaV1Info<ByteBufOwned>) -> webseed::Layout {
    let raw = info.info();
    webseed::Layout {
        name: info.name().map(|n| n.into_owned()).unwrap_or_default(),
        multi: raw.files.is_some(),
        files: info
            .iter_file_details_ext()
            .map(|f| webseed::Span {
                path: f.details.filename.to_vec(),
                offset: f.offset,
                len: f.details.len,
                padding: f.details.attrs().padding,
            })
            .collect(),
        piece_length: raw.piece_length as u64,
        hashes: raw.pieces.as_ref().as_chunks::<20>().0.to_vec(),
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
    cache: Cache,
    source: Source,
    reader: Reader,
}

/// Where the stream's verified bytes come from.
enum Source {
    Swarm {
        handle: Arc<ManagedTorrent>,
        index: usize,
    },
    Web(Arc<webseed::WebSeed>),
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
        let size = self.size;
        let cache = self.cache.clone();
        let source = match &self.source {
            Source::Swarm { handle, index } => Ok((handle.clone(), *index)),
            Source::Web(seed) => Err(seed.clone()),
        };
        // Received bytes at the previous call, for the web seed rate.
        let last = Mutex::new((std::time::Instant::now(), 0u64));
        move || {
            let (handle, index) = match &source {
                Ok(swarm) => swarm,
                Err(seed) => {
                    let verified = seed.verified();
                    let received = seed.received();
                    let mut last = last.lock().unwrap();
                    let seconds = last.0.elapsed().as_secs_f64().max(0.001);
                    let rate = (received - last.1) as f64 * 8. / 1e6 / seconds;
                    *last = (std::time::Instant::now(), received);
                    return format!(
                        "Web seed   {:.1} of {:.1} MB verified   {rate:.1} Mbit/s   {}   ·   {}",
                        verified as f64 / 1e6,
                        size as f64 / 1e6,
                        seed.host(),
                        cache.status(verified),
                    );
                }
            };
            let verified = verified(handle, *index);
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
    fn fetches_only_the_read_ahead_window_into_an_active_entry() {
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
        let Source::Swarm { handle, index } = &stream.source else {
            panic!("a named peer must use the swarm");
        };
        let (handle, index) = (handle.clone(), *index);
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

    /// Requests a test web server received: the path and the range start.
    type Requests = Arc<Mutex<Vec<(String, usize)>>>;

    /// A web server for a fixed set of files that honours Range requests. It
    /// answers one connection at a time, in the order they arrive. `stall`
    /// makes it accept connections and never answer.
    fn web_server(files: Vec<(String, Vec<u8>)>, stall: bool) -> (String, Requests) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}/seed/", listener.local_addr().unwrap());
        let requests = Requests::default();
        let log = requests.clone();
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(mut connection) = connection else {
                    continue;
                };
                if stall {
                    log.lock().unwrap().push((String::new(), 0));
                    std::mem::forget(connection);
                    continue;
                }
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let mut range = None;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(r) = header.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = r.trim().split_once('-').unwrap();
                        range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                    }
                }
                log.lock()
                    .unwrap()
                    .push((path.clone(), range.map_or(0, |r| r.0)));
                let file = files
                    .iter()
                    .find(|(name, _)| path == format!("/seed/{name}"));
                let response = match (file, range) {
                    (Some((_, data)), Some((a, b))) => {
                        let body = &data[a..=b];
                        let mut r = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nConnection: close\r\n\r\n",
                            body.len(),
                            data.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(body);
                        r
                    }
                    _ => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = connection.write_all(&response);
            }
        });
        (base, requests)
    }

    fn bencode_string(out: &mut Vec<u8>, s: &[u8]) {
        out.extend_from_slice(format!("{}:", s.len()).as_bytes());
        out.extend_from_slice(s);
    }

    /// A multi-file torrent named `pack` with a web seed. Files are given in
    /// order. A `None` payload is a BEP 47 padding file of that many zeros.
    fn web_torrent(
        dir: &Path,
        seed: &str,
        files: &[(&str, usize, Option<&[u8]>)],
        piece: usize,
    ) -> PathBuf {
        let mut flat = Vec::new();
        let mut list = b"l".to_vec();
        for (name, len, data) in files {
            list.extend_from_slice(b"d");
            if data.is_none() {
                bencode_string(&mut list, b"attr");
                bencode_string(&mut list, b"p");
            }
            list.extend_from_slice(format!("6:lengthi{len}e4:pathl").as_bytes());
            for part in name.split('/') {
                bencode_string(&mut list, part.as_bytes());
            }
            list.extend_from_slice(b"ee");
            match data {
                Some(d) => flat.extend_from_slice(d),
                None => flat.resize(flat.len() + len, 0),
            }
        }
        list.extend_from_slice(b"e");
        let mut info = b"d5:files".to_vec();
        info.extend_from_slice(&list);
        info.extend_from_slice(format!("4:name4:pack12:piece lengthi{piece}e6:pieces").as_bytes());
        let hashes: Vec<u8> = flat
            .chunks(piece)
            .flat_map(|c| sha1_smol::Sha1::from(c).digest().bytes())
            .collect();
        bencode_string(&mut info, &hashes);
        info.extend_from_slice(b"e");
        let mut torrent = b"d4:info".to_vec();
        torrent.extend_from_slice(&info);
        torrent.extend_from_slice(b"8:url-listl");
        bencode_string(&mut torrent, seed.as_bytes());
        torrent.extend_from_slice(b"ee");
        let path = dir.join("pack.torrent");
        std::fs::write(&path, torrent).unwrap();
        path
    }

    #[test]
    fn streams_verified_pieces_from_a_web_seed_and_reuses_them() {
        let piece = 256 << 10;
        let subtitle: Vec<u8> = (0..100_000).map(|i| (i % 97) as u8).collect();
        let video: Vec<u8> = (0..(3 << 20) + 123).map(|i| (i * 13 % 251) as u8).collect();
        // The first video piece also holds the subtitle's tail and padding,
        // which no web seed serves.
        let (seed, requests) = web_server(
            vec![
                ("pack/a.srt".into(), subtitle.clone()),
                ("pack/Season%201/clip.mkv".into(), video.clone()),
            ],
            false,
        );
        let source = tempfile::tempdir().unwrap();
        let torrent = web_torrent(
            source.path(),
            &seed,
            &[
                ("a.srt", subtitle.len(), Some(&subtitle)),
                (".pad/1000", 1000, None),
                ("Season 1/clip.mkv", video.len(), Some(&video)),
            ],
            piece,
        );

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let stream = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap();
        assert_eq!(
            (stream.name.as_str(), stream.size),
            ("Season 1/clip.mkv", video.len() as u64)
        );
        let status = stream.status();
        let mut reader = stream.into_reader();
        let mut tail = vec![0; 4096];
        reader.seek(SeekFrom::End(-4096)).unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, video[video.len() - 4096..]);
        assert_eq!(reader.read(&mut tail).unwrap(), 0);
        let mut all = Vec::new();
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_to_end(&mut all).unwrap();
        assert!(all == video);
        assert!(
            status().starts_with("Web seed   3.1 of 3.1 MB verified"),
            "{}",
            status()
        );
        drop((reader, status));
        drop(engine);

        // Pieces wholly inside the file come from the cache without the
        // seed. The first piece crosses into the subtitle and is fetched.
        let before = requests.lock().unwrap().len();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let mut reader = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap()
            .into_reader();
        let mut middle = vec![0; 1 << 20];
        reader.seek(SeekFrom::Start(1 << 20)).unwrap();
        reader.read_exact(&mut middle).unwrap();
        assert!(middle == video[1 << 20..2 << 20]);
        assert_eq!(requests.lock().unwrap().len(), before);
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut middle[..16]).unwrap();
        assert_eq!(middle[..16], video[..16]);
        assert!(requests.lock().unwrap().len() > before);
    }

    #[test]
    fn requests_the_pieces_being_read_before_the_window() {
        let piece = 16 << 10;
        let video: Vec<u8> = (0..64 * piece).map(|i| (i % 251) as u8).collect();
        let (seed, requests) = web_server(vec![("pack/clip.mkv".into(), video.clone())], false);
        let source = tempfile::tempdir().unwrap();
        let torrent = web_torrent(
            source.path(),
            &seed,
            &[("clip.mkv", video.len(), Some(&video))],
            piece,
        );
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let mut reader = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap()
            .into_reader();
        let mut head = vec![0; 8 * piece];
        reader.read_exact(&mut head).unwrap();
        assert!(head == video[..8 * piece]);
        // The whole file fits in the read-ahead window, so all 64 pieces
        // are queued at once. The eight being read must be sent first.
        let mut first: Vec<usize> = requests.lock().unwrap()[..8]
            .iter()
            .map(|(_, start)| start / piece)
            .collect();
        first.sort();
        assert_eq!(first, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn rejects_web_seed_data_that_fails_the_hash() {
        let video: Vec<u8> = (0..300_000).map(|i| (i % 7) as u8).collect();
        let mut wrong = video.clone();
        wrong[5] ^= 1;
        let (seed, _) = web_server(vec![("pack/clip.mkv".into(), wrong)], false);
        let source = tempfile::tempdir().unwrap();
        let torrent = web_torrent(
            source.path(),
            &seed,
            &[("clip.mkv", video.len(), Some(&video))],
            1 << 18,
        );
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let mut reader = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap()
            .into_reader();
        let error = reader.read(&mut [0; 16]).unwrap_err();
        assert!(error.to_string().contains("hash"), "{error}");
        // The second piece is intact and still readable.
        let mut tail = [0; 16];
        reader.seek(SeekFrom::End(-16)).unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, video[video.len() - 16..]);
    }

    #[test]
    fn interrupt_releases_a_read_waiting_for_a_web_seed() {
        let (seed, _) = web_server(Vec::new(), true);
        let video = vec![1u8; 100_000];
        let source = tempfile::tempdir().unwrap();
        let torrent = web_torrent(
            source.path(),
            &seed,
            &[("clip.mkv", video.len(), Some(&video))],
            1 << 16,
        );
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let stream = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap();
        let interrupt = stream.interrupt();
        let mut reader = stream.into_reader();
        let blocked =
            std::thread::spawn(move || reader.read(&mut [0; 16]).map_err(|e| e.to_string()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!blocked.is_finished(), "read returned without data");
        let started = Instant::now();
        interrupt();
        assert_eq!(
            blocked.join().unwrap(),
            Err("torrent read cancelled".into())
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
