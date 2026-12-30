//! Deleting a profile on the picker.

use torflix_sync_client::Client;
use torflix_sync_server::{Limits, Running};

use super::motion::press;
use super::*;
use crate::ui::home::tests::journey::two_episodes;

/// It asks first, takes along what is the profile's alone, and leaves the
/// other profile and the other devices what is theirs.
#[gpui::test]
fn a_profile_is_deleted_with_what_is_its_own(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("sync.db");
    let server =
        Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
    let phone = Client::new(&server.url(), None).unwrap();
    let phone = phone.new_space("Phone").unwrap();
    let phone = Client::new(&server.url(), Some(phone.credential)).unwrap();
    let code = phone.invite().unwrap().code;
    let paired = Client::new(&server.url(), None).unwrap();
    let paired = paired.pair(&code, "Desktop").unwrap();

    let (store, first, second) = two_episodes();
    let (root, url, space) = (folder.path().to_owned(), server.url(), paired.space.clone());
    let videos = store
        .run_blocking(move |r| {
            let ada = r.profiles()?[0].id;
            let grace = r.create_profile("Grace")?.id;
            r.link_sync(ada, &url, &space, paired.device)?;
            r.start_download(grace, second, &root)?;
            let mut videos = Vec::new();
            for work in [first, second] {
                let (download, _) = r.start_download(ada, work, &root)?;
                let video = r.complete_download(download.id, &[])?.video();
                std::fs::create_dir_all(video.parent().unwrap())?;
                std::fs::write(&video, b"video")?;
                videos.push(video);
            }
            Ok(videos)
        })
        .unwrap();
    let name = crate::sync::credential_name(&paired.space, paired.device);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    cx.simulate_accessibility_activation();
    shell.update_in(cx, |s, window, cx| {
        s.credentials.set(&name, &paired.credential);
        s.reload_downloads(cx);
        s.show_profiles(window, cx);
    });
    cx.run_until_parked();

    // Nothing goes before the question is answered.
    click(cx, "profile-delete");
    assert!(a11y(cx).contains("Which profile do you want to delete?"));
    assert!(cx.debug_bounds("profile-tile-2").is_none(), "Add profile");
    press(cx, "left");
    press(cx, "enter");
    assert!(a11y(cx).contains("Delete Ada? Its history"));
    // Enter is on the safe answer.
    press(cx, "enter");
    assert!(cx.debug_bounds("profile-delete-yes").is_none());
    assert_eq!(store.run_blocking(|r| r.profiles()).unwrap().len(), 2);
    press(cx, "delete");
    assert!(cx.debug_bounds("profile-delete-yes").is_some());
    press(cx, "escape");
    assert!(cx.debug_bounds("profile-delete-yes").is_none());

    click(cx, "profile-delete");
    click(cx, "profile-tile-0");
    click(cx, "profile-delete-yes");
    cx.run_until_parked();
    let left = store.run_blocking(|r| r.profiles()).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].name, "Grace");
    assert!(!videos[0].exists() && videos[1].exists());
    assert_eq!(store.run_blocking(|r| r.downloads()).unwrap().len(), 1);
    assert_eq!(phone.devices().unwrap().len(), 1);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.page, Page::Profiles);
        assert!(s.profile.is_none() && s.failure.is_none());
        assert_eq!(s.credentials.get(&name), None);
    });

    // The other one is as it was, and the last can go too.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(s.profile.as_ref().unwrap().name, "Grace");
        assert_eq!(s.page, Page::Home);
    });
    shell.update_in(cx, |s, window, cx| s.show_profiles(window, cx));
    click(cx, "profile-delete");
    click(cx, "profile-delete-yes");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.profiles.is_empty() && s.picker.name.is_some());
    });
    assert!(!videos[1].exists());
}

#[gpui::test]
fn a_profile_is_not_deleted_while_it_plays(cx: &mut TestAppContext) {
    let (store, ada, ..) = two_profiles(None);
    let (shell, cx) = open_store(cx, store.clone(), 0, Some("Ada"));
    let _sent = session_on(&shell, cx, 0, 0);
    shell.update_in(cx, |s, window, cx| s.delete_profile(ada, window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.picker.error.contains("Stop playback")));
    assert_eq!(store.run_blocking(|r| r.profiles()).unwrap().len(), 2);
}
