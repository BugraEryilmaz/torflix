//! Home beyond the library, offline: what to watch next, suggestions with
//! reasons and feedback, the next-episode countdown, and the whole way from
//! a suggestion to the next episode without a torrent URL.

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind, ids};
use torflix_core::policy::release::Confidence;
use torflix_core::policy::watch::End;
use torflix_player::{Action, Snapshot};
use torflix_providers::search::Event as SearchEvent;
use torflix_store::{CatalogLink, Find, Mark, POPULAR, Store, TitleRef, What, seed_name};

use super::{
    a11y, candidate, film, memory_store, open, open_store, pack, play_through, session_on,
    snapshot, two_profiles,
};
use crate::ui::home::{Page, Shell};
use crate::ui::playback::Event;

const DAY: i64 = 86_400_000;

pub(super) fn series(name: &str, tmdb: &str) -> CatalogTitle {
    CatalogTitle {
        kind: TitleKind::Series,
        name: name.into(),
        runtime: Some(50),
        genres: vec!["Drama".into(), "Mystery".into()],
        ids: vec![ExternalId {
            provider: ids::TMDB_TV.into(),
            value: tmdb.into(),
        }],
        releases: Vec::new(),
        ..film()
    }
}

fn movie(name: &str, tmdb: u64) -> CatalogTitle {
    CatalogTitle {
        name: name.into(),
        ids: vec![ExternalId {
            provider: ids::TMDB_MOVIE.into(),
            value: tmdb.to_string(),
        }],
        ..film()
    }
}

pub(super) fn episode(
    number: u32,
    name: &str,
    date: Option<&str>,
    stamp_ms: Option<i64>,
) -> CatalogEpisode {
    CatalogEpisode {
        season: 1,
        number: Some(number),
        name: name.into(),
        date: date.map(str::to_owned),
        stamp_ms,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    }
}

fn suggested(kind: TitleKind, tmdb_id: u64, name: &str, genres: &[&str]) -> TitleRef {
    TitleRef {
        kind,
        tmdb_id,
        name: name.into(),
        year: Some(2021),
        overview: String::new(),
        poster: None,
        genres: genres.iter().map(|g| (*g).to_owned()).collect(),
    }
}

/// A store with Ada, who has seen the welcome unless `fresh`, with torrents
/// allowed and no source providers, so nothing reaches the network.
pub(super) fn ada_store(fresh: bool) -> (Store, torflix_core::ProfileId) {
    let store = memory_store();
    let ada = store
        .run_blocking(move |r| {
            let ada = r.create_profile("Ada")?.id;
            let mut settings = r.profile_settings(ada)?;
            settings.started = !fresh;
            r.save_profile_settings(ada, &settings)?;
            let mut device = r.device_settings()?;
            device.archive_search = false;
            device.peertube_hosts.clear();
            device.torrents_allowed = true;
            r.save_device_settings(&device)?;
            Ok(ada)
        })
        .unwrap();
    (store, ada)
}

/// Where the card titled `title` is on the shelf titled `shelf`.
fn card(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    shelf: &str,
    title: &str,
) -> Option<(usize, usize)> {
    shell.read_with(cx, |s, _| {
        let at = s.shelves.iter().position(|x| x.title == shelf)?;
        let item = s.shelves[at]
            .works
            .iter()
            .position(|w| w.title.as_ref() == title)?;
        Some((at, item))
    })
}

fn shelf_titles(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    shell.read_with(cx, |s, _| s.shelves.iter().map(|x| x.title).collect())
}

fn choose(shell: &Entity<Shell>, cx: &mut VisualTestContext, shelf: &str, title: &str) {
    let (at, item) = card(shell, cx, shelf, title).unwrap_or_else(|| panic!("{title} on {shelf}"));
    shell.update_in(cx, |s, window, cx| s.select(at, item, window, cx));
    cx.run_until_parked();
}

fn label(shell: &Entity<Shell>, cx: &mut VisualTestContext, shelf: &str, title: &str) -> String {
    let (at, item) = card(shell, cx, shelf, title).unwrap_or_else(|| panic!("{title} on {shelf}"));
    shell.read_with(cx, |s, _| s.shelves[at].works[item].label().to_string())
}

pub(super) fn end(shell: &Entity<Shell>, cx: &mut VisualTestContext, how: End) {
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(how)), window, cx)
    });
    cx.run_until_parked();
}

pub(super) fn playing(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> Option<torflix_core::WorkId> {
    shell.read_with(cx, |s, _| {
        s.session.as_ref()?.saving.as_ref().map(|x| x.work)
    })
}

pub(super) fn fake_player(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> std::sync::mpsc::Receiver<Action> {
    let (actions, sent) = std::sync::mpsc::channel();
    shell.update(cx, |s, _| s.fake_player = Some(actions));
    sent
}

/// A series that airs is told of in days on Home, its page and Activity,
/// and all three are right again once the viewer's midnight has passed,
/// with nothing else happening meanwhile.
#[gpui::test]
fn the_days_to_an_episode_count_down_at_midnight(cx: &mut TestAppContext) {
    use crate::ui::status::{clock::Clock, now_ms, today};
    let clock = Clock::noon();
    let days = |n: i64| today(now_ms()).saturating_add(jiff::Span::new().days(n));
    let evening = |n: i64| {
        let at = days(n).at(21, 0, 0, 0);
        let at = at.to_zoned(jiff::tz::TimeZone::system()).unwrap();
        at.timestamp().as_millisecond()
    };
    let far = days(31).strftime("%a %-d %b").to_string();
    let shows = [
        ("Harbour", None, Some(evening(3))),
        ("Coastline", Some(days(4).to_string()), None),
        ("Lantern", None, Some(evening(31))),
    ];
    let (store, ada) = ada_store(false);
    let harbour = store
        .run_blocking(move |r| {
            let mut ids = Vec::new();
            for (i, (name, date, stamp)) in shows.into_iter().enumerate() {
                let next = episode(1, "Storm", date.as_deref(), stamp);
                let id = r.save_catalog(&series(name, &(100 + i).to_string()), &[next])?;
                r.follow(ada, id)?;
                ids.push(id);
            }
            Ok(r.catalog(ids[0])?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let coming = |cx: &mut VisualTestContext, said: [&str; 3]| {
        for (name, said) in ["Harbour", "Coastline", "Lantern"].into_iter().zip(said) {
            let label = label(&shell, cx, "Coming Soon", name);
            let card = format!("{name}, S1 E1 · Storm, {said}, opens its page");
            assert_eq!(label, card);
        }
    };
    let day_passes = |cx: &mut VisualTestContext, hours: u64| {
        clock.pass(Duration::from_secs(hours * 3_600));
        cx.executor().advance_clock(Duration::from_secs(61));
        cx.run_until_parked();
    };
    // What the window shows, without asking it to draw again.
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility is active")
    };
    coming(cx, ["In 3 days", "In 4 days", &far]);
    day_passes(cx, 13);
    coming(cx, ["In 2 days", "In 3 days", "In 30 days"]);

    shell.update_in(cx, |s, window, cx| {
        s.show_title(harbour, None, false, window, cx)
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Storm · Airs in 2 days at 21:00"), "{tree}");
    assert!(
        tree.contains("Next: S1 E1 · Storm. Airs in 2 days. At 21:00 your time"),
        "{tree}"
    );
    day_passes(cx, 24);
    let tree = shown(cx);
    assert!(tree.contains("Storm · Airs tomorrow at 21:00"), "{tree}");
    assert!(tree.contains("Storm. Airs tomorrow. At 21:00"), "{tree}");
    // Home behind it is right when the viewer comes back to it.
    coming(cx, ["Tomorrow", "In 2 days", "In 29 days"]);

    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Storm. Airs tomorrow. At 21:00"), "{tree}");
    day_passes(cx, 24);
    let tree = shown(cx);
    assert!(tree.contains("Storm. Airs today. At 21:00"), "{tree}");
    coming(cx, ["Today", "Tomorrow", "In 28 days"]);
}

#[gpui::test]
fn home_lists_next_new_and_coming_episodes_offline(cx: &mut TestAppContext) {
    let now = torflix_store::now_ms();
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            let coastline = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                    episode(3, "The Pier", None, Some(now - 2 * DAY)),
                ],
            )?;
            let harbour = r.save_catalog(
                &series("Harbour", "200"),
                &[
                    episode(1, "Arrival", Some("2020-01-01"), None),
                    episode(2, "Storm", None, Some(now + 3 * DAY)),
                ],
            )?;
            for id in [coastline, harbour] {
                r.follow(ada, id)?;
                r.mark_episodes(ada, id, &[(1, 1)], true)?;
            }
            r.save_find(
                coastline,
                (1, 3),
                &Find {
                    release: "Coastline.S01E03.1080p.WEB".into(),
                    quality: "1080p".into(),
                    providers: vec!["torznab".into()],
                    info_hash: None,
                    found_ms: now,
                },
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    assert_eq!(
        shelf_titles(&shell, cx),
        ["Up Next", "Newly Available", "Coming Soon", "Library"]
    );
    let next = label(&shell, cx, "Up Next", "Coastline");
    assert!(next.contains("S1 E2 · Lies"), "{next}");
    assert!(next.contains("opens its page"), "{next}");
    let newly = label(&shell, cx, "Newly Available", "Coastline");
    assert!(newly.contains("S1 E3 · The Pier · 1080p, New"), "{newly}");
    let coming = label(&shell, cx, "Coming Soon", "Harbour");
    assert!(coming.contains("Harbour, S1 E2 · Storm, "), "{coming}");

    // Enter on Up Next opens the series at that episode, from the database.
    choose(&shell, cx, "Up Next", "Coastline");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.link().episode, Some((1, 2)));
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("E1 · Pilot · Aired 1 Jan 2020 · Watched"),
        "{tree}"
    );
    assert!(tree.contains("E2 · Lies · "), "{tree}");
    assert!(tree.contains("Available"), "{tree}");

    // T opens a Coming Soon card's page too.
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    choose(&shell, cx, "Coming Soon", "Harbour");
    cx.simulate_keystrokes("t");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.catalog.title.name, "Harbour");
        assert_eq!(view.link().episode, Some((1, 2)));
    });
}

/// An episode begun on another device is under Continue Watching alone, and
/// a later one of its series is still news.
#[gpui::test]
fn an_episode_begun_elsewhere_leaves_newer_ones_on_home(cx: &mut TestAppContext) {
    let now = torflix_store::now_ms();
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            let coastline = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "The Pier", None, Some(now - 2 * DAY)),
                ],
            )?;
            r.follow(ada, coastline)?;
            let find = Find {
                release: "Coastline.S01E02.1080p.WEB".into(),
                quality: "1080p".into(),
                providers: vec!["torznab".into()],
                info_hash: None,
                found_ms: now,
            };
            r.save_find(coastline, (1, 2), &find)?;
            r.link_sync(ada, "https://sync.example", "Home", 1)?;
            r.finish_review(ada, &Default::default())?;
            let begun = torflix_sync_protocol::Record {
                key: torflix_sync_protocol::episode_key(100, 1, 1),
                revision: 1,
                generation: 0,
                position_ms: 600_000,
                duration_ms: Some(2_400_000),
                watched: false,
                activity_ms: now,
            };
            let state = torflix_sync_protocol::State {
                revision: 1,
                records: vec![begun],
            };
            r.sync_merge(ada, &state, None)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    assert_eq!(
        shelf_titles(&shell, cx),
        ["Continue Watching", "Newly Available", "Library"]
    );
    let begun = label(&shell, cx, "Continue Watching", "Coastline");
    assert!(
        begun.contains("S1 E1 · Pilot") && begun.contains("25% watched"),
        "{begun}"
    );
}

/// Up Next leads with what can be watched now. An episode nothing was found
/// for waits behind one with a source, however recently its series was
/// watched.
#[gpui::test]
fn up_next_leads_with_what_can_be_watched(cx: &mut TestAppContext) {
    let now = torflix_store::now_ms();
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            let episodes = [
                episode(1, "Pilot", Some("2020-01-01"), None),
                episode(2, "Lies", Some("2020-01-08"), None),
            ];
            let harbour = r.save_catalog(&series("Harbour", "200"), &episodes)?;
            let coastline = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            // Harbour was watched last, and nothing was found for its next.
            for id in [coastline, harbour] {
                r.follow(ada, id)?;
                r.mark_episodes(ada, id, &[(1, 1)], true)?;
                std::thread::sleep(Duration::from_millis(5));
            }
            r.save_find(
                coastline,
                (1, 2),
                &Find {
                    release: "Coastline.S01E02.1080p.WEB".into(),
                    quality: "1080p".into(),
                    providers: vec!["torznab".into()],
                    info_hash: None,
                    found_ms: now,
                },
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let up_next: Vec<String> = shell.read_with(cx, |s, _| {
        let shelf = s.shelves.iter().find(|x| x.title == "Up Next").unwrap();
        shelf.works.iter().map(|w| w.label().to_string()).collect()
    });
    assert_eq!(up_next.len(), 2, "{up_next:?}");
    assert!(
        up_next[0].starts_with("Coastline, S1 E2 · Lies, Available"),
        "{up_next:?}"
    );
    assert!(
        up_next[1].starts_with("Harbour, S1 E2 · Lies, No source yet"),
        "{up_next:?}"
    );
    // Home leads with the one that can be watched.
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"Up Next: Coastline\""), "{tree}");
}

/// A followed episode that was started says how ready it is to go on, on
/// its Continue Watching card, which leads Home.
#[gpui::test]
fn the_card_that_leads_home_says_how_ready_its_episode_is(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.mark_episodes(ada, coastline, &[(1, 1)], true)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    let _ = first;
    play_work(&shell, cx, second);
    play_through(&shell, cx, &mut clock, 0., 200.);
    end(&shell, cx, End::Stopped);
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    assert_eq!(shelf_titles(&shell, cx)[0], "Continue Watching");
    let card = shell.read_with(cx, |s, _| s.shelves[0].works[0].clone());
    let badge = card.badge.clone().expect("its state");
    // Its source is known. Nothing is saved at the place it goes on from,
    // so it is not called ready to play at once.
    assert_eq!(badge.text.as_ref(), "Available", "{}", card.label());
    assert!(card.left().is_some(), "{}", card.label());
}

