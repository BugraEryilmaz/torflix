//! Online subtitles for one movie or episode. `search` asks OpenSubtitles
//! and SubDL at once, merges the subtitles both list and ranks the rest;
//! `fetch` downloads one and checks that it is a subtitle file, and
//! `fetch_first` walks down the ranking until one downloads.
//!
//! Keys, session tokens and download links never appear in errors.

use crate::matching::episode_in;
use crate::opensubtitles::{self, OpenSubtitles};
use crate::subdl::{self, SubDl};
use crate::{Error, Failure, Http, Result, Subtitle};

/// The credit OpenSubtitles requires wherever subtitles are searched or
/// picked, linked to [`OPENSUBTITLES_LINK`].
pub const OPENSUBTITLES_CREDIT: &str = "Subtitles provided by OpenSubtitles.com";
pub const OPENSUBTITLES_LINK: &str = "https://www.opensubtitles.com";

/// The largest subtitle file accepted, before and after decompression.
pub const MAX_FILE: usize = 4 << 20;
/// The largest SubDL archive downloaded.
const MAX_ARCHIVE: u64 = 8 << 20;
/// At most this many entries in an archive.
const MAX_ENTRIES: usize = 64;
/// The most an archive may expand to in all.
const MAX_TOTAL: u64 = 16 << 20;
/// Downloads that make a subtitle widely used.
const WIDELY_USED: u64 = 1000;

/// Keys and logins. None disables that provider.
#[derive(Clone, Default)]
pub struct Keys {
    /// Torflix's OpenSubtitles application key.
    pub opensubtitles: Option<String>,
    /// The viewer's own OpenSubtitles login, used for downloads (20/day for
    /// a free account).
    pub opensubtitles_login: Option<(String, String)>,
    /// The viewer's own SubDL API key.
    pub subdl: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Lookup {
    /// IMDb ID such as tt0063350. For an episode, the series' ID.
    pub imdb: String,
    pub episode: Option<(u32, u32)>,
    /// Wanted languages, ISO 639-1, best first. Empty means English.
    pub languages: Vec<String>,
    /// The playing file's name or release name, to prefer subtitles made for
    /// the same release.
    pub release: Option<String>,
    pub want_forced: bool,
    /// Prefer subtitles for the deaf and hard of hearing (SDH); otherwise
    /// prefer plain ones.
    pub hearing_impaired: bool,
    /// Frames per second of the video, if known.
    pub fps: Option<f64>,
}

/// One subtitle, possibly listed by both providers.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The listing used to download it; the first provider in `providers`.
    pub subtitle: Subtitle,
    /// The same subtitle as the other providers list it, tried when the
    /// first provider cannot deliver.
    pub also: Vec<Subtitle>,
    pub providers: Vec<&'static str>,
    pub score: i64,
    /// Short human reasons, e.g. "Same release", "English", "SDH",
    /// "12,345 downloads", "Listed by both".
    pub reasons: Vec<String>,
    /// Good enough to download without asking: a wanted language, the right
    /// forced flag, the right episode, and the same release or a widely used
    /// file.
    pub strong: bool,
}

#[derive(Debug, Default)]
pub struct Found {
    /// Best first.
    pub candidates: Vec<Candidate>,
    /// One per provider that failed.
    pub failures: Vec<Error>,
    /// Providers asked, by provider name, with their count or failure.
    /// [`display_name`] gives the name to show.
    pub asked: Vec<(&'static str, std::result::Result<usize, String>)>,
}

/// A downloaded subtitle file.
#[derive(Clone, Debug)]
pub struct Fetched {
    /// A safe file name with the right extension (.srt, .ass, .ssa or .vtt),
    /// no path separators.
    pub name: String,
    /// The file as UTF-8, without a byte order mark.
    pub bytes: Vec<u8>,
    /// OpenSubtitles downloads left today, when the provider says.
    pub remaining: Option<i64>,
}

/// The name to show for a provider.
pub fn display_name(provider: &str) -> &'static str {
    match provider {
        opensubtitles::NAME => "OpenSubtitles",
        subdl::NAME => "SubDL",
        _ => "Unknown provider",
    }
}

/// Ask every provider with a key at once, then merge and rank.
pub fn search(http: &Http, keys: &Keys, lookup: &Lookup) -> Found {
    let wanted = wanted_languages(lookup);
    let os_languages: Vec<String> = wanted
        .iter()
        .flat_map(|l| match l.as_str() {
            // OpenSubtitles only knows the regional codes for these.
            "pt" => vec!["pt-pt".to_owned(), "pt-br".to_owned()],
            "zh" => vec!["zh-cn".to_owned(), "zh-tw".to_owned()],
            _ => vec![l.clone()],
        })
        .collect();
    let os_languages: Vec<&str> = os_languages.iter().map(String::as_str).collect();
    let sd_languages: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let panicked = |provider| Error {
        provider,
        failure: Failure::Parse("the search stopped unexpectedly".into()),
        body: String::new(),
    };
    let results = std::thread::scope(|scope| {
        let os = keys.opensubtitles.as_ref().map(|key| {
            let languages = &os_languages;
            scope.spawn(move || {
                OpenSubtitles::new(http, key.clone()).search(&opensubtitles::Query {
                    imdb: &lookup.imdb,
                    episode: lookup.episode,
                    languages,
                })
            })
        });
        let sd = keys.subdl.as_ref().map(|key| {
            let languages = &sd_languages;
            scope.spawn(move || {
                SubDl::new(http, key.clone()).search(&subdl::Query {
                    imdb: &lookup.imdb,
                    episode: lookup.episode,
                    languages,
                })
            })
        });
        [
            os.map(|h| (opensubtitles::NAME, h.join())),
            sd.map(|h| (subdl::NAME, h.join())),
        ]
    });
    let mut found = Found::default();
    let mut listings = Vec::new();
    for (provider, result) in results.into_iter().flatten() {
        match result.unwrap_or_else(|_| Err(panicked(provider))) {
            Ok(subs) => {
                found.asked.push((provider, Ok(subs.len())));
                listings.extend(subs);
            }
            Err(e) => {
                found.asked.push((provider, Err(e.to_string())));
                log::info!("subtitle search: {e}");
                found.failures.push(e);
            }
        }
    }
    found.candidates = rank(listings, keys.opensubtitles.is_some(), lookup);
    found
}

/// Download one candidate's preferred listing.
pub fn fetch(http: &Http, keys: &Keys, candidate: &Candidate, lookup: &Lookup) -> Result<Fetched> {
    fetch_listing(http, keys, &candidate.subtitle, lookup)
}

/// Try candidates in order, and each candidate's listings in order, making
/// at most `attempts` downloads. A provider that fails with Unauthorized or
/// RateLimited is not asked again. Returns the first file that downloads and
/// validates, with the candidate reordered so its `subtitle` is the listing
/// that delivered, and every failure on the way.
pub fn fetch_first(
    http: &Http,
    keys: &Keys,
    candidates: &[Candidate],
    lookup: &Lookup,
    attempts: usize,
) -> (Option<(Candidate, Fetched)>, Vec<Error>) {
    fetch_first_with(candidates, attempts, |s| {
        fetch_listing(http, keys, s, lookup)
    })
}

