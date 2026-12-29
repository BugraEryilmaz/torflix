//! Settings › Watch sync against the real service on a loopback port, with
//! the real sync thread.

use std::collections::HashSet;
use std::path::Path;

use torflix_core::catalog::{CatalogTitle, ExternalId, TitleKind, ids};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_store::CatalogLink;
use torflix_sync_client::{Client, sync_once};
use torflix_sync_server::{Limits, Running};

use super::*;

fn film(tmdb: &str, name: &str) -> CatalogTitle {
    CatalogTitle {
        kind: TitleKind::Movie,
        name: name.into(),
        original_name: None,
        year: Some(1999),
        original_language: Some("en".into()),
        overview: String::new(),
        runtime: Some(120),
        status: "Released".into(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId::new(ids::TMDB_MOVIE, tmdb)],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: Vec::new(),
        network: None,
        timezone: None,
        videos: None,
    }
}

/// A store with the profile Ada and two matched films, each played to the
/// given minute (none if zero). Returns the films' works.
fn library(store: &Store, first: u64, second: u64) -> (WorkId, WorkId) {
    store
        .run_blocking(move |r| {
            let profile = match r.profiles()?.into_iter().find(|p| p.name == "Ada") {
                Some(p) => p.id,
                None => r.create_profile("Ada")?.id,
            };
            let mut works = Vec::new();
            for (tmdb, name, minute) in [("11", "Film", first), ("12", "Sequel", second)] {
                let id = r.save_catalog(&film(tmdb, name), &[])?;
                let work = r.add_local_file(Path::new(&format!("/films/{name}.mkv")), 10)?;
                r.link_work(work.id, &CatalogLink { id, episode: None }, name)?;
                if minute > 0 {
                    r.checkpoint(
                        profile,
                        work.id,
                        0,
                        &Checkpoint {
                            position_ms: minute * 60_000,
                            duration_ms: Some(7_200_000),
                            completed: false,
                            reason: Reason::Pause,
                        },
                    )?;
                }
                works.push(work.id);
            }
            Ok((works[0], works[1]))
        })
        .unwrap()
}

/// One pass of the sync thread for the window's profile, reported to the
/// window as the thread would.
fn pass(shell: &Entity<Shell>, store: &Store, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let profile = shell.read_with(cx, |s, _| s.profile.as_ref().unwrap().id);
    let link = store
        .run_blocking(move |r| r.sync_link(profile))
        .unwrap()
        .unwrap();
    let credential = shell.read_with(cx, |s, _| {
        s.credentials
            .get(&crate::sync::credential_name(&link.space, link.device))
            .unwrap()
    });
    let server = link.server;
    let client = Client::new(&server, Some(credential)).unwrap();
    let changed = sync_once(store, profile, &client).unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.synced(crate::sync::Synced { profile, changed }, window, cx)
    });
    cx.run_until_parked();
}

