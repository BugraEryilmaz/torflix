//! What changes on a page leaves the viewer where they are: nothing scrolls,
//! no card moves under them and the selection stays, unless they ask.

use std::path::Path;

use gpui::{TestAppContext, VisualTestContext, point, px, size};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_core::{ProfileId, WorkId};
use torflix_store::Find;

use super::journey::*;
use super::*;

fn settle(store: &Store, cx: &mut VisualTestContext) {
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
}

fn started(store: &Store, ada: ProfileId, work: WorkId) {
    let checkpoint = Checkpoint {
        position_ms: 600_000,
        duration_ms: Some(3_000_000),
        completed: false,
        reason: Reason::Pause,
    };
    store
        .run_blocking(move |r| {
            let revision = r.progress(ada, work)?.revision;
            r.checkpoint(ada, work, revision, &checkpoint)
        })
        .unwrap();
}

/// `count` films from files.
fn films(store: &Store, count: usize) -> Vec<WorkId> {
    store
        .run_blocking(move |r| {
            (0..count)
                .map(|i| {
                    let path = format!("/films/Film_{i:02}.mkv");
                    Ok(r.add_local_file(Path::new(&path), 10)?.id)
                })
                .collect()
        })
        .unwrap()
}

/// `count` series Ada follows, each at its second episode, with no source.
fn followed(store: &Store, ada: ProfileId, count: usize) -> Vec<i64> {
    store
        .run_blocking(move |r| {
            let episodes = [
                episode(1, "Pilot", Some("2020-01-01"), None),
                episode(2, "Lies", Some("2020-01-08"), None),
            ];
            (0..count)
                .map(|i| {
                    let title = series(&format!("Series {i:02}"), &format!("{}", 100 + i));
                    let id = r.save_catalog(&title, &episodes)?;
                    r.follow(ada, id)?;
                    r.mark_episodes(ada, id, &[(1, 1)], true)?;
                    Ok(id)
                })
                .collect()
        })
        .unwrap()
}

/// A source turns up for the next episode of `catalog`.
fn found(store: &Store, catalog: i64) {
    let find = Find {
        release: "Series.S01E02.1080p.WEB".into(),
        quality: "1080p".into(),
        providers: vec!["torznab".into()],
        info_hash: None,
        found_ms: torflix_store::now_ms(),
    };
    store
        .run_blocking(move |r| r.save_find(catalog, (1, 2), &find))
        .unwrap();
}

fn place(shell: &Shell, title: &str) -> usize {
    let at = shell.shelves.iter().position(|s| s.title == title);
    at.unwrap_or_else(|| panic!("no {title}"))
}

/// Taking a card off Continue Watching chooses the one that takes its place.
/// The same title in the Library, further down, does not take the page there.
#[gpui::test]
fn a_card_that_leaves_its_shelf_does_not_take_the_page_with_it(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    for film in films(&store, 14) {
        started(&store, ada, film);
        std::thread::sleep(Duration::from_millis(2));
    }
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    cx.run_until_parked();
    let watched = |s: &Shell| place(s, "Continue Watching");
    for how in ["removed", "watched"] {
        shell.update_in(cx, |s, window, cx| s.select(watched(s), 7, window, cx));
        cx.run_until_parked();
        let (card, next, page, left) = shell.read_with(cx, |s, _| {
            let shelf = &s.shelves[watched(s)];
            (
                shelf.works[7].id,
                shelf.works[8].id,
                s.page_scroll.offset(),
                shelf.scroll.offset(),
            )
        });
        assert!(left.x < px(0.), "{how}: scrolled along");
        shell.update_in(cx, |s, window, cx| match how {
            "removed" => s.clear_position(card, window, cx),
            _ => s.set_watched(card, true, window, cx),
        });
        settle(&store, cx);
        shell.update_in(cx, |s, window, _| {
            assert!(s.find(card).is_some(), "{how}: still in the Library");
            assert_eq!(s.current, watched(s), "{how}");
            let shelf = &s.shelves[s.current];
            assert!(shelf.focus.is_focused(window), "{how}");
            assert!(shelf.works.iter().all(|w| w.id != card), "{how}");
            assert_eq!(shelf.works[shelf.selected].id, next, "{how}");
            assert_eq!(shelf.scroll.offset(), left, "{how}");
            assert_eq!(s.page_scroll.offset(), page, "{how}");
        });
    }
}