fn fetch_first_with(
    candidates: &[Candidate],
    attempts: usize,
    mut download: impl FnMut(&Subtitle) -> Result<Fetched>,
) -> (Option<(Candidate, Fetched)>, Vec<Error>) {
    let mut skipped: Vec<&'static str> = Vec::new();
    let mut errors = Vec::new();
    let mut tried = 0;
    for candidate in candidates {
        for (index, listing) in std::iter::once(&candidate.subtitle)
            .chain(&candidate.also)
            .enumerate()
        {
            if skipped.contains(&listing.provider) {
                continue;
            }
            if tried == attempts {
                return (None, errors);
            }
            tried += 1;
            match download(listing) {
                Ok(fetched) => {
                    let mut chosen = candidate.clone();
                    if index > 0 {
                        std::mem::swap(&mut chosen.subtitle, &mut chosen.also[index - 1]);
                        chosen.providers.retain(|p| *p != listing.provider);
                        chosen.providers.insert(0, listing.provider);
                    }
                    return (Some((chosen, fetched)), errors);
                }
                Err(e) => {
                    log::info!("subtitle download: {e}");
                    if matches!(e.failure, Failure::Unauthorized | Failure::RateLimited(_)) {
                        skipped.push(listing.provider);
                    }
                    errors.push(e);
                }
            }
        }
    }
    (None, errors)
}

/// Download one listing from its provider.
pub fn fetch_listing(
    http: &Http,
    keys: &Keys,
    subtitle: &Subtitle,
    lookup: &Lookup,
) -> Result<Fetched> {
    let provider = subtitle.provider;
    let invalid = |message: String| Error {
        provider,
        failure: Failure::Parse(message),
        body: String::new(),
    };
    match provider {
        opensubtitles::NAME => {
            let (file_name, body, remaining) = download_opensubtitles(http, keys, subtitle)?;
            let hint = file_name.as_deref().or(subtitle.file_name.as_deref());
            let (format, text) = validate(&body, hint.and_then(extension)).map_err(invalid)?;
            Ok(Fetched {
                name: safe_name(subtitle, hint, format),
                bytes: text.into_bytes(),
                remaining,
            })
        }
        subdl::NAME => {
            let path = subtitle.id.as_str();
            if !path.starts_with('/') || path.starts_with("//") {
                return Err(invalid("unexpected download path".into()));
            }
            let request = http.client().get(format!("{}{path}", subdl::DOWNLOAD_BASE));
            let zip = http.send_capped(provider, request, MAX_ARCHIVE)?;
            let (entry, format, text) = from_archive(&zip, subtitle, lookup).map_err(invalid)?;
            Ok(Fetched {
                name: safe_name(subtitle, Some(&entry), format),
                bytes: text.into_bytes(),
                remaining: None,
            })
        }
        _ => Err(invalid("unknown subtitle provider".into())),
    }
}

/// Log in if a login is given, reusing the session the client already
/// holds, request a link and fetch the file. Returns the file name the
/// provider gives, the body and the downloads left today.
fn download_opensubtitles(
    http: &Http,
    keys: &Keys,
    subtitle: &Subtitle,
) -> Result<(Option<String>, Vec<u8>, Option<i64>)> {
    let provider = opensubtitles::NAME;
    let Some(key) = keys.opensubtitles.clone() else {
        return Err(Error {
            provider,
            failure: Failure::Unauthorized,
            body: "no OpenSubtitles application key".into(),
        });
    };
    let session = |fresh: bool| -> Result<Option<(String, String)>> {
        let Some((user, password)) = &keys.opensubtitles_login else {
            return Ok(None);
        };
        let mut sessions = http.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if fresh {
            sessions.remove(user);
        }
        if let Some(session) = sessions.get(user) {
            return Ok(Some(session.clone()));
        }
        let mut os = OpenSubtitles::new(http, key.clone());
        os.login(user, password)?;
        let session = os.session().cloned();
        if let Some(session) = &session {
            sessions.insert(user.clone(), session.clone());
        }
        Ok(session)
    };
    let cached = session(false)?;
    let had_session = cached.is_some();
    let download = match OpenSubtitles::with_session(http, key.clone(), cached)
        .download(&subtitle.id)
    {
        // The session expired: log in again once.
        Err(e) if had_session && e.failure == Failure::Unauthorized => {
            OpenSubtitles::with_session(http, key.clone(), session(true)?).download(&subtitle.id)?
        }
        result => result?,
    };
    if !download.link.starts_with("https://") {
        return Err(Error {
            provider,
            failure: Failure::Parse("unexpected download link".into()),
            body: String::new(),
        });
    }
    let body = http.send_capped(provider, http.client().get(&download.link), MAX_FILE as u64)?;
    Ok((download.file_name, body, Some(download.remaining)))
}

fn wanted_languages(lookup: &Lookup) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for l in &lookup.languages {
        let l = l.trim().to_lowercase();
        if !l.is_empty() && !wanted.contains(&l) {
            wanted.push(l);
        }
    }
    if wanted.is_empty() {
        wanted.push("en".into());
    }
    wanted
}

// Ranking.

