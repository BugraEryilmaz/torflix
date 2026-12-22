//! Where playback ends is where what comes next is offered, and nothing is
//! said or done over what the viewer asked for since.

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use torflix_core::policy::watch::End;
use torflix_providers::meta::Found;
use torflix_providers::tmdb::Hit;
use torflix_providers::{Failure, Kind};

use super::journey::*;
use super::motion::press;
use super::*;

fn settle(store: &Store, cx: &mut VisualTestContext) {
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
}

/// An episode that ended is followed by the offer of the next on the page
/// it was played from, where Enter takes it and Escape sends it away.
#[gpui::test]
fn the_next_episode_is_offered_on_the_page_it_was_played_from(cx: &mut TestAppContext) {
    for page in [Page::Activity, Page::Downloads, Page::Discover] {
        let (store, first, second) = two_episodes();
        let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_accessibility_activation();
        let _sent = fake_player(&shell, cx);
        let mut clock = 0.;
        for key in ["escape", "enter"] {
            shell.update_in(cx, |s, window, cx| match page {
                Page::Activity => s.show_activity(window, cx),
                Page::Downloads => s.show_downloads(window, cx),
                _ => s.show_discover(window, cx),
            });
            settle(&store, cx);
            play_work(&shell, cx, first);
            play_through(&shell, cx, &mut clock, 0., 562.);
            super::click(cx, "credits-stay");
            play_through(&shell, cx, &mut clock, 562.5, 600.);
            end(&shell, cx, End::Natural);
            settle(&store, cx);
            shell.read_with(cx, |s, _| {
                assert_eq!(s.page, page);
                // The viewer watched the credits: it waits to be chosen.
                assert!(s.autoplay.as_ref().is_some_and(|c| c.until.is_none()));
            });
            assert!(cx.debug_bounds("autoplay-now").is_some(), "on {page:?}");
            let tree = a11y(cx);
            assert!(tree.contains("Coastline · S1 E2 · Lies"), "{tree}");
            // On Discover Enter is the result's, and the offer says so.
            if page == Page::Discover {
                assert!(!tree.contains("Lies. Enter:"), "{tree}");
            }
            if page == Page::Discover && key == "enter" {
                super::click(cx, "autoplay-now");
            } else {
                press(cx, key);
            }
            settle(&store, cx);
            match key {
                "escape" => {
                    shell.read_with(cx, |s, _| {
                        assert_eq!(s.page, page, "Escape only sends the offer away");
                        assert!(s.autoplay.is_none());
                    });
                    assert!(cx.debug_bounds("autoplay-now").is_none());
                    assert_eq!(playing(&shell, cx), None);
                }
                _ => assert_eq!(playing(&shell, cx), Some(second), "from {page:?}"),
            }
        }
    }
}

/// The offer is in sight on Home and on the series' page wherever they are
/// scrolled to: playback returns to the title that ended.
#[gpui::test]
fn the_offer_is_in_sight_on_a_scrolled_page(cx: &mut TestAppContext) {
    for titled in [false, true] {
        let (store, first, _second) = two_episodes();
        let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_resize(gpui::size(px(900.), px(420.)));
        let _sent = fake_player(&shell, cx);
        if titled {
            shell.update_in(cx, |s, window, cx| {
                let open = s.card(first.0 as u64).and_then(|card| card.open);
                s.open_card(open.expect("a catalog title"), false, window, cx);
            });
            settle(&store, cx);
            shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
        }
        let mut clock = 0.;
        play_work(&shell, cx, first);
        play_through(&shell, cx, &mut clock, 0., 562.);
        super::click(cx, "credits-stay");
        play_through(&shell, cx, &mut clock, 562.5, 600.);
        end(&shell, cx, End::Natural);
        settle(&store, cx);
        shell.update(cx, |s, cx| {
            let down = gpui::point(px(0.), px(-200.));
            s.page_scroll.set_offset(down);
            s.discover.title_scroll.set_offset(down);
            cx.notify();
        });
        cx.run_until_parked();
        let play = cx.debug_bounds("autoplay-now").expect("the offer");
        assert!(play.top() > px(0.) && play.bottom() < px(420.), "{play:?}");
    }
}

