mod ahead;
mod automatic;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind};
use torflix_core::policy::follow::Readiness;
use torflix_core::policy::release::{Candidate, Confidence, Locator, Provenance};
use torflix_core::{DeviceSettings, ProfileId, ProfileSettings};
use torflix_providers::Http;
use torflix_providers::search::{Event as SearchEvent, Request};
use torflix_store::{Db, PlanState, SavedCatalog, Store, now_ms};
use torflix_torrent::{Cancel, Engine};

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
        videos: None,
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
        released: None,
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
        .run_blocking(move |r| {
            shows(
                r,
                profile,
                &DeviceSettings::default(),
                true,
                false,
                now_ms(),
            )
        })
        .unwrap()
}

/// Poll until `done` holds, or fail after a minute.
fn until(what: &str, done: impl FnMut() -> bool) {
    until_looking(what, Duration::from_millis(100), done)
}

/// As [`until`], looking this often: for what shows only for a moment.
fn until_looking(what: &str, every: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(every);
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
        // Nothing asks while the viewer has not turned the setting on.
        fullscreen: || panic!("looked for a fullscreen app"),
    })
}

/// `profile` stops an hour long episode at `position_ms`.
fn stopped_at(store: &Store, profile: ProfileId, work: torflix_core::WorkId, position_ms: u64) {
    use torflix_core::policy::watch::{Checkpoint, Reason};
    let stopped = Checkpoint {
        position_ms,
        duration_ms: Some(3_600_000),
        completed: false,
        reason: Reason::Stopped,
    };
    store
        .run_blocking(move |r| {
            let revision = r.start_playback(profile, work)?.revision;
            r.checkpoint(profile, work, revision, &stopped)
        })
        .unwrap();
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
                prepare_minutes: Some(3),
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
    assert_eq!(shown[0].readiness.label(), "Whole episode ready");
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
                prepare_minutes: Some(3),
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

/// A season asked for in one go. Its pack goes before the release of a
/// single episode, one search settles every episode the pack holds, and the
/// one it lacks stays wanted. Nothing is followed, and nobody is told of a
/// new episode.
#[test]
fn a_wanted_season_is_downloaded_from_one_pack() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let folder = seeds.path().join("Show.S01.1080p.WEB");
    std::fs::create_dir(&folder).unwrap();
    for n in 1..=3 {
        std::fs::copy(
            &fixture,
            folder.join(format!("Show.S01E0{n}.1080p.WEB.mkv")),
        )
        .unwrap();
    }
    let alone = seeds.path().join("Show.S01E01.1080p.WEB.mkv");
    std::fs::copy(&fixture, &alone).unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut listed = Vec::new();
    for (name, seeded) in [
        ("Show S01E01 1080p WEB-DL", &alone),
        ("Show S01 1080p WEB", &folder),
    ] {
        let metainfo = seeder.seed(seeded).unwrap();
        let file = data.path().join(format!("{name}.torrent"));
        std::fs::write(&file, &metainfo).unwrap();
        let hash = torflix_torrent::saved(&metainfo).unwrap().info_hash;
        listed.push(listing(
            name,
            Locator::File(file.to_string_lossy().into_owned()),
            "torznab",
            Some(&hash),
        ));
    }
    listed[1].pack = true;
    let pack = listed[1].info_hash.clone().unwrap();
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(data.path().join("media")),
        limit: None,
    };

    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let root = data.path().join("downloads");
    let (ada, asked) = store
        .run_blocking(move |r| {
            let (title, mut episodes) = series(now_ms() - 60_000);
            for number in 3..=4 {
                episodes.push(CatalogEpisode {
                    number: Some(number),
                    name: format!("Part {number}"),
                    ..episodes[1].clone()
                });
            }
            let catalog = r.save_catalog(&title, &episodes)?;
            let ada = r.create_profile("Ada")?.id;
            let season: Vec<_> = (1..=4).map(|n| (1, n)).collect();
            let asked = crate::seasons::ask(r, ada, catalog, &season, &root)?;
            Ok((ada, asked))
        })
        .unwrap();
    assert_eq!((asked.started, asked.searching), (0, 4));

    let providers = Arc::new(Fake {
        listings: vec![("torznab", listed)],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        download_folder: Some(data.path().join("downloads")),
        ..Default::default()
    };
    let background = start_on(&store, &providers, &config, &notifier, ada, device);
    let events = background.events();
    // The last one is looked for too, and not found.
    until(
        "the pack's episodes to be queued and the last looked for",
        || {
            store
                .run_blocking(|r| {
                    Ok(r.downloads()?.len() == 3
                        && r.jobs()?.iter().any(|j| j.last_error.is_some()))
                })
                .unwrap()
        },
    );
    let (downloads, wanted, jobs) = store
        .run_blocking(|r| Ok((r.downloads()?, r.wanted_downloads()?, r.jobs()?)))
        .unwrap();
    assert!(
        downloads
            .iter()
            .all(|d| d.info_hash == pack && d.kept_by(ada))
    );
    assert!(downloads.iter().all(|d| d.root.starts_with(data.path())));
    let titles: Vec<&str> = downloads.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Show S01E01 · Part 1",
            "Show S01E02 · Part 2",
            "Show S01E03 · Part 3"
        ]
    );
    assert_eq!(wanted.len(), 1);
    assert_eq!(wanted[0].episode, (1, 4));
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert!(jobs[0].next_ms > now_ms(), "it is looked for again later");
    assert_eq!(
        providers.searches.load(Ordering::SeqCst),
        2,
        "one search for the pack, one for the episode it lacks"
    );
    let mut told = false;
    while let Ok(event) = events.try_recv() {
        told |= event == Event::Downloads;
    }
    assert!(told, "the window starts the downloads");
    let news = store
        .run_blocking(move |r| r.notifications(ada, 10))
        .unwrap();
    assert!(news.is_empty(), "{news:?}");
    block_on(background.stop());
}

