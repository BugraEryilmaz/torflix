//! What the viewer is on stays under their hand while answers come in, and
//! what is missing is said wherever it is missing.

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext, px, size};
use torflix_core::policy::release::Confidence;
use torflix_providers::Kind;
use torflix_providers::meta::Found;
use torflix_providers::search::Event as SearchEvent;
use torflix_providers::tmdb::Hit;

use super::journey::*;
use super::motion::{followed, press};
use super::*;

fn settle(store: &Store, cx: &mut VisualTestContext) {
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
}

/// Series did not come. Asking again for the movies brings the movies: All
/// goes on saying what is missing there, until it came.
#[gpui::test]
fn what_is_missing_is_said_under_every_filter(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SERIES: AtomicBool = AtomicBool::new(false);
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    fn hits(ids: std::ops::RangeInclusive<u64>, kind: Kind) -> Vec<Hit> {
        ids.map(|id| Hit {
            id,
            kind,
            name: format!("Night {id}"),
            year: None,
            overview: String::new(),
            poster: None,
        })
        .collect()
    }
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, page| {
            let came = SERIES.load(Ordering::SeqCst);
            Ok(match (kind, page) {
                (None | Some(Kind::Movie), 1) if !came => Found {
                    hits: hits(1..=20, Kind::Movie),
                    missing: match kind {
                        None => vec![Kind::Series],
                        _ => Vec::new(),
                    },
                },
                (Some(Kind::Series), 1) if !came => Found {
                    hits: Vec::new(),
                    missing: vec![Kind::Series],
                },
                (Some(Kind::Series), 1) => hits(101..=103, Kind::Series).into(),
                (None, 1) => hits(1..=17, Kind::Movie)
                    .into_iter()
                    .chain(hits(101..=103, Kind::Series))
                    .collect::<Vec<_>>()
                    .into(),
                (Some(Kind::Movie), 2) => hits(21..=25, Kind::Movie).into(),
                _ => Found::default(),
            })
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.run_until_parked();
    let said = |cx: &mut VisualTestContext| cx.debug_bounds("browse-partial").is_some();
    assert!(said(cx), "series are missing from All");
    super::click(cx, "filter-movies");
    assert!(!said(cx), "nothing is missing from the movies");
    shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
    cx.run_until_parked();
    assert!(!said(cx));
    super::click(cx, "filter-all");
    assert!(said(cx), "All still lacks its series");
    super::click(cx, "filter-series");
    let tree = a11y_of(cx);
    assert!(tree.contains("did not load"), "{tree}");
    super::click(cx, "filter-all");
    SERIES.store(true, Ordering::SeqCst);
    super::click(cx, "browse-again");
    cx.run_until_parked();
    assert!(!said(cx), "they came");
    shell.read_with(cx, |s, _| {
        assert!(s.discover.hits.iter().any(|h| h.kind == Kind::Series));
    });
}

fn a11y_of(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    a11y(cx)
}

/// One provider's releases of the first episode: name, hash and seeders.
fn answer(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    provider: &str,
    releases: &[(&str, char, u32)],
) {
    let candidates = releases
        .iter()
        .map(|(name, hash, seeders)| candidate(name, *hash, "torznab", *seeders, Confidence::High))
        .collect();
    shell.update_in(cx, |s, window, cx| {
        s.apply_search(
            SearchEvent::Results {
                provider: provider.into(),
                candidates,
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
}

/// Better sources come in above the one the keys are on, in the player's
/// panel: the keys stay on it, even past the end of the short list, and
/// Enter takes that one.
#[gpui::test]
fn late_sources_leave_the_keys_on_the_one_chosen(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update(cx, |s, _| {
        let session = s.session.as_mut().unwrap();
        session.switcher.origin = Some(crate::sources::Origin::Torrent {
            info_hash: "9".repeat(40),
            metainfo: std::sync::Arc::new(vec![b'a'; 32]),
            file: 0,
        });
        session.state.time = Some(600.);
        session.state.duration = Some(1500.);
    });
    press(cx, "o");
    super::click(cx, "find-sources");
    settle(&store, cx);
    answer(
        &shell,
        cx,
        "torznab:Home",
        &[
            ("Coastline.S01E01.720p.WEB", '1', 30),
            ("Coastline.S01E01.480p.WEB", '2', 20),
        ],
    );
    press(cx, "end");
    let keyed = |cx: &mut VisualTestContext| followed(cx);
    assert!(keyed(cx).contains("S01E01.480p"), "{}", keyed(cx));
    let better: Vec<(String, char)> = "34567abc"
        .chars()
        .map(|c| (format!("Coastline.S01E01.1080p.WEB.{c}"), c))
        .collect();
    let better: Vec<_> = better.iter().map(|(n, c)| (n.as_str(), *c, 90)).collect();
    answer(&shell, cx, "torznab:Away", &better);
    assert!(keyed(cx).contains("S01E01.480p"), "{}", keyed(cx));
    // One pasted by hand joins the front of what was found.
    shell.update_in(cx, |s, window, cx| {
        s.discover.manual.text = format!("magnet:?xt=urn:btih:{}", "d".repeat(40));
        s.add_manual(window, cx);
    });
    cx.run_until_parked();
    assert!(keyed(cx).contains("S01E01.480p"), "{}", keyed(cx));
    // Taken, but not asked for: an answer from a real thread ends the run.
    shell.update(cx, |s, _| s.discover.mute_sources = true);
    press(cx, "enter");
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let taken = search.adding.as_ref().map(|(c, ..)| c.name.as_str());
        assert_eq!(taken, Some("Coastline.S01E01.480p.WEB"));
    });
}

/// The same on the list of the opening screen.
#[gpui::test]
fn late_sources_leave_the_opening_list_alone(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[episode(1, "Pilot", Some("2020-01-01"), None)],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let (_answer, events) = async_channel::unbounded();
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = true;
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        s.discover.mute_sources = true;
        s.show_title(saved, None, false, window, cx);
        s.play_title(window, cx);
    });
    for _ in 0..16 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    super::click(cx, "handoff-sources");
    answer(
        &shell,
        cx,
        "torznab:Home",
        &[
            ("Coastline.S01E01.720p.WEB", '1', 30),
            ("Coastline.S01E01.480p.WEB", '2', 20),
        ],
    );
    press(cx, "end");
    assert!(followed(cx).contains("S01E01.480p"), "{}", followed(cx));
    let better: Vec<(String, char)> = "34567abc"
        .chars()
        .map(|c| (format!("Coastline.S01E01.1080p.WEB.{c}"), c))
        .collect();
    let better: Vec<_> = better.iter().map(|(n, c)| (n.as_str(), *c, 90)).collect();
    answer(&shell, cx, "torznab:Away", &better);
    assert!(followed(cx).contains("S01E01.480p"), "{}", followed(cx));
}

/// Sources opened while a title is still opening leave Stop where it was:
/// they stand beside it, or under it in a narrow window.
#[gpui::test]
fn a_panel_leaves_stop_in_its_place_while_opening(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    for (width, height) in [(1280., 820.), (900., 640.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert!(s.opening()));
        let stop = cx.debug_bounds("opening-stop").expect("Stop");
        shell.update_in(cx, |s, window, cx| {
            s.toggle_panel(crate::ui::controls::Panel::Sources, window, cx)
        });
        settle(&store, cx);
        assert_eq!(cx.debug_bounds("opening-stop"), Some(stop), "at {width}");
        let panel = cx.debug_bounds("panel-layer").expect("the panel");
        // Beside the card where there is room, under its Stop where not.
        match width > 1000. {
            true => assert!(panel.left() > stop.right() + px(200.), "{panel:?}"),
            false => assert!(panel.top() >= stop.bottom(), "{panel:?} {stop:?}"),
        }
        let seek = cx.debug_bounds("seek").expect("the bar");
        assert!(panel.bottom() <= seek.top(), "{panel:?} {seek:?}");
        let find = cx.debug_bounds("find-sources").expect("the way on");
        // In the smallest window the list scrolls; its start is in sight.
        let end = if height > 700. {
            find.bottom()
        } else {
            find.top()
        };
        assert!(end <= panel.bottom(), "{find:?} {panel:?}");
        shell.update_in(cx, |s, window, cx| {
            s.toggle_panel(crate::ui::controls::Panel::Sources, window, cx)
        });
        cx.run_until_parked();
    }
}

/// A reader follows the arrows through the files of a torrent.
#[gpui::test]
fn a_reader_follows_the_choice_of_a_file(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        s.discover.focus.focus(window, cx);
        let files = [
            ("A.Film.2021.mkv", 900_000_000),
            ("Another.Film.2021.mkv", 900_000_000),
        ];
        s.resolved_candidate(0, metainfo('a', &files), window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    assert!(followed(cx).contains("A.Film.2021"), "{}", followed(cx));
    press(cx, "down");
    assert!(
        followed(cx).contains("Another.Film.2021"),
        "{}",
        followed(cx)
    );
}

/// More profiles than fit are reached with the arrows and the wheel.
#[gpui::test]
fn every_profile_is_in_reach(cx: &mut TestAppContext) {
    let store = memory_store();
    store
        .run_blocking(|r| {
            for i in 1..=14 {
                r.create_profile(&format!("Viewer {i}"))?;
            }
            Ok(())
        })
        .unwrap();
    let (_shell, cx) = open_store(cx, store, 0, None);
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(640.), px(480.)));
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext, name: &'static str| {
        let tile = cx.debug_bounds(name).expect(name);
        tile.top() >= px(0.) && tile.bottom() <= px(480.)
    };
    assert!(shown(cx, "profile-tile-0"), "it starts at the first");
    assert!(!shown(cx, "profile-tile-14"));
    for _ in 0..14 {
        press(cx, "right");
    }
    for _ in 0..30 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
    }
    assert!(followed(cx).contains("Add profile"), "{}", followed(cx));
    assert!(shown(cx, "profile-tile-14"));
}

