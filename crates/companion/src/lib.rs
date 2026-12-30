//! The phone and Torflix on the owner's computer, talking to each other.
//!
//! The phone plays a film in two ways: it torrents it by itself, or the
//! computer does and hands over the original file's bytes. The player
//! should not care, so both are a [`Film`]: [`TorrentFilm`] and
//! [`FileFilm`] read what this device has, and [`RemoteFilm`] reads what
//! the computer has.
//!
//! The computer runs a [`Server`], and the phone holds a [`Link`] to it.
//! They meet once through an [`Invite`], a code the computer shows and the
//! phone reads, which works a single time. From then on each knows the
//! other by its key. iroh connects them directly where it can and through a
//! relay where it cannot, encrypted either way.
//!
//! What they say beyond films is the app's own: this crate carries it as
//! bytes, a question and any number of answers. See [`Host`].
mod film;
mod invite;
mod link;
mod server;
mod wire;

pub use film::{Cursor, Figures, FileFilm, Film, Halt, Subtitle, TorrentFilm};
pub use invite::{Computer, Invite, Reach};
pub use link::{Link, RemoteFilm};
pub use server::{Host, Options, Phone, Reply, Server};

/// Who a device is to others. Made once and kept with its passwords.
pub type Key = [u8; 32];

pub fn new_key() -> Key {
    rand::random()
}