/// Activity shows the episode being saved once: what is arriving for it is
/// said on its own row, under the heading that uses its pill's words, and
/// not in a second card above the list.
#[gpui::test]
fn activity_shows_the_episode_being_saved_once(cx: &mut TestAppContext) {
    use crate::ui::activity::QueueRow;
    use torflix_core::policy::follow::Readiness;
    let (store, _first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.mark_episodes(ada, coastline, &[(1, 1)], true)
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    // Its source is known and nothing of it is saved: it is available, and
    // not called ready to play.
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"Available\""), "{tree}");
    assert!(!tree.contains("\"label\": \"Ready to play\""), "{tree}");
    assert!(
        tree.contains("Coastline · S1 E2 · Lies. Available. A source is known"),
        "{tree}"
    );
    // Its heading says "Available": the row does not say it again in a
    // pill beside Play.
    assert!(cx.debug_bounds("activity-pill-0").is_none());
    assert!(tree.contains("\"Play Coastline · S1 E2 · Lies\""), "{tree}");

    // Its start is being saved, as the background reports it.
    shell.update(cx, |s, cx| {
        let page = &mut s.activity;
        assert_eq!(page.shows[0].work, Some(second));
        page.shows[0].readiness = Readiness::Preparing {
            done: 40,
            total: 100,
        };
        page.queue = vec![QueueRow {
            what: "Prepare the start of Coastline S01E02".into(),
            work: Some(second),
            next_ms: 0,
            running: true,
            error: None,
        }];
        page.progress("a".repeat(40), 1, 184_000_000, 310_000_000, 2_000_000);
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"Getting ready\""), "{tree}");
    // The pill counts what playing at once needs, and the line beside it
    // gives the rate: no second count that reads otherwise.
    assert!(
        tree.contains(
            "Coastline · S1 E2 · Lies. Getting ready · 40%. It is ready when its first \
             minute is saved on this computer. Being saved now · "
        ),
        "{tree}"
    );
    assert!(!tree.contains("184 MB of 310 MB"), "{tree}");
    assert!(cx.debug_bounds("activity-arriving").is_some());
    // A pill that says more than its heading stays.
    assert!(cx.debug_bounds("activity-pill-0").is_some());
    // No second card for the same episode.
    assert!(!tree.contains("Getting ready: Coastline"), "{tree}");
    assert!(cx.debug_bounds("activity-live").is_none());

    // A preparation with no row here (another profile's series) is still
    // said, in the card above the list.
    shell.update(cx, |s, cx| {
        s.activity.queue[0].work = None;
        s.activity.queue[0].what = "Prepare the start of Harbour S01E01".into();
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("Getting ready: Harbour S01E01. 184 MB of 310 MB"),
        "{tree}"
    );
    // The row that has part of its start and is not the one arriving says
    // that it waits, and not that it is being saved.
    assert!(
        tree.contains(
            "It is ready when its first minute is saved on this computer. Waiting its \
             turn, after Harbour S01E01"
        ),
        "{tree}"
    );
    assert!(!tree.contains("Being saved now"), "{tree}");

    // An episode the viewer started is gone on with, in the word its card
    // on Home uses.
    shell.update(cx, |s, cx| {
        s.activity.shows[0].resumes = true;
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("\"Resume Coastline · S1 E2 · Lies\""),
        "{tree}"
    );
    assert!(!tree.contains("\"Play Coastline"), "{tree}");

    // Its source gave out: it stands under a heading that says so, in its
    // status's own words, apart from episodes no source was found for.
    shell.update(cx, |s, cx| {
        let slow = "Too slow to play: its swarm sends 2.3 of the 15.2 Mbit/s it needs";
        s.activity.shows[0].readiness = Readiness::Unavailable(slow.into());
        s.activity.queue.clear();
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(
        tree.contains("\"label\": \"Finding another source\""),
        "{tree}"
    );
    assert!(
        !tree.contains("\"label\": \"Looking for a source\""),
        "{tree}"
    );
    assert!(cx.debug_bounds("activity-pill-0").is_none());
}

/// A series the viewer is caught up on opens at its top and says so: what
/// that means, and that Play watches an episode again.
#[gpui::test]
fn a_series_the_viewer_caught_up_on_says_so_at_its_top(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    let saved = store
        .run_blocking(move |r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            r.follow(ada, id)?;
            r.mark_episodes(ada, id, &[(1, 1), (1, 2)], true)?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let tree = a11y(cx);
    assert!(
        tree.contains("Caught up. You have watched every episode listed"),
        "{tree}"
    );
    assert!(
        tree.contains("Rewatch S1 E1: plays from the library or its best source"),
        "{tree}"
    );
    assert!(!tree.contains("\"Play S1 E1"), "{tree}");
    // The page opens at its top: its actions are in view.
    let actions = cx.debug_bounds("title-sources").expect("its actions");
    assert!(
        actions.top() > px(0.) && actions.top() < px(400.),
        "{actions:?}"
    );
    // That it is caught up is said first, above what can still be done.
    let said = cx.debug_bounds("follow-readiness").expect("its status");
    assert!(said.bottom() <= actions.top(), "{said:?} {actions:?}");
}

#[gpui::test]
fn suggestions_give_reasons_and_take_feedback(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(false);
    store
        .run_blocking(move |r| {
            let coastline = r.save_catalog(
                &series("Coastline", "100"),
                &[episode(1, "Pilot", Some("2020-01-01"), None)],
            )?;
            r.mark_episodes(ada, coastline, &[(1, 1)], true)?;
            let hidden = Mark {
                key: (TitleKind::Movie, 9),
                episode: None,
                what: What::Hidden,
                value: 1,
                at_ms: torflix_store::now_ms(),
                name: None,
                year: None,
            };
            r.set_mark(ada, &hidden)?;
            // Saved, so it opens offline.
            r.save_catalog(&movie("Wing It", 1), &[])?;
            r.save_suggestions(
                &seed_name((TitleKind::Series, 100)),
                &[
                    suggested(TitleKind::Movie, 1, "Wing It", &["Comedy"]),
                    suggested(TitleKind::Movie, 2, "Charge", &["Action"]),
                    suggested(TitleKind::Movie, 9, "Unwanted", &["Action"]),
                    // What the viewer finished is never suggested back.
                    suggested(TitleKind::Series, 100, "Coastline", &["Drama"]),
                ],
            )?;
            r.save_suggestions(
                POPULAR,
                &[suggested(TitleKind::Movie, 3, "Spring", &["Fantasy"])],
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    assert_eq!(shelf_titles(&shell, cx), ["Recommended", "Library"]);
    let wing = label(&shell, cx, "Recommended", "Wing It");
    // A comedy is not like a drama for being on its list.
    assert!(wing.contains("TMDB relates it to Coastline"), "{wing}");
    assert!(label(&shell, cx, "Recommended", "Spring").contains("Popular now"));
    assert!(card(&shell, cx, "Recommended", "Coastline").is_none());

    // One not saved here needs TMDB to open, and says so.
    choose(&shell, cx, "Recommended", "Charge");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(
            s.notice
                .contains("“Charge” is not saved on this computer yet"),
            "{}",
            s.notice
        );
    });

    // A saved one opens offline.
    choose(&shell, cx, "Recommended", "Wing It");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.catalog.title.name, "Wing It");
    });
    // Nothing was saved as related to it: its page offers what is suggested
    // to the profile and shares a genre with it. None does here.
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert!(!a11y(cx).contains("You might also like"));
    assert!(!a11y(cx).contains("More like this"));
    // The series' page lists what was saved as related to it, and a click
    // opens one of them.
    let coastline = store
        .run_blocking(|r| {
            let id = r.catalog_by_id(ids::TMDB_TV, "100")?.expect("the series");
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let page = coastline.clone();
    shell.update_in(cx, |s, window, cx| {
        s.show_title(page, None, false, window, cx)
    });
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"More like this\""), "{tree}");
    assert!(
        tree.contains("Wing It, Movie · 2021, opens its page"),
        "{tree}"
    );
    assert!(
        tree.contains("Charge, Movie · 2021, opens its page"),
        "{tree}"
    );
    assert!(!tree.contains("Unwanted"), "it is hidden: {tree}");
    assert!(
        !tree.contains("Coastline, Series · 2021"),
        "not itself: {tree}"
    );
    let first = cx.debug_bounds("related-0").expect("the first of them");
    cx.simulate_click(first.center(), gpui::Modifiers::default());
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.catalog.title.name, "Wing It");
    });
    // The keys reach the row too: R moves into it, the arrows along it,
    // Escape gives the keys back and Enter opens the card they are on.
    shell.update_in(cx, |s, window, cx| {
        s.show_title(coastline, None, false, window, cx)
    });
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let at = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, _| {
            let view = s.discover.title.as_ref().unwrap();
            let inside = s.discover.related_focus.is_focused(window);
            inside.then(|| view.related_at.unwrap_or(0))
        })
    };
    // One Tab stop among the page's controls, named by the card it is on.
    for _ in 0..60 {
        cx.simulate_keystrokes("tab");
        if at(&shell, cx).is_some() {
            break;
        }
    }
    assert_eq!(at(&shell, cx), Some(0), "Tab reaches the row");
    cx.simulate_keystrokes("right");
    assert_eq!(at(&shell, cx), Some(1), "arrows move inside it");
    cx.simulate_keystrokes("shift-tab tab");
    assert_eq!(at(&shell, cx), Some(1), "back where it was");
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("r right");
    cx.run_until_parked();
    assert_eq!(at(&shell, cx), Some(1));
    cx.simulate_keystrokes("right");
    assert_eq!(at(&shell, cx), Some(1), "the row ends at its last card");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(at(&shell, cx), None);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title, "still on the page")
    });
    // More of them than a row holds: all are a press away, and the keys
    // go through them as through any grid.
    shell.update_in(cx, |s, _, cx| {
        let view = s.discover.title.as_mut().unwrap();
        let two = view.related.clone();
        view.related = two.iter().cycle().take(12).cloned().collect();
        cx.notify();
    });
    cx.run_until_parked();
    let shown = shell.read_with(cx, |s, _| s.discover.title.as_ref().unwrap().related_shown);
    assert!(shown < 12, "one row: {shown}");
    shell.update_in(cx, |s, _, _| s.discover.title_scroll.scroll_to_bottom());
    cx.run_until_parked();
    let all = cx.debug_bounds("related-all").expect("Show all");
    cx.simulate_click(all.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("related-11").is_some());
    cx.simulate_keystrokes("r down");
    cx.run_until_parked();
    assert_eq!(at(&shell, cx), Some(shown), "the card below");
    cx.simulate_keystrokes("up up");
    cx.run_until_parked();
    assert_eq!(at(&shell, cx), None, "up from the first row leaves");
    cx.simulate_keystrokes("r enter");
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.catalog.title.name, "Wing It");
    });
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();

    // X asks why, H hides it, and U brings it back.
    choose(&shell, cx, "Recommended", "Spring");
    cx.simulate_keystrokes("x");
    assert!(
        card(&shell, cx, "Recommended", "Spring").is_some(),
        "not yet"
    );
    cx.simulate_keystrokes("h");
    cx.run_until_parked();
    assert!(card(&shell, cx, "Recommended", "Spring").is_none());
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice.as_ref(), "Hid “Spring”. U takes it back.")
    });
    cx.simulate_keystrokes("u");
    cx.run_until_parked();
    assert!(card(&shell, cx, "Recommended", "Spring").is_some());

    // F makes a favorite: it moves to Favorites and seeds suggestions.
    choose(&shell, cx, "Recommended", "Wing It");
    cx.simulate_keystrokes("f");
    cx.run_until_parked();
    assert!(card(&shell, cx, "Recommended", "Wing It").is_none());
    assert!(card(&shell, cx, "Favorites", "Wing It").is_some());
    let feedback = store.run_blocking(move |r| r.feedback(ada)).unwrap();
    assert!(
        feedback
            .iter()
            .any(|f| f.title.name == "Wing It" && f.favorite)
    );

    // V keeps a title for later: it moves to Watchlist, without a word on
    // what the viewer likes.
    choose(&shell, cx, "Recommended", "Spring");
    cx.simulate_keystrokes("v");
    cx.run_until_parked();
    assert!(card(&shell, cx, "Recommended", "Spring").is_none());
    let kept = card(&shell, cx, "Watchlist", "Spring").expect("kept for later");
    assert!(card(&shell, cx, "Favorites", "Spring").is_none());
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice.as_ref(), "Added “Spring” to the watchlist");
        assert_eq!(s.watchlist.len(), 1);
    });
    // It leaves the list by itself once it is watched. Whatever Home is
    // read again for, its menus and pages know.
    let spring = shell.read_with(cx, |s, _| {
        s.shelves[kept.0].works[kept.1].open.clone().unwrap().title
    });
    for on in [false, true] {
        let title = spring.clone();
        store
            .run_blocking(move |r| r.set_watchlist(ada, &title, on))
            .unwrap();
        shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert_eq!(s.watchlist.len(), usize::from(on)));
    }
    let kept = card(&shell, cx, "Watchlist", "Spring").unwrap();
    shell.update_in(cx, |s, window, cx| {
        let kept = s.shelves[kept.0].works[kept.1].id;
        s.run_command(crate::ui::menu::Command::Watchlist(kept), window, cx)
    });
    cx.run_until_parked();
    assert!(card(&shell, cx, "Watchlist", "Spring").is_none());
    assert!(card(&shell, cx, "Recommended", "Spring").is_some());

    // Discover suggests the same titles before anything is searched.
    cx.simulate_keystrokes("d");
    let tree = a11y(cx);
    assert!(tree.contains("Suggested for you"), "{tree}");
    assert!(tree.contains("Charge"), "{tree}");
}

/// Two episodes of Coastline, both in the library.
pub(super) fn two_episodes() -> (Store, torflix_core::WorkId, torflix_core::WorkId) {
    let (store, _) = ada_store(false);
    let (first, second) = store
        .run_blocking(move |r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            let add = |number: u32| {
                let found = candidate(
                    &format!("Coastline.S01E0{number}.1080p.WEB"),
                    'a',
                    "torznab",
                    10,
                    Confidence::High,
                );
                let source =
                    crate::sources::new_source(&found, &pack('a'), number as usize - 1).unwrap();
                let link = CatalogLink {
                    id,
                    episode: Some((1, number)),
                };
                r.add_catalog_torrent(&link, &format!("Coastline S01E0{number}"), &source)
                    .map(|imported| imported.work().id)
            };
            Ok((add(1)?, add(2)?))
        })
        .unwrap();
    (store, first, second)
}

pub(super) fn play_work(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    work: torflix_core::WorkId,
) {
    // Shown, or folded into its series' card: either plays.
    shell.update_in(cx, |s, window, cx| {
        let card = s.card(work.0 as u64).expect("a card");
        s.play_card(&card, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(playing(shell, cx), Some(work));
}

/// The player's Next button goes on to the episode after the one playing,
/// however little of this one was watched. The last episode has none.
#[gpui::test]
fn the_player_goes_on_to_the_next_episode(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;

    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    let tree = a11y(cx);
    assert!(
        tree.contains("Next episode: Coastline · S1 E2 · Lies"),
        "{tree}"
    );
    let next = cx.debug_bounds("next-episode").expect("the Next button");
    cx.simulate_click(next.center(), gpui::Modifiers::default());
    assert_eq!(sent.try_iter().last(), Some(Action::Quit));
    // The player stopped: until the next episode opens the player stays,
    // saying so, rather than the page it was started from.
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.session.is_none() && s.handoff);
    });
    // Drawn before the next one is looked up.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tree = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .unwrap();
    assert!(
        tree.contains("Up next: Coastline · S1 E2 · Lies. Looking up"),
        "{tree}"
    );
    assert!(cx.debug_bounds("player-up-next").is_some());
    // The system's overlay names it as well, and offers only Stop.
    shell.read_with(cx, |s, _| {
        let now = s.now_playing().expect("the overlay stays");
        assert_eq!(
            (now.title.as_str(), now.subtitle.as_str()),
            ("Coastline", "S1 E2 · Lies")
        );
        assert!(now.opening && !now.next);
    });
    // The next episode plays, and the first is not marked watched for it.
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(second));
    assert!(cx.debug_bounds("player-up-next").is_none());
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.autoplay.is_none());
    });

    // The last episode has no Next, and N does nothing but show the bar.
    play_through(&shell, cx, &mut clock, 0., 5.);
    let tree = a11y(cx);
    assert!(!tree.contains("Next episode"), "{tree}");
    assert!(cx.debug_bounds("next-episode").is_none());
    cx.simulate_keystrokes("n");
    assert!(sent.try_recv().is_err());
    assert_eq!(playing(&shell, cx), Some(second));
    // From the keyboard, on the first again.
    end(&shell, cx, End::Stopped);
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    cx.simulate_keystrokes("n");
    assert_eq!(sent.try_iter().last(), Some(Action::Quit));
    end(&shell, cx, End::Stopped);
    assert_eq!(playing(&shell, cx), Some(second));

    // Escape while the next one is found stops there, back on the page
    // playback started from, and the next one does not start after all.
    end(&shell, cx, End::Stopped);
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    cx.simulate_keystrokes("n");
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Ok(End::Stopped)), window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("player-up-next").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None);
    shell.read_with(cx, |s, _| {
        assert_ne!(s.page, Page::Player);
        assert!(!s.handoff);
    });
}

/// Play `work` through its credits after choosing to watch them, to its
/// natural end: playback returns where it started from.
fn play_to_the_end_after_the_credits(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    clock: &mut f64,
    work: torflix_core::WorkId,
) {
    play_work(shell, cx, work);
    play_through(shell, cx, clock, 0., 562.);
    let stay = cx.debug_bounds("credits-stay").expect("the credits card");
    cx.simulate_click(stay.center(), gpui::Modifiers::default());
    assert!(cx.debug_bounds("credits-card").is_none());
    play_through(shell, cx, clock, 562.5, 600.);
    assert_eq!(playing(shell, cx), Some(work));
    end(shell, cx, End::Natural);
}

