//! Deterministic decisions made from observations: when to save progress,
//! when a title counts as watched, which tracks to select, which files of a
//! torrent to play, how releases rank, whether a provider is healthy,
//! whether two encodes can be switched between, how two listings number the
//! same episodes, which episode of a followed
//! series comes next, how it is watched, where its intro and credits are, how
//! background jobs retry, what to prepare, what gives way when room is short,
//! and when to prepare the episode after the one that plays.

pub mod ahead;
pub mod availability;
pub mod download;
pub mod follow;
pub mod habit;
pub mod health;
pub mod jobs;
pub mod marks;
pub mod names;
pub mod numbering;
pub mod prefetch;
pub mod release;
pub mod suggest;
pub mod switch;
pub mod taste;
pub mod torrent;
pub mod tracks;
pub mod watch;
