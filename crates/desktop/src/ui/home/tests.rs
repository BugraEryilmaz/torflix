//! Headless tests: GPUI's test platform opens no real window, takes no focus
//! and simulates input and screen readers in process.

use std::sync::mpsc;

use gpui::{Entity, TestAppContext, VisualTestContext, size};
use torflix_core::policy::watch::End;
use torflix_core::{Framing, ProfileId, ProfileSettings, WorkId};
use torflix_player::{Action, Snapshot, Track, TrackKind};
use torflix_store::{Db, Store};

use super::*;
use crate::platform::credentials::Credentials;
use crate::ui::playback::{Event, Saving, Session};

fn memory_store() -> Store {
    Store::inline(Db::open_in_memory().unwrap())
}

fn services(store: Store, samples: usize) -> Services {
    Services {
        store,
        credentials: Credentials::session_only("tests use no credential store".into()),
        paths: Paths::under(&std::env::temp_dir().join("torflix-test")),
        config: Config {
            peers: Vec::new(),
            cache: None,
            limit: None,
        },
        samples,
        artwork_delay: Duration::ZERO,
    }
}

/// Opens the window on `store`, with `profile` active if given.
fn open_store<'a>(
    cx: &'a mut TestAppContext,
    store: Store,
    samples: usize,
    profile: Option<&str>,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.update(bind_keys);
    let start = Start::load(&store, profile.map(str::to_owned)).unwrap();
    let services = services(store, samples);
    cx.add_window_view(move |window, cx| Shell::new(services, start, window, cx))
}

/// Opens the window with the profile Ada active and `samples` generated cards.
fn open(cx: &mut TestAppContext, samples: usize) -> (Entity<Shell>, &mut VisualTestContext) {
    open_store(cx, memory_store(), samples, Some("Ada"))
}

fn focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<usize> {
    cx.update(|window, cx| {
        shell
            .read(cx)
            .shelves
            .iter()
            .position(|s| s.focus.is_focused(window))
    })
}

fn selection(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (usize, usize) {
    shell.read_with(cx, |s, _| (s.current, s.shelves[s.current].selected))
}

fn a11y(cx: &mut VisualTestContext) -> String {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, _| window.debug_a11y_tree_json())
        .expect("accessibility is active")
}

/// Starts a session on the card at `shelf`, `item` with no libmpv behind it.
/// The test reads what the player would have been sent.
fn session_on(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    shelf: usize,
    item: usize,
) -> mpsc::Receiver<Action> {
    let (actions, sent) = mpsc::channel();
    shell.update_in(cx, |s, window, cx| {
        // As `activate` does before `play`.
        s.select(shelf, item, window, cx);
        let work = &s.shelves[shelf].works[item];
        let mut session = Session::fake(work.id, &work.title, actions);
        if let (Some(id), Some(profile)) = (work.work, &s.profile) {
            session.saving = Some(Saving {
                profile: profile.id,
                work: id,
                revision: Some(0),
            });
        }
        session.state = Snapshot {
            position: "0:30 / 1:40".into(),
            ..Default::default()
        };
        s.session = Some(session);
        s.show_controls(window, cx);
    });
    cx.run_until_parked();
    sent
}

fn fake_session(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> mpsc::Receiver<Action> {
    session_on(shell, cx, 1, 3)
}

fn snapshot(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    clock: f64,
    time: f64,
    duration: f64,
) {
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                clock,
                time: Some(time),
                duration: Some(duration),
                ..Default::default()
            })),
            window,
            cx,
        )
    });
}

/// Plays from `from` to `to` seconds in half-second samples.
fn play_through(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    clock: &mut f64,
    from: f64,
    to: f64,
) {
    let mut time = from;
    while time <= to {
        snapshot(shell, cx, *clock, time, 600.);
        time += 0.5;
        *clock += 0.5;
    }
    cx.run_until_parked();
}

