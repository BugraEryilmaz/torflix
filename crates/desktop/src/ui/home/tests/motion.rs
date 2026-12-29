//! What happens between one state and the next: the moments around a
//! stall, an opening and the next episode, and what moves meanwhile.

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::policy::watch::End;
use torflix_player::{Action, Snapshot};
use torflix_store::CatalogLink;

use super::journey::{
    ada_store, end, episode, fake_player, find_and_save, play_work, playing, series, two_episodes,
};
use super::{a11y, candidate, metainfo, open, open_store, pack, play_through};
use crate::ui::home::{Page, Shell};
use crate::ui::playback::Event;

/// A picture at 30 s that waits for data, or does not.
fn waits(shell: &Entity<Shell>, cx: &mut VisualTestContext, starving: bool, clock: f64) {
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            presented: true,
            clock,
            time: Some(30.),
            duration: Some(600.),
            starving,
            summary: "No peers are sending this part".into(),
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx)
    });
    cx.run_until_parked();
}

pub(super) fn press(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse(key).unwrap(),
    });
    cx.run_until_parked();
}

/// The next episode is in the library but on no shelf yet: it is read from
/// there while the window stays fullscreen, and plays in fullscreen.
#[gpui::test]
fn a_saved_next_episode_keeps_fullscreen_until_it_plays(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let (id, saved) = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok((id, r.catalog(id)?.unwrap()))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    assert!(playing(&shell, cx).is_some(), "the first episode plays");
    // Added in the background since: no shelf has it.
    let second = store
        .run_blocking(move |r| {
            let found = candidate(
                "Coastline.S01E02.1080p.WEB",
                'a',
                "torznab",
                10,
                torflix_core::policy::release::Confidence::High,
            );
            let source = crate::sources::new_source(&found, &pack('a'), 1).unwrap();
            let link = CatalogLink {
                id,
                episode: Some((1, 2)),
            };
            r.add_catalog_torrent(&link, "Coastline S01E02", &source)
                .map(|added| added.work().id)
        })
        .unwrap();
    cx.update(|window, _| window.toggle_fullscreen());
    // Whether the window ever left fullscreen on the way.
    let left = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = left.clone();
    let _watch = cx.update(|window, cx| {
        window.observe(&shell, cx, move |_, window, _| {
            seen.set(seen.get() || !window.is_fullscreen())
        })
    });
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 600.);
    shell.update(cx, |s, _| s.session.as_mut().unwrap().state.muted = true);
    end(&shell, cx, End::Natural);
    for _ in 0..4 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(playing(&shell, cx), Some(second), "the next episode plays");
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().unwrap().state.muted, "and as quietly");
    });
    assert!(cx.update(|window, _| window.is_fullscreen()));
    play_through(&shell, cx, &mut clock, 0., 5.);
    assert!(cx.update(|window, _| window.is_fullscreen()), "and stays");
    assert!(!left.get(), "it never left fullscreen");
}

/// Play on another title while one plays: the player says at once what is
/// opening, the first stops where it was, and the other opens. Escape
/// before that gives the other one up.
#[gpui::test]
fn another_title_plays_in_place_of_this_one(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    let choose = |cx: &mut VisualTestContext| {
        let _ = sent.try_iter().count();
        shell.update_in(cx, |s, window, cx| {
            s.show_home(window, cx);
            let card = s.card(second.0 as u64).expect("a card");
            s.play_card(&card, window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
        assert!(sent.try_iter().any(|a| a == Action::Quit), "it stops");
    };
    choose(cx);
    assert!(cx.debug_bounds("player-opening").is_some());
    assert!(cx.debug_bounds("seek").is_none(), "not the old one's bar");
    press(cx, "escape");
    end(&shell, cx, End::Stopped);
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none() && s.page == Page::Home);
    });

    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 30., 60.);
    shell.update(cx, |s, _| s.session.as_mut().unwrap().state.muted = true);
    choose(cx);
    end(&shell, cx, End::Stopped);
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(playing(&shell, cx), Some(second));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.session.as_ref().unwrap().state.muted, "and as quietly");
        assert!(s.play_after.is_none());
    });
    // Its own Play again only shows it.
    choose_same(&shell, cx, second);
    assert!(sent.try_iter().all(|a| a != Action::Quit));
    assert_eq!(playing(&shell, cx), Some(second));
    // A title started afresh later is heard.
    end(&shell, cx, End::Stopped);
    play_work(&shell, cx, first);
    shell.read_with(cx, |s, _| {
        assert!(!s.session.as_ref().unwrap().state.muted);
    });
}

fn choose_same(shell: &Entity<Shell>, cx: &mut VisualTestContext, work: torflix_core::WorkId) {
    shell.update_in(cx, |s, window, cx| {
        s.show_home(window, cx);
        let card = s.card(work.0 as u64).expect("a card");
        s.play_card(&card, window, cx);
        assert_eq!(s.page, Page::Player);
    });
    cx.run_until_parked();
}

/// The seek bar shows how far ahead is read, and nothing where the player
/// does not say.
#[gpui::test]
fn the_seek_bar_shows_what_is_read_ahead(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    for (buffered, seen) in [(None, None), (Some(10.), None), (Some(330.), Some(0.5))] {
        shell.update_in(cx, |s, window, cx| {
            let state = Snapshot {
                presented: true,
                clock: 1.,
                time: Some(30.),
                duration: Some(600.),
                buffered,
                width: Some(1920),
                height: Some(1080),
                ..Default::default()
            };
            s.handle(Event::Snapshot(Box::new(state)), window, cx);
            s.show_controls(window, cx);
        });
        cx.run_until_parked();
        let track = cx.debug_bounds("seek").expect("the bar").size.width;
        let ahead = cx
            .debug_bounds("seek-buffered")
            .map(|b| b.size.width / track);
        match (ahead, seen) {
            (Some(ahead), Some(seen)) => assert!((ahead - seen).abs() < 0.01, "{ahead}"),
            (ahead, seen) => assert_eq!(ahead, seen),
        }
    }
}

/// A stall says so at once. One that lasts says what is wrong and offers
/// another source and Stop, which Tab reaches. It goes when data comes,
/// and the player has the keys again.
#[gpui::test]
fn a_stall_that_lasts_offers_a_way_on(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    waits(&shell, cx, true, clock);
    waits(&shell, cx, true, clock + 11.);
    assert!(cx.debug_bounds("player-buffering").is_some());
    assert!(cx.debug_bounds("player-stalled").is_none());
    waits(&shell, cx, true, clock + 12.);
    assert!(cx.debug_bounds("player-buffering").is_none());
    assert!(cx.debug_bounds("player-stalled").is_some());
    let tree = a11y(cx);
    assert!(
        tree.contains("This source has stopped sending. No peers are sending this part."),
        "{tree}"
    );
    // Paused to think it over, the way out stays where it is.
    let paused = |shell: &Entity<Shell>, cx: &mut VisualTestContext, at: f64, paused: bool| {
        shell.update_in(cx, |s, window, cx| {
            let mut state = s.session.as_ref().unwrap().state.clone();
            (state.clock, state.paused) = (at, paused);
            s.handle(Event::Snapshot(Box::new(state)), window, cx)
        });
        cx.run_until_parked();
        cx.debug_bounds("player-stalled").is_some()
    };
    assert!(paused(&shell, cx, clock + 12.2, true));
    assert!(paused(&shell, cx, clock + 12.4, false));
    assert!(tree.contains("Find another source"), "{tree}");

    // Its Stop has the keys when the picture comes back: they are not lost.
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    press(cx, "tab");
    waits(&shell, cx, false, clock + 13.);
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-stalled").is_none());
    let _ = sent.try_iter().count();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.player_focus.contains_focused(window, cx))
    });

    // Another stall starts its own wait, and its button finds a source.
    waits(&shell, cx, true, clock + 20.);
    assert!(cx.debug_bounds("player-stalled").is_none());
    waits(&shell, cx, true, clock + 32.);
    let find = cx.debug_bounds("stall-source").expect("a way on").center();
    cx.simulate_click(find, gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player, "over the picture");
        assert!(s.finding_in_player());
    });
    assert!(cx.debug_bounds("found-status").is_some());
}

