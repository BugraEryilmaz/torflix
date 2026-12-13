//! Audio and subtitle choice from a profile's preferences.
//!
//! Audio is chosen first, from the ordered spoken languages. Subtitle
//! visibility then depends on the chosen audio: in Auto, audio the viewer
//! understands gets forced subtitles only, other audio gets full subtitles.
//! Forced only never falls back to full dialogue, and Off shows nothing.
//! Untagged audio counts as understood. Subtitle languages are tried in
//! order, and within a language the viewer's accessibility preference picks
//! between subtitles for the deaf and hard of hearing (SDH) and plain ones.
//!
//! Files are often tagged badly. A track tagged `und`, or not at all, takes
//! the language its title names, and a title saying "Forced", "Signs" or
//! "SDH" counts like the flag.

use crate::settings::{
    ORIGINAL, ProfileSettings, SubtitleMode, language_from_name, normalize_language,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackKind {
    #[default]
    Audio,
    Subtitle,
}

/// A track as the player reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub language: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
    pub default: bool,
    pub selected: bool,
    /// Flagged for the deaf and hard of hearing.
    pub hearing_impaired: bool,
    /// Flagged for the visually impaired: audio description.
    pub visual_impaired: bool,
    /// Loaded from a file beside the video, a download or a provider rather
    /// than the file itself.
    pub external: bool,
}

/// Tags that say nothing about the language.
const UNTAGGED: &[&str] = &["und", "mul", "zxx", "mis", "unknown"];

fn title_words(title: &str) -> Vec<String> {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Track {
    /// The track's language in its two-letter form where known. A missing
    /// or `und` tag, or a tag spelled out in words, falls back to the
    /// language the title names.
    pub fn spoken(&self) -> Option<String> {
        let tag = self
            .language
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && !UNTAGGED.contains(&t.to_ascii_lowercase().as_str()));
        match tag {
            Some(tag) if tag.len() <= 3 || tag.contains('-') || tag.contains('_') => {
                Some(normalize_language(tag))
            }
            Some(words) => language_from_name(words)
                .map(str::to_owned)
                .or_else(|| Some(normalize_language(words))),
            None => self
                .title
                .as_deref()
                .and_then(language_from_name)
                .map(str::to_owned),
        }
    }

    pub fn speaks(&self, language: &str) -> bool {
        self.spoken()
            .is_some_and(|l| l == normalize_language(language))
    }

    /// Forced by flag, or by a title such as "Forced" or "Signs & Songs".
    pub fn is_forced(&self) -> bool {
        self.forced
            || self.title.as_deref().is_some_and(|t| {
                title_words(t)
                    .iter()
                    .any(|w| matches!(w.as_str(), "forced" | "signs" | "foreign"))
            })
    }

    /// For the deaf and hard of hearing, by flag or a title such as "SDH".
    pub fn is_hearing_impaired(&self) -> bool {
        self.hearing_impaired
            || self.title.as_deref().is_some_and(|t| {
                let lower = t.to_lowercase();
                lower.contains("hearing")
                    || title_words(t)
                        .iter()
                        .any(|w| matches!(w.as_str(), "sdh" | "cc" | "hi"))
            })
    }

    fn commentary(&self) -> bool {
        self.title
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains("comment"))
    }

    /// Audio description, by flag or title.
    fn description(&self) -> bool {
        self.visual_impaired
            || self.title.as_deref().is_some_and(|t| {
                let t = t.to_lowercase();
                t.contains("description") || t.contains("descriptive")
            })
    }

    /// A short label for menus: language, title and flags.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        parts.push(match self.spoken() {
            Some(code) => crate::settings::language_name(&code).to_owned(),
            None => "Unknown language".into(),
        });
        if let Some(title) = self.title.as_deref().filter(|t| !t.is_empty()) {
            parts.push(title.to_owned());
        }
        if self.forced {
            parts.push("Forced".into());
        }
        if self.hearing_impaired {
            parts.push("SDH".into());
        }
        if self.visual_impaired {
            parts.push("Audio description".into());
        }
        parts.join(" · ")
    }
}

