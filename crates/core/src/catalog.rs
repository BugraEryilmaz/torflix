//! Normalized catalog records: movies and series from TMDB and TVmaze, with
//! external IDs, regional release dates, credits and episode lists.
//!
//! Dates without a time stay dates ("2024-03-01"). A broadcast instant is a
//! separate Unix-millisecond stamp. Unknown values stay unknown. When two
//! providers disagree, both are kept: the episode notes the conflict instead
//! of guessing.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::policy::follow::Number;
use crate::policy::numbering::{Listed, renumbered};
use crate::settings::normalize_language;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TitleKind {
    Movie,
    Series,
}

impl TitleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "movie" => Some(Self::Movie),
            "series" => Some(Self::Series),
            _ => None,
        }
    }
}

/// Provider names used for external IDs.
pub mod ids {
    use super::TitleKind;

    /// TMDB numbers movies and series separately, so one number can name
    /// a film and a show. Each kind is its own provider.
    pub const TMDB_MOVIE: &str = "tmdb-movie";
    pub const TMDB_TV: &str = "tmdb-tv";
    pub const IMDB: &str = "imdb";
    pub const TVDB: &str = "tvdb";
    pub const TVMAZE: &str = "tvmaze";

    /// The TMDB provider name for a kind of title.
    pub fn tmdb(kind: TitleKind) -> &'static str {
        match kind {
            TitleKind::Movie => TMDB_MOVIE,
            TitleKind::Series => TMDB_TV,
        }
    }
}

/// One way a provider identifies a title.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExternalId {
    pub provider: String,
    pub value: String,
}

impl ExternalId {
    pub fn new(provider: &str, value: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            value: value.into(),
        }
    }
}

/// TMDB's release types, in its numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ReleaseKind {
    Premiere = 1,
    Limited = 2,
    Theatrical = 3,
    Digital = 4,
    Physical = 5,
    Tv = 6,
}

impl ReleaseKind {
    pub fn from_number(n: i64) -> Option<Self> {
        use ReleaseKind::*;
        Some(match n {
            1 => Premiere,
            2 => Limited,
            3 => Theatrical,
            4 => Digital,
            5 => Physical,
            6 => Tv,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Premiere => "Premiere",
            Self::Limited => "Limited release",
            Self::Theatrical => "Theatrical",
            Self::Digital => "Digital",
            Self::Physical => "Physical",
            Self::Tv => "TV",
        }
    }
}

/// A dated release in one country.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionalRelease {
    /// ISO 3166-1 alpha-2.
    pub country: String,
    pub kind: ReleaseKind,
    /// YYYY-MM-DD.
    pub date: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credit {
    pub name: String,
    /// The character for cast, the job for crew.
    pub role: String,
    pub cast: bool,
}

/// A movie or series, normalized from its providers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogTitle {
    pub kind: TitleKind,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<i32>,
    /// ISO 639-1.
    pub original_language: Option<String>,
    pub overview: String,
    /// Minutes, for a film or a typical episode.
    pub runtime: Option<u32>,
    pub status: String,
    pub genres: Vec<String>,
    /// TMDB image path such as "/abc.jpg". The app caches the image.
    pub poster: Option<String>,
    pub ids: Vec<ExternalId>,
    pub releases: Vec<RegionalRelease>,
    pub credits: Vec<Credit>,
    /// Season numbers, 0 for specials.
    pub seasons: Vec<u32>,
    /// The broadcaster or streaming service, for series.
    pub network: Option<String>,
    /// IANA timezone of the broadcaster, when known.
    pub timezone: Option<String>,
    /// Its trailers and teasers on YouTube. None while TMDB was not asked.
    pub videos: Option<Vec<Video>>,
}

/// What a video of a title is. Clips, featurettes and the like are not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoKind {
    Trailer,
    Teaser,
}

/// A trailer or teaser on YouTube, as TMDB lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Video {
    /// YouTube's ID of it: see [`Video::known`].
    pub key: String,
    pub kind: VideoKind,
    /// The studio or broadcaster published it.
    pub official: bool,
    /// ISO 639-1. None when TMDB names none.
    pub language: Option<String>,
    /// When it was published, as an ISO 8601 instant.
    pub published: String,
}

