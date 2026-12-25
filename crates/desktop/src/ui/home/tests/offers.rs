//! Following a series is offered once two of its episodes were watched, on
//! Home and never over the picture, until it is answered.

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::release::Confidence;
use torflix_core::policy::watch::{Checkpoint, End, Reason};
use torflix_core::{ProfileId, WorkId};
use torflix_store::{CatalogId, CatalogLink, Store};

use super::journey::*;
use super::motion::press;
use super::{a11y, candidate, open_store, pack, play_through};
use crate::ui::home::{Page, Shell};

const LONG: &str = "The Remarkably Long and Winding Account of a Lighthouse Keeper Who Kept \
                    Every Letter";

/// Adds series `name` with three aired episodes in the library, of which
/// Ada finished the first `seen` by playing them.
fn show(
    store: &Store,
    ada: ProfileId,
    name: &'static str,
    seen: usize,
) -> (CatalogId, [WorkId; 3]) {
    let hash = char::from_digit(name.len() as u32 % 16, 16).unwrap();
    store
        .run_blocking(move |r| {
            let aired = |n| episode(n, "Storm", Some("2020-01-01"), None);
            let tmdb = (100 + name.len()).to_string();
            let id = r.save_catalog(&series(name, &tmdb), &[aired(1), aired(2), aired(3)])?;
            let add = |number: u32| {
                let release = format!("{name}.S01E0{number}.1080p.WEB");
                let found = candidate(&release, hash, "torznab", 10, Confidence::High);
                let mut source = crate::sources::new_source(&found, &pack(hash), 0).unwrap();
                source.torrent.file = number as usize;
                let link = CatalogLink {
                    id,
                    episode: Some((1, number)),
                };
                r.add_catalog_torrent(&link, &format!("{name} S01E0{number}"), &source)
                    .map(|added| added.work().id)
            };
            let works = [add(1)?, add(2)?, add(3)?];
            for work in &works[..seen] {
                let end = Checkpoint {
                    position_ms: 0,
                    duration_ms: Some(600_000),
                    completed: true,
                    reason: Reason::Completed,
                };
                r.checkpoint(ada, *work, 0, &end)?;
            }
            Ok((id, works))
        })
        .unwrap()
}

fn offered(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds("follow-offer").is_some()
}

fn notice(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.notice.to_string())
}

/// Tab from the page's bar until the control named `label` has the keys.
pub(super) fn tab_to(cx: &mut VisualTestContext, label: &str) {
    for _ in 0..40 {
        press(cx, "tab");
        let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
        if focused_label(&tree) == Some(label) {
            return;
        }
    }
    panic!("Tab never reached {label}: {}", a11y(cx));
}

/// The label of the node of the tree that has the keys.
pub(super) fn focused_label(tree: &serde_json::Value) -> Option<&str> {
    let node = tree["nodes"].get(tree["gpui_focus"].as_str()?)?;
    node["aria"]["label"].as_str()
}

