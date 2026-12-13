//! Changing to another encode of the same work during playback.
//!
//! A switch carries the latest position the player confirmed, the pause
//! state, the speed and the viewer's track choices by meaning, never a byte
//! offset or a numeric track ID. Two files are the same cut only when what
//! is known about them agrees: the episode, the edition and the runtime.
//! Duration alone cannot prove alignment, so an unknown or different cut
//! needs the viewer's confirmation and then starts from the beginning.

use crate::policy::tracks::{Track, TrackKind};
use crate::settings::normalize_language;

/// The new file must resume within this many seconds of the confirmed
/// position.
pub const TOLERANCE_SECONDS: f64 = 2.;

/// Runtimes closer than this many seconds, or this fraction, are one cut.
const SAME_RUNTIME_SECONDS: f64 = 2.;
const SAME_RUNTIME_FRACTION: f64 = 0.005;
/// Beyond this fraction the runtimes describe another cut, or a different
/// frame rate such as a PAL speed-up, which also breaks alignment.
const OTHER_CUT_FRACTION: f64 = 0.04;

/// What is known about one file's cut.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cut {
    /// From the release name: "extended", "director's cut" and so on.
    pub edition: Option<String>,
    /// Seconds, measured by the player or stated by the provider.
    pub duration: Option<f64>,
    /// Season and episode the file holds, for series.
    pub episode: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compat {
    /// The same cut as far as anything shows. Switch at the same time.
    Compatible,
    /// It may be another cut. Ask, then start the new file from the start.
    Uncertain(String),
    /// Another cut or another episode. Never switched at the same time.
    Incompatible(String),
}

impl Compat {
    pub fn allows_same_time(&self) -> bool {
        *self == Compat::Compatible
    }
}

fn edition_label(edition: &Option<String>) -> String {
    edition.clone().unwrap_or_else(|| "usual".into())
}

/// Whether the player can move from `from` to `to` at the same time.
pub fn compatibility(from: &Cut, to: &Cut) -> Compat {
    if let (Some(a), Some(b)) = (from.episode, to.episode)
        && a != b
    {
        return Compat::Incompatible(format!(
            "It holds S{:02}E{:02}, not S{:02}E{:02}",
            b.0, b.1, a.0, a.1
        ));
    }
    if from.edition != to.edition {
        return if from.edition.is_some() && to.edition.is_some() {
            Compat::Incompatible(format!(
                "The {} cut, not the {} one",
                edition_label(&to.edition),
                edition_label(&from.edition)
            ))
        } else {
            Compat::Uncertain(format!(
                "It may be another cut: {} rather than {}",
                edition_label(&to.edition),
                edition_label(&from.edition)
            ))
        };
    }
    durations(from.duration, to.duration)
}

/// Compare two runtimes in seconds.
pub fn durations(from: Option<f64>, to: Option<f64>) -> Compat {
    let (Some(a), Some(b)) = (
        from.filter(|d| d.is_finite() && *d > 0.),
        to.filter(|d| d.is_finite() && *d > 0.),
    ) else {
        return Compat::Uncertain("Its runtime is not known yet".into());
    };
    let diff = (a - b).abs();
    let longest = a.max(b);
    if diff <= SAME_RUNTIME_SECONDS.max(longest * SAME_RUNTIME_FRACTION) {
        Compat::Compatible
    } else if diff <= longest * OTHER_CUT_FRACTION {
        Compat::Uncertain(format!(
            "The runtimes differ by {}, so it may be another cut",
            gap(diff)
        ))
    } else {
        Compat::Incompatible(format!("The runtimes differ by {}: another cut", gap(diff)))
    }
}

/// A runtime difference in seconds under two minutes, else in minutes.
fn gap(seconds: f64) -> String {
    if seconds < 120. {
        format!("{seconds:.0} s")
    } else {
        format!("{:.0} min", seconds / 60.)
    }
}

/// The viewer's subtitle choice, by meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubtitleChoice {
    Off,
    Track {
        language: Option<String>,
        forced: bool,
    },
}

/// An audio track by meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioChoice {
    pub language: Option<String>,
    pub title: Option<String>,
}

/// Everything carried from the old file to the new one.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    /// The latest media time the player confirmed, in seconds.
    pub time: f64,
    pub paused: bool,
    pub speed: f64,
    pub audio: Option<AudioChoice>,
    pub subtitle: SubtitleChoice,
}

