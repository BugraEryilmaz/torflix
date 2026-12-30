//! The torrent byte source. A librqbit session resolves a torrent's metadata
//! and streams one of its files to a synchronous reader for libmpv's stream
//! callbacks. Reads wait for verified pieces and a cancellation token
//! releases them from any thread. Only the pieces around active reads are
//! fetched; nothing downloads in the background. Torrents served by HTTP web
//! seeds are read from those instead when no peer is named. A deliberate
//! download fetches one whole file into a folder of its own instead.
mod cache;
mod download;
mod held;
mod space;
#[cfg(test)]
mod stalls;
#[cfg(all(test, windows))]
mod test_start;
mod webseed;

pub use cache::{Cache, Entry};
pub use download::{
    Downloaded, Verification, cached_bytes, file_path_in, piece_length, promote, verify_file,
};
pub use held::Held;
pub use space::free_space;
pub use torflix_core::policy::torrent::TorrentFile;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, CreateTorrentOptions,
    DhtSessionConfig, ListOnlyResponse, ListenerOptions, ManagedTorrent, ManagedTorrentState,
    OfferedBitVFactory, PeerConnectionOptions, Session, SessionOptions, ValidatedTorrentMetaV1Info,
    create_torrent, spawn_utils::BlockingSpawner,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use torflix_core::policy::torrent::{SIDECAR_MAX_BYTES, default_video};

/// Sent to web seeds. The Internet Archive requires a descriptive agent.
const USER_AGENT: &str = concat!("Torflix v", env!("CARGO_PKG_VERSION"));

/// librqbit sends keep-alives every 120 s, whatever its options say, but
/// drops a peer after 10 s without a message by default. A stream with a full
/// read-ahead window is idle, so wait longer than one keep-alive interval.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(150);

/// Resolving a magnet link gives up after this long.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(60);

/// A `.torrent` file larger than this is refused before it is parsed.
pub const METAINFO_MAX_BYTES: u64 = 16 << 20;

/// A read waiting this long is reported as a stall.
pub const STALL: Duration = Duration::from_secs(20);

/// The transfer rate is averaged over this window.
const RATE_WINDOW: Duration = Duration::from_secs(10);
/// How often the space the cache's other entries take is read while one plays.
const IDLE_EVERY: Duration = Duration::from_secs(10);

/// Ends a resolve, an open or a sidecar read early. It never blocks and may
/// be used from any thread. Clones share the token.
#[derive(Clone, Default)]
pub struct Cancel(CancellationToken);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.cancel()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }

    /// A token that ends with this one. Cancelling it leaves this one be.
    pub fn child(&self) -> Self {
        Self(self.0.child_token())
    }
}

/// The error of an operation stopped by its [`Cancel`].
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Transfer limits in bytes per second. `None` is unlimited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub download_bps: Option<NonZeroU32>,
    pub upload_bps: Option<NonZeroU32>,
}

/// How a session finds peers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Discovery {
    /// Only peers named to each call.
    Named,
    /// Named peers and the torrent's trackers. Never web seeds.
    Trackers,
    /// Named peers, trackers and the DHT. Web seeds when no peer is named.
    Public,
}

/// A torrent's metadata, resolved from a magnet link or read from a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metainfo {
    /// Lowercase hex SHA-1 of the info dictionary.
    pub info_hash: String,
    pub name: String,
    pub files: Vec<TorrentFile>,
    /// The complete .torrent, including any trackers from a magnet link.
    /// Opening it again needs no network.
    pub bytes: Vec<u8>,
}

impl Metainfo {
    fn from_listing(listing: &ListOnlyResponse) -> Self {
        Self {
            info_hash: listing.info_hash.as_string(),
            name: listing
                .info
                .name()
                .map(|n| n.into_owned())
                .unwrap_or_default(),
            files: files(&listing.info),
            bytes: listing.torrent_bytes.to_vec(),
        }
    }
}

/// Saved metainfo, read without a session.
pub fn saved(metainfo: &[u8]) -> anyhow::Result<Metainfo> {
    let torrent =
        librqbit::torrent_from_bytes(metainfo).context("cannot read the torrent's metainfo")?;
    let info = torrent
        .info
        .data
        .validate()
        .context("the torrent's metainfo is invalid")?;
    Ok(Metainfo {
        info_hash: torrent.info_hash.as_string(),
        name: info.name().map(|n| n.into_owned()).unwrap_or_default(),
        files: files(&info),
        bytes: metainfo.to_vec(),
    })
}

fn files<B: AsRef<[u8]>>(info: &ValidatedTorrentMetaV1Info<B>) -> Vec<TorrentFile> {
    info.iter_file_details()
        .map(|f| TorrentFile::new(f.filename.to_vec().join("/"), f.len))
        .collect()
}

/// A librqbit session. DHT persistence, local service discovery, UPnP,
/// session persistence and the HTTP API stay off, and it accepts no incoming
/// peers unless it is a test seeder.
pub struct Engine {
    session: Arc<Session>,
    /// There until the engine is dropped.
    runtime: Option<Runtime>,
    discovery: Discovery,
    /// Cache folders in use. They are released only after the runtime has
    /// dropped every task and file the session held: see [`Ending`].
    entries: Mutex<Vec<Entry>>,
    /// Closed as the engine stops, so that nothing of it writes after.
    gate: Arc<webseed::Gate>,
    /// The pieces on record for the cache entries this engine opens: see
    /// [`Engine::resume`].
    have: Arc<OfferedBitVFactory>,
    /// The cache entry of each torrent this engine opened, by info hash.
    kept: Mutex<HashMap<String, Kept>>,
    /// The files it streams, by info hash and index: see [`Engine::held`].
    streamed: Mutex<HashMap<(String, usize), Streamed>>,
}

/// A file an engine streams, for reading what is here of it.
struct Streamed {
    pieces: held::Pieces,
    layout: webseed::Layout,
    folder: PathBuf,
}

/// A cache entry an engine has open: its folder, and the pieces that were
/// on record for it when it was opened.
struct Kept {
    folder: PathBuf,
    was: Option<Vec<u8>>,
}

/// The file in a cache entry that says which pieces it holds, written when
/// an engine closes the entry and taken away while one has it open.
const HAVE: &str = ".torflix-have";
/// What that file begins with, before the bitfield.
const HAVE_MAGIC: &[u8; 8] = b"TFXHAVE1";

/// Put on record which pieces the cache entry in `folder` holds.
fn keep_have(folder: &Path, have: &[u8]) {
    let (part, file) = (folder.join(format!("{HAVE}.part")), folder.join(HAVE));
    let mut bytes = HAVE_MAGIC.to_vec();
    bytes.extend_from_slice(have);
    let kept = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &file));
    if kept.is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// The pieces on record for the cache entry in `folder`: none while an
/// engine has it open.
fn recorded(folder: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(folder.join(HAVE)).ok()?;
    bytes.strip_prefix(HAVE_MAGIC).map(<[u8]>::to_vec)
}

/// Whether the pieces of the cache entry in `folder` are on record.
pub fn is_recorded(folder: &Path) -> bool {
    folder.join(HAVE).is_file()
}

/// Whether `piece` is set in a record.
fn has_bit(have: &[u8], piece: u32) -> bool {
    have.get(piece as usize / 8)
        .is_some_and(|byte| byte & (0x80 >> (piece % 8)) != 0)
}

