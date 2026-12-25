//! A video at web addresses, on a headless player, from a web server on this
//! computer: the picture and the sound have an HLS playlist each, as on YouTube.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use torflix_player::{Action, End, Options, Request, Snapshot, TrackKind, WEB_SILENT, Web, play};

/// What the server does with the pieces the playlists name.
#[derive(Clone, Copy, PartialEq)]
enum Serving {
    Whole,
    Refused,
    /// The first of each, and none after it.
    First,
    /// The start of it, then nothing, with the connection left open.
    Start,
    /// The picture, and no answer for the sound.
    Mute,
}

fn answer(mut stream: TcpStream, serving: Serving) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut request = String::new();
        if reader.read_line(&mut request)? == 0 {
            return Ok(());
        }
        let mut from = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim().to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            if let Some(range) = line.strip_prefix("range: bytes=") {
                from = range.split('-').next().unwrap().parse().unwrap();
            }
        }
        let name = request.split(' ').nth(1).unwrap().trim_start_matches('/');
        let piece = name.ends_with(".ts");
        let first = name.ends_with("0.ts");
        if piece && (serving == Serving::Refused || serving == Serving::First && !first) {
            write!(
                stream,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"
            )?;
            continue;
        }
        if serving == Serving::Mute && name.starts_with("web-audio") {
            let _ = reader.read_line(&mut String::new());
            return Ok(());
        }
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let bytes = std::fs::read(folder.join(name))?;
        let rest = &bytes[from.min(bytes.len())..];
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\n\
             Content-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\n\r\n",
            bytes.len() - 1,
            bytes.len(),
            rest.len()
        )?;
        if piece && serving == Serving::Start {
            stream.write_all(&rest[..rest.len().min(bytes.len() / 3)])?;
            // Until the player hangs up.
            let _ = reader.read_line(&mut String::new());
            return Ok(());
        }
        stream.write_all(rest)?;
    }
}

/// Play the two files as `serving` serves them, stopping after `stop`.
fn played(serving: Serving, stop: Option<Duration>) -> (Result<End, String>, Vec<Snapshot>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in server.incoming().flatten() {
            std::thread::spawn(move || answer(stream, serving));
        }
    });
    let (actions, receive_actions) = mpsc::channel();
    // Held as long as it plays: with nobody to send them, playback stops.
    let _viewer = actions.clone();
    if let Some(stop) = stop {
        std::thread::spawn(move || {
            std::thread::sleep(stop);
            let _ = actions.send(Action::Quit);
        });
    }
    let (_requests, receive_requests) = mpsc::channel::<Request>();
    let options = Options {
        headless: true,
        read_ahead: true,
        ..Default::default()
    };
    let web = Web {
        video: format!("http://{address}/web-video.m3u8"),
        audio: format!("http://{address}/web-audio.m3u8"),
        agent: "Torflix test".into(),
        patience: Duration::from_secs(3),
    };
    let mut seen = Vec::new();
    // SAFETY: headless playback uses no host surface.
    let ended = unsafe {
        play(web, &options, 0, receive_actions, receive_requests, |s| {
            seen.push(s)
        })
    };
    (ended, seen)
}

#[test]
fn the_picture_and_the_sound_come_from_two_playlists() {
    let (ended, seen) = played(Serving::Whole, None);
    assert_eq!(ended, Ok(End::Natural));
    // At its very end the player says nothing of the file any more.
    let mut told = seen.iter().filter(|s| s.presented && s.width.is_some());
    let playing = told.next_back().expect("it played");
    assert_eq!((playing.width, playing.height), (Some(160), Some(90)));
    assert!(playing.duration.is_some_and(|d| (d - 12.).abs() < 0.5));
    let sound: Vec<_> = playing
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .collect();
    assert!(sound.len() == 1 && sound[0].selected && sound[0].external);
}

#[test]
fn an_address_that_refuses_is_a_failure() {
    let (ended, seen) = played(Serving::Refused, None);
    assert!(ended.is_err(), "{ended:?}");
    assert!(!seen.iter().any(|s| s.presented));
}

#[test]
fn pieces_that_stop_coming_are_not_the_end() {
    let (ended, seen) = played(Serving::First, None);
    assert_eq!(ended, Err(WEB_SILENT.into()));
    assert!(seen.iter().any(|s| s.presented), "it played what came");
}

#[test]
fn an_address_that_goes_silent_is_given_up_on() {
    let began = Instant::now();
    let (ended, _) = played(Serving::Start, None);
    assert_eq!(ended, Err(WEB_SILENT.into()));
    assert!(began.elapsed() < Duration::from_secs(40));
}

/// The picture is there and its sound never comes: the player neither waits
/// for ever nor keeps the viewer from stopping it.
#[test]
fn a_silent_sound_holds_nobody_up() {
    let began = Instant::now();
    let (ended, _) = played(Serving::Mute, None);
    assert_eq!(ended, Err(WEB_SILENT.into()));
    let (ended, _) = played(Serving::Mute, Some(Duration::from_secs(1)));
    assert_eq!(ended, Ok(End::Stopped));
    assert!(began.elapsed() < Duration::from_secs(20));
}
