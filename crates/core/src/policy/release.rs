//! Comparing torrent releases of one movie or episode: what a release name
//! claims, merging the same torrent listed by several providers, and ranking
//! by resolution, HDR, language, availability and match confidence.
//!
//! Names and tracker counts are hints. A release whose bytes were read and
//! whose container was recognized ranks above one that was only listed, and
//! one that failed to read is rejected. Low-confidence matches are never
//! chosen automatically; the source picker shows them with the reason.

use crate::policy::names::{hdr_in, height_in, words_beyond};
use crate::settings::{HdrChoice, Quality, normalize_language};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Hdr {
    Hdr10,
    Hdr10Plus,
    DolbyVision,
    Hlg,
}

impl Hdr {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hdr10 => "HDR10",
            Self::Hdr10Plus => "HDR10+",
            Self::DolbyVision => "Dolby Vision",
            Self::Hlg => "HLG",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Other,
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
            Self::Other => "other codec",
        }
    }
}

/// Where the release says its picture came from, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Origin {
    /// Recorded in a cinema or a pre-release screener. Never offered.
    Camera,
    Dvd,
    Tv,
    /// Captured from a stream and encoded again.
    WebRip,
    /// The streaming service's own file, untouched. A bare "WEB" in a
    /// release name means this.
    WebDl,
    BluRay,
    Remux,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Camera => "Cam",
            Self::Dvd => "DVD",
            Self::Tv => "HDTV",
            Self::WebRip => "WEBRip",
            Self::WebDl => "WEB-DL",
            Self::BluRay => "Blu-ray",
            Self::Remux => "Remux",
        }
    }

    /// How much the source adds at an equal resolution, and why.
    fn score(self) -> (i64, &'static str) {
        match self {
            Self::Remux => (20, "Remux: the disc's own video, untouched"),
            Self::BluRay => (15, "Blu-ray source"),
            Self::WebDl => (12, "WEB-DL: the streaming service's own file"),
            Self::WebRip => (0, "WEBRip: captured from a stream and encoded again"),
            Self::Tv => (-5, "Recorded from TV"),
            Self::Dvd => (-40, "DVD source: lower detail"),
            Self::Camera => (0, ""),
        }
    }
}

/// What a release name claims about its contents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    pub height: Option<u32>,
    pub hdr: Option<Hdr>,
    pub codec: Option<Codec>,
    pub origin: Option<Origin>,
    /// A cut other than the usual one, in lowercase: "extended",
    /// "director's cut", "theatrical", "unrated", "imax", "final cut".
    pub edition: Option<String>,
    /// Two-letter spoken languages named in the release.
    pub languages: Vec<String>,
    /// Several audio languages.
    pub multi: bool,
    /// A sample, trailer or other extra.
    pub extra: bool,
}

/// Spoken-language words in release names. Subtitle-only tags such as
/// VOSTFR are not spoken languages.
const LANGUAGE_WORDS: &[(&str, &str)] = &[
    ("english", "en"),
    ("eng", "en"),
    ("french", "fr"),
    ("truefrench", "fr"),
    ("vff", "fr"),
    ("vfq", "fr"),
    ("german", "de"),
    ("ger", "de"),
    ("deutsch", "de"),
    ("spanish", "es"),
    ("castellano", "es"),
    ("esp", "es"),
    ("latino", "es"),
    ("italian", "it"),
    ("ita", "it"),
    ("portuguese", "pt"),
    ("dutch", "nl"),
    ("turkish", "tr"),
    ("japanese", "ja"),
    ("jpn", "ja"),
    ("korean", "ko"),
    ("kor", "ko"),
    ("chinese", "zh"),
    ("russian", "ru"),
    ("rus", "ru"),
    ("hindi", "hi"),
];

/// Read what a release or file name claims.
pub fn traits(name: &str) -> Traits {
    traits_of(name, "")
}

/// The same for a release of `title`, whose own words are no tags.
fn traits_of(name: &str, title: &str) -> Traits {
    let lower = name.to_lowercase();
    let w = words_beyond(name, title);
    let has = |word: &str| w.iter().any(|x| x == word);
    let hdr = if lower.contains("dolby vision") || has("dv") || has("dovi") {
        // A release naming HDR10 beside DV carries an HDR10 base layer.
        if has("hdr10") || has("hdr") {
            Some(Hdr::Hdr10)
        } else {
            Some(Hdr::DolbyVision)
        }
    } else if lower.contains("hdr10+") || has("hdr10plus") {
        Some(Hdr::Hdr10Plus)
    } else if has("hlg") {
        Some(Hdr::Hlg)
    } else if hdr_in(name) {
        Some(Hdr::Hdr10)
    } else {
        None
    };
    let codec = if has("x265") || has("h265") || has("hevc") {
        Some(Codec::Hevc)
    } else if has("x264") || has("h264") || has("avc") {
        Some(Codec::H264)
    } else if has("av1") {
        Some(Codec::Av1)
    } else if has("xvid") || has("divx") || has("mpeg2") {
        Some(Codec::Other)
    } else {
        None
    };
    // Separators split terms: "WEB-DL", "web_dl" and "Web.Rip" become two
    // words.
    let pair = |a: &str, b: &str| w.windows(2).any(|x| x[0] == a && x[1] == b);
    // These mean nothing else, whatever stands beside them: a recording is
    // spread as a "WEBRip" too.
    const CINEMA: &[&str] = &[
        "camrip",
        "hqcam",
        "hdcam",
        "hdcamrip",
        "telesync",
        "hdtelesync",
        "hdts",
        "hdtsrip",
        "tsrip",
        "telecine",
        "hdtc",
        "predvd",
        "predvdrip",
    ];
    // "HD-TS" and "Pre-DVDRip" are the same tags in two words.
    let split = |tag: &str| {
        w.windows(2)
            .any(|x| tag.strip_prefix(x[0].as_str()) == Some(x[1].as_str()))
    };
    let origin = if CINEMA.iter().any(|tag| has(tag) || split(tag)) {
        Some(Origin::Camera)
    } else if has("remux") || has("bdremux") {
        Some(Origin::Remux)
    } else if has("bluray")
        || pair("blu", "ray")
        || has("bdrip")
        || has("brrip")
        || has("bdmv")
        || has("bd25")
        || has("bd50")
    {
        Some(Origin::BluRay)
    } else if has("webrip") || pair("web", "rip") || has("webcap") {
        Some(Origin::WebRip)
    } else if has("webdl") || pair("web", "dl") {
        Some(Origin::WebDl)
    } else if has("hdtv") || has("pdtv") || has("tvrip") || has("hdtvrip") || has("dsr") {
        Some(Origin::Tv)
    } else if has("dvdscr") || pair("dvd", "scr") || has("dvdscreener") {
        // A screener before a DVD tag: "DVD-SCR" is not a DVD.
        Some(Origin::Camera)
    } else if has("dvdrip")
        || pair("dvd", "rip")
        || has("dvd")
        || has("dvd5")
        || has("dvd9")
        || has("dvdr")
    {
        Some(Origin::Dvd)
    } else if has("cam") || has("ts") || has("tc") || has("scr") || has("screener") || has("dvdscr")
    {
        Some(Origin::Camera)
    } else if has("web") || has("amzn") || has("nf") || has("dsnp") {
        // A bare "web" may be a title word ("Charlotte's Web"), so any
        // other source tag wins over it.
        Some(Origin::WebDl)
    } else {
        None
    };
    let edition = if pair("directors", "cut") || (pair("director", "s") && pair("s", "cut")) {
        Some("director's cut")
    } else if pair("final", "cut") {
        Some("final cut")
    } else if has("extended") {
        Some("extended")
    } else if has("unrated") || has("uncut") {
        Some("unrated")
    } else if has("theatrical") {
        Some("theatrical")
    } else if has("imax") {
        Some("imax")
    } else {
        None
    };
    let mut languages: Vec<String> = Vec::new();
    for word in &w {
        if let Some((_, code)) = LANGUAGE_WORDS.iter().find(|(name, _)| name == word)
            && !languages.iter().any(|l| l == code)
        {
            languages.push((*code).to_owned());
        }
    }
    let extra = ["sample", "trailer", "teaser", "featurette"]
        .iter()
        .any(|x| has(x));
    Traits {
        height: height_in(name),
        hdr,
        codec,
        origin,
        edition: edition.map(str::to_owned),
        languages,
        multi: has("multi") || has("dual") || has("multi-audio"),
        extra,
    }
}

/// How likely a search result is the wanted movie or episode, from the
/// matching heuristics in the providers crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Confidence {
    /// Probably another title. Shown, never chosen automatically.
    Low,
    /// Plausible, with something unconfirmed such as a missing year.
    Medium,
    /// The title and year or episode match.
    High,
}

