//! TMDB v3: identity, movie release dates by region and season episode lists.
//! Accepts either a v3 API key or an API read access token.
use serde::Deserialize;
use torflix_core::catalog::{
    self, CatalogTitle, Credit, ExternalId, ProviderEpisode, RegionalRelease, TitleKind, Video,
    VideoKind, ids,
};

use crate::{Episode, Http, Kind, Result};

const BASE: &str = "https://api.themoviedb.org/3";
const NAME: &str = "tmdb";

pub struct Tmdb<'a> {
    http: &'a Http,
    key: String,
}

/// TMDB release types, in its numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseKind {
    Premiere = 1,
    Limited = 2,
    Theatrical = 3,
    Digital = 4,
    Physical = 5,
    Tv = 6,
}

impl ReleaseKind {
    fn from(n: u8) -> Option<Self> {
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
}

#[derive(Debug, Clone)]
pub struct Release {
    pub country: String,
    pub kind: ReleaseKind,
    pub date: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Title {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub original_language: String,
    pub date: Option<String>,
    /// What visitors rate it, from 1 to 10, and how many of them.
    pub rating: f32,
    pub votes: u32,
    pub imdb: Option<String>,
    pub tvdb: Option<u64>,
    pub runtime: Option<u32>,
    pub status: String,
    /// Movies only.
    pub releases: Vec<Release>,
    /// Series only: season numbers, 0 for specials.
    pub seasons: Vec<u32>,
    pub next_episode: Option<(u32, u32, String)>,
    pub overview: String,
    /// Image path such as "/abc.jpg".
    pub poster: Option<String>,
    pub genres: Vec<String>,
    pub original_name: Option<String>,
    /// The first network, for series.
    pub network: Option<String>,
    /// Cast in billing order, then directors, writers and creators.
    pub credits: Vec<Credit>,
    pub videos: Vec<Video>,
}

/// A search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub year: Option<i32>,
    pub overview: String,
    pub poster: Option<String>,
}

/// A title TMDB suggests: related to another, or popular this week.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggested {
    pub hit: Hit,
    /// Genre names from Torflix's list, mapped from TMDB's numbers.
    pub genres: Vec<String>,
    /// What TMDB's visitors rate it, from 1 to 10, and how many did.
    pub rating: f32,
    pub votes: u32,
}

#[derive(Deserialize)]
struct Multi {
    results: Vec<MultiHit>,
}

#[derive(Deserialize)]
struct Listed {
    results: Vec<MultiHit>,
}

#[derive(Deserialize)]
struct MultiHit {
    id: u64,
    media_type: Option<String>,
    title: Option<String>,
    name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    #[serde(default)]
    overview: String,
    poster_path: Option<String>,
    #[serde(default)]
    genre_ids: Vec<u32>,
    #[serde(default)]
    vote_average: f32,
    #[serde(default)]
    vote_count: u32,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize, Default)]
struct Credits {
    #[serde(default)]
    cast: Vec<CastMember>,
    #[serde(default)]
    crew: Vec<CrewMember>,
}

#[derive(Deserialize)]
struct CastMember {
    name: String,
    #[serde(default)]
    character: Option<String>,
}

#[derive(Deserialize)]
struct CrewMember {
    name: String,
    #[serde(default)]
    job: String,
}

#[derive(Deserialize)]
struct Find {
    movie_results: Vec<Id>,
    tv_results: Vec<Id>,
}

#[derive(Deserialize)]
struct Id {
    id: u64,
}

#[derive(Deserialize)]
struct Search {
    results: Vec<Id>,
}