/// The main part of a language code: `pt` for `pt-BR` or `pt_br`.
fn primary(language: &str) -> String {
    language
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// A release or file name in a comparable form: lowercase, without a file
/// extension, with every run of separators turned into one space.
pub fn normalize(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let stem = match lower.rsplit_once('.') {
        Some((stem, ext)) if is_file_extension(ext) => stem,
        _ => lower.as_str(),
    };
    stem.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_file_extension(ext: &str) -> bool {
    matches!(
        ext,
        "srt" | "ass" | "ssa" | "vtt" | "sub" | "zip" | "mkv" | "mp4" | "avi" | "m4v" | "webm"
    )
}

/// Merge listings of the same subtitle from different providers and rank
/// them, best first. `prefer_opensubtitles` picks OpenSubtitles' listing of
/// a merged subtitle for download, which needs its application key.
pub fn rank(
    listings: Vec<Subtitle>,
    prefer_opensubtitles: bool,
    lookup: &Lookup,
) -> Vec<Candidate> {
    // Listings sharing a release, language and flags, from different
    // providers. Listings without a release name are never merged.
    let mut groups: Vec<(Option<String>, Vec<Subtitle>)> = Vec::new();
    for listing in listings {
        let release = normalize(&listing.release);
        let key = (!release.is_empty()).then(|| {
            format!(
                "{release}|{}|{}|{}",
                listing.language.to_lowercase().replace('_', "-"),
                listing.forced,
                listing.hearing_impaired
            )
        });
        let group = key.as_ref().and_then(|key| {
            groups.iter_mut().find(|(k, members)| {
                k.as_ref() == Some(key) && members.iter().all(|m| m.provider != listing.provider)
            })
        });
        match group {
            Some((_, members)) => members.push(listing),
            None => groups.push((key, vec![listing])),
        }
    }
    let mut candidates: Vec<Candidate> = groups
        .into_iter()
        .map(|(_, mut members)| {
            let preferred = if prefer_opensubtitles {
                opensubtitles::NAME
            } else {
                subdl::NAME
            };
            members.sort_by_key(|m| (m.provider != preferred, m.provider));
            let subtitle = members.remove(0);
            let mut providers = vec![subtitle.provider];
            providers.extend(members.iter().map(|m| m.provider));
            let (score, reasons, strong) = judge(&subtitle, &members, lookup);
            Candidate {
                subtitle,
                also: members,
                providers,
                score,
                reasons,
                strong,
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.subtitle.provider.cmp(b.subtitle.provider))
            .then_with(|| a.subtitle.release.cmp(&b.subtitle.release))
            .then_with(|| a.subtitle.id.cmp(&b.subtitle.id))
    });
    candidates
}

/// Below every subtitle with the right forced flag.
const FORCED_MISMATCH: i64 = -1_000_000_000_000_000;
/// Below every subtitle for the right episode.
const WRONG_EPISODE: i64 = -100_000_000_000_000;
/// Below every wanted language.
const UNWANTED_LANGUAGE: i64 = -10_000_000_000_000;
const LANGUAGE: i64 = 100_000_000_000;
const RELEASE: i64 = 10_000_000;
const SDH: i64 = 1_000_000;

/// Score one subtitle, with its reasons and whether it is strong.
fn judge(subtitle: &Subtitle, also: &[Subtitle], lookup: &Lookup) -> (i64, Vec<String>, bool) {
    let mut score = 0;
    let mut reasons = Vec::new();

    let wanted = wanted_languages(lookup);
    let language = primary(&subtitle.language);
    let position = wanted
        .iter()
        .position(|w| *w == subtitle.language.to_lowercase())
        .or_else(|| wanted.iter().position(|w| primary(w) == language));
    let right_language = match position {
        Some(p) => {
            score += (wanted.len() - p) as i64 * LANGUAGE;
            reasons.push(language_name(&subtitle.language));
            true
        }
        None => {
            score += UNWANTED_LANGUAGE;
            reasons.push(format!("Unwanted language ({})", subtitle.language));
            false
        }
    };

    let right_forced = subtitle.forced == lookup.want_forced;
    match (subtitle.forced, lookup.want_forced) {
        (true, true) => reasons.push("Forced".into()),
        (true, false) => reasons.push("Forced only, not full".into()),
        (false, true) => reasons.push("Full, not forced".into()),
        (false, false) => {}
    }
    if !right_forced {
        score += FORCED_MISMATCH;
    }

    let mut right_episode = true;
    if let Some(want) = lookup.episode {
        let names = std::iter::once(subtitle.release.as_str())
            .chain(subtitle.file_name.as_deref())
            .chain(also.iter().map(|s| s.release.as_str()));
        if let Some((s, e)) = names.filter_map(episode_in).find(|found| *found != want) {
            right_episode = false;
            score += WRONG_EPISODE;
            reasons.push(format!("Made for S{s:02}E{e:02}"));
        }
    }

    let mut release_match = false;
    if let Some(wanted) = lookup.release.as_deref() {
        let name = if subtitle.release.trim().is_empty() {
            subtitle.file_name.as_deref().unwrap_or_default()
        } else {
            &subtitle.release
        };
        let similar = similarity(wanted, name);
        score += similar.points * RELEASE;
        release_match = similar.matches();
        if let Some(reason) = similar.reason() {
            reasons.push(reason);
        }
    }
    if let (Some(video), Some(fps)) = (lookup.fps, subtitle.fps)
        && (video - fps).abs() > 0.05
    {
        score -= 20 * RELEASE;
        reasons.push(format!(
            "Timed for {} fps, video is {}",
            fps_text(fps),
            fps_text(video)
        ));
    }

    if subtitle.hearing_impaired == lookup.hearing_impaired {
        score += SDH;
    }
    if subtitle.hearing_impaired {
        reasons.push("SDH".into());
    }

    let downloads = std::iter::once(subtitle)
        .chain(also)
        .filter_map(|s| s.downloads)
        .max();
    if let Some(n) = downloads {
        score += n.min(900_000) as i64;
        reasons.push(format!(
            "{} download{}",
            thousands(n),
            if n == 1 { "" } else { "s" }
        ));
    }
    if !also.is_empty() {
        score += 50_000;
        reasons.push("Listed by both".into());
    }

    let widely_used = downloads.is_some_and(|n| n >= WIDELY_USED);
    let strong = right_language && right_forced && right_episode && (release_match || widely_used);
    (score, reasons, strong)
}

/// How alike two release names are.
#[derive(Debug, Default, PartialEq)]
struct Similarity {
    points: i64,
    exact: bool,
    /// What they share, for the reason.
    shared: Vec<String>,
    /// Different cuts, as in Extended against the theatrical version.
    other_cut: bool,
}

impl Similarity {
    /// The same release, or the same group with the same source or
    /// resolution.
    fn matches(&self) -> bool {
        self.exact || self.points >= 40
    }

    fn reason(&self) -> Option<String> {
        if self.exact {
            Some("Same release".into())
        } else if self.other_cut {
            Some("Different cut".into())
        } else if !self.shared.is_empty() {
            Some(format!("Similar release ({})", self.shared.join(", ")))
        } else {
            None
        }
    }
}

/// What a release name says about where the video came from.
#[derive(Debug, Default)]
struct Release {
    group: Option<String>,
    source: Option<&'static str>,
    resolution: Option<&'static str>,
    service: Option<String>,
    editions: Vec<&'static str>,
}

fn release_tags(name: &str) -> Release {
    let normalized = normalize(name);
    let words: Vec<&str> = normalized.split(' ').filter(|w| !w.is_empty()).collect();
    let mut release = Release::default();
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or_default();
        let source = match *word {
            "bluray" | "bdrip" | "brrip" | "bdremux" | "remux" | "bd" => Some("BluRay"),
            "blu" if next == "ray" => Some("BluRay"),
            "web" | "webdl" | "webrip" | "webdlrip" => Some("WEB"),
            "hdtv" | "pdtv" | "hdtvrip" | "dsr" => Some("HDTV"),
            "dvdrip" | "dvd" | "dvdr" | "dvd5" | "dvd9" => Some("DVD"),
            "hdrip" => Some("HDRip"),
            _ => None,
        };
        release.source = release.source.or(source);
        let resolution = match *word {
            "2160p" | "4k" | "uhd" => Some("2160p"),
            "1080p" | "1080i" => Some("1080p"),
            "720p" => Some("720p"),
            "576p" => Some("576p"),
            "480p" => Some("480p"),
            _ => None,
        };
        release.resolution = release.resolution.or(resolution);
        if matches!(
            *word,
            "amzn"
                | "nf"
                | "dsnp"
                | "hmax"
                | "atvp"
                | "hulu"
                | "pcok"
                | "pmtp"
                | "stan"
                | "itunes"
                | "cr"
        ) {
            release.service.get_or_insert_with(|| word.to_uppercase());
        }
        let edition = match *word {
            "extended" => Some("Extended"),
            "uncut" | "unrated" => Some("Uncut"),
            "remastered" => Some("Remastered"),
            "imax" => Some("IMAX"),
            "directors" | "dc" => Some("Director's cut"),
            _ => None,
        };
        if let Some(edition) = edition
            && !release.editions.contains(&edition)
        {
            release.editions.push(edition);
        }
    }
    // The group follows the last hyphen: Film.2023.1080p.WEB-DL.x264-GROUP.
    let lower = name.trim().to_lowercase();
    let stem = match lower.rsplit_once('.') {
        Some((stem, ext)) if is_file_extension(ext) => stem,
        _ => lower.as_str(),
    };
    if let Some((_, group)) = stem.rsplit_once('-') {
        let group = group.trim();
        let tag = matches!(group, "dl" | "rip" | "ray" | "dts" | "hd")
            || group.chars().all(|c| c.is_ascii_digit());
        if (2..=15).contains(&group.len()) && group.chars().all(char::is_alphanumeric) && !tag {
            release.group = Some(group.to_owned());
        }
    }
    release
}

fn similarity(wanted: &str, candidate: &str) -> Similarity {
    let mut similar = Similarity::default();
    let (a, b) = (normalize(wanted), normalize(candidate));
    if a.is_empty() || b.is_empty() {
        return similar;
    }
    if a == b {
        similar.exact = true;
        similar.points = 100;
        return similar;
    }
    let (a, b) = (release_tags(wanted), release_tags(candidate));
    if let (Some(x), Some(y)) = (&a.group, &b.group)
        && x == y
    {
        similar.points += 30;
        similar.shared.push(format!("group {x}"));
    }
    if let (Some(x), Some(y)) = (a.source, b.source)
        && x == y
    {
        similar.points += 15;
        similar.shared.push(x.to_owned());
    }
    if let (Some(x), Some(y)) = (a.resolution, b.resolution)
        && x == y
    {
        similar.points += 10;
        similar.shared.push(x.to_owned());
    }
    if let (Some(x), Some(y)) = (&a.service, &b.service)
        && x == y
    {
        similar.points += 10;
        similar.shared.push(x.clone());
    }
    for edition in &a.editions {
        if b.editions.contains(edition) {
            similar.points += 5;
            similar.shared.push((*edition).to_owned());
        }
    }
    // An extended or director's cut is timed differently from the others.
    let cut = |r: &Release| {
        r.editions
            .iter()
            .any(|e| matches!(*e, "Extended" | "Director's cut" | "Uncut"))
    };
    if cut(&a) != cut(&b) {
        similar.points -= 30;
        similar.other_cut = true;
    }
    similar
}

fn fps_text(fps: f64) -> String {
    let text = format!("{fps:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The English name of a language, or its code when unknown.
pub fn language_name(code: &str) -> String {
    let lower = code.to_lowercase().replace('_', "-");
    let name = match lower.as_str() {
        "pt-br" => "Portuguese (Brazil)",
        "pt-pt" => "Portuguese (Portugal)",
        "zh-cn" => "Chinese (simplified)",
        "zh-tw" => "Chinese (traditional)",
        _ => match primary(&lower).as_str() {
            "ar" => "Arabic",
            "bg" => "Bulgarian",
            "ca" => "Catalan",
            "cs" => "Czech",
            "da" => "Danish",
            "de" => "German",
            "el" => "Greek",
            "en" => "English",
            "es" => "Spanish",
            "et" => "Estonian",
            "fa" => "Persian",
            "fi" => "Finnish",
            "fr" => "French",
            "he" => "Hebrew",
            "hi" => "Hindi",
            "hr" => "Croatian",
            "hu" => "Hungarian",
            "id" => "Indonesian",
            "it" => "Italian",
            "ja" => "Japanese",
            "ko" => "Korean",
            "lt" => "Lithuanian",
            "lv" => "Latvian",
            "ms" => "Malay",
            "nl" => "Dutch",
            "no" | "nb" => "Norwegian",
            "pl" => "Polish",
            "pt" => "Portuguese",
            "ro" => "Romanian",
            "ru" => "Russian",
            "sk" => "Slovak",
            "sl" => "Slovenian",
            "sr" => "Serbian",
            "sv" => "Swedish",
            "th" => "Thai",
            "tr" => "Turkish",
            "uk" => "Ukrainian",
            "vi" => "Vietnamese",
            "zh" => "Chinese",
            _ => return code.to_owned(),
        },
    };
    name.to_owned()
}

// Files.

/// A subtitle format Torflix accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Srt,
    Ass,
    Ssa,
    Vtt,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Srt => "srt",
            Format::Ass => "ass",
            Format::Ssa => "ssa",
            Format::Vtt => "vtt",
        }
    }
}

