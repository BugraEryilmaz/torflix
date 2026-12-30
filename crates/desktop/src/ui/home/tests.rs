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
        http: Arc::new(torflix_providers::Http::new(None).unwrap()),
        samples,
        artwork_delay: Duration::ZERO,
        background: None,
        live: None,
        syncer: None,
        updater: Err("Not in tests".into()),
        startup: None,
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
    // Tests read where things end up. Those about motion turn it on.
    cx.update(|cx| cx.set_reduce_motion(true));
    let start = Start::load(&store, profile.map(str::to_owned))
        .wait()
        .unwrap();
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
                presented: true,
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

/// Tab and Shift-Tab leave the shelves for the bar above them, where the
/// arrows move between tabs, Enter opens one and Down comes back.
#[gpui::test]
fn tab_reaches_the_bar_from_home(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let press = |key: &'static str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("right shift-tab");
    assert_eq!(focused(&shell, cx), None, "Shift-Tab from the first shelf");
    // Left stops at the first tab rather than drop into a shelf.
    for _ in 0..12 {
        press("left", cx);
    }
    assert_eq!(focused(&shell, cx), None);
    press("enter", cx);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home, "Home's own tab"));
    assert_eq!(
        focused(&shell, cx),
        Some(0),
        "Home's tab returns to the shelves"
    );
    // Down from the bar returns to the shelf and the card that was chosen.
    press("shift-tab", cx);
    assert_eq!(focused(&shell, cx), None);
    press("down", cx);
    assert_eq!(focused(&shell, cx), Some(0));
    assert_eq!(selection(&shell, cx), (0, 1));
    // Back up to the first tab, then Right to Discover and Enter opens it.
    cx.simulate_keystrokes("shift-tab");
    for _ in 0..12 {
        press("left", cx);
    }
    press("right", cx);
    press("enter", cx);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
}

/// Tab from the last shelf goes on to the bar instead of round to the
/// first shelf.
#[gpui::test]
fn tab_from_the_last_shelf_reaches_the_bar(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let shelves = shell.read_with(cx, |s, _| s.shelves.len());
    for _ in 1..shelves {
        cx.simulate_keystrokes("tab");
    }
    assert_eq!(focused(&shell, cx), Some(shelves - 1));
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(&shell, cx), None);
    cx.simulate_keystrokes("down");
    assert_eq!(focused(&shell, cx), Some(shelves - 1), "Down returns to it");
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
            let card = shelf.selected as f32 * shelf.stride();
            assert!(left <= card && card + shelf.stride() - GAP <= left + viewport + 0.5);
        });
    }
}

/// In a short window the lead keeps to its title, episode and buttons,
/// so the first shelf under it shows its cards' names without a scroll.
#[gpui::test]
fn a_short_window_shows_the_first_shelf_under_the_lead(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    for (width, height) in [(900., 640.), (1280., 720.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let under = shell.read_with(cx, |s, _| {
            // The lead's own shelf, or the next when the lead stands in for it.
            let (lead, solo) = s.lead().expect("a lead");
            s.shelves[lead + usize::from(solo)].works[0].id
        });
        shell.read_with(cx, |s, _| {
            let laid = s.card_bounds.borrow();
            let card = laid.get(&under).expect("the first card under the lead");
            assert!(card.bottom() <= px(height), "at {width}x{height}: {card:?}");
        });
    }
}

/// Search results start high enough in a short window that the first
/// row's names show: the kind chips sit beside the search.
#[gpui::test]
fn a_short_window_shows_the_first_results_with_their_names(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        s.show_discover(window, cx);
        s.discover.all_hits = (0..8)
            .map(|i| torflix_providers::tmdb::Hit {
                id: i,
                kind: torflix_providers::Kind::Movie,
                name: format!("Film {i}"),
                year: None,
                overview: String::new(),
                poster: None,
            })
            .collect();
        s.filter_results();
    });
    cx.simulate_resize(size(px(900.), px(640.)));
    cx.run_until_parked();
    let first = shell.read_with(cx, |s, _| {
        s.card_bounds.borrow()[&crate::ui::menu::result_key(0)]
    });
    assert!(first.bottom() <= px(640.), "{first:?}");
    let field = cx.debug_bounds("discover-search").expect("the search");
    let all = cx.debug_bounds("filter-all").expect("the kind chips");
    assert!(
        all.top() < field.bottom(),
        "beside the search: {field:?} {all:?}"
    );
    // A genre browsed, with its row of genres: the names still show.
    shell.update_in(cx, |s, _, cx| {
        s.discover.genre = Some("Drama".into());
        s.discover.browsing = Some("Drama".into());
        s.filter_results();
        cx.notify();
    });
    cx.run_until_parked();
    let first = shell.read_with(cx, |s, _| {
        s.card_bounds.borrow()[&crate::ui::menu::result_key(0)]
    });
    assert!(first.bottom() <= px(640.), "{first:?}");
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
    assert!(!bar(&shell, cx), "nothing to control yet");
    // Until the stream reports a length it is still opening: the page says
    // so, and Stop stays in reach on the card, whether the bar is up or not.
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-opening").is_some());
    assert!(cx.debug_bounds("opening-stop").is_some());
    snapshot(&shell, cx, 0., 0., 1500.);
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-opening").is_none());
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
                presented: true,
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
    let first_visible = (left / (crate::ui::card::CARD_WIDTH + GAP)).floor() as usize + 1;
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
    snapshot(&shell, cx, 0., 0., 1500.);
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
    assert!(!bar(&shell, cx), "the middle of the video stays clear");
    let height = cx.update(|window, _| window.viewport_size().height);
    cx.simulate_event(MouseMoveEvent {
        position: point(px(240.), height - px(40.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    assert!(bar(&shell, cx), "the bottom of the page shows the bar");
    // Resting over the bar in fullscreen, the pointer still hides after
    // three quiet seconds, and the bar with it.
    let hides = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.chrome.cursor_hides)
    };
    let before = hides(&shell, cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(hides(&shell, cx), before + 1);
    assert!(!bar(&shell, cx));
    cx.simulate_event(MouseMoveEvent {
        position: point(px(241.), height - px(40.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    assert!(bar(&shell, cx), "a movement brings both back");
    cx.simulate_event(MouseMoveEvent {
        position: point(px(240.), px(220.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    assert!(!bar(&shell, cx), "leaving the bottom hides it again");
}

#[gpui::test]
fn moving_over_a_fullscreen_panel_keeps_the_pointer(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseMoveEvent};
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    snapshot(&shell, cx, 0., 0., 1500.);
    cx.simulate_keystrokes("f v");
    assert!(cx.update(|window, _| window.is_fullscreen()));
    cx.run_until_parked();
    let panel = cx.debug_bounds("panel-layer").expect("the panel is open");
    let hides = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.chrome.cursor_hides)
    };
    let before = hides(&shell, cx);
    // Two seconds in, the pointer moves over the panel: the quiet spell
    // starts again, so two more seconds do not hide it.
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.simulate_event(MouseMoveEvent {
        position: panel.center(),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(hides(&shell, cx), before, "still in use");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(hides(&shell, cx), before + 1, "quiet for three seconds");
}

#[gpui::test]
fn the_keys_seek_by_a_minute_and_by_a_tenth(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    snapshot(&shell, cx, 1., 600., 3600.);
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("shift-right shift-left");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Seek(60), Action::Seek(-60)]
    );
    // A tenth of an hour from ten minutes in, and clamped at the start.
    cx.simulate_keystrokes("pagedown");
    snapshot(&shell, cx, 2., 120., 3600.);
    cx.simulate_keystrokes("pageup");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SeekTo(960_000), Action::SeekTo(0)]
    );
}

#[gpui::test]
fn the_seek_bar_jumps_and_drags_anywhere_in_the_file(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};

    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    snapshot(&shell, cx, 1., 10., 3600.);
    cx.run_until_parked();
    let seek = cx.debug_bounds("seek").expect("the seek bar shows");
    let at = |fraction: f32| {
        point(
            seek.left() + seek.size.width * fraction,
            seek.top() + seek.size.height / 2.,
        )
    };
    let down = |position| MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    };
    let up = |position| MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 1,
    };
    // A click jumps there: three quarters of an hour.
    cx.simulate_event(down(at(0.75)));
    cx.simulate_event(up(at(0.75)));
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SeekTo(2_700_000)]
    );

    // A drag follows the pointer, even off the bar, and seeks once on release.
    cx.simulate_event(down(at(0.5)));
    let above = point(at(0.25).x, seek.top() - px(60.));
    cx.simulate_event(MouseMoveEvent {
        position: above,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    assert!(sent.try_recv().is_err(), "nothing seeks while dragging");
    cx.simulate_event(up(above));
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SeekTo(900_000)]
    );
}

/// Up and Down change the volume and M turns the sound off, as players
/// do; a click along the bar's track sets it; and where it was left is
/// where the next title starts.
#[gpui::test]
fn the_bar_sets_the_volume_and_keeps_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point};

    let (shell, cx) = open(cx, 50);
    let sent = fake_session(&shell, cx);
    cx.simulate_accessibility_activation();
    snapshot(&shell, cx, 1., 10., 3600.);
    cx.run_until_parked();
    let level = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let state = &s.session.as_ref().unwrap().state;
            (state.volume, state.muted)
        })
    };
    let tree = a11y(cx);
    assert!(tree.contains("Volume"), "{tree}");
    assert!(tree.contains("Turn the sound off"), "{tree}");

    // The keys. The bar shows the change at once.
    cx.simulate_keystrokes("down down");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Volume(-5), Action::Volume(-5)]
    );
    assert_eq!(level(&shell, cx), (Some(90), false));
    cx.simulate_keystrokes("m");
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Mute]);
    assert_eq!(level(&shell, cx), (Some(90), true));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Turn the sound on"), "{tree}");
    // With Shift the arrows still move the subtitles.
    cx.simulate_keystrokes("shift-up");
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleLift(5)]
    );

    // A click a quarter of the way along the track sets it, and the sound
    // is back on.
    let track = cx.debug_bounds("volume").expect("the volume track shows");
    let at = point(
        track.left() + track.size.width * 0.25,
        track.top() + track.size.height / 2.,
    );
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::VolumeTo(25)]);
    assert_eq!(level(&shell, cx), (Some(25), false));
    // The speaker on the bar turns the sound off.
    let speaker = cx.debug_bounds("mute").expect("the speaker shows");
    cx.simulate_click(speaker.center(), Modifiers::default());
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Mute]);

    // The player says how loud it plays; stopping keeps that for the next
    // title.
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            presented: true,
            clock: 2.,
            time: Some(11.),
            duration: Some(3600.),
            volume: Some(25),
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx);
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.settings.volume, 25));
}

#[gpui::test]
fn the_control_bar_fits_the_narrowest_window(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    snapshot(&shell, cx, 0., 30., 100.);
    cx.simulate_resize(size(px(420.), px(480.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("volume").is_none(),
        "no room for the volume track: its speaker stays"
    );
    for button in ["Pause", "mute", "Fullscreen", "Quit"] {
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
    // A new profile starts by choosing genres it likes.
    let welcomed = cx.update(|window, cx| {
        shell
            .read(cx)
            .welcome
            .as_ref()
            .is_some_and(|w| w.focus.is_focused(window))
    });
    assert!(welcomed, "the genre choice has focus");
    // What finishing now leaves for later is said beside Done.
    assert!(cx.debug_bounds("welcome-later").is_some());
    cx.simulate_accessibility_activation();
    assert!(a11y(cx).contains("Welcome, Ada"));
    // Space chooses, Enter finishes and keeps the choice.
    cx.simulate_keystrokes("right space right right space enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.welcome.is_none());
        assert_eq!(s.settings.genres, ["Adventure", "Comedy"]);
        assert!(s.settings.started);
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
            presented: true,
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
fn back_returns_to_the_page_a_title_was_opened_from(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let page =
        |shell: &Entity<Shell>, cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.page);

    // Opened from Home, Back returns Home.
    let again = saved.clone();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(again, None, false, window, cx)
    });
    assert_eq!(page(&shell, cx), Page::Title);
    cx.simulate_keystrokes("escape");
    assert_eq!(page(&shell, cx), Page::Home);

    // Opened from Discover, Back returns to Discover as it was left, then
    // Home.
    shell.update_in(cx, |s, window, cx| {
        s.show_discover(window, cx);
        s.discover.all_hits = (0..40)
            .map(|i| torflix_providers::tmdb::Hit {
                id: i,
                kind: torflix_providers::Kind::Movie,
                name: format!("Film {i}"),
                year: None,
                overview: String::new(),
                poster: None,
            })
            .collect();
        s.filter_results();
    });
    cx.simulate_accessibility_activation();
    let _ = a11y(cx);
    shell.update_in(cx, |s, _, _| {
        s.discover
            .results_scroll
            .set_offset(gpui::point(px(0.), px(-300.)));
        s.discover.selected = 3;
    });
    let _ = a11y(cx);
    let again = saved.clone();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(again, None, false, window, cx)
    });
    cx.simulate_accessibility_activation();
    assert!(a11y(cx).contains("Back to Discover"));
    click(cx, "discover-back");
    assert_eq!(page(&shell, cx), Page::Discover);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.discover.results_scroll.offset().y, px(-300.));
        assert_eq!(s.discover.selected, 3);
    });
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    assert_eq!(page(&shell, cx), Page::Home);

    // Settings opened from a title page returns to it, by name.
    let name = saved.title.name.clone();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    assert!(a11y(cx).contains(&format!("Back to {name}")));
    cx.simulate_keystrokes("escape");
    assert_eq!(page(&shell, cx), Page::Title);
}

#[gpui::test]
fn the_card_menu_takes_a_title_out_of_continue_watching(cx: &mut TestAppContext) {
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
    cx.simulate_accessibility_activation();
    // The menu key opens the selected card's menu; arrows and Enter choose.
    cx.simulate_keystrokes("shift-f10");
    let tree = a11y(cx);
    assert!(tree.contains("Resume"), "{tree}");
    assert!(tree.contains("Mark watched"), "{tree}");
    assert!(
        tree.contains("Remove from Continue Watching and forget the place"),
        "{tree}"
    );
    // A local file is already on this computer.
    assert!(!tree.contains("Download for offline"), "{tree}");
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.menu.is_none()));
    assert_eq!(focused(&shell, cx), Some(0), "focus returns to the card");

    cx.simulate_keystrokes("shift-f10 down down down");
    shell.read_with(cx, |s, _| {
        let menu = s.menu.as_ref().expect("open");
        assert_eq!(
            menu.items[menu.selected].label,
            "Remove from Continue Watching and forget the place"
        );
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let titles: Vec<_> = s.shelves.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Library"]);
        assert!(s.menu.is_none());
    });
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!(progress.position_ms, 0);
    assert!(!progress.watched, "not watched, only set aside");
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
        forced,
        ..Default::default()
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
fn the_keyed_panel_option_scrolls_into_view(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    cx.simulate_resize(size(px(900.), px(420.)));
    let tracks: Vec<Track> = (1..=30)
        .map(|id| Track {
            id,
            kind: TrackKind::Subtitle,
            language: Some("eng".into()),
            ..Default::default()
        })
        .collect();
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                tracks,
                duration: Some(1500.),
                ..Default::default()
            })),
            window,
            cx,
        )
    });
    cx.simulate_keystrokes("v");
    cx.run_until_parked();
    let offset = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.chrome.panel_scroll.offset().y)
    };
    assert_eq!(offset(&shell, cx), px(0.));
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert!(offset(&shell, cx) < px(0.), "the last option is shown");
    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    assert_eq!(offset(&shell, cx), px(0.), "and the first again");
}

#[gpui::test]
fn the_shortcuts_page_scrolls_from_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_resize(size(px(900.), px(480.)));
    shell.update_in(cx, |s, window, cx| s.show_shortcuts(window, cx));
    cx.run_until_parked();
    let offset = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.help_scroll.offset().y)
    };
    cx.simulate_keystrokes("pagedown");
    let paged = offset(&shell, cx);
    assert!(paged < px(0.), "{paged:?}");
    cx.simulate_keystrokes("down");
    assert!(offset(&shell, cx) < paged);
    cx.simulate_keystrokes("end");
    let end = offset(&shell, cx);
    let max = shell.read_with(cx, |s, _| s.help_scroll.max_offset().y);
    assert_eq!(end, -max);
    cx.simulate_keystrokes("home");
    assert_eq!(offset(&shell, cx), px(0.));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_ne!(s.page, Page::Shortcuts));
}

#[gpui::test]
fn settings_save_per_profile_and_refuse_invalid_values(cx: &mut TestAppContext) {
    let (store, ada, grace, _) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Grace"));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    let tree = every_settings_tree(&shell, cx);
    for name in [
        "Spoken languages",
        "Languages I understand",
        "Subtitle languages",
        "Media cache",
        "TMDB API read access token",
        "so keys are kept until Torflix quits",
    ] {
        assert!(tree.contains(name), "{name} missing");
    }
    shell.update_in(cx, |s, window, cx| {
        s.change_profile(|s| s.audio_languages = vec!["ja".into()], window, cx);
        s.change_profile(|s| s.volume = 120, window, cx);
        // 4 GB, as Settings offers it.
        s.change_device(|d| d.cache_limit_mib = 3815, window, cx);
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
    assert_eq!(g.audio_languages, ["ja"]);
    assert_eq!(g.volume, 100, "the invalid value was refused");
    assert_eq!(a.audio_languages, ["original"], "Ada keeps her own");
    assert_eq!(device.cache_limit_mib, 3815);
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
}

/// How much of an episode is prepared is left to Torflix until the viewer
/// chooses a number, and Settings says what that does: whole episodes are not
/// to surprise anyone.
#[gpui::test]
fn how_much_to_prepare_starts_automatic_and_says_what_that_means(cx: &mut TestAppContext) {
    let (store, ada, ..) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1280.), px(2400.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Following, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    for said in [
        "Automatic saves whole episodes: a new one of a series you are up to date with, and the \
         next three of one you watch several of in a row.",
        "at most three quarters of the media cache",
    ] {
        assert!(tree.contains(said), "{said}: {tree}");
    }
    let chosen = |cx: &mut VisualTestContext, id: &'static str| {
        if !id.is_empty() {
            click(cx, id);
        }
        cx.run_until_parked();
        store
            .run_blocking(move |r| r.profile_settings(ada))
            .unwrap()
            .prepare_minutes
    };
    assert_eq!(chosen(cx, ""), None);
    assert_eq!(chosen(cx, "prepare-minutes-5"), Some(5));
    assert_eq!(chosen(cx, "prepare-automatic"), None);
}

/// A limit takes a value of the viewer's own beside its presets: typed in
/// its unit, refused with what it takes, Escape leaving it as it was.
#[gpui::test]
fn a_limit_takes_a_value_of_ones_own(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sources, window, cx)
    });
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.run_until_parked();
    // One line until the viewer wants to change it.
    let tree = a11y(cx);
    assert!(tree.contains("Download unlimited · Upload"), "{tree}");
    assert!(!tree.contains("Custom…"), "{tree}");
    click(cx, "fold-limits");
    assert!(a11y(cx).contains("Custom…"));
    click(cx, "download-custom");
    // Opened with the value now, selected, so typing replaces it.
    cx.simulate_input("12x");
    cx.simulate_keystrokes("enter");
    let tree = a11y(cx);
    assert!(tree.contains("Type a whole number of Mbit/s"), "{tree}");
    // The field is a number's width: Save stands beside it, not over it.
    let field = cx
        .debug_bounds("field-Custom value in Mbit/s")
        .expect("the field");
    let save = cx.debug_bounds("custom-save").expect("Save");
    assert!(field.right() <= save.left(), "{field:?} {save:?}");
    cx.simulate_keystrokes("backspace enter");
    cx.run_until_parked();
    let device = store.run_blocking(|r| r.device_settings()).unwrap();
    assert_eq!(device.download_limit_mbps, 12);
    let tree = a11y(cx);
    assert!(tree.contains("Custom: 12 Mbit/s"), "{tree}");
    assert!(
        cx.debug_bounds("custom-save").is_none(),
        "closed once saved"
    );
    // The cache in GB; Escape keeps what was there.
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Device, window, cx)
    });
    click(cx, "cache-custom");
    cx.simulate_input("2.5");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let device = store.run_blocking(|r| r.device_settings()).unwrap();
    assert_ne!(device.cache_limit_mib, 2384);
    click(cx, "cache-custom");
    cx.simulate_input("2.5");
    click(cx, "custom-save");
    cx.run_until_parked();
    let device = store.run_blocking(|r| r.device_settings()).unwrap();
    assert_eq!(device.cache_limit_mib, 2384);
    assert!(a11y(cx).contains("Custom: 2.5 GB"));
}

#[gpui::test]
fn a_key_pasted_into_settings_stays_out_of_the_tree(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Accounts, cx)
    });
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