/// Matches below this are never queued or played without the viewer.
pub const AUTO_CONFIDENCE: Confidence = Confidence::High;

/// Where a torrent can be fetched from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Locator {
    Magnet(String),
    /// An HTTP(S) URL of a `.torrent` file. It may carry a key in its query,
    /// so it is never shown or logged.
    Torrent(String),
    /// A `.torrent` file on this computer.
    File(String),
}

impl Locator {
    /// The info hash in a magnet link.
    pub fn info_hash(&self) -> Option<String> {
        let Self::Magnet(link) = self else {
            return None;
        };
        let start = link.to_ascii_lowercase().find("urn:btih:")? + "urn:btih:".len();
        let hash: String = link[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        (hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    }

    /// What two listings of the same torrent share: the magnet's hash, or
    /// the whole torrent URL. A query can choose the download, as on an
    /// indexer's shared endpoint, so it is part of the identity. Keys stay
    /// in memory and are never shown or saved.
    fn key(&self) -> String {
        match self {
            Self::Magnet(_) => self.info_hash().map(|h| format!("btih:{h}")),
            Self::Torrent(url) => Some(format!("url:{url}")),
            Self::File(path) => Some(format!("file:{path}")),
        }
        .unwrap_or_default()
    }
}

/// One provider's listing of a release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// "archive", "peertube", "torznab", "feed" or "manual".
    pub provider: String,
    /// The instance, indexer or feed host. Never a URL with a key. For
    /// Torznab endpoints and feeds, the viewer's label for it.
    pub host: String,
    /// The indexer an aggregating endpoint such as Jackett or Prowlarr says
    /// it came from.
    pub indexer: Option<String>,
    /// A web page for the release, safe to show.
    pub page: Option<String>,
    pub seeders: Option<u32>,
    pub peers: Option<u32>,
    /// When the source was published, as the provider reports it.
    pub published: Option<String>,
    /// The licence the uploader declared.
    pub license: Option<String>,
}

impl Provenance {
    /// The name to show for where it came from: the indexer, not the
    /// protocol.
    pub fn name(&self) -> String {
        match self.provider.as_str() {
            "torznab" | "feed" => self.indexer.clone().unwrap_or_else(|| self.host.clone()),
            "archive" => "Internet Archive".into(),
            "peertube" if !self.host.is_empty() => self.host.clone(),
            "manual" => "Added by you".into(),
            other => other.to_owned(),
        }
    }
}

/// What reading the release's bytes showed. Set after verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verified {
    /// Bytes arrived and the container was recognized.
    Readable {
        /// Bits per second while reading the start.
        rate_bps: u64,
        /// The bitrate its file plays at, when its length is known.
        needed_bps: Option<u64>,
    },
    /// Readable, but its swarm sent the start slower than the file plays.
    Slow {
        rate_bps: u64,
        needed_bps: u64,
    },
    /// Its torrent had not answered when another release was chosen. It
    /// may answer later, so it stays on offer.
    Unanswered,
    Failed(String),
}

/// A release of the wanted title, merged across providers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// The work the search was for. Its words in the names below say
    /// nothing of the release.
    pub title: String,
    /// The release or item name.
    pub name: String,
    /// Lowercase hex, when a provider or the magnet link states it.
    pub info_hash: Option<String>,
    /// Every way to fetch it, best first: a magnet, then torrent URLs.
    pub locators: Vec<Locator>,
    /// The video file inside the torrent, when the provider names it.
    pub file: Option<String>,
    pub size: Option<u64>,
    /// The height a provider states apart from the name.
    pub height: Option<u32>,
    /// The length a provider states.
    pub seconds: Option<u32>,
    /// A two-letter spoken language a provider states.
    pub language: Option<String>,
    /// Served over HTTP web seeds, so a missing swarm does not matter.
    pub web_seeded: bool,
    /// A season pack, or several seasons: the episode is one of its files,
    /// and its size is the whole pack's.
    pub pack: bool,
    /// An indexer asked by the series' ID gave that ID for it, so neither its
    /// name nor its files' have to be the show's.
    pub by_id: bool,
    pub provenance: Vec<Provenance>,
    pub confidence: Confidence,
    /// Why matching doubts it, for the source picker.
    pub doubt: Option<String>,
    pub verified: Option<Verified>,
}

/// A release's name without the pictures some sites decorate their listings
/// with: a star before the name of an upload they vouch for, a flag, a
/// flame. They say nothing of the release, and a star among them reads as
/// the app's own mark for the best match.
fn undecorated(name: String) -> String {
    let picture = |c: char| {
        matches!(
            u32::from(c),
            // Symbols and dingbats, stars, and the emoji planes; then what
            // joins and styles them.
            0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF | 0x200D | 0xFE0F
        )
    };
    if !name.contains(picture) {
        return name;
    }
    // The gap a picture leaves between two words closes.
    name.replace(picture, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Candidate {
    pub fn new(name: impl Into<String>, locator: Locator, provenance: Provenance) -> Self {
        let locator_hash = locator.info_hash();
        Self {
            title: String::new(),
            name: undecorated(name.into()),
            info_hash: locator_hash,
            locators: vec![locator],
            file: None,
            size: None,
            height: None,
            seconds: None,
            language: None,
            web_seeded: false,
            pack: false,
            by_id: false,
            provenance: vec![provenance],
            confidence: Confidence::Medium,
            doubt: None,
            verified: None,
        }
    }

    /// The release's claims, with provider facts taking precedence over
    /// the name.
    pub fn traits(&self) -> Traits {
        let mut traits = traits_of(&self.name, &self.title);
        if let Some(file) = &self.file {
            let from_file = traits_of(file, &self.title);
            traits.height = traits.height.or(from_file.height);
            traits.hdr = traits.hdr.or(from_file.hdr);
            traits.codec = traits.codec.or(from_file.codec);
            traits.edition = traits.edition.or(from_file.edition);
            traits.extra |= from_file.extra;
        }
        if let Some(height) = self.height {
            traits.height = Some(height);
        }
        if let Some(language) = &self.language {
            let language = normalize_language(language);
            if !traits.languages.contains(&language) {
                traits.languages.insert(0, language);
            }
        }
        traits
    }

    /// Whether the name of its torrent, or the file at `path` in it, says that
    /// it was recorded in a cinema, which the listing may have kept to itself.
    pub fn filmed(&self, torrent: &str, path: &str) -> bool {
        // A video's extension is no tag: ".ts" would be one. A torrent of one
        // file is named like it.
        let file = path.rsplit_once('.').map_or(path, |(name, _)| name);
        let torrent = (torrent != path).then_some(torrent);
        // Each by itself: what one says of its source does not hide the other.
        torrent
            .into_iter()
            .chain(file.split('/'))
            .any(|name| traits_of(name, &self.title).origin == Some(Origin::Camera))
    }

    /// The most seeders any provider reports.
    pub fn seeders(&self) -> Option<u32> {
        self.provenance.iter().filter_map(|p| p.seeders).max()
    }

    /// A short quality label: "2160p · WEB-DL · HDR10 · HEVC".
    pub fn quality(&self) -> String {
        let t = self.traits();
        // Only what is known: a headline of unknowns is longer and says less.
        let mut parts: Vec<String> = t.height.map(|h| format!("{h}p")).into_iter().collect();
        if let Some(origin) = t.origin {
            parts.push(origin.label().into());
        }
        if let Some(hdr) = t.hdr {
            parts.push(hdr.label().into());
        }
        if let Some(codec) = t.codec.filter(|c| *c != Codec::Other) {
            parts.push(codec.label().into());
        }
        if let Some(edition) = &t.edition {
            parts.push(title_case(edition));
        }
        if parts.is_empty() {
            return "Quality unknown".into();
        }
        parts.join(" · ")
    }

    /// Where it was listed, without repeats: "1337x, Internet Archive".
    pub fn providers(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for p in &self.provenance {
            let name = p.name();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names.join(", ")
    }

    /// Whether `other` lists this release, perhaps after merging grew
    /// either one: a shared locator or hash, and no conflicting hash or file.
    pub fn same_release(&self, other: &Candidate) -> bool {
        let differ =
            |a: &Option<String>, b: &Option<String>| matches!((a, b), (Some(a), Some(b)) if a != b);
        if differ(&self.info_hash, &other.info_hash) || differ(&self.file, &other.file) {
            return false;
        }
        // A locator with no key, such as a base32 magnet, still matches
        // itself.
        if self.locators.iter().any(|l| other.locators.contains(l)) {
            return true;
        }
        let keys = other.keys();
        self.keys().iter().any(|k| keys.contains(k))
    }

    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.locators.iter().map(Locator::key).collect();
        if let Some(hash) = &self.info_hash {
            keys.push(format!("btih:{hash}"));
        }
        keys.retain(|k| !k.is_empty());
        keys
    }

    /// Fold another listing of the same release into this one.
    fn absorb(&mut self, other: Candidate) {
        for locator in other.locators {
            if !self.locators.contains(&locator) {
                self.locators.push(locator);
            }
        }
        // A magnet first: it needs no request to a provider that may hold
        // a key in its URL.
        self.locators
            .sort_by_key(|l| !matches!(l, Locator::Magnet(_)));
        self.info_hash = self.info_hash.take().or(other.info_hash);
        self.file = self.file.take().or(other.file);
        self.size = self.size.or(other.size);
        self.height = self.height.or(other.height);
        self.seconds = self.seconds.or(other.seconds);
        self.language = self.language.take().or(other.language);
        self.web_seeded |= other.web_seeded;
        self.pack |= other.pack;
        self.by_id |= other.by_id;
        if other.confidence > self.confidence {
            self.confidence = other.confidence;
            self.doubt = other.doubt;
        }
        for p in other.provenance {
            if !self.provenance.contains(&p) {
                self.provenance.push(p);
            }
        }
    }
}

/// "Extended cut", "Final cut", "Director's cut": the word once.
fn cut(edition: &str) -> String {
    if edition.ends_with("cut") {
        title_case(edition)
    } else {
        format!("{} cut", title_case(edition))
    }
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Merge listings of the same torrent: the same info hash, magnet or
/// torrent URL. A release page is not enough: PeerTube lists every
/// resolution on one page. Listings whose known hashes differ, and
/// different files of one torrent, stay apart. A listing that names no
/// file joins the first one that does. Every provider's listing is kept as provenance.
pub fn merge(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut merged: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        // The same rule finds a row again after verification.
        let same = merged.iter().position(|m| m.same_release(&candidate));
        match same {
            Some(i) => merged[i].absorb(candidate),
            None => merged.push(candidate),
        }
    }
    merged
}

/// What the viewer wants from a release, from their profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub quality: Quality,
    /// Reject other resolutions instead of falling back.
    pub insist: bool,
    pub hdr: HdrChoice,
    /// The preferred spoken language, if not the original.
    pub audio: Option<String>,
    /// Languages the viewer understands.
    pub understood: Vec<String>,
    /// Torznab endpoints and feeds by their labels, most trusted first.
    pub trusted: Vec<String>,
}

/// What this computer can show, when known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capability {
    /// The display reported HDR output.
    pub hdr_output: Option<bool>,
    /// Vertical pixels of the display.
    pub display_height: Option<u32>,
}

