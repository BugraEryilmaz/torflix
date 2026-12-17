use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind};
use torflix_core::policy::follow::Readiness;
use torflix_core::policy::release::{Candidate, Confidence, Locator, Provenance};
use torflix_core::{DeviceSettings, ProfileId, ProfileSettings};
use torflix_providers::Http;
use torflix_providers::search::{Event as SearchEvent, Request};
use torflix_store::{Db, PlanState, SavedCatalog, Store, now_ms};
use torflix_torrent::Engine;

use super::readiness::{Show, shows};
use super::{Background, Command, Event, Providers, Setup};
use crate::Config;
use crate::platform::notify::Recorded;

/// A catalog provider that returns what was saved, and source providers
/// that list what the test gives them.
struct Fake {
    listings: Vec<(&'static str, Vec<Candidate>)>,
    searches: AtomicUsize,
}

/// A confident listing of a release.
fn listing(name: &str, locator: Locator, provider: &str, info_hash: Option<&str>) -> Candidate {
    let mut c = Candidate::new(
        name,
        locator,
        Provenance {
            provider: provider.into(),
            host: format!("{provider}.example"),
            seeders: Some(10),
            ..Default::default()
        },
    );
    c.info_hash = info_hash.map(str::to_owned);
    c.confidence = Confidence::High;
    c
}

impl Providers for Fake {
    fn lookup(&self, saved: &SavedCatalog) -> Result<(CatalogTitle, Vec<CatalogEpisode>), String> {
        Ok((saved.title.clone(), saved.episodes.clone()))
    }

    fn search(&self, request: &Request, _: &[String]) -> Vec<SearchEvent> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        self.listings
            .iter()
            .map(|(provider, candidates)| SearchEvent::Results {
                provider: (*provider).into(),
                // Each release is listed for the show it names.
                candidates: candidates
                    .iter()
                    .filter(|c| c.name.starts_with(&request.title))
                    .cloned()
                    .collect(),
                elapsed: Duration::from_millis(1),
            })
            .chain([SearchEvent::Done])
            .collect()
    }

    fn feeds(&self) -> Vec<String> {
        Vec::new()
    }

    fn feed(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Option<(Vec<String>, Option<String>, Option<String>)>, String> {
        Ok(None)
    }
}

fn series(air_ms: i64) -> (CatalogTitle, Vec<CatalogEpisode>) {
    series_named("Show", "1", air_ms)
}

fn series_named(name: &str, id: &str, air_ms: i64) -> (CatalogTitle, Vec<CatalogEpisode>) {
    let title = CatalogTitle {
        kind: TitleKind::Series,
        name: name.into(),
        original_name: None,
        year: Some(2020),
        original_language: Some("en".into()),
        overview: String::new(),
        runtime: None,
        status: "Returning Series".into(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId {
            provider: "tmdb".into(),
            value: id.into(),
        }],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: vec![1],
        network: None,
        timezone: None,
    };
    let episode = |number: u32, date: &str, stamp_ms: Option<i64>| CatalogEpisode {
        season: 1,
        number: Some(number),
        name: format!("Part {number}"),
        date: Some(date.into()),
        stamp_ms,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
    };
    let date = jiff::Timestamp::from_millisecond(air_ms)
        .unwrap()
        .strftime("%Y-%m-%d")
        .to_string();
    (
        title,
        vec![
            episode(1, "2020-01-01", None),
            episode(2, &date, Some(air_ms)),
        ],
    )
}

fn readiness(store: &Store, profile: ProfileId) -> Vec<Show> {
    store
        .run_blocking(move |r| shows(r, profile, &DeviceSettings::default(), true, now_ms()))
        .unwrap()
}

/// Poll until `done` holds, or fail after a minute.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut context) {
            return out;
        }
        assert!(Instant::now() < deadline, "background work did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn start(
    store: &Store,
    providers: &Arc<Fake>,
    config: &Config,
    notifier: &Arc<Recorded>,
    profile: ProfileId,
) -> Background {
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    start_on(store, providers, config, notifier, profile, device)
}

