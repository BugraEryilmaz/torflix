//! Every wait, end and failure leads somewhere, and nothing that was given
//! up on comes back.

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use torflix_core::policy::release::Confidence;
use torflix_core::policy::watch::End;
use torflix_providers::Kind;
use torflix_providers::search::Event as SearchEvent;
use torflix_providers::tmdb::Hit;

use super::journey::*;
use super::motion::press;
use super::*;

/// The next episode is asked for and given up while it is looked up, and
/// another title is opened: the late answer starts nothing over it.
#[gpui::test]
fn a_late_next_episode_never_takes_over_another_opening(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    super::click(cx, "next-episode");
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx);
        assert!(s.handoff && s.session.is_none());
        // The answer is on its way. Escape, and Play on something else.
        s.end_handoff(window, cx);
        s.hold_opening("Night Boat".into(), window, cx);
        assert!(s.handoff);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.session.is_none(), "nothing took over");
        assert_eq!(s.holding.as_ref().map(|h| h.as_ref()), Some("Night Boat"));
    });
}

/// A slow start offers its sources on the opening card itself: the arrows
/// and Enter choose one, Stop keeps its place throughout, and one that
/// fails comes back to the list with why.
#[gpui::test]
fn another_source_is_chosen_on_the_opening_screen(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[episode(1, "Pilot", Some("2020-01-01"), None)],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let (_answer, events) = async_channel::unbounded();
    shell.update_in(cx, |s, window, cx| {
        s.device.torrents_allowed = true;
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events));
        s.discover.mute_sources = true;
        s.show_title(saved, None, false, window, cx);
        s.play_title(window, cx);
    });
    cx.run_until_parked();
    let stop = cx.debug_bounds("handoff-stop").expect("Stop");
    let wait = |cx: &mut VisualTestContext| {
        for _ in 0..16 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
    };
    wait(cx);
    // Nothing found yet: it says so, still on the card, and goes on looking.
    super::click(cx, "handoff-sources");
    let tree = a11y(cx);
    assert!(tree.contains("Looking for sources"), "{tree}");
    assert_eq!(cx.debug_bounds("handoff-stop"), Some(stop));
    shell.update_in(cx, |s, window, cx| {
        let found = |name: &str, letter, seeders| {
            candidate(name, letter, "torznab", seeders, Confidence::High)
        };
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates: vec![
                    found("Coastline.S01E01.1080p.WEB", 'a', 40),
                    found("Coastline.S01E01.720p.WEB", 'b', 30),
                ],
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
    });
    cx.run_until_parked();
    let held = |cx: &mut VisualTestContext| {
        assert_eq!(
            cx.debug_bounds("handoff-stop"),
            Some(stop),
            "Stop stays put"
        );
        assert!(cx.debug_bounds("title-play").is_none(), "not on the page");
    };
    held(cx);
    assert!(cx.debug_bounds("handoff-source-1").is_some());
    shell.read_with(cx, |s, _| assert!(!s.starting(), "it is asked, not begun"));
    let tree = a11y(cx);
    assert!(tree.contains("Choose a source to play"), "{tree}");
    press(cx, "down");
    press(cx, "enter");
    let trying = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
            search.adding.as_ref().map(|(c, ..)| c.name.clone())
        })
    };
    assert_eq!(trying(cx).as_deref(), Some("Coastline.S01E01.720p.WEB"));
    held(cx);
    assert!(cx.debug_bounds("handoff-pick").is_none(), "it is tried now");
    // The wait counts from the choice, not from the first press.
    assert!(cx.debug_bounds("handoff-sources").is_none());
    shell.update_in(cx, |s, window, cx| {
        s.candidate_failed("no peers".into(), window, cx)
    });
    cx.run_until_parked();
    held(cx);
    assert!(cx.debug_bounds("handoff-pick").is_some());
    let tree = a11y(cx);
    assert!(tree.contains("That source did not work"), "{tree}");
    super::click(cx, "handoff-source-0");
    assert_eq!(trying(cx).as_deref(), Some("Coastline.S01E01.1080p.WEB"));
    wait(cx);
    super::click(cx, "handoff-sources");
    assert_eq!(trying(cx), None, "let go for the list");
    held(cx);
    press(cx, "escape");
    shell.read_with(cx, |s, _| {
        assert!(!s.handoff && s.discover.picking.is_none());
        assert_eq!(s.page, Page::Title);
    });
}

