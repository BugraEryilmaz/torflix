//! How a film or a season was is asked once it was played to its end, on
//! Home and never over the picture, until it is answered.

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use torflix_core::catalog::{ExternalId, TitleKind, ids};
use torflix_core::policy::release::Confidence;
use torflix_core::policy::watch::{Checkpoint, End, Reason};
use torflix_core::{ProfileId, WorkId};
use torflix_store::{CatalogId, CatalogLink, Store, What};

use super::journey::*;
use super::motion::press;
use super::{a11y, candidate, open_store, play_through};
use crate::ui::home::{Page, Shell};

const LONG: &str = "The Remarkably Long and Winding Account of a Lighthouse Keeper Who Kept \
                    Every Letter";

/// Adds a title with these episodes to the library, or a film without any.
fn title(store: &Store, name: &'static str, listed: &[(u32, u32)]) -> (CatalogId, Vec<WorkId>) {
    let listed = listed.to_vec();
    let hash = char::from_digit(name.len() as u32 % 16, 16).unwrap();
    let films = [(String::from("film.mkv"), 900_000_000)];
    let parts: Vec<(String, u64)> = listed
        .iter()
        .map(|(s, e)| (format!("S{s:02}E{e:02}.mkv"), 900_000_000))
        .collect();
    let files = if listed.is_empty() {
        &films[..]
    } else {
        &parts
    };
    let files: Vec<(&str, u64)> = files.iter().map(|(n, size)| (n.as_str(), *size)).collect();
    let pack = super::metainfo(hash, &files);
    store
        .run_blocking(move |r| {
            let mut about = series(name, "0");
            let film = listed.is_empty();
            if film {
                about.kind = TitleKind::Movie;
            }
            let tmdb = (100 + name.len()).to_string();
            about.ids = vec![ExternalId::new(ids::tmdb(about.kind), tmdb)];
            let episodes: Vec<_> = listed
                .iter()
                .map(|(season, number)| {
                    let mut part = episode(*number, "Storm", Some("2020-01-01"), None);
                    part.season = *season;
                    part
                })
                .collect();
            let id = r.save_catalog(&about, &episodes)?;
            let links = match film {
                true => vec![None],
                false => listed.into_iter().map(Some).collect(),
            };
            let mut works = Vec::new();
            for (file, episode) in links.into_iter().enumerate() {
                let found = candidate(name, hash, "torznab", 10, Confidence::High);
                let source = crate::sources::new_source(&found, &pack, file).unwrap();
                let link = CatalogLink { id, episode };
                let called = match episode {
                    Some((s, e)) => format!("{name} S{s:02}E{e:02}"),
                    None => name.to_owned(),
                };
                works.push(r.add_catalog_torrent(&link, &called, &source)?.work().id);
            }
            Ok((id, works))
        })
        .unwrap()
}

/// `who` played `work` to its end before the window opened.
fn finished(store: &Store, who: ProfileId, work: WorkId) {
    let end = Checkpoint {
        position_ms: 0,
        duration_ms: Some(600_000),
        completed: true,
        reason: Reason::Completed,
    };
    store
        .run_blocking(move |r| r.checkpoint(who, work, r.progress(who, work)?.revision, &end))
        .unwrap();
}

/// The question on Home, if there is one.
fn asked(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds("rate-question")?;
    let tree = a11y(cx);
    let from = tree.find("How ")?;
    Some(tree[from..].split_inclusive('?').next()?.to_owned())
}

fn in_sight(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    let row = cx.debug_bounds("rate-question").expect("a question");
    let (bar, view) = shell.read_with(cx, |s, _| (s.header_bottom.get(), s.page_scroll.bounds()));
    row.top() >= bar && row.bottom() <= view.bottom()
}

fn rating(store: &Store, who: ProfileId, name: &str) -> Option<u32> {
    let id = 100 + name.len() as u64;
    let marks = store.run_blocking(move |r| r.marks(who)).unwrap();
    let mut marks = marks.iter().filter(|m| m.key.1 == id);
    let mark = marks.next()?;
    assert_eq!((mark.what, mark.episode), (What::Rating, None));
    Some(mark.value)
}

fn notice(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.notice.to_string())
}