/// Media keys and the system overlay's buttons act on the title playing:
/// play and pause set its state, next goes on to the next episode, and
/// the overlay names the show and episode.
#[gpui::test]
fn media_keys_act_on_the_title_playing(cx: &mut TestAppContext) {
    use crate::platform::media::Button;
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    // Nothing playing: a key does nothing.
    shell.update_in(cx, |s, window, cx| s.media_button(Button::Play, window, cx));
    assert!(sent.try_recv().is_err());

    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    let _ = sent.try_iter().count();
    let now = shell
        .read_with(cx, |s, _| s.now_playing())
        .expect("now playing");
    assert_eq!(now.title, "Coastline");
    assert!(now.subtitle.starts_with("S1 E1"), "{now:?}");
    assert!(now.next && !now.paused);
    // Play and Pause say what they want, not a toggle: Pause pressed twice
    // before the player's next sample still leaves it paused, and the
    // overlay shows it paused at once.
    shell.update_in(cx, |s, window, cx| s.media_button(Button::Play, window, cx));
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        vec![Action::Paused(false)]
    );
    shell.update_in(cx, |s, window, cx| {
        s.media_button(Button::Pause, window, cx);
        s.media_button(Button::Pause, window, cx);
    });
    assert_eq!(
        sent.try_iter().collect::<Vec<_>>(),
        vec![Action::Paused(true), Action::Paused(true)]
    );
    assert!(shell.read_with(cx, |s, _| s.now_playing().unwrap().paused));
    shell.update_in(cx, |s, window, cx| s.media_button(Button::Play, window, cx));
    let _ = sent.try_iter().count();
    shell.update_in(cx, |s, window, cx| {
        s.media_button(Button::Forward, window, cx)
    });
    assert_eq!(sent.try_iter().collect::<Vec<_>>(), vec![Action::Seek(10)]);
    // Next goes on to the next episode.
    shell.update_in(cx, |s, window, cx| s.media_button(Button::Next, window, cx));
    assert!(sent.try_iter().any(|a| a == Action::Quit));
    end(&shell, cx, End::Stopped);
    assert_eq!(playing(&shell, cx), Some(second));
}

/// Over an episode's end credits the player offers the next one. Its
/// countdown follows playback to the episode's end, so nothing is cut,
/// and then plays it in place; Enter plays it at once; a seek back takes
/// the card away until the credits come again.
#[gpui::test]
fn the_next_episode_plays_over_the_credits_in_place(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;

    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 555.);
    assert!(cx.debug_bounds("credits-card").is_none());
    // 40 s from the end the card appears and counts down with playback.
    play_through(&shell, cx, &mut clock, 555.5, 562.);
    let tree = a11y(cx);
    assert!(
        tree.contains("Next episode in 38 s: Coastline · S1 E2 · Lies. Enter plays it now; Escape watches the credits."),
        "{tree}"
    );
    assert!(sent.try_iter().all(|a| a != Action::Quit));
    // Paused, it holds.
    for _ in 0..20 {
        snapshot(&shell, cx, clock, 562., 600.);
        clock += 0.5;
    }
    cx.run_until_parked();
    assert!(a11y(cx).contains("Next episode in 38 s"));
    assert!(sent.try_iter().all(|a| a != Action::Quit));
    // A panel opened over the credits leaves the card in sight.
    shell.update(cx, |s, cx| {
        s.panel = Some(crate::ui::controls::Panel::Audio);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-card").is_some());
    shell.update(cx, |s, cx| {
        s.panel = None;
        cx.notify();
    });
    // The countdown runs to the end: the credits are not cut short.
    play_through(&shell, cx, &mut clock, 562.5, 599.);
    assert!(a11y(cx).contains("Next episode in 1 s"));
    assert!(sent.try_iter().all(|a| a != Action::Quit));
    // When it ends, the next episode plays in place.
    play_through(&shell, cx, &mut clock, 599.5, 600.);
    end(&shell, cx, End::Natural);
    assert_eq!(playing(&shell, cx), Some(second));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert!(s.autoplay.is_none());
    });
    // The last episode has nothing to offer.
    play_through(&shell, cx, &mut clock, 0., 600.);
    assert!(cx.debug_bounds("credits-card").is_none());
    end(&shell, cx, End::Natural);
    assert_eq!(playing(&shell, cx), None);

    // A seek back before the credits takes the card away.
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 562.);
    assert!(cx.debug_bounds("credits-card").is_some());
    play_through(&shell, cx, &mut clock, 100., 101.);
    assert!(cx.debug_bounds("credits-card").is_none());
    // Escape closes the card, and the credits play on.
    play_through(&shell, cx, &mut clock, 561., 562.);
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-card").is_none());
    assert_eq!(playing(&shell, cx), Some(first));
    play_through(&shell, cx, &mut clock, 100., 101.);
    // Enter plays it at once.
    play_through(&shell, cx, &mut clock, 561., 562.);
    shell.update_in(cx, |s, window, cx| s.player_focus.focus(window, cx));
    cx.simulate_keystrokes("enter");
    assert!(sent.try_iter().any(|a| a == Action::Quit));
    end(&shell, cx, End::Stopped);
    assert_eq!(playing(&shell, cx), Some(second));
}

#[gpui::test]
fn the_next_episode_is_offered_at_the_end_and_can_be_cancelled(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;

    // The library shows the series once, at the episode to watch next,
    // with how many are saved; its card opens the page at that episode.
    shell.read_with(cx, |s, _| {
        assert!(s.find(second.0 as u64).is_none(), "one card per series");
        assert!(s.card(second.0 as u64).is_some(), "still playable by id");
        let (shelf, item) = s.find(first.0 as u64).expect("the series' card");
        let card = &s.shelves[shelf].works[item];
        assert_eq!(card.lines().1.as_ref(), "S1 E1 · 2 episodes");
    });
    shell.update_in(cx, |s, window, cx| {
        let (shelf, item) = s.find(first.0 as u64).expect("a card");
        s.select(shelf, item, window, cx);
    });
    cx.simulate_keystrokes("t");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let view = s.discover.title.as_ref().expect("the title page");
        assert_eq!(view.link().episode, Some((1, 1)));
    });
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();

    // Played to the end after choosing to watch the credits: the next
    // episode is offered, and waits for Enter; that choice holds to the
    // end, so nothing counts down.
    play_to_the_end_after_the_credits(&shell, cx, &mut clock, first);
    let tree = a11y(cx);
    assert!(
        tree.contains("Next episode: Coastline · S1 E2 · Lies. Enter: Play."),
        "{tree}"
    );
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(second));

    // Stopping early offers nothing.
    play_through(&shell, cx, &mut clock, 0., 5.);
    end(&shell, cx, End::Stopped);
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_none()));

    // Leaving Home ends the offer.
    play_to_the_end_after_the_credits(&shell, cx, &mut clock, first);
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_some()));
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_none()));
    assert_eq!(playing(&shell, cx), None);

    // Tab reaches its buttons, and Enter there is the button's own.
    play_to_the_end_after_the_credits(&shell, cx, &mut clock, first);
    let mut seen = Vec::new();
    for _ in 0..30 {
        let on = focused_label(cx);
        if on.contains("Cancel the next episode") {
            break;
        }
        seen.push(on);
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
    }
    assert!(
        focused_label(cx).contains("Cancel the next episode"),
        "{seen:?}"
    );
    cx.simulate_keystrokes("shift-tab");
    assert!(focused_label(cx).contains("Play"));
    cx.simulate_keystrokes("tab");
    super::motion::press(cx, "enter");
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_none()));
    assert_eq!(playing(&shell, cx), None);
    assert!(super::focused(&shell, cx).is_some(), "back on the shelf");

    // Escape cancels the offer.
    play_to_the_end_after_the_credits(&shell, cx, &mut clock, first);
    shell.read_with(cx, |s, _| assert!(s.autoplay.is_some()));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| {
        assert!(s.autoplay.is_none());
        assert_eq!(
            s.notice.as_ref(),
            "Cancelled. Coastline · S1 E2 · Lies stays in Up Next."
        );
    });
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None);

    // With autoplay off the credits card waits to be chosen, and the end
    // of the episode returns Home, where it waits for Enter.
    shell.update(cx, |s, _| s.settings.autoplay = false);
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 600.);
    assert!(a11y(cx).contains(
        "Next episode: Coastline · S1 E2 · Lies. Enter plays it now; Escape watches the credits."
    ));
    assert_eq!(playing(&shell, cx), Some(first));
    end(&shell, cx, End::Natural);
    let tree = a11y(cx);
    assert!(
        tree.contains("Next episode: Coastline · S1 E2 · Lies. Enter: Play."),
        "{tree}"
    );
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(second));
}

/// Results for the episode on the page, then the best one saved as if its
/// torrent resolved to `file` of the pack.
pub(super) fn find_and_save(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    number: u32,
    file: usize,
) {
    cx.simulate_keystrokes("f");
    shell.update_in(cx, |s, window, cx| {
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates: vec![
                    candidate(
                        &format!("Coastline.S01E0{number}.720p.HDTV"),
                        'c',
                        "torznab",
                        5,
                        Confidence::High,
                    ),
                    candidate(
                        &format!("Coastline.S01E0{number}.1080p.WEB.x264"),
                        'a',
                        "torznab",
                        40,
                        Confidence::High,
                    ),
                ],
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
    });
    let best = shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        let names: Vec<&str> = search
            .ranked
            .iter()
            .map(|r| search.candidates[r.index].name.as_str())
            .collect();
        assert!(names[0].contains("1080p"), "releases compared: {names:?}");
        search.ranked[0].index
    });
    shell.update_in(cx, |s, window, cx| {
        s.checked(best, pack('a'), file, window, cx)
    });
    cx.run_until_parked();
}

/// The pass criterion: discover a title, compare releases, watch, adjust
/// framing and language, stop, resume and start the next episode, without
/// entering a torrent URL.
#[gpui::test]
fn a_viewer_goes_from_a_suggestion_to_the_next_episode(cx: &mut TestAppContext) {
    let (store, ada) = ada_store(true);
    store
        .run_blocking(|r| {
            r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            r.save_suggestions(
                POPULAR,
                &[suggested(TitleKind::Series, 100, "Coastline", &["Drama"])],
            )
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);

    // A new profile is welcomed, and keeps its place there while Home
    // reloads. Escape skips it for good.
    assert!(a11y(cx).contains("Welcome, Ada"));
    shell.update_in(cx, |s, window, cx| s.refresh(None, window, cx));
    cx.run_until_parked();
    let welcoming = cx.update(|window, cx| {
        let s = shell.read(cx);
        s.welcome.as_ref().unwrap().focus.is_focused(window)
    });
    assert!(welcoming, "a refresh keeps focus in the welcome");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let settings = store
        .run_blocking(move |r| r.profile_settings(ada))
        .unwrap();
    assert!(settings.started);

    // Discover: the suggestion opens its page; Down picks the first episode.
    assert!(label(&shell, cx, "Recommended", "Coastline").contains("Popular now"));
    choose(&shell, cx, "Recommended", "Coastline");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.discover.title.as_ref().unwrap().link().episode,
            Some((1, 1))
        )
    });

    // Compare releases and watch the best.
    find_and_save(&shell, cx, 1, 0);
    let first = playing(&shell, cx).expect("the first episode plays");

    // Framing and language.
    cx.simulate_keystrokes("2");
    shell.update_in(cx, |s, window, cx| {
        s.choose_track(Action::Audio(2), window, cx)
    });
    let actions: Vec<Action> = sent.try_iter().collect();
    assert!(actions.contains(&Action::Fill), "{actions:?}");
    assert!(actions.contains(&Action::Audio(2)), "{actions:?}");

    // Stop, then resume from Continue Watching.
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 100.);
    end(&shell, cx, End::Stopped);
    // Stopping returns to the series page it started from.
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    assert_eq!(shelf_titles(&shell, cx)[0], "Continue Watching");
    shell.update_in(cx, |s, window, cx| s.select(0, 0, window, cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
    let resumed = shell.read_with(cx, |s, _| s.session.as_ref().unwrap().state.time);
    assert!(resumed.is_some_and(|t| t > 90.), "{resumed:?}");

    // Over the credits the player offers the next episode, which has no
    // source yet: when this one ends its page opens, and the best
    // release found plays.
    play_through(&shell, cx, &mut clock, 100., 562.);
    assert!(a11y(cx).contains("Next episode in 38 s: Coastline · S1 E2 · Lies"));
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.discover.title.as_ref().unwrap().link().episode,
            Some((1, 2))
        )
    });
    find_and_save(&shell, cx, 2, 1);
    let second = playing(&shell, cx).expect("the next episode plays");
    assert_ne!(second, first);
}

#[gpui::test]
fn an_episode_finished_from_its_page_offers_the_next_there(cx: &mut TestAppContext) {
    offered_on_its_page_and_declined(cx, false);
}

/// Enter on the offer's own Cancel is not the page's Enter, which plays.
#[gpui::test]
fn the_offer_on_a_page_is_declined_from_its_button(cx: &mut TestAppContext) {
    offered_on_its_page_and_declined(cx, true);
}

fn offered_on_its_page_and_declined(cx: &mut TestAppContext, by_button: bool) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    assert!(playing(&shell, cx).is_some(), "the first episode plays");
    // The viewer watches the credits to the end.
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 562.);
    let stay = cx.debug_bounds("credits-stay").expect("the credits card");
    cx.simulate_click(stay.center(), gpui::Modifiers::default());
    play_through(&shell, cx, &mut clock, 562.5, 600.);
    end(&shell, cx, End::Natural);
    // Back on the series page, which offers the next episode.
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    let tree = a11y(cx);
    assert!(
        tree.contains("Next episode · no source yet: Coastline · S1 E2 · Lies"),
        "{tree}"
    );
    // Declined, it stays on the page.
    if by_button {
        for _ in 0..40 {
            if focused_label(cx).contains("Cancel the next episode") {
                break;
            }
            cx.simulate_keystrokes("shift-tab");
            cx.run_until_parked();
        }
        assert!(focused_label(cx).contains("Cancel the next episode"));
        super::motion::press(cx, "enter");
    } else {
        cx.simulate_keystrokes("escape");
    }
    shell.read_with(cx, |s, _| {
        assert!(s.autoplay.is_none());
        assert_eq!(s.page, Page::Title);
    });
}

#[gpui::test]
fn shortcuts_and_large_text_fit_any_window_shape(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 50);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("f1");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Shortcuts));
    let tree = a11y(cx);
    assert!(tree.contains("Home shortcuts"), "{tree}");
    assert!(tree.contains("Playback shortcuts"));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    assert!(
        super::focused(&shell, cx).is_some(),
        "focus returns to the shelf"
    );

    shell.update(cx, |s, _| s.settings.text_size = 175);
    let _sent = super::fake_session(&shell, cx);
    snapshot(&shell, cx, 0., 30., 100.);
    // Narrow, 4:3, 21:9 and portrait.
    for (width, height) in [(420., 480.), (640., 480.), (1680., 720.), (480., 900.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        for button in ["Pause", "Fullscreen", "Quit"] {
            let bounds = cx.debug_bounds(button).expect(button);
            assert!(
                bounds.right() <= px(width) && bounds.bottom() <= px(height),
                "{button} at {width}×{height} ends at {:?}",
                bounds.bottom_right()
            );
        }
    }
    // A window with room shows the full size.
    cx.simulate_resize(size(px(1920.), px(1080.)));
    cx.run_until_parked();
    assert_eq!(cx.update(|window, _| window.rem_size()), px(28.));
}

