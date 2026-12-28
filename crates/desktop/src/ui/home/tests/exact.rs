//! An action does exactly what it says, for exactly what it names, wherever
//! and whenever it is pressed.

use std::time::Duration;

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, TestAppContext};
use gpui::{VisualTestContext, point, px, size};
use torflix_core::policy::watch::End;
use torflix_providers::Kind;
use torflix_providers::meta::Found;
use torflix_providers::tmdb::Hit;

use super::journey::*;
use super::motion::{followed, press};
use super::*;
use crate::ui::settings::Category;

fn settle(store: &Store, cx: &mut VisualTestContext) {
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
}

/// "From the beginning" of the title that plays starts it over; before its
/// first picture it is opened again from there. Resume only brings it up.
#[gpui::test]
fn from_the_beginning_starts_over_what_plays(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let again = |from_start: bool, cx: &mut VisualTestContext| {
        let _ = sent.try_iter().count();
        shell.update_in(cx, |s, window, cx| {
            s.show_home(window, cx);
            let card = s.card(first.0 as u64).expect("a card");
            match from_start {
                true => s.play_from_start(&card, window, cx),
                false => s.play_card(&card, window, cx),
            }
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
        sent.try_iter().collect::<Vec<_>>()
    };
    assert!(again(true, cx).contains(&Action::Quit), "nothing was shown");
    end(&shell, cx, End::Stopped);
    settle(&store, cx);
    assert_eq!(playing(&shell, cx), Some(first), "it opens again");
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 100., 110.);
    assert!(again(false, cx).is_empty(), "Resume leaves it where it is");
    let did = again(true, cx);
    assert!(did.contains(&Action::SeekTo(0)), "{did:?}");
    assert!(did.contains(&Action::Paused(false)), "{did:?}");
    assert!(!did.contains(&Action::Quit), "{did:?}");
}

/// Play on the news of a finished download, and on its row, plays that very
/// file, also in place of another source of the same title.
#[gpui::test]
fn a_finished_download_replaces_another_source_of_its_title(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let video = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let (download, _) = r.start_download(ada, first, &path)?;
            let video = r.complete_download(download.id, &[])?.video();
            r.notify(
                ada,
                &format!("download:{}", download.id),
                "download",
                "Downloaded: Coastline S1 E1",
                "It plays from this computer.",
            )?;
            Ok(video)
        })
        .unwrap();
    std::fs::create_dir_all(video.parent().unwrap()).unwrap();
    let held = std::fs::File::create(&video).unwrap();
    let size = store.run_blocking(|r| Ok(r.downloads()?[0].size)).unwrap();
    held.set_len(size).unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 5.);
    let plays = |origin: crate::sources::Origin, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.session.as_mut().unwrap().switcher.origin = Some(origin);
            s.show_activity(window, cx);
        });
        settle(&store, cx);
        let _ = sent.try_iter().count();
        super::click(cx, "notification-play-0");
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
        sent.try_iter().any(|a| a == Action::Quit)
    };
    assert!(
        !plays(crate::sources::Origin::File(video), cx),
        "it plays already"
    );
    let other = crate::sources::Origin::File("elsewhere.mkv".into());
    assert!(plays(other, cx), "another copy gives way");
    end(&shell, cx, End::Stopped);
    settle(&store, cx);
    assert_eq!(playing(&shell, cx), Some(first));
    // One that is not what its title plays from, and does not open: Try
    // again is about that file, not the title's source.
    shell.update_in(cx, |s, window, cx| {
        s.copy_played = Some(s.downloads.list[0].id);
        s.handle(Event::Ended(Err("cannot open the file".into())), window, cx);
        let retry = &s.failure.as_ref().expect("a failure").retry;
        assert!(matches!(retry, crate::ui::home::Retry::Download(_)));
    });
}

