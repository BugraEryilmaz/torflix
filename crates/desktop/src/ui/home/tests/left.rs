//! How many episodes of a series are left to watch, said wherever its next
//! one is offered.

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use torflix_core::ProfileId;
use torflix_core::catalog::CatalogEpisode;
use torflix_core::policy::watch::End;
use torflix_store::{CatalogId, Store};

use super::journey::{ada_store, end, episode, fake_player, play_work, series, two_episodes};
use super::{a11y, open_store, play_through};
use crate::ui::home::Shell;
use crate::ui::status::{now_ms, tests::Clock};

const AIRED: Option<&str> = Some("2020-01-01");

fn of(season: u32, number: u32, date: Option<&str>) -> CatalogEpisode {
    CatalogEpisode {
        season,
        special: season == 0,
        ..episode(number, "Storm", date, None)
    }
}

/// Coastline, followed by Ada: a special, two episodes in season 1, and
/// four in season 2, of which the first has no date and the last airs in
/// an hour.
fn coastline() -> (Store, ProfileId, CatalogId) {
    let (store, ada) = ada_store(false);
    let id = store
        .run_blocking(move |r| {
            let list = [
                of(1, 1, AIRED),
                of(1, 2, AIRED),
                of(2, 1, None),
                of(2, 2, AIRED),
                of(2, 3, AIRED),
                CatalogEpisode {
                    stamp_ms: Some(now_ms() + 3_600_000),
                    ..of(2, 4, None)
                },
                of(0, 1, AIRED),
            ];
            let id = r.save_catalog(&series("Coastline", "100"), &list)?;
            r.follow(ada, id)?;
            Ok(id)
        })
        .unwrap();
    (store, ada, id)
}

/// What Coastline's card on `shelf` says is left.
fn card(shell: &Entity<Shell>, cx: &mut VisualTestContext, shelf: &str) -> Option<String> {
    shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().find(|x| x.title == shelf)?;
        let card = shelf.works.iter().find(|w| {
            let open = w.open.as_ref();
            open.is_some_and(|open| open.title.name == "Coastline")
        })?;
        let left = card.left_of_series.as_ref()?.to_string();
        // A reader hears what the card shows.
        assert!(card.label().contains(&left), "{}", card.label());
        Some(left)
    })
}

fn show_page(shell: &Entity<Shell>, cx: &mut VisualTestContext, store: &Store, id: CatalogId) {
    let saved = store.run_blocking(move |r| r.catalog(id)).unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved.unwrap(), None, false, window, cx)
    });
    cx.run_until_parked();
}

/// The card, the series' page and Activity say the same, through every way
/// the viewer has to change it.
#[gpui::test]
fn what_is_left_follows_what_was_watched(cx: &mut TestAppContext) {
    let _clock = Clock::noon();
    let (store, ada, id) = coastline();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let page = |cx: &mut VisualTestContext| {
        let tree = a11y(cx);
        let shown = cx.debug_bounds("episodes-left").is_some();
        let label = |said: &str| tree.contains(&format!("\"label\": \"{said}\""));
        (shown, label("5 episodes left"), label("3 left in season 2"))
    };
    // Neither the special nor the episode that airs later, and the one with
    // no date aired by the next.
    assert_eq!(
        card(&shell, cx, "Up Next").as_deref(),
        Some("5 episodes left")
    );
    show_page(&shell, cx, &store, id);
    assert_eq!(page(cx), (true, true, false));

    shell.update_in(cx, |s, window, cx| s.mark_season(1, true, window, cx));
    cx.run_until_parked();
    assert_eq!(page(cx), (true, false, true));
    assert_eq!(
        card(&shell, cx, "Up Next").as_deref(),
        Some("3 left in season 2")
    );
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("listed for it yet. 3 left in season 2\""),
        "{tree}"
    );
    // Another device's marks reach the open page.
    let watch = |cx: &mut VisualTestContext, numbers: &'static [(u32, u32)], watched: bool| {
        store
            .run_blocking(move |r| r.mark_episodes(ada, id, numbers, watched))
            .unwrap();
        shell.update_in(cx, |s, window, cx| {
            let synced = crate::sync::Synced {
                profile: ada,
                changed: true,
            };
            s.synced(synced, window, cx)
        });
        cx.run_until_parked();
    };
    watch(cx, &[(2, 1)], true);
    let tree = a11y(cx);
    assert!(
        tree.contains("listed for it yet. 2 left in season 2\""),
        "{tree}"
    );
    watch(cx, &[(2, 1)], false);

    show_page(&shell, cx, &store, id);
    shell.update_in(cx, |s, window, cx| s.mark_season(1, false, window, cx));
    cx.run_until_parked();
    assert_eq!(page(cx), (true, true, false));
    // Back on Activity, its row knows.
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("listed for it yet. 5 episodes left\""),
        "{tree}"
    );
    show_page(&shell, cx, &store, id);

    // Another device says everything that aired was watched.
    watch(cx, &[(2, 1), (2, 2), (2, 3)], true);
    assert_eq!(page(cx), (false, false, false), "nothing is left");
    assert_eq!(card(&shell, cx, "Up Next"), None);
    assert_eq!(card(&shell, cx, "Coming Soon"), None);
}

