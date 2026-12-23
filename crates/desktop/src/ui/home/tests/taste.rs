//! What the viewer says of titles, and the suggestions made from it: the
//! rating menu, titles stopped and seen elsewhere, the model file chosen in
//! Settings, and histories brought in from other services.

use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_core::ProfileId;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::watch::End;
use torflix_store::{POPULAR, Store, TitleRef, What, now_ms, seed_name};

use super::journey::{ada_store, end, episode, fake_player, play_work, series, two_episodes};
use super::{a11y, open_store, play_through};
use crate::platform::paths::Paths;
use crate::recommend;
use crate::ui::home::{Page, Shell};
use crate::ui::settings::Category;
use crate::ui::taste::{Import, Rated, TurnDown};

/// A made-up model of 40 movies and 20 series, with random numbers.
const TINY: &[u8] = include_bytes!("../../../../../recommend/tests/tiny/model.safetensors");

fn suggested(kind: TitleKind, tmdb_id: u64, name: &str) -> TitleRef {
    TitleRef {
        kind,
        tmdb_id,
        name: name.into(),
        year: Some(2021),
        overview: String::new(),
        poster: None,
        genres: vec!["Drama".into()],
    }
}

fn shelf(shell: &Entity<Shell>, cx: &mut VisualTestContext, title: &str) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().find(|x| x.title == title);
        shelf.map_or(Vec::new(), |x| {
            x.works.iter().map(|w| w.title.to_string()).collect()
        })
    })
}

fn labels(shell: &Entity<Shell>, cx: &mut VisualTestContext, title: &str) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().find(|x| x.title == title);
        shelf.map_or(Vec::new(), |x| {
            x.works.iter().map(|w| w.label().to_string()).collect()
        })
    })
}

fn choose(shell: &Entity<Shell>, cx: &mut VisualTestContext, shelf: &str, title: &str) {
    shell.update_in(cx, |s, window, cx| {
        let at = s.shelves.iter().position(|x| x.title == shelf).unwrap();
        let works = &s.shelves[at].works;
        let item = works.iter().position(|w| w.title.as_ref() == title);
        s.select(at, item.unwrap(), window, cx)
    });
    cx.run_until_parked();
}

fn first_of_the_library(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        let at = s.shelves.iter().position(|x| x.title == "Library").unwrap();
        s.select(at, 0, window, cx)
    });
    cx.run_until_parked();
}

fn notice(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.notice.to_string())
}

/// Choose the item of the open menu that says `label`.
fn pick(shell: &Entity<Shell>, cx: &mut VisualTestContext, label: &str) {
    shell.update_in(cx, |s, window, cx| {
        let menu = s.menu.as_ref().expect("an open menu");
        let item = menu.items.iter().find(|i| i.label == label);
        let command = item.unwrap_or_else(|| panic!("no “{label}”")).command;
        s.run_command(command, window, cx);
    });
    cx.run_until_parked();
}

type Said = (TitleKind, u64, Option<(u32, u32)>, What, u32);

/// The marks that stand.
fn said(store: &Store, profile: ProfileId) -> Vec<Said> {
    let marks = store.run_blocking(move |r| r.marks(profile)).unwrap();
    let mut said: Vec<Said> = marks
        .into_iter()
        .filter(|m| m.value > 0)
        .map(|m| (m.key.0, m.key.1, m.episode, m.what, m.value))
        .collect();
    said.sort_by_key(|m| (m.1, m.2));
    said
}

/// A folder for one test's own data, with the shell reading from it.
fn own_folder(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("torflix-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let paths = Paths::under(&folder);
    std::fs::create_dir_all(&paths.data).unwrap();
    shell.update(cx, |s, _| s.paths = paths);
    folder
}

/// Three titles suggested because they are popular.
fn popular_store() -> (Store, ProfileId) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            r.save_suggestions(
                POPULAR,
                &[
                    suggested(TitleKind::Movie, 1, "Wing It"),
                    suggested(TitleKind::Movie, 2, "Charge"),
                    suggested(TitleKind::Series, 3, "Spring"),
                ],
            )?;
            r.save_suggestions(
                &seed_name((TitleKind::Movie, 1)),
                &[suggested(TitleKind::Movie, 4, "Wing It Again")],
            )
        })
        .unwrap();
    (store, ada)
}

