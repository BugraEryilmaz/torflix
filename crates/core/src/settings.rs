//! Profile and device settings, and the rules that keep them valid.
//!
//! The store saves only validated settings. On load, an invalid field (from a
//! hand-edited database or an older version) falls back to its default and is
//! reported, so one bad value never discards the rest.

use serde::{Deserialize, Serialize};

/// Languages offered in Settings, as ISO 639-1 codes with English names.
/// Tracks may use either the two- or three-letter form.
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "eng", "English"),
    ("fr", "fre", "French"),
    ("de", "ger", "German"),
    ("es", "spa", "Spanish"),
    ("it", "ita", "Italian"),
    ("pt", "por", "Portuguese"),
    ("nl", "dut", "Dutch"),
    ("tr", "tur", "Turkish"),
    ("ja", "jpn", "Japanese"),
    ("ko", "kor", "Korean"),
    ("zh", "chi", "Chinese"),
];

/// Bibliographic and terminologic ISO 639-2 codes that differ.
const ALIASES: &[(&str, &str)] = &[("fra", "fr"), ("deu", "de"), ("nld", "nl"), ("zho", "zh")];

/// Reduce a track or setting language tag to its two-letter form where known.
/// Unknown tags are lowercased and kept, so they still compare equal.
pub fn normalize_language(tag: &str) -> String {
    let primary = tag
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Some((two, _, _)) = LANGUAGES.iter().find(|(_, three, _)| *three == primary) {
        return (*two).into();
    }
    if let Some((_, two)) = ALIASES.iter().find(|(three, _)| *three == primary) {
        return (*two).into();
    }
    primary
}

/// Every tag a track may use for this language, two-letter form first.
pub fn language_tags(code: &str) -> Vec<String> {
    let code = normalize_language(code);
    let mut tags = vec![code.clone()];
    for (two, three, _) in LANGUAGES {
        if *two == code {
            tags.push((*three).into());
        }
    }
    for (three, two) in ALIASES {
        if *two == code {
            tags.push((*three).into());
        }
    }
    tags
}

pub fn language_name(code: &str) -> &str {
    LANGUAGES
        .iter()
        .find(|(two, _, _)| *two == code)
        .map(|(_, _, name)| *name)
        .unwrap_or(code)
}

/// A two- or three-letter primary tag with an optional region, such as
/// `en`, `por` or `pt-BR`.
fn valid_language(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    let region = parts.next();
    (2..=3).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_lowercase())
        && parts.next().is_none()
        && region.is_none_or(|r| {
            (r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase()))
                || (r.len() == 3 && r.bytes().all(|b| b.is_ascii_digit()))
        })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleMode {
    Off,
    /// Full subtitles for audio outside the understood languages, forced
    /// subtitles otherwise.
    #[default]
    Auto,
    /// Only forced tracks, never full dialogue.
    ForcedOnly,
    Always,
}

impl SubtitleMode {
    pub const ALL: [Self; 4] = [Self::Off, Self::Auto, Self::ForcedOnly, Self::Always];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Auto => "Auto",
            Self::ForcedOnly => "Forced only",
            Self::Always => "Always",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Framing {
    /// Show the whole frame.
    #[default]
    Fit,
    /// Fill the viewport, which can trim picture.
    Fill,
}

/// The resolution a profile prefers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// The display's resolution, up to 2160p.
    #[default]
    Auto,
    P720,
    P1080,
    P2160,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Auto, Self::P720, Self::P1080, Self::P2160];

    pub fn height(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::P720 => Some(720),
            Self::P1080 => Some(1080),
            Self::P2160 => Some(2160),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P2160 => "2160p",
        }
    }
}

/// Whether a profile wants HDR releases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrChoice {
    /// HDR when the display reports HDR output.
    #[default]
    Auto,
    Prefer,
    Avoid,
}

impl HdrChoice {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Prefer, Self::Avoid];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Prefer => "Prefer HDR",
            Self::Avoid => "Avoid HDR",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub field: &'static str,
    pub reason: String,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.reason)
    }
}