/// The lowercase extension of a file name.
fn extension(name: &str) -> Option<&str> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|e| !e.is_empty())
}

fn is_subtitle_extension(ext: &str) -> bool {
    matches!(ext.to_lowercase().as_str(), "srt" | "ass" | "ssa" | "vtt")
}

fn is_program_extension(ext: &str) -> bool {
    matches!(
        ext.to_lowercase().as_str(),
        "exe"
            | "com"
            | "bat"
            | "cmd"
            | "scr"
            | "pif"
            | "msi"
            | "dll"
            | "ps1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "hta"
            | "lnk"
            | "jar"
            | "app"
            | "sh"
            | "command"
            | "apk"
            | "cpl"
            | "dmg"
            | "pkg"
    )
}

/// Check that `bytes` is a subtitle file and return its format and text.
/// UTF-8 and UTF-16 with a byte order mark are read as such, other text that
/// is not UTF-8 as Windows-1252, a superset of Latin-1. `hint` is the file
/// extension, used to tell ASS from SSA when the file does not say.
pub fn validate(bytes: &[u8], hint: Option<&str>) -> std::result::Result<(Format, String), String> {
    if bytes.len() > MAX_FILE {
        return Err(format!(
            "the subtitle is larger than {} MiB",
            MAX_FILE >> 20
        ));
    }
    let text = decode(bytes);
    if text.contains('\0') {
        return Err("not a text file".into());
    }
    let format = detect(&text, hint).ok_or("not a subtitle file (SRT, ASS, SSA or WebVTT)")?;
    Ok((format, text))
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], little: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&p| {
                if little {
                    u16::from_le_bytes(p)
                } else {
                    u16::from_be_bytes(p)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return utf16(rest, false);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| windows_1252(b)).collect(),
    }
}

/// One Windows-1252 byte as a character. Its five unassigned bytes are read
/// as Latin-1 control characters.
fn windows_1252(byte: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013,
        0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    match byte {
        0x80..=0x9F => {
            char::from_u32(u32::from(HIGH[usize::from(byte - 0x80)])).unwrap_or('\u{FFFD}')
        }
        b => char::from(b),
    }
}

fn detect(text: &str, hint: Option<&str>) -> Option<Format> {
    let start = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    if start.starts_with("WEBVTT") {
        return Some(Format::Vtt);
    }
    let lower = text.to_lowercase();
    if lower.contains("[script info]") && lower.contains("[events]") {
        let ssa = lower.contains("[v4 styles]")
            || (lower.contains("scripttype: v4.00") && !lower.contains("scripttype: v4.00+"));
        let ass = lower.contains("[v4+ styles]") || lower.contains("scripttype: v4.00+");
        return Some(match (ass, ssa, hint.map(str::to_lowercase).as_deref()) {
            (true, _, _) => Format::Ass,
            (false, true, _) => Format::Ssa,
            (false, false, Some("ssa")) => Format::Ssa,
            _ => Format::Ass,
        });
    }
    text.lines().any(srt_timing).then_some(Format::Srt)
}

/// A line like `00:01:02,345 --> 00:01:04,000`, possibly with position
/// settings after it.
fn srt_timing(line: &str) -> bool {
    let Some((from, to)) = line.split_once("-->") else {
        return false;
    };
    let to = to.split_whitespace().next().unwrap_or_default();
    srt_time(from.trim()) && srt_time(to)
}

