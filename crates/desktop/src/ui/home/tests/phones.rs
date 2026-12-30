//! Settings › Phones, with a server that answers on this computer alone.

use torflix_app::phones::{News, Start as Serve, relay_token};
use torflix_companion::{Invite, Link, Reach, new_key};
use torflix_core::settings::PhoneReach;
use torflix_torrent::Cancel;

use super::*;
use crate::background::Live;
use crate::ui::settings::Category;

/// Turned on, a phone pairs with the picture's code, stays in the settings
/// and is refused once it is removed.
#[gpui::test]
fn a_phone_pairs_from_settings(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(Category::Phones, window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("phones-add").is_none());
    click(cx, "phones-on");
    assert!(shell.read_with(cx, |s, _| s.device.phones.on));

    // Tests have no server of the app's own: this one is for the page.
    let cache = tempfile::tempdir().unwrap();
    let news = shell.update(cx, |s, cx| {
        let live = Live::new(s.http.clone(), &s.credentials, &s.device);
        let (server, news) = torflix_app::phones::start(Serve {
            key: new_key(),
            reach: Reach::Nearby,
            phones: Default::default(),
            store: s.store.clone(),
            live: Arc::new(live),
            config: Config {
                peers: Vec::new(),
                cache: Some(cache.path().into()),
                limit: None,
            },
            background: None,
        })
        .unwrap();
        s.settings_page.phones.server = Some(server);
        cx.notify();
        news
    });
    click(cx, "phones-add");
    let picture = cx.debug_bounds("phones-picture").expect("a picture");
    assert_eq!(picture.size.width, picture.size.height);
    // The code lets anyone in: screen readers and what records them do not
    // get it. Copy hands it over.
    let tree = a11y(cx);
    assert!(!tree.contains("torflix3"), "{tree}");
    click(cx, "phones-copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let invite: Invite = copied.expect("a code").parse().unwrap();

    let link = Link::pair(&invite, &new_key(), "My phone", &Cancel::new()).unwrap();
    let paired = news.recv_blocking().unwrap();
    assert!(matches!(&paired, News::Paired(phone) if phone.name == "My phone"));
    shell.update_in(cx, |s, window, cx| s.phone_news(paired, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("phones-picture").is_none());
    let tree = a11y(cx);
    assert!(tree.contains("My phone is paired"), "{tree}");
    let saved = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        let store = shell.read_with(cx, |s, _| s.store.clone());
        let device = store.run_blocking(|r| r.device_settings()).unwrap();
        device.phones.paired
    };
    assert_eq!(saved(&shell, cx)[0].name, "My phone");
    link.hello(&Cancel::new()).unwrap();

    click(cx, "phones-remove-0");
    cx.run_until_parked();
    assert!(saved(&shell, cx).is_empty());
    assert!(link.hello(&Cancel::new()).is_err());
}

/// A relay's address is checked before anything is served through it, and
/// its token goes to the credential store alone.
#[gpui::test]
fn a_relay_of_ones_own_is_asked_for(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    shell.update_in(cx, |s, window, cx| {
        s.show_settings_at(Category::Phones, window, cx)
    });
    click(cx, "phones-on");
    click(cx, "phones-own");
    cx.run_until_parked();
    shell.update(cx, |s, _| {
        s.settings_page.phones.relay.text = "relay.example.org".into();
        s.settings_page.phones.token.text = "hush".into();
    });
    click(cx, "phones-save");
    let tree = a11y(cx);
    assert!(tree.contains("begins with https://"), "{tree}");
    assert!(!tree.contains("hush"), "{tree}");
    shell.update(cx, |s, _| {
        s.settings_page.phones.relay.text = "https://relay.example.org".into();
    });
    click(cx, "phones-save");
    shell.read_with(cx, |s, _| {
        let phones = &s.device.phones;
        assert_eq!(phones.reach, PhoneReach::OwnRelay);
        assert_eq!(phones.relay, "https://relay.example.org");
        assert_eq!(
            relay_token("https://relay.example.org", &s.credentials).as_deref(),
            Some("hush")
        );
        assert!(s.settings_page.phones.token.text.is_empty());
        assert!(s.settings_page.phones.problem.is_none());
    });

    // Another relay does not get the token of this one.
    shell.update(cx, |s, _| {
        s.settings_page.phones.relay.text = "https://other.example.org".into();
    });
    click(cx, "phones-save");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.device.phones.relay, "https://other.example.org");
        assert_eq!(relay_token(&s.device.phones.relay, &s.credentials), None);
        assert!(!s.settings_page.phones.token_saved);
    });
}