pub const SUBTITLE_LIFT_MAX: u8 = 90;
pub const SUBTITLE_LIFT_STEP: u8 = 5;

/// Playback defaults owned by one profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileSettings {
    /// Preferred spoken language. `None` keeps the file's original audio.
    pub audio_language: Option<String>,
    /// Languages the viewer understands without subtitles.
    pub understood: Vec<String>,
    pub subtitles: SubtitleMode,
    pub subtitle_language: String,
    /// Percent of the picture height subtitles are raised by.
    pub subtitle_lift: u8,
    pub framing: Framing,
    /// Percent.
    pub volume: u8,
    pub quality: Quality,
    /// Never fall back to another resolution.
    pub insist_quality: bool,
    pub hdr: HdrChoice,
    /// ISO 3166-1 alpha-2 country for release dates. `None` shows all.
    pub region: Option<String>,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            audio_language: None,
            understood: vec!["en".into()],
            subtitles: SubtitleMode::Auto,
            subtitle_language: "en".into(),
            subtitle_lift: 0,
            framing: Framing::Fit,
            volume: 100,
            quality: Quality::Auto,
            insist_quality: false,
            hdr: HdrChoice::Auto,
            region: None,
        }
    }
}

impl ProfileSettings {
    pub fn validate(&self) -> Result<(), Vec<Invalid>> {
        let mut invalid = Vec::new();
        let mut fail = |field, reason: &str| {
            invalid.push(Invalid {
                field,
                reason: reason.into(),
            })
        };
        if self
            .audio_language
            .as_deref()
            .is_some_and(|l| !valid_language(l))
        {
            fail("audio_language", "not a language tag");
        }
        if self.understood.iter().any(|l| !valid_language(l)) {
            fail("understood", "not a language tag");
        }
        if self.understood.len() > LANGUAGES.len() * 2 {
            fail("understood", "too many languages");
        }
        if !valid_language(&self.subtitle_language) {
            fail("subtitle_language", "not a language tag");
        }
        if self.subtitle_lift > SUBTITLE_LIFT_MAX
            || !self.subtitle_lift.is_multiple_of(SUBTITLE_LIFT_STEP)
        {
            fail("subtitle_lift", "use 0 to 90 in steps of 5");
        }
        if self.volume > 100 {
            fail("volume", "use 0 to 100");
        }
        if self
            .region
            .as_deref()
            .is_some_and(|r| r.len() != 2 || !r.bytes().all(|b| b.is_ascii_uppercase()))
        {
            fail("region", "use a two-letter country code such as US");
        }
        if invalid.is_empty() {
            Ok(())
        } else {
            Err(invalid)
        }
    }

    /// Replace each invalid field with its default.
    pub fn sanitized(mut self) -> (Self, Vec<Invalid>) {
        let Err(invalid) = self.validate() else {
            return (self, Vec::new());
        };
        let default = Self::default();
        for field in &invalid {
            match field.field {
                "audio_language" => self.audio_language = default.audio_language.clone(),
                "understood" => self.understood = default.understood.clone(),
                "subtitle_language" => self.subtitle_language = default.subtitle_language.clone(),
                "subtitle_lift" => self.subtitle_lift = default.subtitle_lift,
                "volume" => self.volume = default.volume,
                "region" => self.region = default.region.clone(),
                _ => unreachable!("every validated field has a default"),
            }
        }
        (self, invalid)
    }

    pub fn understands(&self, language: &str) -> bool {
        let language = normalize_language(language);
        self.understood
            .iter()
            .any(|l| normalize_language(l) == language)
    }
}

pub const CACHE_LIMIT_MIN_MIB: u64 = 256;
pub const CACHE_LIMIT_MAX_MIB: u64 = 1 << 20;
/// Transfer limits in Mbit/s. Zero means unlimited.
pub const TRANSFER_LIMIT_MAX_MBPS: u32 = 10_000;
/// At most this many PeerTube instances are searched.
pub const PEERTUBE_HOSTS_MAX: usize = 8;

