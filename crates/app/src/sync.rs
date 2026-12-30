//! Watch sync while Torflix runs: one thread syncs every profile with an
//! enabled link at launch, every minute, and shortly after a pause, stop or
//! mark. Failures back off up to a quarter hour. Quitting leaves unsent
//! changes in the database for next time.
//!
//! The other devices share numbers, not titles. The details of the ones this
//! device lacks are looked up here too, one at a time between passes, so
//! that what is followed, kept for later or half watched there shows here.
//!
//! Credentials stay in the OS credential store. The window hands them to
//! this thread, which never writes them anywhere.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use torflix_core::ProfileId;
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind};
use torflix_core::policy::suggest::Key;
use torflix_store::{Store, SyncLink};
use torflix_sync_client::{Client, sync_once};

use crate::status::now_ms;

/// The service Torflix's own builds offer by default.
pub const DEFAULT_SERVER: &str = "https://torflix.thiscord.com.tr";

/// How often linked profiles sync with nothing else happening.
const PERIOD: Duration = Duration::from_secs(60);
/// Changes made close together go in one request.
const SETTLE: Duration = Duration::from_secs(2);
/// The longest wait after repeated failures.
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// Coming back to Torflix syncs at once, unless it just did.
const JUST_NOW: Duration = Duration::from_secs(15);
/// A title that was looked up is not looked up again for this long.
const TITLE_AGAIN: Duration = Duration::from_secs(60 * 60);
/// New titles are shown so many at a time.
const TITLES: usize = 5;

/// Looks a title up on TMDB by its number. `None` without a token.
pub type LookUp = Box<dyn Fn(TitleKind, u64) -> Option<LookedUp> + Send>;
pub type LookedUp = Result<(CatalogTitle, Vec<CatalogEpisode>), String>;

/// The credential store name of a device's credential in a space. Spaces
/// have random IDs, so profiles in other data folders never share one.
pub fn credential_name(space: &str, device: u64) -> String {
    format!("sync-{space}-{device}")
}

pub enum Command {
    /// A profile's credential, or `None` when it was unlinked.
    Credential(ProfileId, Option<String>),
    /// Something changed locally: sync soon.
    Nudge,
    /// The viewer came back to Torflix: what the other devices did since
    /// should be here.
    Look,
    /// Sync this profile now, ignoring any backoff.
    Now(ProfileId),
    Stop(async_channel::Sender<()>),
}

/// What the window hears back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Synced {
    pub profile: ProfileId,
    /// Something here changed: progress, a list, a setting or a title.
    pub changed: bool,
}

pub struct Syncer {
    commands: mpsc::Sender<Command>,
    events: async_channel::Receiver<Synced>,
}

/// The wait before the next attempt after `failures` in a row.
fn backoff(failures: u32) -> Duration {
    if failures == 0 {
        return PERIOD;
    }
    (PERIOD * 2u32.saturating_pow(failures.min(8) - 1)).min(MAX_BACKOFF)
}

/// When to look again, by when each synced profile is due.
fn next_pass(due: &HashMap<ProfileId, Instant>, now: Instant) -> Instant {
    let next = due.values().min().copied().unwrap_or(now + PERIOD);
    next.max(now + Duration::from_millis(100))
}