#[gpui::test]
fn linking_reviews_the_first_merge_then_keeps_devices_in_step(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let server =
        Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
    let mut conn = torflix_sync_server::open(&path).unwrap();
    let invitation = torflix_sync_server::create_space(&mut conn, "Ada")
        .unwrap()
        .1
        .code;

    // The other device is in the space with the first film at 40 minutes.
    let other = Store::inline(Db::open_in_memory().unwrap());
    library(&other, 40, 0);
    let paired = Client::new(&server.url(), None)
        .unwrap()
        .pair(&invitation, "Desktop")
        .unwrap();
    let other_client = Client::new(&server.url(), Some(paired.credential)).unwrap();
    let other_profile = other.run_blocking(|r| Ok(r.profiles()?[0].id)).unwrap();
    let url = server.url();
    other
        .run_blocking(move |r| r.link_sync(other_profile, &url, &paired.space, paired.device))
        .unwrap();
    sync_once(&other, other_profile, &other_client).unwrap();
    other
        .run_blocking(move |r| r.finish_review(other_profile, &HashSet::new()))
        .unwrap();
    sync_once(&other, other_profile, &other_client).unwrap();
    let code = other_client.invite().unwrap().code;

    // This device watched 5 minutes of it, and some of the sequel.
    let store = memory_store();
    let (first, second) = library(&store, 5, 10);
    let start = Start::load(&store, Some("Ada".into())).wait().unwrap();
    let services = services(store.clone(), 0);
    cx.update(bind_keys);
    let (shell, cx) = cx.add_window_view(move |window, cx| Shell::new(services, start, window, cx));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        let panel = &mut s.settings_page.sync;
        panel.server.text = server.url();
        panel.have_code = true;
        panel.invitation.text = code;
        panel.name.text = "Laptop".into();
        s.link_sync(window, cx);
    });
    pass(&shell, &store, cx);
    assert!(shell.read_with(cx, |s, _| s.settings_page.sync.preview.is_some()));
    let tree = a11y(cx);
    assert!(
        tree.contains(
            "1 from this device will be added to the others. 0 from the others will be added \
             here. 1 differ."
        ),
        "{tree}"
    );
    assert!(tree.contains("This device: at 5 min"), "{tree}");
    assert!(tree.contains("Other devices: at 40 min"), "{tree}");
    let records = other_client.state(None).unwrap().unwrap().0.records;
    assert_eq!(records.len(), 1, "nothing is uploaded during the review");

    // Keep this device's position for the film.
    shell.update_in(cx, |s, window, cx| {
        s.settings_page
            .sync
            .keep_local
            .insert("tmdb:movie:11".into());
        s.finish_sync_review(window, cx);
    });
    pass(&shell, &store, cx);
    let positions = |client: &Client| -> Vec<(String, u64)> {
        let state = client.state(None).unwrap().unwrap().0;
        state
            .records
            .into_iter()
            .map(|r| (r.key, r.position_ms))
            .collect()
    };
    assert_eq!(
        positions(&other_client),
        [
            ("tmdb:movie:11".into(), 5 * 60_000),
            ("tmdb:movie:12".into(), 10 * 60_000)
        ]
    );
    assert!(shell.read_with(cx, |s, _| {
        s.settings_page
            .sync
            .link
            .as_ref()
            .is_some_and(|l| !l.reviewing && l.last_success_ms.is_some() && l.pending == 0)
    }));
    assert!(a11y(cx).contains("Last synced just now."));

    // The other device catches up and moves on; Sync now brings it here.
    let (_, sequel) = (first, second);
    let ours = shell.read_with(cx, |s, _| s.profile.as_ref().unwrap().id);
    sync_once(&other, other_profile, &other_client).unwrap();
    other
        .run_blocking(move |r| {
            let work = r
                .work_for(&CatalogLink {
                    id: r.catalog_by_id(ids::TMDB_MOVIE, "12")?.unwrap(),
                    episode: None,
                })?
                .unwrap();
            r.checkpoint(
                other_profile,
                work.id,
                0,
                &Checkpoint {
                    position_ms: 50 * 60_000,
                    duration_ms: None,
                    completed: false,
                    reason: Reason::Stopped,
                },
            )
        })
        .unwrap();
    sync_once(&other, other_profile, &other_client).unwrap();
    shell.update_in(cx, |s, window, cx| s.sync_now(window, cx));
    pass(&shell, &store, cx);
    assert_eq!(
        store
            .run_blocking(move |r| r.progress(ours, sequel))
            .unwrap()
            .position_ms,
        50 * 60_000
    );

    // Home shows where the other device stopped.
    let played = shell.read_with(cx, |s, _| {
        s.shelves
            .iter()
            .flat_map(|shelf| shelf.works.iter())
            .find(|w| w.work == Some(sequel))
            .map(|w| w.played)
    });
    assert_eq!(played, Some(3000.0));

    // Unlinking removes this device from the space and keeps history here.
    let link = store
        .run_blocking(move |r| r.sync_link(ours))
        .unwrap()
        .unwrap();
    shell.update_in(cx, |s, window, cx| s.unlink_sync(window, cx));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.settings_page.sync.link.is_none()));
    assert!(a11y(cx).contains("Sync is off here. Your history is kept."));
    let names: Vec<String> = other_client
        .devices()
        .unwrap()
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(names, ["Desktop"]);
    assert!(shell.read_with(cx, |s, _| {
        s.credentials
            .get(&crate::sync::credential_name(&link.space, link.device))
            .is_none()
    }));
    assert_eq!(
        store
            .run_blocking(move |r| r.progress(ours, sequel))
            .unwrap()
            .position_ms,
        50 * 60_000
    );
    shell.update_in(cx, |s, _, cx| s.quit(cx));
    cx.run_until_parked();
    drop(server);
}

/// Sync is one press away: no code, no server to set up, nothing to review.
/// A code from here then starts a new profile on another computer.
#[gpui::test]
fn one_press_turns_sync_on_and_a_code_starts_a_new_profile(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let server =
        Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
    let store = memory_store();
    library(&store, 5, 10);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        s.settings_page.sync.server.text = server.url();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("sync-server").is_none(), "folded away");
    super::click(cx, "sync-advanced");
    super::click(cx, "sync-start");
    pass(&shell, &store, cx);
    assert!(cx.debug_bounds("sync-delete").is_none(), "folded again");
    let tree = a11y(cx);
    assert!(tree.contains("Last synced just now."), "{tree}");
    let link = shell.read_with(cx, |s, _| s.settings_page.sync.link.clone().unwrap());
    assert!(!link.reviewing && link.pending == 0, "{link:?}");
    super::click(cx, "sync-invite");
    let code = shell.read_with(cx, |s, _| {
        s.settings_page.sync.invitation_value.clone().unwrap()
    });
    let said = format!("Under Advanced, enter {} as the server", server.url());
    assert!(a11y(cx).contains(&said), "another server than the usual");

    // The other computer has no profile yet.
    let fresh = memory_store();
    let start = Start::load(&fresh, None).wait().unwrap();
    let services = services(fresh.clone(), 0);
    let (other, cx) = cx.add_window_view(move |window, cx| Shell::new(services, start, window, cx));
    other.update_in(cx, |s, window, cx| {
        if s.picker.name.is_none() {
            s.show_profiles(window, cx);
        }
        s.picker.name.as_mut().unwrap().text = "Ada".into();
        cx.notify();
    });
    cx.run_until_parked();
    super::click(cx, "create-synced-profile");
    other.update_in(cx, |s, window, cx| {
        let panel = &mut s.settings_page.sync;
        assert!(panel.have_code && panel.invitation.focus.is_focused(window));
        panel.server.text = server.url();
        panel.invitation.text = code;
        cx.notify();
    });
    super::click(cx, "sync-link");
    pass(&other, &fresh, cx);
    let versions = other.read_with(cx, |s, _| s.settings_page.sync.link.clone().unwrap());
    assert!(!versions.reviewing, "nothing here to look at first");
    assert_eq!(versions.space, link.space);
    // Off again, the next time is with the usual server.
    super::click(cx, "sync-unlink");
    cx.run_until_parked();
    other.read_with(cx, |s, _| {
        assert_eq!(
            s.settings_page.sync.server.text,
            crate::ui::sync_settings::DEFAULT_SERVER
        )
    });
    for shell in [&shell, &other] {
        shell.update(cx, |s, cx| s.quit(cx));
    }
    cx.run_until_parked();
    drop(server);
}

