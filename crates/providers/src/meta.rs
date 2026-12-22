//! Catalog lookup: a movie or series from TMDB, with a series' schedule
//! cross-checked against TVmaze. TVmaze is optional: when it fails or does
//! not know the show, TMDB's episode list stands alone.
use torflix_core::catalog::{
    CatalogEpisode, CatalogTitle, ExternalId, ProviderEpisode, TitleKind, ids, merge_episodes,
};

use crate::tmdb::{self, Hit, Tmdb};
use crate::tvmaze::Tvmaze;
use crate::{Http, Kind, Result};

/// TMDB season requests per lookup, at most.
const SEASONS_MAX: usize = 40;

/// One page of titles. TMDB answers a page in several lists: what came is
/// kept when one of them did not.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// A list did not come, so there may be titles this page lacks: asked
    /// again, it may have them.
    pub partial: bool,
}

impl From<Vec<Hit>> for Found {
    fn from(hits: Vec<Hit>) -> Self {
        Self {
            hits,
            partial: false,
        }
    }
}

impl Found {
    /// What `lists` brought, put together by `merge`. Nothing at all from
    /// lists of which one failed is that failure, not an empty page.
    fn of<const N: usize>(
        lists: [Result<Vec<Hit>>; N],
        merge: impl FnOnce([Vec<Hit>; N]) -> Vec<Hit>,
    ) -> Result<Self> {
        let mut failed = None;
        let lists = lists.map(|list| {
            list.unwrap_or_else(|e| {
                failed.get_or_insert(e);
                Vec::new()
            })
        });
        let hits = merge(lists);
        match failed {
            Some(e) if hits.is_empty() => Err(e),
            failed => Ok(Self {
                hits,
                partial: failed.is_some(),
            }),
        }
    }
}

/// Movies and series matching `query`: TMDB's mixed list first, in its
/// order, then the movies and the series it left out, so narrowing to one
/// kind still finds what the mixed list's 20 had no room for. The three
/// are asked at once, and what came is kept when one of them fails. `page`
/// counts from 1; one with nothing in it is past the last.
pub fn search(http: &Http, key: &str, query: &str, kind: Option<Kind>, page: u32) -> Result<Found> {
    let tmdb = Tmdb::new(http, key.to_owned());
    if let Some(kind) = kind {
        return tmdb.search_kind(kind, query, page).map(Found::from);
    }
    let lists = std::thread::scope(|scope| {
        let movies = scope.spawn(|| tmdb.search_kind(Kind::Movie, query, page));
        let series = scope.spawn(|| tmdb.search_kind(Kind::Series, query, page));
        let mixed = tmdb.search_titles(query, page);
        [
            mixed,
            movies.join().unwrap_or_else(|_| Ok(Vec::new())),
            series.join().unwrap_or_else(|_| Ok(Vec::new())),
        ]
    });
    Found::of(lists, |[mixed, movies, series]| {
        merge_hits(mixed, movies, series)
    })
}

/// `first` as it is, then the hits of `more` and `others` it lacks.
fn merge_hits(first: Vec<Hit>, more: Vec<Hit>, others: Vec<Hit>) -> Vec<Hit> {
    let mut hits = first;
    for hit in more.into_iter().chain(others) {
        if !hits.iter().any(|h| h.id == hit.id && h.kind == hit.kind) {
            hits.push(hit);
        }
    }
    hits
}

/// Popular movies and series of one genre, or only `kind` of them, from the
/// whole catalog: the two lists taken in turn, or the one that came. `page`
/// counts from 1; one with nothing in it is past the last.
pub fn browse_genre(
    http: &Http,
    key: &str,
    genre: &str,
    kind: Option<Kind>,
    page: u32,
) -> Result<Found> {
    let tmdb = Tmdb::new(http, key.to_owned());
    let of = |wanted: Kind| match kind.is_none_or(|kind| kind == wanted) {
        true => tmdb
            .by_genre(wanted, genre, page)
            .map(|found| found.into_iter().map(|s| s.hit).collect()),
        false => Ok(Vec::new()),
    };
    Found::of([of(Kind::Movie), of(Kind::Series)], |[movies, series]| {
        in_turn(movies, series)
    })
}

/// The first of each, the second of each, and so on.
fn in_turn(movies: Vec<Hit>, series: Vec<Hit>) -> Vec<Hit> {
    let mut movies = movies.into_iter();
    let mut series = series.into_iter();
    let mut hits = Vec::new();
    loop {
        let (a, b) = (movies.next(), series.next());
        if a.is_none() && b.is_none() {
            break;
        }
        hits.extend(a.into_iter().chain(b));
    }
    hits
}

/// What each episode of a series' season is about, and its length.
pub fn season_notes(
    http: &Http,
    key: &str,
    tmdb_id: u64,
    season: u32,
) -> Result<Vec<tmdb::EpisodeNote>> {
    Tmdb::new(http, key.to_owned()).season_notes(tmdb_id, season)
}

