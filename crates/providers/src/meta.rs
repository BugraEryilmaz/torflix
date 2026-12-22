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

/// Movies and series matching `query`: TMDB's mixed list first, in its
/// order, then the movies and the series it left out, so narrowing to one
/// kind still finds what the mixed list's 20 had no room for. The three
/// are asked at once; the kinds' lists are a bonus, and a failure of one
/// of them leaves the mixed list as it is. `page` counts from 1; one with
/// nothing in it is past the last.
pub fn search(
    http: &Http,
    key: &str,
    query: &str,
    kind: Option<Kind>,
    page: u32,
) -> Result<Vec<Hit>> {
    let tmdb = Tmdb::new(http, key.to_owned());
    if let Some(kind) = kind {
        return tmdb.search_kind(kind, query, page);
    }
    let (mixed, movies, series) = std::thread::scope(|scope| {
        let movies = scope.spawn(|| tmdb.search_kind(Kind::Movie, query, page));
        let series = scope.spawn(|| tmdb.search_kind(Kind::Series, query, page));
        let mixed = tmdb.search_titles(query, page);
        (
            mixed,
            movies.join().unwrap_or_else(|_| Ok(Vec::new())),
            series.join().unwrap_or_else(|_| Ok(Vec::new())),
        )
    });
    Ok(merge_hits(
        mixed?,
        movies.unwrap_or_default(),
        series.unwrap_or_default(),
    ))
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
/// whole catalog: the two lists taken in turn. `page` counts from 1; one
/// with nothing in it is past the last.
pub fn browse_genre(
    http: &Http,
    key: &str,
    genre: &str,
    kind: Option<Kind>,
    page: u32,
) -> Result<Vec<Hit>> {
    let tmdb = Tmdb::new(http, key.to_owned());
    let of = |wanted: Kind| match kind.is_none_or(|kind| kind == wanted) {
        true => tmdb.by_genre(wanted, genre, page),
        false => Ok(Vec::new()),
    };
    let (movies, series) = (of(Kind::Movie)?, of(Kind::Series)?);
    let mut movies = movies.into_iter();
    let mut series = series.into_iter();
    let mut hits = Vec::new();
    loop {
        let (a, b) = (movies.next(), series.next());
        if a.is_none() && b.is_none() {
            break;
        }
        hits.extend(a.into_iter().chain(b).map(|s| s.hit));
    }
    Ok(hits)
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