/// Another title is asked for before the next episode is known: the offer
/// comes too late, and neither it nor its card takes the keys.
#[gpui::test]
fn a_late_offer_gives_way_to_what_was_asked_for_since(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 562.);
    super::click(cx, "credits-stay");
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Natural)), window, cx);
        // Asked for as this one ends, and still being read.
        s.openings += 1;
    });
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none());
        assert!(s.autoplay.is_none(), "nothing over what was asked for");
    });
}

/// The viewer goes to another page before the next episode is known: the
/// offer was for the page it was played from, and does not follow.
#[gpui::test]
fn an_offer_does_not_follow_to_another_page(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 562.);
    super::click(cx, "credits-stay");
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Natural)), window, cx);
        assert_eq!(s.page, Page::Home);
        s.show_downloads(window, cx);
    });
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Downloads);
        assert!(s.autoplay.is_none());
    });
}

/// The volume slider's arrows change the volume, also beside an open list;
/// a panel opened from it by its letter takes them for the list.
#[gpui::test]
fn the_volume_slider_keeps_its_arrows_beside_a_panel(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    shell.update_in(cx, |s, window, cx| {
        s.volume_focus.focus(window, cx);
        s.handle(
            super::tracks_snapshot(&super::bilingual(1, None)),
            window,
            cx,
        );
    });
    let volumes = |cx: &mut VisualTestContext, key| {
        let _ = sent.try_iter().count();
        press(cx, key);
        let turned = |a: &Action| matches!(a, Action::Volume(_));
        sent.try_iter().filter(turned).count()
    };
    press(cx, "l");
    shell.read_with(cx, |s, _| assert!(s.panel.is_some()));
    assert_eq!(volumes(cx, "down"), 0, "the list just opened has them");
    shell.update_in(cx, |s, window, cx| s.volume_focus.focus(window, cx));
    assert_eq!(volumes(cx, "down"), 1);
    assert_eq!(volumes(cx, "up"), 1);
}

/// Play on a finished download whose file went missing since leads to its
/// row, with the keys on Locate: nothing is streamed in its place.
#[gpui::test]
fn a_copy_that_is_gone_is_looked_for(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let id = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let (download, _) = r.start_download(ada, first, &path)?;
            Ok(r.complete_download(download.id, &[])?.id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    settle(&store, cx);
    // As it was when the page was read: its drive was there.
    shell.update_in(cx, |s, window, cx| {
        let row = &mut s.downloads.list[0];
        row.state = torflix_core::policy::download::State::Complete;
        row.error = None;
        s.play_download(id, window, cx);
        assert_eq!(s.copy_asked, Some(id));
    });
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
    shell.update_in(cx, |s, window, cx| {
        let gone = crate::ui::playback::COPY_GONE;
        s.handle(Event::Ended(Err(gone.into())), window, cx)
    });
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Downloads);
        assert!(s.session.is_none() && s.failure.is_none() && !s.handoff);
    });
    let tree = a11y(cx);
    assert!(tree.contains("Its files are not where they were"), "{tree}");
    assert!(
        focused_label(cx).contains("Show where"),
        "{}",
        focused_label(cx)
    );
    // From its card on Home the title plays from wherever it can.
    play_work(&shell, cx, first);
    shell.read_with(cx, |s, _| assert_eq!(s.copy_asked, None));
}

