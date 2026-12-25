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

/// Saving the start of an episode puts it in the library, and its card gets
/// the ID of its work: it is the same card in the same place, still chosen.
#[gpui::test]
fn an_episode_saved_ahead_keeps_its_card(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    followed(&store, ada, 14);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let names = |s: &Shell| -> Vec<SharedString> {
        let shelf = &s.shelves[place(s, "Up Next")];
        let title = |w: &crate::ui::library::Work| w.open.as_ref().unwrap().title.name.clone();
        shelf.works.iter().map(|w| title(w).into()).collect()
    };
    let (before, catalog) = shell.update_in(cx, |s, window, cx| {
        let at = place(s, "Up Next");
        s.select(at, 7, window, cx);
        let shelf = &s.shelves[at];
        let catalog = shelf.works[7].open.as_ref().unwrap().catalog.unwrap();
        (names(s), catalog)
    });
    cx.run_until_parked();
    let left = shell.read_with(cx, |s, _| s.shelves[place(s, "Up Next")].scroll.offset());
    assert!(left.x < px(0.));
    let work = store
        .run_blocking(move |r| {
            let release = "Series.S01E02.1080p.WEB";
            let high = torflix_core::policy::release::Confidence::High;
            let found = candidate(release, 'a', "torznab", 10, high);
            let source = crate::sources::new_source(&found, &pack('a'), 1).unwrap();
            let link = torflix_store::CatalogLink {
                id: catalog,
                episode: Some((1, 2)),
            };
            let saved = r.add_catalog_torrent(&link, release, &source)?;
            Ok(saved.work().id)
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        let shelf = &s.shelves[place(s, "Up Next")];
        assert_eq!(shelf.works[7].id, work.0 as u64, "from the library now");
        assert_eq!(names(s), before);
        assert_eq!(shelf.selected, 7);
        assert_eq!(shelf.scroll.offset(), left);
    });
}

/// From its tab, Home starts at the first card of every shelf, also when the
/// shelf is in another order by now.
#[gpui::test]
fn home_from_its_tab_starts_at_the_first_cards(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let series = followed(&store, ada, 5);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    let last = shell.read_with(cx, |s, _| {
        let shelf = &s.shelves[place(s, "Up Next")];
        shelf.works[4].open.as_ref().unwrap().catalog.unwrap()
    });
    assert!(series.contains(&last));
    found(&store, last);
    shell.update_in(cx, |s, window, cx| s.show_home_fresh(window, cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        let shelf = &s.shelves[place(s, "Up Next")];
        let first = shelf.works[0].open.as_ref().unwrap().catalog;
        assert_eq!(first, Some(last), "in its new order");
        assert_eq!((s.current, shelf.selected), (0, 0));
    });
}

/// A title that ends while Home is looked through leaves it as it is.
#[gpui::test]
fn a_title_that_ends_behind_home_does_not_move_it(cx: &mut TestAppContext) {
    ends_behind_home(AfterStop::Return, cx);
}

/// Nor does one that would go on to its next episode.
#[gpui::test]
fn an_episode_that_goes_on_behind_home_does_not_move_it(cx: &mut TestAppContext) {
    ends_behind_home(AfterStop::Next, cx);
}

fn ends_behind_home(after: AfterStop, cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    films(&store, 14);
    followed(&store, ada, 14);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    let library = shell.read_with(cx, |s, _| place(s, "Library"));
    let _sent = session_on(&shell, cx, library, 3);
    shell.update_in(cx, |s, window, cx| {
        s.show_home(window, cx);
        s.select(place(s, "Up Next"), 9, window, cx);
    });
    cx.run_until_parked();
    let at = |s: &Shell| (s.current, s.page_scroll.offset(), selected(s));
    fn selected(s: &Shell) -> u64 {
        s.selected_work().unwrap().id
    }
    let before = shell.read_with(cx, |s, _| at(s));
    shell.update_in(cx, |s, window, cx| {
        s.after_stop = after;
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none());
        assert_eq!(at(s), before);
    });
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

