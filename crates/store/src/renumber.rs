//! Keeping what is known of each episode with it when a refresh numbers a
//! series otherwise: its season 9 becomes season 8 because TVmaze and TMDB
//! split it into seasons differently, and the new season 9 is another one.
//! Watched marks, ratings, library titles, downloads asked for, found
//! sources and notifications are all kept by number, so all of them move.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::Result;
use rusqlite::params;
use torflix_core::catalog::{CatalogEpisode, ids, release_numbers};
use torflix_core::policy::follow::{Number, regular};
use torflix_core::policy::numbering::{Listed, renumbered};
use torflix_core::{ProfileId, WorkId};

use crate::catalog::CatalogId;
use crate::repo::{Repo, now_ms};
use crate::sync::EpisodeState;

/// Added to a season while its rows wait to be moved, so that episodes
/// trading places never meet.
const ASIDE: u32 = 1_000_000;

/// The new number of each episode a series had, and the episodes it had
/// under no number.
#[derive(Debug)]
pub(crate) struct Moves {
    to: BTreeMap<Number, Number>,
    /// Episodes the old list hid behind others, each with the ones it had
    /// that come right before and after.
    hidden: Vec<(Number, Number, Number)>,
}

impl Moves {
    /// The number an episode has now. `None` when it is no longer listed: its
    /// old number is, or will be, another episode's. Specials keep theirs.
    fn get(&self, number: Number) -> Option<Number> {
        if number.0 == 0 {
            return Some(number);
        }
        self.to.get(&number).copied()
    }
}

/// What a profile had of a series before it was numbered otherwise.
struct Before {
    profile: ProfileId,
    watched: HashSet<Number>,
    shared: Vec<EpisodeState>,
}

/// Everything [`Repo::apply_moves`] needs from before the new list is saved.
pub(crate) struct Renumbering {
    moves: Moves,
    /// The number the schedule had for each episode, by its new one.
    scheduled: HashMap<Number, Number>,
    before: Vec<Before>,
}

