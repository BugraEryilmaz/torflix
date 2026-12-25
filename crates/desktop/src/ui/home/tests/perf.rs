//! How long the interface and its database take with a large library. It
//! prints times and checks nothing, so it runs only when asked:
//!
//! `cargo test --release -p torflix-desktop perf:: -- --ignored --nocapture`
//!
//! `TORFLIX_PERF_DATA` names a folder to keep the library and its posters
//! in, for runs of the whole app on it, and `TORFLIX_PERF_VIDEO` a video
//! that is first in its Continue Watching, or several with `;` between
//! them. `TORFLIX_PERF_TORRENT` names a `.torrent` whose video is the next
//! episode of a series Ada follows, and comes after those. See
//! `docs/performance.md`.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{TestAppContext, VisualTestContext, px, size};
use torflix_core::catalog::{CatalogEpisode, Credit, ExternalId, TitleKind, ids};
use torflix_core::policy::release::{Confidence, Locator};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_core::{ProfileId, WorkId};
use torflix_store::{
    Because, Card, CatalogLink, Db, Imported, Mark, Picked, Repo, Store, TitleRef, What, now_ms,
};

use super::journey::series;
use super::*;
use crate::recommend;

const SERIES: usize = 300;
const FOLLOWED: usize = 100;
const SEASONS: u32 = 6;
const EPISODES: u32 = 10;
const FILMS: usize = 2000;
const DAY: i64 = 86_400_000;
/// Series of 75 episodes. The store keeps 657 of them in memory once read:
/// the first are fewer, the others far more, so that what each further one
/// costs can be told.
const MANY: [usize; 4] = [500, 1500, 2500, 3500];

fn poster(n: usize) -> Option<String> {
    Some(format!("/perf{n}.jpg"))
}