/// Three episodes in a row: the offer never shows over the picture or takes
/// the next episode's place, and is there once the viewer is done.
#[gpui::test]
fn following_is_offered_after_two_episodes_and_waits(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (id, works) = show(&store, ada, "Coastline", 0);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1280.), px(800.)));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, works[0]);
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    assert_eq!(playing(&shell, cx), Some(works[1]), "it goes on by itself");
    play_through(&shell, cx, &mut clock, 0., 562.);
    assert!(!offered(cx), "one finished");
    super::click(cx, "credits-stay");
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    end(&shell, cx, End::Natural);
    // Back on Home the next episode is offered first, and alone.
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.autoplay.is_some());
        assert_eq!(s.follow_offers.len(), 1);
    });
    assert!(!offered(cx));
    press(cx, "enter");
    assert_eq!(playing(&shell, cx), Some(works[2]));
    play_through(&shell, cx, &mut clock, 0., 60.);
    assert!(!offered(cx), "nothing over the picture");
    end(&shell, cx, End::Stopped);
    assert!(offered(cx), "still there, unanswered");
    let question = cx.debug_bounds("follow-offer").unwrap();
    let bar = shell.read_with(cx, |s, _| s.header_bottom.get());
    assert!(question.top() >= bar, "in sight: {question:?} under {bar}");
    let tree = a11y(cx);
    let words = "Follow “Coastline”? Torflix then looks for its new episodes and says when one \
                 is out.";
    assert!(tree.contains(words), "{tree}");

    // Yes, from the keyboard, is Follow with the profile's usual choices.
    tab_to(cx, "Follow “Coastline”");
    press(cx, "enter");
    let follow = store.run_blocking(move |r| r.follow_of(ada, id)).unwrap();
    let follow = follow.expect("followed");
    assert_eq!((follow.prepare, follow.notify), (None, true));
    assert_eq!(notice(&shell, cx), "Following “Coastline”");
    assert!(!offered(cx));
    assert!(super::focused(&shell, cx).is_some(), "a shelf has the keys");
}

/// Opening the page of a series the viewer follows is kept: it is not left
/// alone then, and as much of it is prepared as of any other.
#[gpui::test]
fn opening_a_followed_series_touches_it(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (id, _) = show(&store, ada, "Coastline", 0);
    store.run_blocking(move |r| r.follow(ada, id)).unwrap();
    let touched = || {
        store
            .run_blocking(move |r| r.last_touched(ada, id))
            .unwrap()
    };
    let followed = touched();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    assert_eq!(touched(), followed);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let saved = store.run_blocking(move |r| r.catalog(id)).unwrap().unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    assert!(touched() > followed);
}

