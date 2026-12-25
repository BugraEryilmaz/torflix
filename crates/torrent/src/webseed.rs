//! BEP 19 web seeds. The Internet Archive and PeerTube serve their torrents
//! mainly over HTTP, which librqbit 9.1 does not fetch. This byte source reads
//! whole pieces from a web seed with range requests, checks each against the
//! torrent's SHA-1 hash and only then hands bytes to the player, as a peer's
//! pieces would be. Verified pieces are written into the cache entry at the
//! same path librqbit uses, so a later session can reuse them. A download
//! writes whole pieces, including the parts of neighbouring files that a
//! boundary piece spans, as librqbit does.
use std::collections::{BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::future::{BoxFuture, FutureExt, Shared};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Read ahead as far as librqbit's stream window.
const WINDOW: u64 = 32 << 20;
/// Concurrent range requests per torrent.
pub(crate) const REQUESTS: usize = 4;
/// Attempts per piece across all seeds before a read fails.
const ATTEMPTS: usize = 3;

/// Characters kept as they are in URL path segments.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// One file in the torrent's flat byte space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    /// Path components below the torrent name.
    pub path: Vec<String>,
    pub offset: u64,
    pub len: u64,
    /// BEP 47 padding: zeros that no web seed serves.
    pub padding: bool,
}

/// What a web seed needs from the metainfo.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub name: String,
    /// Multi-file torrents put the name between the seed URL and the path.
    pub multi: bool,
    pub files: Vec<Span>,
    pub piece_length: u64,
    pub hashes: Vec<[u8; 20]>,
}

impl Layout {
    fn total(&self) -> u64 {
        self.files.last().map_or(0, |f| f.offset + f.len)
    }

    pub fn piece_range(&self, piece: u32) -> (u64, u64) {
        let start = piece as u64 * self.piece_length;
        (start, (start + self.piece_length).min(self.total()))
    }

    /// The pieces that hold bytes `start..end` of file `index`, which is not
    /// empty.
    pub fn pieces_of(&self, index: usize, start: u64, end: u64) -> std::ops::Range<u32> {
        let offset = self.files[index].offset;
        let first = (offset + start) / self.piece_length;
        first as u32..((offset + end - 1) / self.piece_length) as u32 + 1
    }

    /// The pieces that hold bytes of file `index`.
    pub fn file_pieces(&self, index: usize) -> std::ops::Range<u32> {
        let f = &self.files[index];
        let pl = self.piece_length;
        let first = (f.offset / pl) as u32;
        if f.len == 0 {
            return first..first;
        }
        first..((f.offset + f.len - 1) / pl) as u32 + 1
    }

    /// librqbit checks neither of these, and reads below index by piece.
    /// Extra hashes are ignored: librqbit's own torrents end with one when
    /// the length is a multiple of the piece length.
    pub fn check(&self) -> io::Result<()> {
        let pieces = self.total().div_ceil(self.piece_length.max(1));
        if self.piece_length == 0 || (self.hashes.len() as u64) < pieces {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "torrent's piece hashes do not cover its files",
            ));
        }
        Ok(())
    }

    /// Where file `index` lives below `folder`, as librqbit places it.
    pub fn path_in(&self, folder: &Path, index: usize) -> io::Result<PathBuf> {
        let span = self.files.get(index).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "the torrent has no such file")
        })?;
        // A component such as `C:` would replace the folder on join.
        let mut path = PathBuf::from(folder);
        for part in &span.path {
            let mut components = Path::new(part).components();
            match (components.next(), components.next()) {
                (Some(Component::Normal(_)), None) => path.push(part),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "torrent file path is not a plain name",
                    ));
                }
            }
        }
        Ok(path)
    }

    /// The URL of one file on one seed, as BEP 19 builds it.
    pub fn url(&self, seed: &str, file: &Span) -> String {
        let encode = |s: &str| utf8_percent_encode(s, SEGMENT).to_string();
        if !self.multi {
            return if seed.ends_with('/') {
                format!("{seed}{}", encode(&self.name))
            } else {
                seed.to_owned()
            };
        }
        let mut url = seed.to_owned();
        if !url.ends_with('/') {
            url.push('/');
        }
        url.push_str(&encode(&self.name));
        for part in &file.path {
            url.push('/');
            url.push_str(&encode(part));
        }
        url
    }
}