/// A resume that gets no data has the same way on from its opening card.
#[gpui::test]
fn an_opening_that_gets_nothing_offers_a_way_on(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let opening = |clock: f64, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let state = Snapshot {
                clock,
                summary: "0 peers".into(),
                starving: true,
                ..Default::default()
            };
            s.handle(Event::Snapshot(Box::new(state)), window, cx)
        });
        cx.run_until_parked();
    };
    opening(5., cx);
    let stop = cx.debug_bounds("opening-stop").expect("Stop");
    assert!(cx.debug_bounds("stall-source").is_none());
    // The player's clock starts late: the press is what counts.
    for _ in 0..12 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    opening(6., cx);
    assert!(cx.debug_bounds("stall-source").is_some());
    let after = cx.debug_bounds("opening-stop").expect("Stop");
    assert_eq!(stop, after, "Stop stays where it was");

    // Tab goes to Stop first, then to the other way on; Escape gives up at
    // once wherever the keys are.
    let sent = shell.update(cx, |s, _| s.session.as_ref().map(|s| s.id));
    assert!(sent.is_some());
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    press(cx, "tab");
    press(cx, "tab");
    shell.update_in(cx, |s, window, cx| assert!(s.control_focused(window, cx)));
}

/// Escape while a title opens gives up in one press, wherever Tab went.
#[gpui::test]
fn escape_gives_up_an_opening_from_any_of_its_controls(cx: &mut TestAppContext) {
    for tabs in [0, 1, 2] {
        let (store, first, _second) = two_episodes();
        let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
        let sent = fake_player(&shell, cx);
        play_work(&shell, cx, first);
        shell.update_in(cx, |s, window, cx| {
            let state = Snapshot {
                clock: 12.,
                starving: true,
                ..Default::default()
            };
            s.handle(Event::Snapshot(Box::new(state)), window, cx)
        });
        cx.run_until_parked();
        let _ = sent.try_iter().count();
        for _ in 0..tabs {
            press(cx, "tab");
        }
        press(cx, "escape");
        let actions: Vec<Action> = sent.try_iter().collect();
        assert!(actions.contains(&Action::Quit), "after {tabs}: {actions:?}");
    }
}

/// Another source chosen while nothing has played yet: the title opens
/// again from it, and the player stays.
#[gpui::test]
fn a_title_still_opening_opens_again_from_another_source(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    store
        .run_blocking(move |r| {
            let found = candidate(
                "Coastline.S01E01.1080p.WEB",
                'e',
                "torznab",
                10,
                torflix_core::policy::release::Confidence::High,
            );
            let source = crate::sources::new_source(&found, &pack('e'), 0).unwrap();
            r.add_source(first, &source)?;
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    press(cx, "o");
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            store.run_blocking(|_| Ok(())).unwrap();
            cx.run_until_parked();
        }
    };
    settle(cx);
    let id = shell.update_in(cx, |s, window, cx| {
        let session = s.session.as_mut().unwrap();
        // A position is known before the first picture, and plays nothing.
        session.state.time = Some(30.);
        session.state.presented = false;
        let other = session.switcher.sources.iter().position(|s| !s.current);
        let id = session.id;
        s.switch_to(other.expect("the other source"), false, window, cx);
        id
    });
    settle(cx);
    let actions: Vec<Action> = sent.try_iter().collect();
    assert!(actions.contains(&Action::Quit), "{actions:?}");
    end(&shell, cx, End::Stopped);
    settle(cx);
    assert_eq!(playing(&shell, cx), Some(first), "it opens again");
    shell.read_with(cx, |s, _| {
        assert_ne!(s.session.as_ref().unwrap().id, id);
        assert_eq!(s.page, Page::Player);
    });
    let hash = store
        .run_blocking(move |r| Ok(r.sources(first)?.into_iter().find(|s| s.current)))
        .unwrap()
        .expect("a current source")
        .info_hash;
    assert_eq!(hash, "e".repeat(40));
}

/// Stop on a headset or keyboard gives up on the next episode while it is
/// being looked for, and the system's overlay names what opens meanwhile.
#[gpui::test]
fn media_stop_gives_up_what_is_opening(cx: &mut TestAppContext) {
    use crate::platform::media::Button;
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.holding = Some("Coastline S01E01".into());
        s.handoff = true;
        s.page = Page::Player;
        s.player_focus.focus(window, cx);
        cx.notify();
        let now = s.now_playing().expect("shown");
        assert_eq!(
            (now.title.as_str(), now.subtitle.as_str()),
            ("Coastline", "S1 E1")
        );
        assert!(now.opening);
        s.media_button(Button::Play, window, cx);
        assert!(s.handoff, "nothing to play yet");
        s.media_button(Button::Stop, window, cx);
        assert!(!s.handoff);
        assert!(s.now_playing().is_none());
    });
}

/// A stream that reports no length is playing once its picture moves.
#[gpui::test]
fn a_stream_without_a_length_is_not_opening_for_ever(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            presented: true,
            clock: 3.,
            time: Some(1.),
            loaded: true,
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-opening").is_none());
}

/// The card for a source being looked up has Stop where the player's own
/// opening card has it, and Tab, Enter and Space reach it.
#[gpui::test]
fn stop_stays_put_and_takes_the_keys_from_lookup_to_player(cx: &mut TestAppContext) {
    for key in ["enter", "space"] {
        let (store, first, _second) = two_episodes();
        let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
        let _sent = fake_player(&shell, cx);
        play_work(&shell, cx, first);
        let player = cx.debug_bounds("opening-stop").expect("Stop");
        end(&shell, cx, End::Stopped);
        shell.update_in(cx, |s, window, cx| {
            s.holding = Some("Coastline S01E01".into());
            s.handoff = true;
            s.page = Page::Player;
            s.player_focus.focus(window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        let lookup = cx.debug_bounds("handoff-stop").expect("Stop");
        assert_eq!(lookup, player, "in the same place");
        press(cx, "tab");
        shell.update_in(cx, |s, window, cx| {
            assert!(
                !s.player_focus.is_focused(window) && s.player_focus.contains_focused(window, cx)
            )
        });
        press(cx, key);
        assert!(!shell.read_with(cx, |s, _| s.handoff), "{key} stops it");
    }
}

/// The next episode's source holds two videos and none is clearly it: the
/// question is asked on the player's own card, in fullscreen, and answered
/// with the arrows and Enter. The page under it is never shown.
#[gpui::test]
fn which_file_is_asked_over_the_player(cx: &mut TestAppContext) {
    use torflix_providers::search::Event as SearchEvent;
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    cx.update(|window, _| window.toggle_fullscreen());
    let (_answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        s.discover.mute_sources = true;
    });
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    shell.update_in(cx, |s, window, cx| {
        let found = candidate(
            "Coastline.S01.EXTRAS.1080p.WEB",
            'b',
            "torznab",
            40,
            torflix_core::policy::release::Confidence::High,
        );
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates: vec![found],
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        let two = metainfo(
            'b',
            &[("One night.mkv", 900_000_000), ("Another.mkv", 900_000_000)],
        );
        s.resolved_candidate(0, two, window, cx);
    });
    cx.run_until_parked();
    let held = |cx: &mut VisualTestContext| {
        assert!(cx.debug_bounds("player-up-next").is_some(), "on its card");
        assert!(cx.debug_bounds("title-play").is_none(), "not on the page");
        assert!(cx.update(|window, _| window.is_fullscreen()));
        shell.update_in(cx, |s, window, cx| {
            assert!(s.player_focus.contains_focused(window, cx))
        });
    };
    held(cx);
    assert!(cx.debug_bounds("handoff-files").is_some());
    let stop = cx.debug_bounds("handoff-stop").expect("Stop");
    let tree = a11y(cx);
    assert!(tree.contains("Choose the one to play"), "{tree}");
    assert!(tree.contains("Play Another.mkv, 900 MB"), "{tree}");
    let at = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
            match &search.adding {
                Some((_, _, crate::ui::discover::Adding::ChoosingFile { at, .. }, _)) => Some(*at),
                _ => None,
            }
        })
    };
    assert_eq!(at(cx), Some(0));
    cx.simulate_keystrokes("down down");
    assert_eq!(at(cx), Some(1));
    // On Stop, Enter is Stop's: it chooses nothing.
    cx.simulate_keystrokes("shift-tab enter");
    assert_eq!(at(cx), Some(1), "a button's Enter is its own");
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert_eq!(at(cx), None, "chosen");
    held(cx);
    assert!(cx.debug_bounds("handoff-files").is_none());
    assert_eq!(
        cx.debug_bounds("handoff-stop"),
        Some(stop),
        "Stop stays put"
    );
    // Escape gives up, and only then the screen is given back.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(|window, _| window.is_fullscreen()));
}