/// Titles related to a saved movie or series, best first.
pub fn related(
    http: &Http,
    key: &str,
    kind: TitleKind,
    tmdb_id: u64,
) -> Result<Vec<tmdb::Suggested>> {
    let kind = match kind {
        TitleKind::Movie => Kind::Movie,
        TitleKind::Series => Kind::Series,
    };
    Tmdb::new(http, key.to_owned()).recommendations(kind, tmdb_id)
}

/// Movies and series popular this week.
pub fn popular(http: &Http, key: &str) -> Result<Vec<tmdb::Suggested>> {
    Tmdb::new(http, key.to_owned()).trending()
}

/// A title and, for a series, its episodes merged across providers.
pub fn lookup(
    http: &Http,
    key: &str,
    kind: TitleKind,
    tmdb_id: u64,
) -> Result<(CatalogTitle, Vec<CatalogEpisode>)> {
    let tmdb = Tmdb::new(http, key.to_owned());
    let kind = match kind {
        TitleKind::Movie => Kind::Movie,
        TitleKind::Series => Kind::Series,
    };
    let details = tmdb.details(kind, tmdb_id)?;
    let mut title = tmdb::catalog_title(&details);
    if kind == Kind::Movie {
        return Ok((title, Vec::new()));
    }
    let tvmaze = Tvmaze::new(http);
    let mut scheduled: Vec<ProviderEpisode> = Vec::new();
    match tvmaze.lookup(details.imdb.as_deref(), details.tvdb) {
        Ok(Some(show)) => {
            title
                .ids
                .push(ExternalId::new(ids::TVMAZE, show.id.to_string()));
            let channel = show.channel();
            if title.network.is_none() && !channel.is_empty() {
                title.network = Some(channel);
            }
            title.timezone = show.timezone().map(str::to_owned);
            match tvmaze.provider_episodes(show.id) {
                Ok(episodes) => scheduled = episodes,
                Err(e) => log::warn!("TVmaze episodes unavailable: {e}"),
            }
        }
        Ok(None) => log::info!("TVmaze does not list this show"),
        Err(e) => log::warn!("TVmaze lookup failed: {e}"),
    }
    let mut listed = Vec::new();
    for &season in details.seasons.iter().take(SEASONS_MAX) {
        listed.extend(tmdb.season_episodes(tmdb_id, season)?);
    }
    Ok((title, merge_episodes(&[scheduled, listed])))
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn hit(id: u64, kind: Kind) -> Hit {
        Hit {
            id,
            kind,
            name: format!("{id}"),
            year: None,
            overview: String::new(),
            poster: None,
        }
    }

    #[test]
    fn a_search_keeps_the_mixed_order_and_adds_what_it_left_out() {
        let mixed = vec![hit(1, Kind::Series), hit(2, Kind::Movie)];
        let movies = vec![hit(2, Kind::Movie), hit(3, Kind::Movie)];
        let series = vec![hit(1, Kind::Series), hit(3, Kind::Series)];
        let merged = merge_hits(mixed, movies, series);
        let ids: Vec<_> = merged.iter().map(|h| (h.id, h.kind)).collect();
        assert_eq!(
            ids,
            vec![
                (1, Kind::Series),
                (2, Kind::Movie),
                (3, Kind::Movie),
                (3, Kind::Series)
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: u64, kind: Kind) -> Hit {
        Hit {
            id,
            kind,
            name: String::new(),
            year: None,
            overview: String::new(),
            poster: None,
        }
    }

    fn down() -> crate::Error {
        crate::Error {
            provider: "tmdb",
            failure: crate::Failure::Unauthorized,
            body: String::new(),
        }
    }

    #[test]
    fn what_came_is_kept_when_another_list_did_not() {
        let movies = || vec![hit(1, Kind::Movie), hit(2, Kind::Movie)];
        let series = || vec![hit(1, Kind::Series)];
        let merged = |lists| Found::of(lists, |[a, b, c]| merge_hits(a, b, c));
        // The mixed list failed: the lists of each kind stand in for it.
        let found = merged([Err(down()), Ok(movies()), Ok(series())]).unwrap();
        assert_eq!((found.hits.len(), found.partial), (3, true));
        let found = merged([Ok(movies()), Ok(movies()), Err(down())]).unwrap();
        assert_eq!((found.hits.len(), found.partial), (2, true));
        let found = merged([Ok(movies()), Ok(movies()), Ok(series())]).unwrap();
        assert_eq!((found.hits.len(), found.partial), (3, false));
        // Nothing came of what answered: that is no end of the list.
        assert!(merged([Ok(Vec::new()), Ok(Vec::new()), Err(down())]).is_err());
        assert!(merged([Ok(Vec::new()), Ok(Vec::new()), Ok(Vec::new())]).is_ok());
        let turns = in_turn(movies(), series());
        assert_eq!(
            turns.iter().map(|h| (h.id, h.kind)).collect::<Vec<_>>(),
            [(1, Kind::Movie), (1, Kind::Series), (2, Kind::Movie)]
        );
    }
}
