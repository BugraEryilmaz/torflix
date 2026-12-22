//! What a profile says of titles: ratings, what it watched elsewhere and
//! what it stopped watching, and the whole history these make together with
//! what was played here.
//!
//! A mark is about a TMDB number, not a saved title, so a history of
//! thousands of titles can be brought in without looking each one up.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::ProfileId;
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::follow::{Number, available_from, next_episode};
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{RATINGS, Watched};
use torflix_sync_protocol as protocol;

use crate::repo::{Repo, now_ms};

/// What a mark says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    /// From 1 to 10.
    Rating,
    /// Watched elsewhere: how many episodes, or 1 for a movie.
    Seen,
    /// The viewer stopped watching it.
    Stopped,
}

impl What {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rating => protocol::RATING,
            Self::Seen => protocol::SEEN,
            Self::Stopped => protocol::STOPPED,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Rating, Self::Seen, Self::Stopped]
            .into_iter()
            .find(|w| w.as_str() == text)
    }
}

/// One mark on a title, or on one episode of a series.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub key: Key,
    pub episode: Option<Number>,
    pub what: What,
    pub value: u32,
    /// When it was rated, last seen or stopped.
    pub at_ms: i64,
    pub name: Option<String>,
    pub year: Option<i32>,
}

/// A mark's place: the title, the episode or -1s, and what it says.
fn place(mark: &Mark) -> (&'static str, i64, i64, i64, &'static str) {
    let (season, episode) = mark
        .episode
        .map_or((-1, -1), |(s, e)| (i64::from(s), i64::from(e)));
    (
        mark.key.0.as_str(),
        mark.key.1 as i64,
        season,
        episode,
        mark.what.as_str(),
    )
}

const COLUMNS: &str = "kind, tmdb_id, season, episode, what, value, at_ms, name, year";

fn mark(row: &Row) -> rusqlite::Result<Option<Mark>> {
    let (kind, what): (String, String) = (row.get(0)?, row.get(4)?);
    let (season, episode): (i64, i64) = (row.get(2)?, row.get(3)?);
    let (Some(kind), Some(what)) = (TitleKind::parse(&kind), What::parse(&what)) else {
        return Ok(None);
    };
    Ok(Some(Mark {
        key: (kind, row.get::<_, i64>(1)? as u64),
        episode: (season >= 0 && episode >= 0).then_some((season as u32, episode as u32)),
        what,
        value: row.get(5)?,
        at_ms: row.get(6)?,
        name: row.get(7)?,
        year: row.get(8)?,
    }))
}

