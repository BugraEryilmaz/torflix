//! Initial audio and subtitle choice from a profile's preferences.
//!
//! Audio is chosen first. Subtitle visibility then depends on the chosen
//! audio: in Auto, audio the viewer understands gets forced subtitles only,
//! other audio gets full subtitles. Forced only never falls back to full
//! dialogue, and Off shows nothing. Untagged audio counts as understood.

use crate::settings::{ProfileSettings, SubtitleMode, normalize_language};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

/// A track as the player reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub language: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
    pub default: bool,
    pub selected: bool,
}

impl Track {
    fn speaks(&self, language: &str) -> bool {
        self.language
            .as_deref()
            .is_some_and(|l| normalize_language(l) == normalize_language(language))
    }

    /// Commentary and audio description rank below main dialogue.
    fn secondary(&self) -> bool {
        self.title.as_deref().is_some_and(|t| {
            let t = t.to_lowercase();
            t.contains("comment") || t.contains("description") || t.contains("descriptive")
        })
    }

    /// A short label for menus: language, title and flags.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        parts.push(match self.language.as_deref() {
            Some(l) => {
                let code = normalize_language(l);
                crate::settings::language_name(&code).to_owned()
            }
            None => "Unknown language".into(),
        });
        if let Some(title) = self.title.as_deref().filter(|t| !t.is_empty()) {
            parts.push(title.to_owned());
        }
        if self.forced {
            parts.push("Forced".into());
        }
        parts.join(" · ")
    }
}

/// Lower is better.
fn audio_rank(track: &Track) -> (bool, bool) {
    (track.secondary(), !track.default)
}

pub fn choose_audio(tracks: &[Track], settings: &ProfileSettings) -> Option<i64> {
    let audio = tracks.iter().filter(|t| t.kind == TrackKind::Audio);
    let preferred = settings.audio_language.as_deref().and_then(|lang| {
        audio
            .clone()
            .filter(|t| t.speaks(lang))
            .min_by_key(|t| audio_rank(t))
    });
    preferred
        .or_else(|| audio.min_by_key(|t| audio_rank(t)))
        .map(|t| t.id)
}

/// `None` turns subtitles off.
pub fn choose_subtitle(
    tracks: &[Track],
    audio: Option<i64>,
    settings: &ProfileSettings,
) -> Option<i64> {
    let matching: Vec<&Track> = tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Subtitle && t.speaks(&settings.subtitle_language))
        .collect();
    let forced = || matching.iter().find(|t| t.forced).map(|t| t.id);
    let full = || {
        matching
            .iter()
            .filter(|t| !t.forced)
            .min_by_key(|t| (t.secondary(), !t.default))
            .map(|t| t.id)
    };
    match settings.subtitles {
        SubtitleMode::Off => None,
        SubtitleMode::ForcedOnly => forced(),
        SubtitleMode::Always => full().or_else(forced),
        SubtitleMode::Auto => {
            let spoken = audio
                .and_then(|id| {
                    tracks
                        .iter()
                        .find(|t| t.id == id && t.kind == TrackKind::Audio)
                })
                .and_then(|t| t.language.as_deref());
            match spoken {
                Some(language) if !settings.understands(language) => full().or_else(forced),
                _ => forced(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, kind: TrackKind, language: &str, title: &str, forced: bool) -> Track {
        Track {
            id,
            kind,
            language: (!language.is_empty()).then(|| language.into()),
            title: (!title.is_empty()).then(|| title.into()),
            forced,
            default: false,
            selected: false,
        }
    }

    fn sample() -> Vec<Track> {
        use TrackKind::*;
        vec![
            track(1, Audio, "jpn", "", false),
            track(2, Audio, "eng", "Commentary", false),
            track(3, Audio, "eng", "", false),
            track(1, Subtitle, "eng", "Signs", true),
            track(2, Subtitle, "eng", "SDH", false),
            track(3, Subtitle, "fre", "", false),
        ]
    }

    #[test]
    fn audio_prefers_main_dialogue_in_the_chosen_language() {
        let mut settings = ProfileSettings {
            audio_language: Some("en".into()),
            ..Default::default()
        };
        assert_eq!(choose_audio(&sample(), &settings), Some(3));
        settings.audio_language = None;
        assert_eq!(choose_audio(&sample(), &settings), Some(1), "original");
        settings.audio_language = Some("de".into());
        assert_eq!(choose_audio(&sample(), &settings), Some(1), "unavailable");
        assert_eq!(choose_audio(&[], &settings), None);
    }

    #[test]
    fn auto_subtitles_follow_the_spoken_language() {
        let settings = ProfileSettings::default();
        // Japanese is not understood: full English subtitles.
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), Some(2));
        // English is understood: forced signs only.
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(1));
        // Untagged audio counts as understood.
        let mut tracks = sample();
        tracks[0].language = None;
        assert_eq!(choose_subtitle(&tracks, Some(1), &settings), Some(1));
    }

    #[test]
    fn forced_only_and_off_never_show_full_dialogue() {
        let mut settings = ProfileSettings {
            subtitles: SubtitleMode::ForcedOnly,
            ..Default::default()
        };
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), Some(1));
        let no_forced: Vec<_> = sample().into_iter().filter(|t| !t.forced).collect();
        assert_eq!(choose_subtitle(&no_forced, Some(1), &settings), None);
        settings.subtitles = SubtitleMode::Off;
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), None);
        settings.subtitles = SubtitleMode::Always;
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(2));
        settings.subtitle_language = "fr".into();
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(3));
    }

    #[test]
    fn labels_name_the_language() {
        assert_eq!(sample()[3].label(), "English · Signs · Forced");
        assert_eq!(
            track(9, TrackKind::Audio, "", "", false).label(),
            "Unknown language"
        );
    }
}
