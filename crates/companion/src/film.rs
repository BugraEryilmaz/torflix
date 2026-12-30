use std::fs::File;
use std::io::{Read, Seek};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use torflix_core::policy::torrent::sidecars;
use torflix_torrent::{Cache, Cancel, Engine, Reader, Stream, Transfer};

/// What a film's transfer is doing now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Figures {
    /// A few plain words: who sends, how fast, and why it waits.
    pub summary: String,
    /// Peers of the torrent. None when a web server sends it.
    pub peers: Option<u32>,
    /// Mbit/s over the last few seconds.
    pub mbit: f64,
    /// Bytes of the film that have arrived and were checked.
    pub verified: u64,
    pub size: u64,
    /// The player has waited for data for a while.
    pub stalled: bool,
    /// How the film comes from the computer that torrents it, and how fast.
    /// None when this device torrents it.
    pub link: Option<String>,
}

/// A film whose bytes can be read from any place, by several readers.
pub trait Film: Send + Sync {
    fn name(&self) -> &str;
    fn size(&self) -> u64;
    /// A reader at the start of the film. The `main` one is the player's
    /// own, whose waits the figures tell. Blocks.
    fn open(&self, main: bool) -> anyhow::Result<Box<dyn Cursor>>;
    /// `starving` says that the player is short of data. Blocks for a
    /// moment when the figures come from another computer.
    fn figures(&self, starving: bool) -> Figures;
    /// Hand each subtitle file that came with the film to `found`, as it
    /// arrives. Blocks until all are here, one does not come or `cancel`.
    fn subtitles(&self, _cancel: &Cancel, _found: &mut dyn FnMut(Subtitle)) {}
}

/// A subtitle file that came with a film.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subtitle {
    /// A file name whose end tells the format.
    pub name: String,
    /// Two letters, when known.
    pub language: Option<String>,
    pub body: Vec<u8>,
}

/// One subtitle file is given this long to arrive.
const SUBTITLE_WAIT: Duration = Duration::from_secs(120);

/// A blocking reader of a [`Film`].
pub trait Cursor: Read + Seek + Send {
    fn halt(&self) -> Halt;
}

/// Ends a [`Cursor`]'s reads from another thread. Neither call blocks.
#[derive(Clone)]
pub struct Halt {
    nudge: Arc<dyn Fn() + Send + Sync>,
    stop: Arc<dyn Fn() + Send + Sync>,
}

impl Halt {
    pub(crate) fn new(
        nudge: impl Fn() + Send + Sync + 'static,
        stop: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            nudge: Arc::new(nudge),
            stop: Arc::new(stop),
        }
    }

    /// Fails the read that waits now, if any. The cursor stays good.
    pub fn nudge(&self) {
        (self.nudge)();
    }

    /// Fails the read that waits now and all that follow.
    pub fn stop(&self) {
        (self.stop)();
    }
}

type Watch = Box<dyn Fn(bool) -> Transfer + Send>;

/// A film this device torrents by itself.
pub struct TorrentFilm {
    name: String,
    size: u64,
    /// Of the player's own reader.
    transfer: Mutex<Watch>,
    /// Opened with the film and not read yet.
    first: Mutex<Option<Stream>>,
    metainfo: Vec<u8>,
    index: usize,
    peers: Vec<SocketAddr>,
    cache: Cache,
    /// Everything above lets go of its torrent first.
    engine: Arc<Engine>,
    /// And the engine of its files before they are trimmed.
    _tidy: Tidy,
}

impl TorrentFilm {
    /// File `index` of the torrent whose metadata is `metainfo`, on an
    /// engine that may have it already. When `peers` are named,
    /// only those are asked. Blocks until the torrent is there, not until
    /// anything of it has arrived.
    pub fn open(
        engine: Arc<Engine>,
        cache: Cache,
        metainfo: Vec<u8>,
        index: usize,
        peers: Vec<SocketAddr>,
        cancel: &Cancel,
    ) -> anyhow::Result<Self> {
        let stream = engine.open_file(&metainfo, index, peers.clone(), &cache, cancel)?;
        Ok(Self {
            name: stream.name.clone(),
            size: stream.size,
            transfer: Mutex::new(Box::new(stream.transfer())),
            first: Mutex::new(Some(stream)),
            metainfo,
            index,
            peers,
            _tidy: Tidy(cache.clone()),
            cache,
            engine,
        })
    }
}

/// Trims what films that ended left to what the cache may keep.
struct Tidy(Cache);

impl Drop for Tidy {
    fn drop(&mut self) {
        let _ = self.0.trim();
    }
}