/// The bar takes only what its controls are for: a click on its shade is
/// on the picture, one between its controls does nothing, and once it is
/// on its way out a click where a control was is on the picture too.
#[gpui::test]
fn a_leaving_bar_takes_no_click(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    cx.run_until_parked();
    sent.try_iter().count();
    let seek = cx.debug_bounds("seek").expect("the bar");
    let clicked = |at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
        sent.try_iter().collect::<Vec<_>>()
    };
    let shade = gpui::point(seek.center().x, seek.top() - gpui::px(60.));
    assert_eq!(clicked(shade, cx), [Action::Pause], "the picture");
    assert_eq!(clicked(shade, cx), [Action::Pause]);
    // The pointer leaves it alone until it goes, then click where the slider still shows.
    let middle = cx.debug_bounds("video-input").unwrap().center();
    cx.simulate_mouse_move(middle, None, gpui::Modifiers::default());
    cx.executor().advance_clock(Duration::from_millis(3010));
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| shell.read(cx).bar_visible(window, cx)));
    assert!(cx.debug_bounds("seek").is_some(), "still fading");
    assert!(cx.debug_bounds("bar-gone").is_some());
    assert_eq!(clicked(seek.center(), cx), [Action::Pause], "not a seek");
}

/// A list on a title page glides to the row the arrows chose, as a shelf
/// does; with reduced motion it is there at once.
#[gpui::test]
fn an_episode_list_glides_to_the_chosen_row(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let all: Vec<_> = (1..=30)
                .map(|n| episode(n, "Tide", Some("2020-01-01"), None))
                .collect();
            let id = r.save_catalog(&series("Coastline", "100"), &all)?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let at = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.title_scrolled());
    let frame = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx)
        });
        cx.run_until_parked();
    };
    cx.update(|_, cx| cx.set_reduce_motion(false));
    for _ in 0..14 {
        cx.simulate_keystrokes("down");
    }
    let mut seen = vec![at(cx)];
    for _ in 0..30 {
        cx.executor().advance_clock(Duration::from_millis(16));
        frame(cx);
        seen.push(at(cx));
    }
    assert!(seen.windows(2).all(|w| w[1] <= w[0]), "one way: {seen:?}");
    let mut stops = seen.clone();
    stops.dedup();
    assert!(stops.len() > 5, "in steps: {seen:?}");
    assert_eq!(seen[seen.len() - 5], at(cx), "and it arrives: {seen:?}");
}

/// The bar eases out rather than vanishing, unless the system asks apps to
/// keep still.
#[gpui::test]
fn the_bar_eases_out_unless_motion_is_reduced(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    for still in [true, false] {
        cx.update(|_, cx| cx.set_reduce_motion(still));
        shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("seek").is_some());
        cx.executor().advance_clock(Duration::from_millis(3010));
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| shell.read(cx).bar_visible(window, cx)));
        assert_eq!(
            cx.debug_bounds("seek").is_none(),
            still,
            "reduced motion: {still}"
        );
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert!(cx.debug_bounds("seek").is_none(), "gone in the end");
    }
}

/// A shelf glides to the card the arrows chose, over a few frames; the
/// choice itself does not wait for it. With reduced motion it is there at
/// once.
#[gpui::test]
fn a_shelf_glides_to_the_chosen_card(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let shelf = shell.update_in(cx, |s, window, cx| {
        let long = s.shelves.iter().position(|s| s.works.len() > 20).unwrap();
        s.select(long, 0, window, cx);
        long
    });
    cx.run_until_parked();
    let at = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| f32::from(s.shelves[shelf].scroll.offset().x))
    };
    let frame = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx)
        });
    };
    cx.update(|_, cx| cx.set_reduce_motion(false));
    assert_eq!(at(cx), 0.);
    for _ in 0..12 {
        cx.simulate_keystrokes("right");
    }
    shell.read_with(cx, |s, _| assert_eq!(s.shelves[shelf].selected, 12));
    let mut seen = vec![at(cx)];
    for _ in 0..30 {
        cx.executor().advance_clock(Duration::from_millis(16));
        frame(cx);
        seen.push(at(cx));
    }
    assert!(seen.windows(2).all(|w| w[1] <= w[0]), "one way: {seen:?}");
    let mut stops = seen.clone();
    stops.dedup();
    assert!(stops.len() > 5, "in steps: {seen:?}");
    let settled = at(cx);
    assert_eq!(seen[seen.len() - 5], settled, "and it arrives: {seen:?}");

    // Still, and back to the start in one frame.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.simulate_keystrokes("home");
    frame(cx);
    frame(cx);
    assert_eq!(at(cx), 0.);
}

/// The file's own credits chapter brings the next episode's card, however
/// long before the end it is; a file without one goes by its last seconds.
#[gpui::test]
fn a_credits_chapter_brings_the_next_episodes_card(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let at = |time: f64, credits: Option<f64>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let state = Snapshot {
                presented: true,
                clock: time,
                time: Some(time),
                duration: Some(600.),
                loaded: true,
                credits,
                ..Default::default()
            };
            s.handle(Event::Snapshot(Box::new(state)), window, cx)
        });
        cx.run_until_parked();
        cx.debug_bounds("credits-card").is_some()
    };
    assert!(!at(450., None, cx), "no chapter: not yet");
    assert!(!at(479., Some(480.), cx));
    assert!(at(481., Some(480.), cx), "the chapter began");
}

/// Space chooses in a player panel's list, as Enter does: it is not Pause
/// while the list has the keys.
#[gpui::test]
fn space_chooses_in_an_open_list(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("v space");
    cx.run_until_parked();
    let sent: Vec<_> = sent.try_iter().collect();
    assert_eq!(sent, [Action::Subtitles(0)]);
}

/// The name of what assistive technology follows in the list with the keys.
pub(super) fn followed(cx: &mut VisualTestContext) -> String {
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    let Some(id) = tree["active_descendant_focus"].as_str() else {
        return String::new();
    };
    tree["nodes"][id].to_string()
}

