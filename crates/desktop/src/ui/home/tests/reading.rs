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
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(700.)));
    cx.run_until_parked();
    let last = shell.read_with(cx, |s, _| s.shelves.len() - 1);
    let drawn = |cx: &mut gpui::VisualTestContext| {
        // Where cards were is kept: only what is drawn now counts.
        shell.update(cx, |s, cx| {
            s.card_bounds.borrow_mut().clear();
            cx.notify();
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let bounds = s.card_bounds.borrow();
            let shelf = &s.shelves[last];
            shelf.works.iter().any(|w| bounds.contains_key(&w.id))
        })
    };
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

    // A screen reader goes through the page without scrolling it.
    shell.update_in(cx, |s, window, cx| s.select(0, 0, window, cx));
    cx.run_until_parked();
    assert!(!drawn(cx));
    cx.simulate_accessibility_activation();
    assert!(a11y(cx).contains("ListBoxOption"));
    assert!(drawn(cx), "every shelf has its cards for a screen reader");
}

/// The disk is not read through for every piece of news on Activity.
#[gpui::test]
fn the_cache_is_measured_once_for_a_burst(cx: &mut TestAppContext) {
    use crate::ui::activity::MEASURED_EVERY;
    let store = memory_store();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    let times =
        |cx: &mut gpui::VisualTestContext| shell.read_with(cx, |s, _| s.activity.measuring.times);
    assert_eq!(times(cx), 1);
    assert!(shell.read_with(cx, |s, _| s.activity.usage.measured));
    for _ in 0..5 {
        shell.update_in(cx, |s, window, cx| s.background_changed(window, cx));
        cx.executor().advance_clock(NEWS);
        cx.run_until_parked();
    }
    assert_eq!(times(cx), 1, "not for each");
    cx.executor().advance_clock(MEASURED_EVERY);
    cx.run_until_parked();
    assert_eq!(times(cx), 2, "what changed last is counted");
    cx.executor().advance_clock(MEASURED_EVERY * 5);
    cx.run_until_parked();
    assert_eq!(times(cx), 2, "nothing more comes once it is quiet");
}

/// News of the library that waits its turn is not lost on the way to
/// another page: that page plays from the library too.
#[gpui::test]
fn news_of_the_library_outlives_a_change_of_page(cx: &mut TestAppContext) {
    let store = memory_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.run_until_parked();
    let news = |shell: &gpui::Entity<crate::ui::home::Shell>, cx: &mut gpui::VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.news.library = true;
            s.background_changed(window, cx);
        })
    };
    let shown = |cx: &mut gpui::VisualTestContext, name: &str| {
        shell.read_with(cx, |s, _| {
            let mut works = s.shelves.iter().flat_map(|s| &s.works);
            works.any(|w| w.title.contains(name))
        })
    };
    news(&shell, cx);
    cx.run_until_parked();
    // It becomes playable while earlier news settles, and the viewer leaves.
    add(&store, "Harbour");
    news(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "Harbour"));
    cx.executor().advance_clock(NEWS);
    cx.run_until_parked();
    assert!(shown(cx, "Harbour"), "Activity can play it");

    // The same where the page is another from the start.
    add(&store, "Coastline");
    news(&shell, cx);
    cx.executor().advance_clock(NEWS);
    cx.run_until_parked();
    assert!(shown(cx, "Coastline"));
}

/// Another profile is chosen while news settles and Home is read, and the
/// library changes once more before it is up: what comes up is the new
/// one's, with that change.
#[gpui::test]
fn a_change_of_profile_ends_with_its_own_home(cx: &mut TestAppContext) {
    let store = memory_store();
    let profile = |name: &'static str| {
        store
            .run_blocking(move |r| Ok(r.create_profile(name)?.id))
            .unwrap()
    };
    let (ada, grace) = (profile("Ada"), profile("Grace"));
    let (shell, cx) = open_store(cx, store.clone(), 0, None);
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.switch_profile(ada, window, cx));
    cx.run_until_parked();
    for (to, film) in [(grace, "Harbour"), (ada, "Coastline"), (grace, "Spring")] {
        add(&store, &format!("{film} before"));
        shell.update_in(cx, |s, window, cx| {
            s.background_changed(window, cx);
            s.background_changed(window, cx);
            // The new one's Home is read here, and is up only later.
            s.switch_profile(to, window, cx);
        });
        add(&store, film);
        shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
        cx.run_until_parked();
        let check = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |s, _| {
                assert_eq!(s.profile.as_ref().map(|p| p.id), Some(to));
                let mut works = s.shelves.iter().flat_map(|s| &s.works);
                assert!(works.any(|w| w.title == film), "{film} is on it");
                assert!(!s.reading.on && !s.reading.again);
            })
        };
        check(cx);
        cx.executor().advance_clock(NEWS * 2);
        cx.run_until_parked();
        check(cx);
    }
}