#[derive(Deserialize)]
struct Details {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    original_language: String,
    release_date: Option<String>,
    first_air_date: Option<String>,
    runtime: Option<u32>,
    #[serde(default)]
    episode_run_time: Vec<u32>,
    status: Option<String>,
    #[serde(default)]
    seasons: Vec<SeasonSummary>,
    next_episode_to_air: Option<Ep>,
    external_ids: Option<ExternalIds>,
    release_dates: Option<ReleaseDates>,
    #[serde(default)]
    overview: Option<String>,
    poster_path: Option<String>,
    #[serde(default)]
    vote_average: f32,
    #[serde(default)]
    vote_count: u32,
    #[serde(default)]
    genres: Vec<Named>,
    original_title: Option<String>,
    original_name: Option<String>,
    #[serde(default)]
    networks: Vec<Named>,
    #[serde(default)]
    created_by: Vec<Named>,
    credits: Option<Credits>,
    videos: Option<Videos>,
}

#[derive(Deserialize)]
struct Videos {
    results: Vec<RawVideo>,
}

#[derive(Deserialize)]
struct RawVideo {
    key: String,
    #[serde(default)]
    site: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    official: bool,
    iso_639_1: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
}

#[derive(Deserialize)]
struct SeasonSummary {
    season_number: u32,
}

#[derive(Deserialize)]
struct ExternalIds {
    imdb_id: Option<String>,
    tvdb_id: Option<u64>,
}

#[derive(Deserialize)]
struct ReleaseDates {
    results: Vec<CountryReleases>,
}

#[derive(Deserialize)]
struct CountryReleases {
    iso_3166_1: String,
    release_dates: Vec<RawRelease>,
}

#[derive(Deserialize)]
struct RawRelease {
    release_date: String,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
struct Season {
    episodes: Vec<Ep>,
}

#[derive(Deserialize)]
struct Ep {
    season_number: u32,
    episode_number: u32,
    #[serde(default)]
    name: String,
    air_date: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    runtime: Option<u32>,
}

/// What an episode is about and how long it runs, as TMDB says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeNote {
    pub season: u32,
    pub number: u32,
    pub overview: String,
    /// Minutes.
    pub runtime: Option<u32>,
}

impl<'a> Tmdb<'a> {
    pub fn new(http: &'a Http, key: String) -> Self {
        Self { http, key }
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let mut request = self.http.client().get(format!("{BASE}{path}")).query(query);
        // Read access tokens are JWTs; v3 keys are 32 hex digits.
        request = if self.key.starts_with("eyJ") {
            request.bearer_auth(&self.key)
        } else {
            request.query(&[("api_key", &self.key)])
        };
        self.http.json(NAME, request)
    }

    /// Resolve an IMDb ID to a TMDB ID.
    pub fn find(&self, imdb: &str, kind: Kind) -> Result<Option<u64>> {
        let found: Find = self.get(&format!("/find/{imdb}"), &[("external_source", "imdb_id")])?;
        let results = match kind {
            Kind::Movie => found.movie_results,
            Kind::Series => found.tv_results,
        };
        Ok(results.first().map(|r| r.id))
    }

    pub fn search(&self, kind: Kind, query: &str, year: Option<i32>) -> Result<Option<u64>> {
        let year = year.map(|y| y.to_string()).unwrap_or_default();
        let (path, year_key) = match kind {
            Kind::Movie => ("/search/movie", "year"),
            Kind::Series => ("/search/tv", "first_air_date_year"),
        };
        let found: Search = self.get(path, &[("query", query), (year_key, &year)])?;
        Ok(found.results.first().map(|r| r.id))
    }

    pub fn details(&self, kind: Kind, id: u64) -> Result<Title> {
        let d: Details = match kind {
            Kind::Movie => self.get(
                &format!("/movie/{id}"),
                &[
                    (
                        "append_to_response",
                        "external_ids,release_dates,credits,videos",
                    ),
                    VIDEO_LANGUAGES,
                ],
            )?,
            Kind::Series => self.get(
                &format!("/tv/{id}"),
                &[
                    ("append_to_response", "external_ids,credits,videos"),
                    VIDEO_LANGUAGES,
                ],
            )?,
        };
        Ok(convert(kind, d))
    }

    /// The trailers and teasers of a title, as [`Self::details`] brings them.
    pub fn videos(&self, kind: Kind, id: u64) -> Result<Vec<Video>> {
        let path = match kind {
            Kind::Movie => format!("/movie/{id}/videos"),
            Kind::Series => format!("/tv/{id}/videos"),
        };
        Ok(videos(self.get(&path, &[VIDEO_LANGUAGES])?))
    }