/// Lower is better: main dialogue (or description when asked for), then
/// the file's default.
fn audio_rank(track: &Track, description: bool) -> (bool, bool, bool) {
    (
        track.commentary(),
        track.description() != description,
        !track.default,
    )
}

/// The audio track to play. `original` is the title's original language,
/// when the catalog knows it.
pub fn choose_audio(
    tracks: &[Track],
    settings: &ProfileSettings,
    original: Option<&str>,
) -> Option<i64> {
    let audio: Vec<&Track> = tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .collect();
    let best = |candidates: &mut dyn Iterator<Item = &&Track>| {
        candidates
            .min_by_key(|t| audio_rank(t, settings.audio_description))
            .map(|t| t.id)
    };
    for wanted in &settings.audio_languages {
        let language = if wanted == ORIGINAL {
            match original {
                Some(language) => language,
                // Files usually mark their original audio as the default.
                None => return best(&mut audio.iter()),
            }
        } else {
            wanted.as_str()
        };
        if let Some(id) = best(&mut audio.iter().filter(|t| t.speaks(language))) {
            return Some(id);
        }
    }
    best(&mut audio.iter())
}

/// The language tags to hand the player before it lists tracks, best
/// first. The list stops at Original when the original language is unknown,
/// so the file's default wins from there.
pub fn audio_tags(settings: &ProfileSettings, original: Option<&str>) -> Vec<String> {
    let mut tags = Vec::new();
    for wanted in &settings.audio_languages {
        let language = if wanted == ORIGINAL {
            match original {
                Some(language) => language,
                None => break,
            }
        } else {
            wanted.as_str()
        };
        for tag in crate::settings::language_tags(language) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    tags
}

/// Whether the viewer needs full subtitles for this audio: Always, or Auto
/// with audio in a language outside the understood ones.
fn wants_full(tracks: &[Track], audio: Option<i64>, settings: &ProfileSettings) -> bool {
    match settings.subtitles {
        SubtitleMode::Always => true,
        SubtitleMode::Auto => {
            let spoken = audio
                .and_then(|id| {
                    tracks
                        .iter()
                        .find(|t| t.id == id && t.kind == TrackKind::Audio)
                })
                .and_then(Track::spoken);
            spoken.is_some_and(|language| !settings.understands(&language))
        }
        SubtitleMode::Off | SubtitleMode::ForcedOnly => false,
    }
}

/// The subtitle track to show. `None` turns subtitles off.
pub fn choose_subtitle(
    tracks: &[Track],
    audio: Option<i64>,
    settings: &ProfileSettings,
) -> Option<i64> {
    if settings.subtitles == SubtitleMode::Off {
        return None;
    }
    let full_wanted = wants_full(tracks, audio, settings);
    for language in &settings.subtitle_languages {
        let matching: Vec<&Track> = tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Subtitle && t.speaks(language))
            .collect();
        let forced = matching.iter().find(|t| t.is_forced()).map(|t| t.id);
        let full = matching
            .iter()
            .filter(|t| !t.is_forced())
            .min_by_key(|t| {
                (
                    t.is_hearing_impaired() != settings.accessibility,
                    t.commentary(),
                    !t.default,
                )
            })
            .map(|t| t.id);
        let chosen = if full_wanted { full.or(forced) } else { forced };
        if chosen.is_some() {
            return chosen;
        }
    }
    None
}

/// Subtitles the viewer wants that the tracks do not have, to look for
/// online: full subtitles in the first subtitle language. Forced subtitles
/// are not looked for, and nothing is when subtitles are off or the chosen
/// tracks already satisfy the preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    /// Two-letter codes, best first.
    pub languages: Vec<String>,
    pub hearing_impaired: bool,
}