/// Y opens the ratings on a card, a digit chooses one, and what is
/// suggested follows at once: the title itself leaves, and what goes with
/// it comes.
#[gpui::test]
fn a_rating_from_a_card_changes_what_is_suggested(cx: &mut TestAppContext) {
    let (store, ada) = popular_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    assert_eq!(shelf(&shell, cx, "Recommended").len(), 3);
    choose(&shell, cx, "Recommended", "Wing It");
    cx.simulate_keystrokes("y");
    let tree = a11y(cx);
    assert!(tree.contains("10 · Masterpiece"), "{tree}");
    assert!(tree.contains("I have seen it"), "{tree}");
    assert!(!tree.contains("Remove the rating"), "{tree}");
    cx.simulate_keystrokes("9");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.menu.is_none()));
    assert_eq!(notice(&shell, cx), "Rated “Wing It” 9 of 10");
    let movie = TitleKind::Movie;
    assert_eq!(said(&store, ada), [(movie, 1, None, What::Rating, 9)]);
    let now = labels(&shell, cx, "Recommended");
    assert!(
        now[0].contains("Wing It Again") && now[0].contains("Like Wing It"),
        "{now:?}"
    );
    assert_eq!(now.len(), 3, "it is not suggested itself: {now:?}");
}

/// A hidden title can be had back long after: the menu that rates it says so.
#[gpui::test]
fn a_hidden_title_is_brought_back_from_its_menu(cx: &mut TestAppContext) {
    let (store, _) = popular_store();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let title = suggested(TitleKind::Movie, 1, "Wing It");
    let has = |cx: &mut VisualTestContext| {
        shelf(&shell, cx, "Recommended").contains(&"Wing It".to_owned())
    };
    assert!(has(cx));
    shell.update_in(cx, |s, window, cx| {
        s.say(title.clone(), TurnDown::Hide, true, window, cx)
    });
    cx.run_until_parked();
    assert!(!has(cx));
    shell.update_in(cx, |s, window, cx| {
        let of = Rated {
            title,
            episode: None,
        };
        s.rate(of, gpui::Point::default(), window, cx)
    });
    pick(&shell, cx, "Suggest it again");
    assert!(has(cx));
}

/// The menu of a card leads to the ratings, in the same place, and says the
/// one given. Zero is ten.
#[gpui::test]
fn the_card_menu_leads_to_the_ratings(cx: &mut TestAppContext) {
    let (store, _, _) = two_episodes();
    let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    first_of_the_library(&shell, cx);
    cx.simulate_keystrokes("shift-f10");
    let place = shell.read_with(cx, |s, _| s.menu.as_ref().unwrap().position);
    pick(&shell, cx, "Rate…");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.menu.as_ref().expect("the ratings").position, place);
    });
    cx.simulate_keystrokes("0");
    cx.run_until_parked();
    let ten = (TitleKind::Series, 100, None, What::Rating, 10);
    assert_eq!(said(&store, ada), [ten]);
    cx.simulate_keystrokes("shift-f10");
    pick(&shell, cx, "Rated 10 of 10…");
    shell.read_with(cx, |s, _| {
        let menu = s.menu.as_ref().unwrap();
        assert!(menu.items[menu.selected].label.ends_with("✓"));
    });
    pick(&shell, cx, "Remove the rating");
    assert!(said(&store, ada).is_empty());
}