    /// Movies and series matching `query`, in TMDB's order, at most 20.
    pub fn search_titles(&self, query: &str, page: u32) -> Result<Vec<Hit>> {
        let page = page.to_string();
        let found: Multi = self.get(
            "/search/multi",
            &[("query", query), ("page", page.as_str())],
        )?;
        Ok(hits(found))
    }

    /// Movies, or series, matching `query`, in TMDB's order, at most 20.
    pub fn search_kind(&self, kind: Kind, query: &str, page: u32) -> Result<Vec<Hit>> {
        let page = page.to_string();
        let path = match kind {
            Kind::Movie => "/search/movie",
            Kind::Series => "/search/tv",
        };
        let found: Listed = self.get(path, &[("query", query), ("page", page.as_str())])?;
        Ok(suggested(found, Some(kind))
            .into_iter()
            .map(|s| s.hit)
            .collect())
    }

    /// Titles TMDB lists as related to a movie or series, best first.
    pub fn recommendations(&self, kind: Kind, id: u64) -> Result<Vec<Suggested>> {
        let path = match kind {
            Kind::Movie => format!("/movie/{id}/recommendations"),
            Kind::Series => format!("/tv/{id}/recommendations"),
        };
        let found: Listed = self.get(&path, &[])?;
        Ok(suggested(found, Some(kind)))
    }

    /// Popular movies or series of one of Torflix's genres, from the whole
    /// catalog, most popular first. `page` counts from 1, 20 titles each.
    pub fn by_genre(&self, kind: Kind, genre: &str, page: u32) -> Result<Vec<Suggested>> {
        let ids = genre_ids(genre);
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let path = match kind {
            Kind::Movie => "/discover/movie",
            Kind::Series => "/discover/tv",
        };
        let found: Listed = self.get(
            path,
            &[
                ("with_genres", &ids),
                ("sort_by", "popularity.desc"),
                ("page", &page.to_string()),
            ],
        )?;
        Ok(suggested(found, Some(kind)))
    }

    /// Titles that came out between two days (YYYY-MM-DD), most popular
    /// first: movies that could first be watched at home then and were new
    /// in theaters since `premiered`, and series that began then. `page`
    /// counts from 1, 20 titles each.
    pub fn released(
        &self,
        kind: Kind,
        premiered: &str,
        since: &str,
        until: &str,
        page: u32,
    ) -> Result<Vec<Suggested>> {
        let page = page.to_string();
        let found: Listed = match kind {
            // 4 is a digital release, 5 a disc and 6 television.
            Kind::Movie => self.get(
                "/discover/movie",
                &[
                    ("with_release_type", "4|5|6"),
                    ("release_date.gte", since),
                    ("release_date.lte", until),
                    ("primary_release_date.gte", premiered),
                    ("sort_by", "popularity.desc"),
                    ("page", &page),
                ],
            )?,
            // Not news and talk shows, which lead every list of what is
            // on television.
            Kind::Series => self.get(
                "/discover/tv",
                &[
                    ("first_air_date.gte", since),
                    ("first_air_date.lte", until),
                    ("without_genres", "10763,10767"),
                    ("sort_by", "popularity.desc"),
                    ("page", &page),
                ],
            )?,
        };
        Ok(suggested(found, Some(kind)))
    }

    /// Movies and series popular this week.
    pub fn trending(&self) -> Result<Vec<Suggested>> {
        let found: Listed = self.get("/trending/all/week", &[])?;
        Ok(suggested(found, None))
    }

    /// One season's episodes in catalog form. Season 0 holds specials.
    pub fn season_episodes(&self, id: u64, season: u32) -> Result<Vec<ProviderEpisode>> {
        let s: Season = self.get(&format!("/tv/{id}/season/{season}"), &[])?;
        Ok(provider_episodes(s))
    }