/// An episode that becomes ready says so on its card where it is. Up Next
/// is not put in another order under the viewer, nor sent back to the chosen
/// card; it is in its own order when Home comes up again.
#[gpui::test]
fn up_next_stays_put_while_it_is_looked_through(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let series = followed(&store, ada, 14);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    // Looked through with the wheel: the first card is still the chosen one.
    let (left, before, late) = shell.update_in(cx, |s, window, cx| {
        let at = place(s, "Up Next");
        s.select(at, 0, window, cx);
        let shelf = &s.shelves[at];
        shelf
            .scroll
            .set_offset(point(px(-5. * shelf.stride()), px(0.)));
        let ids: Vec<u64> = shelf.works.iter().map(|w| w.id).collect();
        let late = shelf.works[7].open.as_ref().unwrap().catalog.unwrap();
        (shelf.scroll.offset(), ids, late)
    });
    assert!(series.contains(&late));
    cx.run_until_parked();
    found(&store, late);
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    settle(&store, cx);
    let order = |s: &Shell| -> Vec<u64> {
        let shelf = &s.shelves[place(s, "Up Next")];
        shelf.works.iter().map(|w| w.id).collect()
    };
    shell.read_with(cx, |s, _| {
        let shelf = &s.shelves[place(s, "Up Next")];
        assert_eq!(shelf.scroll.offset(), left);
        assert_eq!(order(s), before);
        assert_eq!(shelf.selected, 0);
        let badge = shelf.works[7].badge.as_ref().unwrap();
        assert_eq!(badge.text.as_ref(), "Available");
    });
    // Another page, and Home again: what can be watched leads.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| assert_eq!(order(s)[0], before[7]));
}

/// A shelf that comes or goes above the ones in view does not move them.
#[gpui::test]
fn a_shelf_that_appears_above_moves_nothing_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let films = films(&store, 6);
    followed(&store, ada, 6);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.select(place(s, "Library"), 0, window, cx)
    });
    cx.run_until_parked();
    let on_screen = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let down = f32::from(s.page_scroll.offset().y);
            assert!(down < 0., "scrolled down");
            s.page_hold.start("Library").unwrap() + down
        })
    };
    let before = on_screen(cx);
    let lead = shell.read_with(cx, |s, _| s.page_scroll.offset().y);
    for film in &films[..3] {
        started(&store, ada, *film);
    }
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.shelves[0].title, "Continue Watching");
        assert_eq!(s.shelves[s.current].title, "Library");
        assert_ne!(s.page_scroll.offset().y, lead, "more is above it");
    });
    assert!((on_screen(cx) - before).abs() < 1., "{before}");
    // And gone again.
    let first = films.clone();
    store
        .run_blocking(move |r| {
            for film in &first[..3] {
                r.clear_position(ada, *film)?;
            }
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    settle(&store, cx);
    assert!((on_screen(cx) - before).abs() < 1., "{before}");
}

/// Home comes back scrolled as it was left, also away from the chosen card.
#[gpui::test]
fn home_comes_back_where_it_was_left(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    films(&store, 6);
    followed(&store, ada, 6);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    cx.run_until_parked();
    let down = shell.update_in(cx, |s, window, cx| {
        s.select(0, 0, window, cx);
        s.page_scroll.set_offset(-s.page_scroll.max_offset());
        cx.notify();
        s.page_scroll.offset()
    });
    assert!(down.y < px(0.));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| assert_eq!(s.page_scroll.offset().y, down.y));
}

/// A series that moves to another group on Activity takes nothing with it:
/// the rows in view stay in view.
#[gpui::test]
fn activity_stays_put_as_a_series_becomes_available(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let series = followed(&store, ada, 14);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    let row = |id: i64| format!("show-{id}");
    // From the first row down to the seventh.
    let mut rows = series.clone();
    let start = |cx: &mut VisualTestContext, id: i64| {
        shell.read_with(cx, |s, _| s.activity.hold.start(&row(id)).unwrap())
    };
    rows.sort_by(|a, b| start(cx, *a).total_cmp(&start(cx, *b)));
    let top = start(cx, rows[6]);
    shell.update(cx, |s, cx| {
        s.activity.scroll.set_offset(point(px(0.), px(-top)));
        cx.notify();
    });
    cx.run_until_parked();
    let on_screen = |cx: &mut VisualTestContext, id: i64| {
        let down = shell.read_with(cx, |s, _| f32::from(s.activity.scroll.offset().y));
        start(cx, id) + down
    };
    let before = on_screen(cx, rows[7]);
    // The first in view goes up to "Available", under a heading of its own.
    found(&store, rows[6]);
    shell.update(cx, |s, cx| s.reload_activity(false, cx));
    settle(&store, cx);
    assert!(start(cx, rows[6]) < start(cx, rows[0]), "it moved up");
    let after = on_screen(cx, rows[7]);
    assert!((after - before).abs() < 1., "{before} {after}");
}
