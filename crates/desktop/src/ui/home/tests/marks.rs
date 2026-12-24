//! An episode's intro and end credits, from its chapters or from IntroDB.

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use torflix_player::{Action, Snapshot};
use torflix_providers::introdb::Marks;
use torflix_store::WorkContext;

use super::journey::{fake_player, play_work, two_episodes};
use super::{a11y, open_store};
use crate::ui::captions::Prepared;
use crate::ui::home::Shell;
use crate::ui::playback::Event;

/// Playback at `time` of a 600 s file whose chapters say `intro`.
fn at(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    time: f64,
    intro: Option<(f64, f64)>,
) -> bool {
    shell.update_in(cx, |s, window, cx| {
        let state = Snapshot {
            presented: true,
            clock: time,
            time: Some(time),
            duration: Some(600.),
            loaded: true,
            intro,
            ..Default::default()
        };
        s.handle(Event::Snapshot(Box::new(state)), window, cx)
    });
    cx.run_until_parked();
    cx.debug_bounds("skip-intro").is_some()
}

fn prepared(context: WorkContext, offline: bool) -> Event {
    Event::Prepared(Box::new(Prepared {
        context,
        offline,
        ..Default::default()
    }))
}

fn an_episode() -> WorkContext {
    WorkContext {
        catalog_id: Some(1),
        series: true,
        episode: Some((1, 2)),
        released: Some((1, 2)),
        imdb: Some("tt0000001".into()),
        ..Default::default()
    }
}

/// The intro the file's chapters name can be skipped, with Enter or a
/// click, to where it ends.
#[gpui::test]
fn an_intro_is_skipped_to_its_end(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let intro = Some((60., 150.5));
    assert!(!at(&shell, cx, 59., intro));
    assert!(at(&shell, cx, 60.5, intro));
    assert!(a11y(cx).contains("Skip the intro"));
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let actions: Vec<_> = sent.try_iter().collect();
    assert_eq!(actions, [Action::SeekTo(150_500)]);
    assert!(
        cx.debug_bounds("skip-intro").is_none(),
        "gone at once, before the player got there"
    );
    assert!(!at(&shell, cx, 61., intro), "still on its way");
    assert!(!at(&shell, cx, 150.5, intro));
    // Gone back into, it is offered again.
    assert!(at(&shell, cx, 62., intro));
    let button = cx.debug_bounds("skip-intro").unwrap();
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let actions: Vec<_> = sent.try_iter().collect();
    assert_eq!(actions, [Action::SeekTo(150_500)], "and nothing pauses");
}

/// An intro that is watched is watched in peace: the button goes after a
/// while, and Enter with it. The bar brings it back.
#[gpui::test]
fn a_watched_intro_loses_its_button(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let intro = Some((60., 150.));
    at(&shell, cx, 59., intro);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| shell.read(cx).bar_visible(window, cx)));
    assert!(at(&shell, cx, 61., intro), "without the bar");
    assert!(!at(&shell, cx, 71., intro));
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("enter");
    assert_eq!(sent.try_iter().count(), 0, "Enter skips nothing unseen");
    let middle = cx.debug_bounds("video-input").unwrap().center();
    cx.simulate_mouse_move(middle, None, gpui::Modifiers::default());
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_controls(window, cx));
    cx.run_until_parked();
    assert!(at(&shell, cx, 72., intro), "with the bar");
    // An open panel has the keys.
    cx.simulate_keystrokes("i");
    cx.run_until_parked();
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("enter");
    assert_eq!(sent.try_iter().count(), 0);
}

/// What IntroDB knows stands in for the chapters a file does not have: the
/// intro can be skipped, and the next episode is offered as its credits
/// start.
#[gpui::test]
fn marks_from_introdb_stand_in_for_chapters(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    assert!(!at(&shell, cx, 61., None), "nothing known");
    shell.update(cx, |s, _| {
        s.session.as_mut().unwrap().marks.found = Marks {
            intro: Some((60., 150.)),
            credits: Some(480.),
        };
    });
    assert!(at(&shell, cx, 62., None));
    at(&shell, cx, 479., None);
    assert!(cx.debug_bounds("credits-card").is_none());
    at(&shell, cx, 481., None);
    assert!(cx.debug_bounds("credits-card").is_some(), "120 s left");
}

/// IntroDB is asked about an episode it can know, and nothing else.
#[gpui::test]
fn only_an_episode_playing_online_is_asked_about(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    let asks = |context: WorkContext, offline: bool, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.handle(prepared(context, offline), window, cx);
            s.marks_to_ask()
        })
    };
    // Its chapters are known once the file is open, and may say it all.
    let file = |loaded, intro, credits, cx: &mut VisualTestContext| {
        shell.update(cx, |s, _| {
            s.session.as_mut().unwrap().state = Snapshot {
                duration: Some(600.),
                loaded,
                intro,
                credits,
                ..Default::default()
            };
        })
    };
    file(false, None, None, cx);
    assert_eq!(asks(an_episode(), false, cx), None, "not open yet");
    file(true, Some((60., 150.)), Some(500.), cx);
    assert_eq!(asks(an_episode(), false, cx), None, "nothing to ask for");
    file(true, Some((60., 150.)), None, cx);
    assert!(asks(an_episode(), false, cx).is_some(), "but the credits");
    file(true, Some((60., 150.)), Some(200.), cx);
    assert!(
        asks(an_episode(), false, cx).is_some(),
        "too early for them"
    );
    file(true, None, Some(500.), cx);
    assert_eq!(
        asks(an_episode(), false, cx),
        Some(("tt0000001".to_owned(), (1, 2)))
    );
    assert_eq!(asks(an_episode(), true, cx), None, "playing a download");
    let film = WorkContext {
        series: false,
        episode: None,
        released: None,
        ..an_episode()
    };
    assert_eq!(asks(film.clone(), false, cx), None);
    assert_eq!(asks(WorkContext::default(), false, cx), None, "unmatched");
    // Chapters say it of a file the catalog does not know. A film's opening
    // credits are not skipped.
    assert!(at(&shell, cx, 61., Some((60., 150.))));
    asks(film, false, cx);
    assert!(!at(&shell, cx, 61., Some((60., 150.))));
    shell.update(cx, |s, _| s.settings.online_marks = false);
    assert_eq!(asks(an_episode(), false, cx), None, "turned off");
}