/// A player icon shown without its name says it, with its key, when the
/// pointer rests on it.
#[gpui::test]
fn the_players_icons_say_what_they_do_on_hover(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 3);
    let _sent = super::fake_session(&shell, cx);
    snapshot(&shell, cx, 0., 30., 100.);
    cx.simulate_resize(size(px(900.), px(640.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tip").is_none());
    let at = cx.debug_bounds("Fullscreen").expect("fullscreen");
    cx.simulate_mouse_move(at.center(), None, gpui::Modifiers::default());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    cx.run_until_parked();
    let tip = cx.debug_bounds("tip").expect("a tip over the hovered icon");
    assert!(
        tip.bottom() <= px(640.) && tip.right() <= px(900.),
        "{tip:?}"
    );
    // The icons hardest to read keep their names at this width, and the
    // bar still fits: the volume ends before the first panel button.
    let audio = cx.debug_bounds("bar-audio").expect("Audio");
    let subtitles = cx.debug_bounds("bar-subtitles").expect("Subtitles");
    assert!(
        audio.size.width > subtitles.size.width + px(30.),
        "{audio:?}"
    );
    let volume = cx.debug_bounds("volume").expect("the volume");
    assert!(
        volume.right() < subtitles.left(),
        "{volume:?} {subtitles:?}"
    );
    let stop = cx.debug_bounds("Quit").expect("Stop");
    assert!(stop.right() <= px(900.), "{stop:?}");
}

/// An edit to the query stops the answer in flight from showing: what
/// shows is for what is typed. Moving the caret is not an edit and asks
/// nothing again; a query cut to one letter shows the suggestions.
#[gpui::test]
fn an_edit_outdates_the_search_in_flight(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let hit = |name: &str| torflix_providers::tmdb::Hit {
        id: 1,
        kind: torflix_providers::Kind::Movie,
        name: name.into(),
        year: None,
        overview: String::new(),
        poster: None,
    };
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        s.show_discover(window, cx);
        s.discover.query.focus.focus(window, cx);
    });
    cx.simulate_input("flas");
    // The search for "flas" is under way when "h" is typed.
    let asked = shell.update_in(cx, |s, window, cx| {
        s.search_titles(window, cx);
        s.discover.generation
    });
    cx.simulate_input("h");
    shell.update_in(cx, |s, window, cx| {
        s.titles_found(asked, Ok(vec![hit("Flash Gordon")]), window, cx);
        assert!(s.discover.hits.is_empty(), "the old answer is not shown");
    });
    // The caret moves: nothing is asked again.
    let now = shell.read_with(cx, |s, _| (s.discover.generation, s.discover.typed));
    cx.simulate_keystrokes("left shift-left home");
    assert_eq!(
        shell.read_with(cx, |s, _| (s.discover.generation, s.discover.typed)),
        now
    );
    // Cut to one letter: the suggestions, not the last results.
    shell.update_in(cx, |s, window, cx| {
        let generation = s.discover.generation;
        s.titles_found(generation, Ok(vec![hit("The Flash")]), window, cx);
        assert!(!s.discover.hits.is_empty());
    });
    cx.simulate_keystrokes("end backspace backspace backspace backspace");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.discover.query.text, "f");
        assert!(s.discover.hits.is_empty(), "back to the suggestions");
        assert!(!s.discover.searching);
    });
}

#[gpui::test]
fn a_slow_search_answer_does_not_replace_a_newer_one(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    let hit = |name: &str| torflix_providers::tmdb::Hit {
        id: name.len() as u64,
        kind: torflix_providers::Kind::Movie,
        name: name.into(),
        year: None,
        overview: String::new(),
        poster: None,
    };
    shell.update_in(cx, |s, window, cx| {
        s.discover.generation = 2;
        s.discover.searching = true;
        // The first search answers after the second was asked.
        s.titles_found(1, Ok(vec![hit("Old")]), window, cx);
        assert!(s.discover.hits.is_empty());
        assert!(s.discover.searching);
        s.titles_found(2, Err("timed out".into()), window, cx);
        assert!(!s.discover.searching);
        // A plain sentence and its remedy; the engine's words behind
        // Details.
        assert!(
            s.notice
                .starts_with("Search could not reach TMDB. Check the connection"),
            "{}",
            s.notice
        );
        let failure = s.failure.as_ref().expect("Try again beside it");
        assert!(matches!(failure.retry, crate::ui::home::Retry::Search));
        assert_eq!(failure.detail, "timed out");
        s.titles_found(2, Ok(vec![hit("New")]), window, cx);
        assert_eq!(s.discover.hits[0].name, "New");
        // The viewer moved to a result before a later answer came: it keeps
        // the keys where it stands now, or the first one does.
        s.titles_found(2, Ok(vec![hit("New"), hit("Newer")]), window, cx);
        s.discover.selected = 1;
        s.titles_found(
            2,
            Ok(vec![hit("Newest"), hit("New"), hit("Newer")]),
            window,
            cx,
        );
        assert_eq!(s.discover.selected, 2);
        s.titles_found(2, Ok(vec![hit("Newest")]), window, cx);
        assert_eq!(s.discover.selected, 0);
    });
    // Played from the results, a film opens on the player at once, and one
    // Escape gives up.
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        s.show_discover(window, cx);
        s.discover.mute_sources = true;
        let generation = s.discover.generation;
        s.titles_found(generation, Ok(vec![hit("Newest")]), window, cx);
        s.discover.focus.focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("p");
    assert!(cx.debug_bounds("player-opening").is_some());
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Discover);
        assert!(
            !s.handoff && s.discover.status.is_empty(),
            "{}",
            s.discover.status
        );
    });
}

/// A refused token says so and leads to where it is entered; a torrent
/// that cannot be opened says why in plain words, with Try again.
#[gpui::test]
fn search_and_add_failures_say_what_to_do(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.discover.generation = 1;
        s.titles_found(
            1,
            Err("HTTP 401 Unauthorized: Invalid API key".into()),
            window,
            cx,
        );
        assert!(
            s.notice.starts_with("TMDB did not accept the token"),
            "{}",
            s.notice
        );
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("Open the TMDB token in Settings"), "{tree}");
    let at = cx
        .debug_bounds("failure-retry")
        .expect("Open Settings")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    shell.update_in(cx, |s, window, _| {
        assert_eq!(s.page, Page::Settings);
        assert!(s.settings_page.tmdb.focus.is_focused(window));
    });

    shell.update_in(cx, |s, window, cx| {
        s.show_import(window, cx);
        s.import.asked = "magnet:?xt=urn:btih:abc".into();
        s.resolved(Err("bencode parse error at byte 3".into()), window, cx);
        assert!(
            s.notice.starts_with("Torflix cannot read this torrent"),
            "{}",
            s.notice
        );
        assert!(!s.notice.contains("bencode"));
        assert!(matches!(
            s.failure.as_ref().map(|f| &f.retry),
            Some(crate::ui::home::Retry::Import(input)) if input == "magnet:?xt=urn:btih:abc"
        ));
    });
    cx.run_until_parked();
    let at = cx
        .debug_bounds("failure-details")
        .expect("Details")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    assert!(a11y(cx).contains("bencode parse error at byte 3"));
}

#[gpui::test]
fn a_three_hour_session_keeps_its_place(cx: &mut TestAppContext) {
    let (store, ada, _, work) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    let hours = 4. * 3600.;
    let mut time = 0.;
    while time <= 3. * 3600. {
        shell.update_in(cx, |s, window, cx| {
            s.handle(
                Event::Snapshot(Box::new(Snapshot {
                    presented: true,
                    clock: time,
                    time: Some(time),
                    duration: Some(hours),
                    ..Default::default()
                })),
                window,
                cx,
            )
        });
        time += 2.;
    }
    cx.run_until_parked();
    let during = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(
        (10_740_000..=10_800_000).contains(&during.position_ms),
        "{}",
        during.position_ms
    );
    end(&shell, cx, End::Stopped);
    let saved = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(!saved.watched);
    assert_eq!(saved.position_ms, 10_800_000);
    assert_eq!(saved.duration_ms, Some(14_400_000));
}

/// An episode finished from Settings, a page with no room for the next
/// one's offer, returns Home and offers it there.
#[gpui::test]
fn an_episode_finished_from_settings_offers_the_next_at_home(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    shell.update_in(cx, |s, window, cx| s.show_settings(window, cx));
    cx.run_until_parked();
    play_to_the_end_after_the_credits(&shell, cx, &mut clock, first);
    cx.run_until_parked();
    // The viewer chose to watch the credits: the next episode is offered,
    // not counted down to.
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.autoplay.as_ref().is_some_and(|c| c.until.is_none()));
    });
    let tree = a11y(cx);
    assert!(tree.contains("Coastline · S1 E2 · Lies"), "{tree}");
    assert!(!tree.contains("Next episode in"), "{tree}");
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), None, "nothing started on its own");
}

/// A saved torrent that failed to play on Home is not called ready, and
/// another source is a button away beside Try again.
#[gpui::test]
fn a_failed_play_on_home_offers_another_source(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 100.);
    end(&shell, cx, End::Stopped);
    play_work(&shell, cx, first);
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Ended(Err("Cannot open the file: no peers".into())),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Home));
    let tree = a11y(cx);
    assert!(tree.contains("Did not play"), "{tree}");
    assert!(!tree.contains("\"label\": \"Ready to play\""), "{tree}");
    // On every card it has, not only the one that leads.
    shell.read_with(cx, |s, _| {
        for mut work in s.shelves.iter().flat_map(|shelf| shelf.works.clone()) {
            if work.work == Some(first) {
                s.mark_failed(&mut work);
                assert_eq!(work.badge.expect("a badge").text.as_ref(), "Did not play");
            }
        }
    });
    let swap = cx
        .debug_bounds("failure-swap")
        .expect("Find another source");
    assert!(cx.debug_bounds("failure-retry").is_some());
    cx.simulate_click(swap.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.failure.is_none());
        assert_eq!(s.page, Page::Title, "its page looks for another source");
        assert!(
            s.discover
                .title
                .as_ref()
                .is_some_and(|t| t.search.is_some())
        );
    });
}

/// A failure is told in the words of the page playback returns to: keys
/// that act on Home's cards are not offered on Activity.
#[gpui::test]
fn a_failure_on_activity_does_not_offer_home_keys(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    cx.run_until_parked();
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    shell.update_in(cx, |s, window, cx| {
        s.handle(Event::Ended(Err("The decoder stopped".into())), window, cx)
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Activity);
        assert!(s.notice.contains("Playback failed"), "{}", s.notice);
        assert!(!s.notice.contains("Enter"), "{}", s.notice);
        assert!(!s.notice.contains(" E "), "{}", s.notice);
    });
    // Its one action is beside it: Try again plays it once more.
    cx.simulate_accessibility_activation();
    assert!(a11y(cx).contains("Try playing it again"));
    let retry = cx.debug_bounds("failure-retry").expect("Try again");
    cx.simulate_click(retry.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
    // The engine's own words are behind Details when the sentence leaves
    // them out.
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Ended(Err(
                "Cannot open the file: mpv error -13 (loading failed)".into()
            )),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.notice, "Playback failed: cannot open the file.");
    });
    let tree = a11y(cx);
    assert!(!tree.contains("mpv error -13"), "{tree}");
    let details = cx.debug_bounds("failure-details").expect("Details");
    cx.simulate_click(details.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("mpv error -13 (loading failed)"), "{tree}");
}

/// Opening Activity marks read only notifications it lists: every unread
/// one is listed, however many came in.
#[gpui::test]
fn activity_lists_every_notification_it_marks_read(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    store
        .run_blocking(|r| {
            let ada = r.profiles()?[0].id;
            for i in 0..30 {
                r.notify(ada, &format!("n{i}"), "ready", &format!("Item {i}"), "")?;
            }
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| assert_eq!(s.activity.notifications.len(), 30));
    // The unread ones the badge counted come first on the page.
    let tree = a11y(cx);
    let new = tree.find("Item 29").expect("the newest notification");
    let follows = tree.find("You follow no series yet").expect("the follows");
    assert!(new < follows, "{tree}");
    let unread = store
        .run_blocking(|r| r.unread_notifications(r.profiles()?[0].id))
        .unwrap();
    assert_eq!(unread, 0);
    // A refresh while the page is open keeps the batch, still marked new,
    // and lists what arrived meanwhile with it.
    store
        .run_blocking(|r| {
            r.notify(r.profiles()?[0].id, "late", "ready", "Item late", "")?;
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.background_changed(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let page = &s.activity;
        assert_eq!(page.notifications.len(), 31);
        assert!(page.notifications.iter().all(|n| !n.read), "all still new");
    });
    let tree = a11y(cx);
    let late = tree.find("Item late").expect("the late notification");
    let follows = tree.find("You follow no series yet").expect("the follows");
    assert!(late < follows, "{tree}");
    // The open tab clicked again: back to the top, the batch still new.
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let page = &s.activity;
        assert_eq!(page.notifications.len(), 31);
        assert!(page.notifications.iter().all(|n| !n.read), "still new");
    });
    // Opened again while a refresh is still on its way: the refresh
    // asked for fewer rows than the opening marks read, and still none of
    // them leaves the page.
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    store
        .run_blocking(|r| {
            let ada = r.profiles()?[0].id;
            for i in 0..25 {
                r.notify(ada, &format!("m{i}"), "ready", &format!("More {i}"), "")?;
            }
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.show_activity(window, cx);
        s.reload_activity(false, cx);
    });
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let page = &s.activity;
        let more = page
            .notifications
            .iter()
            .filter(|n| n.title.starts_with("More ") && !n.read)
            .count();
        assert_eq!(more, 25, "every one marked read is listed, as new");
    });
    // Left scrolled down, then opened again for something new: it opens at
    // its top, where the new item is.
    shell.update_in(cx, |s, window, cx| {
        s.activity.scroll.set_offset(gpui::point(px(0.), px(-500.)));
        s.show_home(window, cx);
    });
    store
        .run_blocking(|r| {
            r.notify(r.profiles()?[0].id, "later", "ready", "Item later", "")?;
            Ok(())
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        assert_eq!(s.activity.scroll.offset(), gpui::Point::default());
        let first = s.activity.notifications.first().expect("a notification");
        assert_eq!(first.title, "Item later");
        assert!(!first.read, "shown as new");
        assert!(s.activity.notifications.iter().any(|n| n.read));
    });
    // What was read on an earlier visit sits under a heading of its own,
    // after the follows; the new item stays on top.
    let tree = a11y(cx);
    let new = tree.find("Item later").expect("the new item");
    let follows = tree.find("You follow no series yet").expect("the follows");
    let heading = tree
        .find("Earlier notifications")
        .expect("the earlier heading");
    let old = tree.find("More 24").expect("an earlier notification");
    assert!(
        new < follows && follows < heading && heading < old,
        "{tree}"
    );
    // Older news of an episode with something new is on its row: with
    // nothing else read, there is nothing to put a heading over.
    shell.update(cx, |s, cx| {
        let list = &mut s.activity.notifications;
        list.truncate(2);
        (list[0].key, list[0].read) = ("ready:7:1:2".into(), false);
        (list[1].key, list[1].read) = ("release:7:1:2".into(), true);
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(!tree.contains("Earlier notifications"), "{tree}");
}

/// A short episode left for the next one over its credits counts as
/// watched, though Play now stopped it well before 95 %.
#[gpui::test]
fn an_episode_left_over_its_credits_counts_as_watched(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    let mut time = 0.;
    while time <= 168. {
        snapshot(&shell, cx, clock, time, 200.);
        time += 0.5;
        clock += 0.5;
    }
    cx.run_until_parked();
    let now = cx.debug_bounds("credits-next").expect("the credits card");
    cx.simulate_click(now.center(), gpui::Modifiers::default());
    assert!(sent.try_iter().any(|a| a == Action::Quit));
    end(&shell, cx, End::Stopped);
    assert_eq!(playing(&shell, cx), Some(second));
    store.run_blocking(|_| Ok(())).unwrap();
    let watched = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            Ok(r.progress(ada, first)?.watched)
        })
        .unwrap();
    assert!(watched, "the episode left at 84 % for the next is watched");
}

/// The next episode keeps the screen while its page looks for a source,
/// and gives fullscreen back when none is found: the browsing pages are
/// never left fullscreen with nothing playing.
#[gpui::test]
fn a_next_episode_with_no_source_gives_fullscreen_back(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    assert!(playing(&shell, cx).is_some(), "the first episode plays");
    cx.update(|window, _| window.toggle_fullscreen());
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        let view = s.discover.title.as_ref().unwrap();
        assert_eq!(view.link().episode, Some((1, 2)));
        // Its search ran and found nothing to play.
        assert!(view.search.is_some() && !view.autoplay);
    });
    assert!(
        !cx.update(|window, _| window.is_fullscreen()),
        "given back when nothing is found"
    );
}