/// A download that goes from above the rows in view leaves them in place.
#[gpui::test]
fn downloads_stay_put_as_one_above_goes(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let downloads: Vec<i64> = store
        .run_blocking(move |r| {
            (0..12)
                .map(|i| {
                    let torrent = torflix_store::NewTorrent {
                        info_hash: format!("{i:040}"),
                        name: format!("Film {i}"),
                        metainfo: vec![1; 64],
                        file: 0,
                        path: format!("Film {i}.mkv"),
                        size: 4 << 20,
                    };
                    let work = r.add_torrent(&torrent, &torrent.name, false)?.work().id;
                    let root = std::env::temp_dir().join("torflix-no-such-root");
                    let id = r.start_download(ada, work, &root)?.0.id;
                    let paused = torflix_core::policy::download::State::Paused;
                    r.set_download_state(id, paused, None)?;
                    Ok(id)
                })
                .collect()
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    shell.update(cx, |s, cx| s.reload_downloads(cx));
    settle(&store, cx);
    let row = format!("download-{}", downloads[6]);
    let start = |s: &Shell| s.downloads.hold.start(&row).expect("a row");
    let top = shell.update(cx, |s, cx| {
        let top = start(s);
        s.downloads.scroll.set_offset(point(px(0.), px(-top)));
        cx.notify();
        top
    });
    cx.run_until_parked();
    let first = downloads[0];
    store
        .run_blocking(move |r| r.release_download(first, ada, true).map(drop))
        .unwrap();
    shell.update(cx, |s, cx| s.reload_downloads(cx));
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert!(start(s) < top - 20., "one row less above it");
        let on_screen = start(s) + f32::from(s.downloads.scroll.offset().y);
        assert!(on_screen.abs() < 1., "{on_screen}");
    });
}

/// What a title page comes to say at its top, or about earlier episodes,
/// leaves the ones in view in place.
#[gpui::test]
fn a_title_page_stays_put_as_its_top_grows(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let episodes: Vec<_> = (1..=30)
                .map(|n| episode(n, "Lies", Some("2020-01-01"), None))
                .collect();
            let id = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            Ok(r.catalog(id)?.expect("saved"))
        })
        .unwrap();
    let row = &format!("episode-{}-1-20", saved.id);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    settle(&store, cx);
    let start = |s: &Shell| s.discover.title_hold.start(row).expect("a row");
    let top = shell.update(cx, |s, cx| {
        let top = start(s);
        s.discover.title_scroll.set_offset(point(px(0.), px(-top)));
        cx.notify();
        top
    });
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.discover.title.as_mut().unwrap().trouble = Some("No source was found.".into());
        cx.notify();
    });
    cx.run_until_parked();
    let on_screen = |s: &Shell| start(s) + s.discover.title_scrolled();
    let grown = shell.read_with(cx, |s, _| {
        assert!(start(s) > top + 20., "the top grew");
        assert!(on_screen(s).abs() < 1., "{}", on_screen(s));
        start(s)
    });
    shell.update(cx, |s, cx| {
        let about = |number| torflix_providers::tmdb::EpisodeNote {
            season: 1,
            number,
            overview: "What it is about.".into(),
            runtime: None,
        };
        s.discover
            .notes
            .insert((100, 1), (1..=30).map(about).collect());
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(start(s) > grown + 20., "the rows above grew");
        assert!(on_screen(s).abs() < 1., "{}", on_screen(s));
    });
}

/// Rows of Activity far out of view are not made, and nothing tells: the
/// page is as long, and Tab and screen readers find them all.
#[gpui::test]
fn activity_makes_the_rows_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    followed(&store, ada, 60);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    let draw = |cx: &mut VisualTestContext| {
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let scroll = &s.activity.scroll;
            (s.activity.rows_built, scroll.max_offset().y)
        })
    };
    // Every row was laid out once to know how high it is.
    let (rows, length) = draw(cx);
    assert!((1..25).contains(&rows), "{rows} rows made");

    // Further down there are rows too, and the page stays as long.
    for part in [0.5, 1.] {
        shell.update(cx, |s, cx| {
            let to = s.activity.scroll.max_offset().y * part;
            s.activity.scroll.set_offset(point(px(0.), -to));
            cx.notify();
        });
        let (rows, now) = draw(cx);
        assert!((1..25).contains(&rows), "{rows} rows made");
        assert_eq!(now, length);
    }

    // The keys go into the page: all of it is there for them.
    shell.update_in(cx, |_, window, cx| window.focus_next(cx));
    assert_eq!(draw(cx).0, 60);
    shell.update_in(cx, |s, window, cx| s.activity.focus.focus(window, cx));
    assert!(draw(cx).0 < 25);
    // And for a screen reader, with what each says and does.
    cx.simulate_accessibility_activation();
    assert_eq!(draw(cx).0, 60);
}

