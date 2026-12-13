//! Deterministic decisions made from observations: when to save progress,
//! when a title counts as watched, which tracks to select, which files of a
//! torrent to play, how releases rank, whether a provider is healthy and
//! whether two encodes can be switched between.

pub mod download;
pub mod health;
pub mod names;
pub mod release;
pub mod switch;
pub mod torrent;
pub mod tracks;
pub mod watch;