/// While the next episode's page finds its source, the viewer stays on the
/// player's Up next card, in fullscreen, told which episode and how far it
/// got; the page under it is not shown. Escape there stops looking and
/// gives the screen back.
#[gpui::test]
fn the_next_episode_is_found_under_the_up_next_card(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    find_and_save(&shell, cx, 1, 0);
    assert!(playing(&shell, cx).is_some(), "the first episode plays");
    cx.update(|window, _| window.toggle_fullscreen());
    // The next episode's search asks one indexer, which has not answered.
    let (_answer, events) = async_channel::unbounded();
    shell.update(cx, |s, _| {
        s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
    });
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 600.);
    end(&shell, cx, End::Natural);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(s.finding_next(), "finding the next episode's source");
    });
    assert!(
        cx.debug_bounds("player-up-next").is_some(),
        "the Up next card"
    );
    assert!(
        cx.debug_bounds("title-play").is_none(),
        "not the page under it"
    );
    let tree = a11y(cx);
    assert!(
        tree.contains("Up next: Coastline · S1 E2 · Lies. Finding a source"),
        "{tree}"
    );
    assert!(
        cx.update(|window, _| window.is_fullscreen()),
        "still fullscreen"
    );

    // Escape: stop looking, and the screen is given back.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_ne!(s.page, Page::Title);
        assert!(!s.handoff);
        assert!(s.discover.title.as_ref().is_none_or(|t| !t.autoplay));
    });
    assert!(cx.debug_bounds("player-up-next").is_none());
    assert!(!cx.update(|window, _| window.is_fullscreen()));
}

/// Every way to press Play is answered within 100 ms by the player and
/// its opening card, while the source is still opening: Enter on a card,
/// the lead's Play, the card menu's Play and the title page's Play.
#[gpui::test]
fn every_play_is_answered_within_100_ms(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    // Timed from the press to the first frame drawn after it, with
    // nothing else run in between; the rest runs after.
    let opened = |what: &str, pressed: std::time::Instant, cx: &mut VisualTestContext| {
        let took = pressed.elapsed();
        assert!(
            cx.debug_bounds("player-opening").is_some(),
            "{what}: no opening card"
        );
        assert!(
            took < Duration::from_millis(100),
            "{what}: answered in {took:?}"
        );
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player, "{what}"));
        cx.run_until_parked();
    };
    // Watched a while, so the title leads Home as Continue Watching.
    let stop = |cx: &mut VisualTestContext| {
        let mut clock = 0.;
        play_through(&shell, cx, &mut clock, 0., 100.);
        end(&shell, cx, End::Stopped);
        shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
        cx.run_until_parked();
    };
    // Space on Home's chosen card.
    shell.update_in(cx, |s, window, cx| s.focus_shelf(window, cx));
    let pressed = std::time::Instant::now();
    key_frame(cx, "space");
    opened("Space on a card", pressed, cx);
    stop(cx);

    // Enter on the card Continue Watching holds.
    shell.update_in(cx, |s, window, cx| {
        let shelf = s
            .shelves
            .iter()
            .position(|s| s.title == "Continue Watching")
            .expect("Continue Watching");
        s.select(shelf, 0, window, cx);
        s.focus_shelf(window, cx);
    });
    cx.run_until_parked();
    let pressed = std::time::Instant::now();
    key_frame(cx, "enter");
    opened("Enter on a Continue Watching card", pressed, cx);
    stop(cx);

    // The lead's Play.
    let at = cx
        .debug_bounds("lead-play")
        .unwrap_or_else(|| panic!("the lead's Play: {:?}", shelf_titles(&shell, cx)))
        .center();
    let pressed = std::time::Instant::now();
    click_frame(cx, at);
    opened("the lead's Play", pressed, cx);
    stop(cx);

    // The card menu's Play, its first item.
    shell.update_in(cx, |s, window, cx| s.menu_for_selection(window, cx));
    cx.run_until_parked();
    let pressed = std::time::Instant::now();
    key_frame(cx, "enter");
    opened("the card menu's Play", pressed, cx);
    stop(cx);

    // The title page's Play.
    let at = cx
        .debug_bounds("lead-details")
        .expect("the lead's details")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    let at = cx
        .debug_bounds("title-play")
        .expect("the title's Play")
        .center();
    let pressed = std::time::Instant::now();
    click_frame(cx, at);
    opened("the title page's Play", pressed, cx);
}

/// Play on a title whose source must be found first is answered within
/// 100 ms as well: the player's opening card names what opens, from the
/// title page and from an Activity row, and holds the screen while the
/// source is found. Escape stops there: the title page's Play stays on
/// that page.
#[gpui::test]
fn plays_that_must_find_a_source_are_answered_within_100_ms(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let saved = store
        .run_blocking(|r| {
            let id = r.save_catalog(
                &series("Coastline", "100"),
                &[
                    episode(1, "Pilot", Some("2020-01-01"), None),
                    episode(2, "Lies", Some("2020-01-08"), None),
                ],
            )?;
            let ada = r.profiles()?[0].id;
            r.follow(ada, id)?;
            r.mark_episodes(ada, id, &[(1, 1)], true)?;
            r.notify(
                ada,
                &format!("release:{id}:1:2"),
                "release",
                "New episode: Coastline S1 E2",
                "A source was found",
            )?;
            Ok(r.catalog(id)?.unwrap())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    // Its one indexer never answers: the source is still being found.
    let silent = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        let (answer, events) = async_channel::unbounded();
        std::mem::forget(answer);
        shell.update(cx, |s, _| {
            s.discover.fake_sources = Some((vec!["torznab:Home".into()], events))
        });
    };
    let held = |what: &str, pressed: std::time::Instant, cx: &mut VisualTestContext| {
        let took = pressed.elapsed();
        assert!(
            cx.debug_bounds("player-opening").is_some(),
            "{what}: no opening card"
        );
        assert!(
            took < Duration::from_millis(100),
            "{what}: answered in {took:?}"
        );
        assert!(cx.debug_bounds("title-play").is_none(), "{what}: a page");
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("player-opening").is_some(),
            "{what}: held while the source is found"
        );
        let tree = a11y(cx);
        assert!(tree.contains("Opening: Coastline"), "{what}: {tree}");
    };

    // The title page's Play.
    silent(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.show_title(saved.clone(), None, false, window, cx)
    });
    cx.run_until_parked();
    let at = cx
        .debug_bounds("title-play")
        .expect("the title's Play")
        .center();
    let pressed = std::time::Instant::now();
    click_frame(cx, at);
    held("the title page's Play", pressed, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title, "stopped on the page it was pressed on");
        assert!(!s.handoff && !s.starting());
    });
    assert!(cx.debug_bounds("title-play").is_some());

    // Stop is a click too.
    silent(&shell, cx);
    let at = cx
        .debug_bounds("title-play")
        .expect("the title's Play")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    let stop = cx.debug_bounds("handoff-stop").expect("a Stop button");
    cx.simulate_click(stop.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        assert!(!s.handoff && !s.starting());
    });

    // An Activity row's Play for an episode with no source yet.
    silent(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let play = (0..3)
        .find_map(|i| cx.debug_bounds(format!("notification-play-{i}").leak()))
        .expect("the notification's Play");
    let pressed = std::time::Instant::now();
    click_frame(cx, play.center());
    held("the Activity row's Play", pressed, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Activity, "back where Play was pressed");
        assert!(!s.handoff);
    });

    // On Home: the lead's Play, Space on the card, and the card menu's
    // Play, each for the episode whose source is still to be found.
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let back_home = |what: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert_eq!(s.page, Page::Home, "{what}: back on Home");
            assert!(!s.handoff && !s.starting(), "{what}");
        });
    };
    silent(&shell, cx);
    let at = cx
        .debug_bounds("lead-play")
        .unwrap_or_else(|| panic!("the lead's Play: {:?}", shelf_titles(&shell, cx)))
        .center();
    let pressed = std::time::Instant::now();
    click_frame(cx, at);
    held("Home's lead Play", pressed, cx);
    back_home("the lead", cx);

    silent(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        let (shelf, item) = s
            .shelves
            .iter()
            .enumerate()
            .find_map(|(i, sh)| {
                sh.works
                    .iter()
                    .position(|w| w.title.contains("Coastline"))
                    .map(|j| (i, j))
            })
            .expect("Coastline on Home");
        s.select(shelf, item, window, cx);
        s.focus_shelf(window, cx);
    });
    cx.run_until_parked();
    let pressed = std::time::Instant::now();
    key_frame(cx, "space");
    held("Space on Home's card", pressed, cx);
    back_home("Space", cx);

    silent(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.menu_for_selection(window, cx));
    cx.run_until_parked();
    let pressed = std::time::Instant::now();
    key_frame(cx, "enter");
    held("the card menu's Play", pressed, cx);
    back_home("the card menu", cx);
}

/// A Home card does what its shelf is for: one under Continue Watching
/// plays, one in the Library opens its page as a poster does in Discover,
/// and Space plays any of them. Each says which.
#[gpui::test]
fn home_cards_play_what_is_being_watched_and_open_the_rest(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.focus_shelf(window, cx));
    cx.run_until_parked();
    assert!(a11y(cx).contains("opens its page"));
    // A Library card: its page.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Title));
    assert_eq!(playing(&shell, cx), None);
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    // Space plays it.
    shell.update_in(cx, |s, window, cx| s.focus_shelf(window, cx));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
    let mut clock = 0.;
    play_through(&shell, cx, &mut clock, 0., 100.);
    end(&shell, cx, End::Stopped);
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    cx.run_until_parked();
    // Under Continue Watching, a click plays.
    let (shelf, item) = shell.read_with(cx, |s, _| {
        let shelf = s
            .shelves
            .iter()
            .position(|s| s.title == "Continue Watching")
            .expect("Continue Watching");
        (shelf, 0)
    });
    shell.update_in(cx, |s, window, cx| s.activate(shelf, item, window, cx));
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
}

/// Press at `at` with nothing else run, then draw one frame: what the
/// viewer sees in the frame after the press.
pub(super) fn click_frame(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    });
}

/// Press and release `key` with nothing else run, then draw one frame.
fn key_frame(cx: &mut VisualTestContext, key: &'static str) {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    let keystroke = Keystroke::parse(key).unwrap();
    cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        window.draw(cx).clear(cx);
    });
}

/// Play on the Downloads page and on an Activity row is answered within
/// 100 ms too: the player and its opening card, in the next frame.
#[gpui::test]
fn downloads_and_activity_plays_are_answered_within_100_ms(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let (video, size) = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let (download, _) = r.start_download(ada, first, &path)?;
            let done = r.complete_download(download.id, &[])?;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.mark_episodes(ada, coastline, &[(1, 1)], true)?;
            r.notify(
                ada,
                &format!("ready:{coastline}:1:2"),
                "ready",
                "Ready to play: Coastline S1 E2",
                "Its first minute is saved on this computer.",
            )?;
            Ok((done.video(), done.size))
        })
        .unwrap();
    std::fs::create_dir_all(video.parent().unwrap()).unwrap();
    std::fs::File::create(&video)
        .unwrap()
        .set_len(size)
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..2 {
            store.run_blocking(|_| Ok(())).unwrap();
            cx.run_until_parked();
        }
    };
    // Timed from the press to the first frame drawn after it, with
    // nothing else run in between; the rest runs after.
    let opened = |what: &str, pressed: std::time::Instant, cx: &mut VisualTestContext| {
        let took = pressed.elapsed();
        assert!(
            cx.debug_bounds("player-opening").is_some(),
            "{what}: no opening card"
        );
        assert!(
            took < Duration::from_millis(100),
            "{what}: answered in {took:?}"
        );
        shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player, "{what}"));
        cx.run_until_parked();
    };

    // A finished download's Play.
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    settle(cx);
    let id = shell.read_with(cx, |s, _| s.downloads.list[0].id);
    let play = cx
        .debug_bounds(Box::leak(format!("download-{id}-play").into_boxed_str()))
        .expect("a Play button");
    let pressed = std::time::Instant::now();
    click_frame(cx, play.center());
    opened("the download's Play", pressed, cx);
    end(&shell, cx, End::Stopped);
    settle(cx);

    // An Activity row's Play.
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    settle(cx);
    let play = (0..3)
        .find_map(|i| cx.debug_bounds(format!("notification-play-{i}").leak()))
        .expect("the notification's Play");
    let pressed = std::time::Instant::now();
    click_frame(cx, play.center());
    opened("the Activity row's Play", pressed, cx);
}