impl Film for TorrentFilm {
    fn name(&self) -> &str {
        &self.name
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn open(&self, main: bool) -> anyhow::Result<Box<dyn Cursor>> {
        let first = if main {
            self.first.lock().unwrap().take()
        } else {
            None
        };
        let stream = match first {
            Some(stream) => stream,
            None => self.engine.open_file(
                &self.metainfo,
                self.index,
                self.peers.clone(),
                &self.cache,
                &Cancel::new(),
            )?,
        };
        if main {
            *self.transfer.lock().unwrap() = Box::new(stream.transfer());
        }
        let stop = stream.interrupt();
        let reader = stream.into_reader();
        let halt = Halt::new(reader.nudge(), stop);
        Ok(Box::new(TorrentCursor { reader, halt }))
    }

    fn figures(&self, starving: bool) -> Figures {
        let transfer = (self.transfer.lock().unwrap())(starving);
        Figures {
            summary: transfer.summary(),
            peers: transfer.peers.map(|n| n as u32),
            mbit: transfer.rate,
            verified: transfer.verified,
            size: transfer.size,
            stalled: transfer.stalled(),
            link: None,
        }
    }

    fn subtitles(&self, cancel: &Cancel, found: &mut dyn FnMut(Subtitle)) {
        let Ok(torrent) = torflix_torrent::saved(&self.metainfo) else {
            return;
        };
        let wanted = sidecars(&torrent.files, self.index);
        if wanted.is_empty() {
            return;
        }
        let peers = self.peers.clone();
        let Ok(stream) =
            self.engine
                .open_file(&self.metainfo, self.index, peers, &self.cache, cancel)
        else {
            return;
        };
        let beside = stream.beside();
        for sidecar in wanted {
            let path = &torrent.files[sidecar.index].path;
            let language = sidecar.language.as_deref();
            let read = beside
                .sidecar(sidecar.index, path, language, SUBTITLE_WAIT, cancel)
                .and_then(|saved| Ok((std::fs::read(&saved)?, saved)));
            if cancel.is_cancelled() {
                return;
            }
            if let Ok((body, saved)) = read {
                found(Subtitle {
                    name: file_name(&saved),
                    language: sidecar.language,
                    body,
                });
            }
        }
    }
}

struct TorrentCursor {
    reader: Reader,
    halt: Halt,
}

impl Read for TorrentCursor {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for TorrentCursor {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.reader.seek(to)
    }
}

impl Cursor for TorrentCursor {
    fn halt(&self) -> Halt {
        self.halt.clone()
    }
}

/// A film in a file, all of it here.
pub struct FileFilm {
    path: PathBuf,
    name: String,
    size: u64,
    subtitles: Vec<(PathBuf, Option<String>)>,
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl FileFilm {
    /// `subtitles` are the files of subtitles that belong to it, with their
    /// languages where known.
    pub fn open(path: &Path, subtitles: Vec<(PathBuf, Option<String>)>) -> anyhow::Result<Self> {
        let size = std::fs::metadata(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .len();
        Ok(Self {
            path: path.into(),
            name: file_name(path),
            size,
            subtitles,
        })
    }
}

impl Film for FileFilm {
    fn name(&self) -> &str {
        &self.name
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn open(&self, _main: bool) -> anyhow::Result<Box<dyn Cursor>> {
        let file = File::open(&self.path)
            .with_context(|| format!("cannot open {}", self.path.display()))?;
        Ok(Box::new(FileCursor {
            file,
            stopped: Arc::default(),
        }))
    }

    fn figures(&self, _starving: bool) -> Figures {
        Figures {
            summary: "All of it is downloaded".into(),
            verified: self.size,
            size: self.size,
            ..Figures::default()
        }
    }

    fn subtitles(&self, _cancel: &Cancel, found: &mut dyn FnMut(Subtitle)) {
        for (path, language) in &self.subtitles {
            if let Ok(body) = std::fs::read(path) {
                found(Subtitle {
                    name: file_name(path),
                    language: language.clone(),
                    body,
                });
            }
        }
    }
}

struct FileCursor {
    file: File,
    stopped: Arc<AtomicBool>,
}

impl Read for FileCursor {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stopped.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("reading was cancelled"));
        }
        self.file.read(buf)
    }
}

impl Seek for FileCursor {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

impl Cursor for FileCursor {
    /// A file never waits for long, so there is nothing to nudge.
    fn halt(&self) -> Halt {
        let stopped = self.stopped.clone();
        Halt::new(|| {}, move || stopped.store(true, Ordering::Relaxed))
    }
}
