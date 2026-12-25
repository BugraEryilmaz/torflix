//! What the viewer has stays theirs: answers that came are kept when others
//! fail, a control never comes to mean something else under the keys, and
//! the screen they watch on is theirs until they give it back.

use std::time::Duration;

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, TestAppContext};
use gpui::{VisualTestContext, point, px};
use torflix_core::policy::follow::Readiness;
use torflix_core::policy::watch::End;
use torflix_providers::Kind;
use torflix_providers::meta::Found;
use torflix_providers::tmdb::Hit;

use super::journey::*;
use super::motion::press;
use super::*;

fn hit(id: u64, kind: Kind) -> Hit {
    Hit {
        id,
        kind,
        name: format!("Night {id}"),
        year: None,
        overview: String::new(),
        poster: None,
    }
}

/// The series' list of a search did not come: what came is shown, it is
/// said that some did not, and asking again fills it in, with a filter on
/// too.
#[gpui::test]
fn part_of_a_search_is_kept_and_the_rest_asked_again(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, page| {
            // A realistic page: mostly films, and few series among them.
            let films = |ids: std::ops::RangeInclusive<u64>| ids.map(|id| hit(id, Kind::Movie));
            let shows = |ids: std::ops::RangeInclusive<u64>| ids.map(|id| hit(id, Kind::Series));
            Ok(match (kind, page, ASKED.fetch_add(1, Ordering::SeqCst)) {
                (None, 1, _) => Found {
                    hits: films(1..=17).chain(shows(1..=3)).collect(),
                    missing: vec![Kind::Series],
                },
                // Asked again for series alone: still none, then all.
                (Some(Kind::Series), 1, 1) => Found {
                    hits: shows(1..=3).collect(),
                    missing: vec![Kind::Series],
                },
                (Some(Kind::Series), 1, _) => shows(1..=20).collect::<Vec<_>>().into(),
                (Some(Kind::Series), 2, _) => shows(21..=22).collect::<Vec<_>>().into(),
                _ => Found::default(),
            })
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.hits.len());
    assert_eq!(shown(cx), 20, "what came is there");
    super::click(cx, "filter-series");
    assert_eq!(shown(cx), 3);
    assert!(a11y(cx).contains("Some series did not load."));
    let more = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
        cx.run_until_parked();
        shown(cx)
    };
    assert_eq!(more(cx), 3, "still missing, and said, once a press");
    assert!(a11y(cx).contains("Some series did not load."));
    assert_eq!(more(cx), 20);
    assert!(!a11y(cx).contains("Some series did not load."));
    assert_eq!(more(cx), 22);
    more(cx);
    assert!(cx.debug_bounds("browse-ended").is_some());
}

/// A late answer moves the results about: the first one keeps the keys that
/// are on it, an open menu goes on being about its title, and one whose
/// title is gone closes and gives the keys back.
#[gpui::test]
fn a_late_answer_leaves_the_results_menu_and_keys(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let answers = |ids: &[u64], cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let found = ids.iter().map(|id| hit(*id, Kind::Movie)).collect();
            s.titles_found(s.discover.generation, Ok(found), window, cx);
        });
        cx.run_until_parked();
    };
    shell.update_in(cx, |s, window, cx| s.show_discover(window, cx));
    // The keys are in the field: the best match stays the first.
    answers(&[1, 2], cx);
    answers(&[3, 1], cx);
    shell.read_with(cx, |s, _| assert_eq!(s.discover.selected, 0));
    // On the first result: they stay on it.
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    answers(&[1, 3], cx);
    shell.read_with(cx, |s, _| assert_eq!(s.discover.selected, 1));
    let about = shell.update_in(cx, |s, window, cx| {
        s.result_menu(1, point(px(60.), px(300.)), window, cx);
        s.menu.as_ref().unwrap().result()
    });
    answers(&[3, 1], cx);
    shell.read_with(cx, |s, _| {
        let menu = s.menu.as_ref().expect("still open");
        assert_eq!(menu.result(), about);
        assert_eq!(s.result_identity(0), about, "at its new place");
        assert!(menu.items.iter().all(|i| !matches!(
            i.command,
            crate::ui::menu::Command::PlayResult(at, _)
                | crate::ui::menu::Command::OpenResult(at, _) if at != 0
        )));
    });
    answers(&[7], cx);
    shell.update_in(cx, |s, window, _| {
        assert!(s.menu.is_none());
        assert!(s.discover.focus.is_focused(window), "the keys are back");
    });
}

