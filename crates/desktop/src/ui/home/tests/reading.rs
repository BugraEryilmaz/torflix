//! How often Home is read and laid out while things change.

use std::path::PathBuf;

use gpui::TestAppContext;

use super::{a11y, memory_store, open_store};
use crate::ui::home::NEWS;

fn add(store: &torflix_store::Store, name: &str) {
    let path = PathBuf::from(format!("/films/{name}.mkv"));
    store
        .run_blocking(move |r| r.add_local_file(&path, 1))
        .unwrap();
}

/// A burst of news reads Home at once and once more after it, and the last
/// thing that changed is on the page.
#[gpui::test]
fn a_burst_of_news_is_two_readings(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let times = |cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |s, _| (s.reading.times, s.reading.applied))
    };
    let (before, _) = times(cx);
    for i in 0..30 {
        add(&store, &format!("Film {i}"));
        shell.update_in(cx, |s, window, cx| s.background_changed(window, cx));
        cx.run_until_parked();
    }
    assert_eq!(times(cx).0, before + 1, "the first news is shown at once");
    assert!(a11y(cx).contains("Film 0"));
    assert!(!a11y(cx).contains("Film 29"));
    cx.executor().advance_clock(NEWS);
    cx.run_until_parked();
    assert_eq!(times(cx).0, before + 2);
    let found = shell.read_with(cx, |s, _| {
        let works = s.shelves.iter().flat_map(|s| &s.works);
        works.filter(|w| w.title.contains("Film")).count()
    });
    assert!(found >= 30, "the last change is not lost: {found}");
    // Nothing more comes once it is quiet.
    cx.executor().advance_clock(NEWS * 5);
    cx.run_until_parked();
    assert_eq!(times(cx).0, before + 2);
}

/// Asked for while it is read, Home is read once more, and shows the card
/// that was asked for.
#[gpui::test]
fn one_reading_at_a_time(cx: &mut TestAppContext) {
    let store = memory_store();
    for i in 0..3 {
        add(&store, &format!("Film {i}"));
    }
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let before = shell.read_with(cx, |s, _| s.reading.times);
    let last = shell.read_with(cx, |s, _| s.shelves[0].works.last().unwrap().id);
    shell.update_in(cx, |s, window, cx| {
        s.refresh(None, window, cx);
        for _ in 0..10 {
            s.refresh(None, window, cx);
        }
        s.refresh(Some(last), window, cx);
        s.refresh(None, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.reading.times, before + 2);
        assert_eq!(s.selected_work().map(|w| w.id), Some(last));
    });
}

/// News that changes nothing on Home leaves it as it is; a change is shown,
/// also after something else filled the shelves.
#[gpui::test]
fn the_same_home_is_not_laid_out_again(cx: &mut TestAppContext) {
    let store = memory_store();
    add(&store, "Film");
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let news = |cx: &mut gpui::VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| s.reading.applied)
    };
    let first = news(cx);
    assert_eq!(news(cx), first);
    add(&store, "Another");
    assert_eq!(news(cx), first + 1);
    assert!(a11y(cx).contains("Another"));
    assert_eq!(news(cx), first + 1);
    // Home left and opened again takes its own order.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    assert!(news(cx) > first + 1);
}

/// A shelf far below has its name and its place, and no cards until the page
/// comes near it, by the keys or by the wheel.
#[gpui::test]
fn shelves_far_away_have_no_cards(cx: &mut TestAppContext) {
    let (shell, cx) = open_store(cx, memory_store(), 200, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(700.)));
    cx.run_until_parked();
    let last = shell.read_with(cx, |s, _| s.shelves.len() - 1);
    let drawn = |cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let bounds = s.card_bounds.borrow();
            let shelf = &s.shelves[last];
            shelf.works.iter().any(|w| bounds.contains_key(&w.id))
        })
    };
    let name = shell.read_with(cx, |s, _| s.shelves[last].name());
    assert!(a11y(cx).contains(name.as_ref()));
    assert!(!drawn(cx), "nothing is made for a shelf out of reach");
    let height =
        |cx: &mut gpui::VisualTestContext| shell.read_with(cx, |s, _| s.page_scroll.max_offset().y);
    let whole = height(cx);
    // The wheel, a little at a time, as a viewer goes through the page.
    for _ in 0..200 {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(600.), gpui::px(400.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-60.))),
            ..Default::default()
        });
    }
    cx.run_until_parked();
    assert!(drawn(cx), "the last shelf has its cards once it is reached");
    assert_eq!(height(cx), whole, "the page does not jump as cards come");
}