#[gpui::test]
fn arrows_move_within_and_between_shelves(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    assert_eq!(focused(&shell, cx), Some(0));
    cx.simulate_keystrokes("right right");
    assert_eq!(selection(&shell, cx), (0, 2));
    // Down keeps the screen column.
    cx.simulate_keystrokes("down");
    assert_eq!(selection(&shell, cx), (1, 2));
    assert_eq!(focused(&shell, cx), Some(1));
    cx.simulate_keystrokes("end");
    let last = shell.read_with(cx, |s, _| s.shelves[1].works.len() - 1);
    assert_eq!(selection(&shell, cx), (1, last));
    cx.simulate_keystrokes("home");
    assert_eq!(selection(&shell, cx), (1, 0));
    // Moving past either end stays put.
    cx.simulate_keystrokes("left up up");
    assert_eq!(selection(&shell, cx), (0, 0));
}

#[gpui::test]
fn tab_moves_between_shelves_and_keeps_each_selection(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    cx.simulate_keystrokes("right tab right right right");
    assert_eq!(selection(&shell, cx), (1, 3));
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(selection(&shell, cx), (0, 1));
    assert_eq!(focused(&shell, cx), Some(0));
}

#[gpui::test]
fn the_selected_card_stays_in_view_at_any_width(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 2000);
    for width in [520., 1280., 3440.] {
        cx.simulate_resize(size(px(width), px(800.)));
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| {
            let last = s.shelves.len() - 1;
            s.select(last, 1500, window, cx)
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let shelf = &s.shelves[s.current];
            let (left, viewport) = shelf.viewport();
            assert!(viewport > 0. && viewport < width, "{width}: {viewport}");
            let card = shelf.selected as f32 * STRIDE;
            assert!(left <= card && card + CARD_WIDTH <= left + viewport + 0.5);
        });
    }
}

#[gpui::test]
fn screen_readers_see_labelled_virtualized_shelves(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 2000);
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    for shelf in [
        "Continue Watching",
        "Up Next",
        "Newly Available",
        "Recommended",
    ] {
        assert!(tree.contains(shelf), "{shelf} missing");
    }
    // Every label carries the whole title, however the card truncates it.
    let long = shell.read_with(cx, |s, _| {
        s.shelves
            .iter()
            .flat_map(|s| s.works.iter().take(4))
            .map(|w| w.title.clone())
            .max_by_key(|t| t.len())
            .unwrap()
    });
    assert!(long.len() > 60, "{long}");
    assert!(tree.contains(long.as_ref()), "{long} missing");
    // Only cards near the viewport exist, not 2000.
    let options = tree.matches("ListBoxOption").count();
    assert!((10..200).contains(&options), "{options} options");
}

#[gpui::test]
fn player_keys_reach_libmpv_and_fullscreen_belongs_to_the_window(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    let player_focused = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).player_focus.is_focused(window))
    };
    assert!(player_focused(&shell, cx));
    cx.simulate_keystrokes("space right 2");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Pause, Action::Seek(10), Action::Fill]
    );

    cx.simulate_keystrokes("f");
    assert!(cx.update(|window, _| window.is_fullscreen()));
    assert!(sent.try_recv().is_err(), "fullscreen is not libmpv's");
    let bar = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).bar_visible(window, cx))
    };
    assert!(bar(&shell, cx));
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert!(!bar(&shell, cx), "the bar hides after a quiet spell");
    cx.simulate_keystrokes("x");
    assert!(bar(&shell, cx), "any key shows it again");
    assert!(player_focused(&shell, cx), "focus survives fullscreen");

    cx.simulate_keystrokes("escape");
    assert!(!cx.update(|window, _| window.is_fullscreen()));
    assert!(bar(&shell, cx));
    assert!(player_focused(&shell, cx));
}

#[gpui::test]
fn the_player_page_is_accessible(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("i");
    let tree = a11y(cx);
    for name in [
        "Playback",
        "Back to Home",
        "Pause playback",
        "Fullscreen",
        "Stop playback",
        "Framing and diagnostics",
        "Fit picture",
        "0:30 / 1:40",
    ] {
        assert!(tree.contains(name), "{name} missing");
    }
}

