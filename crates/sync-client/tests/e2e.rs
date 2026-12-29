//! Watch sync end to end: desktop stores and clients against the real
//! service on a loopback port.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind, ids};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_core::{ProfileId, WorkId};
use torflix_store::{Applied, CatalogLink, Db, Store};
use torflix_sync_client::{Client, Error, sync_once};
use torflix_sync_server::{Limits, Running};

struct Server {
    _dir: tempfile::TempDir,
    path: PathBuf,
    running: Option<Running>,
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let mut server = Self {
            _dir: dir,
            path,
            running: None,
        };
        server.resume();
        server
    }

    fn url(&self) -> String {
        self.running.as_ref().expect("running").url()
    }

    /// A new space and its first invitation.
    fn space(&self, name: &str) -> String {
        let mut conn = torflix_sync_server::open(&self.path).unwrap();
        torflix_sync_server::create_space(&mut conn, name)
            .unwrap()
            .1
            .code
    }

    fn stop(&mut self) {
        self.running.take().unwrap().stop();
    }

    fn resume(&mut self) {
        let conn = torflix_sync_server::open(&self.path).unwrap();
        self.running = Some(Running::start(conn, Limits::default()).unwrap());
    }
}

fn title(kind: TitleKind, name: &str, provider: &str, id: &str) -> CatalogTitle {
    CatalogTitle {
        kind,
        name: name.into(),
        original_name: None,
        year: Some(2017),
        original_language: Some("de".into()),
        overview: String::new(),
        runtime: Some(55),
        status: "Ended".into(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId::new(provider, id)],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: vec![1],
        network: None,
        timezone: None,
        videos: None,
    }
}

fn episode(number: u32) -> CatalogEpisode {
    CatalogEpisode {
        season: 1,
        number: Some(number),
        name: format!("Episode {number}"),
        date: Some("2017-12-01".into()),
        stamp_ms: None,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    }
}

/// One device with a profile that has a film and two episodes in its
/// library, from files.
struct Device {
    store: Store,
    profile: ProfileId,
    film: WorkId,
    episode: WorkId,
    credential: String,
    client: Option<Client>,
}

impl Device {
    fn new(name: &str) -> Self {
        let store = Store::inline(Db::open_in_memory().unwrap());
        let name = name.to_string();
        let (profile, film, episode) = store
            .run_blocking(move |r| {
                let profile = r.create_profile(&name)?.id;
                let film =
                    r.save_catalog(&title(TitleKind::Movie, "Film", ids::TMDB_MOVIE, "11"), &[])?;
                let series = r.save_catalog(
                    &title(TitleKind::Series, "Dark", ids::TMDB_TV, "70523"),
                    &[episode(1), episode(2)],
                )?;
                let film_work = r.add_local_file(Path::new("/films/Secret.Film.2160p.mkv"), 10)?;
                r.link_work(
                    film_work.id,
                    &CatalogLink {
                        id: film,
                        episode: None,
                    },
                    "Film",
                )?;
                let episode_work =
                    r.add_local_file(Path::new("/tv/Dark.S01E02.Private.mkv"), 10)?;
                r.link_work(
                    episode_work.id,
                    &CatalogLink {
                        id: series,
                        episode: Some((1, 2)),
                    },
                    "Dark S1 E2",
                )?;
                Ok((profile, film_work.id, episode_work.id))
            })
            .unwrap();
        Self {
            store,
            profile,
            film,
            episode,
            credential: String::new(),
            client: None,
        }
    }

    /// Redeem `invitation`, sync, and accept the first merge.
    fn pair(&mut self, server: &Server, invitation: &str, name: &str) -> u64 {
        let paired = Client::new(&server.url(), None)
            .unwrap()
            .pair(invitation, name)
            .unwrap();
        let (profile, url, space, device) =
            (self.profile, server.url(), paired.space, paired.device);
        self.store
            .run_blocking(move |r| r.link_sync(profile, &url, &space, device))
            .unwrap();
        self.credential = paired.credential;
        self.reconnect(server);
        self.sync().unwrap();
        self.store
            .run_blocking(move |r| r.finish_review(profile, &HashSet::new()))
            .unwrap();
        self.sync().unwrap();
        paired.device
    }