/// Back from a film, the question is in sight, and one press of a digit
/// saves what the rating menu would have.
#[gpui::test]
fn a_finished_film_is_rated_with_one_press(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (_, film) = title(&store, "Coastline", &[]);
    for name in ["Harbour", "Tide", "Lantern Bay"] {
        title(&store, name, &[(1, 1), (1, 2)]);
    }
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(900.), px(480.)));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, film[0]);
    play_through(&shell, cx, &mut clock, 0., 300.);
    end(&shell, cx, End::Stopped);
    assert_eq!(asked(cx), None, "it was not finished");
    // Digits mean nothing on Home then.
    press(cx, "3");
    assert_eq!(rating(&store, ada, "Coastline"), None);
    play_work(&shell, cx, film[0]);
    play_through(&shell, cx, &mut clock, 300., 590.);
    // The credits still run: nothing is asked over them, or for them.
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    assert_eq!(asked(cx), None);
    end(&shell, cx, End::Stopped);
    assert_eq!(asked(cx).unwrap(), "How was “Coastline”?");
    assert!(in_sight(&shell, cx));
    assert_eq!(notice(&shell, cx), "", "it is asked once, not twice");
    let tree = a11y(cx);
    let words = "Rate it from 1 (terrible) to 10 (masterpiece). Keys 1 to 9 do too, and 0 is a \
                 10.";
    assert!(tree.contains(words), "{tree}");
    assert!(tree.contains("Rate “Coastline” 4 of 10, Weak"), "{tree}");
    assert!(super::focused(&shell, cx).is_some(), "a shelf has the keys");

    press(cx, "4");
    assert_eq!(rating(&store, ada, "Coastline"), Some(4));
    assert_eq!(notice(&shell, cx), "Rated “Coastline” 4 of 10");
    assert_eq!(asked(cx), None);
    // Watched again, it has its rating.
    play_work(&shell, cx, film[0]);
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    assert_eq!(asked(cx), None);
}

/// The next season plays by itself after the last episode of one, and what
/// was not asked meanwhile is there once the viewer is back.
#[gpui::test]
fn the_end_of_a_season_asks_without_holding_up_the_next(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (_, works) = title(&store, "Coastline", &[(1, 1), (1, 2), (2, 1), (2, 2)]);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, works[0]);
    for next in &works[1..3] {
        play_through(&shell, cx, &mut clock, 0., 600.);
        end(&shell, cx, End::Natural);
        assert_eq!(playing(&shell, cx), Some(*next), "it goes on by itself");
        assert_eq!(asked(cx), None, "nothing over the picture");
    }
    play_through(&shell, cx, &mut clock, 0., 60.);
    end(&shell, cx, End::Stopped);
    // The offer to follow waits its turn.
    assert_eq!(asked(cx).unwrap(), "How is “Coastline” after season 1?");
    assert!(in_sight(&shell, cx));
    assert!(cx.debug_bounds("follow-offer").is_none());
    assert!(a11y(cx).contains("Rate the whole series, from 1"));
    // Not answered, it is out of the way of the next episode's offer.
    play_work(&shell, cx, works[2]);
    play_through(&shell, cx, &mut clock, 60., 562.);
    super::click(cx, "credits-stay");
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_some()));
    assert_eq!(asked(cx), None);
    press(cx, "4");
    assert_eq!(rating(&store, ada, "Coastline"), None);
    press(cx, "escape");
    assert_eq!(asked(cx).unwrap(), "How is “Coastline” after season 1?");
    super::click(cx, "rate-7");
    assert_eq!(rating(&store, ada, "Coastline"), Some(7));
    assert_eq!(asked(cx), None);
    assert!(cx.debug_bounds("follow-offer").is_some(), "its turn");
    // Rated, a later season's end does not ask again.
    play_work(&shell, cx, works[3]);
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    assert_eq!(asked(cx), None);
}

/// Not now is kept through a restart. For a film that is all; a later
/// season's end asks about the series once more.
#[gpui::test]
fn not_now_is_kept_until_a_later_season_ends(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (_, film) = title(&store, "Tide", &[]);
    let (_, works) = title(&store, "Coastline", &[(1, 1), (2, 1)]);
    finished(&store, ada, film[0]);
    finished(&store, ada, works[0]);
    {
        let (_shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_accessibility_activation();
        assert!(asked(cx).is_some());
    }
    {
        let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_accessibility_activation();
        assert_eq!(asked(cx).unwrap(), "How is “Coastline” after season 1?");
        // One Tab from the bar reaches it: the digits are not on the way.
        press(cx, "shift-tab");
        for _ in 0..4 {
            if a11y_focus(cx).starts_with("Not now") {
                break;
            }
            press(cx, "shift-tab");
        }
        assert_eq!(a11y_focus(cx), "Not now, do not rate “Coastline”");
        press(cx, "enter");
        let said = "Not rated “Coastline”. Its page has Rate.";
        assert_eq!(notice(&shell, cx), said);
        assert!(super::focused(&shell, cx).is_some(), "a shelf has the keys");
        assert_eq!(asked(cx).unwrap(), "How was “Tide”?");
        super::click(cx, "rate-no");
        assert_eq!(asked(cx), None);
    }
    for work in [film[0], works[0]] {
        finished(&store, ada, work);
    }
    {
        let (_shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_accessibility_activation();
        assert_eq!(asked(cx), None, "both were watched again");
    }
    finished(&store, ada, works[1]);
    let (_shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    assert_eq!(asked(cx).unwrap(), "How is “Coastline” after season 2?");
}

/// The label of what has the keys.
fn a11y_focus(cx: &mut VisualTestContext) -> String {
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    super::offers::focused_label(&tree)
        .unwrap_or_default()
        .to_owned()
}

/// A digit answers for the title it was pressed for: not for the next one
/// when "10" is typed or the key held, and not for one scrolled away. A
/// double click does not either.
#[gpui::test]
fn a_digit_answers_for_one_title(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    let (store, ada) = ada_store(false);
    let names = ["Tide", "Coastline", "Harbour", "Lantern Bay"];
    for name in names {
        let (_, film) = title(&store, name, &[]);
        finished(&store, ada, film[0]);
    }
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(900.), px(480.)));
    let ratings = |store: &Store| names.map(|name| rating(store, ada, name));
    assert_eq!(asked(cx).unwrap(), "How was “Lantern Bay”?");
    press(cx, "1");
    press(cx, "0");
    assert_eq!(ratings(&store), [None, None, None, Some(1)]);
    assert_eq!(asked(cx).unwrap(), "How was “Harbour”?");
    cx.executor().advance_clock(Duration::from_secs(1));
    let held = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("1").unwrap(),
        is_held: true,
        prefer_character_input: false,
    };
    cx.simulate_event(held);
    cx.run_until_parked();
    assert_eq!(ratings(&store), [None, None, None, Some(1)]);

    // Scrolled away, the first press only shows what is asked.
    shell.update(cx, |s, cx| {
        s.page_scroll.set_offset(-s.page_scroll.max_offset());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!in_sight(&shell, cx));
    press(cx, "0");
    assert_eq!(ratings(&store), [None, None, None, Some(1)]);
    assert!(in_sight(&shell, cx));
    press(cx, "0");
    assert_eq!(ratings(&store), [None, None, Some(10), Some(1)]);

    assert_eq!(asked(cx).unwrap(), "How was “Coastline”?");
    let position = cx.debug_bounds("rate-6").unwrap().center();
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
        });
        cx.run_until_parked();
    }
    assert_eq!(ratings(&store), [None, Some(6), Some(10), Some(1)]);
    assert_eq!(asked(cx).unwrap(), "How was “Tide”?");
}

