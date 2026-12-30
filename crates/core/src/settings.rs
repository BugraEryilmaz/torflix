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

/// Stands for the title's original language in an ordered audio list.
pub const ORIGINAL: &str = "original";

/// Native names, for tracks titled in their own language.
const NATIVE: &[(&str, &str)] = &[
    ("deutsch", "de"),
    ("français", "fr"),
    ("francais", "fr"),
    ("español", "es"),
    ("espanol", "es"),
    ("castellano", "es"),
    ("italiano", "it"),
    ("português", "pt"),
    ("portugues", "pt"),
    ("nederlands", "nl"),
    ("türkçe", "tr"),
    ("turkce", "tr"),
    ("日本語", "ja"),
    ("한국어", "ko"),
    ("中文", "zh"),
];

/// The language a track title or tag names in words, such as "English
/// (SDH)" or "Deutsch", for tracks tagged `und` or not at all.
pub fn language_from_name(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    for (two, _, name) in LANGUAGES {
        let name = name.to_ascii_lowercase();
        if words.iter().any(|w| *w == name) {
            return Some(two);
        }
    }
    NATIVE
        .iter()
        .find(|(name, _)| {
            words.iter().any(|w| w == name) || (!name.is_ascii() && lower.contains(name))
        })
        .map(|(_, code)| *code)
}

pub fn language_name(code: &str) -> &str {
    if code == ORIGINAL {
        return "Original";
    }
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

/// At most this many languages in each ordered list.
pub const LANGUAGE_LIST_MAX: usize = 16;
/// Bounds of the prepared start, in minutes.
pub const PREPARE_MINUTES_MIN: u8 = 1;
pub const PREPARE_MINUTES_MAX: u8 = 20;
/// Subtitle sizes, percent of libmpv's default.
pub const SUBTITLE_SIZES: &[u8] = &[75, 100, 125, 150, 200];
/// Interface text sizes, percent.
pub const TEXT_SIZES: &[u8] = &[100, 125, 150, 175];
/// Seconds the next-episode countdown can run.
pub const AUTOPLAY_SECONDS: &[u8] = &[5, 10, 20, 30];
/// At most this many liked genres.
pub const GENRES_MAX: usize = 24;

/// Genre names offered when a profile starts, as TMDB names them. Movies
/// and series use slightly different lists; these cover both.
pub const GENRES: &[&str] = &[
    "Action",
    "Adventure",
    "Animation",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "History",
    "Horror",
    "Music",
    "Mystery",
    "Romance",
    "Science Fiction",
    "Thriller",
    "War",
    "Western",
];

/// The [`GENRES`] a TMDB genre name stands for. Series use combined names
/// such as "Sci-Fi & Fantasy"; unknown names stand for none.
pub fn genre_names(name: &str) -> &'static [&'static str] {
    match name {
        "Action & Adventure" => &["Action", "Adventure"],
        "Sci-Fi & Fantasy" => &["Science Fiction", "Fantasy"],
        "War & Politics" => &["War"],
        "Kids" => &["Family"],
        other => match GENRES.iter().position(|g| *g == other) {
            Some(i) => std::slice::from_ref(&GENRES[i]),
            None => &[],
        },
    }
}

/// What a profile wants to discover. Applied before anything is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Mixed,
    Series,
    Movies,
}

impl Format {
    pub fn allows(self, kind: crate::catalog::TitleKind) -> bool {
        match self {
            Self::Mixed => true,
            Self::Series => kind == crate::catalog::TitleKind::Series,
            Self::Movies => kind == crate::catalog::TitleKind::Movie,
        }
    }
}

/// How many suggestions stray from what a profile usually watches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Explore {
    Never,
    #[default]
    Sometimes,
    Often,
}

impl Explore {
    /// One in how many.
    pub fn every(self) -> Option<usize> {
        match self {
            Self::Never => None,
            Self::Sometimes => Some(10),
            Self::Often => Some(5),
        }
    }
}