/// Web seed URLs from a torrent's top-level `url-list`, which may be one
/// string or a list. Only HTTP and HTTPS are kept.
pub(crate) fn web_seeds(torrent: &[u8]) -> Vec<String> {
    let Some(urls) = top_level(torrent, b"url-list") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if urls.first() == Some(&b'l') {
        let mut at = 1;
        while urls.get(at).is_some_and(|&b| b != b'e') {
            let Some((value, next)) = string(urls, at) else {
                break;
            };
            found.push(value);
            at = next;
        }
    } else if let Some((value, _)) = string(urls, 0) {
        found.push(value);
    }
    found
        .into_iter()
        .filter_map(|v| String::from_utf8(v.to_vec()).ok())
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .collect()
}

/// A bencoded string at `at` and the offset after it.
fn string(data: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let colon = at + data.get(at..)?.iter().position(|&b| b == b':')?;
    let len: usize = std::str::from_utf8(&data[at..colon]).ok()?.parse().ok()?;
    let end = colon.checked_add(1 + len).filter(|&e| e <= data.len())?;
    Some((&data[colon + 1..end], end))
}

/// The offset after the bencoded value at `at`.
fn skip(data: &[u8], at: usize, depth: u32) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    match *data.get(at)? {
        b'i' => Some(at + 1 + data.get(at + 1..)?.iter().position(|&b| b == b'e')? + 1),
        b'l' | b'd' => {
            let mut at = at + 1;
            while *data.get(at)? != b'e' {
                at = skip(data, at, depth + 1)?;
            }
            Some(at + 1)
        }
        b'0'..=b'9' => string(data, at).map(|(_, end)| end),
        _ => None,
    }
}

/// The raw bencoded value of a key in the root dictionary.
fn top_level<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    if data.first() != Some(&b'd') {
        return None;
    }
    let mut at = 1;
    while *data.get(at)? != b'e' {
        let (name, value) = string(data, at)?;
        let end = skip(data, value, 1)?;
        if name == key {
            return Some(&data[value..end]);
        }
        at = end;
    }
    None
}

/// Mark a new cache file sparse, so writing a piece far into a large file
/// does not allocate everything before it. Other systems do this already.
#[cfg(windows)]
pub(crate) fn sparse(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    // SAFETY: the handle is open for writing and the control takes no buffers.
    let _ = unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            None,
            None,
        )
    };
}

#[cfg(not(windows))]
pub(crate) fn sparse(_: &File) {}

/// Whether an engine may still write below its cache folders. It closes as
/// the engine stops: a write in progress finishes first, and none starts
/// after. Another engine can then open the same folders, whatever is left
/// of this one's threads.
#[derive(Default)]
pub(crate) struct Gate(RwLock<bool>);

impl Gate {
    /// Held while writing. An error once the engine has stopped.
    pub fn enter(&self) -> io::Result<RwLockReadGuard<'_, bool>> {
        let closed = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if *closed {
            return Err(io::Error::other("the torrent engine has stopped"));
        }
        Ok(closed)
    }

    /// Wait for the writes in progress and refuse the rest.
    pub fn close(&self) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

/// A torrent's files below one folder, at the paths librqbit uses, opened as
/// they are needed.
pub(crate) struct Tree {
    folder: PathBuf,
    /// Create missing files, sparse, and open them for writing. Otherwise
    /// files are only read and missing ones are reported as such.
    write: bool,
    open: HashMap<usize, File>,
    /// The gate of the engine that writes here, if one does.
    gate: Option<Arc<Gate>>,
}

impl Tree {
    pub fn new(folder: &Path, write: bool) -> Self {
        Self {
            folder: folder.to_owned(),
            write,
            open: HashMap::new(),
            gate: None,
        }
    }

