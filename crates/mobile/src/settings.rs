//! The settings: the profile's, the phone's, and where sources come from.
//! They travel as the JSON they are saved as, so that a new one needs no
//! word here.

use serde_json::Value;
use torflix_app::platform::credentials::Storage;
use torflix_app::sources::{self, Saved, SavedEndpoint, SavedFeed, SavedProgram};
use torflix_app::{TMDB, subtitles, words};
use torflix_core::settings::{LANGUAGES, valid_host};
use torflix_core::{DeviceSettings, ProfileSettings};
use torflix_providers::{indexers, meta, torznab};
use torflix_store::now_ms;

use crate::core::{Change, Inner, Torflix, lock};
use crate::{Result, failed, said};

/// Which keys are saved. They never leave the Keychain through here.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Keys {
    pub tmdb: bool,
    pub subdl: bool,
    pub opensubtitles: bool,
    /// This build can ask OpenSubtitles.
    pub opensubtitles_possible: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Language {
    pub code: String,
    pub name: String,
}

/// A place sources are looked for at.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Site {
    pub label: String,
    pub address: String,
    /// It is an indexer of a connected Jackett or Prowlarr.
    pub from_program: bool,
    pub feed: bool,
    pub on: bool,
    /// How it did when it was last asked.
    pub health: String,
}

fn merged<T: serde::Serialize + serde::de::DeserializeOwned>(
    before: &T,
    changes: &str,
) -> Result<T> {
    let mut all = serde_json::to_value(before).map_err(failed)?;
    let changes: Value = serde_json::from_str(changes).map_err(failed)?;
    if let (Value::Object(all), Value::Object(changes)) = (&mut all, changes) {
        all.extend(changes);
    }
    serde_json::from_value(all).map_err(failed)
}

#[uniffi::export]
impl Torflix {
    /// The profile's settings, as JSON.
    pub fn profile_settings(&self) -> Result<String> {
        self.0.someone()?;
        serde_json::to_string(&self.0.settings()).map_err(failed)
    }

    /// Change what `changes` names, a JSON object, of the profile's
    /// settings.
    pub fn change_profile_settings(&self, changes: String) -> Result<()> {
        let before = self.0.settings();
        let after: ProfileSettings = merged(&before, &changes)?;
        if let Err(invalid) = after.validate() {
            let first = invalid.first().map(|i| i.reason.clone());
            return Err(said(first.unwrap_or_default()));
        }
        let saved = after.clone();
        self.0
            .write(move |r, profile| r.change_profile_settings(profile, &before, &saved))?;
        lock(&self.0.state).settings = after;
        self.0.changed(Change::Settings);
        self.0.suggest();
        Ok(())
    }

    /// The phone's settings, as JSON.
    pub fn device_settings(&self) -> Result<String> {
        serde_json::to_string(&self.0.device()).map_err(failed)
    }

    pub fn change_device_settings(&self, changes: String) -> Result<()> {
        let after: DeviceSettings = merged(&self.0.device(), &changes)?;
        self.0.change_device(move |device| *device = after)?;
        self.0.pump();
        Ok(())
    }

    /// Allow this phone to torrent by itself: peers see its address.
    pub fn allow_transfers(&self) -> Result<()> {
        self.0
            .change_device(|device| device.torrents_allowed = true)?;
        self.0.pump();
        Ok(())
    }

    /// The phone does everything itself, although it has a computer.
    pub fn is_alone(&self) -> bool {
        lock(&self.0.state).phone.alone
    }

    pub fn set_alone(&self, alone: bool) -> Result<()> {
        let phone = {
            let mut state = lock(&self.0.state);
            state.phone.alone = alone;
            state.phone.clone()
        };
        let text = serde_json::to_vec(&phone).map_err(failed)?;
        std::fs::write(self.0.paths.data.join("phone.json"), text).map_err(failed)?;
        self.0.pump();
        self.0.seek_wanted();
        self.0.changed(Change::Computer);
        Ok(())
    }

