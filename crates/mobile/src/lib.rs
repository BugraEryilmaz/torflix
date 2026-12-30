//! What the iPhone app calls. UniFFI writes the Swift side of it; see
//! ios/build-rust.sh.
//!
//! Everything here blocks unless it says otherwise, so the app calls it off
//! its main thread. That includes letting go of a [`PhoneFilm`], which stops
//! its torrent engine or its connection.
use std::io::SeekFrom;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use torflix_companion::{Cursor, Film, Halt, RemoteFilm, Ticket, TorrentFilm};
use torflix_torrent::{Cancel, Cancelled, Limits};

uniffi::setup_scaffolding!();

/// Swift gets the case and the words.
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum PhoneError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for PhoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for PhoneError {}

/// `{:#}` tells the causes too.
fn failed(error: impl Into<anyhow::Error>) -> PhoneError {
    let error = error.into();
    if error.is::<Cancelled>() {
        PhoneError::Cancelled
    } else {
        PhoneError::Failed(format!("{error:#}"))
    }
}

/// See [`torflix_companion::Figures`].
#[derive(uniffi::Record)]
pub struct Figures {
    pub summary: String,
    pub peers: Option<u32>,
    pub mbit: f64,
    pub verified: u64,
    pub size: u64,
    pub stalled: bool,
    pub link: Option<String>,
}

/// Where the app keeps what it torrents, and how much of it.
#[derive(uniffi::Record)]
pub struct Storage {
    pub folder: String,
    /// Films that are not playing are deleted beyond this many bytes.
    pub keep_bytes: u64,
    /// Bytes a second sent to peers. None is unlimited.
    pub upload_bps: Option<u32>,
}

/// One attempt to open a film, which can be given up.
#[derive(Default, uniffi::Object)]
pub struct Opening {
    cancel: Cancel,
}

#[uniffi::export]
impl Opening {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self::default()
    }

    /// May be called from any thread, and does not block.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// `link` is a magnet link, which this phone then torrents, or the code
    /// a computer shows, which torrents it for the phone.
    pub fn open(&self, link: String, storage: Storage) -> Result<PhoneFilm, PhoneError> {
        let link = link.trim();
        let film: Box<dyn Film> = if Ticket::is_one(link) {
            let ticket: Ticket = link.parse().map_err(failed)?;
            Box::new(RemoteFilm::open(ticket, &self.cancel).map_err(failed)?)
        } else if link.starts_with("magnet:") {
            let folder = Path::new(&storage.folder);
            std::fs::create_dir_all(folder).map_err(failed)?;
            let limits = Limits {
                upload_bps: storage.upload_bps.and_then(NonZeroU32::new),
                ..Limits::default()
            };
            let keep = storage.keep_bytes;
            Box::new(
                TorrentFilm::open(link, &[], folder, keep, limits, &self.cancel).map_err(failed)?,
            )
        } else {
            return Err(PhoneError::Failed(
                "This is neither a magnet link nor a code from a computer".into(),
            ));
        };
        Ok(PhoneFilm { film })
    }
}

/// An open film. Close its readers before letting go of it.
#[derive(uniffi::Object)]
pub struct PhoneFilm {
    film: Box<dyn Film>,
}

#[uniffi::export]
impl PhoneFilm {
    pub fn name(&self) -> String {
        self.film.name().to_owned()
    }

    pub fn size(&self) -> u64 {
        self.film.size()
    }

    /// `starving` says that the player is short of data.
    pub fn figures(&self, starving: bool) -> Figures {
        let figures = self.film.figures(starving);
        Figures {
            summary: figures.summary,
            peers: figures.peers,
            mbit: figures.mbit,
            verified: figures.verified,
            size: figures.size,
            stalled: figures.stalled,
            link: figures.link,
        }
    }

    /// A reader at the start. The `main` one is the player's own.
    pub fn reader(&self, main: bool) -> Result<PhoneReader, PhoneError> {
        let cursor = self.film.open(main).map_err(failed)?;
        Ok(PhoneReader {
            size: self.film.size(),
            halt: cursor.halt(),
            cursor: Mutex::new(Some(cursor)),
        })
    }
}

/// A reader of a film with the calls an FFmpeg player makes. One thread
/// reads and seeks; any may nudge or close.
#[derive(uniffi::Object)]
pub struct PhoneReader {
    size: u64,
    halt: Halt,
    /// None once closed.
    cursor: Mutex<Option<Box<dyn Cursor>>>,
}

/// C's `SEEK_SET`, `SEEK_CUR` and `SEEK_END`, and FFmpeg's `AVSEEK_SIZE`,
/// which asks for the size. FFmpeg may add `AVSEEK_FORCE`.
const SET: i32 = 0;
const CUR: i32 = 1;
const END: i32 = 2;
const SIZE: i32 = 0x10000;
const FORCE: i32 = 0x20000;