/// A series and its episodes are rated on its page, which shows both.
#[gpui::test]
fn a_page_rates_the_series_and_its_episodes(cx: &mut TestAppContext) {
    let (store, _, _) = two_episodes();
    let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    first_of_the_library(&shell, cx);
    cx.simulate_keystrokes("t");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    assert!(a11y(cx).contains("Rate it, or say you have seen or stopped it"));
    cx.simulate_keystrokes("y");
    cx.simulate_keystrokes("7");
    cx.run_until_parked();
    assert!(a11y(cx).contains("Your rating: 7 of 10. Change it"));
    shell.update_in(cx, |s, window, cx| {
        s.rate_episode(1, gpui::Point::default(), window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(!tree.contains("I stopped watching it"), "{tree}");
    cx.simulate_keystrokes("4");
    cx.run_until_parked();
    assert_eq!(notice(&shell, cx), "Rated “Coastline S1 E2” 4 of 10");
    assert!(a11y(cx).contains("You rated it 4 of 10"));
    let show = TitleKind::Series;
    assert_eq!(
        said(&store, ada),
        [
            (show, 100, None, What::Rating, 7),
            (show, 100, Some((1, 2)), What::Rating, 4)
        ]
    );
}

/// A series the viewer stopped leaves Home and is no longer followed. Taken
/// back, it returns to Up Next.
#[gpui::test]
fn a_stopped_series_leaves_home(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let id = store
        .run_blocking(move |r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            r.follow(ada, id)?;
            r.mark_episodes(ada, id, &[(1, 1)], true)?;
            Ok(id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    assert_eq!(shelf(&shell, cx, "Up Next"), ["Coastline"]);
    choose(&shell, cx, "Up Next", "Coastline");
    cx.simulate_keystrokes("y");
    pick(&shell, cx, "I stopped watching it");
    assert!(shelf(&shell, cx, "Up Next").is_empty());
    let followed = store.run_blocking(move |r| r.follows(ada)).unwrap();
    assert!(followed.is_empty());
    assert!(
        notice(&shell, cx).contains("is not followed"),
        "{}",
        notice(&shell, cx)
    );
    // From its page, it is taken back.
    shell.update_in(cx, |s, window, cx| {
        let saved = s
            .store
            .run_blocking(move |r| r.catalog(id))
            .unwrap()
            .unwrap();
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("y");
    pick(&shell, cx, "I am still watching it");
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    assert_eq!(shelf(&shell, cx, "Up Next"), ["Coastline"]);

    // Watching it again takes it back too, in the menu as on Home.
    choose(&shell, cx, "Up Next", "Coastline");
    cx.simulate_keystrokes("y");
    pick(&shell, cx, "I stopped watching it");
    shell.read_with(cx, |s, _| assert_eq!(s.marks.stopped.len(), 1));
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .run_blocking(move |r| r.mark_episodes(ada, id, &[(1, 2)], true))
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.marks.stopped.is_empty()));
}

/// After the last episode Home asks how the series was, and Y answers. With
/// another episode to go it does not.
#[gpui::test]
fn the_end_of_a_series_asks_for_a_rating(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    assert!(!notice(&shell, cx).contains("Press Y"));
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    play_work(&shell, cx, second);
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    assert_eq!(
        notice(&shell, cx),
        "How is “Coastline”? Press Y to rate it."
    );
    cx.simulate_keystrokes("y");
    cx.simulate_keystrokes("8");
    cx.run_until_parked();
    let eight = (TitleKind::Series, 100, None, What::Rating, 8);
    assert_eq!(said(&store, ada), [eight]);
}

/// Settings takes a model file, keeps its own copy, and Home shows what the
/// model makes of the whole history. A damaged file changes nothing, and
/// the model can be put away again.
#[gpui::test]
fn a_chosen_model_makes_the_suggestions(cx: &mut TestAppContext) {
    let (store, ada) = popular_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = own_folder(&shell, cx, "model");
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.category = Category::Recommendations;
        s.show_settings(window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("TMDB's lists of related titles"), "{tree}");
    assert!(tree.contains("0 titles in all"), "{tree}");

    let take = |cx: &mut VisualTestContext, name: &str, bytes: &[u8]| {
        let file = folder.join(name);
        std::fs::write(&file, bytes).unwrap();
        shell.update_in(cx, |s, window, cx| s.use_model(file, window, cx));
        cx.run_until_parked();
    };
    take(cx, "damaged.safetensors", &TINY[..TINY.len() / 2]);
    assert_eq!(notice(&shell, cx), "That file cannot be used.");
    assert!(a11y(cx).contains("Details"), "why is a press away");
    let kept = shell.read_with(cx, |s, _| recommend::model_file(&s.paths.data));
    assert!(!kept.exists());

    take(cx, "tiny.safetensors", TINY);
    assert_eq!(notice(&shell, cx), "Suggestions now come from the model");
    let tree = a11y(cx);
    assert!(tree.contains("knows 40 movies and 20 series"), "{tree}");
    assert_eq!(std::fs::read(&kept).unwrap(), TINY);
    // Nothing was watched yet: it starts from what is popular.
    let first = store
        .run_blocking(move |r| r.picks(ada, recommend::FOR_YOU))
        .unwrap();
    assert!(!first.is_empty());
    assert_eq!(first[0].because.note.as_deref(), Some("Popular now"));

    // Three titles of it are rated, and each speaks.
    store
        .run_blocking(move |r| {
            for (kind, id, value) in [
                (TitleKind::Movie, 103, 9),
                (TitleKind::Movie, 108, 8),
                (TitleKind::Series, 541, 10),
            ] {
                r.set_mark(
                    ada,
                    &torflix_store::Mark {
                        key: (kind, id),
                        episode: None,
                        what: What::Rating,
                        value,
                        at_ms: now_ms(),
                        name: None,
                        year: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh_suggestions(window, cx));
    cx.run_until_parked();
    let after = store
        .run_blocking(move |r| r.picks(ada, recommend::FOR_YOU))
        .unwrap();
    let mut names = after.iter().flat_map(|p| &p.because.names).peekable();
    assert!(names.peek().is_some());
    // The marks came without names, as from another device: the model has them.
    assert!(names.all(|name| !name.is_empty()));
    assert!(after.iter().all(|p| !matches!(p.key.1, 103 | 108 | 541)));
    let order = |picks: &[torflix_store::Picked]| picks.iter().map(|p| p.key).collect::<Vec<_>>();
    assert_ne!(order(&first), order(&after));

    // Put away, TMDB's lists are back.
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    let button = cx.debug_bounds("remove-model").expect("Stop using it");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!kept.exists());
    assert!(
        folder.join("tiny.safetensors").exists(),
        "the chosen file stays"
    );
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    assert!(shelf(&shell, cx, "Recommended").contains(&"Spring".to_owned()));
    let _ = std::fs::remove_dir_all(folder);
}

/// What was made for the other shelves is on Home, by the name the model
/// knows until TMDB has told more, and a title's page says why it is there.
#[gpui::test]
fn new_releases_have_a_shelf_and_say_why(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let picked = |id: u64, name: &str| torflix_store::Picked {
        key: (TitleKind::Series, id),
        name: name.into(),
        year: Some(2020),
        because: torflix_store::Because {
            names: vec!["Harbour".into(), "Night Train".into()],
            speak: 7,
            note: None,
            ..Default::default()
        },
    };
    let coastline = store
        .run_blocking(move |r| {
            let id = r.save_catalog(&series("Coastline", "100"), &[])?;
            r.save_card(&torflix_store::Card {
                title: suggested(TitleKind::Series, 100, "Coastline"),
                makers: Vec::new(),
                cast: Vec::new(),
                language: "en".into(),
                released: None,
            })?;
            Ok(id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    store
        .run_blocking(move |r| {
            r.save_picks(
                ada,
                recommend::NEW,
                &[picked(100, "Coastline"), picked(200, "Unseen")],
            )?;
            // One held back for this shelf is on the other already.
            r.save_picks(ada, recommend::LESSER_KNOWN, &[picked(200, "Unseen")])
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    let new = labels(&shell, cx, "New for You");
    assert_eq!(new.len(), 2, "{new:?}");
    assert!(shelf(&shell, cx, "Lesser Known").is_empty());
    let like = "Like Harbour, Night Train and 5 more";
    assert!(new.iter().all(|x| x.contains(like)), "{new:?}");
    shell.update_in(cx, |s, window, cx| {
        let saved = s.store.run_blocking(move |r| r.catalog(coastline));
        s.show_title(saved.unwrap().unwrap(), None, false, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Suggested for you: like Harbour, Night Train and 5 more"),
        "{tree}"
    );
    assert!(cx.debug_bounds("title-why").is_some());
}

/// A model that got damaged where Torflix keeps it does not hold back what
/// TMDB's lists have to say.
#[gpui::test]
fn a_damaged_model_leaves_the_lists_to_speak(cx: &mut TestAppContext) {
    let (store, _) = popular_store();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let folder = own_folder(&shell, cx, "damaged");
    let kept = shell.read_with(cx, |s, _| recommend::model_file(&s.paths.data));
    std::fs::write(&kept, &TINY[..TINY.len() / 2]).unwrap();
    let suggest = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.refresh_suggestions(window, cx));
        cx.run_until_parked();
    };
    suggest(cx);
    assert!(shell.read_with(cx, |s, _| s.taste.failed.is_some()));
    assert!(shelf(&shell, cx, "Recommended").contains(&"Spring".to_owned()));
    // A later answer from TMDB is put to use.
    store
        .run_blocking(|r| {
            r.save_suggestions(POPULAR, &[suggested(TitleKind::Movie, 5, "Harvest")])?;
            // The clock may not have moved since the first ones.
            r.save_suggestions("popular-later", &[])
        })
        .unwrap();
    suggest(cx);
    assert_eq!(shelf(&shell, cx, "Recommended"), ["Harvest"]);
    let _ = std::fs::remove_dir_all(folder);
}

/// Every title of a history is asked about in the end, however long it is,
/// and none of them twice.
#[test]
fn a_long_history_is_asked_about_to_its_end() {
    let (store, ada) = ada_store(false);
    let asked = store
        .run_blocking(move |r| {
            let marks: Vec<torflix_store::Mark> = (1..=5_000)
                .map(|id| torflix_store::Mark {
                    key: (TitleKind::Movie, id),
                    episode: None,
                    what: What::Seen,
                    value: 1,
                    at_ms: 1_000 * id as i64,
                    name: None,
                    year: None,
                })
                .collect();
            r.import_marks(ada, &marks)?;
            let mut asked = std::collections::HashSet::new();
            loop {
                let batch = recommend::due(r, ada, &recommend::With::default(), &asked, now_ms())?;
                if batch.is_empty() {
                    return Ok(asked);
                }
                assert!(batch.iter().all(|fetch| asked.insert(*fetch)));
            }
        })
        .unwrap();
    let related = |f: &&recommend::Fetch| matches!(f, recommend::Fetch::Related(_));
    assert_eq!(asked.iter().filter(related).count(), 5_000);
}

/// A history from another service is brought in from its file, once: its
/// titles count, and the page says what it did not find.
#[gpui::test]
fn a_history_is_brought_in_from_a_file(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let grace = store
        .run_blocking(|r| r.create_profile("Grace"))
        .unwrap()
        .id;
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let folder = own_folder(&shell, cx, "import");
    let file = folder.join("ratings.json");
    std::fs::write(
        &file,
        r#"[{"rated_at": "2025-01-02T03:04:05.000Z", "rating": 9, "type": "show",
             "show": {"title": "Coastline", "year": 2019, "ids": {"tmdb": 100}}},
            {"rated_at": "2025-01-02T03:04:05.000Z", "rating": 6, "type": "movie",
             "movie": {"title": "Night Train", "year": 2021, "ids": {}}}]"#,
    )
    .unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.category = Category::Recommendations;
        s.show_settings(window, cx)
    });
    for (n, expected) in [
        (0, "Brought in 1 rating."),
        (1, "Everything in these files was already here."),
    ] {
        shell.update_in(cx, |s, window, cx| {
            s.bring_in(vec![file.clone()], window, cx)
        });
        cx.run_until_parked();
        let tree = a11y(cx);
        assert!(tree.contains(expected), "time {n}: {tree}");
        assert!(tree.contains("Night Train (2021)"), "{tree}");
        assert!(tree.contains("1 title in all · 1 rated"), "{tree}");
    }
    let nine = (TitleKind::Series, 100, None, What::Rating, 9);
    assert_eq!(said(&store, ada), [nine]);
    // What came of it is not told to a profile that was switched to since.
    for to in [grace, ada] {
        shell.update_in(cx, |s, window, cx| {
            s.bring_in(vec![file.clone()], window, cx);
            s.switch_profile(to, window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert_eq!(s.profile.as_ref().unwrap().id, to);
            let import = &s.settings_page.taste.import;
            assert_eq!(*import, Import::None);
        });
    }
    std::fs::write(&file, "{}").unwrap();
    shell.update_in(cx, |s, window, cx| s.bring_in(vec![file], window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let import = &s.settings_page.taste.import;
        assert!(matches!(import, Import::Failed(_)), "{import:?}");
    });
    let _ = std::fs::remove_dir_all(folder);
}
