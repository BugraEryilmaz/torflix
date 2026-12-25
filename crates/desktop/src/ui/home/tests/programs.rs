//! Connecting a Jackett or Prowlarr in Settings, and following its list.

use torflix_core::policy::health::{Health, Outcome};
use torflix_providers::indexers::{Indexer, Listing, Program};
use torflix_providers::{Failure, Http, Result};

use super::motion::press;
use super::*;
use crate::sources::{Saved, SavedEndpoint, SavedProgram};
use crate::ui::settings::Category;

const KEY: &str = "k3y-of-the-viewer";
const ROOT: &str = "http://127.0.0.1:9117";

fn listing(program: Program, root: &str, indexers: &[(&str, &str)]) -> Result<Listing> {
    Ok(Listing {
        program,
        root: root.into(),
        indexers: indexers
            .iter()
            .map(|(id, name)| Indexer {
                id: (*id).into(),
                name: (*name).into(),
            })
            .collect(),
    })
}

fn failed(failure: Failure) -> Result<Listing> {
    Err(torflix_providers::Error {
        provider: "indexers",
        failure,
        body: String::new(),
    })
}

/// A Jackett with these set up, for the right key.
fn three(_: &Http, root: &str, key: &str) -> Result<Listing> {
    match key {
        KEY => listing(
            Program::Jackett,
            root,
            &[
                ("1337x", "1337x"),
                ("nyaasi", "Nyaa.si"),
                ("tpb", "The Bay"),
            ],
        ),
        _ => failed(Failure::Unauthorized),
    }
}

fn address(id: &str) -> String {
    format!("{ROOT}/api/v2.0/indexers/{id}/results/torznab/")
}

fn saved(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Saved {
    shell.read_with(cx, |s, _| Saved::load(&s.credentials))
}

fn labels(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
    crate::sources::trusted(&saved(shell, cx))
}

fn asked(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
    let saved = saved(shell, cx);
    saved.asked().map(|e| e.label.clone()).collect()
}

/// Settings at Sources, with `saved` in the store and the form open.
fn at_sources(shell: &Entity<Shell>, cx: &mut VisualTestContext, saved: Saved) {
    shell.update_in(cx, |s, window, cx| {
        saved.save(&mut s.credentials);
        s.show_settings_at(Category::Sources, window, cx);
        s.add_an_indexer(window, cx);
    });
    cx.run_until_parked();
}

fn status(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.settings_page.sources.status.to_string())
}

