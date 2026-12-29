//! The local side of watch sync: a profile's link to a space, the changes
//! waiting to be sent, the last records the space returned and the works
//! where the two disagree.
//!
//! Progress and its queued change are written in one transaction, so a
//! crash never loses one without the other. Records received from the
//! space are applied without queueing them again. Only works matched to a
//! TMDB movie or episode are shared, by key.

use std::collections::{BTreeSet, HashSet};

use anyhow::{Result, anyhow};
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::{ProfileId, WorkId};
use torflix_sync_protocol::{self as protocol, Action, Change, Key, Outcome, Record, State};

use crate::catalog::{CatalogId, CatalogLink};
use crate::repo::{Repo, now_ms};

/// A pending local change, by key, not yet sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    Progress {
        position_ms: u64,
        duration_ms: Option<u64>,
        completed: bool,
    },
    Reset {
        watched: bool,
    },
}

/// A profile's link to a sync space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncLink {
    pub profile: ProfileId,
    pub server: String,
    pub space: String,
    pub device: u64,
    pub enabled: bool,
    pub reviewing: bool,
    pub etag: Option<String>,
    pub linked_ms: i64,
    pub last_success_ms: Option<i64>,
    pub last_error: Option<String>,
    pub failures: u32,
    /// Changes waiting to be sent.
    pub pending: u64,
    /// Ratings, follows and other marks waiting to be sent.
    pub marks: u64,
    /// Settings waiting to be sent, less those from before this was kept.
    pub settings: u64,
}

/// A work where this device and the space disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub key: String,
    /// The title, when it is saved here.
    pub title: Option<String>,
    /// This device's position and watched state.
    pub local: (u64, bool),
    pub remote: Record,
}

/// What this device has of the episode `key` names: position and watched.
pub(crate) struct EpisodeState {
    key: String,
    state: Option<(u64, bool)>,
}

/// What the first merge would do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// Works only this device has watched.
    pub upload: u64,
    /// Works only the space has.
    pub download: u64,
    /// Works both have, differently.
    pub conflicts: Vec<Conflict>,
}

/// Positions closer than this are the same place.
const CLOSE_MS: u64 = 30_000;

fn record_from(row: &Row, at: usize) -> rusqlite::Result<Record> {
    Ok(Record {
        key: row.get(at)?,
        revision: row.get::<_, i64>(at + 1)? as u64,
        generation: row.get::<_, i64>(at + 2)? as u64,
        position_ms: row.get::<_, i64>(at + 3)? as u64,
        duration_ms: row.get::<_, Option<i64>>(at + 4)?.map(|d| d as u64),
        watched: row.get(at + 5)?,
        activity_ms: row.get(at + 6)?,
    })
}

const RECORD: &str = "key, revision, generation, position_ms, duration_ms, watched, activity_ms";

fn operation_id(device: u64) -> String {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).expect("the system's random source");
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{device}-{hex}")
}