pub fn missing(tracks: &[Track], audio: Option<i64>, settings: &ProfileSettings) -> Option<Need> {
    if !wants_full(tracks, audio, settings) {
        return None;
    }
    let chosen = choose_subtitle(tracks, audio, settings).and_then(|id| {
        tracks
            .iter()
            .find(|t| t.id == id && t.kind == TrackKind::Subtitle)
    });
    if chosen.is_some_and(|t| !t.is_forced()) {
        return None;
    }
    Some(Need {
        languages: settings
            .subtitle_languages
            .iter()
            .map(|l| normalize_language(l))
            .collect(),
        hearing_impaired: settings.accessibility,
    })
}

/// How the viewer last chose subtitles in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubtitleControl {
    /// The preferences decide, and follow audio changes.
    #[default]
    Automatic,
    /// The viewer picked a track or Off. Audio changes leave it alone.
    Manual,
}

/// After the audio changes to `audio`, the subtitle track Auto now wants,
/// if it differs from the one shown: `Some(None)` turns subtitles off. A
/// manual choice, including Off, is kept.
pub fn follow_audio(
    tracks: &[Track],
    audio: i64,
    settings: &ProfileSettings,
    control: SubtitleControl,
) -> Option<Option<i64>> {
    if control == SubtitleControl::Manual {
        return None;
    }
    let shown = tracks
        .iter()
        .find(|t| t.kind == TrackKind::Subtitle && t.selected)
        .map(|t| t.id);
    let wanted = choose_subtitle(tracks, Some(audio), settings);
    (wanted != shown).then_some(wanted)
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
            ..Default::default()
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
            track(4, Subtitle, "eng", "", false),
        ]
    }

    fn audio(languages: &[&str]) -> ProfileSettings {
        ProfileSettings {
            audio_languages: languages.iter().map(|l| (*l).into()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn audio_follows_the_ordered_list_and_prefers_main_dialogue() {
        assert_eq!(choose_audio(&sample(), &audio(&["en"]), None), Some(3));
        assert_eq!(
            choose_audio(&sample(), &audio(&["de", "en"]), None),
            Some(3)
        );
        assert_eq!(
            choose_audio(&sample(), &audio(&["de"]), None),
            Some(1),
            "unavailable"
        );
        assert_eq!(choose_audio(&[], &audio(&["en"]), None), None);
        // Original resolves through the catalog, or to the file's default.
        let mut tracks = sample();
        assert_eq!(
            choose_audio(&tracks, &audio(&[ORIGINAL]), Some("ja")),
            Some(1)
        );
        tracks[2].default = true;
        assert_eq!(choose_audio(&tracks, &audio(&[ORIGINAL]), None), Some(3));
        assert_eq!(
            choose_audio(&tracks, &audio(&["fr", ORIGINAL]), Some("ja")),
            Some(1)
        );
        assert_eq!(
            audio_tags(&audio(&["fr", ORIGINAL, "en"]), None),
            ["fr", "fre", "fra"]
        );
        assert_eq!(
            audio_tags(&audio(&[ORIGINAL, "en"]), Some("ja")),
            ["ja", "jpn", "en", "eng"]
        );
    }

    #[test]
    fn audio_description_is_chosen_only_when_asked_for() {
        use TrackKind::*;
        let tracks = vec![
            Track {
                visual_impaired: true,
                default: true,
                ..track(1, Audio, "eng", "", false)
            },
            track(2, Audio, "eng", "", false),
        ];
        let mut settings = audio(&["en"]);
        assert_eq!(choose_audio(&tracks, &settings, None), Some(2));
        settings.audio_description = true;
        assert_eq!(choose_audio(&tracks, &settings, None), Some(1));
    }

    #[test]
    fn auto_subtitles_follow_the_spoken_language() {
        let settings = ProfileSettings::default();
        // Japanese is not understood: full English subtitles, plain first.
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), Some(4));
        // English is understood: forced signs only.
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(1));
        // Untagged audio counts as understood.
        let mut tracks = sample();
        tracks[0].language = None;
        assert_eq!(choose_subtitle(&tracks, Some(1), &settings), Some(1));
    }

    #[test]
    fn accessibility_prefers_sdh_and_languages_are_tried_in_order() {
        let mut settings = ProfileSettings {
            accessibility: true,
            ..Default::default()
        };
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), Some(2));
        settings.subtitle_languages = vec!["de".into(), "fr".into(), "en".into()];
        assert_eq!(choose_subtitle(&sample(), Some(1), &settings), Some(3));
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
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(4));
        settings.subtitle_languages = vec!["fr".into()];
        assert_eq!(choose_subtitle(&sample(), Some(3), &settings), Some(3));
    }

    #[test]
    fn badly_tagged_tracks_are_read_from_their_titles() {
        use TrackKind::*;
        let tracks = vec![
            track(1, Audio, "und", "Japanese", false),
            // Tagged in words, forced only by its title, SDH only by title.
            track(1, Subtitle, "English", "Signs & Songs", false),
            track(2, Subtitle, "", "English (SDH)", false),
            track(3, Subtitle, "und", "", false),
        ];
        assert_eq!(tracks[0].spoken().as_deref(), Some("ja"));
        assert!(tracks[1].is_forced() && tracks[1].speaks("en"));
        assert!(tracks[2].is_hearing_impaired() && tracks[2].speaks("eng"));
        assert_eq!(tracks[3].spoken(), None, "unknown stays unknown");
        let settings = ProfileSettings::default();
        // Japanese audio is not understood, so the untagged-but-titled
        // English SDH track is chosen over the forced signs.
        assert_eq!(choose_subtitle(&tracks, Some(1), &settings), Some(2));
        assert_eq!(tracks[2].label(), "English · English (SDH)");
        assert!(!track(9, Subtitle, "en", "Hiragana", false).is_hearing_impaired());
    }

    #[test]
    fn missing_subtitles_are_looked_for_only_when_full_ones_are_wanted() {
        use TrackKind::*;
        let settings = ProfileSettings::default();
        let only_forced = vec![
            track(1, Audio, "jpn", "", false),
            track(1, Subtitle, "eng", "", true),
        ];
        let need = missing(&only_forced, Some(1), &settings).expect("full English wanted");
        assert_eq!(need.languages, ["en"]);
        // Understood audio wants forced subtitles at most.
        let english = vec![track(1, Audio, "eng", "", false)];
        assert_eq!(missing(&english, Some(1), &settings), None);
        assert_eq!(missing(&sample(), Some(1), &settings), None, "embedded");
        let off = ProfileSettings {
            subtitles: SubtitleMode::Off,
            ..Default::default()
        };
        assert_eq!(missing(&only_forced, Some(1), &off), None);
        let sidecar = vec![
            track(1, Audio, "jpn", "", false),
            Track {
                external: true,
                ..track(2, Subtitle, "en", "", false)
            },
        ];
        assert_eq!(missing(&sidecar, Some(1), &settings), None, "sidecar");
    }

    #[test]
    fn changing_the_spoken_language_updates_auto_and_keeps_manual_choices() {
        let settings = ProfileSettings::default();
        let mut tracks = sample();
        // English audio with forced signs shown automatically.
        tracks[2].selected = true;
        tracks[3].selected = true;
        let auto = SubtitleControl::Automatic;
        assert_eq!(follow_audio(&tracks, 1, &settings, auto), Some(Some(4)));
        assert_eq!(follow_audio(&tracks, 3, &settings, auto), None, "unchanged");
        assert_eq!(
            follow_audio(&tracks, 1, &settings, SubtitleControl::Manual),
            None
        );
        // Back to understood audio with full subtitles shown: forced again.
        tracks[3].selected = false;
        tracks[6].selected = true;
        assert_eq!(follow_audio(&tracks, 3, &settings, auto), Some(Some(1)));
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