/// Ada with 2,000 films, 300 series of 60 episodes, 100 of them followed,
/// a watchlist, favorites, ratings and full shelves of suggestions.
fn fill(r: &Repo) -> anyhow::Result<ProfileId> {
    let now = now_ms();
    let ada = r.create_profile("Ada")?.id;
    let mut settings = r.profile_settings(ada)?;
    settings.started = true;
    r.save_profile_settings(ada, &settings)?;
    let mut device = r.device_settings()?;
    device.archive_search = false;
    device.peertube_hosts.clear();
    device.torrents_allowed = true;
    r.save_device_settings(&device)?;
    let credits: Vec<Credit> = (0..15)
        .map(|i| Credit {
            name: format!("Person {i}"),
            role: if i == 0 { "Director" } else { "Someone" }.into(),
            cast: i > 0,
        })
        .collect();
    let play = |work, position_ms| -> anyhow::Result<()> {
        let revision = r.progress(ada, work)?.revision;
        let checkpoint = Checkpoint {
            position_ms,
            duration_ms: Some(3_000_000),
            completed: position_ms > 2_900_000,
            reason: Reason::Pause,
        };
        r.checkpoint(ada, work, revision, &checkpoint)?;
        Ok(())
    };
    for i in 0..SERIES {
        let mut title = series(&format!("Series {i:03}"), &(10_000 + i).to_string());
        title.poster = poster(i);
        title.credits = credits.clone();
        let episodes: Vec<CatalogEpisode> = (1..=SEASONS)
            .flat_map(|season| (1..=EPISODES).map(move |number| (season, number)))
            .map(|(season, number)| CatalogEpisode {
                season,
                number: Some(number),
                name: format!("Episode {number}"),
                date: Some(format!("{}-{number:02}-01", 2015 + season)),
                stamp_ms: None,
                special: false,
                providers: vec!["tmdb".into()],
                conflict: None,
                released: None,
            })
            .collect();
        let id = r.save_catalog(&title, &episodes)?;
        let watched: Vec<_> = episodes
            .iter()
            .take(10 + i % 45)
            .map(|e| (e.season, e.number.unwrap()))
            .collect();
        r.mark_episodes(ada, id, &watched, true)?;
        if i < FOLLOWED {
            r.follow(ada, id)?;
        }
        // Some of its episodes are saved, and one was left half way.
        for (n, episode) in episodes.iter().skip(watched.len()).take(4).enumerate() {
            let path = format!(
                "/series/{i}/{}x{}.mkv",
                episode.season,
                episode.number.unwrap()
            );
            let work = r.add_local_file(Path::new(&path), 1)?.id;
            let link = CatalogLink {
                id,
                episode: Some((episode.season, episode.number.unwrap())),
            };
            r.link_work(work, &link, &format!("Series {i:03} · {}", episode.name))?;
            if n == 0 && i % 3 == 0 {
                play(work, 900_000)?;
            }
        }
    }
    for i in 0..FILMS {
        let work = r
            .add_local_file(Path::new(&format!("/films/Film {i:04}.mkv")), 1)?
            .id;
        // One in four was never matched.
        if i % 4 > 0 {
            let mut title = film();
            title.name = format!("Film {i:04}");
            title.poster = poster(SERIES + i);
            title.credits = credits.clone();
            title.ids = vec![ExternalId {
                provider: ids::TMDB_MOVIE.into(),
                value: (20_000 + i).to_string(),
            }];
            let id = r.save_catalog(&title, &[])?;
            r.link_work(work, &CatalogLink { id, episode: None }, &title.name)?;
        }
        match i % 5 {
            0 | 1 => play(work, 2_990_000)?,
            2 => play(work, 600_000)?,
            _ => {}
        }
    }
    let title = |i: usize| TitleRef {
        kind: if i.is_multiple_of(2) {
            TitleKind::Movie
        } else {
            TitleKind::Series
        },
        tmdb_id: 50_000 + i as u64,
        name: format!("Suggestion {i}"),
        year: Some(2000 + (i % 25) as i32),
        overview: "People meet, things happen, and not everyone goes home. ".repeat(4),
        poster: poster(SERIES + FILMS + i),
        genres: vec!["Drama".into(), "Mystery".into()],
    };
    for i in 0..1200 {
        r.save_card(&Card {
            title: title(i),
            makers: vec!["Someone".into()],
            cast: (0..8).map(|n| format!("Person {n}")).collect(),
            language: "en".into(),
            released: Some("2020-01-01".into()),
        })?;
        r.set_mark(
            ada,
            &Mark {
                key: (TitleKind::Movie, 90_000 + i as u64),
                episode: None,
                what: if i % 3 == 0 { What::Seen } else { What::Rating },
                value: 1 + (i % 10) as u32,
                at_ms: now - i as i64 * DAY,
                name: Some(format!("Elsewhere {i}")),
                year: Some(1990),
            },
        )?;
    }
    for i in 0..150 {
        r.set_feedback(ada, &title(i), Some(true), None)?;
        r.set_watchlist(ada, &title(200 + i), true)?;
    }
    for (n, (shelf, _)) in recommend::SHELVES.iter().enumerate() {
        let picks: Vec<Picked> = (0..100)
            .map(|i| {
                let title = title(400 + n * 100 + i);
                Picked {
                    key: title.key(),
                    name: title.name,
                    year: title.year,
                    because: Because {
                        names: vec!["Series 001".into(), "Film 0002".into()],
                        ..Default::default()
                    },
                }
            })
            .collect();
        r.save_picks(ada, shelf, &picks)?;
        r.name_shelf(ada, shelf, Some("More like it"))?;
    }
    Ok(ada)
}

/// A picture of its own for every poster there is.
fn paint(folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    for n in 0..SERIES + FILMS + 1200 {
        let (a, b) = (n as u32 * 37 % 256, n as u32 * 91 % 256);
        let picture = image::RgbImage::from_fn(342, 513, |x, y| {
            let edge = (x / 38 + y / 57) % 2 * 40;
            image::Rgb([
                ((x / 3 + a) % 216 + edge) as u8,
                ((y / 3 + b) % 216) as u8,
                edge as u8,
            ])
        });
        picture
            .save(folder.join(format!("w342-perf{n}.jpg")))
            .unwrap();
    }
}

/// `work` is what Ada watched last, at its start.
fn started(r: &Repo, ada: ProfileId, work: WorkId) -> anyhow::Result<()> {
    // Those started in one millisecond are in no order.
    std::thread::sleep(Duration::from_millis(5));
    let revision = r.start_playback(ada, work)?.revision;
    let checkpoint = Checkpoint {
        position_ms: 1_000,
        duration_ms: Some(3_000_000),
        completed: false,
        reason: Reason::Pause,
    };
    r.checkpoint(ada, work, revision, &checkpoint)?;
    let mut settings = r.profile_settings(ada)?;
    settings.volume = 0;
    r.save_profile_settings(ada, &settings)
}

