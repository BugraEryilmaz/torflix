//! The episode after the one that plays, made ready beside it. A real
//! engine plays the first episode, and the test says what the player would:
//! where it is and how much it has buffered.

use std::sync::atomic::AtomicBool;

use torflix_core::{WorkId, WorkKind};
use torflix_player::Snapshot;
use torflix_store::{CatalogLink, NewSource, NewTorrent};

use super::super::Ahead;
use super::*;
use crate::sources::{self, Keep};
use crate::torrents;

/// An episode of ten minutes, in 16 MiB: 0.22 Mbit/s.
const MIB: usize = 16;
const SECONDS: f64 = 600.;

struct Setting {
    _data: tempfile::TempDir,
    seeders: Vec<Engine>,
    config: Config,
    device: DeviceSettings,
    store: Store,
    ada: ProfileId,
    catalog: i64,
    /// The first episode's library title.
    first: WorkId,
    providers: Arc<Fake>,
    notifier: Arc<Recorded>,
}

fn matroska(seed: usize) -> Vec<u8> {
    let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
    bytes.extend((4..MIB << 20).map(|i| (i.wrapping_mul(seed) % 251) as u8));
    bytes
}

/// Two episodes, each a torrent of its own or both in one `pack`, from
/// seeders that upload `rate` bytes a second. Ada watches the series
/// without following it, and prepares episodes.
fn setting(pack: bool, rate: Option<u32>) -> Setting {
    setting_with(pack, rate, "S01E02")
}