impl Syncer {
    pub fn start(store: Store, look_up: LookUp) -> Self {
        let (commands, receive) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        thread::Builder::new()
            .name("torflix-sync".into())
            .spawn(move || run(store, look_up, receive, send))
            .expect("start the sync thread");
        Self { commands, events }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn events(&self) -> async_channel::Receiver<Synced> {
        self.events.clone()
    }

    /// Stop after any pass in progress.
    pub fn stop(&self) -> async_channel::Receiver<()> {
        let (done, stopped) = async_channel::bounded(1);
        self.send(Command::Stop(done));
        stopped
    }
}

/// Looking up the titles this device lacks.
#[derive(Default)]
struct Titles {
    asked: HashMap<Key, Instant>,
    /// Not before this, after one failed.
    after: Option<Instant>,
    /// Saved and not told of yet, and for whom.
    saved: usize,
    of: HashSet<ProfileId>,
}

impl Titles {
    /// Look up the next title one of `profiles` lacks and put to use what
    /// waited for it. Returns whether there may be more.
    fn next(&mut self, store: &Store, look_up: &LookUp, profiles: &[ProfileId]) -> bool {
        let now = Instant::now();
        if self.after.is_some_and(|at| at > now) {
            return false;
        }
        self.asked
            .retain(|_, at| now.duration_since(*at) < TITLE_AGAIN);
        for &profile in profiles {
            let wanted = match store.run_blocking(move |r| r.titles_wanted(profile)) {
                Ok(wanted) => wanted,
                Err(e) => {
                    log::warn!("Cannot read which titles sync lacks: {e:#}");
                    continue;
                }
            };
            let Some(key) = wanted.into_iter().find(|k| !self.asked.contains_key(k)) else {
                continue;
            };
            let Some(found) = look_up(key.0, key.1) else {
                return false;
            };
            self.asked.insert(key, now);
            let everyone = profiles.to_vec();
            let saved = found.and_then(|(title, episodes)| {
                store
                    .run_blocking(move |r| {
                        r.save_catalog(&title, &episodes)?;
                        for profile in everyone {
                            r.sync_settle(profile)?;
                        }
                        Ok(())
                    })
                    .map_err(|e| format!("{e:#}"))
            });
            match saved {
                Ok(()) => {
                    self.saved += 1;
                    // Each of them may have waited for it.
                    self.of.extend(profiles);
                    return true;
                }
                Err(e) => {
                    log::info!("A title from another device was not looked up: {e}");
                    self.after = Some(Instant::now() + PERIOD);
                    return false;
                }
            }
        }
        false
    }