/// Background work on a device with settings of its own.
fn start_on(
    store: &Store,
    providers: &Arc<Fake>,
    config: &Config,
    notifier: &Arc<Recorded>,
    profile: ProfileId,
    device: DeviceSettings,
) -> Background {
    Background::start(Setup {
        store: store.clone(),
        providers: providers.clone(),
        notifier: notifier.clone(),
        http: Arc::new(Http::new(None).unwrap()),
        config: config.clone(),
        device,
        profile: Some(profile),
        battery: || Some(false),
    })
}

fn ready(show: &Show) -> bool {
    matches!(show.readiness, Readiness::Ready { .. })
}

/// The stage's pass criterion. An episode announced a few seconds ahead is
/// matched once it airs and its start prepared with no window. Two
/// providers list it: each of two profiles hears of it once, and one
/// transfer fetches the bytes both want. Changing preferences,
/// unfollowing, eviction and quitting all update readiness.
#[test]
fn an_announced_episode_is_matched_and_prepared_in_the_background() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let seeded = seeds.path().join("Show.S01E02.1080p.WEB.mkv");
    std::fs::copy(&fixture, &seeded).unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let metainfo = seeder.seed(&seeded).unwrap();
    let data = tempfile::tempdir().unwrap();
    let torrent = data.path().join("Show.S01E02.torrent");
    std::fs::write(&torrent, &metainfo).unwrap();
    let cache = data.path().join("media");
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(cache.clone()),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let info_hash = crate::torrents::read(&metainfo, &config, &device)
        .unwrap()
        .info_hash;

    let database = data.path().join("torflix.db");
    let store = Store::spawn(Db::open(&database).unwrap());
    let air_ms = now_ms() + 3_000;
    let (ada, bob, catalog) = store
        .run_blocking(move |r| {
            let (title, episodes) = series(air_ms);
            let catalog = r.save_catalog(&title, &episodes)?;
            let prepare = ProfileSettings {
                prepare: true,
                ..Default::default()
            };
            let mut ids = Vec::new();
            for name in ["Ada", "Bob"] {
                let id = r.create_profile(name)?.id;
                r.save_profile_settings(id, &prepare)?;
                r.follow(id, catalog)?;
                r.mark_episodes(id, catalog, &[(1, 1)], true)?;
                ids.push(id);
            }
            Ok((ids[0], ids[1], catalog))
        })
        .unwrap();
    let file = Locator::File(torrent.to_string_lossy().into_owned());
    let release = |provider| {
        listing(
            "Show.S01E02.1080p.WEB.mkv",
            file.clone(),
            provider,
            Some(&info_hash),
        )
    };
    let providers = Arc::new(Fake {
        listings: vec![
            ("torznab", vec![release("torznab")]),
            ("feed", vec![release("feed")]),
        ],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &config, &notifier, ada);
    let events = background.events();

    // Announced: the next episode is scheduled, and nothing is searched
    // before it airs.
    let before = readiness(&store, ada);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].next, Some((1, 2)));
    assert!(
        matches!(before[0].readiness, Readiness::Scheduled { at_ms, date_only: false } if at_ms == air_ms),
        "{:?}",
        before[0].readiness
    );
    assert_eq!(providers.searches.load(Ordering::SeqCst), 0);

    // Matched and prepared, for both profiles.
    until("the episode to be prepared", || {
        readiness(&store, ada).iter().all(ready) && readiness(&store, bob).iter().all(ready)
    });
    assert!(now_ms() >= air_ms);
    assert_eq!(
        providers.searches.load(Ordering::SeqCst),
        1,
        "searched once"
    );
    let shown = readiness(&store, ada);
    assert_eq!(shown[0].readiness.label(), "3 min ready");
    assert!(shown[0].work.is_some());
    assert_eq!(shown[0].work, readiness(&store, bob)[0].work);

    // One shared transfer for the bytes both profiles want.
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].info_hash, info_hash);
    assert_eq!(plans[0].owners, [ada, bob]);
    let mut progress = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::Progress { info_hash, .. } = event {
            progress.push(info_hash);
        }
    }
    assert!(progress.iter().all(|h| *h == info_hash));
    assert_eq!(
        std::fs::read_dir(&cache)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().is_dir())
            .count(),
        1,
        "one cache entry"
    );

    // One release and one ready notification per profile, although two
    // providers listed it. Bob is not on screen, so his are generic.
    for profile in [ada, bob] {
        let kinds: Vec<String> = store
            .run_blocking(move |r| r.notifications(profile, 10))
            .unwrap()
            .into_iter()
            .map(|n| n.kind)
            .collect();
        assert_eq!(kinds.len(), 2, "{kinds:?}");
        assert!(kinds.contains(&"release".to_owned()));
        assert!(kinds.contains(&"ready".to_owned()));
    }
    let shown = notifier.0.lock().unwrap().clone();
    assert_eq!(shown.len(), 4, "{shown:?}");
    let generic = shown
        .iter()
        .filter(|(_, body)| body.contains("another profile"))
        .count();
    assert_eq!(generic, 2);
    assert!(
        shown
            .iter()
            .any(|(t, _)| t == "New episode: Show S01E02 · Part 2")
    );
    assert!(
        shown
            .iter()
            .any(|(t, _)| t == "Ready to play: Show S01E02 · Part 2")
    );

    // Unfollowing: Bob no longer owns the prepared start.
    store
        .run_blocking(move |r| r.unfollow(bob, catalog))
        .unwrap();
    background.send(Command::Reconcile);
    until("Bob to stop owning the start", || {
        store.run_blocking(|r| r.plans()).unwrap()[0].owners == [ada]
    });
    assert!(readiness(&store, bob).is_empty());
    assert!(readiness(&store, ada).iter().all(ready));

    // Eviction: the cache loses the prepared pieces.
    std::fs::remove_dir_all(cache.join(&info_hash)).unwrap();
    background.send(Command::Recheck);
    until("the start to turn stale", || {
        readiness(&store, ada)[0].readiness == Readiness::Stale
    });

    // Changing preferences: preparation off drops the start, and the
    // episode is only found.
    store
        .run_blocking(move |r| r.set_follow(ada, catalog, Some(false), true))
        .unwrap();
    background.send(Command::Reconcile);
    until("the start to be dropped", || {
        store.run_blocking(|r| r.plans()).unwrap().is_empty()
    });
    assert!(matches!(
        readiness(&store, ada)[0].readiness,
        Readiness::Found { .. }
    ));

    // Back on: it is prepared again, and announced only once.
    store
        .run_blocking(move |r| r.set_follow(ada, catalog, Some(true), true))
        .unwrap();
    background.send(Command::Reconcile);
    until("the start to be prepared again", || {
        readiness(&store, ada).iter().all(ready)
    });
    assert_eq!(notifier.0.lock().unwrap().len(), 4);

    // Quit while it may be preparing: nothing is left marked running, and
    // a restart takes up where it left off.
    std::fs::remove_dir_all(cache.join(&info_hash)).unwrap();
    background.send(Command::Recheck);
    until("the start to turn stale again", || {
        readiness(&store, ada)[0].readiness == Readiness::Stale
    });
    block_on(background.stop());
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    assert!(plans.iter().all(|p| p.state != PlanState::Running));
    assert_eq!(readiness(&store, ada)[0].readiness, Readiness::Stale);
    drop(background);

    // A stale start waits for the next schedule check. Bring it forward,
    // as waking does.
    let job = torflix_core::policy::jobs::Job::Prepare {
        info_hash: info_hash.clone(),
        file: 0,
    };
    store
        .run_blocking(move |r| r.enqueue(&job, now_ms(), 0))
        .unwrap();
    let restarted = start(&store, &providers, &config, &notifier, ada);
    until("the start to be prepared after a restart", || {
        readiness(&store, ada).iter().all(ready)
    });
    block_on(restarted.stop());
    assert_eq!(providers.searches.load(Ordering::SeqCst), 1);
}