    /// What each episode of a season is about, and its length.
    pub fn season_notes(&self, id: u64, season: u32) -> Result<Vec<EpisodeNote>> {
        let s: Season = self.get(&format!("/tv/{id}/season/{season}"), &[])?;
        Ok(s.episodes
            .into_iter()
            .map(|e| EpisodeNote {
                season: e.season_number,
                number: e.episode_number,
                overview: e.overview.unwrap_or_default().trim().to_owned(),
                runtime: e.runtime.filter(|m| *m > 0),
            })
            .collect())
    }

    /// Episodes of one season. Season 0 holds specials.
    pub fn season(&self, id: u64, season: u32) -> Result<Vec<Episode>> {
        let s: Season = self.get(&format!("/tv/{id}/season/{season}"), &[])?;
        Ok(s.episodes
            .into_iter()
            .map(|e| Episode {
                season: e.season_number,
                number: Some(e.episode_number),
                name: e.name,
                date: e.air_date.and_then(|d| d.parse().ok()),
                stamp: None,
                special: e.season_number == 0,
            })
            .collect())
    }
}

fn hit(h: MultiHit, kind: Kind) -> Hit {
    Hit {
        id: h.id,
        kind,
        name: h.title.or(h.name).unwrap_or_default(),
        year: year(h.release_date.or(h.first_air_date).as_deref()),
        overview: h.overview,
        poster: h.poster_path.filter(|p| !p.is_empty()),
    }
}

fn media_kind(media: Option<&str>) -> Option<Kind> {
    match media {
        Some("movie") => Some(Kind::Movie),
        Some("tv") => Some(Kind::Series),
        _ => None,
    }
}

fn hits(found: Multi) -> Vec<Hit> {
    found
        .results
        .into_iter()
        .filter_map(|h| {
            let kind = media_kind(h.media_type.as_deref())?;
            Some(hit(h, kind))
        })
        .take(20)
        .collect()
}

/// TMDB's genre numbers, for movies and series, by name.
const GENRE_IDS: &[(u32, &str)] = &[
    (28, "Action"),
    (12, "Adventure"),
    (16, "Animation"),
    (35, "Comedy"),
    (80, "Crime"),
    (99, "Documentary"),
    (18, "Drama"),
    (10751, "Family"),
    (14, "Fantasy"),
    (36, "History"),
    (27, "Horror"),
    (10402, "Music"),
    (9648, "Mystery"),
    (10749, "Romance"),
    (878, "Science Fiction"),
    (53, "Thriller"),
    (10752, "War"),
    (37, "Western"),
    (10759, "Action & Adventure"),
    (10762, "Kids"),
    (10765, "Sci-Fi & Fantasy"),
    (10768, "War & Politics"),
];

/// TMDB's numbers for one of Torflix's genres, either of them matching:
/// "1|2". A movie number on a series list matches nothing, and the other
/// way round, so one list serves both.
fn genre_ids(genre: &str) -> String {
    GENRE_IDS
        .iter()
        .filter(|(_, name)| torflix_core::settings::genre_names(name).contains(&genre))
        .map(|(number, _)| number.to_string())
        .collect::<Vec<_>>()
        .join("|")
}

fn genres(numbers: &[u32]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for number in numbers {
        let Some((_, name)) = GENRE_IDS.iter().find(|(n, _)| n == number) else {
            continue;
        };
        for genre in torflix_core::settings::genre_names(name) {
            if !names.iter().any(|n| n == genre) {
                names.push((*genre).to_owned());
            }
        }
    }
    names
}

/// Listed titles. Lists of one kind may leave out `media_type`.
fn suggested(found: Listed, kind: Option<Kind>) -> Vec<Suggested> {
    found
        .results
        .into_iter()
        .filter_map(|h| {
            let kind = media_kind(h.media_type.as_deref()).or(kind)?;
            let genres = genres(&h.genre_ids);
            Some(Suggested {
                rating: h.vote_average,
                votes: h.vote_count,
                hit: hit(h, kind),
                genres,
            })
        })
        .take(20)
        .collect()
}