    /// Turn sync on for the first device, as Settings does: one request,
    /// and the first pass does the rest.
    fn turn_on(&mut self, server: &Server) {
        let paired = Client::new(&server.url(), None)
            .unwrap()
            .new_space("Desktop")
            .unwrap();
        self.join(server, paired);
    }

    /// Link to the space, leaving the first merge to the first pass.
    fn join(&mut self, server: &Server, paired: torflix_sync_protocol::Paired) {
        let (profile, url) = (self.profile, server.url());
        self.store
            .run_blocking(move |r| r.link_sync(profile, &url, &paired.space, paired.device))
            .unwrap();
        self.credential = paired.credential;
        self.reconnect(server);
        self.sync().unwrap();
    }

    fn client(&self) -> &Client {
        self.client.as_ref().unwrap()
    }

    /// The service moved: talk to it at its new address.
    fn reconnect(&mut self, server: &Server) {
        self.client = Some(Client::new(&server.url(), Some(self.credential.clone())).unwrap());
    }

    fn sync(&self) -> Result<bool, Error> {
        sync_once(&self.store, self.profile, self.client())
    }

    /// Start playback, returning the position it resumes from and the
    /// revision its checkpoints carry.
    fn start(&self, work: WorkId) -> (u64, i64) {
        let profile = self.profile;
        let p = self
            .store
            .run_blocking(move |r| r.start_playback(profile, work))
            .unwrap();
        (p.position_ms, p.revision)
    }

    fn checkpoint(&self, work: WorkId, revision: i64, position_ms: u64, reason: Reason) -> Applied {
        let profile = self.profile;
        self.store
            .run_blocking(move |r| {
                r.checkpoint(
                    profile,
                    work,
                    revision,
                    &Checkpoint {
                        position_ms,
                        duration_ms: Some(3_300_000),
                        completed: false,
                        reason,
                    },
                )
            })
            .unwrap()
    }

    fn mark(&self, work: WorkId, watched: bool) {
        let profile = self.profile;
        self.store
            .run_blocking(move |r| r.mark(profile, work, watched))
            .unwrap();
    }

    fn progress(&self, work: WorkId) -> (u64, bool) {
        let profile = self.profile;
        let p = self
            .store
            .run_blocking(move |r| r.progress(profile, work))
            .unwrap();
        (p.position_ms, p.watched)
    }

    fn link(&self) -> torflix_store::SyncLink {
        let profile = self.profile;
        self.store
            .run_blocking(move |r| r.sync_link(profile))
            .unwrap()
            .unwrap()
    }
}

const MINUTE: u64 = 60_000;

