//! The volume and mute controls, on a headless player.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use torflix_player::{Action, Options, Request, Snapshot, Source, play};

fn wait(snapshots: &mpsc::Receiver<Snapshot>, what: &str, wanted: impl Fn(&Snapshot) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    let mut last = None;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match snapshots.recv_timeout(left) {
            Ok(s) if wanted(&s) => return,
            Ok(s) => last = Some((s.volume, s.muted)),
            Err(_) => panic!("timed out waiting for {what}: {last:?}"),
        }
    }
}

#[test]
fn the_volume_follows_its_controls() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/languages.mkv");
    let (actions, receive_actions) = mpsc::channel();
    let (_requests, receive_requests) = mpsc::channel::<Request>();
    let (send, snapshots) = mpsc::channel();
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            volume: 80,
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
                receive_requests,
                |s| {
                    let _ = send.send(s);
                },
            )
        }
    });
    wait(&snapshots, "the starting volume", |s| {
        s.volume == Some(80) && !s.muted
    });
    actions.send(Action::Pause).unwrap();
    actions.send(Action::Volume(-30)).unwrap();
    wait(&snapshots, "a lower volume", |s| s.volume == Some(50));
    actions.send(Action::Mute).unwrap();
    wait(&snapshots, "the sound off", |s| {
        s.muted && s.volume == Some(50)
    });
    // Changing the volume turns the sound back on, and it stays within
    // 0 to 100.
    actions.send(Action::Volume(80)).unwrap();
    wait(&snapshots, "the loudest", |s| {
        s.volume == Some(100) && !s.muted
    });
    actions.send(Action::VolumeTo(35)).unwrap();
    wait(&snapshots, "a set volume", |s| s.volume == Some(35));
    actions.send(Action::Volume(-80)).unwrap();
    wait(&snapshots, "silence", |s| s.volume == Some(0));
    actions.send(Action::Quit).unwrap();
    player.join().unwrap().unwrap();
}