/// The next episode of a followed series is in the torrent `metainfo`, to be
/// prepared as the app runs.
fn arriving(r: &Repo, ada: ProfileId, metainfo: &[u8], folder: &Path) -> anyhow::Result<()> {
    let config = Config {
        peers: vec!["127.0.0.1:9".parse()?],
        cache: Some(folder.join("media")),
        limit: None,
    };
    let torrent = crate::torrents::read(metainfo, &config, &r.device_settings()?)
        .map_err(anyhow::Error::msg)?;
    let file = torflix_core::policy::torrent::default_video(&torrent.files).unwrap();
    let torrent = crate::torrents::chosen(&torrent, file).unwrap();
    let title = series("Arriving", "9999");
    let episode = |number| super::journey::episode(number, "Episode", Some("2020-01-01"), None);
    let id = r.save_catalog(&title, &[episode(1), episode(2)])?;
    r.follow(ada, id)?;
    r.mark_episodes(ada, id, &[(1, 1)], true)?;
    let (Imported::Added(work) | Imported::Existing(work)) =
        r.add_torrent(&torrent, "Arriving", true)?;
    let link = CatalogLink {
        id,
        episode: Some((1, 2)),
    };
    r.link_work(work.id, &link, "Arriving · Episode 2")?;
    started(r, ada, work.id)?;
    let mut settings = r.profile_settings(ada)?;
    settings.prepare = true;
    r.save_profile_settings(ada, &settings)?;
    let mut device = r.device_settings()?;
    device.free_space_floor_mib = 0;
    r.save_device_settings(&device)
}

/// Prints the quickest, the median and the worst of `times`, and returns the
/// quickest: what else the computer does falls on it least.
fn say(what: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    println!(
        "{what:<40} best {:>8.2} ms   median {:>8.2} ms   worst {:>8.2} ms",
        ms(times[0]),
        ms(times[times.len() / 2]),
        ms(times[times.len() - 1])
    );
    times[0]
}

fn timed<T>(what: &str, runs: usize, mut f: impl FnMut() -> T) -> Duration {
    say(
        what,
        (0..runs)
            .map(|_| {
                let from = Instant::now();
                std::hint::black_box(f());
                from.elapsed()
            })
            .collect(),
    )
}

/// The time to build, lay out and paint the whole window.
fn frames(what: &str, cx: &mut VisualTestContext) {
    let times = (0..60)
        .map(|_| {
            cx.update(|window, cx| {
                window.refresh();
                let from = Instant::now();
                window.draw(cx).clear(cx);
                from.elapsed()
            })
        })
        .collect();
    say(what, times);
}

