//! An answer that comes late acts only on what it was asked for, and what
//! is tried can be called off where it is said to be under way.

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use torflix_providers::meta::Found;
use torflix_providers::tmdb::Hit;
use torflix_providers::{Failure, Kind};

use super::journey::*;
use super::motion::press;
use super::*;

fn settle(store: &Store, cx: &mut VisualTestContext) {
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// News from the background brings Home up to date under the keys, which
/// stay on the tab they are on.
#[gpui::test]
fn news_leaves_the_keys_on_the_tab(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    for _ in 0..12 {
        if focused_label(cx) == "Downloads" {
            break;
        }
        press(cx, "tab");
    }
    assert_eq!(focused_label(cx), "Downloads");
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    settle(&store, cx);
    assert_eq!(focused_label(cx), "Downloads");
    // With a title to go to, they go to it.
    shell.update_in(cx, |s, window, cx| {
        s.refresh(Some(first.0 as u64), window, cx)
    });
    settle(&store, cx);
    assert_ne!(focused_label(cx), "Downloads");
}

/// The library is read for a Play that was given up: whether it comes or
/// fails, what opens since goes on, and nothing is said of the first.
#[gpui::test]
fn a_given_up_play_leaves_the_next_one_alone(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    for fails in [false, true] {
        if fails {
            store.close_blocking();
        }
        for given_up in [true, false] {
            shell.update_in(cx, |s, window, cx| {
                s.failure = None;
                s.page = Page::Title;
                s.play_saved(first.0 as u64, window, cx);
                if given_up {
                    s.discover.cancel_adding();
                    assert!(!s.discover.loading_saved);
                    s.discover.loading_saved = true;
                }
                s.handoff = true;
            });
            if !fails {
                settle(&store, cx);
            }
            cx.run_until_parked();
            shell.update_in(cx, |s, window, cx| {
                let case = format!("fails {fails}, given up {given_up}");
                assert_eq!(s.discover.loading_saved, given_up, "{case}");
                if given_up {
                    assert!(s.handoff && s.session.is_none(), "{case}");
                    assert!(s.failure.is_none(), "{case}");
                } else if fails {
                    assert!(!s.handoff && s.failure.is_some(), "{case}");
                }
                s.discover.loading_saved = false;
                s.session = None;
                s.end_handoff(window, cx);
            });
            cx.run_until_parked();
        }
    }
}

/// The notice of a download taken off the list plays the title it was of,
/// and not another by the same name.
#[gpui::test]
fn a_removed_downloads_notice_plays_its_own_title(cx: &mut TestAppContext) {
    let (store, _first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let key = format!("download:77:{}", second.0);
            // Its name is the other episode's.
            r.notify(ada, &key, "download", "Downloaded: Pilot", "It plays")?;
            r.notify(
                ada,
                "download:78",
                "download",
                "Downloaded: Lies",
                "It plays",
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    settle(&store, cx);
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    let plays: Vec<&'static str> = ["notification-play-0", "notification-play-1"]
        .into_iter()
        .filter(|id| cx.debug_bounds(id).is_some())
        .collect();
    let [play] = plays[..] else {
        panic!("one of the two is known: {plays:?}");
    };
    super::click(cx, play);
    assert_eq!(playing(&shell, cx), Some(second));
}

fn hits(ids: std::ops::RangeInclusive<u64>, kind: Kind) -> Found {
    ids.map(|id| Hit {
        id,
        kind,
        name: format!("Night {id}"),
        year: None,
        overview: String::new(),
        poster: None,
    })
    .collect::<Vec<_>>()
    .into()
}

/// The way to ask again says it is asking where it was pressed, and names
/// what is missing.
#[gpui::test]
fn asking_again_is_answered_where_it_was_pressed(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, _| {
            Ok(Found {
                missing: vec![Kind::Movie],
                ..match kind {
                    Some(Kind::Movie) => Found::default(),
                    _ => hits(1..=4, Kind::Series),
                }
            })
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Some movies did not load."), "{tree}");
    let before = cx.debug_bounds("browse-again").expect("the way on");
    shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
    frame(cx);
    let busy = cx.debug_bounds("browse-again-busy").expect("under way");
    assert_eq!(busy.origin, before.origin);
    cx.run_until_parked();
    assert!(cx.debug_bounds("browse-again-busy").is_none());
    assert!(cx.debug_bounds("browse-again").is_some());
}

/// More of a list did not load, and is being asked for again when another
/// filter is chosen: back on it, that it did not load is still said.
#[gpui::test]
fn a_page_that_failed_is_still_said_after_another_filter(cx: &mut TestAppContext) {
    use torflix_core::catalog::TitleKind;
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, kind, page| match page {
            1 => Ok(hits(1..=20, kind.unwrap_or(Kind::Movie))),
            _ => Err(torflix_providers::Error {
                provider: "tmdb",
                failure: Failure::Status(503),
                body: String::new(),
            }),
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.run_until_parked();
    let choose = |kind, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.choose_kind(kind, window, cx));
    };
    choose(Some(TitleKind::Movie), cx);
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.discover.browse.failed));
    shell.update_in(cx, |s, window, cx| {
        s.browse_more(window, cx);
        assert!(s.discover.browse.asking);
        s.choose_kind(Some(TitleKind::Series), window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(!s.discover.browse.failed));
    choose(Some(TitleKind::Movie), cx);
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.discover.browse.failed && !s.discover.browse.asking)
    });
}