/// An old series: the best release of the episode can no longer be
/// fetched, and a season pack, seeded where the episode alone is not, is
/// prepared instead from its file for the episode.
#[test]
fn a_season_pack_is_prepared_when_the_episode_s_own_torrent_is_gone() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let seeded = seeds.path().join("Show.S01E02.1080p.WEB.mkv");
    std::fs::copy(&fixture, &seeded).unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let metainfo = seeder.seed(&seeded).unwrap();
    let data = tempfile::tempdir().unwrap();
    let torrent = data.path().join("Show.S01.torrent");
    std::fs::write(&torrent, &metainfo).unwrap();
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let info_hash = crate::torrents::read(&metainfo, &config, &device)
        .unwrap()
        .info_hash;

    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(move |r| {
            let (title, episodes) = series(now_ms() - 60_000);
            let catalog = r.save_catalog(&title, &episodes)?;
            let id = r.create_profile("Ada")?.id;
            let prepare = ProfileSettings {
                prepare: true,
                ..Default::default()
            };
            r.save_profile_settings(id, &prepare)?;
            r.follow(id, catalog)?;
            r.mark_episodes(id, catalog, &[(1, 1)], true)?;
            Ok(id)
        })
        .unwrap();
    // The episode's own release ranks first: the pack gives up a little.
    let gone = data.path().join("gone.torrent");
    let alone = listing(
        "Show S01E02 1080p WEB-DL",
        Locator::File(gone.to_string_lossy().into_owned()),
        "torznab",
        None,
    );
    let mut pack = listing(
        "Show S01 1080p WEB",
        Locator::File(torrent.to_string_lossy().into_owned()),
        "torznab",
        Some(&info_hash),
    );
    pack.pack = true;
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![alone, pack])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &config, &notifier, ada);

    until("the episode to be prepared from the pack", || {
        readiness(&store, ada).iter().all(ready)
    });
    assert_eq!(
        providers.searches.load(Ordering::SeqCst),
        1,
        "searched once"
    );
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].info_hash, info_hash);
    block_on(background.stop());
}