/// As [`setting`], with the second episode's number as its files have it.
fn setting_with(pack: bool, rate: Option<u32>, second: &str) -> Setting {
    let data = tempfile::tempdir().unwrap();
    let name = |n: usize| match n {
        1 => "Show.S01E01.1080p.WEB.mkv".to_owned(),
        _ => format!("Show.{second}.1080p.WEB.mkv"),
    };
    let mut seeders = Vec::new();
    let mut metainfos = Vec::new();
    let seeds = data.path().join("seeds");
    let folders = match pack {
        true => vec![(seeds.join("Show.S01.1080p.WEB"), vec![1, 2])],
        false => vec![(seeds.join("1"), vec![1]), (seeds.join("2"), vec![2])],
    };
    for (folder, episodes) in folders {
        std::fs::create_dir_all(&folder).unwrap();
        for n in &episodes {
            std::fs::write(folder.join(name(*n)), matroska(30 + n)).unwrap();
        }
        let seeder = Engine::new(
            folder.parent().unwrap(),
            Some((Ipv4Addr::LOCALHOST, 0).into()),
            rate.and_then(std::num::NonZeroU32::new),
        )
        .unwrap();
        let shared = match pack {
            true => folder.clone(),
            false => folder.join(name(episodes[0])),
        };
        // Pieces that no episode begins with: the pack's episodes share one.
        metainfos.push(seeder.seed_pieces(&shared, Some(768 << 10)).unwrap());
        seeders.push(seeder);
    }
    let config = Config {
        peers: seeders.iter().map(|s| s.listen_addr().unwrap()).collect(),
        cache: Some(data.path().join("media")),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let mut listings = Vec::new();
    if !pack {
        let torrent = data.path().join("2.torrent");
        std::fs::write(&torrent, &metainfos[1]).unwrap();
        listings.push(listing(
            &format!("Show {second} 1080p WEB"),
            Locator::File(torrent.to_string_lossy().into_owned()),
            "torznab",
            Some(&torflix_torrent::saved(&metainfos[1]).unwrap().info_hash),
        ));
    }
    let store = Store::spawn(Db::open(&data.path().join("torflix.db")).unwrap());
    let metainfo = metainfos[0].clone();
    let (ada, catalog, first) = store
        .run_blocking(move |r| {
            let (mut title, episodes) = series(now_ms() - 60_000);
            title.runtime = Some((SECONDS / 60.) as u32);
            let catalog = r.save_catalog(&title, &episodes)?;
            let ada = r.create_profile("Ada")?.id;
            r.save_profile_settings(
                ada,
                &ProfileSettings {
                    prepare: true,
                    prepare_minutes: Some(3),
                    ..Default::default()
                },
            )?;
            let read = torflix_torrent::saved(&metainfo)?;
            let file = read
                .files
                .iter()
                .position(|f| f.path.contains("E01"))
                .unwrap();
            let source = NewSource {
                torrent: NewTorrent {
                    info_hash: read.info_hash,
                    name: read.name,
                    metainfo: read.bytes,
                    file,
                    path: read.files[file].path.clone(),
                    size: read.files[file].size,
                },
                quality: "1080p".into(),
                height: Some(1080),
                hdr: None,
                edition: None,
                provenance: "[]".into(),
                verified: None,
            };
            let link = CatalogLink {
                id: catalog,
                episode: Some((1, 1)),
            };
            let first = r.add_catalog_torrent(&link, "Show S01E01", &source)?;
            Ok((ada, catalog, first.work().id))
        })
        .unwrap();
    Setting {
        _data: data,
        seeders,
        config,
        device,
        store,
        ada,
        catalog,
        first,
        providers: Arc::new(Fake {
            listings: vec![("torznab", listings)],
            searches: AtomicUsize::new(0),
        }),
        notifier: Arc::new(Recorded::default()),
    }
}

/// The first episode, playing.
struct Player {
    keep: Keep,
    ahead: Ahead,
    at: f64,
}

impl Setting {
    fn background(&self) -> Background {
        start_on(
            &self.store,
            &self.providers,
            &self.config,
            &self.notifier,
            self.ada,
            self.device.clone(),
        )
    }

    fn change(&self, change: impl FnOnce(&mut ProfileSettings) + Send + 'static) {
        let ada = self.ada;
        self.store
            .run_blocking(move |r| {
                let mut settings = r.profile_settings(ada)?;
                change(&mut settings);
                r.save_profile_settings(ada, &settings)
            })
            .unwrap();
    }

    /// Play the first episode as the playback thread does: through an
    /// engine of its own, whose cache aims at `target` MiB.
    fn play(&self, background: &Background, target: u64) -> Player {
        let foreground = background.foreground();
        let (hash, metainfo, file) = self.torrent_of(self.first);
        let (engine, cache) = torrents::session(&self.config, &self.device, target).unwrap();
        let stream = engine
            .open_file(
                &metainfo,
                file,
                self.config.peers.clone(),
                &cache,
                &torflix_torrent::Cancel::new(),
            )
            .unwrap();
        assert!(!hash.is_empty());
        let mut reader = stream.into_reader();
        let mut whole = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut whole).unwrap();
        assert!(whole == matroska(31), "the first episode plays");
        let keep: Keep = Default::default();
        *keep.lock().unwrap() = Some((Arc::new(engine), cache));
        Player {
            ahead: Ahead::new(foreground, self.ada, self.first, keep.clone()),
            keep,
            at: 0.,
        }
    }

    fn torrent_of(&self, work: WorkId) -> (String, Vec<u8>, usize) {
        self.store
            .run_blocking(move |r| {
                let Some(WorkKind::Torrent {
                    info_hash, file, ..
                }) = r.work(work)?.map(|w| w.kind)
                else {
                    panic!("it plays from a torrent")
                };
                let metainfo = r.metainfo(&info_hash)?;
                Ok((info_hash, metainfo, file))
            })
            .unwrap()
    }

    /// The second episode's library title.
    fn second(&self) -> Option<WorkId> {
        let link = CatalogLink {
            id: self.catalog,
            episode: Some((1, 2)),
        };
        self.store
            .run_blocking(move |r| Ok(r.work_for(&link)?.map(|w| w.id)))
            .unwrap()
    }

    /// The second episode's prepared start: its state, and what is said to
    /// have come.
    fn plan(&self) -> Option<(PlanState, u64)> {
        let plans = self.store.run_blocking(|r| r.plans()).unwrap();
        assert!(plans.len() <= 1, "{plans:?}");
        plans.first().map(|p| (p.state, p.done))
    }

    fn searches(&self) -> usize {
        self.providers.searches.load(Ordering::SeqCst)
    }

    /// What is on disk of the second episode's file.
    fn arrived(&self) -> u64 {
        let Some(second) = self.second() else {
            return 0;
        };
        let (hash, metainfo, file) = self.torrent_of(second);
        torflix_torrent::cached_bytes(
            &self.config.folder().join(hash),
            &metainfo,
            file,
            &[(0, u64::MAX)],
        )
        .map_or(0, |counts| counts[0])
    }

    /// The first `length` bytes and the last of the second episode, as a
    /// player reads them, with nobody sharing it any more.
    fn opening_from_the_cache(&mut self, length: usize) -> Vec<u8> {
        self.seeders.clear();
        let (_, metainfo, file) = self.torrent_of(self.second().expect("it has a source"));
        let (send, read) = std::sync::mpsc::channel();
        let (config, device) = (self.config.clone(), self.device.clone());
        std::thread::spawn(move || {
            use std::io::{Read, Seek, SeekFrom};
            let streaming = torrents::open_stream(
                &metainfo,
                file,
                &config,
                &device,
                1,
                &torflix_torrent::Cancel::new(),
            )
            .unwrap();
            let mut reader = streaming.stream.into_reader();
            let mut bytes = vec![0; length + 1];
            reader.read_exact(&mut bytes[..length]).unwrap();
            reader.seek(SeekFrom::End(-1)).unwrap();
            reader.read_exact(&mut bytes[length..]).unwrap();
            let _ = send.send(bytes);
        });
        read.recv_timeout(Duration::from_secs(20))
            .expect("the start is in the cache")
    }
}