#[gpui::test]
fn live_progress_reaches_the_card_and_focus_returns_after_fullscreen(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                time: Some(30.),
                duration: Some(100.),
                ..Default::default()
            })),
            window,
            cx,
        )
    });
    // Home shows the progress while the title keeps playing.
    cx.simulate_keystrokes("h");
    assert_eq!(focused(&shell, cx), Some(1));
    let label = shell.read_with(cx, |s, _| s.shelves[1].works[3].label());
    assert!(label.contains("30% watched"), "{label}");

    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    cx.simulate_keystrokes("f");
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    assert!(!cx.update(|window, _| window.is_fullscreen()));
    shell.read_with(cx, |s, _| {
        assert!(s.page == Page::Home && s.session.is_none())
    });
    assert_eq!(selection(&shell, cx), (1, 3));
    assert_eq!(focused(&shell, cx), Some(1));
}

/// Positions, counted from 1, of the rendered cards in a shelf of `size`.
fn rendered_positions(tree: &str, size: usize) -> Vec<usize> {
    let marker = format!("\"size_of_set\": {size}");
    let mut positions = Vec::new();
    let mut rest = tree;
    while let Some(end) = rest.find(&marker) {
        let before = &rest[..end];
        let at = before.rfind("\"position_in_set\": ").expect("a position");
        let digits = &before[at + 19..];
        let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
        positions.push(digits.parse().unwrap());
        rest = &rest[end + marker.len()..];
    }
    positions
}

#[gpui::test]
fn widening_at_the_end_of_a_shelf_renders_the_cards_it_reveals(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 200);
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(520.), px(800.)));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        let last = s.shelves.len() - 1;
        s.select(last, 199, window, cx)
    });
    cx.run_until_parked();
    // Layout clamps the offset to the wider viewport after the cards for this
    // frame were chosen.
    cx.simulate_resize(size(px(3440.), px(800.)));
    cx.run_until_parked();
    // Tests have no frame loop, so deliver the frame the shelf asks for.
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let left = shell.read_with(cx, |s, _| s.shelves[s.shelves.len() - 1].viewport().0);
    let first_visible = (left / STRIDE).floor() as usize + 1;
    // The tree of the last frame drawn, without forcing another one.
    let tree = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("accessibility is active");
    let first = rendered_positions(&tree, 200).into_iter().min().unwrap();
    assert!(
        first <= first_visible,
        "cards from {first}, view from {first_visible}"
    );
}

#[gpui::test]
fn the_mouse_over_the_video_reaches_the_player(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};

    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    let over_video = point(px(200.), px(200.));
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: over_video,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: over_video,
            modifiers: Modifiers::default(),
            click_count,
        });
    }
    assert!(
        cx.update(|window, _| window.is_fullscreen()),
        "double click"
    );
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    let bar = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).bar_visible(window, cx))
    };
    assert!(!bar(&shell, cx));
    cx.simulate_event(MouseMoveEvent {
        position: point(px(240.), px(220.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    assert!(bar(&shell, cx), "moving over the video shows the bar");
}

#[gpui::test]
fn the_control_bar_fits_the_narrowest_window(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    cx.simulate_resize(size(px(420.), px(480.)));
    cx.run_until_parked();
    for button in ["Pause", "Fullscreen", "Quit"] {
        let bounds = cx.debug_bounds(button).expect(button);
        assert!(
            bounds.right() <= px(420.),
            "{button} ends at {:?}",
            bounds.right()
        );
    }
}

/// A store with Ada and Grace, different settings and one local file.
fn two_profiles(path: Option<&std::path::Path>) -> (Store, ProfileId, ProfileId, WorkId) {
    let db = match path {
        Some(path) => Db::open(path).unwrap(),
        None => Db::open_in_memory().unwrap(),
    };
    let store = Store::inline(db);
    let (ada, grace, work) = store
        .run_blocking(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            r.save_profile_settings(
                ada,
                &ProfileSettings {
                    volume: 40,
                    framing: Framing::Fill,
                    ..Default::default()
                },
            )?;
            let work = r
                .add_local_file(std::path::Path::new("/films/Night_Train.mkv"), 1)?
                .id;
            Ok((ada, grace, work))
        })
        .unwrap();
    (store, ada, grace, work)
}

#[gpui::test]
fn first_launch_names_a_profile(cx: &mut TestAppContext) {
    let (shell, cx) = open_store(cx, memory_store(), 0, None);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Profiles);
        assert!(s.picker.name.is_some(), "the name field opens at once");
    });
    // Escape cannot leave without a profile.
    cx.simulate_keystrokes("escape enter");
    let error = shell.read_with(cx, |s, _| s.picker.error.clone());
    assert_eq!(error, "Enter a name");
    cx.simulate_keystrokes("A d a");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert_eq!(s.profile.as_ref().unwrap().name, "Ada");
        let titles: Vec<_> = s.shelves.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Library"], "an empty library still has a shelf");
    });
    assert_eq!(focused(&shell, cx), Some(0));
}