/// A followed episode that aired long ago, reached by catching up. The
/// releases ranked first never answer: their torrents can no longer be
/// fetched. They are asked beside the one that is still shared, so the
/// episode is found and prepared by one search, in seconds, and nobody is
/// told that an episode from years ago is new.
#[test]
fn an_old_episode_is_found_past_dead_sources_without_news() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let seeded = seeds.path().join("Show.S01E02.720p.WEB.mkv");
    std::fs::copy(&fixture, &seeded).unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let metainfo = seeder.seed(&seeded).unwrap();
    let data = tempfile::tempdir().unwrap();
    let torrent = data.path().join("Show.S01E02.torrent");
    std::fs::write(&torrent, &metainfo).unwrap();
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let info_hash = crate::torrents::read(&metainfo, &config, &device)
        .unwrap()
        .info_hash;

    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(move |r| {
            // Aired two years ago.
            let (title, episodes) = series(now_ms() - 2 * 365 * 86_400_000);
            let catalog = r.save_catalog(&title, &episodes)?;
            let id = r.create_profile("Ada")?.id;
            let prepare = ProfileSettings {
                prepare: true,
                ..Default::default()
            };
            r.save_profile_settings(id, &prepare)?;
            r.follow(id, catalog)?;
            r.mark_episodes(id, catalog, &[(1, 1)], true)?;
            Ok(id)
        })
        .unwrap();
    // Accepts and never replies, as a tracker site that hangs does.
    let silent = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = silent.local_addr().unwrap();
    let dead = |name: &str, hash: &str| {
        listing(
            name,
            Locator::Torrent(format!("http://{address}/{hash}.torrent")),
            "torznab",
            Some(&hash.repeat(20)),
        )
    };
    let alive = listing(
        "Show S01E02 720p WEB",
        Locator::File(torrent.to_string_lossy().into_owned()),
        "torznab",
        Some(&info_hash),
    );
    let providers = Arc::new(Fake {
        listings: vec![(
            "torznab",
            vec![
                dead("Show S01E02 1080p WEB-DL", "a1"),
                dead("Show S01E02 1080p WEB", "b2"),
                dead("Show S01E02 1080p HDTV", "c3"),
                alive,
            ],
        )],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let started = Instant::now();
    let background = start(&store, &providers, &config, &notifier, ada);

    until("the old episode to be prepared", || {
        readiness(&store, ada).iter().all(ready)
    });
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "three dead sources cost {:?}",
        started.elapsed()
    );
    assert_eq!(
        providers.searches.load(Ordering::SeqCst),
        1,
        "searched once"
    );
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].info_hash, info_hash);

    // It is ready, and that is said; it is not news.
    let kinds: Vec<String> = store
        .run_blocking(move |r| r.notifications(ada, 10))
        .unwrap()
        .into_iter()
        .map(|n| n.kind)
        .collect();
    assert!(!kinds.contains(&"release".to_owned()), "{kinds:?}");
    let shown = notifier.0.lock().unwrap().clone();
    assert!(
        shown
            .iter()
            .all(|(title, _)| !title.starts_with("New episode")),
        "{shown:?}"
    );
    block_on(background.stop());
}