/// The work a search is for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Want {
    /// Minutes, from the catalog.
    pub runtime_minutes: Option<u32>,
    pub original_language: Option<String>,
    /// A cut the viewer chose before.
    pub edition: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tier {
    /// Confident and suitable: may be played without asking.
    Recommended,
    /// Suitable, but the match is not certain. The viewer chooses.
    Uncertain,
    /// Not offered for playback.
    Rejected(String),
}

/// A candidate's place in the ranking and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranked {
    /// Index into the candidates that were ranked.
    pub index: usize,
    pub score: i64,
    pub tier: Tier,
    /// Plain explanations, best reasons first.
    pub reasons: Vec<String>,
    /// The ones among them that tell this release apart from the others or
    /// warn about it: what a check found, a doubt, a pack, another cut or
    /// language. They show without being asked for; the rest explain what
    /// the columns already say.
    pub notes: Vec<String>,
}

/// The resolution Auto aims for: the display's height up to 2160, or 1080
/// when the display is unknown.
fn target_height(prefs: &Preferences, capability: &Capability) -> u32 {
    match prefs.quality {
        Quality::Auto => match capability.display_height {
            Some(h) if h >= 2000 => 2160,
            Some(h) if h >= 1000 => 1080,
            Some(_) => 720,
            None => 1080,
        },
        quality => quality.height().unwrap_or(1080),
    }
}

/// Resolution steps. 576p counts as 720p and 1440p as 2160p.
const HEIGHTS: &[u32] = &[240, 360, 480, 720, 1080, 2160];

fn steps(from: u32, to: u32) -> i64 {
    let index = |h: u32| {
        HEIGHTS
            .iter()
            .position(|&x| x >= h)
            .unwrap_or(HEIGHTS.len()) as i64
    };
    index(to) - index(from)
}

/// Rank merged candidates for one work. The best comes first. Resolution
/// and HDR are scored separately, then language, availability and match
/// confidence. Verified bytes outrank claims.
pub fn rank(
    candidates: &[Candidate],
    prefs: &Preferences,
    capability: &Capability,
    want: &Want,
) -> Vec<Ranked> {
    let target = target_height(prefs, capability);
    let mut ranked: Vec<Ranked> = candidates
        .iter()
        .enumerate()
        .map(|(index, c)| score(index, c, target, prefs, capability, want))
        .collect();
    ranked.sort_by_key(|r| {
        (
            matches!(r.tier, Tier::Rejected(_)),
            std::cmp::Reverse(r.score),
            r.index,
        )
    });
    ranked
}

/// The points and the reason for the most trusted indexer that lists `c`.
/// The first in `trusted` earns the most, the last none.
fn trust(c: &Candidate, trusted: &[String]) -> Option<(i64, String)> {
    if trusted.len() < 2 {
        return None;
    }
    let (rank, provenance) = c
        .provenance
        .iter()
        .filter(|p| matches!(p.provider.as_str(), "torznab" | "feed"))
        .filter_map(|p| Some((trusted.iter().position(|t| *t == p.host)?, p)))
        .min_by_key(|(rank, _)| *rank)?;
    let last = trusted.len() - 1;
    let points = TRUST_POINTS * (last - rank) as i64 / last as i64;
    let name = provenance.name();
    let why = match rank {
        0 => format!("From {name}, your most trusted indexer"),
        r if r == last => format!("From {name}, your least trusted indexer"),
        r => format!(
            "From {name}, number {} of {} you trust",
            r + 1,
            trusted.len()
        ),
    };
    Some((points, why))
}

/// What the most trusted indexer adds over the least: more than a
/// release's source type, less than a resolution step.
const TRUST_POINTS: i64 = 60;

/// What a release gives up once its measured start proved slower than the
/// file plays: more than a resolution step, so a healthy release one step
/// down plays instead.
const SLOW_POINTS: i64 = 220;

/// What a release gives up while its torrent stays silent: it sorts below
/// the ones that answered, and may still be chosen by hand.
const UNANSWERED_POINTS: i64 = 150;

/// What a season pack gives up against a release of the episode alone:
/// as much as the seeders of a small swarm, so the release of the episode
/// wins at the same quality unless the pack is far better seeded. Old
/// series are often seeded only as packs.
const PACK_POINTS: i64 = 60;
/// Smaller than this, a file is a clip whatever the runtime: even a short
/// episode at a bitrate too low to watch is larger.
const SMALLEST: u64 = 25 << 20;
/// Under this many bits a second over the runtime, a file is a clip and
/// not the work.
const CLIP_BPS: u64 = 250_000;
/// The same for a release that says it is 1080p or more: the smallest real
/// ones run at several times this.
const CLIP_HD_BPS: u64 = 500_000;
/// With no runtime to go by, a video that says itself that it runs for less
/// than this is not an episode or a film: the shortest episodes run eleven
/// minutes.
const SHORTEST_SECONDS: u32 = 8 * 60;

/// What a doubt of the matcher means when it says the release is another
/// work than the one asked for, in the viewer's words. Such a release is
/// set aside, not offered as one that may not match.
fn another_work(doubt: &str) -> Option<&'static str> {
    match doubt {
        "different episode number" => {
            Some("Not this episode: its name gives another episode number")
        }
        "not the episode" => Some("Not this episode: its name does not say this episode"),
        "earlier than the series" => Some("Not this episode: it is older than the series"),
        _ => None,
    }
}

