//! What runs for as long as the app does: the library, the background work,
//! watch sync and the way to the computer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use torflix_app::background::{self, Background, Command, Event, Live};
use torflix_app::films::{Finder, Here, Hold};
use torflix_app::platform::credentials::Credentials;
use torflix_app::platform::notify::Notifier;
use torflix_app::platform::paths::Paths;
use torflix_app::platform::{power, redact};
use torflix_app::sync::{self as watch_sync, Syncer};
use torflix_app::{Config, downloads};
use torflix_core::policy::health::Health;
use torflix_core::policy::release::Capability;
use torflix_core::{DeviceSettings, Profile, ProfileId, ProfileSettings, WorkKind};
use torflix_providers::Http;
use torflix_store::{Db, Repo, Store};
use torflix_torrent::Cancel;

use crate::computer::Way;
use crate::downloads::Queue;
use crate::suggest::Suggesting;
use crate::{PhoneError, Result, failed, said};

/// What the app starts with.
#[derive(uniffi::Record)]
pub struct Start {
    /// Folders of the app, which iOS moves with every new version of it.
    pub data: String,
    pub cache: String,
    pub downloads: String,
    /// Films shared with the app's folder in Files.
    pub documents: String,
    /// What the computer lists this phone as.
    pub phone_name: String,
    /// Pixels across the screen's short side.
    pub screen_height: Option<u32>,
    /// Peers to torrent with and no others, for tests.
    pub peers: Vec<String>,
    /// Keep the secrets in the Keychain. Off in tests.
    pub keychain: bool,
}

/// What a screen may have to read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Change {
    /// The shelves, and what is saved of any title.
    Library,
    Downloads,
    Activity,
    /// The profile's settings, or how its sync does.
    Settings,
    /// Whether the computer answers.
    Computer,
}

/// The app, told of what happens by itself. Called on any thread.
#[uniffi::export(with_foreign)]
pub trait Watcher: Send + Sync {
    fn changed(&self, what: Change);
    /// Show a notification.
    fn notify(&self, title: String, body: String);
}

struct Notices(Arc<dyn Watcher>);

impl Notifier for Notices {
    fn show(&self, title: &str, body: &str) {
        self.0.notify(title.into(), body.into());
    }
}

/// What only a phone has to choose, beside the settings it shares with the
/// desktop app.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PhoneSettings {
    /// Find and torrent everything on the phone, although it has a computer.
    pub alone: bool,
}

pub(crate) struct State {
    pub profile: Option<Profile>,
    pub settings: ProfileSettings,
    pub device: DeviceSettings,
    pub phone: PhoneSettings,
}

pub(crate) struct Inner {
    pub paths: Paths,
    pub phone_name: String,
    pub capability: Capability,
    pub store: Store,
    pub http: Arc<Http>,
    pub config: Config,
    pub credentials: Mutex<Credentials>,
    pub live: Arc<Live>,
    pub background: Background,
    pub syncer: Syncer,
    pub here: Arc<Here>,
    pub way: Way,
    pub state: Mutex<State>,
    pub health: Mutex<HashMap<String, Health>>,
    pub queue: Mutex<Queue>,
    /// Whether the computer is looking for what waits for a source.
    pub seeking: Mutex<crate::wanted::Seeking>,
    pub suggesting: Mutex<Suggesting>,
    pub watcher: Arc<dyn Watcher>,
}

/// A thread that panicked with it left nothing half done that matters more
/// than the app going on.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Torflix on this phone. One for as long as the app runs.
#[derive(uniffi::Object)]
pub struct Torflix(pub(crate) Arc<Inner>);

/// Warnings go where the system keeps the app's own words.
struct Words;

impl log::Log for Words {
    fn enabled(&self, about: &log::Metadata) -> bool {
        about.level() <= log::Level::Warn || about.target().starts_with("torflix")
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let said = redact::text(&record.args().to_string());
            eprintln!("{} {}: {said}", record.level(), record.target());
        }
    }

    fn flush(&self) {}
}

/// Point what was saved under the app's old folders at the new ones.
fn rehome(
    r: &Repo,
    downloads: &std::path::Path,
    documents: &std::path::Path,
) -> anyhow::Result<()> {
    for download in r.downloads()? {
        if download.root != downloads {
            r.relocate_download(download.id, downloads)?;
        }
    }
    for work in r.works()? {
        let WorkKind::LocalFile { path, size } = &work.kind else {
            continue;
        };
        if path.starts_with(documents) {
            continue;
        }
        // ".../Application/<another each time>/Documents/<the file>"
        let mut parts = path.components();
        let inside = parts.any(|part| part.as_os_str() == "Documents");
        let moved = documents.join(parts.as_path());
        if inside && moved.is_file() {
            r.move_local_file(work.id, &moved, *size)?;
        }
    }
    Ok(())
}

