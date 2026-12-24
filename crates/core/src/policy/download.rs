//! Offline downloads: their states, the space they need and the names their
//! files take on disk. A download lives outside the media cache, so cache
//! trimming never counts or removes it. Profiles keep a download; the files
//! stay until the last one lets it go and the viewer deletes them.

/// Where a download stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// Waiting for the download before it.
    Queued,
    Running,
    /// Stopped by the viewer, or by quitting. Verified data is kept.
    Paused,
    /// Every byte arrived. The file is being checked against the torrent.
    Verifying,
    /// Verified and moved to its final name with its subtitles and details.
    Complete,
    Failed,
    /// The folder holding it cannot be found, for example on a drive that
    /// is not connected.
    Missing,
}

impl State {
    pub const ALL: [Self; 7] = [
        Self::Queued,
        Self::Running,
        Self::Paused,
        Self::Verifying,
        Self::Complete,
        Self::Failed,
        Self::Missing,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Verifying => "verifying",
            Self::Complete => "complete",
            Self::Failed => "failed",
            Self::Missing => "missing",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == text)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Downloading",
            Self::Paused => "Paused",
            Self::Verifying => "Verifying",
            Self::Complete => "Ready offline",
            Self::Failed => "Failed",
            Self::Missing => "Drive or folder missing",
        }
    }

    /// Transfers may run for it.
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Verifying)
    }
}

/// Subtitles, details and a poster add little, but are counted.
pub const EXTRAS_BYTES: u64 = 16 << 20;

/// What a download still needs on its volume: the rest of the file and its
/// extras, plus the free-space floor kept for the rest of the computer.
pub fn needed(size: u64, done: u64) -> u64 {
    size.saturating_sub(done) + EXTRAS_BYTES
}

/// Decimal, as every size the app shows.
fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}

/// Refuse a download that would leave less than `floor` bytes free.
pub fn check_space(size: u64, done: u64, free: u64, floor: u64) -> Result<(), String> {
    let need = needed(size, done);
    if free < need.saturating_add(floor) {
        return Err(format!(
            "Needs {:.1} GB but only {:.1} GB is free on that drive, and {:.1} GB stays free. \
             Choose another folder in Settings or free some space.",
            gb(need),
            gb(free),
            gb(floor)
        ));
    }
    Ok(())
}

/// A file or folder name that is safe on Windows and macOS: no separators,
/// reserved characters, control characters, trailing dots or spaces, or
/// reserved device names. At most 120 characters.
pub fn safe_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    out = out.chars().take(120).collect();
    let out = out.trim_end_matches(['.', ' ']).to_owned();
    let stem = out
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if out.is_empty() || out.starts_with('.') {
        "Untitled".into()
    } else if reserved {
        format!("{out} (video)")
    } else {
        out
    }
}

/// What removing a profile's copy does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// Other profiles keep it, so the files stay.
    KeepFiles,
    /// This was the last profile keeping it. The files are deleted only if
    /// the viewer explicitly asked for that.
    DeleteFiles,
    /// The last profile let it go without asking to delete. The files stay
    /// and the download is listed for every profile until deleted.
    Orphaned,
    /// The last profile let go of one whose files are gone. With no files
    /// to keep it listed for, it leaves the list.
    Forgotten,
}

pub fn removal(other_owners: usize, delete_files: bool, missing: bool) -> Removal {
    match (other_owners, delete_files) {
        (0, true) => Removal::DeleteFiles,
        (0, false) if missing => Removal::Forgotten,
        (0, false) => Removal::Orphaned,
        _ => Removal::KeepFiles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip() {
        for state in State::ALL {
            assert_eq!(State::parse(state.as_str()), Some(state));
        }
        assert_eq!(State::parse("x"), None);
        assert!(State::Queued.active() && !State::Paused.active());
    }

    #[test]
    fn space_counts_the_rest_extras_and_the_floor() {
        const GIB: u64 = 1 << 30;
        assert_eq!(needed(4 * GIB, GIB), 3 * GIB + EXTRAS_BYTES);
        assert!(check_space(4 * GIB, 0, 10 * GIB, 5 * GIB).is_ok());
        let refused = check_space(4 * GIB, 0, 8 * GIB, 5 * GIB).unwrap_err();
        assert!(refused.contains("Needs 4.3 GB"), "{refused}");
        assert!(
            check_space(4 * GIB, 3 * GIB, 7 * GIB, 5 * GIB).is_ok(),
            "resumed"
        );
    }

    #[test]
    fn names_are_safe_on_both_systems() {
        assert_eq!(safe_name("Night: Train / 1968?"), "Night Train 1968");
        assert_eq!(safe_name("Film..."), "Film");
        assert_eq!(safe_name("CON"), "CON (video)");
        assert_eq!(safe_name("com1.mkv"), "com1.mkv (video)");
        assert_eq!(safe_name("..\\.."), "Untitled");
        assert_eq!(safe_name("a\u{0}b"), "a b");
        assert_eq!(safe_name(&"x".repeat(300)).len(), 120);
        assert_eq!(safe_name("千と千尋"), "千と千尋");
    }

    #[test]
    fn only_the_last_owner_can_delete_the_files() {
        assert_eq!(removal(1, true, false), Removal::KeepFiles);
        assert_eq!(removal(0, true, false), Removal::DeleteFiles);
        assert_eq!(removal(0, false, false), Removal::Orphaned);
        assert_eq!(removal(1, false, true), Removal::KeepFiles);
        assert_eq!(removal(0, false, true), Removal::Forgotten);
    }
}