fn srt_time(time: &str) -> bool {
    let Some((clock, millis)) = time.split_once([',', '.']) else {
        return false;
    };
    let parts: Vec<&str> = clock.split(':').collect();
    let digits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
    };
    parts.len() == 3
        && digits(parts[0], 3)
        && parts[1].len() == 2
        && digits(parts[1], 2)
        && parts[2].len() == 2
        && digits(parts[2], 2)
        && digits(millis, 3)
}

/// A file name for the subtitle: the source file's or the release's name,
/// then the language, the forced and SDH marks and the format's extension.
/// Only letters, digits and `. - _ ( ) [ ]` and spaces are kept.
fn safe_name(subtitle: &Subtitle, source: Option<&str>, format: Format) -> String {
    let base = |name: &str| {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
        match name.rsplit_once('.') {
            Some((stem, ext)) if is_file_extension(&ext.to_lowercase()) => stem.to_owned(),
            _ => name.to_owned(),
        }
    };
    let stem = source
        .map(base)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Some(base(&subtitle.release)).filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "subtitle".into());
    let mut clean: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " .-_()[]".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let language: String = subtitle
        .language
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(8)
        .collect::<String>()
        .to_lowercase();
    let mut marks = String::new();
    if !language.is_empty() {
        marks.push('.');
        marks.push_str(&language);
    }
    if subtitle.forced {
        marks.push_str(".forced");
    }
    if subtitle.hearing_impaired {
        marks.push_str(".sdh");
    }
    // Leave out marks the name already ends with.
    for mark in [".sdh", ".forced"]
        .iter()
        .chain(std::iter::once(&&*format!(".{language}")))
    {
        // ASCII lowercase keeps byte offsets, so the cut is on a boundary.
        if mark.len() > 1 && clean.to_ascii_lowercase().ends_with(*mark) {
            clean.truncate(clean.len() - mark.len());
        }
    }
    let mut clean: String = clean
        .trim_matches(|c: char| c == '.' || c == ' ')
        .chars()
        .take(100)
        .collect();
    clean = clean
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_owned();
    if clean.is_empty() {
        clean = "subtitle".into();
    }
    // Windows reserves these device names, with any extension.
    let device = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((device.starts_with("COM") || device.starts_with("LPT"))
            && device.len() == 4
            && device.as_bytes()[3].is_ascii_digit());
    if reserved {
        clean.insert(0, '_');
    }
    format!("{clean}{marks}.{}", format.extension())
}

// ZIP archives.