#[gpui::test]
fn the_picker_chooses_with_arrows_and_shows_each_profile(cx: &mut TestAppContext) {
    let (store, ..) = two_profiles(None);
    let (shell, cx) = open_store(cx, store, 0, None);
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    for name in ["Who's watching?", "Ada", "Grace", "Add profile"] {
        assert!(tree.contains(name), "{name} missing");
    }
    cx.simulate_keystrokes("right enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert_eq!(s.profile.as_ref().unwrap().name, "Grace");
        assert_eq!(s.settings, ProfileSettings::default());
    });
    // P returns to the picker, Escape back to Home.
    cx.simulate_keystrokes("p");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Profiles));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
}

#[gpui::test]
fn profiles_keep_separate_progress_and_settings(cx: &mut TestAppContext) {
    let (store, ada, grace, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    shell.read_with(cx, |s, _| {
        assert_eq!((s.settings.volume, s.settings.framing), (40, Framing::Fill));
        assert_eq!(s.shelves[0].title, "Library");
    });
    let _sent = session_on(&shell, cx, 0, 0);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 61.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    let saved = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!(saved.position_ms, 61_000, "a stop saves the exact position");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.shelves[0].title, "Continue Watching");
        assert!(s.shelves[0].works[0].label().contains("10% watched"));
    });

    shell.update_in(cx, |s, window, cx| s.switch_profile(grace, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.profile.as_ref().unwrap().id, grace);
        assert_eq!(s.settings.volume, 100);
        let titles: Vec<_> = s.shelves.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Library"], "Grace has nothing to continue");
        assert!(!s.shelves[0].works[0].label().contains("watched"));
    });
    // Grace's own playback leaves Ada's resume point alone.
    let _sent = session_on(&shell, cx, 0, 0);
    play_through(&shell, cx, &mut clock, 0., 12.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    let (a, g) = store
        .run_blocking(move |r| Ok((r.progress(ada, work)?, r.progress(grace, work)?)))
        .unwrap();
    assert_eq!((a.position_ms, g.position_ms), (61_000, 12_000));
}

#[gpui::test]
fn a_seek_into_the_credits_does_not_complete(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 30.);
    play_through(&shell, cx, &mut clock, 585., 590.);
    // Checkpoints land while playing, before the stop.
    let during = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!(during.position_ms, 585_000, "the seek saved at once");
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    let saved = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(!saved.watched);
    assert_eq!(saved.position_ms, 590_000);

    // Playing through the final 5% does complete it.
    let _sent = session_on(&shell, cx, 0, 0);
    play_through(&shell, cx, &mut clock, 560., 575.);
    let saved = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(saved.watched);
    assert_eq!(saved.position_ms, 0, "the next play starts over");
}

#[gpui::test]
fn a_seek_that_stops_at_the_end_does_not_complete(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    // Resumed in the credits, 4.5 s played, paused, then +10 s stops at the end.
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 594., 598.5);
    let paused = |clock: f64, time: f64| {
        Event::Snapshot(Box::new(Snapshot {
            clock,
            time: Some(time),
            duration: Some(600.),
            paused: true,
            ..Default::default()
        }))
    };
    shell.update_in(cx, |s, window, cx| {
        s.handle(paused(clock, 598.5), window, cx);
        s.perform(Action::Seek(10), window, cx);
        s.handle(paused(clock + 0.1, 600.), window, cx);
        s.handle(Event::Ended(Ok(End::Natural)), window, cx);
    });
    cx.run_until_parked();
    let saved = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(!saved.watched);
    assert_eq!(saved.position_ms, 594_000, "resumes with time to finish");
}