/// Playback defaults owned by one profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileSettings {
    /// Spoken languages, best first. [`ORIGINAL`] stands for the title's
    /// original language. When none is available the file's default plays.
    pub audio_languages: Vec<String>,
    /// Prefer audio description tracks over main dialogue.
    pub audio_description: bool,
    /// Languages the viewer understands without subtitles, best first.
    pub understood: Vec<String>,
    pub subtitles: SubtitleMode,
    /// Subtitle languages, best first. Never empty.
    pub subtitle_languages: Vec<String>,
    /// Prefer subtitles for the deaf and hard of hearing (SDH), which also
    /// describe sounds, over plain ones.
    pub accessibility: bool,
    /// Search the enabled subtitle providers when the wanted subtitles are
    /// missing from the file.
    pub online_subtitles: bool,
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
    /// Prepare the start of the next episode of followed series in the
    /// background. Off until the viewer opts in. A series can override it.
    pub prepare: bool,
    /// How much of an episode's start to prepare, in minutes. `None` leaves
    /// it to how the viewer watches each series (`policy::habit`).
    pub prepare_minutes: Option<u8>,
    /// Notify when a source for a new episode of a followed series is found.
    pub notify_releases: bool,
    /// Notify when a prepared start is ready to play.
    pub notify_ready: bool,
    /// Notify when an offline download completes.
    pub notify_downloads: bool,
    /// Genres the viewer said they like, from [`GENRES`]. Recommendations
    /// favor them, and a new profile starts from them.
    pub genres: Vec<String>,
    /// The viewer finished choosing what a new profile starts with, or
    /// skipped it.
    pub started: bool,
    /// Offer the next episode with a countdown when one ends.
    pub autoplay: bool,
    /// Seconds of that countdown, from [`AUTOPLAY_SECONDS`].
    pub autoplay_seconds: u8,
    /// Ask IntroDB where an episode's intro and end credits are, when the
    /// file's own chapters do not say.
    pub online_marks: bool,
    /// Subtitle size, percent of the default, from [`SUBTITLE_SIZES`].
    pub subtitle_size: u8,
    /// Interface text and spacing, percent, from [`TEXT_SIZES`]. The
    /// system's own display scaling applies as well.
    pub text_size: u8,
    /// What to suggest: series, movies or both.
    pub format: Format,
    /// How often a suggestion strays from what is usually watched.
    pub explore: Explore,
}