/// What is typed for another indexer while the first is being asked stays.
#[gpui::test]
fn an_indexers_answer_leaves_newer_words_alone(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_keystrokes("s");
    let form = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let f = &s.settings_page.sources;
            [&f.torznab_label, &f.torznab_url, &f.torznab_key].map(|f| f.text.clone())
        })
    };
    // Each part of it, on its own, makes it another one.
    for part in 0..3 {
        let mut words = [
            format!("Home {part}"),
            format!("http://127.0.0.1:911{part}/api"),
            "key".to_string(),
        ];
        shell.update_in(cx, |s, _, cx| {
            s.choose_category(crate::ui::settings::Category::Sources, cx);
            s.check_indexer = |_, _, _| Ok(());
            let f = &mut s.settings_page.sources;
            f.torznab_label.text = words[0].clone();
            f.torznab_url.text = words[1].clone();
            f.torznab_key.text = words[2].clone();
            s.add_torznab(cx);
            // Typed before the answer.
            words[part].push('x');
            let f = &mut s.settings_page.sources;
            let field = match part {
                0 => &mut f.torznab_label,
                1 => &mut f.torznab_url,
                _ => &mut f.torznab_key,
            };
            field.text = words[part].clone();
        });
        cx.run_until_parked();
        assert_eq!(form(&shell, cx), words);
        shell.read_with(cx, |s, _| {
            let kept = crate::sources::Saved::load(&s.credentials).torznab;
            assert_eq!(kept.len(), part + 1, "the one asked for is added");
        });
    }
}

fn hits(ids: std::ops::RangeInclusive<u64>, kind: Kind) -> Found {
    ids.map(|id| Hit {
        id,
        kind,
        name: format!("Night {id}"),
        year: None,
        overview: String::new(),
        poster: None,
    })
    .collect::<Vec<_>>()
    .into()
}

/// Each kind of a genre is as it was left: its pages, what of it did not
/// load, and the title chosen in it. None is asked for twice.
#[gpui::test]
fn a_genres_filters_keep_their_pages(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.browse_catalog = |_, _, _, kind, page| match (kind, page) {
            (Some(Kind::Series), 1) => Ok(hits(101..=120, Kind::Series)),
            (Some(Kind::Series), _) => Err(torflix_providers::Error {
                provider: "tmdb",
                failure: Failure::Status(503),
                body: String::new(),
            }),
            (_, 1) => Ok(hits(1..=20, Kind::Movie)),
            _ => Ok(hits(21..=40, Kind::Movie)),
        };
        s.show_discover(window, cx);
        s.choose_genre(Some("Drama".into()), window, cx);
    });
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let d = &s.discover;
            (d.hits.len(), d.browse.page, d.browse.failed, d.selected)
        })
    };
    shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
    cx.run_until_parked();
    shell.update(cx, |s, _| s.discover.selected = 33);
    let all = state(cx);
    assert_eq!((all.0, all.2), (40, false));
    super::click(cx, "filter-series");
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
    cx.run_until_parked();
    let series = state(cx);
    assert_eq!((series.0, series.2), (20, true), "more did not load");

    // Nothing is asked for again on the way back and forth.
    shell.update(cx, |s, _| {
        s.browse_catalog = |_, _, _, _, _| panic!("it was read before")
    });
    super::click(cx, "filter-all");
    cx.run_until_parked();
    assert_eq!(state(cx), all);
    super::click(cx, "filter-series");
    cx.run_until_parked();
    assert_eq!(state(cx), series);
    assert!(cx.debug_bounds("browse-again").is_some() || cx.debug_bounds("browse-more").is_some());

    // Another genre starts afresh, whatever was read of this one.
    shell.update_in(cx, |s, window, cx| {
        s.browse_catalog = |_, _, _, _, _| Ok(hits(201..=203, Kind::Series));
        s.choose_genre(Some("Comedy".into()), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(state(cx).0, 3);
    super::click(cx, "filter-all");
    cx.run_until_parked();
    assert_eq!(state(cx).0, 3, "not Drama's");
}

/// A page of a genre still on its way when another kind is chosen does not
/// land in it, and is there to be asked for again.
#[gpui::test]
fn a_genres_late_page_stays_with_its_filter(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.browse_catalog = |_, _, _, kind, page| {
            let first = page as u64 * 100;
            Ok(hits(first..=first + 19, kind.unwrap_or(Kind::Movie)))
        };
        s.show_discover(window, cx);
        s.choose_genre(Some("Drama".into()), window, cx);
    });
    cx.run_until_parked();
    super::click(cx, "filter-series");
    cx.run_until_parked();
    super::click(cx, "filter-all");
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.browse_more(window, cx);
        assert!(s.discover.browse.asking);
        s.choose_kind(Some(torflix_core::catalog::TitleKind::Series), window, cx);
    });
    cx.run_until_parked();
    let names = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.hits.len());
    assert_eq!(names(cx), 20);
    super::click(cx, "filter-all");
    cx.run_until_parked();
    assert_eq!(names(cx), 20);
    shell.update_in(cx, |s, window, cx| {
        assert!(!s.discover.browse.asking && !s.discover.searching);
        s.browse_more(window, cx)
    });
    cx.run_until_parked();
    assert_eq!(names(cx), 40);
}