/// A server with no room says what else can be done.
#[gpui::test]
fn a_full_server_points_to_running_ones_own(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let conn = torflix_sync_server::open(&dir.path().join("sync.db")).unwrap();
    let limits = Limits {
        spaces: 0,
        ..Limits::default()
    };
    let server = Running::start(conn, limits).unwrap();
    let store = memory_store();
    library(&store, 5, 0);
    let (shell, cx) = open_store(cx, store, 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        s.settings_page.sync.server.text = server.url();
    });
    cx.run_until_parked();
    super::click(cx, "sync-start");
    cx.run_until_parked();
    let tree = a11y(cx);
    assert!(tree.contains("This sync server is full"), "{tree}");
    assert!(
        cx.debug_bounds("sync-server").is_some(),
        "its address is asked for"
    );
    super::click(cx, "sync-again");
    assert_eq!(
        cx.opened_url().as_deref(),
        Some(crate::ui::sync_settings::OWN_SERVER)
    );
    shell.read_with(cx, |s, _| {
        assert!(s.settings_page.sync.link.is_none() && s.settings_page.sync.trouble.is_some())
    });
    shell.update_in(cx, |s, _, cx| s.quit(cx));
    cx.run_until_parked();
    drop(server);
}

/// A film left part way on the other computer stands under Continue Watching
/// here, before this one has any source of it, and the viewer's own settings
/// come along.
#[gpui::test]
fn what_was_begun_on_another_computer_is_on_home(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let server =
        Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
    let other = Store::inline(Db::open_in_memory().unwrap());
    library(&other, 40, 0);
    let first = Client::new(&server.url(), None)
        .unwrap()
        .new_space("Desktop")
        .unwrap();
    let url = server.url();
    let ada = other
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let mut settings = r.profile_settings(ada)?;
            settings.understood = vec!["tr".into()];
            r.save_profile_settings(ada, &settings)?;
            r.link_sync(ada, &url, &first.space, first.device)?;
            Ok(ada)
        })
        .unwrap();
    let client = Client::new(&server.url(), Some(first.credential)).unwrap();
    sync_once(&other, ada, &client).unwrap();
    let code = client.invite().unwrap().code;

    let store = memory_store();
    let run = |r: &torflix_store::Repo| r.create_profile("Ada");
    store.run_blocking(run).unwrap();
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        let panel = &mut s.settings_page.sync;
        panel.server.text = server.url();
        panel.have_code = true;
        panel.invitation.text = code;
        s.link_sync(window, cx);
    });
    pass(&shell, &store, cx);
    shell.read_with(cx, |s, _| assert_eq!(s.settings.understood, ["tr"]));
    let tree = a11y(cx);
    assert!(
        tree.contains("1 title from your other devices will show here once you add a TMDB token"),
        "{tree}"
    );

    // As the sync thread does once it has looked the film up.
    let profile = shell.read_with(cx, |s, _| s.profile.as_ref().unwrap().id);
    store
        .run_blocking(move |r| {
            r.save_catalog(&film("11", "Film"), &[])?;
            r.sync_settle(profile)
        })
        .unwrap();
    shell.update_in(cx, |s, window, cx| {
        s.synced(
            crate::sync::Synced {
                profile,
                changed: true,
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let shelf = &s.shelves[0];
        assert_eq!((shelf.title, shelf.works.len()), ("Continue Watching", 1));
        let card = &shelf.works[0];
        assert_eq!(card.lines().1, "1999 · 1 h 20 min left");
        assert!(card.work.is_none() && card.open.as_ref().unwrap().catalog.is_some());
    });
    assert!(!a11y(cx).contains("from your other devices"));
    shell.update_in(cx, |s, _, cx| s.quit(cx));
    cx.run_until_parked();
    drop(server);
}
