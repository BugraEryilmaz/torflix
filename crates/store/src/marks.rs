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
use torflix_core::policy::follow::{Number, available_from, ends_season, next_episode};
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, RATINGS, Watched};
use torflix_sync_protocol as protocol;

use crate::repo::{Repo, now_ms};
use crate::{CatalogId, TitleRef};

/// How much of a first episode is a try of its series.
const TRIED: f32 = 0.25;

/// How long after a title was finished the viewer is asked how it was. What
/// was never answered does not pile up, and what was finished long ago is
/// not brought up.
const ASKED_FOR_MS: i64 = 30 * 86_400_000;

/// What a mark says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    /// From 1 to 10.
    Rating,
    /// Watched elsewhere: how many episodes, or 1 for a movie.
    Seen,
    /// The viewer stopped watching it.
    Stopped,
    /// What the viewer thinks of it in a word: see [`Opinion`].
    Opinion,
    /// Not to be suggested again.
    Hidden,
    /// Not to be suggested for so many days.
    Later,
    /// A series the profile follows. This and the next two are lists the
    /// profile keeps, which `follows` and `title_feedback` have: here they
    /// are for its other devices.
    Follow,
    Watchlist,
    Favorite,
}

impl What {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rating => protocol::RATING,
            Self::Seen => protocol::SEEN,
            Self::Stopped => protocol::STOPPED,
            Self::Opinion => protocol::OPINION,
            Self::Hidden => protocol::HIDDEN,
            Self::Later => protocol::LATER,
            Self::Follow => protocol::FOLLOW,
            Self::Watchlist => protocol::WATCHLIST,
            Self::Favorite => protocol::FAVORITE,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let all = [
            Self::Rating,
            Self::Seen,
            Self::Stopped,
            Self::Opinion,
            Self::Hidden,
            Self::Later,
            Self::Follow,
            Self::Watchlist,
            Self::Favorite,
        ];
        all.into_iter().find(|w| w.as_str() == text)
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

/// A title the profile finished and has not rated.
#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Unrated {
    pub catalog: CatalogId,
    pub title: TitleRef,
    /// The season whose last episode was finished, of a series. The rating
    /// is the whole series': none is kept of a season.
    pub season: Option<u32>,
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