#[gpui::test]
fn m_marks_the_selected_title_watched_and_unwatched(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    store
        .run_blocking(move |r| {
            r.checkpoint(
                ada,
                work,
                0,
                &torflix_core::policy::watch::Checkpoint {
                    position_ms: 30_000,
                    duration_ms: Some(600_000),
                    completed: false,
                    reason: torflix_core::policy::watch::Reason::Stopped,
                },
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.shelves[0].title, "Continue Watching")
    });
    cx.simulate_keystrokes("m");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let titles: Vec<_> = s.shelves.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            ["Library"],
            "a watched title leaves Continue Watching"
        );
        assert!(s.shelves[0].works[0].label().contains(", watched"));
    });
    assert_eq!(focused(&shell, cx), Some(0));
    cx.simulate_keystrokes("m");
    cx.run_until_parked();
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(!progress.watched);
    assert_eq!(progress.revision, 2);
}

#[gpui::test]
fn a_mark_during_older_playback_wins(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    // Another device or window marked it watched after this playback began.
    store
        .run_blocking(move |r| r.mark(ada, work, true))
        .unwrap();
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 20.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(progress.watched);
    assert_eq!(progress.position_ms, 0, "stale checkpoints were ignored");
}

#[gpui::test]
fn the_profile_track_policy_applies_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.add_files(Vec::new(), window, cx);
    });
    let (actions, sent) = mpsc::channel();
    shell.update_in(cx, |s, _, _| {
        let mut session = Session::fake(1, "Film", actions);
        session.tracks_chosen = false;
        s.session = Some(session);
    });
    let track = |id, kind, language: &str, forced| Track {
        id,
        kind,
        language: Some(language.into()),
        title: None,
        forced,
        default: false,
        selected: false,
    };
    let tracks = vec![
        track(1, TrackKind::Audio, "jpn", false),
        track(1, TrackKind::Subtitle, "eng", true),
        track(2, TrackKind::Subtitle, "eng", false),
    ];
    for _ in 0..2 {
        let tracks = tracks.clone();
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                Event::Snapshot(Box::new(Snapshot {
                    tracks,
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
    }
    // Japanese is not understood by default: full English subtitles.
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Audio(1), Action::Subtitles(2)]
    );
}

#[gpui::test]
fn settings_save_per_profile_and_refuse_invalid_values(cx: &mut TestAppContext) {
    let (store, ada, grace, _) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Grace"));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    let tree = a11y(cx);
    for name in [
        "Spoken language",
        "Languages I understand",
        "Subtitle language",
        "Media cache",
        "TMDB API read access token",
        "Keys are kept until Torflix quits",
    ] {
        assert!(tree.contains(name), "{name} missing");
    }
    shell.update_in(cx, |s, window, cx| {
        s.change_profile(|s| s.audio_language = Some("ja".into()), window, cx);
        s.change_profile(|s| s.volume = 120, window, cx);
        s.change_device(|d| d.cache_limit_mib = 4096, window, cx);
    });
    cx.run_until_parked();
    let notice = shell.read_with(cx, |s, _| s.notice.clone());
    assert!(notice.contains("volume"), "{notice}");
    let (a, g, device) = store
        .run_blocking(move |r| {
            Ok((
                r.profile_settings(ada)?,
                r.profile_settings(grace)?,
                r.device_settings()?,
            ))
        })
        .unwrap();
    assert_eq!(g.audio_language.as_deref(), Some("ja"));
    assert_eq!(g.volume, 100, "the invalid value was refused");
    assert_eq!(a.audio_language, None, "Ada keeps her own");
    assert_eq!(device.cache_limit_mib, 4096);
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
}