impl Video {
    /// Whether `key` can be a YouTube ID. It goes into addresses and to
    /// another program, so nothing else is let through.
    pub fn known(key: &str) -> bool {
        key.len() == 11
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }

    /// Its page on YouTube.
    pub fn page(key: &str) -> String {
        format!("https://www.youtube.com/watch?v={key}")
    }
}

/// The trailer to offer. One in a language of `languages`, best first, or in
/// the `original` one goes before any other. Among those, trailers go before
/// teasers, official ones before the rest, then the languages in their order
/// (one without a language last), then the newest.
pub fn choose_trailer<'a>(
    videos: &'a [Video],
    languages: &[String],
    original: Option<&str>,
) -> Option<&'a Video> {
    let mut wanted: Vec<String> = Vec::new();
    for language in languages.iter().map(String::as_str).chain(original) {
        let language = match language {
            crate::settings::ORIGINAL => original.unwrap_or_default(),
            language => language,
        };
        let language = normalize_language(language);
        if !language.is_empty() && !wanted.contains(&language) {
            wanted.push(language);
        }
    }
    videos.iter().min_by_key(|video| {
        // Without a language there is seldom anything said in it.
        let place = match &video.language {
            Some(language) => {
                let language = normalize_language(language);
                wanted.iter().position(|w| *w == language)
            }
            None => Some(wanted.len()),
        };
        (
            place.is_none(),
            video.kind,
            !video.official,
            place,
            std::cmp::Reverse(&video.published),
        )
    })
}

impl CatalogTitle {
    pub fn id(&self, provider: &str) -> Option<&str> {
        self.ids
            .iter()
            .find(|id| id.provider == provider)
            .map(|id| id.value.as_str())
    }

    /// The earliest release of each kind in `country`, or everywhere when
    /// the country has none.
    pub fn releases_in(&self, country: Option<&str>) -> Vec<&RegionalRelease> {
        let local: Vec<&RegionalRelease> = match country {
            Some(c) => self.releases.iter().filter(|r| r.country == c).collect(),
            None => Vec::new(),
        };
        let pool = if local.is_empty() {
            self.releases.iter().collect()
        } else {
            local
        };
        let mut first: Vec<&RegionalRelease> = Vec::new();
        for release in pool {
            match first.iter_mut().find(|r| r.kind == release.kind) {
                Some(existing) if release.date < existing.date => *existing = release,
                Some(_) => {}
                None => first.push(release),
            }
        }
        first.sort_by(|a, b| a.date.cmp(&b.date).then(a.kind.cmp(&b.kind)));
        first
    }
}

/// An episode as one provider lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderEpisode {
    pub provider: String,
    pub season: u32,
    /// None for unnumbered specials.
    pub number: Option<u32>,
    pub name: String,
    /// YYYY-MM-DD, the local broadcast or release date.
    pub date: Option<String>,
    /// The broadcast instant in Unix milliseconds.
    pub stamp_ms: Option<i64>,
    pub special: bool,
}

/// An episode merged across providers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEpisode {
    pub season: u32,
    pub number: Option<u32>,
    pub name: String,
    pub date: Option<String>,
    pub stamp_ms: Option<i64>,
    pub special: bool,
    /// Providers that list it.
    pub providers: Vec<String>,
    /// How the providers disagree, if they do.
    pub conflict: Option<String>,
    /// The season and number its releases carry, when not its own: see
    /// [`merge_schedule`].
    pub released: Option<(u32, u32)>,
}

impl CatalogEpisode {
    /// The season and number to look for it by, in the names of releases and
    /// files and at subtitle services.
    pub fn release_number(&self) -> Option<(u32, u32)> {
        self.released
            .or_else(|| self.number.map(|n| (self.season, n)))
    }
}

/// A name a provider fills in when it has none: "Episode 3", "TBA".
fn placeholder(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    lower.is_empty()
        || lower == "tba"
        || lower == "tbd"
        || lower
            .strip_prefix("episode")
            .is_some_and(|rest| rest.trim().chars().all(|c| c.is_ascii_digit() || c == '#'))
}