/// Catalog and sources of a film: the catalog says the day it is out only
/// once it is asked again, and a search finds what was `listed`.
struct Cinema {
    home: String,
    listed: Vec<Candidate>,
    searches: AtomicUsize,
}

impl Providers for Cinema {
    fn lookup(&self, saved: &SavedCatalog) -> Result<(CatalogTitle, Vec<CatalogEpisode>), String> {
        let mut title = saved.title.clone();
        for release in &mut title.releases {
            release.date = self.home.clone();
        }
        Ok((title, Vec::new()))
    }

    fn search(&self, request: &Request, _: &[String]) -> Vec<SearchEvent> {
        assert_eq!((request.title.as_str(), request.episode), ("Harbour", None));
        self.searches.fetch_add(1, Ordering::SeqCst);
        vec![SearchEvent::Results {
            provider: "torznab".into(),
            candidates: self.listed.clone(),
            elapsed: Duration::from_millis(1),
        }]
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

/// A film asked for before it is out. Nothing is searched until its date,
/// which is read again, has come. Then recordings made in a cinema are passed
/// over, also one that only its file owns up to, and the film is saved,
/// queued and downloaded.
#[test]
fn a_wanted_film_is_downloaded_once_it_is_out() {
    use torflix_core::catalog::{RegionalRelease, ReleaseKind};
    use torflix_core::policy::download::State;
    use torflix_core::policy::follow::FILM;
    use torflix_core::policy::jobs::Job;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let data = tempfile::tempdir().unwrap();
    let listed: Vec<Candidate> = [
        ("Harbour 2160p HDCAM", "Harbour.2160p.HDCAM.mkv"),
        ("Harbour 1080p BluRay", "Harbour.1080p.HDTS.x264.mkv"),
        ("Harbour 720p WEB", "Harbour.720p.WEB.mkv"),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, (name, file))| {
        let seeded = seeds.path().join(file);
        let mut video = std::fs::read(&fixture).unwrap();
        video.extend(std::iter::repeat_n(n as u8, 1000));
        std::fs::write(&seeded, video).unwrap();
        let metainfo = seeder.seed(&seeded).unwrap();
        let torrent = data.path().join(format!("{n}.torrent"));
        std::fs::write(&torrent, &metainfo).unwrap();
        listing(
            name,
            Locator::File(torrent.to_string_lossy().into_owned()),
            "torznab",
            Some(&torflix_torrent::saved(&metainfo).unwrap().info_hash),
        )
    })
    .collect();
    let film = listed[2].info_hash.clone().unwrap();
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        download_folder: Some(data.path().join("downloads")),
        ..Default::default()
    };
    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let root = data.path().join("downloads");
    let (ada, catalog) = store
        .run_blocking(move |r| {
            let (mut title, _) = series_named("Harbour", "7", 0);
            title.kind = TitleKind::Movie;
            title.releases = vec![RegionalRelease {
                country: "US".into(),
                kind: ReleaseKind::Digital,
                date: "2999-01-01".into(),
                note: String::new(),
            }];
            let catalog = r.save_catalog(&title, &[])?;
            let ada = r.create_profile("Ada")?.id;
            crate::seasons::ask(r, ada, catalog, &[FILM], &root)?;
            Ok((ada, catalog))
        })
        .unwrap();
    let providers = Arc::new(Cinema {
        home: "2020-01-01".into(),
        listed,
        searches: AtomicUsize::new(0),
    });
    let background = Background::start(Setup {
        store: store.clone(),
        providers: providers.clone(),
        notifier: Arc::new(Recorded::default()),
        http: Arc::new(Http::new(None).unwrap()),
        config: config.clone(),
        device: device.clone(),
        profile: Some(ada),
        battery: || Some(true),
        fullscreen: || panic!("looked for a fullscreen app"),
    });
    let queued = |job: Job| {
        store
            .run_blocking(move |r| Ok(r.queued_job(&job)?.map(|q| q.next_ms)))
            .unwrap()
    };
    until("its dates to be planned", || {
        queued(Job::Schedule(catalog)).is_some()
    });
    let day = 24 * 3_600_000;
    let dates = queued(Job::Schedule(catalog)).unwrap();
    assert!((dates - now_ms() - day).abs() < 120_000, "read once a day");
    assert!(queued(crate::seasons::lookup(catalog, FILM)).unwrap() > now_ms() + day);
    assert_eq!(providers.searches.load(Ordering::SeqCst), 0);