/// Its way out of a stall stands beside an open panel, never under it. The
/// Sources panel is its way on: the card then keeps the words and Stop.
#[gpui::test]
fn a_stall_keeps_its_way_on_beside_an_open_panel(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    waits(&shell, cx, true, clock);
    waits(&shell, cx, true, clock + 12.);
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    for (width, key) in [
        (1280., "l"),
        (1280., "v"),
        (1280., "i"),
        (1280., "o"),
        (900., "l"),
        (900., "i"),
        (900., "o"),
    ] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(640.)));
        press(cx, key);
        let panel = cx.debug_bounds("panel-layer").expect(key);
        let card = cx.debug_bounds("player-stalled").expect(key);
        assert!(
            card.right() <= panel.left() && card.left() >= gpui::px(0.),
            "{key} at {width}: {card:?} beside {panel:?}"
        );
        assert!(cx.debug_bounds("stall-stop").is_some(), "{key}");
        assert_eq!(
            cx.debug_bounds("stall-source").is_none(),
            key == "o",
            "{key}: the sources are offered once"
        );
        press(cx, key);
    }
}

/// Preparing a source can take as long as it likes before the player says
/// anything: the wait is counted from the press, and at the deadline
/// another source is offered. The system's overlay says it opens meanwhile.
#[gpui::test]
fn a_slow_preparation_offers_a_way_on_too(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    cx.simulate_accessibility_activation();
    play_work(&shell, cx, first);
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().state = Snapshot::default();
        assert!(s.now_playing().unwrap().opening);
    });
    let mut offered = None;
    for second in 1..=15 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        if offered.is_none() && cx.debug_bounds("stall-source").is_some() {
            offered = Some(second);
        }
    }
    assert!(
        offered.is_some_and(|s| (10..=15).contains(&s)),
        "{offered:?}"
    );
    let tree = a11y(cx);
    assert!(tree.contains("Starting · 15 s"), "{tree}");
    // It plays: the count and the card go, and the overlay says so.
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 5.);
    assert!(cx.debug_bounds("player-opening").is_none());
    shell.read_with(cx, |s, _| assert!(!s.now_playing().unwrap().opening));
}

/// The player can know how long a file is, and where it starts, long before
/// it has a picture to show: until then it is still opening, on one count,
/// with its way on, and the media keys wait for it.
#[gpui::test]
fn an_opening_lasts_until_a_picture(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    cx.simulate_accessibility_activation();
    play_work(&shell, cx, first);
    let before = cx.debug_bounds("handoff-stop");
    for second in 1..=13 {
        cx.executor().advance_clock(Duration::from_secs(1));
        waits(&shell, cx, true, f64::from(second));
        assert!(cx.debug_bounds("player-opening").is_some(), "{second}");
        assert!(cx.debug_bounds("player-buffering").is_none(), "{second}");
    }
    assert!(before.is_none_or(|b| Some(b) == cx.debug_bounds("handoff-stop")));
    assert!(cx.debug_bounds("stall-source").is_some(), "a way on");
    let _ = sent.try_iter().count();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.now_playing().unwrap().opening);
        s.media_button(crate::platform::media::Button::Next, window, cx);
        s.media_button(crate::platform::media::Button::Pause, window, cx);
    });
    assert_eq!(sent.try_iter().count(), 0, "nothing to act on yet");
    waits(&shell, cx, false, 14.);
    assert!(cx.debug_bounds("player-opening").is_none());
    // Data stops again: now it is a wait within the film.
    waits(&shell, cx, true, 15.);
    assert!(cx.debug_bounds("player-opening").is_none());
    assert!(cx.debug_bounds("player-buffering").is_some());
}

/// A closed menu fades where it stood, and what it covered has the pointer
/// and the keys at once.
#[gpui::test]
fn a_closed_menu_fades_out_of_the_way(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.update(|_, cx| cx.set_reduce_motion(false));
    press(cx, "shift-f10");
    shell.read_with(cx, |s, _| assert!(s.menu.is_some()));
    press(cx, "escape");
    assert!(cx.debug_bounds("menu-leaving").is_some(), "fading");
    press(cx, "d");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(cx.debug_bounds("menu-leaving").is_none());
    cx.update(|_, cx| cx.set_reduce_motion(true));
    press(cx, "h");
    press(cx, "shift-f10");
    press(cx, "escape");
    assert!(cx.debug_bounds("menu-leaving").is_none());
}

/// What could not be saved is told in a sentence, with another try beside
/// it and the store's own words behind Details.
#[gpui::test]
fn a_title_that_could_not_be_saved_offers_another_try(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_import(window, cx);
        s.import.target = crate::ui::import::Target::Correct {
            work: torflix_core::WorkId(999),
            card: 999,
            title: "Gone".into(),
            torrent: true,
        };
        s.import.title.text = "New name".into();
        s.save_title(window, cx);
    });
    for _ in 0..3 {
        shell.read_with(cx, |s, _| s.store.run_blocking(|_| Ok(())).unwrap());
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let failure = s.failure.as_ref().expect("a failure");
        assert!(matches!(failure.retry, crate::ui::home::Retry::SaveTitle));
        assert!(!s.notice.contains(&failure.detail), "{}", s.notice);
    });
    assert!(cx.debug_bounds("failure-retry").is_some());
    assert!(cx.debug_bounds("failure-details").is_some());
}

/// Ten seasons on a small window stay on one line, still named in full to
/// a screen reader.
#[gpui::test]
fn many_seasons_stay_on_one_line(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let episodes: Vec<_> = (0..10)
                .map(|season| torflix_core::catalog::CatalogEpisode {
                    season,
                    ..episode(1, "Pilot", Some("2020-01-01"), None)
                })
                .collect();
            let id = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(640.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let first = cx.debug_bounds("season-1").expect("the first");
    let last = cx.debug_bounds("season-0").expect("the specials");
    assert_eq!(first.top(), last.top());
    assert!(a11y(cx).contains("\"label\": \"Season 7\""));
}

/// Trying one source after another can take a while too: the list of them
/// is offered on the card, and from there on the title's page.
#[gpui::test]
fn a_long_search_offers_the_list_of_sources(cx: &mut TestAppContext) {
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
    let _sent = fake_player(&shell, cx);
    let (_answer, events) = async_channel::unbounded();
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = true;
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        s.show_title(saved, None, false, window, cx);
        s.play_title(window, cx);
    });
    cx.run_until_parked();
    let stop = cx.debug_bounds("handoff-stop").expect("Stop");
    for _ in 0..13 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    assert_eq!(cx.debug_bounds("handoff-stop"), Some(stop), "it stays put");
    super::click(cx, "handoff-sources");
    assert_eq!(cx.debug_bounds("handoff-stop"), Some(stop), "it stays put");
    super::click(cx, "handoff-page");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(!s.handoff && !s.starting());
        assert!(s.discover.title.as_ref().unwrap().search.is_some());
    });
}