impl Player {
    fn says(&mut self, ahead: f64, starving: bool) {
        self.ahead.observe(&Snapshot {
            time: Some(self.at),
            duration: Some(SECONDS),
            buffered: Some(self.at + ahead),
            starving,
            presented: true,
            ..Default::default()
        });
    }

    /// Play on to `to`, with this many seconds buffered.
    fn watch(&mut self, to: f64, ahead: f64) {
        while self.at < to {
            self.at += 1.;
            self.says(ahead, false);
        }
    }

    /// Stop it as the playback thread does.
    fn stop(self, store: &Store) {
        let ready = self.ahead.stop(store);
        sources::release(&self.keep);
        ready.settle(store);
    }
}

/// Nothing changes for a moment in which something would have.
fn quiet(what: &str, mut holds: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        assert!(holds(), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A series that is not followed. Nothing is done for its next episode
/// until half of this one is watched, and nothing is fetched of it until the
/// player is well ahead. Then its start is made ready, silently, and still
/// plays once this one has stopped, though the cache has no room for it.
#[test]
fn the_next_episode_is_made_ready_while_this_one_plays() {
    let mut setting = setting(false, None);
    let background = setting.background();
    let mut player = setting.play(&background, 1);
    player.watch(290., 60.);
    quiet("nothing happens in the first half", || {
        setting.searches() == 0 && setting.second().is_none()
    });

    // Its source is found whatever the line, by one search.
    player.watch(320., 10.);
    until("a source of the next episode", || setting.plan().is_some());
    assert_eq!(setting.searches(), 1);
    quiet(
        "the player has too little buffered to share the line",
        || setting.arrived() == 0,
    );

    player.watch(330., 60.);
    until("its start to be ready", || {
        matches!(setting.plan(), Some((PlanState::Ready, _)))
            && setting.store.run_blocking(|r| r.jobs()).unwrap().is_empty()
    });
    assert!(
        setting.notifier.0.lock().unwrap().is_empty(),
        "nobody is told in the middle of an episode"
    );
    let second = setting.second().unwrap();
    let entry = setting.config.folder().join(setting.torrent_of(second).0);

    let store = setting.store.clone();
    player.stop(&store);
    assert!(entry.is_dir(), "it outlives the trim to 1 MiB");
    until("nothing to be planned any more", || {
        setting.plan().is_none()
    });
    assert!(entry.is_dir());
    let opening = setting.opening_from_the_cache(6 << 20);
    assert!(opening[..6 << 20] == matroska(32)[..6 << 20]);
    assert_eq!(setting.searches(), 1);
    block_on(background.stop());
}

/// The playing episode takes the line back the moment it has little left,
/// waits for data, or something else holds the transfers, and the next
/// episode's start goes on from where it was.
#[test]
fn the_playing_episode_takes_the_line_back() {
    // 12 MiB of start and end, at 1.5 MB a second.
    let setting = setting(false, Some(1_500_000));
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    let transferring = || background.shared.gate.lock().unwrap().transfer.is_some();
    let mut last = 0;
    for taken in ["short", "starving", "download"] {
        player.says(60., false);
        until("the next episode's start to arrive", || {
            assert!(
                !matches!(setting.plan(), Some((PlanState::Ready, _))),
                "too fast"
            );
            setting.arrived() > last
        });
        let mut other = None;
        let asked = Instant::now();
        match taken {
            "short" => player.says(15., false),
            "starving" => player.says(60., true),
            _ => other = Some(background.foreground()),
        }
        until_looking("it to give way", Duration::from_millis(5), || {
            !transferring()
        });
        assert!(
            asked.elapsed() < Duration::from_millis(1500),
            "{taken}: it gave way after {:?}",
            asked.elapsed()
        );
        last = setting.arrived();
        quiet("nothing more comes", || {
            !transferring() && setting.arrived() == last
        });
        drop(other);
    }
    player.says(60., false);
    until("its start to be ready", || {
        matches!(setting.plan(), Some((PlanState::Ready, _)))
    });
    player.stop(&setting.store);
    block_on(background.stop());
}

/// The background limit holds for all of the start, also while the line
/// could give more: here 5 Mbit/s of a local swarm's hundreds.
#[test]
fn the_next_episode_keeps_to_the_background_limit() {
    let mut setting = setting(false, None);
    setting.device.background_limit_mbps = 5;
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    until("the next episode's start to arrive", || {
        setting.arrived() > 0
    });
    let (from, since) = (setting.arrived(), Instant::now());
    std::thread::sleep(Duration::from_secs(4));
    let rate = (setting.arrived() - from) as f64 * 8. / 1e6 / since.elapsed().as_secs_f64();
    assert!(rate > 1. && rate < 8., "{rate:.1} Mbit/s");
    player.stop(&setting.store);
    block_on(background.stop());
}

/// A season pack that plays holds the next episode too: its file is the
/// source, nobody is searched, and it is read through the engine that
/// plays. Once this one is over the watched episode leaves the cache, which
/// has no room for it, and the next one's start stays.
#[test]
fn a_season_pack_is_its_own_next_source() {
    let mut setting = setting(true, None);
    let background = setting.background();
    let mut player = setting.play(&background, 1);
    player.watch(320., 60.);
    until("the next episode's start to be ready", || {
        matches!(setting.plan(), Some((PlanState::Ready, _)))
    });
    assert_eq!(setting.searches(), 0);
    let (hash, metainfo, file) = setting.torrent_of(setting.second().unwrap());
    let (playing, _, watched) = setting.torrent_of(setting.first);
    assert_eq!(hash, playing);
    let store = setting.store.clone();
    player.stop(&store);
    let entry = setting.config.folder().join(&hash);
    let here = |index| {
        torflix_torrent::cached_bytes(&entry, &metainfo, index, &[(0, u64::MAX)]).unwrap()[0]
    };
    // But for the piece both share.
    assert!(here(watched) <= 768 << 10, "{}", here(watched));
    assert!(here(file) >= 8 << 20, "{}", here(file));
    let opening = setting.opening_from_the_cache(6 << 20);
    assert!(opening[..6 << 20] == matroska(32)[..6 << 20]);
    block_on(background.stop());
}

/// A viewer who leaves before the end: what was being made ready stops at
/// once and is wanted by nobody any more.
#[test]
fn leaving_early_leaves_nothing_running() {
    let setting = setting(false, Some(1_000_000));
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    until("the next episode's start to arrive", || {
        setting.arrived() > 0
    });
    let store = setting.store.clone();
    let stopping = Instant::now();
    player.stop(&store);
    let arrived = setting.arrived();
    assert!(
        stopping.elapsed() < Duration::from_secs(5),
        "{:?}",
        stopping.elapsed()
    );
    until("nothing to be planned any more", || {
        setting.plan().is_none() && setting.store.run_blocking(|r| r.jobs()).unwrap().is_empty()
    });
    quiet("nothing more comes", || setting.arrived() == arrived);
    block_on(background.stop());
}

/// The source found first has nobody left to send it. It is given up while
/// the episode before it still plays, and another takes its place.
#[test]
fn a_dead_source_is_replaced_before_it_is_needed() {
    let mut setting = setting(false, None);
    let gone = tempfile::tempdir().unwrap();
    let file = gone.path().join("Show.S01E02.1080p.WEB-DL.mkv");
    std::fs::write(&file, matroska(77)).unwrap();
    let seeder = Engine::new(gone.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let metainfo = seeder.seed(&file).unwrap();
    drop(seeder);
    let torrent = gone.path().join("gone.torrent");
    std::fs::write(&torrent, &metainfo).unwrap();
    let dead = torflix_torrent::saved(&metainfo).unwrap().info_hash;
    let mut listed = setting.providers.listings[0].1.clone();
    listed[0].name = "Show S01E02 720p WEB".into();
    listed.push(listing(
        "Show S01E02 1080p WEB-DL",
        Locator::File(torrent.to_string_lossy().into_owned()),
        "torznab",
        Some(&dead),
    ));
    setting.providers = Arc::new(Fake {
        listings: vec![("torznab", listed)],
        searches: AtomicUsize::new(0),
    });
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    until("the dead source to be tried", || {
        setting
            .second()
            .is_some_and(|work| setting.torrent_of(work).0 == dead)
    });
    until("another one's start to be ready", || {
        setting.torrent_of(setting.second().unwrap()).0 != dead
            && matches!(setting.plan(), Some((PlanState::Ready, _)))
    });
    assert_eq!(setting.searches(), 2);
    player.stop(&setting.store);
    block_on(background.stop());
}

/// Without preparation the next episode still gets its source, and nothing
/// of it is fetched. A series' own choice goes before the profile's.
#[test]
fn preparation_off_finds_the_source_alone() {
    let setting = setting(false, None);
    let (ada, catalog) = (setting.ada, setting.catalog);
    setting
        .store
        .run_blocking(move |r| {
            r.follow(ada, catalog)?;
            r.set_follow(ada, catalog, Some(false), true)
        })
        .unwrap();
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    until("a source of the next episode", || {
        setting.second().is_some()
    });
    quiet("nothing is fetched", || {
        setting.plan().is_none() && setting.arrived() == 0
    });
    player.stop(&setting.store);
    block_on(background.stop());
}

/// Nothing is searched for, or fetched of, an episode that has not aired,
/// while background work is paused, without leave for torrents, or after
/// the last episode.
#[test]
fn what_may_not_or_cannot_play_next_is_left_alone() {
    type Change = fn(&mut Setting);
    let cases: [(&str, Change); 4] = [
        ("not aired", |s| {
            s.store
                .run_blocking(|r| {
                    let (title, episodes) = series(now_ms() + 3_600_000);
                    r.save_catalog(&title, &episodes)
                })
                .unwrap();
        }),
        ("the last one", |s| {
            s.store
                .run_blocking(|r| {
                    let (title, mut episodes) = series(now_ms() - 60_000);
                    episodes.truncate(1);
                    r.save_catalog(&title, &episodes)
                })
                .unwrap();
        }),
        ("paused", |s| s.device.background_paused = true),
        // Played from a file: no peer is named on the command line then.
        ("not allowed", |s| s.config.peers.clear()),
    ];
    for (case, change) in cases {
        let mut setting = setting(false, None);
        change(&mut setting);
        let background = setting.background();
        let mut player = Player {
            keep: Default::default(),
            ahead: Ahead::new(
                background.foreground(),
                setting.ada,
                setting.first,
                Default::default(),
            ),
            at: 0.,
        };
        player.watch(400., 60.);
        quiet(case, || {
            setting.searches() == 0 && setting.second().is_none()
        });
        player.stop(&setting.store);
        block_on(background.stop());
    }
}

/// The next episode of the last one of a season is the first of the next
/// season. On battery its source is found and nothing is fetched.
#[test]
fn a_season_goes_on_with_the_next_and_battery_only_searches() {
    let setting = setting_with(false, None, "S02E01");
    setting
        .store
        .run_blocking(|r| {
            let (mut title, mut episodes) = series(now_ms() - 60_000);
            title.seasons = vec![1, 2];
            (episodes[1].season, episodes[1].number) = (2, Some(1));
            r.save_catalog(&title, &episodes)
        })
        .unwrap();
    let background = Background::start(Setup {
        store: setting.store.clone(),
        providers: setting.providers.clone(),
        notifier: setting.notifier.clone(),
        http: Arc::new(Http::new(None).unwrap()),
        config: setting.config.clone(),
        device: setting.device.clone(),
        profile: Some(setting.ada),
        battery: || Some(true),
        fullscreen: || false,
    });
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    until("a source of the next season's first", || {
        setting.searches() == 1 && setting.plan().is_some()
    });
    quiet("nothing is fetched on battery", || {
        matches!(setting.plan(), Some((PlanState::Waiting, 0)))
    });
    setting.change(|s| s.prepare = false);
    player.stop(&setting.store);
    block_on(background.stop());
}

/// With the amount left to Torflix a new episode comes whole, beside the one
/// that plays. Once that one is over nothing starts again: what following
/// wants of it is the same, and the rest of it goes on from there.
#[test]
fn a_new_episode_comes_whole_and_goes_on_after_this_one() {
    let setting = setting(false, Some(1_500_000));
    setting.change(|s| s.prepare_minutes = None);
    let (ada, catalog) = (setting.ada, setting.catalog);
    setting
        .store
        .run_blocking(move |r| r.follow(ada, catalog))
        .unwrap();
    let background = setting.background();
    let mut player = setting.play(&background, 1 << 10);
    player.watch(320., 60.);
    let here = || setting.arrived();
    until("some of it to arrive", || here() >= 6 << 20);
    let planned = setting.store.run_blocking(|r| r.plans()).unwrap();
    let next = setting.second().unwrap();
    let plan = planned.iter().find(|p| p.work == next).unwrap();
    assert!(plan.plan.whole(), "{plan:?}");

    // The first is over, and counts as watched.
    player.at = SECONDS - 2.;
    player.says(2., false);
    player.stop(&setting.store);
    setting
        .store
        .run_blocking(move |r| r.mark_episodes(ada, catalog, &[(1, 1)], true))
        .unwrap();
    let arrived = here();
    assert!(arrived >= 6 << 20, "{arrived}");
    background.send(Command::Reconcile);
    until("the first to be planned no more", || {
        let plans = setting.store.run_blocking(|r| r.plans()).unwrap();
        plans.iter().all(|p| p.work == next)
    });
    let kept = setting.store.run_blocking(|r| r.plans()).unwrap();
    assert_eq!(kept[0].plan, plan.plan);
    assert!(here() >= arrived);
    until("all of it to be here", || {
        setting.store.run_blocking(|r| r.plans()).unwrap()[0].whole()
    });
    assert_eq!(here(), (MIB as u64) << 20);
    assert_eq!(
        readiness(&setting.store, ada)[0].readiness.label(),
        "Whole episode ready"
    );
    block_on(background.stop());
}

/// While an app is fullscreen a followed episode's source is found and
/// nothing of it is fetched, which its status says. A preparation that runs
/// when one comes stops, and goes on by itself with what it had.
#[test]
fn a_fullscreen_app_holds_transfers_and_they_go_on_after_it() {
    static FULLSCREEN: AtomicBool = AtomicBool::new(true);
    let mut setting = setting(false, Some(1_500_000));
    setting.device.pause_on_fullscreen = true;
    setting.change(|s| s.prepare_minutes = None);
    let (ada, catalog) = (setting.ada, setting.catalog);
    setting
        .store
        .run_blocking(move |r| {
            r.follow(ada, catalog)?;
            r.mark_episodes(ada, catalog, &[(1, 1)], true)
        })
        .unwrap();
    let background = Background::start(Setup {
        store: setting.store.clone(),
        providers: setting.providers.clone(),
        notifier: setting.notifier.clone(),
        http: Arc::new(Http::new(None).unwrap()),
        config: setting.config.clone(),
        device: setting.device.clone(),
        profile: Some(ada),
        battery: || Some(false),
        fullscreen: || FULLSCREEN.load(Ordering::SeqCst),
    });
    let status = |fullscreen| {
        let shown = setting.store.run_blocking(move |r| {
            shows(
                r,
                ada,
                &DeviceSettings::default(),
                true,
                fullscreen,
                now_ms(),
            )
        });
        shown.unwrap().remove(0).readiness
    };
    until("a source while an app is fullscreen", || {
        setting.searches() == 1 && setting.plan().is_some()
    });
    quiet("nothing is fetched while an app is fullscreen", || {
        matches!(setting.plan(), Some((PlanState::Waiting, 0))) && setting.arrived() == 0
    });
    assert!(background.held_by_fullscreen());
    let why = Readiness::Waiting("an app is fullscreen".into());
    assert_eq!(status(background.held_by_fullscreen()), why);
    // Part of it being here does not hide why the rest waits.
    let (hash, _, file) = setting.torrent_of(setting.second().unwrap());
    setting
        .store
        .run_blocking(move |r| r.set_plan_state(&hash, file, PlanState::Waiting, 9, 0, None))
        .unwrap();
    assert_eq!(status(true), why);
    assert!(matches!(
        status(false),
        Readiness::Preparing { done: 9, .. }
    ));

    // The app is gone, and nothing but time tells the coordinator.
    FULLSCREEN.store(false, Ordering::SeqCst);
    until("some of it to arrive", || setting.arrived() >= 4 << 20);
    assert!(!background.held_by_fullscreen());
    FULLSCREEN.store(true, Ordering::SeqCst);
    until("the preparation to stop", || {
        background.held_by_fullscreen() && background.shared.gate.lock().unwrap().transfer.is_none()
    });
    let held = setting.arrived();
    assert!(held < (MIB as u64) << 20, "stopped part way");
    quiet("nothing more is fetched", || setting.arrived() == held);

    FULLSCREEN.store(false, Ordering::SeqCst);
    background.send(Command::Wake);
    until("the rest of it", || {
        let here = setting.arrived();
        assert!(here >= held, "{here} of {held} left");
        here == (MIB as u64) << 20
    });
    block_on(background.stop());
}

/// A search that reads the starts of sources reads no more once an app is
/// fullscreen, and the other checks go on.
#[test]
fn a_fullscreen_app_stops_a_search_from_reading() {
    static FULLSCREEN: AtomicBool = AtomicBool::new(false);
    let mut setting = setting(false, None);
    setting.device.pause_on_fullscreen = true;
    let background = Background::start(Setup {
        store: setting.store.clone(),
        providers: setting.providers.clone(),
        notifier: setting.notifier.clone(),
        http: Arc::new(Http::new(None).unwrap()),
        config: setting.config.clone(),
        device: setting.device.clone(),
        profile: Some(setting.ada),
        battery: || Some(false),
        fullscreen: || FULLSCREEN.load(Ordering::SeqCst),
    });
    let checks = torflix_torrent::Cancel::new();
    // The first plan holds the cache still for a moment.
    let mut reading = None;
    until("the transfers to be free", || {
        reading = background.shared.measure(&checks);
        reading.is_some()
    });
    let reading = reading.unwrap();
    FULLSCREEN.store(true, Ordering::SeqCst);
    background.send(Command::Wake);
    until("the reading to stop", || reading.cancel.is_cancelled());
    assert!(!checks.is_cancelled());
    drop(reading);
    block_on(background.stop());
}
