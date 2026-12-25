//! The catalog, work links, a work's several sources, provider health and
//! feed cursors.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, Row, params};
use torflix_core::catalog::{
    CatalogEpisode, CatalogTitle, Credit, ExternalId, RegionalRelease, ReleaseKind, TitleKind,
    Video, date_by_next,
};
use torflix_core::model::work_title;
use torflix_core::policy::health::Health;
use torflix_core::{Work, WorkId, WorkKind};

use crate::repo::{NewTorrent, Repo, now_ms};

/// A catalog title's local ID. It stays the same across refreshes.
pub type CatalogId = i64;

/// The catalog movie, or episode of a series, a work plays.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CatalogLink {
    pub id: CatalogId,
    /// Season and episode, for a series.
    pub episode: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCatalog {
    pub id: CatalogId,
    pub title: CatalogTitle,
    pub episodes: Vec<CatalogEpisode>,
    pub refreshed_ms: i64,
}

/// A torrent file to keep as a source of a work, with what is known of it.
#[derive(Clone, Debug)]
pub struct NewSource {
    pub torrent: NewTorrent,
    /// A short label such as "2160p · HDR10 · HEVC".
    pub quality: String,
    pub height: Option<u32>,
    pub hdr: Option<String>,
    pub edition: Option<String>,
    /// JSON describing where it was listed. Never a URL with a key.
    pub provenance: String,
    /// When its bytes were read, in Unix milliseconds, and the rate.
    pub verified: Option<(i64, u64)>,
}

/// One of a work's sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSource {
    pub info_hash: String,
    pub file: usize,
    pub path: String,
    pub size: u64,
    pub quality: String,
    pub height: Option<u32>,
    pub hdr: Option<String>,
    pub edition: Option<String>,
    pub duration_ms: Option<u64>,
    pub provenance: String,
    pub verified_ms: Option<i64>,
    pub rate_bps: Option<u64>,
    /// The source the work plays now.
    pub current: bool,
}

/// What adding a catalog torrent did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogImported {
    /// A new work for the catalog item.
    Added(Work),
    /// Another source of the work that already plays the item.
    AddedSource(Work),
    /// That file was already in the library, now linked to the item.
    Existing(Work),
}

impl CatalogImported {
    pub fn work(&self) -> &Work {
        match self {
            Self::Added(work) | Self::AddedSource(work) | Self::Existing(work) => work,
        }
    }
}

fn json<T: serde::Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn from_json<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

/// Season and episode as stored: both NULL for a film.
fn coordinates(link: &CatalogLink) -> (Option<i64>, Option<i64>) {
    match link.episode {
        Some((season, episode)) => (Some(season.into()), Some(episode.into())),
        None => (None, None),
    }
}

fn source(row: &Row) -> rusqlite::Result<SavedSource> {
    Ok(SavedSource {
        info_hash: row.get(0)?,
        file: row.get::<_, i64>(1)? as usize,
        path: row.get(2)?,
        size: row.get::<_, i64>(3)? as u64,
        quality: row.get(4)?,
        height: row.get::<_, Option<i64>>(5)?.map(|h| h as u32),
        hdr: row.get(6)?,
        edition: row.get(7)?,
        duration_ms: row.get::<_, Option<i64>>(8)?.map(|d| d as u64),
        provenance: row.get(9)?,
        verified_ms: row.get(10)?,
        rate_bps: row.get::<_, Option<i64>>(11)?.map(|r| r as u64),
        current: row.get(12)?,
    })
}

/// That a title has no trailer is asked about again after this long: one
/// saved before it came out gets its first later.
const NO_VIDEOS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