/// How a switch came out is said over the picture when its panel is
/// closed: a failure in plain words, with what was said behind Details and
/// the other sources a press away. It goes by itself unless it is read.
#[gpui::test]
fn a_failed_switch_is_told_over_the_picture(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    cx.simulate_accessibility_activation();
    let fail = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.switch_came(
                "Could not switch: nobody is sharing it. This one plays on.".into(),
                Some("no data in 20 s: swarm silent".into()),
                cx,
            )
        });
        cx.run_until_parked();
    };
    fail(cx);
    assert!(cx.debug_bounds("switch-came").is_some());
    let tree = a11y(cx);
    assert!(tree.contains("This one plays on"), "{tree}");
    assert!(!tree.contains("swarm silent"), "{tree}");
    super::click(cx, "switch-details");
    assert!(a11y(cx).contains("swarm silent"));
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    assert!(cx.debug_bounds("switch-came").is_some(), "being read");
    super::click(cx, "switch-other");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.panel, Some(crate::ui::controls::Panel::Sources))
    });
    assert!(cx.debug_bounds("switch-came").is_some(), "in the panel");
    shell.update(cx, |s, _| s.panel = None);
    fail(cx);
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    assert!(cx.debug_bounds("switch-came").is_none(), "gone by itself");
}

/// A closed panel fades out of the way: the picture takes the pointer at
/// once. With reduced motion it is gone in the same frame.
#[gpui::test]
fn a_closed_panel_fades_and_never_takes_a_click(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    press(cx, "v");
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let was = cx.debug_bounds("panel-layer").expect("open");
    press(cx, "v");
    assert!(cx.debug_bounds("panel-layer").is_none());
    assert_eq!(cx.debug_bounds("panel-leaving"), Some(was), "in its place");
    let _ = sent.try_iter().count();
    cx.simulate_click(was.center(), gpui::Modifiers::default());
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Pause], "the picture took it");
    assert!(cx.debug_bounds("panel-leaving").is_none());
    cx.update(|_, cx| cx.set_reduce_motion(true));
    press(cx, "v");
    press(cx, "v");
    assert!(cx.debug_bounds("panel-leaving").is_none());
}

/// Escape closes an open panel in fullscreen as in a window, wherever Tab
/// went; only the next one is for the window.
#[gpui::test]
fn escape_closes_a_panel_before_it_leaves_fullscreen(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    for (key, tabs) in [("i", 0), ("v", 0), ("v", 2), ("o", 1)] {
        cx.update(|window, _| {
            if !window.is_fullscreen() {
                window.toggle_fullscreen()
            }
        });
        press(cx, key);
        for _ in 0..tabs {
            press(cx, "tab");
        }
        press(cx, "escape");
        shell.read_with(cx, |s, _| assert!(s.panel.is_none(), "{key} {tabs}"));
        assert!(
            cx.update(|window, _| window.is_fullscreen()),
            "{key} {tabs}"
        );
        press(cx, "escape");
        assert!(
            !cx.update(|window, _| window.is_fullscreen()),
            "{key} {tabs}"
        );
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
    }
}

/// While a closed panel fades, Tab passes over its controls and a screen
/// reader no longer hears of them.
#[gpui::test]
fn a_leaving_panel_is_only_a_picture(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    cx.simulate_accessibility_activation();
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    press(cx, "v");
    let stops = |cx: &mut VisualTestContext| {
        let mut seen = Vec::new();
        for _ in 0..30 {
            press(cx, "tab");
            seen.push(super::journey::focused_label(cx));
        }
        seen
    };
    let tree = a11y(cx);
    assert!(tree.contains("Larger subtitles"), "{tree}");
    assert!(stops(cx).iter().any(|s| s.contains("Larger subtitles")));
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    press(cx, "v");
    assert!(cx.debug_bounds("panel-leaving").is_some());
    assert!(!stops(cx).iter().any(|s| s.contains("Larger subtitles")));
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    assert!(cx.debug_bounds("panel-leaving").is_some(), "still fading");
    let heard = heard(&tree, tree["root"].as_str().unwrap());
    assert!(heard.contains("Video: "), "{heard}");
    assert!(!heard.contains("Larger subtitles"), "{heard}");
}

/// A question about another cut takes the keys: Enter or Space answers it,
/// Tab reaches both answers, and Escape keeps what plays.
#[gpui::test]
fn another_cut_is_answered_with_the_keys(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    cx.simulate_accessibility_activation();
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    let ask = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.panel = Some(crate::ui::controls::Panel::Sources);
            s.player_focus.focus(window, cx);
            s.session.as_mut().unwrap().switcher.confirm =
                Some((9, "The runtimes differ by 5 min".into()));
            cx.notify();
        });
        cx.run_until_parked();
    };
    let asked = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            assert!(s.panel.is_some(), "the panel stays");
            s.session.as_ref().unwrap().switcher.confirm.is_some()
        })
    };
    ask(cx);
    press(cx, "escape");
    assert!(!asked(cx));
    ask(cx);
    let mut seen = Vec::new();
    while !seen
        .iter()
        .any(|s: &String| s.contains("Keep the current source"))
    {
        assert!(seen.len() < 30, "{seen:?}");
        press(cx, "tab");
        seen.push(super::journey::focused_label(cx));
    }
    assert!(
        seen.iter()
            .any(|s| s.contains("Play it from the beginning"))
    );
    press(cx, "space");
    assert!(!asked(cx), "kept");
}

/// TMDB does not answer a Play: after a while the opening offers to ask
/// again, and Stop stays where it was.
#[gpui::test]
fn a_lookup_that_hangs_can_be_asked_again(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.discover.mute_sources = true;
        s.show_discover(window, cx);
        let hit = torflix_providers::tmdb::Hit {
            id: 7,
            kind: torflix_providers::Kind::Movie,
            name: "Harbour".into(),
            year: None,
            overview: String::new(),
            poster: None,
        };
        s.look_up(hit, true, window, cx);
    });
    cx.run_until_parked();
    let stop = cx.debug_bounds("handoff-stop").expect("Stop");
    assert!(cx.debug_bounds("handoff-again").is_none());
    let wait = |cx: &mut VisualTestContext| {
        for _ in 0..13 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
    };
    wait(cx);
    assert_eq!(cx.debug_bounds("handoff-stop"), Some(stop));
    assert!(a11y(cx).contains("TMDB has not answered yet"));
    super::click(cx, "handoff-again");
    cx.run_until_parked();
    assert!(cx.debug_bounds("handoff-again").is_none(), "asked anew");
    assert!(a11y(cx).contains("Looking it up"));
    wait(cx);
    assert!(cx.debug_bounds("handoff-again").is_some());
    press(cx, "escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
}

/// The names a screen reader is given under node `id` of `tree`: none under
/// a picture, whose node is hidden (as `style`'s own test holds).
fn heard(tree: &serde_json::Value, id: &str) -> String {
    let node = &tree["nodes"][id];
    if node["element_id"]
        .as_str()
        .is_some_and(|e| e.contains("\"picture\""))
    {
        return String::new();
    }
    let mut names = node["aria"]["label"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    for child in node["children"].as_array().into_iter().flatten() {
        names.push('\n');
        names.push_str(&heard(tree, child.as_str().unwrap()));
    }
    names
}

/// Series chosen in a genre asks the catalog for series: the first page is
/// full of them, and so is the next.
#[gpui::test]
fn a_genre_of_series_starts_with_series(cx: &mut TestAppContext) {
    use torflix_providers::Kind;
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.browse_catalog = |_, _, _, kind, page| {
            let hit = |id: u64, name: &str, kind| torflix_providers::tmdb::Hit {
                id,
                kind,
                name: name.into(),
                year: Some(2020),
                overview: String::new(),
                poster: None,
            };
            Ok(match (kind, page) {
                (None, 1) => vec![hit(10, "Big Laughs", Kind::Movie)],
                (Some(Kind::Series), 1) => vec![hit(12, "Sitcom Street", Kind::Series)],
                (Some(Kind::Series), 2) => vec![hit(13, "Office Hours", Kind::Series)],
                _ => Vec::new(),
            }
            .into())
        };
        s.choose_genre(Some("Comedy".into()), window, cx);
    });
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let names = s.discover.hits.iter().map(|h| h.name.clone());
            names.collect::<Vec<_>>()
        })
    };
    assert_eq!(shown(cx), ["Big Laughs"]);
    super::click(cx, "filter-series");
    cx.run_until_parked();
    assert_eq!(shown(cx), ["Sitcom Street"]);
    assert!(cx.debug_bounds("results-empty").is_none());
    super::click(cx, "browse-more");
    cx.run_until_parked();
    assert_eq!(shown(cx), ["Sitcom Street", "Office Hours"]);
    super::click(cx, "filter-all");
    cx.run_until_parked();
    assert_eq!(shown(cx), ["Big Laughs"]);
}