    /// Writes, and the opening of files that can create them, pass `gate`.
    pub fn behind(mut self, gate: Arc<Gate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// File `index`, or None if it is missing and the tree is read only.
    pub fn file(&mut self, layout: &Layout, index: usize) -> io::Result<Option<&mut File>> {
        // Opening a file for writing creates it when it is missing.
        let gate = self.gate.clone().filter(|_| self.write);
        let _open = gate.as_ref().map(|gate| gate.enter()).transpose()?;
        self.opened(layout, index)
    }

    /// As [`Tree::file`], for a caller that holds the gate.
    fn opened(&mut self, layout: &Layout, index: usize) -> io::Result<Option<&mut File>> {
        if !self.open.contains_key(&index) {
            let path = layout.path_in(&self.folder, index)?;
            let file = if self.write {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let existed = path.exists();
                let file = OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .open(&path)?;
                if !existed {
                    sparse(&file);
                }
                file
            } else {
                match File::open(&path) {
                    Ok(file) => file,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(e),
                }
            };
            self.open.insert(index, file);
        }
        Ok(self.open.get_mut(&index))
    }

    /// Bytes of file `index` from `offset`.
    pub fn read_at(
        &mut self,
        layout: &Layout,
        index: usize,
        offset: u64,
        buf: &mut [u8],
    ) -> io::Result<()> {
        let file = self
            .file(layout, index)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }

    /// Every byte of `piece`, from each file it spans, with padding as
    /// zeros. None if one of those files is missing or too short.
    pub fn read_piece(&mut self, layout: &Layout, piece: u32) -> io::Result<Option<Vec<u8>>> {
        let (start, end) = layout.piece_range(piece);
        let mut data = vec![0; (end - start) as usize];
        for (index, f) in layout.files.iter().enumerate() {
            let (a, b) = (start.max(f.offset), end.min(f.offset + f.len));
            if a >= b || f.padding {
                continue;
            }
            let part = &mut data[(a - start) as usize..(b - start) as usize];
            match self.read_at(layout, index, a - f.offset, part) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Some(data))
    }

    /// Write a verified piece into the files it spans, or with `only` into
    /// that one file. Padding is never written. The tree must be writable.
    pub fn write_piece(
        &mut self,
        layout: &Layout,
        piece: u32,
        data: &[u8],
        only: Option<usize>,
    ) -> io::Result<()> {
        let gate = self.gate.clone();
        let _open = gate.as_ref().map(|gate| gate.enter()).transpose()?;
        let (start, end) = layout.piece_range(piece);
        for (index, f) in layout.files.iter().enumerate() {
            let (a, b) = (start.max(f.offset), end.min(f.offset + f.len));
            if a >= b || f.padding || only.is_some_and(|only| only != index) {
                continue;
            }
            let file = self
                .opened(layout, index)?
                .ok_or_else(|| io::Error::other("the folder is read only"))?;
            file.seek(SeekFrom::Start(a - f.offset))?;
            file.write_all(&data[(a - start) as usize..(b - start) as usize])?;
        }
        Ok(())
    }
}

type Fetch = Shared<BoxFuture<'static, Result<bool, String>>>;

#[derive(Default)]
struct Queue {
    waiting: BTreeSet<u32>,
    /// Slots in use.
    busy: usize,
}

/// A piece's place in the queue. Leaving it, by taking a slot, giving up or
/// being cancelled, lets the next piece check its turn.
struct Queued<'a>(&'a WebSeed, u32);

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().waiting.remove(&self.1);
        self.0.turn.notify_waiters();
    }
}

/// A request slot, freed on drop.
struct Slot<'a>(&'a WebSeed);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().busy -= 1;
        self.0.turn.notify_waiters();
    }
}

