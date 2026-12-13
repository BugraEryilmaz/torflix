//! Track flags, subtitle files added while playing and the manual subtitle
//! delay, on a headless player. `languages.mkv` has English and Japanese
//! audio, full and forced English subtitles and an untagged track titled
//! "English SDH" flagged for the hearing impaired.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use torflix_core::ProfileSettings;
use torflix_core::policy::tracks::{
    SubtitleControl, choose_audio, choose_subtitle, follow_audio, missing,
};
use torflix_player::{Action, AddSubtitle, Options, Request, Snapshot, Source, TrackKind, play};

fn wait(
    snapshots: &mpsc::Receiver<Snapshot>,
    what: &str,
    wanted: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let until = Instant::now() + Duration::from_secs(20);
    let mut last = None;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match snapshots.recv_timeout(left) {
            Ok(s) if wanted(&s) => return s,
            Ok(s) => last = Some(s),
            Err(_) => panic!(
                "timed out waiting for {what}: {:?}",
                last.map(|s| (s.notice, s.tracks))
            ),
        }
    }
}

fn selected(s: &Snapshot, kind: TrackKind) -> Option<i64> {
    s.tracks
        .iter()
        .find(|t| t.kind == kind && t.selected)
        .map(|t| t.id)
}

#[test]
fn tracks_flags_added_files_and_delay() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/languages.mkv");
    let dir = tempfile::tempdir().unwrap();
    let french = dir.path().join("Film.fr.srt");
    std::fs::write(&french, "1\n00:00:00,000 --> 00:00:07,000\nBonjour\n").unwrap();

    let (actions, receive_actions) = mpsc::channel();
    let (requests, receive_requests) = mpsc::channel::<Request>();
    let (send, snapshots) = mpsc::channel();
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
                receive_requests,
                |s| {
                    let _ = send.send(s);
                },
            )
        }
    });

    let first = wait(&snapshots, "tracks", |s| {
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Subtitle)
            .count()
            == 3
    });
    let subs: Vec<_> = first
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Subtitle)
        .collect();
    assert!(subs[1].forced && subs[1].is_forced());
    assert!(subs[2].hearing_impaired, "{:?}", subs[2]);
    assert!(subs[2].speaks("en"), "untagged, named by its title");
    assert_eq!(
        selected(&first, TrackKind::Subtitle),
        None,
        "subtitles start off"
    );

    // A viewer who prefers Japanese gets full English, plain before SDH.
    let settings = ProfileSettings {
        audio_languages: vec!["ja".into()],
        ..Default::default()
    };
    let audio = choose_audio(&first.tracks, &settings, None).unwrap();
    let subtitle = choose_subtitle(&first.tracks, Some(audio), &settings).unwrap();
    assert_eq!((audio, subtitle), (2, 1));
    assert_eq!(missing(&first.tracks, Some(audio), &settings), None);
    actions.send(Action::Audio(audio as i32)).unwrap();
    actions.send(Action::Subtitles(subtitle as i32)).unwrap();
    let chosen = wait(&snapshots, "the choice", |s| {
        selected(s, TrackKind::Audio) == Some(2) && selected(s, TrackKind::Subtitle) == Some(1)
    });
    // Back to English audio: Auto shows only the forced signs.
    assert_eq!(
        follow_audio(&chosen.tracks, 1, &settings, SubtitleControl::Automatic),
        Some(Some(2))
    );

    // A file added while playing becomes a selected, tagged track.
    requests
        .send(
            AddSubtitle {
                path: french,
                title: Some("Film.fr.srt".into()),
                language: Some("fr".into()),
                select: true,
            }
            .into(),
        )
        .unwrap();
    let added = wait(&snapshots, "the added file", |s| {
        s.tracks
            .iter()
            .any(|t| t.external && t.selected && t.speaks("fr"))
    });
    assert_eq!(
        added
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Subtitle)
            .count(),
        4
    );

    actions.send(Action::SubtitleDelay(250)).unwrap();
    actions.send(Action::SubtitleDelay(250)).unwrap();
    wait(&snapshots, "a later delay", |s| s.subtitle_delay_ms == 500);
    actions.send(Action::SubtitleDelayTo(-1200)).unwrap();
    wait(&snapshots, "an earlier delay", |s| {
        s.subtitle_delay_ms == -1200
    });

    actions.send(Action::Quit).unwrap();
    player.join().unwrap().unwrap();
}

#[test]
fn subtitle_files_given_at_start_are_listed() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/languages.mkv");
    let dir = tempfile::tempdir().unwrap();
    let german = dir.path().join("2-Film.de.srt");
    std::fs::write(&german, "1\n00:00:00,000 --> 00:00:07,000\nHallo\n").unwrap();
    let (actions, receive_actions) = mpsc::channel();
    let (_requests, receive_requests) = mpsc::channel::<Request>();
    let (send, snapshots) = mpsc::channel();
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            subtitle_files: vec![german],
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
    let listed = wait(&snapshots, "the sidecar", |s| {
        s.tracks.iter().any(|t| t.external && t.speaks("de"))
    });
    assert_eq!(
        selected(&listed, TrackKind::Subtitle),
        None,
        "listed, not shown"
    );
    actions.send(Action::Quit).unwrap();
    player.join().unwrap().unwrap();
}
