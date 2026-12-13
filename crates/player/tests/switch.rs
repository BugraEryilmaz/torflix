//! Quality switches on a headless player: no window, no audio output. Two
//! encodes of the same generated pattern stand in for two releases of one
//! film, a shorter encode for another cut, and random bytes for a release
//! that cannot be read.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use torflix_player::{Action, End, Options, Snapshot, Source, Switch, SwitchStatus, play};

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
    let (switches, receive_switches) = mpsc::channel();
    let (send, snapshots) = mpsc::channel();
    let path = fixture(file);
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            ..Default::default()
        };
        let source = Source::file(&path).map_err(|e| e.to_string())?;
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
    /// The first snapshot that satisfies `wanted`, within `limit`.
    fn wait(&self, limit: Duration, what: &str, wanted: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.snapshots.recv_timeout(left) {
                Ok(s) if wanted(&s) => return s,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn switch(&self, file: &str, same_time: bool, allow_different_cut: bool) {
        let original = fixture("pattern-a.mkv");
        self.switches
            .send(Switch {
                source: Source::file(&fixture(file)).unwrap(),
                rollback: Box::new(move || Source::file(&original).map_err(|e| e.to_string())),
                same_time,
                allow_different_cut,
                label: file.into(),
                timeout: Duration::from_secs(20),
            })
            .unwrap();
    }

    fn quit(self) -> Result<End, String> {
        let _ = self.actions.send(Action::Quit);
        self.player.join().unwrap()
    }
}

const LIMIT: Duration = Duration::from_secs(30);

fn switched(s: &Snapshot) -> Option<(f64, f64, f64)> {
    match &s.switch {
        SwitchStatus::Switched {
            from, to, seconds, ..
        } => Some((*from, *to, *seconds)),
        _ => None,
    }
}

#[test]
fn a_playing_switch_resumes_within_two_seconds() {
    let run = start("pattern-a.mkv");
    run.wait(LIMIT, "3 s of playback", |s| {
        s.time.is_some_and(|t| t >= 3.)
    });
    let requested = Instant::now();
    run.switch("pattern-b.mkv", true, false);
    let done = run.wait(LIMIT, "the switch", |s| switched(s).is_some());
    let (from, to, seconds) = switched(&done).unwrap();
    eprintln!("Switched from {from:.3} s to {to:.3} s in {seconds:.3} s");
    assert!((to - from).abs() <= 2., "resumed at {to} after {from}");
    assert!(requested.elapsed() < Duration::from_secs(10), "{seconds} s");
    assert_eq!(done.generation, 1);
    let later = run.wait(LIMIT, "playback to continue", |s| {
        s.time.is_some_and(|t| t >= to + 1.)
    });
    assert!(!later.paused);
    assert_eq!(later.width, Some(640), "the new encode plays");
    assert_eq!(run.quit(), Ok(End::Stopped));
}

#[test]
fn a_paused_switch_stays_paused() {
    let run = start("pattern-a.mkv");
    run.wait(LIMIT, "2 s of playback", |s| {
        s.time.is_some_and(|t| t >= 2.)
    });
    run.actions.send(Action::Pause).unwrap();
    let paused = run.wait(LIMIT, "pause", |s| s.paused && s.time.is_some());
    run.switch("pattern-b.mkv", true, false);
    let done = run.wait(LIMIT, "the switch", |s| switched(s).is_some());
    let (_, to, _) = switched(&done).unwrap();
    assert!((to - paused.time.unwrap()).abs() <= 2.);
    // A second of samples after the switch: still paused, not moving.
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        let s = run.wait(LIMIT, "a sample", |_| true);
        assert!(s.paused, "a paused switch must stay paused");
        if let Some(t) = s.time {
            assert!((t - to).abs() < 0.25, "moved from {to} to {t} while paused");
        }
    }
    assert_eq!(run.quit(), Ok(End::Stopped));
}

#[test]
fn an_unreadable_release_rolls_back_to_the_saved_position() {
    let garbage = std::env::temp_dir().join(format!("torflix-garbage-{}.mkv", std::process::id()));
    let mut x: u32 = 12345;
    let bytes: Vec<u8> = (0..(2 << 20))
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect();
    std::fs::write(&garbage, bytes).unwrap();
    let run = start("pattern-a.mkv");
    let before = run.wait(LIMIT, "3 s of playback", |s| {
        s.time.is_some_and(|t| t >= 3.)
    });
    let original = fixture("pattern-a.mkv");
    run.switches
        .send(Switch {
            source: Source::file(&garbage).unwrap(),
            rollback: Box::new(move || Source::file(&original).map_err(|e| e.to_string())),
            same_time: true,
            allow_different_cut: false,
            label: "garbage".into(),
            timeout: Duration::from_secs(20),
        })
        .unwrap();
    let back = run.wait(LIMIT, "the rollback", |s| {
        matches!(s.switch, SwitchStatus::RolledBack { .. })
    });
    if let SwitchStatus::RolledBack { reason, .. } = &back.switch {
        eprintln!("Rolled back: {reason}");
    }
    let resumed = run.wait(LIMIT, "a position after the rollback", |s| s.time.is_some());
    let saved = before.time.unwrap();
    assert!(
        (resumed.time.unwrap() - saved).abs() <= 2.5,
        "resumed at {:?} after {saved}",
        resumed.time
    );
    assert_eq!(back.generation, 1);
    assert!(!resumed.paused);
    run.wait(LIMIT, "playback to continue", |s| {
        s.time.is_some_and(|t| t >= saved + 1.)
    });
    assert_eq!(run.quit(), Ok(End::Stopped));
    let _ = std::fs::remove_file(garbage);
}

#[test]
fn another_cut_needs_confirmation_and_then_starts_over() {
    let run = start("pattern-a.mkv");
    run.wait(LIMIT, "3 s of playback", |s| {
        s.time.is_some_and(|t| t >= 3.)
    });
    run.switch("pattern-short.mkv", true, false);
    let refused = run.wait(LIMIT, "the refusal", |s| {
        matches!(s.switch, SwitchStatus::RolledBack { .. })
    });
    let SwitchStatus::RolledBack { reason, .. } = &refused.switch else {
        unreachable!()
    };
    eprintln!("Refused: {reason}");
    assert!(reason.contains("runtimes"), "{reason}");
    run.wait(LIMIT, "the original to play again", |s| {
        s.time.is_some() && s.generation == 1
    });
    // Confirmed: switch to the other cut from its beginning.
    run.switch("pattern-short.mkv", false, true);
    let done = run.wait(LIMIT, "the confirmed switch", |s| switched(s).is_some());
    let (_, to, _) = switched(&done).unwrap();
    assert!(to < 1., "starts from the beginning, not {to}");
    assert_eq!(done.generation, 2);
    let s = run.wait(LIMIT, "the new duration", |s| {
        s.duration.is_some() && s.time.is_some()
    });
    assert!((s.duration.unwrap() - 24.).abs() < 1.);
    assert_eq!(run.quit(), Ok(End::Stopped));
}