/// Three releases of one episode that runs a minute: one whose swarm
/// sends a quarter of what it needs to play, one whose only seeder has
/// left, and a lighter one that plays.
struct Releases {
    data: tempfile::TempDir,
    _seeders: Vec<Engine>,
    config: Config,
    slow: (Candidate, String),
    lost: (Candidate, String),
    plays: (Candidate, String),
}

fn releases() -> Releases {
    // 12 MiB in a minute is 1.7 Mbit/s. Its seeder uploads 0.4 Mbit/s.
    releases_at(48 << 10)
}

/// The releases, with the slow one's seeder uploading `slow` bytes a second.
fn releases_at(slow: u32) -> Releases {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let data = tempfile::tempdir().unwrap();
    let seed = |name: &str, content: &[u8], upload: Option<u32>| {
        let seeds = data.path().join(format!("seeds-{name}"));
        std::fs::create_dir_all(&seeds).unwrap();
        let file = seeds.join(name);
        std::fs::write(&file, content).unwrap();
        let seeder = Engine::new(
            &seeds,
            Some((Ipv4Addr::LOCALHOST, 0).into()),
            upload.and_then(std::num::NonZeroU32::new),
        )
        .unwrap();
        let metainfo = seeder.seed(&file).unwrap();
        let torrent = data.path().join(format!("{name}.torrent"));
        std::fs::write(&torrent, &metainfo).unwrap();
        (seeder, metainfo, torrent)
    };
    let matroska = |megabytes: u32| {
        let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
        bytes.extend((0..megabytes << 20).map(|i| (i.wrapping_mul(31) % 251) as u8));
        bytes
    };
    let (slow, slow_metainfo, slow_torrent) =
        seed("Show.S01E02.2160p.WEB.mkv", &matroska(12), Some(slow));
    let (left, lost_metainfo, lost_torrent) = seed("Show.S01E02.1080p.WEB.mkv", &matroska(2), None);
    drop(left);
    let (fast, plays_metainfo, plays_torrent) = seed(
        "Show.S01E02.720p.WEB.mkv",
        &std::fs::read(&fixture).unwrap(),
        None,
    );
    let config = Config {
        peers: vec![slow.listen_addr().unwrap(), fast.listen_addr().unwrap()],
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let release = |name: &str, torrent: &Path, metainfo: &[u8]| {
        let hash = crate::torrents::read(metainfo, &config, &device)
            .unwrap()
            .info_hash;
        let listed = listing(
            name,
            Locator::File(torrent.to_string_lossy().into_owned()),
            "torznab",
            Some(&hash),
        );
        (listed, hash)
    };
    Releases {
        slow: release("Show S01E02 1080p WEB-DL", &slow_torrent, &slow_metainfo),
        lost: release("Show S01E02 1080p WEB-DL", &lost_torrent, &lost_metainfo),
        plays: release("Show S01E02 720p WEB", &plays_torrent, &plays_metainfo),
        _seeders: vec![slow, fast],
        config,
        data,
    }
}

/// Ada follows the series, has watched its first episode and prepares the
/// next, which runs a minute.
fn follow_series(store: &Store, ada: ProfileId) {
    store
        .run_blocking(move |r| {
            let (mut title, episodes) = series(now_ms() - 60_000);
            title.runtime = Some(1);
            let catalog = r.save_catalog(&title, &episodes)?;
            let prepare = ProfileSettings {
                prepare: true,
                ..Default::default()
            };
            r.save_profile_settings(ada, &prepare)?;
            r.follow(ada, catalog)?;
            r.mark_episodes(ada, catalog, &[(1, 1)], true)?;
            Ok(())
        })
        .unwrap();
}

/// The hashes of the sources the episode has, and of the one it plays.
fn sources_of(store: &Store, ada: ProfileId) -> (Vec<String>, Vec<String>) {
    let work = readiness(store, ada)[0]
        .work
        .expect("a work for the episode");
    let sources = store.run_blocking(move |r| r.sources(work)).unwrap();
    let current = sources
        .iter()
        .filter(|s| s.current)
        .map(|s| s.info_hash.clone())
        .collect();
    (
        sources.iter().map(|s| s.info_hash.clone()).collect(),
        current,
    )
}

/// A search for an episode that is to be prepared reads the starts of the
/// sources, as Play does. The best release is too slow to play and the
/// next one has lost its swarm: one search passes over both and prepares
/// the one that plays. Neither of the others is kept or tried.
#[test]
fn a_search_that_prepares_keeps_the_source_that_plays() {
    let releases = releases();
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    follow_series(&store, ada);
    let providers = Arc::new(Fake {
        listings: vec![(
            "torznab",
            vec![
                releases.slow.0.clone(),
                releases.lost.0.clone(),
                releases.plays.0.clone(),
            ],
        )],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &releases.config, &notifier, ada);

    until("the episode to be prepared", || {
        readiness(&store, ada).iter().all(ready)
    });
    assert_eq!(providers.searches.load(Ordering::SeqCst), 1, "one search");
    let (sources, current) = sources_of(&store, ada);
    assert_eq!(sources, std::slice::from_ref(&releases.plays.1));
    assert_eq!(current, std::slice::from_ref(&releases.plays.1));
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    assert_eq!(plans.len(), 1, "{plans:?}");
    assert_eq!(plans[0].info_hash, releases.plays.1);
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    assert!(jobs.iter().all(|j| j.attempts == 0), "{jobs:?}");
    block_on(background.stop());
}

/// A source was found while playback had the transfers, so only its
/// torrent was asked for. Preparing it then shows that it cannot play, and
/// a second search prepares the release that does in its place. The one
/// given up stays an alternative the viewer may still choose.
/// Says why the first source was given up.
fn replaced(releases: &Releases, first: &(Candidate, String)) -> String {
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    replaced_on(releases, first, device)
}

fn replaced_on(releases: &Releases, first: &(Candidate, String), device: DeviceSettings) -> String {
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![first.0.clone(), releases.plays.0.clone()])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start_on(&store, &providers, &releases.config, &notifier, ada, device);
    let playing = background.foreground();
    follow_series(&store, ada);
    background.send(Command::Reconcile);
    until("the source to be found", || {
        !store.run_blocking(|r| r.plans()).unwrap().is_empty()
    });
    assert_eq!(sources_of(&store, ada).1, std::slice::from_ref(&first.1));
    drop(playing);

    // Why the first source's start was given up, as its plan said it.
    let mut why: Vec<String> = Vec::new();
    until(
        "the episode to be prepared from the source that plays",
        || {
            for plan in store.run_blocking(|r| r.plans()).unwrap() {
                if let Some(error) = plan.error
                    && !why.contains(&error)
                {
                    why.push(error);
                }
            }
            readiness(&store, ada).iter().all(ready)
        },
    );
    assert_eq!(
        providers.searches.load(Ordering::SeqCst),
        2,
        "searched again for a replacement"
    );
    let (sources, current) = sources_of(&store, ada);
    assert_eq!(current, std::slice::from_ref(&releases.plays.1));
    assert!(sources.contains(&first.1));
    // The one given up failed once: it was not tried again first.
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    assert!(jobs.iter().all(|j| j.attempts <= 1), "{jobs:?}");
    // One "New episode", although two sources were found for it.
    let shown = notifier.0.lock().unwrap().clone();
    let news = shown
        .iter()
        .filter(|(title, _)| title.starts_with("New episode"))
        .count();
    assert_eq!(news, 1, "{shown:?}");
    block_on(background.stop());
    assert_eq!(why.len(), 1, "one source was given up: {why:?}");
    why.remove(0)
}

#[test]
fn a_source_too_slow_to_play_is_replaced() {
    use torflix_core::policy::prefetch::TOO_SLOW;
    let releases = releases();
    let why = replaced(&releases, &releases.slow);
    assert!(why.starts_with(TOO_SLOW), "{why}");
}

/// Two followed series each have an episode to prepare. The first in line is
/// a large start from a swarm that keeps up but takes a minute. It does not
/// hold the other up: after its turn the other is prepared, and the first
/// goes on from what it has.
#[test]
fn a_long_preparation_takes_turns_with_the_next() {
    // The first's file plays at 1.7 Mbit/s and its seeder uploads 1.6: the
    // whole of it, 12 MiB, takes a minute.
    let releases = releases_at(200 << 10);
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    // "Show" aired last, so it goes first.
    follow_series(&store, ada);
    let other = store
        .run_blocking(move |r| {
            let (mut title, episodes) = series_named("Other", "2", now_ms() - 120_000);
            title.runtime = Some(1);
            let catalog = r.save_catalog(&title, &episodes)?;
            r.follow(ada, catalog)?;
            r.mark_episodes(ada, catalog, &[(1, 1)], true)?;
            Ok(catalog)
        })
        .unwrap();
    let mut quick = releases.plays.0.clone();
    quick.name = "Other S01E02 720p WEB".into();
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![releases.slow.0.clone(), quick])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &releases.config, &notifier, ada);
    let asked = Instant::now();
    let of = |shows: &[Show], catalog: i64| {
        shows
            .iter()
            .find(|s| s.follow.catalog == catalog)
            .cloned()
            .expect("the followed series")
    };
    until("the second series' episode to be prepared", || {
        ready(&of(&readiness(&store, ada), other))
    });
    assert!(
        asked.elapsed() < Duration::from_secs(40),
        "it waited {:?} behind the first",
        asked.elapsed()
    );
    // The first was not given up for it: nothing failed, and it goes on.
    let first = readiness(&store, ada)
        .into_iter()
        .find(|s| s.follow.catalog != other)
        .expect("the first series");
    assert!(
        !matches!(first.readiness, Readiness::Unavailable(_)),
        "{:?}",
        first.readiness
    );
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    assert!(jobs.iter().all(|j| j.attempts == 0), "{jobs:?}");
    // What it fetched in its turn is kept for when it goes on.
    let plans = store.run_blocking(|r| r.plans()).unwrap();
    let kept = plans
        .iter()
        .find(|p| p.info_hash == releases.slow.1)
        .expect("the first's plan");
    assert!(kept.done > 0 && kept.error.is_none(), "{kept:?}");
    assert!(
        matches!(kept.state, PlanState::Waiting | PlanState::Running),
        "{kept:?}"
    );
    block_on(background.stop());
}