/// Shared state of one web seeded file.
pub(crate) struct WebSeed {
    layout: Layout,
    seeds: Vec<String>,
    /// The seed that answered last. Tried first.
    preferred: AtomicUsize,
    client: reqwest::Client,
    runtime: Handle,
    /// Index of the streamed file in `layout.files`.
    file: usize,
    /// Store and reuse whole pieces, including other files' parts of
    /// boundary pieces, rather than only the streamed file's bytes.
    whole: bool,
    store: Mutex<Tree>,
    have: Mutex<Vec<bool>>,
    inflight: Mutex<HashMap<u32, Fetch>>,
    /// The piece the reader is at. Queued pieces outside its window are
    /// skipped, so a seek does not wait behind them.
    position: AtomicU32,
    /// Pieces waiting for one of the `REQUESTS` slots. A free slot goes to
    /// the first queued piece at or after the reader's position.
    queue: Mutex<Queue>,
    /// Woken when a slot frees, a piece leaves the queue or the reader moves.
    turn: Notify,
    /// Verified bytes of the streamed file and bytes received in total.
    verified: AtomicU64,
    received: AtomicU64,
    stop: CancellationToken,
}

impl WebSeed {
    /// `store` keeps the verified pieces: the torrent's cache folder, behind
    /// the gate of the engine that opens it.
    pub fn new(
        layout: Layout,
        seeds: Vec<String>,
        file: usize,
        whole: bool,
        mut store: Tree,
        runtime: Handle,
        user_agent: &str,
    ) -> io::Result<Arc<Self>> {
        layout.check()?;
        store.file(&layout, file)?;
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(io::Error::other)?;
        let pieces = layout.hashes.len();
        Ok(Arc::new(Self {
            layout,
            seeds,
            preferred: AtomicUsize::new(0),
            client,
            runtime,
            file,
            whole,
            store: Mutex::new(store),
            have: Mutex::new(vec![false; pieces]),
            inflight: Mutex::default(),
            position: AtomicU32::new(0),
            queue: Mutex::default(),
            turn: Notify::new(),
            verified: AtomicU64::new(0),
            received: AtomicU64::new(0),
            stop: CancellationToken::new(),
        }))
    }

    /// Cancelled when the stream is interrupted or its reader dropped.
    pub fn stop(&self) -> CancellationToken {
        self.stop.clone()
    }

    pub fn size(&self) -> u64 {
        self.layout.files[self.file].len
    }

    pub fn verified(&self) -> u64 {
        self.verified.load(Ordering::Relaxed)
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub fn host(&self) -> String {
        let seed = &self.seeds[self.preferred.load(Ordering::Relaxed)];
        seed.split('/').nth(2).unwrap_or(seed).to_owned()
    }

    fn ahead(&self) -> u32 {
        (WINDOW / self.layout.piece_length).max(1) as u32
    }

    pub fn has(&self, piece: u32) -> bool {
        self.have.lock().unwrap()[piece as usize]
    }

    /// Start fetching `piece` unless it is verified or on its way.
    fn request(self: &Arc<Self>, piece: u32) -> Option<Fetch> {
        if self.has(piece) {
            return None;
        }
        let mut inflight = self.inflight.lock().unwrap();
        if let Some(fetch) = inflight.get(&piece) {
            return Some(fetch.clone());
        }
        // Queue it now, in the caller's order, rather than when the spawned
        // task first runs: tasks start in any order.
        self.queue.lock().unwrap().waiting.insert(piece);
        let this = self.clone();
        let fetch = async move {
            let result = tokio::select! {
                biased;
                _ = this.stop.cancelled() => Err("stopped".to_owned()),
                result = this.clone().obtain(piece) => result,
            };
            this.inflight.lock().unwrap().remove(&piece);
            result
        }
        .boxed()
        .shared();
        inflight.insert(piece, fetch.clone());
        // Run it whether or not a reader polls it.
        self.runtime.spawn(fetch.clone().map(|_| ()));
        Some(fetch)
    }

    /// The reader is at `piece`. Request it and the window after it.
    fn advance(self: &Arc<Self>, piece: u32) -> Option<Fetch> {
        self.position.store(piece, Ordering::Relaxed);
        let end = self.layout.file_pieces(self.file).end;
        let wanted = self.request(piece);
        for next in piece + 1..(piece + 1 + self.ahead()).min(end) {
            self.request(next);
        }
        // Queued pieces left behind give up their place.
        self.turn.notify_waiters();
        wanted
    }

    /// Wait until `piece` is the first queued piece from the reader's
    /// position and a slot is free. None if the reader moved away first.
    async fn slot(&self, piece: u32) -> Option<Slot<'_>> {
        let _queued = Queued(self, piece);
        loop {
            let notified = self.turn.notified();
            let mut notified = std::pin::pin!(notified);
            notified.as_mut().enable();
            {
                let at = self.position.load(Ordering::Relaxed);
                if piece < at || piece > at + self.ahead() {
                    return None;
                }
                let mut queue = self.queue.lock().unwrap();
                if queue.busy < REQUESTS && queue.waiting.range(at..).next() == Some(&piece) {
                    queue.busy += 1;
                    return Some(Slot(self));
                }
            }
            notified.await;
        }
    }