fn hits(ids: std::ops::RangeInclusive<u64>, kind: Kind) -> Vec<Hit> {
    ids.map(|id| Hit {
        id,
        kind,
        name: format!("Night {id}"),
        year: None,
        overview: String::new(),
        poster: None,
    })
    .collect()
}

/// With series chosen, more of a search is more series, and the end of
/// them is said.
#[gpui::test]
fn more_of_a_search_is_more_of_what_is_shown(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, page| {
            Ok(match (kind, page) {
                (None, 1) => {
                    let mut both = hits(1..=20, Kind::Movie);
                    both.extend(hits(1..=20, Kind::Series));
                    both
                }
                (None, _) => hits(21..=40, Kind::Movie),
                (Some(Kind::Series), 2) => hits(21..=23, Kind::Series),
                _ => Vec::new(),
            }
            .into())
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    super::click(cx, "filter-series");
    let shown = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            assert!(s.discover.hits.iter().all(|h| h.kind == Kind::Series));
            s.discover.hits.len()
        })
    };
    assert_eq!(shown(cx), 20);
    let more = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
        cx.run_until_parked();
    };
    more(cx);
    assert_eq!(shown(cx), 23);
    assert!(cx.debug_bounds("browse-ended").is_none());
    more(cx);
    assert_eq!(shown(cx), 23);
    let tree = a11y(cx);
    assert!(
        tree.contains("TMDB has no more series for “night”."),
        "{tree}"
    );
    // Everything again: its own next page.
    super::click(cx, "filter-all");
    more(cx);
    shell.read_with(cx, |s, _| assert_eq!(s.discover.hits.len(), 63));
}

/// A genre TMDB lists nothing for says so, with the way back beside it.
#[gpui::test]
fn an_empty_genre_says_so(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.show_discover(window, cx);
        s.choose_genre(Some("Western".into()), window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Popular Western on TMDB"), "{tree}");
    assert!(cx.debug_bounds("results-empty").is_some());
    super::click(cx, "results-clear");
    shell.read_with(cx, |s, _| {
        assert!(s.discover.browsing.is_none() && s.discover.genre.is_none())
    });
}

/// Follow and Favorite are reached with Tab, and act on Space.
#[gpui::test]
fn a_titles_toggles_take_the_keys(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[episode(1, "Pilot", Some("2020-01-01"), None)],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    let mut met = Vec::new();
    for _ in 0..14 {
        press(cx, "tab");
        let at = focused_label(cx);
        if at == "Favorite" {
            press(cx, "space");
            cx.run_until_parked();
        }
        met.push(at);
    }
    assert!(met.iter().any(|l| l.starts_with("Follow")), "{met:?}");
    assert!(met.iter().any(|l| l == "Favorite"), "{met:?}");
    let ada = store.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let feedback = store.run_blocking(move |r| r.feedback(ada)).unwrap();
    assert!(feedback.iter().any(|f| f.favorite), "Space chose it");
}

/// A torrent's files arrive while the viewer types elsewhere on the page:
/// the keys stay where they are.
#[gpui::test]
fn a_found_torrent_leaves_the_keys_alone(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let arrive = |moved: bool, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.device.torrents_allowed = true;
            s.show_import(window, cx);
            s.import.link.focus.focus(window, cx);
            s.import.asked_from(window, cx);
            if moved {
                s.import.title.focus.focus(window, cx);
            }
            s.resolved(Ok(pack('a')), window, cx);
            (
                s.import.title.focus.is_focused(window),
                s.import.focus.is_focused(window),
            )
        })
    };
    assert_eq!(arrive(true, cx), (true, false));
    assert_eq!(arrive(false, cx), (false, true));
}

