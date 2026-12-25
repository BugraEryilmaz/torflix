//! The page about the viewer's taste, and suggestions from a catalog of
//! series: questions, titles of a history that are unclear, two lists
//! compared blindly, and why each suggestion is there.

use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::ProfileId;
use torflix_core::catalog::TitleKind;
use torflix_core::settings::Format;
use torflix_recommend::{Index, IndexAbout, Show};
use torflix_store::{POPULAR, Store, TitleRef, Vote, What};

use super::journey::{ada_store, series};
use super::{a11y, open_store};
use crate::platform::paths::Paths;
use crate::recommend;
use crate::ui::home::{Page, Shell};
use crate::ui::knowing::View;
use crate::ui::settings::Category;
use crate::ui::taste::Import;

const OBSCURE: u64 = 99_999;

/// Ninety made-up series about three things, and one that hardly anyone
/// looked at.
fn catalog() -> Vec<u8> {
    let mut shows = Vec::new();
    let mut vectors = Vec::new();
    for (group, (genre, term)) in [
        ("Fantasy", "time-travel"),
        ("Comedy", "workplace"),
        ("Western", "frontier"),
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..30 {
            let id = (group * 100 + i) as u32;
            shows.push(Show {
                maze: 1 + id,
                tmdb: Some(10_000 + u64::from(id)),
                name: format!("{genre} {i}"),
                premiered: Some(format!("{}-03-01", 1990 + i)),
                genres: vec![genre.into()],
                traits: vec![term.into()],
                form: "Scripted".into(),
                language: "en".into(),
                rating: Some(7.5),
                fame: 95 - i as u8,
                ..Show::default()
            });
            let mut vector = vec![0.1 * (i % 3) as f32; 4];
            vector[group] = 1.;
            vectors.push(vector);
        }
    }
    shows.push(Show {
        maze: 999,
        tmdb: Some(OBSCURE),
        name: "The Hollow Clock".into(),
        premiered: Some("1994-01-01".into()),
        genres: vec!["Fantasy".into()],
        traits: vec!["time-travel".into()],
        form: "Scripted".into(),
        language: "en".into(),
        rating: Some(7.6),
        fame: 2,
        ..Show::default()
    });
    vectors.push(vec![1., 0., 0., 0.]);
    let about = IndexAbout {
        dims: 4,
        fresh: "2026-12-22".into(),
        ..IndexAbout::default()
    };
    Index::pack(about, &shows, &vectors).unwrap()
}

/// Scratch data for one test, with the made-up catalog in use.
fn with_catalog(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("torflix-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let paths = Paths::under(&folder);
    let catalog_folder = recommend::catalog_folder(&paths.data);
    torflix_catalog::Folder::write(&catalog_folder.index(1), &catalog()).unwrap();
    catalog_folder.activate(1).unwrap();
    shell.update(cx, |s, _| s.paths = paths);
    folder
}

fn watched_whole(store: &Store, ada: ProfileId, id: u64, name: &str) {
    let mark = torflix_store::Mark {
        key: (TitleKind::Series, id),
        episode: None,
        what: What::Rating,
        value: 9,
        at_ms: torflix_store::now_ms(),
        name: Some(name.into()),
        year: None,
    };
    store.run_blocking(move |r| r.set_mark(ada, &mark)).unwrap();
}

fn remake(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| s.refresh_suggestions(window, cx));
    cx.run_until_parked();
}