#[gpui::test]
fn a_key_pasted_into_settings_stays_out_of_the_tree(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.tmdb.focus.focus(window, cx)
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("s3cret-token\n".into()));
    cx.simulate_keystrokes("ctrl-v");
    let tree = a11y(cx);
    assert!(!tree.contains("s3cret"), "secret fields expose no value");
    cx.simulate_keystrokes("enter");
    shell.read_with(cx, |s, _| {
        assert!(s.settings_page.tmdb.text.is_empty());
        assert!(s.settings_page.tmdb_saved);
        assert!(s.settings_page.key_status.contains("until Torflix quits"));
        assert_eq!(
            s.credentials.get(crate::ui::settings::TMDB).as_deref(),
            Some("s3cret-token")
        );
    });
}

#[gpui::test]
fn quitting_saves_the_position_then_closes_the_database(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torflix.db");
    let (store, ada, _, work) = two_profiles(Some(&path));
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = session_on(&shell, cx, 0, 0);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 47.);
    shell.update(cx, |s, cx| s.quit(cx));
    assert_eq!(sent.try_iter().last(), Some(Action::Quit));
    // The player stops after the request.
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    assert!(store.run_blocking(|r| r.profiles()).is_err(), "closed");
    // Restart.
    let store = Store::inline(Db::open(&path).unwrap());
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!(progress.position_ms, 47_000);
    let settings = store
        .run_blocking(move |r| r.profile_settings(ada))
        .unwrap();
    assert_eq!(settings.volume, 40);
}

#[gpui::test]
fn playback_ending_behind_settings_keeps_settings_open(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_settings(window, cx);
        s.handle(Event::Ended(Ok(End::Natural)), window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none());
        assert_eq!(s.page, Page::Settings);
    });
}

#[gpui::test]
fn choosing_the_current_profile_again_cancels_a_pending_switch(cx: &mut TestAppContext) {
    let (store, ada, grace, _) = two_profiles(None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    shell.update_in(cx, |s, window, cx| {
        s.switch_profile(grace, window, cx);
        assert!(s.after_stop == AfterStop::Switch(grace));
        s.switch_profile(ada, window, cx);
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.profile.as_ref().map(|p| p.id), Some(ada));
        assert!(s.notice.is_empty());
    });
}

#[gpui::test]
fn choosing_the_current_profile_keeps_playing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_profiles(window, cx));
    cx.simulate_keystrokes("enter");
    assert!(sent.try_recv().is_err(), "nothing told the player to stop");
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_some());
        assert_eq!(s.page, Page::Home);
    });
}

fn metainfo(hash: char, files: &[(&str, u64)]) -> torflix_torrent::Metainfo {
    torflix_torrent::Metainfo {
        info_hash: hash.to_string().repeat(40),
        name: "Coastline.S01.1080p.WEB".into(),
        files: files
            .iter()
            .map(|(p, s)| torflix_torrent::TorrentFile::new(*p, *s))
            .collect(),
        bytes: vec![hash as u8; 32],
    }
}

fn pack(hash: char) -> torflix_torrent::Metainfo {
    metainfo(
        hash,
        &[
            (
                "Coastline.S01.1080p.WEB/Coastline.S01E01.1080p.WEB.mkv",
                900_000_000,
            ),
            (
                "Coastline.S01.1080p.WEB/Coastline.S01E02.1080p.WEB.mkv",
                950_000_000,
            ),
            (
                "Coastline.S01.1080p.WEB/Coastline.S01E01.1080p.WEB.en.srt",
                40_000,
            ),
            ("Coastline.S01.1080p.WEB/notes.nfo", 100),
        ],
    )
}

