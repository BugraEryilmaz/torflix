//! What a profile did on its other devices, put to use here: the series it
//! follows, its watchlist and its favorites, what it is part way through,
//! and its own settings.
//!
//! Devices share numbers, not titles. What came for a title that is not
//! saved here waits in the marks and records until it is, and
//! [`Repo::titles_wanted`] says which titles to look up.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::suggest::Key;
use torflix_core::settings::SHARED;
use torflix_core::{ProfileId, ProfileSettings, Progress};
use torflix_sync_protocol as protocol;

use crate::catalog::{CatalogId, CatalogLink};
use crate::marks::{Mark, What, title_kind};
use crate::repo::{Repo, now_ms};
use crate::{SavedCatalog, TitleRef};

/// The value of a [`What::Follow`] mark.
fn followed(notify: bool) -> u32 {
    if notify { 1 } else { 2 }
}

/// A follow, or a place on the watchlist or among the favorites, as shared.
struct Listed {
    key: Key,
    what: What,
    value: u32,
    at_ms: i64,
}

impl Repo<'_> {
    // Lists

    /// Note that the profile follows a series since `at`, or with `None` no
    /// longer does, for its other devices. A series TMDB does not have stays
    /// on this one.
    pub(crate) fn share_follow(
        &self,
        profile: ProfileId,
        catalog: CatalogId,
        follow: Option<(bool, i64)>,
        changed_ms: i64,
    ) -> Result<()> {
        let id = self.catalog(catalog)?.and_then(|saved| {
            let id = saved.title.id(ids::TMDB_TV)?;
            id.parse().ok().filter(|id| *id > 0)
        });
        let Some(id) = id else {
            return Ok(());
        };
        let mark = Mark {
            key: (TitleKind::Series, id),
            episode: None,
            what: What::Follow,
            value: follow.map_or(0, |(notify, _)| followed(notify)),
            at_ms: follow.map_or(changed_ms, |(_, at)| at),
            name: None,
            year: None,
        };
        self.write_mark(profile, &mark, changed_ms)
    }

    /// Note that a title is on one of the profile's lists, or no longer.
    pub(crate) fn share_listed(
        &self,
        profile: ProfileId,
        key: Key,
        what: What,
        on: bool,
        at_ms: i64,
    ) -> Result<()> {
        let mark = Mark {
            key,
            episode: None,
            what,
            value: u32::from(on),
            at_ms,
            name: None,
            year: None,
        };
        self.write_mark(profile, &mark, at_ms)
    }

    fn listed(&self, profile: ProfileId) -> Result<Vec<Listed>> {
        let mut query = self.tx.prepare_cached(
            "SELECT kind, tmdb_id, what, value, at_ms FROM title_marks
             WHERE profile_id = ?1 AND episode = -1
                 AND what IN ('follow', 'watchlist', 'favorite')
             ORDER BY what, at_ms DESC",
        )?;
        let rows = query.query_map([profile.0], |r| {
            let (kind, what): (String, String) = (r.get(0)?, r.get(2)?);
            let id = r.get::<_, i64>(1)? as u64;
            let (value, at_ms) = (r.get(3)?, r.get(4)?);
            let known = TitleKind::parse(&kind).zip(What::parse(&what));
            Ok(known.map(|(kind, what)| Listed {
                key: (kind, id),
                what,
                value,
                at_ms,
            }))
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    fn saved_title(&self, key: Key) -> Result<Option<CatalogId>> {
        self.catalog_by_id(ids::tmdb(key.0), &key.1.to_string())
    }

    /// What is known here of a title, to show it on a list.
    fn known_title(&self, key: Key) -> Result<Option<TitleRef>> {
        if let Some(id) = self.saved_title(key)?
            && let Some(SavedCatalog { title, .. }) = self.catalog(id)?.as_deref()
        {
            return Ok(TitleRef::of_catalog(title));
        }
        let suggested = self.suggested_title(key)?;
        Ok(suggested.filter(|title| !title.name.is_empty()))
    }

    /// Whether this device is as `listed` says.
    fn holds(&self, profile: ProfileId, listed: &Listed) -> Result<bool> {
        if listed.what == What::Follow {
            let follow = match self.saved_title(listed.key)? {
                Some(id) => self.follow_of(profile, id)?,
                None => None,
            };
            return Ok(follow.map_or(0, |f| followed(f.notify)) == listed.value);
        }
        let row: Option<(bool, Option<i64>)> = self
            .tx
            .prepare_cached(
                "SELECT favorite, watchlist_ms FROM title_feedback
                 WHERE profile_id = ?1 AND kind = ?2 AND tmdb_id = ?3",
            )?
            .query_row(
                params![profile.0, listed.key.0.as_str(), listed.key.1 as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (favorite, watchlist) = row.unwrap_or_default();
        Ok(match listed.what {
            What::Watchlist => watchlist == (listed.value > 0).then_some(listed.at_ms),
            _ => favorite == (listed.value > 0),
        })
    }

    /// Bring follows, watchlist and favorites here in line with the marks.
    /// What a title is needed for waits until one is saved. Returns whether
    /// anything changed.
    pub(crate) fn apply_lists(&self, profile: ProfileId) -> Result<bool> {
        let mut changed = false;
        for listed in self.listed(profile)? {
            if self.holds(profile, &listed)? {
                continue;
            }
            let on = listed.value > 0;
            if listed.what == What::Follow {
                let Some(id) = self.saved_title(listed.key)? else {
                    continue;
                };
                if on {
                    self.tx.execute(
                        "INSERT INTO follows (profile_id, catalog_id, notify, added_ms)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT DO UPDATE SET notify = excluded.notify",
                        params![profile.0, id, listed.value == followed(true), listed.at_ms],
                    )?;
                } else {
                    self.drop_follow(profile, id)?;
                }
            } else if on {
                let Some(title) = self.known_title(listed.key)? else {
                    continue;
                };
                match listed.what {
                    What::Watchlist => self.put_watchlist(profile, &title, Some(listed.at_ms))?,
                    _ => self.put_feedback(profile, &title, Some(true), None, listed.at_ms)?,
                }
            } else {
                let off = match listed.what {
                    What::Watchlist => "watchlist_ms = NULL",
                    _ => "favorite = 0",
                };
                let (kind, id) = (listed.key.0.as_str(), listed.key.1 as i64);
                self.tx.execute(
                    &format!(
                        "UPDATE title_feedback SET {off}
                         WHERE profile_id = ?1 AND kind = ?2 AND tmdb_id = ?3"
                    ),
                    params![profile.0, kind, id],
                )?;
                self.forget_empty_feedback(profile, listed.key)?;
            }
            changed = true;
        }
        Ok(changed)
    }

    /// Put to use what came from other devices and can be by now. Returns
    /// whether anything here changed. Nothing is before the first merge was
    /// reviewed.
    pub fn sync_settle(&self, profile: ProfileId) -> Result<bool> {
        if self.sync_link(profile)?.is_none_or(|l| l.reviewing) {
            return Ok(false);
        }
        let watched = self.apply_waiting(profile)?;
        Ok(self.apply_lists(profile)? || watched)
    }

    /// The titles other devices speak of whose details are missing here,
    /// the ones to look up first in front: what is followed or on a list,
    /// then the series watched and the films left part way, latest first. A
    /// film that was finished is not shown anywhere for it.
    pub fn titles_wanted(&self, profile: ProfileId) -> Result<Vec<Key>> {
        if self
            .sync_link(profile)?
            .is_none_or(|l| l.reviewing || !l.enabled)
        {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::new();
        let mut wanted = Vec::new();
        for listed in self.listed(profile)? {
            if listed.value > 0
                && !seen.contains(&listed.key)
                && !self.holds(profile, &listed)?
                && self.saved_title(listed.key)?.is_none()
                && seen.insert(listed.key)
            {
                wanted.push(listed.key);
            }
        }
        let mut query = self.tx.prepare_cached(
            "SELECT key, position_ms > 0 FROM sync_versions
             WHERE profile_id = ?1 AND applied_revision IS NULL
                 AND (watched = 1 OR position_ms > 0)
             ORDER BY activity_ms DESC, key",
        )?;
        let rows = query.query_map([profile.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?;
        for row in rows {
            let (key, begun) = row?;
            let Some(key) = protocol::MarkKey::parse(&key) else {
                continue;
            };
            let key = (title_kind(&key), key.tmdb);
            if (key.0 == TitleKind::Series || begun)
                && seen.insert(key)
                && self.saved_title(key)?.is_none()
            {
                wanted.push(key);
            }
        }
        Ok(wanted)
    }

    /// What the profile left part way on another device and has no source
    /// for here, the latest first, at most `limit`.
    pub fn begun_elsewhere(
        &self,
        profile: ProfileId,
        limit: usize,
    ) -> Result<Vec<(CatalogLink, TitleRef, Progress)>> {
        let mut query = self.tx.prepare_cached(
            "SELECT v.key, v.position_ms, v.duration_ms, v.watched, v.activity_ms
             FROM sync_versions v JOIN sync_links l ON l.profile_id = v.profile_id
             WHERE v.profile_id = ?1 AND l.reviewing = 0 AND v.position_ms > 0
                 AND NOT EXISTS (SELECT 1 FROM sync_outbox o
                                 WHERE o.profile_id = v.profile_id AND o.key = v.key)
             ORDER BY v.activity_ms DESC, v.key",
        )?;
        let rows = query.query_map([profile.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Progress {
                    position_ms: r.get::<_, i64>(1)? as u64,
                    duration_ms: r.get::<_, Option<i64>>(2)?.map(|d| d as u64),
                    watched: r.get(3)?,
                    last_played_ms: Some(r.get(4)?),
                    ..Default::default()
                },
            ))
        })?;
        let mut begun = Vec::new();
        for row in rows {
            let (key, progress) = row?;
            if begun.len() == limit {
                break;
            }
            let Some(link) = self.key_link(&key)? else {
                continue;
            };
            if self.work_for(&link)?.is_some() {
                continue;
            }
            if let Some(saved) = self.catalog(link.id)?
                && let Some(title) = TitleRef::of_catalog(&saved.title)
            {
                begun.push((link, title, progress));
            }
        }
        Ok(begun)
    }

    // Settings

    /// Note which of the settings that devices share were changed.
    pub(crate) fn note_settings(
        &self,
        profile: ProfileId,
        before: &ProfileSettings,
        after: &ProfileSettings,
    ) -> Result<()> {
        let (before, after) = (serde_json::to_value(before)?, serde_json::to_value(after)?);
        for name in SHARED.iter().filter(|name| before[**name] != after[**name]) {
            // Later than what this device has seen of it, as with marks.
            self.tx.execute(
                "INSERT INTO shared_settings (profile_id, name, changed_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET sent = 0,
                     changed_ms = max(excluded.changed_ms, changed_ms + 1)",
                params![profile.0, name, now_ms()],
            )?;
        }
        Ok(())
    }

    /// When each shared setting was changed and whether the space has it.
    /// One that is not as it comes, and has no time, is of before times
    /// were kept.
    fn settings_changed(
        &self,
        profile: ProfileId,
        now: &Value,
    ) -> Result<HashMap<String, (i64, bool)>> {
        let mut query = self.tx.prepare_cached(
            "SELECT name, changed_ms, sent FROM shared_settings WHERE profile_id = ?1",
        )?;
        let mut changed = query
            .query_map([profile.0], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect::<rusqlite::Result<HashMap<String, (i64, bool)>>>()?;
        let default = serde_json::to_value(ProfileSettings::default())?;
        for name in SHARED.iter().filter(|name| now[**name] != default[**name]) {
            changed.entry((*name).to_owned()).or_insert((0, false));
        }
        Ok(changed)
    }

    /// The settings the space does not have yet.
    pub fn unsent_settings(&self, profile: ProfileId) -> Result<Vec<protocol::Setting>> {
        if self.sync_link(profile)?.is_none_or(|l| l.reviewing) {
            return Ok(Vec::new());
        }
        let now = serde_json::to_value(self.profile_settings(profile)?)?;
        let changed = self.settings_changed(profile, &now)?;
        let mut unsent: Vec<protocol::Setting> = changed
            .into_iter()
            .filter(|(name, (_, sent))| !sent && SHARED.contains(&name.as_str()))
            .map(|(name, (changed_ms, _))| protocol::Setting {
                value: now[&name].to_string(),
                name,
                changed_ms,
            })
            .collect();
        unsent.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(unsent)
    }

    /// Take in the space's settings. One changed here since they were asked
    /// for stays, to be sent. Returns whether any here changed.
    pub fn receive_settings(
        &self,
        profile: ProfileId,
        settings: &protocol::Settings,
    ) -> Result<bool> {
        let mut now = serde_json::to_value(self.profile_settings(profile)?)?;
        let changed = self.settings_changed(profile, &now)?;
        let mut new = false;
        for setting in &settings.settings {
            let name = setting.name.as_str();
            if setting.invalid().is_some() || !SHARED.contains(&name) {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(&setting.value) else {
                continue;
            };
            let here = changed.get(name).map(|(at, _)| *at);
            if here.is_some_and(|at| at > setting.changed_ms) {
                continue;
            }
            if now[name] != value {
                let mut next = now.clone();
                next[name] = value;
                // A choice only a newer version offers stays with those.
                let sound = serde_json::from_value::<ProfileSettings>(next.clone())
                    .is_ok_and(|settings| settings.validate().is_ok());
                if !sound {
                    continue;
                }
                (now, new) = (next, true);
            }
            self.tx.execute(
                "INSERT INTO shared_settings (profile_id, name, changed_ms, sent)
                 VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT DO UPDATE SET changed_ms = excluded.changed_ms, sent = 1",
                params![profile.0, name, setting.changed_ms],
            )?;
        }
        if new {
            self.write_profile_settings(profile, &serde_json::from_value(now)?)?;
        }
        Ok(new)
    }
}

#[cfg(test)]
mod tests;