#[gpui::test]
#[ignore = "prints how long things take, and checks nothing"]
fn a_large_library(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let kept = std::env::var_os("TORFLIX_PERF_DATA").map(std::path::PathBuf::from);
    if let Some(kept) = &kept {
        paint(&kept.join("artwork"));
    }
    let file = kept.unwrap_or_else(|| folder.path().into());
    let store = Store::inline(Db::open(&file.join("perf.db")).unwrap());
    let ada = store.run_blocking(fill).unwrap();
    if let Some(torrent) = std::env::var_os("TORFLIX_PERF_TORRENT") {
        let metainfo = std::fs::read(torrent).unwrap();
        let spare = folder.path().to_owned();
        store
            .run_blocking(move |r| arriving(r, ada, &metainfo, &spare))
            .unwrap();
    }
    let videos = std::env::var("TORFLIX_PERF_VIDEO").unwrap_or_default();
    for video in videos.split(';').rev().filter(|v| !v.is_empty()) {
        let (video, size) = (video.to_owned(), std::fs::metadata(video).unwrap().len());
        store
            .run_blocking(move |r| {
                let work = r.add_local_file(Path::new(&video), size)?.id;
                started(r, ada, work)
            })
            .unwrap();
    }
    let read = |what: &str, f: fn(&Repo, ProfileId)| {
        timed(what, 15, || {
            store
                .run_blocking(move |r| {
                    f(r, ada);
                    Ok(())
                })
                .unwrap()
        });
    };
    println!();
    let art = tempfile::tempdir().unwrap();
    let grain =
        |x: u32, y: u32| image::Rgb([(x / 2) as u8, (y / 2) as u8, (x / 9 * 9 + y / 9) as u8]);
    let picture = image::RgbImage::from_fn(342, 513, grain);
    picture.save(art.path().join("w342-a.jpg")).unwrap();
    timed("Poster: read and fitted", 15, || {
        crate::ui::poster::artwork_image(art.path(), "/a.jpg", None, 225, 338).unwrap()
    });
    // The history is kept until something is written: most readings follow
    // a change, and some do not.
    let change = |r: &Repo, p: ProfileId| {
        let mark = Mark {
            key: (TitleKind::Movie, 90_000),
            episode: None,
            what: What::Rating,
            value: 1 + (now_ms() % 10) as u32,
            at_ms: now_ms(),
            name: None,
            year: None,
        };
        r.set_mark(p, &mark).unwrap();
    };
    read("Read: Home, nothing changed", |r, p| {
        drop(load_saved(r, p, false).unwrap())
    });
    timed("Read: Home, after a change", 15, || {
        store
            .run_blocking(move |r| {
                change(r, ada);
                load_saved(r, ada, false)
            })
            .unwrap()
    });
    read("Read: library", |r, p| drop(r.library(p).unwrap()));
    read("Read: catalog titles", |r, _| {
        drop(r.work_titles().unwrap())
    });
    timed("Read: history, after a change", 15, || {
        store
            .run_blocking(move |r| {
                change(r, ada);
                r.history(ada, now_ms())
            })
            .unwrap()
    });
    read("Read: watched episodes of every series", |r, p| {
        for id in r.started_series(p).unwrap() {
            drop(r.watched_episodes(p, id).unwrap());
        }
    });
    read("Read: suggestions", |r, p| {
        for (shelf, _) in recommend::SHELVES {
            for pick in r.picks(p, shelf).unwrap() {
                drop(r.suggested_title(pick.key).unwrap());
            }
        }
    });
    read("Read: followed series", |r, p| {
        let device = r.device_settings().unwrap();
        let shows = crate::background::readiness::shows(r, p, &device, true, false, now_ms());
        drop(shows.unwrap())
    });
    timed("Start: profile and Home", 5, || {
        Start::load(&store, Some("Ada".into())).wait().unwrap()
    });
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1280.), px(860.)));
    cx.run_until_parked();
    let saved = store
        .run_blocking(move |r| load_saved(r, ada, false))
        .unwrap();
    timed("Interface: new Home applied", 15, || {
        shell.update_in(cx, |s, window, cx| s.apply_saved(&saved, None, window, cx));
    });
    frames("Frame: Home", cx);
    shell.update_in(cx, |s, window, cx| {
        let last = s.shelves.len() - 1;
        s.select(last, 1200, window, cx)
    });
    cx.run_until_parked();
    frames("Frame: Home, end of the library", cx);
    type Open = fn(&mut Shell, &mut Window, &mut Context<Shell>);
    let pages: [(&str, Open); 5] = [
        ("Frame: Activity", |s, w, cx| s.show_activity(w, cx)),
        ("Frame: Discover", |s, w, cx| s.show_discover(w, cx)),
        ("Frame: Downloads", |s, w, cx| s.show_downloads(w, cx)),
        ("Frame: Settings", |s, w, cx| s.show_settings(w, cx)),
        ("Frame: series page", |s, w, cx| {
            let open = s.shelves.iter().flat_map(|s| &s.works);
            let mut open = open.filter_map(|w| w.open.clone());
            let open = open.find(|o| o.episode.is_some()).unwrap();
            s.open_card(open, false, w, cx)
        }),
    ];
    for (what, open) in pages {
        shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
        cx.run_until_parked();
        shell.update_in(cx, open);
        cx.run_until_parked();
        frames(what, cx);
    }
    drop(store);
}