/// An indexer is asked before it is added: one that does not answer is not
/// kept unless wanted, and what was typed stays to be corrected.
#[gpui::test]
fn an_indexer_is_asked_before_it_is_added(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1280.), px(2400.)));
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("s");
    let refused: crate::ui::source_settings::CheckIndexer = |_, _, _| {
        Err(torflix_providers::Error {
            provider: "torznab",
            failure: Failure::Unauthorized,
            body: String::new(),
        })
    };
    shell.update_in(cx, |s, _, cx| {
        s.choose_category(crate::ui::settings::Category::Sources, cx);
        s.check_indexer = refused;
        s.settings_page.unfolded.insert("add-indexer");
        let fields = &mut s.settings_page.sources;
        fields.torznab_label.text = "Home".into();
        fields.torznab_url.text = "http://127.0.0.1:9117/api".into();
        fields.torznab_key.text = "wrong".into();
        s.add_torznab(cx);
        // Pressed twice, it is asked once.
        s.add_torznab(cx);
    });
    frame(cx);
    assert!(
        cx.debug_bounds("add-torznab").is_none(),
        "it is being asked"
    );
    cx.run_until_parked();
    let kept = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            crate::sources::Saved::load(&s.credentials).torznab.len()
        })
    };
    assert_eq!(kept(cx), 0);
    let tree = a11y(cx);
    assert!(
        tree.contains("Home was not added: it refused the API key."),
        "{tree}"
    );
    // Said under the button that was pressed.
    let said = cx.debug_bounds("sources-settings-status").expect("why");
    let add = cx.debug_bounds("add-torznab").expect("Add");
    assert!(said.top() >= add.bottom() && said.top() < add.bottom() + px(24.));
    // The key is read out as a password.
    assert!(tree.contains("PasswordInput"), "{tree}");
    assert!(cx.debug_bounds("add-torznab-anyway").is_some());
    // Something else typed since is not what "anyway" would add.
    shell.update(cx, |s, cx| {
        s.settings_page.sources.torznab_key.text = "right".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("add-torznab-anyway").is_none());
    shell.update(cx, |s, cx| {
        assert_eq!(
            s.settings_page.sources.torznab_url.text,
            "http://127.0.0.1:9117/api"
        );
        s.settings_page.sources.torznab_key.text = "wrong".into();
        cx.notify();
    });
    cx.run_until_parked();
    super::click(cx, "add-torznab-anyway");
    assert_eq!(kept(cx), 1);
    // One that answers is kept, and that it answers is said.
    shell.update(cx, |s, cx| {
        s.check_indexer = |_, _, _| Ok(());
        let fields = &mut s.settings_page.sources;
        assert!(fields.torznab_url.text.is_empty());
        fields.torznab_label.text = "Away".into();
        fields.torznab_url.text = "http://127.0.0.1:9118/api".into();
        s.add_torznab(cx);
    });
    cx.run_until_parked();
    assert_eq!(kept(cx), 2);
    shell.read_with(cx, |s, _| {
        let said = &s.settings_page.sources.status;
        assert!(said.contains("Away is added, and it answers."), "{said}");
    });
}

