//! What Home needs beyond the library: a profile's favorites and dismissed
//! suggestions, the suggestions TMDB made, and which titles a profile has
//! finished or is part way through.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::catalog::{CatalogTitle, TitleKind, ids};
use torflix_core::policy::follow::Number;
use torflix_core::policy::suggest::Key;
use torflix_core::{ProfileId, WorkId};
use torflix_sync_protocol::MarkKey;

use crate::catalog::{CatalogId, CatalogLink};
use crate::marks::{What, title_kind};
use crate::repo::{Repo, now_ms};

/// A movie or series by its TMDB identity, with what Home shows of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TitleRef {
    pub kind: TitleKind,
    pub tmdb_id: u64,
    pub name: String,
    pub year: Option<i32>,
    pub overview: String,
    /// TMDB image path such as "/abc.jpg".
    pub poster: Option<String>,
    pub genres: Vec<String>,
}

impl TitleRef {
    pub fn key(&self) -> Key {
        (self.kind, self.tmdb_id)
    }

    /// A saved catalog title's identity, if it came from TMDB.
    pub fn of_catalog(title: &CatalogTitle) -> Option<Self> {
        let tmdb_id = title.id(ids::tmdb(title.kind))?.parse().ok()?;
        Some(Self {
            kind: title.kind,
            tmdb_id,
            name: title.name.clone(),
            year: title.year,
            overview: title.overview.clone(),
            poster: title.poster.clone(),
            genres: title.genres.clone(),
        })
    }
}

/// An episode's library title, saved position and duration, in ms.
pub type EpisodeProgress = (WorkId, u64, Option<u64>);

/// A profile's feedback on one title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feedback {
    pub title: TitleRef,
    pub favorite: bool,
    pub dismissed: bool,
    /// When it was put on the watchlist, while it is on it.
    pub watchlist: Option<i64>,
    pub updated_ms: i64,
}

/// One title TMDB suggested for a seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggested {
    /// "popular", or the seed's kind and number such as "movie:603".
    pub seed: String,
    /// Its place in the seed's list, best first from 0.
    pub position: usize,
    pub title: TitleRef,
}

/// The seed name of a title's related list.
pub fn seed_name(key: Key) -> String {
    format!("{}:{}", key.0.as_str(), key.1)
}

/// The title a seed name stands for, `None` for "popular".
pub fn seed_key(seed: &str) -> Option<Key> {
    let (kind, id) = seed.split_once(':')?;
    Some((TitleKind::parse(kind)?, id.parse().ok()?))
}

pub const POPULAR: &str = "popular";

pub(crate) fn genres(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

pub(crate) fn kind(text: &str) -> rusqlite::Result<TitleKind> {
    TitleKind::parse(text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown kind {text}").into(),
        )
    })
}