/// A host name such as `video.blender.org`, with no scheme, port or path.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Settings for this installation, shared by every profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSettings {
    /// Reusable media cache target in MiB. Active playback may exceed it.
    pub cache_limit_mib: u64,
    /// Closing the window hides it to the tray when a tray is available.
    pub close_to_tray: bool,
    pub hardware_decoding: bool,
    /// The viewer has read how torrent transfers expose their address and
    /// upload to peers, and allows them. Nothing connects to a swarm before.
    pub torrents_allowed: bool,
    /// Mbit/s. Zero means unlimited.
    pub download_limit_mbps: u32,
    /// Mbit/s. Zero means unlimited.
    pub upload_limit_mbps: u32,
    /// Torrent playback pauses rather than let free space on the cache's
    /// volume fall below this many MiB.
    pub free_space_floor_mib: u64,
    /// Search the Internet Archive for sources.
    pub archive_search: bool,
    /// PeerTube instances searched for sources. Empty turns PeerTube off.
    pub peertube_hosts: Vec<String>,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            cache_limit_mib: 2048,
            close_to_tray: true,
            hardware_decoding: true,
            torrents_allowed: false,
            download_limit_mbps: 0,
            upload_limit_mbps: 10,
            free_space_floor_mib: 5120,
            archive_search: true,
            peertube_hosts: vec![
                "video.blender.org".into(),
                "vod.newellijay.tv".into(),
                "fedi.video".into(),
            ],
        }
    }
}

impl DeviceSettings {
    pub fn validate(&self) -> Result<(), Vec<Invalid>> {
        let mut invalid = Vec::new();
        let mut fail = |field, reason: &str| {
            invalid.push(Invalid {
                field,
                reason: reason.into(),
            })
        };
        if !(CACHE_LIMIT_MIN_MIB..=CACHE_LIMIT_MAX_MIB).contains(&self.cache_limit_mib) {
            fail("cache_limit_mib", "use 256 MiB to 1 TiB");
        }
        if self.download_limit_mbps > TRANSFER_LIMIT_MAX_MBPS {
            fail("download_limit_mbps", "use 0 to 10000 Mbit/s");
        }
        if self.upload_limit_mbps > TRANSFER_LIMIT_MAX_MBPS {
            fail("upload_limit_mbps", "use 0 to 10000 Mbit/s");
        }
        if self.free_space_floor_mib > CACHE_LIMIT_MAX_MIB {
            fail("free_space_floor_mib", "use at most 1 TiB");
        }
        if self.peertube_hosts.len() > PEERTUBE_HOSTS_MAX
            || !self.peertube_hosts.iter().all(|h| valid_host(h))
        {
            fail(
                "peertube_hosts",
                "use up to 8 host names such as video.blender.org",
            );
        }
        if invalid.is_empty() {
            Ok(())
        } else {
            Err(invalid)
        }
    }

    /// Replace each invalid field with its default.
    pub fn sanitized(mut self) -> (Self, Vec<Invalid>) {
        let Err(invalid) = self.validate() else {
            return (self, Vec::new());
        };
        let default = Self::default();
        for field in &invalid {
            match field.field {
                "cache_limit_mib" => self.cache_limit_mib = default.cache_limit_mib,
                "download_limit_mbps" => self.download_limit_mbps = default.download_limit_mbps,
                "upload_limit_mbps" => self.upload_limit_mbps = default.upload_limit_mbps,
                "free_space_floor_mib" => self.free_space_floor_mib = default.free_space_floor_mib,
                "peertube_hosts" => self.peertube_hosts = default.peertube_hosts.clone(),
                _ => unreachable!("every validated field has a default"),
            }
        }
        (self, invalid)
    }

    /// Bytes per second for the engine, or `None` for unlimited.
    pub fn download_bps(&self) -> Option<u32> {
        mbps_to_bytes(self.download_limit_mbps)
    }

    pub fn upload_bps(&self) -> Option<u32> {
        mbps_to_bytes(self.upload_limit_mbps)
    }
}

