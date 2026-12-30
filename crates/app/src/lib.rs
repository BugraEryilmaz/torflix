//! What Torflix does, without a window or a player: finding, choosing and
//! checking sources, torrents, downloads, following and preparing series,
//! suggestions, histories and sync. The desktop app and the iPhone app are
//! two faces of it.
use std::net::SocketAddr;
use std::path::PathBuf;

pub mod background;
pub mod downloads;
pub mod films;
pub mod history;
pub mod home;
pub mod matching;
pub mod phones;
pub mod platform;
pub mod playing;
pub mod recommend;
pub mod seasons;
pub mod series;
pub mod sources;
pub mod status;
pub mod subtitles;
pub mod sync;
pub mod taste;
#[cfg(all(test, windows))]
#[path = "../../torrent/src/test_start.rs"]
mod test_start;
pub mod torrents;
pub mod trailers;
pub mod words;

/// The credential name of the TMDB API read access token.
pub const TMDB: &str = "tmdb";

/// Where torrents are cached and which peers they use.
#[derive(Clone)]
pub struct Config {
    /// Peers named on the command line. When given, torrents talk only to
    /// them, without trackers, the DHT or web seeds.
    pub peers: Vec<SocketAddr>,
    /// Defaults to the media folder in the platform cache directory.
    pub cache: Option<PathBuf>,
    /// MiB. Overrides the device setting for this run.
    pub limit: Option<u64>,
}

impl Config {
    /// The torrent piece cache.
    pub fn folder(&self) -> PathBuf {
        self.cache
            .clone()
            .unwrap_or_else(torflix_torrent::default_folder)
    }
}

pub fn is_torrent(input: &str) -> bool {
    input.starts_with("magnet:") || input.to_ascii_lowercase().ends_with(".torrent")
}