/// The keys are on an episode's Play in Activity when the series moves on to
/// the next one: Enter does not play that instead.
#[gpui::test]
fn activity_never_plays_another_episode_than_the_keys_were_on(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.notify(
                ada,
                &format!("release:{}:1:1", coastline),
                "release",
                "New episode: Coastline S1 E1",
                "Pilot",
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            store.run_blocking(|_| Ok(())).unwrap();
            cx.run_until_parked();
        }
    };
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(cx);
    // Read, so that its row is listed again below.
    shell.update(cx, |s, cx| {
        s.activity
            .notifications
            .iter_mut()
            .for_each(|n| n.read = true);
        s.activity.shows[0].next = Some((1, 1));
        s.activity.shows[0].episode = "Pilot".into();
        s.activity.shows[0].work = Some(first);
        s.activity.shows[0].readiness = Readiness::Ready {
            seconds: 180,
            whole: false,
        };
        cx.notify();
    });
    let reach = |label: &str, cx: &mut VisualTestContext| {
        for _ in 0..30 {
            if focused_label(cx) == label {
                return;
            }
            press(cx, "tab");
        }
        panic!("{label} is not reached: {}", a11y(cx));
    };
    reach("Play Coastline · S1 E1 · Pilot", cx);
    shell.update(cx, |s, cx| {
        s.activity.shows[0].next = Some((1, 2));
        s.activity.shows[0].episode = "Lies".into();
        s.activity.shows[0].work = Some(second);
        cx.notify();
    });
    cx.run_until_parked();
    press(cx, "enter");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None, "nothing it did not say");
    shell.update_in(cx, |s, window, _| {
        assert_eq!(s.page, Page::Activity);
        assert!(s.activity.focus.is_focused(window), "the page has the keys");
    });
    // Its news says how things are now, and leads to the episode's page.
    assert!(a11y(cx).contains("Now: You are at S1 E2"), "{}", a11y(cx));
    super::click(cx, "notification-row-0");
    settle(cx);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    assert_eq!(playing(&shell, cx), None);
}

/// Save pressed again with another token: an answer to the first neither
/// ends the wait for the second nor says anything of it.
#[gpui::test]
fn only_the_last_token_check_counts(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.check_token = |_, _| Ok(());
        s.connect_catalog(window, cx);
        s.settings_page.tmdb.text = "first-token".into();
    });
    cx.simulate_keystrokes("enter");
    shell.update(cx, |s, _| s.settings_page.tmdb.text = "second-token".into());
    cx.simulate_keystrokes("enter");
    for _ in 0..200 {
        let on = cx.executor().tick();
        shell.read_with(cx, |s, _| {
            let page = &s.settings_page;
            assert!(
                page.key_checking || page.key_status.starts_with("Connected"),
                "{}",
                page.key_status
            );
        });
        if !on {
            break;
        }
    }
    shell.read_with(cx, |s, _| {
        assert!(!s.settings_page.key_checking);
        assert_eq!(
            s.credentials.get(crate::ui::settings::TMDB).as_deref(),
            Some("second-token")
        );
    });
}

/// A length and a position that stands still are no picture: the opening
/// card stays until the player says its first frame is out.
#[gpui::test]
fn a_position_that_stands_still_is_still_opening(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    cx.simulate_accessibility_activation();
    play_work(&shell, cx, first);
    let sample = |clock: f64, presented: bool, paused: bool, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let state = Snapshot {
                clock,
                time: Some(30.),
                duration: Some(600.),
                loaded: true,
                presented,
                paused,
                ..Default::default()
            };
            s.handle(Event::Snapshot(Box::new(state)), window, cx)
        });
        cx.run_until_parked();
        cx.debug_bounds("player-opening").is_some()
    };
    for second in 1..=4 {
        assert!(sample(f64::from(second), false, false, cx), "{second}");
    }
    // From the top bar meanwhile: it opens, and does not play.
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    cx.run_until_parked();
    assert!(a11y(cx).contains("\"Opening Coastline"), "{}", a11y(cx));
    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    assert!(!sample(5., true, false, cx), "its first frame is out");
    let _ = sample(6., true, true, cx);
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    cx.run_until_parked();
    assert!(a11y(cx).contains("\"Paused: Coastline"), "{}", a11y(cx));
}

/// What plays behind another page is stopped from there with one press.
#[gpui::test]
fn the_top_bar_stops_what_plays(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 5.);
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    cx.run_until_parked();
    let _ = sent.try_iter().count();
    super::click(cx, "now-stop");
    assert!(sent.try_iter().any(|a| a == Action::Quit));
    end(&shell, cx, End::Stopped);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    assert!(cx.debug_bounds("now-stop").is_none());
}

/// The credits are watched to their end in fullscreen: the next episode is
/// offered there. Enter goes on, still in fullscreen; Escape gives it back.
#[gpui::test]
fn the_end_of_the_credits_keeps_the_screen(cx: &mut TestAppContext) {
    for on in [true, false] {
        let (store, first, second) = two_episodes();
        let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        let _sent = fake_player(&shell, cx);
        cx.simulate_accessibility_activation();
        play_work(&shell, cx, first);
        cx.update(|window, _| window.toggle_fullscreen());
        let mut clock = 0.;
        play_through(&shell, cx, &mut clock, 0., 562.);
        super::click(cx, "credits-stay");
        play_through(&shell, cx, &mut clock, 562.5, 600.);
        end(&shell, cx, End::Natural);
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.is_fullscreen()));
        let tree = a11y(cx);
        assert!(tree.contains("Go on to the next one?"), "{tree}");
        assert!(tree.contains("S1 E2 · Lies"), "{tree}");
        assert!(cx.debug_bounds("next-play").is_some());
        // The system's own controls answer it too.
        shell.read_with(cx, |s, _| {
            let now = s.now_playing().expect("still shown");
            assert!(now.asks && now.next && now.paused && !now.opening);
        });
        press(cx, if on { "enter" } else { "escape" });
        for _ in 0..3 {
            store.run_blocking(|_| Ok(())).unwrap();
            cx.run_until_parked();
        }
        assert_eq!(cx.update(|window, _| window.is_fullscreen()), on);
        assert_eq!(playing(&shell, cx), on.then_some(second));
        if !on {
            shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
        }
    }
}

