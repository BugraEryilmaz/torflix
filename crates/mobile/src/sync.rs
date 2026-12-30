//! Watch sync: the profile's history, lists and settings on all of its
//! devices.

use std::collections::HashSet;

use torflix_app::sync::{Command, DEFAULT_SERVER, credential_name, summary};
use torflix_core::ProfileId;
use torflix_store::{Conflict, SyncLink};
use torflix_sync_client::{Client, Error};

use crate::core::{Change, Inner, Torflix, lock};
use crate::{Result, failed, said};

/// How the profile's sync does.
#[derive(Clone, Debug, uniffi::Record)]
pub struct SyncState {
    pub on: bool,
    pub paused: bool,
    pub summary: String,
    pub server: String,
    /// This phone and the others both have a history, and the viewer says
    /// whether they belong together.
    pub reviewing: Option<Review>,
    /// Episodes and films where they differ.
    pub conflicts: Vec<Difference>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Review {
    pub only_here: u64,
    pub only_there: u64,
    /// Known differently here and there: the viewer says which stays.
    pub differ: Vec<Difference>,
}

/// A title this phone and the other devices know differently.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Difference {
    pub key: String,
    pub title: String,
    pub here: String,
    pub there: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct SyncDevice {
    pub id: u64,
    pub name: String,
    pub this: bool,
}

/// How a device comes into a profile's sync.
pub(crate) enum JoinWith {
    /// With the one-time code another of its devices gave out.
    Code(String),
    /// As its first device.
    New,
}

fn difference(c: Conflict) -> Difference {
    Difference {
        title: c.title.unwrap_or_else(|| "A title".into()),
        here: place(c.local.0, c.local.1),
        there: place(c.remote.position_ms, c.remote.watched),
        key: c.key,
    }
}

fn place(position_ms: u64, watched: bool) -> String {
    match (position_ms, watched) {
        (0, true) => "watched".into(),
        (0, false) => "not watched".into(),
        (at, watched) => {
            let at = torflix_app::status::duration(at as f64 / 1000.);
            match watched {
                true => format!("watched, at {at}"),
                false => format!("at {at}"),
            }
        }
    }
}

#[uniffi::export]
impl Torflix {
    pub fn sync_state(&self) -> Result<SyncState> {
        let profile = self.0.someone()?;
        self.0.read(move |r| {
            let Some(link) = r.sync_link(profile)? else {
                return Ok(SyncState {
                    on: false,
                    paused: false,
                    summary: "Off. History stays on this phone.".into(),
                    server: DEFAULT_SERVER.into(),
                    reviewing: None,
                    conflicts: Vec::new(),
                });
            };
            let preview = match link.reviewing && link.last_success_ms.is_some() {
                true => Some(r.sync_preview(profile)?),
                false => None,
            };
            let conflicts = r.sync_conflicts(profile)?.into_iter();
            Ok(SyncState {
                on: true,
                paused: !link.enabled,
                summary: summary(&link),
                reviewing: preview.map(|p| Review {
                    only_here: p.upload,
                    only_there: p.download,
                    differ: p.conflicts.into_iter().map(difference).collect(),
                }),
                conflicts: conflicts.map(difference).collect(),
                server: link.server,
            })
        })
    }

    /// Turn sync on for the profile, which other devices can then join.
    pub fn start_sync(&self, server: Option<String>) -> Result<()> {
        let server = server.unwrap_or_else(|| DEFAULT_SERVER.into());
        let profile = self.0.someone()?;
        self.0.join_sync(profile, &server, JoinWith::New, None)
    }

    /// Join the sync of the device that gave out this code.
    pub fn enter_sync_code(&self, code: String, server: Option<String>) -> Result<()> {
        let server = server.unwrap_or_else(|| DEFAULT_SERVER.into());
        let profile = self.0.someone()?;
        self.0
            .join_sync(profile, &server, JoinWith::Code(code.trim().into()), None)
    }

    /// A one-time code for another device to join with.
    pub fn sync_code(&self) -> Result<String> {
        Ok(self.0.sync_client()?.invite().map_err(sync_said)?.code)
    }

    pub fn sync_devices(&self) -> Result<Vec<SyncDevice>> {
        let devices = self.0.sync_client()?.devices().map_err(sync_said)?;
        Ok(devices
            .into_iter()
            .map(|d| SyncDevice {
                id: d.id,
                name: d.name,
                this: d.current,
            })
            .collect())
    }

    pub fn remove_sync_device(&self, id: u64) -> Result<()> {
        self.0.sync_client()?.revoke(id).map_err(sync_said)
    }

    pub fn sync_now(&self) -> Result<()> {
        self.0.syncer.send(Command::Now(self.0.someone()?));
        Ok(())
    }

