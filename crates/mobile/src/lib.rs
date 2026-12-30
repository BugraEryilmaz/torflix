//! What the iPhone app calls: Torflix without its screens, which are in
//! Swift. UniFFI writes the Swift side of it; see ios/build-rust.sh.
//!
//! Everything here blocks unless it says otherwise, so the app calls it off
//! its main thread. That includes letting go of a [`PhoneFilm`], which stops
//! its torrent engine or its connection.

mod activity;
mod cards;
mod computer;
mod core;
mod downloads;
mod library;
mod playback;
mod settings;
mod suggest;
mod sync;
mod taste;
mod title;
mod wanted;

use std::io::SeekFrom;
use std::sync::{Arc, Mutex, PoisonError};

use torflix_companion::{Cursor, Film, Halt};
use torflix_torrent::Cancelled;

pub use crate::core::{Change, Start, Torflix, Watcher};

uniffi::setup_scaffolding!();

/// Swift gets the case and the words.
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum PhoneError {
    Cancelled,
    /// This phone would torrent by itself, which was not allowed yet.
    TransfersOff(String),
    /// The torrent has several videos: the page lists them to choose from.
    ChooseFile,
    Failed(String),
}

impl std::fmt::Display for PhoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled"),
            Self::ChooseFile => f.write_str("Choose the file that holds this title"),
            Self::TransfersOff(why) | Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for PhoneError {}

type Result<T, E = PhoneError> = std::result::Result<T, E>;

/// What the shared code says in words already.
fn said(why: impl Into<String>) -> PhoneError {
    PhoneError::Failed(why.into())
}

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

/// An open film. Close its readers before letting go of it.
#[derive(uniffi::Object)]
pub struct PhoneFilm {
    film: Arc<dyn Film>,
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
    pub fn reader(&self, main: bool) -> Result<PhoneReader> {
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
    pub fn read(&self, max: u32) -> Result<Vec<u8>> {
        // Bounds what one call can allocate.
        let mut bytes = vec![0; (max as usize).min(1 << 20)];
        let read = self.with(|cursor| cursor.read(&mut bytes))?;
        bytes.truncate(read);
        Ok(bytes)
    }

    /// The new position, or the size for `AVSEEK_SIZE`.
    pub fn seek(&self, offset: i64, whence: i32) -> Result<i64> {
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

    fn with<T>(&self, call: impl FnOnce(&mut dyn Cursor) -> std::io::Result<T>) -> Result<T> {
        match self.cursor().as_deref_mut() {
            Some(cursor) => call(cursor).map_err(failed),
            None => Err(PhoneError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests;
