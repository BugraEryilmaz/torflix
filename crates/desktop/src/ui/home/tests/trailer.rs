//! Trailer on a title's page: when it is offered, that it leaves no trace,
//! the way back, and what is said when it does not play.

use gpui::{TestAppContext, VisualTestContext, px, size};
use torflix_core::catalog::{TitleKind, Video, VideoKind};
use torflix_core::policy::watch::End;

use super::journey::*;
use super::motion::press;
use super::*;

const KEY: &str = "Way9Dexny3w";

fn trailer(key: &str, language: &str) -> Video {
    Video {
        key: key.into(),
        kind: VideoKind::Trailer,
        official: true,
        language: Some(language.into()),
        published: "2020-01-01T00:00:00.000Z".into(),
    }
}

/// The page of a series with two episodes in the library and a trailer. Ada
/// is linked to another device.
fn series_page(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    &mut VisualTestContext,
    Store,
    ProfileId,
    WorkId,
    mpsc::Receiver<Action>,
) {
    let (store, first, _) = two_episodes();
    let (ada, saved) = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            r.link_sync(ada, "https://sync.example.org", "space", 1)?;
            r.finish_review(ada, &Default::default())?;
            let id = r.work_link(first)?.unwrap().id;
            r.save_videos(id, &[trailer(KEY, "en")])?;
            Ok((ada, r.catalog(id)?.unwrap()))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.discover.mute_sources = true;
        s.show_title(saved, None, false, window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    (shell, cx, store, ada, first, sent)
}

/// All that viewing leaves: progress, Continue Watching, marks, what is
/// queued for other devices, the offers to follow and to rate, jobs and
/// preparations.
fn traces(store: &Store, profile: ProfileId) -> String {
    store
        .run_blocking(move |r| {
            let now = torflix_store::now_ms();
            Ok([
                format!("{:?}", r.library(profile)?),
                format!("{:?}", r.continue_watching(profile, 50)?),
                format!("{:?}", r.has_history(profile)?),
                format!("{:?}", r.history(profile, now)?.len()),
                format!("{:?}", r.outbox(profile, 50)?),
                format!("{:?}", r.marks(profile)?),
                format!("{:?}", r.unsent_marks(profile, 50)?),
                format!("{:?}", r.unrated(profile, now)?),
                format!("{:?}", r.follow_offers(profile)?),
                format!("{:?}", r.follows(profile)?),
                format!("{:?}", r.notifications(profile, 50)?),
                format!("{:?}", r.jobs()?),
                format!("{:?}", r.plans()?),
            ]
            .join("\n"))
        })
        .unwrap()
}

/// Watch what plays from its start to its end.
fn watch(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let mut clock = 0.;
    play_through(shell, cx, &mut clock, 0., 599.5);
    end(shell, cx, End::Natural);
}

#[gpui::test]
fn a_trailer_watched_to_its_end_leaves_no_trace(cx: &mut TestAppContext) {
    let (shell, cx, store, ada, first, _sent) = series_page(cx);
    let before = traces(&store, ada);
    cx.simulate_keystrokes("t");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let session = s.session.as_ref().expect("it plays");
        assert_eq!(session.trailer.as_deref(), Some(KEY));
        assert_eq!(session.title.as_ref(), "Coastline · Trailer");
        assert!(session.saving.is_none());
        assert_eq!(s.page, Page::Player);
    });
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 599.5);
    shell.read_with(cx, |s, _| {
        let session = s.session.as_ref().unwrap();
        assert!(session.next.is_none(), "no next episode");
        assert!(session.credits.shown_at.is_none(), "nor its card");
        assert_eq!(s.marks_to_ask(), None);
    });
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none() && s.page == Page::Title);
        assert!(s.autoplay.is_none() && s.next_asks.is_none() && !s.handoff);
        assert!(s.rating_asked.is_none());
        assert_eq!(s.notice.as_ref(), "");
    });
    assert_eq!(traces(&store, ada), before);
    // The same with an episode is seen here, so this test would see it.
    play_work(&shell, cx, first);
    watch(&shell, cx);
    assert_ne!(traces(&store, ada), before);
}

/// Escape and Stop end it, and any other page does: it does not play on
/// where nobody sees it. The keys return to the button they were on.
#[gpui::test]
fn stopping_a_trailer_returns_to_its_page(cx: &mut TestAppContext) {
    let (shell, cx, _store, _, _, sent) = series_page(cx);
    let quits = |sent: &mpsc::Receiver<Action>| sent.try_iter().any(|a| a == Action::Quit);
    let keys_on_button = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, _| {
            s.discover.trailer_focus.is_focused(window)
        })
    };
    // From the page's own keys, back to them.
    cx.simulate_keystrokes("t");
    snapshot(&shell, cx, 1., 1., 90.);
    cx.simulate_keystrokes("escape");
    assert!(quits(&sent), "Escape stops it");
    end(&shell, cx, End::Stopped);
    shell.update_in(cx, |s, window, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.discover.focus.is_focused(window));
    });
    // With the keys on the button: Enter on it, and back to it.
    shell.update_in(cx, |s, window, cx| {
        s.discover.trailer_focus.focus(window, cx)
    });
    press(cx, "enter");
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().is_some_and(|s| s.trailer.is_some()))
    });
    snapshot(&shell, cx, 1., 1., 90.);
    // A trailer has one source and its own tracks: no panels for them.
    for (key, there) in [("o", false), ("l", false), ("v", false), ("i", true)] {
        cx.simulate_keystrokes(key);
        shell.read_with(cx, |s, _| assert_eq!(s.panel.is_some(), there, "{key}"));
    }
    cx.simulate_keystrokes("i");
    cx.simulate_keystrokes("q");
    assert!(quits(&sent));
    end(&shell, cx, End::Stopped);
    assert!(keys_on_button(cx));
    // Home while it plays: it stops, and Home stays.
    cx.simulate_keystrokes("t");
    snapshot(&shell, cx, 1., 1., 90.);
    cx.simulate_keystrokes("h");
    assert!(quits(&sent));
    end(&shell, cx, End::Stopped);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
}