    pub fn pause_sync(&self, paused: bool) -> Result<()> {
        let profile = self.0.someone()?;
        let link = self.0.read(move |r| {
            r.set_sync_enabled(profile, !paused)?;
            r.sync_link(profile)
        })?;
        let link = link.filter(|_| !paused);
        let key =
            link.and_then(|l| lock(&self.0.credentials).get(&credential_name(&l.space, l.device)));
        self.0.syncer.send(Command::Credential(profile, key));
        self.0.changed(Change::Settings);
        Ok(())
    }

    /// The two histories belong together: join them. Of the titles that
    /// differ, those in `keep_here` stay as this phone has them.
    pub fn finish_sync_review(&self, keep_here: Vec<String>) -> Result<()> {
        let keep: HashSet<String> = keep_here.into_iter().collect();
        self.0
            .write(move |r, profile| r.finish_review(profile, &keep))?;
        self.sync_now()
    }

    /// Settle a difference with what this phone has, or with the others'.
    pub fn settle_sync(&self, key: String, keep_here: bool) -> Result<()> {
        self.0
            .write(move |r, profile| r.resolve_conflict(profile, &key, keep_here))?;
        self.0.changed(Change::Settings);
        Ok(())
    }

    /// Turn sync off on this phone. The history stays.
    pub fn stop_sync(&self) -> Result<()> {
        self.0.leave_sync(self.0.someone()?)
    }
}

fn sync_said(error: torflix_sync_client::Error) -> crate::PhoneError {
    said(error.to_string())
}

impl Inner {
    fn sync_client(&self) -> Result<Client> {
        let profile = self.someone()?;
        let link = self.read(move |r| r.sync_link(profile))?;
        self.client_of(&link.ok_or_else(|| said("Sync is off for this profile"))?)
    }

    fn client_of(&self, link: &SyncLink) -> Result<Client> {
        let name = credential_name(&link.space, link.device);
        let key = lock(&self.credentials).get(&name);
        let key =
            key.ok_or_else(|| said("This phone's sync key is missing. Turn sync off here"))?;
        Client::new(&link.server, Some(key)).map_err(sync_said)
    }

    /// Get this phone a key of its own, and link `profile` with it. What it
    /// synced with before is left only once the new key is there.
    pub fn join_sync(
        &self,
        profile: ProfileId,
        server: &str,
        with: JoinWith,
        name: Option<&str>,
    ) -> Result<()> {
        let client = Client::new(server, None).map_err(sync_said)?;
        let name = name.unwrap_or(&self.phone_name);
        let paired = match with {
            JoinWith::Code(code) => client.pair(&code, name),
            JoinWith::New => client.new_space(name),
        }
        .map_err(sync_said)?;
        if let Some(link) = self.read(move |r| r.sync_link(profile))?
            && (link.server.as_str(), &link.space) == (server, &paired.space)
            && let Ok(client) = self.client_of(&link)
            && !matches!(client.devices(), Err(Error::Revoked))
        {
            // It is in there already, with nothing to go over again.
            let new = Client::new(server, Some(paired.credential));
            if let Err(e) = new.and_then(|new| new.revoke(paired.device)) {
                log::warn!("The sync service lists this phone twice: {e}");
            }
            self.syncer.send(Command::Now(profile));
            return Ok(());
        }
        self.leave_sync(profile)?;
        let (server, space, device) = (server.to_owned(), paired.space.clone(), paired.device);
        self.read(move |r| r.link_sync(profile, &server, &space, device))?;
        lock(&self.credentials).set(
            &credential_name(&paired.space, paired.device),
            &paired.credential,
        );
        let key = Some(paired.credential);
        self.syncer.send(Command::Credential(profile, key));
        self.syncer.send(Command::Now(profile));
        self.changed(Change::Settings);
        Ok(())
    }

    pub fn leave_sync(&self, profile: ProfileId) -> Result<()> {
        let Some(link) = self.read(move |r| r.sync_link(profile))? else {
            return Ok(());
        };
        let name = credential_name(&link.space, link.device);
        let key = lock(&self.credentials).get(&name);
        if let Some(key) = key
            && let Ok(client) = Client::new(&link.server, Some(key))
            && let Err(e) = client.revoke(link.device)
        {
            log::warn!("The sync service still lists this phone: {e}");
        }
        lock(&self.credentials).delete(&name).map_err(said)?;
        self.store
            .run_blocking(move |r| r.unlink_sync(profile))
            .map_err(failed)?;
        self.syncer.send(Command::Credential(profile, None));
        self.changed(Change::Settings);
        Ok(())
    }
}