/// The settings that are about the viewer, and hold on each device they sync:
/// what they understand, like and want asked. The others suit one device: its
/// screen, sound, disk and connection.
pub const SHARED: &[&str] = &[
    "audio_languages",
    "audio_description",
    "understood",
    "subtitles",
    "subtitle_languages",
    "accessibility",
    "online_subtitles",
    "region",
    "genres",
    "started",
    "autoplay",
    "autoplay_seconds",
    "online_marks",
    "format",
    "explore",
];

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            audio_languages: vec![ORIGINAL.into()],
            audio_description: false,
            understood: vec!["en".into()],
            subtitles: SubtitleMode::Auto,
            subtitle_languages: vec!["en".into()],
            accessibility: false,
            online_subtitles: true,
            subtitle_lift: 0,
            framing: Framing::Fit,
            volume: 100,
            quality: Quality::Auto,
            insist_quality: false,
            hdr: HdrChoice::Auto,
            region: None,
            prepare: false,
            prepare_minutes: None,
            notify_releases: true,
            notify_ready: true,
            notify_downloads: true,
            genres: Vec::new(),
            started: false,
            autoplay: true,
            autoplay_seconds: 10,
            online_marks: true,
            subtitle_size: 100,
            text_size: 100,
            format: Format::Mixed,
            explore: Explore::Sometimes,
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
        if let Some(reason) = list_problem(&self.audio_languages, true) {
            fail("audio_languages", reason);
        }
        if let Some(reason) = list_problem(&self.understood, false) {
            fail("understood", reason);
        }
        if let Some(reason) = list_problem(&self.subtitle_languages, false) {
            fail("subtitle_languages", reason);
        } else if self.subtitle_languages.is_empty() {
            fail("subtitle_languages", "choose at least one language");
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
        if self
            .prepare_minutes
            .is_some_and(|m| !(PREPARE_MINUTES_MIN..=PREPARE_MINUTES_MAX).contains(&m))
        {
            fail("prepare_minutes", "use 1 to 20 minutes");
        }
        if self.genres.len() > GENRES_MAX
            || self.genres.iter().any(|g| !GENRES.contains(&g.as_str()))
        {
            fail("genres", "choose from the listed genres");
        }
        if !AUTOPLAY_SECONDS.contains(&self.autoplay_seconds) {
            fail("autoplay_seconds", "use 5, 10, 20 or 30 seconds");
        }
        if !SUBTITLE_SIZES.contains(&self.subtitle_size) {
            fail("subtitle_size", "use 75, 100, 125, 150 or 200%");
        }
        if !TEXT_SIZES.contains(&self.text_size) {
            fail("text_size", "use 100, 125, 150 or 175%");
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
                "audio_languages" => self.audio_languages = default.audio_languages.clone(),
                "understood" => self.understood = default.understood.clone(),
                "subtitle_languages" => {
                    self.subtitle_languages = default.subtitle_languages.clone()
                }
                "subtitle_lift" => self.subtitle_lift = default.subtitle_lift,
                "volume" => self.volume = default.volume,
                "region" => self.region = default.region.clone(),
                "prepare_minutes" => self.prepare_minutes = default.prepare_minutes,
                "genres" => self.genres = default.genres.clone(),
                "autoplay_seconds" => self.autoplay_seconds = default.autoplay_seconds,
                "subtitle_size" => self.subtitle_size = default.subtitle_size,
                "text_size" => self.text_size = default.text_size,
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

    /// The first spoken language wanted, `None` for the original. Release
    /// ranking uses it.
    pub fn first_audio(&self) -> Option<String> {
        self.audio_languages
            .first()
            .filter(|l| *l != ORIGINAL)
            .cloned()
    }

    /// These settings with a series' own choices in place of the profile's.
    pub fn with_rule(&self, rule: &TrackRule) -> Self {
        let mut settings = self.clone();
        if let Some(audio) = &rule.audio_languages {
            settings.audio_languages = audio.clone();
        }
        if let Some(mode) = rule.subtitles {
            settings.subtitles = mode;
        }
        if let Some(languages) = &rule.subtitle_languages {
            settings.subtitle_languages = languages.clone();
        }
        settings
    }
}

/// Why a language list is unusable, if it is.
fn list_problem(list: &[String], original: bool) -> Option<&'static str> {
    if list
        .iter()
        .any(|l| !(valid_language(l) || (original && l == ORIGINAL)))
    {
        return Some("not a language tag");
    }
    if list.len() > LANGUAGE_LIST_MAX {
        return Some("too many languages");
    }
    let mut seen: Vec<String> = Vec::new();
    for l in list {
        let n = normalize_language(l);
        if seen.contains(&n) {
            return Some("a language is listed twice");
        }
        seen.push(n);
    }
    None
}

/// A profile's own track choices for one series, replacing its defaults
/// for every episode. Unset fields keep the profile's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackRule {
    pub audio_languages: Option<Vec<String>>,
    pub subtitles: Option<SubtitleMode>,
    pub subtitle_languages: Option<Vec<String>>,
}