/// The background limit is below what the file plays at, so no swarm could
/// keep up with the file here. One that sends a fraction of the limit itself
/// is still seen to be slow, and replaced, instead of holding the queue.
#[test]
fn a_slow_source_is_replaced_under_a_low_background_limit() {
    // The file plays at 1.7 Mbit/s, the limit is 1 Mbit/s and its seeder
    // uploads 0.2 Mbit/s.
    let releases = releases_at(24 << 10);
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        background_limit_mbps: 1,
        ..Default::default()
    };
    let why = replaced_on(&releases, &releases.slow, device);
    // Seen to be slow once its rate was read, not after going quiet.
    assert!(
        why.starts_with(torflix_core::policy::prefetch::TOO_SLOW),
        "{why}"
    );
    assert!(why.contains("of the 1.7 Mbit/s it needs"), "{why}");
}

#[test]
fn a_source_nobody_shares_any_more_is_replaced() {
    let releases = releases();
    let asked = std::time::Instant::now();
    let why = replaced(&releases, &releases.lost);
    assert!(
        why.starts_with(torflix_core::policy::prefetch::NO_DATA),
        "{why}"
    );
    // Given up as silent, well before a swarm that paused would be.
    assert!(
        asked.elapsed() < Duration::from_secs(20),
        "{:?}",
        asked.elapsed()
    );
}