/// The pages at their fullest: what a viewer of many years may have on them.
#[gpui::test]
#[ignore = "prints how long things take, and checks nothing"]
fn full_pages(cx: &mut TestAppContext) {
    const EPISODE: &str = "A storm closes the harbour, and somebody who should have left \
                           years ago has to say why. The lamp goes out twice before morning.";
    let (store, ada) = super::journey::ada_store(false);
    let long = store
        .run_blocking(move |r| {
            for i in 0..300 {
                let torrent = torflix_store::NewTorrent {
                    info_hash: format!("{i:040}"),
                    name: format!("Film {i}"),
                    metainfo: vec![1; 64],
                    file: 0,
                    path: format!("Film {i}.mkv"),
                    size: 4 << 20,
                };
                let work = r.add_torrent(&torrent, &torrent.name, false)?.work().id;
                let root = std::env::temp_dir().join("torflix-no-such-root");
                let id = r.start_download(ada, work, &root)?.0.id;
                let paused = torflix_core::policy::download::State::Paused;
                r.set_download_state(id, paused, None)?;
            }
            for i in 0..200 {
                let title = format!("New episode: Series {i}");
                let body = "S1 E2 · Lies aired today.";
                r.notify(ada, &format!("release:{i}:1:2"), "release", &title, body)?;
            }
            let episodes: Vec<_> = (1..=1000)
                .map(|n| super::journey::episode(n, "The Lighthouse", Some("2020-01-01"), None))
                .collect();
            let id = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            Ok(r.catalog(id)?.expect("saved"))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_resize(size(px(1280.), px(860.)));
    println!();
    let page = |what: &str, cx: &mut VisualTestContext| {
        frames(&format!("Frame: {what}"), cx);
        // As the first time, when it is not known how high the rows are.
        let first = (0..20)
            .map(|_| {
                shell.update_in(cx, |s, window, _| {
                    s.downloads.hold = Default::default();
                    s.activity.hold = Default::default();
                    s.discover.title_hold = Default::default();
                    window.refresh();
                });
                let from = Instant::now();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                from.elapsed()
            })
            .collect();
        say("    the first one", first);
    };
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.season_notes = |_, _, _, season| {
            let note = |number| torflix_providers::tmdb::EpisodeNote {
                season,
                number,
                overview: EPISODE.into(),
                runtime: Some(52),
            };
            Ok((1..=1000).map(note).collect())
        };
        s.browse_catalog = |_, _, _, _, _| {
            let hit = |id| torflix_providers::tmdb::Hit {
                id,
                kind: torflix_providers::Kind::Movie,
                name: format!("Night {id}"),
                year: Some(2020),
                overview: EPISODE.into(),
                poster: None,
            };
            Ok((1..=400).map(hit).collect::<Vec<_>>().into())
        };
        s.show_downloads(window, cx)
    });
    cx.run_until_parked();
    page("300 downloads", cx);
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    page("200 notifications", cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_discover(window, cx);
        s.choose_genre(Some("Drama".into()), window, cx)
    });
    cx.run_until_parked();
    page("400 results", cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(long, None, false, window, cx);
        s.select_episode(0, window, cx);
    });
    cx.run_until_parked();
    page("a season of 1000 episodes", cx);
    shell.update_in(cx, |s, window, cx| {
        s.find_sources(window, cx);
        assert!(s.discover.title.as_ref().unwrap().search.is_some());
        let found = (0..200).map(|i| {
            let name = format!(
                "Coastline.S01E01.{}p.WEB.x264-{i}",
                [720, 1080, 2160][i % 3]
            );
            let mut found = super::candidate(&name, 'a', "torznab", i as u32, Confidence::High);
            found.locators = vec![Locator::Magnet(format!("magnet:?xt=urn:btih:{i:040}"))];
            found.size = Some(1_000_000_000 + i as u64 * 10_000_000);
            found
        });
        let results = torflix_providers::search::Event::Results {
            provider: "torznab:Home".into(),
            candidates: found.collect(),
            elapsed: Duration::from_millis(800),
        };
        s.apply_search(results, window, cx);
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.show_all = true;
        cx.notify();
    });
    cx.run_until_parked();
    page("200 sources and 1000 episodes", cx);
}

/// Reading Home where there are more series than stay in memory: what each
/// costs, against a library that stays whole.
#[test]
#[ignore = "prints how long things take, and checks nothing"]
fn more_series_than_are_kept() {
    println!();
    let mut before = None;
    for count in MANY {
        let store = Store::inline(Db::open_in_memory().unwrap());
        let ada = store
            .run_blocking(move |r| {
                let ada = r.create_profile("Ada")?.id;
                for i in 0..count {
                    let title = series(&format!("Series {i:04}"), &(10_000 + i).to_string());
                    let episodes: Vec<_> = (1..=75)
                        .map(|n| super::journey::episode(n, "Episode", Some("2020-01-01"), None))
                        .collect();
                    let id = r.save_catalog(&title, &episodes)?;
                    r.mark_episodes(ada, id, &[(1, 1), (1, 2)], true)?;
                }
                Ok(ada)
            })
            .unwrap();
        let took = timed(&format!("Read: Home, {count} series begun"), 9, || {
            store
                .run_blocking(move |r| load_saved(r, ada, false))
                .unwrap()
        });
        if let Some((fewer, less)) = before.filter(|(fewer, _)| *fewer > MANY[0]) {
            let each = took.saturating_sub(less).as_secs_f64() / (count - fewer) as f64;
            println!("    each one more than {fewer}: {:.0} µs", each * 1e6);
        }
        before = Some((count, took));
    }
}