impl Repo<'_> {
    // Catalog

    /// Save a catalog title and its episodes. A title whose external IDs
    /// are already known keeps its local ID and is updated in place.
    pub fn save_catalog(
        &self,
        title: &CatalogTitle,
        episodes: &[CatalogEpisode],
    ) -> Result<CatalogId> {
        let mut known: Vec<CatalogId> = Vec::new();
        for id in &title.ids {
            if let Some(found) = self.catalog_by_id(&id.provider, &id.value)?
                && !known.contains(&found)
            {
                known.push(found);
            }
        }
        if known.len() > 1 {
            let names: Vec<String> = known
                .iter()
                .map(|id| {
                    self.tx
                        .query_row("SELECT name FROM catalog_titles WHERE id = ?1", [id], |r| {
                            r.get::<_, String>(0)
                        })
                        .unwrap_or_default()
                })
                .collect();
            bail!(
                "These IDs belong to two saved titles, “{}” and “{}”",
                names[0],
                names[1]
            );
        }
        self.catalogs.outdated(known.first().copied());
        let values = params![
            title.kind.as_str(),
            title.name,
            title.original_name,
            title.year,
            title.original_language,
            title.overview,
            title.runtime,
            title.status,
            json(&title.genres)?,
            title.poster,
            title.network,
            title.timezone,
            json(&title.seasons)?,
            now_ms(),
        ];
        // Remember the date each listed episode had, to note a moved one.
        let mut before: std::collections::HashMap<(u32, u32), (Option<String>, Option<String>)> =
            std::collections::HashMap::new();
        let renumbering = match known.first() {
            Some(&id) => self.renumbering(id, episodes)?,
            None => None,
        };
        let releases = match known.first() {
            Some(&id) => self.kept_releases(id, episodes, renumbering.as_ref())?,
            None => std::collections::HashMap::new(),
        };
        // Renumbered, an episode is not one that had its number before.
        if let Some(&id) = known.first().filter(|_| renumbering.is_none()) {
            let mut query = self.tx.prepare_cached(
                "SELECT season, number, date, revised_from FROM catalog_episodes
                 WHERE title_id = ?1 AND number IS NOT NULL",
            )?;
            let rows = query.query_map([id], |r| {
                Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?)))
            })?;
            for row in rows {
                let (key, value) = row?;
                before.insert(key, value);
            }
        }
        let id = match known.first() {
            Some(&id) => {
                self.tx.execute(
                    "UPDATE catalog_titles SET kind = ?1, name = ?2, original_name = ?3,
                         year = ?4, original_language = ?5, overview = ?6, runtime = ?7,
                         status = ?8, genres = ?9, poster = ?10, network = ?11, timezone = ?12,
                         seasons = ?13, refreshed_ms = ?14
                     WHERE id = ?15",
                    rusqlite::params_from_iter(values.iter().copied().chain([&id as _])),
                )?;
                for table in ["catalog_releases", "catalog_credits", "catalog_episodes"] {
                    self.tx
                        .execute(&format!("DELETE FROM {table} WHERE title_id = ?1"), [id])?;
                }
                id
            }
            None => {
                self.tx.execute(
                    "INSERT INTO catalog_titles (kind, name, original_name, year,
                         original_language, overview, runtime, status, genres, poster, network,
                         timezone, seasons, refreshed_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                    values,
                )?;
                self.tx.last_insert_rowid()
            }
        };
        // Not asked for them: what was saved before stays.
        if let Some(videos) = &title.videos {
            self.save_videos(id, videos)?;
        }
        for external in &title.ids {
            self.tx.execute(
                "INSERT INTO catalog_ids (title_id, provider, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT (provider, value) DO NOTHING",
                params![id, external.provider, external.value],
            )?;
        }
        for release in &title.releases {
            self.tx.execute(
                "INSERT INTO catalog_releases (title_id, country, kind, date, note)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    release.country,
                    release.kind as i64,
                    release.date,
                    release.note
                ],
            )?;
        }
        for (position, credit) in title.credits.iter().enumerate() {
            self.tx.execute(
                "INSERT INTO catalog_credits (title_id, position, name, role, is_cast)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, position as i64, credit.name, credit.role, credit.cast],
            )?;
        }
        for episode in episodes {
            // A date that changed keeps the first date it was listed with,
            // until it moves back.
            let revised_from = episode
                .number
                .and_then(|n| before.get(&(episode.season, n)))
                .and_then(|(date, revised)| revised.clone().or_else(|| date.clone()))
                .filter(|first| Some(first) != episode.date.as_ref());
            let own = episode.number.filter(|_| !episode.special);
            let released = episode
                .released
                .or_else(|| releases.get(&(episode.season, own?)).copied());
            self.tx.execute(
                "INSERT INTO catalog_episodes (title_id, season, number, name, date, stamp_ms,
                                               special, providers, conflict, revised_from,
                                               release_season, release_number)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    id,
                    episode.season,
                    episode.number,
                    episode.name,
                    episode.date,
                    episode.stamp_ms,
                    episode.special,
                    json(&episode.providers)?,
                    episode.conflict,
                    revised_from,
                    released.map(|(season, _)| season),
                    released.map(|(_, number)| number)
                ],
            )?;
        }
        if let Some(renumbering) = &renumbering {
            self.apply_moves(id, renumbering)?;
        }
        Ok(id)
    }

    /// Keep the trailers TMDB lists for a saved title.
    pub fn save_videos(&self, id: CatalogId, videos: &[Video]) -> Result<()> {
        self.catalogs.outdated(Some(id));
        self.tx.execute(
            "UPDATE catalog_titles SET videos = ?1, videos_ms = ?2 WHERE id = ?3",
            params![json(&videos)?, now_ms(), id],
        )?;
        Ok(())
    }

    /// A saved title. Home and background work read the same series again
    /// and again, so what was read is kept until a title is saved.
    pub fn catalog(&self, id: CatalogId) -> Result<Option<Arc<SavedCatalog>>> {
        if let Some(known) = self.catalogs.get(id) {
            return Ok(Some(known));
        }
        let Some(mut saved) = self.catalog_as_given(id)? else {
            return Ok(None);
        };
        date_by_next(&mut saved.episodes);
        let saved = Arc::new(saved);
        self.catalogs.keep(&saved);
        Ok(Some(saved))
    }

    /// A saved title with only the dates its providers gave.
    pub(crate) fn catalog_as_given(&self, id: CatalogId) -> Result<Option<SavedCatalog>> {
        let row = self
            .tx
            .query_row(
                "SELECT kind, name, original_name, year, original_language, overview, runtime,
                        status, genres, poster, network, timezone, seasons, refreshed_ms,
                        CASE WHEN videos = '[]' AND videos_ms < ?2 THEN NULL ELSE videos END
                 FROM catalog_titles WHERE id = ?1",
                params![id, now_ms() - NO_VIDEOS_MS],
                |r| {
                    Ok((
                        (
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<i32>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, Option<u32>>(6)?,
                        ),
                        (
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, Option<String>>(9)?,
                            r.get::<_, Option<String>>(10)?,
                            r.get::<_, Option<String>>(11)?,
                            r.get::<_, String>(12)?,
                            r.get::<_, i64>(13)?,
                            r.get::<_, Option<String>>(14)?,
                        ),
                    ))
                },
            )
            .optional()?;
        let Some((
            (kind, name, original_name, year, original_language, overview, runtime),
            (status, genres, poster, network, timezone, seasons, refreshed_ms, videos),
        )) = row
        else {
            return Ok(None);
        };
        let kind = TitleKind::parse(&kind).ok_or_else(|| anyhow!("Unknown catalog kind {kind}"))?;
        let ids = self
            .tx
            .prepare_cached(
                "SELECT provider, value FROM catalog_ids WHERE title_id = ?1
                 ORDER BY provider, value",
            )?
            .query_map([id], |r| {
                Ok(ExternalId {
                    provider: r.get(0)?,
                    value: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let releases = self
            .tx
            .prepare_cached(
                "SELECT country, kind, date, note FROM catalog_releases WHERE title_id = ?1
                 ORDER BY rowid",
            )?
            .query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(country, kind, date, note)| {
                Some(RegionalRelease {
                    country,
                    kind: ReleaseKind::from_number(kind)?,
                    date,
                    note,
                })
            })
            .collect();
        let credits = self
            .tx
            .prepare_cached(
                "SELECT name, role, is_cast FROM catalog_credits WHERE title_id = ?1
                 ORDER BY position",
            )?
            .query_map([id], |r| {
                Ok(Credit {
                    name: r.get(0)?,
                    role: r.get(1)?,
                    cast: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let episodes = self
            .tx
            .prepare_cached(
                "SELECT season, number, name, date, stamp_ms, special, providers, conflict,
                        release_season, release_number
                 FROM catalog_episodes WHERE title_id = ?1 ORDER BY id",
            )?
            .query_map([id], |r| {
                Ok(CatalogEpisode {
                    season: r.get(0)?,
                    number: r.get(1)?,
                    name: r.get(2)?,
                    date: r.get(3)?,
                    stamp_ms: r.get(4)?,
                    special: r.get(5)?,
                    providers: from_json(&r.get::<_, String>(6)?),
                    conflict: r.get(7)?,
                    released: r.get::<_, Option<u32>>(8)?.zip(r.get::<_, Option<u32>>(9)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(SavedCatalog {
            id,
            title: CatalogTitle {
                kind,
                name,
                original_name,
                year,
                original_language,
                overview,
                runtime,
                status,
                genres: from_json(&genres),
                poster,
                ids,
                releases,
                credits,
                seasons: from_json(&seasons),
                network,
                timezone,
                videos: videos.and_then(|v| serde_json::from_str(&v).ok()),
            },
            episodes,
            refreshed_ms,
        }))
    }

    /// The local title a provider's ID maps to.
    pub fn catalog_by_id(&self, provider: &str, value: &str) -> Result<Option<CatalogId>> {
        Ok(self
            .tx
            .query_row(
                "SELECT title_id FROM catalog_ids WHERE provider = ?1 AND value = ?2",
                params![provider, value],
                |r| r.get(0),
            )
            .optional()?)
    }

    // Work links

    pub fn work_link(&self, work: WorkId) -> Result<Option<CatalogLink>> {
        let row: Option<(Option<i64>, Option<u32>, Option<u32>)> = self
            .tx
            .query_row(
                "SELECT catalog_id, season, episode FROM works WHERE id = ?1",
                [work.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(match row {
            Some((Some(id), season, episode)) => Some(CatalogLink {
                id,
                episode: season.zip(episode),
            }),
            _ => None,
        })
    }

    /// The work that plays a catalog movie or episode.
    pub fn work_for(&self, link: &CatalogLink) -> Result<Option<Work>> {
        let (season, episode) = coordinates(link);
        let id: Option<i64> = self
            .tx
            .query_row(
                "SELECT id FROM works WHERE catalog_id = ?1
                 AND ifnull(season, -1) = ifnull(?2, -1) AND ifnull(episode, -1) = ifnull(?3, -1)",
                params![link.id, season, episode],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.work(WorkId(id)),
            None => Ok(None),
        }
    }

    /// Link a work to a catalog movie or episode and give it the catalog's
    /// title. The title is no longer provisional.
    pub fn link_work(&self, work: WorkId, link: &CatalogLink, title: &str) -> Result<Work> {
        let title = work_title(title).map_err(|e| anyhow!(e))?;
        if let Some(other) = self.work_for(link)?
            && other.id != work
        {
            bail!("Already in the library as “{}”", other.title);
        }
        let exists: bool = self.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM catalog_titles WHERE id = ?1)",
            [link.id],
            |r| r.get(0),
        )?;
        if !exists {
            bail!("That catalog title is no longer saved");
        }
        let (season, episode) = coordinates(link);
        let changed = self.tx.execute(
            "UPDATE works SET catalog_id = ?2, season = ?3, episode = ?4, title = ?5,
                              provisional = 0
             WHERE id = ?1",
            params![work.0, link.id, season, episode, title],
        )?;
        if changed == 0 {
            bail!("That title no longer exists");
        }
        // Watch state synced before the title was saved here applies now.
        self.apply_synced_work(work)?;
        self.work(work)?
            .ok_or_else(|| anyhow!("The work was not saved"))
    }

    /// Add a torrent file found for a catalog item: as another source of
    /// the work that already plays it, by linking the unlinked work the file
    /// belongs to, or as a new work.
    pub fn add_catalog_torrent(
        &self,
        link: &CatalogLink,
        title: &str,
        source: &NewSource,
    ) -> Result<CatalogImported> {
        let torrent = &source.torrent;
        let owner = self.torrent_work(&torrent.info_hash, torrent.file)?;
        if let Some(work) = self.work_for(link)? {
            return match owner {
                Some(id) if id == work.id => {
                    self.describe_source(source)?;
                    Ok(CatalogImported::Existing(work))
                }
                Some(id) => {
                    let other = self.work(id)?.map(|w| w.title).unwrap_or_default();
                    bail!("That file is already the source of {other}")
                }
                None => {
                    self.add_source(work.id, source)?;
                    Ok(CatalogImported::AddedSource(work))
                }
            };
        }
        if let Some(id) = owner {
            if self.work_link(id)?.is_some() {
                let other = self.work(id)?.map(|w| w.title).unwrap_or_default();
                bail!("That file is already the source of {other}");
            }
            self.describe_source(source)?;
            return Ok(CatalogImported::Existing(self.link_work(id, link, title)?));
        }
        let work = self.add_torrent(torrent, title, false)?.work().clone();
        self.describe_source(source)?;
        Ok(CatalogImported::Added(
            self.link_work(work.id, link, title)?,
        ))
    }

    /// Keep a torrent file as another source of a torrent work. Returns
    /// whether it was new.
    pub fn add_source(&self, work: WorkId, source: &NewSource) -> Result<bool> {
        let current = self
            .work(work)?
            .ok_or_else(|| anyhow!("That title no longer exists"))?;
        if !matches!(current.kind, WorkKind::Torrent { .. }) {
            bail!("Only a torrent title can take other torrent sources");
        }
        let torrent = &source.torrent;
        match self.torrent_work(&torrent.info_hash, torrent.file)? {
            Some(id) if id == work => {
                self.describe_source(source)?;
                Ok(false)
            }
            Some(id) => {
                let other = self.work(id)?.map(|w| w.title).unwrap_or_default();
                bail!("That file is already the source of {other}")
            }
            None => {
                self.save_torrent(torrent)?;
                self.insert_source(work, torrent)?;
                self.describe_source(source)?;
                Ok(true)
            }
        }
    }

    /// Save what is known of a source that is already recorded.
    fn describe_source(&self, source: &NewSource) -> Result<()> {
        let (verified_ms, rate) = match source.verified {
            Some((ms, rate)) => (Some(ms), Some(rate as i64)),
            None => (None, None),
        };
        self.tx.execute(
            "UPDATE work_sources SET quality = ?3, height = ?4, hdr = ?5, edition = ?6,
                 provenance = ?7,
                 verified_ms = coalesce(?8, verified_ms), rate_bps = coalesce(?9, rate_bps)
             WHERE info_hash = ?1 AND file_index = ?2",
            params![
                source.torrent.info_hash.to_ascii_lowercase(),
                source.torrent.file as i64,
                source.quality,
                source.height,
                source.hdr,
                source.edition,
                source.provenance,
                verified_ms,
                rate
            ],
        )?;
        Ok(())
    }

    /// A work's sources: the current one first, then the highest.
    pub fn sources(&self, work: WorkId) -> Result<Vec<SavedSource>> {
        let mut statement = self.tx.prepare_cached(
            "SELECT s.info_hash, s.file_index, s.path, s.size, s.quality, s.height, s.hdr,
                    s.edition, s.duration_ms, s.provenance, s.verified_ms, s.rate_bps,
                    t.work_id IS NOT NULL AS current
             FROM work_sources s
             LEFT JOIN torrent_files t ON t.work_id = s.work_id
                 AND t.info_hash = s.info_hash AND t.file_index = s.file_index
             WHERE s.work_id = ?1
             ORDER BY current DESC, s.height DESC NULLS LAST, s.added_ms, s.file_index",
        )?;
        let rows = statement.query_map([work.0], source)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The sources of the saved episodes of a series, one for each torrent:
    /// those they play from now first, then the one added last.
    pub fn series_sources(&self, catalog: CatalogId) -> Result<Vec<SavedSource>> {
        let mut statement = self.tx.prepare_cached(
            "SELECT s.info_hash, s.file_index, s.path, s.size, s.quality, s.height, s.hdr,
                    s.edition, s.duration_ms, s.provenance, s.verified_ms, s.rate_bps,
                    t.work_id IS NOT NULL AS current
             FROM works w
             JOIN work_sources s ON s.work_id = w.id
             LEFT JOIN torrent_files t ON t.work_id = s.work_id
                 AND t.info_hash = s.info_hash AND t.file_index = s.file_index
             WHERE w.catalog_id = ?1
             ORDER BY current DESC, s.added_ms DESC, s.file_index",
        )?;
        let mut sources: Vec<SavedSource> = Vec::new();
        for found in statement.query_map([catalog], source)? {
            let found = found?;
            if !sources.iter().any(|s| s.info_hash == found.info_hash) {
                sources.push(found);
            }
        }
        Ok(sources)
    }

    /// Play `work` from another of its sources from now on.
    pub fn use_source(&self, work: WorkId, info_hash: &str, file: usize) -> Result<Work> {
        self.point_at(work, info_hash, file)?;
        self.work(work)?
            .ok_or_else(|| anyhow!("The work was not saved"))
    }

    /// The runtime the player measured for a source.
    pub fn record_duration(&self, info_hash: &str, file: usize, duration_ms: u64) -> Result<()> {
        self.tx.execute(
            "UPDATE work_sources SET duration_ms = ?3 WHERE info_hash = ?1 AND file_index = ?2",
            params![
                info_hash.to_ascii_lowercase(),
                file as i64,
                duration_ms as i64
            ],
        )?;
        Ok(())
    }

    // Provider health

    pub fn health(&self) -> Result<Vec<Health>> {
        let mut statement = self.tx.prepare_cached(
            "SELECT provider, ok_ms, failure, failure_ms, failures, cooldown_until_ms,
                    answer_ms
             FROM provider_health ORDER BY provider",
        )?;
        let rows = statement.query_map([], |r| {
            Ok(Health {
                provider: r.get(0)?,
                ok_ms: r.get(1)?,
                failure: r.get(2)?,
                failure_ms: r.get(3)?,
                failures: r.get(4)?,
                cooldown_until_ms: r.get(5)?,
                answer_ms: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_health(&self, health: &Health) -> Result<()> {
        self.tx.execute(
            "INSERT INTO provider_health (provider, ok_ms, failure, failure_ms, failures,
                                          cooldown_until_ms, answer_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (provider) DO UPDATE SET ok_ms = excluded.ok_ms,
                 failure = excluded.failure, failure_ms = excluded.failure_ms,
                 failures = excluded.failures, cooldown_until_ms = excluded.cooldown_until_ms,
                 answer_ms = excluded.answer_ms",
            params![
                health.provider,
                health.ok_ms,
                health.failure,
                health.failure_ms,
                health.failures,
                health.cooldown_until_ms,
                health.answer_ms
            ],
        )?;
        Ok(())
    }

    // Feeds

    /// The ETag and Last-Modified a feed last answered with.
    pub fn feed_cursor(
        &self,
        credential: &str,
    ) -> Result<Option<(Option<String>, Option<String>)>> {
        Ok(self
            .tx
            .query_row(
                "SELECT etag, last_modified FROM feed_cursors WHERE credential = ?1",
                [credential],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn save_feed_cursor(
        &self,
        credential: &str,
        etag: Option<&str>,
        modified: Option<&str>,
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO feed_cursors (credential, etag, last_modified, checked_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (credential) DO UPDATE SET etag = excluded.etag,
                 last_modified = excluded.last_modified, checked_ms = excluded.checked_ms",
            params![credential, etag, modified, now_ms()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use torflix_core::catalog::ids;
    use torflix_core::policy::health::Outcome;
    use torflix_core::policy::watch::{Checkpoint, Reason};

    use super::*;
    use crate::{Db, Imported};

    fn title(name: &str, ids: &[(&str, &str)]) -> CatalogTitle {
        CatalogTitle {
            kind: TitleKind::Series,
            name: name.into(),
            original_name: Some(format!("{name} (original)")),
            year: Some(2017),
            original_language: Some("de".into()),
            overview: "A town.".into(),
            runtime: Some(55),
            status: "Ended".into(),
            genres: vec!["Drama".into(), "Mystery".into()],
            poster: Some("/p.jpg".into()),
            ids: ids.iter().map(|(p, v)| ExternalId::new(p, *v)).collect(),
            releases: vec![RegionalRelease {
                country: "DE".into(),
                kind: ReleaseKind::Tv,
                date: "2017-12-01".into(),
                note: String::new(),
            }],
            credits: vec![
                Credit {
                    name: "Louis".into(),
                    role: "Jonas".into(),
                    cast: true,
                },
                Credit {
                    name: "Baran".into(),
                    role: "Director".into(),
                    cast: false,
                },
            ],
            seasons: vec![0, 1, 2],
            network: Some("Netflix".into()),
            timezone: Some("Europe/Berlin".into()),
            videos: None,
        }
    }

    fn episode(season: u32, number: Option<u32>, name: &str) -> CatalogEpisode {
        CatalogEpisode {
            season,
            number,
            name: name.into(),
            date: Some("2017-12-01".into()),
            stamp_ms: Some(1_512_115_200_000),
            special: number.is_none(),
            providers: vec!["tvmaze".into(), "tmdb".into()],
            conflict: (season == 1).then(|| "tmdb lists 2017-12-02".into()),
            released: None,
        }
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

    fn source(hash: char, file: usize, height: u32) -> NewSource {
        NewSource {
            torrent: torrent(hash, file),
            quality: format!("{height}p"),
            height: Some(height),
            hdr: None,
            edition: None,
            provenance: r#"[{"provider":"archive"}]"#.into(),
            verified: Some((5, 8_000_000)),
        }
    }

    /// A title read again is the one read before, until it is saved anew;
    /// a save that is rolled back leaves what was there.
    #[test]
    fn a_title_is_read_once_until_it_is_saved_anew() {
        let mut db = Db::open_in_memory().unwrap();
        let mut dark = title("Dark", &[(ids::TMDB_TV, "70523")]);
        let secrets = [episode(1, Some(1), "Secrets")];
        let id = db.transaction(|r| r.save_catalog(&dark, &secrets)).unwrap();
        let other = title("1899", &[(ids::TMDB_TV, "90669")]);
        let other = db.transaction(|r| r.save_catalog(&other, &[])).unwrap();
        let mut read = |id| db.transaction(|r| Ok(r.catalog(id)?.unwrap())).unwrap();
        let (first, beside) = (read(id), read(other));
        assert!(Arc::ptr_eq(&first, &read(id)));

        dark.overview = "Never kept.".into();
        let failed: Result<()> = db.transaction(|r| {
            r.save_catalog(&dark, &[])?;
            assert_eq!(r.catalog(id)?.unwrap().title.overview, "Never kept.");
            bail!("the transaction fails")
        });
        assert!(failed.is_err());
        let mut read = |id| db.transaction(|r| Ok(r.catalog(id)?.unwrap())).unwrap();
        assert_eq!(read(id), first);

        dark.overview = "Kept.".into();
        db.transaction(|r| {
            // Read before it is saved in the same transaction.
            r.catalog(id)?;
            r.save_catalog(&dark, &secrets)
        })
        .unwrap();
        let mut read = |id| db.transaction(|r| Ok(r.catalog(id)?.unwrap())).unwrap();
        assert_eq!(read(id).title.overview, "Kept.");
        assert!(
            Arc::ptr_eq(&beside, &read(other)),
            "another title stays read"
        );
    }

    /// Nothing else writes while Torflix runs, but nothing stops it either.
    #[test]
    fn what_another_program_wrote_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("torflix.db");
        let mut db = Db::open(&path).unwrap();
        let dark = title("Dark", &[(ids::TMDB_TV, "70523")]);
        let id = db.transaction(|r| r.save_catalog(&dark, &[])).unwrap();
        let name = |db: &mut Db| {
            let read = |r: &Repo| Ok(r.catalog(id)?.unwrap().title.name.clone());
            db.transaction(read).unwrap()
        };
        assert_eq!(name(&mut db), "Dark");
        let other = rusqlite::Connection::open(&path).unwrap();
        other
            .execute("UPDATE catalog_titles SET name = '1899'", [])
            .unwrap();
        assert_eq!(name(&mut db), "1899");

        // A write waits for one of the other program's to end.
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let ends = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            other.execute_batch("COMMIT").unwrap();
        });
        let write = |r: &Repo| Ok(r.tx.execute("DELETE FROM catalog_titles", [])?);
        assert_eq!(db.transaction(write).unwrap(), 1);
        ends.join().unwrap();
    }

    #[test]
    fn catalog_titles_keep_their_id_across_refreshes() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let first = title("Dark", &[(ids::TMDB_TV, "70523")]);
            let id = r.save_catalog(
                &first,
                &[episode(1, Some(1), "Secrets"), episode(1, None, "Special")],
            )?;
            let saved = r.catalog(id)?.unwrap();
            assert_eq!(saved.title, first);
            assert_eq!(saved.episodes.len(), 2);
            assert_eq!(saved.episodes[0], episode(1, Some(1), "Secrets"));
            assert!(saved.refreshed_ms > 0);
            // A refresh that adds an ID and replaces the episodes.
            let mut second = title("Dark", &[(ids::TMDB_TV, "70523"), (ids::IMDB, "tt5753856")]);
            second.overview = "Updated.".into();
            let again = r.save_catalog(&second, &[episode(2, Some(1), "Beginnings")])?;
            assert_eq!(again, id);
            let saved = r.catalog(id)?.unwrap();
            assert_eq!(saved.title.overview, "Updated.");
            assert_eq!(saved.title.ids.len(), 2);
            assert_eq!(saved.episodes.len(), 1);
            assert_eq!(saved.episodes[0].season, 2);
            assert_eq!(r.catalog_by_id(ids::IMDB, "tt5753856")?, Some(id));
            assert_eq!(r.catalog(999)?, None);
            // IDs that belong to two saved titles are refused.
            let other = r.save_catalog(&title("Other", &[(ids::TMDB_TV, "1")]), &[])?;
            assert_ne!(other, id);
            let error = r
                .save_catalog(
                    &title("Mixed", &[(ids::TMDB_TV, "1"), (ids::IMDB, "tt5753856")]),
                    &[],
                )
                .unwrap_err()
                .to_string();
            assert!(error.contains("Other") && error.contains("Dark"), "{error}");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn trailers_are_kept_and_asked_for_where_they_never_were() {
        use torflix_core::catalog::VideoKind;
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let plain = title("Dark", &[(ids::TMDB_TV, "70523")]);
            let id = r.save_catalog(&plain, &[])?;
            let videos =
                |r: &Repo| Ok::<_, anyhow::Error>(r.catalog(id)?.unwrap().title.videos.clone());
            // Saved before they were asked for.
            assert_eq!(videos(r)?, None);
            r.save_videos(id, &[])?;
            assert_eq!(videos(r)?, Some(Vec::new()), "asked: there are none");
            // A week later there may be one.
            r.tx.execute(
                "UPDATE catalog_titles SET videos_ms = videos_ms - ?1",
                [NO_VIDEOS_MS + 60_000],
            )?;
            assert_eq!(videos(r)?, None);
            let trailer = Video {
                key: "Way9Dexny3w".into(),
                kind: VideoKind::Trailer,
                official: true,
                language: Some("en".into()),
                published: "2024-01-01T00:00:00.000Z".into(),
            };
            let mut found = plain.clone();
            found.videos = Some(vec![trailer.clone()]);
            assert_eq!(r.save_catalog(&found, &[])?, id);
            // A lookup that did not ask for them leaves them be.
            r.save_catalog(&plain, &[])?;
            assert_eq!(videos(r)?, Some(vec![trailer]));
            Ok(())
        })
        .unwrap();
        // Also those of a title that was read before.
        let id = db.transaction(|r| r.catalog_by_id(ids::TMDB_TV, "70523"));
        let id = id.unwrap().unwrap();
        let read = |r: &Repo| Ok(r.catalog(id)?.unwrap().title.videos.as_ref().map(Vec::len));
        assert_eq!(db.transaction(read).unwrap(), Some(1));
        db.transaction(|r| r.save_videos(id, &[])).unwrap();
        assert_eq!(db.transaction(read).unwrap(), Some(0));
    }

    #[test]
    fn catalog_torrents_add_works_sources_or_links() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let id = r.save_catalog(&title("Dark", &[(ids::TMDB_TV, "70523")]), &[])?;
            let e1 = CatalogLink {
                id,
                episode: Some((1, 1)),
            };
            let e2 = CatalogLink {
                id,
                episode: Some((1, 2)),
            };
            // A new work for the episode.
            let CatalogImported::Added(work) =
                r.add_catalog_torrent(&e1, "Dark S01E01", &source('a', 0, 1080))?
            else {
                panic!("added");
            };
            assert!(!work.provisional);
            assert_eq!(work.title, "Dark S01E01");
            assert_eq!(r.work_link(work.id)?, Some(e1.clone()));
            assert_eq!(r.work_for(&e1)?.map(|w| w.id), Some(work.id));
            // Another release of it becomes another source.
            let added = r.add_catalog_torrent(&e1, "Dark S01E01", &source('b', 0, 2160))?;
            assert_eq!(added, CatalogImported::AddedSource(work.clone()));
            // The same file again.
            let again = r.add_catalog_torrent(&e1, "Dark S01E01", &source('b', 0, 2160))?;
            assert!(matches!(again, CatalogImported::Existing(ref w) if w.id == work.id));
            let sources = r.sources(work.id)?;
            assert_eq!(sources.len(), 2);
            assert!(sources[0].current);
            assert_eq!(sources[0].height, Some(1080));
            assert_eq!(sources[1].height, Some(2160));
            assert_eq!(sources[1].rate_bps, Some(8_000_000));
            assert_eq!(sources[1].quality, "2160p");
            // A file already imported without a link is linked.
            let loose = r
                .add_torrent(&torrent('c', 1), "loose", true)?
                .work()
                .clone();
            let linked = r.add_catalog_torrent(&e2, "Dark S01E02", &source('c', 1, 720))?;
            let CatalogImported::Existing(linked) = linked else {
                panic!("existing");
            };
            assert_eq!(
                (linked.id, linked.title.as_str()),
                (loose.id, "Dark S01E02")
            );
            assert_eq!(r.sources(loose.id)?[0].height, Some(720));
            // A file that is another linked work's source is refused.
            let error = r
                .add_catalog_torrent(&e2, "Dark S01E02", &source('a', 0, 1080))
                .unwrap_err();
            assert!(error.to_string().contains("Dark S01E01"), "{error}");
            let film = r.save_catalog(&title("Film", &[(ids::TMDB_MOVIE, "9")]), &[])?;
            let film = CatalogLink {
                id: film,
                episode: None,
            };
            let error = r
                .add_catalog_torrent(&film, "Film", &source('b', 0, 2160))
                .unwrap_err();
            assert!(error.to_string().contains("Dark S01E01"), "{error}");
            // One work per catalog item.
            let error = r.link_work(loose.id, &e1, "x").unwrap_err();
            assert!(
                error.to_string().contains("Already in the library"),
                "{error}"
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn switching_sources_and_keeping_metainfo() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let work = r.add_torrent(&torrent('a', 0), "Film", false)?.work().clone();
            assert!(r.add_source(work.id, &source('b', 2, 2160))?);
            assert!(!r.add_source(work.id, &source('b', 2, 2160))?);
            let switched = r.use_source(work.id, &"B".repeat(40), 2)?;
            assert!(matches!(
                switched.kind,
                WorkKind::Torrent { ref info_hash, file: 2, size: 1002, .. } if *info_hash == "b".repeat(40)
            ));
            let sources = r.sources(work.id)?;
            assert_eq!(sources.len(), 2);
            assert!(sources[0].current && sources[0].file == 2);
            assert!(!sources[1].current);
            // A source of another work is refused.
            let other = r.add_torrent(&torrent('c', 0), "Other", false)?.work().clone();
            assert!(r.use_source(work.id, &"c".repeat(40), 0).is_err());
            assert!(r.add_source(work.id, &source('c', 0, 720)).is_err());
            let local = r.add_local_file(std::path::Path::new("/x.mkv"), 1)?;
            assert!(r.add_source(local.id, &source('d', 0, 720)).is_err());
            // The old current source is still kept, so its metainfo stays.
            assert!(r.metainfo(&"a".repeat(40)).is_ok());
            // Replacing drops the replaced source and forgets unused metainfo,
            // but keeps metainfo another source row still needs.
            let replaced = r.replace_source(work.id, &torrent('e', 0))?;
            assert!(matches!(replaced.kind, WorkKind::Torrent { ref info_hash, .. } if *info_hash == "e".repeat(40)));
            assert!(r.metainfo(&"b".repeat(40)).is_err(), "b is no longer used");
            assert!(r.metainfo(&"a".repeat(40)).is_ok(), "a is still a source");
            assert_eq!(r.sources(work.id)?.len(), 2);
            // Replacing with one of its other sources makes it current.
            r.replace_source(work.id, &torrent('a', 0))?;
            let sources = r.sources(work.id)?;
            assert_eq!(sources.len(), 1);
            assert!(sources[0].current && sources[0].info_hash == "a".repeat(40));
            assert!(r.metainfo(&"e".repeat(40)).is_err());
            r.record_duration(&"a".repeat(40), 0, 5_400_000)?;
            assert_eq!(r.sources(work.id)?[0].duration_ms, Some(5_400_000));
            assert_eq!(r.work(other.id)?.unwrap().title, "Other");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn health_and_feed_cursors_round_trip() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            assert!(r.health()?.is_empty());
            let mut h = Health::new("archive");
            h.record(&Outcome::Failed("HTTP 500".into()), 1000);
            r.save_health(&h)?;
            h.record(&Outcome::Failed("timeout".into()), 2000);
            h.answered(9_300);
            r.save_health(&h)?;
            r.save_health(&Health::new("peertube"))?;
            let saved = r.health()?;
            assert_eq!(saved.len(), 2);
            assert_eq!(saved[0], h);
            assert_eq!(saved[0].failures, 2);
            assert_eq!(saved[0].answer_ms, Some(9_300));
            assert_eq!(saved[1].answer_ms, None);
            assert_eq!(r.feed_cursor("feed-1")?, None);
            r.save_feed_cursor("feed-1", Some("\"abc\""), None)?;
            r.save_feed_cursor(
                "feed-1",
                Some("\"def\""),
                Some("Tue, 01 Dec 2026 10:00:00 GMT"),
            )?;
            assert_eq!(
                r.feed_cursor("feed-1")?,
                Some((
                    Some("\"def\"".into()),
                    Some("Tue, 01 Dec 2026 10:00:00 GMT".into())
                ))
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn upgrading_a_torrent_library_keeps_history_and_sources() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("torflix.db");
        {
            // Schema 2, written as stage 2 left it.
            let conn = Connection::open(&path).unwrap();
            for sql in [
                include_str!("../migrations/0001_initial.sql"),
                include_str!("../migrations/0002_torrents.sql"),
            ] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 2).unwrap();
            let hash = "a".repeat(40);
            conn.execute_batch(&format!(
                "INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0);
                 INSERT INTO works (id, kind, title, provisional, created_ms)
                     VALUES (7, 'torrent', 'Coastline', 0, 1234);
                 INSERT INTO torrents VALUES ('{hash}', 'Coastline', x'0102', 0);
                 INSERT INTO torrent_files VALUES (7, '{hash}', 0, 'Coastline.mkv', 99);
                 INSERT INTO progress (profile_id, work_id, position_ms) VALUES (1, 7, 61000);"
            ))
            .unwrap();
        }
        let mut db = Db::open(&path).unwrap();
        assert!(crate::migrate::backup_path(&path, 2).exists());
        db.transaction(|r| {
            let work = r.work(WorkId(7))?.unwrap();
            assert_eq!(work.title, "Coastline");
            assert_eq!(
                r.progress(torflix_core::ProfileId(1), work.id)?.position_ms,
                61_000
            );
            let sources = r.sources(work.id)?;
            assert_eq!(sources.len(), 1);
            assert!(sources[0].current);
            assert_eq!(
                (
                    sources[0].path.as_str(),
                    sources[0].size,
                    sources[0].quality.as_str()
                ),
                ("Coastline.mkv", 99, "")
            );
            assert_eq!(r.work_link(work.id)?, None);
            // Importing the same file again finds the work.
            let again = r.add_torrent(
                &NewTorrent {
                    info_hash: "a".repeat(40),
                    name: "Coastline".into(),
                    metainfo: vec![1, 2],
                    file: 0,
                    path: "Coastline.mkv".into(),
                    size: 99,
                },
                "Again",
                true,
            )?;
            assert!(matches!(again, Imported::Existing(ref w) if w.id == work.id));
            let applied = r.checkpoint(
                torflix_core::ProfileId(1),
                work.id,
                0,
                &Checkpoint {
                    position_ms: 70_000,
                    duration_ms: None,
                    completed: false,
                    reason: Reason::Stopped,
                },
            )?;
            assert_eq!(applied, crate::Applied::Saved);
            Ok(())
        })
        .unwrap();
    }
}