/// libmpv may wait for a drive or a driver that never answers. Quitting goes
/// on without it: how far the film came is saved, and the database closed.
#[gpui::test]
fn a_player_that_never_ends_does_not_hold_a_quit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torflix.db");
    let (store, ada, _, work) = two_profiles(Some(&path));
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    play_through(&shell, cx, &mut 0., 0., 47.);
    let id = shell.read_with(cx, |s, _| s.session.as_ref().unwrap().id);
    shell.update(cx, |s, cx| s.quit(cx));
    let wait = crate::background::quit_wait();
    cx.executor()
        .advance_clock(wait - Duration::from_millis(10));
    cx.run_until_parked();
    assert!(store.run_blocking(|r| r.profiles()).is_ok(), "it has time");
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
    assert!(store.run_blocking(|r| r.profiles()).is_err(), "closed");
    // It ends after all: that is of no interest any more.
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_none());
        s.handle_from(id, Event::Ended(Ok(End::Natural)), window, cx)
    });
    cx.run_until_parked();
    let store = Store::inline(Db::open(&path).unwrap());
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert_eq!((progress.position_ms, progress.watched), (47_000, false));
}

/// The window is out of sight once Torflix quits. Leaving the whole screen
/// would show it again on macOS.
#[gpui::test]
fn quitting_a_film_on_the_whole_screen_leaves_the_window_alone(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = fake_session(&shell, cx);
    cx.update(|window, _| window.toggle_fullscreen());
    shell.update(cx, |s, cx| s.quit(cx));
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.update(|window, _| window.is_fullscreen()));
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
        assert!(s.import.status.contains("Torrents are not allowed yet"));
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
        // A card says what there is to watch, not how it is stored.
        assert!(card.detail.is_empty(), "{}", card.detail);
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
                presented: true,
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

/// Quitting is done once, however often it is asked for, and says beside
/// the lock that a start may wait for it: not when an update is put in place
/// next, which starts Torflix itself.
#[gpui::test]
fn quitting_is_said_once_and_not_for_an_update(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let folder = tempfile::tempdir().unwrap();
    let said = |restart: bool, cx: &mut VisualTestContext| {
        shell.update(cx, |s, _| {
            s.paths = Paths::under(folder.path());
            std::fs::create_dir_all(&s.paths.data).unwrap();
            (s.quitting, s.restart_after_quit) = (false, restart);
        });
        let sent = fake_session(&shell, cx);
        shell.update(cx, |s, cx| {
            s.quit(cx);
            s.quit(cx);
        });
        assert_eq!(sent.try_iter().filter(|a| *a == Action::Quit).count(), 1);
        let marker = shell.read_with(cx, |s, _| s.paths.data.join("torflix.quitting"));
        std::fs::remove_file(marker).is_ok()
    };
    assert!(said(false, cx));
    assert!(!said(true, cx));
}

fn film() -> torflix_core::catalog::CatalogTitle {
    use torflix_core::catalog::*;
    CatalogTitle {
        kind: TitleKind::Movie,
        name: "Sprite Fright".into(),
        original_name: None,
        year: Some(2021),
        original_language: Some("en".into()),
        overview: "Teenagers meet the forest's mushroom folk.".into(),
        runtime: Some(10),
        status: "Released".into(),
        genres: vec!["Comedy".into(), "Horror".into()],
        poster: None,
        ids: vec![ExternalId {
            provider: ids::TMDB_MOVIE.into(),
            value: "885113".into(),
        }],
        releases: vec![
            RegionalRelease {
                country: "US".into(),
                kind: ReleaseKind::Digital,
                date: "2021-10-29".into(),
                note: String::new(),
            },
            RegionalRelease {
                country: "DE".into(),
                kind: ReleaseKind::Digital,
                date: "2021-11-05".into(),
                note: String::new(),
            },
        ],
        credits: vec![
            Credit {
                name: "Matthew Luhn".into(),
                role: "Director".into(),
                cast: false,
            },
            Credit {
                name: "Sarah Dee".into(),
                role: "Ellie".into(),
                cast: true,
            },
        ],
        seasons: Vec::new(),
        network: None,
        timezone: None,
        videos: None,
    }
}

/// A store with Ada, no source providers (so nothing reaches the network)
/// and `title` saved in the catalog.
fn catalog_store(
    title: torflix_core::catalog::CatalogTitle,
    episodes: Vec<torflix_core::catalog::CatalogEpisode>,
    region: Option<&str>,
) -> (Store, Arc<torflix_store::SavedCatalog>) {
    let store = memory_store();
    let region = region.map(str::to_owned);
    let saved = store
        .run_blocking(move |r| {
            let profile = r.create_profile("Ada")?.id;
            let mut settings = r.profile_settings(profile)?;
            settings.region = region;
            r.save_profile_settings(profile, &settings)?;
            let mut device = r.device_settings()?;
            device.archive_search = false;
            device.peertube_hosts.clear();
            r.save_device_settings(&device)?;
            let id = r.save_catalog(&title, &episodes)?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    (store, saved)
}

fn candidate(
    name: &str,
    hash: char,
    provider: &str,
    seeders: u32,
    confidence: torflix_core::policy::release::Confidence,
) -> torflix_core::policy::release::Candidate {
    use torflix_core::policy::release::*;
    let hash = hash.to_string().repeat(40);
    let mut c = Candidate::new(
        name,
        Locator::Magnet(format!("magnet:?xt=urn:btih:{hash}")),
        Provenance {
            provider: provider.into(),
            host: format!("{provider}.example"),
            indexer: None,
            page: None,
            seeders: Some(seeders),
            peers: None,
            published: None,
            license: None,
        },
    );
    c.size = Some(1_200_000_000);
    c.confidence = confidence;
    c
}

#[gpui::test]
fn discover_shows_a_title_and_ranks_merged_sources(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;

    let (store, saved) = catalog_store(film(), Vec::new(), Some("DE"));
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("d");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
    assert!(a11y(cx).contains("Search movies and series"));

    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Sprite Fright (2021)"), "{tree}");
    // A film that is out does not also say "Released".
    assert!(tree.contains("Movie · 10 min · Comedy, Horror"));
    assert!(!tree.contains("Comedy, Horror · Released"));
    assert!(tree.contains("mushroom folk"));
    // The profile's region decides which dates show.
    assert!(tree.contains("First released 5 Nov 2021"), "{tree}");
    assert!(!tree.contains("Releases:"), "{tree}");
    assert!(!tree.contains("(DE)"), "{tree}");
    assert!(!tree.contains("29 Oct 2021"));

    // No provider is enabled, so the search says so and asks nothing.
    shell.update_in(cx, |s, window, cx| s.find_sources(window, cx));
    assert!(a11y(cx).contains("Torflix has no site to search yet"));
    assert!(cx.debug_bounds("sources-add-link").is_some());
    assert!(
        cx.debug_bounds("sources-settings").is_some(),
        "with Settings beside it"
    );

    // Answers arrive per provider. The same torrent from two providers is
    // one row that names both.
    shell.update_in(cx, |s, window, cx| {
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates: vec![
                    candidate(
                        "Sprite.Fright.2021.1080p.WEB.x264",
                        'a',
                        "torznab",
                        40,
                        Confidence::High,
                    ),
                    candidate(
                        "Sprite.Fright.2021.2160p.HDR.HEVC",
                        'b',
                        "torznab",
                        3,
                        Confidence::High,
                    ),
                    candidate("Spring.2019.720p", 'c', "torznab", 90, Confidence::Low),
                ],
                elapsed: Duration::from_millis(800),
            },
            window,
            cx,
        );
        s.apply_search(
            SearchEvent::Results {
                provider: "feed:Mine".into(),
                candidates: vec![candidate(
                    "Sprite.Fright.2021.1080p.WEB.x264",
                    'a',
                    "feed",
                    0,
                    Confidence::High,
                )],
                elapsed: Duration::from_millis(300),
            },
            window,
            cx,
        );
        s.apply_search(
            SearchEvent::Failed {
                provider: "torznab:Slow".into(),
                message: "No answer within 40 s".into(),
                outcome: torflix_core::policy::health::Outcome::Failed("timeout".into()),
                elapsed: Duration::from_secs(40),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
    });
    // One line says how the search went. Each indexer's answer is a click
    // away.
    let tree = a11y(cx);
    assert!(
        tree.contains("3 sources found · 1 site did not answer"),
        "{tree}"
    );
    assert!(!tree.contains("Found: Home 3"), "{tree}");
    click(cx, "providers-details");
    let tree = a11y(cx);
    assert!(tree.contains("Found: Home 3"), "{tree}");
    assert!(tree.contains("Slow: Failed: No answer within 40 s"));
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        assert_eq!(search.candidates.len(), 3, "the duplicate merged");
        let names: Vec<&str> = search
            .ranked
            .iter()
            .map(|r| search.candidates[r.index].name.as_str())
            .collect();
        // The test display is 4K, so Automatic prefers 2160p.
        assert_eq!(
            names,
            [
                "Sprite.Fright.2021.2160p.HDR.HEVC",
                "Sprite.Fright.2021.1080p.WEB.x264",
                "Spring.2019.720p"
            ]
        );
        let merged = &search.candidates[search.ranked[1].index];
        assert_eq!(merged.providers(), "torznab.example, feed.example");
        assert!(
            search.ranked[1]
                .reasons
                .iter()
                .any(|r| r == "Listed by 2 providers")
        );
        // Health remembers the failure for the next search.
        assert!(s.health["torznab:Slow"].failures > 0);
    });
    assert!(tree.contains("Recommended"), "{tree}");
    // The release that may be another film stays folded away below the
    // sure ones, and one click shows it.
    assert!(!tree.contains("May not match"), "{tree}");
    assert!(
        tree.contains("Show 1 more that may not be this title"),
        "{tree}"
    );
    click(cx, "show-all-sources");
    let tree = a11y(cx);
    assert!(tree.contains("May not match"), "{tree}");
    assert!(!tree.contains("that may not be this title"), "{tree}");

    // A pasted magnet joins the list.
    shell.update_in(cx, |s, window, cx| {
        s.discover.manual.text = format!("magnet:?xt=urn:btih:{}&dn=Mine", "d".repeat(40));
        s.add_manual(window, cx);
    });
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        let search = view.search.as_ref().unwrap();
        assert_eq!(search.candidates.len(), 4);
        let mine = search.candidates.iter().find(|c| c.name == "Mine").unwrap();
        assert_eq!(mine.title, view.catalog.title.name);
    });

    // Escape returns to the results, then Home.
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.discover.title.is_none()));
}

#[gpui::test]
fn an_uncertain_search_does_not_play_on_its_own(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;

    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx);
        s.find_sources(window, cx);
        s.apply_search(
            SearchEvent::Results {
                provider: "archive".into(),
                candidates: vec![candidate(
                    "Sprite Fright",
                    'e',
                    "archive",
                    0,
                    Confidence::Medium,
                )],
                elapsed: Duration::from_millis(100),
            },
            window,
            cx,
        );
        s.play_best(window, cx);
    });
    let tree = a11y(cx);
    assert!(tree.contains("No source is a confident match"), "{tree}");
    shell.read_with(cx, |s, _| assert!(s.session.is_none()));
}

#[gpui::test]
fn direct_play_with_no_providers_says_so_and_stops(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    // A click on a movie asks to play it.
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, true, window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert!(!view.autoplay, "nothing is left waiting");
        assert!(s.session.is_none());
    });
    let tree = a11y(cx);
    assert!(tree.contains("No source providers are turned on"), "{tree}");
    assert!(!tree.contains("Finding the best source"), "{tree}");
    // Its one way on: Settings, at Sources.
    assert!(!tree.contains("Try again"), "{tree}");
    click(cx, "trouble-settings");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Settings);
        assert_eq!(
            s.settings_page.category,
            crate::ui::settings::Category::Sources
        );
    });
}

#[gpui::test]
fn a_play_request_belongs_to_its_episode(cx: &mut TestAppContext) {
    use torflix_core::catalog::*;
    let series = CatalogTitle {
        kind: TitleKind::Series,
        name: "Coastline".into(),
        runtime: Some(50),
        ..film()
    };
    let episode = |number: u32, name: &str| CatalogEpisode {
        season: 1,
        number: Some(number),
        name: name.into(),
        date: Some("2020-01-01".into()),
        stamp_ms: None,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    };
    let (store, saved) = catalog_store(series, vec![episode(1, "Pilot"), episode(2, "Lies")], None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.play_episode(0, window, cx));
    shell.read_with(cx, |s, _| {
        assert!(s.discover.title.as_ref().unwrap().autoplay)
    });
    // The episode being started says so on its own row, like the banner
    // above the list, and no other row does.
    // A test has no indexers and the start would end here, so it is held
    // open by hand, as the film fixture does.
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    shell.update(cx, |s, _| {
        let view = s.discover.title.as_mut().unwrap();
        (view.autoplay, view.trouble) = (true, None);
    });
    let tree = a11y(cx);
    let row = |code: &str| {
        let at = tree
            .find(&format!("\"label\": \"{code} · "))
            .unwrap_or_else(|| panic!("no row for {code}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    assert!(tree.contains("Starting S1 E1 · Pilot"), "{tree}");
    assert!(row("E1").ends_with("· Starting…\","), "{}", row("E1"));
    assert!(!row("E2").contains("Starting"), "{}", row("E2"));
    // Moving to another episode before a source is found does not play it.
    shell.update_in(cx, |s, window, cx| s.select_episode(1, window, cx));
    cx.run_until_parked();
    assert!(!a11y(cx).contains("Starting"), "the start was dropped");
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert_eq!(view.episode, Some(1));
        assert!(!view.autoplay);
        assert!(s.session.is_none());
    });
}

/// A film title asked to play, with two confident releases found.
/// How the row of the release called `name` begins for a screen reader:
/// what a viewer chooses by, not its file name.
fn facts_of(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) -> String {
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let candidate = search.candidates.iter().find(|c| c.name == name);
        crate::ui::discover::source_facts(candidate.expect(name))
    })
}

fn film_with_sources(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    &mut VisualTestContext,
    std::sync::mpsc::Receiver<Action>,
) {
    film_with_releases(
        cx,
        &[
            ("Sprite.Fright.2021.1080p.WEB", 'a', 40),
            ("Sprite.Fright.2021.720p.WEB", 'b', 30),
        ],
    )
}

/// A film title asked to play, with these confident releases found: their
/// names, hashes and seeders.
fn film_with_releases<'a>(
    cx: &'a mut TestAppContext,
    releases: &[(&str, char, u32)],
) -> (
    Entity<Shell>,
    &'a mut VisualTestContext,
    std::sync::mpsc::Receiver<Action>,
) {
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;
    let candidates: Vec<_> = releases
        .iter()
        .map(|(name, hash, seeders)| candidate(name, *hash, "torznab", *seeders, Confidence::High))
        .collect();
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let (actions, sent) = std::sync::mpsc::channel();
    shell.update(cx, |s, _| s.fake_player = Some(actions));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx);
        s.find_sources(window, cx);
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab".into(),
                candidates,
                elapsed: Duration::from_millis(100),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
        s.discover.title.as_mut().unwrap().autoplay = true;
    });
    (shell, cx, sent)
}

/// Play finds the best source that works by itself and says what it is
/// doing in the viewer's words: what it is checking, which source it is
/// starting, that one is too slow, and, when nothing answers, why nothing
/// plays and what to do. Never an engine's error text.
#[gpui::test]
fn play_says_what_it_is_doing_and_why_nothing_plays(cx: &mut TestAppContext) {
    use crate::sources::{Chosen, Step};
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let asked = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        view.search.as_ref().unwrap().candidates.clone()
    });
    let step = |cx: &mut VisualTestContext, step: Step| {
        shell.update_in(cx, |s, window, cx| {
            s.choosing_step(&asked, step, window, cx)
        });
        cx.run_until_parked();
        a11y(cx)
    };
    let tree = step(cx, Step::Asking(2));
    assert!(
        tree.contains("Checking the 2 best sources at once"),
        "{tree}"
    );
    let tree = step(cx, Step::Measuring(0));
    assert!(
        tree.contains("Starting 1080p · WEB-DL from torznab.example"),
        "{tree}"
    );
    // A source that failed quietly beside the one being started does not
    // take over what is said.
    let tree = step(cx, Step::Marked(1, Verified::Unanswered));
    assert!(
        tree.contains("Starting 1080p · WEB-DL from torznab.example"),
        "{tree}"
    );
    // What became of the ones passed over is said with it, in a line.
    assert!(
        tree.contains("Passed over so far: 1 did not answer"),
        "{tree}"
    );
    let tree = step(
        cx,
        Step::Measured(
            0,
            Verified::Slow {
                rate_bps: 1_200_000,
                needed_bps: 15_000_000,
            },
        ),
    );
    assert!(
        tree.contains(
            "1080p · WEB-DL from torznab.example is too slow right now (1.2 of 15.0 Mbit/s). Trying another."
        ),
        "{tree}"
    );
    assert!(
        tree.contains("Passed over so far: 1 did not answer, 1 was too slow"),
        "{tree}"
    );
    let tree = step(cx, Step::Asking(12));
    assert!(
        tree.contains("The first choices did not answer. Checking 12 sources."),
        "{tree}"
    );

    // Nothing answered: said where Play was pressed, and the list opens
    // with each source marked by what was found.
    let why = "Nobody is sharing this film right now: none of the 2 best sources answered. \
               Try again later, or choose another source below.";
    shell.update_in(cx, |s, window, cx| {
        s.chosen(&asked, Chosen::Nothing(why.into()), window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains(why), "{tree}");
    assert!(
        tree.contains("Too slow right now: 1.2 of the 15.0 Mbit"),
        "{tree}"
    );
    assert!(
        tree.contains("No answer from its torrent when it was checked"),
        "{tree}"
    );
    assert!(
        tree.contains(&format!("Sprite Fright did not start. {why}")),
        "{tree}"
    );
    assert_eq!(tree.matches(why).count(), 1, "said once: {tree}");
    // The way on is offered once too: by the banner, not also beside Play.
    assert_eq!(
        tree.matches("\"label\": \"Choose a source\"").count(),
        1,
        "{tree}"
    );
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert!(!view.autoplay, "nothing is left waiting");
        assert!(view.search.as_ref().unwrap().adding.is_none());
        assert_eq!(view.trouble.as_deref(), Some(why));
        assert!(s.discover.status.is_empty(), "{}", s.discover.status);
        assert!(s.session.is_none());
    });

    // Try again looks for sources afresh and wants to play.
    click(cx, "trouble-retry");
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert_ne!(view.trouble.as_deref(), Some(why), "the old reason is gone");
        let search = view.search.as_ref().expect("a new search");
        assert!(search.candidates.is_empty(), "nothing is kept from before");
    });
}

/// Why Play did not start is about the title it was pressed on. Another
/// title's page opens without it.
#[gpui::test]
fn a_failure_stays_with_its_title(cx: &mut TestAppContext) {
    use crate::sources::Chosen;
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let (asked, saved) = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        (
            view.search.as_ref().unwrap().candidates.clone(),
            view.catalog.clone(),
        )
    });
    let why = "Nobody is sharing this film right now: none of the 2 best sources answered. \
               Try again later, or choose another source below.";
    shell.update_in(cx, |s, window, cx| {
        s.chosen(&asked, Chosen::Nothing(why.into()), window, cx)
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("did not start"));

    // Home, then another title: as a click on a card does.
    let mut other = saved.clone();
    let changed = Arc::make_mut(&mut other);
    changed.id += 1;
    changed.title.name = "Wing It".into();
    shell.update_in(cx, |s, window, cx| {
        s.show_home(window, cx);
        s.show_title(other, None, false, window, cx);
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(!tree.contains("did not start"), "{tree}");
    assert!(!tree.contains("Nobody is sharing"), "{tree}");
    shell.read_with(cx, |s, _| {
        assert!(s.discover.status.is_empty(), "{}", s.discover.status);
        assert!(s.discover.title.as_ref().unwrap().trouble.is_none());
    });

    // The first title again, opened anew: its old failure is gone too.
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    assert!(!a11y(cx).contains("did not start"));
}

/// While Play looks for a source that works, each row says what happened
/// to it, and the star is on the release that plays, not on the one that
/// ranked first and never answered.
#[gpui::test]
fn the_star_follows_the_source_that_plays(cx: &mut TestAppContext) {
    use crate::sources::Step;
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let asked = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        view.search.as_ref().unwrap().candidates.clone()
    });
    // What a row says, by its release name.
    let row = |cx: &mut VisualTestContext, name: &str| {
        let tree = a11y(cx);
        let at = tree
            .find(&format!("\"label\": \"{}. ", facts_of(&shell, cx, name)))
            .unwrap_or_else(|| panic!("no row for {name}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    let (best, lighter) = (
        "Sprite.Fright.2021.1080p.WEB",
        "Sprite.Fright.2021.720p.WEB",
    );
    assert!(row(cx, best).contains("★ Best match"));
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        // Play began: both were asked at once.
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.begin_choosing(0, torflix_torrent::Cancel::new());
        s.choosing_step(&asked, Step::Asking(2), window, cx);
    });
    cx.run_until_parked();
    assert!(row(cx, best).contains("Checking…"), "{}", row(cx, best));
    assert!(row(cx, lighter).contains("Checking…"));

    // The lighter one answered and its start is being read. The best one
    // has not answered, and no longer carries the star.
    shell.update_in(cx, |s, window, cx| {
        s.choosing_step(&asked, Step::Measuring(1), window, cx)
    });
    cx.run_until_parked();
    assert!(
        row(cx, lighter).contains("Starting…"),
        "{}",
        row(cx, lighter)
    );
    assert!(row(cx, best).contains("No answer yet"), "{}", row(cx, best));
    assert!(!a11y(cx).contains("★ Best match"));

    // It plays: the star and its measured rate are on it.
    shell.update_in(cx, |s, window, cx| {
        s.choosing_step(
            &asked,
            Step::Measured(
                1,
                Verified::Readable {
                    rate_bps: 12_200_000,
                    needed_bps: Some(3_900_000),
                },
            ),
            window,
            cx,
        );
        s.choosing_step(&asked, Step::Marked(0, Verified::Unanswered), window, cx);
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.adding = None;
        cx.notify();
    });
    cx.run_until_parked();
    let chosen = row(cx, lighter);
    assert!(chosen.contains("★ Best match"), "{chosen}");
    assert!(chosen.contains("✓ Plays · 12.2 Mbit/s"), "{chosen}");
    let silent = row(cx, best);
    assert!(silent.contains("No answer"), "{silent}");
    assert!(!silent.contains("★ Best match"), "{silent}");
}

