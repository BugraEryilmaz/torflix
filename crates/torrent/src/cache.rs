//! Disposable piece cache with one folder per torrent, keyed by info hash.
//!
//! The playing entry borrows disk beyond the target. Inactive entries are
//! trimmed to the target when the cache opens and after playback stops.
//! Trimming keeps the most recently used entries that fit and deletes the
//! rest whole. It never touches or counts the playing entry, so pieces are
//! not removed behind a live engine. Only folders that Torflix created are
//! entries. Anything else in the cache folder is left alone and not counted.
//! Only one Torflix process uses a cache at a time.
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// Marks a folder as an entry and records when it was last used.
const MARKER: &str = ".torflix-entry";

/// How many entries hold each folder.
type Active = Arc<Mutex<HashMap<PathBuf, usize>>>;

/// One holder of `path` is done with it.
fn release(active: &Active, path: &Path) {
    let mut active = active.lock().unwrap();
    if let Some(held) = active.get_mut(path) {
        *held -= 1;
        if *held == 0 {
            active.remove(path);
        }
    }
}

/// Entries in use anywhere in this process. Every `Cache` shares it, so a
/// cache opened while another plays, to check a source or warm a switch
/// target, never trims the playing entry.
static ACTIVE: LazyLock<Active> = LazyLock::new(Active::default);

#[derive(Clone)]
pub struct Cache {
    root: PathBuf,
    target: u64,
    active: Active,
}

/// A cache folder in use. Trimming skips it until it is dropped.
pub struct Entry {
    path: PathBuf,
    marker: File,
    active: Active,
}

impl Entry {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its disk space.
    pub fn size(&self) -> io::Result<u64> {
        allocated(&self.path, true)
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _ = self.marker.set_modified(SystemTime::now());
        release(&self.active, &self.path);
    }
}

