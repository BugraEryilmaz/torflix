//! Files in Dolby Vision only, on a headless player: which of them it plays,
//! and that one whose colours cannot be right is given up. What the colours
//! look like is tested in `../src/colours.rs`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use torflix_player::{
    Action, Bars, COLOURS_LOST, End, NoPicture, Options, Pictures, Snapshot, Source, Switch,
    SwitchStatus, find_bars, play,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

struct Run {
    actions: Sender<Action>,
    switches: Sender<Switch>,
    snapshots: Receiver<Snapshot>,
    player: JoinHandle<Result<End, String>>,
}

fn start(file: &str) -> Run {
    let (actions, receive_actions) = mpsc::channel();
    let (switches, receive_switches) = mpsc::channel::<Switch>();
    let (send, snapshots) = mpsc::channel();
    let path = fixture(file);
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            ..Default::default()
        };
        let source = Source::file(&path).unwrap();
        // SAFETY: headless playback uses no host surface.
        unsafe {
            play(
                source,
                &options,
                0,
                receive_actions,
                receive_switches,
                |s| {
                    let _ = send.send(s);
                },
            )
        }
    });
    Run {
        actions,
        switches,
        snapshots,
        player,
    }
}

impl Run {
    fn wait(&self, what: &str, wanted: impl Fn(&Snapshot) -> bool) -> Snapshot {
        loop {
            match self.snapshots.recv_timeout(Duration::from_secs(30)) {
                Ok(s) if wanted(&s) => return s,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn end(self) -> (Vec<Snapshot>, Result<End, String>) {
        let left = self.snapshots.iter().collect();
        (left, self.player.join().unwrap())
    }
}

#[test]
fn one_with_its_metadata_plays_to_its_end() {
    let run = start("dolby-vision.mkv");
    let state = run.wait("the picture", |s| s.presented);
    assert!(
        state.source.ends_with("bt.2020 / pq   Dolby Vision"),
        "{}",
        state.source
    );
    // Seeking keeps them.
    run.actions.send(Action::SeekTo(1_500)).unwrap();
    run.actions.send(Action::SeekTo(200)).unwrap();
    assert_eq!(run.end().1, Ok(End::Natural));
}

#[test]
fn one_without_its_metadata_is_given_up() {
    let (seen, end) = start("dolby-vision-stripped.mkv").end();
    assert_eq!(end, Err(COLOURS_LOST.into()));
    assert!(
        seen.iter().all(|s| s.time.is_none_or(|t| t < 0.5)),
        "played on"
    );
}

#[test]
fn one_that_loses_its_metadata_half_way_is_given_up_there() {
    let (seen, end) = start("dolby-vision-damaged.mkv").end();
    assert_eq!(end, Err(COLOURS_LOST.into()));
    assert!(seen.iter().any(|s| s.presented), "its start plays");
}

#[test]
fn a_switch_to_one_without_its_metadata_goes_back() {
    let run = start("pattern-a.mkv");
    run.wait("a second of playback", |s| s.time.is_some_and(|t| t > 1.));
    let switch = |file: &str| Switch {
        source: Source::file(&fixture(file)).unwrap(),
        rollback: Box::new(|| Source::file(&fixture("pattern-a.mkv")).map_err(|e| e.to_string())),
        same_time: false,
        allow_different_cut: true,
        label: file.into(),
        timeout: Duration::from_secs(20),
    };
    run.switches
        .send(switch("dolby-vision-stripped.mkv"))
        .unwrap();
    let back = run.wait("the way back", |s| {
        matches!(s.switch, SwitchStatus::RolledBack { .. })
    });
    let SwitchStatus::RolledBack { reason, .. } = back.switch else {
        unreachable!()
    };
    assert_eq!(reason, COLOURS_LOST);
    run.wait("the original to play on", |s| {
        s.time.is_some_and(|t| t > 1.) && s.width == Some(320)
    });
    // One that has it takes over as any other does.
    run.switches.send(switch("dolby-vision.mkv")).unwrap();
    run.wait("the switch", |s| {
        matches!(s.switch, SwitchStatus::Switched { .. }) && s.source.ends_with("Dolby Vision")
    });
    run.actions.send(Action::Quit).unwrap();
    assert_eq!(run.end().1, Ok(End::Stopped));
}

#[test]
fn it_has_no_pictures_for_the_seek_bar() {
    let source = Source::file(&fixture("dolby-vision.mkv")).unwrap();
    let Err(NoPicture::Ever(why)) = Pictures::open(source, 0.) else {
        panic!("a picture in the wrong colours");
    };
    assert_eq!(why, "the file is in Dolby Vision only");
}

/// Black is black without the metadata too, and that is all it looks for.
#[test]
fn its_black_bars_are_found() {
    let open = || Source::file(&fixture("bars-dolby-vision.mkv")).map_err(|e| e.to_string());
    let Bars::Found { edges, .. } = find_bars(open, 60., 0., (320, 180), || false) else {
        panic!("no bars");
    };
    let [left, top, right, bottom] = edges;
    assert_eq!([left, right], [0, 0]);
    assert!(
        (20..=22).contains(&top) && (20..=22).contains(&bottom),
        "{edges:?}"
    );
}