    /// Fetch, verify and store one piece. Ok(false) means it was skipped
    /// because the reader moved away while it waited for a request slot.
    async fn obtain(self: Arc<Self>, piece: u32) -> Result<bool, String> {
        let Some(_slot) = self.slot(piece).await else {
            return Ok(false);
        };
        let hash = self.layout.hashes[piece as usize];
        let reused = {
            let this = self.clone();
            tokio::task::spawn_blocking(move || this.reuse(piece, &hash))
                .await
                .map_err(|e| e.to_string())?
        };
        if !reused {
            let mut error = String::new();
            let mut data = None;
            // Where to start among the seeds. After a hash failure the next
            // attempt starts one seed further, in case a mirror is corrupt.
            let mut from_seed = None;
            for attempt in 0..ATTEMPTS {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                let start = from_seed.unwrap_or_else(|| self.preferred.load(Ordering::Relaxed));
                match self.download(piece, start).await {
                    Ok(bytes) if sha1_smol::Sha1::from(&bytes).digest().bytes() == hash => {
                        data = Some(bytes);
                        break;
                    }
                    Ok(_) => {
                        from_seed = Some(start + 1);
                        error = format!("piece {piece} failed its hash check")
                    }
                    Err(e) => error = e,
                }
            }
            let data = data.ok_or(error)?;
            let this = self.clone();
            tokio::task::spawn_blocking(move || this.write(piece, &data))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        let (start, end) = self.layout.piece_range(piece);
        let f = &self.layout.files[self.file];
        let mine = end.min(f.offset + f.len) - start.max(f.offset);
        self.have.lock().unwrap()[piece as usize] = true;
        self.verified.fetch_add(mine, Ordering::Relaxed);
        Ok(true)
    }

    /// A piece that a previous session already stored. Unless whole pieces
    /// are stored, pieces that cross into other files are fetched again.
    fn reuse(&self, piece: u32, hash: &[u8; 20]) -> bool {
        let (start, end) = self.layout.piece_range(piece);
        let f = &self.layout.files[self.file];
        if !self.whole && (start < f.offset || end > f.offset + f.len) {
            return false;
        }
        let data = self.store.lock().unwrap().read_piece(&self.layout, piece);
        matches!(data, Ok(Some(data)) if sha1_smol::Sha1::from(&data).digest().bytes() == *hash)
    }

    /// Write a verified piece: all of it, or only the streamed file's part.
    fn write(&self, piece: u32, data: &[u8]) -> io::Result<()> {
        let only = (!self.whole).then_some(self.file);
        self.store
            .lock()
            .unwrap()
            .write_piece(&self.layout, piece, data, only)
    }

    /// All bytes of one piece, from every file it spans, trying seeds from
    /// `first` on.
    async fn download(&self, piece: u32, first: usize) -> Result<Vec<u8>, String> {
        let (start, end) = self.layout.piece_range(piece);
        let mut data = Vec::with_capacity((end - start) as usize);
        for f in &self.layout.files {
            let (a, b) = (start.max(f.offset), end.min(f.offset + f.len));
            if a >= b {
                continue;
            }
            if f.padding {
                data.resize(data.len() + (b - a) as usize, 0);
                continue;
            }
            data.extend_from_slice(&self.range(f, a - f.offset, b - f.offset, first).await?);
        }
        Ok(data)
    }

    /// Bytes `from..to` of a file, from the first seed from `first` on that
    /// serves them.
    async fn range(
        &self,
        file: &Span,
        from: u64,
        to: u64,
        first: usize,
    ) -> Result<Vec<u8>, String> {
        let mut error = String::from("no web seeds");
        for i in 0..self.seeds.len() {
            let seed = (first + i) % self.seeds.len();
            let url = self.layout.url(&self.seeds[seed], file);
            let response = self
                .client
                .get(&url)
                .header(reqwest::header::RANGE, format!("bytes={from}-{}", to - 1))
                .send()
                .await;
            let response = match response {
                Ok(r) => r,
                Err(e) => {
                    error = e.without_url().to_string();
                    continue;
                }
            };
            let status = response.status().as_u16();
            // A server that ignores Range sends the whole file. Accept it
            // only when the whole file was asked for.
            let whole = from == 0 && to == file.len;
            if status != 206 && !(status == 200 && whole) {
                error = format!("{} answered HTTP {status}", host(&url));
                continue;
            }
            match response.bytes().await {
                Ok(bytes) if bytes.len() as u64 == to - from => {
                    self.received
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    self.preferred.store(seed, Ordering::Relaxed);
                    return Ok(bytes.to_vec());
                }
                Ok(bytes) => {
                    error = format!("{} sent {} of {} bytes", host(&url), bytes.len(), to - from)
                }
                Err(e) => error = e.without_url().to_string(),
            }
        }
        Err(error)
    }

    fn read_at(&self, position: u64, buf: &mut [u8]) -> io::Result<()> {
        self.store
            .lock()
            .unwrap()
            .read_at(&self.layout, self.file, position, buf)
    }
}

fn host(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or(url)
}

/// A cursor over the web seeded file. Reads wait for verified pieces.
pub(crate) struct WebSeedFile {
    seed: Arc<WebSeed>,
    position: u64,
    waiting: Option<(u32, Fetch)>,
}

impl WebSeedFile {
    pub fn new(seed: Arc<WebSeed>) -> Self {
        Self {
            seed,
            position: 0,
            waiting: None,
        }
    }
}

impl Drop for WebSeedFile {
    fn drop(&mut self) {
        self.seed.stop.cancel();
    }
}

impl AsyncRead for WebSeedFile {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let seed = self.seed.clone();
        let size = seed.size();
        if self.position >= size || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let f = &seed.layout.files[seed.file];
        let absolute = f.offset + self.position;
        let piece = (absolute / seed.layout.piece_length) as u32;
        loop {
            if self.waiting.as_ref().is_none_or(|(p, _)| *p != piece) {
                self.waiting = seed.advance(piece).map(|fetch| (piece, fetch));
            }
            let Some((_, fetch)) = self.waiting.as_mut() else {
                break;
            };
            match fetch.poll_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(true)) => {
                    self.waiting = None;
                    break;
                }
                // Skipped while it queued. Ask again.
                Poll::Ready(Ok(false)) => self.waiting = None,
                Poll::Ready(Err(e)) => {
                    self.waiting = None;
                    return Poll::Ready(Err(io::Error::other(format!("web seed: {e}"))));
                }
            }
        }
        let (_, piece_end) = seed.layout.piece_range(piece);
        let len = (buf.remaining() as u64)
            .min(piece_end - absolute)
            .min(size - self.position) as usize;
        let mut data = vec![0; len];
        seed.read_at(self.position, &mut data)?;
        buf.put_slice(&data);
        self.position += len as u64;
        Poll::Ready(Ok(()))
    }
}

