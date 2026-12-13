//! Where Torflix keeps its database, disposable cache and logs.
//!
//! | | Data | Cache | Logs |
//! | --- | --- | --- | --- |
//! | Windows | `%APPDATA%\Torflix\data` | `%LOCALAPPDATA%\Torflix\cache` | `%LOCALAPPDATA%\Torflix\logs` |
//! | macOS | `~/Library/Application Support/Torflix` | `~/Library/Caches/Torflix` | `~/Library/Logs/Torflix` |
//! | Linux | `$XDG_DATA_HOME/torflix` | `$XDG_CACHE_HOME/torflix` | `$XDG_STATE_HOME/torflix/logs` |
//!
//! The database stays outside the cache, so clearing disposable data never
//! removes history or settings.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
}

impl Paths {
    /// The platform's application directories.
    pub fn system() -> Result<Self, String> {
        let dirs = directories::ProjectDirs::from("", "", "Torflix")
            .ok_or("Cannot find the home directory")?;
        let cache = dirs.cache_dir().to_path_buf();
        #[cfg(windows)]
        let logs = cache.with_file_name("logs");
        #[cfg(target_os = "macos")]
        let logs = directories::BaseDirs::new()
            .ok_or("Cannot find the home directory")?
            .home_dir()
            .join("Library/Logs/Torflix");
        #[cfg(not(any(windows, target_os = "macos")))]
        let logs = dirs
            .state_dir()
            .unwrap_or_else(|| dirs.data_local_dir())
            .join("logs");
        Ok(Self {
            data: dirs.data_dir().to_path_buf(),
            cache,
            logs,
        })
    }

    /// Everything under one folder, for tests and side-by-side runs.
    pub fn under(root: &Path) -> Self {
        Self {
            data: root.to_path_buf(),
            cache: root.join("cache"),
            logs: root.join("logs"),
        }
    }

    pub fn create(&self) -> std::io::Result<()> {
        for dir in [&self.data, &self.cache, &self.logs] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("torflix.db")
    }

    /// Torrent pieces. Disposable, and limited by the cache setting.
    pub fn media_cache(&self) -> PathBuf {
        self.cache.join("media")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_directories_are_separate() {
        let paths = Paths::system().unwrap();
        assert_ne!(paths.data, paths.cache);
        assert!(!paths.database().starts_with(&paths.cache));
        assert!(!paths.logs.starts_with(&paths.cache));
        assert!(paths.media_cache().starts_with(&paths.cache));
    }

    #[test]
    fn a_root_folder_holds_everything() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.create().unwrap();
        assert!(paths.logs.is_dir() && paths.cache.is_dir());
        assert_eq!(paths.database(), dir.path().join("torflix.db"));
    }
}