/// The Sources panel does not count a title's sources before it has read
/// them, and offers to read them again when it could not.
#[gpui::test]
fn the_sources_panel_says_what_it_knows(cx: &mut TestAppContext) {
    use crate::ui::switching::Read;
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    let show = |cx: &mut VisualTestContext, read: Read| {
        shell.update(cx, |s, cx| {
            s.panel = Some(crate::ui::controls::Panel::Sources);
            let switcher = &mut s.session.as_mut().unwrap().switcher;
            switcher.sources.clear();
            switcher.read = read;
            cx.notify();
        });
        cx.run_until_parked();
        a11y(cx)
    };
    let one = "one source so far";
    let tree = show(cx, Read::Asked);
    assert!(tree.contains("Reading its saved sources"), "{tree}");
    assert!(!tree.contains(one), "{tree}");
    let tree = show(cx, Read::Failed);
    assert!(tree.contains("could not be read"), "{tree}");
    assert!(!tree.contains(one), "{tree}");
    super::click(cx, "sources-again");
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.session.as_ref().unwrap().switcher.read, Read::Done)
    });
    assert!(cx.debug_bounds("sources-again").is_none());
    // It cannot be read: said so, and not as a title with one source.
    store.close_blocking();
    shell.update_in(cx, |s, window, cx| s.load_sources(window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("sources-again").is_some());
}

/// A saved source whose file opened, length and all, but never showed a
/// picture gives way to another like one that did not open.
#[gpui::test]
fn a_source_without_a_picture_gives_way_to_another(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                duration: Some(5400.),
                ..Default::default()
            })),
            window,
            cx,
        );
        let error = "The video could not be shown.";
        assert!(!crate::sources::gave_up(error));
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        let (hash, _) = view.avoid.as_ref().expect("it is set aside");
        assert_eq!(*hash, "a".repeat(40));
    });
}

/// Tab goes through the update offer's buttons, and Enter does what the one
/// with the keys says.
#[gpui::test]
fn the_update_offers_buttons_are_reached_by_tab(cx: &mut TestAppContext) {
    for (steps, installs) in [(1, true), (2, false)] {
        let (shell, cx) = open(cx, 50);
        cx.simulate_accessibility_activation();
        shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
        cx.run_until_parked();
        press(cx, "shift-tab");
        for _ in 0..steps {
            press(cx, "tab");
        }
        // Back and on again: the same button.
        press(cx, "shift-tab");
        press(cx, "tab");
        let on = focused_label(cx);
        assert!(
            on.contains(if installs { "Install" } else { "Skip" }),
            "{on}"
        );
        press(cx, "enter");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.restart_after_quit, installs);
            assert!(installs || s.update_offer.is_none());
        });
        if !installs {
            assert_eq!(focused(&shell, cx), Some(0), "the shelves have the keys");
        }
    }
}

