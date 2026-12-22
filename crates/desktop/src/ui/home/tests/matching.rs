//! Matching saved titles to the catalog by hand.

use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::WorkId;
use torflix_core::catalog::TitleKind;
use torflix_providers::Kind;
use torflix_providers::tmdb::Hit;
use torflix_store::Store;

use super::journey::{ada_store, episode, series};
use super::{a11y, click, open_store};
use crate::ui::home::{Page, Shell};
use crate::ui::menu::Command;

/// TMDB with a film and two series called alike. The second series has no
/// third episode.
fn fake_tmdb(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |s, _| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        // With a token Home would fetch suggestions, on a thread and from
        // the network: as if it were doing so already.
        s.suggesting = true;
        s.search_catalog = |_, _, query, _, _| {
            let hit = |id, kind, name: &str| Hit {
                id,
                kind,
                name: name.into(),
                year: Some(2019),
                overview: String::new(),
                poster: None,
            };
            Ok(match query {
                "Coastline" => vec![
                    hit(7, Kind::Movie, "Coastline: The Film"),
                    hit(100, Kind::Series, "Coastline"),
                    hit(200, Kind::Series, "Coastline Legacy"),
                ],
                _ => Vec::new(),
            }
            .into())
        };
        s.look_up_catalog = |_, _, kind, id| {
            assert_eq!(kind, TitleKind::Series);
            let named = |n, name| episode(n, name, Some("2020-01-01"), None);
            Ok(match id {
                100 => (
                    series("Coastline", "100"),
                    vec![named(1, "Pilot"), named(2, "Tide"), named(3, "Ebb")],
                ),
                _ => (
                    series("Coastline Legacy", "200"),
                    vec![named(1, "Again"), named(2, "And again")],
                ),
            })
        };
    });
}

/// Files of a season, one that is another show's, and one the catalog does
/// not have.
fn season_of_files() -> (Store, Vec<WorkId>) {
    let (store, _ada) = ada_store(false);
    let works = store
        .run_blocking(|r| {
            let mut works = Vec::new();
            for name in [
                "Coastline.S01E01.720p.mkv",
                "Coastline.S01E02.720p.mkv",
                "coastline - 1x03.mkv",
                "Coastline.S01E09.720p.mkv",
                "Ridgeline.S01E01.720p.mkv",
            ] {
                let path = PathBuf::from("/tv/Season 1").join(name);
                works.push(r.add_local_file(&path, 1000)?.id);
            }
            Ok(works)
        })
        .unwrap();
    (store, works)
}

fn library(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().find(|s| s.title == "Library").unwrap();
        shelf
            .works
            .iter()
            .map(|w| match &w.caption {
                Some(caption) => format!("{} · {caption}", w.lines().0),
                None => w.lines().0.to_string(),
            })
            .collect()
    })
}

fn title_of(store: &Store, work: WorkId) -> String {
    let work = store.run_blocking(move |r| r.work(work)).unwrap();
    work.unwrap().title
}

/// From the card's menu, the name its file has is searched at once. The
/// result chosen takes every episode of the show with it, and they become
/// one card.
#[gpui::test]
fn a_season_of_files_becomes_one_series(cx: &mut TestAppContext) {
    let (store, works) = season_of_files();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    fake_tmdb(&shell, cx);
    assert_eq!(library(&shell, cx).len(), 5, "one card each");
    let first = works[0].0 as u64;
    shell.update_in(cx, |s, window, cx| {
        s.run_command(Command::Match(first), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Import);
        assert_eq!(s.import.matching.query.text, "Coastline");
        assert_eq!(s.import.matching.number.text, "S1 E1");
        let names: Vec<_> = s.import.matching.hits.iter().map(|h| h.id).collect();
        assert_eq!(names, [100, 200, 7], "an episode is of a series first");
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("3 other files named “Coastline” are matched to the same series"),
        "{tree}"
    );
    click(cx, "match-0");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert_eq!(
            s.notice,
            "Matched 3 episodes to “Coastline”. 1 file stays unmatched: that episode is not \
             listed, or is in the library already"
        );
    });
    assert_eq!(title_of(&store, works[2]), "Coastline S01E03 · Ebb");
    assert_eq!(
        library(&shell, cx),
        [
            "Coastline · S1 E1 · 3 episodes",
            "Coastline S01E09 720p",
            "Ridgeline S01E01 720p"
        ]
    );
}

