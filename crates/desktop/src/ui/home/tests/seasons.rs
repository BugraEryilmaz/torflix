//! Downloading a season from its series' page, and a film from its own.

use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle};
use torflix_core::policy::follow::FILM;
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

/// A film with these releases, open on its page.
fn harbour<'a>(
    cx: &'a mut TestAppContext,
    releases: &[(torflix_core::catalog::ReleaseKind, &str)],
) -> (
    Entity<Shell>,
    &'a mut VisualTestContext,
    Store,
    Arc<SavedCatalog>,
) {
    let (store, _ada) = ada_store(false);
    let releases = releases
        .iter()
        .map(|(kind, date)| torflix_core::catalog::RegionalRelease {
            country: "US".into(),
            kind: *kind,
            date: (*date).into(),
            note: String::new(),
        })
        .collect();
    let film = CatalogTitle {
        name: "Harbour".into(),
        releases,
        ..super::film()
    };
    let saved = store
        .run_blocking(move |r| {
            let id = r.save_catalog(&film, &[])?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    // Downloads stay queued: one would run on a thread of its own.
    shell.update(cx, |s, _| s.quitting = true);
    show(&shell, cx, saved.clone(), true);
    (shell, cx, store, saved)
}

/// The library title of the film, with a source.
fn add_source(store: &Store, film: &SavedCatalog) -> torflix_core::WorkId {
    use torflix_core::policy::release::Confidence;
    let link = crate::seasons::link(film.id, FILM);
    store
        .run_blocking(move |r| {
            let name = "Harbour.2021.1080p.WEB";
            let found = super::candidate(name, 'c', "torznab", 10, Confidence::High);
            let files = super::metainfo('c', &[("Harbour.2021.1080p.WEB.mkv", 900_000_000)]);
            let source = crate::sources::new_source(&found, &files, 0).unwrap();
            let added = r.add_catalog_torrent(&link, "Harbour (2021)", &source)?;
            Ok(added.work().id)
        })
        .unwrap()
}

fn button(cx: &mut VisualTestContext) -> String {
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    fn find(tree: &serde_json::Value) -> Option<String> {
        match tree {
            serde_json::Value::Object(node) => {
                let label = node.get("label").and_then(|l| l.as_str());
                let ours = node.get("role").and_then(|r| r.as_str()) == Some("Button")
                    && label.is_some_and(|l| l.contains("“Harbour”") && !l.starts_with("Play"));
                match ours {
                    true => label.map(str::to_owned),
                    false => node.values().find_map(find),
                }
            }
            serde_json::Value::Array(nodes) => nodes.iter().find_map(find),
            _ => None,
        }
    }
    find(&tree).unwrap_or_default()
}

/// Asked for with no source, a film waits as a season does: its page says so
/// and leads to its row, which lets it go. Once it is found, the page says
/// that instead.
#[gpui::test]
fn a_film_without_a_source_is_waited_for(cx: &mut TestAppContext) {
    use torflix_core::catalog::ReleaseKind::Digital;
    let (shell, cx, store, _) = harbour(cx, &[(Digital, "2021-10-29")]);
    assert_eq!(button(cx), "Download “Harbour” for offline viewing");
    // Reached with Tab and pressed with a key: a button acts on its release.
    let label = Some("Download “Harbour” for offline viewing");
    let reached = (0..40).any(|_| {
        cx.simulate_keystrokes("tab");
        let tree = serde_json::from_str(&a11y(cx)).unwrap();
        super::offers::focused_label(&tree) == label
    });
    assert!(reached, "Tab reaches it");
    let space = gpui::Keystroke::parse("space").unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: space.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke: space });
    cx.run_until_parked();
    assert_eq!(wanted(&store), [FILM]);
    let said = notice(&shell, cx);
    assert!(
        said.starts_with("Looking for a source of “Harbour”."),
        "{said}"
    );
    assert_eq!(
        button(cx),
        "“Harbour”: Waiting for a source. Show or stop it in Downloads"
    );

    // W leads to its row.
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    let tree = a11y(cx);
    assert!(
        tree.contains("Harbour. The search starts by itself."),
        "{tree}"
    );
    assert!(tree.contains("Open Harbour to choose a source yourself"));
    let row = shell.read_with(cx, |s, _| s.downloads.wanted[0].clone());
    shell.update_in(cx, |s, window, cx| {
        s.downloads.focus.focus(window, cx);
        s.stop_wanting(&row, cx)
    });
    cx.run_until_parked();
    assert!(wanted(&store).is_empty());
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    cx.run_until_parked();
    assert_eq!(button(cx), "Download “Harbour” for offline viewing");
}