impl Handoff {
    /// Capture the choices from the old file's tracks.
    pub fn new(time: f64, paused: bool, speed: f64, tracks: &[Track]) -> Self {
        let audio = tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected)
            .map(|t| AudioChoice {
                language: t.language.as_deref().map(normalize_language),
                title: t.title.clone(),
            });
        let subtitle = tracks
            .iter()
            .find(|t| t.kind == TrackKind::Subtitle && t.selected)
            .map_or(SubtitleChoice::Off, |t| SubtitleChoice::Track {
                language: t.language.as_deref().map(normalize_language),
                forced: t.forced,
            });
        Self {
            time,
            paused,
            speed,
            audio,
            subtitle,
        }
    }

    /// The new file's track IDs for the same choices: the audio track, if
    /// one matches, and the subtitle track or 0 for none. A choice the new
    /// file cannot honour falls back to its default audio and to no
    /// subtitles rather than a different subtitle language.
    pub fn reselect(&self, tracks: &[Track]) -> (Option<i64>, i64) {
        let same_language = |t: &Track, language: &Option<String>| {
            t.language.as_deref().map(normalize_language) == *language
        };
        let audio = self.audio.as_ref().and_then(|choice| {
            let candidates: Vec<&Track> = tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Audio && same_language(t, &choice.language))
                .collect();
            candidates
                .iter()
                .find(|t| t.title == choice.title)
                .or_else(|| candidates.iter().find(|t| t.default))
                .or_else(|| candidates.first())
                .map(|t| t.id)
        });
        let subtitle = match &self.subtitle {
            SubtitleChoice::Off => 0,
            SubtitleChoice::Track { language, forced } => {
                let candidates: Vec<&Track> = tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Subtitle && same_language(t, language))
                    .collect();
                candidates
                    .iter()
                    .find(|t| t.forced == *forced)
                    // Never show full dialogue for a forced-only choice.
                    .or_else(|| candidates.iter().find(|_| !*forced))
                    .map_or(0, |t| t.id)
            }
        };
        (audio, subtitle)
    }
}

/// Whether the new file resumed close enough to the confirmed position.
pub fn resumed_in_time(handoff: f64, confirmed: f64) -> bool {
    (confirmed - handoff).abs() <= TOLERANCE_SECONDS
}

/// A crop in source pixels fits only the frame size it was made for.
pub fn crop_survives(old: (u32, u32), new: (u32, u32)) -> bool {
    old == new
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(edition: Option<&str>, duration: Option<f64>) -> Cut {
        Cut {
            edition: edition.map(str::to_owned),
            duration,
            episode: None,
        }
    }

    #[test]
    fn the_same_runtime_and_edition_is_compatible() {
        let a = cut(None, Some(5400.));
        assert_eq!(
            compatibility(&a, &cut(None, Some(5401.5))),
            Compat::Compatible
        );
        // Half a percent of a long film.
        assert_eq!(
            compatibility(&a, &cut(None, Some(5426.))),
            Compat::Compatible
        );
    }

    #[test]
    fn other_cuts_need_confirmation_or_are_refused() {
        let a = cut(None, Some(5400.));
        assert!(matches!(
            compatibility(&a, &cut(None, Some(5520.))),
            Compat::Uncertain(_)
        ));
        assert_eq!(
            compatibility(&a, &cut(None, Some(6600.))),
            Compat::Incompatible("The runtimes differ by 20 min: another cut".into())
        );
        // A short clip's gap reads in seconds, not "0 min".
        assert_eq!(
            durations(Some(30.), Some(24.)),
            Compat::Incompatible("The runtimes differ by 6 s: another cut".into())
        );
        assert!(matches!(
            compatibility(&a, &cut(None, None)),
            Compat::Uncertain(why) if why.contains("not known")
        ));
        assert!(matches!(
            compatibility(&cut(Some("extended"), Some(5400.)), &cut(Some("theatrical"), Some(5400.))),
            Compat::Incompatible(why) if why.contains("theatrical")
        ));
        assert!(matches!(
            compatibility(&a, &cut(Some("extended"), Some(5400.))),
            Compat::Uncertain(_)
        ));
        let episode = |e| Cut {
            episode: Some((1, e)),
            ..cut(None, Some(1500.))
        };
        assert!(matches!(
            compatibility(&episode(1), &episode(2)),
            Compat::Incompatible(_)
        ));
        assert!(compatibility(&episode(2), &episode(2)).allows_same_time());
    }

    fn track(id: i64, kind: TrackKind, language: Option<&str>, forced: bool) -> Track {
        Track {
            id,
            kind,
            language: language.map(str::to_owned),
            title: None,
            forced,
            default: false,
            selected: false,
        }
    }

    #[test]
    fn track_choices_carry_by_meaning() {
        let mut old = vec![
            track(1, TrackKind::Audio, Some("eng"), false),
            track(2, TrackKind::Audio, Some("fre"), false),
            track(3, TrackKind::Subtitle, Some("en"), true),
        ];
        old[1].selected = true;
        old[2].selected = true;
        let handoff = Handoff::new(612.4, true, 1., &old);
        assert_eq!(
            handoff.subtitle,
            SubtitleChoice::Track {
                language: Some("en".into()),
                forced: true
            }
        );
        // The new file numbers and tags its tracks differently.
        let new = vec![
            track(1, TrackKind::Audio, Some("fr"), false),
            track(2, TrackKind::Audio, Some("en"), false),
            track(3, TrackKind::Subtitle, Some("eng"), false),
            track(4, TrackKind::Subtitle, Some("eng"), true),
        ];
        assert_eq!(handoff.reselect(&new), (Some(1), 4));
        // Forced only never becomes full dialogue.
        assert_eq!(handoff.reselect(&new[..3]), (Some(1), 0));
        let off = Handoff {
            subtitle: SubtitleChoice::Off,
            ..handoff
        };
        assert_eq!(off.reselect(&new).1, 0);
    }

    #[test]
    fn resume_tolerance_and_crop() {
        assert!(resumed_in_time(600., 601.9));
        assert!(!resumed_in_time(600., 602.5));
        assert!(crop_survives((3840, 2160), (3840, 2160)));
        assert!(!crop_survives((3840, 2160), (1920, 1080)));
    }
}