/// Two starts can be read at once. One row says "Starting…", the one the
/// banner names, and the other says it is being checked. The one still
/// being read when the other plays says how that ended, and is not left
/// saying that it has not answered.
#[gpui::test]
fn a_start_still_being_read_says_another_started_first(cx: &mut TestAppContext) {
    use crate::sources::Step;
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let asked = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        view.search.as_ref().unwrap().candidates.clone()
    });
    let row = |cx: &mut VisualTestContext, name: &str| {
        let tree = a11y(cx);
        let at = tree
            .find(&format!("\"label\": \"{}. ", facts_of(&shell, cx, name)))
            .unwrap_or_else(|| panic!("no row for {name}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    let (best, lighter) = (
        "Sprite.Fright.2021.1080p.WEB",
        "Sprite.Fright.2021.720p.WEB",
    );
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.begin_choosing(0, torflix_torrent::Cancel::new());
        s.choosing_step(&asked, Step::Asking(2), window, cx);
        // The best one's start is read; it is late, so the other's is too.
        s.choosing_step(&asked, Step::Measuring(0), window, cx);
        s.choosing_step(&asked, Step::Measuring(1), window, cx);
    });
    cx.run_until_parked();
    assert!(row(cx, best).contains("Checking…"), "{}", row(cx, best));
    assert!(!row(cx, best).contains("Starting…"), "{}", row(cx, best));
    assert!(
        row(cx, lighter).contains("Starting…"),
        "{}",
        row(cx, lighter)
    );
    shell.update_in(cx, |s, window, cx| {
        s.choosing_step(
            &asked,
            Step::Measured(
                1,
                Verified::Readable {
                    rate_bps: 12_200_000,
                    needed_bps: Some(3_900_000),
                },
            ),
            window,
            cx,
        );
        s.choosing_step(&asked, Step::Passed(0), window, cx);
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.adding = None;
        cx.notify();
    });
    cx.run_until_parked();
    let passed = row(cx, best);
    assert!(passed.contains("Another started first"), "{passed}");
    assert!(!passed.contains("No answer"), "{passed}");
    assert!(
        row(cx, lighter).contains("✓ Plays · 12.2 Mbit/s"),
        "{}",
        row(cx, lighter)
    );
}

/// A start that was read and found too slow says so at once. It is not
/// still the row being started while the next one is looked for.
#[gpui::test]
fn a_start_found_too_slow_is_not_the_one_being_started(cx: &mut TestAppContext) {
    use crate::sources::Step;
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let asked = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        view.search.as_ref().unwrap().candidates.clone()
    });
    let row = |cx: &mut VisualTestContext, name: &str| {
        let tree = a11y(cx);
        let at = tree
            .find(&format!("\"label\": \"{}. ", facts_of(&shell, cx, name)))
            .unwrap_or_else(|| panic!("no row for {name}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    let best = "Sprite.Fright.2021.1080p.WEB";
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.begin_choosing(0, torflix_torrent::Cancel::new());
        s.choosing_step(&asked, Step::Asking(2), window, cx);
        s.choosing_step(&asked, Step::Measuring(0), window, cx);
    });
    cx.run_until_parked();
    assert!(row(cx, best).contains("Starting…"), "{}", row(cx, best));
    shell.update_in(cx, |s, window, cx| {
        s.choosing_step(
            &asked,
            Step::Measured(
                0,
                Verified::Slow {
                    rate_bps: 1_000_000,
                    needed_bps: 3_900_000,
                },
            ),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    let slow = row(cx, best);
    assert!(slow.contains("Too slow · 1.0 of 3.9 Mbit/s"), "{slow}");
    assert!(!slow.contains("Starting…"), "{slow}");
}

/// Only the releases Play asked say that they are being checked. Rows move
/// as verdicts come in: one that fails sinks, and the row that takes its
/// place was never asked and says nothing.
#[gpui::test]
fn only_the_sources_play_asked_say_they_are_checked(cx: &mut TestAppContext) {
    use crate::sources::Step;
    use torflix_core::policy::release::Verified;
    let (best, second, third) = (
        "Sprite.Fright.2021.1080p.WEB",
        "Sprite.Fright.2021.720p.WEB",
        "Sprite.Fright.2021.480p.WEB",
    );
    let (shell, cx, _sent) =
        film_with_releases(cx, &[(best, 'a', 40), (second, 'b', 30), (third, 'c', 20)]);
    cx.simulate_accessibility_activation();
    let row = |cx: &mut VisualTestContext, name: &str| {
        let tree = a11y(cx);
        let at = tree
            .find(&format!("\"label\": \"{}. ", facts_of(&shell, cx, name)))
            .unwrap_or_else(|| panic!("no row for {name}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    // Play asked the two best. The third waits its turn.
    let asked = shell.update_in(cx, |s, window, cx| {
        let view = s.discover.title.as_mut().unwrap();
        view.autoplay = false;
        let search = view.search.as_mut().unwrap();
        let at = |name: &str| search.candidates.iter().position(|c| c.name == name);
        let places = (at(best).unwrap(), at(second).unwrap());
        let asked = search.begin_choosing(places.0, torflix_torrent::Cancel::new());
        s.choosing_step(&asked, Step::Asking(2), window, cx);
        (asked, places)
    });
    let (asked, (first, _)) = asked;
    cx.run_until_parked();
    assert!(row(cx, best).contains("Checking…"), "{}", row(cx, best));
    assert!(row(cx, second).contains("Checking…"));
    assert!(!row(cx, third).contains("Checking…"), "{}", row(cx, third));

    // The best one's torrent fails and its row sinks below the others.
    shell.update_in(cx, |s, window, cx| {
        let failed = Verified::Failed("no answer in 20 s".into());
        s.choosing_step(&asked, Step::Marked(first, failed), window, cx);
    });
    cx.run_until_parked();
    assert!(row(cx, second).contains("Checking…"));
    let unasked = row(cx, third);
    assert!(!unasked.contains("Checking…"), "{unasked}");
    assert!(!unasked.contains("No answer"), "{unasked}");
    // The failed one is folded away, and the fold says what it holds.
    assert!(a11y(cx).contains("Show 1 that cannot play now"));
    click(cx, "show-all-sources");
    cx.run_until_parked();
    // It says what happened to it, in a mark and in a sentence.
    let failed = row(cx, best);
    assert!(!failed.contains("Checking…"), "{failed}");
    assert!(failed.contains(". No answer. "), "{failed}");
    assert!(failed.contains("No answer in 20 s"), "{failed}");
    assert!(!failed.contains("Not offered"), "{failed}");
}

/// A release that is set aside says why in a mark of its own: a clip is
/// "Too small" and a cinema recording is named as one, never one mark for
/// every reason. Neither can be played. A row whose health word says that
/// nobody shares it does not say so a second time.
#[gpui::test]
fn a_release_set_aside_says_why_in_its_mark(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;
    let (whole, clip, cinema, alone) = (
        "Sprite.Fright.2021.1080p.WEB",
        "Sprite.Fright.2021.720p.WEB.Promo",
        "Sprite.Fright.2021.HDCAM.x264",
        "Sprite.Fright.2021.480p.WEB",
    );
    let mut candidates = vec![
        candidate(whole, 'a', "torznab", 40, Confidence::High),
        candidate(clip, 'b', "torznab", 30, Confidence::High),
        candidate(cinema, 'c', "torznab", 20, Confidence::High),
        candidate(alone, 'd', "torznab", 0, Confidence::High),
    ];
    candidates[1].size = Some(400_000);
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx);
        s.find_sources(window, cx);
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab".into(),
                candidates,
                elapsed: Duration::from_millis(100),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.show_all = true;
        cx.notify();
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree = a11y(cx);
    let mut row = |name: &str| {
        let at = tree
            .find(&format!("\"label\": \"{}. ", facts_of(&shell, cx, name)))
            .unwrap_or_else(|| panic!("no row for {name}: {tree}"));
        tree[at..].lines().next().unwrap().to_owned()
    };
    assert!(row(clip).contains(". Too small. "), "{}", row(clip));
    assert!(row(clip).contains("a clip or promo"), "{}", row(clip));
    assert!(
        row(cinema).contains(". Cinema recording. "),
        "{}",
        row(cinema)
    );
    for mark in ["Not offered", "Set aside"] {
        assert!(!tree.contains(mark), "{mark}: {tree}");
    }
    // The count is there for a screen reader, and the policy's note about
    // it stays out of the line under the row.
    assert!(row(alone).contains("0 seeders"), "{}", row(alone));
    shell.update(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let ranked = search
            .ranked
            .iter()
            .find(|r| search.candidates[r.index].name == alone)
            .unwrap();
        assert!(ranked.notes.iter().any(|n| n == "No seeders reported"));
        let under = crate::ui::discover::brief_notes(ranked);
        assert!(!under.iter().any(|n| n.contains("seeders")), "{under:?}");
    });
}

/// A start that takes a while says what became of each source it passed
/// over, by what happened to it, and how many are still being checked. It
/// is said once, where Play was pressed, and not again above the list.
#[gpui::test]
fn a_start_counts_what_it_passed_over_by_cause(cx: &mut TestAppContext) {
    use crate::sources::Step;
    use torflix_core::policy::release::Verified;
    let releases: Vec<(String, char, u32)> = ['a', 'b', 'c', 'd', 'e', 'f', 'g']
        .iter()
        .zip([2160, 1440, 1080, 720, 576, 480, 360])
        .zip((0..7).rev())
        .map(|((hash, lines), seeders)| {
            let name = format!("Sprite.Fright.2021.{lines}p.WEB");
            (name, *hash, 20 + seeders)
        })
        .collect();
    let named: Vec<(&str, char, u32)> = releases
        .iter()
        .map(|(name, hash, seeders)| (name.as_str(), *hash, *seeders))
        .collect();
    let (shell, cx, _sent) = film_with_releases(cx, &named);
    cx.simulate_accessibility_activation();
    let asked = shell.update_in(cx, |s, window, cx| {
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        let picks = crate::sources::picks(&search.candidates, &search.ranked);
        assert_eq!(picks.len(), 7, "every release is one Play may ask");
        let asked = search.begin_choosing(picks[0].0, torflix_torrent::Cancel::new());
        s.choosing_step(&asked, Step::Asking(7), window, cx);
        (asked, picks)
    });
    let (asked, picks) = asked;
    let place = |nth: usize| picks[nth].0;
    let step = |cx: &mut VisualTestContext, step: Step| {
        shell.update_in(cx, |s, window, cx| {
            s.choosing_step(&asked, step, window, cx)
        });
        cx.run_until_parked();
        a11y(cx)
    };
    // Nothing is counted as checked beside a start before one is read.
    let tree = step(cx, Step::Marked(place(1), Verified::Unanswered));
    assert!(
        tree.contains("Passed over so far: 1 did not answer"),
        "{tree}"
    );
    assert!(!tree.contains("still being checked"), "{tree}");
    let tree = step(cx, Step::Measuring(place(0)));
    assert!(tree.contains("5 others are still being checked"), "{tree}");
    for (nth, why) in [
        (2, "no data in 15 s: nobody seems to be sharing it now"),
        (
            3,
            "it did not play: its file is not a video the player reads",
        ),
        (4, "its only video is not this episode"),
        (5, "no answer in 20 s"),
    ] {
        step(cx, Step::Marked(place(nth), Verified::Failed(why.into())));
    }
    let tree = a11y(cx);
    assert!(
        tree.contains(
            "Passed over so far: 2 did not answer, 1 sent nothing, 1 did not play, \
             1 was another episode"
        ),
        "{tree}"
    );
    assert!(tree.contains("1 other is still being checked"), "{tree}");
    // The banner says what the start is doing. The list below does not say
    // it a second time.
    assert!(
        cx.debug_bounds("starting-words").is_some(),
        "the banner is up"
    );
    assert!(
        cx.debug_bounds("sources-status").is_none(),
        "the start is said once"
    );
    // The one being read was too slow: it joins the count.
    let slow = Verified::Slow {
        rate_bps: 1_000_000,
        needed_bps: 9_000_000,
    };
    let tree = step(cx, Step::Measured(place(0), slow));
    assert!(
        tree.contains("2 did not answer, 1 sent nothing, 1 was too slow, 1 did not play"),
        "{tree}"
    );
    // Nothing else is left, so it is read once more, and the page says so.
    let tree = step(cx, Step::Measuring(place(0)));
    assert!(tree.contains("once more"), "{tree}");
}

fn film_file(hash: char) -> torflix_torrent::Metainfo {
    metainfo(hash, &[("Sprite.Fright.2021.1080p.WEB.mkv", 900_000_000)])
}

#[gpui::test]
fn leaving_a_title_drops_its_play_request(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    // The best source is being saved when the viewer opens Settings.
    shell.update_in(cx, |s, window, cx| {
        s.checked(0, film_file('a'), 0, window, cx);
        s.show_settings(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Settings);
        assert!(s.session.is_none(), "nothing plays behind Settings");
        assert!(!s.discover.title.as_ref().unwrap().autoplay);
    });
    // Back on the title, nothing is left busy.
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        assert!(search.adding.is_none());
    });
}

#[gpui::test]
fn saving_the_best_source_plays_it(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.checked(0, film_file('a'), 0, window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.session.is_some()));
}

#[gpui::test]
fn stopping_while_saving_plays_nothing(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.checked(0, film_file('a'), 0, window, cx);
        s.cancel_autoplay_start(cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.session.is_none(), "Stop wins over a save in flight");
    });
}

#[gpui::test]
fn a_torrent_without_video_moves_on_to_the_next_source(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    let first = shell.read_with(cx, |s, _| {
        s.discover
            .title
            .as_ref()
            .unwrap()
            .search
            .as_ref()
            .unwrap()
            .ranked[0]
            .index
    });
    shell.update_in(cx, |s, window, cx| {
        let notes = metainfo('a', &[("Sprite.Fright.2021/notes.nfo", 100)]);
        s.resolved_candidate(first, notes, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        assert!(matches!(
            search.candidates[first].verified,
            Some(Verified::Failed(ref why)) if why.contains("no .mkv or .mp4")
        ));
        // Its mark says what is wrong with it, and a start counts it so.
        let Some(Verified::Failed(why)) = &search.candidates[first].verified else {
            unreachable!()
        };
        assert_eq!(crate::ui::discover::failed_mark(why), "No video file");
        assert_eq!(
            crate::ui::discover::passed_over(&search.candidates),
            ["1 had no video file"]
        );
        // The failed source no longer leads, so the next try takes another.
        assert_ne!(search.ranked[0].index, first);
        assert!(s.session.is_none());
    });
}

#[gpui::test]
fn a_source_row_keeps_its_facts_clear_of_its_marks(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_with_sources(cx);
    let first = shell.update_in(cx, |s, _, _| {
        let view = s.discover.title.as_mut().unwrap();
        view.autoplay = false;
        let search = view.search.as_mut().unwrap();
        let first = search.ranked[0].index;
        // The longest mark a row shows.
        search.candidates[first].verified = Some(Verified::Slow {
            rate_bps: 10_900_000,
            needed_bps: 16_700_000,
        });
        s.reveal_sources();
        first
    });
    // The test platform looks bounds up by a name that lives as long as it.
    let named = |part: &str| -> &'static str { format!("source-{part}-{first}").leak() };
    // The last of the facts: where it came from.
    let (facts, marks) = (named("from"), named("marks"));
    for width in [560., 700., 900., 1000., 1100., 1180., 1280., 1600.] {
        cx.simulate_resize(size(px(width), px(700.)));
        cx.run_until_parked();
        let facts = cx.debug_bounds(facts).expect("the row's facts");
        let marks = cx.debug_bounds(marks).expect("the row's marks");
        assert!(
            marks.left() >= facts.right() || marks.top() >= facts.bottom(),
            "at {width}: {facts:?} under {marks:?}"
        );
        assert!(marks.right() <= px(width), "at {width}: {marks:?}");
    }
}

/// A source row says what it is in two lines. Its release's file-like name
/// shows on the chosen row and, for telling two alike apart, on request.
/// Saving one without playing is called what it does.
#[gpui::test]
fn a_source_row_is_short_until_more_is_asked(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    cx.simulate_accessibility_activation();
    let (first, second) = shell.update_in(cx, |s, _, _| {
        let view = s.discover.title.as_mut().unwrap();
        view.autoplay = false;
        let search = view.search.as_ref().unwrap();
        let rows = (search.ranked[0].index, search.ranked[1].index);
        s.reveal_sources();
        rows
    });
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.run_until_parked();
    let name = |row: usize| -> &'static str { format!("source-name-{row}").leak() };
    assert!(cx.debug_bounds(name(first)).is_none());
    assert!(cx.debug_bounds(name(second)).is_none());
    // A row's facts stand across it: its columns are wider in a wider
    // window, and line up from row to row.
    let site = |cx: &mut VisualTestContext, row: usize| {
        cx.debug_bounds(format!("source-from-{row}").leak())
            .expect("its site")
            .left()
    };
    let at = site(cx, first);
    assert_eq!(at, site(cx, second));
    cx.simulate_resize(size(px(1600.), px(900.)));
    cx.run_until_parked();
    assert!(site(cx, first) > at + px(150.), "{at:?}");
    assert_eq!(site(cx, first), site(cx, second));
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.run_until_parked();
    let tree = a11y(cx);
    // A reader hears what a viewer chooses by, not the file's name, which
    // comes with the details.
    assert!(!tree.contains("Sprite.Fright.2021.1080p.WEB"), "{tree}");
    // Play is a row's one action: saving without playing comes with the
    // details, and health is a word, not a count.
    assert!(!tree.contains("Save to your library"), "{tree}");
    assert!(
        tree.contains("Play 1080p · WEB-DL, 1.2 GB, 40 seeders, from "),
        "{tree}"
    );

    click(cx, "release-names");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Save to your library without playing: 1080p · WEB-DL, 1.2 GB"),
        "{tree}"
    );
    assert!(tree.contains("Release Sprite.Fright.2021.1080p.WEB"));
    assert!(cx.debug_bounds(name(first)).is_some());
    assert!(cx.debug_bounds(name(second)).is_some());
    click(cx, "release-names");
    cx.run_until_parked();
    assert!(cx.debug_bounds(name(second)).is_none());

    // Two rows that read alike show their names, and nothing else of
    // their details: the list keeps one height of row.
    shell.update_in(cx, |s, _, cx| {
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        let mut twin = search.candidates[first].clone();
        twin.name = "Sprite.Fright.2021.1080p.WEB.again".into();
        search.candidates[second] = twin;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(name(first)).is_some());
    assert!(cx.debug_bounds(name(second)).is_some());
    let tree = a11y(cx);
    assert!(!tree.contains("save it to your library"), "{tree}");
}

#[gpui::test]
fn the_source_list_is_reached_and_used_from_the_keys(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        s.discover.focus.focus(window, cx);
    });
    let cursor = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            s.discover
                .title
                .as_ref()
                .unwrap()
                .search
                .as_ref()
                .unwrap()
                .cursor_at()
        })
    };
    cx.simulate_keystrokes("s");
    assert_eq!(cursor(&shell, cx), Some(0));
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert!(tree.contains("Sources, best first"), "{tree}");
    cx.simulate_keystrokes("down down");
    assert_eq!(cursor(&shell, cx), Some(1), "the last row holds");
    // A release that arrives and ranks first does not move the choice.
    let chosen = shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        search.ranked[1].index
    });
    shell.update_in(cx, |s, window, cx| {
        use torflix_core::policy::release::Confidence;
        use torflix_providers::search::Event as SearchEvent;
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab".into(),
                candidates: vec![candidate(
                    "Sprite.Fright.2021.2160p.WEB",
                    'z',
                    "torznab",
                    500,
                    Confidence::High,
                )],
                elapsed: Duration::from_millis(100),
            },
            window,
            cx,
        );
    });
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let at = search.cursor_at().unwrap();
        assert_eq!(
            search.ranked[at].index, chosen,
            "the same release stays chosen"
        );
        assert_eq!(at, 2);
    });
    // Enter acts on the chosen row: here it asks to allow torrents first.
    cx.simulate_keystrokes("enter");
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        assert!(
            search.status.contains("See Peers below"),
            "{}",
            search.status
        );
        // And at the top of the page, where Play was asked for.
        let trouble = s.discover.title.as_ref().unwrap().trouble.clone();
        assert!(
            trouble
                .as_deref()
                .is_some_and(|t| t.contains("Peers, at the end of this page")),
            "{trouble:?}"
        );
    });
    // All of it shows, wrapped, in a narrow window too.
    cx.simulate_resize(size(px(520.), px(563.)));
    shell.update_in(cx, |s, _, _| {
        s.discover.title_scroll_to_top();
    });
    cx.run_until_parked();
    let window = cx.update(|window, _| window.viewport_size());
    let status = cx
        .debug_bounds("play-trouble-words")
        .expect("the reason is laid out");
    assert!(status.right() <= window.width, "{status:?}");
    assert!(
        status.size.height > px(30.),
        "it wraps rather than cuts: {status:?}"
    );
    // Escape leaves the list before it leaves the page; Up from the top
    // does too.
    cx.simulate_keystrokes("escape");
    assert_eq!(cursor(&shell, cx), None);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    cx.simulate_keystrokes("tab up");
    assert_eq!(cursor(&shell, cx), None);
}

