use std::io::{Read, Seek};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use torflix_core::policy::torrent::default_video;
use torflix_torrent::{Cache, Cancel, Engine, Limits, Metainfo, Reader, Stream, Transfer};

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
}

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
    metainfo: Metainfo,
    index: usize,
    peers: Vec<SocketAddr>,
    cache: Cache,
    /// Last: everything above lets go of its torrent first.
    engine: Engine,
}

impl TorrentFilm {
    /// Open the largest video of a magnet link or `.torrent` file. Blocks
    /// until the torrent's metadata is here.
    ///
    /// Trackers and the DHT find peers, which see this device's address and
    /// receive uploads up to `limits`. When the link names peers itself
    /// (`x.pe`, or `peers`), only those are asked: nothing is announced, as
    /// for a test with a local seeder.
    pub fn open(
        input: &str,
        peers: &[SocketAddr],
        cache: &Path,
        cache_bytes: u64,
        limits: Limits,
        cancel: &Cancel,
    ) -> anyhow::Result<Self> {
        let mut peers = peers.to_vec();
        peers.extend(named_peers(input));
        let engine = if peers.is_empty() {
            Engine::public(cache, limits)?
        } else {
            Engine::new(cache, None, limits.upload_bps)?
        };
        let cache = Cache::open(cache, cache_bytes).context("cannot open the cache folder")?;
        // What earlier films left, before this one takes more room.
        cache.trim().context("cannot tidy the cache folder")?;
        let metainfo = engine.resolve(input, peers.clone(), cancel)?;
        let index = default_video(&metainfo.files).context("the torrent has no MKV or MP4 file")?;
        let stream = engine.open_file(&metainfo.bytes, index, peers.clone(), &cache, cancel)?;
        Ok(Self {
            name: stream.name.clone(),
            size: stream.size,
            transfer: Mutex::new(Box::new(stream.transfer())),
            first: Mutex::new(Some(stream)),
            metainfo,
            index,
            peers,
            cache,
            engine,
        })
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
                &self.metainfo.bytes,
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

/// The peers a magnet link names in its `x.pe` parameters (BEP 9). Host
/// names are left out.
fn named_peers(input: &str) -> Vec<SocketAddr> {
    let Some(query) = input.strip_prefix("magnet:?") else {
        return Vec::new();
    };
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("x.pe="))
        .filter_map(|peer| percent_decode_str(peer).decode_utf8().ok()?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_magnet_link_can_name_its_peers() {
        let link = "magnet:?xt=urn:btih:00&x.pe=127.0.0.1:6881&x.pe=%5B::1%5D:7000&x.pe=a.b:1";
        let peers: Vec<SocketAddr> = vec![
            "127.0.0.1:6881".parse().unwrap(),
            "[::1]:7000".parse().unwrap(),
        ];
        assert_eq!(named_peers(link), peers);
        assert!(named_peers("film.torrent").is_empty());
    }
}