    /// The languages Torflix has names for.
    pub fn languages(&self) -> Vec<Language> {
        LANGUAGES
            .iter()
            .map(|(code, _, name)| Language {
                code: code.to_string(),
                name: name.to_string(),
            })
            .collect()
    }

    pub fn keys(&self) -> Keys {
        let credentials = lock(&self.0.credentials);
        Keys {
            tmdb: credentials.has(TMDB),
            subdl: credentials.has(subtitles::SUBDL),
            opensubtitles: credentials.has(subtitles::OPENSUBTITLES_LOGIN),
            opensubtitles_possible: subtitles::opensubtitles_app_key().is_some(),
        }
    }

    /// Save a TMDB token that works, or remove it when it is empty.
    pub fn set_tmdb(&self, token: String) -> Result<()> {
        let token = token.trim();
        if !token.is_empty() {
            meta::popular(&self.0.http, token).map_err(|e| match e.failure {
                torflix_providers::Failure::Unauthorized => {
                    said("TMDB did not accept that token. Copy the API read access token.")
                }
                _ => failed(e),
            })?;
        }
        self.0.set_key(TMDB, token)?;
        self.0.suggest();
        Ok(())
    }

    pub fn set_subdl(&self, key: String) -> Result<()> {
        self.0.set_key(subtitles::SUBDL, key.trim())
    }

    pub fn set_opensubtitles(&self, user: String, password: String) -> Result<()> {
        let login = match user.trim().is_empty() {
            true => String::new(),
            false => format!("{}\n{password}", user.trim()),
        };
        self.0.set_key(subtitles::OPENSUBTITLES_LOGIN, &login)
    }

    /// Where sources are looked for, the most trusted first.
    pub fn sites(&self) -> Vec<Site> {
        let saved = self.0.saved();
        let health = lock(&self.0.health);
        let how = |kind: &str, label: &str| {
            let health = health.get(&format!("{kind}:{label}"));
            health.map(|h| h.describe(now_ms())).unwrap_or_default()
        };
        let indexers = saved.torznab.iter().map(|e| Site {
            label: e.label.clone(),
            address: sources::host(&e.url),
            from_program: saved.program_of(e).is_some(),
            feed: false,
            on: !e.off && !e.gone,
            health: match e.gone {
                true => "No longer listed there".into(),
                false => how("torznab", &e.label),
            },
        });
        let feeds = saved.feeds.iter().map(|f| Site {
            label: f.label.clone(),
            address: sources::host(&f.url),
            from_program: false,
            feed: true,
            on: true,
            health: how("feed", &f.label),
        });
        indexers.chain(feeds).collect()
    }

    /// Add a Torznab address, once it answers.
    pub fn add_indexer(&self, label: String, url: String, key: String) -> Result<()> {
        let (label, url) = self.0.named(label, url)?;
        let key = Some(key.trim().to_owned()).filter(|key| !key.is_empty());
        torznab::Torznab::new(&self.0.http, &url, key.clone())
            .check()
            .map_err(|e| said(format!("Not added: {}", words::indexer_said(&e.failure))))?;
        self.0.change_sites(|saved| {
            saved.torznab.push(SavedEndpoint {
                label,
                url,
                key,
                ..Default::default()
            });
        })
    }

    pub fn add_feed(&self, label: String, url: String) -> Result<()> {
        let (label, url) = self.0.named(label, url)?;
        torznab::feed(&self.0.http, &url)
            .map_err(|e| said(format!("Not added: {}", words::indexer_said(&e.failure))))?;
        self.0
            .change_sites(|saved| saved.feeds.push(SavedFeed { label, url }))
    }

    /// Take over the indexers of a Jackett or Prowlarr. Answers with how
    /// many there are.
    pub fn connect_program(&self, address: String, key: String) -> Result<u32> {
        let root = indexers::root(address.trim())
            .ok_or_else(|| said("Enter its address, such as http://192.168.1.5:9696"))?;
        let key = key.trim().to_owned();
        let listing = indexers::read(&self.0.http, &root, &key).map_err(|e| {
            said(format!(
                "Not connected: {}",
                words::program_said(&e.failure)
            ))
        })?;
        let program = SavedProgram {
            program: listing.program,
            url: root,
            key,
        };
        self.0.change_sites(|saved| {
            saved.connect(program, &listing.indexers);
        })?;
        Ok(listing.indexers.len() as u32)
    }