fn resolved(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    metainfo: torflix_torrent::Metainfo,
) {
    shell.update_in(cx, |s, window, cx| s.resolved(Ok(metainfo), window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn importing_a_torrent_chooses_a_file_and_keeps_a_provisional_title(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("i");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Import));
    // Nothing connects to a swarm before the viewer allows it.
    cx.simulate_keystrokes("m a g n e t : enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.import.status.contains("Allow torrent transfers first"));
        assert!(matches!(s.import.stage, crate::ui::import::Stage::Idle));
    });
    assert!(a11y(cx).contains("I understand. Allow torrent transfers"));

    resolved(&shell, cx, pack('a'));
    shell.read_with(cx, |s, _| {
        let crate::ui::import::Stage::Resolved { chosen, videos, .. } = &s.import.stage else {
            panic!("resolved");
        };
        assert_eq!(
            (*chosen, videos.as_slice()),
            (1, &[1, 0][..]),
            "largest first"
        );
        assert_eq!(s.import.title.text, "Coastline S01E02");
    });
    // The first episode has an English sidecar.
    shell.update_in(cx, |s, _, cx| s.choose_file(0, cx));
    assert!(a11y(cx).contains("1 subtitle file load beside it: English."));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.import.title.text, "Coastline S01E01")
    });
    shell.update_in(cx, |s, window, cx| s.confirm_import(window, cx));
    cx.run_until_parked();
    let profile = shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert_eq!(s.notice, "Added “Coastline S01E01”");
        let card = &s.shelves[s.current].works[s.shelves[s.current].selected];
        assert_eq!(card.title, "Coastline S01E01");
        assert!(card.provisional);
        assert_eq!(card.detail, "Torrent");
        s.profile.as_ref().unwrap().id
    });
    let library = store.run_blocking(move |r| r.library(profile)).unwrap();
    assert_eq!(library.len(), 1);
    assert!(matches!(
        library[0].0.kind,
        torflix_core::WorkKind::Torrent { file: 0, .. }
    ));

    // The same file again is a duplicate. A typed title is not provisional.
    cx.simulate_keystrokes("i");
    resolved(&shell, cx, pack('a'));
    shell.update_in(cx, |s, _, cx| s.choose_file(0, cx));
    shell.update_in(cx, |s, window, cx| s.confirm_import(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice, "Already in the library as “Coastline S01E01”")
    });
    cx.simulate_keystrokes("i");
    resolved(&shell, cx, pack('a'));
    shell.update_in(cx, |s, window, cx| s.import.title.focus.focus(window, cx));
    cx.simulate_keystrokes("ctrl-backspace P i l o t enter");
    cx.run_until_parked();
    let library = store.run_blocking(move |r| r.library(profile)).unwrap();
    let pilot = library.iter().find(|(w, _)| w.title == "Pilot").unwrap();
    assert!(!pilot.0.provisional);
}

#[gpui::test]
fn e_corrects_a_title_and_replaces_a_torrent_source(cx: &mut TestAppContext) {
    let store = memory_store();
    let (profile, work) = store
        .run_blocking(|r| {
            let profile = r.create_profile("Ada")?.id;
            let torrent = crate::torrents::chosen(&pack('a'), 1).unwrap();
            let work = r.add_torrent(&torrent, "Coastline S01E02", true)?.work().id;
            r.checkpoint(
                profile,
                work,
                0,
                &torflix_core::policy::watch::Checkpoint {
                    position_ms: 42_000,
                    duration_ms: Some(600_000),
                    completed: false,
                    reason: torflix_core::policy::watch::Reason::Stopped,
                },
            )?;
            Ok((profile, work))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_keystrokes("e");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Import);
        assert_eq!(s.import.title.text, "Coastline S01E02");
    });
    cx.simulate_keystrokes("ctrl-backspace H o m e c o m i n g enter");
    cx.run_until_parked();
    let saved = store.run_blocking(move |r| r.work(work)).unwrap().unwrap();
    assert_eq!(
        (saved.title.as_str(), saved.provisional),
        ("Homecoming", false)
    );
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert_eq!(
            s.shelves[s.current].works[s.shelves[s.current].selected].title,
            "Homecoming"
        );
    });

    // A better release of the same episode keeps its history.
    cx.simulate_keystrokes("e");
    resolved(&shell, cx, pack('b'));
    shell.update_in(cx, |s, window, cx| s.confirm_import(window, cx));
    cx.run_until_parked();
    let saved = store.run_blocking(move |r| r.work(work)).unwrap().unwrap();
    assert!(matches!(
        saved.kind,
        torflix_core::WorkKind::Torrent { ref info_hash, file: 1, .. } if *info_hash == "b".repeat(40)
    ));
    assert_eq!(
        saved.title, "Homecoming",
        "replacing keeps the corrected title"
    );
    let progress = store
        .run_blocking(move |r| r.progress(profile, work))
        .unwrap();
    assert_eq!(progress.position_ms, 42_000);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice, "“Homecoming” plays from the new source")
    });
}