/// A source taking over is a switch with its own words, on the picture or
/// between the two files, and never an opening again.
#[gpui::test]
fn a_switch_is_never_an_opening_again(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    shell.update(cx, |s, cx| {
        let switcher = &mut s.session.as_mut().unwrap().switcher;
        switcher.status = "Opening 1080p WEB".into();
        switcher.pending = Some(crate::ui::switching::Pending {
            cancel: Default::default(),
            settled: Default::default(),
            token: "switch-x".into(),
            label: "1080p WEB".into(),
            info_hash: "e".repeat(40),
            file: 0,
            origin: None,
            delays: Vec::new(),
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-switching").is_some());
    // The new file loads: the player has no time to tell for a moment.
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            clock: clock + 1.,
            generation: 1,
            starving: true,
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx);
        assert!(!s.opening());
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-switching").is_some());
    assert!(cx.debug_bounds("player-opening").is_none());
    // Escape is not a way to give up an opening then: nothing is stopped.
    let _ = sent.try_iter().count();
    shell.update_in(cx, |s, window, cx| {
        s.panel = Some(crate::ui::controls::Panel::Sources);
        s.player_focus.focus(window, cx);
    });
    press(cx, "escape");
    assert!(!sent.try_iter().any(|a| a == Action::Quit));
    shell.read_with(cx, |s, _| assert!(s.panel.is_none()));
}

/// One Escape gives up an opening whatever is open over it and whatever
/// has the keys.
#[gpui::test]
fn escape_gives_up_an_opening_over_any_panel(cx: &mut TestAppContext) {
    for key in ["o", "i", "l", "v"] {
        for (tabs, fullscreen) in [(0, false), (1, false), (0, true), (3, true)] {
            let (store, first, _second) = two_episodes();
            let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
            let sent = fake_player(&shell, cx);
            play_work(&shell, cx, first);
            shell.update_in(cx, |s, window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                let state = Snapshot {
                    clock: 12.,
                    starving: true,
                    ..Default::default()
                };
                s.handle(Event::Snapshot(Box::new(state)), window, cx)
            });
            cx.run_until_parked();
            press(cx, key);
            for _ in 0..tabs {
                press(cx, "tab");
            }
            let _ = sent.try_iter().count();
            press(cx, "escape");
            assert!(
                sent.try_iter().any(|a| a == Action::Quit),
                "{key}, {tabs} tabs, fullscreen {fullscreen}"
            );
        }
    }
}

/// Screen readers follow the ring through a player list, and the ring goes
/// when a button outside the list takes the keys.
#[gpui::test]
fn a_player_lists_ring_is_followed_and_leaves_with_the_keys(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let _sent = super::fake_session(&shell, cx);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            super::tracks_snapshot(&super::bilingual(1, Some(1))),
            window,
            cx,
        );
        s.session.as_mut().unwrap().opened = true;
        s.player_focus.focus(window, cx);
    });
    press(cx, "v");
    for (key, name) in [("home", "Off"), ("down", "English"), ("up", "Off")] {
        press(cx, key);
        let row = followed(cx);
        assert!(row.contains(name), "after {key}: {row}");
    }
    press(cx, "tab");
    assert!(!followed(cx).contains("\"Off\""), "the keys are elsewhere");
}

/// A control pressed with the mouse does not keep the keys: the bar goes as
/// the pointer leaves it, and Space is Pause, not that control again.
#[gpui::test]
fn a_pressed_control_lets_the_bar_go(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = super::fake_session(&shell, cx);
    super::snapshot(&shell, cx, 0., 30., 1500.);
    press(cx, "f");
    let bar = |cx: &mut VisualTestContext| cx.update(|w, cx| shell.read(cx).bar_visible(w, cx));
    let middle = cx.debug_bounds("video-input").unwrap().center();
    for control in ["Seek(10)", "Pause", "mute", "bar-subtitles"] {
        let at = cx.debug_bounds(control).expect(control).center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        super::click(cx, control);
        assert!(bar(cx), "{control}");
        if control == "bar-subtitles" {
            super::click(cx, control);
        }
        cx.simulate_mouse_move(middle, None, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(!bar(cx), "{control}: the pointer left");
        let _ = sent.try_iter().count();
        press(cx, "space");
        assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Pause]);
    }
}

/// A bar that fades out from under a pointer at rest is gone, and a key with
/// the pointer there shows it for its while.
#[gpui::test]
fn a_bar_that_faded_stays_away(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let _sent = super::fake_session(&shell, cx);
    super::snapshot(&shell, cx, 0., 30., 1500.);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    press(cx, "f");
    let bar = |cx: &mut VisualTestContext| cx.update(|w, cx| shell.read(cx).bar_visible(w, cx));
    let seek = cx.debug_bounds("seek").unwrap().center();
    cx.simulate_mouse_move(seek, None, gpui::Modifiers::default());
    cx.executor().advance_clock(Duration::from_millis(3010));
    cx.run_until_parked();
    assert!(!bar(cx));
    assert!(cx.debug_bounds("bar-gone").is_some(), "still fading");
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(!bar(cx));
    }
    assert!(cx.debug_bounds("seek").is_none());
    let there = seek + gpui::point(gpui::px(1.), gpui::px(0.));
    cx.simulate_mouse_move(there, None, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(bar(cx), "a movement brings it back");
    press(cx, "x");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bar(cx), "a key keeps it");
}

/// A slider pressed with the mouse takes the keys from a button reached with
/// Tab, and a press let go before the next frame holds nothing.
#[gpui::test]
fn a_pressed_slider_lets_the_bar_go(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let _sent = super::fake_session(&shell, cx);
    super::snapshot(&shell, cx, 0., 30., 1500.);
    let middle = cx.debug_bounds("video-input").unwrap().center();
    for slider in ["seek", "volume"] {
        press(cx, "tab");
        press(cx, "tab");
        shell.update_in(cx, |s, window, cx| assert!(s.control_focused(window, cx)));
        super::click(cx, slider);
        cx.simulate_mouse_move(middle, None, gpui::Modifiers::default());
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| {
            assert!(!s.bar_visible(window, cx), "{slider}");
            s.show_controls(window, cx);
        });
        cx.run_until_parked();
    }
}

/// Fullscreen that began by itself, or a page come back to, hides the
/// pointer as well: no movement here is needed first.
#[gpui::test]
fn the_pointer_hides_however_fullscreen_began(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let _sent = super::fake_session(&shell, cx);
    super::snapshot(&shell, cx, 0., 30., 1500.);
    cx.update(|window, _| window.toggle_fullscreen());
    let hides = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.chrome.cursor_hides);
    let mut clock = 1.;
    let mut quiet = |cx: &mut VisualTestContext| {
        super::snapshot(&shell, cx, clock, 30. + clock, 1500.);
        clock += 1.;
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(3010));
        cx.run_until_parked();
    };
    let before = hides(cx);
    quiet(cx);
    assert_eq!(hides(cx), before + 1);
    // Away from the bar, where the pointer is in use, and back with a key.
    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    cx.run_until_parked();
    let seek = cx.debug_bounds("seek").expect("the bar").center();
    cx.simulate_mouse_move(seek, None, gpui::Modifiers::default());
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    quiet(cx);
    let before = hides(cx);
    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    quiet(cx);
    assert_eq!(hides(cx), before + 1);
    let bar = cx.update(|window, cx| shell.read(cx).bar_visible(window, cx));
    assert!(
        !bar,
        "nor does the bar wait for a pointer that is elsewhere"
    );
}

