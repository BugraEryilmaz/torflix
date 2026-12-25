//! Series track rules, subtitle delays and online subtitles, and offline
//! downloads with the profiles that keep them.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::download::{Removal, State, removal, safe_name};
use torflix_core::policy::follow::{FILM, find};
use torflix_core::{ProfileId, TrackRule, WorkId, WorkKind};

use crate::repo::{Repo, now_ms};

/// What playback and subtitle lookups need to know about a work's catalog
/// entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkContext {
    pub catalog_id: Option<i64>,
    pub series: bool,
    pub episode: Option<(u32, u32)>,
    /// The number other services know the episode by.
    pub released: Option<(u32, u32)>,
    pub imdb: Option<String>,
    /// ISO 639-1.
    pub original_language: Option<String>,
    /// Minutes the film or an episode usually runs.
    pub runtime: Option<u32>,
}

/// A subtitle fetched from a provider for a work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleMatch {
    pub provider: String,
    pub provider_id: String,
    pub language: String,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub release: String,
    /// A safe file name with the subtitle's extension.
    pub name: String,
    pub body: Vec<u8>,
}

/// An episode, or a film, a profile asked to download that no source is
/// known for yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WantedDownload {
    pub profile: ProfileId,
    pub catalog: i64,
    /// [`FILM`] for a film.
    pub episode: (u32, u32),
}

/// A file saved beside a completed download's video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadFile {
    pub name: String,
    /// `subtitle`, `details` or `poster`.
    pub kind: String,
    pub language: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub id: i64,
    pub work: Option<WorkId>,
    pub info_hash: String,
    pub file: usize,
    pub title: String,
    pub size: u64,
    pub root: PathBuf,
    pub folder: String,
    pub file_name: String,
    pub state: State,
    pub done: u64,
    pub error: Option<String>,
    pub created_ms: i64,
    pub completed_ms: Option<i64>,
    pub owners: Vec<ProfileId>,
    pub files: Vec<DownloadFile>,
}

/// Partial data of every download in a folder lives under this name.
pub const PARTIAL: &str = ".torflix-partial";

impl Download {
    /// The download's own folder.
    pub fn dir(&self) -> PathBuf {
        self.root.join(&self.folder)
    }

    /// The finished video.
    pub fn video(&self) -> PathBuf {
        self.dir().join(&self.file_name)
    }

    /// Where its data arrives before it is verified and moved.
    pub fn partial(&self) -> PathBuf {
        self.root.join(PARTIAL).join(self.id.to_string())
    }

    /// Whether a complete download's video is where the library says.
    pub fn present(&self) -> bool {
        std::fs::metadata(self.video()).is_ok_and(|m| m.is_file() && m.len() == self.size)
    }

    pub fn kept_by(&self, profile: ProfileId) -> bool {
        self.owners.contains(&profile)
    }

    /// Bytes it takes on disk, as far as is known.
    pub fn usage(&self) -> u64 {
        if self.state == State::Complete {
            self.size
        } else {
            self.done
        }
    }
}

const DOWNLOAD_COLUMNS: &str = "id, work_id, info_hash, file_index, title, size, root, folder, \
                                file_name, state, done, error, created_ms, completed_ms";

fn download(row: &Row) -> rusqlite::Result<Download> {
    let state: String = row.get(9)?;
    Ok(Download {
        id: row.get(0)?,
        work: row.get::<_, Option<i64>>(1)?.map(WorkId),
        info_hash: row.get(2)?,
        file: row.get::<_, i64>(3)? as usize,
        title: row.get(4)?,
        size: row.get::<_, i64>(5)? as u64,
        root: PathBuf::from(row.get::<_, String>(6)?),
        folder: row.get(7)?,
        file_name: row.get(8)?,
        state: State::parse(&state).unwrap_or(State::Failed),
        done: row.get::<_, i64>(10)? as u64,
        error: row.get(11)?,
        created_ms: row.get(12)?,
        completed_ms: row.get(13)?,
        owners: Vec::new(),
        files: Vec::new(),
    })
}

