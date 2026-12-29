//! Follows, episode watch state, found sources, the durable job queue,
//! notifications and prepared starts.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::policy::follow::Number;
use torflix_core::policy::jobs::Job;
use torflix_core::policy::prefetch::{Plan, Rank};
use torflix_core::{ProfileId, WorkId};

use crate::catalog::{CatalogId, CatalogLink};
use crate::repo::{Repo, now_ms};

/// A profile following a series.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Follow {
    pub profile: ProfileId,
    pub catalog: CatalogId,
    pub name: String,
    /// Prepare its next episode. `None` follows the profile's setting.
    pub prepare: Option<bool>,
    pub notify: bool,
    pub added_ms: i64,
}

/// The best confident source found for an episode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Find {
    pub release: String,
    pub quality: String,
    pub providers: Vec<String>,
    pub info_hash: Option<String>,
    pub found_ms: i64,
}

/// A queued job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedJob {
    pub job: Job,
    pub next_ms: i64,
    pub priority: i64,
    pub running: bool,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub last_run_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub id: i64,
    pub key: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub created_ms: i64,
    pub read: bool,
}

/// Where a prepared start stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanState {
    /// Not started, or held.
    Waiting,
    Running,
    Ready,
    Partial,
    /// It was prepared and its data is gone from the cache.
    Stale,
    Failed,
}

impl PlanState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Partial => "partial",
            Self::Stale => "stale",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "waiting" => Self::Waiting,
            "running" => Self::Running,
            "ready" => Self::Ready,
            "partial" => Self::Partial,
            "stale" => Self::Stale,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    /// Holds or is fetching cache space.
    pub fn reserves(self) -> bool {
        matches!(self, Self::Running | Self::Ready | Self::Partial)
    }
}

/// A prepared start of one torrent file and the profiles that want it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefetchPlan {
    pub info_hash: String,
    pub file: usize,
    pub work: WorkId,
    pub plan: Plan,
    pub state: PlanState,
    pub done: u64,
    pub ready_seconds: u32,
    pub error: Option<String>,
    pub updated_ms: i64,
    /// What gives way first when room is short. `None` while there is no
    /// room for it at all: nothing is fetched, and what is here goes.
    pub rank: Option<Rank>,
    pub owners: Vec<ProfileId>,
}

impl PrefetchPlan {
    /// All of it is here, as far as the last check goes.
    pub fn filled(&self) -> bool {
        self.state == PlanState::Ready && self.ready_seconds >= self.plan.seconds
    }

    /// The whole episode is here.
    pub fn whole(&self) -> bool {
        self.filled() && self.plan.whole()
    }
}

fn follow(row: &Row) -> rusqlite::Result<Follow> {
    Ok(Follow {
        profile: ProfileId(row.get(0)?),
        catalog: row.get(1)?,
        name: row.get(2)?,
        prepare: row.get(3)?,
        notify: row.get(4)?,
        added_ms: row.get(5)?,
    })
}

const FOLLOWS: &str = "SELECT f.profile_id, f.catalog_id, c.name, f.prepare, f.notify, f.added_ms
                       FROM follows f JOIN catalog_titles c ON c.id = f.catalog_id";

fn queued(row: &Row) -> rusqlite::Result<Option<QueuedJob>> {
    let key: String = row.get(0)?;
    let Some(job) = Job::parse(&key) else {
        return Ok(None);
    };
    Ok(Some(QueuedJob {
        job,
        next_ms: row.get(1)?,
        priority: row.get(2)?,
        running: row.get::<_, Option<i64>>(3)?.is_some(),
        attempts: row.get::<_, i64>(4)? as u32,
        last_error: row.get(5)?,
        last_run_ms: row.get(6)?,
    }))
}

const JOB_COLUMNS: &str =
    "key, next_ms, priority, lease_until_ms, attempts, last_error, last_run_ms";

/// 1 for a preparation whose start already plays at once, 0 for any other
/// job. The key of a preparation is `prepare:<info hash>:<file>`.
const PLAYS: &str = "EXISTS (SELECT 1 FROM prefetch_plans p
     WHERE p.state = 'ready' AND 'prepare:' || p.info_hash || ':' || p.file_index = jobs.key)";

// CROSS JOIN: from the series' titles to their progress. The other way round
// goes through everything the profile ever played, for each series, which
// SQLite chooses without statistics.
const WATCHED: &str = "SELECT w.season, w.episode FROM works w
     CROSS JOIN progress p ON p.work_id = w.id AND p.profile_id = ?1
     WHERE w.catalog_id = ?2 AND w.season IS NOT NULL AND w.episode IS NOT NULL
     AND p.watched = 1
     UNION
     SELECT season, number FROM episode_marks
     WHERE profile_id = ?1 AND catalog_id = ?2 AND watched = 1";
const LAST_PLAYED: &str =
    "SELECT max(p.last_played_ms) FROM works w CROSS JOIN progress p ON p.work_id = w.id
     WHERE p.profile_id = ?1 AND w.catalog_id = ?2";
const LAST_TOUCHED: &str = "SELECT max(at) FROM (
         SELECT max(ifnull(p.last_played_ms, 0), ifnull(p.watched_ms, 0)) AS at
         FROM works w CROSS JOIN progress p ON p.work_id = w.id
         WHERE p.profile_id = ?1 AND w.catalog_id = ?2
         UNION ALL
         SELECT marked_ms FROM episode_marks
         WHERE profile_id = ?1 AND catalog_id = ?2
         UNION ALL
         SELECT max(added_ms, ifnull(opened_ms, 0)) FROM follows
         WHERE profile_id = ?1 AND catalog_id = ?2)";
const LAST_FINISHED: &str =
    "SELECT max(p.last_played_ms) AS at FROM works w CROSS JOIN progress p ON p.work_id = w.id
     WHERE p.profile_id = ?1 AND w.catalog_id = ?2 AND p.watched = 1
         AND p.last_played_ms IS NOT NULL AND w.episode IS NOT NULL
         AND NOT (w.season IS ?3 AND w.episode IS ?4)
     GROUP BY w.season, w.episode ORDER BY at DESC LIMIT 2";

