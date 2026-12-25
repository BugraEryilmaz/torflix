//! Cutting black bars from the Details panel and with B.

use std::cell::Cell;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use torflix_player::{Action, Bars, Framing, SHAPES, Snapshot};

use super::journey::focused_label;
use super::{a11y, fake_session, open};
use crate::sources::Origin;
use crate::ui::home::Shell;
use crate::ui::playback::Event;

const FRAME: (u32, u32) = (3840, 2160);
const BARRED: [u32; 4] = [0, 276, 0, 276];

thread_local! {
    static CAME: Cell<Bars> = const { Cell::new(Bars::None) };
    static LOOKS: Cell<usize> = const { Cell::new(0) };
}

fn looks() -> usize {
    LOOKS.with(|l| l.take())
}

fn came(bars: Bars) {
    CAME.with(|c| c.set(bars));
}

/// What the player says once `edges` are cut from a 4K frame.
fn sample(shell: &Entity<Shell>, cx: &mut VisualTestContext, edges: [u32; 4]) {
    let [left, top, right, bottom] = edges;
    let state = Snapshot {
        presented: true,
        loaded: true,
        time: Some(30.),
        duration: Some(3600.),
        width: Some(FRAME.0),
        height: Some(FRAME.1),
        shape: Some(f64::from(FRAME.0 - left - right) / f64::from(FRAME.1 - top - bottom)),
        framing: Framing {
            edges,
            ..Default::default()
        },
        ..Default::default()
    };
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Snapshot(Box::new(state)), window, cx)
    });
    cx.run_until_parked();
}

/// A film in a 4K frame plays, and a look for bars gives what [`came`] says.
fn playing(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Receiver<Action> {
    let sent = fake_session(shell, cx);
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().switcher.origin = Some(Origin::File("film.mkv".into()));
        s.find_bars = |_| {
            LOOKS.with(|l| l.set(l.get() + 1));
            CAME.with(|c| c.get())
        };
    });
    sample(shell, cx, [0; 4]);
    sent
}

fn press(key: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse(key).unwrap(),
    });
    cx.run_until_parked();
}

/// Tab until the control called `label` has the keys.
fn tab_to(label: &str, cx: &mut VisualTestContext) {
    let mut seen = Vec::new();
    for _ in 0..40 {
        press("tab", cx);
        seen.push(focused_label(cx));
        if seen.last().is_some_and(|l| l == label) {
            return;
        }
    }
    panic!("no {label} among {seen:?}");
}

#[gpui::test]
fn bars_are_cut_from_the_details_panel_with_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = playing(&shell, cx);
    cx.simulate_accessibility_activation();
    press("i", cx);
    // Out of the way until it is asked for.
    assert!(cx.debug_bounds("Shape(239, 100)").is_none());
    assert!(cx.debug_bounds("bars-status").is_none());
    tab_to("Cut black bars", cx);
    press("enter", cx);
    let tree = a11y(cx);
    assert!(tree.contains("Not cut: the whole 16:9 picture"), "{tree}");
    assert!(tree.contains("Cut the picture to a shape"));

    // A shape, and what the panel says once it is cut.
    tab_to("Cut to 2.39:1", cx);
    press("enter", cx);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Shape(239, 100)]
    );
    sample(&shell, cx, BARRED);
    let tree = a11y(cx);
    let cut = "Cut to 2.39:1: 276 px off the top and bottom";
    assert!(tree.contains(cut), "{tree}");

    // The search, which says what it cut.
    came(Bars::Found {
        edges: [240, 60, 240, 60],
        frame: FRAME,
    });
    tab_to("Find and cut black bars", cx);
    press("enter", cx);
    assert_eq!(looks(), 1);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Cut([240, 60, 240, 60], FRAME)]
    );
    sample(&shell, cx, [240, 60, 240, 60]);
    let tree = a11y(cx);
    let cut = "Cut to 1.65:1: 60 px off the top and bottom, 240 px off the left and right. \
               Black bars cut away.";
    assert!(tree.contains(cut), "{tree}");

    // It still says so with the group closed. Reset undoes it.
    tab_to("Cut black bars", cx);
    press("enter", cx);
    assert!(cx.debug_bounds("Shape(239, 100)").is_none());
    assert!(cx.debug_bounds("bars-status").is_some());
    tab_to("Reset framing", cx);
    press("enter", cx);
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Reset]);
    sample(&shell, cx, [0; 4]);
    assert!(cx.debug_bounds("bars-status").is_none());
}