#[test]
fn pass_criterion() {
    let mut server = Server::start();
    let (mut laptop, mut desktop, mut other) =
        (Device::new("Ada"), Device::new("Ada"), Device::new("Grace"));
    laptop.pair(&server, &server.space("Ada"), "Laptop");
    let invitation = laptop.client().invite().unwrap().code;
    desktop.pair(&server, &invitation, "Desktop");
    other.pair(&server, &server.space("Grace"), "Grace's laptop");

    // A paused episode resumes on the other linked device.
    let (_, revision) = laptop.start(laptop.episode);
    laptop.checkpoint(laptop.episode, revision, 37 * MINUTE, Reason::Pause);
    laptop.sync().unwrap();
    assert!(desktop.sync().unwrap());
    let (resume, revision) = desktop.start(desktop.episode);
    assert_eq!(resume, 37 * MINUTE);

    // The laptop marks it watched while the desktop's player is still open
    // and saving, offline. Its checkpoints cannot undo the mark.
    laptop.mark(laptop.episode, true);
    laptop.sync().unwrap();
    assert_eq!(
        desktop.checkpoint(desktop.episode, revision, 39 * MINUTE, Reason::Interval),
        Applied::Saved
    );
    assert!(desktop.sync().unwrap());
    assert_eq!(desktop.progress(desktop.episode), (0, true));
    assert_eq!(
        desktop.checkpoint(desktop.episode, revision, 40 * MINUTE, Reason::Stopped),
        Applied::Stale
    );
    desktop.sync().unwrap();
    laptop.sync().unwrap();
    assert_eq!(laptop.progress(laptop.episode), (0, true));

    // Another viewer's space sees none of it.
    let state = other.client().state(None).unwrap().unwrap().0;
    assert!(state.records.is_empty());
    assert!(!other.sync().unwrap());
    assert_eq!(other.progress(other.episode), (0, false));
    let names: Vec<String> = other
        .client()
        .devices()
        .unwrap()
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(names, ["Grace's laptop"]);

    // Through an outage both devices keep working and catch up after.
    server.stop();
    let (_, revision) = laptop.start(laptop.film);
    laptop.checkpoint(laptop.film, revision, 12 * MINUTE, Reason::Pause);
    let error = laptop.sync().unwrap_err();
    assert!(matches!(error, Error::Offline(_)), "{error}");
    desktop.mark(desktop.episode, false);
    assert!(matches!(desktop.sync(), Err(Error::Offline(_))));
    let link = laptop.link();
    assert_eq!((link.pending, link.failures), (1, 1));
    assert!(link.last_error.is_some());
    assert_eq!(laptop.progress(laptop.film), (12 * MINUTE, false));

    server.resume();
    laptop.reconnect(&server);
    desktop.reconnect(&server);
    laptop.sync().unwrap();
    desktop.sync().unwrap();
    laptop.sync().unwrap();
    for device in [&laptop, &desktop] {
        assert_eq!(device.progress(device.film), (12 * MINUTE, false));
        assert_eq!(
            device.progress(device.episode),
            (0, false),
            "the unwatched mark"
        );
        let link = device.link();
        assert_eq!((link.pending, link.failures, link.last_error), (0, 0, None));
    }
}

/// Nothing is made on the server beforehand and nothing is reviewed: the
/// first device turns sync on, and a new one joins with a code.
#[test]
fn one_press_turns_sync_on_and_a_code_adds_a_new_device() {
    let server = Server::start();
    let mut desktop = Device::new("Ada");
    let (_, revision) = desktop.start(desktop.film);
    desktop.checkpoint(desktop.film, revision, 20 * MINUTE, Reason::Pause);
    desktop.turn_on(&server);
    let link = desktop.link();
    assert!(!link.reviewing && link.pending == 0, "{link:?}");

    let join = |device: &mut Device| {
        let code = desktop.client().invite().unwrap().code;
        let client = Client::new(&server.url(), None).unwrap();
        let paired = client.pair(&code, "Laptop").unwrap();
        device.join(&server, paired);
    };
    let mut laptop = Device::new("Ada");
    join(&mut laptop);
    assert!(!laptop.link().reviewing);
    assert_eq!(laptop.progress(laptop.film), (20 * MINUTE, false));

    // One with a history of its own is looked at first, and sends nothing
    // until then: the code could be from another viewer.
    let mut other = Device::new("Grace");
    other.mark(other.episode, true);
    join(&mut other);
    other.sync().unwrap();
    assert!(other.link().reviewing);
    assert_eq!(other.progress(other.film), (0, false));
    let state = desktop.client().state(None).unwrap().unwrap().0;
    assert_eq!(state.records.len(), 1);
}

#[test]
fn a_server_without_room_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let conn = torflix_sync_server::open(&dir.path().join("sync.db")).unwrap();
    let limits = Limits {
        spaces: 0,
        ..Limits::default()
    };
    let running = Running::start(conn, limits).unwrap();
    let client = Client::new(&running.url(), None).unwrap();
    assert_eq!(client.new_space("Desktop"), Err(Error::Full));
}