impl Repo<'_> {
    // Follows

    pub fn follow(&self, profile: ProfileId, catalog: CatalogId) -> Result<()> {
        let series: Option<String> = self
            .tx
            .query_row(
                "SELECT kind FROM catalog_titles WHERE id = ?1",
                [catalog],
                |r| r.get(0),
            )
            .optional()?;
        match series.as_deref() {
            Some("series") => {}
            Some(_) => bail!("Only a series can be followed"),
            None => bail!("That title is no longer saved"),
        }
        let now = now_ms();
        let new = self.tx.execute(
            "INSERT INTO follows (profile_id, catalog_id, added_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
            params![profile.0, catalog, now],
        )?;
        if new > 0 {
            self.share_follow(profile, catalog, Some((true, now)), now)?;
        }
        Ok(())
    }

    /// Stop following, which following is not offered after. The profile's
    /// marks and history stay.
    pub fn unfollow(&self, profile: ProfileId, catalog: CatalogId) -> Result<()> {
        if self.drop_follow(profile, catalog)? {
            self.share_follow(profile, catalog, None, now_ms())?;
        }
        Ok(())
    }

    /// Stop following here alone. Returns whether it was followed.
    pub(crate) fn drop_follow(&self, profile: ProfileId, catalog: CatalogId) -> Result<bool> {
        let followed = self.tx.execute(
            "DELETE FROM follows WHERE profile_id = ?1 AND catalog_id = ?2",
            params![profile.0, catalog],
        )?;
        if followed > 0 {
            self.decline_follow(profile, catalog)?;
        }
        Ok(followed > 0)
    }

    /// The profile does not want to follow this series: it is not offered.
    pub fn decline_follow(&self, profile: ProfileId, catalog: CatalogId) -> Result<()> {
        self.tx.execute(
            "INSERT INTO follow_declines (profile_id, catalog_id, at_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
            params![profile.0, catalog, now_ms()],
        )?;
        Ok(())
    }

    /// The series to offer following of: the profile played two episodes or
    /// more to their end here, does not follow it and never said no. Marks,
    /// imports and other devices leave no `completed` event, so they do not
    /// count, and neither does an episode marked unwatched since.
    pub fn follow_offers(&self, profile: ProfileId) -> Result<HashSet<CatalogId>> {
        let mut query = self.tx.prepare_cached(
            "SELECT w.catalog_id FROM watch_events e
                 JOIN works w ON w.id = e.work_id
                 JOIN catalog_titles c ON c.id = w.catalog_id AND c.kind = 'series'
                 JOIN progress p ON p.profile_id = e.profile_id AND p.work_id = e.work_id
             WHERE e.profile_id = ?1 AND e.kind = 'completed' AND p.watched = 1
                 AND NOT EXISTS (SELECT 1 FROM follows f
                     WHERE f.profile_id = ?1 AND f.catalog_id = w.catalog_id)
                 AND NOT EXISTS (SELECT 1 FROM follow_declines d
                     WHERE d.profile_id = ?1 AND d.catalog_id = w.catalog_id)
             GROUP BY w.catalog_id
             HAVING count(DISTINCT w.season || ':' || w.episode) >= 2",
        )?;
        Ok(query
            .query_map([profile.0], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_follow(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        prepare: Option<bool>,
        notify: bool,
    ) -> Result<()> {
        let Some(before) = self.follow_of(profile, catalog)? else {
            bail!("That series is not followed");
        };
        self.tx.execute(
            "UPDATE follows SET prepare = ?3, notify = ?4 WHERE profile_id = ?1 AND catalog_id = ?2",
            params![profile.0, catalog, prepare, notify],
        )?;
        // What to prepare depends on the device's disk and connection.
        if before.notify != notify {
            let follow = Some((notify, before.added_ms));
            self.share_follow(profile, catalog, follow, now_ms())?;
        }
        Ok(())
    }

    /// The series a profile follows, by name.
    pub fn follows(&self, profile: ProfileId) -> Result<Vec<Follow>> {
        let mut query = self.tx.prepare_cached(&format!(
            "{FOLLOWS} WHERE f.profile_id = ?1 ORDER BY c.name COLLATE NOCASE, f.catalog_id"
        ))?;
        Ok(query
            .query_map([profile.0], follow)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn follow_of(&self, profile: ProfileId, catalog: CatalogId) -> Result<Option<Follow>> {
        Ok(self
            .tx
            .query_row(
                &format!("{FOLLOWS} WHERE f.profile_id = ?1 AND f.catalog_id = ?2"),
                params![profile.0, catalog],
                follow,
            )
            .optional()?)
    }

    /// Every follow of every profile, oldest first.
    pub fn all_follows(&self) -> Result<Vec<Follow>> {
        let mut query = self
            .tx
            .prepare_cached(&format!("{FOLLOWS} ORDER BY f.added_ms, f.profile_id"))?;
        Ok(query
            .query_map([], follow)?
            .collect::<rusqlite::Result<_>>()?)
    }

    // Episode watch state

    /// The episodes of a series this profile has watched, by playback or a
    /// mark, less the ones it marked unwatched since.
    pub fn watched_episodes(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
    ) -> Result<HashSet<Number>> {
        let mut query = self.tx.prepare_cached(WATCHED)?;
        Ok(query
            .query_map(params![profile.0, catalog], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Mark episodes watched or unwatched for a profile. An episode with a
    /// library title gets the same explicit mark as Home's, which also
    /// invalidates checkpoints from playback that began earlier.
    pub fn mark_episodes(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        episodes: &[Number],
        watched: bool,
    ) -> Result<()> {
        let now = now_ms();
        for &(season, number) in episodes {
            let marked: bool = self
                .tx
                .query_row(
                    "SELECT watched FROM episode_marks
                     WHERE profile_id = ?1 AND catalog_id = ?2 AND season = ?3 AND number = ?4",
                    params![profile.0, catalog, season, number],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(false);
            self.tx.execute(
                "INSERT INTO episode_marks (profile_id, catalog_id, season, number, watched,
                                            marked_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT DO UPDATE SET watched = excluded.watched,
                                           marked_ms = excluded.marked_ms",
                params![profile.0, catalog, season, number, watched, now],
            )?;
            let link = CatalogLink {
                id: catalog,
                episode: Some((season, number)),
            };
            match self.work_for(&link)? {
                Some(work) => {
                    // Watched by playback or by an earlier mark here.
                    let current = self.progress(profile, work.id)?;
                    if (current.watched || marked) != watched || current.position_ms > 0 {
                        self.mark(profile, work.id, watched)?;
                    }
                }
                // No library title: the mark itself is shared.
                None => {
                    self.queue_episode(profile, &link, crate::sync::Pending::Reset { watched })?
                }
            }
        }
        Ok(())
    }

    /// When this profile last played any episode of a series.
    pub fn last_played(&self, profile: ProfileId, catalog: CatalogId) -> Result<Option<i64>> {
        Ok(self
            .tx
            .query_row(LAST_PLAYED, params![profile.0, catalog], |r| r.get(0))?)
    }

    /// The profile opened a series' page. Returns whether it follows it: only
    /// then is that kept.
    pub fn open_follow(&self, profile: ProfileId, catalog: CatalogId) -> Result<bool> {
        let kept = self.tx.execute(
            "UPDATE follows SET opened_ms = ?3 WHERE profile_id = ?1 AND catalog_id = ?2",
            params![profile.0, catalog, now_ms()],
        )?;
        Ok(kept > 0)
    }

    /// When this profile last had anything to do with a series: played or
    /// marked an episode, followed it or opened its page. What it did on
    /// another device counts, as far as that is shared.
    pub fn last_touched(&self, profile: ProfileId, catalog: CatalogId) -> Result<Option<i64>> {
        Ok(self
            .tx
            .query_row(LAST_TOUCHED, params![profile.0, catalog], |r| r.get(0))?)
    }

    /// When each of the last two episodes that this profile played to their
    /// end was last played, the latest first. `but` is not looked at.
    pub fn last_finished(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        but: Option<Number>,
    ) -> Result<Vec<i64>> {
        let (season, number) = but.unzip();
        let mut query = self.tx.prepare_cached(LAST_FINISHED)?;
        Ok(query
            .query_map(params![profile.0, catalog, season, number], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Dates episodes were listed with before they moved.
    pub fn revisions(&self, catalog: CatalogId) -> Result<HashMap<Number, String>> {
        let mut query = self.tx.prepare_cached(
            "SELECT season, number, revised_from FROM catalog_episodes
             WHERE title_id = ?1 AND number IS NOT NULL AND revised_from IS NOT NULL",
        )?;
        Ok(query
            .query_map([catalog], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // Found sources

    pub fn save_find(&self, catalog: CatalogId, number: Number, find: &Find) -> Result<()> {
        self.tx.execute(
            "INSERT INTO episode_finds (catalog_id, season, number, release, quality, providers,
                                        info_hash, found_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT DO UPDATE SET release = excluded.release, quality = excluded.quality,
                 providers = excluded.providers, info_hash = excluded.info_hash",
            params![
                catalog,
                number.0,
                number.1,
                find.release,
                find.quality,
                serde_json::to_string(&find.providers)?,
                find.info_hash,
                find.found_ms
            ],
        )?;
        Ok(())
    }

    pub fn finds(&self, catalog: CatalogId) -> Result<HashMap<Number, Find>> {
        let mut query = self.tx.prepare_cached(
            "SELECT season, number, release, quality, providers, info_hash, found_ms
             FROM episode_finds WHERE catalog_id = ?1",
        )?;
        Ok(query
            .query_map([catalog], |r| {
                Ok((
                    (r.get(0)?, r.get(1)?),
                    Find {
                        release: r.get(2)?,
                        quality: r.get(3)?,
                        providers: serde_json::from_str(&r.get::<_, String>(4)?)
                            .unwrap_or_default(),
                        info_hash: r.get(5)?,
                        found_ms: r.get(6)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    // Jobs

    /// Queue `job` at `next_ms`, or sooner if it is already queued later.
    /// A job asked for while it runs runs again once it finishes.
    pub fn enqueue(&self, job: &Job, next_ms: i64, priority: i64) -> Result<()> {
        self.tx.execute(
            "INSERT INTO jobs (key, kind, next_ms, priority, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (key) DO UPDATE SET
                 next_ms = min(next_ms, excluded.next_ms),
                 priority = excluded.priority,
                 again = CASE WHEN lease_until_ms IS NOT NULL THEN 1 ELSE again END",
            params![job.key(), job.kind(), next_ms, priority, now_ms()],
        )?;
        Ok(())
    }

    /// Queue `job` unless it is queued already, keeping its time.
    pub fn ensure_job(&self, job: &Job, next_ms: i64, priority: i64) -> Result<()> {
        self.tx.execute(
            "INSERT INTO jobs (key, kind, next_ms, priority, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (key) DO UPDATE SET priority = excluded.priority",
            params![job.key(), job.kind(), next_ms, priority, now_ms()],
        )?;
        Ok(())
    }

    /// Claim the most urgent due job of the transfer lane or the other one,
    /// leasing it until `now + lease`. An episode that already plays at once
    /// comes after every one that does not yet: the rest of it can wait.
    /// Those take turns, the one that has waited longest first, so that a
    /// whole episode does not hold up the others. The jobs in `behind` count
    /// as `by` less urgent than they are queued.
    pub fn claim(
        &self,
        transfers: bool,
        now: i64,
        lease: i64,
        behind: &[String],
        by: i64,
    ) -> Result<Option<QueuedJob>> {
        let lane = if transfers {
            "kind = 'prepare'"
        } else {
            "kind <> 'prepare'"
        };
        let urgency = if behind.is_empty() {
            "priority".to_owned()
        } else {
            let marks: Vec<String> = (0..behind.len()).map(|i| format!("?{}", i + 2)).collect();
            format!(
                "(priority - CASE WHEN key IN ({}) THEN {by} ELSE 0 END)",
                marks.join(", ")
            )
        };
        let values = std::iter::once(rusqlite::types::Value::Integer(now)).chain(
            behind
                .iter()
                .map(|key| rusqlite::types::Value::Text(key.clone())),
        );
        let found = self
            .tx
            .query_row(
                &format!(
                    "SELECT {JOB_COLUMNS} FROM jobs
                     WHERE {lane} AND next_ms <= ?1
                         AND (lease_until_ms IS NULL OR lease_until_ms < ?1)
                     ORDER BY {PLAYS}, CASE WHEN {PLAYS} THEN next_ms END,
                         {urgency} DESC, next_ms, key LIMIT 1"
                ),
                rusqlite::params_from_iter(values),
                queued,
            )
            .optional()?
            .flatten();
        if let Some(job) = &found {
            self.tx.execute(
                "UPDATE jobs SET lease_until_ms = ?2, again = 0 WHERE key = ?1",
                params![job.job.key(), now + lease],
            )?;
        }
        Ok(found)
    }

    /// Claim `job` alone, if it is due and nobody runs it.
    pub fn take_job(&self, job: &Job, now: i64, lease: i64) -> Result<bool> {
        let taken = self.tx.execute(
            "UPDATE jobs SET lease_until_ms = ?3, again = 0
             WHERE key = ?1 AND next_ms <= ?2
                 AND (lease_until_ms IS NULL OR lease_until_ms < ?2)",
            params![job.key(), now, now + lease],
        )?;
        Ok(taken == 1)
    }

    /// The job ran. `next` queues it again then, `None` removes it. A job
    /// asked for while it ran is due at once.
    pub fn finish_job(&self, job: &Job, next: Option<i64>) -> Result<()> {
        let now = now_ms();
        let again: bool = self
            .tx
            .query_row("SELECT again FROM jobs WHERE key = ?1", [job.key()], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or(false);
        match (next, again) {
            (None, false) => {
                self.tx
                    .execute("DELETE FROM jobs WHERE key = ?1", [job.key()])?;
            }
            (next, again) => {
                let next = if again { now } else { next.unwrap_or(now) };
                self.tx.execute(
                    "UPDATE jobs SET next_ms = ?2, lease_until_ms = NULL, again = 0,
                         attempts = 0, last_error = NULL, last_run_ms = ?3
                     WHERE key = ?1",
                    params![job.key(), next, now],
                )?;
            }
        }
        Ok(())
    }

    /// The job failed. It runs again after `delay(attempts)`.
    pub fn fail_job(&self, job: &Job, error: &str, delay: impl Fn(u32) -> i64) -> Result<u32> {
        let now = now_ms();
        let attempts: u32 = self
            .tx
            .query_row(
                "SELECT attempts FROM jobs WHERE key = ?1",
                [job.key()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        self.tx.execute(
            "UPDATE jobs SET next_ms = ?2, lease_until_ms = NULL, again = 0,
                 attempts = ?3, last_error = ?4, last_run_ms = ?5
             WHERE key = ?1",
            params![job.key(), now + delay(attempts), attempts + 1, error, now],
        )?;
        Ok(attempts + 1)
    }

    /// Give a claimed job back without counting an attempt: playback took
    /// priority, background work was paused or the app is quitting.
    pub fn yield_job(&self, job: &Job, next_ms: i64, why: Option<&str>) -> Result<()> {
        self.tx.execute(
            "UPDATE jobs SET next_ms = ?2, lease_until_ms = NULL,
                 last_error = coalesce(?3, last_error)
             WHERE key = ?1",
            params![job.key(), next_ms, why],
        )?;
        Ok(())
    }

    /// Whether another preparation than `job` is due and not running. With
    /// `starting`, only one whose start does not play at once yet counts.
    pub fn preparation_waits(&self, job: &Job, now: i64, starting: bool) -> Result<bool> {
        let which = if starting { PLAYS } else { "0" };
        Ok(self
            .tx
            .query_row(
                &format!(
                    "SELECT 1 FROM jobs
                     WHERE kind = 'prepare' AND key <> ?1 AND next_ms <= ?2
                         AND (lease_until_ms IS NULL OR lease_until_ms < ?2)
                         AND {which} <> 1
                     LIMIT 1"
                ),
                params![job.key(), now],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn drop_job(&self, job: &Job) -> Result<()> {
        self.tx
            .execute("DELETE FROM jobs WHERE key = ?1", [job.key()])?;
        Ok(())
    }

    pub fn queued_job(&self, job: &Job) -> Result<Option<QueuedJob>> {
        Ok(self
            .tx
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE key = ?1"),
                [job.key()],
                queued,
            )
            .optional()?
            .flatten())
    }

    /// Every queued job, soonest first.
    pub fn jobs(&self) -> Result<Vec<QueuedJob>> {
        let mut query = self.tx.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs ORDER BY next_ms, key"
        ))?;
        let rows = query.query_map([], queued)?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.extend(row?);
        }
        Ok(jobs)
    }

    /// The soonest time an unclaimed job of the lane is due.
    pub fn next_due(&self, transfers: bool) -> Result<Option<i64>> {
        let lane = if transfers {
            "kind = 'prepare'"
        } else {
            "kind <> 'prepare'"
        };
        Ok(self.tx.query_row(
            &format!("SELECT min(next_ms) FROM jobs WHERE {lane} AND lease_until_ms IS NULL"),
            [],
            |r| r.get(0),
        )?)
    }

    /// At startup or after waking: release leases left by a crash and
    /// spread overdue jobs over the next moments with `jitter`. A search
    /// that found nothing and last ran more than `search_again_ms` ago is
    /// due too: a viewer who opens the app does not wait out the rest of
    /// a long pause between searches.
    pub fn recover_jobs(
        &self,
        now: i64,
        search_again_ms: i64,
        jitter: impl Fn(&str) -> i64,
    ) -> Result<usize> {
        self.tx
            .execute("UPDATE jobs SET lease_until_ms = NULL, again = 0", [])?;
        self.tx.execute(
            "UPDATE jobs SET next_ms = ?1
             WHERE kind = 'lookup' AND attempts > 0 AND next_ms > ?1 AND last_run_ms <= ?2",
            params![now, now - search_again_ms],
        )?;
        let overdue: Vec<String> = self
            .tx
            .prepare_cached("SELECT key FROM jobs WHERE next_ms <= ?1")?
            .query_map([now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for key in &overdue {
            self.tx.execute(
                "UPDATE jobs SET next_ms = ?2 WHERE key = ?1",
                params![key, now + jitter(key)],
            )?;
        }
        Ok(overdue.len())
    }

    // Notifications

    /// Record a notification unless the profile already has one with this
    /// key. Returns whether it is new.
    pub fn notify(
        &self,
        profile: ProfileId,
        key: &str,
        kind: &str,
        title: &str,
        body: &str,
    ) -> Result<bool> {
        let added = self.tx.execute(
            "INSERT INTO notifications (profile_id, key, kind, title, body, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO NOTHING",
            params![profile.0, key, kind, title, body, now_ms()],
        )?;
        Ok(added == 1)
    }

    pub fn notifications(&self, profile: ProfileId, limit: usize) -> Result<Vec<Notification>> {
        let mut query = self.tx.prepare_cached(
            "SELECT id, key, kind, title, body, created_ms, read FROM notifications
             WHERE profile_id = ?1 ORDER BY created_ms DESC, id DESC LIMIT ?2",
        )?;
        Ok(query
            .query_map(params![profile.0, limit as i64], |r| {
                Ok(Notification {
                    id: r.get(0)?,
                    key: r.get(1)?,
                    kind: r.get(2)?,
                    title: r.get(3)?,
                    body: r.get(4)?,
                    created_ms: r.get(5)?,
                    read: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// How many of the profile's notifications it has not seen.
    pub fn unread_notifications(&self, profile: ProfileId) -> Result<usize> {
        let count: i64 = self.tx.query_row(
            "SELECT COUNT(*) FROM notifications WHERE profile_id = ?1 AND read = 0",
            [profile.0],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }

    /// Mark the notifications `ids` of `profile` read: the ones a page has
    /// put in front of the viewer, and no others.
    pub fn read_listed_notifications(&self, profile: ProfileId, ids: &[i64]) -> Result<()> {
        let mut update = self.tx.prepare_cached(
            "UPDATE notifications SET read = 1 WHERE profile_id = ?1 AND id = ?2",
        )?;
        for id in ids {
            update.execute(rusqlite::params![profile.0, id])?;
        }
        Ok(())
    }

    pub fn read_notifications(&self, profile: ProfileId) -> Result<()> {
        self.tx.execute(
            "UPDATE notifications SET read = 1 WHERE profile_id = ?1",
            [profile.0],
        )?;
        Ok(())
    }

    // Prepared starts

    /// Create or update the plan for a torrent file, wanted by `owners`,
    /// with the room it has by `rank`. When its ranges change, one that
    /// plays at once still does: every plan begins with the same minute and
    /// the end of the file. One that was cleared stays cleared. Any other
    /// starts over. Its job is queued by the caller.
    pub fn save_plan(
        &self,
        work: WorkId,
        info_hash: &str,
        file: usize,
        plan: &Plan,
        rank: Option<Rank>,
        owners: &[ProfileId],
    ) -> Result<()> {
        let ranges = serde_json::to_string(&plan.ranges)?;
        let now = now_ms();
        let existing: Option<String> = self
            .tx
            .query_row(
                "SELECT ranges FROM prefetch_plans WHERE info_hash = ?1 AND file_index = ?2",
                params![info_hash, file as i64],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            // The same bytes, such as a whole small file, may stand for
            // another number of minutes.
            Some(saved) if saved == ranges => {
                self.tx.execute(
                    "UPDATE prefetch_plans SET work_id = ?3, seconds = ?4,
                         ready_seconds = CASE WHEN state = 'ready' AND ready_seconds = seconds
                             THEN ?4 ELSE min(ready_seconds, ?4) END
                     WHERE info_hash = ?1 AND file_index = ?2",
                    params![info_hash, file as i64, work.0, plan.seconds],
                )?;
            }
            Some(saved) => {
                // More of the file for the same seconds, once its runtime is
                // known better: what was all of it is not any more.
                let saved: Vec<(u64, u64)> = serde_json::from_str(&saved)?;
                let start = |ranges: &[(u64, u64)]| ranges.first().map_or(0, |range| range.1);
                let grown = start(&plan.ranges) > start(&saved);
                self.tx.execute(
                    "UPDATE prefetch_plans SET work_id = ?3, ranges = ?4, bytes = ?5,
                         seconds = ?6,
                         state = CASE WHEN state IN ('ready', 'stale') THEN state
                             ELSE 'waiting' END,
                         done = CASE state WHEN 'ready' THEN min(done, ?7) ELSE 0 END,
                         ready_seconds = CASE state WHEN 'ready' THEN min(ready_seconds, ?6 - ?9)
                             ELSE 0 END,
                         updated_ms = CASE state WHEN 'stale' THEN updated_ms ELSE ?8 END,
                         error = NULL
                     WHERE info_hash = ?1 AND file_index = ?2",
                    params![
                        info_hash,
                        file as i64,
                        work.0,
                        ranges,
                        plan.bytes as i64,
                        plan.seconds,
                        plan.length() as i64,
                        now,
                        grown
                    ],
                )?;
            }
            None => {
                self.tx.execute(
                    "INSERT INTO prefetch_plans (info_hash, file_index, work_id, ranges, bytes,
                                                 seconds, state, updated_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', ?7)",
                    params![
                        info_hash,
                        file as i64,
                        work.0,
                        ranges,
                        plan.bytes as i64,
                        plan.seconds,
                        now
                    ],
                )?;
            }
        }
        self.tx.execute(
            "UPDATE prefetch_plans SET rank = ?3 WHERE info_hash = ?1 AND file_index = ?2",
            params![info_hash, file as i64, rank.map(|rank| rank as u8)],
        )?;
        self.tx.execute(
            "DELETE FROM prefetch_owners WHERE info_hash = ?1 AND file_index = ?2",
            params![info_hash, file as i64],
        )?;
        for owner in owners {
            self.tx.execute(
                "INSERT INTO prefetch_owners (info_hash, file_index, profile_id)
                 VALUES (?1, ?2, ?3)",
                params![info_hash, file as i64, owner.0],
            )?;
        }
        Ok(())
    }

    fn plan_owners(&self, info_hash: &str, file: usize) -> Result<Vec<ProfileId>> {
        let mut query = self.tx.prepare_cached(
            "SELECT profile_id FROM prefetch_owners WHERE info_hash = ?1 AND file_index = ?2
             ORDER BY profile_id",
        )?;
        Ok(query
            .query_map(params![info_hash, file as i64], |r| {
                Ok(ProfileId(r.get(0)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn read_plans(
        &self,
        filter: &str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<PrefetchPlan>> {
        let rows: Vec<_> = self
            .tx
            .prepare_cached(&format!(
                "SELECT info_hash, file_index, work_id, ranges, bytes, seconds, state, done,
                        ready_seconds, error, updated_ms, rank
                 FROM prefetch_plans {filter} ORDER BY updated_ms, info_hash, file_index"
            ))?
            .query_map(values, |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as usize,
                    WorkId(r.get(2)?),
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as u64,
                    r.get::<_, u32>(5)?,
                    r.get::<_, String>(6)?,
                    (r.get::<_, i64>(7)? as u64, r.get::<_, u32>(8)?),
                    r.get::<_, Option<String>>(9)?,
                    (r.get::<_, i64>(10)?, r.get::<_, Option<u8>>(11)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut plans = Vec::new();
        for (
            info_hash,
            file,
            work,
            ranges,
            bytes,
            seconds,
            state,
            (done, ready),
            error,
            (updated, rank),
        ) in rows
        {
            let state =
                PlanState::parse(&state).ok_or_else(|| anyhow!("Unknown plan state {state}"))?;
            plans.push(PrefetchPlan {
                owners: self.plan_owners(&info_hash, file)?,
                info_hash,
                file,
                work,
                plan: Plan {
                    ranges: serde_json::from_str(&ranges)?,
                    bytes,
                    seconds,
                },
                state,
                done,
                ready_seconds: ready,
                error,
                updated_ms: updated,
                rank: rank.and_then(Rank::parse),
            });
        }
        Ok(plans)
    }

    pub fn plans(&self) -> Result<Vec<PrefetchPlan>> {
        self.read_plans("", &[])
    }

    pub fn plan(&self, info_hash: &str, file: usize) -> Result<Option<PrefetchPlan>> {
        Ok(self
            .read_plans(
                "WHERE info_hash = ?1 AND file_index = ?2",
                &[&info_hash, &(file as i64)],
            )?
            .pop())
    }

    pub fn plan_for_work(&self, work: WorkId) -> Result<Option<PrefetchPlan>> {
        Ok(self.read_plans("WHERE work_id = ?1", &[&work.0])?.pop())
    }

    pub fn set_plan_state(
        &self,
        info_hash: &str,
        file: usize,
        state: PlanState,
        done: u64,
        ready_seconds: u32,
        error: Option<&str>,
    ) -> Result<()> {
        self.tx.execute(
            "UPDATE prefetch_plans SET state = ?3, done = ?4, ready_seconds = ?5, error = ?6,
                 updated_ms = ?7
             WHERE info_hash = ?1 AND file_index = ?2",
            params![
                info_hash,
                file as i64,
                state.as_str(),
                done as i64,
                ready_seconds,
                error,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Remove a plan and its job. The cached pieces stay until the cache
    /// trims them.
    pub fn drop_plan(&self, info_hash: &str, file: usize) -> Result<()> {
        self.tx.execute(
            "DELETE FROM prefetch_plans WHERE info_hash = ?1 AND file_index = ?2",
            params![info_hash, file as i64],
        )?;
        self.drop_job(&Job::Prepare {
            info_hash: info_hash.to_owned(),
            file,
        })
    }
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind, ids};
    use torflix_core::policy::jobs::jitter;

    use super::*;
    use crate::{Db, NewSource, NewTorrent};

    /// What one series asks of the database grows with its episodes, not with
    /// everything the profile played.
    #[test]
    fn a_series_is_read_without_going_through_the_whole_history() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            for sql in [WATCHED, LAST_PLAYED, LAST_TOUCHED, LAST_FINISHED] {
                let mut query = r.tx.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let steps = query.raw_query().mapped(|r| r.get::<_, String>(3));
                let plan: Vec<String> = steps.collect::<rusqlite::Result<_>>()?;
                let progress = plan.iter().find(|step| step.contains(" p "));
                let progress = progress.expect("it reads the progress");
                assert!(
                    progress.contains("profile_id=? AND work_id=?"),
                    "one title's at a time: {plan:#?}"
                );
            }
            Ok(())
        })
        .unwrap();
    }

    fn series(db: &mut Db, dates: [&str; 3]) -> CatalogId {
        let title = CatalogTitle {
            kind: TitleKind::Series,
            name: "Harbour".into(),
            original_name: None,
            year: Some(2024),
            original_language: Some("en".into()),
            overview: String::new(),
            runtime: Some(45),
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: vec![ExternalId::new(ids::TMDB_TV, "9")],
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: vec![1],
            network: None,
            timezone: None,
            videos: None,
        };
        let episodes: Vec<CatalogEpisode> = dates
            .iter()
            .enumerate()
            .map(|(i, date)| CatalogEpisode {
                season: 1,
                number: Some(i as u32 + 1),
                name: String::new(),
                date: Some((*date).into()),
                stamp_ms: None,
                special: false,
                providers: Vec::new(),
                conflict: None,
                released: None,
            })
            .collect();
        db.transaction(|r| r.save_catalog(&title, &episodes))
            .unwrap()
    }

    fn source(hash: char, file: usize) -> NewSource {
        NewSource {
            torrent: NewTorrent {
                info_hash: hash.to_string().repeat(40),
                name: "Harbour".into(),
                metainfo: vec![1],
                file,
                path: format!("e{file}.mkv"),
                size: 1000,
            },
            quality: String::new(),
            height: None,
            hdr: None,
            edition: None,
            provenance: "[]".into(),
            verified: None,
        }
    }

    #[test]
    fn follows_belong_to_a_profile_and_only_series_are_followed() {
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        db.transaction(|r| {
            let (a, b) = (r.create_profile("A")?.id, r.create_profile("B")?.id);
            r.follow(a, show)?;
            r.follow(a, show)?;
            assert_eq!(r.follows(a)?.len(), 1);
            assert!(r.follows(b)?.is_empty());
            r.set_follow(a, show, Some(true), false)?;
            let saved = r.follow_of(a, show)?.unwrap();
            assert_eq!(
                (saved.prepare, saved.notify, saved.name.as_str()),
                (Some(true), false, "Harbour")
            );
            assert!(r.set_follow(b, show, None, true).is_err());
            r.unfollow(a, show)?;
            assert!(r.all_follows()?.is_empty());
            assert!(r.follow(a, 999).is_err());
            Ok(())
        })
        .unwrap();
    }

    /// Only two different episodes played to their end here set the offer
    /// off, and any no is for good.
    #[test]
    fn following_is_offered_after_two_episodes_finished_here() {
        use torflix_core::policy::watch::{Checkpoint, Reason};
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        db.transaction(|r| {
            let (a, b) = (r.create_profile("A")?.id, r.create_profile("B")?.id);
            let add = |hash, number| {
                let link = CatalogLink {
                    id: show,
                    episode: Some((1, number)),
                };
                let added = r.add_catalog_torrent(&link, "E", &source(hash, number as usize))?;
                anyhow::Ok(added.work().id)
            };
            let works = [add('a', 1)?, add('a', 2)?, add('a', 3)?];
            let finish = |who, work| {
                let seen = Checkpoint {
                    position_ms: 0,
                    duration_ms: Some(1000),
                    completed: true,
                    reason: Reason::Completed,
                };
                r.checkpoint(who, work, r.progress(who, work)?.revision, &seen)
            };
            let none = HashSet::new();
            let offered = HashSet::from([show]);

            r.mark_episodes(a, show, &[(1, 1), (1, 2), (1, 3)], true)?;
            r.mark(a, works[0], true)?;
            assert_eq!(r.follow_offers(a)?, none, "marks do not count");
            finish(a, works[0])?;
            finish(a, works[0])?;
            assert_eq!(r.follow_offers(a)?, none, "one episode, twice");
            finish(a, works[1])?;
            assert_eq!(r.follow_offers(a)?, offered);
            assert_eq!(r.follow_offers(b)?, none, "another profile");
            r.mark(a, works[1], false)?;
            assert_eq!(r.follow_offers(a)?, none, "it was not watched after all");
            r.mark(a, works[1], true)?;
            assert_eq!(r.follow_offers(a)?, offered);

            // Following answers it, and so does stopping again.
            r.follow(a, show)?;
            assert_eq!(r.follow_offers(a)?, none);
            r.unfollow(a, show)?;
            assert_eq!(r.follow_offers(a)?, none);
            finish(a, works[2])?;
            assert_eq!(r.follow_offers(a)?, none);

            finish(b, works[0])?;
            finish(b, works[1])?;
            // Stopping what was not followed says nothing of following.
            r.unfollow(b, show)?;
            assert_eq!(r.follow_offers(b)?, offered);
            r.decline_follow(b, show)?;
            finish(b, works[2])?;
            assert_eq!(r.follow_offers(b)?, none);

            // An episode that is matched to nothing is of no series.
            let c = r.create_profile("C")?.id;
            r.tx.execute(
                "UPDATE works SET catalog_id = NULL, season = NULL, episode = NULL",
                [],
            )?;
            for work in works {
                finish(c, work)?;
            }
            assert_eq!(r.follow_offers(c)?, none);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn marks_and_playback_both_count_as_watched() {
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        db.transaction(|r| {
            let a = r.create_profile("A")?.id;
            let link = CatalogLink {
                id: show,
                episode: Some((1, 2)),
            };
            let work = r
                .add_catalog_torrent(&link, "E2", &source('a', 0))?
                .work()
                .id;
            r.mark(a, work, true)?;
            r.mark_episodes(a, show, &[(1, 1)], true)?;
            let watched = r.watched_episodes(a, show)?;
            assert_eq!(watched, HashSet::from([(1, 1), (1, 2)]));
            // Unmarking an episode with a library title unmarks the title.
            r.mark_episodes(a, show, &[(1, 2)], false)?;
            assert!(!r.progress(a, work)?.watched);
            assert_eq!(r.watched_episodes(a, show)?, HashSet::from([(1, 1)]));
            // And Home's mark on the title moves the episode's mark with it.
            r.mark_episodes(a, show, &[(1, 2)], true)?;
            r.mark(a, work, false)?;
            assert_eq!(r.watched_episodes(a, show)?, HashSet::from([(1, 1)]));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_moved_episode_remembers_its_first_date() {
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        assert_eq!(
            series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-22"]),
            show
        );
        let moved = db.transaction(|r| r.revisions(show)).unwrap();
        assert_eq!(moved, HashMap::from([((1, 3), "2024-01-15".to_owned())]));
        series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-29"]);
        let again = db.transaction(|r| r.revisions(show)).unwrap();
        assert_eq!(again[&(1, 3)], "2024-01-15", "the first date is kept");
        series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        assert!(db.transaction(|r| r.revisions(show)).unwrap().is_empty());
    }

    #[test]
    fn jobs_are_unique_leased_retried_and_recovered() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let job = Job::Schedule(1);
            let transfer = Job::Prepare {
                info_hash: "a".repeat(40),
                file: 0,
            };
            r.enqueue(&job, 500, 0)?;
            r.enqueue(&job, 100, 0)?;
            r.enqueue(&transfer, 50, 0)?;
            assert_eq!(r.jobs()?.len(), 2);
            assert_eq!(r.next_due(false)?, Some(100));
            assert!(r.claim(false, 99, 1000, &[], 0)?.is_none(), "not due yet");
            let claimed = r.claim(false, 100, 1000, &[], 0)?.unwrap();
            assert_eq!(claimed.job, job);
            assert!(r.claim(false, 200, 1000, &[], 0)?.is_none(), "leased");
            assert_eq!(r.claim(true, 200, 1000, &[], 0)?.unwrap().job, transfer);
            // One job alone is taken once it is due and nobody runs it.
            r.yield_job(&transfer, 300, None)?;
            assert!(!r.take_job(&transfer, 299, 1000)?, "not due yet");
            assert!(r.take_job(&transfer, 300, 1000)?);
            assert!(!r.take_job(&transfer, 301, 1000)?, "leased");
            // Asked for again while it runs: due once it finishes.
            r.enqueue(&job, 10_000_000, 0)?;
            r.finish_job(&job, Some(now_ms() + 3_600_000))?;
            assert!(r.queued_job(&job)?.unwrap().next_ms <= now_ms());
            assert_eq!(r.fail_job(&job, "offline", |n| 1000 * (n as i64 + 1))?, 1);
            assert_eq!(r.fail_job(&job, "offline", |n| 1000 * (n as i64 + 1))?, 2);
            let failed = r.queued_job(&job)?.unwrap();
            assert_eq!(
                (failed.attempts, failed.last_error.as_deref()),
                (2, Some("offline"))
            );
            // A crash leaves a lease. Recovery releases it and spreads
            // overdue work.
            let now = now_ms() + 10_000_000;
            r.claim(false, now, 1000, &[], 0)?.unwrap();
            assert_eq!(r.recover_jobs(now, 60_000, |k| jitter(k, 30_000))?, 2);
            assert!(r.jobs()?.iter().all(|j| !j.running && j.next_ms >= now));
            // A search that found nothing waits hours for its next try.
            // Opening the app brings it forward, unless it just ran.
            let search = Job::Lookup {
                catalog: 1,
                season: 1,
                number: 1,
            };
            r.enqueue(&search, now, 0)?;
            assert_eq!(r.fail_job(&search, "nothing", |_| 6 * 3_600_000)?, 1);
            let ran = r.queued_job(&search)?.unwrap().last_run_ms.unwrap();
            assert_eq!(r.recover_jobs(ran + 30_000, 60_000, |_| 0)?, 0);
            assert!(r.queued_job(&search)?.unwrap().next_ms > ran + 3_600_000);
            assert_eq!(r.recover_jobs(ran + 60_000, 60_000, |_| 0)?, 1);
            assert_eq!(r.queued_job(&search)?.unwrap().next_ms, ran + 60_000);
            r.finish_job(&search, None)?;
            r.finish_job(&job, None)?;
            assert!(r.queued_job(&job)?.is_none());
            Ok(())
        })
        .unwrap();
    }

    /// What a viewer did with a series is what they last played, marked,
    /// followed or opened of it. Only episodes played to their end count as
    /// finished, each once.
    #[test]
    fn a_series_knows_when_it_was_last_touched_and_finished() {
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        db.transaction(|r| {
            let (a, b) = (r.create_profile("A")?.id, r.create_profile("B")?.id);
            assert_eq!(r.last_touched(a, show)?, None);
            assert!(!r.open_follow(a, show)?, "only a followed one is kept");
            r.follow(a, show)?;
            r.tx.execute("UPDATE follows SET added_ms = 1000", [])?;
            assert_eq!(r.last_touched(a, show)?, Some(1000));
            let played = |n: u32, letter: char, at: i64, watched: bool| -> Result<()> {
                let link = CatalogLink {
                    id: show,
                    episode: Some((1, n)),
                };
                let work = r
                    .add_catalog_torrent(&link, "E", &source(letter, 0))?
                    .work()
                    .id;
                r.tx.execute(
                    "INSERT INTO progress (profile_id, work_id, watched, watched_ms, last_played_ms)
                     VALUES (?1, ?2, ?3, CASE WHEN ?3 THEN ?4 END, ?4)",
                    params![a.0, work.0, watched, at],
                )?;
                Ok(())
            };
            played(1, 'a', 2000, true)?;
            played(2, 'b', 3000, true)?;
            played(3, 'c', 4000, false)?;
            assert_eq!(r.last_touched(a, show)?, Some(4000));
            assert_eq!(r.last_finished(a, show, None)?, [3000, 2000]);
            assert_eq!(r.last_finished(a, show, Some((1, 2)))?, [2000]);
            let before = now_ms();
            assert!(r.open_follow(a, show)?);
            assert!(r.last_touched(a, show)?.unwrap() >= before);
            // Marking a season watched touches it, and finishes nothing.
            r.mark_episodes(b, show, &[(1, 1), (1, 2)], true)?;
            assert!(r.last_touched(b, show)?.unwrap() >= before);
            assert!(r.last_finished(b, show, None)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    /// Episodes that play at once are filled in turns: the one that waited
    /// longest goes next, however urgent the others are. One that does not
    /// play yet goes before all of them.
    #[test]
    fn episodes_that_play_already_take_turns() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let start = |letter: char| Job::Prepare {
                info_hash: letter.to_string().repeat(40),
                file: 0,
            };
            let plan = Plan {
                ranges: vec![(0, 100)],
                bytes: 100,
                seconds: 600,
            };
            for (letter, urgency) in [('a', 900), ('b', 800), ('c', 100)] {
                let link = CatalogLink {
                    id: i64::from(u32::from(letter)),
                    episode: None,
                };
                r.tx.execute(
                    "INSERT INTO catalog_titles (id, kind, name, refreshed_ms)
                     VALUES (?1, 'series', 'Show', 0)",
                    [link.id],
                )?;
                let work = r
                    .add_catalog_torrent(&link, "E", &source(letter, 0))?
                    .work()
                    .id;
                let hash = letter.to_string().repeat(40);
                r.save_plan(work, &hash, 0, &plan, Some(Rank::Other), &[])?;
                r.set_plan_state(&hash, 0, PlanState::Ready, 10, 60, None)?;
                r.enqueue(&start(letter), 0, urgency)?;
            }
            let mut order = Vec::new();
            for turn in 0..6 {
                let now = 1000 + turn * 120;
                let job = r.claim(true, now, 1000, &[], 0)?.unwrap().job;
                // As one that gives its turn away: it is due again soon.
                r.yield_job(&job, now + 60, None)?;
                order.push(job);
            }
            let round = [start('a'), start('b'), start('c')];
            assert_eq!(order, [round.clone(), round].concat());
            r.enqueue(&start('d'), 2000, 1)?;
            assert_eq!(r.claim(true, 2000, 1000, &[], 0)?.unwrap().job, start('d'));
            Ok(())
        })
        .unwrap();
    }

    /// The most urgent start goes first, unless its swarm has not answered
    /// yet: then it counts as that much less urgent, behind the ones about
    /// as urgent and still ahead of the ones far behind.
    #[test]
    fn a_start_nobody_answered_goes_behind_the_others() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let start = |letter: &str| Job::Prepare {
                info_hash: letter.repeat(40),
                file: 0,
            };
            let (urgent, other, far) = (start("a"), start("b"), start("c"));
            r.enqueue(&urgent, 10, 900)?;
            r.enqueue(&other, 10, 800)?;
            r.enqueue(&far, 10, 100)?;
            let silent = [urgent.key()];
            let next = |r: &Repo, behind: &[String]| -> Result<Job> {
                let job = r.claim(true, 100, 1000, behind, 500)?.unwrap().job;
                r.yield_job(&job, 10, None)?;
                Ok(job)
            };
            assert_eq!(next(r, &[])?, urgent);
            assert_eq!(next(r, &silent)?, other);
            r.drop_job(&other)?;
            assert_eq!(next(r, &silent)?, urgent, "still ahead of the far one");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn notifications_are_unique_per_profile_and_key() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let (a, b) = (r.create_profile("A")?.id, r.create_profile("B")?.id);
            assert!(r.notify(a, "release:1:1:1", "release", "New", "E1")?);
            assert!(!r.notify(a, "release:1:1:1", "release", "New", "E1 again")?);
            assert!(r.notify(b, "release:1:1:1", "release", "New", "E1")?);
            assert_eq!(r.notifications(a, 10)?.len(), 1);
            r.read_notifications(a)?;
            assert!(r.notifications(a, 10)?[0].read);
            assert!(!r.notifications(b, 10)?[0].read);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn plans_are_shared_and_reserve_cache_space() {
        let mut db = Db::open_in_memory().unwrap();
        let show = series(&mut db, ["2024-01-01", "2024-01-08", "2024-01-15"]);
        db.transaction(|r| {
            let (a, b) = (r.create_profile("A")?.id, r.create_profile("B")?.id);
            let link = CatalogLink {
                id: show,
                episode: Some((1, 1)),
            };
            let work = r
                .add_catalog_torrent(&link, "E1", &source('b', 0))?
                .work()
                .id;
            let hash = "b".repeat(40);
            let plan = Plan {
                ranges: vec![(0, 100), (900, 1000)],
                bytes: 200,
                seconds: 180,
            };
            r.save_plan(work, &hash, 0, &plan, Some(Rank::New), &[a, b])?;
            r.enqueue(
                &Job::Prepare {
                    info_hash: hash.clone(),
                    file: 0,
                },
                0,
                0,
            )?;
            r.set_plan_state(&hash, 0, PlanState::Ready, 200, 180, None)?;
            // The same ranges keep their state. New owners replace the old.
            r.save_plan(work, &hash, 0, &plan, None, &[b])?;
            let saved = r.plan(&hash, 0)?.unwrap();
            assert_eq!(
                (saved.state, saved.owners.clone()),
                (PlanState::Ready, vec![b])
            );
            assert_eq!(r.plan_for_work(work)?.unwrap(), saved);
            assert_eq!(saved.rank, None, "no room for it now");
            // The same bytes for more minutes, as a small file whole.
            let minutes = Plan {
                seconds: 600,
                ..plan.clone()
            };
            r.save_plan(work, &hash, 0, &minutes, None, &[b])?;
            let saved = r.plan(&hash, 0)?.unwrap();
            assert_eq!((saved.plan.seconds, saved.ready_seconds), (600, 600));
            // More of it is wanted: it still plays at once.
            let longer = Plan {
                ranges: vec![(0, 300), (900, 1000)],
                bytes: 400,
                seconds: 300,
            };
            r.set_plan_state(&hash, 0, PlanState::Ready, 200, 180, None)?;
            r.save_plan(work, &hash, 0, &longer, Some(Rank::Next), &[b])?;
            let saved = r.plan(&hash, 0)?.unwrap();
            assert_eq!((saved.state, saved.ready_seconds), (PlanState::Ready, 180));
            assert!(!saved.filled());
            assert_eq!(saved.rank, Some(Rank::Next));
            // Its runtime is known better, and the same minutes are more of it.
            r.set_plan_state(&hash, 0, PlanState::Ready, 400, 300, None)?;
            let measured = Plan {
                ranges: vec![(0, 350), (900, 1000)],
                bytes: 450,
                seconds: 300,
            };
            r.save_plan(work, &hash, 0, &measured, Some(Rank::Next), &[b])?;
            let saved = r.plan(&hash, 0)?.unwrap();
            assert!(!saved.filled(), "{saved:?}");
            r.set_plan_state(&hash, 0, PlanState::Ready, 200, 180, None)?;
            // Less of it is: all of that is here.
            r.save_plan(work, &hash, 0, &plan, Some(Rank::Other), &[b])?;
            let saved = r.plan(&hash, 0)?.unwrap();
            assert_eq!((saved.done, saved.ready_seconds), (200, 180));
            assert!(saved.filled() && !saved.whole());
            // Other ranges of one that does not play yet start over, and of
            // one that was cleared it is not here again.
            for (was, is) in [
                (PlanState::Partial, PlanState::Waiting),
                (PlanState::Stale, PlanState::Stale),
            ] {
                r.set_plan_state(&hash, 0, was, 50, 20, None)?;
                r.save_plan(work, &hash, 0, &longer, Some(Rank::Other), &[b])?;
                let saved = r.plan(&hash, 0)?.unwrap();
                assert_eq!((saved.state, saved.done, saved.ready_seconds), (is, 0, 0));
                r.save_plan(work, &hash, 0, &plan, Some(Rank::Other), &[b])?;
            }
            r.drop_plan(&hash, 0)?;
            assert!(r.plans()?.is_empty());
            assert!(r.jobs()?.is_empty(), "its job goes with it");
            Ok(())
        })
        .unwrap();
    }
}