impl TrackRule {
    pub fn validate(&self) -> Result<(), Invalid> {
        let problem = self
            .audio_languages
            .as_deref()
            .and_then(|l| list_problem(l, true))
            .or_else(|| {
                self.subtitle_languages
                    .as_deref()
                    .and_then(|l| list_problem(l, false))
            })
            .or_else(|| {
                (self.subtitle_languages.as_ref().is_some_and(Vec::is_empty))
                    .then_some("choose at least one subtitle language")
            });
        match problem {
            Some(reason) => Err(Invalid {
                field: "track_rule",
                reason: reason.into(),
            }),
            None => Ok(()),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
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
    /// Where offline downloads go. `None` uses the platform's video folder.
    pub download_folder: Option<std::path::PathBuf>,
    /// Background work (schedule checks, source lookups and preparation)
    /// is paused, from the tray or Settings.
    pub background_paused: bool,
    /// Mbit/s for background preparation, within the download limit. Zero
    /// leaves only the download limit.
    pub background_limit_mbps: u32,
    /// Hold preparation while the computer runs on battery, when that can
    /// be detected.
    pub pause_on_battery: bool,
    /// Hold preparation while a game or another app is fullscreen, on a
    /// system where that can be detected.
    pub pause_on_fullscreen: bool,
    /// How new versions of Torflix arrive.
    pub updates: UpdateMode,
    pub phones: Phones,
}

/// Films for the phones that are paired with this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phones {
    pub on: bool,
    pub reach: PhoneReach,
    /// The address of the viewer's own relay.
    pub relay: String,
    /// The UDP port it had last, where phones look for it first. Zero before
    /// it had one.
    pub port: u16,
    pub paired: Vec<PairedPhone>,
}

/// From where a paired phone reaches this computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhoneReach {
    /// From anywhere, through public relays where no direct way is found.
    #[default]
    Anywhere,
    /// From anywhere, through the viewer's own relay.
    OwnRelay,
    /// From the same local network only.
    Nearby,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPhone {
    /// The public half of its key.
    pub id: String,
    pub name: String,
}

/// How Torflix looks for and fetches new versions of itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    /// Check daily and download in the background; install when the viewer
    /// chooses to.
    #[default]
    Automatic,
    /// Check daily, and download only when the viewer asks.
    Notify,
    /// Check only when the viewer asks.
    Manual,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            cache_limit_mib: 1907,
            close_to_tray: true,
            hardware_decoding: true,
            torrents_allowed: false,
            download_limit_mbps: 0,
            upload_limit_mbps: 10,
            free_space_floor_mib: 4768,
            archive_search: true,
            peertube_hosts: vec![
                "video.blender.org".into(),
                "vod.newellijay.tv".into(),
                "fedi.video".into(),
            ],
            download_folder: None,
            background_paused: false,
            background_limit_mbps: 20,
            pause_on_battery: true,
            pause_on_fullscreen: false,
            updates: UpdateMode::Automatic,
            phones: Phones::default(),
        }
    }
}