impl Cache {
    /// Opens the cache and trims data left by earlier sessions, including
    /// ones that crashed. librqbit re-verifies retained pieces when a
    /// torrent opens, unless the engine that had it open stopped cleanly
    /// and left a record of them (`Engine::resume`), so partially written
    /// pieces are never served.
    pub fn open(root: &Path, target: u64) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let cache = Self {
            root: root.to_owned(),
            target,
            active: ACTIVE.clone(),
        };
        cache.trim()?;
        Ok(cache)
    }

    pub fn target(&self) -> u64 {
        self.target
    }

    /// Marks the folder for `key` in use, creating it if needed.
    pub fn entry(&self, key: &str) -> io::Result<Entry> {
        let path = self.root.join(key);
        // In use before it exists, so a trim running now cannot delete it.
        *self.active.lock().unwrap().entry(path.clone()).or_default() += 1;
        let opened = fs::create_dir_all(&path).and_then(|()| {
            let marker = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path.join(MARKER))?;
            marker.set_modified(SystemTime::now())?;
            Ok(marker)
        });
        match opened {
            Ok(marker) => Ok(Entry {
                path,
                marker,
                active: self.active.clone(),
            }),
            Err(e) => {
                release(&self.active, &path);
                Err(e)
            }
        }
    }

    /// Keep `key`'s entry from being trimmed for as long as what this returns
    /// lives, without opening it. None when there is no such entry.
    pub fn hold(&self, key: &str) -> Option<Entry> {
        self.root.join(key).join(MARKER).is_file().then_some(())?;
        self.entry(key).ok()
    }

    /// Where `key`'s folder is, or would be.
    #[cfg(test)]
    pub(crate) fn entry_path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }

    /// Entry folders not in use.
    fn idle(&self) -> io::Result<Vec<PathBuf>> {
        let active = self.active.lock().unwrap().clone();
        let mut idle = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let path = item?.path();
            if path.join(MARKER).is_file() && !active.contains_key(&path) {
                idle.push(path);
            }
        }
        Ok(idle)
    }

    /// Disk space of the entries under `root`: those not in use, then those
    /// in use, which may exceed the target until playback stops. Reads only.
    pub fn usage_at(root: &Path) -> io::Result<(u64, u64)> {
        let active = ACTIVE.lock().unwrap().clone();
        let (mut idle, mut used) = (0, 0);
        let items = match fs::read_dir(root) {
            Ok(items) => items,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
            Err(e) => return Err(e),
        };
        for item in items {
            let path = item?.path();
            if !path.join(MARKER).is_file() {
                continue;
            }
            let size = allocated(&path, false).unwrap_or_default();
            if active.contains_key(&path) {
                used += size;
            } else {
                idle += size;
            }
        }
        Ok((idle, used))
    }

    /// Disk space allocated by entries not in use. NTFS reports written data
    /// only once it reaches the disk, so this can lag by seconds after a file
    /// closes and much longer while it is open. Callers count the playing
    /// entry themselves. Entries that cannot be measured are left out.
    pub fn idle_usage(&self) -> io::Result<u64> {
        Ok(self
            .idle()?
            .iter()
            .map(|path| allocated(path, false).unwrap_or_default())
            .sum())
    }

    /// Deletes inactive entries until they fit the target, keeping the most
    /// recently used ones. Returns their usage afterwards. An entry that
    /// cannot be measured or deleted is reported and skipped.
    pub fn trim(&self) -> io::Result<u64> {
        let mut idle = Vec::new();
        for path in self.idle()? {
            let measured = fs::metadata(path.join(MARKER))
                .and_then(|m| m.modified())
                .and_then(|used| Ok((used, allocated(&path, true)?)));
            match measured {
                Ok((used, size)) => idle.push((used, size, path)),
                Err(e) => eprintln!("Cache: skipped {}: {e}", path.display()),
            }
        }
        idle.sort_by_key(|e| std::cmp::Reverse(e.0));
        let mut kept = 0;
        for (_, size, path) in idle {
            if kept + size <= self.target {
                kept += size;
                continue;
            }
            // Checked again under the lock, held while deleting, so an entry
            // opened since the scan is never removed.
            let active = self.active.lock().unwrap();
            if active.contains_key(&path) {
                continue;
            }
            if let Err(e) = remove(&path) {
                eprintln!("Cache: could not delete {}: {e}", path.display());
                kept += size;
            }
        }
        Ok(kept)
    }

    /// One line for the controls panel. `active` is what the playing torrent
    /// holds, which may exceed the target until playback stops, and `idle`
    /// what [`Self::idle_usage`] found.
    pub fn status(&self, idle: Option<u64>, active: u64) -> String {
        const MIB: u64 = 1 << 20;
        let Some(idle) = idle else {
            return "Cache usage unknown".into();
        };
        let used = idle + active;
        let overage = used.saturating_sub(self.target);
        format!(
            "Cache   {} of {} MiB{}",
            used / MIB,
            self.target / MIB,
            if overage > 0 {
                format!("   ·   {} MiB active overage", overage / MIB)
            } else {
                String::new()
            }
        )
    }
}

/// Deletes an entry's data, then its marker and folder. If any data remains,
/// for example a file another program holds open, the marker stays so a
/// later trim counts the entry and tries again.
fn remove(folder: &Path) -> io::Result<()> {
    let mut failed = None;
    for item in fs::read_dir(folder)? {
        let item = item?;
        if item.file_name() == MARKER {
            continue;
        }
        let path = item.path();
        let removed = if item.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = removed {
            failed.get_or_insert(e);
        }
    }
    if let Some(e) = failed {
        return Err(e);
    }
    fs::remove_file(folder.join(MARKER))?;
    fs::remove_dir(folder)
}

/// Bytes actually allocated on disk. Cache files are sparse, so their
/// length overstates what they use. `flush` first writes cached data of
/// idle files to disk, so the count includes it.
fn allocated(path: &Path, flush: bool) -> io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        let mut total = 0;
        for item in fs::read_dir(path)? {
            total += allocated(&item?.path(), flush)?;
        }
        return Ok(total);
    }
    if flush && meta.is_file() {
        // Best effort. A file that cannot be opened for writing is measured as is.
        if let Ok(file) = OpenOptions::new().write(true).open(path) {
            let _ = file.sync_all();
        }
    }
    file_allocation(path, &meta)
}

#[cfg(unix)]
fn file_allocation(_: &Path, meta: &fs::Metadata) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.blocks() * 512)
}