/// No is kept for the profile and series, through a restart too, while an
/// offer that was not answered comes back.
#[gpui::test]
fn an_answer_is_kept_and_an_offer_waits_through_a_restart(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let (id, _) = show(&store, ada, "Coastline", 2);
    {
        let (_shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        assert!(offered(cx));
    }
    {
        let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
        cx.simulate_accessibility_activation();
        assert!(offered(cx), "it was not answered");
        tab_to(cx, "No thanks, do not follow “Coastline”");
        press(cx, "enter");
        assert!(!offered(cx));
        let said = "Not following “Coastline”. Its page has Follow.";
        assert_eq!(notice(&shell, cx), said);
        let follow = store.run_blocking(move |r| r.follow_of(ada, id)).unwrap();
        assert_eq!(follow, None);
    }
    let (_shell, cx) = open_store(cx, store, 0, Some("Ada"));
    assert!(!offered(cx), "it was answered");
}

/// A whole season marked, a history imported and a series stopped are no
/// reason to ask.
#[gpui::test]
fn marks_and_stopped_series_are_not_offered(cx: &mut TestAppContext) {
    use torflix_store::{Mark, What};
    let (store, ada) = ada_store(false);
    let (marked, _) = show(&store, ada, "Coastline", 0);
    show(&store, ada, "Harbour", 2);
    show(&store, ada, "Tide", 0);
    let mark = |name: &str, what, value| Mark {
        key: (TitleKind::Series, 100 + name.len() as u64),
        episode: None,
        what,
        value,
        at_ms: torflix_store::now_ms() + 1000,
        name: Some(name.into()),
        year: None,
    };
    let (seen, stopped) = (
        mark("Tide", What::Seen, 3),
        mark("Harbour", What::Stopped, 1),
    );
    store
        .run_blocking(move |r| {
            r.mark_episodes(ada, marked, &[(1, 1), (1, 2), (1, 3)], true)?;
            r.import_marks(ada, &[seen])?;
            r.set_mark(ada, &stopped)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    assert!(!offered(cx));
    shell.read_with(cx, |s, _| assert!(s.follow_offers.is_empty()));
}

/// Home asks about one series at a time, and a double click answers for the
/// one it was aimed at, not for the one asked about next in its place.
#[gpui::test]
fn each_series_is_asked_about_on_its_own(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    let (store, ada) = ada_store(false);
    show(&store, ada, "Coastline", 2);
    show(&store, ada, "Harbour", 1);
    show(&store, ada, "Tide", 2);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let asked = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.follow_offers.len());
    assert_eq!(asked(cx), 2, "one episode of Harbour is not two");
    assert!(offered(cx));
    let position = cx.debug_bounds("follow-no").expect("No thanks").center();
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
        assert_eq!(asked(cx), 1, "after press {click_count}");
    }
    assert!(offered(cx));
    super::click(cx, "follow-no");
    assert!(!offered(cx));
}

/// Home scrolls to the shelf the keys choose while a question stands above
/// the shelves, and back up to the question when the keys come to it.
#[gpui::test]
fn the_shelves_scroll_right_under_an_offer(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    show(&store, ada, "Coastline", 2);
    show(&store, ada, "Harbour", 1);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(900.), px(480.)));
    assert!(offered(cx));
    let last = shell.read_with(cx, |s, _| s.shelves.len() - 1);
    for shelf in (0..=last).chain((0..last).rev()) {
        shell.update_in(cx, |s, window, cx| s.select(shelf, 0, window, cx));
        assert!(offered(cx));
        shell.read_with(cx, |s, _| {
            let view = f32::from(s.page_scroll.bounds().size.height);
            let down = f32::from(s.page_scroll.offset().y);
            let top = s.page_hold.start(s.shelves[shelf].title).unwrap() + down;
            assert!((-0.5..view / 2.).contains(&top), "{shelf}: {top} of {view}");
        });
    }
    // As far down as Home goes, then on with Tab, round to the question.
    shell.update_in(cx, |s, window, cx| s.select(last, 0, window, cx));
    cx.run_until_parked();
    let hidden = cx.debug_bounds("follow-yes").unwrap();
    let top = shell.read_with(cx, |s, _| s.header_bottom.get());
    assert!(hidden.bottom() <= top, "it is scrolled away: {hidden:?}");
    tab_to(cx, "Follow “Coastline”");
    assert!(cx.debug_bounds("follow-yes").unwrap().top() >= top);
    // And with Right from the bar's last button.
    press(cx, "shift-tab");
    shell.update(cx, |s, cx| {
        s.page_scroll.set_offset(-s.page_scroll.max_offset());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("follow-yes").unwrap().bottom() <= top);
    press(cx, "right");
    assert!(cx.debug_bounds("follow-yes").unwrap().top() >= top);
}

/// The words and both buttons are inside the offer, and the offer inside
/// the page, at every window and text size.
#[gpui::test]
fn the_follow_offer_fits_at_every_text_size(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    show(&store, ada, LONG, 2);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    for (width, height) in [(420., 480.), (900., 640.), (1280., 820.), (1920., 1080.)] {
        cx.simulate_resize(size(px(width), px(height)));
        for text in [100, 125, 150, 175] {
            shell.update(cx, |s, cx| {
                s.settings.text_size = text;
                cx.notify();
            });
            assert!(offered(cx));
            let at = format!("{width}x{height}, {text}%");
            let offer = cx.debug_bounds("follow-offer").unwrap();
            assert!(offer.left() >= px(0.) && offer.right() <= px(width), "{at}");
            let words = cx.debug_bounds("follow-words").unwrap();
            let yes = cx.debug_bounds("follow-yes").unwrap();
            let no = cx.debug_bounds("follow-no").unwrap();
            for part in [words, yes, no] {
                let inside = part.left() >= offer.left()
                    && part.right() <= offer.right()
                    && part.top() >= offer.top()
                    && part.bottom() <= offer.bottom();
                assert!(inside, "{part:?} in {offer:?} at {at}");
            }
            for button in [yes, no] {
                assert!(!words.intersects(&button), "{at}");
            }
        }
    }
}
