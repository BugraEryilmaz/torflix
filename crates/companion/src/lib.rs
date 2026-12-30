//! One film, read as bytes, wherever it comes from.
//!
//! The phone plays a film in two ways: it torrents it by itself, or Torflix
//! on the owner's computer does and hands over the original file's bytes.
//! The player should not care, so both are a [`Film`]: [`TorrentFilm`] reads
//! the torrent engine and [`RemoteFilm`] reads a [`serve`]d film through
//! iroh, which connects the two devices directly where it can and through a
//! relay where it cannot, encrypted either way.
//!
//! The computer that serves prints a [`Ticket`]. It says where the computer
//! is and holds a secret, and whoever has it can read the film until the
//! program ends.
mod film;
mod remote;
mod server;
mod ticket;
mod wire;

pub use film::{Cursor, Figures, Film, Halt, TorrentFilm};
pub use remote::RemoteFilm;
pub use server::{Server, serve};
pub use ticket::{Reach, Ticket};