/// Open Downloads from the news of a lost file leads to that file's row,
/// with the keys on its way back.
#[gpui::test]
fn news_of_a_lost_file_leads_to_its_row(cx: &mut TestAppContext) {
    use torflix_core::policy::download::State;
    let (store, first, second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let lost = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            // Finished ones: nothing is fetched here.
            let (other, _) = r.start_download(ada, first, &path)?;
            r.complete_download(other.id, &[])?;
            let (lost, _) = r.start_download(ada, second, &path)?;
            r.complete_download(lost.id, &[])?;
            Ok(lost.id)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    settle(&store, cx);
    shell.update_in(cx, |s, window, cx| {
        for d in &mut s.downloads.list {
            d.state = State::Missing;
        }
        s.show_download(lost, window, cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    shell.update_in(cx, |s, window, _| {
        assert_eq!(s.page, Page::Downloads);
        assert!(s.downloads.row_focus.is_focused(window));
    });
}

/// Try again after a genre that did not load asks for the same genre and
/// kind again, and never for what the search field holds.
#[gpui::test]
fn a_genre_that_did_not_load_is_asked_for_again(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, _, _| panic!("nothing was typed");
        s.browse_catalog = |_, _, genre, kind, _| {
            assert_eq!((genre, kind), ("Drama", Some(Kind::Series)));
            match ASKED.fetch_add(1, Ordering::SeqCst) {
                0 => Err(torflix_providers::Error {
                    provider: "tmdb",
                    failure: torflix_providers::Failure::Timeout(Duration::from_secs(30)),
                    body: String::new(),
                }),
                _ => Ok(Found::from(vec![Hit {
                    id: 1,
                    kind: Kind::Series,
                    name: "Night".into(),
                    year: None,
                    overview: String::new(),
                    poster: None,
                }])),
            }
        };
        s.show_discover(window, cx);
        s.discover.kind = Some(torflix_core::catalog::TitleKind::Series);
        s.choose_genre(Some("Drama".into()), window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    assert!(
        a11y(cx).contains("These titles could not be loaded"),
        "{}",
        a11y(cx)
    );
    super::click(cx, "failure-retry");
    cx.run_until_parked();
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.discover.browsing.as_deref(), Some("Drama"));
        assert_eq!(s.discover.hits.len(), 1);
    });
}

/// Every part of Settings is reached with the pointer and with the arrows at
/// the largest text in a small window, and a reader hears which.
#[gpui::test]
fn every_part_of_settings_is_in_reach_of_large_text(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.settings.text_size = 175;
        s.show_settings(window, cx);
        s.settings_page.tabs.focus(window, cx);
    });
    for (width, height) in [(900., 640.), (1280., 820.), (640., 480.)] {
        cx.simulate_resize(size(px(width), px(height)));
        press(cx, "home");
        for _ in 1..Category::ALL.len() {
            press(cx, "down");
        }
        cx.run_until_parked();
        let last = cx.debug_bounds("settings-tab-device").expect("a tab");
        assert!(
            last.bottom() <= px(height) && last.top() >= px(0.),
            "{last:?} at {width}×{height}"
        );
        assert!(followed(cx).contains("This device"), "{}", followed(cx));
        super::click(cx, "settings-tab-sync");
        assert!(followed(cx).contains("\"Sync\""), "{}", followed(cx));
    }
}

/// Nothing in Settings runs past the page's side at the largest text.
#[gpui::test]
fn settings_stay_inside_their_page_at_large_text(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.settings.text_size = 175;
        s.show_settings(window, cx);
        s.settings_page.sync.have_code = true;
        s.settings_page.sync.advanced = true;
    });
    for (width, height) in [(900., 640.), (1280., 820.), (640., 480.)] {
        cx.simulate_resize(size(px(width), px(height)));
        for (category, name) in [
            (Category::Playback, "setting-Spoken languages"),
            (Category::Home, "setting-Genres I like"),
            (Category::Recommendations, "setting-Model file"),
            (Category::Recommendations, "setting-From other services"),
            (Category::Sources, "setting-Torrents"),
            (Category::Following, "setting-Notify me of"),
            (Category::Sync, "setting-Code"),
            (Category::Sync, "setting-Server"),
        ] {
            shell.update(cx, |s, cx| s.choose_category(category, cx));
            cx.run_until_parked();
            let line = cx.debug_bounds(name).expect(name);
            // The panel's own edge and the page's stay clear.
            assert!(
                line.right() <= px(width - 30.) && line.size.width > px(100.),
                "{name} at {width}: {line:?}"
            );
        }
    }
}