    /// Whose new titles are to be shown now: a few at a time, and the last.
    fn news(&mut self, more: bool) -> HashSet<ProfileId> {
        if self.saved < TITLES && more {
            return HashSet::new();
        }
        self.saved = 0;
        std::mem::take(&mut self.of)
    }
}

fn run(
    store: Store,
    look_up: LookUp,
    commands: mpsc::Receiver<Command>,
    events: async_channel::Sender<Synced>,
) {
    let mut titles = Titles::default();
    // When each profile last synced.
    let mut ran: HashMap<ProfileId, Instant> = HashMap::new();
    let mut credentials: HashMap<ProfileId, String> = HashMap::new();
    // When each profile is next due. Missing means now.
    let mut due: HashMap<ProfileId, Instant> = HashMap::new();
    let mut nudged: Option<Instant> = None;
    let mut wake = Instant::now() + SETTLE;
    loop {
        let wait = wake.saturating_duration_since(Instant::now());
        let mut now_for: Option<ProfileId> = None;
        match commands.recv_timeout(wait) {
            Ok(Command::Credential(profile, credential)) => {
                match credential {
                    Some(credential) => credentials.insert(profile, credential),
                    None => credentials.remove(&profile),
                };
                due.remove(&profile);
                continue;
            }
            Ok(Command::Nudge) => {
                nudged.get_or_insert_with(|| Instant::now() + SETTLE);
                wake = wake.min(Instant::now() + SETTLE);
                continue;
            }
            Ok(Command::Look) => {
                let now = Instant::now();
                let waiting = due.len();
                due.retain(|profile, _| {
                    (ran.get(profile)).is_some_and(|at| now.duration_since(*at) < JUST_NOW)
                });
                if due.len() < waiting {
                    wake = now;
                }
                continue;
            }
            Ok(Command::Now(profile)) => now_for = Some(profile),
            Ok(Command::Stop(done)) => {
                let _ = done.try_send(());
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        let nudge = nudged.is_some_and(|at| at <= now);
        if nudge {
            nudged = None;
        }
        let links = match store.run_blocking(|r| r.sync_links()) {
            Ok(links) => links,
            Err(e) => {
                log::warn!("Cannot read sync links: {e:#}");
                wake = now + PERIOD;
                continue;
            }
        };
        let on: Vec<ProfileId> = links
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.profile)
            .collect();
        for link in links.into_iter().filter(|l| l.enabled) {
            let profile = link.profile;
            let Some(credential) = credentials.get(&profile) else {
                continue;
            };
            let forced = now_for == Some(profile);
            let scheduled = due.get(&profile).is_none_or(|at| *at <= now);
            // A nudge does not cut a failure backoff short.
            let nudged =
                nudge && link.failures == 0 && link.pending + link.marks + link.settings > 0;
            if !(forced || scheduled || nudged) {
                continue;
            }
            let outcome = Client::new(&link.server, Some(credential.clone()))
                .and_then(|client| sync_once(&store, profile, &client));
            let failures = match &outcome {
                Ok(_) => 0,
                Err(_) => link.failures + 1,
            };
            due.insert(profile, Instant::now() + backoff(failures));
            ran.insert(profile, Instant::now());
            // What arrived before a pass failed is saved, and is not told
            // of again.
            let changed = outcome.unwrap_or(true);
            let _ = events.try_send(Synced { profile, changed });
        }
        due.retain(|profile, _| on.contains(profile) && credentials.contains_key(profile));
        let synced: Vec<ProfileId> = due.keys().copied().collect();
        let more = titles.next(&store, &look_up, &synced);
        for profile in titles.news(more) {
            let _ = events.try_send(Synced {
                profile,
                changed: true,
            });
        }
        wake = match more {
            true => Instant::now(),
            false => next_pass(&due, Instant::now()),
        };
        if let Some(at) = nudged {
            wake = wake.min(at);
        }
    }
}

pub const FULL: &str = "The sync server keeps no more history for this profile.";

/// How the last sync failed, in plain words, from what was saved of it.
pub fn plain_failure(error: &str) -> &'static str {
    if error.starts_with("The sync service is unreachable") {
        "The sync service cannot be reached."
    } else if error.starts_with("This device is no longer") {
        "This device was removed from sync, or sync was deleted for every device: turn it off here."
    } else if error.starts_with("The sync service is full") {
        FULL
    } else if error.starts_with("The sync service refused") {
        "The sync service did not accept the last changes."
    } else {
        "The last sync did not work."
    }
}

pub fn ago(ms: i64) -> String {
    let minutes = (now_ms() - ms).max(0) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// The link's state in one sentence.
pub fn summary(link: &SyncLink) -> String {
    let mut parts = Vec::new();
    if !link.enabled {
        parts.push("Paused.".to_string());
    }
    parts.push(match link.last_success_ms {
        Some(at) => format!("Last synced {}.", ago(at)),
        None => "Not synced yet.".into(),
    });
    match link.pending + link.marks + link.settings {
        0 => {}
        1 => parts.push("1 change waiting.".into()),
        n => parts.push(format!("{n} changes waiting.")),
    }
    if let Some(error) = &link.last_error {
        let retry = if link.enabled && link.failures > 0 {
            " Trying again automatically."
        } else {
            ""
        };
        parts.push(format!("{}{retry}", plain_failure(error)));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::{ExternalId, ids};
    use torflix_store::{CatalogLink, Db};
    use torflix_sync_server::{Limits, Running};

    use super::*;

    fn film(tmdb: &str) -> CatalogTitle {
        CatalogTitle {
            kind: TitleKind::Movie,
            name: "Film".into(),
            original_name: None,
            year: None,
            original_language: None,
            overview: String::new(),
            runtime: None,
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: vec![ExternalId::new(ids::TMDB_MOVIE, tmdb)],
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: Vec::new(),
            network: None,
            timezone: None,
            videos: None,
        }
    }

    fn next(syncer: &Syncer) -> Synced {
        let events = syncer.events();
        for _ in 0..1000 {
            if let Ok(synced) = events.try_recv() {
                return synced;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no sync pass");
    }

    #[test]
    fn syncs_on_request_and_soon_after_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let server =
            Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
        let mut conn = torflix_sync_server::open(&path).unwrap();
        let invitation = torflix_sync_server::create_space(&mut conn, "Ada")
            .unwrap()
            .1
            .code;
        let paired = Client::new(&server.url(), None)
            .unwrap()
            .pair(&invitation, "Laptop")
            .unwrap();
        let store = Store::spawn(Db::open_in_memory().unwrap());
        let url = server.url();
        let (profile, work) = store
            .run_blocking(move |r| {
                let profile = r.create_profile("Ada")?.id;
                let title = film("11");
                let id = r.save_catalog(&title, &[])?;
                let work = r.add_local_file(std::path::Path::new("/films/Film.mkv"), 10)?;
                r.link_work(work.id, &CatalogLink { id, episode: None }, "Film")?;
                r.link_sync(profile, &url, &paired.space, paired.device)?;
                r.finish_review(profile, &HashSet::new())?;
                Ok((profile, work.id))
            })
            .unwrap();
        let syncer = Syncer::start(store.clone(), Box::new(|_, _| None));
        let credential = paired.credential.clone();
        syncer.send(Command::Credential(profile, Some(credential)));
        syncer.send(Command::Now(profile));
        assert_eq!(
            next(&syncer),
            Synced {
                profile,
                changed: false
            }
        );
        let link = store
            .run_blocking(move |r| r.sync_link(profile))
            .unwrap()
            .unwrap();
        assert!(link.last_success_ms.is_some() && link.last_error.is_none());

        store
            .run_blocking(move |r| r.mark(profile, work, true))
            .unwrap();
        syncer.send(Command::Nudge);
        next(&syncer);
        let client = Client::new(&server.url(), Some(paired.credential)).unwrap();
        let records = client.state(None).unwrap().unwrap().0.records;
        assert_eq!(records.len(), 1);
        assert!(records[0].watched);
        let _ = syncer.stop().recv_blocking();
        store.close_blocking();
    }

    /// With nothing to sync the thread sleeps: a profile whose sync was
    /// turned off, or whose credential went, is not looked at over and over.
    #[test]
    fn a_profile_no_longer_synced_wakes_nothing() {
        let now = Instant::now();
        assert_eq!(next_pass(&HashMap::new(), now), now + PERIOD);
        let due = HashMap::from([
            (ProfileId(1), now + PERIOD * 4),
            (ProfileId(2), now + PERIOD),
        ]);
        assert_eq!(next_pass(&due, now), now + PERIOD);

        // Nobody listens at this address: each pass fails and says so.
        let store = Store::spawn(Db::open_in_memory().unwrap());
        let ada = store
            .run_blocking(|r| {
                let ada = r.create_profile("Ada")?.id;
                r.link_sync(ada, "http://127.0.0.1:9", "space", 1)?;
                r.finish_review(ada, &HashSet::new())?;
                Ok(ada)
            })
            .unwrap();
        let syncer = Syncer::start(store.clone(), Box::new(|_, _| None));
        syncer.send(Command::Credential(ada, Some("secret".into())));
        syncer.send(Command::Now(ada));
        next(&syncer);
        syncer.send(Command::Credential(ada, None));
        thread::sleep(Duration::from_millis(500));
        assert!(syncer.events().try_recv().is_err(), "no more passes");
        let _ = syncer.stop().recv_blocking();
        store.close_blocking();
    }

    /// What another device follows is followed here once the thread has
    /// looked the series up, and one TMDB does not have holds up no other.
    #[test]
    fn titles_only_the_others_have_are_looked_up() {
        use torflix_store::{Mark, What};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let server =
            Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
        let store = Store::spawn(Db::open_in_memory().unwrap());
        let url = server.url();
        let paired = Client::new(&url, None).unwrap().new_space("PC").unwrap();
        let credential = paired.credential;
        let ada = store
            .run_blocking(move |r| {
                let ada = r.create_profile("Ada")?.id;
                r.link_sync(ada, &url, &paired.space, paired.device)?;
                r.finish_review(ada, &HashSet::new())?;
                for (tmdb, at_ms) in [(1, 9), (2, 8), (3, 7)] {
                    r.set_mark(
                        ada,
                        &Mark {
                            key: (TitleKind::Series, tmdb),
                            episode: None,
                            what: What::Follow,
                            value: 1,
                            at_ms,
                            name: None,
                            year: None,
                        },
                    )?;
                }
                Ok(ada)
            })
            .unwrap();
        let (send, asked) = mpsc::channel();
        let look_up: LookUp = Box::new(move |kind, id| {
            send.send(id).unwrap();
            if id == 3 {
                return Some(Err("not found".into()));
            }
            let mut title = film(&id.to_string());
            title.kind = kind;
            title.ids = vec![ExternalId::new(ids::TMDB_TV, id.to_string())];
            Some(Ok((title, Vec::new())))
        });
        let syncer = Syncer::start(store.clone(), look_up);
        syncer.send(Command::Credential(ada, Some(credential)));
        syncer.send(Command::Now(ada));
        next(&syncer);
        let told = next(&syncer);
        assert!(told.changed && told.profile == ada, "{told:?}");
        let follows = store.run_blocking(move |r| r.follows(ada)).unwrap();
        assert_eq!(follows.len(), 2);
        assert!(syncer.events().try_recv().is_err(), "told of them together");
        let _ = syncer.stop().recv_blocking();
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [1, 2, 3]);
        store.close_blocking();
    }

    #[test]
    fn failures_back_off_to_a_quarter_hour() {
        assert_eq!(backoff(0), PERIOD);
        assert_eq!(backoff(1), PERIOD);
        assert_eq!(backoff(2), PERIOD * 2);
        assert_eq!(backoff(4), PERIOD * 8);
        assert_eq!(backoff(10), MAX_BACKOFF);
        assert_eq!(backoff(u32::MAX), MAX_BACKOFF);
    }
}