fn provider_episodes(s: Season) -> Vec<ProviderEpisode> {
    s.episodes
        .into_iter()
        .map(|e| ProviderEpisode {
            provider: NAME.into(),
            season: e.season_number,
            number: Some(e.episode_number),
            name: e.name,
            date: e.air_date.filter(|d| !d.is_empty()),
            stamp_ms: None,
            special: e.season_number == 0,
        })
        .collect()
}

/// The year of a YYYY-MM-DD date.
fn year(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok()
}

/// TMDB lists only English videos unless it is told which languages to list.
/// The title's own is not known before it answers, and every profile chooses
/// among what is saved, so these are the languages Settings offers and those
/// most other films are made in. `null` is for videos without one.
const VIDEO_LANGUAGES: (&str, &str) = (
    "include_video_language",
    "en,fr,de,es,it,pt,nl,tr,ja,ko,zh,ar,cs,da,el,fa,fi,he,hi,hu,no,pl,ro,ru,sv,ta,te,th,uk,null",
);

fn videos(found: Videos) -> Vec<Video> {
    found
        .results
        .into_iter()
        .filter(|v| v.site == "YouTube" && Video::known(&v.key))
        .filter_map(|v| {
            Some(Video {
                kind: match v.kind.as_str() {
                    "Trailer" => VideoKind::Trailer,
                    "Teaser" => VideoKind::Teaser,
                    _ => return None,
                },
                key: v.key,
                official: v.official,
                language: v.iso_639_1.filter(|l| !l.is_empty()),
                published: v.published_at.unwrap_or_default(),
            })
        })
        .collect()
}

/// Crew jobs worth showing on a title page.
const JOBS: &[&str] = &["Director", "Writer", "Screenplay", "Creator", "Showrunner"];

fn credits(credits: Option<Credits>, created_by: Vec<Named>) -> Vec<Credit> {
    let credits = credits.unwrap_or_default();
    let cast = credits.cast.into_iter().take(12).map(|c| Credit {
        name: c.name,
        role: c.character.unwrap_or_default(),
        cast: true,
    });
    let crew: Vec<Credit> = created_by
        .into_iter()
        .map(|c| Credit {
            name: c.name,
            role: "Creator".into(),
            cast: false,
        })
        .chain(
            credits
                .crew
                .into_iter()
                .filter(|c| JOBS.contains(&c.job.as_str()))
                .map(|c| Credit {
                    name: c.name,
                    role: c.job,
                    cast: false,
                }),
        )
        .take(8)
        .collect();
    cast.chain(crew).collect()
}

impl Title {
    /// Directors of a movie, creators of a series.
    pub fn makers(&self) -> Vec<String> {
        let job = match self.kind {
            Kind::Movie => "Director",
            Kind::Series => "Creator",
        };
        let of = |c: &&Credit| !c.cast && c.role == job;
        self.credits
            .iter()
            .filter(of)
            .map(|c| c.name.clone())
            .collect()
    }

    /// Who is in it, in billing order.
    pub fn cast(&self) -> Vec<String> {
        self.credits
            .iter()
            .filter(|c| c.cast)
            .map(|c| c.name.clone())
            .collect()
    }
}

/// The title in catalog form.
pub fn catalog_title(title: &Title) -> CatalogTitle {
    let kind = match title.kind {
        Kind::Movie => TitleKind::Movie,
        Kind::Series => TitleKind::Series,
    };
    let mut external = vec![ExternalId::new(ids::tmdb(kind), title.id.to_string())];
    if let Some(imdb) = &title.imdb {
        external.push(ExternalId::new(ids::IMDB, imdb.clone()));
    }
    if let Some(tvdb) = title.tvdb {
        external.push(ExternalId::new(ids::TVDB, tvdb.to_string()));
    }
    CatalogTitle {
        kind,
        name: title.name.clone(),
        original_name: title
            .original_name
            .clone()
            .filter(|n| *n != title.name && !n.is_empty()),
        year: year(title.date.as_deref()),
        original_language: Some(title.original_language.clone()).filter(|l| !l.is_empty()),
        overview: title.overview.clone(),
        runtime: title.runtime,
        status: title.status.clone(),
        genres: title.genres.clone(),
        poster: title.poster.clone(),
        ids: external,
        releases: title
            .releases
            .iter()
            .filter_map(|r| {
                Some(RegionalRelease {
                    country: r.country.clone(),
                    kind: catalog::ReleaseKind::from_number(r.kind as i64)?,
                    date: r.date.clone(),
                    note: r.note.clone(),
                })
            })
            .collect(),
        credits: title.credits.clone(),
        seasons: title.seasons.clone(),
        network: title.network.clone(),
        timezone: None,
        videos: Some(title.videos.clone()),
    }
}