impl Repo<'_> {
    /// Mark a title a favorite or not, dismissed or not. `None` keeps the
    /// current value. Its details are refreshed from `title`.
    pub fn set_feedback(
        &self,
        profile: ProfileId,
        title: &TitleRef,
        favorite: Option<bool>,
        dismissed: Option<bool>,
    ) -> Result<()> {
        let now = now_ms();
        if let Some(on) = favorite {
            self.share_listed(profile, title.key(), What::Favorite, on, now)?;
        }
        self.put_feedback(profile, title, favorite, dismissed, now)
    }

    /// The same, here alone.
    pub(crate) fn put_feedback(
        &self,
        profile: ProfileId,
        title: &TitleRef,
        favorite: Option<bool>,
        dismissed: Option<bool>,
        at_ms: i64,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO title_feedback (profile_id, kind, tmdb_id, favorite, dismissed, name,
                                         year, poster, genres, updated_ms)
             VALUES (?1, ?2, ?3, ifnull(?4, 0), ifnull(?5, 0), ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT DO UPDATE SET
                 favorite = ifnull(?4, favorite), dismissed = ifnull(?5, dismissed),
                 name = excluded.name, year = excluded.year, poster = excluded.poster,
                 genres = excluded.genres, updated_ms = excluded.updated_ms",
            params![
                profile.0,
                title.kind.as_str(),
                title.tmdb_id as i64,
                favorite,
                dismissed,
                title.name,
                title.year,
                title.poster,
                serde_json::to_string(&title.genres)?,
                at_ms,
            ],
        )?;
        self.forget_empty_feedback(profile, title.key())
    }

    /// Put a title on the watchlist, or take it off. When it was liked stays
    /// what it was.
    pub fn set_watchlist(&self, profile: ProfileId, title: &TitleRef, on: bool) -> Result<()> {
        let now = now_ms();
        self.share_listed(profile, title.key(), What::Watchlist, on, now)?;
        self.put_watchlist(profile, title, on.then_some(now))
    }

    /// The same, here alone, with when it was put there.
    pub(crate) fn put_watchlist(
        &self,
        profile: ProfileId,
        title: &TitleRef,
        put_ms: Option<i64>,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO title_feedback (profile_id, kind, tmdb_id, watchlist_ms, name, year,
                                         poster, genres, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT DO UPDATE SET
                 watchlist_ms = excluded.watchlist_ms, name = excluded.name,
                 year = excluded.year, poster = excluded.poster, genres = excluded.genres",
            params![
                profile.0,
                title.kind.as_str(),
                title.tmdb_id as i64,
                put_ms,
                title.name,
                title.year,
                title.poster,
                serde_json::to_string(&title.genres)?,
                put_ms.unwrap_or_default(),
            ],
        )?;
        self.forget_empty_feedback(profile, title.key())
    }

    /// Drop what is remembered of a title once nothing is marked on it.
    pub(crate) fn forget_empty_feedback(&self, profile: ProfileId, title: Key) -> Result<()> {
        self.tx.execute(
            "DELETE FROM title_feedback WHERE profile_id = ?1 AND kind = ?2 AND tmdb_id = ?3
                 AND favorite = 0 AND dismissed = 0 AND watchlist_ms IS NULL",
            params![profile.0, title.0.as_str(), title.1 as i64],
        )?;
        Ok(())
    }

    /// When the profile last finished each title it finished one of.
    fn finished_at(&self, profile: ProfileId) -> Result<HashMap<Key, i64>> {
        let mut identity = self.tx.prepare_cached(
            "SELECT c.kind, i.value FROM catalog_titles c JOIN catalog_ids i ON i.title_id = c.id
                 AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie' ELSE 'tmdb-tv' END
             WHERE c.id = ?1",
        )?;
        let mut finished = HashMap::new();
        for (catalog, at) in self.finished_titles(profile)? {
            let key = identity
                .query_row([catalog], |r| {
                    Ok((kind(&r.get::<_, String>(0)?)?, r.get::<_, String>(1)?))
                })
                .optional()?;
            if let Some((kind, id)) = key
                && let Ok(id) = id.parse()
            {
                finished.insert((kind, id), at);
            }
        }
        // Finished on another device, with nothing here that plays it.
        let mut query = self.tx.prepare_cached(
            "SELECT v.key, v.activity_ms FROM sync_versions v
             JOIN sync_links l ON l.profile_id = v.profile_id
             WHERE v.profile_id = ?1 AND l.reviewing = 0 AND v.watched = 1
                 AND v.applied_revision IS NULL",
        )?;
        let rows = query.query_map([profile.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (key, at) = row?;
            if let Some(key) = MarkKey::parse(&key) {
                let last = finished.entry((title_kind(&key), key.tmdb)).or_insert(at);
                *last = at.max(*last);
            }
        }
        Ok(finished)
    }

    /// What the profile marked titles as, most recent first. A title is off
    /// the watchlist once it, or an episode of it, was watched since it was
    /// put there: from then on it is in Up Next, or done with.
    pub fn feedback(&self, profile: ProfileId) -> Result<Vec<Feedback>> {
        let finished = self.finished_at(profile)?;
        let mut query = self.tx.prepare_cached(
            "SELECT kind, tmdb_id, name, year, poster, genres, favorite, dismissed, updated_ms,
                    watchlist_ms
             FROM title_feedback WHERE profile_id = ?1
             ORDER BY updated_ms DESC, tmdb_id",
        )?;
        let rows = query.query_map([profile.0], |r| {
            let title = TitleRef {
                kind: kind(&r.get::<_, String>(0)?)?,
                tmdb_id: r.get::<_, i64>(1)? as u64,
                name: r.get(2)?,
                year: r.get(3)?,
                overview: String::new(),
                poster: r.get(4)?,
                genres: genres(&r.get::<_, String>(5)?),
            };
            let watched = finished.get(&title.key()).copied();
            Ok(Feedback {
                favorite: r.get(6)?,
                dismissed: r.get(7)?,
                updated_ms: r.get(8)?,
                watchlist: r
                    .get::<_, Option<i64>>(9)?
                    .filter(|put| watched.is_none_or(|at| at < *put)),
                title,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace a seed's suggestions.
    pub fn save_suggestions(&self, seed: &str, titles: &[TitleRef]) -> Result<()> {
        self.tx
            .execute("DELETE FROM suggestions WHERE seed = ?1", [seed])?;
        let mut insert = self.tx.prepare_cached(
            "INSERT OR IGNORE INTO suggestions (seed, position, kind, tmdb_id, name, year,
                                                overview, poster, genres)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for (position, t) in titles.iter().enumerate() {
            insert.execute(params![
                seed,
                position as i64,
                t.kind.as_str(),
                t.tmdb_id as i64,
                t.name,
                t.year,
                t.overview,
                t.poster,
                serde_json::to_string(&t.genres)?,
            ])?;
        }
        self.tx.execute(
            "INSERT INTO suggestion_seeds (seed, fetched_ms) VALUES (?1, ?2)
             ON CONFLICT DO UPDATE SET fetched_ms = excluded.fetched_ms",
            params![seed, now_ms()],
        )?;
        Ok(())
    }

    /// When a seed's suggestions were last fetched.
    pub fn suggestions_fetched(&self, seed: &str) -> Result<Option<i64>> {
        Ok(self
            .tx
            .query_row(
                "SELECT fetched_ms FROM suggestion_seeds WHERE seed = ?1",
                [seed],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// When any seed's suggestions were last fetched, or 0.
    pub fn suggestions_changed(&self) -> Result<i64> {
        Ok(self.tx.query_row(
            "SELECT ifnull(max(fetched_ms), 0) FROM suggestion_seeds",
            [],
            |r| r.get(0),
        )?)
    }

    /// Every saved suggestion of `seeds`.
    pub fn suggestions(&self, seeds: &[String]) -> Result<Vec<Suggested>> {
        let mut query = self.tx.prepare_cached(
            "SELECT seed, position, kind, tmdb_id, name, year, overview, poster, genres
             FROM suggestions WHERE seed = ?1 ORDER BY position",
        )?;
        let row = |r: &Row| {
            Ok(Suggested {
                seed: r.get(0)?,
                position: r.get::<_, i64>(1)? as usize,
                title: TitleRef {
                    kind: kind(&r.get::<_, String>(2)?)?,
                    tmdb_id: r.get::<_, i64>(3)? as u64,
                    name: r.get(4)?,
                    year: r.get(5)?,
                    overview: r.get(6)?,
                    poster: r.get(7)?,
                    genres: genres(&r.get::<_, String>(8)?),
                },
            })
        };
        let mut all = Vec::new();
        for seed in seeds {
            for found in query.query_map([seed], row)? {
                all.push(found?);
            }
        }
        Ok(all)
    }

    /// Catalog titles the profile finished: a watched movie, or a series
    /// with a watched episode, with when it last finished one.
    pub fn finished_titles(&self, profile: ProfileId) -> Result<Vec<(CatalogId, i64)>> {
        let mut query = self.tx.prepare_cached(
            "SELECT catalog_id, max(at) FROM (
                 SELECT w.catalog_id, ifnull(p.watched_ms, ifnull(p.last_played_ms, 0)) AS at
                 FROM progress p JOIN works w ON w.id = p.work_id
                 WHERE p.profile_id = ?1 AND p.watched = 1 AND w.catalog_id IS NOT NULL
                 UNION ALL
                 SELECT catalog_id, marked_ms FROM episode_marks
                 WHERE profile_id = ?1 AND watched = 1)
             GROUP BY catalog_id ORDER BY max(at) DESC, catalog_id",
        )?;
        Ok(query
            .query_map([profile.0], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Series the profile has started, by playback or marks, most recently
    /// played first.
    pub fn started_series(&self, profile: ProfileId) -> Result<Vec<CatalogId>> {
        let mut query = self.tx.prepare_cached(
            "SELECT id FROM (
                 SELECT w.catalog_id AS id, max(ifnull(p.last_played_ms, 0)) AS at
                 FROM progress p JOIN works w ON w.id = p.work_id
                 WHERE p.profile_id = ?1 AND w.season IS NOT NULL
                     AND (p.watched = 1 OR p.position_ms > 0)
                 GROUP BY w.catalog_id
                 UNION ALL
                 SELECT catalog_id, max(marked_ms) FROM episode_marks
                 WHERE profile_id = ?1 AND watched = 1 GROUP BY catalog_id)
             GROUP BY id ORDER BY max(at) DESC, id",
        )?;
        Ok(query
            .query_map([profile.0], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Each episode of a series the profile has a library title with: its
    /// work, saved position and duration.
    pub fn episode_progress(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
    ) -> Result<HashMap<Number, EpisodeProgress>> {
        let mut query = self.tx.prepare_cached(
            "SELECT w.season, w.episode, w.id, ifnull(p.position_ms, 0), p.duration_ms
             FROM works w LEFT JOIN progress p ON p.work_id = w.id AND p.profile_id = ?1
             WHERE w.catalog_id = ?2 AND w.season IS NOT NULL AND w.episode IS NOT NULL",
        )?;
        let rows = query.query_map(params![profile.0, catalog], |r| {
            Ok((
                (r.get(0)?, r.get(1)?),
                (
                    WorkId(r.get(2)?),
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, Option<i64>>(4)?.map(|d| d as u64),
                ),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The catalog title and episode of every work linked to one. A title
    /// without a TMDB ID has `tmdb_id` 0.
    pub fn work_titles(&self) -> Result<HashMap<WorkId, (CatalogLink, TitleRef)>> {
        self.titles_of("", [])
    }

    /// The same of one work.
    pub fn work_title(&self, work: WorkId) -> Result<Option<(CatalogLink, TitleRef)>> {
        let mut found = self.titles_of("WHERE w.id = ?1", [work.0])?;
        Ok(found.remove(&work))
    }

    fn titles_of(
        &self,
        which: &str,
        params: impl rusqlite::Params,
    ) -> Result<HashMap<WorkId, (CatalogLink, TitleRef)>> {
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT w.id, w.catalog_id, w.season, w.episode, c.kind, i.value, c.name, c.year,
                    c.overview, c.poster, c.genres
             FROM works w JOIN catalog_titles c ON c.id = w.catalog_id
             LEFT JOIN catalog_ids i ON i.title_id = c.id
                 AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie' ELSE 'tmdb-tv' END
             {which}"
        ))?;
        let rows = query.query_map(params, |r| {
            let season: Option<u32> = r.get(2)?;
            let episode: Option<u32> = r.get(3)?;
            let kind: String = r.get(4)?;
            let tmdb: Option<String> = r.get(5)?;
            let genres: String = r.get(10)?;
            Ok((
                WorkId(r.get(0)?),
                (
                    CatalogLink {
                        id: r.get(1)?,
                        episode: season.zip(episode),
                    },
                    TitleRef {
                        kind: if kind == "movie" {
                            TitleKind::Movie
                        } else {
                            TitleKind::Series
                        },
                        tmdb_id: tmdb.and_then(|t| t.parse().ok()).unwrap_or(0),
                        name: r.get(6)?,
                        year: r.get(7)?,
                        overview: r.get(8)?,
                        poster: r.get::<_, Option<String>>(9)?.filter(|p| !p.is_empty()),
                        genres: serde_json::from_str(&genres).unwrap_or_default(),
                    },
                ),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The profile has played, marked, followed or liked something.
    pub fn has_history(&self, profile: ProfileId) -> Result<bool> {
        Ok(self.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM progress WHERE profile_id = ?1
                                AND (last_played_ms IS NOT NULL OR watched = 1))
                 OR EXISTS (SELECT 1 FROM follows WHERE profile_id = ?1)
                 OR EXISTS (SELECT 1 FROM episode_marks WHERE profile_id = ?1)
                 OR EXISTS (SELECT 1 FROM title_feedback WHERE profile_id = ?1)
                 OR EXISTS (SELECT 1 FROM title_marks WHERE profile_id = ?1 AND value > 0)",
            [profile.0],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId};

    use super::*;
    use crate::Db;
    use crate::catalog::CatalogLink;

    fn title(kind: TitleKind, id: u64, name: &str) -> TitleRef {
        TitleRef {
            kind,
            tmdb_id: id,
            name: name.into(),
            year: Some(2020),
            overview: String::new(),
            poster: Some(format!("/{id}.jpg")),
            genres: vec!["Drama".into()],
        }
    }

    fn series(name: &str, tmdb: &str) -> (CatalogTitle, Vec<CatalogEpisode>) {
        let episode = |season, number| CatalogEpisode {
            season,
            number: Some(number),
            name: String::new(),
            date: Some("2020-01-01".into()),
            stamp_ms: None,
            special: false,
            providers: Vec::new(),
            conflict: None,
            released: None,
        };
        (
            CatalogTitle {
                kind: TitleKind::Series,
                name: name.into(),
                original_name: None,
                year: Some(2020),
                original_language: None,
                overview: String::new(),
                runtime: None,
                status: String::new(),
                genres: vec!["Drama".into()],
                poster: Some("/s.jpg".into()),
                ids: vec![ExternalId::new(ids::TMDB_TV, tmdb)],
                releases: Vec::new(),
                credits: Vec::new(),
                seasons: vec![1],
                network: None,
                timezone: None,
                videos: None,
            },
            vec![episode(1, 1), episode(1, 2)],
        )
    }

    #[test]
    fn feedback_is_per_profile_and_forgets_cleared_rows() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let bo = r.create_profile("Bo")?.id;
            assert!(!r.has_history(ada)?);
            let film = title(TitleKind::Movie, 603, "The Film");
            r.set_feedback(ada, &film, Some(true), None)?;
            r.set_feedback(bo, &film, None, Some(true))?;
            let ada_rows = r.feedback(ada)?;
            assert_eq!(ada_rows.len(), 1);
            assert!(ada_rows[0].favorite && !ada_rows[0].dismissed);
            assert_eq!(ada_rows[0].title.poster.as_deref(), Some("/603.jpg"));
            assert!(r.feedback(bo)?[0].dismissed);
            assert!(r.has_history(ada)?);
            // Dismissing keeps the favorite, clearing both forgets it.
            r.set_feedback(ada, &film, None, Some(true))?;
            let row = &r.feedback(ada)?[0];
            assert!(row.favorite && row.dismissed);
            r.set_feedback(ada, &film, Some(false), Some(false))?;
            assert!(r.feedback(ada)?.is_empty());
            // The watchlist is a mark of its own.
            r.set_watchlist(ada, &film, true)?;
            let row = &r.feedback(ada)?[0];
            assert!(row.watchlist.is_some() && !row.favorite && !row.dismissed);
            r.set_feedback(ada, &film, Some(true), None)?;
            r.set_watchlist(ada, &film, false)?;
            let row = &r.feedback(ada)?[0];
            assert!(row.watchlist.is_none() && row.favorite);
            r.set_feedback(ada, &film, Some(false), None)?;
            assert!(r.feedback(ada)?.is_empty());
            // A series with the same number is another title.
            r.set_feedback(bo, &title(TitleKind::Series, 603, "Show"), Some(true), None)?;
            assert_eq!(r.feedback(bo)?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    /// A series leaves the watchlist once an episode is watched, and not for
    /// one watched before it was put there.
    #[test]
    fn a_watched_title_leaves_the_watchlist() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let (show, episodes) = series("Coastline", "77");
            let coastline = r.save_catalog(&show, &episodes)?;
            let title = title(TitleKind::Series, 77, "Coastline");
            let listed = |r: &Repo| -> Result<bool> {
                Ok(r.feedback(ada)?.iter().any(|f| f.watchlist.is_some()))
            };
            let marked = |r: &Repo, at: i64| {
                r.tx.execute("UPDATE episode_marks SET marked_ms = ?1", [at])
            };
            r.mark_episodes(ada, coastline, &[(1, 1)], true)?;
            marked(r, now_ms() - 1_000)?;
            r.set_watchlist(ada, &title, true)?;
            assert!(listed(r)?, "watched before");
            r.mark_episodes(ada, coastline, &[(1, 2)], true)?;
            marked(r, now_ms() + 1_000)?;
            assert!(!listed(r)?, "an episode was watched since");
            // Watched by mistake: it is back.
            r.mark_episodes(ada, coastline, &[(1, 1), (1, 2)], false)?;
            assert!(listed(r)?);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn suggestions_replace_per_seed_and_remember_when() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let seed = seed_name((TitleKind::Movie, 603));
            assert_eq!(seed, "movie:603");
            assert_eq!(seed_key(&seed), Some((TitleKind::Movie, 603)));
            assert_eq!(seed_key(POPULAR), None);
            assert_eq!(r.suggestions_fetched(&seed)?, None);
            r.save_suggestions(
                &seed,
                &[
                    title(TitleKind::Movie, 1, "One"),
                    title(TitleKind::Series, 2, "Two"),
                ],
            )?;
            r.save_suggestions(POPULAR, &[title(TitleKind::Movie, 1, "One")])?;
            assert!(r.suggestions_fetched(&seed)?.is_some());
            r.save_suggestions(&seed, &[title(TitleKind::Movie, 3, "Three")])?;
            let all = r.suggestions(&[seed.clone(), POPULAR.into()])?;
            let names: Vec<(&str, usize, &str)> = all
                .iter()
                .map(|s| (s.seed.as_str(), s.position, s.title.name.as_str()))
                .collect();
            assert_eq!(names, [("movie:603", 0, "Three"), ("popular", 0, "One")]);
            assert_eq!(all[0].title.genres, ["Drama"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn finished_and_started_series_come_from_history_and_marks() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let (show, episodes) = series("Coastline", "77");
            let coastline = r.save_catalog(&show, &episodes)?;
            let (other, episodes) = series("Harbour", "78");
            let harbour = r.save_catalog(&other, &episodes)?;
            assert!(r.started_series(ada)?.is_empty());
            r.mark_episodes(ada, harbour, &[(1, 1)], true)?;
            assert_eq!(r.finished_titles(ada)?[0].0, harbour);
            assert_eq!(r.started_series(ada)?, [harbour]);
            // A library episode part way through starts a series.
            let link = CatalogLink {
                id: coastline,
                episode: Some((1, 2)),
            };
            let work = r.add_local_file(std::path::Path::new("/c/Coastline.S01E02.mkv"), 1)?;
            r.link_work(work.id, &link, "Coastline S1 E2")?;
            let revision = r.start_playback(ada, work.id)?.revision;
            let checkpoint = torflix_core::policy::watch::Checkpoint {
                position_ms: 60_000,
                duration_ms: Some(600_000),
                completed: false,
                reason: torflix_core::policy::watch::Reason::Interval,
            };
            r.checkpoint(ada, work.id, revision, &checkpoint)?;
            let started = r.started_series(ada)?;
            assert_eq!(started.len(), 2);
            assert!(started.contains(&coastline));
            let progress = r.episode_progress(ada, coastline)?;
            assert_eq!(progress[&(1, 2)], (work.id, 60_000, Some(600_000)));
            let titles = r.work_titles()?;
            assert_eq!(r.work_title(work.id)?.as_ref(), titles.get(&work.id));
            assert_eq!(r.work_title(WorkId(9999))?, None);
            let (_, title) = &titles[&work.id];
            assert_eq!(title.poster.as_deref(), Some("/s.jpg"));
            assert_eq!(
                r.finished_titles(ada)?.len(),
                1,
                "unfinished is not finished"
            );
            Ok(())
        })
        .unwrap();
    }
}
