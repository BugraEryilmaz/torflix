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
use super::{a11y, candidate, open, open_store, pack, play_through};
use crate::ui::home::{Page, Shell};
use crate::ui::playback::Event;

/// A picture at 30 s that waits for data, or does not.
fn waits(shell: &Entity<Shell>, cx: &mut VisualTestContext, starving: bool, clock: f64) {
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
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

fn press(cx: &mut VisualTestContext, key: &'static str) {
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
    end(&shell, cx, End::Natural);
    for _ in 0..4 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(playing(&shell, cx), Some(second), "the next episode plays");
    assert!(cx.update(|window, _| window.is_fullscreen()));
    play_through(&shell, cx, &mut clock, 0., 5.);
    assert!(cx.update(|window, _| window.is_fullscreen()), "and stays");
    assert!(!left.get(), "it never left fullscreen");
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
    opening(12., cx);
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
        session.state.time = None;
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
        assert_eq!(s.now_playing().expect("shown").title, "Coastline S01E01");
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