fn convert(kind: Kind, d: Details) -> Title {
    let mut releases: Vec<Release> = d
        .release_dates
        .map(|r| r.results)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|c| {
            let country = c.iso_3166_1;
            c.release_dates.into_iter().filter_map(move |r| {
                Some(Release {
                    country: country.clone(),
                    kind: ReleaseKind::from(r.kind)?,
                    date: r.release_date.get(..10)?.to_owned(),
                    note: r.note,
                })
            })
        })
        .collect();
    releases.sort_by(|a, b| a.date.cmp(&b.date));
    Title {
        id: d.id,
        kind,
        name: d.title.or(d.name).unwrap_or_default(),
        original_language: d.original_language,
        rating: d.vote_average,
        votes: d.vote_count,
        date: d
            .release_date
            .or(d.first_air_date)
            .filter(|d| !d.is_empty()),
        imdb: d
            .external_ids
            .as_ref()
            .and_then(|e| e.imdb_id.clone())
            .filter(|i| !i.is_empty()),
        tvdb: d.external_ids.and_then(|e| e.tvdb_id),
        runtime: d
            .runtime
            .or(d.episode_run_time.first().copied())
            .filter(|&r| r > 0),
        status: d.status.unwrap_or_default(),
        releases,
        seasons: d.seasons.iter().map(|s| s.season_number).collect(),
        next_episode: d.next_episode_to_air.map(|e| {
            (
                e.season_number,
                e.episode_number,
                e.air_date.unwrap_or_default(),
            )
        }),
        overview: d.overview.unwrap_or_default(),
        poster: d.poster_path.filter(|p| !p.is_empty()),
        genres: d.genres.into_iter().map(|g| g.name).collect(),
        original_name: d.original_title.or(d.original_name),
        network: d.networks.into_iter().next().map(|n| n.name),
        credits: credits(d.credits, d.created_by),
        videos: d.videos.map(videos).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_genre_asks_for_every_tmdb_number_it_stands_for() {
        // Series list science fiction under "Sci-Fi & Fantasy".
        assert_eq!(genre_ids("Science Fiction"), "878|10765");
        assert_eq!(genre_ids("Comedy"), "35");
        assert_eq!(genre_ids("Action"), "28|10759");
        assert_eq!(genre_ids("Nothing like it"), "");
    }

    #[test]
    fn movie_fixture() {
        let d: Details =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-movie.json")).unwrap();
        let t = convert(Kind::Movie, d);
        assert_eq!(
            (t.id, t.imdb.as_deref(), t.runtime),
            (1, Some("tt0000001"), Some(151))
        );
        // Sorted by date, unknown release types dropped, dates cut to days.
        let releases: Vec<_> = t
            .releases
            .iter()
            .map(|r| (r.country.as_str(), r.kind, r.date.as_str()))
            .collect();
        assert_eq!(
            releases,
            vec![
                ("FR", ReleaseKind::Premiere, "2023-05-21"),
                ("FR", ReleaseKind::Theatrical, "2023-08-23"),
                ("US", ReleaseKind::Limited, "2023-10-13"),
                ("US", ReleaseKind::Digital, "2023-12-22"),
            ]
        );
    }

    #[test]
    fn movie_catalog_fields() {
        let d: Details =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-movie.json")).unwrap();
        let t = catalog_title(&convert(Kind::Movie, d));
        assert_eq!(t.kind, TitleKind::Movie);
        assert_eq!(t.year, Some(2023));
        assert_eq!(t.original_name.as_deref(), Some("Film Fixture"));
        assert_eq!(t.poster.as_deref(), Some("/fixture.jpg"));
        assert_eq!(t.genres, ["Drama"]);
        assert_eq!(t.id(ids::IMDB), Some("tt0000001"));
        // A movie and a series may share a TMDB number; the kinds keep them apart.
        assert!(t.id(ids::TMDB_MOVIE).is_some() && t.id(ids::TMDB_TV).is_none());
        assert_eq!(t.releases.len(), 4);
        let roles: Vec<_> = t
            .credits
            .iter()
            .map(|c| (c.name.as_str(), c.cast))
            .collect();
        assert_eq!(roles, [("Ada Actor", true), ("Dee Director", false)]);
        // Trailers and teasers on YouTube alone, and no ID that is not one.
        let videos: Vec<_> = t
            .videos
            .unwrap()
            .into_iter()
            .map(|v| (v.key, v.kind, v.official, v.language))
            .collect();
        assert_eq!(
            videos,
            [
                (
                    "aaaaaaaaaa1".into(),
                    VideoKind::Trailer,
                    true,
                    Some("en".into())
                ),
                ("aaaaaaaaaa2".into(), VideoKind::Teaser, false, None),
            ]
        );
        let d: Details =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-movie.json")).unwrap();
        let title = convert(Kind::Movie, d);
        assert_eq!(title.makers(), ["Dee Director"]);
        assert_eq!(title.cast(), ["Ada Actor"]);
    }

    #[test]
    fn series_fields_and_search() {
        let d: Details =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-tv.json")).unwrap();
        let t = catalog_title(&convert(Kind::Series, d));
        assert_eq!(t.kind, TitleKind::Series);
        assert_eq!(t.network.as_deref(), Some("Fixture Network"));
        assert_eq!(t.seasons, [0, 1, 2]);
        assert_eq!(t.id(ids::TVDB), Some("42"));
        assert!(t.id(ids::TMDB_TV).is_some() && t.id(ids::TMDB_MOVIE).is_none());
        assert_eq!(t.credits[1].role, "Creator");
        let found: Multi =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-multi.json")).unwrap();
        let hits = hits(found);
        assert_eq!(hits.len(), 2, "people are dropped");
        assert_eq!((hits[0].kind, hits[0].year), (Kind::Movie, Some(1968)));
        assert_eq!(hits[1].kind, Kind::Series);
        assert_eq!(hits[1].poster, None);
    }

    #[test]
    fn suggestions_carry_kind_and_genres() {
        let found: Listed =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-trending.json")).unwrap();
        let listed = suggested(found, None);
        assert_eq!(listed.len(), 2, "people are dropped");
        assert_eq!(listed[0].hit.kind, Kind::Movie);
        assert_eq!(listed[0].genres, ["Drama", "Romance"]);
        assert_eq!(listed[1].hit.kind, Kind::Series);
        assert_eq!(
            listed[1].genres,
            ["Science Fiction", "Fantasy", "Mystery"],
            "series genres map to the listed ones, unknown numbers drop"
        );
        // A series' related list has no media type: the kind comes from it.
        let found: Listed = crate::parse(
            NAME,
            br#"{"results": [{"id": 5, "name": "Related Show", "genre_ids": [18]}]}"#,
        )
        .unwrap();
        let related = suggested(found, Some(Kind::Series));
        assert_eq!(related[0].hit.kind, Kind::Series);
        assert_eq!(related[0].hit.name, "Related Show");
    }

    #[test]
    fn season_fixture() {
        let s: Season =
            crate::parse(NAME, include_bytes!("../tests/fixtures/tmdb-season.json")).unwrap();
        assert!(s.episodes.iter().all(|e| e.season_number == 0));
        assert!(s.episodes[1].air_date.is_none());
        let episodes = provider_episodes(s);
        assert!(episodes.iter().all(|e| e.special && e.provider == "tmdb"));
        assert_eq!(episodes[0].date.as_deref(), Some("2010-12-24"));
    }
}