/// Up and Down go between rows of profiles, to the nearest tile.
#[gpui::test]
fn up_and_down_go_between_rows_of_profiles(cx: &mut TestAppContext) {
    let store = memory_store();
    store
        .run_blocking(|r| {
            for name in ["Ada", "Bo", "Cy", "Di", "Ed", "Flo"] {
                r.create_profile(name)?;
            }
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, None);
    // Four beside each other; three, the last to add one, under them.
    cx.simulate_resize(gpui::size(px(740.), px(820.)));
    cx.run_until_parked();
    let tiles = [
        "profile-tile-0",
        "profile-tile-1",
        "profile-tile-2",
        "profile-tile-3",
        "profile-tile-4",
        "profile-tile-5",
    ]
    .map(|id| cx.debug_bounds(id).expect("a tile"));
    assert_eq!(tiles[3].top(), tiles[0].top());
    assert!(tiles[4].top() > tiles[0].top());
    let selected = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.picker.selected);
    let choose = |at: usize, cx: &mut VisualTestContext| {
        shell.update(cx, |s, _| s.picker.selected = at);
    };
    // The second row stands in the middle: half a tile in.
    let half = tiles[4].left() - tiles[0].left();
    assert!(half > px(0.) && half < tiles[0].size.width);
    for (from, key, to) in [
        (0, "down", 4),
        (1, "down", 4),
        (3, "down", 6),
        (4, "up", 0),
        (6, "up", 2),
        (0, "up", 0),
        (5, "down", 5),
    ] {
        choose(from, cx);
        press(cx, key);
        assert_eq!(selected(cx), to, "{key} from {from}");
    }
}

/// A long notice is in the tree once, and a short one fades where it stood.
#[gpui::test]
fn a_notice_is_said_once_and_fades(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    let say = |text: &'static str, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.notice = text.into();
            cx.notify();
        });
        cx.run_until_parked();
    };
    let long = "A sentence that is long enough to have a line of its own under the bar.";
    say(long, cx);
    assert!(cx.debug_bounds("notice-line").is_some());
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    assert_eq!(statuses(&tree, long), 1);
    say("", cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    for still in [false, true] {
        cx.update(|_, cx| cx.set_reduce_motion(still));
        say("Saved.", cx);
        let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
        assert_eq!(statuses(&tree, "Saved."), 1);
        say("", cx);
        assert_eq!(cx.debug_bounds("notice-short-leaving").is_some(), !still);
        assert!(cx.debug_bounds("notice-leaving").is_none());
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert!(cx.debug_bounds("notice-short-leaving").is_none());
    }
}

/// How many statuses of the tree say `text`.
fn statuses(tree: &serde_json::Value, text: &str) -> usize {
    match tree {
        serde_json::Value::Object(node) => {
            let here = node.get("role").and_then(|r| r.as_str()) == Some("Status")
                && node.get("label").and_then(|l| l.as_str()) == Some(text);
            usize::from(here) + node.values().map(|v| statuses(v, text)).sum::<usize>()
        }
        serde_json::Value::Array(nodes) => nodes.iter().map(|v| statuses(v, text)).sum(),
        _ => 0,
    }
}

/// Smaller and Larger stay beside each other, and so do the two steps of
/// the delay, at the largest text.
#[gpui::test]
fn the_subtitle_buttons_stay_in_pairs(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    for (width, height) in [(1280., 820.), (900., 640.)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        for text in [100, 175] {
            shell.update(cx, |s, cx| {
                s.settings.text_size = text;
                s.panel = Some(crate::ui::controls::Panel::Subtitles);
                cx.notify();
            });
            cx.run_until_parked();
            let smaller = cx.debug_bounds("subtitles-smaller").expect("Smaller");
            let larger = cx.debug_bounds("subtitles-larger").expect("Larger");
            assert_eq!(smaller.top(), larger.top(), "{text} at {width}");
        }
    }
}
