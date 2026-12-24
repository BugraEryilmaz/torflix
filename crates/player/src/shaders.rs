//! Compiled shaders, kept from one film to the next. libmpv compiles them
//! anew for each one it opens, which is most of the time to its first
//! picture on Windows, unless it has a folder to keep them in. It never
//! empties that folder: what is left over from other films, displays and
//! drivers goes here, once a session is over.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A film leaves some 3 MiB, and most films the same.
const LIMIT: u64 = 48 << 20;

/// The folder of one session, tidied when it is dropped: after the player.
pub(crate) struct Shaders(PathBuf);

impl Shaders {
    /// None without a folder that can be written and named to libmpv.
    pub fn keep(folder: Option<&Path>) -> Option<(Self, String)> {
        let folder = folder?;
        let name = folder.to_str()?.to_owned();
        std::fs::create_dir_all(folder).ok()?;
        Some((Self(folder.to_owned()), name))
    }
}

impl Drop for Shaders {
    fn drop(&mut self) {
        trim(&self.0, LIMIT);
    }
}

/// Delete the oldest files of `folder` until the rest fit in `limit` bytes.
/// One that cannot be read or deleted now is left for the next time.
fn trim(folder: &Path, limit: u64) {
    let Ok(items) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = items
        .flatten()
        .filter_map(|item| {
            let about = item.metadata().ok().filter(|m| m.is_file())?;
            Some((about.modified().ok()?, about.len(), item.path()))
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    let mut held = 0;
    for (_, size, path) in files {
        held += size;
        if held > limit {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_oldest_make_room() {
        let folder = std::env::temp_dir().join(format!("torflix-shaders-{}", std::process::id()));
        let (kept, name) = Shaders::keep(Some(&folder)).expect("a folder");
        assert_eq!(Path::new(&name), folder);
        assert!(Shaders::keep(None).is_none());
        let from = SystemTime::now() - Duration::from_secs(1000);
        for age in 0..10u64 {
            let file = std::fs::File::create(folder.join(format!("shader_{age}"))).unwrap();
            file.set_len(100).unwrap();
            file.set_modified(from - Duration::from_secs(age)).unwrap();
        }
        trim(&folder, 1000);
        let left = || {
            let mut left: Vec<String> = std::fs::read_dir(&folder)
                .unwrap()
                .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            left.sort();
            left
        };
        assert_eq!(left().len(), 10, "all fit");
        trim(&folder, 350);
        assert_eq!(left(), ["shader_0", "shader_1", "shader_2"]);
        drop(kept);
        assert_eq!(left().len(), 3, "far from the limit");
        std::fs::remove_dir_all(&folder).unwrap();
        // Gone meanwhile: nothing to do.
        trim(&folder, 0);
    }
}