    // A day later it is listed as out.
    store
        .run_blocking(move |r| r.enqueue(&Job::Schedule(catalog), now_ms(), 0))
        .unwrap();
    background.send(Command::Wake);
    until("the film to be queued", || {
        !store.run_blocking(|r| r.downloads()).unwrap().is_empty()
    });
    assert_eq!(providers.searches.load(Ordering::SeqCst), 1);
    let (downloads, wanted) = store
        .run_blocking(|r| Ok((r.downloads()?, r.wanted_downloads()?)))
        .unwrap();
    assert!(wanted.is_empty());
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].info_hash, film, "no recording of a cinema");
    assert_eq!(downloads[0].title, "Harbour (2020)");
    let cancel = torflix_torrent::Cancel::new();
    let done =
        crate::downloads::run(&store, &config, &device, &downloads[0], &cancel, |_| {}).unwrap();
    assert_eq!(done.state, State::Complete);
    assert_eq!(
        std::fs::read(done.video()).unwrap(),
        std::fs::read(seeds.path().join("Harbour.720p.WEB.mkv")).unwrap()
    );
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
                prepare_minutes: Some(3),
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
                prepare_minutes: Some(3),
                ..Default::default()
            };
            r.save_profile_settings(ada, &prepare)?;
            r.follow(ada, catalog)?;
            r.mark_episodes(ada, catalog, &[(1, 1)], true)?;
            Ok(())
        })
        .unwrap();
}

/// Ada follows a second series, "Other", whose first episode she watched
/// before whatever she watches next: preparations are ordered by the second
/// a series was last watched in, so this returns in a later one.
fn watched_before(store: &Store, ada: ProfileId) -> i64 {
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
    std::thread::sleep(Duration::from_millis(1100));
    other
}

/// Every file under `folder` that holds data, with its size.
fn saved_under(folder: &Path) -> Vec<(std::path::PathBuf, u64)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => folders.push(path),
                Ok(meta) if meta.len() > 0 => found.push((path, meta.len())),
                _ => {}
            }
        }
    }
    found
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
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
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
    let background = start_on(&store, &providers, &releases.config, &notifier, ada, device);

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

/// The background limit is below what the only source's file plays at. Its
/// start is still read at full speed, as Play reads it, so a swarm too slow
/// to play it is not taken for one that only fills the limit: nothing is
/// prepared from it, and the search says why and looks again later.
#[test]
fn a_search_tells_a_slow_source_under_a_low_background_limit() {
    // The file plays at 1.7 Mbit/s and its seeder uploads 0.8: its start
    // arrives at once, only too slowly. The limit is 1 Mbit/s.
    let releases = releases_at(100 << 10);
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    follow_series(&store, ada);
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![releases.slow.0.clone()])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        background_limit_mbps: 1,
        ..Default::default()
    };
    let background = start_on(&store, &providers, &releases.config, &notifier, ada, device);
    let mut why = None;
    until("the search to judge its only source", || {
        why = store
            .run_blocking(|r| r.jobs())
            .unwrap()
            .into_iter()
            .find_map(|j| j.last_error);
        why.is_some() || !store.run_blocking(|r| r.plans()).unwrap().is_empty()
    });
    let why = why.expect("judged, not prepared");
    assert!(why.contains("of the 1.7 Mbit/s it needs"), "{why}");
    assert!(store.run_blocking(|r| r.plans()).unwrap().is_empty());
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

    // Why the first source's start was given up, as its plan said it. The
    // plan says so only until the source that takes its place is found,
    // which a local swarm answers in a few hundredths of a second.
    let mut why: Vec<String> = Vec::new();
    // The order each source's preparation was queued in.
    let mut order: HashMap<String, i64> = HashMap::new();
    until_looking(
        "the episode to be prepared from the source that plays",
        Duration::from_millis(5),
        || {
            for job in store.run_blocking(|r| r.jobs()).unwrap() {
                order.insert(job.job.key(), job.priority);
            }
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
    // Every page is told that this source took another's place.
    let show = readiness(&store, ada).remove(0);
    assert!(show.replaced, "{show:?}");
    // All of this small file is saved: it plays at once from anywhere.
    let work = show.work.expect("its library title");
    stopped_at(&store, ada, work, 3_000_000);
    let past = readiness(&store, ada).remove(0).readiness;
    assert!(
        matches!(past, Readiness::Ready { whole: true, .. }),
        "{past:?}"
    );
    store
        .run_blocking(move |r| r.clear_position(ada, work).map(|_| ()))
        .unwrap();
    // The one given up failed once: it was not tried again first.
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    assert!(jobs.iter().all(|j| j.attempts <= 1), "{jobs:?}");
    // The source that took its place is queued behind a first source: an
    // episode that was already given a turn waits for the ones that were
    // not.
    let queued = |hash: &str| {
        order
            .iter()
            .find(|(key, _)| key.starts_with("prepare:") && key.contains(hash))
            .map(|(_, priority)| *priority)
    };
    if let (Some(was), Some(now)) = (queued(&first.1), queued(&releases.plays.1)) {
        assert!(now < was, "{order:?}");
    }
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
    // "Show" was watched last, so it goes first.
    let other = watched_before(&store, ada);
    follow_series(&store, ada);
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
    // What is shown as saved of the first never falls back, and once it
    // has some it never reads as only waiting in line again.
    let mut shown: Vec<Readiness> = Vec::new();
    until("the second series' episode to be prepared", || {
        let shows = readiness(&store, ada);
        let first = shows
            .iter()
            .find(|s| s.follow.catalog != other)
            .expect("the first series");
        if shown.last() != Some(&first.readiness) {
            shown.push(first.readiness.clone());
        }
        ready(&of(&shows, other))
    });
    assert!(
        asked.elapsed() < Duration::from_secs(40),
        "it waited {:?} behind the first",
        asked.elapsed()
    );
    let mut most = 0;
    for readiness in &shown {
        match readiness {
            Readiness::Preparing { done, .. } => {
                assert!(*done >= most, "progress fell back: {shown:?}");
                most = *done;
            }
            Readiness::Waiting(why) => {
                assert!(most == 0, "{why} after it had progress: {shown:?}")
            }
            _ => {}
        }
    }
    assert!(most > 0, "the first made progress in its turn: {shown:?}");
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
        matches!(
            kept.state,
            PlanState::Waiting | PlanState::Running | PlanState::Ready
        ),
        "{kept:?}"
    );
    block_on(background.stop());
}