/// Days between two YYYY-MM-DD dates, roughly enough to tell a time-zone
/// shift (one day) from a real change.
fn days_apart(a: &str, b: &str) -> Option<i64> {
    let day = |d: &str| -> Option<i64> {
        let mut parts = d.split('-').map(|p| p.parse::<i64>().ok());
        let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
        // Days from civil, Howard Hinnant's algorithm.
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(era * 146_097 + doe)
    };
    Some((day(a)? - day(b)?).abs())
}

/// Merge episode lists from several providers, in the order given: the
/// first provider's numbering and dates lead, so pass the schedule provider
/// with broadcast instants first. Numbered episodes match by season and
/// number. Specials match by season and name. A date that differs by more
/// than a day is a conflict and is noted, keeping the leading date.
pub fn merge_episodes(lists: &[Vec<ProviderEpisode>]) -> Vec<CatalogEpisode> {
    let mut merged: Vec<CatalogEpisode> = Vec::new();
    for list in lists {
        for episode in list {
            let found = merged.iter_mut().find(|m| {
                m.season == episode.season
                    && match (m.number, episode.number) {
                        (Some(a), Some(b)) => a == b && m.special == episode.special,
                        (None, None) => {
                            !placeholder(&m.name)
                                && m.name.trim().eq_ignore_ascii_case(episode.name.trim())
                        }
                        _ => false,
                    }
            });
            let Some(m) = found else {
                merged.push(CatalogEpisode {
                    season: episode.season,
                    number: episode.number,
                    name: episode.name.clone(),
                    date: episode.date.clone(),
                    stamp_ms: episode.stamp_ms,
                    special: episode.special,
                    providers: vec![episode.provider.clone()],
                    conflict: None,
                    released: None,
                });
                continue;
            };
            if !m.providers.contains(&episode.provider) {
                m.providers.push(episode.provider.clone());
            }
            if placeholder(&m.name) && !placeholder(&episode.name) {
                m.name = episode.name.clone();
            }
            m.stamp_ms = m.stamp_ms.or(episode.stamp_ms);
            match (&m.date, &episode.date) {
                (None, Some(date)) => m.date = Some(date.clone()),
                (Some(ours), Some(theirs)) if days_apart(ours, theirs).is_none_or(|d| d > 1) => {
                    let note = format!("{} lists {theirs}", episode.provider);
                    m.conflict = Some(match m.conflict.take() {
                        Some(previous) => format!("{previous}; {note}"),
                        None => note,
                    });
                }
                _ => {}
            }
        }
    }
    merged.sort_by_key(|e| (e.season == 0, e.season, e.number.is_none(), e.number));
    merged
}

/// Merge a broadcast schedule with the catalog's own episode list. The
/// schedule leads, except when the two split the series into seasons
/// differently: matched by number, they would mix up episodes years apart
/// and hide the newest behind old ones. Then the catalog's list is the
/// series, and the schedule only adds broadcast instants to the episodes it
/// has too, matched by date. These keep the schedule's number as the one
/// their releases carry, since both follow the broadcaster's seasons: see
/// [`release_numbers`].
pub fn merge_schedule(
    scheduled: Vec<ProviderEpisode>,
    listed: Vec<ProviderEpisode>,
) -> Vec<CatalogEpisode> {
    let Some(moved) = renumbered(&regular(&scheduled), &regular(&listed)) else {
        return merge_episodes(&[scheduled, listed]);
    };
    let dates: HashMap<Number, Option<String>> = listed
        .iter()
        .filter_map(|e| Some(((e.season, e.number?), e.date.clone())))
        .collect();
    let mut released = HashMap::new();
    let mut matched = Vec::new();
    for mut episode in scheduled.into_iter().filter(|e| !e.special) {
        let Some(number) = episode.number.map(|n| (episode.season, n)) else {
            continue;
        };
        let Some(&own) = moved.get(&number) else {
            continue;
        };
        released.insert(own, number);
        (episode.season, episode.number) = (own.0, Some(own.1));
        // The instant of another day is not this episode's.
        if let (Some(Some(ours)), Some(theirs)) = (dates.get(&own), &episode.date)
            && days_apart(ours, theirs).is_none_or(|d| d > 1)
        {
            episode.stamp_ms = None;
        }
        matched.push(episode);
    }
    // In viewing order, with the specials last.
    let mut merged = merge_episodes(&[listed, matched]);
    let numbers = release_numbers(&merged, &released);
    for episode in merged.iter_mut().filter(|e| !e.special) {
        let own = episode.number.map(|n| (episode.season, n));
        episode.released = own.and_then(|own| numbers.get(&own).copied());
    }
    merged
}