#[uniffi::export]
impl Torflix {
    /// Open the library and start the work in the background.
    #[uniffi::constructor]
    pub fn new(start: Start, watcher: Arc<dyn Watcher>) -> Result<Self> {
        if log::set_logger(&Words).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
        let paths = Paths {
            data: start.data.into(),
            cache: start.cache.into(),
            logs: PathBuf::new(),
        };
        let (root, documents) = (
            PathBuf::from(start.downloads),
            PathBuf::from(start.documents),
        );
        for folder in [&paths.data, &paths.cache, &root] {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        let peers = start.peers.iter().filter_map(|peer| peer.parse().ok());
        let config = Config {
            peers: peers.collect(),
            cache: Some(paths.media_cache()),
            limit: None,
        };
        let store = Store::spawn(Db::open(&paths.database()).map_err(failed)?);
        let (folder, files) = (root.clone(), documents);
        let read = move |r: &Repo| {
            rehome(r, &folder, &files)?;
            let mut device = r.device_settings()?;
            device.download_folder = Some(folder);
            let profiles = r.profiles()?;
            let last = r.last_used_profile()?;
            // One that was used goes on; one alone needs no choosing.
            let profile = match &profiles[..] {
                [only] => Some(only.clone()),
                all => all.iter().find(|p| Some(p.id) == last).cloned(),
            };
            let settings = match &profile {
                Some(profile) => r.profile_settings(profile.id)?,
                None => ProfileSettings::default(),
            };
            Ok((device, profile, settings, r.health()?, r.sync_links()?))
        };
        let (device, profile, settings, health, links) =
            store.run_blocking(read).map_err(failed)?;
        let mut credentials = match start.keychain {
            true => Credentials::os(),
            false => Credentials::session_only("a test".into()),
        };
        let http = Arc::new(Http::new(None).map_err(failed)?);
        let live = Arc::new(Live::new(http.clone(), &credentials, &device));
        let background = Background::start(background::Setup {
            store: store.clone(),
            providers: live.clone(),
            notifier: Arc::new(Notices(watcher.clone())),
            http: http.clone(),
            config: config.clone(),
            device: device.clone(),
            profile: profile.as_ref().map(|p| p.id),
            battery: power::on_battery,
            fullscreen: || false,
        });
        let titles = live.clone();
        let syncer = Syncer::start(
            store.clone(),
            Box::new(move |kind, id| titles.title(kind, id)),
        );
        for link in links.iter().filter(|link| link.enabled) {
            let name = watch_sync::credential_name(&link.space, link.device);
            let key = credentials.get(&name);
            syncer.send(watch_sync::Command::Credential(link.profile, key));
        }
        let holder = background.clone();
        let here = Here::new(live.clone(), store.clone(), config.clone(), move || {
            // Waits for a preparation that may still write to the cache.
            Some(Box::new(holder.foreground()) as Hold)
        });
        let phone = std::fs::read(paths.data.join("phone.json")).ok();
        let phone = phone.and_then(|text| serde_json::from_slice(&text).ok());
        let way = Way::new(&mut credentials);
        let inner = Arc::new(Inner {
            phone_name: start.phone_name,
            capability: Capability {
                hdr_output: None,
                display_height: start.screen_height,
            },
            http,
            config,
            credentials: Mutex::new(credentials),
            live,
            syncer,
            here: Arc::new(here),
            way,
            state: Mutex::new(State {
                profile,
                settings,
                device,
                phone: phone.unwrap_or_default(),
            }),
            health: Mutex::new(
                health
                    .into_iter()
                    .map(|h| (h.provider.clone(), h))
                    .collect(),
            ),
            queue: Mutex::default(),
            seeking: Mutex::default(),
            suggesting: Mutex::default(),
            watcher,
            paths,
            background,
            store,
        });
        if let Err(e) = downloads::recover(&inner.store, true) {
            log::warn!("Cannot look through the downloads: {e:#}");
        }
        inner.listen();
        inner.pump();
        inner.seek_wanted();
        inner.suggest();
        Ok(Self(inner))
    }

    /// The app is on the screen again, or the phone has another network.
    /// Does not block.
    pub fn woke(&self) {
        let inner = &self.0;
        inner.way.network_changed();
        inner.syncer.send(watch_sync::Command::Look);
        inner.background.send(Command::Wake);
        inner.background.send(Command::Reconcile);
        inner.pump();
        inner.seek_wanted();
    }

    /// The app may be ended any time from here on. Blocks for a moment.
    pub fn sleeps(&self) {
        self.0.syncer.send(watch_sync::Command::Nudge);
    }
}

impl Drop for Torflix {
    fn drop(&mut self) {
        self.0
            .syncer
            .send(watch_sync::Command::Stop(async_channel::bounded(1).0));
        drop(self.0.background.stop());
        self.0.stop_downloads();
    }
}

impl Inner {
    /// Pass on what the background work and watch sync did.
    fn listen(self: &Arc<Self>) {
        let (events, weak) = (self.background.events(), Arc::downgrade(self));
        std::thread::spawn(move || {
            while let Ok(event) = events.recv_blocking() {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                match event {
                    Event::Library(_) | Event::Changed => {
                        inner.changed(Change::Library);
                        inner.changed(Change::Activity);
                    }
                    Event::Downloads => {
                        inner.pump();
                        inner.changed(Change::Downloads);
                    }
                    Event::Progress { .. } => inner.changed(Change::Activity),
                }
            }
        });
        let (events, weak) = (self.syncer.events(), Arc::downgrade(self));
        std::thread::spawn(move || {
            while let Ok(synced) = events.recv_blocking() {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                if synced.changed && inner.profile() == Some(synced.profile) {
                    if let Err(e) = inner.reload_settings() {
                        log::warn!("Cannot read the settings again: {e}");
                    }
                    inner.changed(Change::Library);
                    inner.suggest();
                }
                inner.changed(Change::Settings);
            }
        });
    }