#[gpui::test]
fn events_from_a_stopped_session_are_ignored(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _first = session_on(&shell, cx, 0, 0);
    let old = shell.read_with(cx, |s, _| s.session.as_ref().unwrap().id);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    let _second = session_on(&shell, cx, 0, 0);
    // A late sample from the first session reaches neither the card nor the store.
    shell.update_in(cx, |s, window, cx| {
        s.handle_from(
            old,
            Event::Snapshot(Box::new(Snapshot {
                clock: 1.,
                time: Some(300.),
                duration: Some(600.),
                paused: true,
                ..Default::default()
            })),
            window,
            cx,
        );
        s.handle_from(old, Event::Ended(Ok(End::Natural)), window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_some(), "the new session keeps playing");
        let card = &s.shelves[0].works[0];
        assert_eq!(card.played, 0.);
    });
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!(progress.position_ms, 0);
}

#[gpui::test]
fn withdrawing_the_allowance_stops_torrent_playback(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.change_device(|d| d.torrents_allowed = true, window, cx);
        // A local title keeps playing.
        s.change_device(|d| d.torrents_allowed = false, window, cx);
        assert!(sent.try_iter().all(|a| a != Action::Quit));
        s.session.as_mut().unwrap().space = Some(crate::ui::playback::SpaceGuard::new(
            std::env::temp_dir(),
            0,
        ));
        s.change_device(|d| d.torrents_allowed = true, window, cx);
        s.change_device(|d| d.torrents_allowed = false, window, cx);
    });
    let stops: Vec<_> = sent.try_iter().filter(|a| *a == Action::Quit).collect();
    assert_eq!(stops.len(), 1);
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.notice.as_ref(),
            "Stopped playback: torrent transfers are no longer allowed"
        );
    });
    // A magnet link still being looked up stops looking too.
    let looking = torflix_torrent::Cancel::new();
    shell.update_in(cx, |s, window, cx| {
        s.change_device(|d| d.torrents_allowed = true, window, cx);
        s.import.cancel = Some(looking.clone());
        s.import.stage = crate::ui::import::Stage::Resolving;
        s.change_device(|d| d.torrents_allowed = false, window, cx);
        assert!(matches!(s.import.stage, crate::ui::import::Stage::Idle));
    });
    assert!(looking.is_cancelled());
}

#[gpui::test]
fn low_disk_space_stops_torrent_playback_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().space = Some(crate::ui::playback::SpaceGuard::new(
            std::env::temp_dir(),
            u64::MAX,
        ));
    });
    snapshot(&shell, cx, 1., 10., 600.);
    snapshot(&shell, cx, 1.5, 10.5, 600.);
    let stops: Vec<_> = sent.try_iter().filter(|a| *a == Action::Quit).collect();
    assert_eq!(stops.len(), 1, "stopped once, not on every sample");
    shell.read_with(cx, |s, _| {
        assert!(
            s.notice
                .starts_with("Stopped: the cache drive has less than")
        );
        assert!(s.session.as_ref().unwrap().space.as_ref().unwrap().low);
    });
}

#[gpui::test]
fn stopping_while_a_torrent_opens_cancels_the_open(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    let cancel = shell.read_with(cx, |s, _| s.session.as_ref().unwrap().cancel.clone());
    assert!(!cancel.is_cancelled());
    shell.update(cx, |s, cx| s.quit(cx));
    assert!(cancel.is_cancelled());
    assert_eq!(sent.try_recv(), Ok(Action::Quit));
}