/// Keep of the cache entry in `folder` only what `wanted` names, byte ranges
/// by file, and give the disk space of the rest back: the episodes of a
/// season pack that were watched, or most of one that only a start is wanted
/// of. No engine may have the entry open. Pieces stay whole, so nothing that
/// is wanted is fetched again.
pub fn keep_only_parts(
    folder: &Path,
    metainfo: &[u8],
    wanted: &[(usize, Vec<(u64, u64)>)],
) -> anyhow::Result<()> {
    let layout = parse(metainfo)?;
    let total = layout.hashes.len();
    let mut needed = vec![false; total];
    for (index, ranges) in wanted {
        layout.path_in(folder, *index)?;
        for (start, end) in ranges {
            let end = layout.files[*index].len.min(*end);
            if *start < end {
                for piece in layout.pieces_of(*index, *start, end) {
                    needed[piece as usize] = true;
                }
            }
        }
    }
    // Away until the files match it again: a crash meanwhile leaves none,
    // and everything is checked at the next open.
    let have = recorded(folder);
    let _ = std::fs::remove_file(folder.join(HAVE));
    for (index, file) in layout.files.iter().enumerate() {
        if file.padding || file.len == 0 {
            continue;
        }
        let path = layout.path_in(folder, index)?;
        let mut pieces = layout.file_pieces(index);
        let missing = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        if !pieces.clone().any(|piece| needed[piece as usize]) {
            match std::fs::remove_file(&path) {
                Err(e) if !missing(&e) => return Err(e.into()),
                _ => continue,
            }
        }
        let on_disk = match std::fs::File::options().write(true).open(&path) {
            Ok(on_disk) => on_disk,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        webseed::sparse(&on_disk);
        let length = on_disk.metadata()?.len().min(file.len);
        while let Some(first) = pieces.find(|piece| !needed[*piece as usize]) {
            let last = pieces
                .by_ref()
                .find(|piece| needed[*piece as usize])
                .unwrap_or(pieces.end);
            let within = |at: u64| at.saturating_sub(file.offset).min(length);
            let start = within(layout.piece_range(first).0);
            let end = within(layout.piece_range(last - 1).1);
            if start < end {
                space::punch(&on_disk, start, end)?;
            }
        }
    }
    if let Some(mut have) = have {
        for piece in 0..have.len() as u32 * 8 {
            if !needed.get(piece as usize).is_some_and(|needed| *needed) {
                have[piece as usize / 8] &= !(0x80 >> (piece % 8));
            }
        }
        keep_have(folder, &have);
    }
    Ok(())
}

/// The disk space each file of a torrent takes in the cache entry `folder`.
pub fn on_disk(folder: &Path, metainfo: &[u8]) -> anyhow::Result<Vec<u64>> {
    let layout = parse(metainfo)?;
    let size = |index| -> io::Result<u64> {
        match cache::allocated(&layout.path_in(folder, index)?, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            size => size,
        }
    };
    let sizes = (0..layout.files.len()).map(size);
    Ok(sizes.collect::<io::Result<_>>()?)
}

/// How long a stopping engine waits for its runtime to end once nothing of
/// it can write any more. Ending takes a few milliseconds, unless one of
/// the runtime's threads is stuck in the operating system: the lookup of a
/// tracker's name can take many seconds there, and cannot be interrupted.
const STOP_WAIT: Duration = Duration::from_millis(250);

/// What is left of a stopped engine, dropped in this order: the cache
/// folders are released only after the runtime has ended every task and
/// every thread, and with them closed every file the session held.
struct Ending {
    session: Arc<Session>,
    runtime: Runtime,
    entries: Vec<Entry>,
}

impl Ending {
    /// End it, waiting for every thread of the runtime.
    fn end(self) {
        let Self {
            session,
            runtime,
            entries,
        } = self;
        drop(session);
        drop(runtime);
        drop(entries);
    }
}

impl Engine {
    /// A session that only talks to peers it is given. `listen` accepts
    /// incoming peers, which only a seeder needs. `upload_bps` throttles this
    /// session's uploads.
    pub fn new(
        folder: &Path,
        listen: Option<SocketAddr>,
        upload_bps: Option<NonZeroU32>,
    ) -> anyhow::Result<Self> {
        let limits = Limits {
            upload_bps,
            ..Limits::default()
        };
        Self::build(folder, listen, limits, Discovery::Named)
    }

    /// A session that also announces to the torrent's trackers, to measure
    /// whether a public swarm can serve a provider's torrent. DHT and web
    /// seeds stay off.
    pub fn with_trackers(folder: &Path) -> anyhow::Result<Self> {
        Self::build(folder, None, Limits::default(), Discovery::Trackers)
    }

    /// A session for the viewer's own torrents. Trackers and the DHT find
    /// peers, which see this computer's address and receive uploads up to
    /// `limits`. The DHT keeps nothing between runs. Torrents with web seeds
    /// are read from those when no peer is named.
    pub fn public(folder: &Path, limits: Limits) -> anyhow::Result<Self> {
        Self::build(folder, None, limits, Discovery::Public)
    }

    fn build(
        folder: &Path,
        listen: Option<SocketAddr>,
        limits: Limits,
        discovery: Discovery,
    ) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("torflix-torrent")
            .build()?;
        let have = Arc::new(OfferedBitVFactory::default());
        let session = runtime.block_on(Session::new_with_opts(
            folder.to_owned(),
            SessionOptions {
                dht: (discovery == Discovery::Public).then(|| DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                disable_trackers: discovery == Discovery::Named,
                disable_local_service_discovery: true,
                persistence: None,
                fastresume: false,
                have: Some(have.clone()),
                listen: listen.map(|listen_addr| ListenerOptions {
                    listen_addr,
                    ..Default::default()
                }),
                ratelimits: LimitsConfig {
                    upload_bps: limits.upload_bps,
                    download_bps: limits.download_bps,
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
            runtime: Some(runtime),
            discovery,
            gate: Arc::default(),
            have,
            kept: Mutex::default(),
            streamed: Mutex::default(),
        })
    }

    /// Let the torrent that is about to be added to the cache entry in
    /// `folder` start from what is on record there. librqbit hashes every
    /// byte of a torrent's files when it is added, the holes of a sparse
    /// cache file included: twenty seconds for a file of ten gigabytes,
    /// before the first byte is read, each time a saved title is played. An
    /// engine that stops puts on record which pieces each entry holds
    /// ([`HAVE`]), and the next one takes the record instead of hashing:
    /// librqbit still checks a few of the pieces it claims.
    ///
    /// The record is taken away while the entry is open. An engine that
    /// does not stop cleanly leaves none, and everything is hashed again,
    /// so a piece that was being written is never taken for whole.
    fn resume<I>(&self, info_hash: I, key: String, folder: &Path)
    where
        I: Into<librqbit::dht::Id20>,
    {
        let mut kept = self.kept.lock().unwrap();
        if kept.contains_key(&key) {
            return;
        }
        let have = recorded(folder);
        let _ = std::fs::remove_file(folder.join(HAVE));
        if let Some(have) = &have {
            self.have.offer(info_hash.into(), have.clone());
        }
        kept.insert(
            key,
            Kept {
                folder: folder.to_owned(),
                was: have,
            },
        );
    }

    fn runtime(&self) -> &Runtime {
        self.runtime
            .as_ref()
            .expect("an engine has its runtime until it is dropped")
    }

    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.listen_addr()
    }

    /// Change how fast this engine uploads, in bytes per second. None: as
    /// fast as its peers take it.
    pub fn set_upload_limit(&self, bytes_per_second: Option<NonZeroU32>) {
        self.session.ratelimits.set_upload_bps(bytes_per_second);
    }

    /// Create a single-file torrent for `file` and seed it from its folder,
    /// or a torrent of every file in a folder. Returns the metainfo once
    /// the existing data has been verified.
    pub fn seed(&self, file: &Path) -> anyhow::Result<Vec<u8>> {
        self.seed_pieces(file, None)
    }

    /// [`Self::seed`] with pieces of a given length.
    pub fn seed_pieces(&self, file: &Path, piece_length: Option<u32>) -> anyhow::Result<Vec<u8>> {
        let whole = file.canonicalize()?;
        let folder = match whole.is_dir() {
            true => whole.as_path(),
            false => whole.parent().context("file has no parent folder")?,
        }
        .to_string_lossy()
        .into_owned();
        self.runtime().block_on(async {
            let torrent = create_torrent(
                file,
                CreateTorrentOptions {
                    piece_length,
                    ..Default::default()
                },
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

    /// List a torrent without adding it. Parsing saved bytes needs no
    /// network. A magnet link resolves through the named peers and, for a
    /// public session, trackers and the DHT.
    async fn list(
        &self,
        add: AddTorrent<'_>,
        peers: &[SocketAddr],
        cancel: &Cancel,
    ) -> anyhow::Result<ListOnlyResponse> {
        let resolve = self.session.add_torrent(
            add,
            Some(AddTorrentOptions {
                list_only: true,
                initial_peers: Some(peers.to_vec()),
                ..Default::default()
            }),
        );
        let response = tokio::select! {
            biased;
            _ = cancel.0.cancelled() => return Err(Cancelled.into()),
            response = tokio::time::timeout(RESOLVE_TIMEOUT, resolve) => {
                response.context("timed out resolving the torrent's metadata")??
            }
        };
        let AddTorrentResponse::ListOnly(listing) = response else {
            bail!("torrent is already open");
        };
        // librqbit creates every file of a torrent below its folder, and a
        // part such as `C:x` would replace the folder on Windows.
        for file in listing.info.iter_file_details() {
            for part in file.filename.iter_components() {
                let mut parts = Path::new(&*part).components();
                if !matches!(
                    (parts.next(), parts.next()),
                    (Some(std::path::Component::Normal(_)), None)
                ) {
                    bail!("a file in the torrent has an unsafe name");
                }
            }
        }
        Ok(listing)
    }

    /// Resolve a magnet link or read a `.torrent` file.
    pub fn resolve(
        &self,
        input: &str,
        peers: Vec<SocketAddr>,
        cancel: &Cancel,
    ) -> anyhow::Result<Metainfo> {
        let add = if input.starts_with("magnet:") {
            AddTorrent::from_url(input)
        } else {
            let len = std::fs::metadata(input)
                .context("cannot read the torrent file")?
                .len();
            if len > METAINFO_MAX_BYTES {
                bail!("the torrent file is larger than 16 MiB");
            }
            AddTorrent::from_bytes(std::fs::read(input).context("cannot read the torrent file")?)
        };
        let listing = self.runtime().block_on(self.list(add, &peers, cancel))?;
        Ok(Metainfo::from_listing(&listing))
    }

    /// Parse saved metainfo. Needs no network.
    pub fn read(&self, metainfo: &[u8]) -> anyhow::Result<Metainfo> {
        let listing = self.runtime().block_on(self.list(
            AddTorrent::from_bytes(metainfo.to_vec()),
            &[],
            &Cancel::new(),
        ))?;
        Ok(Metainfo::from_listing(&listing))
    }

    /// Pause every torrent of the session but the one with this info hash,
    /// which keeps its peers. For an engine that read the starts of several
    /// and goes on with one of them.
    pub fn keep_only(&self, info_hash: &str) {
        self.runtime().block_on(async {
            let others: Vec<_> = self.session.with_torrents(|all| {
                all.filter(|(_, torrent)| torrent.info_hash().as_string() != info_hash)
                    .map(|(_, torrent)| torrent.clone())
                    .collect()
            });
            for torrent in &others {
                // One that is paused already, or failed, has nothing to stop.
                let _ = self.session.pause(torrent).await;
            }
        });
    }

    /// Add a `.torrent` file or magnet link and stream its largest MKV or MP4
    /// file. Probes and tests use it. The app resolves once, saves the
    /// metainfo and opens files with [`Engine::open_file`].
    pub fn open(
        &self,
        torrent: &str,
        peers: Vec<SocketAddr>,
        cache: &Cache,
    ) -> anyhow::Result<Stream> {
        let cancel = Cancel::new();
        let metainfo = self.resolve(torrent, peers.clone(), &cancel)?;
        let index = default_video(&metainfo.files).context("torrent has no MKV or MP4 file")?;
        self.open_file(&metainfo.bytes, index, peers, cache, &cancel)
    }

    /// Stream file `index` of the torrent in `metainfo` from a cache folder
    /// named after the info hash. No file is selected for download, so
    /// librqbit fetches only the pieces in each stream's read-ahead window.
    /// Verified pieces already cached are reused after librqbit checks them.
    ///
    /// A torrent with BEP 19 web seeds is read from them when no peer is
    /// named and the session does not insist on its swarm. librqbit cannot
    /// fetch from web seeds, and the Internet Archive and PeerTube rarely
    /// have peers.
    pub fn open_file(
        &self,
        metainfo: &[u8],
        index: usize,
        peers: Vec<SocketAddr>,
        cache: &Cache,
        cancel: &Cancel,
    ) -> anyhow::Result<Stream> {
        self.open_limited(metainfo, index, peers, cache, None, cancel)
    }

    /// As [`Engine::open_file`], for reading something beside what this
    /// engine plays. A torrent it did not have yet, or had put to rest, takes
    /// at most `download_bps` bytes a second from its peers and rests again
    /// once the returned [`Beside`] is dropped. One it plays from keeps its
    /// own limits and goes on.
    pub fn open_beside(
        self: &Arc<Self>,
        metainfo: &[u8],
        index: usize,
        peers: Vec<SocketAddr>,
        cache: &Cache,
        download_bps: Option<NonZeroU32>,
        cancel: &Cancel,
    ) -> anyhow::Result<(Stream, Beside)> {
        let info_hash = saved(metainfo)?.info_hash;
        // Before it opens: opening wakes a torrent that rests.
        let playing = self.find(&info_hash).is_some_and(|t| !t.is_paused());
        let beside = Beside {
            engine: self.clone(),
            rests: (!playing).then_some(info_hash),
        };
        let stream = self.open_limited(metainfo, index, peers, cache, download_bps, cancel)?;
        Ok((stream, beside))
    }

    /// The torrent `info_hash`, if this engine has it.
    fn find(&self, info_hash: &str) -> Option<Arc<ManagedTorrent>> {
        self.session.with_torrents(|all| {
            all.map(|(_, torrent)| torrent)
                .find(|torrent| torrent.info_hash().as_string() == info_hash)
                .cloned()
        })
    }

    fn open_limited(
        &self,
        metainfo: &[u8],
        index: usize,
        peers: Vec<SocketAddr>,
        cache: &Cache,
        download_bps: Option<NonZeroU32>,
        cancel: &Cancel,
    ) -> anyhow::Result<Stream> {
        self.runtime().block_on(async {
            let listing = self
                .list(AddTorrent::from_bytes(metainfo.to_vec()), &[], cancel)
                .await?;
            let file = file_of(&listing, index)?;
            let entry = cache.entry(&listing.info_hash.as_string())?;
            let folder = entry.path().to_owned();
            self.entries.lock().unwrap().push(entry);
            let opened = self
                .open_in(&listing, index, peers, &folder, false, download_bps, cancel)
                .await?;
            self.streamed.lock().unwrap().insert(
                (listing.info_hash.as_string(), index),
                Streamed {
                    pieces: match &opened.source {
                        Source::Swarm { handle, .. } => held::Pieces::Swarm(Arc::downgrade(handle)),
                        Source::Web { seed, .. } => held::Pieces::Web(Arc::downgrade(seed)),
                    },
                    layout: layout(&listing.info),
                    folder: folder.clone(),
                },
            );
            Ok(Stream {
                name: file.path,
                size: file.size,
                folder,
                cache: cache.clone(),
                source: opened.source,
                runtime: self.runtime().handle().clone(),
                gate: self.gate.clone(),
                reader: opened.reader,
                state: opened.state,
            })
        })
    }

    /// How many bytes of each of `ranges` of file `index` of `info_hash` are
    /// here and checked. None when this engine does not stream that file.
    pub fn verified(
        &self,
        info_hash: &str,
        index: usize,
        ranges: &[(u64, u64)],
    ) -> Option<Vec<u64>> {
        let streamed = self.streamed.lock().unwrap();
        let of = streamed.get(&(info_hash.to_owned(), index))?;
        download::bytes_in(&of.layout, index, ranges, |piece| Ok(of.pieces.has(piece))).ok()
    }

    /// What is on disk of file `index` of `info_hash`, which this engine
    /// streams: a reader that never waits and never has anything fetched.
    /// None when it does not stream that file. It fails once the engine has
    /// stopped.
    pub fn held(&self, info_hash: &str, index: usize) -> Option<Held> {
        let streamed = self.streamed.lock().unwrap();
        let of = streamed.get(&(info_hash.to_owned(), index))?;
        // Checked here because reads below index by piece.
        of.layout.check().ok()?;
        Some(Held::new(
            of.pieces.clone(),
            of.layout.clone(),
            index,
            &of.folder,
        ))
    }

    /// Open a stream of file `index` with the torrent's files below
    /// `folder`, at the paths librqbit uses. A `download` selects the file,
    /// so librqbit fetches all of it, and makes a web seed store whole
    /// pieces. Otherwise only the pieces around the read position come.
    /// `download_bps` limits this torrent alone, when it is new here.
    #[allow(clippy::too_many_arguments)]
    async fn open_in(
        &self,
        listing: &ListOnlyResponse,
        index: usize,
        peers: Vec<SocketAddr>,
        folder: &Path,
        download: bool,
        download_bps: Option<NonZeroU32>,
        cancel: &Cancel,
    ) -> anyhow::Result<Opened> {
        let state = Arc::new(ReadState::default());
        let seeds = if peers.is_empty() && self.discovery != Discovery::Trackers {
            webseed::web_seeds(&listing.torrent_bytes)
        } else {
            Vec::new()
        };
        if !seeds.is_empty() {
            let layout = layout(&listing.info);
            let seed = webseed::WebSeed::new(
                layout.clone(),
                seeds.clone(),
                index,
                download,
                webseed::Tree::new(folder, true).behind(self.gate.clone()),
                self.runtime().handle().clone(),
                USER_AGENT,
            )?;
            return Ok(Opened {
                source: Source::Web {
                    seed: seed.clone(),
                    layout,
                    seeds,
                },
                reader: Reader {
                    cancel: seed.stop(),
                    nudge: Arc::default(),
                    stream: Box::new(webseed::WebSeedFile::new(seed)),
                    runtime: self.runtime().handle().clone(),
                    state: state.clone(),
                },
                state,
            });
        }
        // A cache entry starts from what is on record for it. A download
        // is in a folder of the viewer's, where nothing else is written.
        if !download {
            self.resume(listing.info_hash, listing.info_hash.as_string(), folder);
        }
        let add = async {
            let handle = self
                .session
                .add_torrent(
                    AddTorrent::from_bytes(listing.torrent_bytes.clone()),
                    Some(AddTorrentOptions {
                        // Paused until its stream exists. A peer that
                        // connects before then has nothing the torrent
                        // needs yet: librqbit drops it and leaves it alone
                        // for ten seconds or more, which makes a torrent
                        // with few peers look dead.
                        paused: true,
                        only_files: Some(if download { vec![index] } else { Vec::new() }),
                        output_folder: Some(folder.to_string_lossy().into_owned()),
                        overwrite: true,
                        initial_peers: Some(peers.clone()),
                        ratelimits: LimitsConfig {
                            download_bps,
                            upload_bps: None,
                        },
                        ..Default::default()
                    }),
                )
                .await?
                .into_handle()
                .context("torrent was not added")?;
            let stream = handle.clone().stream(index).await?;
            // Not when the session already had it running.
            let rested = handle.is_paused();
            if rested {
                self.session.unpause(&handle).await?;
            }
            // It may have been added for another use, with that one's limit.
            // What plays keeps its own beside something that is limited.
            if rested || download_bps.is_none() {
                handle.set_download_limit(download_bps);
            }
            anyhow::Ok((handle, stream))
        };
        // Checking cached pieces can take a while. Quitting must not wait.
        let (handle, stream) = tokio::select! {
            biased;
            _ = cancel.0.cancelled() => return Err(Cancelled.into()),
            added = add => added?,
        };
        Ok(Opened {
            source: Source::Swarm { handle, index },
            reader: Reader {
                stream: Box::new(stream),
                runtime: self.runtime().handle().clone(),
                cancel: CancellationToken::new(),
                nudge: Arc::default(),
                state: state.clone(),
            },
            state,
        })
    }
}

/// What was opened beside what an engine plays: see [`Engine::open_beside`].
/// Keep it while the stream is read, and drop the reader first.
pub struct Beside {
    engine: Arc<Engine>,
    /// The torrent to put to rest, unless it plays too.
    rests: Option<String>,
}

impl Drop for Beside {
    /// Nothing of the torrent is asked for or sent from here on. It keeps
    /// what arrived, and the engine puts that on record when it stops.
    fn drop(&mut self) {
        let Some(torrent) = self.rests.take().and_then(|hash| self.engine.find(&hash)) else {
            return;
        };
        self.engine.runtime().block_on(async {
            // One that is paused already, or failed, has nothing to stop.
            let _ = self.engine.session.pause(&torrent).await;
        });
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        let session = self.session.clone();
        // Stop every torrent and every task of the session. librqbit's own
        // `Session::stop` does the same and then sleeps a second in the
        // hope that its tasks have ended; here the runtime is ended next,
        // which ends them for certain.
        let paused = runtime.block_on(async {
            let torrents: Vec<_> =
                session.with_torrents(|all| all.map(|(_, torrent)| torrent.clone()).collect());
            let mut paused = true;
            for torrent in &torrents {
                // One that is paused already, or failed, has nothing to stop.
                let _ = session.pause(torrent).await;
                // Pausing takes a running torrent's files from its tasks:
                // a write in progress finishes first, and one that comes
                // after finds no file. One still checking its files only
                // notes the request.
                paused &= torrent.with_state(|state| {
                    matches!(
                        state,
                        ManagedTorrentState::Paused(_) | ManagedTorrentState::Error(_)
                    )
                });
            }
            // What each cache entry holds goes on record for the engine
            // that opens it next. A torrent that never got past checking
            // its files wrote nothing: what was on record still holds.
            let kept = std::mem::take(&mut *self.kept.lock().unwrap());
            for torrent in &torrents {
                let Some(Kept { folder, was }) = kept.get(&torrent.info_hash().as_string()) else {
                    continue;
                };
                let have = torrent
                    .paused_have()
                    .or_else(|| was.clone().filter(|_| torrent.is_initializing()));
                if let Some(have) = have {
                    keep_have(folder, &have);
                }
            }
            session.cancellation_token().cancel();
            // A turn for the tasks to see it and let go of their sockets.
            tokio::task::yield_now().await;
            paused
        });
        // The same for what this crate writes itself: pieces from web seeds.
        self.gate.close();
        let listening = session.listen_addr().is_some();
        let ending = Ending {
            session,
            runtime,
            entries: std::mem::take(&mut *self.entries.lock().unwrap()),
        };
        if !paused || listening {
            // A torrent still checking its files can write to them, and a
            // listener's port is free only once its task has ended: wait
            // for the runtime, however long it takes.
            return ending.end();
        }
        // From here nothing of this engine writes below its cache folders,
        // so another engine may open them. Ending the runtime waits for
        // every thread it started, and the lookup of a tracker's name can
        // sit in the operating system for many seconds. Every Play, every
        // search and every turn of a preparation stops an engine: none of
        // them waits for that. The rest ends on a thread of its own, and
        // the cache folders stay in use until it has.
        let (done, ended) = std::sync::mpsc::channel::<()>();
        let end = move || {
            let _done = done;
            ending.end();
        };
        // A thread that cannot start drops the closure here, and with it
        // what is left of the engine, in the same order.
        let spawned = std::thread::Builder::new()
            .name("torflix-torrent-stop".into())
            .spawn(end);
        if spawned.is_ok() {
            let _ = ended.recv_timeout(STOP_WAIT);
        }
    }
}

/// File `index` of a listed torrent.
fn file_of(listing: &ListOnlyResponse, index: usize) -> anyhow::Result<TorrentFile> {
    files(&listing.info)
        .into_iter()
        .nth(index)
        .context("the torrent has no such file")
}

/// A stream opened by [`Engine::open_in`].
struct Opened {
    source: Source,
    reader: Reader,
    state: Arc<ReadState>,
}

/// File offsets, piece hashes and padding, for reading from web seeds.
fn layout<B: AsRef<[u8]>>(info: &ValidatedTorrentMetaV1Info<B>) -> webseed::Layout {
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

/// The layout of saved metainfo, without a session. Refuses piece hashes
/// that do not cover the files.
fn parse(metainfo: &[u8]) -> anyhow::Result<webseed::Layout> {
    let torrent =
        librqbit::torrent_from_bytes(metainfo).context("cannot read the torrent's metainfo")?;
    let info = torrent
        .info
        .data
        .validate()
        .context("the torrent's metainfo is invalid")?;
    let layout = layout(&info);
    layout.check()?;
    Ok(layout)
}

pub struct Stream {
    /// Path of the selected file inside the torrent.
    pub name: String,
    pub size: u64,
    /// The torrent's cache folder.
    folder: PathBuf,
    cache: Cache,
    source: Source,
    runtime: Handle,
    /// Its engine's, for what it writes below the cache folder.
    gate: Arc<webseed::Gate>,
    reader: Reader,
    state: Arc<ReadState>,
}

/// Where the stream's verified bytes come from.
enum Source {
    Swarm {
        handle: Arc<ManagedTorrent>,
        index: usize,
    },
    Web {
        seed: Arc<webseed::WebSeed>,
        /// For reading sidecars from the same seeds.
        layout: webseed::Layout,
        seeds: Vec<String>,
    },
}

/// What the reader is doing, for the status line.
#[derive(Default)]
struct ReadState {
    /// When the read in progress began.
    waiting: Mutex<Option<Instant>>,
}

/// Verified bytes of one file, including pieces reused from the cache.
#[cfg(test)]
fn verified(handle: &ManagedTorrent, index: usize) -> u64 {
    handle
        .stats()
        .file_progress
        .get(index)
        .copied()
        .unwrap_or_default()
}

/// One sample of a stream's transfer, described for the controls panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    /// `Torrent` or `Web seed`.
    pub source: &'static str,
    /// Web seed host.
    pub host: Option<String>,
    /// Verified bytes of the playing file.
    pub verified: u64,
    pub size: u64,
    /// Mbit/s over the last few seconds.
    pub rate: f64,
    /// Bytes peers or the web seed have sent since the stream opened,
    /// whether or not their pieces are complete yet.
    pub received: u64,
    /// Connected peers. A web seed has none.
    pub peers: Option<usize>,
    /// How long the current read has waited for data.
    pub waiting: Option<Duration>,
    /// Cache use, or empty when the stream is not cached.
    pub cache: String,
    /// The player is short of data, so a waiting read holds up playback.
    /// Otherwise it is only reading ahead.
    pub starving: bool,
}

impl Transfer {
    pub fn stalled(&self) -> bool {
        self.starving && self.waiting.is_some_and(|w| w >= STALL)
    }

    /// A few plain words for the viewer waiting on it: who sends, how
    /// fast, and why it waits.
    pub fn summary(&self) -> String {
        let seconds = self.waiting.map_or(0, |w| w.as_secs());
        if self.stalled() {
            return match self.peers {
                Some(0) => format!("Waiting {seconds} s: nobody is sharing it right now"),
                Some(_) => format!("Waiting {seconds} s: peers are not sending this part yet"),
                None => format!("Waiting {seconds} s: the web server is not answering"),
            };
        }
        let who = match self.peers {
            Some(0) => "Looking for peers".to_owned(),
            Some(1) => "1 peer".to_owned(),
            Some(n) => format!("{n} peers"),
            None => match &self.host {
                Some(host) => format!("From {host}"),
                None => "From a web server".to_owned(),
            },
        };
        if self.rate >= 0.05 {
            format!("{who} · {:.1} Mbit/s", self.rate)
        } else {
            who
        }
    }

    pub fn describe(&self) -> String {
        let mb = |bytes: u64| bytes as f64 / 1e6;
        let mut line = format!(
            "{}   {:.1} of {:.1} MB verified   {:.1} Mbit/s",
            self.source,
            mb(self.verified),
            mb(self.size),
            self.rate
        );
        if let Some(peers) = self.peers {
            line += &format!("   {peers} {}", if peers == 1 { "peer" } else { "peers" });
        }
        if let Some(host) = &self.host {
            line += &format!("   {host}");
        }
        if !self.cache.is_empty() {
            line += &format!("   ·   {}", self.cache);
        }
        let seconds = if self.starving {
            self.waiting.map_or(0, |w| w.as_secs())
        } else {
            0
        };
        if self.stalled() {
            line += &match self.peers {
                Some(0) => format!(
                    "   ·   Stalled {seconds} s: no peers. Keep waiting, or stop and replace the source"
                ),
                Some(_) => format!(
                    "   ·   Stalled {seconds} s: peers are not sending this part. Keep waiting, or stop and replace the source"
                ),
                None => format!("   ·   Stalled {seconds} s: the web seed is not answering"),
            };
        } else if seconds >= 2 {
            line += &format!("   ·   Waiting {seconds} s for data");
        } else if self.verified == 0 && self.peers == Some(0) {
            line += "   ·   Looking for peers";
        }
        line
    }
}

/// Mbit/s between the oldest sample in the window and now.
fn sustained(history: &mut VecDeque<(Instant, u64)>, now: Instant, bytes: u64) -> f64 {
    history.push_back((now, bytes));
    while history.len() > 2 && now.duration_since(history[1].0) >= RATE_WINDOW {
        history.pop_front();
    }
    let (then, before) = history[0];
    let seconds = now.duration_since(then).as_secs_f64();
    if seconds < 0.001 {
        return 0.;
    }
    bytes.saturating_sub(before) as f64 * 8. / 1e6 / seconds
}

impl Stream {
    /// The transfer now. Counts only the streamed file's verified bytes,
    /// with the rate averaged over the last ten seconds. `starving` says
    /// whether the reader is short of data, as [`Transfer::starving`].
    pub fn transfer(&self) -> impl Fn(bool) -> Transfer + Send + 'static {
        let size = self.size;
        let cache = self.cache.clone();
        let state = self.state.clone();
        let source = match &self.source {
            Source::Swarm { handle, index } => Ok((handle.clone(), *index)),
            Source::Web { seed, .. } => Err(seed.clone()),
        };
        let history = Mutex::new(VecDeque::new());
        let idle = Mutex::new(None);
        move |starving| {
            let now = Instant::now();
            // What the other entries hold is read from the disk, and hardly
            // changes while this one plays.
            let others = {
                let mut idle = idle.lock().unwrap();
                match *idle {
                    Some((at, usage)) if now - at < IDLE_EVERY => usage,
                    _ => {
                        let usage = cache.idle_usage().ok();
                        *idle = Some((now, usage));
                        usage
                    }
                }
            };
            let waiting = state.waiting.lock().unwrap().map(|since| now - since);
            let (source, host, verified, counter, peers) = match &source {
                Ok((handle, index)) => {
                    let stats = handle.stats();
                    // Bytes from peers. Nothing is selected for download, so
                    // librqbit's progress counts none of them.
                    let (peers, fetched) = stats.live.as_ref().map_or((0, 0), |live| {
                        (live.snapshot.peer_stats.live, live.snapshot.fetched_bytes)
                    });
                    let file = stats.file_progress.get(*index).copied().unwrap_or_default();
                    ("Torrent", None, file, fetched, Some(peers as usize))
                }
                Err(seed) => (
                    "Web seed",
                    Some(seed.host()),
                    seed.verified(),
                    seed.received(),
                    None,
                ),
            };
            let rate = sustained(&mut history.lock().unwrap(), now, counter);
            Transfer {
                source,
                host,
                verified,
                size,
                rate,
                received: counter,
                peers,
                waiting,
                cache: cache.status(others, verified),
                starving,
            }
        }
    }

    /// One line for the controls panel. See [`Stream::transfer`].
    pub fn status(&self) -> impl Fn(bool) -> String + Send + 'static {
        let transfer = self.transfer();
        move |starving| transfer(starving).describe()
    }

    /// Wakes blocked and future reads. It never blocks and may run on any thread.
    pub fn interrupt(&self) -> impl Fn() + Send + Sync + 'static {
        let cancel = self.reader.cancel.clone();
        move || cancel.cancel()
    }

    /// The torrent's cache folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Read a subtitle file of the same torrent into the cache folder, for
    /// the player to load beside the video. `path` is the file's path in the
    /// torrent, `language` a tag the player shows. Gives up after `timeout`.
    /// Returns where it went.
    pub fn sidecar(
        &self,
        index: usize,
        path: &str,
        language: Option<&str>,
        timeout: Duration,
        cancel: &Cancel,
    ) -> anyhow::Result<PathBuf> {
        self.beside()
            .sidecar(index, path, language, timeout, cancel)
    }

    /// What reads this torrent's subtitle files, for after the stream has
    /// gone to a player.
    pub fn beside(&self) -> Sidecars {
        Sidecars {
            folder: self.folder.clone(),
            source: match &self.source {
                Source::Swarm { handle, .. } => SidecarSource::Swarm(handle.clone()),
                Source::Web { layout, seeds, .. } => SidecarSource::Web {
                    layout: layout.clone(),
                    seeds: seeds.clone(),
                },
            },
            runtime: self.runtime.clone(),
            gate: self.gate.clone(),
        }
    }

    pub fn into_reader(self) -> Reader {
        self.reader
    }
}

/// Reads the subtitle files of a stream's torrent without the stream, which
/// a player may own by then. See [`Stream::beside`].
pub struct Sidecars {
    /// The torrent's cache folder.
    folder: PathBuf,
    source: SidecarSource,
    runtime: Handle,
    /// Its engine's, for what it writes below the cache folder.
    gate: Arc<webseed::Gate>,
}

enum SidecarSource {
    Swarm(Arc<ManagedTorrent>),
    Web {
        layout: webseed::Layout,
        seeds: Vec<String>,
    },
}

impl Sidecars {
    /// As [`Stream::sidecar`].
    pub fn sidecar(
        &self,
        index: usize,
        path: &str,
        language: Option<&str>,
        timeout: Duration,
        cancel: &Cancel,
    ) -> anyhow::Result<PathBuf> {
        let path = Path::new(path);
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
            .context("the subtitle file has no extension")?
            .to_ascii_lowercase();
        // The player shows the file name as the track's title. Keep it
        // readable but plain.
        let stem: String = path
            .file_stem()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || " -_".contains(c) {
                    c
                } else {
                    ' '
                }
            })
            .take(80)
            .collect();
        let language = language.filter(|l| l.chars().all(|c| c.is_ascii_alphabetic()));
        let bytes = self.runtime.block_on(async {
            let mut file: Box<dyn File> = match &self.source {
                SidecarSource::Swarm(handle) => Box::new(handle.clone().stream(index).await?),
                SidecarSource::Web { layout, seeds } => {
                    Box::new(webseed::WebSeedFile::new(webseed::WebSeed::new(
                        layout.clone(),
                        seeds.clone(),
                        index,
                        false,
                        webseed::Tree::new(&self.folder, true).behind(self.gate.clone()),
                        self.runtime.clone(),
                        USER_AGENT,
                    )?))
                }
            };
            let mut bytes = Vec::new();
            let mut limited = (&mut file).take(SIDECAR_MAX_BYTES + 1);
            let read = limited.read_to_end(&mut bytes);
            tokio::select! {
                biased;
                _ = cancel.0.cancelled() => return Err(Cancelled.into()),
                read = tokio::time::timeout(timeout, read) => {
                    read.context("timed out reading a subtitle file")??;
                }
            }
            anyhow::Ok(bytes)
        })?;
        if bytes.len() as u64 > SIDECAR_MAX_BYTES {
            bail!("the subtitle file is too large");
        }
        let folder = self.folder.join(".torflix-sidecars");
        std::fs::create_dir_all(&folder)?;
        // mpv reads the language from a `name.lang.ext` file name.
        let stem = stem.trim();
        let name = match language {
            Some(language) => format!("{index}-{stem}.{language}.{extension}"),
            None => format!("{index}-{stem}.{extension}"),
        };
        let target = folder.join(name);
        std::fs::write(&target, bytes)?;
        Ok(target)
    }
}

/// Blocking cursor over the selected file. Reads return only verified bytes
/// and wait for missing pieces, which the read position prioritizes.
pub struct Reader {
    stream: Box<dyn File>,
    runtime: Handle,
    cancel: CancellationToken,
    nudge: Arc<Notify>,
    state: Arc<ReadState>,
}

impl Reader {
    /// Ends the read that waits for data now, if there is one, with an
    /// error. Unlike [`Stream::interrupt`] the reader stays good: the next
    /// read starts where this one did. It never blocks and may run on any
    /// thread.
    pub fn nudge(&self) -> impl Fn() + Send + Sync + 'static {
        let nudge = self.nudge.clone();
        move || nudge.notify_waiters()
    }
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
            nudge,
            state,
        } = self;
        *state.waiting.lock().unwrap() = Some(Instant::now());
        let read = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(interrupted()),
                _ = nudge.notified() => Err(interrupted()),
                read = stream.read(buf) => read,
            }
        });
        *state.waiting.lock().unwrap() = None;
        read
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

    /// A thread of `engine`'s runtime that sits in a call nobody can
    /// interrupt, as the lookup of a dead tracker's name does, until the
    /// sender it returns is dropped.
    fn stuck_thread(engine: &Engine) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel();
        engine.runtime().spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = held.recv_timeout(Duration::from_secs(30));
        });
        running.recv().unwrap();
        release
    }

    /// An engine holding `key`'s cache folder as an open stream does, with
    /// data in it for a cache that keeps nothing to delete.
    fn holding(cache: &Cache, key: &str, engine: &Engine) {
        let entry = cache.entry(key).unwrap();
        std::fs::write(entry.path().join("data"), vec![1; 1 << 20]).unwrap();
        engine.entries.lock().unwrap().push(entry);
    }

    /// Whether the cache may delete `key`'s folder now.
    fn trimmed(cache: &Cache, key: &str) -> bool {
        cache.trim().unwrap();
        !cache.entry_path(key).exists()
    }

    /// Stopping an engine does not wait for a thread of its runtime that is
    /// stuck in the operating system. Nothing of the engine writes once the
    /// stop returns, and its cache folder stays in use until the runtime
    /// has really ended.
    #[test]
    fn a_stop_does_not_wait_for_a_stuck_thread() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(&dir.path().join("cache"), 0).unwrap();
        let key = "a".repeat(40);
        let engine = Engine::new(dir.path(), None, None).unwrap();
        holding(&cache, &key, &engine);
        let gate = engine.gate.clone();
        assert!(gate.enter().is_ok(), "a running engine writes");
        let release = stuck_thread(&engine);
        let started = Instant::now();
        drop(engine);
        let took = started.elapsed();
        assert!(took >= STOP_WAIT, "it waits a moment first: {took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        // Nothing of it writes any more,
        assert!(gate.enter().is_err());
        // and the cache leaves its folder alone while its runtime ends.
        assert!(!trimmed(&cache, &key));
        drop(release);
        let until = Instant::now() + Duration::from_secs(10);
        while !trimmed(&cache, &key) {
            assert!(Instant::now() < until, "the folder was never released");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// With nothing stuck, a stopped engine ends in a moment, and its
    /// folder is the cache's to trim again.
    #[test]
    fn a_stopped_engine_lets_go_of_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(&dir.path().join("cache"), 0).unwrap();
        let key = "b".repeat(40);
        let engine = Engine::new(dir.path(), None, None).unwrap();
        holding(&cache, &key, &engine);
        assert!(!trimmed(&cache, &key), "in use while the engine runs");
        let gate = engine.gate.clone();
        drop(engine);
        assert!(gate.enter().is_err());
        // Usually at once. On a busy machine the runtime may take longer
        // to end than the stop waits for it.
        let until = Instant::now() + Duration::from_secs(10);
        while !trimmed(&cache, &key) {
            assert!(Instant::now() < until, "the folder was never released");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// An engine that listens is waited for however long it takes: its port
    /// is free only once its runtime has ended.
    #[test]
    fn a_listening_engine_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let listen = Some((Ipv4Addr::LOCALHOST, 0).into());
        let engine = Engine::new(dir.path(), listen, None).unwrap();
        let release = stuck_thread(&engine);
        let wait = STOP_WAIT * 3;
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            drop(release);
        });
        drop(engine);
        assert!(started.elapsed() >= wait, "{:?}", started.elapsed());
    }

    #[test]
    fn rates_are_sustained_over_the_window() {
        let start = Instant::now();
        let mut history = VecDeque::new();
        assert_eq!(sustained(&mut history, start, 0), 0.);
        // 1 MB a second for 20 s, then nothing for 5 s.
        for s in 1..=20 {
            sustained(&mut history, start + Duration::from_secs(s), s * 1_000_000);
        }
        let rate = sustained(&mut history, start + Duration::from_secs(25), 20_000_000);
        assert!((3.0..=6.0).contains(&rate), "{rate}");
        assert!(history.len() <= 12, "old samples are dropped");
    }

    #[test]
    fn the_viewer_is_told_who_sends_and_why_it_waits() {
        let mut transfer = Transfer {
            source: "Torrent",
            host: None,
            verified: 2_000_000,
            size: 10_000_000,
            rate: 4.25,
            received: 2_000_000,
            peers: Some(12),
            waiting: None,
            cache: String::new(),
            starving: true,
        };
        assert_eq!(transfer.summary(), "12 peers · 4.2 Mbit/s");
        transfer.peers = Some(0);
        transfer.rate = 0.;
        assert_eq!(transfer.summary(), "Looking for peers");
        transfer.waiting = Some(Duration::from_secs(25));
        assert_eq!(
            transfer.summary(),
            "Waiting 25 s: nobody is sharing it right now"
        );
        transfer.peers = Some(3);
        assert_eq!(
            transfer.summary(),
            "Waiting 25 s: peers are not sending this part yet"
        );
    }

    #[test]
    fn stalls_are_described_with_their_cause() {
        let mut transfer = Transfer {
            source: "Torrent",
            host: None,
            verified: 2_000_000,
            size: 10_000_000,
            rate: 1.25,
            received: 2_000_000,
            peers: Some(0),
            waiting: Some(Duration::from_secs(25)),
            cache: "Cache   1 of 2048 MiB".into(),
            starving: true,
        };
        assert_eq!(
            transfer.describe(),
            "Torrent   2.0 of 10.0 MB verified   1.2 Mbit/s   0 peers   ·   Cache   1 of 2048 MiB   ·   Stalled 25 s: no peers. Keep waiting, or stop and replace the source"
        );
        transfer.peers = Some(3);
        assert!(transfer.describe().contains("peers are not sending"));
        // A read-ahead waiting while the player has data is no stall.
        transfer.starving = false;
        assert!(!transfer.stalled());
        assert!(transfer.describe().ends_with("Cache   1 of 2048 MiB"));
        transfer.starving = true;
        transfer.waiting = Some(Duration::from_secs(4));
        assert!(!transfer.stalled());
        assert!(transfer.describe().ends_with("Waiting 4 s for data"));
        transfer.waiting = None;
        transfer.verified = 0;
        transfer.peers = Some(0);
        assert!(transfer.describe().ends_with("Looking for peers"));
        transfer.peers = None;
        transfer.host = Some("archive.org".into());
        transfer.waiting = Some(STALL);
        assert!(transfer.describe().contains("web seed is not answering"));
    }

    pub(crate) fn fixture(dir: &Path, len: usize) -> (PathBuf, Vec<u8>) {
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

    /// A slow peer that was handed a piece the player reads next does not
    /// hold the picture up: a peer that sends many times faster takes the
    /// piece over within seconds, and goes on from the chunks that arrived.
    /// Upstream librqbit leaves it with the slow peer for ten times the
    /// fast peer's own piece time (see `vendor/README.md`), which here is
    /// the 10 to 20 seconds a viewer used to wait for a first frame now and
    /// then.
    #[test]
    fn a_piece_the_stream_waits_for_leaves_a_slow_peer() {
        // 2 MiB pieces. One seeder sends a piece a second, the other needs
        // a minute for one, and takes one of the first when it connects.
        const PIECE: usize = 2 << 20;
        let seeders: Vec<_> = [32 << 10, PIECE as u32]
            .into_iter()
            .map(|upload_bps| {
                let source = tempfile::tempdir().unwrap();
                let (path, bytes) = fixture(source.path(), 32 * PIECE);
                let seeder = Engine::new(
                    source.path(),
                    Some((Ipv4Addr::LOCALHOST, 0).into()),
                    NonZeroU32::new(upload_bps),
                )
                .unwrap();
                let metainfo = seeder.seed(&path).unwrap();
                (source, seeder, metainfo, bytes)
            })
            .collect();
        assert!(seeders[0].2 == seeders[1].2, "one torrent, two seeders");
        let peers = seeders
            .iter()
            .map(|(_, seeder, ..)| seeder.listen_addr().unwrap())
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("clip.torrent");
        std::fs::write(&torrent, &seeders[0].2).unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), peers, &cache)
            .unwrap();

        // The first four pieces, in order, as a player reads them. The fast
        // seeder alone brings them in about four seconds; with upstream's rule
        // they take fifteen.
        let started = Instant::now();
        let mut reader = stream.into_reader();
        let mut head = vec![0; 4 * PIECE];
        reader.read_exact(&mut head).unwrap();
        let took = started.elapsed();
        assert!(head == seeders[0].3[..4 * PIECE]);
        assert!(
            took < Duration::from_secs(10),
            "the start of the file took {took:?}: a slow peer kept a piece of it"
        );
    }

    /// The piece a reader is stopped at comes from several peers at once,
    /// and they turn to it at once. Upstream librqbit takes a piece from one
    /// peer, and a peer looks for the next piece only once it has asked for
    /// all of its own (see `vendor/README.md`): the end of a file, which a
    /// player reads before its first frame, waited for a peer to come round
    /// and then arrived at that one peer's pace.
    #[test]
    fn a_piece_a_reader_waits_for_comes_from_several_peers() {
        // 8 MiB pieces, and three seeders that send a megabyte a second
        // each: one of them alone needs eight seconds for a piece.
        let took = the_end_from_three_seeders(8 << 20, 1 << 20);
        assert!(
            took < Duration::from_secs(7),
            "the end of the file took {took:?}: it came from one peer, or waited for one"
        );
    }

    /// How long a reader waits for the last piece of a file of pieces of
    /// `PIECE` bytes that three seeders share, each sending `rate` bytes a
    /// second, when it asks while all three are busy with the start.
    #[allow(non_snake_case)]
    fn the_end_from_three_seeders(PIECE: usize, rate: u32) -> Duration {
        let seeders: Vec<_> = (0..3)
            .map(|_| {
                let source = tempfile::tempdir().unwrap();
                let (path, bytes) = fixture(source.path(), 6 * PIECE);
                let seeder = Engine::new(
                    source.path(),
                    Some((Ipv4Addr::LOCALHOST, 0).into()),
                    NonZeroU32::new(rate),
                )
                .unwrap();
                let metainfo = seeder.seed_pieces(&path, Some(PIECE as u32)).unwrap();
                (source, seeder, metainfo, bytes)
            })
            .collect();
        assert!(seeders.iter().all(|s| s.2 == seeders[0].2), "one torrent");
        let peers = seeders
            .iter()
            .map(|(_, seeder, ..)| seeder.listen_addr().unwrap())
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("clip.torrent");
        std::fs::write(&torrent, &seeders[0].2).unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), peers, &cache)
            .unwrap();
        let mut reader = stream.into_reader();
        // Every seeder is busy with a piece of the start by now.
        std::thread::sleep(Duration::from_secs(1));

        // The end of the file, as a player reads it before its first frame.
        let started = Instant::now();
        let bytes = &seeders[0].3;
        let mut tail = vec![0; PIECE];
        reader.seek(SeekFrom::End(-(PIECE as i64))).unwrap();
        reader.read_exact(&mut tail).unwrap();
        let took = started.elapsed();
        assert!(tail == bytes[bytes.len() - PIECE..]);
        took
    }

    /// A cache entry that an engine closed is not hashed from end to end by
    /// the next one: what it holds is on record, and the record is taken
    /// instead. The record is away while the entry is open, so an engine
    /// that never closes it leaves none, and then everything is checked.
    #[test]
    fn a_cache_entry_closed_cleanly_is_opened_from_its_record() {
        const LEN: usize = 16 << 20;
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), LEN);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, seeder.seed(&path).unwrap()).unwrap();
        let peer = seeder.listen_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let torrent = torrent.to_str().unwrap();
        // Read the first megabytes through an engine of its own. `peers`
        // is empty once the seeder is gone: only the cache can answer.
        let head = |peers: Vec<SocketAddr>, wait: Duration| -> Option<(Vec<u8>, PathBuf)> {
            let engine = Engine::new(dir.path(), None, None).unwrap();
            let stream = engine.open(torrent, peers, &cache).unwrap();
            let record = stream.folder.join(HAVE);
            assert!(!record.exists(), "the record is away while it is open");
            let mut reader = stream.into_reader();
            let (send, read) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut head = vec![0; 4 << 20];
                if reader.read_exact(&mut head).is_ok() {
                    let _ = send.send(head);
                }
            });
            let head = read.recv_timeout(wait).ok();
            // Stopping the engine ends a read that waits.
            drop(engine);
            head.map(|head| (head, record))
        };

        let (first, record) = head(vec![peer], Duration::from_secs(30)).expect("from the seeder");
        assert!(first == bytes[..4 << 20]);
        assert!(
            record.exists(),
            "what it holds is on record once it is closed"
        );
        drop(seeder);

        // Nobody shares it any more: the record says what is there.
        let (again, _) = head(Vec::new(), Duration::from_secs(30)).expect("from the cache");
        assert!(again == bytes[..4 << 20]);
        assert!(record.exists());

        // The record is what the next engine goes by, not the file: one
        // that says nothing is there is believed, where hashing the file
        // would have found the pieces.
        let kept = std::fs::read(&record).unwrap();
        let mut nothing = kept.clone();
        nothing[HAVE_MAGIC.len()..].fill(0);
        std::fs::write(&record, &nothing).unwrap();
        assert!(head(Vec::new(), Duration::from_secs(3)).is_none());

        // With no record, as after an engine that did not stop cleanly,
        // the file is checked from end to end, and its pieces are found.
        std::fs::remove_file(&record).unwrap();
        let (checked, _) = head(Vec::new(), Duration::from_secs(30)).expect("after a full check");
        assert!(checked == bytes[..4 << 20]);
        // And on record again. A piece that was written and not yet on
        // record when the first engine stopped is found by the check too:
        // a record never says more than is there, and a check finds all of
        // it.
        let found = std::fs::read(&record).unwrap();
        assert_eq!(found.len(), kept.len());
        assert!(
            kept.iter().zip(&found).all(|(was, is)| was & is == *was),
            "{kept:?} then {found:?}"
        );
    }

    /// A torrent read beside the one an engine plays keeps to a limit of its
    /// own, stops with what reads it, and goes on from there when it is read
    /// again. The one that plays is not touched.
    #[test]
    fn a_torrent_read_beside_another_rests_afterwards() {
        const LEN: usize = 12 << 20;
        let seed = |salt: usize| {
            let source = tempfile::tempdir().unwrap();
            let bytes: Vec<u8> = (0..LEN).map(|i| (i * salt % 251) as u8).collect();
            let path = source.path().join("clip.mkv");
            std::fs::write(&path, &bytes).unwrap();
            let seeder =
                Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
            let metainfo = seeder.seed_pieces(&path, Some(256 << 10)).unwrap();
            (source, seeder, metainfo, bytes)
        };
        let (_plays, playing, plays, movie) = seed(7);
        let (_next, other, next, other_bytes) = seed(11);
        let peers = |engine: &Engine| vec![engine.listen_addr().unwrap()];
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Arc::new(Engine::new(dir.path(), None, None).unwrap());
        let cancel = Cancel::new();
        let stream = engine
            .open_file(&plays, 0, peers(&playing), &cache, &cancel)
            .unwrap();
        let mut player = stream.into_reader();
        let mut head = vec![0; 1 << 20];
        player.read_exact(&mut head).unwrap();

        // 1 MB a second of what a local swarm sends at once.
        let limit = NonZeroU32::new(1_000_000);
        let (stream, beside) = engine
            .open_beside(&next, 0, peers(&other), &cache, limit, &cancel)
            .unwrap();
        let received = stream.transfer();
        let mut reader = stream.into_reader();
        let started = Instant::now();
        reader.read_exact(&mut head).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        let got = received(false).received as f64 / started.elapsed().as_secs_f64();
        assert!(got < 2_000_000., "{got} bytes a second");
        drop(reader);
        drop(beside);
        let hash = saved(&next).unwrap().info_hash;
        assert!(engine.find(&hash).unwrap().is_paused());
        let have = engine.find(&hash).unwrap().paused_have();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(engine.find(&hash).unwrap().paused_have(), have);

        // What plays goes on, also after something else of it was read.
        let (_, beside) = engine
            .open_beside(&plays, 0, peers(&playing), &cache, limit, &cancel)
            .unwrap();
        drop(beside);
        let mut rest = Vec::new();
        player.read_to_end(&mut rest).unwrap();
        assert!(rest == movie[1 << 20..]);

        // Read again, it wakes. Played, it has no limit any more: under it
        // the rest would take ten seconds.
        let stream = engine
            .open_file(&next, 0, peers(&other), &cache, &cancel)
            .unwrap();
        let started = Instant::now();
        let mut whole = Vec::new();
        stream.into_reader().read_to_end(&mut whole).unwrap();
        assert!(whole == other_bytes);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// Of a season pack in the cache one episode can be kept: the others
    /// go, and it opens from the record with every piece it had.
    #[test]
    fn a_pack_is_cut_down_to_one_episode() {
        const PIECE: u32 = 768 << 10;
        // Not a whole number of pieces, so the episodes share some. What is
        // left of a neighbour begins past 16 MiB: APFS allocates a smaller
        // gap before it in full, where a real episode's is a hole.
        const LEN: usize = 25 << 20;
        let source = tempfile::tempdir().unwrap();
        let folder = source.path().join("Show");
        std::fs::create_dir(&folder).unwrap();
        for n in 1..=3 {
            let bytes: Vec<u8> = (0..LEN).map(|i| (i * (5 + n) % 251) as u8).collect();
            std::fs::write(folder.join(format!("E{n}.mkv")), bytes).unwrap();
        }
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        // Every episode shares its first and last piece with a neighbour.
        let metainfo = seeder.seed_pieces(&folder, Some(PIECE)).unwrap();
        let peers = vec![seeder.listen_addr().unwrap()];
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let read = |index: usize, peers: &[SocketAddr]| {
            let engine = Engine::new(dir.path(), None, None).unwrap();
            let stream = engine
                .open_file(&metainfo, index, peers.to_vec(), &cache, &Cancel::new())
                .unwrap();
            let mut bytes = Vec::new();
            let mut reader = stream.into_reader();
            let interrupt = reader.cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(10));
                interrupt.cancel();
            });
            reader.read_to_end(&mut bytes).map(|_| bytes)
        };
        for index in 0..3 {
            read(index, &peers).unwrap();
        }
        let order = saved(&metainfo).unwrap().files;
        let middle = order.iter().position(|f| f.path.contains("E2")).unwrap();
        let entry = Cache::hold(dir.path(), &saved(&metainfo).unwrap().info_hash).unwrap();
        let before = entry.size().unwrap();
        assert!(before >= 3 * LEN as u64, "{before}: every episode is here");
        let len = LEN as u64;
        keep_only_parts(entry.path(), &metainfo, &[(middle, vec![(0, len)])]).unwrap();
        assert!(entry.path().join(HAVE).is_file(), "it is on record");
        let after = entry.size().unwrap();
        // The episode, and of its neighbours what shares a piece with it.
        let most = (LEN + 2 * PIECE as usize) as u64;
        assert!(after <= most, "{after} of {before}, at most {most}");
        // Nobody shares it any more.
        drop(seeder);
        let whole = std::fs::read(folder.join(&order[middle].path)).unwrap();
        assert!(read(middle, &[]).unwrap() == whole);

        // Of the episode itself a start and its end can be kept.
        let ranges = vec![(0, 5 << 20), (len - (1 << 20), len)];
        keep_only_parts(entry.path(), &metainfo, &[(middle, ranges.clone())]).unwrap();
        let after = entry.size().unwrap();
        let most = (6 << 20) + 4 * u64::from(PIECE);
        assert!(after <= most, "{after}, at most {most}");
        let sizes = on_disk(entry.path(), &metainfo).unwrap();
        assert!((6 << 20..=most).contains(&sizes[middle]), "{sizes:?}");
        let counted = |record: bool| {
            if !record {
                std::fs::remove_file(entry.path().join(HAVE)).unwrap();
            }
            let mut asked = ranges.clone();
            asked.push((0, len));
            cached_bytes(entry.path(), &metainfo, middle, &asked).unwrap()
        };
        let recorded = counted(true);
        assert_eq!(recorded[..2], [5 << 20, 1 << 20]);
        assert!(recorded[2] < 9 << 20, "{recorded:?}");
        assert_eq!(counted(false), recorded, "the record says what is there");
    }

    /// A piece a reader is stopped at that a slow peer was handed is shared
    /// with a peer that has nothing to do, and soon. In upstream librqbit a
    /// piece has one peer, and a peer that finds nothing to ask for sleeps
    /// five seconds: the end of a film, a piece of 3 MiB, came from a peer
    /// that sent a quarter of a megabyte a second for ten seconds while one
    /// that had just sent eight megabytes a second slept beside it (see
    /// `vendor/README.md`).
    #[test]
    fn a_slow_peers_piece_is_shared_with_a_peer_that_has_nothing_to_do() {
        const PIECE: usize = 2 << 20;
        // One seeder sends an eighth of a megabyte a second, sixteen
        // seconds for a piece; the other thirty times that.
        let seed = |rate: u32| {
            let source = tempfile::tempdir().unwrap();
            let (path, bytes) = fixture(source.path(), 6 * PIECE);
            let seeder = Engine::new(
                source.path(),
                Some((Ipv4Addr::LOCALHOST, 0).into()),
                NonZeroU32::new(rate),
            )
            .unwrap();
            let metainfo = seeder.seed_pieces(&path, Some(PIECE as u32)).unwrap();
            (source, seeder, metainfo, bytes)
        };
        let slow = seed(128 << 10);
        let fast = seed(4 << 20);
        assert!(slow.2 == fast.2, "one torrent");
        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("clip.torrent");
        std::fs::write(&torrent, &slow.2).unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), Vec::new(), &cache)
            .unwrap();
        let Source::Swarm { handle, .. } = &stream.source else {
            panic!("a torrent has a swarm");
        };
        let handle = handle.clone();
        let mut reader = stream.into_reader();

        // The end of the file, as a player reads it before its first frame,
        // and nothing else: there is no other piece to ask a peer for.
        let (send, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut tail = vec![0; PIECE];
            reader.seek(SeekFrom::End(-(PIECE as i64))).unwrap();
            if reader.read_exact(&mut tail).is_ok() {
                let _ = send.send(tail);
            }
        });
        let add = |peer: SocketAddr| {
            let started = Instant::now();
            while !handle.add_peer(peer) {
                assert!(started.elapsed() < Duration::from_secs(5), "not running");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        // The slow peer is the only one there is and takes the piece. The
        // fast one turns up a moment later and finds it taken.
        std::thread::sleep(Duration::from_millis(300));
        add(slow.1.listen_addr().unwrap());
        std::thread::sleep(Duration::from_millis(300));
        add(fast.1.listen_addr().unwrap());
        let started = Instant::now();
        let tail = read
            .recv_timeout(Duration::from_secs(40))
            .expect("the end of the file");
        let took = started.elapsed();
        let bytes = &slow.3;
        assert!(tail == bytes[bytes.len() - PIECE..]);
        assert!(
            took < Duration::from_secs(4),
            "the end of the file took {took:?}: the fast peer slept, or was not let near the piece"
        );
    }

    /// A piece that several peers bring survives one of them leaving half
    /// way: what that peer was asked for is asked of the others, and the
    /// piece arrives whole and correct.
    #[test]
    fn a_piece_from_several_peers_survives_one_of_them_leaving() {
        const PIECE: usize = 8 << 20;
        let mut seeders: Vec<_> = (0..3)
            .map(|_| {
                let source = tempfile::tempdir().unwrap();
                let (path, bytes) = fixture(source.path(), 6 * PIECE);
                let seeder = Engine::new(
                    source.path(),
                    Some((Ipv4Addr::LOCALHOST, 0).into()),
                    NonZeroU32::new(1 << 20),
                )
                .unwrap();
                let metainfo = seeder.seed_pieces(&path, Some(PIECE as u32)).unwrap();
                (source, seeder, metainfo, bytes)
            })
            .collect();
        let peers = seeders
            .iter()
            .map(|(_, seeder, ..)| seeder.listen_addr().unwrap())
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("clip.torrent");
        std::fs::write(&torrent, &seeders[0].2).unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let stream = leecher
            .open(torrent.to_str().unwrap(), peers, &cache)
            .unwrap();
        let mut reader = stream.into_reader();
        std::thread::sleep(Duration::from_secs(1));

        // One of the three leaves while the end of the file is on its way
        // from all of them.
        let (_source, leaving, _, bytes) = seeders.pop().unwrap();
        let left = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            drop(leaving);
        });
        let started = Instant::now();
        let mut tail = vec![0; PIECE];
        reader.seek(SeekFrom::End(-(PIECE as i64))).unwrap();
        reader.read_exact(&mut tail).unwrap();
        let took = started.elapsed();
        left.join().unwrap();
        assert!(tail == bytes[bytes.len() - PIECE..]);
        assert!(
            took < Duration::from_secs(14),
            "the end of the file took {took:?} after a peer left"
        );
    }

    /// A seek is fetched at once. Upstream librqbit lets a peer that has
    /// nothing to ask for wait five seconds before it looks again, and a
    /// seek does not wake it (see `vendor/README.md`): the end of the file,
    /// which a player reads before its first frame, and every seek while
    /// the swarm had caught up waited for that.
    #[test]
    fn a_seek_is_noticed_at_once() {
        const PIECE: usize = 2 << 20;
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 40 * PIECE);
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
        let transfer = stream.transfer();
        let mut reader = stream.into_reader();
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        // The peer has sent all the stream wants around its start, and has
        // nothing left to ask for.
        let mut received = (0, Instant::now());
        while received.1.elapsed() < Duration::from_millis(500) {
            let now = transfer(false).received;
            if now != received.0 {
                received = (now, Instant::now());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(received.0 < 30 * PIECE as u64, "only around the start");

        let far = 36 * PIECE;
        let started = Instant::now();
        reader.seek(SeekFrom::Start(far as u64)).unwrap();
        reader.read_exact(&mut byte).unwrap();
        let took = started.elapsed();
        assert_eq!(byte[0], bytes[far]);
        assert!(
            took < Duration::from_millis(1500),
            "the seek waited {took:?} for a peer's next turn"
        );
    }

    /// What Play does when a tracker's name is slow to look up: the engine
    /// that chose the source stops while a thread of it is still stuck, and
    /// the player's engine opens the same cache folder at once. The first
    /// no longer writes there, its open files do not keep the second out,
    /// and what it saved is kept.
    #[test]
    fn another_engine_plays_from_the_folder_of_one_still_ending() {
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 6 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, seeder.seed(&path).unwrap()).unwrap();
        let peer = seeder.listen_addr().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let first = Engine::new(dir.path(), None, None).unwrap();
        let stream = first
            .open(torrent.to_str().unwrap(), vec![peer], &cache)
            .unwrap();
        let folder = stream.folder().to_owned();
        let mut reader = stream.into_reader();
        let mut head = vec![0; 1 << 20];
        reader.read_exact(&mut head).unwrap();
        assert!(head == bytes[..1 << 20]);
        // Its torrent is running, with its files open, when it is stopped.
        let release = stuck_thread(&first);
        let started = Instant::now();
        drop(reader);
        drop(first);
        assert!(started.elapsed() < Duration::from_secs(5));

        let second = Engine::new(dir.path(), None, None).unwrap();
        let stream = second
            .open(torrent.to_str().unwrap(), vec![peer], &cache)
            .unwrap();
        assert_eq!(stream.folder(), folder, "the same cache folder");
        let mut all = Vec::new();
        stream.into_reader().read_to_end(&mut all).unwrap();
        assert!(all == bytes);
        drop(release);
    }

    #[test]
    fn resolves_once_then_opens_a_file_from_the_saved_metainfo() {
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 1 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let metainfo = seeder.seed(&path).unwrap();
        let peer = seeder.listen_addr().unwrap();
        let torrent = source.path().join("clip.torrent");
        std::fs::write(&torrent, &metainfo).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let cancel = Cancel::new();
        let resolved = leecher
            .resolve(torrent.to_str().unwrap(), vec![peer], &cancel)
            .unwrap();
        assert_eq!(resolved.name, "clip.mkv");
        assert_eq!(resolved.files, [TorrentFile::new("clip.mkv", 1 << 20)]);
        assert_eq!(resolved.info_hash.len(), 40);
        assert_eq!(resolved.info_hash, resolved.info_hash.to_lowercase());
        // The torrent file is gone. The saved bytes are enough.
        std::fs::remove_file(&torrent).unwrap();
        let stream = leecher
            .open_file(&resolved.bytes, 0, vec![peer], &cache, &cancel)
            .unwrap();
        assert!(stream.folder().ends_with(&resolved.info_hash));
        let mut all = Vec::new();
        stream.into_reader().read_to_end(&mut all).unwrap();
        assert!(all == bytes);
        assert!(
            leecher
                .open_file(&resolved.bytes, 1, vec![peer], &cache, &cancel)
                .is_err(),
            "no such file"
        );
    }

    #[test]
    fn a_cancelled_resolve_or_open_stops_at_once() {
        let source = tempfile::tempdir().unwrap();
        let (path, _) = fixture(source.path(), 1 << 16);
        let seeder = Engine::new(source.path(), None, None).unwrap();
        let metainfo = seeder.seed(&path).unwrap();
        drop(seeder);
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
        let error = engine.resolve(magnet, vec![], &cancel).unwrap_err();
        assert!(error.is::<Cancelled>(), "{error}");
        let error = engine
            .open_file(&metainfo, 0, vec![], &cache, &cancel)
            .err()
            .unwrap();
        assert!(error.is::<Cancelled>(), "{error}");
        // An oversized torrent file is refused before it is read.
        let huge = dir.path().join("huge.torrent");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(METAINFO_MAX_BYTES + 1)
            .unwrap();
        let error = engine
            .resolve(huge.to_str().unwrap(), vec![], &Cancel::new())
            .unwrap_err();
        assert!(error.to_string().contains("16 MiB"), "{error}");
    }

    #[test]
    fn torrents_naming_files_outside_their_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        // Each part is one name to librqbit, but not to the OS.
        let unsafe_name = if cfg!(windows) { "C:evil.txt" } else { "." };
        let data = [1u8; 16];
        let torrent = web_torrent(
            dir.path(),
            "http://127.0.0.1:9/",
            &[
                ("clip.mkv", 16, Some(&data)),
                (unsafe_name, 16, Some(&data)),
            ],
            16,
        );
        let error = engine
            .resolve(torrent.to_str().unwrap(), vec![], &Cancel::new())
            .unwrap_err();
        assert!(error.to_string().contains("unsafe name"), "{error}");
        let safe = web_torrent(
            dir.path(),
            "http://127.0.0.1:9/",
            &[
                ("clip.mkv", 16, Some(&data)),
                ("extra.txt", 16, Some(&data)),
            ],
            16,
        );
        engine
            .resolve(safe.to_str().unwrap(), vec![], &Cancel::new())
            .unwrap();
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
        // What is here can be read beside the stream, across pieces. What
        // is not is refused at once, and nothing is fetched for it.
        let mut held = leecher.held(&handle.info_hash().as_string(), 0).unwrap();
        assert_eq!(held.size(), bytes.len() as u64);
        let mut part = vec![0; 3 << 20];
        held.seek(SeekFrom::Start(1000)).unwrap();
        held.read_exact(&mut part).unwrap();
        assert!(part == bytes[1000..1000 + part.len()]);
        held.seek(SeekFrom::End(-4096)).unwrap();
        let missing = held.read(&mut part).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(verified(&handle, index), fetched);
        assert!(leecher.held(&"0".repeat(40), 0).is_none());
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
        // On a busy computer the engine ends, and closes it, a little later.
        let all = Cache::open(dir.path(), u64::MAX).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while all.trim().unwrap() < fetched {
            assert!(Instant::now() < until, "less than {fetched} is left");
            std::thread::sleep(Duration::from_millis(20));
        }
        held.seek(SeekFrom::Start(0)).unwrap();
        assert!(held.read(&mut head).is_err(), "the engine has stopped");
        drop(held);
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
    pub(crate) type Requests = Arc<Mutex<Vec<(String, usize)>>>;

    /// A web server for a fixed set of files that honours Range requests. It
    /// answers one connection at a time, in the order they arrive. `stall`
    /// makes it accept connections and never answer.
    pub(crate) fn web_server(files: Vec<(String, Vec<u8>)>, stall: bool) -> (String, Requests) {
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
    pub(crate) fn web_torrent(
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
        // The end is here to read beside the stream. The middle is not, and
        // stays that way.
        let hash = engine
            .read(&std::fs::read(&torrent).unwrap())
            .unwrap()
            .info_hash;
        let mut held = engine.held(&hash, 2).unwrap();
        held.seek(SeekFrom::End(-4096)).unwrap();
        tail.fill(0);
        held.read_exact(&mut tail).unwrap();
        assert_eq!(tail, video[video.len() - 4096..]);
        assert_eq!(held.read(&mut tail).unwrap(), 0);
        held.seek(SeekFrom::Start(1 << 20)).unwrap();
        assert!(held.read(&mut tail).is_err());
        let mut all = Vec::new();
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_to_end(&mut all).unwrap();
        assert!(all == video);
        all.clear();
        held.seek(SeekFrom::Start(0)).unwrap();
        held.read_to_end(&mut all).unwrap();
        assert!(all == video);
        assert!(
            status(false).starts_with("Web seed   3.1 of 3.1 MB verified"),
            "{}",
            status(false)
        );
        drop((reader, status));
        drop(engine);

        // The subtitle beside it, from the same seeds, named for mpv.
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let stream = engine
            .open(torrent.to_str().unwrap(), vec![], &cache)
            .unwrap();
        let sidecar = stream
            .sidecar(
                0,
                "a.srt",
                Some("en"),
                Duration::from_secs(10),
                &Cancel::new(),
            )
            .unwrap();
        assert!(sidecar.ends_with(".torflix-sidecars/0-a.en.srt"));
        assert_eq!(
            engine
                .read(&std::fs::read(&torrent).unwrap())
                .unwrap()
                .files
                .len(),
            3
        );
        assert!(std::fs::read(&sidecar).unwrap() == subtitle);
        drop(stream);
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
        // Slots are given in reading order, a few at a time, and each
        // request first looks on disk for its piece, so requests in flight
        // together reach the server in any order: the one that arrives
        // `n`th is for one of the first `n` pieces or of those in flight
        // with them, never for one from further into the window.
        let first: Vec<usize> = requests.lock().unwrap()[..8]
            .iter()
            .map(|(_, start)| start / piece)
            .collect();
        for (n, piece) in first.iter().enumerate() {
            assert!(*piece < n + webseed::REQUESTS, "{first:?}");
        }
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

    /// A nudge ends the read that waits and nothing else: the reader goes on
    /// from where it was once the piece is there.
    #[test]
    fn a_nudge_ends_one_read_and_the_reader_goes_on() {
        let source = tempfile::tempdir().unwrap();
        let (path, video) = fixture(source.path(), 1 << 20);
        let seeder =
            Engine::new(source.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let torrent = seeder.seed(&path).unwrap();
        let peer = seeder.listen_addr().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), u64::MAX).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let open = |peers| {
            leecher
                .open_file(&torrent, 0, peers, &cache, &Cancel::new())
                .unwrap()
        };
        let mut reader = open(vec![]).into_reader();
        let nudge = reader.nudge();
        // Nothing waits: the next read is not affected.
        nudge();
        let blocked = std::thread::spawn(move || {
            let result = reader.read(&mut [0; 16]);
            (result.map_err(|e| e.to_string()), reader)
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!blocked.is_finished(), "read returned without data");
        nudge();
        let (result, mut reader) = blocked.join().unwrap();
        assert_eq!(result, Err("torrent read cancelled".into()));

        let handle = leecher.find(&saved(&torrent).unwrap().info_hash).unwrap();
        assert!(handle.add_peer(peer));
        let mut head = [0; 16];
        reader.read_exact(&mut head).unwrap();
        assert_eq!(head, video[..16]);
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
