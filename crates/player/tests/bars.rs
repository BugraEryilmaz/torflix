//! Black bars found in the picture, and cut, on clips that have them baked
//! in. Each opens on black and has a night scene that is lit only in the
//! middle of one corner (see the fixtures' README).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use torflix_player::{Action, Bars, Options, Request, Snapshot, Source, find_bars, play};

const FRAME: (u32, u32) = (320, 180);

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn look(name: &str, now: f64) -> Bars {
    let open = || Source::file(&fixture(name)).map_err(|e| e.to_string());
    find_bars(open, 60., now, FRAME, || false)
}

/// The bars were found, to a line or two that an encoder blurred, and never
/// more than them.
#[track_caller]
fn assert_found(bars: Bars, baked: [u32; 4]) {
    let Bars::Found {
        edges,
        frame: FRAME,
    } = bars
    else {
        panic!("{bars:?}");
    };
    for (cut, bar) in edges.into_iter().zip(baked) {
        assert!(cut <= bar && bar - cut <= 2, "{edges:?} for {baked:?}");
    }
}

#[test]
fn bars_are_found_wherever_they_are() {
    // From the black it opens on, from the night scene and from daylight.
    for now in [0., 35., 50.] {
        assert_found(look("bars-top.mkv", now), [0, 22, 0, 22]);
    }
    assert_found(look("bars-sides.mkv", 0.), [40, 0, 40, 0]);
    assert_found(look("bars-both.mkv", 0.), [40, 22, 40, 22]);
    assert_found(look("bars-hdr.mkv", 0.), [0, 22, 0, 22]);
}

#[test]
fn a_picture_without_bars_is_left_alone() {
    for now in [0., 35., 50.] {
        assert_eq!(look("bars-none.mkv", now), Bars::None, "{now}");
    }
}

#[test]
fn the_tallest_shape_of_a_film_that_changes_stays_whole() {
    assert_found(look("bars-changing.mkv", 0.), [0, 4, 0, 4]);
}

/// A stream has parts that are not here: they are passed over, and those
/// that are here decide once there are enough of them.
#[test]
fn a_stream_is_judged_by_what_has_arrived_of_it() {
    let look = |missing: usize| {
        let mut opened = 0;
        let open = || {
            opened += 1;
            if opened <= missing {
                return Err("not here yet".into());
            }
            Source::file(&fixture("bars-top.mkv")).map_err(|e| e.to_string())
        };
        find_bars(open, 60., 10., FRAME, || false)
    };
    assert_found(look(15), [0, 22, 0, 22]);
    // Only four near what plays, and one of them is the night scene.
    assert_eq!(look(31), Bars::NotHere);
    assert_eq!(look(60), Bars::NotHere);
}

#[test]
fn it_does_not_guess() {
    // Frames of another size than the one that plays.
    let open = || Source::file(&fixture("bars-top.mkv")).map_err(|e| e.to_string());
    let bars = find_bars(open, 60., 0., (640, 360), || false);
    assert!(!matches!(bars, Bars::Found { .. } | Bars::None), "{bars:?}");
    // Nothing of it is here.
    let bars = find_bars(|| Err("not open".into()), 60., 0., FRAME, || false);
    assert_eq!(bars, Bars::NotHere);
    // Nobody waits for the answer any more.
    let open = || -> Result<Source, String> { panic!("opened after it was stopped") };
    find_bars(open, 60., 0., FRAME, || true);
}

/// What was found, and each shape, is what the player shows from then on,
/// until it is reset.
#[test]
fn the_player_shows_what_is_left() {
    let (actions, receive) = mpsc::channel();
    let (_requests, receive_requests) = mpsc::channel::<Request>();
    let (send, snapshots) = mpsc::channel::<Snapshot>();
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            ..Default::default()
        };
        let source = Source::file(&fixture("bars-both.mkv")).unwrap();
        // SAFETY: headless playback uses no host surface.
        unsafe {
            play(source, &options, 0, receive, receive_requests, |s| {
                let _ = send.send(s);
            })
        }
    });
    let wait = |what: &str, wanted: &dyn Fn(&Snapshot) -> bool| loop {
        match snapshots.recv_timeout(Duration::from_secs(30)) {
            Ok(s) if wanted(&s) => return s,
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for {what}"),
        }
    };
    let shape = |s: &Snapshot| s.shape.map(torflix_player::shape_name);
    wait("the whole frame", &|s| shape(s).as_deref() == Some("16:9"));
    actions.send(Action::Cut([40, 22, 40, 22], FRAME)).unwrap();
    let cut = wait("the cut", &|s| s.framing.edges != [0; 4]);
    assert_eq!(cut.framing.edges, [40, 22, 40, 22]);
    assert_eq!(cut.shape, Some(240. / 136.));
    // A shape is cut from the whole frame, not from the cut before it.
    actions.send(Action::Shape(239, 100)).unwrap();
    let cut = wait("a shape", &|s| s.framing.edges[0] == 0);
    assert_eq!(cut.framing.edges, [0, 22, 0, 22]);
    // One made for another frame is refused, and says so.
    actions
        .send(Action::Cut([0, 276, 0, 276], (3840, 2160)))
        .unwrap();
    let kept = wait("a refusal", &|s| !s.notice.is_empty());
    assert_eq!(kept.framing.edges, [0, 22, 0, 22]);
    actions.send(Action::Reset).unwrap();
    wait("the whole frame again", &|s| {
        s.framing.edges == [0; 4] && shape(s).as_deref() == Some("16:9")
    });
    actions.send(Action::Quit).unwrap();
    player.join().unwrap().unwrap();
}

/// `TORFLIX_BARS_OF=film.mkv cargo test -p torflix-player --test bars --
/// --ignored --nocapture`, with `TORFLIX_BARS_FRAME=3840x2160` and its length
/// in `TORFLIX_BARS_SECONDS`.
#[test]
#[ignore = "measures a file of your own"]
fn time_the_look_at_a_file() {
    let path = PathBuf::from(std::env::var_os("TORFLIX_BARS_OF").expect("a file"));
    let frame = std::env::var("TORFLIX_BARS_FRAME").expect("its size");
    let (width, height) = frame.split_once('x').expect("WxH");
    let frame = (width.parse().unwrap(), height.parse().unwrap());
    let seconds: f64 = std::env::var("TORFLIX_BARS_SECONDS")
        .expect("its length")
        .parse()
        .unwrap();
    let began = std::time::Instant::now();
    let open = || Source::file(&path).map_err(|e| e.to_string());
    let bars = find_bars(open, seconds, 1., frame, || false);
    println!("{bars:?} after {:?}", began.elapsed());
}