/// An episode that airs while Torflix is open is one more, without midnight
/// passing or anything else happening.
#[gpui::test]
fn an_episode_that_airs_is_one_more_left(cx: &mut TestAppContext) {
    let clock = Clock::noon();
    let (store, ada, id) = coastline();
    // Lantern is neither started nor followed: only its open page says it.
    let lantern = store
        .run_blocking(move |r| {
            r.mark_episodes(ada, id, &[(1, 1), (1, 2), (2, 1)], true)?;
            r.save_catalog(&series("Lantern", "101"), &[of(1, 1, AIRED)])
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let pass = |cx: &mut VisualTestContext, minutes: u64| {
        clock.pass(Duration::from_secs(minutes * 60));
        cx.executor().advance_clock(Duration::from_secs(61));
        cx.run_until_parked();
    };
    let said = |cx: &mut VisualTestContext| card(&shell, cx, "Up Next").unwrap();
    pass(cx, 58);
    assert_eq!(said(cx), "2 left in season 2");
    pass(cx, 3);
    assert_eq!(said(cx), "3 left in season 2");

    show_page(&shell, cx, &store, lantern);
    assert!(a11y(cx).contains("\"label\": \"1 left in season 1\""));
    // Its next two are announced while its page is open.
    let airs = |number: u32, minutes: i64| CatalogEpisode {
        stamp_ms: Some(now_ms() + minutes * 60_000),
        ..of(1, number, None)
    };
    let list = [of(1, 1, AIRED), airs(2, 30), airs(3, 90)];
    store
        .run_blocking(move |r| r.save_catalog(&series("Lantern", "101"), &list))
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.background_changed(window, cx));
    cx.run_until_parked();
    pass(cx, 60);
    let tree = cx.update(|window, _| window.debug_a11y_tree_json());
    assert!(tree.unwrap().contains("\"label\": \"2 left in season 1\""));
    // One that airs behind another page is there on the way back.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    pass(cx, 60);
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    cx.run_until_parked();
    assert!(a11y(cx).contains("\"label\": \"3 left in season 1\""));
}

/// The episode being watched is left until it is finished, on its card in
/// Continue Watching, and each profile has its own count.
#[gpui::test]
fn a_finished_episode_is_one_less_for_its_viewer(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let bo = store
        .run_blocking(move |r| {
            let bo = r.create_profile("Bo")?.id;
            r.follow(bo, r.work_link(first)?.expect("a series").id)?;
            Ok(bo)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    // The next one waits to be chosen, so nothing plays when Bo comes.
    shell.update(cx, |s, _| s.settings.autoplay = false);
    let home = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
        cx.run_until_parked();
    };
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 200.);
    end(&shell, cx, End::Stopped);
    home(cx);
    assert_eq!(
        card(&shell, cx, "Continue Watching").as_deref(),
        Some("2 left in season 1")
    );
    assert_eq!(card(&shell, cx, "Library"), None);

    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 200., 600.);
    end(&shell, cx, End::Natural);
    home(cx);
    assert_eq!(
        card(&shell, cx, "Up Next").as_deref(),
        Some("1 left in season 1")
    );
    shell.update_in(cx, |s, window, cx| s.switch_profile(bo, window, cx));
    cx.run_until_parked();
    let profile = shell.read_with(cx, |s, _| s.profile.as_ref().map(|p| p.id));
    assert_eq!(profile, Some(bo));
    assert_eq!(
        card(&shell, cx, "Up Next").as_deref(),
        Some("2 left in season 1")
    );
}

/// A page left for an episode that ended on the whole screen says one less
/// when the viewer goes back to it rather than on to the next.
#[gpui::test]
fn going_back_from_the_end_of_an_episode_is_one_less(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let id = store
        .run_blocking(move |r| Ok(r.work_link(first)?.expect("a series").id))
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update(cx, |s, _| s.settings.autoplay = false);
    show_page(&shell, cx, &store, id);
    assert!(a11y(cx).contains("\"label\": \"2 left in season 1\""));
    let mut clock = 0.;
    play_work(&shell, cx, first);
    cx.update(|window, _| window.toggle_fullscreen());
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| assert!(s.next_asks.is_some(), "it asks first"));
    shell.update_in(cx, |s, window, cx| s.end_handoff(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, crate::ui::home::Page::Title));
    assert!(a11y(cx).contains("\"label\": \"1 left in season 1\""));
}

/// The line has its room under the poster at every text size, and the lead
/// says it too.
#[gpui::test]
fn what_is_left_stays_on_its_card(cx: &mut TestAppContext) {
    let (store, ada, _) = coastline();
    store
        .run_blocking(move |r| {
            let name = "The Remarkably Long and Winding Account of a Lighthouse Keeper";
            let id = r.save_catalog(&series(name, "102"), &[of(1, 1, AIRED), of(2, 1, AIRED)])?;
            r.follow(ada, id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    for (width, height, text) in [
        (900., 640., 100),
        (1280., 720., 100),
        (1280., 820., 125),
        (1920., 1080., 175),
    ] {
        shell.update(cx, |s, _| s.settings.text_size = text);
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("lead-left").is_some());
        for (place, line) in ["card-left-0", "card-left-1"].into_iter().enumerate() {
            let line = cx.debug_bounds(line).expect("what is left");
            let id = shell.read_with(cx, |s, _| s.shelves[0].works[place].id);
            let card = shell.read_with(cx, |s, _| s.card_bounds.borrow()[&id]);
            assert!(
                line.bottom() <= card.bottom() && line.right() <= card.right(),
                "{line:?} in {card:?} at {width}x{height}, {text}%"
            );
        }
    }
}