#[gpui::test]
fn a_source_being_checked_blocks_the_play_keys(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().autoplay = false;
        s.discover.focus.focus(window, cx);
        // Two films in one torrent: the viewer is asked which.
        let two = metainfo(
            'a',
            &[
                ("A.Film.2021.mkv", 900_000_000),
                ("Another.Film.2021.mkv", 900_000_000),
            ],
        );
        s.resolved_candidate(0, two, window, cx);
    });
    let choosing = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
            matches!(
                search.adding,
                Some((_, _, crate::ui::discover::Adding::ChoosingFile { .. }, _))
            )
        })
    };
    assert!(choosing(&shell, cx));
    cx.simulate_keystrokes("b s a");
    assert!(choosing(&shell, cx), "the file choice is still open");
    // Down moves to the second file; the arrows stay within the list.
    cx.simulate_keystrokes("down down");
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let Some((_, _, crate::ui::discover::Adding::ChoosingFile { at, .. }, _)) = &search.adding
        else {
            panic!("choosing a file");
        };
        assert_eq!(*at, 1);
    });
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert!(tree.contains("Unavailable while"), "{tree}");
}

/// The film saved to the library from its best source, played once and
/// stopped, so it is back on its title page with a saved source.
fn film_in_library(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    &mut VisualTestContext,
    std::sync::mpsc::Receiver<Action>,
) {
    let (shell, cx, sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| {
        s.checked(0, film_file('a'), 0, window, cx)
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_some());
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.discover.title.as_ref().unwrap().work.is_some());
    });
    (shell, cx, sent)
}

#[gpui::test]
fn a_library_play_left_behind_does_not_start(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    // Play asks the library for the saved source (its card is not on a
    // shelf yet); Home is opened before it answers.
    shell.update_in(cx, |s, window, cx| {
        s.shelves.clear();
        s.play_title(window, cx);
        s.show_home(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.session.is_none(), "nothing plays behind Home");
    });
}

#[gpui::test]
fn a_saved_source_that_fails_to_open_falls_back_to_the_best_release(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_some(), "the saved source opens first");
        s.handle(Event::Ended(Err("The file is missing".into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(!s.notice.contains("Playback failed"), "{}", s.notice);
        // It went on to the best release, which here asks to allow
        // torrent transfers first.
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        assert!(search.status.contains("See Peers"), "{}", search.status);
    });
    // A source that played and then failed is reported as before.
    shell.update_in(cx, |s, window, cx| {
        s.discover.title.as_mut().unwrap().search = None;
        s.play_title(window, cx);
    });
    cx.run_until_parked();
    snapshot(&shell, cx, 1., 30., 600.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Err("The swarm left".into())), window, cx)
    });
    shell.read_with(cx, |s, _| {
        assert!(s.notice.contains("Playback failed"), "{}", s.notice)
    });
}

/// A saved source given up as it starts, with no other source known yet:
/// the player's opening card stays on screen while another is found,
/// rather than the title page, and Escape stops there.
#[gpui::test]
fn a_saved_source_given_up_keeps_the_opening_card_while_another_is_found(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_some(), "the saved source opens first");
        // No other source is known, and the one indexer never answers.
        s.discover.title.as_mut().unwrap().search = None;
        let (answer, events) = async_channel::unbounded();
        std::mem::forget(answer);
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        let error = "no data in 15 s: nobody seems to be sharing it now";
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    shell.read_with(cx, |s, _| {
        assert!(s.starting(), "it goes on to another source");
        assert!(s.finding_next(), "the opening card holds the screen");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-opening").is_some());
    assert!(cx.debug_bounds("title-play").is_none(), "not the page");
    let tree = a11y(cx);
    assert!(tree.contains("did not play"), "{tree}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(!s.starting() && !s.handoff);
    });
}

/// A saved source that nobody sends any more is given up as it starts.
/// The title page says so in plain words and plays the best of the others:
/// the one that just failed is marked, and not tried again.
#[gpui::test]
fn a_saved_source_nobody_sends_gives_way_to_another(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Verified;
    let (shell, cx, _sent) = film_in_library(cx);
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_some(), "the saved source opens first");
        // What the watch over a playing start ends it with.
        let error = "no data in 15 s: nobody seems to be sharing it now";
        assert!(crate::sources::gave_up(error));
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.session.is_none());
        assert!(!s.notice.contains("Playback failed"), "{}", s.notice);
        let view = s.discover.title.as_ref().unwrap();
        let (hash, why) = view.avoid.as_ref().expect("the saved source is set aside");
        assert_eq!(*hash, "a".repeat(40));
        assert_eq!(why, "nobody is sharing it right now");
        let search = view.search.as_ref().unwrap();
        let failed = search
            .candidates
            .iter()
            .find(|c| c.info_hash.as_deref() == Some(hash.as_str()))
            .expect("it is still listed");
        assert_eq!(
            failed.verified,
            Some(Verified::Failed(
                "It did not play just now: nobody is sharing it right now".into()
            ))
        );
        // The other release is the one Play goes on with.
        let best = &search.candidates[search.ranked[0].index];
        assert_eq!(best.info_hash.as_deref(), Some("b".repeat(40).as_str()));
    });
}

/// Play on a saved torrent looks for the other releases while it starts,
/// so one that has gone silent is replaced without waiting for a search
/// that only began when it was given up.
#[gpui::test]
fn play_on_a_saved_torrent_looks_for_the_others_while_it_starts(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    // The page as it is opened from the library: nothing searched yet.
    shell.update_in(cx, |s, _, _| {
        s.discover.title.as_mut().unwrap().search = None;
    });
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    let begun = shell.read_with(cx, |s, _| {
        assert!(s.session.is_some(), "the saved source opens at once");
        // Nothing on the page changes while it plays.
        assert!(s.discover.title.as_ref().unwrap().search.is_none());
        s.discover
            .early
            .as_ref()
            .expect("the others are being looked for")
            .started
    });
    // It is given up: the page goes on with that search, not a new one.
    shell.update_in(cx, |s, window, cx| {
        let error = "no data in 7 s: nobody seems to be sharing it now";
        assert!(crate::sources::gave_up(error));
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.discover.early.is_none());
        let view = s.discover.title.as_ref().unwrap();
        assert_eq!(view.search.as_ref().unwrap().started, begun);
    });
}

/// A page that already lists the other releases asks nobody again.
#[gpui::test]
fn play_beside_a_finished_search_asks_nobody_again(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_some());
        assert!(s.discover.title.as_ref().unwrap().search.is_some());
        assert!(s.discover.early.is_none());
    });
}

/// The same from Home: a source too slow to play is given up as it starts,
/// and the title page opens to find another. It is not started again.
#[gpui::test]
fn a_source_given_up_from_home_is_replaced_on_its_title_page(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    let card = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        view.work.as_ref().unwrap().id.0 as u64
    });
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    let (shelf, item) = shell
        .read_with(cx, |s, _| s.find(card))
        .expect("the film has a card on Home");
    let _sent = session_on(&shell, cx, shelf, item);
    shell.update_in(cx, |s, window, cx| {
        let error = "Too slow to play: its swarm sends 1.2 of the 15.0 Mbit/s it needs";
        assert!(crate::sources::gave_up(error));
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title, "its title page takes over");
        assert!(s.session.is_none(), "the slow source is not started again");
        assert!(s.discover.replace.is_none());
        let view = s.discover.title.as_ref().unwrap();
        let (hash, why) = view.avoid.as_ref().expect("the saved source is set aside");
        assert_eq!(*hash, "a".repeat(40));
        assert_eq!(why, "its swarm sends 1.2 of the 15.0 Mbit/s it needs");
    });
}

/// Play does not spend its wait on an indexer that is always slower than
/// the wait: with a confident source known that is well shared, it starts
/// when the others have answered. It still waits for one that usually
/// answers in time, and for one it has never timed. With only a barely
/// shared source known it waits for the slow one too: what that one lists
/// may be all that plays.
#[gpui::test]
fn play_does_not_wait_for_an_indexer_that_is_always_slow(cx: &mut TestAppContext) {
    use crate::ui::discover::ProviderState;
    use torflix_core::policy::health::Health;
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;
    let (shell, cx, _sent) = film_in_library(cx);
    // A search of two indexers, of which the quick one answers with a
    // confident source. Whether Play started on it without the other.
    let mut starts = |usual: Option<i64>, seeders: u32| {
        shell.update_in(cx, |s, window, cx| {
            s.find_sources(window, cx);
            s.health.clear();
            if let Some(usual) = usual {
                let mut health = Health::new("torznab:slow");
                health.answered(usual);
                s.health.insert("torznab:slow".into(), health);
            }
            let view = s.discover.title.as_mut().unwrap();
            (view.autoplay, view.trouble) = (true, None);
            let search = view.search.as_mut().unwrap();
            search.done = false;
            search.providers = ["torznab:quick", "torznab:slow"]
                .map(|name| (name.to_owned(), ProviderState::Searching))
                .to_vec();
            s.apply_search(
                SearchEvent::Results {
                    provider: "torznab:quick".into(),
                    candidates: vec![candidate(
                        "Sprite.Fright.2021.1080p.WEB",
                        'b',
                        "torznab",
                        seeders,
                        Confidence::High,
                    )],
                    elapsed: Duration::from_millis(300),
                },
                window,
                cx,
            );
            let view = s.discover.title.as_ref().unwrap();
            let search = view.search.as_ref().unwrap();
            assert_eq!(
                search.providers[1],
                ("torznab:slow".to_owned(), ProviderState::Searching),
                "the slow one is still asked: its answer joins the list when it comes"
            );
            // The test store allows no transfers, so a start ends by saying
            // so where Play was pressed. A wait says nothing.
            let said = view.trouble.as_deref().unwrap_or_default();
            assert_eq!(
                said.starts_with("Allow torrent transfers first"),
                !view.autoplay,
                "{said}"
            );
            // The quick one's time is remembered for the next search.
            assert_eq!(s.health["torznab:quick"].answer_ms, Some(300));
            !view.autoplay
        })
    };
    assert!(
        starts(Some(10_100), 40),
        "an indexer that lately took ten seconds is not waited for"
    );
    assert!(
        !starts(Some(1_200), 40),
        "one that answers within Play's wait is waited for"
    );
    assert!(!starts(None, 40), "and so is one never timed");
    assert!(
        !starts(Some(10_100), 1),
        "with one seeder on the only source known, the slow indexer is waited for too"
    );
}

/// From a card on Home to a film that plays, when its saved source has gone
/// silent: the start is given up, the title page opens to find another, the
/// one that was given up is marked and passed over, and the other is saved
/// as the film's source and plays. The search's answer and the chooser's
/// verdict are handed to the page as their workers would: the test store
/// has no indexers and allows no transfers, so nothing reaches the network.
#[gpui::test]
fn a_card_whose_source_went_silent_plays_from_another(cx: &mut TestAppContext) {
    use crate::sources::{Chosen, Picked};
    use torflix_core::policy::release::{Confidence, Verified};
    use torflix_providers::search::Event as SearchEvent;
    let (shell, cx, _sent) = film_in_library(cx);
    let (card, work) = shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        let work = view.work.as_ref().unwrap().id;
        (work.0 as u64, work)
    });
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    let (shelf, item) = shell
        .read_with(cx, |s, _| s.find(card))
        .expect("the film has a card on Home");
    let _sent = session_on(&shell, cx, shelf, item);
    // What the watch over a start ends it with when nobody sends it.
    shell.update_in(cx, |s, window, cx| {
        let error = "no data in 15 s: nobody seems to be sharing it now";
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title, "its title page takes over");
        assert!(
            s.session.is_none(),
            "the silent source is not started again"
        );
        let view = s.discover.title.as_ref().unwrap();
        let (hash, why) = view.avoid.as_ref().expect("the saved source is set aside");
        assert_eq!(*hash, "a".repeat(40));
        assert_eq!(why, "nobody is sharing it right now");
        assert!(view.search.is_some(), "it looked for another source");
    });
    // The search answers with the source that was given up and one other,
    // and Play goes on by itself.
    let asked = shell.update_in(cx, |s, window, cx| {
        s.find_sources(window, cx);
        let found = [
            ("Sprite.Fright.2021.1080p.WEB", 'a', 40),
            ("Sprite.Fright.2021.720p.WEB", 'b', 30),
        ];
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab".into(),
                candidates: found
                    .iter()
                    .map(|(name, hash, seeders)| {
                        candidate(name, *hash, "torznab", *seeders, Confidence::High)
                    })
                    .collect(),
                elapsed: Duration::from_millis(100),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
        s.discover.title.as_mut().unwrap().autoplay = true;
        s.autoplay_check(window, cx);
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        search.candidates.clone()
    });
    cx.run_until_parked();
    cx.simulate_accessibility_activation();
    let place = |hash: char| {
        let hash = hash.to_string().repeat(40);
        asked
            .iter()
            .position(|c| c.info_hash.as_deref() == Some(hash.as_str()))
            .unwrap()
    };
    shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        // The one given up a moment ago is not asked again.
        assert!(matches!(
            search.candidates[place('a')].verified,
            Some(Verified::Failed(_))
        ));
        let picks = crate::sources::picks(&search.candidates, &search.ranked);
        assert_eq!(picks.len(), 1, "{picks:?}");
        assert_eq!(picks[0].0, place('b'));
    });
    // Its row says what happened, in the viewer's words.
    click(cx, "show-all-sources");
    cx.run_until_parked();
    let tree = a11y(cx);
    let at = tree
        .find(&format!(
            "\"label\": \"{}. ",
            facts_of(&shell, cx, "Sprite.Fright.2021.1080p.WEB")
        ))
        .unwrap_or_else(|| panic!("no row for the saved source: {tree}"));
    let row = tree[at..].lines().next().unwrap();
    assert!(row.contains(". Did not play. "), "{row}");
    assert!(row.contains("nobody is sharing it right now"), "{row}");
    assert!(!row.contains("no data in 15 s"), "{row}");
    // Play asks the one that is left, and the chooser read its start: it
    // is saved and plays.
    shell.update_in(cx, |s, window, cx| {
        let search = s.discover.title.as_mut().unwrap().search.as_mut().unwrap();
        search.begin_choosing(place('b'), torflix_torrent::Cancel::new());
        let picked = Picked {
            index: place('b'),
            metainfo: film_file('b'),
            file: 0,
            verified: Verified::Readable {
                rate_bps: 12_000_000,
                needed_bps: None,
            },
        };
        s.chosen(&asked, Chosen::Play(picked), window, cx);
    });
    cx.run_until_parked();
    let store = shell.read_with(cx, |s, _| {
        let session = s.session.as_ref().expect("the film plays");
        assert_eq!(
            session.saving.as_ref().map(|saving| saving.work),
            Some(work)
        );
        assert!(s.notice.is_empty(), "{}", s.notice);
        s.store.clone()
    });
    let sources = store.run_blocking(move |r| r.sources(work)).unwrap();
    let current: Vec<&str> = sources
        .iter()
        .filter(|s| s.current)
        .map(|s| s.info_hash.as_str())
        .collect();
    assert_eq!(current, ["b".repeat(40)], "it plays from the other source");
}

#[gpui::test]
fn a_missing_local_file_says_how_to_fix_it(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let id = saved.id;
    store
        .run_blocking(move |r| {
            let work = r
                .add_local_file(std::path::Path::new("/films/Sprite_Fright.mkv"), 1)?
                .id;
            r.link_work(
                work,
                &torflix_store::CatalogLink { id, episode: None },
                "Sprite Fright",
            )?;
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let (actions, _sent) = std::sync::mpsc::channel();
    shell.update(cx, |s, _| s.fake_player = Some(actions));
    // A click on the film plays the file it is linked to.
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, true, window, cx)
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.session.is_some(), "the file opens first");
        s.handle(Event::Ended(Err("No such file".into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.notice.contains("Sprite_Fright.mkv"), "{}", s.notice);
        assert!(s.notice.contains("Locate the file…"), "{}", s.notice);
        let view = s.discover.title.as_ref().unwrap();
        assert!(!view.autoplay, "no torrent is tried for a file's title");
        assert!(view.missing_file, "the page offers to locate it");
    });
    // The whole remedy shows: a line of its own under the bar, inside the
    // window, wrapping rather than cut, even in a narrow window.
    cx.simulate_resize(size(px(600.), px(430.)));
    cx.run_until_parked();
    let line = cx
        .debug_bounds("notice-line")
        .expect("the notice has its own line");
    assert!(line.right() <= px(600.), "{line:?}");
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert!(
        tree.contains("Locate the file…"),
        "the status says the remedy"
    );
    assert!(
        tree.contains("Locate the file: choose where it is now"),
        "the remedy is on the page"
    );
    assert!(line.size.height > px(30.), "it wraps: {line:?}");
    // The remedy works: the title points at the file's new place, and Play
    // opens it there.
    let dir = tempfile::tempdir().unwrap();
    let moved = dir.path().join("Sprite_Fright.mkv");
    std::fs::write(&moved, b"video").unwrap();
    let wrong = dir.path().join("notes.txt");
    std::fs::write(&wrong, b"text").unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.relocate_work(title_work(s), wrong, window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.notice.starts_with("Choose a video file"), "{}", s.notice);
        assert!(s.discover.title.as_ref().unwrap().missing_file);
    });
    shell.update_in(cx, |s, window, cx| {
        s.relocate_work(title_work(s), moved.clone(), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert!(!view.missing_file, "{}", s.notice);
        assert!(s.notice.starts_with("Found it"), "{}", s.notice);
        assert!(s.session.is_none(), "the failed file closed");
        match &view.work.as_ref().unwrap().kind {
            torflix_core::WorkKind::LocalFile { path, .. } => {
                assert_eq!(path, &std::path::absolute(&moved).unwrap())
            }
            other => panic!("{other:?}"),
        }
    });
    shell.update_in(cx, |s, window, cx| s.play_title(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_some(), "Play opens the file at its new place");
        assert_eq!(s.page, Page::Player);
    });
}

#[gpui::test]
fn a_title_still_opening_is_dropped_after_a_trip_away(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    // Asked to play from Home, then Discover and back before it opens.
    shell.update_in(cx, |s, window, cx| {
        s.open_card(open.clone(), true, window, cx);
        s.show_discover(window, cx);
        s.show_home(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.discover.title.is_none(), "the old request does not open");
        assert!(!s.notice.starts_with("Opening"), "{}", s.notice);
    });
    // Asked again and left alone, it opens.
    shell.update_in(cx, |s, window, cx| s.open_card(open, false, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
}

#[gpui::test]
fn right_clicking_another_result_drops_the_one_opening(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.suggested = (0..2)
            .map(|i| crate::ui::library::Work::opening(i, "Film", "Movie".into(), open.clone()))
            .collect();
        cx.notify();
    });
    cx.run_until_parked();
    let second = shell.read_with(cx, |s, _| {
        s.card_bounds.borrow()[&crate::ui::menu::result_key(1)].center()
    });
    // Open the first, then right-click the second before the first opens.
    shell.update_in(cx, |s, window, cx| s.activate_result(0, false, window, cx));
    assert!(shell.read_with(cx, |s, _| s.result_opening()));
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: second,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Right,
        position: second,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Discover, "the first result does not open");
        assert_eq!(s.discover.selected, 1);
        assert!(s.menu.is_some(), "the second result's menu is open");
        assert!(!s.result_opening());
        assert!(!s.notice.starts_with("Opening"), "{}", s.notice);
    });
    // Escape closes the menu; a new open can be stopped with Escape too.
    cx.simulate_keystrokes("escape");
    shell.update_in(cx, |s, window, cx| s.activate_result(0, true, window, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Discover, "Escape stopped it");
        assert!(s.discover.title.is_none());
    });
}