/// Subtitles make way for the bar and go back after it. Nothing moves with
/// none shown.
#[gpui::test]
fn subtitles_stand_above_the_bar(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = super::fake_session(&shell, cx);
    let show = |cx: &mut VisualTestContext, subtitle: Option<i64>| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                super::tracks_snapshot(&super::bilingual(1, subtitle)),
                window,
                cx,
            );
            s.session.as_mut().unwrap().opened = true;
            s.show_controls(window, cx);
        });
        cx.run_until_parked();
        let shown = sent.try_iter().collect::<Vec<_>>();
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        (shown, sent.try_iter().collect::<Vec<_>>())
    };
    assert_eq!(show(cx, None), (vec![], vec![]));
    let (up, down) = show(cx, Some(1));
    let height = cx.update(|window, _| f32::from(window.viewport_size().height));
    let [Action::Covered(share)] = up[..] else {
        panic!("{up:?}");
    };
    let rows = height * f32::from(share) / 100.;
    assert!((110. ..110. + height / 100.).contains(&rows), "{rows}");
    assert_eq!(down, [Action::Covered(0)]);
}

/// Subtitles are moved from their panel as from the keys, and the next title
/// has them there too.
#[gpui::test]
fn subtitles_are_moved_from_their_panel(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = super::fake_session(&shell, cx);
    press(cx, "v");
    let _ = sent.try_iter().count();
    super::click(cx, "subtitles-raise");
    super::click(cx, "subtitles-raise");
    super::click(cx, "subtitles-lower");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [5, 10, 5].map(Action::SubtitleLift)
    );
    press(cx, "shift-up");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleLift(10)]
    );
    shell.read_with(cx, |s, _| assert_eq!(s.settings.subtitle_lift, 10));
}

/// Subtitles change size while they are watched, and stay so.
#[gpui::test]
fn subtitles_are_sized_from_their_panel(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = super::fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            super::tracks_snapshot(&super::bilingual(1, Some(1))),
            window,
            cx,
        );
        s.player_focus.focus(window, cx);
    });
    press(cx, "v");
    let _ = sent.try_iter().count();
    super::click(cx, "subtitles-larger");
    super::click(cx, "subtitles-larger");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleSize(125), Action::SubtitleSize(150)]
    );
    shell.read_with(cx, |s, _| assert_eq!(s.settings.subtitle_size, 150));
}

/// The next episode's source is still to be found when this one ends in
/// fullscreen: the screen is kept through the search, the opening and the
/// first picture.
#[gpui::test]
fn a_next_episode_found_keeps_fullscreen_to_its_first_picture(cx: &mut TestAppContext) {
    use torflix_providers::search::Event as SearchEvent;
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    let first = playing(&shell, cx).expect("the first episode plays");
    cx.update(|window, _| window.toggle_fullscreen());
    let left = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = left.clone();
    let _watch = cx.update(|window, cx| {
        window.observe(&shell, cx, move |_, window, _| {
            seen.set(seen.get() || !window.is_fullscreen())
        })
    });
    let (_answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        s.discover.mute_sources = true;
    });
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| assert!(s.finding_next()));
    // Its source is found, and answers.
    let found = shell.update_in(cx, |s, window, cx| {
        let candidates = vec![candidate(
            "Coastline.S01E02.1080p.WEB.x264",
            'b',
            "torznab",
            40,
            torflix_core::policy::release::Confidence::High,
        )];
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates,
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        search.ranked[0].index
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-up-next").is_some(), "still held");
    shell.update_in(cx, |s, window, cx| {
        s.checked(found, pack('b'), 1, window, cx)
    });
    for _ in 0..4 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let second = playing(&shell, cx).expect("the next episode plays");
    assert_ne!(first, second);
    play_through(&shell, cx, &mut clock, 0., 5.);
    assert!(cx.update(|window, _| window.is_fullscreen()));
    assert!(!left.get(), "it never left fullscreen");
}

/// Play best match and a source's own Play hold the screen as every other
/// Play does, within 100 ms, and Escape stops them on the page.
#[gpui::test]
fn plays_from_the_source_list_are_answered_within_100_ms(cx: &mut TestAppContext) {
    use torflix_providers::search::Event as SearchEvent;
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
    let _sent = fake_player(&shell, cx);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(2400.)));
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = true;
        s.discover.mute_sources = true;
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    let (_answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
    });
    cx.simulate_keystrokes("f");
    shell.update_in(cx, |s, window, cx| {
        let candidates = vec![candidate(
            "Coastline.S01E01.1080p.WEB.x264",
            'a',
            "torznab",
            40,
            torflix_core::policy::release::Confidence::High,
        )];
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates,
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
    });
    cx.run_until_parked();
    for button in ["play-best", "source-play-0"] {
        let at = cx.debug_bounds(button).expect(button).center();
        let pressed = std::time::Instant::now();
        super::journey::click_frame(cx, at);
        let took = pressed.elapsed();
        assert!(cx.debug_bounds("player-opening").is_some(), "{button}");
        assert!(took < Duration::from_millis(100), "{button}: {took:?}");
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("player-opening").is_some(),
            "{button}: held"
        );
        press(cx, "escape");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.page, Page::Title, "{button}");
            assert!(!s.handoff && !s.starting(), "{button}");
        });
    }
}

