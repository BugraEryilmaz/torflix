//! Desktop updates from GitHub Releases.
//!
//! A release carries the packages, a manifest listing each package's
//! target, size and SHA-256, and an Ed25519 signature over the manifest's
//! exact bytes. The app trusts only keys built into it. A check reads the
//! latest release, verifies its manifest and picks the one package for this
//! computer. Staging downloads it into a private folder, resuming after an
//! interruption, and checks its digest. Installation happens after the app
//! quits: a small helper waits for it to exit, checks the package again,
//! swaps the application folder and keeps the previous one until the new
//! version has opened its database and shown its window. A version that
//! fails to start is rolled back, with the database copy taken before its
//! migrations.

use std::fmt;

pub mod check;
pub mod install;
pub mod manifest;
pub mod stage;
pub mod state;

pub use check::{Available, Checked, Source, check};
pub use install::{Installation, Plan};
pub use manifest::{Asset, Manifest, TrustedKey};
pub use stage::{Staged, stage};
pub use state::{Pending, Startup, State};

/// A platform package Torflix publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub os: &'static str,
    pub arch: &'static str,
    pub package: &'static str,
}

/// This build's target.
pub const TARGET: Target = Target {
    os: if cfg!(windows) { "windows" } else { "macos" },
    arch: std::env::consts::ARCH,
    package: if cfg!(windows) { "zip" } else { "tar.gz" },
};

/// How an update step failed, in words for Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// GitHub or the download could not be reached. Try again later.
    Offline(String),
    /// GitHub asked to wait this many seconds.
    RateLimited(u64),
    /// The release is not acceptable: unsigned, for another computer, or
    /// otherwise wrong. It is never retried as is.
    Rejected(String),
    /// The download's bytes are not what the manifest promised.
    Damaged(String),
    NoSpace {
        needed: u64,
        free: u64,
    },
    /// A local file operation failed.
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Offline(why) => write!(f, "Cannot reach GitHub: {why}"),
            Error::RateLimited(seconds) => write!(
                f,
                "GitHub asked to wait {} before checking again",
                if *seconds >= 120 {
                    format!("{} minutes", seconds / 60)
                } else {
                    format!("{seconds} seconds")
                }
            ),
            Error::Rejected(why) => write!(f, "The update was refused: {why}"),
            Error::Damaged(why) => write!(f, "The download was damaged and was discarded: {why}"),
            Error::NoSpace { needed, free } => write!(
                f,
                "Not enough free space for the update: it needs {} MiB and {} MiB are free",
                needed.div_ceil(1 << 20),
                free / (1 << 20)
            ),
            Error::Io(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The SHA-256 of a file, in hex.
pub fn file_sha256(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}