#[cfg(windows)]
fn file_allocation(path: &Path, _: &fs::Metadata) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetCompressedFileSizeW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0u32;
    // Allocated clusters of sparse and compressed files.
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), Some(&mut high)) };
    if low == u32::MAX {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    Ok((u64::from(high) << 32) | u64::from(low))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(cache: &Cache, key: &str, bytes: usize, age_s: u64) {
        let e = cache.entry(key).unwrap();
        fs::write(e.path().join("data"), vec![1u8; bytes]).unwrap();
        drop(e);
        File::options()
            .write(true)
            .open(cache.root.join(key).join(MARKER))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age_s))
            .unwrap();
    }

    fn names(cache: &Cache) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&cache.root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_folder_stays_in_use_until_its_last_holder_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 0).unwrap();
        let playing = cache.entry("shared").unwrap();
        fs::write(playing.path().join("data"), vec![1u8; 64 << 10]).unwrap();
        // Checking the same torrent while it plays, then finishing the check.
        drop(cache.entry("shared").unwrap());
        cache.trim().unwrap();
        assert!(dir.path().join("shared/data").is_file());
        drop(playing);
        cache.trim().unwrap();
        assert!(!dir.path().join("shared").exists());
    }

    #[test]
    fn a_second_cache_never_trims_an_entry_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let playing = Cache::open(dir.path(), 0).unwrap();
        let held = playing.entry("playing").unwrap();
        fs::write(held.path().join("data"), vec![1u8; 64 << 10]).unwrap();
        // Checking a source opens the same folder again with no room.
        let checking = Cache::open(dir.path(), 0).unwrap();
        checking.trim().unwrap();
        assert!(dir.path().join("playing/data").is_file());
        drop(held);
        checking.trim().unwrap();
        assert!(!dir.path().join("playing").exists());
    }

    #[test]
    fn trim_keeps_the_newest_entries_that_fit() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 300 << 10).unwrap();
        entry(&cache, "old-small", 40 << 10, 300);
        entry(&cache, "middle", 120 << 10, 200);
        entry(&cache, "new-large", 200 << 10, 100);
        // Files and folders Torflix did not create are neither counted nor removed.
        fs::write(dir.path().join("stray"), vec![1u8; 100 << 10]).unwrap();
        fs::create_dir(dir.path().join("foreign")).unwrap();
        fs::write(dir.path().join("foreign/video.mkv"), vec![1u8; 400 << 10]).unwrap();
        let idle = cache.idle_usage().unwrap();
        assert!((360 << 10..460 << 10).contains(&idle), "{idle}");
        let kept = cache.trim().unwrap();
        assert_eq!(
            names(&cache),
            ["foreign", "new-large", "old-small", "stray"]
        );
        assert!(!dir.path().join("foreign").join(MARKER).exists());
        assert!(kept <= cache.target(), "{kept}");
        assert_eq!(kept, cache.idle_usage().unwrap());
    }

    #[test]
    fn trim_never_removes_the_playing_entry() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 100 << 10).unwrap();
        entry(&cache, "idle", 50 << 10, 10);
        let active = cache.entry("active").unwrap();
        fs::write(active.path().join("data"), vec![1u8; 200 << 10]).unwrap();
        // The active entry borrows beyond the target without evicting others.
        assert!(cache.trim().unwrap() >= 50 << 10);
        assert_eq!(names(&cache), ["active", "idle"]);
        // Once released it is the newest entry but too large to keep.
        drop(active);
        assert!(cache.trim().unwrap() < 100 << 10);
        assert_eq!(names(&cache), ["idle"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_delete_keeps_the_entry_managed() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 0).unwrap();
        entry(&cache, "held", 50 << 10, 10);
        let movie = dir.path().join("held").join("Movie (2019)");
        fs::create_dir(&movie).unwrap();
        fs::write(movie.join("movie.mkv"), vec![1u8; 50 << 10]).unwrap();
        // Another program holds the video without allowing deletion.
        let held = OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(movie.join("movie.mkv"))
            .unwrap();
        assert!(cache.trim().unwrap() >= 50 << 10);
        assert!(dir.path().join("held").join(MARKER).is_file());
        assert!(cache.idle_usage().unwrap() >= 50 << 10);
        // Once released, the next trim finishes the job.
        drop(held);
        assert_eq!(cache.trim().unwrap(), 0);
        assert!(names(&cache).is_empty());
    }
}