/// What does not fit in a full space is told, and the rest still syncs.
#[test]
fn a_full_space_says_so_and_syncs_the_rest() {
    use torflix_store::{Mark, What};

    let mut server = Server::start();
    server.stop();
    let conn = torflix_sync_server::open(&server.path).unwrap();
    let limits = Limits {
        records: 1,
        ..Limits::default()
    };
    server.running = Some(Running::start(conn, limits).unwrap());
    let mut desktop = Device::new("Ada");
    desktop.turn_on(&server);
    desktop.mark(desktop.film, true);
    desktop.sync().unwrap();
    desktop.mark(desktop.film, false);
    desktop.mark(desktop.episode, true);
    let profile = desktop.profile;
    let rating = Mark {
        key: (TitleKind::Movie, 11),
        episode: None,
        what: What::Rating,
        value: 8,
        at_ms: 1,
        name: None,
        year: None,
    };
    desktop
        .store
        .run_blocking(move |r| r.set_mark(profile, &rating))
        .unwrap();
    assert_eq!(desktop.sync(), Err(Error::Full));
    let link = desktop.link();
    assert_eq!((link.pending, link.marks), (0, 0), "nothing is stuck");
    let records = desktop.client().state(None).unwrap().unwrap().0.records;
    assert_eq!(records.len(), 1);
    assert!(!records[0].watched, "the later mark of the film");
}

/// Ratings alone are a history too: a device with its own does not join
/// them unseen.
#[test]
fn a_space_with_only_ratings_is_looked_at_first() {
    use torflix_store::{Mark, What};

    let server = Server::start();
    let mut desktop = Device::new("Ada");
    let profile = desktop.profile;
    let rating = Mark {
        key: (TitleKind::Movie, 7),
        episode: None,
        what: What::Rating,
        value: 8,
        at_ms: 1,
        name: None,
        year: None,
    };
    desktop
        .store
        .run_blocking(move |r| r.set_mark(profile, &rating))
        .unwrap();
    desktop.turn_on(&server);
    let code = desktop.client().invite().unwrap().code;
    let client = Client::new(&server.url(), None).unwrap();
    let mut laptop = Device::new("Grace");
    laptop.mark(laptop.film, true);
    laptop.join(&server, client.pair(&code, "Laptop").unwrap());
    assert!(laptop.link().reviewing);
    let state = desktop.client().state(None).unwrap().unwrap().0;
    assert!(state.records.is_empty());
}

#[test]
fn a_lost_answer_is_resent_and_applies_once() {
    let server = Server::start();
    let mut laptop = Device::new("Ada");
    let mut desktop = Device::new("Ada");
    laptop.pair(&server, &server.space("Ada"), "Laptop");
    desktop.pair(&server, &laptop.client().invite().unwrap().code, "Desktop");
    let (_, revision) = laptop.start(laptop.film);
    laptop.checkpoint(laptop.film, revision, 20 * MINUTE, Reason::Seek);
    let profile = laptop.profile;
    let sent = laptop
        .store
        .run_blocking(move |r| r.outbox(profile, 200))
        .unwrap();
    // The service applies it, but the answer never arrives.
    laptop.client().changes(&sent).unwrap();
    // A seek backward follows on this device before the next attempt.
    laptop.checkpoint(laptop.film, revision, 5 * MINUTE, Reason::Seek);
    laptop.sync().unwrap();
    assert_eq!(laptop.link().pending, 0);
    assert_eq!(laptop.progress(laptop.film), (5 * MINUTE, false));
    let state = laptop.client().state(None).unwrap().unwrap().0;
    assert_eq!(state.records.len(), 1);
    assert_eq!(
        state.records[0].position_ms,
        5 * MINUTE,
        "the confirmed seek back stands"
    );
    assert_eq!(state.revision, 2, "each change applied once");
    desktop.sync().unwrap();
    assert_eq!(desktop.progress(desktop.film), (5 * MINUTE, false));
    let profile = desktop.profile;
    let conflicts = desktop
        .store
        .run_blocking(move |r| r.sync_conflicts(profile))
        .unwrap();
    assert!(conflicts.is_empty());
}

