//! Identities and records shared by the store and the interface.

use std::path::PathBuf;

/// A local profile. Profiles separate history and preferences on one
/// installation. They are not an access control boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkId(pub i64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
}

/// The longest profile name, in characters.
pub const PROFILE_NAME_MAX: usize = 40;

/// Trim a proposed profile name and check it is usable.
pub fn profile_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name");
    }
    if name.chars().count() > PROFILE_NAME_MAX {
        return Err("Use at most 40 characters");
    }
    if name.chars().any(char::is_control) {
        return Err("Names cannot contain control characters");
    }
    Ok(name.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WorkKind {
    /// A file on a local volume, identified by its path until the catalog
    /// can match it to a movie or episode.
    LocalFile { path: PathBuf, size: u64 },
    /// One file of an imported torrent. The metainfo is saved with the
    /// library, so playing it again needs no magnet resolution.
    Torrent {
        /// Lowercase hex SHA-1 of the info dictionary.
        info_hash: String,
        /// Index of the file in the torrent's file list.
        file: usize,
        /// The file's path inside the torrent, joined with `/`.
        path: String,
        size: u64,
    },
}

/// One movie or episode. Shared by every profile on the installation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Work {
    pub id: WorkId,
    pub title: String,
    pub kind: WorkKind,
    /// The title was derived from a file or release name and the viewer has
    /// not confirmed or corrected it.
    pub provisional: bool,
}

/// The longest title, in characters.
pub const TITLE_MAX: usize = 200;

/// Trim a title the viewer typed and check it is usable.
pub fn work_title(title: &str) -> Result<String, &'static str> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Enter a title");
    }
    if title.chars().count() > TITLE_MAX {
        return Err("Use at most 200 characters");
    }
    if title.chars().any(char::is_control) {
        return Err("Titles cannot contain control characters");
    }
    Ok(title.to_owned())
}

/// One profile's history for one work. Positions are in milliseconds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Progress {
    /// Where playback resumes. Zero after completion or a reset.
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    /// Watched at least once, by playback or an explicit mark.
    pub watched: bool,
    /// Unix milliseconds of the last playback, if any.
    pub last_played_ms: Option<i64>,
    /// Bumped by explicit marks. A checkpoint carrying an older revision
    /// belongs to playback that began before the mark, and is ignored.
    pub revision: i64,
}

impl Progress {
    /// Seconds to resume from.
    pub fn resume_at(&self) -> f64 {
        self.position_ms as f64 / 1000.
    }

    /// Partly watched, so it belongs in Continue Watching.
    pub fn in_progress(&self) -> bool {
        self.position_ms > 0
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.duration_ms.filter(|d| *d > 0)?;
        Some((self.position_ms as f64 / total as f64).clamp(0., 1.) as f32)
    }
}

/// A title for a local file, from its name.
pub fn title_from_path(path: &std::path::Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = stem.replace(['.', '_'], " ");
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        "Untitled".into()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names_are_trimmed_and_bounded() {
        assert_eq!(profile_name("  Ada "), Ok("Ada".into()));
        assert!(profile_name("   ").is_err());
        assert!(profile_name(&"x".repeat(41)).is_err());
        assert!(profile_name(&"é".repeat(40)).is_ok());
        assert!(profile_name("a\u{7}b").is_err());
    }

    #[test]
    fn titles_come_from_file_names() {
        let path = std::path::Path::new("/films/Night.of_the..Living Dead.mkv");
        assert_eq!(title_from_path(path), "Night of the Living Dead");
        assert_eq!(title_from_path(std::path::Path::new("/x/.mkv")), "mkv");
        assert_eq!(title_from_path(std::path::Path::new("/")), "Untitled");
    }

    #[test]
    fn typed_titles_are_trimmed_and_bounded() {
        assert_eq!(work_title("  Night Train "), Ok("Night Train".into()));
        assert!(work_title(" ").is_err());
        assert!(work_title(&"x".repeat(201)).is_err());
        assert!(work_title("a\nb").is_err());
    }

    #[test]
    fn progress_fraction_and_resume() {
        let p = Progress {
            position_ms: 30_000,
            duration_ms: Some(120_000),
            ..Default::default()
        };
        assert_eq!(p.fraction(), Some(0.25));
        assert_eq!(p.resume_at(), 30.);
        assert!(p.in_progress());
        assert!(!Progress::default().in_progress());
    }
}
