//! How much is prepared of each series while that is left to Torflix, on real
//! engines, local seeders and a small cache. Months pass by moving what the
//! database remembers back: background work reads the time from the computer.

use torflix_core::WorkKind;
use torflix_core::policy::jobs::Job;
use torflix_store::{CatalogLink, NewSource, NewTorrent, PrefetchPlan};
use torflix_torrent::Cache;

use super::*;

const MIB: u64 = 1 << 20;
const DAY: i64 = 86_400_000;
/// Every episode: 40 minutes in 24 MiB. With its 8 MiB of head and end, 10
/// minutes of one are 14 MiB, 5 minutes 11 and 3 minutes 9.8.
const SIZE: u64 = 24 * MIB;

struct Place {
    data: tempfile::TempDir,
    seeders: Vec<Engine>,
    listings: Vec<Candidate>,
    store: Store,
    ada: ProfileId,
    notifier: Arc<Recorded>,
    searches: Arc<Fake>,
}

fn episode(seed: u64) -> Vec<u8> {
    let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
    bytes.extend((4..SIZE).map(|i| (i.wrapping_mul(seed) % 251) as u8));
    bytes
}

impl Place {
    /// Ada prepares episodes and has not said how much of them.
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
        let ada = store
            .run_blocking(|r| {
                let ada = r.create_profile("Ada")?.id;
                let settings = ProfileSettings {
                    prepare: true,
                    ..Default::default()
                };
                r.save_profile_settings(ada, &settings)?;
                Ok(ada)
            })
            .unwrap();
        Self {
            data,
            seeders: Vec::new(),
            listings: Vec::new(),
            store,
            ada,
            notifier: Default::default(),
            searches: Arc::new(Fake {
                listings: Vec::new(),
                searches: AtomicUsize::new(0),
            }),
        }
    }

    /// Ada follows a series whose episodes came out `out` days ago, the
    /// first of them first, and has watched the first `seen` of them. The
    /// others are shared, in a torrent each or all in one `pack`.
    fn series(&mut self, name: &str, out: &[i64], seen: u32, pack: bool) -> i64 {
        let folder = self.data.path().join("seeds").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let count = out.len() as u32;
        let file = |n: u32| format!("{name}.S01E{n:02}.1080p.WEB.mkv");
        let salt = 31 + 100 * self.seeders.len() as u64;
        for n in seen + 1..=count {
            std::fs::write(folder.join(file(n)), episode(salt + u64::from(n))).unwrap();
        }
        let shares: Vec<_> = match pack {
            true => vec![(folder.clone(), format!("{name} S01 1080p WEB"))],
            false => (seen + 1..=count)
                .map(|n| (folder.join(file(n)), format!("{name} S01E{n:02} 1080p WEB")))
                .collect(),
        };
        for (shared, title) in shares {
            let at = shared.parent().unwrap();
            let seeder = Engine::new(at, Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
            let metainfo = seeder.seed_pieces(&shared, Some(1 << 20)).unwrap();
            let info_hash = torflix_torrent::saved(&metainfo).unwrap().info_hash;
            let torrent = self.data.path().join(format!("{title}.torrent"));
            std::fs::write(&torrent, &metainfo).unwrap();
            let locator = Locator::File(torrent.to_string_lossy().into_owned());
            let mut listed = listing(&title, locator, "torznab", Some(&info_hash));
            listed.pack = pack;
            self.listings.push(listed);
            self.seeders.push(seeder);
        }
        let (mut title, first) = series_named(name, &(self.listings.len() + 1).to_string(), 0);
        title.runtime = Some(40);
        let episodes: Vec<_> = out
            .iter()
            .enumerate()
            .map(|(i, days)| CatalogEpisode {
                number: Some(i as u32 + 1),
                stamp_ms: Some(now_ms() - days * DAY),
                date: None,
                ..first[0].clone()
            })
            .collect();
        let ada = self.ada;
        self.store
            .run_blocking(move |r| {
                let catalog = r.save_catalog(&title, &episodes)?;
                r.follow(ada, catalog)?;
                let watched: Vec<_> = (1..=seen).map(|n| (1, n)).collect();
                r.mark_episodes(ada, catalog, &watched, true)?;
                Ok(catalog)
            })
            .unwrap()
    }

    /// Change what the database remembers, as another program would.
    fn sql(&self, sql: &str) {
        let db = rusqlite::Connection::open(self.data.path().join("torflix.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute_batch(sql).unwrap();
    }

    /// What Ada did with a series, and followed it, was `days` ago.
    fn touched(&self, catalog: i64, days: i64) {
        let at = now_ms() - days * DAY;
        self.sql(&format!(
            "UPDATE follows SET added_ms = {at}, opened_ms = NULL WHERE catalog_id = {catalog};
             UPDATE episode_marks SET marked_ms = {at} WHERE catalog_id = {catalog};"
        ));
    }

    /// Ada played episode `n` of a series to its end, `hours` ago.
    fn played(&self, catalog: i64, n: u32, hours: i64) {
        let work = self
            .store
            .run_blocking(move |r| {
                let link = CatalogLink {
                    id: catalog,
                    episode: Some((1, n)),
                };
                if let Some(work) = r.work_for(&link)? {
                    return Ok(work.id.0);
                }
                // Only its place in the library matters: any torrent will do.
                let hash = format!("{:040x}", catalog * 1000 + i64::from(n));
                let source = NewSource {
                    torrent: NewTorrent {
                        info_hash: hash,
                        name: "Gone".into(),
                        metainfo: b"gone".to_vec(),
                        file: 0,
                        path: "gone.mkv".into(),
                        size: 1,
                    },
                    quality: String::new(),
                    height: None,
                    hdr: None,
                    edition: None,
                    provenance: "[]".into(),
                    verified: None,
                };
                Ok(r.add_catalog_torrent(&link, "Gone", &source)?.work().id.0)
            })
            .unwrap();
        let (ada, at) = (self.ada.0, now_ms() - hours * 3_600_000);
        self.sql(&format!(
            "INSERT INTO progress (profile_id, work_id, watched, watched_ms, last_played_ms)
             VALUES ({ada}, {work}, 1, {at}, {at});"
        ));
    }

    fn config(&self) -> Config {
        Config {
            peers: self
                .seeders
                .iter()
                .map(|s| s.listen_addr().unwrap())
                .collect(),
            cache: Some(self.data.path().join("media")),
            limit: None,
        }
    }

    /// A cache of `mib`, and no limit on the rate.
    fn device(mib: u64) -> DeviceSettings {
        DeviceSettings {
            free_space_floor_mib: 0,
            background_limit_mbps: 0,
            cache_limit_mib: mib,
            ..Default::default()
        }
    }

    fn start(&mut self, device: DeviceSettings) -> Background {
        self.searches = Arc::new(Fake {
            listings: vec![("torznab", self.listings.clone())],
            searches: AtomicUsize::new(0),
        });
        let (config, notifier) = (self.config(), self.notifier.clone());
        start_on(
            &self.store,
            &self.searches,
            &config,
            &notifier,
            self.ada,
            device,
        )
    }

    /// What is planned of a series, by episode.
    fn plans(&self, catalog: i64) -> Vec<(u32, PrefetchPlan)> {
        self.store
            .run_blocking(move |r| {
                let mut plans = Vec::new();
                for plan in r.plans()? {
                    let link = r.work_link(plan.work)?.unwrap();
                    if link.id == catalog {
                        plans.push((link.episode.unwrap().1, plan));
                    }
                }
                plans.sort_by_key(|(n, _)| *n);
                Ok(plans)
            })
            .unwrap()
    }

    fn all_filled(&self) -> bool {
        let plans = self.store.run_blocking(|r| r.plans()).unwrap();
        plans
            .iter()
            .filter(|p| p.rank.is_some())
            .all(|p| p.filled())
    }

    /// Ready episodes of a series, with "whole" or the minutes that are.
    fn ready(&self, catalog: i64) -> Vec<(u32, String)> {
        self.plans(catalog)
            .iter()
            .filter(|(_, plan)| plan.state == PlanState::Ready)
            .map(|(n, plan)| match plan.whole() {
                true => (*n, "whole".to_owned()),
                false => (*n, (plan.ready_seconds / 60).to_string()),
            })
            .collect()
    }

    /// Bytes on disk of the cache, once nothing uses it.
    fn cached(&self) -> u64 {
        let folder = self.config().folder();
        until("the cache to be let go of", || {
            Cache::usage_at(&folder).unwrap().1 == 0
        });
        Cache::usage_at(&folder).unwrap().0
    }
}

/// A cache of 170 MiB, of which 127 are for what is prepared. A new episode
/// of a series Ada keeps up with comes whole. So do the next three, and no
/// more, of one she watches in a row, all from the pack the first came from.
/// One she left alone for months gets 5 minutes and any other 10. With less
/// room the one left alone goes first and alone, and is not fetched again
/// until she opens it.
#[test]
fn each_series_gets_what_the_way_it_is_watched_asks_for() {
    let mut place = Place::new();
    let new = place.series("Fresh", &[37, 7], 1, false);
    let row = place.series("Row", &[400; 6], 2, true);
    let left = place.series("Left", &[400, 390], 1, false);
    let other = place.series("Usual", &[400, 390], 1, false);
    place.touched(new, 30);
    place.touched(left, 90);
    place.touched(other, 10);
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    let background = place.start(Place::device(170));
    until("everything to be here", || {
        place.plans(row).len() == 3 && place.all_filled()
    });
    let whole = |n: u32| (n, "whole".to_owned());
    assert_eq!(place.ready(new), [whole(2)]);
    assert_eq!(place.ready(row), [whole(3), whole(4), whole(5)]);
    assert_eq!(place.ready(left), [(2, "5".to_owned())]);
    assert_eq!(place.ready(other), [(2, "10".to_owned())]);
    // One search for each series: the pack holds the later episodes.
    assert_eq!(place.searches.searches.load(Ordering::SeqCst), 4);
    let cached = place.cached();
    let wanted = 4 * SIZE + (14 + 11) * MIB;
    assert!(
        (wanted - MIB..wanted + 20 * MIB).contains(&cached),
        "{} MiB",
        cached / MIB
    );

    // Each is told of the episode she watches next, once.
    let mut told: Vec<String> = place
        .notifier
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(title, _)| Some(title.strip_prefix("Ready to play: ")?.to_owned()))
        .collect();
    told.sort();
    let names = ["Fresh S01E02", "Left S01E02", "Row S01E03", "Usual S01E02"];
    assert_eq!(told.len(), names.len(), "{told:?}");
    assert!(
        told.iter()
            .zip(names)
            .all(|(told, name)| told.starts_with(name))
    );

    // A viewer who goes on from inside the saved start is told it plays at
    // once, and one who goes on from past it that a source is known.
    let says = |minutes: u64| {
        let (ada, store) = (place.ada, &place.store);
        stopped_at(store, ada, place.plans(other)[0].1.work, minutes * 60_000);
        let mut shows = readiness(store, ada);
        shows.retain(|show| show.follow.catalog == other);
        shows.remove(0).readiness.label()
    };
    assert_eq!(says(9), "10 min ready");
    assert_eq!(says(11), "Source found");

    // 112 MiB: all but the 5 minutes of the series left alone fit.
    background.send(Command::Device(Place::device(150)));
    until("the series left alone to make room", || {
        place.plans(left)[0].1.state == PlanState::Stale
    });
    assert_eq!(place.ready(new), [whole(2)]);
    assert_eq!(place.ready(row), [whole(3), whole(4), whole(5)]);
    assert_eq!(place.ready(other), [(2, "10".to_owned())]);
    let gone = &place.plans(left)[0].1;
    assert!(!place.config().folder().join(&gone.info_hash).exists());
    assert!(place.cached() <= 150 * MIB);

    // There is room again. It is not fetched for nobody.
    background.send(Command::Device(Place::device(170)));
    until("room to be given", || place.plans(left)[0].1.rank.is_some());
    let job = Job::Prepare {
        info_hash: gone.info_hash.clone(),
        file: gone.file,
    };
    let queued = place
        .store
        .run_blocking(move |r| r.queued_job(&job))
        .unwrap();
    assert_eq!(queued, None);
    let ada = place.ada;
    // It was cleared a day ago when Ada opens its page.
    place.sql("UPDATE prefetch_plans SET updated_ms = updated_ms - 86400000 WHERE state = 'stale'");
    assert!(
        place
            .store
            .run_blocking(move |r| r.open_follow(ada, left))
            .unwrap()
    );
    background.send(Command::Reconcile);
    until("it to be prepared again", || {
        place.ready(left) == [(2, "10".to_owned())]
    });
    assert!(place.cached() <= 170 * MIB);
    block_on(background.stop());
}

/// Watched in a row from a torrent for each episode, the coming ones are
/// searched for and fetched one after another: three, and no fourth.
#[test]
fn episodes_after_the_next_come_one_at_a_time() {
    let mut place = Place::new();
    let row = place.series("Row", &[400; 6], 2, false);
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    let background = place.start(Place::device(200));
    let mut most = 0;
    until("three episodes to be here", || {
        let plans = place.plans(row);
        let unfinished = plans.iter().filter(|(_, plan)| !plan.whole()).count();
        assert!(unfinished <= 1, "{plans:?}");
        most = most.max(plans.len());
        plans.len() == 3 && unfinished == 0
    });
    std::thread::sleep(Duration::from_secs(1));
    let whole = |n: u32| (n, "whole".to_owned());
    assert_eq!(place.ready(row), [whole(3), whole(4), whole(5)]);
    assert_eq!(most, 3);
    assert_eq!(place.searches.searches.load(Ordering::SeqCst), 3);
    block_on(background.stop());
}

/// With room for two of the three episodes that are coming, the third does
/// not take the second one's: it would be dropped with it, and both fetched
/// over and over.
#[test]
fn a_later_episode_never_takes_the_room_of_the_one_before() {
    let mut place = Place::new();
    let row = place.series("Row", &[400; 6], 2, false);
    let hash = |i: usize| place.listings[i].info_hash.clone().unwrap();
    assert!(
        hash(1) > hash(2),
        "the third sorts before the second, or this proves nothing: {} {}",
        hash(1),
        hash(2)
    );
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    // 60 MiB for what is prepared.
    let background = place.start(Place::device(80));
    let whole = |n: u32| (n, "whole".to_owned());
    until("two episodes to be here", || {
        place.ready(row) == [whole(3), whole(4)]
    });
    for _ in 0..20 {
        background.send(Command::Reconcile);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(place.ready(row), [whole(3), whole(4)]);
        assert_eq!(place.plans(row).len(), 2);
    }
    assert!(place.cached() <= 80 * MIB);
    block_on(background.stop());
}

/// Ada watches in a row from the third episode on, and the fifth is the next
/// one of Bo, who is further. There is room for two whole episodes and a
/// start: Bo keeps his start, and Ada's wish for the fifth takes no room from
/// the fourth, which it depends on.
#[test]
fn two_profiles_at_different_episodes_settle() {
    let mut place = Place::new();
    let row = place.series("Row", &[400; 6], 2, false);
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    place
        .store
        .run_blocking(move |r| {
            let bo = r.create_profile("Bo")?.id;
            let settings = ProfileSettings {
                prepare: true,
                ..Default::default()
            };
            r.save_profile_settings(bo, &settings)?;
            r.follow(bo, row)?;
            r.mark_episodes(bo, row, &[(1, 1), (1, 2), (1, 3), (1, 4)], true)
        })
        .unwrap();
    // 60 MiB for what is prepared.
    let background = place.start(Place::device(80));
    let whole = |n: u32| (n, "whole".to_owned());
    let settled = |place: &Place| {
        place.ready(row) == [whole(3), whole(4), (5, "3".to_owned())] && place.all_filled()
    };
    until("both to have what they want", || settled(&place));
    for _ in 0..20 {
        background.send(Command::Reconcile);
        std::thread::sleep(Duration::from_millis(100));
        assert!(settled(&place), "{:?}", place.ready(row));
    }
    block_on(background.stop());
}

/// Watching on through a season pack: its watched episodes make room for the
/// next ones, and not what is prepared of another series.
#[test]
fn a_pack_s_watched_episodes_go_before_another_series() {
    let mut place = Place::new();
    let row = place.series("Row", &[400; 8], 2, true);
    let other = place.series("Usual", &[400, 390], 1, false);
    place.touched(other, 10);
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    let background = place.start(Place::device(110));
    let whole = |n: u32| (n, "whole".to_owned());
    until("three episodes and the other series to be here", || {
        place.ready(row) == [whole(3), whole(4), whole(5)] && place.all_filled()
    });
    for n in 3..=5 {
        place.played(row, n, 1);
    }
    background.send(Command::Reconcile);
    until("the next three to be here", || {
        assert!(
            !place.ready(other).is_empty(),
            "the other series keeps its start: {:?}",
            place.plans(other)
        );
        place.ready(row) == [whole(6), whole(7), whole(8)] && place.all_filled()
    });
    assert!(place.cached() <= 110 * MIB, "{}", place.cached());
    block_on(background.stop());
}

/// On a cache with no room for a whole episode each series still gets a
/// start, and an episode after the next is not begun.
#[test]
fn a_small_cache_gets_starts() {
    let mut place = Place::new();
    let new = place.series("Fresh", &[37, 7], 1, false);
    let row = place.series("Row", &[400; 4], 2, true);
    place.played(row, 1, 26);
    place.played(row, 2, 2);
    // 27 MiB for what is prepared: 14 and 11 of it for 10 and 5 minutes.
    let background = place.start(Place::device(36));
    until("the starts to be here", || {
        place.plans(new).len() == 1 && place.plans(row).len() == 1 && place.all_filled()
    });
    assert_eq!(place.ready(row), [(3, "10".to_owned())]);
    assert_eq!(place.ready(new), [(2, "3".to_owned())]);
    assert!(place.cached() <= 36 * MIB, "{}", place.cached());
    block_on(background.stop());

    // A disk with nothing to spare above the floor gets nothing.
    std::fs::remove_dir_all(place.config().folder()).unwrap();
    std::fs::create_dir_all(place.config().folder()).unwrap();
    let full = DeviceSettings {
        free_space_floor_mib: u64::MAX >> 20,
        ..Place::device(36)
    };
    let background = place.start(full);
    until("both to wait for room", || {
        [new, row].iter().all(|series| {
            let plan = &place.plans(*series)[0].1;
            plan.rank.is_none() && plan.state != PlanState::Ready
        })
    });
    assert_eq!(place.cached(), 0);
    block_on(background.stop());
}

/// A new episode came whole, and Ada never came back to the series. After a
/// month it stays, since there is room. After two months without her 5
/// minutes of it are left, which still play with nobody sharing it.
#[test]
fn a_whole_episode_nobody_touches_is_cut_down_to_its_start() {
    let mut place = Place::new();
    let show = place.series("Fresh", &[37, 7], 1, false);
    let background = place.start(Place::device(200));
    until("all of it to be here", || {
        place.ready(show) == [(2, "whole".to_owned())]
    });
    block_on(background.stop());
    let before = place.cached();
    assert!(before >= SIZE, "{before}");
    let folder = place.config().folder();
    let shared = place.config();
    place.seeders.clear();

    let passes = |days: i64| {
        let by = days * DAY;
        place.sql(&format!(
            "UPDATE follows SET added_ms = added_ms - {by};
             UPDATE episode_marks SET marked_ms = marked_ms - {by};
             UPDATE catalog_episodes SET stamp_ms = stamp_ms - {by};"
        ));
    };
    let reconcile = |what: &str, amount: &str, most: u64| {
        let background = start_on(
            &place.store,
            &place.searches,
            &shared,
            &place.notifier,
            place.ada,
            Place::device(200),
        );
        until(what, || {
            // The plan changes first, and what is on disk follows.
            place.ready(show) == [(2, amount.to_owned())] && place.cached() <= most
        });
        block_on(background.stop());
        place.cached()
    };
    passes(30);
    assert_eq!(reconcile("it to stay", "whole", before), before);
    passes(30);
    let after = reconcile("it to be cut", "5", 12 * MIB);
    assert!(after >= 10 * MIB, "{after}");
    assert_eq!(
        readiness(&place.store, place.ada)[0].readiness.label(),
        "5 min ready"
    );

    let (_, plan) = place.plans(show).remove(0);
    let (work, hash) = (plan.work, plan.info_hash.clone());
    let metainfo = place
        .store
        .run_blocking(move |r| r.metainfo(&hash))
        .unwrap();
    let kind = place.store.run_blocking(move |r| r.work(work)).unwrap();
    assert!(matches!(kind.unwrap().kind, WorkKind::Torrent { .. }));
    let entry = folder.join(&plan.info_hash);
    let counts =
        torflix_torrent::cached_bytes(&entry, &metainfo, plan.file, &plan.plan.ranges).unwrap();
    assert_eq!(counts.iter().sum::<u64>(), plan.plan.length());
}