/// Two followed series each have a start of several minutes to prepare.
/// Both play at once before either is filled to its full length: a start
/// gives the transfers away once its first minute is in and another does
/// not play yet, says it is ready, and is filled afterwards. What is shown
/// as saved never falls back.
#[test]
fn every_start_plays_at_once_before_any_is_filled() {
    use torflix_core::policy::prefetch::START_SECONDS;
    let fixture = |megabytes: u32, salt: u32| {
        let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
        bytes.extend((0..megabytes << 20).map(|i| (i.wrapping_mul(31 + salt) % 251) as u8));
        bytes
    };
    let data = tempfile::tempdir().unwrap();
    // 60 MiB that run ten minutes, of which eight are prepared: the first
    // minute and the end of the file are 14 MiB, the rest of the start 42,
    // more than is read ahead of the first minute.
    let seed = |name: &str, salt: u32| {
        let seeds = data.path().join(format!("seeds-{name}"));
        std::fs::create_dir_all(&seeds).unwrap();
        let file = seeds.join(name);
        std::fs::write(&file, fixture(60, salt)).unwrap();
        let seeder = Engine::new(&seeds, Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
        let metainfo = seeder.seed(&file).unwrap();
        let torrent = data.path().join(format!("{name}.torrent"));
        std::fs::write(&torrent, &metainfo).unwrap();
        (seeder, metainfo, torrent)
    };
    let (show_seeder, show_metainfo, show_torrent) = seed("Show.S01E02.1080p.WEB.mkv", 0);
    let (other_seeder, other_metainfo, other_torrent) = seed("Other.S01E02.1080p.WEB.mkv", 7);
    let config = Config {
        peers: vec![
            show_seeder.listen_addr().unwrap(),
            other_seeder.listen_addr().unwrap(),
        ],
        cache: Some(data.path().join("media")),
        limit: None,
    };
    // No background limit: the seeders set the pace.
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        background_limit_mbps: 0,
        ..Default::default()
    };
    let release = |name: &str, torrent: &Path, metainfo: &[u8]| {
        listing(
            name,
            Locator::File(torrent.to_string_lossy().into_owned()),
            "torznab",
            Some(
                &crate::torrents::read(metainfo, &config, &device)
                    .unwrap()
                    .info_hash,
            ),
        )
    };
    let listings = vec![
        release("Show S01E02 1080p WEB-DL", &show_torrent, &show_metainfo),
        release("Other S01E02 1080p WEB-DL", &other_torrent, &other_metainfo),
    ];

    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    store
        .run_blocking(move |r| {
            let prepare = ProfileSettings {
                prepare: true,
                prepare_minutes: Some(8),
                ..Default::default()
            };
            r.save_profile_settings(ada, &prepare)?;
            for (name, id, aired) in [("Show", "1", 60_000), ("Other", "2", 120_000)] {
                let (mut title, episodes) = series_named(name, id, now_ms() - aired);
                title.runtime = Some(10);
                let catalog = r.save_catalog(&title, &episodes)?;
                r.follow(ada, catalog)?;
                r.mark_episodes(ada, catalog, &[(1, 1)], true)?;
            }
            Ok(())
        })
        .unwrap();
    let providers = Arc::new(Fake {
        listings: vec![("torznab", listings)],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start_on(&store, &providers, &config, &notifier, ada, device);
    // Both sources are found before either is prepared.
    let playing = background.foreground();
    background.send(Command::Reconcile);
    until("both sources to be found", || {
        store.run_blocking(|r| r.plans()).unwrap().len() == 2
    });
    drop(playing);

    // What each plan showed as saved, to see that it never fell back; which
    // played first, and how far it was filled when the other played too.
    let mut shown: std::collections::BTreeMap<String, u64> = Default::default();
    let mut first: Option<String> = None;
    let mut filled_when_both_played = None;
    until("both starts to be filled", || {
        let plans = store.run_blocking(|r| r.plans()).unwrap();
        for plan in &plans {
            let before = shown.entry(plan.info_hash.clone()).or_default();
            assert!(
                plan.done >= *before,
                "{} fell back to {}",
                before,
                plan.done
            );
            *before = plan.done;
        }
        let playing: Vec<_> = plans
            .iter()
            .filter(|p| p.state == PlanState::Ready)
            .collect();
        if let [only] = playing[..] {
            first.get_or_insert(only.info_hash.clone());
        }
        if let ([_, _], Some(first)) = (&playing[..], &first) {
            let seconds = playing
                .iter()
                .find(|p| &p.info_hash == first)
                .map(|p| p.ready_seconds);
            filled_when_both_played.get_or_insert(seconds.expect("the first"));
        }
        playing.len() == 2 && playing.iter().all(|p| p.ready_seconds == p.plan.seconds)
    });
    let seconds = filled_when_both_played.expect("one played before the other");
    assert!(
        (START_SECONDS..8 * 60).contains(&seconds),
        "the first was filled to {seconds} of 480 s before the other played"
    );
    // Each was announced once, when it began to play at once.
    let said = notifier.0.lock().unwrap().clone();
    let ready = said
        .iter()
        .filter(|(title, _)| title.starts_with("Ready to play"))
        .count();
    assert_eq!(ready, 2, "{said:?}");
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    assert!(jobs.iter().all(|j| j.attempts == 0), "{jobs:?}");
    block_on(background.stop());
}

/// The series watched most recently is prepared first, and an episode whose
/// source was given up goes behind every one still on its first source,
/// however recently it was watched.
#[test]
fn an_episode_whose_source_was_given_up_waits_for_the_others() {
    use super::follow::{SILENT_BEHIND, urgency};
    let day = 86_400_000;
    let now = 1_800_000_000_000;
    // An episode never played counts from the day it aired: one of 1950.
    let long_ago = -631_152_000_000;
    assert!(urgency(now, 1) > urgency(now - day, 1));
    assert!(urgency(now, 2) < urgency(now - 3 * 365 * day, 1));
    assert!(urgency(now, 2) < urgency(long_ago, 1));
    assert!(urgency(now, 3) < urgency(now, 2));
    // A start nobody has answered yet goes behind every first source, and
    // ahead of the ones whose source was given up.
    assert!(urgency(now, 1) - SILENT_BEHIND < urgency(long_ago, 1));
    assert!(urgency(long_ago, 1) - SILENT_BEHIND > urgency(now, 2));
}

/// A preparation gives the transfers to one that waits once it has run a
/// while, or sooner once its swarm sent some of the start and went quiet. A
/// swarm that has sent nothing gives them away after a first look, and the
/// next time keeps them until it answers or is given up.
#[test]
fn a_quiet_swarm_gives_its_turn_away_early() {
    use super::prepare::had_its_turn;
    let seconds = Duration::from_secs;
    assert!(!had_its_turn(seconds(1), Some(seconds(1)), false));
    assert!(had_its_turn(seconds(1), Some(seconds(3)), false));
    assert!(had_its_turn(seconds(4), Some(Duration::ZERO), false));
    assert!(!had_its_turn(seconds(1), None, false));
    assert!(had_its_turn(seconds(2), None, false), "its first look");
    assert!(
        !had_its_turn(seconds(3), None, true),
        "not asked again and again while silent"
    );
    assert!(had_its_turn(seconds(4), None, true));
}

/// Two followed series have an episode to prepare. The source of the one
/// that goes first has lost its swarm. It does not hold the other up until
/// it is given up: after a first look with no answer the other is prepared,
/// and the silent one is given up afterwards.
#[test]
fn a_start_nobody_answers_lets_the_next_go_first() {
    let releases = releases();
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let mut quick = releases.plays.0.clone();
    quick.name = "Other S01E02 720p WEB".into();
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![releases.lost.0.clone(), quick])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &releases.config, &notifier, ada);
    // Both sources are found while playback has the transfers, so neither
    // is read yet. "Show" was watched last, so it goes first.
    let playing = background.foreground();
    let other = watched_before(&store, ada);
    follow_series(&store, ada);
    background.send(Command::Reconcile);
    until("both sources to be found", || {
        store.run_blocking(|r| r.plans()).unwrap().len() == 2
    });
    // A search without the transfers only asks for the torrents: none of
    // their data is fetched, so nothing of them is in the cache that
    // playback is writing to.
    let cached = saved_under(&releases.data.path().join("media"));
    assert!(cached.is_empty(), "{cached:?}");
    drop(playing);

    let silent = |plans: &[torflix_store::PrefetchPlan]| {
        plans
            .iter()
            .find(|p| p.info_hash == releases.lost.1)
            .cloned()
            .expect("the first series' plan")
    };
    let (mut tried_first, mut given_up_first) = (false, false);
    until("the other series' episode to be prepared", || {
        let plans = store.run_blocking(|r| r.plans()).unwrap();
        let first = silent(&plans);
        let prepared = readiness(&store, ada)
            .iter()
            .any(|s| s.follow.catalog == other && ready(s));
        tried_first |= first.state == PlanState::Running && !prepared;
        given_up_first |= first.state == PlanState::Failed && !prepared;
        prepared
    });
    assert!(tried_first, "the series watched last was tried first");
    assert!(
        !given_up_first,
        "the other waited until the silent one was given up"
    );
    // The silent one is given up in its next turn, and says why.
    let mut why = None;
    until("the silent source to be given up", || {
        why = silent(&store.run_blocking(|r| r.plans()).unwrap()).error;
        why.is_some()
    });
    let why = why.unwrap();
    assert!(
        why.starts_with(torflix_core::policy::prefetch::NO_DATA),
        "{why}"
    );
    block_on(background.stop());
}