/// A title page has no row for the question: a notice asks there, where Y
/// rates, and only what Home would ask.
#[gpui::test]
fn a_title_page_asks_in_a_notice(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (id, film) = title(&store, "Coastline", &[]);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    let mut watch = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let saved = s.store.run_blocking(move |r| r.catalog(id));
            s.show_title(saved.unwrap().unwrap(), None, false, window, cx)
        });
        cx.run_until_parked();
        play_work(&shell, cx, film[0]);
        play_through(&shell, cx, &mut clock, 0., 600.);
        end(&shell, cx, End::Natural);
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
        notice(&shell, cx)
    };
    let asks = "How was “Coastline”? Press Y to rate it.";
    assert_eq!(watch(cx), asks);
    store
        .run_blocking(move |r| r.decline_rating(ada, id, None))
        .unwrap();
    assert_eq!(watch(cx), "", "the viewer said not now");
    // Y still rates it from its page.
    press(cx, "y");
    press(cx, "9");
    assert_eq!(rating(&store, ada, "Coastline"), Some(9));
}

/// A series the viewer said they stopped is not asked about.
#[gpui::test]
fn a_stopped_title_is_not_asked_about(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (_, works) = title(&store, "Coastline", &[(1, 1)]);
    finished(&store, ada, works[0]);
    let mark = torflix_store::Mark {
        key: (TitleKind::Series, 109),
        episode: None,
        what: What::Stopped,
        value: 1,
        at_ms: torflix_store::now_ms() + 1000,
        name: None,
        year: None,
    };
    store.run_blocking(move |r| r.set_mark(ada, &mark)).unwrap();
    let (_shell, cx) = open_store(cx, store, 0, Some("Ada"));
    assert_eq!(asked(cx), None);
}

/// The words and every answer are inside the question, and the question
/// inside the page, at every window and text size.
#[gpui::test]
fn the_rating_question_fits_at_every_text_size(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (_, works) = title(&store, LONG, &[(1, 1)]);
    finished(&store, ada, works[0]);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    for (width, height) in [(420., 480.), (900., 640.), (1280., 820.), (1920., 1080.)] {
        cx.simulate_resize(size(px(width), px(height)));
        for text in [100, 125, 150, 175] {
            shell.update(cx, |s, cx| {
                s.settings.text_size = text;
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let at = format!("{width}x{height}, {text}%");
            let row = cx.debug_bounds("rate-question").unwrap();
            assert!(row.left() >= px(0.) && row.right() <= px(width), "{at}");
            let words = cx.debug_bounds("rate-words").unwrap();
            let answers = [
                "rate-1", "rate-2", "rate-3", "rate-4", "rate-5", "rate-6", "rate-7", "rate-8",
                "rate-9", "rate-10", "rate-no",
            ]
            .map(|id| cx.debug_bounds(id).expect(id));
            for (i, part) in answers.iter().chain([&words]).enumerate() {
                let inside = part.left() >= row.left()
                    && part.right() <= row.right()
                    && part.top() >= row.top()
                    && part.bottom() <= row.bottom();
                assert!(inside, "{part:?} in {row:?} at {at}");
                let others = answers.iter().skip(i + 1);
                assert!(others.into_iter().all(|o| !o.intersects(part)), "{at}");
            }
            assert!(answers.iter().all(|a| !a.intersects(&words)), "{at}");
        }
    }
}