/// Play is answered in the next frame: the player shows what is opening,
/// then the stage it reached and how long it has taken, in plain words.
#[gpui::test]
fn play_is_answered_at_once_and_the_opening_says_where_it_is(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let pressed = std::time::Instant::now();
    shell.update_in(cx, |s, window, cx| {
        let (shelf, item) = s.find(first.0 as u64).expect("a card");
        s.play(shelf, item, window, cx);
    });
    // One frame later, with nothing else run: the player and its card.
    assert!(cx.debug_bounds("player-opening").is_some());
    assert!(
        pressed.elapsed() < Duration::from_millis(100),
        "answered in {:?}",
        pressed.elapsed()
    );
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
    // The stage the opening reports, then the transfer it waits on.
    let state = |notice: &str, summary: &str, clock: f64| {
        Event::Snapshot(Box::new(Snapshot {
            clock,
            notice: notice.into(),
            summary: summary.into(),
            starving: true,
            ..Default::default()
        }))
    };
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            state(
                "Connecting to people who share it, and checking what is saved",
                "",
                0.,
            ),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(
        a11y(cx).contains("Connecting to people who share it, and checking what is saved"),
        "{}",
        a11y(cx)
    );
    shell.update_in(cx, |s, window, cx| {
        s.handle(state("", "12 peers · 4.2 Mbit/s", 6.), window, cx)
    });
    // Counted from the press, whatever the player's own clock says.
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("Buffering · 12 peers · 4.2 Mbit/s · 6 s"),
        "{tree}"
    );
    // A length is known but nothing plays yet: still opening.
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                clock: 7.,
                duration: Some(600.),
                starving: true,
                ..Default::default()
            })),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("player-opening").is_some(),
        "until a position"
    );
    // The first position ends the opening.
    shell.update_in(cx, |s, window, cx| {
        s.handle(
            Event::Snapshot(Box::new(Snapshot {
                presented: true,
                clock: 8.,
                time: Some(0.),
                duration: Some(600.),
                ..Default::default()
            })),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-opening").is_none());
}

/// A stall mid-play is said over the picture, with what it waits on, and
/// goes when playback does.
#[gpui::test]
fn a_stall_mid_play_says_it_is_buffering(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    assert!(cx.debug_bounds("player-buffering").is_none());
    let stalled = |starving: bool, clock: f64| {
        Event::Snapshot(Box::new(Snapshot {
            presented: true,
            clock,
            time: Some(30.),
            duration: Some(600.),
            starving,
            summary: "Waiting 12 s: peers are not sending this part yet".into(),
            ..Default::default()
        }))
    };
    shell.update_in(cx, |s, window, cx| {
        s.handle(stalled(true, clock), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-buffering").is_some());
    assert!(a11y(cx).contains("Buffering · Waiting 12 s: peers are not sending this part yet"));
    shell.update_in(cx, |s, window, cx| {
        s.handle(stalled(false, clock + 0.5), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("player-buffering").is_none());
}

/// A finished download plays from the Downloads page.
#[gpui::test]
fn a_finished_download_plays_from_downloads(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let video = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let (download, _) = r.start_download(ada, first, &path)?;
            let done = r.complete_download(download.id, &[])?;
            Ok((done.video(), done.size))
        })
        .unwrap();
    // Its file, at full length.
    let (video, size) = video;
    std::fs::create_dir_all(video.parent().unwrap()).unwrap();
    std::fs::File::create(&video)
        .unwrap()
        .set_len(size)
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_downloads(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert!(a11y(cx).contains("Play Coastline S01E01"), "{}", a11y(cx));
    let id = shell.read_with(cx, |s, _| s.downloads.list[0].id);
    let play = cx
        .debug_bounds(Box::leak(format!("download-{id}-play").into_boxed_str()))
        .expect("a Play button");
    cx.simulate_click(play.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(playing(&shell, cx), Some(first));
}

/// A token TMDB refuses is not kept: it stays in the field, and the
/// viewer is told which token to copy.
#[gpui::test]
fn a_token_tmdb_refuses_is_not_kept(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.check_token = |_, _| {
            Err(torflix_providers::Error {
                provider: "tmdb",
                failure: torflix_providers::Failure::Unauthorized,
                body: String::new(),
            })
        };
        s.connect_catalog(window, cx);
        s.settings_page.tmdb.text = "wrong-token".into();
    });
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.settings_page.category,
            crate::ui::settings::Category::Accounts
        )
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(
            s.settings_page.key_status.contains("refused"),
            "{}",
            s.settings_page.key_status
        );
        assert_eq!(s.settings_page.tmdb.text, "wrong-token");
        assert!(s.credentials.get(crate::ui::settings::TMDB).is_none());
    });
}

/// Discover searches once typing pauses, once for the whole word, and an
/// emptied box goes back to the suggestions.
#[gpui::test]
fn discover_searches_as_the_viewer_types(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, _, _, _| {
            ASKED.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new().into())
        };
        s.all_suggested = vec![crate::ui::library::Work::opening(
            3,
            "Laughs",
            "Movie".into(),
            crate::ui::library::Open {
                title: suggested(TitleKind::Movie, 3, "Laughs", &["Comedy"]),
                catalog: None,
                episode: None,
            },
        )];
        s.filter_results();
        s.show_discover(window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("c o a");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.simulate_keystrokes("s t");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(ASKED.load(Ordering::SeqCst), 0, "still typing");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(ASKED.load(Ordering::SeqCst), 1, "one search for the word");
    // Finding nothing is a result: said once, where the results would be,
    // with nothing that was never asked for under it.
    let tree = a11y(cx);
    assert!(tree.contains("No results for “coast”"), "{tree}");
    assert!(cx.debug_bounds("results-empty").is_some());
    assert!(
        !tree.contains("Laughs"),
        "no suggestions as results: {tree}"
    );
    let back = cx.debug_bounds("results-clear").expect("a way back");
    cx.simulate_click(back.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(a11y(cx).contains("Laughs"), "the suggestions again");
    shell.update_in(cx, |s, window, cx| {
        s.discover.query.focus.focus(window, cx);
        s.discover.query.text = "coast".into();
    });
    // Emptied, the box shows the suggestions again.
    cx.simulate_keystrokes("ctrl-backspace");
    shell.read_with(cx, |s, _| {
        assert!(s.discover.hits.is_empty());
        assert!(s.discover.status.is_empty());
    });
}

/// The control that has the keys, as a screen reader names it.
pub(super) fn focused_label(cx: &mut VisualTestContext) -> String {
    let tree: serde_json::Value = serde_json::from_str(&a11y(cx)).unwrap();
    let focus = tree["gpui_focus"].as_str().unwrap_or_default();
    tree["nodes"][focus]["aria"]["label"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The player's panels are reached with Tab like its bar: the framing
/// panel's crop buttons press with Enter.
#[gpui::test]
fn the_framing_panel_works_from_the_keyboard(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 5.);
    cx.simulate_keystrokes("i");
    let _ = sent.try_iter().count();
    let press = |key: &'static str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    let mut seen = Vec::new();
    for _ in 0..40 {
        press("tab", cx);
        let label = focused_label(cx);
        if label == "Crop Left edge" {
            break;
        }
        // The finer controls are folded away until asked for.
        if label == "Crop, zoom and move" {
            assert!(cx.debug_bounds("Crop(Left, 4)").is_none());
            press("enter", cx);
        }
        seen.push(label);
    }
    assert!(seen.iter().any(|l| l == "Fit picture"), "{seen:?}");
    assert_eq!(
        focused_label(cx),
        "Crop Left edge",
        "reached through {seen:?}"
    );
    press("enter", cx);
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(
        actions,
        [Action::Crop(torflix_player::Edge::Left, 4)],
        "pressed once"
    );
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
}

/// Add's torrent page is reached with Tab from its link field: Open
/// link, then the .torrent file chooser.
#[gpui::test]
fn adding_a_torrent_works_from_the_keyboard(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_import(window, cx));
    shell.update_in(cx, |s, window, cx| s.import.link.focus.focus(window, cx));
    let mut seen = vec![focused_label(cx)];
    for _ in 0..3 {
        cx.simulate_keystrokes("tab");
        seen.push(focused_label(cx));
    }
    assert!(
        seen.iter()
            .any(|l| l == "Open this link and list its videos")
            && seen.iter().any(|l| l == "Choose a .torrent file"),
        "{seen:?}"
    );
}

/// Text a reader sees as one character is one: the caret and Backspace go
/// over an accented letter or an emoji with its skin tone whole. An input
/// method composes in place, underlined, and its commit is one edit; a dead
/// key is left to the platform, which makes the letter with the next key.
#[gpui::test]
fn text_fields_take_accents_emoji_and_input_methods(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| s.show_discover(window, cx));
    cx.run_until_parked();
    let text =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.query.text.clone());
    // From the platform, as Windows' WM_CHAR or macOS's insertText send it.
    let commit = |t: &str, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            s.replace_text_in_range(None, t, window, cx)
        });
        cx.run_until_parked();
    };
    commit("Ame\u{301}lie 👍🏽", cx);
    assert_eq!(text(cx), "Ame\u{301}lie 👍🏽");
    // Pasting what holds no text takes nothing out of the field.
    cx.write_to_clipboard(gpui::ClipboardItem { entries: vec![] });
    cx.simulate_keystrokes("ctrl-a ctrl-v end");
    assert_eq!(text(cx), "Ame\u{301}lie 👍🏽");
    // Backspace takes the thumb and its skin tone together.
    cx.simulate_keystrokes("backspace backspace");
    assert_eq!(text(cx), "Ame\u{301}lie");
    // Left over "lie" and the accented e is one step; Backspace takes both
    // of its code points.
    cx.simulate_keystrokes("left left left backspace");
    assert_eq!(text(cx), "Amlie");
    cx.simulate_keystrokes("ctrl-z end");
    assert_eq!(text(cx), "Ame\u{301}lie");

    // An input method composes: shown in the field, not yet an edit.
    cx.simulate_keystrokes("space");
    shell.update_in(cx, |s, window, cx| {
        s.replace_and_mark_text_in_range(None, "か", None, window, cx);
        s.replace_and_mark_text_in_range(None, "かん", None, window, cx);
    });
    assert_eq!(text(cx), "Ame\u{301}lie かん");
    let marked = shell.update_in(cx, |s, window, cx| s.marked_text_range(window, cx));
    assert_eq!(
        marked,
        Some(8..10),
        "counted in UTF-16, as input methods count"
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Candidates are listed at the caret, not at the field's start.
    shell.update_in(cx, |s, window, cx| {
        let field = s.discover.query.bounds.get().expect("drawn");
        let at = s
            .bounds_for_range(8..10, field, window, cx)
            .expect("a place");
        assert!(at.left() > field.left() + px(60.), "{at:?} in {field:?}");
        assert!(at.size.width > px(10.) && field.contains(&at.center()));
        // The caret alone, and what stands under a point: the same place.
        let caret = s.bounds_for_range(9..9, field, window, cx).unwrap();
        assert!(caret.left() > at.left() && caret.left() < at.right());
        assert!(caret.size.width < px(10.));
        let under = |x| gpui::point(x, field.center().y);
        let index = s.character_index_for_point(under(at.left() + px(1.)), window, cx);
        assert_eq!(index, Some(8), "the first composed character");
        let index = s.character_index_for_point(under(caret.left() + px(1.)), window, cx);
        assert_eq!(index, Some(9), "the second");
        let off = gpui::point(field.left() - px(20.), field.center().y);
        assert_eq!(s.character_index_for_point(off, window, cx), None);
    });
    // A composition longer than the field: the clause being chosen stays in
    // sight at its start, middle and end.
    let long = "かんじ".repeat(40);
    for chosen in [0..3, 60..63, 117..120] {
        shell.update_in(cx, |s, window, cx| {
            s.replace_and_mark_text_in_range(None, &long, Some(chosen.clone()), window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.update_in(cx, |s, window, cx| {
            let field = s.discover.query.bounds.get().expect("drawn");
            let range = 8 + chosen.start..8 + chosen.end;
            let at = s.bounds_for_range(range, field, window, cx).unwrap();
            assert!(
                at.size.width > px(20.) && at.left() >= field.left() && at.right() <= field.right(),
                "{chosen:?} at {at:?} in {field:?}"
            );
        });
    }
    // A key while it composes goes to it, through the window's handler:
    // here the commit.
    commit("漢", cx);
    assert_eq!(text(cx), "Ame\u{301}lie 漢");
    let marked = shell.update_in(cx, |s, window, cx| s.marked_text_range(window, cx));
    assert_eq!(marked, None);
    // The commit is one edit, the composition no step of its own.
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "Ame\u{301}lie ");
    // Dismissed over a selection, the text is back and still selected, and
    // there is nothing to undo for it.
    cx.simulate_keystrokes("ctrl-a");
    shell.update_in(cx, |s, window, cx| {
        s.replace_and_mark_text_in_range(None, "か", None, window, cx);
        s.replace_and_mark_text_in_range(None, "", None, window, cx);
    });
    assert_eq!(text(cx), "Ame\u{301}lie ");
    commit("z", cx);
    assert_eq!(text(cx), "z", "it was still selected");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "Ame\u{301}lie ");
    // Composed over a selection, the commit is one edit too: Undo gives
    // back the text it replaced.
    cx.simulate_keystrokes("ctrl-a");
    shell.update_in(cx, |s, window, cx| {
        s.replace_and_mark_text_in_range(None, "か", None, window, cx);
        s.replace_and_mark_text_in_range(None, "かん", None, window, cx);
    });
    assert_eq!(text(cx), "かん");
    commit("漢", cx);
    assert_eq!(text(cx), "漢");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "Ame\u{301}lie ");
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(text(cx), "漢");
    cx.simulate_keystrokes("ctrl-z end");
    // Moving the caret ends an edit: what is typed after it is undone on
    // its own, even where the caret came back to the same place.
    let before = text(cx);
    cx.simulate_input("ab");
    cx.simulate_keystrokes("left right");
    cx.simulate_input("cd");
    assert_eq!(text(cx), format!("{before}abcd"));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), format!("{before}ab"));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), before);

    // While composing, the field leaves typed keys to the input method:
    // the window hands them over and they replace the composition.
    shell.update_in(cx, |s, window, cx| {
        s.replace_and_mark_text_in_range(None, "k", None, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("a");
    assert_eq!(text(cx), "Ame\u{301}lie a");

    // A dead key: left to the platform, as is the key after it, and not
    // taken as a shortcut by the page around the field.
    let dead = |key: &str, cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Default::default(),
                key: key.into(),
                key_char: Some(key.into()),
            },
            is_held: false,
            prefer_character_input: true,
        });
    };
    dead("´", cx);
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("e").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    assert_eq!(text(cx), "Ame\u{301}lie a", "neither key typed itself");
    commit("é", cx);
    assert_eq!(text(cx), "Ame\u{301}lie aé");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
}

/// Text fields edit as an OS text box does: the caret moves by character
/// and word, Shift selects, and cut, copy and paste use the clipboard.
#[gpui::test]
fn text_fields_edit_like_any_text_box(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| s.show_discover(window, cx));
    let text =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.discover.query.text.clone());
    cx.simulate_keystrokes("t h e space p i e r");
    // A typo two words back, mended without retyping the rest.
    cx.simulate_keystrokes("ctrl-left ctrl-left delete T");
    assert_eq!(text(cx), "The pier");
    cx.simulate_keystrokes("end shift-ctrl-left");
    cx.simulate_keystrokes("ctrl-x");
    assert_eq!(text(cx), "The ");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("pier")
    );
    cx.simulate_keystrokes("home ctrl-v space");
    assert_eq!(text(cx), "pier The ");
    cx.simulate_keystrokes("ctrl-a B a y");
    assert_eq!(text(cx), "Bay");
    cx.simulate_keystrokes("home delete");
    assert_eq!(text(cx), "ay");
    // Undo goes back an edit at a time, a typed word at once; Redo again.
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "Bay");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "pier The ");
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(text(cx), "Bay");
    cx.simulate_keystrokes("ctrl-shift-z");
    assert_eq!(text(cx), "ay");
    // What an edit replaced is selected again: typing replaces it anew.
    cx.simulate_keystrokes("ctrl-a Q ctrl-z");
    assert_eq!(text(cx), "ay");
    cx.simulate_keystrokes("s o ctrl-z");
    assert_eq!(text(cx), "ay");
    cx.simulate_keystrokes("left delete");
    assert_eq!(text(cx), "y", "the selection's start");

    // Words as Unicode bounds them: an accent typed as its own code point
    // stays with its letter.
    cx.simulate_keystrokes("ctrl-a backspace");
    shell.update_in(cx, |s, window, cx| {
        use gpui::EntityInputHandler;
        s.replace_text_in_range(None, "Ame\u{301}lie Poulain", window, cx)
    });
    cx.simulate_keystrokes("ctrl-left ctrl-left ctrl-right X");
    assert_eq!(text(cx), "Ame\u{301}lieX Poulain");
    cx.simulate_keystrokes("ctrl-right ctrl-left shift-ctrl-right");
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("Poulain")
    );
    // A paste keeps its spaces, as a text box does; only a line break
    // goes, the field being one line.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("  two  words \n".into()));
    cx.simulate_keystrokes("ctrl-a ctrl-v");
    assert_eq!(text(cx), "  two  words ");

    // The pointer: a click places the caret, Shift+click selects to it,
    // a double click picks a word, and a drag selects what it crosses.
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
    let field = cx
        .debug_bounds("field-Search movies and series")
        .expect("the search field");
    let start = point(field.left() + px(14.), field.center().y);
    let far = point(field.right() - px(4.), field.center().y);
    let press = |cx: &mut VisualTestContext, at, modifiers, click_count| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count,
        });
    };
    cx.simulate_keystrokes("ctrl-a a l p h a space b e t a");
    press(cx, start, Modifiers::default(), 1);
    cx.simulate_keystrokes("X");
    assert_eq!(text(cx), "Xalpha beta");
    press(cx, far, Modifiers::default(), 1);
    cx.simulate_keystrokes("s");
    assert_eq!(text(cx), "Xalpha betas");
    press(cx, start, Modifiers::shift(), 1);
    cx.simulate_keystrokes("Y");
    assert_eq!(text(cx), "Y");
    cx.simulate_keystrokes("backspace a l p h a space b e t a");
    press(
        cx,
        point(start.x + px(8.), start.y),
        Modifiers::default(),
        2,
    );
    cx.simulate_keystrokes("Z");
    assert_eq!(text(cx), "Z beta");
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: start,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseMoveEvent {
        position: far,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: far,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    cx.simulate_keystrokes("Q");
    assert_eq!(text(cx), "Q");
}

/// Settings works from the keyboard: Shift+Tab reaches the list of parts,
/// arrows choose one, Tab goes on into its controls, and Space presses them.
#[gpui::test]
fn settings_work_from_the_keyboard(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_keystrokes("s");
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-tab");
    shell.update_in(cx, |s, window, _| {
        assert!(
            s.settings_page.tabs.is_focused(window),
            "Tab reaches the parts"
        )
    });
    cx.simulate_keystrokes("down");
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.settings_page.category,
            crate::ui::settings::Category::Home
        )
    });
    // On into Home and display, as drawn: its first genre.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    let before = shell.read_with(cx, |s, _| s.settings.genres.clone());
    // A key press is down then up; the focused control acts on the up.
    cx.simulate_keystrokes("space");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    cx.run_until_parked();
    let after = shell.read_with(cx, |s, _| s.settings.genres.clone());
    assert_ne!(before, after, "Space chose the focused genre");
    assert!(after.iter().any(|g| g == torflix_core::settings::GENRES[0]));
    // Shift+Tab goes back to the parts.
    cx.simulate_keystrokes("shift-tab");
    shell.update_in(cx, |s, window, _| {
        assert!(s.settings_page.tabs.is_focused(window))
    });
}