/// The same of what was told, once there is more than fits on the page.
#[gpui::test]
fn activity_makes_the_news_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            (0..150).try_for_each(|i| {
                let (key, title) = (format!("release:{i}:1:2"), format!("Series {i}"));
                r.notify(ada, &key, "release", &title, "S1 E2 is out.")?;
                Ok(())
            })
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    let page = |s: &Shell| (s.activity.scroll.clone(), s.activity.hold.clone());
    leaves_out_what_is_far(&shell, cx, 150, page);
}

/// `page` gives the scroller of a page with `rows` in its list. They are
/// made as they come near and not before, none in view is missing, and Tab
/// and screen readers find all of them.
fn leaves_out_what_is_far(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    rows: usize,
    page: fn(&Shell) -> (gpui::ScrollHandle, crate::ui::hold::Hold),
) {
    let draw = |cx: &mut VisualTestContext| {
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let (scroll, hold) = shell.read_with(cx, |s, _| page(s));
        assert_eq!(hold.in_view_and_empty(&scroll), 0);
        hold.made()
    };
    assert!(draw(cx) < 70, "of a list never seen only its start is made");
    for part in [0.4, 0.8, 1., 0.1] {
        let (scroll, _) = shell.read_with(cx, |s, _| page(s));
        scroll.set_offset(point(px(0.), scroll.max_offset().y * -part));
        let made = draw(cx);
        assert!((3..45).contains(&made), "{made} rows made at {part}");
    }
    cx.simulate_accessibility_activation();
    assert!(draw(cx) >= rows, "a screen reader goes through all");
}

/// Hundreds of downloads are as quick to draw as a few. Once Tab is among
/// them, all of them are there for it.
#[gpui::test]
fn downloads_make_the_rows_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            (0..150).try_for_each(|i| {
                let torrent = torflix_store::NewTorrent {
                    info_hash: format!("{i:040}"),
                    name: format!("Film {i}"),
                    metainfo: vec![1; 64],
                    file: 0,
                    path: format!("Film {i}.mkv"),
                    size: 4 << 20,
                };
                let work = r.add_torrent(&torrent, &torrent.name, false)?.work().id;
                let root = std::env::temp_dir().join("torflix-no-such-root");
                let id = r.start_download(ada, work, &root)?.0.id;
                r.set_download_state(id, torflix_core::policy::download::State::Paused, None)
            })
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    shell.update(cx, |s, cx| s.reload_downloads(cx));
    settle(&store, cx);
    let page = |s: &Shell| (s.downloads.scroll.clone(), s.downloads.hold.clone());
    shell.update_in(cx, |_, window, cx| window.focus_next(cx));
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| s.downloads.hold.made()), 150);
    shell.update_in(cx, |s, window, cx| s.downloads.focus.focus(window, cx));
    cx.run_until_parked();
    leaves_out_what_is_far(&shell, cx, 150, page);
}