/// News of a finished download whose file is gone leads to Downloads,
/// which has the way on, and offers no Play that cannot work.
#[gpui::test]
fn news_of_a_lost_download_leads_to_downloads(cx: &mut TestAppContext) {
    use torflix_core::policy::download::State;
    let (store, first, _second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let (download, _) = r.start_download(ada, first, &path)?;
            r.complete_download(download.id, &[])?;
            r.notify(
                ada,
                &format!("download:{}", download.id),
                "download",
                "Downloaded: Coastline S1 E1",
                "It plays from this computer.",
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let gone = |state, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.downloads.list[0].state = state;
            cx.notify();
        });
        cx.run_until_parked();
        a11y(cx)
    };
    let tree = gone(State::Complete, cx);
    assert!(tree.contains("Play Downloaded: Coastline"), "{tree}");
    let tree = gone(State::Missing, cx);
    assert!(
        tree.contains("Its file is not where it was saved"),
        "{tree}"
    );
    assert!(tree.contains("File missing"), "{tree}");
    assert!(!tree.contains("Play Downloaded: Coastline"), "{tree}");
    super::click(cx, "notification-play-0");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Downloads));
    // Off the list since: there is no row to lead to, and its title plays
    // from the library if it is there.
    shell.update_in(cx, |s, window, cx| {
        s.show_activity(window, cx);
        s.downloads.list.clear();
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(tree.contains("Removed since"), "{tree}");
    assert!(!tree.contains("Open Downloads. Downloaded"), "{tree}");
}

/// At its limit a field keeps what is selected when nothing of what would
/// replace it fits.
#[gpui::test]
fn what_does_not_fit_replaces_nothing(cx: &mut TestAppContext) {
    // As long as a link may be.
    const LINK: usize = 8192;
    let (shell, cx) = open(cx, 0);
    shell.update_in(cx, |s, window, cx| {
        s.show_import(window, cx);
        let field = &mut s.import.link;
        field.text = "a".repeat(LINK);
        field.focus.focus(window, cx);
    });
    // The last letter selected, and one emoji of five code points.
    cx.simulate_keystrokes("end shift-left");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("👨‍👩‍👧".into()));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    shell.update(cx, |s, _| {
        assert_eq!(s.import.link.text, "a".repeat(LINK));
    });
    cx.simulate_keystrokes("b");
    shell.update(cx, |s, _| {
        assert!(s.import.link.text.ends_with("ab"), "still selected")
    });
}

/// Sync now says it is under way with something that moves until the pass
/// is over, and a request that fails says so plainly with Try again.
#[gpui::test]
fn sync_says_how_it_goes(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            r.link_sync(ada, "https://sync.example.org", "space", 1)?;
            r.finish_review(ada, &std::collections::HashSet::new())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _ = shell.update(cx, |s, _| {
        s.credentials
            .set(&crate::sync::credential_name("space", 1), "key")
    });
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx)
    });
    cx.run_until_parked();
    super::click(cx, "sync-now");
    let tree = a11y(cx);
    assert!(tree.contains("Syncing…"), "{tree}");
    shell.read_with(cx, |s, _| assert!(s.settings_page.sync.syncing.is_some()));
    shell.update_in(cx, |s, window, cx| {
        let profile = s.profile.as_ref().unwrap().id;
        let changed = false;
        s.synced(crate::sync::Synced { profile, changed }, window, cx)
    });
    cx.run_until_parked();
    assert!(!a11y(cx).contains("Syncing…"));
    // No answer at all is not waited for without end.
    super::click(cx, "sync-now");
    cx.executor().advance_clock(Duration::from_secs(91));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("cannot be reached"), "{tree}");
    assert!(!tree.contains("no answer in"), "{tree}");
    super::click(cx, "sync-trouble-details");
    assert!(a11y(cx).contains("no answer in"));
    super::click(cx, "sync-again");
    shell.read_with(cx, |s, _| {
        let panel = &s.settings_page.sync;
        assert!(panel.syncing.is_some() && panel.trouble.is_none());
    });
}