#[gpui::test]
fn b_finds_the_bars_and_answers_over_the_picture(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = playing(&shell, cx);
    cx.simulate_accessibility_activation();
    came(Bars::Found {
        edges: BARRED,
        frame: FRAME,
    });
    // It looks while the film plays on, once however often B is pressed.
    shell.update(cx, |s, cx| {
        s.look_for_bars(cx);
        s.look_for_bars(cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("bars-looking").is_some());
    cx.run_until_parked();
    assert_eq!(looks(), 1);
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        [Action::Cut(BARRED, FRAME)]
    );
    sample(&shell, cx, BARRED);
    assert!(a11y(cx).contains("Black bars cut away."));
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert!(cx.debug_bounds("bars-came").is_none());

    // Nothing is cut where nothing was found, and why is said.
    for (bars, said) in [
        (Bars::None, "No black bars"),
        (Bars::TooDark, "too dark at the edges"),
        (Bars::NotHere, "gave no pictures"),
    ] {
        came(bars);
        press("b", cx);
        assert_eq!(looks(), 1);
        assert_eq!(sent.try_iter().count(), 0, "{bars:?}");
        assert!(a11y(cx).contains(said), "{bars:?}");
    }
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().switcher.origin = Some(super::torrent_origin('a'));
    });
    press("b", cx);
    assert!(a11y(cx).contains("too little of it has arrived"));
    looks();

    // One bar holds something: it stays, and the viewer hears of a way.
    let kept = [0, 276, 0, 100];
    came(Bars::Found {
        edges: kept,
        frame: FRAME,
    });
    press("b", cx);
    sample(&shell, cx, kept);
    assert!(a11y(cx).contains("Something in them, such as subtitles, was kept"));
}

#[gpui::test]
fn a_search_is_dropped_when_something_else_is_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let sent = playing(&shell, cx);
    came(Bars::Found {
        edges: BARRED,
        frame: FRAME,
    });
    // The viewer resets while it looks.
    shell.update_in(cx, |s, window, cx| {
        s.look_for_bars(cx);
        s.perform(Action::Reset, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), [Action::Reset]);
    // Another source has taken over.
    shell.update_in(cx, |s, window, cx| {
        s.look_for_bars(cx);
        let state = Snapshot {
            generation: 1,
            ..s.session.as_ref().unwrap().state.clone()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(sent.try_iter().count(), 0);
}

#[gpui::test]
fn the_bars_group_fits_any_window_at_any_text_size(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    let _sent = playing(&shell, cx);
    came(Bars::TooDark);
    press("i", cx);
    shell.update(cx, |s, cx| {
        s.chrome.cutting = true;
        s.look_for_bars(cx);
    });
    cx.run_until_parked();
    sample(&shell, cx, [240, 276, 250, 100]);
    for text in [100, 175] {
        shell.update(cx, |s, _| s.settings.text_size = text);
        // Narrow, 4:3, 21:9 and portrait.
        for (width, height) in [(420., 480.), (640., 480.), (1680., 720.), (480., 900.)] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.run_until_parked();
            let at = format!("{text}% at {width}×{height}");
            let panel = cx.debug_bounds("panel-layer").expect("the panel");
            assert!(
                panel.left() >= px(0.) && panel.right() <= px(width) && panel.top() >= px(0.),
                "{at}: {panel:?}"
            );
            let shapes = SHAPES.iter().map(|(w, h, _)| format!("Shape({w}, {h})"));
            let names = shapes.chain(["Bars".into(), "bars-status".into(), "details-bars".into()]);
            for name in names {
                let name: &'static str = Box::leak(name.into_boxed_str());
                let bounds = cx.debug_bounds(name).expect(name);
                assert!(
                    bounds.left() >= panel.left() && bounds.right() <= panel.right(),
                    "{name} {at}: {bounds:?} in {panel:?}"
                );
                // What is below the panel's end is scrolled to.
                let below = shell.read_with(cx, |s, _| s.chrome.panel_scroll.max_offset().y);
                assert!(
                    bounds.bottom() <= panel.bottom() + below,
                    "{name} {at}: {bounds:?} in {panel:?}"
                );
            }
        }
    }
    // And the answer to B, with the panel closed.
    press("i", cx);
    for (width, height) in [(420., 480.), (480., 900.), (1680., 720.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let said = cx.debug_bounds("bars-came").expect("the answer");
        assert!(
            said.left() >= px(0.) && said.right() <= px(width),
            "{said:?} at {width}×{height}"
        );
    }
}