#[gpui::test]
fn home_entered_fresh_starts_at_the_top_and_back_keeps_the_place(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let place = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| (s.current, s.shelves[s.current].selected))
    };
    cx.simulate_keystrokes("down right right");
    let deep = place(&shell, cx);
    assert_ne!(deep, (0, 0));
    // Settings and Back: the same card.
    cx.simulate_keystrokes("s");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    assert_eq!(place(&shell, cx), deep, "Back keeps the place");
    // Settings, then H: a new visit from the top.
    cx.simulate_keystrokes("s");
    shell.update_in(cx, |s, window, cx| s.settings_page.focus.focus(window, cx));
    cx.simulate_keystrokes("h");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    assert_eq!(place(&shell, cx), (0, 0), "a new visit starts at the top");
}

#[gpui::test]
fn settings_entered_fresh_starts_at_the_top(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 3);
    cx.simulate_resize(size(px(900.), px(500.)));
    cx.simulate_keystrokes("s");
    cx.run_until_parked();
    let offset = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.settings_page.scroll.offset().y)
    };
    shell.update(cx, |s, cx| {
        s.settings_page.scroll.set_offset(point(px(0.), px(-400.)));
        cx.notify();
    });
    cx.run_until_parked();
    let deep = offset(&shell, cx);
    assert!(deep < px(0.), "the page scrolled");
    // Opening Settings again while on it keeps the place.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    assert_eq!(offset(&shell, cx), deep);
    // Leaving and coming back is a new visit from the top.
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    cx.simulate_keystrokes("s");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    assert_eq!(offset(&shell, cx), px(0.), "a new visit starts at the top");
}

#[gpui::test]
fn choosing_a_source_belongs_to_the_request_it_was_made_for(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.suggested = [10, 11]
            .iter()
            .map(|&i| crate::ui::library::Work::opening(i, "Film", "Movie".into(), open.clone()))
            .collect();
        cx.notify();
    });
    cx.run_until_parked();
    let choosing_on_page = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            assert_eq!(s.page, Page::Title);
            s.discover
                .title
                .as_ref()
                .and_then(|t| t.search.as_ref())
                .and_then(|search| search.cursor)
                .is_some()
        })
    };
    // Choose a source on the first result, then open the second with
    // Details before the first arrives: the second page only shows.
    shell.update_in(cx, |s, window, cx| {
        s.choose_result_source(0, window, cx);
        s.activate_result(1, false, window, cx);
    });
    cx.run_until_parked();
    assert!(
        !choosing_on_page(&shell, cx),
        "Details never inherits a choice"
    );
    shell.read_with(cx, |s, _| assert!(!s.discover.choosing));
    // Choose a source, then cancel: the wish goes with the request.
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
    shell.update_in(cx, |s, window, cx| {
        s.choose_result_source(0, window, cx);
        s.drop_opening();
    });
    shell.read_with(cx, |s, _| assert!(!s.discover.choosing));
    // Asked alone, it does choose.
    shell.update_in(cx, |s, window, cx| s.choose_result_source(1, window, cx));
    cx.run_until_parked();
    assert!(
        choosing_on_page(&shell, cx),
        "the source list takes the keys"
    );
}

#[gpui::test]
fn a_menu_left_open_never_acts_on_a_result_that_replaced_its_own(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    let cards = |ids: [u64; 2]| -> Vec<crate::ui::library::Work> {
        ids.iter()
            .map(|&i| crate::ui::library::Work::opening(i, "Film", "Movie".into(), open.clone()))
            .collect()
    };
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.suggested = cards([10, 11]);
        cx.notify();
    });
    cx.run_until_parked();
    // The menu of the first result opens; then other results take the
    // same places before Play is chosen.
    shell.update_in(cx, |s, window, cx| {
        s.result_menu(0, gpui::point(px(100.), px(200.)), window, cx)
    });
    shell.update(cx, |s, cx| {
        s.suggested = cards([20, 21]);
        cx.notify();
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Discover, "nothing else plays in its place");
        assert!(s.notice.contains("The results changed"), "{}", s.notice);
    });
    // With the results unchanged, the same menu plays its own result.
    shell.update_in(cx, |s, window, cx| {
        s.result_menu(1, gpui::point(px(100.), px(200.)), window, cx)
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
}

#[gpui::test]
fn discover_entered_fresh_starts_at_the_top(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_keystrokes("d");
    shell.update_in(cx, |s, _, cx| {
        s.discover
            .results_scroll
            .set_offset(gpui::point(px(0.), px(-400.)));
        s.discover.selected = 5;
        cx.notify();
    });
    cx.simulate_keystrokes("escape d");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Discover);
        assert_eq!(s.discover.results_scroll.offset().y, px(0.));
        assert_eq!(s.discover.selected, 0);
    });
}

#[gpui::test]
fn the_top_bar_keeps_its_buttons_in_a_narrow_window(cx: &mut TestAppContext) {
    let (_shell, cx) = open(cx, 0);
    cx.simulate_resize(size(px(600.), px(430.)));
    cx.run_until_parked();
    for id in ["add-menu", "profile", "tab-settings"] {
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is laid out"));
        assert!(
            bounds.right() <= px(600.),
            "{id} ends at {:?}",
            bounds.right()
        );
    }
}

#[gpui::test]
fn escape_stops_a_start_and_stays_on_the_title(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_with_sources(cx);
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    // Playing on activation is under way.
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        let view = s.discover.title.as_ref().unwrap();
        assert!(!view.autoplay);
        assert!(view.search.as_ref().unwrap().status.contains("Stopped"));
    });
    // With nothing starting, Escape goes back.
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_ne!(s.page, Page::Title));
}

#[gpui::test]
fn a_series_needs_an_episode_and_lists_seasons(cx: &mut TestAppContext) {
    use torflix_core::catalog::*;
    let series = CatalogTitle {
        kind: TitleKind::Series,
        name: "Coastline".into(),
        runtime: Some(50),
        network: Some("Channel 4".into()),
        ..film()
    };
    let episode = |season, number: Option<u32>, name: &str, date: Option<&str>| CatalogEpisode {
        season,
        number,
        name: name.into(),
        date: date.map(str::to_owned),
        stamp_ms: None,
        special: season == 0,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    };
    let episodes = vec![
        episode(0, None, "Behind the scenes", None),
        episode(1, Some(1), "Pilot", Some("2020-01-01")),
        episode(1, Some(2), "Lies", Some("2020-01-08")),
        episode(2, Some(1), "Return", None),
    ];
    let (store, saved) = catalog_store(series, episodes, None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    // Season 1 opens first; specials sort last.
    assert!(tree.contains("E1 · Pilot · Aired 1 Jan 2020"), "{tree}");
    assert!(tree.contains("Specials"));
    assert!(!tree.contains("Return"));
    // Until sources are asked for, the page has one way to them, beside
    // Play, and no empty panel for them.
    assert!(tree.contains("Choose a source"), "{tree}");
    assert!(!tree.contains("Refresh"), "{tree}");
    shell.update_in(cx, |s, window, cx| s.find_sources(window, cx));
    shell.read_with(cx, |s, _| {
        assert!(s.discover.title.as_ref().unwrap().search.is_none());
        assert_eq!(s.discover.status.as_ref(), "Choose an episode first");
    });
    shell.update_in(cx, |s, _, cx| s.select_season(2, cx));
    let tree = a11y(cx);
    assert!(tree.contains("E1 · Return · Date not announced"), "{tree}");
    shell.update_in(cx, |s, window, cx| s.select_episode(3, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert_eq!(view.link().episode, Some((2, 1)));
    });
    assert!(a11y(cx).contains("Choose a source"));
}

/// The next episode of a followed series that aired these days is news:
/// Home leads with it, says it is new and how ready it is, and what the
/// series is about.
#[gpui::test]
fn an_episode_that_just_aired_is_news_on_home(cx: &mut TestAppContext) {
    use torflix_core::catalog::*;
    let days_ago = |days: i64| {
        let at = torflix_store::now_ms() - days * 86_400_000;
        jiff::Timestamp::from_millisecond(at)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::UTC)
            .date()
            .to_string()
    };
    let series = CatalogTitle {
        kind: TitleKind::Series,
        name: "Coastline".into(),
        runtime: Some(50),
        ids: vec![ExternalId {
            provider: ids::TMDB_TV.into(),
            value: "4242".into(),
        }],
        ..film()
    };
    let episode = |number: u32, name: &str, date: String| CatalogEpisode {
        season: 1,
        number: Some(number),
        name: name.into(),
        date: Some(date),
        stamp_ms: None,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    };
    let episodes = vec![episode(1, "Pilot", days_ago(3))];
    let (store, saved) = catalog_store(series, episodes, None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    click(cx, "follow");
    // The follow is saved, then Home's shelves are read again.
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let tree = a11y(cx);
    assert!(
        tree.contains("Coastline, S1 E1 · Pilot, New · No source yet"),
        "{tree}"
    );
    assert!(
        cx.debug_bounds("lead-about").is_some(),
        "says what it is about"
    );
}

/// Following from a series' page: Follow, per-series preparation, watched
/// corrections that move the next episode, then the Activity page.
#[gpui::test]
fn a_series_is_followed_and_corrected_from_its_page(cx: &mut TestAppContext) {
    use torflix_core::catalog::*;
    let series = CatalogTitle {
        kind: TitleKind::Series,
        name: "Coastline".into(),
        runtime: Some(50),
        ..film()
    };
    let episode = |season, number: Option<u32>, name: &str, date: Option<&str>| CatalogEpisode {
        season,
        number,
        name: name.into(),
        date: date.map(str::to_owned),
        stamp_ms: None,
        special: season == 0,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    };
    let episodes = vec![
        episode(0, None, "Behind the scenes", None),
        episode(1, Some(1), "Pilot", Some("2020-01-01")),
        episode(1, Some(2), "Lies", Some("2020-01-08")),
        episode(2, Some(1), "Return", None),
    ];
    let (store, saved) = catalog_store(series, episodes, None);
    let catalog = saved.id;
    let lies = saved
        .episodes
        .iter()
        .position(|e| e.name == "Lies")
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    let tree = a11y(cx);
    assert!(tree.contains("Follow “Coastline” to hear"), "{tree}");

    click(cx, "follow");
    let follows = |store: &Store| {
        let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
        store.run_blocking(move |r| r.follows(ada)).unwrap()
    };
    assert_eq!(follows(&store).len(), 1);
    let tree = a11y(cx);
    assert!(
        tree.contains("Next: S1 E1 · Pilot. No source yet"),
        "{tree}"
    );
    // The choices stay folded away until they are asked for.
    assert!(!tree.contains("Profile default (off)"), "{tree}");
    // From the keyboard: Tab from Following reaches its options, and
    // Enter unfolds them.
    let press = |key: &'static str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    shell.update_in(cx, |_, window, cx| {
        window.focus_next(cx);
    });
    let focused_options = |cx: &mut VisualTestContext| {
        let tree = a11y(cx);
        let json: serde_json::Value = serde_json::from_str(&tree).unwrap();
        let key = json["gpui_focus"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_default();
        json["nodes"][key.as_str()]["aria"]["label"].as_str()
            == Some("Options for following this series")
    };
    for _ in 0..40 {
        if focused_options(cx) {
            break;
        }
        press("tab", cx);
    }
    assert!(focused_options(cx), "Tab reaches the follow options");
    press("enter", cx);
    assert!(a11y(cx).contains("Profile default (off)"));

    // Its episodes' own menus open from the keys too: Tab reaches the
    // chosen episode's, Enter opens it, and Escape gives the keys back.
    click(cx, &*format!("episode-more-{lies}").leak());
    press("escape", cx);
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    let name = |cx: &mut VisualTestContext| {
        let json: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
        let key = json["gpui_focus"].as_str().unwrap_or_default().to_owned();
        let label = &json["nodes"][key.as_str()]["aria"]["label"];
        label.as_str().unwrap_or_default().to_owned()
    };
    let mut passed = Vec::new();
    for _ in 0..60 {
        press("tab", cx);
        passed.push(name(cx));
        if passed.last().unwrap().starts_with("More for E2") {
            break;
        }
    }
    let more = passed.iter().filter(|n| n.starts_with("More for")).count();
    assert_eq!(more, 1, "one stop, the chosen episode's: {passed:?}");
    for key in ["enter", "space"] {
        press(key, cx);
        assert!(a11y(cx).contains("Mark watched up to here"), "{key}");
        press("escape", cx);
        assert!(
            name(cx).starts_with("More for E2"),
            "{key}: the keys are back"
        );
    }
    press("shift-tab", cx);
    press("tab", cx);
    assert!(name(cx).starts_with("More for E2"), "both ways");

    // Watched up to the second episode: the next one has no date yet.
    // An episode's own button opens its menu, as a right click does: it
    // marks the episode, or everything up to it.
    let tree = a11y(cx);
    assert!(
        tree.contains("More for E2: mark it watched or choose its source"),
        "{tree}"
    );
    click(cx, &*format!("episode-more-{lies}").leak());
    let tree = a11y(cx);
    assert!(tree.contains("Mark watched up to here"), "{tree}");
    shell.update_in(cx, |s, window, cx| {
        s.run_command(crate::ui::menu::Command::WatchedThrough(lies), window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("E1 · Pilot · Aired 1 Jan 2020 · Watched"),
        "{tree}"
    );
    assert!(tree.contains("Next: S2 E1 · Return. No date yet"), "{tree}");
    shell.update_in(cx, |s, window, cx| {
        s.run_command(
            crate::ui::menu::Command::EpisodeWatched(lies, false),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("Next: S1 E2 · Lies. No source yet"));

    click(cx, "prepare-on");
    assert_eq!(follows(&store)[0].prepare, Some(true));
    click(cx, "follow-notify");
    assert!(!follows(&store)[0].notify);

    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    let tree = a11y(cx);
    assert!(
        tree.contains("Coastline · S1 E2 · Lies. No source yet"),
        "{tree}"
    );
    assert!(tree.contains("Media cache:"));
    assert!(tree.contains("Downloads: 0 MB, kept apart from the cache"));
    assert!(!tree.contains("Nothing queued"), "{tree}");
    click(cx, "activity-tasks");
    assert!(a11y(cx).contains("Nothing queued"));
    assert!(tree.contains("Pause background work"));
    click(cx, "activity-pause");
    shell.read_with(cx, |s, _| assert!(s.device.background_paused));
    assert!(a11y(cx).contains("Resume background work"));

    // Back returns to the title page. Unfollowing there keeps the marks.
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    click(cx, "follow");
    assert!(follows(&store).is_empty());
    let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let watched = store
        .run_blocking(move |r| r.watched_episodes(ada, catalog))
        .unwrap();
    assert!(watched.contains(&(1, 1)));
}

/// A torrent work with two sources: `a` plays, `b` is another release.
fn two_sources(store: &Store, runtimes: Option<(u64, u64)>) -> WorkId {
    store
        .run_blocking(move |r| {
            r.create_profile("Ada")?;
            let first = crate::torrents::chosen(&pack('a'), 1).unwrap();
            let work = r.add_torrent(&first, "Coastline S01E02", true)?.work().id;
            let other = torflix_store::NewSource {
                torrent: crate::torrents::chosen(&pack('b'), 1).unwrap(),
                quality: "2160p · HEVC".into(),
                height: Some(2160),
                hdr: None,
                edition: None,
                provenance: "[]".into(),
                verified: None,
            };
            assert!(r.add_source(work, &other)?);
            if let Some((a, b)) = runtimes {
                r.record_duration(&"a".repeat(40), 1, a)?;
                r.record_duration(&"b".repeat(40), 1, b)?;
            }
            Ok(work)
        })
        .unwrap()
}

fn torrent_origin(hash: char) -> crate::sources::Origin {
    crate::sources::Origin::Torrent {
        info_hash: hash.to_string().repeat(40),
        metainfo: std::sync::Arc::new(vec![hash as u8; 32]),
        file: 1,
    }
}

fn current_source(store: &Store, work: WorkId) -> String {
    store
        .run_blocking(move |r| r.sources(work))
        .unwrap()
        .into_iter()
        .find(|s| s.current)
        .unwrap()
        .info_hash
}

#[gpui::test]
fn only_the_requested_switch_saves_a_new_source(cx: &mut TestAppContext) {
    use torflix_player::SwitchStatus;

    let store = memory_store();
    let work = two_sources(&store, None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let (shelf, item) = shell.read_with(cx, |s, _| s.find(work.0 as u64).unwrap());
    let _sent = session_on(&shell, cx, shelf, item);
    cx.simulate_keystrokes("o");
    let tree = a11y(cx);
    assert!(tree.contains("2160p · HEVC"), "{tree}");
    assert!(tree.contains(", playing"));

    let pending = |token: &str| crate::ui::switching::Pending {
        cancel: Default::default(),
        settled: Default::default(),
        token: token.into(),
        label: "2160p · HEVC".into(),
        info_hash: "b".repeat(40),
        file: 1,
        origin: Some(torrent_origin('b')),
        delays: Vec::new(),
    };
    let status = |shell: &Entity<Shell>, cx: &mut VisualTestContext, generation, switch| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                Event::Snapshot(Box::new(Snapshot {
                    presented: true,
                    time: Some(600.),
                    duration: Some(1500.),
                    generation,
                    switch,
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
        cx.run_until_parked();
    };
    shell.update(cx, |s, _| {
        let switcher = &mut s.session.as_mut().unwrap().switcher;
        switcher.origin = Some(torrent_origin('a'));
        switcher.pending = Some(pending("switch-2"));
    });
    // An earlier request's status is not this one's.
    status(
        &shell,
        cx,
        0,
        SwitchStatus::Switched {
            label: "switch-1".into(),
            from: 1.,
            to: 1.,
            seconds: 0.5,
        },
    );
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().unwrap().switcher.pending.is_some())
    });
    // Rolled back: the old source stays, and the viewer is told.
    status(
        &shell,
        cx,
        1,
        SwitchStatus::RolledBack {
            label: "switch-2".into(),
            reason: "The new file could not be played".into(),
        },
    );
    shell.read_with(cx, |s, _| {
        let switcher = &s.session.as_ref().unwrap().switcher;
        assert!(switcher.pending.is_none());
        assert!(matches!(&switcher.origin, Some(crate::sources::Origin::Torrent { info_hash, .. }) if *info_hash == "a".repeat(40)));
        // Over the picture, in plain words, with the player's own behind.
        let came = switcher.came.as_ref().expect("told");
        assert!(came.failed && came.said.ends_with("This one plays on."), "{}", came.said);
        assert_eq!(came.detail.as_deref(), Some("The new file could not be played"));
    });
    assert_eq!(current_source(&store, work), "a".repeat(40));

    // Confirmed: the new source becomes the title's source.
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().switcher.pending = Some(pending("switch-3"))
    });
    status(
        &shell,
        cx,
        2,
        SwitchStatus::Switched {
            label: "switch-3".into(),
            from: 600.,
            to: 600.4,
            seconds: 1.2,
        },
    );
    assert_eq!(current_source(&store, work), "b".repeat(40));
    shell.read_with(cx, |s, _| {
        let switcher = &s.session.as_ref().unwrap().switcher;
        let came = switcher.came.as_ref().expect("told");
        assert!(!came.failed && came.said.starts_with("Now playing 2160p"), "{}", came.said);
        assert!(matches!(&switcher.origin, Some(crate::sources::Origin::Torrent { info_hash, .. }) if *info_hash == "b".repeat(40)));
    });
    // The measured runtime is saved for the next compatibility check.
    let runtime = store
        .run_blocking(move |r| r.sources(work))
        .unwrap()
        .into_iter()
        .find(|s| s.current)
        .unwrap()
        .duration_ms;
    assert_eq!(runtime, Some(1_500_000));
}

#[gpui::test]
fn another_cut_asks_before_starting_over(cx: &mut TestAppContext) {
    let store = memory_store();
    // 25 minutes against 20: another cut.
    let work = two_sources(&store, Some((1_500_000, 1_200_000)));
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let (shelf, item) = shell.read_with(cx, |s, _| s.find(work.0 as u64).unwrap());
    let _sent = session_on(&shell, cx, shelf, item);
    shell.update(cx, |s, _| {
        let session = s.session.as_mut().unwrap();
        session.switcher.origin = Some(torrent_origin('a'));
        session.opened = true;
        session.state.time = Some(600.);
        session.state.duration = Some(1500.);
    });
    cx.simulate_keystrokes("o");
    cx.run_until_parked();
    let other = shell.read_with(cx, |s, _| {
        let sources = &s.session.as_ref().unwrap().switcher.sources;
        sources.iter().position(|s| !s.current).unwrap()
    });
    shell.update_in(cx, |s, window, cx| s.switch_to(other, false, window, cx));
    let tree = a11y(cx);
    assert!(
        tree.contains("The runtimes differ by 5 min: another cut"),
        "{tree}"
    );
    assert!(tree.contains("Play it from the beginning"));
    shell.read_with(cx, |s, _| {
        // Nothing was opened or sent.
        assert!(s.session.as_ref().unwrap().switcher.pending.is_none())
    });
}

#[gpui::test]
fn torznab_addresses_and_keys_stay_out_of_the_tree(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Sources, cx)
    });
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.unfolded.extend(["add-indexer", "add-site"]);
        let fields = &mut s.settings_page.sources;
        fields.torznab_label.text = "Home".into();
        fields.torznab_url.text = "https://idx.example:9117/api?apikey=hunter2".into();
        fields.torznab_key.text = "k3y".into();
        fields.torznab_key.focus.focus(window, cx);
    });
    cx.simulate_keystrokes("enter");
    let tree = a11y(cx);
    assert!(tree.contains("Home · idx.example:9117"), "{tree}");
    assert!(!tree.contains("hunter2") && !tree.contains("k3y"));
    shell.read_with(cx, |s, _| {
        let saved = crate::sources::Saved::load(&s.credentials);
        assert_eq!(saved.torznab.len(), 1);
        assert_eq!(saved.torznab[0].key.as_deref(), Some("k3y"));
        assert!(s.settings_page.sources.torznab_url.text.is_empty());
    });
    // PeerTube instances are device settings; a bad host is refused.
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.sources.peertube.text = "not a host".into();
        s.settings_page.sources.peertube.focus.focus(window, cx);
    });
    cx.simulate_keystrokes("enter");
    shell.read_with(cx, |s, _| {
        assert!(s.settings_page.sources.status.contains("instance host"));
        assert_eq!(s.device.peertube_hosts.len(), 3);
    });
}