/// What part of a first page is missing is said at its heading, with a way
/// to ask again there.
#[gpui::test]
fn missing_titles_are_told_at_the_heading(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, _| {
            let film = |id| Hit {
                id,
                kind: Kind::Movie,
                name: format!("Night {id}"),
                year: None,
                overview: String::new(),
                poster: None,
            };
            Ok(Found {
                hits: (1..=20).map(film).collect(),
                missing: match kind {
                    None => vec![Kind::Series],
                    _ => Vec::new(),
                },
            })
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.run_until_parked();
    let said = cx.debug_bounds("browse-partial").expect("said");
    assert!(said.bottom() < px(320.), "in sight at once: {said:?}");
    super::click(cx, "browse-again");
    cx.run_until_parked();
}

/// A selection keeps its start as the drag goes back over it.
#[gpui::test]
fn a_drag_selects_from_where_it_was_pressed(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| s.show_discover(window, cx));
    cx.simulate_keystrokes("a b c d e f g h");
    let field = cx
        .debug_bounds("field-Search movies and series")
        .expect("the search field");
    let middle = {
        // Where the caret is drawn after four letters.
        cx.simulate_keystrokes("home right right right right");
        cx.run_until_parked();
        let caret = shell.read_with(cx, |s, _| s.discover.query.caret_drawn.get());
        point(caret.expect("a caret").center().x, field.center().y)
    };
    let left = point(field.left() + px(2.), field.center().y);
    let right = point(field.right() - px(2.), field.center().y);
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: middle,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    for at in [left, middle, right, left, middle, right] {
        cx.simulate_event(MouseMoveEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
    }
    cx.simulate_keystrokes("X");
    let text = shell.read_with(cx, |s, _| s.discover.query.text.clone());
    assert_eq!(text, "abcdX", "from the press to the end");
}

/// A notice that is cleared folds up as it fades, and takes no key or click.
#[gpui::test]
fn a_cleared_notice_eases_out(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let long = "A sentence that is long enough to have a line of its own under the bar.";
    for still in [false, true] {
        cx.update(|_, cx| cx.set_reduce_motion(still));
        shell.update(cx, |s, cx| {
            s.notice = long.into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("notice-line").is_some());
        shell.update(cx, |s, cx| {
            s.notice = Default::default();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("notice-line").is_none());
        assert_eq!(cx.debug_bounds("notice-leaving").is_some(), !still);
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert!(cx.debug_bounds("notice-leaving").is_none());
    }
}

/// While data is waited for the system's overlay stands still too.
#[gpui::test]
fn the_overlay_stands_still_during_a_stall(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 5.);
    for starving in [true, false] {
        shell.update(cx, |s, _| {
            s.session.as_mut().unwrap().state.starving = starving;
            let now = s.now_playing().expect("something plays");
            assert_eq!(now.waiting, starving);
            assert!(!now.opening && !now.paused);
        });
    }
}

/// Cards grow with the text on them. The one at the left stays there, and
/// the chosen one is wholly in view still.
#[gpui::test]
fn shelves_keep_their_place_when_the_text_grows(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 2000);
    cx.simulate_resize(size(px(1280.), px(820.)));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        let last = s.shelves.len() - 1;
        s.select(last, 700, window, cx);
        // The chosen card is the third in view.
        let left = 698. * s.shelves[last].stride();
        s.shelves[last].jump_to(left);
    });
    let at = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let shelf = &s.shelves[s.current];
            let (left, width) = shelf.viewport();
            let card = shelf.selected as f32 * shelf.stride();
            (shelf.stride(), left / shelf.stride(), card - left, width)
        })
    };
    let (small, first, _, _) = at(cx);
    shell.update(cx, |s, cx| {
        s.settings.text_size = 175;
        cx.notify();
    });
    let (large, same, inside, width) = at(cx);
    assert!(large > small * 1.2, "{small} to {large}");
    assert!((first - same).abs() < 0.1, "{first} to {same}");
    assert!(inside >= 0. && inside < width, "{inside} of {width}");
    // The last in view would be pushed out: the row moves along with it.
    shell.update_in(cx, |s, window, cx| {
        s.settings.text_size = 100;
        let last = s.shelves.len() - 1;
        s.select(last, 900, window, cx);
    });
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.settings.text_size = 175;
        cx.notify();
    });
    let (stride, _, inside, width) = at(cx);
    let end = inside + stride - GAP;
    assert!(
        inside >= 0. && end < width + 0.5,
        "{inside}, {end} of {width}"
    );
}