/// A search that wants to read the starts of sources lets a start that does
/// not play yet finish its turn, and no other preparation starts meanwhile.
/// It takes the transfers once the start plays, and after a while whatever
/// the start does.
#[test]
fn a_search_waits_for_a_start_that_does_not_play_yet() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let providers = Arc::new(Fake {
        listings: Vec::new(),
        searches: AtomicUsize::new(0),
    });
    // No peers and no torrents allowed: the runner starts no transfer of
    // its own.
    let config = Config {
        peers: Vec::new(),
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let notifier = Arc::new(Recorded::default());
    let background = start(&store, &providers, &config, &notifier, ada);
    let shared = background.shared.clone();
    let checks = torflix_torrent::Cancel::new();
    let starting = |on: bool| {
        shared
            .starting
            .store(on, std::sync::atomic::Ordering::SeqCst)
    };
    // A start is running that does not play yet.
    let running = || {
        let transfer = torflix_torrent::Cancel::new();
        shared.gate.lock().unwrap().transfer = Some(transfer.clone());
        starting(true);
        transfer
    };
    let search = || {
        let (shared, checks) = (shared.clone(), checks.clone());
        std::thread::spawn(move || shared.measure(&checks).is_some())
    };
    let stopped = |search: std::thread::JoinHandle<bool>| {
        shared.gate.lock().unwrap().transfer = None;
        shared.changed.notify_all();
        assert!(search.join().unwrap(), "the search read its sources");
    };

    let transfer = running();
    let reading = search();
    // A busy machine may take a while to run the search at all.
    until("the search to begin", || {
        shared.gate.lock().unwrap().measuring.is_some()
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !transfer.is_cancelled(),
        "the start keeps the transfers until it plays"
    );
    assert!(
        shared.gate.lock().unwrap().measuring.is_some(),
        "nothing else starts meanwhile"
    );
    // It plays now: the rest of it gives way.
    starting(false);
    until("the search to take the transfers", || {
        transfer.is_cancelled()
    });
    stopped(reading);

    // One that takes long to play is not waited for without end.
    let transfer = running();
    let asked = Instant::now();
    let reading = search();
    until("the search to stop waiting", || transfer.is_cancelled());
    assert!(
        asked.elapsed() >= Duration::from_secs(2),
        "it waited {:?}",
        asked.elapsed()
    );
    starting(false);
    stopped(reading);
    block_on(background.stop());
}

/// A preparation that a search stops can take longer to leave than playback
/// would wait for it: it counts what its turn left in the cache, which takes
/// seconds for a large start. The search waits for it all the same and then
/// reads the starts of its sources, instead of taking one unread.
#[test]
fn a_search_waits_for_a_preparation_that_is_slow_to_leave() {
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
    let shared = background.shared.clone();
    let checks = torflix_torrent::Cancel::new();
    // A preparation that plays already has the transfers.
    let transfer = torflix_torrent::Cancel::new();
    shared.gate.lock().unwrap().transfer = Some(transfer.clone());
    let asked = Instant::now();
    let reading = std::thread::spawn({
        let (shared, checks) = (shared.clone(), checks.clone());
        move || shared.measure(&checks).is_some()
    });
    until("the search to stop the preparation", || {
        transfer.is_cancelled()
    });
    // It is still there when playback would have stopped waiting.
    std::thread::sleep(super::YIELD_WAIT + Duration::from_secs(1));
    assert!(!reading.is_finished(), "the search gave the transfers up");
    assert!(
        shared.gate.lock().unwrap().measuring.is_some(),
        "nothing else starts meanwhile"
    );
    shared.gate.lock().unwrap().transfer = None;
    shared.changed.notify_all();
    assert!(reading.join().unwrap(), "the search read its sources");
    assert!(asked.elapsed() > super::YIELD_WAIT, "{:?}", asked.elapsed());
    block_on(background.stop());
}

/// The background limit is below what the file plays at. The part of a
/// start that makes it play at once is fetched as Play would fetch it, so
/// its swarm is judged against the file: one too slow to play it is seen to
/// be slow, and replaced, instead of holding the queue.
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
                // A state with a stored reason is reported as the pages
                // say it, never as the engine worded it.
                let label = match &show.readiness {
                    Readiness::Waiting(why) | Readiness::Unavailable(why) if why != "queued" => {
                        let said = crate::ui::status::of(show, now_ms());
                        format!("{} · {}", said.short, said.detail)
                    }
                    // While a start waits its turn or is being saved, the
                    // pill the pages show: a source that took another's
                    // place says so and shows no smaller number than the
                    // one before it.
                    Readiness::Preparing { .. } | Readiness::Waiting(_) => {
                        crate::ui::status::of(show, now_ms()).short
                    }
                    other => other.label(),
                };
                (format!("{}{episode}", show.follow.name), label)
            })
            .collect()
    };
    // The snapshot's cache is not copied: what it says is saved is not on
    // this run's empty cache. The app finds that out in its first seconds
    // and queues those starts again. Here that is done before the run, and
    // said, so that the report starts from what is true of this cache.
    let queued_again = store
        .run_blocking(|r| {
            let mut again = 0;
            for plan in r.plans()? {
                if matches!(
                    plan.state,
                    PlanState::Ready | PlanState::Partial | PlanState::Running
                ) {
                    r.set_plan_state(&plan.info_hash, plan.file, PlanState::Waiting, 0, 0, None)?;
                    again += 1;
                }
            }
            Ok(again)
        })
        .unwrap();
    println!(
        "This run has a cache of its own, empty: the {queued_again} starts the snapshot had \
         saved are queued again before it begins."
    );
    // How often each job had been tried before this run.
    let tried_before: HashMap<String, u32> = store
        .run_blocking(|r| r.jobs())
        .unwrap()
        .iter()
        .map(|j| (j.job.key(), j.attempts))
        .collect();
    let before = state();
    println!("Before:");
    for (name, label) in &before {
        println!("  {name}: {label}");
    }
    let started = Instant::now();
    let open = || {
        Background::start(Setup {
            store: store.clone(),
            providers: live.clone(),
            notifier: notifier.clone(),
            http: http.clone(),
            config: config.clone(),
            device: device.clone(),
            profile: Some(profile),
            battery: || Some(false),
            fullscreen: || false,
        })
    };
    let background = open();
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
    {
        let shown = notifier.0.lock().unwrap();
        println!("Notifications shown: {}", shown.len());
        for (title, body) in shown.iter() {
            println!("  {title}: {body}");
        }
    }
    let jobs = store.run_blocking(|r| r.jobs()).unwrap();
    println!("Work that did not succeed:");
    for job in jobs.iter().filter(|j| j.attempts > 0) {
        // The count is of every try since the episode aired, days of them:
        // the wait before the next one grows with it.
        let before = tried_before.get(&job.job.key()).copied().unwrap_or(0);
        println!(
            "  {} after {} tries since it aired ({} of them in this run), next in {} min: {}",
            job.job.key(),
            job.attempts,
            job.attempts.saturating_sub(before),
            (job.next_ms - now_ms()).max(0) / 60_000,
            job.last_error.as_deref().unwrap_or("")
        );
    }
    // The app stays closed for `TORFLIX_FOLLOW_AWAY` minutes and is opened
    // again for `TORFLIX_FOLLOW_AGAIN`: work that had failed is tried at
    // once, not at its later turn. A search is brought forward when it
    // last ran half an hour ago or more, so the app has to stay closed
    // that long for it to show.
    let minutes_of = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|m| m.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let (away, again) = (
        minutes_of("TORFLIX_FOLLOW_AWAY"),
        minutes_of("TORFLIX_FOLLOW_AGAIN"),
    );
    if again == 0 {
        return;
    }
    println!("The app is closed for {away} min.");
    std::thread::sleep(Duration::from_secs(away * 60));
    let (reopened, reopened_ms) = (Instant::now(), now_ms());
    println!("The app is opened again. Work that had failed:");
    let mut failed: Vec<(String, u32)> = Vec::new();
    for job in jobs.iter().filter(|j| j.attempts > 0) {
        let ago = job
            .last_run_ms
            .map(|ran| format!("{} min ago", (reopened_ms - ran) / 60_000))
            .unwrap_or_else(|| "never".into());
        let due = match (job.next_ms - reopened_ms) / 60_000 {
            minutes if minutes > 0 => format!("in {minutes} min"),
            _ => "by now".into(),
        };
        println!(
            "  {}: last tried {ago}, its next turn was due {due}",
            job.job.key()
        );
        failed.push((job.job.key(), job.attempts));
    }
    let background = open();
    let mut tried: Vec<String> = Vec::new();
    println!("Changes:");
    while reopened.elapsed() < Duration::from_secs(again * 60) {
        std::thread::sleep(Duration::from_secs(2));
        let at = reopened.elapsed().as_secs();
        let now = state();
        for (was, is) in last.iter().zip(&now) {
            if was != is {
                println!("  {at:>4} s  {}: {}", is.0, is.1);
            }
        }
        last = now;
        let jobs = store.run_blocking(|r| r.jobs()).unwrap();
        for (key, attempts) in &failed {
            let ran = jobs.iter().find(|j| j.job.key() == *key).is_none_or(|j| {
                j.running
                    || j.attempts != *attempts
                    || j.last_run_ms.is_some_and(|ran| ran >= reopened_ms)
            });
            if ran && !tried.contains(key) {
                println!("  {at:>4} s  tried again: {key}");
                tried.push(key.clone());
            }
        }
    }
    block_on(background.stop());
    println!(
        "Tried again within {again} min of opening: {} of {} that had failed",
        tried.len(),
        failed.len()
    );
    for (key, _) in failed.iter().filter(|(key, _)| !tried.contains(key)) {
        println!("  not tried again: {key}");
    }
}