/// An answer about the viewer's taste that changes no suggestion leaves Home
/// as it was, wherever its page is left to.
#[gpui::test]
fn home_is_whole_after_the_questions(cx: &mut TestAppContext) {
    use crate::ui::home::Page;
    use crate::ui::{knowing::View, settings::Category};
    let store = memory_store();
    add(&store, "Harbour");
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.run_until_parked();
    for to in [Page::Settings, Page::Home] {
        shell.update_in(cx, |s, window, cx| {
            s.show_settings_at(Category::Recommendations, window, cx);
            s.show_knowing(View::Ask, window, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |s, _| s.knowing.changed = true);
        match to {
            Page::Home => shell.update_in(cx, |s, window, cx| s.show_home(window, cx)),
            _ => cx.simulate_keystrokes("escape"),
        }
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert!(s.page == to && !s.knowing.changed);
            let mut works = s.shelves.iter().flat_map(|s| &s.works);
            assert!(works.any(|w| w.title == "Harbour"));
        });
    }
}

/// A change of profile finds its suggestions as they were left, as a start
/// does, and does not make them again.
#[gpui::test]
fn a_change_of_profile_keeps_its_suggestions(cx: &mut TestAppContext) {
    use crate::recommend::FOR_YOU;
    let store = memory_store();
    let listed = |id: u64| torflix_store::TitleRef {
        kind: torflix_core::catalog::TitleKind::Movie,
        tmdb_id: id,
        name: format!("Film {id}"),
        year: Some(2020),
        overview: String::new(),
        poster: None,
        genres: vec!["Drama".into()],
    };
    let listed: Vec<_> = (1..9).map(listed).collect();
    let (ada, grace) = store
        .run_blocking(move |r| {
            r.save_suggestions(torflix_store::POPULAR, &listed)?;
            Ok((r.create_profile("Ada")?.id, r.create_profile("Grace")?.id))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, None);
    let picks = |of| store.run_blocking(move |r| r.picks(of, FOR_YOU)).unwrap();
    for to in [ada, grace] {
        shell.update_in(cx, |s, window, cx| s.switch_profile(to, window, cx));
        cx.run_until_parked();
        assert!(!picks(to).is_empty());
    }
    // Taken away behind its back: made again, they would be back.
    store
        .run_blocking(move |r| r.save_picks(ada, FOR_YOU, &[]))
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.switch_profile(ada, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.taste.stamp.is_some()));
    assert!(picks(ada).is_empty());
}

/// Live progress is written on a card while its film plays. When it ends
/// and nothing of it was saved, a reading that finds the same as before
/// still puts the card right.
#[gpui::test]
fn a_card_does_not_keep_the_progress_of_a_film_that_ended(cx: &mut TestAppContext) {
    let store = memory_store();
    add(&store, "Harbour");
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.run_until_parked();
    let (shelf, card) = shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().position(|s| !s.works.is_empty()).unwrap();
        (shelf, s.shelves[shelf].works[0].id)
    });
    let _sent = super::session_on(&shell, cx, shelf, 0);
    // Back on Home while it plays, where one reading has filled it.
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    super::snapshot(&shell, cx, 0., 99., 100.);
    let played = |cx: &mut gpui::VisualTestContext| {
        shell.update(cx, |s, _| {
            s.find(card).map(|(a, b)| s.shelves[a].works[b].played)
        })
    };
    // Also where Home was read once more with the film still on.
    for read in [false, true] {
        if read {
            let _sent = super::session_on(&shell, cx, shelf, 0);
            shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
            super::snapshot(&shell, cx, 0., 99., 100.);
            shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
            cx.run_until_parked();
        }
        assert_eq!(played(cx), Some(99.));
        shell.update_in(cx, |s, window, cx| {
            s.session = None;
            s.refresh(None, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(played(cx), Some(0.), "as it is saved");
    }
    // From here on the same reading is no reason to fill Home again.
    let applied = shell.read_with(cx, |s, _| s.reading.applied);
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| s.reading.applied), applied);
}

/// Downloads is read once at a time too, and once more for all that was
/// asked meanwhile.
#[gpui::test]
fn one_reading_of_downloads_at_a_time(cx: &mut TestAppContext) {
    let (shell, cx) = open_store(cx, memory_store(), 0, Some("Ada"));
    cx.run_until_parked();
    let before = shell.read_with(cx, |s, _| s.downloads.times);
    shell.update(cx, |s, cx| (0..20).for_each(|_| s.reload_downloads(cx)));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.downloads.times, before + 2);
        assert!(!s.downloads.reading);
    });
}