fn on_shelves(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<(TitleKind, u64)> {
    shell.read_with(cx, |s, _| {
        let works = s.shelves.iter().flat_map(|x| x.works.iter());
        let some = works.filter(|w| w.suggestion);
        some.filter_map(|w| Some(w.open.as_ref()?.title.key()))
            .collect()
    })
}

/// The whole way of a series that no model and no list of popular titles
/// knows: it reaches Home for a viewer it suits, says why, opens as itself,
/// and stands there and opens again without a connection.
#[gpui::test]
fn an_obscure_series_reaches_the_viewer_it_suits(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = with_catalog(&shell, cx, "obscure");
    watched_whole(&store, ada, 10_000, "Fantasy 0");
    watched_whole(&store, ada, 10_004, "Fantasy 4");
    remake(&shell, cx);
    let key = (TitleKind::Series, OBSCURE);
    assert!(on_shelves(&shell, cx).contains(&key));
    let place = |s: &Shell| {
        let mut all = s.shelves.iter().enumerate();
        all.find_map(|(shelf, x)| {
            let at = x.works.iter().position(|w| {
                w.suggestion && w.open.as_ref().is_some_and(|o| o.title.key() == key)
            })?;
            Some((shelf, at))
        })
        .expect("it is on Home")
    };
    shell.update_in(cx, |s, window, cx| {
        let (shelf, at) = place(s);
        s.select(shelf, at, window, cx);
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("The Hollow Clock"), "{tree}");
    let why = store
        .run_blocking(move |r| {
            let mut found = Vec::new();
            for (shelf, _) in recommend::SHELVES {
                found.extend(r.picks(ada, shelf)?.into_iter().filter(|p| p.key == key));
            }
            Ok(found)
        })
        .unwrap();
    let times = on_shelves(&shell, cx).iter().filter(|k| **k == key).count();
    assert_eq!(times, 1, "on one shelf only");
    let line = why[0].because.line.as_deref();
    assert_eq!(line, Some("The time travel of Fantasy 0"));

    // Opened, it is looked up by its own number.
    shell.update_in(cx, |s, _, _| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.discover.mute_sources = true;
    });
    cx.simulate_keystrokes("t");
    cx.run_until_parked();
    let status = shell.read_with(cx, |s, _| s.discover.status.to_string());
    assert!(status.contains("Opening “The Hollow Clock”"), "{status}");
    // What the look-up saves; from here on nothing needs the network.
    store
        .run_blocking(|r| {
            r.save_catalog(&series("The Hollow Clock", &OBSCURE.to_string()), &[])?;
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, _, _| {
        let _ = s.credentials.delete(crate::ui::settings::TMDB);
    });
    let opened = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let (shelf, at) = place(s);
            s.select(shelf, at, window, cx);
        });
        cx.simulate_keystrokes("t");
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert_eq!(s.page, Page::Title, "{}", s.notice);
            let title = &s.discover.title.as_ref().unwrap().catalog.title;
            TitleRef::of_catalog(title).unwrap().key()
        })
    };
    assert_eq!(opened(&shell, cx), key);
    // Home read again without a connection.
    shell.update_in(cx, |s, window, cx| {
        s.show_home(window, cx);
        s.refresh(None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(opened(&shell, cx), key);
    let _ = std::fs::remove_dir_all(folder);
}

/// Series only: no film on any shelf, and none to make room for. The choice
/// is in Settings, which also says what suggestions are made with.
#[gpui::test]
fn series_only_keeps_films_off_every_shelf(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(|r| {
            let film = |id: u64| TitleRef {
                kind: TitleKind::Movie,
                tmdb_id: id,
                name: format!("Film {id}"),
                year: Some(2020),
                overview: String::new(),
                poster: None,
                genres: vec!["Drama".into()],
            };
            r.save_suggestions(POPULAR, &(1..20).map(film).collect::<Vec<_>>())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = with_catalog(&shell, cx, "formats");
    watched_whole(&store, ada, 10_000, "Fantasy 0");
    remake(&shell, cx);
    let has =
        |cx: &mut VisualTestContext, kind| on_shelves(&shell, cx).iter().any(|(k, _)| *k == kind);
    assert!(has(cx, TitleKind::Movie) && has(cx, TitleKind::Series));
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(Category::Recommendations, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    for said in [
        "The series catalog and TMDB's lists",
        "91 series, as of 2026-12-22",
        "Series only",
        "Bring it up to date…",
        "TVmaze",
    ] {
        assert!(tree.contains(said), "{said}: {tree}");
    }
    for (format, films, shows) in [
        (Format::Series, false, true),
        (Format::Movies, true, false),
        (Format::Mixed, true, true),
    ] {
        shell.update_in(cx, |s, window, cx| {
            s.change_profile(|p| p.format = format, window, cx);
            s.refresh_suggestions(window, cx);
        });
        cx.run_until_parked();
        let now = (has(cx, TitleKind::Movie), has(cx, TitleKind::Series));
        assert_eq!(now, (films, shows), "{format:?}");
    }
    let _ = std::fs::remove_dir_all(folder);
}

type Said = (u64, What, u32);

fn said(store: &Store, ada: ProfileId) -> Vec<Said> {
    let marks = store.run_blocking(move |r| r.marks(ada)).unwrap();
    let mut said: Vec<Said> = marks.iter().map(|m| (m.key.1, m.what, m.value)).collect();
    said.sort_by_key(|m| m.0);
    said
}

/// The questions: keys answer, not seen saves nothing, the last answer can
/// be taken back, a rating given before stays, and Home follows once the
/// page is left.
#[gpui::test]
fn a_few_answers_are_kept_and_count(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = with_catalog(&shell, cx, "answers");
    shell.update_in(cx, |s, window, cx| s.show_knowing(View::Ask, window, cx));
    cx.run_until_parked();
    let asked = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.knowing.asked().expect("a question").key.1)
    };
    let tree = a11y(cx);
    assert!(tree.contains("Do you have a history on Netflix"), "{tree}");
    let first = asked(cx);
    cx.simulate_keystrokes("4");
    let second = asked(cx);
    assert_ne!(first, second);
    cx.simulate_keystrokes("0");
    let third = asked(cx);
    cx.simulate_keystrokes("1");
    cx.run_until_parked();
    let both = |a: Said, b: Said| {
        let mut both = vec![a, b];
        both.sort_by_key(|m| m.0);
        both
    };
    let (loved, disliked) = ((first, What::Opinion, 4), (third, What::Opinion, 1));
    assert_eq!(said(&store, ada), both(loved, disliked));
    assert!(a11y(cx).contains("2 answered. About 23 more would help"));
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert_eq!(said(&store, ada), [loved]);
    assert_eq!(asked(cx), third, "asked again");
    // Another answer about the first one, taken back, leaves what was said.
    shell.update(cx, |s, cx| {
        let again = s.knowing.said[0].asked.clone();
        s.knowing.ask_again(again);
        cx.notify();
    });
    for answer in ["1", "0"] {
        cx.simulate_keystrokes(answer);
        cx.run_until_parked();
        assert_ne!(said(&store, ada), [loved]);
        cx.simulate_keystrokes("backspace");
        cx.run_until_parked();
        assert_eq!(said(&store, ada), [loved]);
        shell.read_with(cx, |s, _| {
            assert_eq!(s.knowing.said.last().unwrap().asked.key.1, first)
        });
    }

    // A series of the catalog, found by name and rated before.
    watched_whole(&store, ada, 10_000, "Fantasy 0");
    shell.update_in(cx, |s, window, cx| {
        s.load_marks(cx);
        s.knowing.query.focus.focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("fantasy 0");
    cx.run_until_parked();
    let hit = cx.debug_bounds("knowing-hit-0").expect("a result");
    cx.simulate_click(hit.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(a11y(cx).contains("You rated it 9 of 10, which stays"));
    cx.simulate_keystrokes("2");
    cx.run_until_parked();
    let marks = said(&store, ada);
    assert!(marks.contains(&(10_000, What::Rating, 9)), "{marks:?}");
    assert!(
        on_shelves(&shell, cx).is_empty(),
        "not before the page is left"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_ne!(s.page, Page::Knowing));
    assert!(!on_shelves(&shell, cx).is_empty());

    // Everything said can be saved to a file, and forgotten.
    let file = folder.join("taste.json");
    shell.update_in(cx, |s, _, cx| s.export_taste_to(ada, file.clone(), cx));
    cx.run_until_parked();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["said"].as_array().unwrap().len(), marks.len());
    // Not while a history is brought in, which would be saved after.
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.taste.import = Import::Asking(1, 2);
        s.forget_taste(window, cx);
        s.settings_page.taste.import = Import::None;
    });
    cx.run_until_parked();
    assert_eq!(said(&store, ada), marks);
    shell.update_in(cx, |s, window, cx| s.forget_taste(window, cx));
    cx.run_until_parked();
    assert!(said(&store, ada).is_empty());
    let _ = std::fs::remove_dir_all(folder);
}

/// A Netflix list: what is clear is saved at once, and what could be one of
/// several waits for the viewer. The same file again changes nothing.
#[gpui::test]
fn unclear_titles_of_a_history_wait_for_the_viewer(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = with_catalog(&shell, cx, "netflix");
    // Two series of one name.
    let show = |tmdb, name: &str, premiered: &str, fame| Show {
        tmdb: Some(tmdb),
        name: name.into(),
        premiered: Some(premiered.into()),
        fame,
        ..Show::default()
    };
    let shows = [
        show(1, "The Bridge", "2013-07-10", 60),
        show(2, "The Bridge", "2011-09-21", 90),
        show(3, "Coastline", "2019-01-01", 10),
    ];
    let none = [vec![], vec![], vec![]];
    let index = Index::pack(IndexAbout::default(), &shows, &none).unwrap();
    let catalog = shell.read_with(cx, |s, _| recommend::catalog_folder(&s.paths.data));
    torflix_catalog::Folder::write(&catalog.index(1), &index).unwrap();
    let file = folder.join("NetflixViewingHistory.csv");
    std::fs::write(
        &file,
        "Title,Date\n\
         \"The Bridge: Season 1: Episode 1\",12/31/23\n\
         \"The Bridge: Season 1: Episode 2\",12/30/23\n\
         \"Coastline: Season 1: Low Tide\",12/29/23\n",
    )
    .unwrap();
    let bring = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.show_settings_at(Category::Recommendations, window, cx);
            s.bring_in(vec![file.clone()], window, cx)
        });
        cx.run_until_parked();
    };
    bring(cx);
    assert_eq!(said(&store, ada), [(3, What::Seen, 1)]);
    let tree = a11y(cx);
    assert!(tree.contains("1 title may be one of several"), "{tree}");
    let check = cx.debug_bounds("check-unclear").expect("the way on");
    let check = check.center();
    shell.update_in(cx, |s, window, cx| {
        s.show_knowing(View::Unclear, window, cx)
    });
    let _ = check;
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("The Bridge (2011), series"), "{tree}");
    // The American one, which is not the first guess.
    shell.update(cx, |s, _| {
        s.knowing.found.as_mut().unwrap().1.unsure[0].chosen = Some(1)
    });
    shell.update_in(cx, |s, window, cx| s.settle_import(window, cx));
    cx.run_until_parked();
    let marks = [(1, What::Seen, 2), (3, What::Seen, 1)];
    assert_eq!(said(&store, ada), marks);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Settings));
    bring(cx);
    assert_eq!(said(&store, ada), marks);
    let _ = std::fs::remove_dir_all(folder);
}

