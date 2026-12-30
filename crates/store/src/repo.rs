//! Typed queries over one transaction.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, Params, Row, Transaction, params};
use torflix_core::model::{profile_name, title_from_path, work_title};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_core::{
    DeviceSettings, Profile, ProfileId, ProfileSettings, Progress, Work, WorkId, WorkKind,
};

use crate::cache::{Catalogs, LastHistory};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Whether a checkpoint was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Saved,
    /// An explicit mark happened after this playback began.
    Stale,
}

pub struct Repo<'a> {
    pub(crate) tx: Tx<'a>,
    pub(crate) catalogs: &'a Catalogs,
    pub(crate) last: &'a LastHistory,
}

/// A transaction that keeps every statement it prepares for the next time.
#[derive(Clone, Copy)]
pub(crate) struct Tx<'a>(&'a Transaction<'a>);

impl<'a> std::ops::Deref for Tx<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Tx<'_> {
    pub fn execute(&self, sql: &str, params: impl Params) -> rusqlite::Result<usize> {
        self.0.prepare_cached(sql)?.execute(params)
    }

    pub fn query_row<T>(
        &self,
        sql: &str,
        params: impl Params,
        read: impl FnOnce(&Row) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.0.prepare_cached(sql)?.query_row(params, read)
    }
}

/// Every work has a row in exactly one of `local_files` and `torrent_files`.
const WORK_COLUMNS: &str =
    "w.id, w.title, w.provisional, f.path, f.size, t.info_hash, t.file_index, t.path, t.size";
const WORKS: &str = "works w LEFT JOIN local_files f ON f.work_id = w.id
                     LEFT JOIN torrent_files t ON t.work_id = w.id";
const SOURCES: &str = "LEFT JOIN local_files f ON f.work_id = w.id
                       LEFT JOIN torrent_files t ON t.work_id = w.id";
/// Columns after the work's.
const AFTER_WORK: usize = 9;
const PROGRESS_COLUMNS: &str =
    "p.position_ms, p.duration_ms, p.watched, p.last_played_ms, p.revision";

fn work(row: &Row, at: usize) -> rusqlite::Result<Work> {
    let kind = match row.get::<_, Option<String>>(at + 3)? {
        Some(path) => WorkKind::LocalFile {
            path: PathBuf::from(path),
            size: row.get::<_, i64>(at + 4)? as u64,
        },
        None => WorkKind::Torrent {
            info_hash: row.get(at + 5)?,
            file: row.get::<_, i64>(at + 6)? as usize,
            path: row.get(at + 7)?,
            size: row.get::<_, i64>(at + 8)? as u64,
        },
    };
    Ok(Work {
        id: WorkId(row.get(at)?),
        title: row.get(at + 1)?,
        provisional: row.get(at + 2)?,
        kind,
    })
}

/// One file of a torrent, chosen for import or as a replacement source.
#[derive(Clone, Debug)]
pub struct NewTorrent {
    /// Lowercase hex.
    pub info_hash: String,
    /// The torrent's own name.
    pub name: String,
    /// The complete .torrent.
    pub metainfo: Vec<u8>,
    pub file: usize,
    pub path: String,
    pub size: u64,
}

/// What an import did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Imported {
    Added(Work),
    /// That file of that torrent was already in the library.
    Existing(Work),
}

impl Imported {
    pub fn work(&self) -> &Work {
        match self {
            Self::Added(work) | Self::Existing(work) => work,
        }
    }
}

/// Columns may be NULL from a LEFT JOIN, which means no history yet.
fn progress(row: &Row, at: usize) -> rusqlite::Result<Progress> {
    Ok(Progress {
        position_ms: row.get::<_, Option<i64>>(at)?.unwrap_or(0) as u64,
        duration_ms: row.get::<_, Option<i64>>(at + 1)?.map(|d| d as u64),
        watched: row.get::<_, Option<bool>>(at + 2)?.unwrap_or(false),
        last_played_ms: row.get(at + 3)?,
        revision: row.get::<_, Option<i64>>(at + 4)?.unwrap_or(0),
    })
}

fn positive(value: Option<u64>) -> Option<i64> {
    value.filter(|v| *v > 0).map(|v| v as i64)
}

impl<'a> Repo<'a> {
    pub(crate) fn new(
        tx: &'a Transaction<'a>,
        catalogs: &'a Catalogs,
        last: &'a LastHistory,
    ) -> Self {
        Self {
            tx: Tx(tx),
            catalogs,
            last,
        }
    }

    // Profiles