fn score(
    index: usize,
    c: &Candidate,
    target: u32,
    prefs: &Preferences,
    capability: &Capability,
    want: &Want,
) -> Ranked {
    let t = c.traits();
    let mut score: i64 = 0;
    let mut reasons: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // A reason that tells this release apart, or warns about it.
    fn note(reasons: &mut Vec<String>, notes: &mut Vec<String>, why: String) {
        notes.push(why.clone());
        reasons.push(why);
    }
    let mut rejected: Option<String> = None;
    let reject = |slot: &mut Option<String>, why: String| {
        slot.get_or_insert(why);
    };

    // Verification first: it settles what the claims only suggest.
    match &c.verified {
        // Why, as its own sentence: "No answer in 20 s: …".
        Some(Verified::Failed(why)) => {
            let mut letters = why.chars();
            let why: String = match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => "Could not be read".into(),
            };
            reject(&mut rejected, why)
        }
        Some(Verified::Readable {
            rate_bps,
            needed_bps,
        }) => {
            score += 150;
            let rate = *rate_bps as f64 / 1e6;
            let why = match needed_bps {
                Some(needed) => format!(
                    "Checked just now: its start arrived at {rate:.1} Mbit/\u{2060}s, and it \
                     needs {:.1}",
                    *needed as f64 / 1e6
                ),
                None => {
                    format!("Checked just now: its start arrived at {rate:.1} Mbit/\u{2060}s")
                }
            };
            note(&mut reasons, &mut notes, why);
        }
        Some(Verified::Slow {
            rate_bps,
            needed_bps,
        }) => {
            score -= SLOW_POINTS;
            let why = format!(
                "Too slow right now: {:.1} of the {:.1} Mbit/\u{2060}s it needs",
                *rate_bps as f64 / 1e6,
                *needed_bps as f64 / 1e6
            );
            note(&mut reasons, &mut notes, why);
        }
        Some(Verified::Unanswered) => {
            score -= UNANSWERED_POINTS;
            let why = "No answer from its torrent when it was checked".to_owned();
            note(&mut reasons, &mut notes, why);
        }
        None => {}
    }

    if t.extra {
        reject(&mut rejected, "A sample, trailer or other extra".into());
    }
    if t.origin == Some(Origin::Camera) {
        reject(&mut rejected, "Recorded in a cinema or a screener".into());
    }

    // Resolution, scored apart from HDR.
    match t.height {
        Some(h) => {
            let diff = steps(target, h);
            if prefs.insist && prefs.quality != Quality::Auto && h != target {
                reject(
                    &mut rejected,
                    format!("{h}p, and Settings insists on {target}p"),
                );
            } else if diff == 0 {
                score += 300;
                reasons.push(format!("{h}p, the resolution you prefer"));
            } else if diff < 0 {
                score += 300 + diff * 80;
                reasons.push(format!("{h}p, below the {target}p you prefer"));
            } else {
                score += 250 - diff * 40;
                reasons.push(format!("{h}p, above {target}p: larger than needed"));
            }
        }
        None => {
            score += 100;
            reasons.push("Resolution not stated".into());
        }
    }

    // The source, which matters less than the resolution.
    if let Some(origin) = t.origin.filter(|o| *o != Origin::Camera) {
        let (points, why) = origin.score();
        score += points;
        if points < 0 {
            note(&mut reasons, &mut notes, why.into());
        } else {
            reasons.push(why.into());
        }
    }

    // HDR, scored apart from resolution.
    if let Some(hdr) = t.hdr {
        match prefs.hdr {
            HdrChoice::Avoid => {
                score -= 300;
                let why = format!("{}, which you avoid", hdr.label());
                note(&mut reasons, &mut notes, why);
            }
            HdrChoice::Prefer | HdrChoice::Auto => match capability.hdr_output {
                Some(true) => {
                    score += 80;
                    reasons.push(format!("{} on an HDR display", hdr.label()));
                }
                _ if prefs.hdr == HdrChoice::Prefer => {
                    score += 40;
                    reasons.push(format!(
                        "{}, which you prefer: this display shows it without HDR",
                        hdr.label()
                    ));
                }
                _ => reasons.push(format!(
                    "{}: this display shows it without HDR",
                    hdr.label()
                )),
            },
        }
        // HEVC's was measured to play in its right colours wherever Torflix
        // runs (docs/playback-probe.md). AV1's was not.
        if hdr == Hdr::DolbyVision && t.codec == Some(Codec::Av1) {
            score -= 60;
            let why = "Dolby Vision alone in AV1 may not play correctly: an HDR10 release is safer";
            note(&mut reasons, &mut notes, why.into());
        }
    } else if prefs.hdr == HdrChoice::Prefer && capability.hdr_output == Some(true) {
        score -= 40;
        reasons.push("SDR, where you prefer HDR".into());
    }

    match t.codec {
        Some(Codec::Other) => {
            score -= 80;
            note(
                &mut reasons,
                &mut notes,
                "An old codec that may not play".into(),
            );
        }
        Some(Codec::Av1) => {
            score -= 10;
            reasons.push("AV1, which older hardware decodes in software".into());
        }
        _ => {}
    }

    // Language hints.
    let wanted_audio = prefs
        .audio
        .clone()
        .or_else(|| want.original_language.clone())
        .map(|l| normalize_language(&l));
    if !t.languages.is_empty() {
        let speaks = |l: &str| t.languages.iter().any(|x| x == l);
        match &wanted_audio {
            Some(l) if speaks(l) && t.languages[0] != *l => {
                // Named after another language: a dub that carries the
                // wanted track beside its own, which may play first.
                score += 50;
                let why = format!(
                    "Audio in {}, beside {}",
                    crate::settings::language_name(l),
                    crate::settings::language_name(&t.languages[0])
                );
                note(&mut reasons, &mut notes, why);
            }
            Some(l) if speaks(l) => {
                score += 60;
                reasons.push(format!("Audio in {}", crate::settings::language_name(l)));
            }
            Some(_) if t.multi => {
                score += 10;
                note(&mut reasons, &mut notes, "Several audio languages".into());
            }
            Some(l) => {
                let understood = t
                    .languages
                    .iter()
                    .any(|x| prefs.understood.iter().any(|u| normalize_language(u) == *x));
                score -= if understood { 20 } else { 60 };
                let why = format!(
                    "Audio may be {} rather than {}",
                    crate::settings::language_name(&t.languages[0]),
                    crate::settings::language_name(l)
                );
                note(&mut reasons, &mut notes, why);
            }
            None => {}
        }
    } else if let (Some(wanted), Some(original)) = (
        &wanted_audio,
        want.original_language.as_deref().map(normalize_language),
    ) && *wanted == original
    {
        // A release that names no language is in the original one. It must
        // not rank below a dub that also carries the original track.
        score += 60;
        reasons.push(format!(
            "Original audio ({})",
            crate::settings::language_name(wanted)
        ));
    } else if t.multi {
        score += 20;
        note(&mut reasons, &mut notes, "Several audio languages".into());
    }

    if let (Some(edition), Some(wanted)) = (&t.edition, &want.edition)
        && edition != wanted
    {
        score -= 50;
        let why = format!("{}, not the {wanted} one", cut(edition));
        note(&mut reasons, &mut notes, why);
    } else if let Some(edition) = &t.edition {
        note(&mut reasons, &mut notes, cut(edition));
    }

    // Availability. Counts are hints; web seeds serve without a swarm.
    if c.web_seeded {
        score += 80;
        reasons.push("Served by the provider's web seed".into());
    } else {
        match c.seeders() {
            Some(0) => {
                score -= 100;
                note(&mut reasons, &mut notes, "No seeders reported".into());
            }
            Some(n) => {
                score += (((n as f64).log2() * 15.) as i64).min(100);
                reasons.push(format!("{n} seeders reported"));
            }
            None => reasons.push("Availability unknown".into()),
        }
    }

    // A pack's size is the whole season's, so it says nothing of the
    // episode's bitrate.
    if c.pack {
        score -= PACK_POINTS;
        let why = "A season pack: only this episode's file is fetched".to_owned();
        note(&mut reasons, &mut notes, why);
    }

    // Bitrate against the runtime: tiny files are clips, not the work.
    if let (Some(size), Some(minutes)) = (
        c.size.filter(|_| !c.pack),
        want.runtime_minutes.filter(|m| *m > 0),
    ) {
        let bps = size.saturating_mul(8) / (u64::from(minutes) * 60);
        let hd = t.height.filter(|h| *h >= 1080);
        if bps < CLIP_BPS {
            reject(
                &mut rejected,
                "Too small for the runtime: a clip or promo".into(),
            );
        } else if let Some(height) = hd.filter(|_| bps < CLIP_HD_BPS) {
            reject(
                &mut rejected,
                format!("Too small to be {height}p over the runtime: a clip or promo"),
            );
        } else {
            // A word joiner keeps the unit on one line.
            reasons.push(format!("About {:.1} Mbit/\u{2060}s", bps as f64 / 1e6));
        }
    }
    // With no runtime to go by, a few megabytes are still a clip.
    if want.runtime_minutes.filter(|m| *m > 0).is_none()
        && c.size
            .filter(|_| !c.pack)
            .is_some_and(|size| size < SMALLEST)
    {
        reject(
            &mut rejected,
            "Too small to be the whole video: a clip or promo".into(),
        );
    }
    if let (Some(seconds), Some(minutes)) = (c.seconds, want.runtime_minutes.filter(|m| *m > 0))
        && seconds < minutes * 60 / 2
    {
        reject(&mut rejected, "Shorter than half the runtime".into());
    }
    // With no runtime to go by, a few minutes are still a clip.
    if want.runtime_minutes.filter(|m| *m > 0).is_none()
        && c.seconds.is_some_and(|seconds| seconds < SHORTEST_SECONDS)
    {
        reject(
            &mut rejected,
            "Shorter than an episode or a film: a clip or promo".into(),
        );
    }
    if let Some(why) = c.doubt.as_deref().and_then(another_work) {
        reject(&mut rejected, why.into());
    }

    let providers = c
        .provenance
        .iter()
        .map(|p| &p.provider)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if providers > 1 {
        score += 10;
        reasons.push(format!("Listed by {providers} providers"));
    }

    // The viewer's trust in the indexer settles otherwise similar releases.
    // It is a reason like the others, for the row's details: on every row
    // of a list it would say the same of most of them.
    if let Some((points, why)) = trust(c, &prefs.trusted) {
        score += points;
        reasons.push(why);
    }

    // Confidence decides whether it may be chosen without asking.
    let tier = match (rejected, c.confidence) {
        (Some(why), _) => Tier::Rejected(why),
        (None, Confidence::High) => Tier::Recommended,
        (None, confidence) => {
            score -= if confidence == Confidence::Medium {
                120
            } else {
                300
            };
            let why = match &c.doubt {
                Some(doubt) => format!("May not match: {doubt}"),
                None => "May not match".into(),
            };
            notes.insert(0, why.clone());
            reasons.insert(0, why);
            Tier::Uncertain
        }
    };
    Ranked {
        index,
        score,
        tier,
        reasons,
        notes,
    }
}

