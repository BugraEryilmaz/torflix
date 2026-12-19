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

/// Movies and series matching `query`.
pub fn search(http: &Http, key: &str, query: &str) -> Result<Vec<Hit>> {
    Tmdb::new(http, key.to_owned()).search_titles(query)
}

/// Popular movies and series of one genre, from the whole catalog: the
/// two lists taken in turn, at most 20.
pub fn browse_genre(http: &Http, key: &str, genre: &str) -> Result<Vec<Hit>> {
    let tmdb = Tmdb::new(http, key.to_owned());
    let movies = tmdb.by_genre(Kind::Movie, genre)?;
    let series = tmdb.by_genre(Kind::Series, genre)?;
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
    hits.truncate(20);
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