/// The MiB that make the round decimal amount an older choice was labelled
/// with: 5120, shown as "5 GB", becomes the 4768 MiB that are 5 GB.
fn decimal_mib(mib: u64) -> u64 {
    match mib {
        512 => 477,
        1024 => 954,
        2048 => 1907,
        4096 => 3815,
        5120 => 4768,
        8192 => 7629,
        10240 => 9537,
        16384 => 15259,
        20480 => 19073,
        other => other,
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
        if self.background_limit_mbps > TRANSFER_LIMIT_MAX_MBPS {
            fail("background_limit_mbps", "use 0 to 10000 Mbit/s");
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
        if self
            .download_folder
            .as_deref()
            .is_some_and(|f| !f.is_absolute() || f.as_os_str().len() > 1024)
        {
            fail("download_folder", "choose a folder by its full path");
        }
        if invalid.is_empty() {
            Ok(())
        } else {
            Err(invalid)
        }
    }

    /// Replace each invalid field with its default. A size chosen when
    /// Settings counted a GB as 1024 MiB becomes the amount it was labelled
    /// with, since every size is now shown as drives count them.
    pub fn sanitized(mut self) -> (Self, Vec<Invalid>) {
        self.cache_limit_mib = decimal_mib(self.cache_limit_mib);
        self.free_space_floor_mib = decimal_mib(self.free_space_floor_mib);
        let Err(invalid) = self.validate() else {
            return (self, Vec::new());
        };
        let default = Self::default();
        for field in &invalid {
            match field.field {
                "download_folder" => self.download_folder = None,
                "cache_limit_mib" => self.cache_limit_mib = default.cache_limit_mib,
                "download_limit_mbps" => self.download_limit_mbps = default.download_limit_mbps,
                "upload_limit_mbps" => self.upload_limit_mbps = default.upload_limit_mbps,
                "background_limit_mbps" => {
                    self.background_limit_mbps = default.background_limit_mbps
                }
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

    /// Bytes per second for background preparation: the lower of the
    /// download limit and the background limit, `None` for unlimited.
    pub fn background_bps(&self) -> Option<u32> {
        match (
            self.download_bps(),
            mbps_to_bytes(self.background_limit_mbps),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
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
            subtitle_languages: vec!["French".into()],
            framing: Framing::Fill,
            ..Default::default()
        };
        let errors = settings.validate().unwrap_err();
        assert_eq!(errors.len(), 3);
        let (fixed, reported) = settings.sanitized();
        assert_eq!(reported, errors);
        assert_eq!(fixed.volume, 100);
        assert_eq!(fixed.subtitle_lift, 0);
        assert_eq!(fixed.subtitle_languages, ["en"]);
        assert_eq!(fixed.framing, Framing::Fill, "valid fields are kept");
    }

    #[test]
    fn series_genres_map_to_the_listed_ones() {
        assert_eq!(
            genre_names("Sci-Fi & Fantasy"),
            ["Science Fiction", "Fantasy"]
        );
        assert_eq!(genre_names("Drama"), ["Drama"]);
        assert!(genre_names("Talk").is_empty());
    }

    #[test]
    fn home_and_reading_choices_are_bounded() {
        let settings = ProfileSettings {
            genres: vec!["Drama".into(), "Astrology".into()],
            autoplay_seconds: 7,
            subtitle_size: 90,
            text_size: 250,
            ..Default::default()
        };
        let fields: Vec<_> = settings
            .validate()
            .unwrap_err()
            .iter()
            .map(|i| i.field)
            .collect();
        assert_eq!(
            fields,
            ["genres", "autoplay_seconds", "subtitle_size", "text_size"]
        );
        let (fixed, _) = settings.sanitized();
        assert!(fixed.genres.is_empty());
        assert_eq!(
            (fixed.autoplay_seconds, fixed.subtitle_size, fixed.text_size),
            (10, 100, 100)
        );
        // Settings saved before these fields existed read as defaults.
        let old: ProfileSettings = serde_json::from_str(r#"{"volume": 80}"#).unwrap();
        assert!(old.autoplay && old.online_marks);
        assert!(!old.started && old.genres.is_empty());
        assert_eq!(old.volume, 80);
    }

    #[test]
    fn language_lists_are_ordered_unique_and_bounded() {
        let mut settings = ProfileSettings {
            audio_languages: vec!["ja".into(), ORIGINAL.into(), "en".into()],
            subtitle_languages: vec!["en".into(), "fr".into()],
            ..Default::default()
        };
        assert_eq!(settings.validate(), Ok(()));
        assert_eq!(settings.first_audio().as_deref(), Some("ja"));
        settings.subtitle_languages = vec!["en".into(), "eng".into()];
        assert_eq!(
            settings.validate().unwrap_err()[0].field,
            "subtitle_languages"
        );
        settings.subtitle_languages.clear();
        assert!(settings.validate().is_err(), "subtitles need a language");
        settings.subtitle_languages = vec![ORIGINAL.into()];
        assert!(settings.validate().is_err(), "original is for audio only");
        settings.subtitle_languages = vec!["en".into()];
        settings.understood = vec!["en".into(); 2];
        assert!(settings.validate().is_err());
        assert_eq!(ProfileSettings::default().first_audio(), None);
    }

    #[test]
    fn a_series_rule_replaces_only_what_it_sets() {
        let profile = ProfileSettings::default();
        let rule = TrackRule {
            audio_languages: Some(vec!["ja".into()]),
            subtitles: Some(SubtitleMode::Always),
            subtitle_languages: None,
        };
        assert_eq!(rule.validate(), Ok(()));
        let merged = profile.with_rule(&rule);
        assert_eq!(merged.audio_languages, ["ja"]);
        assert_eq!(merged.subtitles, SubtitleMode::Always);
        assert_eq!(merged.subtitle_languages, profile.subtitle_languages);
        assert_eq!(profile.with_rule(&TrackRule::default()), profile);
        assert!(TrackRule::default().is_empty());
        let bad = TrackRule {
            subtitle_languages: Some(Vec::new()),
            ..Default::default()
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn languages_named_in_words() {
        assert_eq!(language_from_name("English (SDH)"), Some("en"));
        assert_eq!(language_from_name("Deutsch"), Some("de"));
        assert_eq!(language_from_name("日本語字幕"), Some("ja"));
        assert_eq!(language_from_name("Signs & Songs"), None);
        assert_eq!(language_from_name("Frenchman"), None);
        assert_eq!(language_name(ORIGINAL), "Original");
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
        assert_eq!(fixed.cache_limit_mib, 1907);
        assert!(!fixed.close_to_tray);
    }

    /// Sizes are decimal everywhere. A choice saved when a "GB" was 1024
    /// MiB becomes the amount it was labelled with; other amounts stay.
    #[test]
    fn older_size_choices_become_what_they_were_labelled() {
        let device = DeviceSettings {
            cache_limit_mib: 16384,
            free_space_floor_mib: 5120,
            ..Default::default()
        };
        let (fixed, errors) = device.sanitized();
        assert!(errors.is_empty());
        // 16 GB and 5 GB, to the MiB.
        assert_eq!(fixed.cache_limit_mib, 15259);
        assert_eq!(fixed.free_space_floor_mib, 4768);
        let (again, _) = fixed.clone().sanitized();
        assert_eq!(again, fixed);
        let odd = DeviceSettings {
            cache_limit_mib: 3000,
            ..Default::default()
        };
        assert_eq!(odd.sanitized().0.cache_limit_mib, 3000);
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
        assert_eq!(fixed.free_space_floor_mib, 4768);
        assert_eq!(fixed.download_bps(), None, "zero is unlimited");
        assert_eq!(fixed.upload_bps(), Some(1_000_000));
        assert!(!fixed.torrents_allowed, "transfers start disallowed");
    }

    #[test]
    fn preparation_is_opt_in_and_bounded() {
        let profile = ProfileSettings::default();
        assert!(!profile.prepare, "preparation starts off");
        assert_eq!(profile.prepare_minutes, None, "as much as fits the viewer");
        assert!(profile.notify_releases && profile.notify_ready && profile.notify_downloads);
        let (fixed, errors) = ProfileSettings {
            prepare_minutes: Some(0),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(errors[0].field, "prepare_minutes");
        assert_eq!(fixed.prepare_minutes, None);
        let device = DeviceSettings::default();
        assert!(!device.background_paused && device.pause_on_battery);
        assert!(!device.pause_on_fullscreen);
        assert_eq!(device.background_bps(), Some(2_500_000));
        let limited = DeviceSettings {
            download_limit_mbps: 8,
            ..Default::default()
        };
        assert_eq!(limited.background_bps(), Some(1_000_000));
        let open = DeviceSettings {
            background_limit_mbps: 0,
            ..Default::default()
        };
        assert_eq!(open.background_bps(), None);
    }
}