impl Repo<'_> {
    /// Write a mark over what was there. A value of 0 takes it back.
    pub fn set_mark(&self, profile: ProfileId, mark: &Mark) -> Result<()> {
        self.write_mark(profile, mark, now_ms())
    }

    fn write_mark(&self, profile: ProfileId, mark: &Mark, changed_ms: i64) -> Result<()> {
        let (kind, tmdb, season, episode, what) = place(mark);
        // Later than anything this device has seen of it, whatever the
        // clocks of the others say: the viewer means what they did last.
        self.tx.execute(
            "INSERT INTO title_marks (profile_id, kind, tmdb_id, season, episode, what, value,
                                      at_ms, changed_ms, name, year)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT DO UPDATE SET
                 value = excluded.value, at_ms = excluded.at_ms, sent = 0,
                 changed_ms = max(excluded.changed_ms, changed_ms + 1),
                 name = ifnull(excluded.name, name), year = ifnull(excluded.year, year)",
            params![
                profile.0, kind, tmdb, season, episode, what, mark.value, mark.at_ms, changed_ms,
                mark.name, mark.year,
            ],
        )?;
        Ok(())
    }

    fn mark_value(&self, profile: ProfileId, mark: &Mark) -> Result<Option<(u32, i64)>> {
        let (kind, tmdb, season, episode, what) = place(mark);
        Ok(self
            .tx
            .prepare_cached(
                "SELECT value, at_ms FROM title_marks WHERE profile_id = ?1 AND kind = ?2
                     AND tmdb_id = ?3 AND season = ?4 AND episode = ?5 AND what = ?6",
            )?
            .query_row(params![profile.0, kind, tmdb, season, episode, what], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?)
    }

    /// Bring in marks from another service. A rating given here since then
    /// stays, and a title seen in both is as much and as lately seen as
    /// either says. Returns how many marks were new or changed, so bringing
    /// in the same file again gives 0.
    ///
    /// Between devices a mark brought in is as old as it is there, not as
    /// the import: it must not win over a rating given in Torflix since.
    pub fn import_marks(&self, profile: ProfileId, marks: &[Mark]) -> Result<usize> {
        let mut changed = 0;
        for mark in marks {
            let mut mark = mark.clone();
            match self.mark_value(profile, &mark)?.filter(|(v, _)| *v > 0) {
                Some((value, at)) if mark.what == What::Seen => {
                    if mark.value <= value && mark.at_ms <= at {
                        continue;
                    }
                    mark.value = mark.value.max(value);
                    mark.at_ms = mark.at_ms.max(at);
                }
                Some((value, at)) if value == mark.value || at >= mark.at_ms => continue,
                _ => {}
            }
            self.write_mark(profile, &mark, mark.at_ms)?;
            changed += 1;
        }
        Ok(changed)
    }

    /// Every mark of a profile that stands.
    pub fn marks(&self, profile: ProfileId) -> Result<Vec<Mark>> {
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM title_marks WHERE profile_id = ?1 AND value > 0
             ORDER BY at_ms DESC, tmdb_id, season, episode"
        ))?;
        let rows = query.query_map([profile.0], mark)?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    // Sync

    /// Marks the space does not have yet, oldest first, each with its time
    /// of change. Nothing is shared before the first merge was reviewed.
    pub fn unsent_marks(&self, profile: ProfileId, limit: usize) -> Result<Vec<protocol::Mark>> {
        if self.sync_link(profile)?.is_none_or(|l| l.reviewing) {
            return Ok(Vec::new());
        }
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT {COLUMNS}, changed_ms FROM title_marks
             WHERE profile_id = ?1 AND sent = 0 ORDER BY changed_ms LIMIT ?2"
        ))?;
        let rows = query.query_map(params![profile.0, limit as i64], |r| {
            Ok(mark(r)?.map(|m| (m, r.get::<_, i64>(9))))
        })?;
        let mut marks = Vec::new();
        for row in rows {
            if let Some((mark, changed)) = row? {
                marks.push(protocol::Mark {
                    key: protocol::MarkKey {
                        movie: mark.key.0 == TitleKind::Movie,
                        tmdb: mark.key.1,
                        episode: mark.episode,
                    }
                    .to_string(),
                    what: mark.what.as_str().into(),
                    value: mark.value,
                    at_ms: mark.at_ms,
                    changed_ms: changed?,
                });
            }
        }
        Ok(marks)
    }

    /// The space has these. One changed since it was read stays to be sent.
    pub fn marks_sent(&self, profile: ProfileId, marks: &[protocol::Mark]) -> Result<()> {
        for sent in marks {
            if let Some((mark, _)) = received(sent) {
                let (kind, tmdb, season, episode, what) = place(&mark);
                self.tx.execute(
                    "UPDATE title_marks SET sent = 1 WHERE profile_id = ?1 AND kind = ?2
                         AND tmdb_id = ?3 AND season = ?4 AND episode = ?5 AND what = ?6
                         AND changed_ms = ?7",
                    params![
                        profile.0,
                        kind,
                        tmdb,
                        season,
                        episode,
                        what,
                        sent.changed_ms
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// The space's last change to marks that this device has read.
    pub fn marks_revision(&self, profile: ProfileId) -> Result<u64> {
        Ok(self
            .tx
            .query_row(
                "SELECT marks_revision FROM sync_links WHERE profile_id = ?1",
                [profile.0],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0) as u64)
    }

    /// Take in marks from the space: of two on the same title the newer
    /// stands. A series stopped on another device is no longer followed here
    /// either. Returns whether anything here changed.
    pub fn receive_marks(&self, profile: ProfileId, marks: &protocol::Marks) -> Result<bool> {
        let mut changed = false;
        let mut stops = HashSet::new();
        for sent in &marks.marks {
            // A kind of mark this version does not know is left alone.
            let Some((mark, at)) = received(sent) else {
                continue;
            };
            let (kind, tmdb, season, episode, what) = place(&mark);
            let new = self.tx.execute(
                "INSERT INTO title_marks (profile_id, kind, tmdb_id, season, episode, what, value,
                                          at_ms, changed_ms, sent)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)
                 ON CONFLICT DO UPDATE SET value = excluded.value, at_ms = excluded.at_ms,
                     changed_ms = excluded.changed_ms, sent = 1
                 WHERE (excluded.changed_ms, excluded.value) > (changed_ms, value)",
                params![
                    profile.0, kind, tmdb, season, episode, what, mark.value, mark.at_ms, at
                ],
            )? > 0;
            changed |= new;
            if new && mark.what == What::Stopped && mark.value > 0 {
                stops.insert(mark.key);
            }
        }
        if !stops.is_empty() {
            for title in self.history(profile, now_ms())? {
                if title.stopped
                    && title.following
                    && stops.contains(&title.key)
                    && let Some(id) =
                        self.catalog_by_id(ids::tmdb(title.key.0), &title.key.1.to_string())?
                {
                    self.unfollow(profile, id)?;
                }
            }
        }
        self.tx.execute(
            "UPDATE sync_links SET marks_revision = ?2 WHERE profile_id = ?1",
            params![profile.0, marks.revision as i64],
        )?;
        Ok(changed)
    }

    // The whole history

    /// Every title the profile has watched, rated, marked or follows, here
    /// or elsewhere, each once.
    pub fn history(&self, profile: ProfileId, now: i64) -> Result<Vec<Watched>> {
        let mut titles: HashMap<Key, Watched> = HashMap::new();
        let mut of = |key: Key, name: Option<&str>, year: Option<i32>| {
            let title = titles
                .entry(key)
                .or_insert_with(|| Watched::new(key, name.unwrap_or_default(), year));
            if let Some(name) = name.filter(|_| title.name.is_empty()) {
                title.name = name.to_owned();
            }
            title.year = title.year.or(year);
            // The borrow ends with each use of the title below.
            key
        };

        // Played here.
        struct Played {
            key: Option<Key>,
            catalog: Option<i64>,
            name: String,
            year: Option<i32>,
            episode: Option<Number>,
            part: f32,
            watched: bool,
            at: Option<i64>,
        }
        let identity = "JOIN catalog_titles c ON c.id = {} LEFT JOIN catalog_ids i
             ON i.title_id = c.id AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie'
                                                               ELSE 'tmdb-tv' END";
        let mut played: Vec<Played> = Vec::new();
        let read = |r: &Row| {
            let kind: String = r.get(0)?;
            let id: Option<String> = r.get(1)?;
            let (season, episode): (Option<u32>, Option<u32>) = (r.get(5)?, r.get(6)?);
            Ok(Played {
                key: TitleKind::parse(&kind).zip(id.and_then(|i| i.parse().ok())),
                catalog: r.get(2)?,
                name: r.get(3)?,
                year: r.get(4)?,
                episode: season.zip(episode),
                part: share(r.get(7)?, r.get(8)?),
                watched: r.get(9)?,
                at: r.get(10)?,
            })
        };
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT c.kind, i.value, c.id, c.name, c.year, w.season, w.episode, p.position_ms,
                    p.duration_ms, p.watched,
                    nullif(max(ifnull(p.watched_ms, 0), ifnull(p.last_played_ms, 0)), 0)
             FROM progress p JOIN works w ON w.id = p.work_id {}
             WHERE p.profile_id = ?1 AND (p.watched = 1 OR p.position_ms > 0)",
            identity.replace("{}", "w.catalog_id")
        ))?;
        for row in query.query_map([profile.0], read)? {
            played.push(row?);
        }
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT c.kind, i.value, c.id, c.name, c.year, m.season, m.number, 0, NULL, 1,
                    m.marked_ms
             FROM episode_marks m {} WHERE m.profile_id = ?1 AND m.watched = 1",
            identity.replace("{}", "m.catalog_id")
        ))?;
        for row in query.query_map([profile.0], read)? {
            played.push(row?);
        }
        // Played on another device, of titles that are not saved here.
        let mut query = self.tx.prepare_cached(
            "SELECT v.key, v.position_ms, v.duration_ms, v.watched, v.activity_ms
             FROM sync_versions v JOIN sync_links l ON l.profile_id = v.profile_id
             WHERE v.profile_id = ?1 AND l.reviewing = 0 AND (v.watched = 1 OR v.position_ms > 0)
               AND ifnull(v.applied_revision, -1) < v.revision
               AND NOT EXISTS (SELECT 1 FROM sync_outbox o
                               WHERE o.profile_id = v.profile_id AND o.key = v.key)
               AND NOT EXISTS (SELECT 1 FROM sync_conflicts c
                               WHERE c.profile_id = v.profile_id AND c.key = v.key)",
        )?;
        let rows = query.query_map([profile.0], |r| {
            let key = protocol::MarkKey::parse(&r.get::<_, String>(0)?);
            Ok(Played {
                key: key.map(|k| (title_kind(&k), k.tmdb)),
                catalog: None,
                name: String::new(),
                year: None,
                episode: key.and_then(|k| k.episode),
                part: share(r.get(1)?, r.get(2)?),
                watched: r.get(3)?,
                at: r.get(4)?,
            })
        })?;
        for row in rows {
            played.push(row?);
        }
        // When each was last watched, which rating it does not change.
        let mut viewed: HashMap<Key, i64> = HashMap::new();
        let mut episodes: HashMap<Key, (Option<i64>, HashSet<Number>)> = HashMap::new();
        let mut films: Vec<(Key, bool, f32)> = Vec::new();
        for p in played {
            let Some(key) = p.key else { continue };
            of(key, Some(&p.name), p.year);
            if let Some(at) = p.at {
                let last = viewed.entry(key).or_insert(at);
                *last = at.max(*last);
            }
            match p.episode {
                Some(number) => {
                    let seen = episodes.entry(key).or_default();
                    seen.0 = seen.0.or(p.catalog);
                    if p.watched {
                        seen.1.insert(number);
                    }
                }
                None => films.push((key, p.watched, p.part)),
            }
        }

        // Marks: ratings, titles seen elsewhere and titles stopped.
        let marks = self.marks(profile)?;
        for m in &marks {
            of(m.key, m.name.as_deref(), m.year);
            if m.what == What::Seen {
                let last = viewed.entry(m.key).or_insert(m.at_ms);
                *last = m.at_ms.max(*last);
            }
        }
        let feedback = self.feedback(profile)?;
        for f in feedback.iter().filter(|f| f.favorite || f.dismissed) {
            of(f.title.key(), Some(&f.title.name), f.title.year);
        }
        let mut following = Vec::new();
        for follow in self.follows(profile)? {
            if let Some(saved) = self.catalog(follow.catalog)?
                && let Some(title) = crate::TitleRef::of_catalog(&saved.title)
            {
                following.push(of(title.key(), Some(&title.name), title.year));
            }
        }

        // Each source fills in its part.
        for (key, finished, part) in films {
            if let Some(title) = titles.get_mut(&key) {
                title.finished |= finished;
                title.part = title.part.max(part);
            }
        }
        for (key, (catalog, seen)) in episodes {
            if let Some(title) = titles.get_mut(&key) {
                title.episodes = seen.len() as u32;
                // A first episode started counts as a try of the series.
                title.part = 1.;
                if let Some(saved) = catalog.map(|id| self.catalog(id)).transpose()?.flatten() {
                    title.caught_up = !seen.is_empty()
                        && next_episode(&saved.episodes, &seen).is_none_or(|next| {
                            torflix_core::policy::follow::find(&saved.episodes, next)
                                .and_then(available_from)
                                .is_none_or(|at| at > now)
                        });
                }
            }
        }
        let mut parts: HashMap<Key, (u32, u32)> = HashMap::new();
        let mut rated: HashSet<Key> = HashSet::new();
        for m in &marks {
            let Some(title) = titles.get_mut(&m.key) else {
                continue;
            };
            // Marks come latest first. One rated without a date of watching
            // counts from then.
            let last = viewed.get(&m.key).copied();
            title.last_ms = title.last_ms.or(last).or(Some(m.at_ms));
            match (m.what, m.episode) {
                (What::Rating, None) => {
                    title.rating = Some(m.value.clamp(1, u32::from(*RATINGS.end())) as f32);
                    rated.insert(m.key);
                }
                (What::Rating, Some(_)) => {
                    let sum = parts.entry(m.key).or_default();
                    *sum = (sum.0 + m.value, sum.1 + 1);
                }
                (What::Seen, _) if m.key.0 == TitleKind::Movie => title.finished = true,
                (What::Seen, _) => title.episodes = title.episodes.max(m.value),
                // Watching it again takes the word back.
                (What::Stopped, _) => title.stopped = last.is_none_or(|at| at <= m.at_ms),
            }
        }
        for (key, (sum, count)) in parts {
            if let Some(title) = titles.get_mut(&key).filter(|_| !rated.contains(&key)) {
                title.rating = Some(sum as f32 / count as f32);
            }
        }
        for f in feedback {
            if let Some(title) = titles.get_mut(&f.title.key()) {
                title.favorite = f.favorite;
                title.dismissed = f.dismissed;
            }
        }
        for key in following {
            if let Some(title) = titles.get_mut(&key) {
                title.following = true;
            }
        }
        for title in titles.values_mut() {
            title.last_ms = title.last_ms.or(viewed.get(&title.key).copied());
            // Another device sends numbers, and no names.
            if title.name.is_empty() {
                let number = title.key.1.to_string();
                let known = match self.catalog_by_id(ids::tmdb(title.key.0), &number)? {
                    Some(id) => self.catalog(id)?.map(|c| (c.title.name, c.title.year)),
                    None => self.suggested_title(title.key)?.map(|t| (t.name, t.year)),
                };
                if let Some((name, year)) = known {
                    title.name = name;
                    title.year = title.year.or(year);
                }
            }
        }
        let mut history: Vec<Watched> = titles.into_values().collect();
        history.sort_by_key(|t| (std::cmp::Reverse(t.last_ms), t.key.0.as_str(), t.key.1));
        Ok(history)
    }
}

fn title_kind(key: &protocol::MarkKey) -> TitleKind {
    match key.movie {
        true => TitleKind::Movie,
        false => TitleKind::Series,
    }
}

/// How much of a duration a position is.
fn share(position: i64, duration: Option<i64>) -> f32 {
    duration
        .filter(|d| *d > 0)
        .map_or(0., |d| (position as f64 / d as f64) as f32)
}

/// A mark as the space sent it, with when it was changed, if it is sound
/// and this version knows its kind.
fn received(sent: &protocol::Mark) -> Option<(Mark, i64)> {
    if sent.invalid().is_some() {
        return None;
    }
    let key = protocol::MarkKey::parse(&sent.key)?;
    let mark = Mark {
        key: (title_kind(&key), key.tmdb),
        episode: key.episode,
        what: What::parse(&sent.what)?,
        value: sent.value,
        at_ms: sent.at_ms,
        name: None,
        year: None,
    };
    Some((mark, sent.changed_ms))
}

#[cfg(test)]
mod tests;