fn mbps_to_bytes(mbps: u32) -> Option<u32> {
    (mbps > 0).then(|| mbps.saturating_mul(125_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert_eq!(ProfileSettings::default().validate(), Ok(()));
        assert_eq!(DeviceSettings::default().validate(), Ok(()));
    }

    #[test]
    fn language_tags() {
        for good in ["en", "por", "pt-BR", "es-419"] {
            assert!(valid_language(good), "{good}");
        }
        for bad in ["", "e", "EN", "engl", "en-br", "en-US-x", "e1"] {
            assert!(!valid_language(bad), "{bad}");
        }
        assert_eq!(normalize_language("eng"), "en");
        assert_eq!(normalize_language("fra"), "fr");
        assert_eq!(normalize_language("pt-BR"), "pt");
        assert_eq!(normalize_language("XYZ"), "xyz");
        assert_eq!(super::language_tags("fr"), ["fr", "fre", "fra"]);
        assert_eq!(super::language_tags("eng"), ["en", "eng"]);
    }

    #[test]
    fn invalid_fields_fall_back_alone() {
        let settings = ProfileSettings {
            volume: 140,
            subtitle_lift: 7,
            subtitle_language: "French".into(),
            framing: Framing::Fill,
            ..Default::default()
        };
        let errors = settings.validate().unwrap_err();
        assert_eq!(errors.len(), 3);
        let (fixed, reported) = settings.sanitized();
        assert_eq!(reported, errors);
        assert_eq!(fixed.volume, 100);
        assert_eq!(fixed.subtitle_lift, 0);
        assert_eq!(fixed.subtitle_language, "en");
        assert_eq!(fixed.framing, Framing::Fill, "valid fields are kept");
    }

    #[test]
    fn unknown_and_missing_fields_deserialize() {
        let settings: ProfileSettings =
            serde_json::from_str(r#"{"volume": 40, "future": true}"#).unwrap();
        assert_eq!(settings.volume, 40);
        assert_eq!(settings.subtitles, SubtitleMode::Auto);
    }

    #[test]
    fn source_preferences_validate() {
        let settings = ProfileSettings {
            region: Some("usa".into()),
            quality: Quality::P2160,
            ..Default::default()
        };
        let (fixed, errors) = settings.sanitized();
        assert_eq!(errors.len(), 1);
        assert_eq!(fixed.region, None);
        assert_eq!(fixed.quality, Quality::P2160);
        let old: ProfileSettings = serde_json::from_str(r#"{"volume": 40}"#).unwrap();
        assert_eq!((old.quality, old.hdr), (Quality::Auto, HdrChoice::Auto));
        let device = DeviceSettings {
            peertube_hosts: vec!["https://x.org".into()],
            ..Default::default()
        };
        let (fixed, errors) = device.sanitized();
        assert_eq!(errors.len(), 1);
        assert_eq!(fixed.peertube_hosts.len(), 3);
        assert!(valid_host("video.blender.org"));
        assert!(!valid_host("localhost"));
        assert!(!valid_host("a..b"));
        assert!(!valid_host("Video.org"));
    }

    #[test]
    fn cache_limit_is_bounded() {
        let device = DeviceSettings {
            cache_limit_mib: 10,
            close_to_tray: false,
            ..Default::default()
        };
        let (fixed, errors) = device.sanitized();
        assert_eq!(errors.len(), 1);
        assert_eq!(fixed.cache_limit_mib, 2048);
        assert!(!fixed.close_to_tray);
    }

    #[test]
    fn transfer_limits_are_bounded_and_convert_to_bytes() {
        let device = DeviceSettings {
            download_limit_mbps: 20_000,
            upload_limit_mbps: 8,
            free_space_floor_mib: u64::MAX,
            ..Default::default()
        };
        let (fixed, errors) = device.sanitized();
        assert_eq!(errors.len(), 2);
        assert_eq!(fixed.download_limit_mbps, 0);
        assert_eq!(fixed.free_space_floor_mib, 5120);
        assert_eq!(fixed.download_bps(), None, "zero is unlimited");
        assert_eq!(fixed.upload_bps(), Some(1_000_000));
        assert!(!fixed.torrents_allowed, "transfers start disallowed");
    }
}
