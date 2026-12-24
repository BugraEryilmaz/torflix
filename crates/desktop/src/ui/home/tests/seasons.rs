//! Downloading a season from its series' page.

use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::catalog::CatalogEpisode;
use torflix_store::{SavedCatalog, Store};

use super::journey::{ada_store, episode, series};
use super::{a11y, click, open_store};
use crate::ui::home::{Page, Shell};
use crate::ui::menu::Command;

/// A series of four episodes, the last of which has not aired.
fn coastline() -> (Store, Arc<SavedCatalog>) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let aired = Some("2020-01-01");
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", aired, None),
                    episode(2, "Tide", aired, None),
                    episode(3, "Ebb", aired, None),
                    episode(4, "Surge", Some("2999-01-01"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    (store, saved)
}

fn show(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    saved: Arc<SavedCatalog>,
    torrents_allowed: bool,
) {
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = torrents_allowed;
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
}

fn wanted(store: &Store) -> Vec<(u32, u32)> {
    let wanted = store.run_blocking(|r| r.wanted_downloads()).unwrap();
    wanted.into_iter().map(|w| w.episode).collect()
}

fn notice(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.notice.to_string())
}

/// One press asks for every episode that aired. The page then leads to the
/// Downloads page, which says what they wait for and can let them go.
#[gpui::test]
fn a_season_is_asked_for_in_one_go(cx: &mut TestAppContext) {
    let (store, saved) = coastline();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    show(&shell, cx, saved, true);
    assert!(a11y(cx).contains("\"label\": \"Download season 1\""));
    click(cx, "season-download");
    cx.run_until_parked();
    assert_eq!(wanted(&store), [(1, 1), (1, 2), (1, 3)]);
    let said = notice(&shell, cx);
    assert!(
        said.starts_with("Looking for sources of season 1 of Coastline: 3 episodes"),
        "{said}"
    );
    assert!(a11y(cx).contains("\"label\": \"Season 1 is in Downloads\""));

    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    let tree = a11y(cx);
    assert!(
        tree.contains("Coastline · Season 1. Episodes 1–3. The search starts by itself."),
        "{tree}"
    );
    assert!(cx.debug_bounds("downloads-home").is_none(), "not empty");
    let row = shell.read_with(cx, |s, _| s.downloads.wanted[0].clone());
    shell.update_in(cx, |s, window, cx| {
        s.downloads.focus.focus(window, cx);
        s.stop_wanting(&row, cx)
    });
    cx.run_until_parked();
    assert!(wanted(&store).is_empty());
    assert!(cx.debug_bounds("downloads-home").is_some(), "empty again");
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    cx.run_until_parked();
    assert!(a11y(cx).contains("\"label\": \"Download season 1\""));
}

/// A page left open while a refresh numbers its series otherwise shows the
/// new list, so a mark made on it is of the episode the viewer sees. One that
/// only adds an episode leaves the page as it is.
#[gpui::test]
fn an_open_page_follows_a_series_numbered_otherwise(cx: &mut TestAppContext) {
    let (store, saved) = coastline();
    let id = saved.id;
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    show(&shell, cx, saved.clone(), true);
    let refresh = |cx: &mut VisualTestContext, episodes: Vec<CatalogEpisode>| {
        store
            .run_blocking(move |r| r.save_catalog(&series("Coastline", "100"), &episodes))
            .unwrap();
        shell.update_in(cx, |s, _, cx| {
            let view = s.discover.title.as_mut().unwrap();
            view.episode = Some(1);
            s.load_following(cx)
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let view = s.discover.title.as_ref().unwrap();
            assert_eq!(view.catalog.id, id);
            (view.catalog.episodes.clone(), view.season, view.episode)
        })
    };
    let mut more = saved.episodes.clone();
    more.push(episode(5, "Swell", None, None));
    let shown = refresh(cx, more.clone());
    assert_eq!(shown, (saved.episodes.clone(), Some(1), Some(1)));

    // The last two are a season of their own now.
    for (number, episode) in (1..).zip(&mut more[2..]) {
        (episode.season, episode.number) = (2, Some(number));
        episode.released = Some((1, number + 2));
    }
    // Play was still looking for a source, of what is another episode now.
    shell.update_in(cx, |s, _, _| {
        s.discover.title.as_mut().unwrap().autoplay = true
    });
    let shown = refresh(cx, more.clone());
    assert_eq!(shown, (more, Some(1), None));
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().unwrap();
        assert!(!view.autoplay);
    });
    assert!(notice(&shell, cx).contains("numbered again"));
}

/// An episode's menu has the episode and the rest of its season, and what
/// was watched is left out of the season.
#[gpui::test]
fn an_episodes_menu_downloads_it_or_its_season(cx: &mut TestAppContext) {
    let (store, saved) = coastline();
    let catalog = saved.id;
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            r.mark_episodes(ada, catalog, &[(1, 1)], true)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    show(&shell, cx, saved, true);
    let menu = |cx: &mut VisualTestContext, index| {
        shell.update_in(cx, |s, window, cx| {
            s.episode_menu(
                index,
                gpui::point(gpui::px(200.), gpui::px(200.)),
                window,
                cx,
            );
            let menu = s.menu.as_ref().unwrap();
            menu.items
                .iter()
                .filter(|i| {
                    matches!(
                        i.command,
                        Command::DownloadEpisode(_) | Command::DownloadSeason
                    )
                })
                .map(|i| i.label.to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        menu(cx, 1),
        ["Download for offline", "Download 2 unwatched of season 1"]
    );
    shell.update_in(cx, |s, window, cx| {
        s.run_command(Command::DownloadEpisode(1), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(wanted(&store), [(1, 2)]);
    assert_eq!(menu(cx, 1), ["Download the rest of season 1 (1)"]);
    assert_eq!(
        menu(cx, 3),
        ["Download the rest of season 1 (1)"],
        "one that has not aired cannot be downloaded"
    );
}

/// With torrents off nothing is written down as wanted: the page says what
/// to allow.
#[gpui::test]
fn a_season_needs_torrents_allowed(cx: &mut TestAppContext) {
    let (store, saved) = coastline();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    show(&shell, cx, saved, false);
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    assert!(wanted(&store).is_empty());
    let said = notice(&shell, cx);
    assert!(said.starts_with(crate::torrents::NOT_ALLOWED), "{said}");
}