#[test]
fn disabled_or_unlinked_profiles_send_nothing() {
    // A listener that would see any connection attempt.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let device = Device::new("Ada");
    let client = Client::new(&url, Some("credential".into())).unwrap();
    assert_eq!(sync_once(&device.store, device.profile, &client), Ok(false));
    let profile = device.profile;
    let address = url.clone();
    device
        .store
        .run_blocking(move |r| {
            r.link_sync(profile, &address, "space", 1)?;
            r.finish_review(profile, &HashSet::new())?;
            r.set_sync_enabled(profile, false)
        })
        .unwrap();
    let (_, revision) = device.start(device.film);
    device.checkpoint(device.film, revision, MINUTE, Reason::Pause);
    assert_eq!(sync_once(&device.store, device.profile, &client), Ok(false));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "no request was made"
    );
    // The change waits for sync to be turned back on.
    assert_eq!(device.link().pending, 1);
    device
        .store
        .run_blocking(move |r| r.set_sync_enabled(profile, true))
        .unwrap();
    listener.set_nonblocking(false).unwrap();
    let accepted = std::thread::spawn(move || listener.accept().is_ok());
    assert!(sync_once(&device.store, device.profile, &client).is_err());
    assert!(accepted.join().unwrap(), "enabled again, it tries");
}

#[test]
fn revoked_devices_and_deleted_spaces_stop_syncing_and_keep_history() {
    let server = Server::start();
    let mut laptop = Device::new("Ada");
    let mut desktop = Device::new("Ada");
    let space = server.space("Ada");
    laptop.pair(&server, &space, "Laptop");
    let desktop_id = desktop.pair(&server, &laptop.client().invite().unwrap().code, "Desktop");
    // An invitation works once.
    let mut third = Device::new("Ada");
    let error = Client::new(&server.url(), None)
        .unwrap()
        .pair(&space, "Again")
        .unwrap_err();
    assert!(
        matches!(error, Error::Refused { status: 403, .. }),
        "{error}"
    );
    third.pair(&server, &desktop.client().invite().unwrap().code, "Third");

    let (_, revision) = desktop.start(desktop.film);
    desktop.checkpoint(desktop.film, revision, 30 * MINUTE, Reason::Pause);
    laptop.client().revoke(desktop_id).unwrap();
    assert_eq!(desktop.sync(), Err(Error::Revoked));
    let link = desktop.link();
    assert!(!link.enabled, "a revoked link pauses");
    assert!(
        link.last_error
            .unwrap()
            .contains("no longer in the sync space")
    );
    assert_eq!(desktop.progress(desktop.film), (30 * MINUTE, false));
    assert_eq!(desktop.sync(), Ok(false), "paused links send nothing");

    let space = laptop.link().space;
    laptop.client().delete_space(&space).unwrap();
    assert_eq!(laptop.sync(), Err(Error::Revoked));
    assert_eq!(third.sync(), Err(Error::Revoked));
}

#[test]
fn the_service_stores_no_source_details_or_credentials() {
    let server = Server::start();
    let mut laptop = Device::new("Ada");
    laptop.pair(&server, &server.space("Ada"), "Laptop");
    let (_, revision) = laptop.start(laptop.episode);
    laptop.checkpoint(laptop.episode, revision, 3 * MINUTE, Reason::Pause);
    laptop.mark(laptop.film, true);
    laptop.sync().unwrap();
    let state = laptop.client().state(None).unwrap().unwrap().0;
    let keys: Vec<&str> = state.records.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["tmdb:movie:11", "tmdb:tv:70523:1:2"]);
    let credential = laptop.credential.clone();
    drop(laptop);
    drop(server.running);
    let mut bytes = std::fs::read(&server.path).unwrap();
    if let Ok(wal) = std::fs::read(server.path.with_extension("db-wal")) {
        bytes.extend(wal);
    }
    let text = String::from_utf8_lossy(&bytes);
    for private in ["mkv", "Secret", "Private", "Dark", credential.as_str()] {
        assert!(!text.contains(private), "the service stored {private}");
    }
}