#[gpui::test]
fn indexers_are_ordered_by_trust_in_settings(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Sources, cx)
    });
    for label in ["torrentgalaxyclone", "1337x", "piratebay"] {
        shell.update_in(cx, |s, window, cx| {
            s.settings_page.unfolded.insert("add-indexer");
            let fields = &mut s.settings_page.sources;
            fields.torznab_label.text = label.into();
            fields.torznab_url.text =
                format!("http://127.0.0.1:9117/api/v2.0/indexers/{label}/results/torznab");
            fields.torznab_key.focus.focus(window, cx);
        });
        cx.simulate_keystrokes("enter");
    }
    let order = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            crate::sources::trusted(&crate::sources::Saved::load(&s.credentials))
        })
    };
    assert_eq!(
        order(&shell, cx),
        ["torrentgalaxyclone", "1337x", "piratebay"]
    );
    let tree = a11y(cx);
    assert!(tree.contains("Move 1337x up"), "{tree}");
    assert!(tree.contains("Most trusted first"), "{tree}");

    // From the keyboard: I gives the most trusted row the keys, and
    // Alt+Down carries it down the order, keeping the keys on it.
    shell.update_in(cx, |s, window, cx| s.settings_page.focus.focus(window, cx));
    cx.simulate_keystrokes("i alt-down alt-down");
    assert_eq!(
        order(&shell, cx),
        ["1337x", "piratebay", "torrentgalaxyclone"]
    );
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.settings_page.sources.status.as_ref(),
            "torrentgalaxyclone is now number 3 of 3"
        )
    });
    // The bottom row cannot move down, nor the top row up.
    cx.simulate_keystrokes("alt-down home alt-up");
    assert_eq!(
        order(&shell, cx),
        ["1337x", "piratebay", "torrentgalaxyclone"]
    );
    // Down moves the keys, not the row; Escape leaves the list.
    cx.simulate_keystrokes("down alt-down");
    assert_eq!(
        order(&shell, cx),
        ["1337x", "torrentgalaxyclone", "piratebay"]
    );
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    let focused = cx.update(|window, cx| shell.read(cx).settings_page.focus.is_focused(window));
    assert!(focused);
}

#[gpui::test]
fn reordering_indexers_reranks_sources_already_found(cx: &mut TestAppContext) {
    use torflix_core::policy::release::Confidence;
    use torflix_providers::search::Event as SearchEvent;
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.find_sources(window, cx);
        for (host, hash, seeders) in [("aaa", 'a', 60), ("bbb", 'b', 50)] {
            let mut found = candidate(
                "Sprite.Fright.2021.1080p.WEB-DL.x264",
                hash,
                "torznab",
                seeders,
                Confidence::High,
            );
            found.provenance[0].host = format!("{host}.example");
            s.apply_search(
                SearchEvent::Results {
                    provider: format!("torznab:{host}.example"),
                    candidates: vec![found],
                    elapsed: Duration::from_millis(100),
                },
                window,
                cx,
            );
        }
    });
    let first = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
            let top = &search.ranked[0];
            (
                search.candidates[top.index].provenance[0].host.clone(),
                top.reasons.join(" · "),
            )
        })
    };
    assert_eq!(
        first(&shell, cx).0,
        "aaa.example",
        "more seeders, no trust order yet"
    );
    // Settings lists aaa then bbb; moving bbb up reranks the open list.
    shell.update(cx, |s, cx| {
        s.settings_page.sources.saved = crate::sources::Saved {
            torznab: ["aaa.example", "bbb.example"]
                .map(|label| crate::sources::SavedEndpoint {
                    label: label.into(),
                    url: format!("http://127.0.0.1:9117/{label}/torznab"),
                    key: None,
                    ..Default::default()
                })
                .to_vec(),
            ..Default::default()
        };
        s.settings_page.sources.order = (0..2).map(|_| cx.focus_handle()).collect();
        s.move_torznab(1, -1, cx);
    });
    let (provider, reasons) = first(&shell, cx);
    assert_eq!(provider, "bbb.example");
    assert!(reasons.contains("your most trusted indexer"), "{reasons}");
}

#[gpui::test]
fn the_focused_indexer_stays_in_view_and_menus_give_its_keys_back(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 3);
    cx.simulate_resize(size(px(900.), px(500.)));
    cx.simulate_keystrokes("s");
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.settings_page.sources.saved = crate::sources::Saved {
            torznab: (0..12)
                .map(|i| crate::sources::SavedEndpoint {
                    label: format!("indexer{i}"),
                    url: format!("http://127.0.0.1:9117/indexer{i}/torznab"),
                    key: None,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        cx.notify();
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.focus_indexer_order(window, cx));
    cx.run_until_parked();
    let shown = |row: usize, cx: &mut VisualTestContext| {
        let bounds = cx
            .debug_bounds(Box::leak(format!("torznab-row-{row}").into_boxed_str()))
            .expect("the row is laid out");
        bounds.top() >= px(0.) && bounds.bottom() <= px(500.)
    };
    assert!(shown(0, cx), "the first indexer is in view");
    // End moves the keys to the last indexer, and the page follows.
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    shell.update_in(cx, |s, window, _| {
        assert!(s.settings_page.sources.order[11].is_focused(window))
    });
    assert!(shown(11, cx), "the last indexer scrolled into view");
    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    assert!(shown(0, cx), "and back");
    // The Add menu, closed without a choice, gives the keys back to the
    // indexer that had them.
    cx.simulate_keystrokes("down down");
    shell.update_in(cx, |s, window, cx| {
        s.add_menu(point(px(800.), px(40.)), window, cx)
    });
    shell.read_with(cx, |s, _| assert!(s.menu.is_some()));
    cx.simulate_keystrokes("escape");
    shell.update_in(cx, |s, window, _| {
        assert!(s.menu.is_none());
        assert!(s.settings_page.sources.order[2].is_focused(window));
    });
}

#[gpui::test]
fn sources_out_of_reach_in_a_locked_store_are_not_replaced(cx: &mut TestAppContext) {
    use crate::platform::credentials::Backend;
    use std::sync::{Arc, Mutex};
    /// A store that opened, then locked.
    struct Locked(Arc<Mutex<Vec<String>>>);
    impl Backend for Locked {
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            match name {
                "availability-check" => Ok(None),
                _ => Err("locked".into()),
            }
        }
        fn set(&self, name: &str, _: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(name.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(name.into());
            Ok(())
        }
    }
    let written = Arc::new(Mutex::new(Vec::new()));
    let (shell, cx) = open(cx, 0);
    let backend = Locked(written.clone());
    shell.update(cx, |s, _| {
        s.credentials = Credentials::with(Box::new(backend))
    });
    cx.simulate_keystrokes("s");
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Sources, cx)
    });
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.unfolded.insert("add-rss");
        let fields = &mut s.settings_page.sources;
        fields.feed_label.text = "Mine".into();
        fields.feed_url.text = "https://feeds.example/rss".into();
        fields.feed_url.focus.focus(window, cx);
    });
    cx.simulate_keystrokes("enter");
    shell.read_with(cx, |s, _| {
        let status = &s.settings_page.sources.status;
        assert!(status.contains("Nothing was changed"), "{status}");
        // What the viewer typed stays for when the store opens.
        let url = &s.settings_page.sources.feed_url.text;
        assert_eq!(url, "https://feeds.example/rss");
    });
    assert!(
        written.lock().unwrap().is_empty(),
        "the saved sources were replaced"
    );
}

/// Opens a session on `work`'s card with its sources loaded, at 10 minutes
/// of 25, and returns the index of the source not playing.
fn sources_open(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    work: WorkId,
) -> (mpsc::Receiver<Action>, usize) {
    let (shelf, item) = shell.read_with(cx, |s, _| s.find(work.0 as u64).unwrap());
    let sent = session_on(shell, cx, shelf, item);
    shell.update(cx, |s, _| {
        let session = s.session.as_mut().unwrap();
        session.switcher.origin = Some(torrent_origin('a'));
        session.opened = true;
        session.state.time = Some(600.);
        session.state.duration = Some(1500.);
    });
    cx.simulate_keystrokes("o");
    cx.run_until_parked();
    let other = shell.read_with(cx, |s, _| {
        let sources = &s.session.as_ref().unwrap().switcher.sources;
        sources.iter().position(|s| !s.current).unwrap()
    });
    (sent, other)
}

#[gpui::test]
fn a_nearly_equal_runtime_asks_first(cx: &mut TestAppContext) {
    // 25:00 against 24:20 may be another cut.
    let store = memory_store();
    let work = two_sources(&store, Some((1_500_000, 1_460_000)));
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let (_sent, other) = sources_open(&shell, cx, work);
    shell.update_in(cx, |s, window, cx| s.switch_to(other, false, window, cx));
    let tree = a11y(cx);
    assert!(
        tree.contains("The runtimes differ by 40 s, so it may be another cut"),
        "{tree}"
    );
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().unwrap().switcher.pending.is_none())
    });
}

fn tracks_snapshot(tracks: &[Track]) -> Event {
    Event::Snapshot(Box::new(Snapshot {
        tracks: tracks.to_vec(),
        ..Default::default()
    }))
}

/// English and Japanese audio, English forced and full subtitles.
fn bilingual(audio: i64, subtitle: Option<i64>) -> Vec<Track> {
    let track = |id, kind, language: &str, forced, selected| Track {
        id,
        kind,
        language: Some(language.into()),
        forced,
        default: id == 1,
        selected,
        ..Default::default()
    };
    vec![
        track(1, TrackKind::Audio, "eng", false, audio == 1),
        track(2, TrackKind::Audio, "jpn", false, audio == 2),
        track(1, TrackKind::Subtitle, "eng", true, subtitle == Some(1)),
        track(2, TrackKind::Subtitle, "eng", false, subtitle == Some(2)),
    ]
}

#[gpui::test]
fn panel_options_are_chosen_with_the_keys(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.handle(tracks_snapshot(&bilingual(1, Some(1))), window, cx);
        // It plays: while it opens, Escape gives up instead.
        s.session.as_mut().unwrap().opened = true;
        s.player_focus.focus(window, cx);
    });
    let _ = sent.try_iter().count();
    // V opens the subtitles: Off, then two English tracks, the first on.
    // Down moves from the current one; Enter chooses.
    cx.simulate_keystrokes("v down enter");
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(2)]);
    // Home is the first option, Off.
    cx.simulate_keystrokes("home enter");
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(0)]);
    // Escape closes the panel; Up then raises the subtitles again.
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.panel.is_none()));
}

#[gpui::test]
fn switching_spoken_language_updates_auto_subtitles_and_keeps_off(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, _, _| {
        s.session.as_mut().unwrap().tracks_chosen = false
    });
    let show = |cx: &mut VisualTestContext, tracks: Vec<Track>| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(tracks_snapshot(&tracks), window, cx)
        });
    };
    // English audio is understood: Auto shows only the forced signs.
    show(cx, bilingual(1, None));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(1)]);
    show(cx, bilingual(1, Some(1)));
    // The viewer switches to Japanese audio: full English subtitles follow.
    show(cx, bilingual(2, Some(1)));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(2)]);
    show(cx, bilingual(2, Some(2)));
    // And back to English: the signs again.
    show(cx, bilingual(1, Some(2)));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(1)]);
    show(cx, bilingual(1, Some(1)));
    // An explicit Off survives the next language switch.
    shell.update_in(cx, |s, window, cx| {
        s.choose_track(Action::Subtitles(0), window, cx)
    });
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(0)]);
    show(cx, bilingual(1, None));
    show(cx, bilingual(2, None));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), []);
}

#[gpui::test]
fn subtitle_delays_are_kept_per_subtitle(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 8, Some("Ada"));
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        let prepared = crate::ui::captions::Prepared {
            media: "aa:0".into(),
            delays: vec![("en||false|false".into(), 700)],
            ..Default::default()
        };
        s.handle(Event::Prepared(Box::new(prepared)), window, cx)
    });
    let show = |cx: &mut VisualTestContext, subtitle: Option<i64>, delay: i64| {
        let tracks = bilingual(2, subtitle);
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                Event::Snapshot(Box::new(Snapshot {
                    tracks,
                    subtitle_delay_ms: delay,
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
        cx.run_until_parked();
    };
    // Showing the full subtitles applies their remembered delay.
    show(cx, Some(2), 0);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleDelayTo(700)]
    );
    show(cx, Some(2), 700);
    // A change by the viewer is saved for this subtitle only.
    show(cx, Some(2), 900);
    // The forced subtitles have none: back to zero.
    show(cx, Some(1), 900);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleDelayTo(0)]
    );
    show(cx, Some(1), 0);
    let saved = store.run_blocking(|r| r.subtitle_delays("aa:0")).unwrap();
    assert_eq!(saved, [("en||false|false".to_owned(), 900)]);
}

/// Another release has delays of its own: the switch brings back the one
/// remembered for it, and a change made after it is saved for it alone.
/// The samples in between, which list no subtitle, change nothing.
#[gpui::test]
fn subtitle_delays_follow_a_switch_to_another_release(cx: &mut TestAppContext) {
    use torflix_player::SwitchStatus;

    const KEY: &str = "en||false|false";
    let store = memory_store();
    let work = two_sources(&store, None);
    let (old, new) = (
        format!("{}:1", "a".repeat(40)),
        format!("{}:1", "b".repeat(40)),
    );
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let (shelf, item) = shell.read_with(cx, |s, _| s.find(work.0 as u64).unwrap());
    let sent = session_on(&shell, cx, shelf, item);
    let media = old.clone();
    shell.update_in(cx, |s, window, cx| {
        let prepared = crate::ui::captions::Prepared {
            media,
            ..Default::default()
        };
        s.handle(Event::Prepared(Box::new(prepared)), window, cx);
        s.session.as_mut().unwrap().switcher.origin = Some(torrent_origin('a'));
    });
    let show = |cx: &mut VisualTestContext, tracks: Vec<Track>, delay, switch: &SwitchStatus| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                Event::Snapshot(Box::new(Snapshot {
                    tracks,
                    subtitle_delay_ms: delay,
                    switch: switch.clone(),
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
        cx.run_until_parked();
    };
    let shown = || bilingual(2, Some(2));
    let saved = |media: &str| {
        let media = media.to_owned();
        store
            .run_blocking(move |r| r.subtitle_delays(&media))
            .unwrap()
    };
    let switching = |cx: &mut VisualTestContext, to: char, delays: Vec<(String, i64)>| {
        shell.update(cx, |s, _| {
            s.session.as_mut().unwrap().switcher.pending = Some(crate::ui::switching::Pending {
                cancel: Default::default(),
                settled: Default::default(),
                token: "switch".into(),
                label: "Another release".into(),
                info_hash: to.to_string().repeat(40),
                file: 1,
                origin: Some(torrent_origin(to)),
                delays,
            })
        });
        SwitchStatus::Switching {
            label: "switch".into(),
        }
    };
    let switched = SwitchStatus::Switched {
        label: "switch".into(),
        from: 30.,
        to: 30.,
        seconds: 1.,
    };
    show(cx, shown(), 0, &SwitchStatus::Idle);
    show(cx, shown(), 700, &SwitchStatus::Idle);
    assert_eq!(saved(&old), [(KEY.to_owned(), 700)]);

    // Rolled back: nothing was sent in between, and a change is still saved.
    let during = switching(cx, 'b', Vec::new());
    show(cx, Vec::new(), 700, &during);
    let back = SwitchStatus::RolledBack {
        label: "switch".into(),
        reason: "The new file could not be played".into(),
    };
    show(cx, shown(), 700, &back);
    assert_eq!(sent.try_iter().count(), 0, "nothing for the player to drop");
    show(cx, shown(), 800, &back);
    assert_eq!(saved(&old), [(KEY.to_owned(), 800)]);

    // Switched, to a release with no delay of its own yet.
    let during = switching(cx, 'b', Vec::new());
    show(cx, Vec::new(), 800, &during);
    show(cx, shown(), 800, &switched);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleDelayTo(0)]
    );
    show(cx, shown(), 0, &switched);
    show(cx, shown(), -300, &switched);
    assert_eq!(saved(&new), [(KEY.to_owned(), -300)]);
    assert_eq!(saved(&old), [(KEY.to_owned(), 800)], "as it was left");

    // And back, to the delay the first one was left with.
    let during = switching(cx, 'a', saved(&old));
    show(cx, Vec::new(), -300, &during);
    show(cx, shown(), -300, &switched);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::SubtitleDelayTo(800)]
    );
}

#[gpui::test]
fn a_series_keeps_its_own_track_choice(cx: &mut TestAppContext) {
    use torflix_core::catalog::{CatalogTitle, ExternalId, TitleKind};
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let series = store
        .run_blocking(|r| {
            let title = CatalogTitle {
                kind: TitleKind::Series,
                name: "Coastline".into(),
                original_name: None,
                year: None,
                original_language: Some("ja".into()),
                overview: String::new(),
                runtime: None,
                status: String::new(),
                genres: Vec::new(),
                poster: None,
                ids: vec![ExternalId::new("tmdb", "1")],
                releases: Vec::new(),
                credits: Vec::new(),
                seasons: vec![1],
                network: None,
                timezone: None,
                videos: None,
            };
            r.save_catalog(&title, &[])
        })
        .unwrap();
    let work = store
        .run_blocking(|r| {
            Ok(r.add_local_file(std::path::Path::new("/films/E1.mkv"), 1)?
                .id)
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    let (shelf, item) = shell.read_with(cx, |s, _| s.find(work.0 as u64).unwrap());
    let sent = session_on(&shell, cx, shelf, item);
    let prepare = |cx: &mut VisualTestContext, rule: Option<torflix_core::TrackRule>| {
        shell.update_in(cx, |s, window, cx| {
            // As a new session starts.
            let session = s.session.as_mut().unwrap();
            session.tracks_chosen = false;
            session.captions = crate::ui::captions::Captions::new(&s.settings);
            s.handle(
                Event::Prepared(Box::new(crate::ui::captions::Prepared {
                    context: torflix_store::WorkContext {
                        catalog_id: Some(series),
                        series: true,
                        original_language: Some("ja".into()),
                        ..Default::default()
                    },
                    rule,
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
    };
    // Original audio is Japanese, which Ada does not understand.
    prepare(cx, None);
    shell.update_in(cx, |s, window, cx| {
        s.handle(tracks_snapshot(&bilingual(1, None)), window, cx)
    });
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Audio(2), Action::Subtitles(2)]
    );
    // She keeps English audio for the series.
    shell.update_in(cx, |s, window, cx| {
        s.handle(tracks_snapshot(&bilingual(1, Some(1))), window, cx);
        s.keep_for_series(TrackKind::Audio, cx);
    });
    cx.run_until_parked();
    let rule = store
        .run_blocking(move |r| r.track_rule(r.profiles()?[0].id, series))
        .unwrap()
        .expect("saved");
    assert_eq!(rule.audio_languages, Some(vec!["en".to_owned()]));
    // The next episode plays English with only forced subtitles.
    prepare(cx, Some(rule));
    shell.update_in(cx, |s, window, cx| {
        s.handle(tracks_snapshot(&bilingual(2, None)), window, cx)
    });
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Audio(1), Action::Subtitles(1)]
    );
    assert!(a11y_after_panel(&shell, cx).contains("Forget this series' audio and subtitle choice"));
}

fn a11y_after_panel(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, _, cx| {
        s.panel = Some(crate::ui::controls::Panel::Audio);
        cx.notify();
    });
    a11y(cx)
}

#[gpui::test]
fn spoken_and_subtitle_languages_are_ordered_lists(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    let folds = ["audio-languages", "subtitle-languages"];
    shell.update(cx, |s, _| s.settings_page.unfolded.extend(folds));
    let tree = every_settings_tree(&shell, cx);
    shell.update(cx, |s, _| s.settings_page.unfolded.clear());
    for name in [
        "Spoken languages, best first",
        "Add Japanese",
        "Remove Original",
        "Subtitle languages, best first",
        "Prefer subtitles for the deaf and hard of hearing (SDH)",
        "SubDL API key",
    ] {
        assert!(tree.contains(name), "{name} missing");
    }
    // A login is asked for only where this build can use one.
    assert_eq!(
        tree.contains("OpenSubtitles user name"),
        crate::subtitles::opensubtitles_app_key().is_some()
    );
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Playback, cx)
    });
    cx.simulate_resize(size(px(1600.), px(3000.)));
    cx.run_until_parked();
    // The rest of the languages are folded away until asked for.
    assert!(cx.debug_bounds("audio-add-ja").is_none());
    click(cx, "fold-audio-languages");
    click(cx, "fold-subtitle-languages");
    click(cx, "audio-add-ja");
    click(cx, "audio-up-ja");
    click(cx, "subtitle-add-fr");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.settings.audio_languages, ["ja", "original"]);
        assert_eq!(s.settings.subtitle_languages, ["en", "fr"]);
    });
    // The last subtitle language cannot go.
    click(cx, "subtitle-remove-en");
    click(cx, "subtitle-remove-fr");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.settings.subtitle_languages, ["fr"]);
        assert!(s.notice.starts_with("Not saved"), "{}", s.notice);
    });
}