    pub(crate) fn write_mark(
        &self,
        profile: ProfileId,
        mark: &Mark,
        changed_ms: i64,
    ) -> Result<()> {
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

    /// Every mark of a profile that stands, less its lists.
    pub fn marks(&self, profile: ProfileId) -> Result<Vec<Mark>> {
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM title_marks WHERE profile_id = ?1 AND value > 0
                 AND what NOT IN ('follow', 'watchlist', 'favorite')
             ORDER BY at_ms DESC, tmdb_id, season, episode"
        ))?;
        let rows = query.query_map([profile.0], mark)?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    /// What to ask the profile's opinion of, the one finished last first:
    /// movies, and series at the end of a season, that it lately played to
    /// their end here. Marks, imports and other devices leave no `completed`
    /// event, so they do not count, and neither does what was marked
    /// unwatched since. A title that has a rating, had one taken back, or
    /// was answered about in a word is not asked about, nor is one the
    /// viewer would not rate.
    pub fn unrated(&self, profile: ProfileId, now: i64) -> Result<Vec<Unrated>> {
        let mut query = self.tx.prepare_cached(
            "SELECT w.catalog_id, w.season, w.episode, d.season FROM watch_events e
                 JOIN works w ON w.id = e.work_id
                 JOIN catalog_titles c ON c.id = w.catalog_id
                 JOIN progress p ON p.profile_id = e.profile_id AND p.work_id = e.work_id
                 LEFT JOIN rating_declines d
                     ON d.profile_id = e.profile_id AND d.catalog_id = w.catalog_id
             WHERE e.profile_id = ?1 AND e.kind = 'completed' AND p.watched = 1
                 AND e.at_ms > max(?2, ifnull(d.at_ms, 0))
                 AND NOT EXISTS (SELECT 1 FROM title_marks m JOIN catalog_ids i
                         ON i.title_id = c.id AND i.value = CAST(m.tmdb_id AS TEXT)
                         AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie'
                                                      ELSE 'tmdb-tv' END
                     WHERE m.profile_id = ?1 AND m.kind = c.kind AND m.episode = -1
                         AND (m.what = 'rating' OR m.what = 'opinion' AND m.value > 0))
             GROUP BY w.id ORDER BY max(e.at_ms) DESC, max(e.id) DESC",
        )?;
        let finished = query
            .query_map(params![profile.0, now - ASKED_FOR_MS], |r| {
                let number = r.get::<_, Option<u32>>(1)?.zip(r.get(2)?);
                Ok((r.get(0)?, number, r.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<(CatalogId, Option<Number>, Option<i64>)>>>()?;
        let mut asked = HashSet::new();
        let mut unrated = Vec::new();
        for (id, number, declined) in finished {
            // Of what was finished since, only the end of a later season
            // asks again.
            let season = number.map(|(season, _)| season);
            if declined.is_some_and(|d| season.is_none_or(|s| i64::from(s) <= d)) {
                continue;
            }
            let Some(saved) = self.catalog(id)? else {
                continue;
            };
            let ends = match number {
                Some(number) => ends_season(&saved.episodes, number),
                None => saved.title.kind == TitleKind::Movie,
            };
            if let Some(title) = TitleRef::of_catalog(&saved.title)
                && ends
                && asked.insert(id)
            {
                unrated.push(Unrated {
                    catalog: id,
                    title,
                    season,
                });
            }
        }
        Ok(unrated)
    }

    /// The profile would not rate this title, asked after `season`.
    pub fn decline_rating(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        season: Option<u32>,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO rating_declines (profile_id, catalog_id, season, at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO UPDATE SET season = max(season, excluded.season),
                 at_ms = excluded.at_ms",
            params![profile.0, catalog, season.map_or(-1, i64::from), now_ms()],
        )?;
        Ok(())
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
    /// either, unless it was followed since. Returns whether anything here changed.
    pub fn receive_marks(&self, profile: ProfileId, marks: &protocol::Marks) -> Result<bool> {
        let mut changed = false;
        let mut told = HashSet::new();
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
            if new && matches!(mark.what, What::Stopped | What::Follow) && mark.value > 0 {
                told.insert(mark.key);
            }
        }
        if !told.is_empty() {
            for title in self.history(profile, now_ms())? {
                if !title.stopped || !told.contains(&title.key) {
                    continue;
                }
                let stop = self.mark_changed(profile, title.key, What::Stopped)?;
                let Some((_, at)) = stop else {
                    continue;
                };
                // A follow may still wait for its title, so the mark goes
                // first, and what is followed here goes by it.
                let follow = self.mark_changed(profile, title.key, What::Follow)?;
                if follow.is_some_and(|(value, changed)| value > 0 && changed <= at) {
                    let mark = Mark {
                        key: title.key,
                        episode: None,
                        what: What::Follow,
                        value: 0,
                        at_ms: at,
                        name: None,
                        year: None,
                    };
                    self.write_mark(profile, &mark, at)?;
                }
            }
        }
        changed |= self.apply_lists(profile)?;
        self.tx.execute(
            "UPDATE sync_links SET marks_revision = ?2 WHERE profile_id = ?1",
            params![profile.0, marks.revision as i64],
        )?;
        Ok(changed)
    }

    /// A mark on a title as a whole, with when it was last changed.
    fn mark_changed(&self, profile: ProfileId, key: Key, what: What) -> Result<Option<(u32, i64)>> {
        Ok(self
            .tx
            .query_row(
                "SELECT value, changed_ms FROM title_marks WHERE profile_id = ?1 AND kind = ?2
                     AND tmdb_id = ?3 AND episode = -1 AND what = ?4",
                params![profile.0, key.0.as_str(), key.1 as i64, what.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    // The whole history

    /// Every title the profile has watched, rated, marked or follows, here
    /// or elsewhere, each once.
    pub fn history(&self, profile: ProfileId, now: i64) -> Result<Vec<Watched>> {
        let changes = self.tx.total_changes();
        if let Some(kept) = self.last.get(profile, changes, now) {
            return Ok(kept);
        }
        let history = self.read_history(profile, now)?;
        self.last.keep(profile, changes, now, &history);
        Ok(history)
    }

    fn read_history(&self, profile: ProfileId, now: i64) -> Result<Vec<Watched>> {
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
        // Played on another device: its title, or that episode, may not be
        // saved here.
        let mut query = self.tx.prepare_cached(
            "SELECT v.key, v.position_ms, v.duration_ms, v.watched, v.activity_ms
             FROM sync_versions v JOIN sync_links l ON l.profile_id = v.profile_id
             WHERE v.profile_id = ?1 AND l.reviewing = 0 AND (v.watched = 1 OR v.position_ms > 0)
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
        // How far the furthest episode begun was watched.
        let mut tried: HashMap<Key, f32> = HashMap::new();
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
                    let far = if p.watched { 1. } else { p.part };
                    let tried = tried.entry(key).or_default();
                    *tried = tried.max(far);
                    if p.watched {
                        seen.1.insert(number);
                    }
                }
                None => films.push((key, p.watched, p.part)),
            }
        }

        // Marks: ratings, titles seen elsewhere and titles stopped.
        // What is only hidden or put off says nothing of the title.
        let mut marks = self.marks(profile)?;
        marks.retain(|m| !matches!(m.what, What::Hidden | What::Later));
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
                // A good part of a first episode counts as a try of the
                // series. Less may be a stream that would not play.
                if tried.get(&key).is_some_and(|far| *far >= TRIED) {
                    title.part = 1.;
                }
                if let Some(saved) = catalog.map(|id| self.catalog(id)).transpose()?.flatten() {
                    let aired = saved
                        .episodes
                        .iter()
                        .filter(|e| e.season > 0 && available_from(e).is_some_and(|at| at <= now));
                    title.aired = Some(aired.count() as u32).filter(|n| *n > 0);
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
                (What::Opinion, _) => title.opinion = Opinion::of(m.value),
                // The lists are read from their own tables.
                (
                    What::Hidden | What::Later | What::Follow | What::Watchlist | What::Favorite,
                    _,
                ) => {}
                (What::Stopped, _) => title.stopped = last.is_none_or(|at| at <= m.at_ms),
            }
        }
        for (key, (sum, count)) in parts {
            if let Some(title) = titles.get_mut(&key).filter(|_| !rated.contains(&key)) {
                title.rating = Some(sum as f32 / count as f32);
            }
        }
        for (key, returned, again) in self.returns(profile)? {
            if let Some(title) = titles.get_mut(&key) {
                (title.returned, title.again) = (returned, again);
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
                    Some(id) => self
                        .catalog(id)?
                        .map(|c| (c.title.name.clone(), c.title.year)),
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

impl Repo<'_> {
    /// For each title watched here: whether the viewer went back to it on
    /// another day, and whether they watched any of it to its end twice, at
    /// least a day apart.
    fn returns(&self, profile: ProfileId) -> Result<Vec<(Key, bool, bool)>> {
        let mut query = self.tx.prepare_cached(
            "SELECT c.kind, i.value, max(e.last) - min(e.first) >= 1,
                    max(e.completed) > 1
             FROM (SELECT work_id, min(at_ms / 86400000) AS first, max(at_ms / 86400000) AS last,
                          count(DISTINCT CASE WHEN kind = 'completed' THEN at_ms / 86400000 END)
                              AS completed
                   FROM watch_events WHERE profile_id = ?1 AND kind IN ('started', 'completed')
                   GROUP BY work_id) e
             JOIN works w ON w.id = e.work_id JOIN catalog_titles c ON c.id = w.catalog_id
             JOIN catalog_ids i ON i.title_id = c.id
                 AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie' ELSE 'tmdb-tv' END
             GROUP BY c.id, i.value",
        )?;
        let rows = query.query_map([profile.0], |r| {
            let (kind, id): (String, String) = (r.get(0)?, r.get(1)?);
            Ok((
                TitleKind::parse(&kind).zip(id.parse().ok()),
                r.get(2)?,
                r.get(3)?,
            ))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (key, returned, again) = row?;
            found.extend(key.map(|key| (key, returned, again)));
        }
        Ok(found)
    }

    /// Titles not to be suggested now, which says nothing of what the
    /// viewer thinks of them: hidden ones, and those put off for some days.
    pub fn suppressed(&self, profile: ProfileId, now: i64) -> Result<HashSet<Key>> {
        let marks = self.marks(profile)?.into_iter();
        let still = marks.filter(|m| match m.what {
            What::Hidden => true,
            What::Later => m.at_ms + i64::from(m.value) * 86_400_000 > now,
            _ => false,
        });
        Ok(still.map(|m| m.key).collect())
    }

    /// Everything kept of a profile's taste, for the viewer to look at or
    /// keep.
    pub fn export_taste(&self, profile: ProfileId) -> Result<serde_json::Value> {
        let key = |k: Key| serde_json::json!({ "kind": k.0.as_str(), "tmdb": k.1 });
        let mut marks = Vec::new();
        for mark in self.marks(profile)? {
            marks.push(serde_json::json!({
                "title": key(mark.key), "name": mark.name, "year": mark.year,
                "episode": mark.episode, "what": mark.what.as_str(), "value": mark.value,
                "at_ms": mark.at_ms,
            }));
        }
        let titles: Vec<_> = self
            .history(profile, now_ms())?
            .iter()
            .map(|t| {
                serde_json::json!({
                    "title": key(t.key), "name": t.name, "year": t.year, "rating": t.rating,
                    "opinion": t.opinion.map(|o| o.name()), "favorite": t.favorite,
                    "dismissed": t.dismissed, "following": t.following, "finished": t.finished,
                    "episodes": t.episodes, "stopped": t.stopped, "last_ms": t.last_ms,
                })
            })
            .collect();
        let shown: Vec<_> = self
            .exposures(profile, now_ms())?
            .into_iter()
            .map(|(k, days)| serde_json::json!({ "title": key(k), "days": days }))
            .collect();
        let side = |s: &crate::Side| serde_json::json!({ "method": s.method, "titles": s.titles });
        let compared: Vec<_> = self
            .comparisons(profile)?
            .iter()
            .map(|c| {
                serde_json::json!({
                    "at_ms": c.at_ms, "vote": c.vote.as_str(),
                    "left": side(&c.left), "right": side(&c.right),
                })
            })
            .collect();
        let settings = self.profile_settings(profile)?;
        Ok(serde_json::json!({
            "genres": settings.genres, "format": settings.format, "explore": settings.explore,
            "said": marks, "titles": titles, "shown_unopened": shown, "comparisons": compared,
        }))
    }

    /// Forget everything a profile said of titles, from ratings to what it
    /// hid, along with what it was shown and how it compared. What was
    /// played stays, and so do the watchlist and what is followed.
    pub fn forget_taste(&self, profile: ProfileId) -> Result<usize> {
        // Taken back, not deleted, so that other devices hear of it.
        let marks = self.tx.execute(
            "UPDATE title_marks SET value = 0, sent = 0, changed_ms = max(?2, changed_ms + 1)
             WHERE profile_id = ?1 AND value > 0 AND what NOT IN ('follow', 'watchlist')",
            params![profile.0, now_ms()],
        )?;
        let liked = self.tx.execute(
            "UPDATE title_feedback SET favorite = 0, dismissed = 0
             WHERE profile_id = ?1 AND (favorite = 1 OR dismissed = 1)",
            [profile.0],
        )?;
        self.tx.execute(
            "DELETE FROM title_feedback WHERE profile_id = ?1 AND favorite = 0 AND dismissed = 0
                 AND watchlist_ms IS NULL",
            [profile.0],
        )?;
        for table in ["exposures", "comparisons"] {
            let forget = format!("DELETE FROM {table} WHERE profile_id = ?1");
            self.tx.execute(&forget, [profile.0])?;
        }
        Ok(marks + liked)
    }
}

pub(crate) fn title_kind(key: &protocol::MarkKey) -> TitleKind {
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