/// Ratings, titles watched elsewhere and titles stopped reach the other
/// device whether or not the title is saved there, and the last word on
/// each stands on both.
#[test]
fn marks_reach_every_device_and_the_last_one_stands() {
    use torflix_store::{Mark, What};

    let server = Server::start();
    let mut desktop = Device::new("Ada");
    let mut laptop = Device::new("Ada");
    let mark = |tmdb, episode, what, value| Mark {
        key: (TitleKind::Series, tmdb),
        episode,
        what,
        value,
        at_ms: 1_000,
        name: Some("Private name".into()),
        year: None,
    };
    let set = |device: &Device, mark: Mark| {
        let profile = device.profile;
        let run = move |r: &torflix_store::Repo| r.set_mark(profile, &mark);
        device.store.run_blocking(run).unwrap()
    };
    let marks = |device: &Device| {
        let profile = device.profile;
        let mut marks: Vec<_> = device
            .store
            .run_blocking(move |r| r.marks(profile))
            .unwrap()
            .into_iter()
            .map(|m| (m.key.1, m.episode, m.what.as_str(), m.value))
            .collect();
        marks.sort();
        marks
    };
    // Rated before the devices were ever linked: it is sent all the same.
    set(&desktop, mark(1399, None, What::Rating, 9));
    let code = server.space("Ada");
    desktop.pair(&server, &code, "Desktop");
    desktop.sync().unwrap();
    let invitation = desktop.client.as_ref().unwrap().invite().unwrap().code;
    laptop.pair(&server, &invitation, "Laptop");
    laptop.sync().unwrap();
    assert_eq!(marks(&laptop), [(1399, None, "rating", 9)]);

    set(&laptop, mark(1399, None, What::Rating, 4));
    set(&laptop, mark(1399, Some((1, 2)), What::Rating, 10));
    set(&laptop, mark(7, None, What::Seen, 24));
    laptop.sync().unwrap();
    assert!(desktop.sync().unwrap(), "the desktop hears of it");
    assert_eq!(marks(&desktop), marks(&laptop));
    assert_eq!(marks(&desktop).len(), 3);

    // Taken back on one, gone from both, and nothing is left to send.
    set(&desktop, mark(1399, None, What::Rating, 0));
    desktop.sync().unwrap();
    laptop.sync().unwrap();
    assert_eq!(marks(&laptop).len(), 2);
    assert!(!laptop.sync().unwrap());
    let profile = laptop.profile;
    let link = laptop
        .store
        .run_blocking(move |r| r.sync_link(profile))
        .unwrap()
        .unwrap();
    assert_eq!((link.marks, link.pending), (0, 0));

    // The space holds numbers, never names.
    let file = std::fs::read(&server.path).unwrap();
    let wal = std::fs::read(server.path.with_extension("db-wal")).unwrap_or_default();
    for bytes in [file, wal] {
        assert!(!bytes.windows(12).any(|w| w == b"Private name"));
    }
}

/// Neither a clock that runs ahead nor an old rating brought in late wins
/// over what the viewer said since.
#[test]
fn a_fast_clock_and_a_late_import_do_not_win() {
    use torflix_store::{Mark, What};

    let server = Server::start();
    let mut desktop = Device::new("Ada");
    let mut laptop = Device::new("Ada");
    let rating = |tmdb, value, at_ms| Mark {
        key: (TitleKind::Movie, tmdb),
        episode: None,
        what: What::Rating,
        value,
        at_ms,
        name: None,
        year: None,
    };
    let ratings = |device: &Device| {
        let profile = device.profile;
        let marks = device.store.run_blocking(move |r| r.marks(profile));
        let mut ratings: Vec<_> = marks.unwrap().iter().map(|m| (m.key.1, m.value)).collect();
        ratings.sort();
        ratings
    };
    let code = server.space("Ada");
    desktop.pair(&server, &code, "Desktop");
    let (ada, now) = (desktop.profile, torflix_store::now_ms());
    desktop
        .store
        .run_blocking(move |r| {
            r.set_mark(ada, &rating(1, 9, now))?;
            // As if set with a clock ten minutes ahead.
            r.import_marks(ada, &[rating(2, 9, now + 600_000)])
        })
        .unwrap();
    desktop.sync().unwrap();

    // The laptop brings in what was rated in 2020, then links.
    let ada = laptop.profile;
    laptop
        .store
        .run_blocking(move |r| r.import_marks(ada, &[rating(1, 3, 1_577_836_800_000)]))
        .unwrap();
    let invitation = desktop.client.as_ref().unwrap().invite().unwrap().code;
    laptop.pair(&server, &invitation, "Laptop");
    assert_eq!(ratings(&laptop), [(1, 9), (2, 9)]);
    // And takes the other rating back.
    laptop
        .store
        .run_blocking(move |r| r.set_mark(ada, &rating(2, 0, now)))
        .unwrap();
    laptop.sync().unwrap();
    desktop.sync().unwrap();
    assert_eq!(ratings(&laptop), [(1, 9)]);
    assert_eq!(ratings(&desktop), ratings(&laptop));
}