/// Asking for the steps to an indexer shows them from the first one.
#[gpui::test]
fn the_steps_to_an_indexer_start_in_sight(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    for text_size in [100, 175] {
        cx.simulate_resize(size(px(900.), px(640.)));
        shell.update_in(cx, |s, window, cx| {
            s.settings.text_size = text_size;
            s.settings_page.unfolded.clear();
            s.show_settings(window, cx);
            s.choose_category(crate::ui::settings::Category::Sources, cx);
        });
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| s.add_an_indexer(window, cx));
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        let step = cx.debug_bounds("indexer-step-1").expect("the first step");
        assert!(
            step.top() >= px(0.) && step.bottom() <= px(640.),
            "{step:?} at {text_size}"
        );
    }
}

/// Two copies of a title that read alike are told apart by their files.
#[gpui::test]
fn downloads_that_read_alike_say_their_files(cx: &mut TestAppContext) {
    use torflix_store::NewTorrent;
    let root = tempfile::tempdir().unwrap();
    let (store, ada, _, _) = two_profiles(None);
    let path = root.path().to_owned();
    store
        .run_blocking(move |r| {
            for (hash, group) in [('c', "ONE"), ('d', "TWO")] {
                let file = format!("Harbour.2020.1080p.WEB.x264-{group}.mkv");
                let torrent = NewTorrent {
                    info_hash: hash.to_string().repeat(40),
                    name: "Harbour".into(),
                    metainfo: vec![1; 64],
                    file: 0,
                    path: file,
                    size: 400_000_000,
                };
                let work = r.add_torrent(&torrent, "Harbour", false)?.work().clone();
                r.start_download(ada, work.id, &path)?;
            }
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    settle(&store, cx);
    let tree = a11y(cx);
    for group in ["ONE", "TWO"] {
        assert!(tree.contains(&format!("x264-{group}")), "{tree}");
    }
}

/// A title cut short under its poster is whole on the card with the keys.
#[gpui::test]
fn a_cut_title_is_whole_on_the_card_with_the_keys(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let long = "The Bastard Son and the Devil Himself, Told Once More";
    let answers = |name: &str, cx: &mut VisualTestContext| {
        let hit = Hit {
            id: 1,
            kind: Kind::Movie,
            name: name.into(),
            year: None,
            overview: String::new(),
            poster: None,
        };
        shell.update_in(cx, |s, window, cx| {
            s.show_discover(window, cx);
            s.titles_found(s.discover.generation, Ok(vec![hit]), window, cx);
        });
        cx.run_until_parked();
        cx.debug_bounds("card-full-0")
    };
    assert!(answers("Dune", cx).is_none(), "nothing is cut");
    let whole = answers(long, cx).expect("the whole title");
    assert!(whole.size.height > px(70.), "over several lines: {whole:?}");
}