/// Click the element with debug selector `selector`.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    cx.run_until_parked();
    let position = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    cx.run_until_parked();
}

/// A download keeps the torrent it began with. When that one is given up
/// and the title plays from another, its row says so and one press
/// downloads from the new source instead.
#[gpui::test]
fn a_download_moves_to_the_source_its_title_plays_from_now(cx: &mut TestAppContext) {
    use torflix_store::{NewSource, NewTorrent};
    let root = tempfile::tempdir().unwrap();
    let (store, ada, _, _) = two_profiles(None);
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
    let (work, old) = store
        .run_blocking(move |r| {
            let work = r.add_torrent(&first, "Harbour", false)?.work().clone();
            let (d, _) = r.start_download(ada, work.id, &path)?;
            Ok((work.id, d.id))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1200.), px(1200.)));
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    let tree = a11y(cx);
    assert!(tree.contains("Harbour, Queued"), "{tree}");
    assert!(
        !tree.contains("from the source it plays from now"),
        "{tree}"
    );

    // Its source is given up for another, as a preparation does.
    store
        .run_blocking(move |r| {
            let other = NewSource {
                torrent: second,
                quality: "1080p".into(),
                height: Some(1080),
                hdr: None,
                edition: None,
                provenance: "[]".into(),
                verified: None,
            };
            assert!(r.add_source(work, &other)?);
            r.use_source(work, &"d".repeat(40), 0)?;
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, _, cx| s.reload_downloads(cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Download Harbour from the source it plays from now"),
        "{tree}"
    );
    assert!(tree.contains("A new one is ready"), "{tree}");
    // With part of it saved, the button says that moving deletes it.
    store
        .run_blocking(move |r| r.download_progress(old, 1 << 20))
        .unwrap();
    shell.update_in(cx, |s, _, cx| s.reload_downloads(cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Start Harbour over from the source it plays from now, deleting the"),
        "{tree}"
    );
    assert!(tree.contains("Starting over deletes the"), "{tree}");

    // So it asks first, as Cancel does, with how much goes; Keep it keeps it.
    click(cx, &*format!("download-{old}-switch").leak());
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Start over and delete 1 MB of Harbour"),
        "{tree}"
    );
    click(cx, &*format!("download-{old}-keep").leak());
    cx.run_until_parked();
    let left = store.run_blocking(|r| r.downloads()).unwrap();
    assert_eq!((left.len(), left[0].id), (1, old), "kept");
    click(cx, &*format!("download-{old}-switch").leak());
    cx.run_until_parked();
    click(cx, &*format!("download-{old}-confirm").leak());
    cx.run_until_parked();
    let left = store.run_blocking(|r| r.downloads()).unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].info_hash, "d".repeat(40));
    assert_ne!(left[0].id, old);
    let tree = a11y(cx);
    assert!(!tree.contains("plays from another source now"), "{tree}");
}

/// Cancel deletes what a download saved, so with something saved it asks
/// first and says how much; Keep it keeps it. With nothing saved it cancels
/// at once.
#[gpui::test]
fn cancelling_a_download_asks_before_deleting_what_it_saved(cx: &mut TestAppContext) {
    use torflix_store::NewTorrent;
    let root = tempfile::tempdir().unwrap();
    let (store, ada, _, _) = two_profiles(None);
    let path = root.path().to_owned();
    let torrent = |hash: char, name: &str| NewTorrent {
        info_hash: hash.to_string().repeat(40),
        name: name.into(),
        metainfo: vec![1; 64],
        file: 0,
        path: format!("{name}.mkv"),
        size: 4 << 20,
    };
    let (first, second) = (torrent('c', "Harbour"), torrent('e', "Laughs"));
    let (saved, empty) = store
        .run_blocking(move |r| {
            let a = r.add_torrent(&first, "Harbour", false)?.work().clone();
            let b = r.add_torrent(&second, "Laughs", false)?.work().clone();
            let (saved, _) = r.start_download(ada, a.id, &path)?;
            let (empty, _) = r.start_download(ada, b.id, &path)?;
            r.download_progress(saved.id, 1 << 20)?;
            Ok((saved.id, empty.id))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1200.), px(1200.)));
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Cancel downloading Harbour, deleting the 1 MB saved so far"),
        "{tree}"
    );
    click(cx, &*format!("download-{saved}-cancel").leak());
    let tree = a11y(cx);
    assert!(
        tree.contains("Cancel it and delete the 1 MB downloaded so far?"),
        "{tree}"
    );
    click(cx, &*format!("download-{saved}-keep").leak());
    assert!(
        cx.debug_bounds(format!("download-{saved}-confirm").leak())
            .is_none()
    );
    assert_eq!(store.run_blocking(|r| r.downloads()).unwrap().len(), 2);
    // From the keyboard: the question takes the keys on Keep it, and
    // Escape closes it, staying on Downloads.
    click(cx, &*format!("download-{saved}-cancel").leak());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds(format!("download-{saved}-confirm").leak())
            .is_none()
    );
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    assert_eq!(store.run_blocking(|r| r.downloads()).unwrap().len(), 2);
    click(cx, &*format!("download-{saved}-cancel").leak());
    click(cx, &*format!("download-{saved}-confirm").leak());
    cx.run_until_parked();
    let left = store.run_blocking(|r| r.downloads()).unwrap();
    assert_eq!(left.iter().map(|d| d.id).collect::<Vec<_>>(), vec![empty]);
    // Nothing saved: no question.
    click(cx, &*format!("download-{empty}-cancel").leak());
    cx.run_until_parked();
    assert!(store.run_blocking(|r| r.downloads()).unwrap().is_empty());
}

/// The page's total is its rows' own numbers added up: while a download
/// runs, the two never disagree. A running row says its rate and has its
/// title's artwork beside it.
#[gpui::test]
fn the_downloads_total_is_its_rows_added_up(cx: &mut TestAppContext) {
    use torflix_core::policy::download::State;
    use torflix_store::NewTorrent;
    let root = tempfile::tempdir().unwrap();
    let (store, ada, _, _) = two_profiles(None);
    let path = root.path().to_owned();
    let torrent = NewTorrent {
        info_hash: "c".repeat(40),
        name: "Harbour".into(),
        metainfo: vec![1; 64],
        file: 0,
        path: "Harbour.mkv".into(),
        size: 400_000_000,
    };
    let id = store
        .run_blocking(move |r| {
            let work = r.add_torrent(&torrent, "Harbour", false)?.work().clone();
            let (d, _) = r.start_download(ada, work.id, &path)?;
            // What the database knew a few seconds ago.
            r.download_progress(d.id, 145_000_000)?;
            Ok(d.id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1600.), px(900.)));
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Harbour, Queued, 36%"), "{tree}");
    assert!(
        tree.contains("Downloads take 145 MB on this computer"),
        "{tree}"
    );

    // It runs, and more has arrived than the database has been told.
    shell.update(cx, |s, cx| {
        s.downloads.list[0].state = State::Running;
        s.downloads.live = Some((
            id,
            torflix_torrent::Downloaded {
                verified: 184_000_000,
                size: 400_000_000,
                rate: 2e6,
                peers: Some(12),
                status: String::new(),
            },
        ));
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(tree.contains("Harbour, Downloading, 46%"), "{tree}");
    assert!(
        tree.contains("Downloads take 184 MB on this computer"),
        "{tree}"
    );
    // The total and the rows start where Home's and Discover's content
    // starts, in a wide window too, and the rows end where the total ends.
    let heading = cx.debug_bounds("downloads-status").expect("the header");
    let total = cx.debug_bounds("downloads-usage").expect("the total");
    let row = cx
        .debug_bounds(&*format!("download-{id}-size").leak())
        .expect("its size");
    assert_eq!(total.left(), px(24.), "{total:?}");
    assert!(total.right() >= px(1576.), "{total:?}");
    assert!(heading.left() > total.left(), "{heading:?} {total:?}");
    assert!(row.right() <= total.right(), "{row:?} {total:?}");
}

#[gpui::test]
fn shared_downloads_delete_files_only_for_the_last_profile(cx: &mut TestAppContext) {
    use torflix_store::{DownloadFile, NewTorrent};
    let root = tempfile::tempdir().unwrap();
    let (store, ada, grace, _) = two_profiles(None);
    let path = root.path().to_owned();
    let download = store
        .run_blocking(move |r| {
            let torrent = NewTorrent {
                info_hash: "c".repeat(40),
                name: "Pack".into(),
                metainfo: vec![1; 64],
                file: 0,
                path: "Pack/Harbour.mkv".into(),
                size: 4,
            };
            let work = r.add_torrent(&torrent, "Harbour", false)?.work().clone();
            let (d, _) = r.start_download(ada, work.id, &path)?;
            r.start_download(grace, work.id, &path)?;
            Ok(d)
        })
        .unwrap();
    std::fs::create_dir_all(download.dir()).unwrap();
    std::fs::write(download.video(), b"film").unwrap();
    std::fs::write(download.dir().join("Harbour.en.srt"), b"1").unwrap();
    let id = download.id;
    store
        .run_blocking(move |r| {
            r.complete_download(
                id,
                &[DownloadFile {
                    name: "Harbour.en.srt".into(),
                    kind: "subtitle".into(),
                    language: Some("en".into()),
                }],
            )
        })
        .unwrap();

    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1200.), px(1200.)));
    cx.simulate_keystrokes("g");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    let tree = a11y(cx);
    assert!(
        tree.contains("Harbour, Ready offline, 100%. Another profile keeps it too"),
        "{tree}"
    );
    assert!(tree.contains("kept apart from the"));
    // Grace keeps it, so Ada cannot delete the files, only let it go.
    assert!(!tree.contains("Delete Harbour's files"));
    click(cx, &*format!("download-{id}-remove").leak());
    assert!(download.video().is_file());
    let tree = a11y(cx);
    assert!(
        !tree.contains("Harbour, Ready offline"),
        "gone from Ada's list"
    );

    // Grace is the last to keep it and may delete the files.
    shell.update_in(cx, |s, window, cx| s.switch_profile(grace, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("g");
    let tree = a11y(cx);
    assert!(
        tree.contains("Delete Harbour's files from this computer"),
        "{tree}"
    );
    // The row asks first, saying how much goes; Escape keeps it.
    click(cx, &*format!("download-{id}-delete").leak());
    assert!(download.video().is_file());
    let tree = a11y(cx);
    assert!(tree.contains("Delete Harbour's"), "{tree}");
    assert!(tree.contains("from this computer?"), "{tree}");
    shell.update_in(cx, |s, window, cx| s.downloads.focus.focus(window, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds(format!("download-{id}-confirm").leak())
            .is_none()
    );
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    click(cx, &*format!("download-{id}-delete").leak());
    click(cx, &*format!("download-{id}-confirm").leak());
    assert!(!download.video().exists());
    assert!(!download.dir().exists());
    let left = store.run_blocking(|r| r.downloads()).unwrap();
    assert!(left.is_empty());
}

/// A download whose video was deleted outside Torflix can be taken off the
/// list, and its title downloaded again, from Home too while it is listed.
#[gpui::test]
fn a_download_whose_file_is_gone_can_be_removed_or_downloaded_again(cx: &mut TestAppContext) {
    use torflix_core::policy::download::State;
    use torflix_store::NewTorrent;
    let root = tempfile::tempdir().unwrap();
    let (store, ada, _, _) = two_profiles(None);
    let path = root.path().to_owned();
    let (work, first) = store
        .run_blocking(move |r| {
            let torrent = NewTorrent {
                info_hash: "c".repeat(40),
                name: "Harbour".into(),
                metainfo: vec![1; 64],
                file: 0,
                path: "Harbour.mkv".into(),
                size: 4,
            };
            let work = r.add_torrent(&torrent, "Harbour", false)?.work().id;
            let (d, _) = r.start_download(ada, work, &path)?;
            Ok((work, r.complete_download(d.id, &[])?))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let folder = root.path().join("Downloads");
    shell.update(cx, |s, _| s.device.download_folder = Some(folder.clone()));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1200.), px(1200.)));
    // The file was never there: opening the page notices.
    cx.simulate_keystrokes("g");
    let tree = a11y(cx);
    assert!(tree.contains("Harbour, Drive or folder missing"), "{tree}");
    click(cx, &*format!("download-{}-forget", first.id).leak());
    let tree = a11y(cx);
    assert!(!tree.contains("Harbour, Drive or folder missing"), "{tree}");
    assert!(store.run_blocking(|r| r.downloads()).unwrap().is_empty());
    let notice = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.notice.to_string());
    let said = notice(cx);
    assert!(said.contains("Removed “Harbour” from Downloads"), "{said}");
    assert!(!said.contains("Its files stay"), "{said}");

    let ask = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.show_home_fresh(window, cx));
        cx.run_until_parked();
        shell.update(cx, |s, cx| {
            let harbour = s.selected_work().and_then(|w| w.work);
            assert_eq!(harbour, Some(work), "the title just added is selected");
            s.download_selected(cx);
        });
        cx.run_until_parked();
        let said = notice(cx);
        assert!(said.starts_with("Downloading “Harbour”"), "{said}");
        let list = store.run_blocking(|r| r.downloads()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].state, &list[0].root), (State::Queued, &folder));
        list[0].id
    };
    let id = ask(cx);
    // Lost again, and asked for again while its row still says so.
    store
        .run_blocking(move |r| r.complete_download(id, &[]))
        .unwrap();
    cx.simulate_keystrokes("g");
    assert!(a11y(cx).contains("Harbour, Drive or folder missing"));
    ask(cx);
}

#[gpui::test]
fn a_subtitle_file_the_player_refused_does_not_hold_up_the_track_choice(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.session.as_mut().unwrap().tracks_chosen = false;
        let prepared = crate::ui::captions::Prepared {
            externals: 1,
            ..Default::default()
        };
        s.handle(Event::Prepared(Box::new(prepared)), window, cx);
        // Listed without the file it was handed: wait for it.
        s.handle(tracks_snapshot(&bilingual(2, None)), window, cx);
    });
    assert_eq!(sent.try_iter().count(), 0);
    // The player says it tried it: choose from what loaded.
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            tracks: bilingual(2, None),
            loaded: true,
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx)
    });
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Audio(1), Action::Subtitles(1)]
    );
}

/// A subtitle file of the release that arrives after the start is shown
/// when the profile's choice wants it, as if it had been there from the
/// start. The viewer's own choice, Off included, is left alone.
#[gpui::test]
fn a_subtitle_file_that_arrives_late_is_shown_when_it_is_wanted(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 8);
    let sent = fake_session(&shell, cx);
    shell.update_in(cx, |s, _, _| {
        s.session.as_mut().unwrap().tracks_chosen = false
    });
    let show = |cx: &mut VisualTestContext, tracks: Vec<Track>| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(tracks_snapshot(&tracks), window, cx)
        });
    };
    // Japanese audio, and English subtitle files beside the video.
    let japanese = |files: &[(i64, bool)]| {
        let mut tracks = vec![Track {
            id: 1,
            kind: TrackKind::Audio,
            language: Some("jpn".into()),
            default: true,
            selected: true,
            ..Default::default()
        }];
        tracks.extend(files.iter().map(|(id, selected)| Track {
            id: *id,
            kind: TrackKind::Subtitle,
            language: Some("eng".into()),
            external: true,
            selected: *selected,
            ..Default::default()
        }));
        tracks
    };
    // None has arrived when it starts: there is nothing to show.
    show(cx, japanese(&[]));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(0)]);
    show(cx, japanese(&[]));
    assert_eq!(sent.try_iter().count(), 0);
    // The first one arrives and is shown.
    show(cx, japanese(&[(1, false)]));
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(1)]);
    show(cx, japanese(&[(1, true)]));
    // Another changes nothing: one is shown already.
    show(cx, japanese(&[(1, true), (2, false)]));
    assert_eq!(sent.try_iter().count(), 0);
    // The viewer turns subtitles off. A file that comes after that is
    // listed and no more.
    shell.update_in(cx, |s, window, cx| {
        s.choose_track(Action::Subtitles(0), window, cx)
    });
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Subtitles(0)]);
    show(cx, japanese(&[(1, false), (2, false)]));
    show(cx, japanese(&[(1, false), (2, false), (3, false)]));
    assert_eq!(sent.try_iter().count(), 0);
}

mod bars;
mod ends;
mod exact;
mod held;
mod journey;
mod kept;
mod knowing;
mod last;
mod left;
mod marks;
mod matching;
mod motion;
mod offers;
mod offline;
mod perf;
mod phones;
mod pictures;
mod profiles;
mod programs;
mod rate;
mod reading;
mod seasons;
mod still;
mod taste;
mod trailer;
mod ways_on;

/// The accessibility tree of every part of Settings, one after another.
fn every_settings_tree(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    let mut tree = String::new();
    for category in crate::ui::settings::Category::ALL {
        shell.update(cx, |s, cx| s.choose_category(category, cx));
        cx.run_until_parked();
        tree.push_str(&a11y(cx));
    }
    tree
}

#[cfg(windows)]
#[gpui::test]
fn settings_start_torflix_with_windows_and_tell_when_windows_does_not(cx: &mut TestAppContext) {
    let scratch = crate::platform::startup::Scratch::new("settings");
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    let open_device = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.show_home(window, cx);
            s.show_settings_at(crate::ui::settings::Category::Device, window, cx)
        });
        cx.run_until_parked();
        a11y(cx)
    };
    // A development build, or a run with a data folder of its own.
    assert!(!open_device(cx).contains("Start with Windows"));

    let exe = r"C:\Torflix\torflix-desktop.exe";
    let windows = scratch.startup(exe);
    shell.update(cx, |s, _| s.startup = Some(scratch.startup(exe)));
    let shown_on = |cx: &mut VisualTestContext| {
        let tree: serde_json::Value = serde_json::from_str(&open_device(cx)).unwrap();
        let mut nodes = tree["nodes"].as_object().unwrap().values();
        let label = "Start with Windows, in the tray";
        let node = nodes.find(|n| n["aria"]["label"] == label).expect(label);
        node["aria"]["toggled"] == "True"
    };
    // Off until the viewer asks for it.
    assert!(!shown_on(cx) && !windows.is_on());
    click(cx, "start-with-windows");
    assert!(shown_on(cx) && windows.is_on());

    // Switched off in Task Manager.
    scratch.switch(false);
    assert!(!shown_on(cx));
    click(cx, "start-with-windows");
    assert!(windows.is_on());
    click(cx, "start-with-windows");
    assert!(!windows.is_on());
}

/// Background transfers wait for fullscreen apps only once the viewer says
/// so, from the keyboard and at every text size, and Settings says what that
/// covers. macOS does not have the setting.
#[gpui::test]
fn settings_hold_transfers_while_an_app_is_fullscreen(cx: &mut TestAppContext) {
    const LABEL: &str = "Not while a game or other app is fullscreen";
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let on = || {
        let device = store.run_blocking(|r| r.device_settings()).unwrap();
        device.pause_on_fullscreen
    };
    assert!(!on(), "off until the viewer asks for it");
    for text_size in [100, 175] {
        cx.simulate_resize(size(px(900.), px(640.)));
        shell.update_in(cx, |s, window, cx| {
            s.settings.text_size = text_size;
            s.show_settings_at(crate::ui::settings::Category::Following, window, cx);
        });
        let tree = a11y(cx);
        assert_eq!(tree.contains(LABEL), cfg!(windows));
        assert_eq!(tree.contains("a video in a browser too"), cfg!(windows));
        if !cfg!(windows) {
            continue;
        }
        let bounds = cx.debug_bounds("pause-on-fullscreen").unwrap();
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(900.),
            "at {text_size}: {bounds:?}"
        );
        offers::tab_to(cx, LABEL);
        let was = on();
        motion::press(cx, "space");
        assert_eq!(on(), !was, "at {text_size}");
    }
}