/// A finished download plays its own file, whichever source its title was
/// given since.
#[gpui::test]
fn a_download_plays_its_own_file(_: &mut TestAppContext) {
    use crate::ui::library::Source;
    use torflix_store::{NewSource, NewTorrent};
    let (store, ada) = ada_store(false);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let torrent = |hash: char| NewTorrent {
        info_hash: hash.to_string().repeat(40),
        name: "Harbour".into(),
        metainfo: vec![1; 64],
        file: 0,
        path: "Harbour.mkv".into(),
        size: 4 << 20,
    };
    let (first, second) = (torrent('c'), torrent('d'));
    let (work, video) = store
        .run_blocking(move |r| {
            let work = r.add_torrent(&first, "Harbour", false)?.work().id;
            let (download, _) = r.start_download(ada, work, &path)?;
            let video = r.complete_download(download.id, &[])?.video();
            // Its title plays from another torrent now.
            let other = NewSource {
                torrent: second,
                quality: "1080p".into(),
                height: Some(1080),
                hdr: None,
                edition: None,
                provenance: "[]".into(),
                verified: None,
            };
            r.add_source(work, &other)?;
            r.use_source(work, &"d".repeat(40), 0)?;
            Ok((work, video))
        })
        .unwrap();
    std::fs::create_dir_all(video.parent().unwrap()).unwrap();
    std::fs::File::create(&video)
        .unwrap()
        .set_len(4 << 20)
        .unwrap();
    let plays = |hash: char| {
        let source = Source::Torrent {
            info_hash: hash.to_string().repeat(40),
            file: 0,
        };
        let cache = root.path().join("subtitles");
        crate::ui::playback::prepare(&store, Some((ada, work)), source, &cache, &|_| {}).1
    };
    assert_eq!(plays('c'), Source::File(video), "the row's own file");
    assert!(matches!(plays('d'), Source::Torrent { .. }), "from Home");
}

/// The menu of a card is opened with the dots on it as well.
#[gpui::test]
fn a_cards_dots_open_its_menu(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    assert!(a11y(cx).contains("\"More for Coastline"), "{}", a11y(cx));
    // Offered to a screen reader as something to press.
    let tree = a11y(cx);
    let dots = &tree[..tree.find("More for Coastline").unwrap()];
    let dots = &dots[dots.rfind("accesskit_id").unwrap()..];
    assert!(dots.contains("Click"), "{dots}");
    super::click(cx, "card-more-0");
    shell.read_with(cx, |s, _| {
        assert!(s.menu.is_some());
        assert_eq!(s.page, Page::Home, "the card itself is not pressed");
    });
}

/// A title typed before there was a token is searched for once there is one.
#[gpui::test]
fn what_was_typed_is_searched_once_tmdb_is_connected(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.search_catalog = |_, _, query, _, _| {
            assert_eq!(query, "night");
            Ok(vec![hit(1, Kind::Movie)].into())
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.show_settings(window, cx);
        s.show_discover(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.discover.hits.len(), 1));
}

/// A torrent chosen before transfers were allowed is kept, not asked for
/// twice.
#[gpui::test]
fn a_torrent_waits_for_the_consent(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let link = "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = false;
        s.show_import(window, cx);
        s.resolve_input(link.into(), window, cx);
        assert_eq!(s.import.waiting.as_deref(), Some(link));
        assert!(s.import.status.contains("this one opens"));
        s.close_import(window, cx);
        assert!(s.import.waiting.is_none(), "given up with the page");
    });
}

/// A button held from elsewhere and moved over a field selects nothing in
/// it; a selection begun in it goes on past its end.
#[gpui::test]
fn a_selection_is_drawn_from_inside_the_field(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| s.show_discover(window, cx));
    cx.simulate_keystrokes("a l p h a");
    let field = cx
        .debug_bounds("field-Search movies and series")
        .expect("the search field");
    let inside = point(field.left() + px(14.), field.center().y);
    let below = point(field.right() + px(40.), field.bottom() + px(60.));
    let down = |at, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        })
    };
    let moved = |at, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseMoveEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        })
    };
    let text =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.query.text.clone());
    moved(below, cx);
    moved(inside, cx);
    cx.simulate_keystrokes("X");
    assert_eq!(text(cx), "alphaX", "nothing was selected");
    down(inside, cx);
    moved(below, cx);
    cx.simulate_keystrokes("Y");
    assert_eq!(text(cx), "Y", "all of it was");
    cx.executor().advance_clock(Duration::from_millis(1));
}