#[derive(Debug, Clone)]
struct ZipEntry {
    name: String,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u64,
    size: u64,
    offset: u64,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The entries of a ZIP archive, from its central directory.
fn zip_entries(data: &[u8]) -> std::result::Result<Vec<ZipEntry>, String> {
    let broken = || "a broken ZIP archive".to_owned();
    // The end record is in the last 22 bytes plus up to 64 KiB of comment.
    let earliest = data.len().saturating_sub(22 + 0xFFFF);
    let end = (earliest..=data.len().saturating_sub(22))
        .rev()
        .find(|&i| data[i..].starts_with(b"PK\x05\x06"))
        .ok_or_else(broken)?;
    let count = usize::from(u16_at(data, end + 10).ok_or_else(broken)?);
    let offset = u32_at(data, end + 16).ok_or_else(broken)?;
    if count == 0xFFFF || offset == u32::MAX {
        return Err("a ZIP64 archive, which is not read".into());
    }
    if count > MAX_ENTRIES {
        return Err(format!("more than {MAX_ENTRIES} files in the archive"));
    }
    let mut entries = Vec::with_capacity(count);
    let mut at = offset as usize;
    for _ in 0..count {
        if u32_at(data, at) != Some(0x0201_4b50) {
            return Err(broken());
        }
        let field16 = |o| u16_at(data, at + o).ok_or_else(broken);
        let field32 = |o| u32_at(data, at + o).ok_or_else(broken);
        let name_len = usize::from(field16(28)?);
        let extra_len = usize::from(field16(30)?);
        let comment_len = usize::from(field16(32)?);
        let name = data.get(at + 46..at + 46 + name_len).ok_or_else(broken)?;
        entries.push(ZipEntry {
            name: String::from_utf8_lossy(name).into_owned(),
            flags: field16(8)?,
            method: field16(10)?,
            crc: field32(16)?,
            compressed: u64::from(field32(20)?),
            size: u64::from(field32(24)?),
            offset: u64::from(field32(42)?),
        });
        at += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

/// Read one entry, which may expand to at most `limit` bytes.
fn zip_read(data: &[u8], entry: &ZipEntry, limit: usize) -> std::result::Result<Vec<u8>, String> {
    let broken = || format!("a broken entry {} in the archive", entry.name);
    if entry.flags & 1 != 0 {
        return Err(format!("{} is encrypted", entry.name));
    }
    if entry.size > limit as u64 {
        return Err(format!("{} is larger than {} MiB", entry.name, limit >> 20));
    }
    let at = entry.offset as usize;
    if u32_at(data, at) != Some(0x0403_4b50) {
        return Err(broken());
    }
    let name_len = usize::from(u16_at(data, at + 26).ok_or_else(broken)?);
    let extra_len = usize::from(u16_at(data, at + 28).ok_or_else(broken)?);
    let start = at + 30 + name_len + extra_len;
    let packed = start
        .checked_add(entry.compressed as usize)
        .and_then(|end| data.get(start..end))
        .ok_or_else(broken)?;
    let bytes = match entry.method {
        0 => packed.to_vec(),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(packed, limit)
            .map_err(|_| broken())?,
        m => {
            return Err(format!(
                "{} uses compression method {m}, which is not read",
                entry.name
            ));
        }
    };
    if bytes.len() as u64 != entry.size || crc32(&bytes) != entry.crc {
        return Err(broken());
    }
    Ok(bytes)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// A name that stays inside the folder it is extracted to.
fn safe_entry_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['/', '\\'])
        && !name.contains([':', '\0'])
        && !name.split(['/', '\\']).any(|part| part == "..")
}

/// Pick the best subtitle in a SubDL archive and read it. Returns the
/// entry's file name, its format and its text.
fn from_archive(
    zip: &[u8],
    subtitle: &Subtitle,
    lookup: &Lookup,
) -> std::result::Result<(String, Format, String), String> {
    if !zip.starts_with(b"PK") {
        return Err("not a ZIP archive".into());
    }
    let entries = zip_entries(zip)?;
    if entries
        .iter()
        .any(|e| extension(&e.name).is_some_and(is_program_extension))
    {
        return Err("the archive contains a program".into());
    }
    if entries.iter().map(|e| e.size).sum::<u64>() > MAX_TOTAL {
        return Err(format!(
            "the archive expands to more than {} MiB",
            MAX_TOTAL >> 20
        ));
    }
    let mut oversized = false;
    let mut other_episodes = false;
    let mut usable: Vec<(i64, &ZipEntry, String)> = Vec::new();
    for entry in &entries {
        if entry.name.ends_with(['/', '\\']) || !safe_entry_name(&entry.name) {
            continue;
        }
        let base = entry.name.rsplit(['/', '\\']).next().unwrap_or_default();
        if !extension(base).is_some_and(is_subtitle_extension) {
            continue;
        }
        if entry.size > MAX_FILE as u64 {
            oversized = true;
            continue;
        }
        let lower = base.to_lowercase();
        let mut score = 0;
        if let Some(want) = lookup.episode {
            match episode_in(base) {
                Some(found) if found == want => score += 100,
                Some(_) => {
                    other_episodes = true;
                    continue;
                }
                None => {}
            }
        }
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let forced = words.contains(&"forced");
        if forced == (lookup.want_forced || subtitle.forced) {
            score += 20;
        }
        let sdh = words.iter().any(|w| matches!(*w, "sdh" | "hi" | "cc"));
        if sdh == (lookup.hearing_impaired || subtitle.hearing_impaired) {
            score += 5;
        }
        score += match extension(base).map(str::to_lowercase).as_deref() {
            Some("srt") => 3,
            Some("ass") => 2,
            _ => 1,
        };
        usable.push((score, entry, base.to_owned()));
    }
    usable.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    if usable.is_empty() {
        return Err(if oversized {
            format!(
                "the subtitle in the archive is larger than {} MiB",
                MAX_FILE >> 20
            )
        } else if other_episodes {
            let (s, e) = lookup.episode.unwrap_or_default();
            format!("no subtitle for S{s:02}E{e:02} in the archive")
        } else {
            "no subtitle file in the archive".into()
        });
    }
    let mut budget = MAX_TOTAL as usize;
    let mut last = String::new();
    for (_, entry, base) in usable {
        if budget == 0 {
            break;
        }
        match zip_read(zip, entry, MAX_FILE.min(budget)) {
            Ok(bytes) => {
                budget = budget.saturating_sub(bytes.len());
                match validate(&bytes, extension(&base)) {
                    Ok((format, text)) => return Ok((base, format, text)),
                    Err(e) => last = format!("{base}: {e}"),
                }
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello.\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nBye.\r\n";

    fn sub(provider: &'static str, language: &str, release: &str) -> Subtitle {
        Subtitle {
            provider,
            language: language.into(),
            release: release.into(),
            hearing_impaired: false,
            forced: false,
            downloads: None,
            id: format!("{provider}-{language}-{release}"),
            fps: None,
            file_name: None,
        }
    }

    fn os(language: &str, release: &str, downloads: u64) -> Subtitle {
        Subtitle {
            downloads: Some(downloads),
            ..sub(opensubtitles::NAME, language, release)
        }
    }

    fn lookup(languages: &[&str]) -> Lookup {
        Lookup {
            imdb: "tt0063350".into(),
            languages: languages.iter().map(|l| l.to_string()).collect(),
            ..Lookup::default()
        }
    }

    fn releases(candidates: &[Candidate]) -> Vec<String> {
        candidates
            .iter()
            .map(|c| format!("{} {}", c.subtitle.language, c.subtitle.release))
            .collect()
    }

    #[test]
    fn language_order_dominates() {
        let found = rank(
            vec![
                os("en", "Film.2023.1080p.WEB-GRP", 50_000),
                os("fr", "Film.2023.720p.HDTV-XYZ", 3),
                os("de", "Film.2023.1080p.WEB-GRP", 90_000),
            ],
            true,
            &lookup(&["fr", "en"]),
        );
        assert_eq!(
            releases(&found),
            [
                "fr Film.2023.720p.HDTV-XYZ",
                "en Film.2023.1080p.WEB-GRP",
                "de Film.2023.1080p.WEB-GRP"
            ]
        );
        assert_eq!(found[0].reasons, ["French", "3 downloads"]);
        assert!(!found[0].strong, "few downloads and no release to compare");
        assert!(found[1].strong);
        assert!(found[1].reasons.contains(&"50,000 downloads".to_owned()));
        assert!(!found[2].strong);
        assert!(found[2].reasons[0].starts_with("Unwanted language"));
    }

    #[test]
    fn forced_never_passes_for_full() {
        let forced = Subtitle {
            forced: true,
            ..os("en", "Film.2023.1080p.BluRay-GRP", 80_000)
        };
        let full = os("en", "Film.2023.1080p.WEB-ABC", 10);
        let mut want = lookup(&["en", "fr"]);
        want.release = Some("Film.2023.1080p.BluRay.x264-GRP".into());
        let other_language = os("fr", "Film.2023", 2);
        let found = rank(
            vec![forced.clone(), full.clone(), other_language.clone()],
            true,
            &want,
        );
        // Below even a second-choice language.
        assert_eq!(found[2].subtitle.release, forced.release);
        assert!(!found[2].strong);
        assert!(
            found[2]
                .reasons
                .contains(&"Forced only, not full".to_owned())
        );
        // And the other way round.
        want.want_forced = true;
        let found = rank(vec![forced.clone(), full, other_language], true, &want);
        assert_eq!(found[0].subtitle.release, forced.release);
        assert!(found[0].strong);
        assert!(found[1..].iter().all(|c| !c.strong));
        assert!(found[1].reasons.contains(&"Full, not forced".to_owned()));
    }

    #[test]
    fn wrong_episode_sinks() {
        let mut want = lookup(&["en"]);
        want.episode = Some((1, 2));
        want.release = Some("Show.S01E02.1080p.WEB-DL.x264-GRP.mkv".into());
        let wrong = os("en", "Show.S01E03.1080p.WEB-DL.x264-GRP", 90_000);
        let right = os("en", "Show.S01E02.720p.HDTV-LOL", 2000);
        let untagged = Subtitle {
            file_name: Some("show.s01e04.en.srt".into()),
            ..os("en", "", 5000)
        };
        let found = rank(vec![wrong, right, untagged], true, &want);
        assert_eq!(found[0].subtitle.release, "Show.S01E02.720p.HDTV-LOL");
        assert!(found[0].strong, "the right episode, widely used");
        assert_eq!(
            found[1].subtitle.release,
            "Show.S01E03.1080p.WEB-DL.x264-GRP"
        );
        assert!(found[1].reasons.contains(&"Made for S01E03".to_owned()));
        assert!(found[2].reasons.contains(&"Made for S01E04".to_owned()));
        assert!(!found[1].strong && !found[2].strong);
    }

    #[test]
    fn release_similarity() {
        let mut want = lookup(&["en"]);
        want.release = Some("Movie.2023.1080p.BluRay.x264-SPARKS.mkv".into());
        let found = rank(
            vec![
                os("en", "Movie.2023.720p.WEBRip.x264-YTS", 20_000),
                os("en", "Movie 2023 1080p BluRay x264-SPARKS", 5),
                os("en", "Movie.2023.1080p.BRRip.x264-SPARKS", 7),
                os("en", "Movie.2023.Extended.1080p.BluRay.x264-OTHER", 30_000),
            ],
            true,
            &want,
        );
        assert_eq!(
            releases(&found),
            [
                "en Movie 2023 1080p BluRay x264-SPARKS",
                "en Movie.2023.1080p.BRRip.x264-SPARKS",
                "en Movie.2023.720p.WEBRip.x264-YTS",
                "en Movie.2023.Extended.1080p.BluRay.x264-OTHER",
            ]
        );
        assert!(found[0].reasons.contains(&"Same release".to_owned()));
        assert!(found[0].strong && found[1].strong);
        assert!(
            found[1]
                .reasons
                .contains(&"Similar release (group sparks, BluRay, 1080p)".to_owned())
        );
        assert!(found[3].reasons.contains(&"Different cut".to_owned()));
        assert_eq!(
            normalize("Movie.2023.1080p.WEB-DL.srt"),
            "movie 2023 1080p web dl"
        );
        assert_eq!(release_tags("Film.1080p.WEB-DL").group, None);
    }

    #[test]
    fn hearing_impaired_and_fps() {
        let plain = os("en", "Film.A", 100);
        let sdh = Subtitle {
            hearing_impaired: true,
            ..os("en", "Film.B", 100)
        };
        let mut want = lookup(&["en"]);
        let found = rank(vec![sdh.clone(), plain.clone()], true, &want);
        assert_eq!(found[0].subtitle.release, "Film.A");
        want.hearing_impaired = true;
        let found = rank(vec![plain.clone(), sdh], true, &want);
        assert_eq!(found[0].subtitle.release, "Film.B");
        assert!(found[0].reasons.contains(&"SDH".to_owned()));
        // A subtitle timed for another frame rate sinks below the same one.
        want.hearing_impaired = false;
        want.fps = Some(23.976);
        let pal = Subtitle {
            fps: Some(25.0),
            ..os("en", "Film.C", 100_000)
        };
        let found = rank(vec![pal, plain], true, &want);
        assert_eq!(found[0].subtitle.release, "Film.A");
        assert!(
            found[1]
                .reasons
                .contains(&"Timed for 25 fps, video is 23.976".to_owned())
        );
    }

    #[test]
    fn merged_across_providers() {
        let a = os("en", "Film.2023.1080p.WEB-GRP", 2000);
        let b = sub(subdl::NAME, "en", "film 2023 1080p web-grp.srt");
        let c = sub(subdl::NAME, "en", "Film.2023.720p.WEB-GRP");
        // Two SubDL uploads of one release stay apart.
        let d = sub(subdl::NAME, "en", "Film.2023.1080p.WEB-GRP");
        let want = lookup(&["en"]);
        let found = rank(
            vec![a.clone(), b.clone(), c.clone(), d.clone()],
            true,
            &want,
        );
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].providers, [opensubtitles::NAME, subdl::NAME]);
        assert_eq!(found[0].subtitle.provider, opensubtitles::NAME);
        assert_eq!(found[0].also[0].id, b.id);
        assert!(found[0].reasons.contains(&"Listed by both".to_owned()));
        // Without an OpenSubtitles key, SubDL's listing is downloaded.
        let found = rank(vec![a, b, c, d], false, &want);
        assert_eq!(found[0].providers, [subdl::NAME, opensubtitles::NAME]);
        assert_eq!(found[0].subtitle.provider, subdl::NAME);
        // The order does not depend on the input order.
        let mut listings = vec![
            os("en", "X", 5),
            os("en", "Y", 5),
            sub(subdl::NAME, "en", "Z"),
            sub(subdl::NAME, "en", ""),
        ];
        let first = releases(&rank(listings.clone(), true, &want));
        listings.reverse();
        assert_eq!(first, releases(&rank(listings, true, &want)));
    }

    // ZIP archives built here.

    fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in files {
            let packed = if *deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let crc = crc32(data);
            let head = |sig: u32, out: &mut Vec<u8>| {
                out.extend(sig.to_le_bytes());
                if sig == 0x0201_4b50 {
                    out.extend(20u16.to_le_bytes());
                }
                out.extend(20u16.to_le_bytes());
                out.extend(0u16.to_le_bytes());
                out.extend(method.to_le_bytes());
                out.extend([0u8; 4]);
                out.extend(crc.to_le_bytes());
                out.extend((packed.len() as u32).to_le_bytes());
                out.extend((data.len() as u32).to_le_bytes());
                out.extend((name.len() as u16).to_le_bytes());
                out.extend(0u16.to_le_bytes());
            };
            head(0x0403_4b50, &mut out);
            out.extend(name.as_bytes());
            out.extend(&packed);
            head(0x0201_4b50, &mut central);
            // Comment length, disk, internal and external attributes.
            central.extend([0u8; 10]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    fn subdl_listing() -> Subtitle {
        sub(subdl::NAME, "en", "Show.S01.1080p.WEB-GRP")
    }

    #[test]
    fn archive_reading() {
        let want = lookup(&["en"]);
        let archive = zip(&[
            ("readme.txt", b"hello", false),
            ("Film.en.srt", SRT.as_bytes(), true),
        ]);
        let (name, format, text) = from_archive(&archive, &subdl_listing(), &want).unwrap();
        assert_eq!(
            (name.as_str(), format, text.as_str()),
            ("Film.en.srt", Format::Srt, SRT)
        );
        let stored = zip(&[("sub/Film.srt", SRT.as_bytes(), false)]);
        assert_eq!(
            from_archive(&stored, &subdl_listing(), &want).unwrap().0,
            "Film.srt"
        );
    }

    #[test]
    fn archive_limits() {
        let want = lookup(&["en"]);
        let listing = subdl_listing();
        let err =
            |files: &[(&str, &[u8], bool)]| from_archive(&zip(files), &listing, &want).unwrap_err();
        // Names that leave the folder are ignored.
        assert_eq!(
            err(&[
                ("../evil.srt", SRT.as_bytes(), false),
                ("/abs.srt", SRT.as_bytes(), false),
                ("C:\\x.srt", SRT.as_bytes(), false),
                ("a/../../b.srt", SRT.as_bytes(), false),
                ("dir/", b"", false),
            ]),
            "no subtitle file in the archive"
        );
        assert_eq!(
            err(&[("notes.txt", b"x", false)]),
            "no subtitle file in the archive"
        );
        assert_eq!(
            err(&[
                ("Film.srt", SRT.as_bytes(), false),
                ("setup.exe", b"MZ", false)
            ]),
            "the archive contains a program"
        );
        let big = SRT.repeat(MAX_FILE / SRT.len() + 1);
        assert_eq!(
            err(&[("big.srt", big.as_bytes(), true)]),
            "the subtitle in the archive is larger than 4 MiB"
        );
        let many: Vec<(String, &[u8], bool)> = (0..65)
            .map(|i| (format!("{i}.srt"), SRT.as_bytes(), false))
            .collect();
        let many: Vec<(&str, &[u8], bool)> =
            many.iter().map(|(n, d, z)| (n.as_str(), *d, *z)).collect();
        assert_eq!(err(&many), "more than 64 files in the archive");
        let huge: Vec<(String, String, bool)> = (0..5)
            .map(|i| (format!("{i}.txt"), "x".repeat(MAX_FILE - 1), true))
            .collect();
        let huge: Vec<(&str, &[u8], bool)> = huge
            .iter()
            .map(|(n, d, z)| (n.as_str(), d.as_bytes(), *z))
            .collect();
        assert_eq!(err(&huge), "the archive expands to more than 16 MiB");
        // An entry larger than its header says.
        let mut lying = zip(&[("Film.srt", SRT.as_bytes(), true)]);
        let at = lying.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        lying[at + 24..at + 28].copy_from_slice(&10u32.to_le_bytes());
        assert!(
            from_archive(&lying, &listing, &want)
                .unwrap_err()
                .contains("broken")
        );
        // A subtitle name on something else.
        assert!(err(&[("Film.srt", b"MZ\x90\0\x03\0\0\0", false)]).contains("not a text file"));
        assert!(from_archive(b"not a zip", &listing, &want).is_err());
    }

    #[test]
    fn archive_episode_choice() {
        let mut want = lookup(&["en"]);
        want.episode = Some((1, 2));
        let listing = subdl_listing();
        let pack = zip(&[
            ("Show.S01E01.srt", SRT.as_bytes(), true),
            ("Show.S01E02.forced.srt", SRT.as_bytes(), true),
            ("Show.S01E02.srt", SRT.as_bytes(), true),
            ("Show.S01E03.srt", SRT.as_bytes(), true),
        ]);
        assert_eq!(
            from_archive(&pack, &listing, &want).unwrap().0,
            "Show.S01E02.srt"
        );
        want.want_forced = true;
        assert_eq!(
            from_archive(&pack, &listing, &want).unwrap().0,
            "Show.S01E02.forced.srt"
        );
        want.episode = Some((1, 9));
        assert_eq!(
            from_archive(&pack, &listing, &want).unwrap_err(),
            "no subtitle for S01E09 in the archive"
        );
        // An untagged file is taken when no file names the episode.
        let single = zip(&[("Show.srt", SRT.as_bytes(), false)]);
        assert_eq!(
            from_archive(&single, &listing, &want).unwrap().0,
            "Show.srt"
        );
    }

    #[test]
    fn text_validation() {
        assert_eq!(validate(SRT.as_bytes(), None).unwrap().0, Format::Srt);
        let bom = [b"\xEF\xBB\xBF".as_slice(), SRT.as_bytes()].concat();
        assert_eq!(validate(&bom, None).unwrap().1, SRT);
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nHi\n";
        assert_eq!(
            validate(vtt.as_bytes(), Some("srt")).unwrap().0,
            Format::Vtt
        );
        let ass = "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\n\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n";
        assert_eq!(validate(ass.as_bytes(), None).unwrap().0, Format::Ass);
        let ssa = "[Script Info]\nScriptType: v4.00\n\n[V4 Styles]\n\n[Events]\n";
        assert_eq!(validate(ssa.as_bytes(), None).unwrap().0, Format::Ssa);
        // Latin-1 and Windows-1252 become UTF-8.
        let latin = b"1\n00:00:01,000 --> 00:00:02,000\nCaf\xe9 \x93ol\xe9\x94\n";
        let (_, text) = validate(latin, None).unwrap();
        assert!(text.ends_with("Caf\u{e9} \u{201c}ol\u{e9}\u{201d}\n"));
        // UTF-16 with a byte order mark.
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(SRT.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(validate(&utf16, None).unwrap().1, SRT);
        assert!(validate(b"just some text\nno timings", None).is_err());
        assert!(validate(b"{0}{25}MicroDVD", None).is_err());
        assert!(validate(b"\x7fELF\x02\x01\x01\0\0\0", None).is_err());
        assert!(validate(&vec![b'a'; MAX_FILE + 1], None).is_err());
    }

    #[test]
    fn file_names() {
        let mut s = sub(opensubtitles::NAME, "pt-BR", "Film.2023.1080p.WEB-GRP");
        assert_eq!(
            safe_name(&s, Some("dir/../Film: The Cut.en.srt"), Format::Srt),
            "Film_ The Cut.en.pt-br.srt"
        );
        s.forced = true;
        assert_eq!(
            safe_name(&s, None, Format::Ass),
            "Film.2023.1080p.WEB-GRP.pt-br.forced.ass"
        );
        assert_eq!(
            safe_name(&s, Some("film.pt-br.forced.srt"), Format::Srt),
            "film.pt-br.forced.srt"
        );
        s.release = String::new();
        s.forced = false;
        assert_eq!(
            safe_name(&s, Some("CON.srt"), Format::Vtt),
            "_CON.pt-br.vtt"
        );
        assert_eq!(
            safe_name(&s, Some("..."), Format::Srt),
            "subtitle.pt-br.srt"
        );
        assert_eq!(
            safe_name(&s, Some("a\\b/c.srt"), Format::Srt),
            "c.pt-br.srt"
        );
        // The Kelvin sign lowercases to `k` but takes three bytes.
        let korean = sub(opensubtitles::NAME, "ko", "");
        assert_eq!(
            safe_name(&korean, Some("Film.\u{212A}O.srt"), Format::Srt),
            "Film.\u{212A}O.ko.srt"
        );
    }

    fn candidate(listing: Subtitle, also: Vec<Subtitle>) -> Candidate {
        let mut providers = vec![listing.provider];
        providers.extend(also.iter().map(|s| s.provider));
        Candidate {
            subtitle: listing,
            also,
            providers,
            score: 0,
            reasons: Vec::new(),
            strong: false,
        }
    }

    fn failure(provider: &'static str, failure: Failure) -> Error {
        Error {
            provider,
            failure,
            body: String::new(),
        }
    }

    fn fetched(id: &str) -> Fetched {
        Fetched {
            name: format!("{id}.srt"),
            bytes: SRT.into(),
            remaining: None,
        }
    }

    #[test]
    fn falls_through_to_the_next() {
        let a = os("en", "A", 1);
        let b = os("en", "B", 1);
        let c = sub(subdl::NAME, "en", "C");
        let d = sub(subdl::NAME, "en", "D");
        let candidates = [
            candidate(a.clone(), vec![]),
            candidate(b.clone(), vec![]),
            candidate(c.clone(), vec![]),
            candidate(d.clone(), vec![]),
        ];
        // The quota is spent: OpenSubtitles is not asked again, and a bad
        // SubDL file moves on to the next.
        let mut asked = Vec::new();
        let (got, errors) = fetch_first_with(&candidates, 5, |s| {
            asked.push(s.release.clone());
            match s.release.as_str() {
                "A" => Err(failure(s.provider, Failure::RateLimited(Some(60)))),
                "C" => Err(failure(s.provider, Failure::Parse("not a subtitle".into()))),
                _ => Ok(fetched(&s.id)),
            }
        });
        assert_eq!(asked, ["A", "C", "D"]);
        assert_eq!(got.unwrap().0.subtitle.release, "D");
        assert_eq!(errors.len(), 2);
        // At most this many downloads.
        let (got, errors) = fetch_first_with(&candidates, 2, |s| {
            Err(failure(s.provider, Failure::NotFound))
        });
        assert!(got.is_none());
        assert_eq!(errors.len(), 2);
        // A merged subtitle falls back to the other provider's listing.
        let merged = [candidate(a.clone(), vec![c.clone()])];
        let (got, errors) = fetch_first_with(&merged, 3, |s| {
            if s.provider == opensubtitles::NAME {
                Err(failure(s.provider, Failure::Unauthorized))
            } else {
                Ok(fetched(&s.id))
            }
        });
        let (chosen, _) = got.unwrap();
        assert_eq!(chosen.subtitle.id, c.id);
        assert_eq!(chosen.also[0].id, a.id);
        assert_eq!(chosen.providers, [subdl::NAME, opensubtitles::NAME]);
        assert_eq!(errors[0].failure, Failure::Unauthorized);
    }

    #[test]
    fn small_helpers() {
        assert_eq!(thousands(12345), "12,345");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000_000), "1,000,000");
        assert_eq!(language_name("pt-BR"), "Portuguese (Brazil)");
        assert_eq!(language_name("xx"), "xx");
        assert_eq!(fps_text(23.976), "23.976");
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(display_name(subdl::NAME), "SubDL");
    }
}