/// A season of hundreds of episodes: the keys go to the one after the next,
/// which comes into view whole though those before it were never made.
#[gpui::test]
fn a_long_season_makes_the_rows_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let saved = store
        .run_blocking(move |r| {
            let episodes: Vec<_> = (1..=400)
                .map(|n| episode(n, "Lies", Some("2020-01-01"), None))
                .collect();
            let id = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            let watched: Vec<_> = (1..=300).map(|n| (1, n)).collect();
            r.mark_episodes(ada, id, &watched, true)?;
            Ok(r.catalog(id)?.expect("saved"))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    settle(&store, cx);
    let chosen = |s: &Shell| s.discover.title.as_ref().unwrap().episode;
    shell.update_in(cx, |s, window, cx| s.select_episode(300, window, cx));
    for (key, at) in [("down", 301), ("up", 300), ("down", 301), ("down", 302)] {
        cx.simulate_keystrokes(key);
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        assert_eq!(shell.read_with(cx, |s, _| chosen(s)), Some(at));
        let row = cx
            .debug_bounds(format!("episode-more-{at}").leak())
            .unwrap();
        let (view, hold) = shell.read_with(cx, |s, _| {
            (
                s.discover.title_scroll.clone(),
                s.discover.title_hold.clone(),
            )
        });
        assert_eq!(hold.in_view_and_empty(&view), 0);
        let view = view.bounds();
        assert!(
            row.top() >= view.top() && row.bottom() <= view.bottom(),
            "{row:?}"
        );
    }
    let page = |s: &Shell| {
        (
            s.discover.title_scroll.clone(),
            s.discover.title_hold.clone(),
        )
    };
    leaves_out_what_is_far(&shell, cx, 400, page);
}

/// Hundreds of results have their cards as they come near, by the wheel and
/// by the keys, and the page is as long all the while.
#[gpui::test]
fn discover_makes_the_cards_in_view(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.browse_catalog = |_, _, _, _, _| {
            let hit = |id| torflix_providers::tmdb::Hit {
                id,
                kind: torflix_providers::Kind::Movie,
                name: format!("Night {id}"),
                year: None,
                overview: String::new(),
                poster: None,
            };
            Ok((1..=400).map(hit).collect::<Vec<_>>().into())
        };
        s.show_discover(window, cx);
        s.choose_genre(Some("Drama".into()), window, cx);
    });
    cx.run_until_parked();
    let long = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.discover.results_scroll.max_offset().y)
    };
    let whole = long(cx);
    // Which are there now, and that each place in view has its card.
    let draw = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.card_bounds.borrow_mut().clear();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(long(cx), whole);
        shell.read_with(cx, |s, _| {
            let made = s.card_bounds.borrow();
            let view = s.discover.results_scroll.bounds();
            let is = |i: &usize| made.get(&crate::ui::menu::result_key(*i)).copied();
            let all: Vec<_> = (0..400).filter(|i| is(i).is_some()).collect();
            let seen = |i: &usize| {
                let at = is(i).unwrap();
                at.bottom() > view.top() && at.top() < view.bottom()
            };
            let seen: Vec<_> = all.iter().copied().filter(seen).collect();
            // No hole in what is in view, and it reaches past both ends or
            // to the end of the list.
            let (first, last) = (seen[0], seen[seen.len() - 1]);
            assert_eq!(seen.len(), last - first + 1, "{seen:?}");
            let top = is(&first).unwrap().top();
            assert!(
                first == 0 || top <= view.top() + px(40.),
                "{first} at {top:?}"
            );
            let bottom = is(&last).unwrap().bottom();
            assert!(last == 399 || bottom >= view.bottom() - px(40.), "{last}");
            (all.len(), first)
        })
    };
    assert_eq!(draw(cx).1, 0);
    for part in [0.3, 0.7, 1., 0.05] {
        shell.update(cx, |s, _| {
            let scroll = &s.discover.results_scroll;
            scroll.set_offset(point(px(0.), scroll.max_offset().y * -part));
        });
        let (made, first) = draw(cx);
        assert!(made < 60 && first > 0, "{made} from {first}");
    }
    cx.simulate_accessibility_activation();
    assert_eq!(draw(cx).0, 400, "a screen reader goes through all");
}

/// What comes into view on Activity is there in what is drawn last, with
/// nothing else that asks for another drawing: a row that goes to the top
/// of the page as its episode can be watched, and those a larger window
/// makes room for.
#[gpui::test]
fn activity_leaves_no_gap_in_view(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    followed(&store, ada, 60);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_resize(size(px(1000.), px(560.)));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    let gaps = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let scroll = &s.activity.scroll;
            s.activity.hold.in_view_and_empty(scroll)
        })
    };
    assert_eq!(gaps(cx), 0);
    // All were laid out once. From the next drawing on most are left out.
    shell.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.activity.rows_built) < 25);

    // The last of them has a source now, and is first on the page.
    let last = shell.read_with(cx, |s, _| s.activity.shows.last().unwrap().follow.catalog);
    let key = format!("show-{last}");
    let start = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.activity.hold.start(&key).unwrap())
    };
    let before = start(cx);
    found(&store, last);
    shell.update_in(cx, |s, _, cx| s.reload_activity(false, cx));
    settle(&store, cx);
    assert!(start(cx) < before / 10., "it went up the page");
    assert_eq!(gaps(cx), 0);

    for height in [900., 1400., 2000., 700.] {
        cx.simulate_resize(size(px(1000.), px(height)));
        cx.run_until_parked();
        assert_eq!(gaps(cx), 0, "{height} high");
    }
    // Straight to the end, as the End key goes.
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert_eq!(gaps(cx), 0);
    assert!(shell.read_with(cx, |s, _| s.activity.rows_built) < 40);
}