/// Playback takes the transfers from a search that is reading the starts
/// of sources: the search is told to stop and playback waits until it has,
/// so two engines never write the same cache entry. Other checks go on,
/// and no search reads sources while playback has the transfers.
#[test]
fn playback_waits_for_a_search_that_reads_sources() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let providers = Arc::new(Fake {
        listings: Vec::new(),
        searches: AtomicUsize::new(0),
    });
    let config = Config {
        peers: Vec::new(),
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &config, &notifier, ada);
    let checks = torflix_torrent::Cancel::new();
    let hold = background
        .shared
        .measure(&checks)
        .expect("the transfers are free");
    assert!(
        background.shared.measure(&checks).is_none(),
        "one at a time"
    );
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let search = std::thread::spawn({
        let stopped = stopped.clone();
        move || {
            while !hold.cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(10));
            }
            // Its engine takes a moment to stop.
            std::thread::sleep(Duration::from_millis(300));
            stopped.store(true, Ordering::SeqCst);
            drop(hold);
        }
    });
    let playing = background.foreground();
    assert!(stopped.load(Ordering::SeqCst), "playback waited for it");
    assert!(!checks.is_cancelled(), "other checks go on");
    assert!(background.shared.measure(&checks).is_none());
    drop(playing);
    assert!(background.shared.measure(&checks).is_some());
    search.join().unwrap();
    block_on(background.stop());
}