/// A switch that waits for its source is called off over the picture: what
/// plays goes on, and what the other source says later is not taken.
#[gpui::test]
fn a_switch_is_called_off_while_it_waits(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    let begin = |cx: &mut VisualTestContext| {
        let pending = crate::ui::switching::Pending {
            cancel: Default::default(),
            settled: Default::default(),
            token: "switch-1".into(),
            label: "2160p · HEVC".into(),
            info_hash: "b".repeat(40),
            file: 0,
            origin: None,
            delays: Vec::new(),
        };
        let held = (pending.cancel.clone(), pending.settled.clone());
        shell.update(cx, |s, cx| {
            let switcher = &mut s.session.as_mut().unwrap().switcher;
            switcher.status = "Switching to 2160p · HEVC".into();
            switcher.pending = Some(pending);
            cx.notify();
        });
        cx.run_until_parked();
        held
    };
    let _ = sent.try_iter().count();
    let (cancel, settled) = begin(cx);
    super::click(cx, "switch-cancel");
    assert!(cancel.is_cancelled() && settled.load(Ordering::SeqCst));
    assert!(cx.debug_bounds("switch-cancel").is_none());
    shell.read_with(cx, |s, _| {
        let session = s.session.as_ref().expect("it plays on");
        assert!(session.switcher.pending.is_none() && session.switcher.status.is_empty());
        assert!(!session.switcher.cancel.is_cancelled());
    });
    assert!(sent.try_iter().all(|a| a != Action::Quit));
    // The player was handed the source first: it is too late to call off.
    let (cancel, settled) = begin(cx);
    settled.store(true, Ordering::SeqCst);
    shell.update_in(cx, |s, window, cx| s.cancel_switch(window, cx));
    assert!(!cancel.is_cancelled());
    shell.read_with(cx, |s, _| {
        assert!(s.session.as_ref().unwrap().switcher.pending.is_some())
    });
}

/// The next episode's card sent away fades where it stood, out of reach;
/// with less motion it is gone at once.
#[gpui::test]
fn the_credits_card_fades_when_it_is_sent_away(cx: &mut TestAppContext) {
    for still in [false, true] {
        let (store, first, _second) = two_episodes();
        let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
        cx.update(|_, cx| cx.set_reduce_motion(still));
        let _sent = fake_player(&shell, cx);
        let mut clock = 0.;
        play_work(&shell, cx, first);
        play_through(&shell, cx, &mut clock, 0., 30.);
        play_through(&shell, cx, &mut clock, 555.5, 562.);
        // Come to rest where it stands.
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx);
        let card = cx.debug_bounds("credits-card").expect("the card");
        shell.update_in(cx, |s, _, cx| s.watch_credits(cx));
        frame(cx);
        let leaving = cx.debug_bounds("credits-leaving");
        assert_eq!(leaving.is_none(), still);
        if let Some(leaving) = leaving {
            assert_eq!(leaving.origin, card.origin);
        }
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("credits-leaving").is_none());
        assert!(cx.debug_bounds("credits-card").is_none());
    }
}

/// A series with nothing left to watch is still a press from its page.
#[gpui::test]
fn a_caught_up_series_opens_from_activity(cx: &mut TestAppContext) {
    let (store, _first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.mark_episodes(ada, coastline, &[(1, 1), (1, 2)], true)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(&store, cx);
    super::click(cx, "caught-up-0");
    settle(&store, cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert_eq!(
            s.discover.title.as_ref().unwrap().catalog.title.name,
            "Coastline"
        );
    });
}

/// An episode that is here is next, whatever is known of when it aired.
#[gpui::test]
fn a_saved_episode_without_a_date_is_next(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    store
        .run_blocking(|r| {
            r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", None, None),
                ],
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    super::click(cx, "next-episode");
    end(&shell, cx, torflix_core::policy::watch::End::Stopped);
    assert_eq!(playing(&shell, cx), Some(second));
}

/// Two long names that begin alike are told apart on the profile screen.
#[gpui::test]
fn a_long_profile_name_is_whole_on_its_tile(cx: &mut TestAppContext) {
    let store = memory_store();
    store
        .run_blocking(|r| {
            r.create_profile("Alexandra and the children, upstairs")?;
            r.create_profile("Alexandra and the children, downstairs")?;
            r.create_profile("Bo")
        })
        .unwrap();
    let (_shell, cx) = open_store(cx, store, 0, None);
    let whole = |cx: &mut VisualTestContext, id: &'static str| cx.debug_bounds(id);
    let tile = cx.debug_bounds("profile-tile-0").expect("the tile");
    let name = whole(cx, "profile-full-0").expect("cut short");
    assert!(name.top() >= tile.top() && name.bottom() <= tile.bottom());
    assert!(whole(cx, "profile-full-1").is_some());
    assert!(whole(cx, "profile-full-2").is_none(), "it fits");
}
