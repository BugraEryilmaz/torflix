//! Disposable piece cache with one folder per torrent, keyed by info hash.
//!
//! An active entry is locked and borrows disk beyond the target while it
//! plays. Inactive entries are trimmed to the target when the cache opens and
//! after playback stops. Trimming keeps the most recently used entries that
//! fit and deletes the rest whole. It never touches or counts a locked entry,
//! so pieces are not removed behind a live engine, including one in another
//! process. Only folders that Torflix created are entries. Anything else in
//! the cache folder is left alone and not counted.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Marks a folder as an entry, holds its lock and records when it was last used.
const MARKER: &str = ".torflix-entry";
/// Serializes trimming with creating and locking entries across processes.
const CACHE_LOCK: &str = ".torflix-cache";

#[derive(Clone)]
pub struct Cache {
    root: PathBuf,
    target: u64,
}

/// A locked cache folder. Dropping it releases the lock.
pub struct Entry {
    path: PathBuf,
    marker: File,
}

impl Entry {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _ = self.marker.set_modified(SystemTime::now());
    }
}

/// An inactive entry while a trim holds its lock.
struct Idle {
    used: SystemTime,
    size: u64,
    path: PathBuf,
    marker: File,
}

impl Cache {
    /// Opens the cache and trims data left by earlier sessions, including
    /// ones that crashed. librqbit re-verifies retained pieces when a
    /// torrent opens, so partially written pieces are never served.
    pub fn open(root: &Path, target: u64) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let cache = Self {
            root: root.to_owned(),
            target,
        };
        cache.trim()?;
        Ok(cache)
    }

    pub fn target(&self) -> u64 {
        self.target
    }

    /// Locks the folder for `key`, creating it if needed.
    pub fn entry(&self, key: &str) -> io::Result<Entry> {
        let _guard = self.guard(true)?;
        let path = self.root.join(key);
        fs::create_dir_all(&path)?;
        let marker = lock(&path, true)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::ResourceBusy,
                "another Torflix process is using this torrent's cache",
            )
        })?;
        marker.set_modified(SystemTime::now())?;
        Ok(Entry { path, marker })
    }

    /// Disk space allocated by entries no process is using. NTFS reports
    /// written data only once it reaches the disk, so this can lag by seconds
    /// after a file closes and much longer while it is open. Callers count
    /// active entries themselves. Fails with `WouldBlock` while any process
    /// is trimming, creating an entry or measuring, so a status line polled
    /// by two players may briefly show usage as unknown. Entries that cannot
    /// be measured are left out.
    pub fn idle_usage(&self) -> io::Result<u64> {
        let _guard = self
            .guard(false)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))?;
        let mut total = 0;
        for item in fs::read_dir(&self.root)? {
            let path = item?.path();
            if let Ok(Some(_marker)) = lock(&path, false) {
                total += allocated(&path, false).unwrap_or_default();
            }
        }
        Ok(total)
    }

    /// Deletes inactive entries until they fit the target, keeping the most
    /// recently used ones. Returns their usage afterwards. An entry that
    /// cannot be measured or deleted is reported and skipped.
    pub fn trim(&self) -> io::Result<u64> {
        let _guard = self.guard(true)?;
        let mut idle = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let path = item?.path();
            let measured = lock(&path, false).and_then(|marker| {
                // Not an entry, or active, possibly in another process.
                let Some(marker) = marker else {
                    return Ok(None);
                };
                Ok(Some(Idle {
                    used: marker.metadata()?.modified()?,
                    size: allocated(&path, true)?,
                    path: path.clone(),
                    marker,
                }))
            });
            match measured {
                Ok(entry) => idle.extend(entry),
                Err(e) => eprintln!("Cache: skipped {}: {e}", path.display()),
            }
        }
        idle.sort_by_key(|e| std::cmp::Reverse(e.used));
        let mut kept = 0;
        for Idle {
            size, path, marker, ..
        } in idle
        {
            if kept + size <= self.target {
                kept += size;
                continue;
            }
            if let Err(e) = remove(&path, marker) {
                eprintln!("Cache: could not delete {}: {e}", path.display());
                kept += size;
            }
        }
        Ok(kept)
    }

    /// One line for the controls panel. `active` is what the playing torrent
    /// holds, which may exceed the target until playback stops.
    pub fn status(&self, active: u64) -> String {
        const MIB: u64 = 1 << 20;
        let Ok(idle) = self.idle_usage() else {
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

    /// The cache-wide lock. Without `wait`, None when another handle holds it.
    fn guard(&self, wait: bool) -> io::Result<Option<File>> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(CACHE_LOCK))?;
        if wait {
            file.lock()?;
            return Ok(Some(file));
        }
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

/// Deletes an entry's data, then its marker and folder. If any data remains,
/// the marker stays so a later trim counts the entry and tries again.
fn remove(folder: &Path, marker: File) -> io::Result<()> {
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
    // Release the lock so the marker can be deleted on Windows. The cache
    // lock keeps other processes from taking the entry meanwhile.
    drop(marker);
    fs::remove_file(folder.join(MARKER))?;
    fs::remove_dir(folder)
}

/// The entry's locked marker. None when another handle holds it, or when
/// `folder` is not an entry and `create` is false.
fn lock(folder: &Path, create: bool) -> io::Result<Option<File>> {
    if !create && !folder.join(MARKER).is_file() {
        return Ok(None);
    }
    let marker = OpenOptions::new()
        .create(create)
        .truncate(false)
        .write(true)
        .open(folder.join(MARKER))?;
    match marker.try_lock() {
        Ok(()) => Ok(Some(marker)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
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
            [
                ".torflix-cache",
                "foreign",
                "new-large",
                "old-small",
                "stray"
            ]
        );
        assert!(!dir.path().join("foreign").join(MARKER).exists());
        assert!(kept <= cache.target(), "{kept}");
        assert_eq!(kept, cache.idle_usage().unwrap());
    }

    #[test]
    fn trim_never_removes_a_locked_entry() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 100 << 10).unwrap();
        entry(&cache, "idle", 50 << 10, 10);
        let active = cache.entry("active").unwrap();
        fs::write(active.path().join("data"), vec![1u8; 200 << 10]).unwrap();
        // The active entry borrows beyond the target without evicting others.
        assert!(cache.trim().unwrap() >= 50 << 10);
        assert_eq!(names(&cache), [".torflix-cache", "active", "idle"]);
        assert_eq!(
            cache.entry("active").err().map(|e| e.kind()),
            Some(io::ErrorKind::ResourceBusy)
        );
        // Once released it is the newest entry but too large to keep.
        drop(active);
        assert!(cache.trim().unwrap() < 100 << 10);
        assert_eq!(names(&cache), [".torflix-cache", "idle"]);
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
        assert_eq!(names(&cache), [".torflix-cache"]);
    }
}
