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

    fn search(&self, _: &Request, _: &[String]) -> Vec<SearchEvent> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        self.listings
            .iter()
            .map(|(provider, candidates)| SearchEvent::Results {
                provider: (*provider).into(),
                candidates: candidates.clone(),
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
    let title = CatalogTitle {
        kind: TitleKind::Series,
        name: "Show".into(),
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
            value: "1".into(),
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
    Background::start(Setup {
        store: store.clone(),
        providers: providers.clone(),
        notifier: notifier.clone(),
        http: Arc::new(Http::new(None).unwrap()),
        config: config.clone(),
        device: DeviceSettings {
            free_space_floor_mib: 0,
            ..Default::default()
        },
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