/// A film that plays gives way to the trailer and keeps its place.
#[gpui::test]
fn a_trailer_takes_the_place_of_what_plays(cx: &mut TestAppContext) {
    let (shell, cx, store, ada, first, _sent) = series_page(cx);
    play_work(&shell, cx, first);
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 60.);
    cx.simulate_keystrokes("backspace");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    cx.simulate_keystrokes("t");
    end(&shell, cx, End::Stopped);
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().is_some_and(|s| s.trailer.is_some()))
    });
    end(&shell, cx, End::Stopped);
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    let at = store
        .run_blocking(move |r| Ok(r.progress(ada, first)?.resume_at()))
        .unwrap();
    assert!((50. ..=60.).contains(&at), "{at}");
}

#[gpui::test]
fn a_trailer_that_does_not_play_offers_the_browser(cx: &mut TestAppContext) {
    let (shell, cx, _store, _, _, _sent) = series_page(cx);
    cx.simulate_keystrokes("t");
    shell.update_in(cx, |s, window, cx| {
        let error = "ERROR: [youtube] Way9Dexny3w: Requested format is not available";
        s.handle(Event::Ended(Err(error.into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none() && s.page == Page::Title);
        // No other source is looked for, as it would be for the series.
        let view = s.discover.title.as_ref().unwrap();
        assert!(view.search.is_none() && view.trouble.is_none());
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("The trailer could not be played: YouTube may have changed"),
        "{tree}"
    );
    assert!(cx.opened_url().is_none(), "only when asked");
    click(cx, "failure-retry");
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://www.youtube.com/watch?v=Way9Dexny3w")
    );
    // The trailer can be tried again as before.
    cx.simulate_keystrokes("t");
    shell.read_with(cx, |s, _| assert!(s.session.is_some()));
}

/// Nothing is offered without one, and a title saved before trailers were
/// asked for gets its own once its page opens, once.
#[gpui::test]
fn a_title_saved_without_its_trailers_gets_them(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let (store, saved) = catalog_store(film(), Vec::new(), None);
    let id = saved.id;
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let open = |cx: &mut VisualTestContext| {
        let saved = store.run_blocking(move |r| Ok(r.catalog(id)?.unwrap()));
        shell.update_in(cx, |s, window, cx| {
            s.show_title(saved.unwrap(), None, false, window, cx)
        });
        cx.run_until_parked();
    };
    let offered = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("title-trailer").is_some()
    };
    open(cx);
    assert!(!offered(cx), "without a token nothing is asked");
    cx.simulate_keystrokes("t");
    shell.read_with(cx, |s, _| assert!(s.session.is_none()));
    shell.update(cx, |s, _| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.read_videos = |_, _, kind, _| {
            assert_eq!(kind, TitleKind::Movie);
            ASKED.fetch_add(1, Ordering::SeqCst);
            Ok(vec![
                trailer("de-trailer1", "de"),
                trailer("en-trailer1", "en"),
            ])
        };
    });
    open(cx);
    assert!(offered(cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.trailer().unwrap().key, "en-trailer1")
    });
    open(cx);
    assert_eq!(ASKED.load(Ordering::SeqCst), 1, "kept with the title");
    // Another profile's languages choose another of them.
    shell.update(cx, |s, _| {
        s.settings.audio_languages = vec!["de".into()];
        assert_eq!(s.trailer().unwrap().key, "de-trailer1");
    });
    // None at all: nothing is offered, and T does nothing.
    store.run_blocking(move |r| r.save_videos(id, &[])).unwrap();
    open(cx);
    assert!(!offered(cx));
    assert_eq!(ASKED.load(Ordering::SeqCst), 1, "that there is none, too");
}

#[gpui::test]
fn the_trailer_button_fits_any_window(cx: &mut TestAppContext) {
    let (shell, cx, ..) = series_page(cx);
    for width in [420., 900., 1280.] {
        cx.simulate_resize(size(px(width), px(640.)));
        for text in [100, 175] {
            shell.update(cx, |s, cx| {
                s.settings.text_size = text;
                cx.notify();
            });
            cx.run_until_parked();
            let at = format!("{width}, {text}%");
            let button = cx.debug_bounds("title-trailer").expect(&at);
            assert!(
                button.left() >= px(0.) && button.right() <= px(width),
                "{button:?} at {at}"
            );
            for other in ["title-play", "watchlist", "favorite", "rate"] {
                let other = cx.debug_bounds(other).expect(other);
                assert!(!button.intersects(&other), "{at}");
            }
        }
    }
}
