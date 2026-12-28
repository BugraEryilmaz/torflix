//! Watch sync while Torflix runs: one thread syncs every profile with an
//! enabled link at launch, every minute, and shortly after a pause, stop or
//! mark. Failures back off up to a quarter hour. Quitting leaves unsent
//! changes in the database for next time.
//!
//! Credentials stay in the OS credential store. The window hands them to
//! this thread, which never writes them anywhere.

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use torflix_core::ProfileId;
use torflix_store::Store;
use torflix_sync_client::{Client, Error, sync_once};

/// How often linked profiles sync with nothing else happening.
const PERIOD: Duration = Duration::from_secs(60);
/// Changes made close together go in one request.
const SETTLE: Duration = Duration::from_secs(2);
/// The longest wait after repeated failures.
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);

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
    /// Sync this profile now, ignoring any backoff.
    Now(ProfileId),
    Stop(async_channel::Sender<()>),
}

/// What the window hears back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Synced {
    pub profile: ProfileId,
    /// Local progress changed.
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
    pub fn start(store: Store) -> Self {
        let (commands, receive) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        thread::Builder::new()
            .name("torflix-sync".into())
            .spawn(move || run(store, receive, send))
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

fn run(store: Store, commands: mpsc::Receiver<Command>, events: async_channel::Sender<Synced>) {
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
            let nudged = nudge && link.failures == 0 && link.pending + link.marks > 0;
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
            // A full space still took in what the other devices sent.
            let changed = outcome.unwrap_or_else(|e| e == Error::Full);
            let _ = events.try_send(Synced { profile, changed });
        }
        due.retain(|profile, _| on.contains(profile) && credentials.contains_key(profile));
        wake = next_pass(&due, Instant::now());
        if let Some(at) = nudged {
            wake = wake.min(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use torflix_core::catalog::{CatalogTitle, ExternalId, TitleKind, ids};
    use torflix_store::{CatalogLink, Db};
    use torflix_sync_server::{Limits, Running};

    use super::*;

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
                let title = CatalogTitle {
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
                    ids: vec![ExternalId::new(ids::TMDB_MOVIE, "11")],
                    releases: Vec::new(),
                    credits: Vec::new(),
                    seasons: Vec::new(),
                    network: None,
                    timezone: None,
                    videos: None,
                };
                let id = r.save_catalog(&title, &[])?;
                let work = r.add_local_file(std::path::Path::new("/films/Film.mkv"), 10)?;
                r.link_work(work.id, &CatalogLink { id, episode: None }, "Film")?;
                r.link_sync(profile, &url, &paired.space, paired.device)?;
                r.finish_review(profile, &HashSet::new())?;
                Ok((profile, work.id))
            })
            .unwrap();
        let syncer = Syncer::start(store.clone());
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
        let syncer = Syncer::start(store.clone());
        syncer.send(Command::Credential(ada, Some("secret".into())));
        syncer.send(Command::Now(ada));
        next(&syncer);
        syncer.send(Command::Credential(ada, None));
        thread::sleep(Duration::from_millis(500));
        assert!(syncer.events().try_recv().is_err(), "no more passes");
        let _ = syncer.stop().recv_blocking();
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