/// The candidate that may be played without asking, if any.
pub fn automatic(ranked: &[Ranked]) -> Option<&Ranked> {
    ranked.first().filter(|r| r.tier == Tier::Recommended)
}

/// Every candidate that may be played without asking, best first.
pub fn confident(ranked: &[Ranked]) -> impl Iterator<Item = &Ranked> {
    ranked.iter().filter(|r| r.tier == Tier::Recommended)
}

#[cfg(test)]
mod tests {
    /// A site's decorations are not part of a release's name, and a name
    /// in another script is left as it is.
    #[test]
    fn a_name_loses_its_decorations() {
        let named = |name: &str| super::undecorated(name.to_owned());
        assert_eq!(
            named("\u{2B50} The.Flash.S07.1080p.BluRay \u{2B50}"),
            "The.Flash.S07.1080p.BluRay"
        );
        assert_eq!(
            named("Film \u{1F525}\u{1F1EE}\u{1F1F9} 2021 \u{2764}\u{FE0F} 1080p"),
            "Film 2021 1080p"
        );
        let russian = "\u{411}\u{43E}\u{441}\u{445} / Bosch / S4E1-10  [WEBRip 1080p]";
        assert_eq!(named(russian), russian);
    }

    use super::*;

    fn listing(provider: &str, name: &str, locator: Locator) -> Candidate {
        let mut c = Candidate::new(
            name,
            locator,
            Provenance {
                provider: provider.into(),
                host: format!("{provider}.example"),
                ..Default::default()
            },
        );
        c.confidence = Confidence::High;
        c
    }

    fn magnet(hash: char) -> Locator {
        Locator::Magnet(format!(
            "magnet:?xt=urn:btih:{}&dn=x",
            hash.to_string().repeat(40)
        ))
    }

    #[test]
    fn quality_terms_are_read_in_any_spelling() {
        let origin = |name: &str| traits(name).origin;
        for name in [
            "Film.2020.1080p.BluRay.x264",
            "Film 2020 1080p Blu-Ray",
            "Film_2020_720p_blu_ray",
            "Film.2020.BDRip.x264",
            "Film 2020 BRRip",
        ] {
            assert_eq!(origin(name), Some(Origin::BluRay), "{name}");
        }
        for name in [
            "Film.2020.1080p.WEB-DL.DDP5.1",
            "Film 2020 web_dl 1080p",
            "Film.2020.1080p.WEBDL",
            "Film.2020.1080p.WEB.H264-GRP",
            "Film.2020.1080p.AMZN.WEB-DL",
        ] {
            assert_eq!(origin(name), Some(Origin::WebDl), "{name}");
        }
        for name in [
            "Film.2020.1080p.WEBRip.x265",
            "Film 2020 web-rip",
            "Film_2020_Web_Rip_720p",
        ] {
            assert_eq!(origin(name), Some(Origin::WebRip), "{name}");
        }
        assert_eq!(
            origin("Film.2020.1080p.BluRay.REMUX.AVC"),
            Some(Origin::Remux)
        );
        assert_eq!(origin("Show.S01E01.720p.HDTV.x264"), Some(Origin::Tv));
        assert_eq!(origin("Film.2001.DVDRip.XviD"), Some(Origin::Dvd));
        assert_eq!(origin("Film 2020 1080p x264"), None);
        // Title words that look like tags give way to the real tag.
        assert_eq!(origin("Charlottes.Web.2006.DVDRip.XviD"), Some(Origin::Dvd));
        assert_eq!(
            origin("Charlottes Web 2006 720p BluRay"),
            Some(Origin::BluRay)
        );
        assert_eq!(origin("The.Web.S01E01.720p.HDTV"), Some(Origin::Tv));
        assert_eq!(origin("Film.2020.DVD-SCR.XviD"), Some(Origin::Camera));
        assert_eq!(origin("Film.2020.DVDSCR"), Some(Origin::Camera));

        let mut c = Candidate::new(
            "Film.2020.1080p.WEB-DL.x265",
            magnet('a'),
            Provenance::default(),
        );
        c.confidence = Confidence::High;
        assert_eq!(c.quality(), "1080p · WEB-DL · HEVC");
    }