impl Repo<'_> {
    /// How saving `episodes` numbers the series otherwise than the list saved
    /// now, if it does, with what each profile has of it. Only episodes
    /// numbered by the schedule move: TMDB's keep their numbers.
    pub(crate) fn renumbering(
        &self,
        catalog: CatalogId,
        episodes: &[CatalogEpisode],
    ) -> Result<Option<Renumbering>> {
        let Some(saved) = self.catalog_as_given(catalog)? else {
            return Ok(None);
        };
        let of = |e: &CatalogEpisode| Some((e.season, e.number?));
        let old = regular(&saved.episodes);
        let new = regular(episodes);
        let (scheduled, own): (Vec<&CatalogEpisode>, Vec<_>) = old
            .iter()
            .partition(|e| e.providers.first().is_some_and(|p| p == ids::TVMAZE));
        let moved: BTreeMap<Number, Number> = if new.iter().any(|e| e.released.is_some()) {
            // The new list says which episode of the schedule each one is.
            let known: HashMap<Number, Number> = new
                .iter()
                .filter(|e| e.providers.iter().any(|p| p == ids::TVMAZE))
                .filter_map(|e| Some((e.release_number()?, of(e)?)))
                .collect();
            scheduled
                .iter()
                .filter_map(|e| of(e))
                .filter_map(|n| Some((n, *known.get(&n)?)))
                .collect()
        } else {
            // The schedule was not there to ask, or agrees with TMDB by now.
            let listed = |list: &[&CatalogEpisode]| -> Vec<(Number, Option<String>)> {
                list.iter()
                    .filter_map(|e| Some((of(e)?, e.date.clone())))
                    .collect()
            };
            let (from, to) = (listed(&scheduled), listed(&new));
            fn refs(list: &[(Number, Option<String>)]) -> Vec<Listed<'_>> {
                list.iter().map(|(n, d)| (*n, d.as_deref())).collect()
            }
            match renumbered(&refs(&from), &refs(&to)) {
                Some(moved) => moved,
                None => return Ok(None),
            }
        };
        if scheduled.is_empty() || moved.iter().all(|(old, new)| old == new) {
            return Ok(None);
        }
        let scheduled = moved.iter().map(|(old, new)| (*new, *old)).collect();
        let numbers: Vec<Number> = new.iter().filter_map(|e| of(e)).collect();
        let mut to = moved;
        // An episode only TMDB had was numbered by TMDB already.
        for number in own.into_iter().filter_map(of) {
            if numbers.contains(&number) {
                to.insert(number, number);
            }
        }
        let had: HashSet<Number> = to.values().copied().collect();
        let mut hidden = Vec::new();
        for (at, number) in numbers.iter().enumerate() {
            if had.contains(number) {
                continue;
            }
            let before = numbers[..at].iter().rev().find(|n| had.contains(n));
            let after = numbers[at..].iter().find(|n| had.contains(n));
            if let (Some(before), Some(after)) = (before, after) {
                hidden.push((*number, *before, *after));
            }
        }

        let every: BTreeSet<Number> = old
            .iter()
            .filter_map(|e| of(e))
            .chain(numbers.iter().copied())
            .collect();
        let mut before = Vec::new();
        for profile in self.profiles()? {
            before.push(Before {
                profile: profile.id,
                watched: self.watched_episodes(profile.id, catalog)?,
                shared: self.episode_states(profile.id, catalog, &every)?,
            });
        }
        Ok(Some(Renumbering {
            moves: Moves { to, hidden },
            scheduled,
            before,
        }))
    }

    /// The numbers releases carry, kept while the schedule does not answer:
    /// `episodes` then have none, and a new season would be searched for by
    /// the number of an earlier one's releases.
    pub(crate) fn kept_releases(
        &self,
        catalog: CatalogId,
        episodes: &[CatalogEpisode],
        change: Option<&Renumbering>,
    ) -> Result<HashMap<Number, Number>> {
        let from_schedule = |e: &CatalogEpisode| e.providers.iter().any(|p| p == ids::TVMAZE);
        if episodes.iter().any(from_schedule) {
            return Ok(HashMap::new());
        }
        let known = match change {
            Some(change) => change.scheduled.clone(),
            None => self
                .catalog(catalog)?
                .map(|saved| {
                    regular(&saved.episodes)
                        .into_iter()
                        .filter(|e| e.released.is_some() || from_schedule(e))
                        .filter_map(|e| Some(((e.season, e.number?), e.release_number()?)))
                        .collect()
                })
                .unwrap_or_default(),
        };
        Ok(release_numbers(episodes, &known))
    }

    /// Move everything kept by an episode's number to its new one. What
    /// belongs to an episode no longer listed goes, or it would count for
    /// the next one given that number; its library title stays, unmatched.
    pub(crate) fn apply_moves(&self, catalog: CatalogId, change: &Renumbering) -> Result<()> {
        let moves = &change.moves;
        for (table, id, number) in [
            ("episode_marks", "catalog_id", "number"),
            ("episode_finds", "catalog_id", "number"),
            ("wanted_downloads", "catalog_id", "episode"),
            ("works", "catalog_id", "episode"),
        ] {
            self.tx.execute(
                &format!(
                    "UPDATE {table} SET season = season + {ASIDE} WHERE {id} = ?1 AND season > 0"
                ),
                [catalog],
            )?;
            for (old, new) in &moves.to {
                // Two may be one episode now: the earlier number's stays, and
                // what the other said is put back below.
                self.tx.execute(
                    &format!(
                        "UPDATE OR IGNORE {table} SET season = ?2, {number} = ?3
                         WHERE {id} = ?1 AND season = ?4 AND {number} = ?5"
                    ),
                    params![catalog, new.0, new.1, old.0 + ASIDE, old.1],
                )?;
            }
        }
        for table in ["episode_marks", "episode_finds", "wanted_downloads"] {
            self.tx.execute(
                &format!("DELETE FROM {table} WHERE catalog_id = ?1 AND season > {ASIDE}"),
                [catalog],
            )?;
        }
        self.retitle_works(catalog, moves)?;
        self.tx.execute(
            "UPDATE works SET catalog_id = NULL, season = NULL, episode = NULL
             WHERE catalog_id = ?1 AND season > ?2",
            params![catalog, ASIDE],
        )?;
        // Searches are planned again for the episodes there are now.
        self.tx.execute(
            "DELETE FROM jobs WHERE key LIKE 'lookup:' || ?1 || ':%' AND lease_until_ms IS NULL",
            [catalog],
        )?;
        self.move_notifications(catalog, moves)?;
        self.move_ratings(catalog, moves)?;
        for before in &change.before {
            self.keep_watched(catalog, moves, before)?;
            self.share_moved(before.profile, &before.shared)?;
        }
        log::info!(
            "A series is numbered as TMDB does: {} of its episodes moved",
            moves.to.iter().filter(|(old, new)| old != new).count()
        );
        Ok(())
    }

    /// Give the moved library titles their new number in their names too.
    /// Their old one is still in it: "Show S05E01 · Name".
    fn retitle_works(&self, catalog: CatalogId, moves: &Moves) -> Result<()> {
        let old: HashMap<Number, Vec<Number>> =
            moves.to.iter().fold(HashMap::new(), |mut all, (old, new)| {
                all.entry(*new).or_default().push(*old);
                all
            });
        let works: Vec<(i64, String, Number)> = self
            .tx
            .prepare_cached(
                "SELECT id, title, season, episode FROM works
                 WHERE catalog_id = ?1 AND season > 0 AND season < ?2",
            )?
            .query_map(params![catalog, ASIDE], |r| {
                Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let code = |(season, number): Number| format!("S{season:02}E{number:02}");
        for (work, title, number) in works {
            let was = old
                .get(&number)
                .into_iter()
                .flatten()
                .map(|old| code(*old))
                .find(|old| title.contains(old.as_str()));
            if let Some(was) = was.filter(|was| *was != code(number)) {
                self.tx.execute(
                    "UPDATE works SET title = ?2 WHERE id = ?1",
                    params![WorkId(work).0, title.replacen(&was, &code(number), 1)],
                )?;
            }
        }
        Ok(())
    }

    /// Notifications are kept once per episode: one of the old season 9 must
    /// not stand for the new one's.
    fn move_notifications(&self, catalog: CatalogId, moves: &Moves) -> Result<()> {
        let rows: Vec<(i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, key FROM notifications
                 WHERE key LIKE 'release:' || ?1 || ':%' OR key LIKE 'ready:' || ?1 || ':%'",
            )?
            .query_map([catalog], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut moved = Vec::new();
        for (id, key) in rows {
            let mut parts = key.split(':');
            let (Some(kind), Some(_), Some(season), Some(number)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(season), Ok(number)) = (season.parse(), number.parse()) else {
                continue;
            };
            let new = moves
                .get((season, number))
                .map(|(season, number)| format!("{kind}:{catalog}:{season}:{number}"));
            self.tx.execute(
                "UPDATE notifications SET key = 'moving:' || id WHERE id = ?1",
                [id],
            )?;
            moved.push((id, new));
        }
        for (id, key) in moved {
            let kept = match key {
                Some(key) => self.tx.execute(
                    "UPDATE OR IGNORE notifications SET key = ?2 WHERE id = ?1",
                    params![id, key],
                )?,
                None => 0,
            };
            if kept == 0 {
                self.tx
                    .execute("DELETE FROM notifications WHERE id = ?1", [id])?;
            }
        }
        Ok(())
    }

    /// Ratings and other marks on episodes, which are kept by TMDB number.
    /// Each move is a change like the viewer's own, so it is shared.
    fn move_ratings(&self, catalog: CatalogId, moves: &Moves) -> Result<()> {
        let tmdb: Option<u64> = self
            .catalog(catalog)?
            .and_then(|saved| saved.title.id(ids::TMDB_TV)?.parse().ok());
        let Some(tmdb) = tmdb else {
            return Ok(());
        };
        for profile in self.profiles()? {
            let marks: Vec<_> = self
                .marks(profile.id)?
                .into_iter()
                .filter(|m| m.key == (torflix_core::catalog::TitleKind::Series, tmdb))
                .filter(|m| m.episode.is_some_and(|n| moves.get(n) != Some(n)))
                .collect();
            for mark in &marks {
                let mut gone = mark.clone();
                gone.value = 0;
                self.set_mark(profile.id, &gone)?;
            }
            for mut mark in marks {
                mark.episode = mark.episode.and_then(|n| moves.get(n));
                if mark.episode.is_some() {
                    self.set_mark(profile.id, &mark)?;
                }
            }
        }
        Ok(())
    }

    /// Whatever was watched still is, also where two episodes became one, and
    /// an episode the old list hid counts as watched between two that are:
    /// the viewer could not mark it.
    fn keep_watched(&self, catalog: CatalogId, moves: &Moves, before: &Before) -> Result<()> {
        let mut watched: BTreeSet<Number> = before
            .watched
            .iter()
            .filter_map(|n| moves.get(*n))
            .collect();
        let between: Vec<Number> = moves
            .hidden
            .iter()
            .filter(|(_, before, after)| watched.contains(before) && watched.contains(after))
            .map(|(number, ..)| *number)
            .collect();
        watched.extend(between);
        let now = self.watched_episodes(before.profile, catalog)?;
        // As old as the other marks: none of this was watched just now.
        let at: Option<i64> = self.tx.query_row(
            "SELECT max(marked_ms) FROM episode_marks WHERE profile_id = ?1 AND catalog_id = ?2",
            params![before.profile.0, catalog],
            |r| r.get(0),
        )?;
        for number in watched.difference(&now.into_iter().collect()) {
            self.tx.execute(
                "INSERT INTO episode_marks (profile_id, catalog_id, season, number, watched,
                                            marked_ms)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5)
                 ON CONFLICT DO UPDATE SET watched = 1",
                params![
                    before.profile.0,
                    catalog,
                    number.0,
                    number.1,
                    at.unwrap_or_else(now_ms)
                ],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
