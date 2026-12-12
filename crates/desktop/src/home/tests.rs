//! Headless tests: GPUI's test platform opens no real window, takes no focus
//! and simulates input and screen readers in process.

use gpui::{Entity, TestAppContext, VisualTestContext, size};

use super::*;
use crate::library;

fn open(cx: &mut TestAppContext, samples: usize) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(bind_keys);
    let config = Arc::new(Config {
        peers: Vec::new(),
        cache: std::env::temp_dir().join("torflix-test-cache"),
        limit: 1 << 30,
    });
    let data = library::shelves(&[], samples);
    cx.add_window_view(move |window, cx| Shell::new(data, config, Duration::ZERO, window, cx))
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

/// Starts a session with no libmpv behind it. The test reads what the
/// player would have been sent.
fn fake_session(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> mpsc::Receiver<Action> {
    let (actions, sent) = mpsc::channel();
    shell.update_in(cx, |s, window, cx| {
        // As `activate` does before `play`.
        s.select(1, 3, window, cx);
        s.session = Some(Session {
            actions,
            state: Snapshot {
                position: "0:30 / 1:40".into(),
                ..Default::default()
            },
            shelf: 1,
            item: 3,
        });
        s.show_controls(window, cx);
    });
    cx.run_until_parked();
    sent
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
    shell.update_in(cx, |s, window, cx| s.handle(Event::Ended(None), window, cx));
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