/// Matched to the wrong series, the show is matched again from the Correct
/// page, all of it.
#[gpui::test]
fn a_wrong_match_is_put_right(cx: &mut TestAppContext) {
    let (store, works) = season_of_files();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    fake_tmdb(&shell, cx);
    let choose = |cx: &mut VisualTestContext, card: WorkId, hit: usize| {
        shell.update_in(cx, |s, window, cx| {
            let (shelf, item) = s.find(card.0 as u64).unwrap();
            s.select(shelf, item, window, cx);
            s.match_selected(window, cx);
        });
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| s.match_to(hit, window, cx));
        cx.run_until_parked();
    };
    choose(cx, works[0], 1);
    assert_eq!(
        title_of(&store, works[1]),
        "Coastline Legacy S01E02 · And again"
    );
    shell.update_in(cx, |s, window, cx| {
        let (shelf, item) = s.find(works[0].0 as u64).unwrap();
        s.select(shelf, item, window, cx);
        s.correct_selected(window, cx);
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("It is matched to “Coastline Legacy”, S1 E1."));
    choose(cx, works[0], 0);
    assert_eq!(title_of(&store, works[1]), "Coastline S01E02 · Tide");
    assert_eq!(title_of(&store, works[2]), "Coastline S01E03 · Ebb");
}

/// An episode put right by hand stays what it is when another file of the
/// show is matched again.
#[gpui::test]
fn a_corrected_episode_stays(cx: &mut TestAppContext) {
    let (store, works) = season_of_files();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    fake_tmdb(&shell, cx);
    for (work, number) in [(works[1], "s1 e3"), (works[0], "s1 e1")] {
        shell.update_in(cx, |s, window, cx| {
            s.run_command(Command::Match(work.0 as u64), window, cx)
        });
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| {
            s.import.matching.number.focus.focus(window, cx)
        });
        cx.simulate_keystrokes("ctrl-a backspace");
        cx.simulate_input(number);
        cx.run_until_parked();
        click(cx, "match-0");
        cx.run_until_parked();
        assert_eq!(title_of(&store, works[1]), "Coastline S01E03 · Ebb");
    }
}

/// A series is matched to an episode of it: without a number, or with one
/// TMDB does not list, nothing changes and the page says why.
#[gpui::test]
fn an_episode_needs_a_number_the_series_has(cx: &mut TestAppContext) {
    let (store, works) = season_of_files();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    fake_tmdb(&shell, cx);
    let card = works[3].0 as u64;
    shell.update_in(cx, |s, window, cx| {
        s.run_command(Command::Match(card), window, cx)
    });
    cx.run_until_parked();
    let status = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.import.matching.status.to_string())
    };
    click(cx, "match-0");
    cx.run_until_parked();
    assert_eq!(status(cx), "TMDB lists no S1 E9 of “Coastline”");
    shell.update_in(cx, |s, window, cx| {
        s.import.matching.number.focus.focus(window, cx)
    });
    cx.simulate_keystrokes("ctrl-a backspace");
    click(cx, "match-0");
    assert_eq!(status(cx), "Say which episode it is, such as S1 E2");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Import));
    assert_eq!(title_of(&store, works[3]), "Coastline S01E09 720p");
    // The number typed is the one it is matched to.
    cx.simulate_input("s1 e3");
    cx.run_until_parked();
    click(cx, "match-0");
    cx.run_until_parked();
    assert_eq!(title_of(&store, works[3]), "Coastline S01E03 · Ebb");
}

/// Without a TMDB token the page says what is missing, and a search that
/// finds nothing says so.
#[gpui::test]
fn a_match_that_is_not_found_says_why(cx: &mut TestAppContext) {
    let (store, works) = season_of_files();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let card = works[4].0 as u64;
    shell.update_in(cx, |s, window, cx| {
        s.run_command(Command::Match(card), window, cx)
    });
    cx.run_until_parked();
    let status = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.import.matching.status.to_string())
    };
    assert!(status(cx).starts_with("Matching needs a TMDB read access token"));
    fake_tmdb(&shell, cx);
    click(cx, "search-match");
    cx.run_until_parked();
    assert_eq!(status(cx), "TMDB knows no film or series by that name");
}

/// Files of one show just added say how to bring them together.
#[gpui::test]
fn episodes_just_added_say_how_to_match_them(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let folder = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = (1..=2)
        .map(|n| {
            let path = folder.path().join(format!("Coastline.S01E0{n}.mkv"));
            std::fs::write(&path, b"video").unwrap();
            path
        })
        .collect();
    shell.update_in(cx, |s, window, cx| s.add_files(paths, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(
            s.notice.contains("They are episodes of “Coastline”"),
            "{}",
            s.notice
        )
    });
}