/// The number the releases of each regular episode carry, where it is not
/// its own, given the `known` ones by the episodes' own numbers.
///
/// An episode without one is taken to be as many seasons on as the one
/// before it: a new season's own number may be an earlier season's release.
/// It never takes the number of a known one: where its own is taken too, it
/// gets episode 0 of the season, so that nothing is found for it rather than
/// another episode.
pub fn release_numbers(
    episodes: &[CatalogEpisode],
    known: &HashMap<Number, Number>,
) -> HashMap<Number, Number> {
    let taken: HashSet<Number> = known.values().copied().collect();
    let mut ahead = 0;
    let mut numbers = HashMap::new();
    for episode in crate::policy::follow::regular(episodes) {
        let own = (episode.season, episode.number.unwrap_or_default());
        let number = match known.get(&own) {
            Some(&number) => {
                ahead = i64::from(number.0) - i64::from(own.0);
                number
            }
            None => {
                let season = u32::try_from(i64::from(own.0) + ahead).unwrap_or(own.0);
                let guess = (season.max(1), own.1);
                [guess, own]
                    .into_iter()
                    .find(|number| !taken.contains(number))
                    .unwrap_or((guess.0, 0))
            }
        };
        if number != own {
            numbers.insert(own, number);
        }
    }
    numbers
}

/// Give a regular episode with no date the one of the next in its season
/// that has one: it aired by then. Without it, a season whose first episode
/// lacks a date would wait for that one to be announced. Episodes are matched
/// by the dates the providers gave, so this is for reading a list, not for
/// saving one. They are taken in viewing order.
pub fn date_by_next(episodes: &mut [CatalogEpisode]) {
    let mut next: Option<(u32, String)> = None;
    for episode in episodes.iter_mut().rev() {
        if episode.special || episode.number.is_none() {
            continue;
        }
        match (&episode.date, &next) {
            (Some(date), _) => next = Some((episode.season, date.clone())),
            (None, Some((season, date))) if *season == episode.season => {
                episode.date = Some(date.clone());
            }
            _ => {}
        }
    }
}