    pub fn profiles(&self) -> Result<Vec<Profile>> {
        let mut statement = self
            .tx
            .prepare_cached("SELECT id, name FROM profiles ORDER BY created_ms, id")?;
        let rows = statement.query_map([], |row| {
            Ok(Profile {
                id: ProfileId(row.get(0)?),
                name: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_profile(&self, name: &str) -> Result<Profile> {
        let name = profile_name(name).map_err(|e| anyhow!(e))?;
        let taken: bool = self.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM profiles WHERE name = ?1)",
            [&name],
            |r| r.get(0),
        )?;
        if taken {
            bail!("A profile named {name} already exists");
        }
        // By the time and not the next free number: what is still on its way
        // for a deleted profile must not reach the one made after it.
        self.tx.execute(
            "INSERT INTO profiles (id, name, created_ms)
             SELECT max(?2, coalesce(max(id), 0) + 1), ?1, ?2 FROM profiles",
            params![name, now_ms()],
        )?;
        let id = ProfileId(self.tx.last_insert_rowid());
        Ok(Profile { id, name })
    }

    /// Everything that is this profile's own goes with it. Release what it
    /// keeps downloaded first: the files would stay.
    pub fn delete_profile(&self, id: ProfileId) -> Result<()> {
        self.tx
            .execute("DELETE FROM profiles WHERE id = ?1", [id.0])?;
        Ok(())
    }

    /// Record that this profile is active, for the next launch.
    pub fn use_profile(&self, id: ProfileId) -> Result<()> {
        let changed = self.tx.execute(
            "UPDATE profiles SET last_used_ms = ?2 WHERE id = ?1",
            params![id.0, now_ms()],
        )?;
        if changed == 0 {
            bail!("That profile no longer exists");
        }
        Ok(())
    }

    pub fn last_used_profile(&self) -> Result<Option<ProfileId>> {
        Ok(self
            .tx
            .query_row(
                "SELECT id FROM profiles WHERE last_used_ms IS NOT NULL
                 ORDER BY last_used_ms DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .map(ProfileId))
    }

    // Settings

    pub fn profile_settings(&self, id: ProfileId) -> Result<ProfileSettings> {
        let json: Option<String> = self
            .tx
            .query_row(
                "SELECT json FROM profile_settings WHERE profile_id = ?1",
                [id.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(load(json, "profile"))
    }

    pub fn save_profile_settings(&self, id: ProfileId, settings: &ProfileSettings) -> Result<()> {
        settings.validate().map_err(describe)?;
        self.note_settings(id, &self.profile_settings(id)?, settings)?;
        self.write_profile_settings(id, settings)
    }

    /// Save what the viewer changed between `before` and `after`. Another
    /// device may have changed others since `before` was read: those stay.
    pub fn change_profile_settings(
        &self,
        id: ProfileId,
        before: &ProfileSettings,
        after: &ProfileSettings,
    ) -> Result<()> {
        let mut saved = serde_json::to_value(self.profile_settings(id)?)?;
        let before = serde_json::to_value(before)?;
        if let serde_json::Value::Object(after) = serde_json::to_value(after)? {
            for (name, value) in after {
                if before[&name] != value {
                    saved[&name] = value;
                }
            }
        }
        self.save_profile_settings(id, &serde_json::from_value(saved)?)
    }

    pub(crate) fn write_profile_settings(
        &self,
        id: ProfileId,
        settings: &ProfileSettings,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO profile_settings (profile_id, json) VALUES (?1, ?2)
             ON CONFLICT (profile_id) DO UPDATE SET json = excluded.json",
            params![id.0, serde_json::to_string(settings)?],
        )?;
        Ok(())
    }

    pub fn device_settings(&self) -> Result<DeviceSettings> {
        let json: Option<String> = self
            .tx
            .query_row("SELECT json FROM device_settings WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(load(json, "device"))
    }

    pub fn save_device_settings(&self, settings: &DeviceSettings) -> Result<()> {
        settings.validate().map_err(describe)?;
        self.tx.execute(
            "INSERT INTO device_settings (id, json) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET json = excluded.json",
            [serde_json::to_string(settings)?],
        )?;
        Ok(())
    }

    // Works

    /// Add a local file to the library, or return the work already there.
    pub fn add_local_file(&self, path: &Path, size: u64) -> Result<Work> {
        let text = path
            .to_str()
            .ok_or_else(|| anyhow!("The file's path is not valid Unicode"))?;
        let existing: Option<i64> = self
            .tx
            .query_row(
                "SELECT work_id FROM local_files WHERE path = ?1",
                [text],
                |r| r.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => {
                self.tx.execute(
                    "UPDATE local_files SET size = ?2 WHERE work_id = ?1",
                    params![id, size as i64],
                )?;
                id
            }
            None => {
                self.tx.execute(
                    "INSERT INTO works (kind, title, created_ms) VALUES ('local', ?1, ?2)",
                    params![title_from_path(path), now_ms()],
                )?;
                let id = self.tx.last_insert_rowid();
                self.tx.execute(
                    "INSERT INTO local_files (work_id, path, size) VALUES (?1, ?2, ?3)",
                    params![id, text, size as i64],
                )?;
                id
            }
        };
        self.work(WorkId(id))?
            .ok_or_else(|| anyhow!("The work was not saved"))
    }

    /// Point a local file's work at the file's new place, keeping its
    /// title, links and history.
    pub fn move_local_file(&self, id: WorkId, path: &Path, size: u64) -> Result<Work> {
        let text = path
            .to_str()
            .ok_or_else(|| anyhow!("The file's path is not valid Unicode"))?;
        let holder: Option<i64> = self
            .tx
            .query_row(
                "SELECT work_id FROM local_files WHERE path = ?1",
                [text],
                |r| r.get(0),
            )
            .optional()?;
        if holder.is_some_and(|h| h != id.0) {
            return Err(anyhow!(
                "That file is already in the library as another title"
            ));
        }
        let moved = self.tx.execute(
            "UPDATE local_files SET path = ?2, size = ?3 WHERE work_id = ?1",
            params![id.0, text, size as i64],
        )?;
        if moved == 0 {
            return Err(anyhow!("Only a local file can be located"));
        }
        self.work(id)?.ok_or_else(|| anyhow!("The work is gone"))
    }

    pub fn work(&self, id: WorkId) -> Result<Option<Work>> {
        Ok(self
            .tx
            .query_row(
                &format!("SELECT {WORK_COLUMNS} FROM {WORKS} WHERE w.id = ?1"),
                [id.0],
                |row| work(row, 0),
            )
            .optional()?)
    }

    /// Every work.
    pub fn works(&self) -> Result<Vec<Work>> {
        let mut statement = self.tx.prepare_cached(&format!(
            "SELECT {WORK_COLUMNS} FROM {WORKS} ORDER BY w.title COLLATE NOCASE, w.id"
        ))?;
        let rows = statement.query_map([], |row| work(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every work, with this profile's history.
    pub fn library(&self, profile: ProfileId) -> Result<Vec<(Work, Progress)>> {
        let mut statement = self.tx.prepare_cached(&format!(
            "SELECT {WORK_COLUMNS}, {PROGRESS_COLUMNS}
             FROM {WORKS}
             LEFT JOIN progress p ON p.work_id = w.id AND p.profile_id = ?1
             ORDER BY w.title COLLATE NOCASE, w.id"
        ))?;
        let rows = statement.query_map([profile.0], |row| {
            Ok((work(row, 0)?, progress(row, AFTER_WORK)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Partly watched works, most recently played first.
    pub fn continue_watching(
        &self,
        profile: ProfileId,
        limit: usize,
    ) -> Result<Vec<(Work, Progress)>> {
        let mut statement = self.tx.prepare_cached(&format!(
            "SELECT {WORK_COLUMNS}, {PROGRESS_COLUMNS}
             FROM progress p JOIN works w ON w.id = p.work_id {SOURCES}
             WHERE p.profile_id = ?1 AND p.position_ms > 0
             ORDER BY p.last_played_ms DESC, w.id LIMIT ?2"
        ))?;
        let rows = statement.query_map(params![profile.0, limit as i64], |row| {
            Ok((work(row, 0)?, progress(row, AFTER_WORK)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn save_torrent(&self, torrent: &NewTorrent) -> Result<()> {
        if torrent.info_hash.len() != 40
            || !torrent.info_hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            bail!("Not a torrent info hash");
        }
        self.tx.execute(
            "INSERT INTO torrents (info_hash, name, metainfo, added_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (info_hash) DO NOTHING",
            params![
                torrent.info_hash.to_ascii_lowercase(),
                torrent.name,
                torrent.metainfo,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// The work this file of this torrent belongs to, as its current source
    /// or another one, if any.
    pub(crate) fn torrent_work(&self, info_hash: &str, file: usize) -> Result<Option<WorkId>> {
        Ok(self
            .tx
            .query_row(
                "SELECT work_id FROM work_sources WHERE info_hash = ?1 AND file_index = ?2",
                params![info_hash.to_ascii_lowercase(), file as i64],
                |r| r.get(0),
            )
            .optional()?
            .map(WorkId))
    }

    /// Add one file of a torrent to the library under `title`, or return the
    /// work that already plays it. `provisional` marks a title derived from
    /// the release name rather than typed or confirmed.
    pub fn add_torrent(
        &self,
        torrent: &NewTorrent,
        title: &str,
        provisional: bool,
    ) -> Result<Imported> {
        if let Some(id) = self.torrent_work(&torrent.info_hash, torrent.file)? {
            let work = self
                .work(id)?
                .ok_or_else(|| anyhow!("The work was not found"))?;
            return Ok(Imported::Existing(work));
        }
        let title = work_title(title).map_err(|e| anyhow!(e))?;
        self.save_torrent(torrent)?;
        self.tx.execute(
            "INSERT INTO works (kind, title, provisional, created_ms) VALUES ('torrent', ?1, ?2, ?3)",
            params![title, provisional, now_ms()],
        )?;
        let id = self.tx.last_insert_rowid();
        self.tx.execute(
            "INSERT INTO torrent_files (work_id, info_hash, file_index, path, size)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                torrent.info_hash.to_ascii_lowercase(),
                torrent.file as i64,
                torrent.path,
                torrent.size as i64
            ],
        )?;
        self.insert_source(WorkId(id), torrent)?;
        let work = self
            .work(WorkId(id))?
            .ok_or_else(|| anyhow!("The work was not saved"))?;
        Ok(Imported::Added(work))
    }

    /// Record `torrent`'s file as one of `work`'s sources, with no quality
    /// details yet.
    pub(crate) fn insert_source(&self, work: WorkId, torrent: &NewTorrent) -> Result<()> {
        self.tx.execute(
            "INSERT INTO work_sources (info_hash, file_index, work_id, path, size, added_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                torrent.info_hash.to_ascii_lowercase(),
                torrent.file as i64,
                work.0,
                torrent.path,
                torrent.size as i64,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Make one of `work`'s sources the one it plays.
    pub(crate) fn point_at(&self, work: WorkId, info_hash: &str, file: usize) -> Result<()> {
        let changed = self.tx.execute(
            "UPDATE torrent_files SET info_hash = s.info_hash, file_index = s.file_index,
                                      path = s.path, size = s.size
             FROM (SELECT info_hash, file_index, path, size FROM work_sources
                   WHERE work_id = ?1 AND info_hash = ?2 AND file_index = ?3) AS s
             WHERE torrent_files.work_id = ?1",
            params![work.0, info_hash.to_ascii_lowercase(), file as i64],
        )?;
        if changed == 0 {
            bail!("That source does not belong to this title");
        }
        Ok(())
    }

    /// Play `work` from another torrent file from now on. Its history stays.
    pub fn replace_source(&self, work: WorkId, torrent: &NewTorrent) -> Result<Work> {
        let current = self
            .work(work)?
            .ok_or_else(|| anyhow!("That title no longer exists"))?;
        let WorkKind::Torrent {
            info_hash, file, ..
        } = &current.kind
        else {
            bail!("Only a torrent title can take another torrent as its source");
        };
        let same = info_hash.eq_ignore_ascii_case(&torrent.info_hash) && *file == torrent.file;
        if same {
            return Ok(current);
        }
        match self.torrent_work(&torrent.info_hash, torrent.file)? {
            // Already one of its other sources: it becomes the current one.
            Some(id) if id == work => {}
            Some(id) => {
                let other = self.work(id)?.map(|w| w.title).unwrap_or_default();
                bail!("That file is already the source of {other}");
            }
            None => {
                self.save_torrent(torrent)?;
                self.insert_source(work, torrent)?;
            }
        }
        self.point_at(work, &torrent.info_hash, torrent.file)?;
        // The replaced source is dropped, not kept as an alternative.
        self.tx.execute(
            "DELETE FROM work_sources WHERE work_id = ?1 AND info_hash = ?2 AND file_index = ?3",
            params![work.0, info_hash, *file as i64],
        )?;
        self.forget_unused(info_hash)?;
        self.work(work)?
            .ok_or_else(|| anyhow!("The work was not saved"))
    }

    /// Delete a torrent's metainfo once no work plays from it or keeps it
    /// as another source, and no download needs it.
    pub(crate) fn forget_unused(&self, info_hash: &str) -> Result<()> {
        // A prepared start of a torrent nothing uses goes with it.
        self.tx.execute(
            "DELETE FROM prefetch_plans WHERE info_hash = ?1
             AND NOT EXISTS (SELECT 1 FROM torrent_files WHERE info_hash = ?1)
             AND NOT EXISTS (SELECT 1 FROM work_sources WHERE info_hash = ?1)
             AND NOT EXISTS (SELECT 1 FROM downloads WHERE info_hash = ?1)",
            [info_hash],
        )?;
        self.tx.execute(
            "DELETE FROM torrents WHERE info_hash = ?1
             AND NOT EXISTS (SELECT 1 FROM torrent_files WHERE info_hash = ?1)
             AND NOT EXISTS (SELECT 1 FROM work_sources WHERE info_hash = ?1)
             AND NOT EXISTS (SELECT 1 FROM downloads WHERE info_hash = ?1)",
            [info_hash],
        )?;
        Ok(())
    }

    /// The saved .torrent for an info hash.
    pub fn metainfo(&self, info_hash: &str) -> Result<Vec<u8>> {
        self.tx
            .query_row(
                "SELECT metainfo FROM torrents WHERE info_hash = ?1",
                [info_hash.to_ascii_lowercase()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("The torrent's metadata is missing. Import it again."))
    }

    /// The viewer's correction of a title. It is no longer provisional.
    pub fn rename(&self, work: WorkId, title: &str) -> Result<Work> {
        let title = work_title(title).map_err(|e| anyhow!(e))?;
        let changed = self.tx.execute(
            "UPDATE works SET title = ?2, provisional = 0 WHERE id = ?1",
            params![work.0, title],
        )?;
        if changed == 0 {
            bail!("That title no longer exists");
        }
        self.work(work)?
            .ok_or_else(|| anyhow!("The work was not saved"))
    }

    pub fn progress(&self, profile: ProfileId, work: WorkId) -> Result<Progress> {
        Ok(self
            .tx
            .query_row(
                &format!(
                    "SELECT {PROGRESS_COLUMNS} FROM progress p
                     WHERE p.profile_id = ?1 AND p.work_id = ?2"
                ),
                [profile.0, work.0],
                |row| progress(row, 0),
            )
            .optional()?
            .unwrap_or_default())
    }

    fn event(
        &self,
        profile: ProfileId,
        work: WorkId,
        kind: &str,
        position_ms: Option<u64>,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO watch_events (profile_id, work_id, kind, position_ms, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                profile.0,
                work.0,
                kind,
                position_ms.map(|p| p as i64),
                now_ms()
            ],
        )?;
        Ok(())
    }

    // Playback

    /// Record the start of playback and return the history it resumes from.
    /// Its revision must accompany every checkpoint of this playback.
    pub fn start_playback(&self, profile: ProfileId, work: WorkId) -> Result<Progress> {
        let progress = self.progress(profile, work)?;
        self.event(profile, work, "started", Some(progress.position_ms))?;
        Ok(progress)
    }

    pub fn checkpoint(
        &self,
        profile: ProfileId,
        work: WorkId,
        revision: i64,
        checkpoint: &Checkpoint,
    ) -> Result<Applied> {
        if self.progress(profile, work)?.revision != revision {
            return Ok(Applied::Stale);
        }
        let now = now_ms();
        self.tx.execute(
            "INSERT INTO progress (profile_id, work_id, position_ms, duration_ms, watched,
                                   watched_ms, last_played_ms, revision)
             VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?5 THEN ?6 END, ?6, ?7)
             ON CONFLICT (profile_id, work_id) DO UPDATE SET
                 position_ms = excluded.position_ms,
                 duration_ms = coalesce(excluded.duration_ms, duration_ms),
                 watched = watched OR excluded.watched,
                 watched_ms = CASE WHEN excluded.watched THEN excluded.last_played_ms
                                   ELSE watched_ms END,
                 last_played_ms = excluded.last_played_ms",
            params![
                profile.0,
                work.0,
                checkpoint.position_ms as i64,
                positive(checkpoint.duration_ms),
                checkpoint.completed,
                now,
                revision,
            ],
        )?;
        self.queue_work(
            profile,
            work,
            crate::sync::Pending::Progress {
                position_ms: checkpoint.position_ms,
                duration_ms: checkpoint.duration_ms.filter(|d| *d > 0),
                completed: checkpoint.completed,
            },
        )?;
        match checkpoint.reason {
            Reason::Completed => self.event(profile, work, "completed", None)?,
            Reason::Stopped | Reason::Ended => {
                self.event(profile, work, "stopped", Some(checkpoint.position_ms))?
            }
            Reason::Interval | Reason::Pause | Reason::Seek => {}
        }
        Ok(Applied::Saved)
    }

    /// Forget the resume position and keep the watched state, so the title
    /// leaves Continue Watching. Checkpoints from playback that began
    /// earlier are invalidated, as after a mark.
    pub fn clear_position(&self, profile: ProfileId, work: WorkId) -> Result<Progress> {
        let watched = self.progress(profile, work)?.watched;
        self.tx.execute(
            "UPDATE progress SET position_ms = 0, revision = revision + 1
             WHERE profile_id = ?1 AND work_id = ?2",
            params![profile.0, work.0],
        )?;
        self.queue_work(profile, work, crate::sync::Pending::Reset { watched })?;
        self.progress(profile, work)
    }

    /// An explicit watched or unwatched mark. Clears the resume position and
    /// invalidates checkpoints from playback that began earlier.
    pub fn mark(&self, profile: ProfileId, work: WorkId, watched: bool) -> Result<Progress> {
        let now = now_ms();
        self.tx.execute(
            "INSERT INTO progress (profile_id, work_id, watched, watched_ms, revision)
             VALUES (?1, ?2, ?3, CASE WHEN ?3 THEN ?4 END, 1)
             ON CONFLICT (profile_id, work_id) DO UPDATE SET
                 position_ms = 0,
                 watched = excluded.watched,
                 watched_ms = excluded.watched_ms,
                 revision = revision + 1",
            params![profile.0, work.0, watched, now],
        )?;
        // An episode marked from its series page follows this mark.
        if let Some(link) = self.work_link(work)?
            && let Some((season, number)) = link.episode
        {
            self.tx.execute(
                "UPDATE episode_marks SET watched = ?5, marked_ms = ?6
                 WHERE profile_id = ?1 AND catalog_id = ?2 AND season = ?3 AND number = ?4",
                params![profile.0, link.id, season, number, watched, now],
            )?;
        }
        self.queue_work(profile, work, crate::sync::Pending::Reset { watched })?;
        let kind = if watched {
            "marked_watched"
        } else {
            "marked_unwatched"
        };
        self.event(profile, work, kind, None)?;
        self.progress(profile, work)
    }
}

fn describe(invalid: Vec<torflix_core::Invalid>) -> anyhow::Error {
    let list: Vec<String> = invalid.iter().map(ToString::to_string).collect();
    anyhow!("Invalid settings: {}", list.join("; "))
}

/// Parse saved settings, falling back field by field to defaults. A field
/// of the wrong type or out of range takes its default and is logged.
fn load<T>(json: Option<String>, scope: &str) -> T
where
    T: Default + serde::Serialize + serde::de::DeserializeOwned + Sanitize,
{
    use serde_json::Value;
    let Some(json) = json else {
        return T::default();
    };
    let saved = match serde_json::from_str::<Value>(&json) {
        Ok(Value::Object(saved)) => saved,
        _ => {
            log::warn!("Unreadable {scope} settings, using defaults");
            return T::default();
        }
    };
    let Ok(Value::Object(mut merged)) = serde_json::to_value(T::default()) else {
        return T::default();
    };
    for (key, value) in saved {
        let mut trial = merged.clone();
        trial.insert(key.clone(), value.clone());
        if serde_json::from_value::<T>(Value::Object(trial)).is_ok() {
            merged.insert(key, value);
        } else {
            log::warn!("Reset unreadable {scope} setting {key}");
        }
    }
    let parsed = serde_json::from_value::<T>(Value::Object(merged)).unwrap_or_default();
    let (settings, invalid) = parsed.sanitize();
    for field in invalid {
        log::warn!("Reset invalid {scope} setting {field}");
    }
    settings
}

trait Sanitize: Sized {
    fn sanitize(self) -> (Self, Vec<torflix_core::Invalid>);
}

impl Sanitize for ProfileSettings {
    fn sanitize(self) -> (Self, Vec<torflix_core::Invalid>) {
        self.sanitized()
    }
}

impl Sanitize for DeviceSettings {
    fn sanitize(self) -> (Self, Vec<torflix_core::Invalid>) {
        self.sanitized()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Db;
    use torflix_core::Framing;

    fn checkpoint(position_ms: u64, completed: bool, reason: Reason) -> Checkpoint {
        Checkpoint {
            position_ms,
            duration_ms: Some(100_000),
            completed,
            reason,
        }
    }

    #[test]
    fn profile_names_are_unique_ignoring_case() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile(" Ada ")?;
            assert_eq!(ada.name, "Ada");
            assert!(r.create_profile("ada").is_err());
            assert!(r.create_profile("").is_err());
            r.create_profile("Grace")?;
            let names: Vec<_> = r.profiles()?.into_iter().map(|p| p.name).collect();
            assert_eq!(names, ["Ada", "Grace"]);
            assert_eq!(r.last_used_profile()?, None);
            r.use_profile(ada.id)?;
            assert_eq!(r.last_used_profile()?, Some(ada.id));
            assert!(r.use_profile(ProfileId(99)).is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn settings_round_trip_and_reject_invalid_values() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?;
            assert_eq!(r.profile_settings(p.id)?, ProfileSettings::default());
            let settings = ProfileSettings {
                volume: 35,
                framing: Framing::Fill,
                ..Default::default()
            };
            r.save_profile_settings(p.id, &settings)?;
            assert_eq!(r.profile_settings(p.id)?, settings);
            let bad = ProfileSettings {
                volume: 101,
                ..Default::default()
            };
            assert!(r.save_profile_settings(p.id, &bad).is_err());
            assert_eq!(r.profile_settings(p.id)?, settings, "unchanged");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn damaged_settings_fall_back_field_by_field() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?;
            r.tx.execute(
                "INSERT INTO profile_settings VALUES (?1, '{\"volume\": 300, \"framing\": \"fill\"}')",
                [p.id.0],
            )?;
            let settings = r.profile_settings(p.id)?;
            assert_eq!((settings.volume, settings.framing), (100, Framing::Fill));
            r.tx.execute("UPDATE profile_settings SET json = 'not json'", [])?;
            assert_eq!(r.profile_settings(p.id)?, ProfileSettings::default());
            r.tx.execute("INSERT INTO device_settings VALUES (1, '{\"cache_limit_mib\": 1}')", [])?;
            assert_eq!(
                r.device_settings()?.cache_limit_mib,
                DeviceSettings::default().cache_limit_mib
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn checkpoints_and_marks() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?.id;
            let w = r.add_local_file(Path::new("/films/Night_Train.mkv"), 10)?;
            assert_eq!(w.title, "Night Train");
            assert!(w.provisional);
            assert_eq!(
                r.add_local_file(Path::new("/films/Night_Train.mkv"), 12)?
                    .id,
                w.id
            );
            let start = r.start_playback(p, w.id)?;
            assert_eq!(start, Progress::default());
            r.checkpoint(p, w.id, 0, &checkpoint(40_000, false, Reason::Interval))?;
            let cw = r.continue_watching(p, 10)?;
            assert_eq!(cw.len(), 1);
            assert_eq!(cw[0].1.position_ms, 40_000);
            assert!(cw[0].1.last_played_ms.is_some());
            // Completion resets the resume point and leaves the shelf.
            r.checkpoint(p, w.id, 0, &checkpoint(0, true, Reason::Completed))?;
            let progress = r.progress(p, w.id)?;
            assert!(progress.watched);
            assert!(r.continue_watching(p, 10)?.is_empty());
            // A rewatch keeps the watched flag.
            r.checkpoint(p, w.id, 0, &checkpoint(5_000, false, Reason::Stopped))?;
            assert!(r.progress(p, w.id)?.watched);
            assert_eq!(r.continue_watching(p, 10)?.len(), 1);
            // An explicit mark invalidates the playback that was running.
            let marked = r.mark(p, w.id, false)?;
            assert_eq!(
                (marked.watched, marked.position_ms, marked.revision),
                (false, 0, 1)
            );
            let stale = r.checkpoint(p, w.id, 0, &checkpoint(9_000, false, Reason::Stopped))?;
            assert_eq!(stale, Applied::Stale);
            assert_eq!(r.progress(p, w.id)?.position_ms, 0);
            let fresh = r.checkpoint(p, w.id, 1, &checkpoint(9_000, false, Reason::Stopped))?;
            assert_eq!(fresh, Applied::Saved);
            assert!(r.mark(p, w.id, true)?.watched);
            let kinds: Vec<String> =
                r.tx.prepare("SELECT kind FROM watch_events ORDER BY id")?
                    .query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
            assert_eq!(
                kinds,
                [
                    "started",
                    "completed",
                    "stopped",
                    "marked_unwatched",
                    "stopped",
                    "marked_watched"
                ]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn clearing_the_position_leaves_continue_watching_and_keeps_watched() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?.id;
            let w = r.add_local_file(Path::new("/films/Test.mkv"), 10)?.id;
            r.mark(p, w, true)?;
            r.checkpoint(p, w, 1, &checkpoint(30_000, false, Reason::Stopped))?;
            assert_eq!(r.continue_watching(p, 10)?.len(), 1);
            let cleared = r.clear_position(p, w)?;
            assert_eq!((cleared.position_ms, cleared.watched), (0, true));
            assert!(r.continue_watching(p, 10)?.is_empty());
            // Playback that began before the clear cannot bring it back.
            let stale = r.checkpoint(p, w, 1, &checkpoint(31_000, false, Reason::Stopped))?;
            assert_eq!(stale, Applied::Stale);
            assert!(r.continue_watching(p, 10)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_moved_file_keeps_its_work_and_history() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?.id;
            let w = r.add_local_file(Path::new("/films/Old.mkv"), 10)?.id;
            let other = r.add_local_file(Path::new("/films/Other.mkv"), 10)?.id;
            r.checkpoint(p, w, 0, &checkpoint(30_000, false, Reason::Stopped))?;
            let moved = r.move_local_file(w, Path::new("/disk/New.mkv"), 12)?;
            assert_eq!(moved.id, w);
            assert!(matches!(
                moved.kind,
                WorkKind::LocalFile { ref path, size: 12 } if path == Path::new("/disk/New.mkv")
            ));
            assert_eq!(r.progress(p, w)?.position_ms, 30_000);
            // Another title's file is not taken over.
            assert!(
                r.move_local_file(w, Path::new("/films/Other.mkv"), 10)
                    .is_err()
            );
            assert!(
                r.move_local_file(other, Path::new("/films/Other.mkv"), 10)
                    .is_ok()
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn history_is_per_profile() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let a = r.create_profile("Ada")?.id;
            let b = r.create_profile("Grace")?.id;
            let w = r.add_local_file(Path::new("/x/a.mkv"), 1)?.id;
            r.checkpoint(a, w, 0, &checkpoint(10_000, false, Reason::Interval))?;
            assert_eq!(r.progress(b, w)?, Progress::default());
            let library = r.library(b)?;
            assert_eq!(library.len(), 1);
            assert_eq!(library[0].1, Progress::default());
            assert_eq!(r.library(a)?[0].1.position_ms, 10_000);
            Ok(())
        })
        .unwrap();
    }

    fn torrent(hash: char, file: usize) -> NewTorrent {
        NewTorrent {
            info_hash: hash.to_string().repeat(40),
            name: "Pack".into(),
            metainfo: vec![hash as u8; 64],
            file,
            path: format!("Pack/E{file}.mkv"),
            size: 1000 + file as u64,
        }
    }

    #[test]
    fn torrent_imports_are_deduplicated_and_keep_their_metainfo() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?.id;
            let Imported::Added(first) = r.add_torrent(&torrent('a', 1), "Episode One", true)?
            else {
                panic!("a new file is added");
            };
            assert!(first.provisional);
            assert_eq!(
                first.kind,
                WorkKind::Torrent {
                    info_hash: "a".repeat(40),
                    file: 1,
                    path: "Pack/E1.mkv".into(),
                    size: 1001
                }
            );
            // The same file again is a duplicate, whatever its title.
            assert_eq!(
                r.add_torrent(&torrent('a', 1), "Other", false)?,
                Imported::Existing(first.clone())
            );
            // Another file of the same torrent is its own work.
            let second = r.add_torrent(&torrent('a', 2), "Episode Two", false)?;
            assert!(matches!(second, Imported::Added(ref w) if !w.provisional));
            assert_eq!(r.metainfo(&"A".repeat(40))?, vec![b'a'; 64]);
            assert!(r.metainfo(&"b".repeat(40)).is_err());
            assert!(r.add_torrent(&torrent('z', 0), "Bad hash", true).is_err());
            assert!(r.add_torrent(&torrent('c', 0), " ", true).is_err());
            r.checkpoint(p, first.id, 0, &checkpoint(30_000, false, Reason::Stopped))?;
            let library = r.library(p)?;
            assert_eq!(library.len(), 2);
            assert_eq!(r.continue_watching(p, 10)?[0].0.id, first.id);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn replacing_a_source_keeps_history_and_forgets_the_old_torrent() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let p = r.create_profile("Ada")?.id;
            let work = r
                .add_torrent(&torrent('a', 0), "Film", true)?
                .work()
                .clone();
            let other = r
                .add_torrent(&torrent('c', 0), "Other", true)?
                .work()
                .clone();
            r.checkpoint(p, work.id, 0, &checkpoint(40_000, false, Reason::Stopped))?;
            let replaced = r.replace_source(work.id, &torrent('b', 3))?;
            assert!(matches!(
                replaced.kind,
                WorkKind::Torrent { ref info_hash, file: 3, .. } if *info_hash == "b".repeat(40)
            ));
            assert_eq!(r.progress(p, work.id)?.position_ms, 40_000);
            assert!(
                r.metainfo(&"a".repeat(40)).is_err(),
                "unused metainfo is gone"
            );
            // Another title's file cannot become this one's source.
            let error = r.replace_source(work.id, &torrent('c', 0)).unwrap_err();
            assert!(error.to_string().contains("Other"), "{error}");
            assert!(r.metainfo(&"c".repeat(40)).is_ok());
            assert_eq!(r.replace_source(work.id, &torrent('b', 3))?.id, work.id);
            let local = r.add_local_file(Path::new("/films/a.mkv"), 1)?;
            assert!(r.replace_source(local.id, &torrent('d', 0)).is_err());
            assert!(
                r.metainfo(&"d".repeat(40)).is_err(),
                "a refusal saves nothing"
            );
            assert_eq!(r.work(other.id)?.map(|w| w.title), Some("Other".into()));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn renaming_confirms_a_title() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let work = r
                .add_torrent(&torrent('a', 0), "Night Train 1080p", true)?
                .work()
                .clone();
            let renamed = r.rename(work.id, "  Night Train ")?;
            assert_eq!(
                (renamed.title.as_str(), renamed.provisional),
                ("Night Train", false)
            );
            assert!(r.rename(work.id, "").is_err());
            assert!(r.rename(WorkId(99), "X").is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_failed_request_rolls_back() {
        let mut db = Db::open_in_memory().unwrap();
        let result: Result<()> = db.transaction(|r| {
            r.create_profile("Ada")?;
            bail!("interrupted")
        });
        assert!(result.is_err());
        assert!(db.transaction(|r| r.profiles()).unwrap().is_empty());
    }
}