/// A safe file name that keeps its extension, which picks the demuxer.
fn video_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if (1..=8).contains(&ext.len()) => {
            format!("{}.{}", safe_name(stem), safe_name(ext))
        }
        _ => safe_name(name),
    }
}

/// What letting go of a download did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Released {
    pub removal: Removal,
    /// The download as it was, so the caller can delete its files.
    pub download: Download,
}

impl Repo<'_> {
    // Catalog context

    pub fn work_context(&self, work: WorkId) -> Result<WorkContext> {
        let Some(link) = self.work_link(work)? else {
            return Ok(WorkContext::default());
        };
        let Some(saved) = self.catalog(link.id)? else {
            return Ok(WorkContext::default());
        };
        Ok(WorkContext {
            catalog_id: Some(link.id),
            series: saved.title.kind == TitleKind::Series,
            episode: link.episode,
            released: link.episode.map(|number| {
                find(&saved.episodes, number)
                    .and_then(|e| e.release_number())
                    .unwrap_or(number)
            }),
            imdb: saved.title.id(ids::IMDB).map(str::to_owned),
            original_language: saved.title.original_language.clone(),
            runtime: saved.title.runtime,
        })
    }

    // Track rules

    pub fn track_rule(&self, profile: ProfileId, catalog: i64) -> Result<Option<TrackRule>> {
        let json: Option<String> = self
            .tx
            .query_row(
                "SELECT json FROM track_rules WHERE profile_id = ?1 AND catalog_id = ?2",
                params![profile.0, catalog],
                |r| r.get(0),
            )
            .optional()?;
        Ok(
            json.and_then(|json| match serde_json::from_str::<TrackRule>(&json) {
                Ok(rule) if rule.validate().is_ok() => Some(rule),
                _ => {
                    log::warn!("Ignored an unreadable series track rule");
                    None
                }
            }),
        )
    }

    /// Save a series rule. An empty rule removes it.
    pub fn save_track_rule(
        &self,
        profile: ProfileId,
        catalog: i64,
        rule: &TrackRule,
    ) -> Result<()> {
        if rule.is_empty() {
            self.tx.execute(
                "DELETE FROM track_rules WHERE profile_id = ?1 AND catalog_id = ?2",
                params![profile.0, catalog],
            )?;
            return Ok(());
        }
        rule.validate()
            .map_err(|e| anyhow!("Invalid series rule: {e}"))?;
        self.tx.execute(
            "INSERT INTO track_rules (profile_id, catalog_id, json) VALUES (?1, ?2, ?3)
             ON CONFLICT (profile_id, catalog_id) DO UPDATE SET json = excluded.json",
            params![profile.0, catalog, serde_json::to_string(rule)?],
        )?;
        Ok(())
    }

    // Subtitle delays

    pub fn subtitle_delay(&self, media: &str, subtitle: &str) -> Result<Option<i64>> {
        Ok(self
            .tx
            .query_row(
                "SELECT delay_ms FROM subtitle_delays WHERE media = ?1 AND subtitle = ?2",
                params![media, subtitle],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Every delay remembered for one media file, by subtitle.
    pub fn subtitle_delays(&self, media: &str) -> Result<Vec<(String, i64)>> {
        let mut statement = self
            .tx
            .prepare_cached("SELECT subtitle, delay_ms FROM subtitle_delays WHERE media = ?1")?;
        let rows = statement.query_map(params![media], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remember a delay. Zero forgets it.
    pub fn save_subtitle_delay(&self, media: &str, subtitle: &str, delay_ms: i64) -> Result<()> {
        if delay_ms.abs() > 600_000 {
            bail!("Use a delay of at most ten minutes");
        }
        if delay_ms == 0 {
            self.tx.execute(
                "DELETE FROM subtitle_delays WHERE media = ?1 AND subtitle = ?2",
                params![media, subtitle],
            )?;
        } else {
            self.tx.execute(
                "INSERT INTO subtitle_delays (media, subtitle, delay_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (media, subtitle) DO UPDATE SET delay_ms = excluded.delay_ms",
                params![media, subtitle, delay_ms],
            )?;
        }
        Ok(())
    }

    // Online subtitles

    pub fn save_subtitle_match(&self, work: WorkId, found: &SubtitleMatch) -> Result<()> {
        if found.body.len() > 4 << 20 {
            bail!("The subtitle file is larger than 4 MiB");
        }
        self.tx.execute(
            "INSERT INTO subtitle_matches (work_id, provider, provider_id, language, forced,
                 hearing_impaired, release, name, body, added_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (work_id, provider, provider_id) DO UPDATE SET
                 body = excluded.body, name = excluded.name, added_ms = excluded.added_ms",
            params![
                work.0,
                found.provider,
                found.provider_id,
                found.language,
                found.forced,
                found.hearing_impaired,
                found.release,
                found.name,
                found.body,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Subtitles fetched for a work, newest first.
    pub fn subtitle_matches(&self, work: WorkId) -> Result<Vec<SubtitleMatch>> {
        let mut statement = self.tx.prepare_cached(
            "SELECT provider, provider_id, language, forced, hearing_impaired, release, name, body
             FROM subtitle_matches WHERE work_id = ?1 ORDER BY added_ms DESC, provider_id",
        )?;
        let rows = statement.query_map([work.0], |r| {
            Ok(SubtitleMatch {
                provider: r.get(0)?,
                provider_id: r.get(1)?,
                language: r.get(2)?,
                forced: r.get(3)?,
                hearing_impaired: r.get(4)?,
                release: r.get(5)?,
                name: r.get(6)?,
                body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // Downloads

    fn fill(&self, mut download: Download) -> Result<Download> {
        let mut owners = self.tx.prepare_cached(
            "SELECT profile_id FROM download_owners WHERE download_id = ?1 ORDER BY added_ms, profile_id",
        )?;
        download.owners = owners
            .query_map([download.id], |r| Ok(ProfileId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut files = self.tx.prepare_cached(
            "SELECT name, kind, language FROM download_files WHERE download_id = ?1 ORDER BY name",
        )?;
        download.files = files
            .query_map([download.id], |r| {
                Ok(DownloadFile {
                    name: r.get(0)?,
                    kind: r.get(1)?,
                    language: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(download)
    }

    pub fn download(&self, id: i64) -> Result<Option<Download>> {
        let found = self
            .tx
            .query_row(
                &format!("SELECT {DOWNLOAD_COLUMNS} FROM downloads WHERE id = ?1"),
                [id],
                download,
            )
            .optional()?;
        found.map(|d| self.fill(d)).transpose()
    }

    /// Every download on this computer, oldest first. Downloads are shared
    /// by the profiles that keep them.
    pub fn downloads(&self) -> Result<Vec<Download>> {
        let mut statement = self.tx.prepare_cached(&format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM downloads ORDER BY created_ms, id"
        ))?;
        let rows: Vec<Download> = statement
            .query_map([], download)?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|d| self.fill(d)).collect()
    }

    /// The download of one file of a torrent, if any.
    pub fn download_of(&self, info_hash: &str, file: usize) -> Result<Option<Download>> {
        let id: Option<i64> = self
            .tx
            .query_row(
                "SELECT id FROM downloads WHERE info_hash = ?1 AND file_index = ?2",
                params![info_hash, file as i64],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.download(id),
            None => Ok(None),
        }
    }

    /// The download of the file a work plays now, if any. A download of a
    /// source the work no longer uses does not count.
    pub fn download_for_work(&self, work: WorkId) -> Result<Option<Download>> {
        let id: Option<i64> = self
            .tx
            .query_row(
                "SELECT d.id FROM downloads d
                 JOIN torrent_files t ON t.info_hash = d.info_hash AND t.file_index = d.file_index
                 WHERE t.work_id = ?1
                 ORDER BY d.id LIMIT 1",
                [work.0],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.download(id),
            None => Ok(None),
        }
    }

    /// Start downloading the file `work` plays into `root`, for `profile`.
    /// If that file is already downloaded or downloading, the profile keeps
    /// it too. One whose files are gone starts over, for every profile that
    /// kept it. Returns the download and whether it is new.
    pub fn start_download(
        &self,
        profile: ProfileId,
        work: WorkId,
        root: &Path,
    ) -> Result<(Download, bool)> {
        let current = self
            .work(work)?
            .ok_or_else(|| anyhow!("That title no longer exists"))?;
        let WorkKind::Torrent {
            info_hash,
            file,
            path,
            size,
        } = &current.kind
        else {
            bail!("A local file is already on this computer");
        };
        let mut keepers = Vec::new();
        let existing = match self.download_of(info_hash, *file)? {
            Some(d) if self.missing(&d)? => {
                self.tx
                    .execute("DELETE FROM downloads WHERE id = ?1", [d.id])?;
                keepers = d.owners;
                None
            }
            found => found.map(|d| d.id),
        };
        let id = match existing {
            Some(id) => id,
            None => {
                let root_text = root
                    .to_str()
                    .ok_or_else(|| anyhow!("The download folder's path is not valid Unicode"))?;
                if !root.is_absolute() {
                    bail!("Choose the download folder by its full path");
                }
                let base = safe_name(&current.title);
                let mut folder = base.clone();
                let mut n = 2;
                while self.tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM downloads WHERE root = ?1 AND folder = ?2 COLLATE NOCASE)",
                    params![root_text, folder],
                    |r| r.get::<_, bool>(0),
                )? || root.join(&folder).exists()
                {
                    folder = format!("{base} ({n})");
                    n += 1;
                }
                let name = path.rsplit('/').next().unwrap_or(path);
                self.tx.execute(
                    "INSERT INTO downloads (work_id, info_hash, file_index, title, size, root,
                         folder, file_name, state, created_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued', ?9)",
                    params![
                        work.0,
                        info_hash,
                        *file as i64,
                        current.title,
                        *size as i64,
                        root_text,
                        folder,
                        video_name(name),
                        now_ms()
                    ],
                )?;
                self.tx.last_insert_rowid()
            }
        };
        keepers.push(profile);
        for keeper in keepers {
            self.keep_download(id, keeper)?;
        }
        // It is no longer waited for. Left there, it would start again once
        // the viewer cancels it.
        if let Some(link) = self.work_link(work)? {
            self.forget_wanted(profile, link.id, link.episode.unwrap_or(FILM))?;
        }
        let download = self
            .download(id)?
            .ok_or_else(|| anyhow!("The download was not saved"))?;
        Ok((download, existing.is_none()))
    }

    /// Remember that `profile` wants an episode, or a film as [`FILM`],
    /// downloaded once a source of it is found.
    pub fn want_download(
        &self,
        profile: ProfileId,
        catalog: i64,
        episode: (u32, u32),
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO wanted_downloads (profile_id, catalog_id, season, episode, added_ms)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![profile.0, catalog, episode.0, episode.1, now_ms()],
        )?;
        Ok(())
    }

    /// Every episode wanted that has no source yet, asked for first first.
    pub fn wanted_downloads(&self) -> Result<Vec<WantedDownload>> {
        let mut query = self.tx.prepare_cached(
            "SELECT profile_id, catalog_id, season, episode FROM wanted_downloads
             ORDER BY added_ms, catalog_id, season, episode, profile_id",
        )?;
        let rows = query.query_map([], |r| {
            Ok(WantedDownload {
                profile: ProfileId(r.get(0)?),
                catalog: r.get(1)?,
                episode: (r.get(2)?, r.get(3)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// `profile` no longer waits for a source of an episode.
    pub fn forget_wanted(
        &self,
        profile: ProfileId,
        catalog: i64,
        episode: (u32, u32),
    ) -> Result<()> {
        self.tx.execute(
            "DELETE FROM wanted_downloads
             WHERE profile_id = ?1 AND catalog_id = ?2 AND season = ?3 AND episode = ?4",
            params![profile.0, catalog, episode.0, episode.1],
        )?;
        Ok(())
    }

    pub fn keep_download(&self, id: i64, profile: ProfileId) -> Result<()> {
        self.tx.execute(
            "INSERT INTO download_owners (download_id, profile_id, added_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
            params![id, profile.0, now_ms()],
        )?;
        Ok(())
    }

    /// Whether the download's files are gone. One marked missing whose video
    /// is back is complete again.
    fn missing(&self, download: &Download) -> Result<bool> {
        if download.state != State::Missing {
            return Ok(false);
        }
        let back = download.present();
        if back {
            self.set_download_state(download.id, State::Complete, None)?;
        }
        Ok(!back)
    }

    pub fn set_download_state(&self, id: i64, state: State, error: Option<&str>) -> Result<()> {
        let changed = self.tx.execute(
            "UPDATE downloads SET state = ?2, error = ?3 WHERE id = ?1",
            params![id, state.as_str(), error],
        )?;
        if changed == 0 {
            bail!("That download no longer exists");
        }
        Ok(())
    }

    pub fn download_progress(&self, id: i64, done: u64) -> Result<()> {
        self.tx.execute(
            "UPDATE downloads SET done = ?2 WHERE id = ?1",
            params![id, done as i64],
        )?;
        Ok(())
    }

    /// The video and `files` are in place and verified.
    pub fn complete_download(&self, id: i64, files: &[DownloadFile]) -> Result<Download> {
        self.tx.execute(
            "UPDATE downloads SET state = 'complete', error = NULL, done = size, completed_ms = ?2
             WHERE id = ?1",
            params![id, now_ms()],
        )?;
        self.tx
            .execute("DELETE FROM download_files WHERE download_id = ?1", [id])?;
        for file in files {
            self.tx.execute(
                "INSERT INTO download_files (download_id, name, kind, language) VALUES (?1, ?2, ?3, ?4)",
                params![id, file.name, file.kind, file.language],
            )?;
        }
        self.download(id)?
            .ok_or_else(|| anyhow!("That download no longer exists"))
    }

    /// The download's folder was found under another root, for example a
    /// drive that came back with another letter.
    pub fn relocate_download(&self, id: i64, root: &Path) -> Result<Download> {
        let root = root
            .to_str()
            .ok_or_else(|| anyhow!("The folder's path is not valid Unicode"))?;
        self.tx.execute(
            "UPDATE downloads SET root = ?2 WHERE id = ?1",
            params![id, root],
        )?;
        self.download(id)?
            .ok_or_else(|| anyhow!("That download no longer exists"))
    }

    /// `profile` lets the download go. The files go only when no other
    /// profile keeps it and the viewer asked to delete them; the caller then
    /// deletes them. One whose files are gone leaves the list with its last
    /// profile.
    pub fn release_download(&self, id: i64, profile: ProfileId, delete: bool) -> Result<Released> {
        let download = self
            .download(id)?
            .ok_or_else(|| anyhow!("That download no longer exists"))?;
        let others = download.owners.iter().filter(|p| **p != profile).count();
        let outcome = removal(others, delete, self.missing(&download)?);
        match outcome {
            Removal::DeleteFiles | Removal::Forgotten => {
                self.tx
                    .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
                self.forget_unused(&download.info_hash)?;
            }
            Removal::KeepFiles | Removal::Orphaned => {
                self.tx.execute(
                    "DELETE FROM download_owners WHERE download_id = ?1 AND profile_id = ?2",
                    params![id, profile.0],
                )?;
            }
        }
        Ok(Released {
            removal: outcome,
            download,
        })
    }

    /// Bytes held by downloads, separate from the media cache.
    pub fn download_usage(&self) -> Result<u64> {
        Ok(self.downloads()?.iter().map(Download::usage).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Db, NewTorrent};

    fn torrent(hash: char, file: usize) -> NewTorrent {
        NewTorrent {
            info_hash: hash.to_string().repeat(40),
            name: "Pack".into(),
            metainfo: vec![hash as u8; 64],
            file,
            path: format!("Pack/E{file}.mkv"),
            size: 1000,
        }
    }

    #[test]
    fn long_video_names_keep_their_extension() {
        let long = format!("{}.mkv", "a".repeat(300));
        assert!(video_name(&long).ends_with(".mkv"));
        assert_eq!(
            video_name("Film: One?.mp4"),
            safe_name("Film: One?") + ".mp4"
        );
    }

    #[test]
    fn wanted_episodes_are_kept_for_each_profile_until_they_are_settled() {
        use torflix_core::catalog::{CatalogTitle, TitleKind};
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            let series = r.save_catalog(
                &CatalogTitle {
                    kind: TitleKind::Series,
                    name: "Coastline".into(),
                    original_name: None,
                    year: None,
                    original_language: None,
                    overview: String::new(),
                    runtime: None,
                    status: String::new(),
                    genres: Vec::new(),
                    poster: None,
                    ids: Vec::new(),
                    releases: Vec::new(),
                    credits: Vec::new(),
                    seasons: vec![1],
                    network: None,
                    timezone: None,
                    videos: None,
                },
                &[],
            )?;
            for (who, episode) in [(ada, 2), (ada, 1), (ada, 1), (grace, 1)] {
                r.want_download(who, series, (1, episode))?;
            }
            let of = |who| -> Result<Vec<(u32, u32)>> {
                let mut wanted: Vec<_> = r
                    .wanted_downloads()?
                    .into_iter()
                    .filter(|w| w.profile == who && w.catalog == series)
                    .map(|w| w.episode)
                    .collect();
                wanted.sort();
                Ok(wanted)
            };
            assert_eq!(of(ada)?, [(1, 1), (1, 2)], "asked for twice, wanted once");
            r.forget_wanted(ada, series, (1, 1))?;
            assert_eq!((of(ada)?, of(grace)?), (vec![(1, 2)], vec![(1, 1)]));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn downloads_are_shared_and_only_the_last_owner_deletes_files() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            let work = r
                .add_torrent(&torrent('a', 1), "Film: One?", false)?
                .work()
                .clone();
            let root = std::env::temp_dir().join("torflix-no-such-root");
            let (first, added) = r.start_download(ada, work.id, &root)?;
            assert!(added);
            assert_eq!(first.folder, "Film One");
            assert_eq!(first.file_name, "E1.mkv");
            assert_eq!(first.state, State::Queued);
            assert_eq!(first.video(), root.join("Film One").join("E1.mkv"));
            assert!(first.partial().ends_with(format!("{PARTIAL}/{}", first.id)));
            // The same file for another profile is the same download.
            let (second, added) = r.start_download(grace, work.id, &root)?;
            assert!(!added);
            assert_eq!(second.id, first.id);
            assert_eq!(second.owners, [ada, grace]);
            assert_eq!(r.download_for_work(work.id)?.map(|d| d.id), Some(first.id));
            r.download_progress(first.id, 400)?;
            assert_eq!(r.download_usage()?, 400);
            let done = r.complete_download(
                first.id,
                &[DownloadFile {
                    name: "E1.en.srt".into(),
                    kind: "subtitle".into(),
                    language: Some("en".into()),
                }],
            )?;
            assert_eq!((done.state, done.done), (State::Complete, 1000));
            assert_eq!(done.files.len(), 1);
            assert_eq!(r.download_usage()?, 1000);
            // Ada lets go: Grace still keeps it, so nothing is deleted.
            let released = r.release_download(first.id, ada, true)?;
            assert_eq!(released.removal, Removal::KeepFiles);
            assert_eq!(r.download(first.id)?.unwrap().owners, [grace]);
            // The metainfo survives the library replacing its source.
            r.replace_source(work.id, &torrent('b', 0))?;
            assert!(r.metainfo(&"a".repeat(40)).is_ok());
            // Grace lets go without deleting: the files stay, listed.
            let released = r.release_download(first.id, grace, false)?;
            assert_eq!(released.removal, Removal::Orphaned);
            assert!(r.download(first.id)?.unwrap().owners.is_empty());
            r.keep_download(first.id, grace)?;
            let released = r.release_download(first.id, grace, true)?;
            assert_eq!(released.removal, Removal::DeleteFiles);
            assert!(r.download(first.id)?.is_none());
            assert!(r.metainfo(&"a".repeat(40)).is_err(), "nothing uses it now");
            let local = r.add_local_file(Path::new("/films/a.mkv"), 1)?;
            assert!(r.start_download(ada, local.id, &root).is_err());
            Ok(())
        })
        .unwrap();
    }

    /// A finished download of a 1000-byte file, whose video is then deleted
    /// and noticed missing.
    fn lost(r: &Repo, who: ProfileId, work: WorkId, root: &Path) -> Result<Download> {
        let (d, _) = r.start_download(who, work, root)?;
        std::fs::create_dir_all(d.dir())?;
        let d = r.complete_download(d.id, &[])?;
        r.set_download_state(d.id, State::Missing, Some("gone"))?;
        Ok(r.download(d.id)?.unwrap())
    }

    /// There are no files to keep it listed for, so the last profile to let
    /// a missing download go takes it off the list, also when no profile
    /// kept it any more.
    #[test]
    fn a_missing_download_leaves_the_list_with_its_last_profile() {
        let mut db = Db::open_in_memory().unwrap();
        let root = tempfile::tempdir().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            let work = r.add_torrent(&torrent('a', 1), "Film", false)?.work().id;
            let d = lost(r, ada, work, root.path())?;
            r.keep_download(d.id, grace)?;
            r.release_download(d.id, ada, false)?;
            assert_eq!(r.download(d.id)?.unwrap().owners, [grace]);
            r.release_download(d.id, grace, false)?;
            assert!(r.download(d.id)?.is_none());
            // The same release can be downloaded again.
            let (again, added) = r.start_download(ada, work, root.path())?;
            assert!(added);
            assert_eq!((again.state, again.done), (State::Queued, 0));

            // Let go while its files were there, and lost since.
            r.complete_download(again.id, &[])?;
            r.release_download(again.id, ada, false)?;
            assert!(r.download(again.id)?.unwrap().owners.is_empty());
            r.set_download_state(again.id, State::Missing, Some("gone"))?;
            r.release_download(again.id, grace, false)?;
            assert!(r.download(again.id)?.is_none());

            // Its drive came back and nobody noticed: the files are there,
            // so it stays listed.
            let back = lost(r, ada, work, root.path())?;
            std::fs::write(back.video(), [0; 1000])?;
            let released = r.release_download(back.id, ada, false)?;
            assert_eq!(released.removal, Removal::Orphaned);
            assert_eq!(r.download(back.id)?.unwrap().state, State::Complete);
            Ok(())
        })
        .unwrap();
    }

    /// Asked for again, a missing download is fetched again, into the folder
    /// chosen now and for every profile that kept it. One whose file is back
    /// is not.
    #[test]
    fn a_missing_download_asked_for_again_starts_over() {
        let mut db = Db::open_in_memory().unwrap();
        let root = tempfile::tempdir().unwrap();
        let now = tempfile::tempdir().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            let work = r.add_torrent(&torrent('a', 1), "Film", false)?.work().id;
            lost(r, ada, work, root.path())?;
            let (again, added) = r.start_download(grace, work, now.path())?;
            assert!(added);
            assert_eq!((again.state, again.done), (State::Queued, 0));
            assert_eq!((again.error, again.completed_ms), (None, None));
            assert_eq!(again.root, now.path());
            assert_eq!(again.owners, [ada, grace]);
            assert_eq!(r.downloads()?.len(), 1);

            r.release_download(again.id, ada, false)?;
            r.release_download(again.id, grace, true)?;
            let back = lost(r, ada, work, root.path())?;
            std::fs::write(back.video(), [0; 1000])?;
            let (kept, added) = r.start_download(grace, work, now.path())?;
            assert!(!added);
            assert_eq!((kept.id, kept.state), (back.id, State::Complete));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_new_download_never_reuses_an_existing_folder() {
        let mut db = Db::open_in_memory().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("Film")).unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let one = r
                .add_torrent(&torrent('a', 1), "Film", false)?
                .work()
                .clone();
            let two = r
                .add_torrent(&torrent('a', 2), "Film", false)?
                .work()
                .clone();
            let (a, _) = r.start_download(ada, one.id, root.path())?;
            let (b, _) = r.start_download(ada, two.id, root.path())?;
            assert_eq!(
                (a.folder.as_str(), b.folder.as_str()),
                ("Film (2)", "Film (3)")
            );
            let moved = r.relocate_download(a.id, Path::new("/elsewhere"))?;
            assert_eq!(moved.root, Path::new("/elsewhere"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn rules_delays_and_fetched_subtitles_are_kept() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            r.tx.execute(
                "INSERT INTO catalog_titles (id, kind, name, refreshed_ms) VALUES (7, 'series', 'S', 0)",
                [],
            )?;
            assert_eq!(r.track_rule(ada, 7)?, None);
            let rule = TrackRule {
                audio_languages: Some(vec!["ja".into()]),
                ..Default::default()
            };
            r.save_track_rule(ada, 7, &rule)?;
            assert_eq!(r.track_rule(ada, 7)?, Some(rule));
            let bad = TrackRule {
                subtitle_languages: Some(Vec::new()),
                ..Default::default()
            };
            assert!(r.save_track_rule(ada, 7, &bad).is_err());
            r.save_track_rule(ada, 7, &TrackRule::default())?;
            assert_eq!(r.track_rule(ada, 7)?, None, "an empty rule removes it");

            r.save_subtitle_delay("aa:1", "en", -1500)?;
            assert_eq!(r.subtitle_delay("aa:1", "en")?, Some(-1500));
            assert_eq!(r.subtitle_delays("aa:1")?, [("en".to_owned(), -1500)]);
            r.save_subtitle_delay("aa:1", "en", 0)?;
            assert_eq!(r.subtitle_delay("aa:1", "en")?, None);
            assert!(r.save_subtitle_delay("aa:1", "en", 700_000).is_err());

            let work = r.add_torrent(&torrent('a', 1), "Film", false)?.work().clone();
            let found = SubtitleMatch {
                provider: "subdl".into(),
                provider_id: "/x.zip".into(),
                language: "en".into(),
                forced: false,
                hearing_impaired: true,
                release: "Film.1080p".into(),
                name: "Film.en.srt".into(),
                body: b"1\n00:00:01,000 --> 00:00:02,000\nHi\n".to_vec(),
            };
            r.save_subtitle_match(work.id, &found)?;
            assert_eq!(r.subtitle_matches(work.id)?, [found]);
            assert_eq!(r.work_context(work.id)?, WorkContext::default());
            Ok(())
        })
        .unwrap();
    }
}