/// Types the address and key where the keys are, and presses Enter.
fn connect(shell: &Entity<Shell>, cx: &mut VisualTestContext, address: &str, key: &str) {
    shell.update_in(cx, |s, window, cx| {
        let fields = &mut s.settings_page.sources;
        fields.program_url.text = address.into();
        fields.program_key.text = key.into();
        fields.program_key.focus.focus(window, cx);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

fn connected(endpoints: &[&str]) -> Saved {
    Saved {
        torznab: endpoints
            .iter()
            .map(|id| SavedEndpoint {
                label: (*id).into(),
                url: address(id),
                ..Default::default()
            })
            .collect(),
        programs: vec![SavedProgram {
            program: Program::Jackett,
            url: ROOT.into(),
            key: KEY.into(),
        }],
        ..Default::default()
    }
}

#[gpui::test]
fn a_connected_jackett_replaces_what_was_entered_by_hand(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.simulate_accessibility_activation();
    shell.update(cx, |s, _| {
        s.read_indexers = three;
        for (label, outcome) in [
            ("Bay", Outcome::Ok),
            (
                "Everything",
                Outcome::Failed("No answer within 60 s".into()),
            ),
        ] {
            let mut health = Health::new(format!("torznab:{label}"));
            health.record(&outcome, 1);
            s.health.insert(health.provider.clone(), health);
        }
        s.settings_page.health_open = true;
    });
    let by_hand = |label: &str, id: &str| SavedEndpoint {
        label: label.into(),
        url: address(id),
        key: Some(KEY.into()),
        ..Default::default()
    };
    at_sources(
        &shell,
        cx,
        Saved {
            torznab: vec![
                by_hand("Bay", "tpb"),
                by_hand("Everything", "all"),
                by_hand("Old one", "gone"),
                by_hand("Leet", "1337x"),
            ],
            ..Default::default()
        },
    );
    assert!(a11y(cx).contains("Everything: No answer within 60 s"));
    // The page the browser shows is as good as the address itself.
    connect(&shell, cx, "127.0.0.1:9117/UI/Dashboard", KEY);
    assert_eq!(labels(&shell, cx), ["Bay", "Nyaa.si", "Old one", "Leet"]);
    assert_eq!(asked(&shell, cx), ["Bay", "Nyaa.si", "Leet"]);
    assert_eq!(saved(&shell, cx).programs, connected(&[]).programs);
    let tree = a11y(cx);
    for said in [
        "Jackett is connected. Titles are looked for with its 3 indexers from now on.",
        "Not asked any more, as Jackett does not list them: Old one.",
        "Left out, as they asked the same indexers twice: Everything.",
        "3 indexers, read just now.",
        "3. Old one · 127.0.0.1:9117. Removed from Jackett: not asked until it is back",
        "Remove Old one · 127.0.0.1:9117",
        "Turn off Leet · 127.0.0.1:9117",
    ] {
        assert!(tree.contains(said), "{said}: {tree}");
    }
    // What is no longer asked has no word in how the others answer.
    assert!(!tree.contains("Everything: No answer"));
    assert!(tree.contains("The one asked is answering"), "{tree}");
    assert!(!tree.contains(KEY));
    shell.read_with(cx, |s, _| {
        let fields = &s.settings_page.sources;
        assert!(fields.program_url.text.is_empty() && fields.program_key.text.is_empty());
    });
    // One of its indexers is not added by hand once more, nor is `all`.
    for id in ["tpb", "all"] {
        shell.update(cx, |s, cx| {
            let fields = &mut s.settings_page.sources;
            fields.torznab_label.text = "Mine".into();
            fields.torznab_url.text = address(id);
            fields.torznab_key.text = KEY.into();
            s.add_torznab(cx);
        });
        cx.run_until_parked();
        assert!(status(&shell, cx).starts_with("Not added: Jackett is connected"));
        assert_eq!(labels(&shell, cx).len(), 4);
    }
}

#[gpui::test]
fn what_went_wrong_is_said_and_nothing_is_saved(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_accessibility_activation();
    at_sources(&shell, cx, Saved::default());
    type Case = (fn(&Http, &str, &str) -> Result<Listing>, &'static str);
    let cases: [Case; 7] = [
        (
            |_, _, _| failed(Failure::Network("refused".into())),
            "Not connected: nothing answers at that address. Is Prowlarr or Jackett running?",
        ),
        (
            |_, _, _| failed(Failure::Unauthorized),
            "Not connected: it refused the API key.",
        ),
        (
            |_, _, _| failed(Failure::Status(500)),
            "Not connected: it answered with an error.",
        ),
        (
            |_, _, _| failed(Failure::Parse("x".into())),
            "Not connected: what answers at that address is neither Jackett nor Prowlarr.",
        ),
        (
            |_, _, _| failed(Failure::NotFound),
            "Not connected: what answers at that address is neither Jackett nor Prowlarr.",
        ),
        (
            |_, root, _| listing(Program::Jackett, root, &[]),
            "Not connected: Jackett answers, but it has no indexers.",
        ),
        (
            |_, root, _| listing(Program::Prowlarr, root, &[]),
            "Not connected: Prowlarr answers, but it has no torrent indexer that is turned on.",
        ),
    ];
    for (read, said) in cases {
        shell.update(cx, |s, _| s.read_indexers = read);
        connect(&shell, cx, ROOT, KEY);
        assert!(status(&shell, cx).starts_with(said), "{said}");
        let tree = a11y(cx);
        assert!(tree.contains(said), "{tree}");
        // The key is a password to a screen reader, and never read out.
        assert!(tree.contains("PasswordInput") && !tree.contains(KEY));
        assert_eq!(saved(&shell, cx), Saved::default());
        // What was typed stays to be corrected.
        shell.read_with(cx, |s, _| {
            assert_eq!(s.settings_page.sources.program_key.text, KEY)
        });
    }
    // Neither is asked without an address and a key.
    connect(&shell, cx, "", KEY);
    assert!(status(&shell, cx).starts_with("Type the address"));
    connect(&shell, cx, ROOT, " ");
    assert_eq!(status(&shell, cx), "Paste its API key too");
}

#[gpui::test]
fn the_list_is_followed_and_a_program_that_is_off_changes_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.simulate_accessibility_activation();
    // Opening Settings reads the list: no answer leaves everything asked.
    let before = connected(&["1337x", "old"]);
    at_sources(&shell, cx, before.clone());
    assert_eq!(saved(&shell, cx), before);
    let tree = a11y(cx);
    assert!(
        tree.contains("Its list could not be read just now: nothing answers at that address."),
        "{tree}"
    );
    // Asked for, it is read at once.
    shell.update(cx, |s, _| s.read_indexers = three);
    click(cx, "read-program-0");
    assert_eq!(labels(&shell, cx), ["1337x", "old", "Nyaa.si", "The Bay"]);
    assert_eq!(asked(&shell, cx), ["1337x", "Nyaa.si", "The Bay"]);
    let tree = a11y(cx);
    let said = "3 indexers, read just now. New: Nyaa.si, The Bay. Not asked any more, as Jackett \
                does not list them: old.";
    assert!(tree.contains(said), "{tree}");
    // One turned off stays so, in its place, however often it is read.
    click(cx, "turn-torznab-0");
    click(cx, "read-program-0");
    assert_eq!(asked(&shell, cx), ["Nyaa.si", "The Bay"]);
    assert!(a11y(cx).contains("1. 1337x · 127.0.0.1:9117. Turned off: not asked"));
    click(cx, "turn-torznab-0");
    assert_eq!(asked(&shell, cx), ["1337x", "Nyaa.si", "The Bay"]);
    // One that is gone can be removed for good.
    click(cx, "remove-torznab-1");
    click(cx, "read-program-0");
    assert_eq!(labels(&shell, cx), ["1337x", "Nyaa.si", "The Bay"]);
    // Disconnected while it is read, what it lists is not taken.
    shell.update(cx, |s, cx| s.read_programs(Some(ROOT), cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    click(cx, "disconnect-program-0");
    cx.run_until_parked();
    assert_eq!(saved(&shell, cx), Saved::default());
    assert!(cx.debug_bounds("program-row-0").is_none());
}

/// Everything about a program is reached with Tab, inside the window at
/// every text size.
#[gpui::test]
fn a_program_is_set_up_from_the_keyboard_at_every_text_size(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx, 0);
    shell.update(cx, |s, _| s.read_indexers = three);
    for text_size in [100, 175] {
        cx.simulate_resize(size(px(900.), px(640.)));
        shell.update(cx, |s, _| {
            s.settings.text_size = text_size;
            s.settings_page.sources.reads.clear();
        });
        let mut before = connected(&["1337x", "old"]);
        before.torznab[1].gone = true;
        at_sources(&shell, cx, before);
        for part in [
            "program-row-0",
            "read-program-0",
            "disconnect-program-0",
            "torznab-row-1",
            "turn-torznab-0",
            "remove-torznab-1",
            "connect-program",
        ] {
            let bounds = cx.debug_bounds(part).expect(part);
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= px(900.),
                "{part} at {text_size}: {bounds:?}"
            );
        }
        // What came of it wraps, however long it is.
        shell.update(cx, |s, _| {
            connected(&["1337x", "old", "all"]).save(&mut s.credentials);
        });
        connect(&shell, cx, ROOT, KEY);
        assert!(status(&shell, cx).contains("twice: all."));
        let said = cx.debug_bounds("sources-settings-status").expect("said");
        assert!(said.right() <= px(900.), "at {text_size}: {said:?}");
        // From the address to the key to Connect, which Enter presses.
        shell.update(cx, |s, _| {
            let fields = &mut s.settings_page.sources;
            fields.program_url.text = ROOT.into();
            fields.program_key.text = "wrong".into();
        });
        shell.update_in(cx, |s, window, cx| s.add_an_indexer(window, cx));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            let fields = &shell.read(cx).settings_page.sources;
            assert!(fields.program_key.focus.is_focused(window));
        });
        cx.simulate_keystrokes("tab");
        press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(
            status(&shell, cx),
            "Not connected: it refused the API key.",
            "at {text_size}"
        );
    }
}