impl AsyncSeek for WebSeedFile {
    fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> io::Result<()> {
        let size = self.seed.size() as i128;
        let target = match position {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::Current(d) => self.position as i128 + d as i128,
            SeekFrom::End(d) => size + d as i128,
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.position = target as u64;
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Ok(self.position))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_gate_refuses_writes_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout {
            name: "clip.mkv".into(),
            multi: false,
            files: vec![Span {
                path: vec!["clip.mkv".into()],
                offset: 0,
                len: 8,
                padding: false,
            }],
            piece_length: 4,
            hashes: vec![[0; 20]; 2],
        };
        let gate = Arc::new(Gate::default());
        let mut tree = Tree::new(dir.path(), true).behind(gate.clone());
        tree.write_piece(&layout, 0, b"abcd", None).unwrap();
        // Closing waits for a write in progress: here one holds the gate
        // for a moment on another thread.
        let (holding, held) = std::sync::mpsc::channel();
        let writer = std::thread::spawn({
            let gate = gate.clone();
            move || {
                let _open = gate.enter().unwrap();
                holding.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        held.recv().unwrap();
        let started = std::time::Instant::now();
        gate.close();
        assert!(started.elapsed() >= Duration::from_millis(150));
        writer.join().unwrap();
        // Nothing is written after, and no file is made.
        assert!(tree.write_piece(&layout, 1, b"efgh", None).is_err());
        let mut late = Tree::new(&dir.path().join("late"), true).behind(gate);
        assert!(late.file(&layout, 0).is_err());
        assert!(!dir.path().join("late").exists());
        // What was written before is there, and a tree of its own reads it.
        let mut plain = Tree::new(dir.path(), false);
        let mut start = [0; 4];
        plain.read_at(&layout, 0, 0, &mut start).unwrap();
        assert_eq!(&start, b"abcd");
    }

    #[test]
    fn reads_url_lists() {
        let list = b"d8:announce3:x/a8:url-listl12:http://a.b/c11:udp://nope/e4:infod4:name1:xee";
        assert_eq!(web_seeds(list), vec!["http://a.b/c"]);
        let single = b"d4:infod6:lengthi1e4:name1:xe8:url-list9:https://ze";
        assert_eq!(web_seeds(single), vec!["https://z"]);
        assert!(web_seeds(b"d4:infod4:name1:xee").is_empty());
        assert!(web_seeds(b"garbage").is_empty());
    }

    #[test]
    fn refuses_layouts_it_cannot_read_safely() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let layout = |path: &str, hashes: usize| Layout {
            name: "pack".into(),
            multi: true,
            files: vec![Span {
                path: vec![path.into()],
                offset: 0,
                len: 10,
                padding: false,
            }],
            piece_length: 4,
            hashes: vec![[0; 20]; hashes],
        };
        let open = |layout| {
            WebSeed::new(
                layout,
                vec![],
                0,
                false,
                Tree::new(dir.path(), true),
                runtime.handle().clone(),
                "t",
            )
            .map(|_| ())
        };
        assert!(open(layout("clip.mkv", 3)).is_ok());
        // Ten bytes in 4-byte pieces need three hashes.
        assert!(open(layout("clip.mkv", 2)).is_err());
        // More than one path component in a name, such as a drive prefix
        // on Windows, would leave the cache folder.
        let outside = if cfg!(windows) {
            "C:clip.mkv"
        } else {
            "a/clip.mkv"
        };
        assert!(open(layout(outside, 3)).is_err());
    }

    #[test]
    fn builds_bep19_urls() {
        let file = Span {
            path: vec!["Season 1".into(), "Ep #1.mp4".into()],
            offset: 0,
            len: 1,
            padding: false,
        };
        let multi = Layout {
            name: "show".into(),
            multi: true,
            files: vec![file.clone()],
            piece_length: 1,
            hashes: vec![],
        };
        assert_eq!(
            multi.url("http://archive.org/download/", &file),
            "http://archive.org/download/show/Season%201/Ep%20%231.mp4"
        );
        assert_eq!(
            multi.url("http://ia6.org/items", &file),
            "http://ia6.org/items/show/Season%201/Ep%20%231.mp4"
        );
        let single = Layout {
            multi: false,
            name: "a b.mp4".into(),
            ..multi
        };
        assert_eq!(single.url("http://h/x/", &file), "http://h/x/a%20b.mp4");
        assert_eq!(
            single.url("http://h/x/file.mp4", &file),
            "http://h/x/file.mp4"
        );
    }
}
