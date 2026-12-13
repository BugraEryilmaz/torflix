//! One Torflix process per data folder. A second launch finds the lock held
//! and exits, so two schedulers never write the same database or cache.
//! The operating system releases the lock when the process ends, including
//! after a crash.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

pub struct Instance {
    _lock: File,
}

#[derive(Debug)]
pub enum Error {
    AlreadyRunning,
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("Torflix is already running"),
            Self::Io(e) => write!(f, "Cannot lock the data folder: {e}"),
        }
    }
}

pub fn acquire(data: &Path) -> Result<Instance, Error> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join("torflix.lock"))
        .map_err(Error::Io)?;
    match file.try_lock() {
        Ok(()) => Ok(Instance { _lock: file }),
        Err(TryLockError::WouldBlock) => Err(Error::AlreadyRunning),
        Err(TryLockError::Error(e)) => Err(Error::Io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_instance_is_refused_until_the_first_ends() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        assert!(matches!(acquire(dir.path()), Err(Error::AlreadyRunning)));
        drop(first);
        assert!(acquire(dir.path()).is_ok());
    }
}