/// The numbered episodes that are no specials, as [`renumbered`] takes them.
fn regular(list: &[ProviderEpisode]) -> Vec<Listed<'_>> {
    list.iter()
        .filter(|e| e.season > 0 && !e.special)
        .filter_map(|e| Some(((e.season, e.number?), e.date.as_deref())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(
        provider: &str,
        season: u32,
        number: Option<u32>,
        name: &str,
        date: Option<&str>,
    ) -> ProviderEpisode {
        ProviderEpisode {
            provider: provider.into(),
            season,
            number,
            name: name.into(),
            date: date.map(str::to_owned),
            stamp_ms: (provider == "tvmaze").then_some(1_700_000_000_000),
            special: season == 0 || number.is_none(),
        }
    }

    #[test]
    fn a_trailer_is_official_understood_and_new() {
        use VideoKind::*;
        let video = |key: &str, kind, official, language: &str, published: &str| Video {
            key: key.into(),
            kind,
            official,
            language: (!language.is_empty()).then(|| language.into()),
            published: published.into(),
        };
        let mut videos = vec![
            video("newest-de", Trailer, true, "de", "2024-09"),
            video("teaser-en", Teaser, true, "en", "2024-08"),
            video("fan-en", Trailer, false, "en", "2024-07"),
            video("first-en", Trailer, true, "en", "2024-01"),
            video("final-en", Trailer, true, "en", "2024-06"),
            video("own-ko", Trailer, true, "ko", "2024-08"),
            video("teaser-tr", Teaser, false, "tr", "2024-02"),
        ];
        let chosen = |videos: &[Video], languages: &[&str], original| {
            let languages: Vec<String> = languages.iter().map(|l| (*l).to_owned()).collect();
            choose_trailer(videos, &languages, original).map(|v| v.key.clone())
        };
        assert_eq!(chosen(&videos, &["en"], Some("ko")).unwrap(), "final-en");
        assert_eq!(chosen(&videos, &["ko", "en"], None).unwrap(), "own-ko");
        // The original stands where the profile puts it.
        assert_eq!(
            chosen(&videos, &["original", "en"], Some("ko")).unwrap(),
            "own-ko"
        );
        // Nothing in the profile's language but a teaser: the original's
        // trailer, not one dubbed into a third language.
        assert_eq!(chosen(&videos, &["tr"], Some("ko")).unwrap(), "own-ko");
        videos.retain(|v| v.kind == Teaser);
        assert_eq!(chosen(&videos, &["fr"], Some("tr")).unwrap(), "teaser-tr");
        assert_eq!(chosen(&videos, &["fr"], None).unwrap(), "teaser-en");
        assert_eq!(chosen(&[], &["en"], None), None);
        assert!(Video::known("Way9Dexny3w") && Video::known("-_abcdefghi"));
        assert!(!Video::known("--exec=calc") && !Video::known("short"));
    }

    #[test]
    fn seasons_split_differently_are_the_catalogs() {
        let scheduled = vec![
            ep("tvmaze", 1, Some(1), "One", Some("2024-01-05")),
            ep("tvmaze", 2, Some(1), "Two", Some("2024-05-03")),
            ep("tvmaze", 2, Some(2), "Three", Some("2024-05-10")),
            ep("tvmaze", 2, None, "Holiday Special", Some("2024-12-24")),
        ];
        let listed = vec![
            ep("tmdb", 1, Some(1), "One", Some("2024-01-05")),
            ep("tmdb", 1, Some(2), "Episode 2", Some("2024-05-04")),
            ep("tmdb", 1, Some(3), "Drei", Some("2024-05-10")),
            // The schedule's second season is not this one.
            ep("tmdb", 2, Some(1), "Four", Some("2025-01-03")),
            ep("tmdb", 0, Some(1), "Holiday Special", Some("2024-12-24")),
        ];
        let merged = merge_schedule(scheduled.clone(), listed.clone());
        let said: Vec<_> = merged
            .iter()
            .map(|e| {
                let number = (e.season, e.number.unwrap());
                (number, e.name.as_str(), e.stamp_ms.is_some(), e.released)
            })
            .collect();
        assert_eq!(
            said,
            [
                ((1, 1), "One", true, None),
                ((1, 2), "Two", true, Some((2, 1))),
                ((1, 3), "Drei", true, Some((2, 2))),
                ((2, 1), "Four", false, Some((3, 1))),
                ((0, 1), "Holiday Special", false, None),
            ]
        );
        assert!(merged.iter().all(|e| e.conflict.is_none()));
        assert_eq!(merged[3].date.as_deref(), Some("2025-01-03"));
        // Split the same way, the schedule leads as before.
        let same = merge_schedule(scheduled[..1].to_vec(), listed.clone());
        assert_eq!(same, merge_episodes(&[scheduled[..1].to_vec(), listed]));
        assert_eq!(same[0].providers, ["tvmaze", "tmdb"]);
    }

    #[test]
    fn an_episode_without_a_date_aired_by_the_next() {
        let mut listed = merge_episodes(&[vec![
            ep("tmdb", 1, Some(1), "", None),
            ep("tmdb", 1, Some(2), "", None),
            ep("tmdb", 1, Some(3), "", Some("2026-10-29")),
            ep("tmdb", 1, Some(4), "", None),
            // Another season says nothing of the one before.
            ep("tmdb", 2, Some(1), "", Some("2027-10-28")),
        ]]);
        date_by_next(&mut listed);
        let dates: Vec<_> = listed.into_iter().map(|e| e.date).collect();
        let aired = Some("2026-10-29".to_owned());
        let later = Some("2027-10-28".to_owned());
        assert_eq!(dates, [aired.clone(), aired.clone(), aired, None, later]);
    }

    #[test]
    fn episodes_merge_and_keep_conflicts() {
        let tvmaze = vec![
            ep("tvmaze", 1, Some(1), "Pilot", Some("2024-01-05")),
            ep("tvmaze", 1, Some(2), "TBA", Some("2024-01-12")),
            ep("tvmaze", 1, None, "Holiday Special", Some("2024-12-24")),
        ];
        let tmdb = vec![
            // A day apart: the time zone, not a change.
            ep("tmdb", 1, Some(1), "Pilot", Some("2024-01-06")),
            // Moved by a week.
            ep("tmdb", 1, Some(2), "The Second", Some("2024-01-19")),
            ep("tmdb", 1, Some(3), "Third", None),
            ep("tmdb", 0, Some(1), "Holiday Special", Some("2024-12-24")),
        ];
        let merged = merge_episodes(&[tvmaze, tmdb]);
        assert_eq!(merged.len(), 5);
        let first = &merged[0];
        assert_eq!(first.providers, ["tvmaze", "tmdb"]);
        assert_eq!(first.conflict, None);
        assert_eq!(first.date.as_deref(), Some("2024-01-05"));
        assert!(first.stamp_ms.is_some());
        let second = &merged[1];
        assert_eq!(second.name, "The Second", "a placeholder name is replaced");
        assert_eq!(second.date.as_deref(), Some("2024-01-12"));
        assert_eq!(second.conflict.as_deref(), Some("tmdb lists 2024-01-19"));
        assert_eq!(merged[2].number, Some(3));
        assert_eq!(merged[2].date, None, "unknown stays unknown");
        // The unnumbered TVmaze special and TMDB's season 0 entry stay
        // apart: their numbering differs.
        assert!(merged[3].number.is_none());
        assert_eq!(merged[4].season, 0);
    }

    #[test]
    fn releases_by_country_with_fallback() {
        let release = |country: &str, kind, date: &str| RegionalRelease {
            country: country.into(),
            kind,
            date: date.into(),
            note: String::new(),
        };
        let title = CatalogTitle {
            kind: TitleKind::Movie,
            name: "Film".into(),
            original_name: None,
            year: Some(2023),
            original_language: Some("fr".into()),
            overview: String::new(),
            runtime: Some(151),
            status: "Released".into(),
            genres: Vec::new(),
            poster: None,
            ids: vec![ExternalId::new(ids::TMDB_MOVIE, "1")],
            releases: vec![
                release("FR", ReleaseKind::Premiere, "2023-05-21"),
                release("FR", ReleaseKind::Theatrical, "2023-08-23"),
                release("US", ReleaseKind::Theatrical, "2023-10-13"),
                release("US", ReleaseKind::Digital, "2023-12-22"),
                release("US", ReleaseKind::Theatrical, "2023-10-20"),
            ],
            credits: Vec::new(),
            seasons: Vec::new(),
            network: None,
            timezone: None,
            videos: None,
        };
        let us: Vec<_> = title
            .releases_in(Some("US"))
            .iter()
            .map(|r| (r.kind, r.date.as_str()))
            .collect();
        assert_eq!(
            us,
            [
                (ReleaseKind::Theatrical, "2023-10-13"),
                (ReleaseKind::Digital, "2023-12-22")
            ]
        );
        assert_eq!(
            title.releases_in(Some("TR")).len(),
            3,
            "falls back to everywhere"
        );
        assert_eq!(title.id(ids::TMDB_MOVIE), Some("1"));
        assert_eq!(title.id(ids::tmdb(TitleKind::Series)), None);
        assert_eq!(days_apart("2024-02-28", "2024-03-01"), Some(2));
        assert_eq!(days_apart("2023-12-31", "2024-01-01"), Some(1));
    }
}