/// Two lists side by side do not say how they were made before the vote,
/// and the vote changes nothing that is suggested. The other side of the
/// page says how each suggestion came to be.
#[gpui::test]
fn lists_are_compared_blindly(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(|r| {
            let listed = |id: u64| TitleRef {
                kind: TitleKind::Series,
                tmdb_id: id,
                name: format!("Listed {id}"),
                year: Some(2020),
                overview: String::new(),
                poster: None,
                genres: vec!["Drama".into()],
            };
            r.save_suggestions(POPULAR, &(50..70).map(listed).collect::<Vec<_>>())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = with_catalog(&shell, cx, "compare");
    watched_whole(&store, ada, 10_000, "Fantasy 0");
    remake(&shell, cx);
    let before = said(&store, ada);
    let picks = move |r: &torflix_store::Repo| r.picks(ada, recommend::FOR_YOU);
    let shelf = store.run_blocking(picks).unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.show_knowing(View::Compare, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("The first list: "), "{tree}");
    let ways = [recommend::way(false, true), recommend::way(false, false)];
    assert!(
        ways.iter().all(|way| !tree.contains(way)),
        "it gives them away: {tree}"
    );
    let (left, right) = shell.read_with(cx, |s, _| {
        let (left, right, vote) = s.knowing.pair.clone().unwrap();
        assert_eq!(vote, None);
        (left, right)
    });
    assert!(left.titles.iter().all(|t| !right.titles.contains(t)));
    cx.simulate_keystrokes("1");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(ways.iter().all(|way| tree.contains(way)), "{tree}");
    cx.simulate_keystrokes("2");
    cx.run_until_parked();
    let votes = store.run_blocking(move |r| r.comparisons(ada)).unwrap();
    assert_eq!(votes.len(), 1, "one vote each");
    assert_eq!((votes[0].vote, &votes[0].left), (Vote::Left, &left));
    assert_eq!(said(&store, ada), before);
    remake(&shell, cx);
    assert_eq!(store.run_blocking(picks).unwrap(), shelf);

    // The catalog has no films: with it and without it is one way for them.
    let format = |cx: &mut VisualTestContext, format| {
        shell.update_in(cx, |s, window, cx| {
            s.change_profile(|p| p.format = format, window, cx);
            s.next_pair(window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| s.knowing.pair.is_some())
    };
    assert!(!format(cx, Format::Movies));
    assert!(format(cx, Format::Mixed));

    shell.update_in(cx, |s, window, cx| s.show_knowing(View::Inside, window, cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Found by "), "{tree}");
    assert!(
        tree.contains("Never suggested: 1 of your history"),
        "{tree}"
    );
    let _ = std::fs::remove_dir_all(folder);
}

/// Suggestions in sight on Home are noted once a day, and one that was
/// opened is not held against.
#[gpui::test]
fn what_stood_in_sight_is_noted_until_it_is_opened(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let folder = with_catalog(&shell, cx, "shown");
    watched_whole(&store, ada, 10_000, "Fantasy 0");
    remake(&shell, cx);
    let tomorrow = torflix_store::now_ms() + 86_400_000;
    let shown = || {
        store
            .run_blocking(move |r| r.exposures(ada, tomorrow))
            .unwrap()
    };
    assert!(shown().is_empty());
    for _ in 0..2 {
        shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
        cx.run_until_parked();
        shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
        cx.run_until_parked();
    }
    let noted = shown();
    assert!(
        !noted.is_empty() && noted.values().all(|days| *days == 1),
        "{noted:?}"
    );
    assert!(
        noted.len() < on_shelves(&shell, cx).len(),
        "only what was in sight"
    );
    let key = *noted.keys().next().unwrap();
    let id = store
        .run_blocking(move |r| r.save_catalog(&series("Opened", &key.1.to_string()), &[]))
        .unwrap();
    shell.update_in(cx, |s, window, cx| {
        let saved = s
            .store
            .run_blocking(move |r| r.catalog(id))
            .unwrap()
            .unwrap();
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    assert!(!shown().contains_key(&key));
    let _ = std::fs::remove_dir_all(folder);
}