/// Back from a title opened from another title's page returns to that page
/// as it was left: the same episode chosen, scrolled where it was.
#[gpui::test]
fn back_from_a_related_title_returns_to_the_page_as_it_was(cx: &mut TestAppContext) {
    let (store, _ada) = ada_store(false);
    let (first, second) = store
        .run_blocking(|r| {
            // Enough episodes for the page to scroll.
            let episodes: Vec<_> = (1..=30)
                .map(|n| episode(n, &format!("Part {n}"), Some("2020-01-01"), None))
                .collect();
            let a = r.save_catalog(&series("Coastline", "100"), &episodes)?;
            let b = r.save_catalog(&series("Harbour", "200"), &episodes)?;
            Ok((r.catalog(a)?.unwrap(), r.catalog(b)?.unwrap()))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let (a, b) = (first.id, second.id);
    shell.update_in(cx, |s, window, cx| {
        // The other title's rows are taller: the same episodes, elsewhere.
        let about = |number| torflix_providers::tmdb::EpisodeNote {
            season: 1,
            number,
            overview: "What it is about.".into(),
            runtime: None,
        };
        s.discover
            .notes
            .insert((200, 1), (1..=30).map(about).collect());
        s.show_title(first, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    let scrolled = gpui::point(px(0.), px(-900.));
    shell.update_in(cx, |s, window, cx| {
        assert_eq!(s.discover.title.as_ref().unwrap().episode, Some(0));
        s.discover.title_scroll.set_offset(scrolled);
        // A related title opens from this page.
        s.show_title(second, None, false, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.discover.title.as_ref().unwrap().catalog.id, b);
    });
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Title);
        let view = s.discover.title.as_ref().unwrap();
        assert_eq!(view.catalog.id, a);
        assert_eq!(view.episode, Some(0), "the episode chosen there");
        assert_eq!(s.discover.title_scroll.offset(), scrolled, "where it was");
    });
    // Back again leaves the titles for where they were opened from.
    shell.update_in(cx, |s, window, cx| s.go_back(window, cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Home);
        assert!(s.discover.title_back.is_empty());
    });
}

/// A sync pairing code grants access to the space: it never enters the
/// accessibility tree, typed in or issued; Copy code hands an issued one
/// over.
#[gpui::test]
fn pairing_codes_stay_out_of_the_accessibility_tree(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        s.settings_page.sync.have_code = true;
        s.settings_page.sync.invitation.text = "QX7-PAIR-2219".into();
    });
    let tree = a11y(cx);
    assert!(!tree.contains("QX7-PAIR-2219"), "{tree}");
    assert!(tree.contains("13 characters entered"), "{tree}");
    // Typed in, it stays in its field: neither copied nor cut out of it.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    shell.update_in(cx, |s, window, cx| {
        s.settings_page.sync.invitation.focus.focus(window, cx)
    });
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    cx.simulate_keystrokes("ctrl-x");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("before")
    );
    shell.read_with(cx, |s, _| {
        assert_eq!(s.settings_page.sync.invitation.text, "QX7-PAIR-2219")
    });
    // Issued here for another device: shown, not said.
    shell.update_in(cx, |s, _, cx| {
        let profile = s.profile.as_ref().unwrap().id;
        let sync = &mut s.settings_page.sync;
        sync.link = Some(torflix_store::SyncLink {
            profile,
            server: "https://sync.example".into(),
            space: "space".into(),
            device: 1,
            enabled: true,
            reviewing: false,
            etag: None,
            linked_ms: 0,
            last_success_ms: None,
            last_error: None,
            failures: 0,
            pending: 0,
            marks: 0,
            settings: 0,
        });
        sync.invitation_code = Some("Enter it on the other device within 9 min.".into());
        sync.invitation_value = Some("ZZ9-CODE-7781".into());
        cx.notify();
    });
    let tree = a11y(cx);
    assert!(!tree.contains("ZZ9-CODE-7781"), "{tree}");
    assert!(tree.contains("Copy the code"), "{tree}");
    assert!(tree.contains("within 9 min"), "{tree}");
    let copy = cx.debug_bounds("sync-copy-code").expect("Copy code");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("ZZ9-CODE-7781")
    );
}

/// The player works from the keyboard as well as by its shortcuts: Tab
/// reaches the bar's controls and keeps the bar in sight, Space presses
/// the focused one (once), and Escape gives the keys back to the picture.
/// A click on the picture pauses, as in browser video.
#[gpui::test]
fn the_player_works_from_the_keyboard_and_a_click(cx: &mut TestAppContext) {
    use gpui::{KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    let bar = |cx: &mut VisualTestContext| cx.update(|w, cx| shell.read(cx).bar_visible(w, cx));
    assert!(!bar(cx), "the bar has gone");
    let _: Vec<Action> = sent.try_iter().collect();
    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }
    // The seek slider first: the arrows move it, Space still pauses.
    cx.simulate_accessibility_activation();
    press(cx, "tab");
    shell.update_in(cx, |s, window, _| {
        assert!(
            s.bar_ends.0.is_focused(window),
            "Tab lands on the seek slider"
        )
    });
    press(cx, "left");
    press(cx, "space");
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Seek(-10), Action::Pause]);
    // Then Back, then Pause.
    press(cx, "tab");
    press(cx, "tab");
    let tree = a11y(cx);
    let focus = tree
        .split("\"gpui_focus\": \"")
        .nth(1)
        .map(|t| t.split('"').next());
    assert!(focus.flatten().is_some(), "a control has the keys");
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    assert!(
        bar(cx),
        "the bar stays while one of its controls has the keys"
    );
    press(cx, "space");
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Pause], "pressed once");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Player));
    // On through the bar, the volume slider is reached too: Up raises it.
    let mut volume = false;
    for _ in 0..8 {
        press(cx, "tab");
        if shell.update_in(cx, |s, window, _| s.volume_focus.is_focused(window)) {
            volume = true;
            break;
        }
    }
    assert!(volume, "Tab reaches the volume slider");
    press(cx, "up");
    let actions: Vec<Action> = sent.try_iter().collect();
    assert!(
        matches!(actions.as_slice(), [Action::Volume(by)] if *by > 0),
        "{actions:?}"
    );
    // Escape: the picture's keys again; Space is the player's pause.
    press(cx, "escape");
    shell.update_in(cx, |s, window, _| {
        assert!(s.player_focus.is_focused(window))
    });
    press(cx, "space");
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Pause]);
    // A click on the picture.
    let video = cx.debug_bounds("video-input").expect("the picture");
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: video.center(),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: video.center(),
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    // At once, not after waiting for a second click.
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Pause]);
    // A double click is fullscreen and leaves playback as it was.
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: video.center(),
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: video.center(),
            modifiers: Modifiers::default(),
            click_count,
        });
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    let actions: Vec<Action> = sent.try_iter().collect();
    assert_eq!(actions, [Action::Pause; 2], "the second undoes the first");
    assert!(cx.update(|window, _| window.is_fullscreen()));
}

/// A notification about an episode plays it: it is not a dead end that
/// leaves the viewer to find the series again.
#[gpui::test]
fn a_notification_plays_what_it_announces(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let coastline = r.work_link(second)?.expect("a catalog title").id;
            r.follow(ada, coastline)?;
            r.mark_episodes(ada, coastline, &[(1, 1)], true)?;
            r.notify(
                ada,
                &format!("release:{coastline}:1:2"),
                "release",
                "New episode: Coastline S1 E2",
                "A source was found",
            )?;
            // Then it got ready: one row says both.
            r.notify(
                ada,
                &format!("ready:{coastline}:1:2"),
                "ready",
                "Ready to play: Coastline S1 E2",
                "Its first minute is saved on this computer.",
            )?;
            // About something no longer here: nothing to play.
            r.notify(ada, "download:999", "download", "Downloaded: Gone", "")?;
            Ok(())
        })
        .unwrap();
    let _ = first;
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let tree = a11y(cx);
    assert!(
        tree.contains("Play Ready to play: Coastline S1 E2"),
        "{tree}"
    );
    assert!(tree.contains("Earlier: New episode"), "{tree}");
    // The followed list does not offer the same episode a second time
    // while the news of it is listed as new.
    assert!(!tree.contains("\"label\": \"Coastline"), "{tree}");
    assert!(!tree.contains("Play New episode"), "{tree}");
    // What is gone does not play and leads nowhere: its row says so.
    assert!(!tree.contains("Play Downloaded: Gone"), "{tree}");
    assert!(!tree.contains("Open Downloads. Downloaded"), "{tree}");
    assert!(tree.contains("Removed since"), "{tree}");
    let buttons = (0..3)
        .filter(|i| {
            cx.debug_bounds(format!("notification-play-{i}").leak())
                .is_some()
        })
        .count();
    assert_eq!(buttons, 1, "one row for the episode, none for what is gone");
    // Newer news pushes the row down while its Play has the keys: Enter
    // still plays this episode.
    let id = "Play Ready to play: Coastline S1 E2";
    for _ in 0..30 {
        if focused_label(cx) == id {
            break;
        }
        cx.simulate_keystrokes("tab");
    }
    assert_eq!(focused_label(cx), id);
    store
        .run_blocking(|r| {
            let ada = r.profiles()?[0].id;
            r.notify(ada, "download:1000", "download", "Downloaded: Newer", "")?;
            Ok(())
        })
        .unwrap();
    shell.update(cx, |s, cx| s.reload_activity(false, cx));
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert!(a11y(cx).contains("Downloaded: Newer"), "{}", a11y(cx));
    assert_eq!(focused_label(cx), id, "the keys stay with the episode");
    let enter = gpui::Keystroke::parse("enter").unwrap();
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: enter });
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(playing(&shell, cx), Some(second));
    // Once read, the followed list lists it again.
    shell.update_in(cx, |s, window, cx| {
        s.show_home(window, cx);
        s.show_activity(window, cx);
    });
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"Coastline"), "{tree}");
}

/// A source that stalls is not a dead end in the player: its Sources panel
/// finds another over the picture while this one plays on, and the one
/// chosen there takes over at the same moment.
#[gpui::test]
fn the_player_finds_another_source_while_it_plays(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update(cx, |s, _| {
        let session = s.session.as_mut().unwrap();
        session.switcher.origin = Some(crate::sources::Origin::Torrent {
            info_hash: "a".repeat(40),
            metainfo: std::sync::Arc::new(vec![b'a'; 32]),
            file: 0,
        });
        session.state.time = Some(600.);
        session.state.duration = Some(1500.);
    });
    cx.simulate_keystrokes("o");
    cx.run_until_parked();
    assert!(a11y(cx).contains("Find another source while this one plays"));
    let find = cx
        .debug_bounds("find-sources")
        .expect("Find another source");
    cx.simulate_click(find.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    // The picture stays: the search is told in the panel.
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        assert_eq!(s.panel, Some(crate::ui::controls::Panel::Sources));
    });
    assert!(cx.debug_bounds("found-status").is_some());
    assert_eq!(playing(&shell, cx), Some(first), "it plays on");
    shell.update_in(cx, |s, window, cx| {
        s.apply_search(
            SearchEvent::Results {
                provider: "torznab:Home".into(),
                candidates: vec![candidate(
                    "Coastline.S01E01.1080p.WEB.x264",
                    'c',
                    "torznab",
                    40,
                    Confidence::High,
                )],
                elapsed: Duration::from_millis(500),
            },
            window,
            cx,
        );
        s.apply_search(SearchEvent::Done, window, cx);
    });
    let index = shell.read_with(cx, |s, _| {
        let search = s.discover.title.as_ref().unwrap().search.as_ref().unwrap();
        search
            .candidates
            .iter()
            .position(|c| c.name.contains("1080p"))
            .expect("the found source")
    });
    // Listed in the panel, best first, and within reach of its keys.
    let tree = a11y(cx);
    assert!(tree.contains("Switch to 1080p, "), "{tree}");
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.found_in_player(), [index]);
        let saved = s.session.as_ref().unwrap().switcher.sources.len();
        assert_eq!(s.panel_at(), Some(saved), "past the saved ones");
    });
    // The switch stops short of opening the target on a worker, which a
    // deterministic test cannot run: as if playback had not opened yet.
    shell.update(cx, |s, _| {
        let session = s.session.as_mut().unwrap();
        session.opened = true;
        session.switcher.origin = None
    });
    shell.update_in(cx, |s, window, cx| {
        s.checked(index, pack('c'), 0, window, cx)
    });
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Player);
        let switcher = &s.session.as_ref().expect("still playing").switcher;
        assert!(switcher.want.is_none(), "the switch was asked for");
        assert!(
            switcher
                .sources
                .iter()
                .any(|source| source.info_hash == "c".repeat(40)),
            "the new source is listed"
        );
        // Asked to switch to it: it got as far as waiting for playback.
        assert_eq!(switcher.status, "Wait until playback has started");
    });
}

/// Discover narrows to movies or series, and its suggestions to a genre.
#[gpui::test]
fn discover_filters_by_kind_and_genre(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    let card = |id: u64, title: TitleRef| {
        let kind = match title.kind {
            TitleKind::Movie => "Movie",
            TitleKind::Series => "Series",
        };
        crate::ui::library::Work::opening(
            id,
            &title.name.clone(),
            kind.into(),
            crate::ui::library::Open {
                title,
                catalog: None,
                episode: None,
            },
        )
    };
    shell.update(cx, |s, cx| {
        s.all_suggested = vec![
            card(1, suggested(TitleKind::Movie, 1, "Harbour", &["Drama"])),
            card(
                2,
                suggested(TitleKind::Series, 2, "Coastline", &["Drama", "Crime"]),
            ),
            card(3, suggested(TitleKind::Movie, 3, "Laughs", &["Comedy"])),
        ];
        s.filter_results();
        cx.notify();
    });
    cx.simulate_accessibility_activation();
    let shown = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            s.suggested
                .iter()
                .map(|w| w.title.to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(shown(cx).len(), 3);
    let tree = a11y(cx);
    assert!(tree.contains("\"label\": \"Drama\""), "{tree}");
    // The same genres whatever is suggested, and the rest of the catalog's
    // behind More.
    assert!(cx.debug_bounds("filter-genre-Horror").is_some());
    assert!(cx.debug_bounds("filter-genre-Western").is_none());
    let more = cx.debug_bounds("filter-genre-more").expect("More genres");
    cx.simulate_click(more.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("filter-genre-Western").is_some());
    let more = cx.debug_bounds("filter-genre-more").expect("Fewer genres");
    cx.simulate_click(more.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("filter-genre-Western").is_none());
    let at = cx.debug_bounds("filter-series").expect("Series").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    assert_eq!(shown(cx), vec!["Coastline"]);
    let at = cx.debug_bounds("filter-all").expect("All").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    let at = cx
        .debug_bounds("filter-genre-Drama")
        .expect("Drama")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    assert_eq!(shown(cx), vec!["Harbour", "Coastline"]);
    // A second press shows every genre again.
    cx.run_until_parked();
    let at = cx
        .debug_bounds("filter-genre-Drama")
        .expect("Drama")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    assert_eq!(shown(cx).len(), 3);
    // From the keyboard: Tab from the search field reaches its Search
    // button, then the filters; Space chooses one.
    shell.update_in(cx, |s, window, cx| s.discover.query.focus.focus(window, cx));
    cx.run_until_parked();
    for key in ["tab", "tab", "tab", "space"] {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }
    assert_eq!(shown(cx), vec!["Harbour", "Laughs"], "Movies");
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
}

/// A genre browses the whole catalog, not only the suggestions of it: its
/// popular movies and series from TMDB, under its own heading, and the
/// chip pressed again goes back to the suggestions.
#[gpui::test]
fn a_genre_browses_the_whole_catalog(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_keystrokes("d");
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.browse_catalog = |_, _, genre, _, page| {
            assert_eq!(genre, "Comedy");
            let hit = |id: u64, name: &str, kind| torflix_providers::tmdb::Hit {
                id,
                kind,
                name: name.into(),
                year: Some(2020),
                overview: String::new(),
                poster: None,
            };
            Ok(match page {
                1 => vec![
                    hit(10, "Big Laughs", torflix_providers::Kind::Movie),
                    hit(11, "Sitcom Street", torflix_providers::Kind::Series),
                ],
                // One of the first page again: it moved down meanwhile.
                2 => vec![
                    hit(11, "Sitcom Street", torflix_providers::Kind::Series),
                    hit(12, "Small Laughs", torflix_providers::Kind::Movie),
                ],
                // Nothing new on this one: the next is read as well.
                3 => vec![hit(10, "Big Laughs", torflix_providers::Kind::Movie)],
                4 => vec![hit(13, "Last Laughs", torflix_providers::Kind::Movie)],
                _ => Vec::new(),
            }
            .into())
        };
        s.all_suggested = vec![crate::ui::library::Work::opening(
            3,
            "Laughs",
            "Movie".into(),
            crate::ui::library::Open {
                title: suggested(TitleKind::Movie, 3, "Laughs", &["Comedy"]),
                catalog: None,
                episode: None,
            },
        )];
        s.filter_results();
        cx.notify();
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let at = cx
        .debug_bounds("filter-genre-Comedy")
        .expect("Comedy")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let names: Vec<_> = s.discover.hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, vec!["Big Laughs", "Sitcom Street"]);
        assert_eq!(s.discover.browsing.as_deref(), Some("Comedy"));
    });
    let tree = a11y(cx);
    assert!(tree.contains("Popular Comedy on TMDB"), "{tree}");
    // Show more: the next page after it, each title once, with the keys on
    // the first new one; gone once there is no more.
    let names = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let names: Vec<_> = s.discover.hits.iter().map(|h| h.name.clone()).collect();
            (names.join(", "), s.discover.selected)
        })
    };
    let more = |cx: &mut VisualTestContext| {
        let more = cx.debug_bounds("browse-more").expect("more to show");
        cx.simulate_click(more.center(), gpui::Modifiers::default());
    };
    more(cx);
    cx.run_until_parked();
    let three = "Big Laughs, Sitcom Street, Small Laughs";
    assert_eq!(names(&shell, cx), (three.to_owned(), 2));
    // The viewer who moved on while it was asked keeps their place.
    shell.update_in(cx, |s, window, cx| {
        s.browse_more(window, cx);
        s.discover.query.focus.focus(window, cx);
        s.discover.selected = 1;
    });
    cx.run_until_parked();
    let four = format!("{three}, Last Laughs");
    assert_eq!(names(&shell, cx), (four.clone(), 1));
    assert!(shell.update_in(cx, |s, window, _| s.discover.query.focus.is_focused(window)));
    more(cx);
    cx.run_until_parked();
    assert_eq!(names(&shell, cx), (four, 1));
    assert!(cx.debug_bounds("browse-more").is_none(), "that was all");
    // Pressed again: the suggestions, all of them.
    let at = cx
        .debug_bounds("filter-genre-Comedy")
        .expect("the chip stays while browsing")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.discover.hits.is_empty() && s.discover.browsing.is_none());
        assert_eq!(s.suggested.len(), 1);
    });
}

