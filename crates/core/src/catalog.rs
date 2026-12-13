//! Normalized catalog records: movies and series from TMDB and TVmaze, with
//! external IDs, regional release dates, credits and episode lists.
//!
//! Dates without a time stay dates ("2024-03-01"). A broadcast instant is a
//! separate Unix-millisecond stamp. Unknown values stay unknown. When two
//! providers disagree, both are kept: the episode notes the conflict instead
//! of guessing.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionalRelease {
    /// ISO 3166-1 alpha-2.
    pub country: String,
    pub kind: ReleaseKind,
    /// YYYY-MM-DD.
    pub date: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub name: String,
    /// The character for cast, the job for crew.
    pub role: String,
    pub cast: bool,
}

/// A movie or series, normalized from its providers.
#[derive(Clone, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