    #[test]
    fn web_dl_ranks_above_webrip_at_the_same_resolution() {
        let candidates = vec![
            listing("torznab", "Film.2020.1080p.WEBRip.x264", magnet('a')),
            listing("torznab", "Film.2020.1080p.WEB-DL.x264", magnet('b')),
        ];
        let ranked = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &Want::default(),
        );
        assert_eq!(ranked[0].index, 1);
        assert!(ranked[0].reasons.iter().any(|r| r.starts_with("WEB-DL")));
    }

    #[test]
    fn the_viewer_s_indexer_order_settles_similar_releases() {
        let from = |label: &str, hash: char, seeders: u32| {
            let mut c = Candidate::new(
                "Film.2020.1080p.BluRay.x264",
                magnet(hash),
                Provenance {
                    provider: "torznab".into(),
                    host: label.into(),
                    seeders: Some(seeders),
                    ..Default::default()
                },
            );
            c.confidence = Confidence::High;
            c
        };
        // The less trusted indexer reports a few more seeders.
        let candidates = vec![from("torrentgalaxyclone", 'a', 50), from("1337x", 'b', 41)];
        let order = |trusted: &[&str]| {
            let prefs = Preferences {
                trusted: trusted.iter().map(|t| (*t).to_owned()).collect(),
                ..Default::default()
            };
            rank(
                &candidates,
                &prefs,
                &Capability::default(),
                &Want::default(),
            )
        };
        assert_eq!(order(&[])[0].index, 0, "seeders decide without an order");
        let ranked = order(&["1337x", "piratebay", "torrentgalaxyclone"]);
        assert_eq!(ranked[0].index, 1);
        assert!(
            ranked[0]
                .reasons
                .contains(&"From 1337x, your most trusted indexer".to_owned()),
            "{:?}",
            ranked[0].reasons
        );
        assert!(
            ranked[1]
                .reasons
                .contains(&"From torrentgalaxyclone, your least trusted indexer".to_owned())
        );
        assert_eq!(candidates[1].providers(), "1337x");
    }

    #[test]
    fn an_aggregator_names_the_indexer_behind_it() {
        let p = Provenance {
            provider: "torznab".into(),
            host: "Jackett".into(),
            indexer: Some("RuTracker".into()),
            ..Default::default()
        };
        assert_eq!(p.name(), "RuTracker");
        assert_eq!(
            Provenance {
                provider: "archive".into(),
                ..Default::default()
            }
            .name(),
            "Internet Archive"
        );
    }

    #[test]
    fn names_state_quality_hdr_edition_and_language() {
        let t = traits("Film.2019.2160p.UHD.BluRay.REMUX.HDR10.HEVC.Extended.MULTi.FRENCH-GRP");
        assert_eq!(t.height, Some(2160));
        assert_eq!(t.hdr, Some(Hdr::Hdr10));
        assert_eq!(t.codec, Some(Codec::Hevc));
        assert_eq!(t.origin, Some(Origin::Remux));
        assert_eq!(t.edition.as_deref(), Some("extended"));
        assert_eq!(t.languages, ["fr"]);
        assert!(t.multi);
        assert!(!t.extra);
        let dv = traits("Film 2160p WEB-DL DV x265");
        assert_eq!(dv.hdr, Some(Hdr::DolbyVision));
        assert_eq!(dv.origin, Some(Origin::WebDl));
        assert_eq!(
            traits("Film 2160p DV HDR10 x265").hdr,
            Some(Hdr::Hdr10),
            "a DV release with an HDR10 base"
        );
        for tag in [
            "HDCAM",
            "CAMRip",
            "HQCAM",
            "HDTC",
            "TELECINE",
            "TC",
            "TS",
            "TSRip",
            "HDTSRip",
            "HDCAMRip",
            "HDTelesync",
            "PreDVDRip",
            "HDCAM.WEBRip",
            "WEB-DL.HDTS",
            "Pre-DVD",
            "Pre-DVDRip",
            "HD-TS.WEBRip",
            "Tele-Sync",
        ] {
            let name = format!("Film.2023.1080p.{tag}.x264");
            assert_eq!(traits(&name).origin, Some(Origin::Camera), "{name}");
        }
        let vague = listing("t", "Film 2023 1080p", magnet('1'));
        assert!(vague.filmed("Film (2023)", "Film.2023.1080p.HDTS.x264.mkv"));
        assert!(vague.filmed("Film.2023.1080p.TS", "film.mkv"));
        assert!(vague.filmed("Film.2023.TC", "Film.2023.BluRay/film.mkv"));
        let transport = "Film.2023.1080p.WEB-DL.ts";
        assert!(!vague.filmed(transport, transport));
        assert!(!vague.filmed("Film (2023)", transport));
        assert_eq!(
            traits("Film Directors Cut 1080p").edition.as_deref(),
            Some("director's cut")
        );
        assert!(traits("Film.Sample.mkv").extra);
        assert_eq!(traits("Film VOSTFR 720p").languages, Vec::<String>::new());
    }

    #[test]
    fn magnets_name_their_hash() {
        let link = magnet('A');
        assert_eq!(link.info_hash(), Some("a".repeat(40)));
        assert_eq!(Locator::Magnet("magnet:?dn=x".into()).info_hash(), None);
        assert_eq!(
            Locator::Torrent("https://x/y.torrent".into()).info_hash(),
            None
        );
    }

    #[test]
    fn the_same_torrent_from_several_providers_merges_with_provenance() {
        let mut a = listing("torznab", "Film 1080p", magnet('a'));
        a.provenance[0].seeders = Some(4);
        let mut b = listing(
            "feed",
            "Film.1080p.x264",
            Locator::Torrent("https://feed.example/dl/1.torrent?passkey=s".into()),
        );
        b.info_hash = Some("a".repeat(40));
        b.provenance[0].seeders = Some(9);
        // The same feed link listed again.
        let c = listing(
            "torznab",
            "Film 1080p",
            Locator::Torrent("https://feed.example/dl/1.torrent?passkey=s".into()),
        );
        // A shared endpoint chooses the download by its query.
        let d = listing(
            "torznab",
            "Other 1080p",
            Locator::Torrent("https://feed.example/dl/?path=2".into()),
        );
        let e = listing(
            "torznab",
            "Another 1080p",
            Locator::Torrent("https://feed.example/dl/?path=3".into()),
        );
        let other = listing("archive", "Other 720p", magnet('b'));
        let merged = merge(vec![a, b, c, d, e, other]);
        assert_eq!(merged.len(), 4);
        let film = &merged[0];
        assert_eq!(film.provenance.len(), 3);
        assert_eq!(film.seeders(), Some(9));
        assert_eq!(film.providers(), "torznab.example, feed.example");
        assert!(matches!(film.locators[0], Locator::Magnet(_)));
        assert_eq!(film.locators.len(), 2);
    }

    #[test]
    fn files_of_one_torrent_stay_apart() {
        let page =
            |c: &mut Candidate| c.provenance[0].page = Some("https://archive.org/details/x".into());
        let mut one = listing(
            "archive",
            "x",
            Locator::Torrent("https://archive.org/download/x/x_archive.torrent".into()),
        );
        one.file = Some("x.mp4".into());
        one.info_hash = Some("d".repeat(40));
        page(&mut one);
        let mut two = one.clone();
        two.file = Some("x.ogv".into());
        let mut bare = one.clone();
        bare.file = None;
        bare.provenance[0].provider = "torznab".into();
        // PeerTube lists each resolution on one page, with its own torrent.
        let mut low = listing(
            "peertube",
            "v",
            Locator::Torrent("https://video.example/download/torrents/v-480.torrent".into()),
        );
        low.provenance[0].page = Some("https://video.example/w/v".into());
        let mut high = low.clone();
        high.locators = vec![Locator::Torrent(
            "https://video.example/download/torrents/v-1080.torrent".into(),
        )];
        // The same address, but the listings name different torrents.
        let mut moved = one.clone();
        moved.file = None;
        moved.info_hash = Some("c".repeat(40));
        let merged = merge(vec![one, two, bare, low, high, moved]);
        assert_eq!(merged.len(), 5);
        assert_eq!(
            merged[0].provenance.len(),
            2,
            "the file-less listing joins the first"
        );
    }

    #[test]
    fn a_release_is_found_again_after_new_listings_merge() {
        let mut added = listing("archive", "x", magnet('a'));
        added.file = Some("x.mp4".into());
        let mut other_file = added.clone();
        other_file.file = Some("x.ogv".into());
        let pasted = listing("manual", "y", magnet('b'));
        let mut feed = listing(
            "feed",
            "x",
            Locator::Torrent("https://feed.example/x.torrent".into()),
        );
        feed.info_hash = Some("a".repeat(40));
        let rows = merge(vec![pasted, other_file, added.clone(), feed]);
        let found: Vec<usize> = (0..rows.len())
            .filter(|&i| rows[i].same_release(&added))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(rows[found[0]].file.as_deref(), Some("x.mp4"));
        assert!(!rows[0].same_release(&added), "the pasted magnet");
        let base32 = listing(
            "feed",
            "z",
            Locator::Magnet("magnet:?xt=urn:btih:MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43U".into()),
        );
        assert!(base32.same_release(&base32.clone()));
        let mut twice = base32.clone();
        twice.provenance[0].provider = "torznab".into();
        let rows = merge(vec![base32, twice]);
        assert_eq!(rows.len(), 1, "one base32 magnet from two feeds");
        assert_eq!(rows[0].provenance.len(), 2);
    }

    #[test]
    fn resolution_and_hdr_follow_preferences_and_the_display() {
        let candidates = vec![
            listing("t", "Film 720p x264", magnet('1')),
            listing("t", "Film 1080p x264", magnet('2')),
            listing("t", "Film 2160p HDR10 x265", magnet('3')),
        ];
        let auto = Preferences::default();
        let ranked = rank(&candidates, &auto, &Capability::default(), &Want::default());
        assert_eq!(ranked[0].index, 1, "1080p when the display is unknown");
        let hdr_display = Capability {
            hdr_output: Some(true),
            display_height: Some(2160),
        };
        let ranked = rank(&candidates, &auto, &hdr_display, &Want::default());
        assert_eq!(ranked[0].index, 2);
        assert!(
            ranked[0]
                .reasons
                .iter()
                .any(|r| r.contains("HDR10 on an HDR display"))
        );
        let avoid = Preferences {
            hdr: HdrChoice::Avoid,
            ..auto.clone()
        };
        let ranked = rank(&candidates, &avoid, &hdr_display, &Want::default());
        assert_ne!(ranked[0].index, 2);
        let insist = Preferences {
            quality: Quality::P720,
            insist: true,
            ..auto
        };
        let ranked = rank(&candidates, &insist, &hdr_display, &Want::default());
        assert_eq!(ranked[0].index, 0);
        assert!(matches!(ranked[1].tier, Tier::Rejected(_)));
        assert!(matches!(ranked[2].tier, Tier::Rejected(_)));
    }

    #[test]
    fn dolby_vision_alone_is_marked_down_only_in_av1() {
        let candidates = [
            listing("t", "Film 2160p WEB-DL DV H.265", magnet('1')),
            listing("t", "Film 2160p WEB-DL HDR10 H.265", magnet('2')),
            listing("t", "Film 2160p WEB-DL DV", magnet('3')),
            listing("t", "Film 2160p WEB-DL DV AV1", magnet('4')),
            listing("t", "Film 2160p WEB-DL DV HDR10 AV1", magnet('5')),
            listing("t", "Film 1080p WEB-DL H.264", magnet('6')),
        ];
        let capability = Capability {
            display_height: Some(2160),
            ..Default::default()
        };
        let auto = Preferences::default();
        let ranked = rank(&candidates, &auto, &capability, &Want::default());
        let of = |index: usize| ranked.iter().find(|r| r.index == index).unwrap();
        let doubted = |index| of(index).notes.iter().any(|n| n.contains("Dolby Vision"));

        assert_eq!(of(0).score, of(1).score, "as good as HDR10");
        assert!(of(0).score > of(5).score, "and above 1080p");
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(doubted),
            [false, false, false, true, false, false]
        );
        assert_eq!(of(4).score - of(3).score, 60);
    }

    #[test]
    fn uncertain_and_unsuitable_releases_are_never_automatic() {
        let mut doubtful = listing("t", "Film 1080p", magnet('1'));
        doubtful.confidence = Confidence::Medium;
        doubtful.doubt = Some("no year in the name".into());
        let mut sample = listing("t", "Film 1080p sample", magnet('2'));
        sample.confidence = Confidence::High;
        let cam = listing("t", "Film 2024 HDCAM", magnet('3'));
        let mut tiny = listing("t", "Film 1080p", magnet('4'));
        tiny.size = Some(30 << 20);
        let candidates = vec![doubtful, sample, cam, tiny];
        let want = Want {
            runtime_minutes: Some(120),
            ..Default::default()
        };
        let ranked = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &want,
        );
        assert_eq!(ranked[0].index, 0);
        assert_eq!(ranked[0].tier, Tier::Uncertain);
        assert!(ranked[0].reasons[0].contains("no year in the name"));
        assert!(automatic(&ranked).is_none());
        assert!(
            ranked[1..]
                .iter()
                .all(|r| matches!(r.tier, Tier::Rejected(_)))
        );
    }

    /// A file far too small for the runtime is a clip, whatever its name
    /// says, and one that claims 1080p is held to more: 120 MB for 42
    /// minutes is no 1080p episode. A small encode that says what it is
    /// stays.
    #[test]
    fn a_file_too_small_for_what_it_claims_is_a_clip() {
        let mut promo = listing("t", "Show S07E01 1080p WEB-DL", magnet('1'));
        promo.size = Some(120_000_000);
        let mut small = listing("t", "Show S07E01 480p WEB x265", magnet('2'));
        small.size = Some(110_000_000);
        let mut clip = listing("t", "Show S07E01 480p WEB", magnet('3'));
        clip.size = Some(60_000_000);
        let mut real = listing("t", "Show S07E01 1080p WEB-DL x265", magnet('4'));
        real.size = Some(400_000_000);
        let candidates = vec![promo, small, clip, real];
        let want = Want {
            runtime_minutes: Some(42),
            ..Default::default()
        };
        let ranked = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &want,
        );
        let tier = |index: usize| &ranked.iter().find(|r| r.index == index).unwrap().tier;
        assert_eq!(
            *tier(0),
            Tier::Rejected("Too small to be 1080p over the runtime: a clip or promo".into())
        );
        assert!(!matches!(tier(1), Tier::Rejected(_)), "{:?}", tier(1));
        assert_eq!(
            *tier(2),
            Tier::Rejected("Too small for the runtime: a clip or promo".into())
        );
        assert!(!matches!(tier(3), Tier::Rejected(_)), "{:?}", tier(3));
    }

    /// A promo that says how long it runs is refused when the episode's
    /// runtime is unknown, and a release the matcher found to be another
    /// episode is set aside, while one it only doubts stays on offer.
    #[test]
    fn a_short_promo_and_another_episode_are_set_aside() {
        // An archive item of 77 MB that runs 186 s, listed for an episode
        // whose runtime no catalog knows.
        let mut promo = listing("archive", "Show Cast Meet-and-Greet 1080p", magnet('1'));
        promo.size = Some(76_893_363);
        promo.seconds = Some(186);
        let mut whole = listing("t", "Show S03E08 1080p WEB", magnet('2'));
        whole.size = Some(1_691_000_000);
        whole.seconds = Some(41 * 60);
        let mut other = listing("archive", "Show Season 1 Episode 3", magnet('3'));
        other.confidence = Confidence::Low;
        other.doubt = Some("different episode number".into());
        let mut unsaid = listing("archive", "Show extras", magnet('4'));
        unsaid.confidence = Confidence::Low;
        unsaid.doubt = Some("not the episode".into());
        let mut translated = listing("t", "Show 3x08 Un Altro Titolo 1080p", magnet('5'));
        translated.confidence = Confidence::Low;
        translated.doubt = Some("different episode title".into());
        let candidates = vec![promo, whole, other, unsaid, translated];
        let ranked = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &Want::default(),
        );
        let tier = |index: usize| &ranked.iter().find(|r| r.index == index).unwrap().tier;
        assert!(
            matches!(tier(0), Tier::Rejected(why) if why.starts_with("Shorter than")),
            "{:?}",
            tier(0)
        );
        assert_eq!(*tier(1), Tier::Recommended);
        for index in [2, 3] {
            assert!(
                matches!(tier(index), Tier::Rejected(why) if why.starts_with("Not this episode: ")),
                "{:?}",
                tier(index)
            );
        }
        // Only doubted: the viewer may still play it.
        assert_eq!(*tier(4), Tier::Uncertain);
        // With a runtime the same promo was refused already.
        let known = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &Want {
                runtime_minutes: Some(41),
                ..Default::default()
            },
        );
        assert!(matches!(
            known.iter().find(|r| r.index == 0).unwrap().tier,
            Tier::Rejected(_)
        ));
    }

    /// A series often has no runtime listed. A file of a few megabytes is
    /// still a clip, and a headline names only what is known.
    #[test]
    fn a_clip_is_refused_without_a_runtime_and_unknowns_stay_out_of_the_headline() {
        let mut clip = listing("t", "Show S07E01 2360p", magnet('1'));
        clip.size = Some(17 << 20);
        let mut episode = listing("t", "Show S07E01 WEB-DL x264", magnet('2'));
        episode.size = Some(400 << 20);
        let mut pack = listing("t", "Show S07 1080p", magnet('3'));
        pack.pack = true;
        pack.size = Some(10 << 20);
        let candidates = vec![clip, episode, pack];
        let ranked = rank(
            &candidates,
            &Preferences::default(),
            &Capability::default(),
            &Want::default(),
        );
        let tier = |index: usize| &ranked.iter().find(|r| r.index == index).unwrap().tier;
        assert!(
            matches!(tier(0), Tier::Rejected(why) if why.starts_with("Too small")),
            "{:?}",
            tier(0)
        );
        assert!(!matches!(tier(1), Tier::Rejected(_)), "{:?}", tier(1));
        // A pack's size is not its episode's.
        assert!(
            !matches!(tier(2), Tier::Rejected(why) if why.starts_with("Too small")),
            "{:?}",
            tier(2)
        );
        assert_eq!(candidates[1].quality(), "WEB-DL · H.264");
        assert_eq!(
            listing("t", "Show S07E01", magnet('4')).quality(),
            "Quality unknown"
        );
    }

    #[test]
    fn a_well_seeded_pack_beats_a_starved_episode_but_not_a_seeded_one() {
        let seeded = |name: &str, hash: char, seeders: u32| {
            let mut c = listing("t", name, magnet(hash));
            c.provenance[0].seeders = Some(seeders);
            c
        };
        let mut pack = seeded("Show S04 1080p WEB", '1', 300);
        pack.pack = true;
        // A season's size, which would read as a huge bitrate.
        pack.size = Some(40 << 30);
        let want = Want {
            runtime_minutes: Some(50),
            ..Default::default()
        };
        let rank = |candidates: &[Candidate]| {
            rank(
                candidates,
                &Preferences::default(),
                &Capability::default(),
                &want,
            )
        };
        let starved = seeded("Show S04E01 1080p WEB", '2', 2);
        let ranked = rank(&[starved, pack.clone()]);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(
            automatic(&ranked).map(|r| r.index),
            Some(1),
            "a pack is confident"
        );
        assert!(ranked[0].reasons.iter().any(|r| r.contains("season pack")));
        assert!(!ranked[0].reasons.iter().any(|r| r.contains("Mbit")));

        let healthy = seeded("Show S04E01 1080p WEB", '3', 120);
        assert_eq!(rank(&[pack, healthy])[0].index, 1);
    }

    #[test]
    fn verified_bytes_outrank_claims_and_failures_are_rejected() {
        let mut claimed = listing("t", "Film 1080p", magnet('1'));
        claimed.provenance[0].seeders = Some(200);
        let mut read = listing("t", "Film 1080p", magnet('2'));
        read.verified = Some(Verified::Readable {
            rate_bps: 9_000_000,
            needed_bps: Some(4_000_000),
        });
        let mut broken = listing("t", "Film 1080p", magnet('3'));
        broken.verified = Some(Verified::Failed("not a video container".into()));
        let ranked = rank(
            &[claimed, read, broken],
            &Preferences::default(),
            &Capability::default(),
            &Want::default(),
        );
        assert_eq!(ranked[0].index, 1);
        assert_eq!(automatic(&ranked).map(|r| r.index), Some(1));
        assert!(
            matches!(&ranked[2].tier, Tier::Rejected(why) if why == "Not a video container"),
            "the reason reads as its own sentence: {:?}",
            ranked[2].tier
        );
    }

    #[test]
    fn audio_language_hints_count() {
        let fr = listing("t", "Film 1080p FRENCH", magnet('1'));
        let en = listing("t", "Film 1080p ENGLISH", magnet('2'));
        let prefs = Preferences {
            audio: Some("fr".into()),
            ..Default::default()
        };
        let ranked = rank(&[en, fr], &prefs, &Capability::default(), &Want::default());
        assert_eq!(ranked[0].index, 1);
        assert!(ranked[0].reasons.iter().any(|r| r == "Audio in French"));
        assert!(
            ranked[1]
                .reasons
                .iter()
                .any(|r| r.contains("rather than French"))
        );
    }

    /// Lanterns S01E01: the Italian dub that also carries English must not
    /// outrank the original release for a viewer who wants the original.
    #[test]
    fn an_untagged_release_is_the_original_and_not_below_a_dub() {
        let seeded = |name: &str, hash: char, seeders: u32| {
            let mut c = listing("t", name, magnet(hash));
            c.provenance[0].seeders = Some(seeders);
            c
        };
        let dub = seeded(
            "Show.S01E01.2160p.AMZN.WEB-DL.ITA.ENG.DDP5.1.H.265",
            '1',
            63,
        );
        let original = seeded("Show S01E01 2160p AMZN WEB-DL DDP5 1 H 265-GRP", '2', 147);
        let want = Want {
            original_language: Some("en".into()),
            ..Default::default()
        };
        let ranked = rank(
            &[dub.clone(), original.clone()],
            &Preferences::default(),
            &Capability::default(),
            &want,
        );
        assert_eq!(ranked[0].index, 1, "the original release leads");
        assert!(
            ranked[0]
                .reasons
                .iter()
                .any(|r| r == "Original audio (English)")
        );
        assert!(
            ranked[1]
                .reasons
                .iter()
                .any(|r| r == "Audio in English, beside Italian")
        );
        // A viewer who prefers a dub is not told an untagged release has it.
        let dubbed = Preferences {
            audio: Some("it".into()),
            ..Default::default()
        };
        let ranked = rank(&[dub, original], &dubbed, &Capability::default(), &want);
        assert_eq!(ranked[0].index, 0);
        assert!(!ranked[1].reasons.iter().any(|r| r.contains("audio")));
    }

    /// Bosch S04E01: a 2160p release measured at a fraction of its bitrate
    /// gives way to a healthy 720p one, and the row says why.
    #[test]
    fn a_measured_slow_release_ranks_below_a_healthy_lower_resolution() {
        let prefs = Preferences {
            quality: Quality::P2160,
            ..Default::default()
        };
        let mut starved = listing("t", "Show S04E01 2160p WEB-DL", magnet('1'));
        starved.provenance[0].seeders = Some(6);
        let mut healthy = listing("t", "Show.S04E01.720p.WEB.H264", magnet('2'));
        healthy.provenance[0].seeders = Some(64);
        let rank =
            |list: &[Candidate]| rank(list, &prefs, &Capability::default(), &Want::default());
        // By its listing alone, the preferred resolution leads.
        assert_eq!(rank(&[starved.clone(), healthy.clone()])[0].index, 0);
        starved.verified = Some(Verified::Slow {
            rate_bps: 1_200_000,
            needed_bps: 15_000_000,
        });
        let ranked = rank(&[starved.clone(), healthy.clone()]);
        assert_eq!(ranked[0].index, 1, "the one that can play leads");
        assert_eq!(ranked[1].tier, Tier::Recommended, "still offered");
        assert!(
            ranked[1]
                .reasons
                .iter()
                .any(|r| r.starts_with("Too slow right now: 1.2 of the 15.0 Mbit"))
        );
        // A torrent that stayed silent sorts below one that answered, and
        // stays on offer too.
        let mut silent = healthy.clone();
        silent.verified = Some(Verified::Unanswered);
        silent.provenance[0].seeders = Some(400);
        let ranked = rank(&[silent, healthy]);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].tier, Tier::Recommended);
        assert_eq!(confident(&ranked).count(), 2);
    }

    /// A title's own words are not tags of its releases, and the same words
    /// beyond the title still are.
    #[test]
    fn a_title_s_own_words_are_not_tags() {
        let judged = |title: &str, name: &str| {
            let want = Want {
                original_language: Some("en".into()),
                ..Default::default()
            };
            let mut list = [listing("t", name, magnet('1'))];
            list[0].title = title.into();
            rank(
                &list,
                &Preferences::default(),
                &Capability::default(),
                &want,
            )
            .remove(0)
        };
        let boys = "Trailer Park Boys";
        for (title, name) in [
            (boys, "Trailer.Park.Boys.S01E01.720p.WEB.x264"),
            (boys, "Парни / Trailer Park Boys / S01E01 720p"),
            (
                "Trailer Park Boys: Don't Legalize It",
                "Trailer.Park.Boys.Dont.Legalize.It.2014.1080p",
            ),
            ("Cam", "Cam.2018.1080p.NF.WEB-DL"),
            ("The Final Cut", "The.Final.Cut.2004.1080p.BluRay.x264"),
            ("Uncut Gems", "Uncut.Gems.2019.1080p.WEB.H264"),
            ("The Italian Job", "The.Italian.Job.2003.1080p.BluRay.x264"),
            ("Russian Doll", "Russian.Doll.S01E01.1080p.WEB.H264"),
            ("The French Dispatch", "The.French.Dispatch.2021.1080p"),
        ] {
            let r = judged(title, name);
            assert_eq!(r.tier, Tier::Recommended, "{name}");
            assert!(
                r.reasons.iter().any(|r| r == "Original audio (English)"),
                "{name}: {:?}",
                r.reasons
            );
            assert!(r.notes.is_empty(), "{name}: {:?}", r.notes);
        }
        for (title, name, edition) in [
            (
                "The Final Cut",
                "The.Final.Cut.2004.Directors.Cut",
                "director's cut",
            ),
            ("Blade Runner", "Blade.Runner.1982.Final.Cut", "final cut"),
            (
                "Alien",
                "Alien.1979.Director\u{2019}s.Cut",
                "director's cut",
            ),
        ] {
            let edited = traits_of(name, title).edition;
            assert_eq!(edited.as_deref(), Some(edition), "{name}");
        }
        for (title, name) in [
            (boys, "Trailer.Park.Boys.S01E01.SAMPLE"),
            (boys, "Trailer.Park.Boys.The.Movie.2006.Trailer"),
            ("Cam", "Cam.2018.CAM.x264"),
        ] {
            let r = judged(title, name);
            assert!(matches!(r.tier, Tier::Rejected(_)), "{name}");
        }
        let dub = judged("The Italian Job", "The.Italian.Job.2003.iTALiAN.1080p");
        assert!(
            dub.notes
                .iter()
                .any(|n| n == "Audio may be Italian rather than English"),
            "{:?}",
            dub.notes
        );
        // The path of the file in the torrent, whose folder names it too.
        let mut c = listing("t", "Trailer.Park.Boys.S01E01.720p", magnet('1'));
        c.title = boys.into();
        c.file = Some("Trailer.Park.Boys.S01/Trailer.Park.Boys.S01E01.mkv".into());
        assert!(!c.traits().extra);
        c.file = Some("Trailer.Park.Boys.S01E01/Sample/tpb.mkv".into());
        assert!(c.traits().extra);
    }

    #[test]
    fn quality_labels() {
        let c = listing("t", "Film.2160p.HDR10.HEVC.Extended", magnet('1'));
        assert_eq!(c.quality(), "2160p · HDR10 · HEVC · Extended");
        let mut seeded = listing("archive", "Film", magnet('2'));
        seeded.height = Some(720);
        seeded.web_seeded = true;
        assert_eq!(seeded.quality(), "720p");
    }
}