/// A search goes past TMDB's first page: Show more brings the next, each
/// title once, and is gone after the last. A short list has none.
#[gpui::test]
fn a_search_goes_past_its_first_page(cx: &mut TestAppContext) {
    let (store, _) = ada_store(false);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        let _ = s.credentials.set(crate::ui::settings::TMDB, "token");
        s.search_catalog = |_, _, query, _, page| {
            let ids = match (query, page) {
                ("night", 1) => 1..=20,
                ("night", 2) => 20..=24,
                ("harbour", 1) => 50..=51,
                _ => return Ok(Vec::new().into()),
            };
            Ok(ids
                .map(|id| torflix_providers::tmdb::Hit {
                    id,
                    kind: torflix_providers::Kind::Movie,
                    name: format!("Night {id}"),
                    year: None,
                    overview: String::new(),
                    poster: None,
                })
                .collect::<Vec<_>>()
                .into())
        };
        s.show_discover(window, cx);
        s.discover.query.text = "night".into();
        s.search_titles(window, cx);
    });
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    // Not a total: there is more.
    assert!(a11y(cx).contains("Results for “night”"));
    let more = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.browse_more(window, cx));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| s.discover.hits.len())
    };
    assert!(cx.debug_bounds("browse-more").is_some());
    assert_eq!(more(cx), 24);
    assert_eq!(more(cx), 24);
    assert!(cx.debug_bounds("browse-more").is_none(), "that was all");
    assert!(a11y(cx).contains("24 results for “night”"));
    shell.update_in(cx, |s, window, cx| {
        s.discover.query.text = "harbour".into();
        s.search_titles(window, cx);
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("2 results for “harbour”"));
    assert!(cx.debug_bounds("browse-more").is_none());
}

/// A series' episodes say what they are about and how long they run before
/// one is chosen, where TMDB has it.
#[gpui::test]
fn episodes_say_what_they_are_about(cx: &mut TestAppContext) {
    use torflix_providers::tmdb::EpisodeNote;
    let (store, first, _second) = two_episodes();
    let saved = store
        .run_blocking(move |r| {
            let id = r.work_link(first)?.expect("a catalog title").id;
            Ok(r.catalog(id)?.expect("saved"))
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(crate::ui::settings::TMDB, "token");
        s.season_notes = |_, _, tmdb, season| {
            assert_eq!((tmdb, season), (100, 1));
            Ok(vec![EpisodeNote {
                season: 1,
                number: 1,
                overview: "A storm closes the harbour.".into(),
                runtime: Some(52),
            }])
        };
        s.show_title(saved, None, false, window, cx);
    });
    cx.run_until_parked();
    cx.simulate_accessibility_activation();
    let tree = a11y(cx);
    assert!(tree.contains("52 min"), "{tree}");
    assert!(tree.contains("A storm closes the harbour."), "{tree}");
}

/// A one-minute episode offers the next over its last quarter, not never.
#[gpui::test]
fn a_short_episode_offers_the_next_over_its_last_quarter(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    let mut time = 0.;
    while time <= 40. {
        snapshot(&shell, cx, clock, time, 60.);
        time += 0.5;
        clock += 0.5;
    }
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-next").is_none(), "20 s left");
    while time <= 46. {
        snapshot(&shell, cx, clock, time, 60.);
        time += 0.5;
        clock += 0.5;
    }
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-next").is_some(), "14 s left");
}

/// Subtitles that could not be used are said in the Subtitles panel,
/// where they were asked for, beside the ways to get others.
#[gpui::test]
fn a_subtitle_file_that_fails_is_said_in_its_panel(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let _sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update_in(cx, |s, window, cx| {
        s.toggle_panel(crate::ui::controls::Panel::Subtitles, window, cx);
        s.add_subtitle_file(std::path::PathBuf::from("Z:/nowhere/missing.srt"), cx);
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("subtitles-problem").is_some(),
        "said in the panel"
    );
    let tree = a11y(cx);
    assert!(
        tree.contains("That file could not be used as subtitles: Cannot find that file. Load another file, or find some online."),
        "{tree}"
    );
    assert!(tree.contains("Load subtitles from a file"), "{tree}");
    // A download the site did not deliver: said plainly, with Try again,
    // and what the site answered behind Details. Others are offered only
    // when some are listed.
    shell.update(cx, |s, cx| {
        if let Some(session) = s.session.as_mut() {
            session.captions.problem = Some(crate::ui::captions::Problem {
                said: "Those subtitles could not be downloaded: the subtitle site did not \
                       deliver them."
                    .into(),
                detail: Some("the site answered 503".into()),
                retry: Some(0),
                open: false,
            });
        }
        cx.notify();
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(
        tree.contains("did not deliver them. Try again, or load a file."),
        "{tree}"
    );
    assert!(!tree.contains("answered 503"), "{tree}");
    assert!(!tree.contains("choose others below"), "{tree}");
    assert!(cx.debug_bounds("subtitles-retry").is_some());
    let details = cx
        .debug_bounds("subtitles-problem-details")
        .expect("Details");
    cx.simulate_click(details.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(a11y(cx).contains("the site answered 503"));
    // A search and a download in progress are statuses a screen reader
    // speaks as they change.
    for (online, said) in [
        (crate::ui::captions::Online::Searching, "Searching…"),
        (crate::ui::captions::Online::Fetching, "Downloading…"),
    ] {
        shell.update(cx, |s, cx| {
            if let Some(session) = s.session.as_mut() {
                session.captions.online = online;
            }
            cx.notify();
        });
        let tree = a11y(cx);
        let at = tree.find(said).expect(said);
        let before = &tree[tree[..at].rfind('{').unwrap_or(0)..at];
        assert!(before.contains("\"role\": \"Status\""), "{before}");
    }
}

/// Clearing the media cache says what it deletes, saved starts included,
/// and waits for a yes; Keep it and Escape leave everything.
#[gpui::test]
fn clearing_the_cache_asks_first(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("activity-clear-empty").is_some(),
        "an empty cache has nothing to ask about"
    );
    shell.update(cx, |s, cx| {
        s.activity.usage.idle = 3 << 30;
        s.activity.usage.prepared = 1 << 30;
        cx.notify();
    });
    let click = |id: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        cx.simulate_click(at.center(), gpui::Modifiers::default());
        cx.run_until_parked();
    };
    cx.simulate_resize(size(px(900.), px(640.)));
    cx.run_until_parked();
    click("activity-clear", cx);
    // The whole question is inside the window, wrapped, at 900 px.
    let question = cx
        .debug_bounds("activity-clear-question")
        .expect("the question");
    assert!(question.right() <= px(900.), "{question:?}");
    let tree = a11y(cx);
    assert!(
        tree.contains("Delete 3.2 GB of cached video, 1.1 GB of it saved ahead?"),
        "{tree}"
    );
    shell.read_with(cx, |s, _| {
        assert!(s.notice.is_empty(), "nothing cleared yet")
    });
    click("activity-clear-keep", cx);
    assert!(cx.debug_bounds("activity-clear-confirm").is_none());
    click("activity-clear", cx);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("activity-clear-confirm").is_none());
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Activity, "Escape only closed the question")
    });
    click("activity-clear", cx);
    click("activity-clear-confirm", cx);
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.notice.starts_with("Cleared"), "{}", s.notice);
    });
}

/// Connecting TMDB is guided: the steps are listed, the short API Key
/// pasted by mistake is caught before it is sent, and once connected the
/// way back to the page that needed it leads.
#[gpui::test]
fn connecting_tmdb_leads_back_to_discover(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.check_token = |_, _| Ok(());
        s.credentials.delete(crate::ui::settings::TMDB).ok();
        s.settings_page.tmdb_saved = false;
        s.show_discover(window, cx);
        s.connect_catalog(window, cx);
    });
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("3. Copy the API Read Access Token"), "{tree}");
    // The short key from the same TMDB page: caught, not saved.
    shell.update_in(cx, |s, window, cx| {
        use gpui::EntityInputHandler;
        s.replace_text_in_range(None, "0123456789abcdef0123456789abcdef", window, cx)
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(!s.settings_page.tmdb_saved);
        assert!(
            s.settings_page
                .key_status
                .starts_with("That is the short API Key"),
            "{}",
            s.settings_page.key_status
        );
    });
    // The read access token: checked, kept, and the way back leads.
    cx.simulate_keystrokes("ctrl-a");
    shell.update_in(cx, |s, window, cx| {
        use gpui::EntityInputHandler;
        s.replace_text_in_range(None, "eyJhbGciOiJIUzI1NiJ9.token", window, cx)
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.settings_page.tmdb_saved));
    let back = cx.debug_bounds("tmdb-done").expect("the way back");
    assert!(a11y(cx).contains("Back to Discover"));
    cx.simulate_click(back.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!(s.page, Page::Discover));
}

/// Two unfinished episodes of one series are one card in Continue
/// Watching: the one watched last.
#[gpui::test]
fn continue_watching_keeps_one_card_per_series(cx: &mut TestAppContext) {
    let (store, first, second) = two_episodes();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = fake_player(&shell, cx);
    let mut clock = 0.;
    for work in [first, second] {
        play_work(&shell, cx, work);
        play_through(&shell, cx, &mut clock, 0., 100.);
        end(&shell, cx, End::Stopped);
    }
    shell.update_in(cx, |s, window, cx| s.show_home(window, cx));
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    shell.read_with(cx, |s, _| {
        let shelf = s
            .shelves
            .iter()
            .find(|shelf| shelf.title == "Continue Watching")
            .expect("Continue Watching");
        let ids: Vec<u64> = shelf.works.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![second.0 as u64], "the episode watched last, once");
    });
}

/// Escape over the credits closes the card even when one of the bar's
/// controls has the keys, and the player says whether it plays or waits.
#[gpui::test]
fn escape_from_a_control_closes_the_credits_card(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    let sent = fake_player(&shell, cx);
    let mut clock = 0.;
    play_work(&shell, cx, first);
    play_through(&shell, cx, &mut clock, 0., 30.);
    assert!(a11y(cx).contains("Playing Coastline"));
    shell.update(cx, |s, cx| {
        s.session.as_mut().unwrap().state.paused = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("Paused: Coastline"));
    shell.update(cx, |s, cx| {
        s.session.as_mut().unwrap().state.paused = false;
        cx.notify();
    });
    play_through(&shell, cx, &mut clock, 555.5, 562.);
    assert!(cx.debug_bounds("credits-card").is_some());
    assert!(a11y(cx).contains("Enter plays it now; Escape watches the credits."));
    // An open panel keeps Enter, choices or not, and the card says so;
    // Escape still closes the card first.
    shell.update(cx, |s, cx| {
        s.panel = Some(crate::ui::controls::Panel::Audio);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(a11y(cx).contains("Play now plays it; Escape watches the credits."));
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        sent.try_iter().all(|a| a != Action::Quit),
        "Enter stayed in the panel"
    );
    assert_eq!(playing(&shell, cx), Some(first));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-card").is_none());
    shell.read_with(cx, |s, _| assert!(s.panel.is_some(), "the panel stays"));
    // The card again, for the next check.
    shell.update(cx, |s, cx| {
        s.panel = None;
        s.session.as_mut().unwrap().credits.dismissed = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-card").is_some());
    // Tab to a control on the bar, then Escape.
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert!(shell.update_in(cx, |s, window, cx| {
        s.player_focus.contains_focused(window, cx) && !s.player_focus.is_focused(window)
    }));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("credits-card").is_none());
    shell.update_in(cx, |s, window, _| {
        assert!(s.player_focus.is_focused(window))
    });
    assert_eq!(playing(&shell, cx), Some(first));
}

/// Activity marks read only what it put in front of the viewer: left
/// before its rows arrive, the news stays unread for the next visit.
#[gpui::test]
fn activity_left_before_its_rows_arrive_keeps_the_news_unread(cx: &mut TestAppContext) {
    let (store, _first, _second) = two_episodes();
    store
        .run_blocking(|r| {
            let ada = r.profiles()?[0].id;
            for i in 0..3 {
                r.notify(ada, &format!("n{i}"), "ready", &format!("Item {i}"), "")?;
            }
            Ok(())
        })
        .unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    shell.update_in(cx, |s, window, cx| {
        s.show_activity(window, cx);
        s.show_home(window, cx);
    });
    for _ in 0..2 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let unread = store
        .run_blocking(|r| r.unread_notifications(r.profiles()?[0].id))
        .unwrap();
    assert_eq!(unread, 3, "nothing was shown, so nothing is read");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.activity.unread, 3, "the tab counts them")
    });
    // Opened and shown: now they are read.
    shell.update_in(cx, |s, window, cx| s.show_activity(window, cx));
    for _ in 0..3 {
        store.run_blocking(|_| Ok(())).unwrap();
        cx.run_until_parked();
    }
    let unread = store
        .run_blocking(|r| r.unread_notifications(r.profiles()?[0].id))
        .unwrap();
    assert_eq!(unread, 0);
    shell.read_with(cx, |s, _| {
        assert!(
            s.activity.notifications.iter().all(|n| !n.read),
            "shown as new"
        );
    });
}

/// Through the whole opening, Stop sits on the opening card and Escape
/// gives up, as on the card that came before it.
#[gpui::test]
fn stop_stays_on_the_opening_card(cx: &mut TestAppContext) {
    let (store, first, _second) = two_episodes();
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    let sent = fake_player(&shell, cx);
    play_work(&shell, cx, first);
    shell.update_in(cx, |s, window, cx| {
        s.show_controls(window, cx);
        s.player_focus.focus(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.opening()));
    let card = cx.debug_bounds("player-opening").expect("the opening card");
    let stop = cx.debug_bounds("opening-stop").expect("Stop on it");
    assert!(card.contains(&stop.center()));
    let _ = sent.try_iter().count();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        sent.try_iter().any(|a| a == Action::Quit),
        "Escape gives up"
    );
}