#[gpui::test]
fn settings_show_what_the_updater_is_doing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    shell.update(cx, |s, cx| {
        s.choose_category(crate::ui::settings::Category::Device, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    let version = format!("Torflix {}", crate::updates::VERSION);
    assert!(tree.contains(&version), "{tree}");
    assert!(tree.contains("Not in tests"), "why it cannot update");
    assert!(!tree.contains("Check now"));

    shell.update(cx, |s, cx| {
        s.update = crate::updates::Status::Ready(torflix_update::Staged {
            version: "9.9.9".into(),
            notes: "Faster start".into(),
            path: "unused".into(),
            size: 1,
            sha256: String::new(),
        });
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(
        tree.contains(
            "Torflix 9.9.9 is downloaded and checked. Restart to install it, or Torflix offers it the next time it starts."
        ),
        "{tree}"
    );
    assert!(tree.contains("Restart to update"));
    assert!(tree.contains("Faster start"), "release notes show as text");

    shell.update_in(cx, |s, window, cx| {
        s.change_device(|d| d.updates = torflix_core::UpdateMode::Manual, window, cx)
    });
    cx.run_until_parked();
    let saved = shell
        .read_with(cx, |s, _| s.store.clone())
        .run_blocking(|r| r.device_settings())
        .unwrap();
    assert_eq!(saved.updates, torflix_core::UpdateMode::Manual);
}

fn staged(version: &str) -> crate::updates::Status {
    crate::updates::Status::Ready(torflix_update::Staged {
        version: version.into(),
        notes: String::new(),
        path: "unused".into(),
        size: 1,
        sha256: String::new(),
    })
}

#[gpui::test]
fn an_update_waiting_at_start_is_offered_until_installed_or_skipped(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();

    // Downloaded during this session: Settings has it, Home stays quiet.
    shell.update(cx, |s, cx| s.update_status(staged("9.9.8"), false, cx));
    let tree = a11y(cx);
    assert!(!tree.contains("ready to install"), "{tree}");

    // Waiting when Torflix started: offered on Home.
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    let tree = a11y(cx);
    assert!(tree.contains("Torflix 9.9.9 is ready to install"), "{tree}");
    assert!(tree.contains("Install and restart"), "{tree}");

    click(cx, "update-offer-skip");
    let tree = a11y(cx);
    assert!(!tree.contains("ready to install"), "skipped: {tree}");
    shell.read_with(cx, |s, _| {
        assert!(!s.restart_after_quit);
        assert!(
            matches!(s.update, crate::updates::Status::Ready(_)),
            "still in Settings"
        );
    });
}

#[gpui::test]
fn installing_the_offer_quits_to_restart(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    click(cx, "update-offer-install");
    shell.read_with(cx, |s, _| assert!(s.restart_after_quit));
}

#[gpui::test]
fn the_offer_lapses_when_the_update_is_gone(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    assert!(a11y(cx).contains("ready to install"));
    shell.update(cx, |s, cx| {
        s.update_status(crate::updates::Status::Idle { checked_ms: None }, false, cx)
    });
    assert!(!a11y(cx).contains("ready to install"));
}

mod sync;

#[gpui::test]
fn the_update_offer_works_from_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    cx.run_until_parked();
    let offer_focused = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).update_offer_focus.is_focused(window))
    };
    assert_eq!(focused(&shell, cx), Some(0));

    // Back from the first shelf reaches the offer; Tab goes through its two
    // buttons and returns to the shelf.
    cx.simulate_keystrokes("shift-tab");
    assert!(offer_focused(&shell, cx));
    cx.simulate_keystrokes("tab tab tab");
    assert_eq!(focused(&shell, cx), Some(0));

    // Escape skips and gives focus back to the shelves.
    cx.simulate_keystrokes("shift-tab escape");
    assert_eq!(focused(&shell, cx), Some(0));
    shell.read_with(cx, |s, _| {
        assert!(s.update_offer.is_none());
        assert!(!s.restart_after_quit);
    });
    // Without the offer, back from the first shelf wraps to the last.
    cx.simulate_keystrokes("shift-tab");
    assert_ne!(focused(&shell, cx), Some(0));
}

#[gpui::test]
fn enter_on_the_update_offer_installs(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-tab enter");
    shell.read_with(cx, |s, _| assert!(s.restart_after_quit));
}

#[gpui::test]
fn back_from_the_welcome_reaches_the_update_offer(cx: &mut TestAppContext) {
    let (shell, cx) = open_store(cx, memory_store(), 0, None);
    cx.simulate_keystrokes("A d a enter");
    cx.run_until_parked();
    shell.update(cx, |s, cx| s.update_status(staged("9.9.9"), true, cx));
    let on_offer = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).update_offer_focus.is_focused(window))
    };
    assert!(!on_offer(&shell, cx), "the welcome keeps focus");
    cx.simulate_keystrokes("shift-tab");
    assert!(on_offer(&shell, cx));
    cx.simulate_keystrokes("tab tab tab");
    assert_eq!(focused(&shell, cx), Some(0));
    // It says where playing comes from, and leads to Sources.
    cx.simulate_accessibility_activation();
    assert!(a11y(cx).contains("Internet Archive's free films"));
    click(cx, "welcome-sources");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Settings);
        assert_eq!(
            s.settings_page.category,
            crate::ui::settings::Category::Sources
        );
        assert!(s.welcome.is_some(), "still there to finish on Home");
    });
    // At what there is to play, with the keys on the first way to it; the
    // steps to an indexer and its form are a press away.
    cx.update(|window, cx| {
        let page = &shell.read(cx).settings_page;
        assert!(page.sources.choice.is_focused(window));
    });
    assert!(cx.debug_bounds("field-Torznab name").is_none());
    click(cx, "way-indexer-add");
    cx.update(|window, cx| {
        let page = &shell.read(cx).settings_page;
        assert!(page.sources.program_url.focus.is_focused(window));
    });
    assert!(a11y(cx).contains("Step 1. Install Prowlarr or Jackett"));
    // And the way back to its steps leads the page.
    assert!(a11y(cx).contains("Back to Setup"));
    click(cx, "settings-back");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.welcome.is_some());
    });
}

/// The library work of the open title page.
fn title_work(s: &Shell) -> torflix_core::WorkId {
    s.discover.title.as_ref().unwrap().work.as_ref().unwrap().id
}

/// The keyboard shortcut a node announces, by its element ID.
fn announced_key(tree: &str, id: &str) -> Option<String> {
    let at = tree.find(&format!("Name(\\\"{id}\\\")"))?;
    let node = &tree[at..];
    let node = &node[..node.find("accesskit_id").unwrap_or(node.len())];
    let key = node.find("\"keyboard_shortcut\": \"")? + "\"keyboard_shortcut\": \"".len();
    Some(node[key..key + node[key..].find('"')?].to_owned())
}

#[gpui::test]
fn tabs_announce_their_letters_only_where_the_letters_work(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert_eq!(announced_key(&tree, "tab-settings").as_deref(), Some("S"));
    assert_eq!(announced_key(&tree, "tab-discover").as_deref(), Some("D"));
    // On a title page S chooses a source, so the Settings tab claims none.
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert_eq!(announced_key(&tree, "tab-settings"), None);
    assert_eq!(announced_key(&tree, "title-sources").as_deref(), Some("S"));
    // Settings: H goes home from there.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    let tree = a11y(cx);
    assert_eq!(announced_key(&tree, "tab-home").as_deref(), Some("H"));
    assert_eq!(announced_key(&tree, "tab-discover"), None);
    cx.simulate_keystrokes("h");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
}

#[gpui::test]
fn back_after_revisiting_a_tab_returns_to_the_page_it_came_from(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 3);
    let page =
        |shell: &Entity<Shell>, cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.page);
    // Home → Discover → Settings → Discover.
    shell.update_in(cx, |s, window, cx| {
        s.show_discover(window, cx);
        s.show_settings(window, cx);
        s.show_discover(window, cx);
    });
    assert_eq!(page(&shell, cx), Page::Discover);
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    assert_eq!(
        page(&shell, cx),
        Page::Settings,
        "Back is where it came from"
    );
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    assert_eq!(page(&shell, cx), Page::Home, "no page comes twice");
    shell.read_with(cx, |s, _| assert!(s.history.is_empty()));
}

#[gpui::test]
fn a_result_already_in_the_library_offers_its_history_actions(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let id = saved.id;
    store
        .run_blocking(move |r| {
            let profile = r.profiles()?[0].id;
            let work = r
                .add_local_file(std::path::Path::new("/films/Sprite_Fright.mkv"), 1)?
                .id;
            r.link_work(
                work,
                &torflix_store::CatalogLink { id, episode: None },
                "Sprite Fright",
            )?;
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
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    let card = crate::ui::library::Work::opening(900, "Sprite Fright", "Movie".into(), open);
    shell.update(cx, |s, cx| {
        s.suggested = vec![card.clone()];
        cx.notify();
    });
    cx.run_until_parked();
    let labels = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            s.menu
                .as_ref()
                .expect("a menu")
                .items
                .iter()
                .map(|i| i.label.to_string())
                .collect::<Vec<_>>()
        })
    };
    shell.update_in(cx, |s, window, cx| {
        s.result_menu(0, point(px(100.), px(100.)), window, cx)
    });
    let items = labels(&shell, cx);
    assert_eq!(items[0], "Resume", "{items:?}");
    assert!(items.contains(&"Mark watched".to_owned()), "{items:?}");
    assert!(
        items.contains(&"Remove from Continue Watching and forget the place".to_owned()),
        "{items:?}"
    );
    // Removing it from Continue Watching from here works on the saved film.
    shell.update(cx, |s, _| {
        let at =
            s.menu.as_ref().unwrap().items.iter().position(|i| {
                i.label.as_ref() == "Remove from Continue Watching and forget the place"
            });
        s.menu.as_mut().unwrap().selected = at.unwrap();
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert_eq!(s.page, Page::Discover, "{}", s.notice);
        // The library reloaded, and the suggestions with it.
        s.suggested = vec![card.clone()];
        s.result_menu(0, point(px(100.), px(100.)), window, cx)
    });
    let items = labels(&shell, cx);
    assert_eq!(items[0], "Play", "{items:?}");
    assert!(
        !items.contains(&"Remove from Continue Watching and forget the place".to_owned()),
        "{items:?}"
    );
}

#[gpui::test]
fn a_missing_file_played_from_home_is_found_again_from_correct(cx: &mut TestAppContext) {
    let (store, _saved) = catalog_store(film(), Vec::new(), None);
    let work = store
        .run_blocking(|r| {
            Ok(
                r.add_local_file(std::path::Path::new("/films/Night_Train.mkv"), 1)?
                    .id,
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.run_until_parked();
    let (shelf, item) = shell
        .read_with(cx, |s, _| s.find(work.0 as u64))
        .expect("the file has a card on Home");
    let _sent = session_on(&shell, cx, shelf, item);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Err("No such file".into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        // Buttons sit beside the notice, so it promises no keys.
        assert!(!s.notice.contains("Enter"), "{}", s.notice);
        assert!(!s.notice.contains("replaces"), "{}", s.notice);
    });
    // Beside Try again, a button to point at where the file is now.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("failure-retry").is_some());
    assert!(cx.debug_bounds("failure-locate").is_some());
    assert!(cx.debug_bounds("failure-swap").is_none());
    // E on the card: the Correct page offers to locate the file.
    shell.update_in(cx, |s, window, cx| s.select(shelf, item, window, cx));
    cx.simulate_keystrokes("e");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Import));
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert!(tree.contains("Locate the file: choose where it is now"));
    // And locating it works, keeping the same card and title.
    let dir = tempfile::tempdir().unwrap();
    let moved = dir.path().join("Night Train.mkv");
    std::fs::write(&moved, b"video").unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.relocate_work(work, moved.clone(), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(
            s.import.status.starts_with("Found it"),
            "{}",
            s.import.status
        );
        let card = s.card(work.0 as u64).expect("the same card");
        assert!(
            matches!(&card.source, Some(crate::ui::library::Source::File(p))
                if *p == std::path::absolute(&moved).unwrap()),
            "{:?}",
            card.source
        );
    });
}

#[gpui::test]
fn a_card_still_opening_is_dropped_when_another_is_selected(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let works = store
        .run_blocking(|r| {
            Ok([
                r.add_local_file(std::path::Path::new("/films/A.mkv"), 1)?
                    .id,
                r.add_local_file(std::path::Path::new("/films/B.mkv"), 1)?
                    .id,
            ])
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.run_until_parked();
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    let place = |card: u64, shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.find(card)).expect("a card")
    };
    let (shelf, a) = place(works[0].0 as u64, &shell, cx);
    let (_, b) = place(works[1].0 as u64, &shell, cx);
    // A recommendation is asked to play from the first card: the player's
    // opening card holds the screen at once. The viewer gives up with
    // Escape and moves on to the second card before the title opens.
    shell.update_in(cx, |s, window, cx| {
        s.select(shelf, a, window, cx);
        s.open_card(open.clone(), true, window, cx);
        assert!(s.notice.starts_with("Opening"), "{}", s.notice);
        assert_eq!(s.page, Page::Player, "held on the player");
        assert!(s.handoff && s.holding.is_some());
        s.end_handoff(window, cx);
        assert_eq!(s.page, Page::Home);
        s.select(shelf, b, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home, "the earlier request does not open");
        assert!(s.session.is_none());
        assert!(!s.notice.starts_with("Opening"), "{}", s.notice);
    });
    // Selecting the same card again keeps a request.
    shell.update_in(cx, |s, window, cx| {
        s.open_card(open.clone(), false, window, cx);
        s.select(shelf, b, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
}

#[gpui::test]
fn a_letter_shown_in_a_menu_chooses_its_item(cx: &mut TestAppContext) {
    let (store, _saved) = catalog_store(film(), Vec::new(), None);
    let work = store
        .run_blocking(|r| {
            Ok(r.add_local_file(std::path::Path::new("/films/A.mkv"), 1)?
                .id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.run_until_parked();
    let card = work.0 as u64;
    let watched = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.card(card).unwrap().watched)
    };
    assert!(!watched(&shell, cx));
    shell.update_in(cx, |s, window, cx| {
        s.card_menu(card, point(px(100.), px(100.)), window, cx)
    });
    shell.read_with(cx, |s, _| {
        let items = &s.menu.as_ref().unwrap().items;
        assert!(
            items
                .iter()
                .any(|i| i.label.as_ref() == "Mark watched" && i.hint == Some("M"))
        );
    });
    cx.simulate_keystrokes("m");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.menu.is_none(), "the menu closed"));
    assert!(watched(&shell, cx), "M in the menu marked it watched");
}

/// Play on a title whose source its page must find: the player's opening
/// card answers at once and holds the screen, saying what it is doing,
/// while the page looks up the title and finds a source under it. When no
/// source turns up, the page shows why, with its sources to choose from.
#[gpui::test]
fn a_cold_play_holds_the_player_until_it_plays_or_says_why(cx: &mut TestAppContext) {
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let open = crate::ui::library::Open {
        title: torflix_store::TitleRef::of_catalog(&saved.title).unwrap(),
        catalog: Some(saved.id),
        episode: None,
    };
    // One indexer, which has not answered yet.
    let (answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
    });
    shell.update_in(cx, |s, window, cx| s.open_card(open, true, window, cx));
    // In the same frame: the player, and its opening card naming the title.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("player-opening").is_some());
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
    cx.run_until_parked();
    // The page opened under it and is finding a source: still the card.
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.finding_next());
    });
    assert!(cx.debug_bounds("player-opening").is_some());
    assert!(cx.debug_bounds("title-play").is_none(), "not the page");
    let tree = a11y(cx);
    assert!(
        tree.contains("Opening: Sprite Fright. Finding a source"),
        "{tree}"
    );
    // Nothing found: the page says why, and the hold is over.
    answer
        .send_blocking(torflix_providers::search::Event::Done)
        .unwrap();
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(!s.handoff && s.holding.is_none());
        assert!(s.session.is_none());
    });
    assert!(cx.debug_bounds("player-opening").is_none());
}

#[gpui::test]
fn an_error_reads_as_a_sentence_with_the_engine_behind_details(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 5);
    shell.update(cx, |s, cx| {
        s.report(
            "“Night Train” could not be downloaded: os error 112: disk full".into(),
            cx,
        )
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice.as_ref(), "“Night Train” could not be downloaded.");
        let failure = s.failure.as_ref().expect("details kept");
        assert_eq!(failure.detail, "os error 112: disk full");
    });
    // Nothing to try again, so no Try again; Details holds the rest.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("failure-retry").is_none());
    assert!(cx.debug_bounds("failure-details").is_some());
    // A message with nothing behind it stays as it is.
    shell.update(cx, |s, cx| s.report("Saved".into(), cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice.as_ref(), "Saved");
        assert!(s.failure.is_none());
    });
}

#[test]
fn add_files_names_what_it_skipped() {
    use crate::ui::home::skipped_notice;
    assert_eq!(skipped_notice(2, &[]), "Added 2 videos to your library.");
    assert_eq!(skipped_notice(0, &[]), "");
    use crate::Unusable::{Denied, Missing, NotVideo};
    let one = skipped_notice(0, &[("notes.txt".into(), NotVideo)]);
    assert!(
        one.starts_with("Skipped “notes.txt”: it is not a video. Choose a video file"),
        "{one}"
    );
    let many = ["a.txt", "b.pdf", "c.zip", "d.doc"].map(|name| (name.to_owned(), NotVideo));
    let said = skipped_notice(1, &many);
    assert!(
        said.starts_with(
            "Added 1 video. Skipped “a.txt”, “b.pdf”, “c.zip” and 1 more: they are not videos."
        ),
        "{said}"
    );
    // A video that cannot be read is not called something else.
    assert_eq!(
        skipped_notice(0, &[("Film.mkv".into(), Missing)]),
        "Skipped “Film.mkv”: it is not there any more."
    );
    assert_eq!(
        skipped_notice(
            2,
            &[("Film.mkv".into(), Denied), ("notes.txt".into(), NotVideo)]
        ),
        "Added 2 videos. Skipped “Film.mkv” (Torflix may not read it), “notes.txt” (it is not a \
         video)."
    );
}

#[test]
fn a_full_disk_says_what_to_do() {
    use crate::ui::downloads::plain_error;
    let said =
        plain_error("Cannot write piece: There is not enough space on the disk. (os error 112)")
            .expect("a full disk");
    assert!(said.starts_with("The disk is full"), "{said}");
    assert!(said.contains("Resume"), "{said}");
    assert!(plain_error("Access is denied. (os error 5)").is_some());
    assert!(plain_error("tracker said no").is_none());
}

/// One file added from any page plays from the notice that says so; for
/// several the first plays, and Home shows them all.
#[gpui::test]
fn an_added_file_is_a_press_from_playing(cx: &mut TestAppContext) {
    let (store, _) = journey::ada_store(false);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = journey::fake_player(&shell, cx);
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| {
        let path = folder.path().join(name);
        std::fs::write(&path, "x").unwrap();
        path
    };
    let add = |paths: Vec<std::path::PathBuf>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.show_discover(window, cx);
            s.add_files(paths, window, cx)
        });
        for _ in 0..3 {
            store.run_blocking(|_| Ok(())).unwrap();
            cx.run_until_parked();
        }
    };
    add(vec![file("Boat trip.mp4"), file("Harbour.mkv")], cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice.as_ref(), "Added 2 videos to your library.");
    });
    click(cx, "added-show");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    add(vec![file("Beach.mp4"), file("Pier.mkv")], cx);
    click(cx, "failure-retry");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.session.as_ref().unwrap().title.contains("Beach"));
    });
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.run_until_parked();
    add(vec![file("Wedding.mp4")], cx);
    click(cx, "failure-retry");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.session.as_ref().unwrap().title.contains("Wedding"));
    });
}

/// More skipped files than the notice names are all behind its Details.
#[gpui::test]
fn every_skipped_file_is_behind_details(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let folder = tempfile::tempdir().unwrap();
    let paths: Vec<_> = ["a.txt", "b.pdf", "c.zip", "d.doc", "e.nfo"]
        .map(|name| {
            let path = folder.path().join(name);
            std::fs::write(&path, "x").unwrap();
            path
        })
        .into();
    shell.update_in(cx, |s, window, cx| s.add_files(paths, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.notice.contains("and 2 more"), "{}", s.notice);
        assert_eq!(
            s.failure.as_ref().expect("the rest").detail,
            ["a.txt", "b.pdf", "c.zip", "d.doc", "e.nfo"]
                .map(|name| format!("{name}: it is not a video"))
                .join("\n")
        );
    });
    assert!(cx.debug_bounds("failure-details").is_some());
    assert!(cx.debug_bounds("failure-retry").is_none());
}

/// Enter on a title page's focused button presses that button, not the
/// page's Play.
#[gpui::test]
fn enter_on_a_focused_title_button_is_that_buttons(cx: &mut TestAppContext) {
    let (shell, cx, _sent) = film_in_library(cx);
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    // Shift+Tab from the page reaches the tabs at the top first.
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    let focused_page = shell.update_in(cx, |s, window, _| s.discover.focus.is_focused(window));
    assert!(!focused_page, "a button has the keys");
    // Only the key going down: a button acts on the key's release, so a
    // page Enter on key down would be the only thing to start playback.
    shell.update_in(cx, |s, window, cx| {
        let event = gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        s.discover_key(&event, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none(), "nothing started");
    });
}