#[uniffi::export]
impl PhoneReader {
    /// Up to `max` bytes, and none only at the end of the film. Waits until
    /// there are some.
    pub fn read(&self, max: u32) -> Result<Vec<u8>, PhoneError> {
        // Bounds what one call can allocate.
        let mut bytes = vec![0; (max as usize).min(1 << 20)];
        let read = self.with(|cursor| cursor.read(&mut bytes))?;
        bytes.truncate(read);
        Ok(bytes)
    }

    /// The new position, or the size for `AVSEEK_SIZE`.
    pub fn seek(&self, offset: i64, whence: i32) -> Result<i64, PhoneError> {
        let to = match whence & !FORCE {
            SIZE => return Ok(self.size as i64),
            SET => match offset.try_into() {
                Ok(offset) => SeekFrom::Start(offset),
                Err(_) => return Err(PhoneError::Failed("seek before the start".into())),
            },
            CUR => SeekFrom::Current(offset),
            END => SeekFrom::End(offset),
            _ => return Err(PhoneError::Failed("an unknown seek".into())),
        };
        self.with(|cursor| cursor.seek(to)).map(|at| at as i64)
    }

    /// Fails the read that waits now, if any. The reader stays good.
    /// Does not block.
    pub fn nudge(&self) {
        self.halt.nudge();
    }

    /// Fails the read that waits now and every later one, and lets go of
    /// the film.
    pub fn close(&self) {
        self.halt.stop();
        self.cursor().take();
    }
}

impl PhoneReader {
    fn cursor(&self) -> std::sync::MutexGuard<'_, Option<Box<dyn Cursor>>> {
        self.cursor.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(
        &self,
        call: impl FnOnce(&mut dyn Cursor) -> std::io::Result<T>,
    ) -> Result<T, PhoneError> {
        match self.cursor().as_deref_mut() {
            Some(cursor) => call(cursor).map_err(failed),
            None => Err(PhoneError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use torflix_torrent::Engine;

    fn storage(folder: &Path) -> Storage {
        Storage {
            folder: folder.to_str().unwrap().to_owned(),
            keep_bytes: 0,
            upload_bps: None,
        }
    }

    /// The app's way through a film, from the link to the last byte.
    #[test]
    fn a_magnet_link_becomes_bytes() {
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("film.mkv");
        let video: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
        std::fs::write(&path, &video).unwrap();
        let listen = "127.0.0.1:0".parse().unwrap();
        let seeder = Engine::new(source.path(), Some(listen), None).unwrap();
        let torrent = torflix_torrent::saved(&seeder.seed(&path).unwrap()).unwrap();
        let peer = seeder.listen_addr().unwrap();
        let link = format!("magnet:?xt=urn:btih:{}&x.pe={peer}\n", torrent.info_hash);

        let folder = tempfile::tempdir().unwrap();
        let film = Opening::new()
            .open(link, storage(&folder.path().join("films")))
            .unwrap();
        assert_eq!((film.name(), film.size()), ("film.mkv".into(), 1_200_000));
        let reader = film.reader(true).unwrap();
        assert_eq!(reader.seek(0, SIZE).unwrap(), 1_200_000);
        assert_eq!(reader.seek(-8, END | FORCE).unwrap(), 1_199_992);
        assert_eq!(reader.read(100).unwrap(), video[video.len() - 8..]);
        assert!(reader.read(100).unwrap().is_empty());
        assert_eq!(reader.seek(16, SET).unwrap(), 16);
        assert_eq!(reader.seek(4, CUR).unwrap(), 20);
        assert_eq!(reader.read(4).unwrap(), video[20..24]);
        assert!(reader.seek(-1, SET).is_err());
        reader.nudge();
        assert_eq!(reader.read(4).unwrap(), video[24..28]);
        reader.close();
        assert!(matches!(reader.read(4), Err(PhoneError::Cancelled)));
        assert!(film.figures(false).verified > 0);
    }

    #[test]
    fn what_is_not_a_link_is_refused_in_words() {
        let folder = tempfile::tempdir().unwrap();
        for link in ["", "https://example.org", "torflix1abc", "magnet:?x"] {
            let error = Opening::new().open(link.into(), storage(folder.path()));
            assert!(matches!(error, Err(PhoneError::Failed(_))), "{link}");
        }
        let opening = Opening::new();
        opening.cancel();
        let link = format!("magnet:?xt=urn:btih:{}&x.pe=127.0.0.1:1", "a".repeat(40));
        let error = opening.open(link, storage(folder.path()));
        assert!(matches!(error, Err(PhoneError::Cancelled)));
    }
}