/// Tab leaves the welcome's genres for its buttons in the order they are
/// laid out, each pressed with Enter, and then for the shelves.
#[gpui::test]
fn tab_goes_through_the_welcome_in_its_order(cx: &mut TestAppContext) {
    // Over a Home with shelves, which Tab reaches after the last of them.
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.welcome = Some(crate::ui::welcome::Welcome::new(cx));
        cx.notify();
        s.focus_welcome(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_accessibility_activation();
    let on = |cx: &mut VisualTestContext| {
        let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
        let id = tree["gpui_focus"].as_str().unwrap_or_default().to_owned();
        tree["nodes"][&id]["aria"]["label"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let mut seen = vec![on(cx)];
    for _ in 0..6 {
        press(cx, "tab");
        seen.push(on(cx));
    }
    assert!(seen[0].starts_with("Genres you like"), "{seen:?}");
    assert_eq!(
        seen[1..],
        [
            "Bring in a history…",
            "Rate some series…",
            "Connect TMDB for search and suggestions",
            "Set up sources in Settings",
            "Done",
            "Skip"
        ]
    );
    press(cx, "tab");
    assert_eq!(super::focused(&shell, cx), Some(0), "then the shelves");
    press(cx, "shift-tab");
    assert_eq!(on(cx), "Skip", "and back the same way");
    press(cx, "shift-tab");
    press(cx, "enter");
    shell.read_with(cx, |s, _| assert!(s.welcome.is_none(), "Done was pressed"));
}

/// Suggestions that arrive while the viewer reads the welcome neither take
/// the keys nor scroll it away.
#[gpui::test]
fn news_from_the_background_leaves_the_welcome_in_view(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    store
        .run_blocking(|r| {
            let ada = r.profiles()?[0].id;
            let mut settings = r.profile_settings(ada)?;
            settings.started = false;
            r.save_profile_settings(ada, &settings)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(500.)));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.focus_welcome(window, cx));
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.update_in(cx, |s, window, _| {
        assert!(!s.shelves.is_empty());
        let welcome = s.welcome.as_ref().expect("a first run");
        assert!(welcome.focus.is_focused(window));
        assert_eq!(s.page_glide.target(&s.page_scroll).y, gpui::px(0.));
        assert_eq!(s.page_scroll.offset().y, gpui::px(0.));
    });
}

/// An episode told of still plays from its notification once its series is
/// followed no more.
#[gpui::test]
fn a_notification_plays_after_its_series_is_unfollowed(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[episode(1, "Pilot", Some("2020-01-01"), None)],
            )?;
            let ada = r.profiles()?[0].id;
            r.follow(ada, id)?;
            r.notify(
                ada,
                &format!("release:{id}:1:1"),
                "release",
                "New episode: Coastline S1 E1",
                "A source was found",
            )?;
            r.unfollow(ada, id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let (_answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
    });
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    super::click(cx, "notification-play-0");
    shell.read_with(cx, |s, _| {
        assert!(s.handoff);
        assert_eq!(
            s.handoff_title().as_deref(),
            Some("Coastline · S1 E1 · Pilot")
        );
    });
}

/// A failed update says what it means; what went wrong waits in Details.
#[gpui::test]
fn a_failed_update_keeps_its_error_behind_details(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Device, window, cx);
        let error = torflix_update::Error::Offline("dns error: 11001".into());
        s.update_status(crate::updates::failed_status(&error), false, cx)
    });
    let tree = a11y(cx);
    assert!(tree.contains("could not reach GitHub. Check the connection"));
    assert!(!tree.contains("dns error"));
    let details = "update-details";
    shell.update_in(cx, |s, _, cx| {
        s.settings_page.scroll.scroll_to_item(1);
        cx.notify();
    });
    super::click(cx, details);
    assert!(a11y(cx).contains("dns error: 11001"));
}

/// A title left partway plays from its beginning when asked, and one that
/// is in the library says so in search results.
#[gpui::test]
fn a_title_left_partway_plays_from_its_beginning(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 100.);
    end(&shell, cx, End::Stopped);
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    let time = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.session.as_ref().and_then(|s| s.state.time))
    };
    super::click(cx, "lead-play");
    assert!(time(&shell, cx).is_some_and(|t| t > 60.), "resumes");
    end(&shell, cx, End::Stopped);
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    super::click(cx, "lead-restart");
    assert_eq!(time(&shell, cx), Some(0.));
    end(&shell, cx, End::Stopped);
    shell.update(cx, |s, _| {
        s.discover.all_hits = vec![torflix_providers::tmdb::Hit {
            id: 100,
            kind: torflix_providers::Kind::Series,
            name: "Coastline".into(),
            year: Some(2020),
            overview: String::new(),
            poster: None,
        }];
        s.filter_results();
        let cards = s.result_cards();
        assert_eq!(
            cards[0].badge.as_ref().map(|b| b.text.as_ref()),
            Some("In your library")
        );
    });
}

/// A panel belongs to the title it was opened over: the next title, asked
/// for afresh or playing on from this one, starts without it, and its bar
/// goes away by itself.
#[gpui::test]
fn a_panel_closes_with_the_title_it_was_open_over(cx: &mut TestAppContext) {
    for key in ["v", "l", "i", "o"] {
        for onward in [false, true] {
            let what = format!("{key}, onward: {onward}");
            let (store, first, second) = two_episodes();
            let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
            let _sent = fake_player(&shell, cx);
            cx.update(|_, cx| cx.set_reduce_motion(false));
            let mut clock = 0.;
            play_work(&shell, cx, first);
            play_through(&shell, cx, &mut clock, 0., 30.);
            press(cx, key);
            assert!(cx.debug_bounds("panel-layer").is_some(), "{what}");
            if onward {
                press(cx, "n");
                end(&shell, cx, End::Stopped);
                assert_eq!(playing(&shell, cx), Some(second), "{what}");
            } else {
                end(&shell, cx, End::Stopped);
                play_work(&shell, cx, second);
            }
            shell.read_with(cx, |s, _| assert!(s.panel.is_none(), "{what}"));
            assert!(cx.debug_bounds("panel-layer").is_none(), "{what}");
            assert!(cx.debug_bounds("panel-leaving").is_none(), "{what}");
            play_through(&shell, cx, &mut clock, 0., 5.);
            cx.executor().advance_clock(Duration::from_secs(10));
            cx.run_until_parked();
            shell.update_in(cx, |s, window, cx| {
                assert!(!s.bar_visible(window, cx), "{what}")
            });
        }
    }
}

/// Quiet lasts as long as one title goes on to the next. Given up there,
/// the title started afresh after it is heard.
#[gpui::test]
fn quiet_ends_with_a_next_episode_given_up(cx: &mut TestAppContext) {
    let mute = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update(cx, |s, _| s.session.as_mut().unwrap().state.muted = true)
    };
    let muted = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.session.as_ref().unwrap().state.muted)
    };
    // Up next asks on the whole screen: taken, it is as quiet; answered
    // with Back, what plays later is not.
    for take in [true, false] {
        let (store, first, second) = two_episodes();
        let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
        shell.update(cx, |s, _| s.settings.autoplay = false);
        let _sent = fake_player(&shell, cx);
        let mut clock = 0.;
        play_work(&shell, cx, first);
        cx.update(|window, _| window.toggle_fullscreen());
        play_through(&shell, cx, &mut clock, 0., 600.);
        mute(&shell, cx);
        end(&shell, cx, End::Natural);
        shell.read_with(cx, |s, _| assert!(s.next_asks.is_some()));
        press(cx, if take { "enter" } else { "escape" });
        if !take {
            assert_eq!(playing(&shell, cx), None);
            play_work(&shell, cx, second);
        }
        assert_eq!(playing(&shell, cx), Some(second));
        assert_eq!(muted(&shell, cx), take);
    }
    // The next episode's page looks for a source: Escape while it does, or
    // none found.
    for found_nothing in [false, true] {
        let (store, _ada) = ada_store(false);
        let saved = store
            .run_blocking(|r| {
                let id = r.save_catalog(
                    &series("Coastline", "100"),
                    &[
                        episode(1, "Pilot", Some("2020-01-01"), None),
                        episode(2, "Lies", Some("2020-01-08"), None),
                    ],
                )?;
                Ok(r.catalog(id)?.unwrap())
            })
            .unwrap();
        let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
        let _sent = fake_player(&shell, cx);
        shell.update_in(cx, |s, window, cx| {
            s.show_title(saved, None, false, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        find_and_save(&shell, cx, 1, 0);
        let first = playing(&shell, cx).expect("the first episode plays");
        let (answer, events) = async_channel::unbounded();
        shell.update(cx, |s, _| {
            s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
        });
        let mut clock = 0.;
        play_through(&shell, cx, &mut clock, 0., 30.);
        mute(&shell, cx);
        press(cx, "n");
        end(&shell, cx, End::Stopped);
        shell.read_with(cx, |s, _| assert!(s.finding_next()));
        if found_nothing {
            answer
                .send_blocking(torflix_providers::search::Event::Done)
                .unwrap();
            cx.run_until_parked();
        } else {
            press(cx, "escape");
        }
        shell.read_with(cx, |s, _| {
            assert!(!s.handoff && s.session.is_none(), "{found_nothing}")
        });
        play_work(&shell, cx, first);
        assert!(!muted(&shell, cx), "nothing found: {found_nothing}");
    }
}