impl Repo<'_> {
    // Links

    pub fn link_sync(
        &self,
        profile: ProfileId,
        server: &str,
        space: &str,
        device: u64,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO sync_links (profile_id, server, space, device_id, linked_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![profile.0, server, space, device as i64, now_ms()],
        )?;
        Ok(())
    }

    /// Stop syncing: the link, its queue, versions and conflicts go. Local
    /// history stays.
    pub fn unlink_sync(&self, profile: ProfileId) -> Result<()> {
        self.tx
            .execute("DELETE FROM sync_links WHERE profile_id = ?1", [profile.0])?;
        // The next space has none of the marks and settings yet.
        for table in ["title_marks", "shared_settings"] {
            let unsent = format!("UPDATE {table} SET sent = 0 WHERE profile_id = ?1");
            self.tx.execute(&unsent, [profile.0])?;
        }
        Ok(())
    }

    pub fn set_sync_enabled(&self, profile: ProfileId, enabled: bool) -> Result<()> {
        self.tx.execute(
            "UPDATE sync_links SET enabled = ?2, failures = 0 WHERE profile_id = ?1",
            params![profile.0, enabled],
        )?;
        Ok(())
    }

    pub fn sync_link(&self, profile: ProfileId) -> Result<Option<SyncLink>> {
        Ok(self
            .sync_links()?
            .into_iter()
            .find(|l| l.profile == profile))
    }

    pub fn sync_links(&self) -> Result<Vec<SyncLink>> {
        let mut query = self.tx.prepare_cached(
            "SELECT l.profile_id, l.server, l.space, l.device_id, l.enabled, l.reviewing, l.etag,
                    l.linked_ms, l.last_success_ms, l.last_error, l.failures,
                    (SELECT count(*) FROM sync_outbox o WHERE o.profile_id = l.profile_id),
                    (SELECT count(*) FROM title_marks m
                     WHERE m.profile_id = l.profile_id AND m.sent = 0),
                    (SELECT count(*) FROM shared_settings s
                     WHERE s.profile_id = l.profile_id AND s.sent = 0)
             FROM sync_links l ORDER BY l.profile_id",
        )?;
        let rows = query.query_map([], |r| {
            Ok(SyncLink {
                profile: ProfileId(r.get(0)?),
                server: r.get(1)?,
                space: r.get(2)?,
                device: r.get::<_, i64>(3)? as u64,
                enabled: r.get(4)?,
                reviewing: r.get(5)?,
                etag: r.get(6)?,
                linked_ms: r.get(7)?,
                last_success_ms: r.get(8)?,
                last_error: r.get(9)?,
                failures: r.get(10)?,
                pending: r.get::<_, i64>(11)? as u64,
                marks: r.get::<_, i64>(12)? as u64,
                settings: r.get::<_, i64>(13)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record how a sync attempt ended.
    pub fn sync_finished(&self, profile: ProfileId, error: Option<&str>) -> Result<()> {
        match error {
            None => self.tx.execute(
                "UPDATE sync_links SET last_success_ms = ?2, last_error = NULL, failures = 0
                 WHERE profile_id = ?1",
                params![profile.0, now_ms()],
            )?,
            Some(error) => self.tx.execute(
                "UPDATE sync_links SET last_error = ?2, failures = failures + 1
                 WHERE profile_id = ?1",
                params![profile.0, error],
            )?,
        };
        Ok(())
    }

    // Keys

    /// The shared key of a work matched to a TMDB movie or episode.
    pub fn work_key(&self, work: WorkId) -> Result<Option<String>> {
        let Some(link) = self.work_link(work)? else {
            return Ok(None);
        };
        self.link_key(&link)
    }

    fn link_key(&self, link: &CatalogLink) -> Result<Option<String>> {
        let row: Option<(String, Option<String>)> = self
            .tx
            .query_row(
                "SELECT c.kind, i.value FROM catalog_titles c
                 LEFT JOIN catalog_ids i ON i.title_id = c.id
                     AND i.provider = CASE c.kind WHEN 'movie' THEN 'tmdb-movie' ELSE 'tmdb-tv' END
                 WHERE c.id = ?1",
                [link.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((kind, Some(id))) = row else {
            return Ok(None);
        };
        let Ok(id) = id.parse::<u64>() else {
            return Ok(None);
        };
        Ok(match (kind.as_str(), link.episode) {
            ("movie", None) => Some(protocol::movie_key(id)),
            ("series", Some((season, number))) => Some(protocol::episode_key(id, season, number)),
            _ => None,
        })
    }

    /// The catalog movie or episode a key names, if its title is saved.
    pub(crate) fn key_link(&self, key: &str) -> Result<Option<CatalogLink>> {
        let (provider, id, episode) = match Key::parse(key) {
            Some(Key::Movie(id)) => ("tmdb-movie", id, None),
            Some(Key::Episode {
                series,
                season,
                number,
            }) => ("tmdb-tv", series, Some((season, number))),
            None => return Ok(None),
        };
        Ok(self
            .catalog_by_id(provider, &id.to_string())?
            .map(|id| CatalogLink { id, episode }))
    }

    // Queueing

    /// Queue a change to `work` for a linked profile. Unmatched works and
    /// unlinked profiles queue nothing. Called in the transaction that
    /// changed the progress.
    pub(crate) fn queue_work(
        &self,
        profile: ProfileId,
        work: WorkId,
        change: Pending,
    ) -> Result<()> {
        let Some(key) = self.work_key(work)? else {
            return Ok(());
        };
        self.queue(profile, &key, change, now_ms())
    }

    /// Queue a change to the episode `link` names, which may have no work.
    pub(crate) fn queue_episode(
        &self,
        profile: ProfileId,
        link: &CatalogLink,
        change: Pending,
    ) -> Result<()> {
        let Some(key) = self.link_key(link)? else {
            return Ok(());
        };
        self.queue(profile, &key, change, now_ms())
    }

    fn queue(&self, profile: ProfileId, key: &str, change: Pending, at_ms: i64) -> Result<()> {
        let device: Option<i64> = self
            .tx
            .query_row(
                "SELECT device_id FROM sync_links WHERE profile_id = ?1",
                [profile.0],
                |r| r.get(0),
            )
            .optional()?;
        let Some(device) = device else {
            return Ok(());
        };
        let generation = self.local_generation(profile, key)?;
        match change {
            Pending::Progress {
                position_ms,
                duration_ms,
                completed,
            } => {
                // Unsent checkpoints of a work collapse into the latest. A
                // completion among them stays a completion.
                let earlier: Option<(i64, bool)> = self
                    .tx
                    .query_row(
                        "SELECT id, completed FROM sync_outbox
                         WHERE profile_id = ?1 AND key = ?2 AND kind = 'progress'
                           AND base IS NULL AND generation = ?3
                         ORDER BY id DESC LIMIT 1",
                        params![profile.0, key, generation as i64],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let later = self.tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM sync_outbox WHERE profile_id = ?1 AND key = ?2
                                        AND id > ?3)",
                    params![profile.0, key, earlier.map_or(i64::MAX, |(id, _)| id)],
                    |r| r.get::<_, bool>(0),
                )?;
                if let Some((id, done)) = earlier.filter(|_| !later) {
                    self.tx.execute(
                        "UPDATE sync_outbox SET position_ms = ?2, duration_ms = ?3,
                             completed = ?4, activity_ms = ?5 WHERE id = ?1",
                        params![
                            id,
                            position_ms as i64,
                            duration_ms.map(|d| d as i64),
                            completed || done,
                            at_ms
                        ],
                    )?;
                    return Ok(());
                }
                self.tx.execute(
                    "INSERT INTO sync_outbox (profile_id, op, key, generation, kind, position_ms,
                                              duration_ms, completed, activity_ms)
                     VALUES (?1, ?2, ?3, ?4, 'progress', ?5, ?6, ?7, ?8)",
                    params![
                        profile.0,
                        operation_id(device as u64),
                        key,
                        generation as i64,
                        position_ms as i64,
                        duration_ms.map(|d| d as i64),
                        completed,
                        at_ms
                    ],
                )?;
            }
            Pending::Reset { watched } => {
                self.tx.execute(
                    "INSERT INTO sync_outbox (profile_id, op, key, generation, kind, watched,
                                              activity_ms)
                     VALUES (?1, ?2, ?3, ?4, 'reset', ?5, ?6)",
                    params![
                        profile.0,
                        operation_id(device as u64),
                        key,
                        generation as i64 + 1,
                        watched,
                        at_ms
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// The generation local progress is in: the space's last one applied
    /// here, or a reset queued since. A newer one received but not yet
    /// applied does not count, so playback from before it stays stale.
    fn local_generation(&self, profile: ProfileId, key: &str) -> Result<u64> {
        let generation: i64 = self.tx.query_row(
            "SELECT max(ifnull((SELECT applied_generation FROM sync_versions
                                WHERE profile_id = ?1 AND key = ?2), 0),
                        ifnull((SELECT max(generation) FROM sync_outbox
                                WHERE profile_id = ?1 AND key = ?2), 0))",
            params![profile.0, key],
            |r| r.get(0),
        )?;
        Ok(generation as u64)
    }

    // Sending

    /// The next changes to send: the oldest one of each work, up to
    /// `limit`. Each is stamped with the revision it is based on the first
    /// time it is sent, and sent the same way until answered.
    pub fn outbox(&self, profile: ProfileId, limit: usize) -> Result<Vec<Change>> {
        // Nothing is sent until the viewer has reviewed the first merge.
        if self.sync_link(profile)?.is_none_or(|l| l.reviewing) {
            return Ok(Vec::new());
        }
        let mut query = self.tx.prepare_cached(
            "SELECT o.id, o.op, o.key, o.generation, o.kind, o.position_ms, o.duration_ms,
                    o.completed, o.watched, o.activity_ms, o.base,
                    ifnull(v.revision, 0)
             FROM sync_outbox o
             LEFT JOIN sync_versions v ON v.profile_id = o.profile_id AND v.key = o.key
             WHERE o.profile_id = ?1
               AND o.id = (SELECT min(id) FROM sync_outbox f
                           WHERE f.profile_id = o.profile_id AND f.key = o.key)
               -- A work in conflict waits for the viewer's choice.
               AND NOT EXISTS (SELECT 1 FROM sync_conflicts c
                               WHERE c.profile_id = o.profile_id AND c.key = o.key)
             ORDER BY o.id LIMIT ?2",
        )?;
        let rows = query.query_map(params![profile.0, limit as i64], |r| {
            let kind: String = r.get(4)?;
            let base: Option<i64> = r.get(10)?;
            let known: i64 = r.get(11)?;
            Ok((
                r.get::<_, i64>(0)?,
                base.is_none(),
                Change {
                    op: r.get(1)?,
                    key: r.get(2)?,
                    base: base.unwrap_or(known) as u64,
                    generation: r.get::<_, i64>(3)? as u64,
                    activity_ms: r.get(9)?,
                    action: if kind == "reset" {
                        Action::Reset { watched: r.get(8)? }
                    } else {
                        Action::Progress {
                            position_ms: r.get::<_, i64>(5)? as u64,
                            duration_ms: r.get::<_, Option<i64>>(6)?.map(|d| d as u64),
                            completed: r.get(7)?,
                        }
                    },
                },
            ))
        })?;
        let mut changes = Vec::new();
        for row in rows {
            let (id, unsent, change) = row?;
            if unsent {
                self.tx.execute(
                    "UPDATE sync_outbox SET base = ?2 WHERE id = ?1",
                    params![id, change.base as i64],
                )?;
            }
            changes.push(change);
        }
        Ok(changes)
    }

    /// Apply the space's answers to changes from [`Repo::outbox`]. Returns
    /// whether local progress changed.
    pub fn sync_answered(&self, profile: ProfileId, answers: &[(Change, Outcome)]) -> Result<bool> {
        let mut changed = false;
        for (change, outcome) in answers {
            self.tx.execute(
                "DELETE FROM sync_outbox WHERE profile_id = ?1 AND op = ?2",
                params![profile.0, change.op],
            )?;
            match outcome {
                Outcome::Applied { record } => {
                    self.save_version(profile, record, true)?;
                }
                Outcome::Invalid { reason } => {
                    log::warn!("The sync space refused a change: {reason}");
                }
                Outcome::Stale { record } => {
                    self.save_version(profile, record, false)?;
                    changed |= self.reconcile(profile, change, record)?;
                }
            }
        }
        Ok(changed)
    }

    /// A change the space did not apply: adopt its record when that is
    /// clearly right, else keep both for the viewer.
    fn reconcile(&self, profile: ProfileId, change: &Change, record: &Record) -> Result<bool> {
        let adopt = match change.action {
            // A reset there, or a finish in the same viewing: theirs wins.
            Action::Progress { position_ms, .. } => {
                record.generation > change.generation
                    || record.watched
                    || position_ms.abs_diff(record.position_ms) <= CLOSE_MS
            }
            // Both reset it the same way.
            Action::Reset { watched } => watched == record.watched && record.position_ms == 0,
        };
        // A mark made since stands: it is sent next and answered on its
        // own. Checkpoints before it were made from the replaced state.
        let mark: Option<i64> = self.tx.query_row(
            "SELECT min(id) FROM sync_outbox WHERE profile_id = ?1 AND key = ?2 AND kind = 'reset'",
            params![profile.0, change.key],
            |r| r.get(0),
        )?;
        if let Some(mark) = mark {
            self.tx.execute(
                "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2 AND kind = 'progress'
                   AND id < ?3",
                params![profile.0, change.key, mark],
            )?;
            return Ok(false);
        }
        // Later checkpoints were made from the state just replaced; this
        // device's side is its progress now.
        self.tx.execute(
            "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2",
            params![profile.0, change.key],
        )?;
        if adopt {
            return self.apply_record(profile, record);
        }
        self.open_conflict(profile, record)?;
        Ok(false)
    }

    /// Keep both sides of a work for the viewer to choose.
    fn open_conflict(&self, profile: ProfileId, record: &Record) -> Result<()> {
        self.tx.execute(
            &format!(
                "INSERT INTO sync_conflicts (profile_id, {RECORD}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT DO UPDATE SET revision = excluded.revision,
                     generation = excluded.generation, position_ms = excluded.position_ms,
                     duration_ms = excluded.duration_ms, watched = excluded.watched,
                     activity_ms = excluded.activity_ms"
            ),
            params![
                profile.0,
                record.key,
                record.revision as i64,
                record.generation as i64,
                record.position_ms as i64,
                record.duration_ms.map(|d| d as i64),
                record.watched,
                record.activity_ms
            ],
        )?;
        Ok(())
    }

    /// Keep the space's latest record of a work. `applied` when local
    /// progress already matches it.
    fn save_version(&self, profile: ProfileId, record: &Record, applied: bool) -> Result<()> {
        let saved = self.tx.execute(
            &format!(
                "INSERT INTO sync_versions (profile_id, {RECORD})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT DO UPDATE SET revision = excluded.revision,
                     generation = excluded.generation, position_ms = excluded.position_ms,
                     duration_ms = excluded.duration_ms, watched = excluded.watched,
                     activity_ms = excluded.activity_ms
                 WHERE excluded.revision >= sync_versions.revision"
            ),
            params![
                profile.0,
                record.key,
                record.revision as i64,
                record.generation as i64,
                record.position_ms as i64,
                record.duration_ms.map(|d| d as i64),
                record.watched,
                record.activity_ms
            ],
        )?;
        // An older answer than the record already known applies nothing.
        if applied && saved > 0 {
            self.mark_applied(profile, &record.key)?;
        }
        Ok(())
    }

    // Receiving

    /// Merge the space's records. Works with a change waiting or a conflict
    /// keep this device's state until that is settled. During the first
    /// review nothing is applied. Returns whether local progress changed.
    pub fn sync_merge(
        &self,
        profile: ProfileId,
        state: &State,
        etag: Option<&str>,
    ) -> Result<bool> {
        let Some(link) = self.sync_link(profile)? else {
            return Err(anyhow!("This profile is not linked"));
        };
        let mut changed = false;
        for record in &state.records {
            let known: Option<i64> = self
                .tx
                .query_row(
                    "SELECT revision FROM sync_versions WHERE profile_id = ?1 AND key = ?2",
                    params![profile.0, record.key],
                    |r| r.get(0),
                )
                .optional()?;
            if known.is_some_and(|k| k as u64 >= record.revision) {
                continue;
            }
            self.save_version(profile, record, false)?;
            if !link.reviewing && !self.held(profile, &record.key)? {
                self.apply_record(profile, record)?;
                // It is part of the history even if its title is not saved.
                changed = true;
            }
        }
        changed |= self.apply_waiting(profile)?;
        self.tx.execute(
            "UPDATE sync_links SET etag = ?2 WHERE profile_id = ?1",
            params![profile.0, etag],
        )?;
        Ok(changed)
    }

    /// A change waiting or a conflict holds a work's local state.
    fn held(&self, profile: ProfileId, key: &str) -> Result<bool> {
        Ok(self.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM sync_outbox WHERE profile_id = ?1 AND key = ?2)
                 OR EXISTS (SELECT 1 FROM sync_conflicts WHERE profile_id = ?1 AND key = ?2)",
            params![profile.0, key],
            |r| r.get(0),
        )?)
    }

    /// Apply records that arrived before their title was saved here.
    pub(crate) fn apply_waiting(&self, profile: ProfileId) -> Result<bool> {
        if self.sync_link(profile)?.is_none_or(|l| l.reviewing) {
            return Ok(false);
        }
        let waiting: Vec<Record> = {
            let mut query = self.tx.prepare_cached(&format!(
                "SELECT {RECORD} FROM sync_versions WHERE profile_id = ?1
                   AND ifnull(applied_revision, -1) < revision"
            ))?;
            query
                .query_map([profile.0], |r| record_from(r, 0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut changed = false;
        for record in waiting {
            if !self.held(profile, &record.key)? {
                changed |= self.apply_record(profile, &record)?;
            }
        }
        Ok(changed)
    }

    /// Make local progress match a record, without queueing it. A newer
    /// generation invalidates checkpoints from a player still open here.
    fn apply_record(&self, profile: ProfileId, record: &Record) -> Result<bool> {
        let Some(link) = self.key_link(&record.key)? else {
            return Ok(false);
        };
        let Some(work) = self.work_for(&link)? else {
            // An episode not in the library still gets its watched mark.
            if let Some((season, number)) = link.episode {
                self.tx.execute(
                    "INSERT INTO episode_marks (profile_id, catalog_id, season, number, watched,
                                                marked_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT DO UPDATE SET watched = excluded.watched,
                                               marked_ms = excluded.marked_ms",
                    params![
                        profile.0,
                        link.id,
                        season,
                        number,
                        record.watched,
                        record.activity_ms
                    ],
                )?;
                self.mark_applied(profile, &record.key)?;
                return Ok(true);
            }
            return Ok(false);
        };
        let previous: Option<i64> = self
            .tx
            .query_row(
                "SELECT applied_generation FROM sync_versions WHERE profile_id = ?1 AND key = ?2",
                params![profile.0, record.key],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let reset = match previous {
            Some(generation) => (generation as u64) < record.generation,
            None => record.generation > 0,
        };
        let current = self.progress(profile, work.id)?;
        let same = current.position_ms.abs_diff(record.position_ms) == 0
            && current.watched == record.watched;
        if !same || reset {
            self.tx.execute(
                "INSERT INTO progress (profile_id, work_id, position_ms, duration_ms, watched,
                                       watched_ms, last_played_ms, revision)
                 VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?5 THEN ?6 END, ?6, ?7)
                 ON CONFLICT (profile_id, work_id) DO UPDATE SET
                     position_ms = excluded.position_ms,
                     duration_ms = coalesce(excluded.duration_ms, duration_ms),
                     watched = excluded.watched,
                     watched_ms = CASE WHEN excluded.watched
                                       THEN coalesce(watched_ms, excluded.watched_ms) END,
                     last_played_ms = max(ifnull(last_played_ms, 0), excluded.last_played_ms),
                     revision = revision + ?8",
                params![
                    profile.0,
                    work.id.0,
                    record.position_ms as i64,
                    record.duration_ms.map(|d| d as i64),
                    record.watched,
                    record.activity_ms,
                    i64::from(reset),
                    i64::from(reset),
                ],
            )?;
        }
        // A series-page mark follows too, even when progress already matched.
        if let Some((season, number)) = link.episode {
            self.tx.execute(
                "UPDATE episode_marks SET watched = ?5, marked_ms = ?6
                 WHERE profile_id = ?1 AND catalog_id = ?2 AND season = ?3 AND number = ?4
                   AND watched != ?5",
                params![
                    profile.0,
                    link.id,
                    season,
                    number,
                    record.watched,
                    record.activity_ms
                ],
            )?;
        }
        self.mark_applied(profile, &record.key)?;
        Ok(!same || reset)
    }

    fn mark_applied(&self, profile: ProfileId, key: &str) -> Result<()> {
        self.tx.execute(
            "UPDATE sync_versions SET applied_revision = revision, applied_generation = generation
             WHERE profile_id = ?1 AND key = ?2",
            params![profile.0, key],
        )?;
        Ok(())
    }

    // Episodes numbered otherwise

    /// What this device would share of each of `numbers`, if `profile` is
    /// linked. See [`Repo::share_moved`].
    pub(crate) fn episode_states(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        numbers: &BTreeSet<(u32, u32)>,
    ) -> Result<Vec<EpisodeState>> {
        if self.sync_link(profile)?.is_none() {
            return Ok(Vec::new());
        }
        let mut states = Vec::new();
        for &number in numbers {
            let link = CatalogLink {
                id: catalog,
                episode: Some(number),
            };
            if let Some(key) = self.link_key(&link)? {
                let state = self.local_state(profile, &key)?;
                states.push(EpisodeState { key, state });
            }
        }
        Ok(states)
    }

    /// Share what changed of these episodes since they were read: another
    /// one has the number now. What was waiting to be sent, or for a choice
    /// of the viewer, was about the one that had it.
    pub(crate) fn share_moved(&self, profile: ProfileId, before: &[EpisodeState]) -> Result<()> {
        let reviewing = self.sync_link(profile)?.is_some_and(|l| l.reviewing);
        for EpisodeState { key, state } in before {
            let now = self.local_state(profile, key)?;
            if now == *state {
                continue;
            }
            let waiting: i64 = self.tx.query_row(
                "SELECT ifnull(max(id), 0) FROM sync_outbox WHERE profile_id = ?1 AND key = ?2",
                params![profile.0, key],
                |r| r.get(0),
            )?;
            let (position_ms, watched) = now.unwrap_or((0, false));
            // The end of the first review shares what there is then.
            if !reviewing {
                self.mark_applied(profile, key)?;
                // Queued before the ones it replaces go, so that it comes
                // after one the space may have had without us knowing.
                let at = self.local_activity(profile, key)?;
                self.queue(profile, key, Pending::Reset { watched }, at)?;
            }
            self.tx.execute(
                "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2 AND id <= ?3",
                params![profile.0, key, waiting],
            )?;
            self.tx.execute(
                "DELETE FROM sync_conflicts WHERE profile_id = ?1 AND key = ?2",
                params![profile.0, key],
            )?;
            if reviewing {
                continue;
            }
            let at = self.local_activity(profile, key)?;
            if position_ms > 0 {
                let duration_ms = match self.key_link(key)? {
                    Some(link) => match self.work_for(&link)? {
                        Some(work) => self.progress(profile, work.id)?.duration_ms,
                        None => None,
                    },
                    None => None,
                };
                self.queue(
                    profile,
                    key,
                    Pending::Progress {
                        position_ms,
                        duration_ms,
                        completed: false,
                    },
                    at,
                )?;
            }
        }
        Ok(())
    }

    // Conflicts and the first merge

    /// The title of a key, if saved here.
    fn key_title(&self, key: &str) -> Result<Option<String>> {
        let Some(link) = self.key_link(key)? else {
            return Ok(None);
        };
        let name: Option<String> = self
            .tx
            .query_row(
                "SELECT name FROM catalog_titles WHERE id = ?1",
                [link.id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(name.map(|name| match link.episode {
            Some((season, number)) => format!("{name} S{season} E{number}"),
            None => name,
        }))
    }

    /// This device's progress for a key: position and watched. An episode
    /// with no library title has its series-page mark.
    fn local_state(&self, profile: ProfileId, key: &str) -> Result<Option<(u64, bool)>> {
        let Some(link) = self.key_link(key)? else {
            return Ok(None);
        };
        // A series-page mark counts as watched, as on the series page.
        let marked = match link.episode {
            Some((season, number)) => self
                .tx
                .query_row(
                    "SELECT watched FROM episode_marks
                     WHERE profile_id = ?1 AND catalog_id = ?2 AND season = ?3 AND number = ?4",
                    params![profile.0, link.id, season, number],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(false),
            None => false,
        };
        let (position, watched) = match self.work_for(&link)? {
            Some(work) => {
                let p = self.progress(profile, work.id)?;
                (p.position_ms, p.watched || marked)
            }
            None => (0, marked),
        };
        Ok((position > 0 || watched).then_some((position, watched)))
    }

    /// When this device last played or marked what a key names. Linking
    /// shares it with that time: it was not watched again just now.
    fn local_activity(&self, profile: ProfileId, key: &str) -> Result<i64> {
        let Some(link) = self.key_link(key)? else {
            return Ok(now_ms());
        };
        let work = self.work_for(&link)?.map(|work| work.id.0);
        let (season, number) = link.episode.unzip();
        let at: Option<i64> = self.tx.query_row(
            "SELECT max(at) FROM (
                 SELECT max(ifnull(watched_ms, 0), ifnull(last_played_ms, 0)) AS at
                 FROM progress WHERE profile_id = ?1 AND work_id = ?2
                 UNION ALL
                 SELECT marked_ms FROM episode_marks
                 WHERE profile_id = ?1 AND catalog_id = ?3 AND season = ?4 AND number = ?5)",
            params![profile.0, work, link.id, season, number],
            |r| r.get(0),
        )?;
        Ok(at.filter(|at| *at > 0).unwrap_or_else(now_ms))
    }

    /// The space's latest record of a key.
    fn latest(&self, profile: ProfileId, key: &str) -> Result<Option<Record>> {
        Ok(self
            .tx
            .query_row(
                &format!("SELECT {RECORD} FROM sync_versions WHERE profile_id = ?1 AND key = ?2"),
                params![profile.0, key],
                |r| record_from(r, 0),
            )
            .optional()?)
    }

    /// Works in conflict, each with the space's latest record.
    pub fn sync_conflicts(&self, profile: ProfileId) -> Result<Vec<Conflict>> {
        let records: Vec<Record> = {
            let mut query = self.tx.prepare_cached(&format!(
                "SELECT {RECORD} FROM sync_conflicts WHERE profile_id = ?1 ORDER BY key"
            ))?;
            query
                .query_map([profile.0], |r| record_from(r, 0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut conflicts = Vec::new();
        for opened in records {
            let remote = self.latest(profile, &opened.key)?.unwrap_or(opened);
            conflicts.push(Conflict {
                title: self.key_title(&remote.key)?,
                local: self
                    .local_state(profile, &remote.key)?
                    .unwrap_or((0, false)),
                key: remote.key.clone(),
                remote,
            });
        }
        Ok(conflicts)
    }

    /// Settle a conflict: keep this device's state, sending it on top of
    /// the space's latest, or take the space's latest.
    pub fn resolve_conflict(&self, profile: ProfileId, key: &str, keep_local: bool) -> Result<()> {
        let removed = self.tx.execute(
            "DELETE FROM sync_conflicts WHERE profile_id = ?1 AND key = ?2",
            params![profile.0, key],
        )?;
        let Some(remote) = self.latest(profile, key)?.filter(|_| removed > 0) else {
            return Err(anyhow!("No such conflict"));
        };
        if keep_local {
            self.keep_local(profile, &remote)
        } else {
            // Checkpoints held during the conflict lose to the choice.
            self.tx.execute(
                "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2",
                params![profile.0, key],
            )?;
            self.apply_record(profile, &remote).map(|_| ())
        }
    }

    /// Queue this device's state of `remote`'s work on top of it.
    fn keep_local(&self, profile: ProfileId, remote: &Record) -> Result<()> {
        let (position_ms, watched) = self
            .local_state(profile, &remote.key)?
            .unwrap_or((0, false));
        let link = self.key_link(&remote.key)?;
        let duration_ms = match &link {
            Some(link) => match self.work_for(link)? {
                Some(work) => self.progress(profile, work.id)?.duration_ms,
                None => None,
            },
            None => None,
        };
        // Changes held during the conflict are older than the choice, and
        // an answer to one would undo it. The state below includes them.
        self.tx.execute(
            "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2",
            params![profile.0, remote.key],
        )?;
        // This device has seen the space's record and overrides it, so its
        // changes are made from that generation.
        self.mark_applied(profile, &remote.key)?;
        let at = self.local_activity(profile, &remote.key)?;
        // A watched flag in the space is cleared only by a reset.
        if position_ms == 0 || (remote.watched && !watched) {
            self.queue(profile, &remote.key, Pending::Reset { watched }, at)?;
        }
        if position_ms > 0 {
            self.queue(
                profile,
                &remote.key,
                Pending::Progress {
                    position_ms,
                    duration_ms,
                    completed: watched && !remote.watched,
                },
                at,
            )?;
        }
        Ok(())
    }

    /// What the first merge would do with the records the space returned.
    pub fn sync_preview(&self, profile: ProfileId) -> Result<Preview> {
        let mut preview = Preview::default();
        let remote: Vec<Record> = {
            let mut query = self.tx.prepare_cached(&format!(
                "SELECT {RECORD} FROM sync_versions WHERE profile_id = ?1 ORDER BY key"
            ))?;
            query
                .query_map([profile.0], |r| record_from(r, 0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut seen = HashSet::new();
        for record in remote {
            seen.insert(record.key.clone());
            match self.local_state(profile, &record.key)? {
                None => preview.download += 1,
                Some((position, watched))
                    if watched != record.watched
                        || position.abs_diff(record.position_ms) > CLOSE_MS =>
                {
                    preview.conflicts.push(Conflict {
                        title: self.key_title(&record.key)?,
                        key: record.key.clone(),
                        local: (position, watched),
                        remote: record,
                    })
                }
                Some(_) => {}
            }
        }
        for (key, _) in self.local_changes(profile)? {
            if !seen.contains(&key) {
                preview.upload += 1;
            }
        }
        Ok(preview)
    }

    /// The change that shares each work this profile has progress on, and
    /// each other episode it marked watched from a series page.
    fn local_changes(&self, profile: ProfileId) -> Result<Vec<(String, Pending)>> {
        let works: Vec<WorkId> = {
            let mut query = self.tx.prepare_cached(
                "SELECT work_id FROM progress WHERE profile_id = ?1
                   AND (position_ms > 0 OR watched = 1) ORDER BY work_id",
            )?;
            query
                .query_map([profile.0], |r| Ok(WorkId(r.get(0)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut changes = Vec::new();
        for work in works {
            if let Some(key) = self.work_key(work)?
                && let Some((position_ms, watched)) = self.local_state(profile, &key)?
            {
                changes.push((
                    key,
                    Pending::Progress {
                        position_ms,
                        duration_ms: self.progress(profile, work)?.duration_ms,
                        completed: watched,
                    },
                ));
            }
        }
        let shared: HashSet<String> = changes.iter().map(|(key, _)| key.clone()).collect();
        let marks: Vec<CatalogLink> = {
            let mut query = self.tx.prepare_cached(
                "SELECT catalog_id, season, number FROM episode_marks
                 WHERE profile_id = ?1 AND watched = 1 ORDER BY catalog_id, season, number",
            )?;
            query
                .query_map([profile.0], |r| {
                    Ok(CatalogLink {
                        id: r.get(0)?,
                        episode: Some((r.get(1)?, r.get(2)?)),
                    })
                })?
                .collect::<rusqlite::Result<_>>()?
        };
        for link in marks {
            if let Some(key) = self.link_key(&link)?
                && !shared.contains(&key)
            {
                changes.push((key, Pending::Reset { watched: true }));
            }
        }
        Ok(changes)
    }

    /// Finish the first merge: works only here are uploaded, works only in
    /// the space are applied here, and for each work both have differently
    /// the viewer's choice wins: this device's state for keys in
    /// `keep_local`, the space's otherwise. Nothing in the space is cleared.
    pub fn finish_review(&self, profile: ProfileId, keep_local: &HashSet<String>) -> Result<()> {
        let preview = self.sync_preview(profile)?;
        for conflict in &preview.conflicts {
            if keep_local.contains(&conflict.key) {
                self.keep_local(profile, &conflict.remote)?;
            } else {
                // Playback during the review loses to the viewer's choice.
                self.tx.execute(
                    "DELETE FROM sync_outbox WHERE profile_id = ?1 AND key = ?2",
                    params![profile.0, conflict.key],
                )?;
            }
        }
        let known: HashSet<String> = {
            let mut query = self
                .tx
                .prepare_cached("SELECT key FROM sync_versions WHERE profile_id = ?1")?;
            query
                .query_map([profile.0], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (key, change) in self.local_changes(profile)? {
            if !known.contains(&key) {
                let at = self.local_activity(profile, &key)?;
                self.queue(profile, &key, change, at)?;
            }
        }
        self.tx.execute(
            "UPDATE sync_links SET reviewing = 0 WHERE profile_id = ?1",
            [profile.0],
        )?;
        // Everything else the space has applies here now.
        self.apply_waiting(profile)?;
        Ok(())
    }

    /// Finish the first merge if there is nothing to choose: this device or
    /// the space has no history yet. With history on both sides the viewer
    /// looks first, even where nothing differs: a code from somebody else's
    /// profile would mix the two for good. `marked` when the space has
    /// ratings or other marks. Returns whether it was finished.
    pub fn finish_plain_review(&self, profile: ProfileId, marked: bool) -> Result<bool> {
        let Some(link) = self.sync_link(profile)?.filter(|l| l.reviewing) else {
            return Ok(false);
        };
        let no_records: bool = self.tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sync_versions WHERE profile_id = ?1)",
            [profile.0],
            |r| r.get(0),
        )?;
        let empty_device = link.marks == 0 && self.local_changes(profile)?.is_empty();
        if (marked || !no_records) && !empty_device {
            return Ok(false);
        }
        self.finish_review(profile, &HashSet::new())?;
        Ok(true)
    }

    /// Apply records received for a work's key before the work was saved
    /// here, for every linked profile not reviewing or holding it.
    pub(crate) fn apply_synced_work(&self, work: WorkId) -> Result<()> {
        let Some(key) = self.work_key(work)? else {
            return Ok(());
        };
        let profiles: Vec<ProfileId> = {
            let mut query = self.tx.prepare_cached(
                "SELECT v.profile_id FROM sync_versions v
                 JOIN sync_links l ON l.profile_id = v.profile_id
                 WHERE v.key = ?1 AND l.reviewing = 0",
            )?;
            query
                .query_map([&key], |r| Ok(ProfileId(r.get(0)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        for profile in profiles {
            if self.held(profile, &key)? {
                continue;
            }
            let Some(record) = self.latest(profile, &key)? else {
                continue;
            };
            // A file played before it was matched has history of its own:
            // the viewer chooses when the two differ. A series-page mark is
            // not the file's history.
            let p = self.progress(profile, work)?;
            if (p.position_ms > 0 || p.watched)
                && (p.watched != record.watched
                    || p.position_ms.abs_diff(record.position_ms) > CLOSE_MS)
            {
                self.open_conflict(profile, &record)?
            } else {
                self.apply_record(profile, &record)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