/// Playback of a file on the disk holds transfers and starts at once. What
/// plays from the cache waits until the one that ran has stopped.
#[test]
fn a_file_does_not_wait_for_a_transfer_to_stop() {
    let store = Store::spawn(Db::open_in_memory().unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let config = Config {
        peers: Vec::new(),
        cache: Some(folder.path().join("media")),
        limit: None,
    };
    let providers = Arc::new(Fake {
        listings: Vec::new(),
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let device = DeviceSettings::default();
    let background = start_on(&store, &providers, &config, &notifier, ada, device);
    let transfer = Cancel::new();
    let shared = background.shared.clone();
    shared.gate.lock().unwrap().transfer = Some(transfer.clone());

    let from = Instant::now();
    let held = background.hold();
    assert!(from.elapsed() < Duration::from_millis(500), "it waited");
    assert!(transfer.is_cancelled(), "told to stop");

    let stopped = Arc::new(AtomicBool::new(false));
    let stops = stopped.clone();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stops.store(true, Ordering::SeqCst);
        shared.gate.lock().unwrap().transfer = None;
        shared.changed.notify_all();
    });
    // Such as a switch to a torrent while the file plays.
    background.alone().wait();
    assert!(stopped.load(Ordering::SeqCst), "two would fill one entry");
    stopping.join().unwrap();
    drop(held);
    block_on(background.stop());
    store.close_blocking();
}

/// A transfer that does not stop when it is told to holds up quitting for
/// so long and no longer.
#[test]
fn quitting_does_not_wait_for_good() {
    let releases = releases_at(200 << 10);
    let store = Store::spawn(Db::open(&releases.data.path().join("torflix.db")).unwrap());
    let ada = store
        .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
        .unwrap();
    let providers = Arc::new(Fake {
        listings: vec![("torznab", vec![releases.slow.0.clone()])],
        searches: AtomicUsize::new(0),
    });
    let notifier = Arc::new(Recorded::default());
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let background = start_on(&store, &providers, &releases.config, &notifier, ada, device);
    follow_series(&store, ada);
    background.send(Command::Reconcile);
    until("something to arrive", || {
        let plans = store.run_blocking(|r| r.plans()).unwrap();
        plans.iter().any(|p| p.done > 0)
    });
    // It ends by writing down how far it came, which it cannot now.
    let stuck = super::quit_wait() + Duration::from_secs(6);
    drop(store.run(move |_| {
        std::thread::sleep(stuck);
        Ok(())
    }));
    let from = Instant::now();
    block_on(background.stop());
    let took = from.elapsed();
    assert!(took >= super::quit_wait(), "gave up after {took:?}");
    assert!(took < stuck - Duration::from_secs(2), "waited {took:?}");
    store.close_blocking();
}