/// What following does for a real library, with the real providers and
/// swarms: it runs on a copy of a Torflix database with an empty cache,
/// and prints each followed series' next episode before and after, every
/// change in between, the notifications shown and the searches that
/// still found nothing. It uses the network and the credential store, so
/// it only runs when asked:
/// `cargo test -p torflix-desktop live_following -- --ignored --nocapture`.
#[test]
#[ignore = "uses the network, the credential store and public swarms"]
fn live_following_report() {
    let Ok(db) = std::env::var("TORFLIX_FOLLOW_DB") else {
        println!("Set TORFLIX_FOLLOW_DB to a copy of a Torflix database");
        return;
    };
    super::prepare::REAL_WAITS.store(true, Ordering::Relaxed);
    let minutes = std::env::var("TORFLIX_FOLLOW_MINUTES")
        .ok()
        .and_then(|m| m.parse::<u64>().ok())
        .unwrap_or(6);
    let store = Store::spawn(Db::open(Path::new(&db)).unwrap());
    let (profile, mut device) = store
        .run_blocking(|r| {
            let profile = r.profiles()?.first().map(|p| p.id).expect("a profile");
            Ok((profile, r.device_settings()?))
        })
        .unwrap();
    device.free_space_floor_mib = 0;
    device.background_paused = false;
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        peers: Vec::new(),
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let http = Arc::new(Http::new(None).unwrap());
    let credentials = crate::platform::credentials::Credentials::os();
    let live = Arc::new(super::Live::new(http.clone(), &credentials, &device));
    let notifier = Arc::new(Recorded::default());
    let state = || -> Vec<(String, String)> {
        readiness(&store, profile)
            .iter()
            .map(|show| {
                let episode = show
                    .next
                    .map(|n| format!(" S{:02}E{:02}", n.0, n.1))
                    .unwrap_or_default();
                (
                    format!("{}{episode}", show.follow.name),
                    show.readiness.label(),
                )
            })
            .collect()
    };
    let before = state();
    println!("Before:");
    for (name, label) in &before {
        println!("  {name}: {label}");
    }
    let started = Instant::now();
    let background = Background::start(Setup {
        store: store.clone(),
        providers: live,
        notifier: notifier.clone(),
        http,
        config,
        device,
        profile: Some(profile),
        battery: || Some(false),
    });
    let mut last = before.clone();
    println!("Changes:");
    while started.elapsed() < Duration::from_secs(minutes * 60) {
        std::thread::sleep(Duration::from_secs(2));
        let now = state();
        for (was, is) in last.iter().zip(&now) {
            if was != is {
                println!("  {:>4} s  {}: {}", started.elapsed().as_secs(), is.0, is.1);
            }
        }
        last = now;
    }
    block_on(background.stop());
    println!("After {minutes} min:");
    for (name, label) in &state() {
        println!("  {name}: {label}");
    }
    let shown = notifier.0.lock().unwrap();
    println!("Notifications shown: {}", shown.len());
    for (title, body) in shown.iter() {
        println!("  {title}: {body}");
    }
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    println!("Work that did not succeed:");
    for job in jobs.iter().filter(|j| j.attempts > 0) {
        println!(
            "  {} after {} tries: {}",
            job.job.key(),
            job.attempts,
            job.last_error.as_deref().unwrap_or("")
        );
    }
}