    pub fn set_site(&self, label: String, on: bool) -> Result<()> {
        self.0.change_sites(|saved| {
            for site in saved.torznab.iter_mut().filter(|e| e.label == label) {
                site.off = !on;
            }
        })
    }

    pub fn remove_site(&self, label: String) -> Result<()> {
        self.0.change_sites(|saved| {
            saved.torznab.retain(|e| e.label != label);
            saved.feeds.retain(|f| f.label != label);
        })
    }

    /// Trust a site more than the ones after `place`.
    pub fn move_site(&self, label: String, place: u32) -> Result<()> {
        self.0.change_sites(|saved| {
            if let Some(at) = saved.torznab.iter().position(|e| e.label == label) {
                let site = saved.torznab.remove(at);
                let place = (place as usize).min(saved.torznab.len());
                saved.torznab.insert(place, site);
            }
        })
    }

    pub fn set_peertube(&self, hosts: Vec<String>) -> Result<()> {
        let hosts: Vec<String> = hosts.iter().map(|h| h.trim().to_lowercase()).collect();
        if let Some(bad) = hosts.iter().find(|host| !valid_host(host)) {
            return Err(said(format!("“{bad}” is not the name of a site")));
        }
        self.0
            .change_device(move |device| device.peertube_hosts = hosts)
    }
}

impl Inner {
    /// Change the phone's settings, and let everything that goes by them
    /// know.
    pub fn change_device(
        &self,
        change: impl FnOnce(&mut DeviceSettings) + Send + 'static,
    ) -> Result<()> {
        let mut device = self.device();
        let (folder, allowed) = (device.download_folder.clone(), device.torrents_allowed);
        change(&mut device);
        device.download_folder = folder;
        let saved = device.clone();
        self.read(move |r| r.save_device_settings(&saved))?;
        lock(&self.state).device = device.clone();
        self.live.update(&lock(&self.credentials), &device);
        if allowed && !device.torrents_allowed && self.config.peers.is_empty() {
            self.stop_own_download();
            std::thread::spawn(torflix_app::sources::stop_handover);
        }
        self.background
            .send(torflix_app::background::Command::Device(device));
        self.changed(Change::Settings);
        Ok(())
    }

    fn set_key(&self, name: &str, secret: &str) -> Result<()> {
        let mut credentials = lock(&self.credentials);
        match secret.is_empty() {
            true => credentials.delete(name).map_err(said)?,
            false => {
                if let Storage::Session { reason } = credentials.set(name, secret) {
                    log::warn!("Kept only until the app ends: {reason}");
                }
            }
        }
        self.live.update(&credentials, &self.device());
        drop(credentials);
        self.changed(Change::Settings);
        Ok(())
    }

    fn saved(&self) -> Saved {
        Saved::load(&lock(&self.credentials))
    }

    fn change_sites(&self, change: impl FnOnce(&mut Saved)) -> Result<()> {
        let mut credentials = lock(&self.credentials);
        // What cannot be read is not written over.
        let mut saved = Saved::read(&credentials).map_err(said)?;
        change(&mut saved);
        saved.save(&mut credentials);
        self.live.update(&credentials, &self.device());
        drop(credentials);
        self.changed(Change::Settings);
        Ok(())
    }

    /// A new site's address, and a name no other has.
    fn named(&self, label: String, url: String) -> Result<(String, String)> {
        let url = url.trim().to_owned();
        sources::valid_url(&url).map_err(said)?;
        let label = match label.trim() {
            "" => sources::host(&url),
            label => label.to_owned(),
        };
        let saved = self.saved();
        let mut labels = saved.torznab.iter().map(|e| &e.label);
        let mut feeds = saved.feeds.iter().map(|f| &f.label);
        match labels.any(|l| *l == label) || feeds.any(|l| *l == label) {
            true => Err(said(format!("There is a “{label}” already"))),
            false => Ok((label, url)),
        }
    }
}