    pub fn changed(&self, what: Change) {
        self.watcher.changed(what);
    }

    pub fn profile(&self) -> Option<ProfileId> {
        lock(&self.state).profile.as_ref().map(|p| p.id)
    }

    /// The profile in use, for what cannot be done without one.
    pub fn someone(&self) -> Result<ProfileId> {
        self.profile().ok_or_else(|| said("Choose a profile first"))
    }

    pub fn settings(&self) -> ProfileSettings {
        lock(&self.state).settings.clone()
    }

    pub fn device(&self) -> DeviceSettings {
        lock(&self.state).device.clone()
    }

    pub fn reload_settings(&self) -> Result<()> {
        let profile = self.someone()?;
        let settings = self.read(move |r| r.profile_settings(profile))?;
        lock(&self.state).settings = settings;
        Ok(())
    }

    /// Ask the library.
    pub fn read<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&Repo) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T> {
        self.store.run_blocking(ask).map_err(failed)
    }

    /// What `ask` wrote is of the profile's: the other devices and the
    /// screens hear of it.
    pub fn write<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&Repo, ProfileId) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T> {
        let profile = self.someone()?;
        let written = self.read(move |r| ask(r, profile))?;
        self.syncer.send(watch_sync::Command::Nudge);
        self.background.send(Command::Reconcile);
        self.changed(Change::Library);
        Ok(written)
    }

    pub fn tmdb(&self) -> Result<String> {
        let token = self.live.tmdb().filter(|token| !token.trim().is_empty());
        token.ok_or_else(|| said("Add a TMDB token in Settings, or pair with your computer"))
    }

    /// This phone may torrent.
    pub fn may_transfer(&self) -> bool {
        self.device().torrents_allowed || !self.config.peers.is_empty()
    }

    /// Who finds and opens films now: the computer when there is one and it
    /// answers, else this phone. The second says that it is the computer.
    pub fn finder(&self, cancel: &Cancel) -> Result<(Arc<dyn Finder>, bool)> {
        let alone = lock(&self.state).phone.alone;
        let mut silent = None;
        if !alone && self.way.is_paired() {
            match self.way.reach(cancel) {
                Ok(there) => return Ok((Arc::new(there), true)),
                Err(PhoneError::Cancelled) => return Err(PhoneError::Cancelled),
                Err(why) => silent = Some(why),
            }
        }
        if self.may_transfer() {
            return Ok((self.here.clone(), false));
        }
        Err(PhoneError::TransfersOff(match silent {
            Some(why) => format!("Your computer does not answer: {why}."),
            None => "This phone finds and torrents films by itself.".into(),
        }))
    }
}
