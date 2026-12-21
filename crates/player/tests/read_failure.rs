//! A source whose reads fail part way, on a headless player: the saved
//! start of a torrent ran out and the app interrupted the read that waited
//! for more. libmpv ends such a file as if it played to the end; the player
//! must report a failure at the place it stopped, not a film watched to the
//! end.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use torflix_player::{Options, Progress, Source, play};

/// The fixture's bytes, readable only up to `limit`.
struct Truncated {
    bytes: Vec<u8>,
    position: usize,
    limit: usize,
}

impl Read for Truncated {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.limit {
            return Err(io::Error::other("torrent read cancelled"));
        }
        let end = (self.position + buf.len()).min(self.limit);
        let n = end - self.position;
        buf[..n].copy_from_slice(&self.bytes[self.position..end]);
        self.position = end;
        Ok(n)
    }
}

impl Seek for Truncated {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let to = match position {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.bytes.len() as i64 + n,
            SeekFrom::Current(n) => self.position as i64 + n,
        };
        self.position = usize::try_from(to).map_err(|_| io::Error::other("before the start"))?;
        Ok(self.position as u64)
    }
}

#[test]
fn a_read_that_fails_part_way_is_not_the_end_of_the_film() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pattern-a.mkv");
    let bytes = std::fs::read(path).unwrap();
    let size = bytes.len() as u64;
    // A 30-second pattern whose first third or so was saved.
    let limit = bytes.len() * 35 / 100;
    let source = Source {
        name: "pattern-a.mkv".into(),
        size,
        reader: Box::new(Truncated {
            bytes,
            position: 0,
            limit,
        }),
        interrupt: Box::new(|| {}),
        status: Box::new(|_| Progress::default()),
    };
    let (_actions, receive_actions) = mpsc::channel();
    let (_switches, receive_switches) = mpsc::channel::<torflix_player::Switch>();
    let (send, snapshots) = mpsc::channel();
    let player = std::thread::spawn(move || {
        let options = Options {
            headless: true,
            ..Default::default()
        };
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
    let mut furthest: f64 = 0.;
    loop {
        match snapshots.recv_timeout(Duration::from_secs(60)) {
            Ok(s) => furthest = furthest.max(s.time.unwrap_or(0.)),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the player never ended"),
        }
    }
    let ended = player.join().unwrap();
    eprintln!("Ended {ended:?} at {furthest:.1} s");
    let error = ended.expect_err("a failed read is not a natural end");
    assert!(error.contains("torrent read cancelled"), "{error}");
    assert!(furthest > 2., "it played what it had: {furthest} s");
    assert!(furthest < 20., "reported {furthest} s of a 30 s film");
}