/// The page says that a film was found whether it was open meanwhile or
/// behind the Downloads page it led to.
#[gpui::test]
fn a_films_page_says_that_it_was_found(cx: &mut TestAppContext) {
    for behind in [false, true] {
        let (shell, cx, store, saved) = harbour(cx, &[]);
        cx.simulate_keystrokes("w");
        cx.run_until_parked();
        if behind {
            cx.simulate_keystrokes("w");
            cx.run_until_parked();
            shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
        }
        add_source(&store, &saved);
        let root = std::env::temp_dir().join("torflix-no-such-root");
        store
            .run_blocking(move |r| crate::seasons::settle(r, &root))
            .unwrap();
        shell.update_in(cx, |s, window, cx| s.background_changed(window, cx));
        cx.run_until_parked();
        if behind {
            shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
            cx.run_until_parked();
        }
        assert_eq!(
            button(cx),
            "“Harbour”: Queued to download. Show or stop it in Downloads",
            "behind: {behind}"
        );
    }
}

/// With a source it is queued at once. The page follows the download, and
/// offers it again once its files are gone.
#[gpui::test]
fn a_film_with_a_source_is_queued_at_once(cx: &mut TestAppContext) {
    use torflix_core::policy::download::State;
    let (shell, cx, store, saved) = harbour(cx, &[]);
    let work = add_source(&store, &saved);
    show(&shell, cx, saved, true);
    let menu = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.menu_for_selection(window, cx));
        let items = shell.read_with(cx, |s, _| {
            let menu = s.menu.as_ref().unwrap();
            menu.items.iter().map(|i| i.label.to_string()).collect()
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        items
    };
    let items: Vec<String> = menu(cx);
    assert_eq!(items, ["Play", "Download for offline", "Choose a source…"]);
    // A right click on the poster opens it too, and gives it the keys.
    let poster = shell.read_with(cx, |s, _| {
        s.card_bounds.borrow()[&crate::ui::menu::FILM_KEY].center()
    });
    let right = gpui::MouseButton::Right;
    cx.simulate_mouse_down(poster, right, gpui::Modifiers::default());
    cx.simulate_mouse_up(poster, right, gpui::Modifiers::default());
    shell.read_with(cx, |s, _| assert!(s.menu.is_some()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.menu.is_none());
        assert_eq!(s.page, Page::Title, "Escape closes the menu alone");
    });
    shell.update_in(cx, |s, window, cx| s.menu_for_selection(window, cx));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(wanted(&store).is_empty());
    let said = notice(&shell, cx);
    assert!(said.starts_with("Downloading “Harbour” ("), "{said}");
    let download = store
        .run_blocking(move |r| Ok(r.download_for_work(work)?.unwrap()))
        .unwrap();
    assert_eq!(download.state, State::Queued);
    let items: Vec<String> = menu(cx);
    assert_eq!(items[1], "Show in Downloads");

    for (state, said) in [
        (
            State::Running,
            "“Harbour”: Downloading. Show or stop it in Downloads",
        ),
        (State::Failed, "“Harbour” is in Downloads. Show it there"),
        (
            State::Missing,
            "Download “Harbour” again: its files are gone",
        ),
    ] {
        store
            .run_blocking(move |r| r.set_download_state(download.id, state, None))
            .unwrap();
        shell.update(cx, |s, cx| s.reload_downloads(cx));
        cx.run_until_parked();
        assert_eq!(button(cx), said);
    }
    shell.update_in(cx, |s, window, cx| s.discover.focus.focus(window, cx));
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    let again = store
        .run_blocking(move |r| Ok(r.download_for_work(work)?.unwrap()))
        .unwrap();
    assert_eq!(again.state, State::Queued);

    // Another profile does not keep it.
    shell.update_in(cx, |s, _, _| s.profile.as_mut().unwrap().id.0 += 1);
    assert_eq!(button(cx), "Download “Harbour” for offline viewing");
}

/// One that is not out says what it waits for, and the button fits.
#[gpui::test]
fn a_film_that_is_not_out_says_when_it_is_looked_for(cx: &mut TestAppContext) {
    use torflix_core::catalog::ReleaseKind::{Digital, Theatrical};
    let dates = [(Theatrical, "2998-12-01"), (Digital, "2999-01-09")];
    let (shell, cx, _store, _) = harbour(cx, &dates);
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    let said = notice(&shell, cx);
    let waits = "It is not out at home yet. The search for a source starts on 9 Jan 2999.";
    assert!(said.contains(waits), "{said}");
    assert!(button(cx).contains("Waiting for its release"));
    for width in [420., 900., 1280.] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(640.)));
        for text in [100, 175] {
            shell.update(cx, |s, cx| {
                s.settings.text_size = text;
                cx.notify();
            });
            cx.run_until_parked();
            let at = format!("{width}, {text}%");
            let button = cx.debug_bounds("film-download").expect(&at);
            assert!(
                button.left() >= gpui::px(0.) && button.right() <= gpui::px(width),
                "{button:?} at {at}"
            );
            for other in [
                "title-play",
                "watchlist",
                "favorite",
                "rate",
                "title-sources",
            ] {
                let other = cx.debug_bounds(other).expect(other);
                assert!(!button.intersects(&other), "{at}");
            }
        }
    }
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains(&format!("Harbour. {waits}")), "{tree}");
}