/// A new computer ends up with what the first follows, keeps for later and
/// chose, and what changes on either reaches the other.
#[test]
fn follows_lists_and_settings_reach_a_new_device() {
    use torflix_core::ProfileSettings;
    use torflix_store::TitleRef;

    let server = Server::start();
    let mut desktop = Device::new("Ada");
    let ada = desktop.profile;
    desktop
        .store
        .run_blocking(move |r| {
            let show = r.catalog_by_id(ids::TMDB_TV, "70523")?.unwrap();
            r.follow(ada, show)?;
            let later = title(TitleKind::Movie, "Later", ids::TMDB_MOVIE, "12");
            r.set_watchlist(ada, &TitleRef::of_catalog(&later).unwrap(), true)?;
            let settings = ProfileSettings {
                understood: vec!["en".into(), "tr".into()],
                volume: 20,
                ..Default::default()
            };
            r.save_profile_settings(ada, &settings)
        })
        .unwrap();
    desktop.turn_on(&server);

    // Nothing is saved on the laptop: not one title.
    let store = Store::inline(Db::open_in_memory().unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let mut laptop = Device {
        store,
        profile: ada,
        client: None,
        credential: String::new(),
        film: desktop.film,
        episode: desktop.episode,
    };
    let code = desktop.client().invite().unwrap().code;
    let paired = Client::new(&server.url(), None)
        .unwrap()
        .pair(&code, "Laptop")
        .unwrap();
    laptop.join(&server, paired);
    let followed = laptop
        .store
        .run_blocking(move |r| {
            assert!(!r.sync_link(ada)?.unwrap().reviewing);
            let settings = r.profile_settings(ada)?;
            assert_eq!(settings.understood, ["en", "tr"]);
            assert_eq!(settings.volume, 100, "each device has its own");
            assert_eq!(r.titles_wanted(ada)?.len(), 2);
            r.save_catalog(
                &title(TitleKind::Series, "Dark", ids::TMDB_TV, "70523"),
                &[episode(1), episode(2)],
            )?;
            r.save_catalog(
                &title(TitleKind::Movie, "Later", ids::TMDB_MOVIE, "12"),
                &[],
            )?;
            r.sync_settle(ada)?;
            assert!(r.feedback(ada)?[0].watchlist.is_some());
            Ok(r.follows(ada)?[0].catalog)
        })
        .unwrap();

    // Followed no longer, and another language, on the laptop.
    laptop
        .store
        .run_blocking(move |r| {
            r.unfollow(ada, followed)?;
            let mut settings = r.profile_settings(ada)?;
            settings.understood.push("de".into());
            r.save_profile_settings(ada, &settings)
        })
        .unwrap();
    laptop.sync().unwrap();
    assert!(desktop.sync().unwrap());
    let ada = desktop.profile;
    desktop
        .store
        .run_blocking(move |r| {
            assert!(r.follows(ada)?.is_empty());
            let settings = r.profile_settings(ada)?;
            assert_eq!(settings.understood, ["en", "tr", "de"]);
            assert_eq!(settings.volume, 20);
            Ok(())
        })
        .unwrap();
    assert!(
        !laptop.sync().unwrap() && !desktop.sync().unwrap(),
        "at rest"
    );
}

/// A service from before marks and settings keeps syncing what it knows.
#[test]
fn a_service_without_marks_is_no_failure() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answers = std::thread::spawn(move || {
        let answer = || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let read = stream.read(&mut request).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .unwrap();
            String::from_utf8_lossy(&request[..read]).into_owned()
        };
        [answer(), answer()]
    });
    let client = Client::new(&url, Some("token".into())).unwrap();
    assert_eq!(client.marks(3), Ok(None));
    assert_eq!(client.settings(Vec::new()), Ok(None));
    let [marks, settings] = answers.join().unwrap();
    assert!(marks.starts_with("GET /v1/marks?after=3"));
    assert!(settings.starts_with("POST /v1/settings"));
}
