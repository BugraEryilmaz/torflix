//! A film goes from a seeder through this computer to the phone's side,
//! on the loopback interface and without a relay.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use torflix_companion::{Film, Reach, RemoteFilm, Server, Ticket, TorrentFilm, serve};
use torflix_torrent::{Cancel, Engine, Limits};

const SIZE: usize = 24 << 20;

/// Bytes that differ everywhere, so that a wrong offset shows.
fn video() -> Vec<u8> {
    (0..SIZE as u64 / 8)
        .flat_map(|n| n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes())
        .collect()
}

struct Seeder {
    video: Vec<u8>,
    torrent: String,
    engine: Engine,
    _folder: tempfile::TempDir,
}

fn seeder() -> Seeder {
    let folder = tempfile::tempdir().unwrap();
    let (path, video) = (folder.path().join("film.mkv"), video());
    std::fs::write(&path, &video).unwrap();
    let listen = "127.0.0.1:0".parse().unwrap();
    let engine = Engine::new(folder.path(), Some(listen), None).unwrap();
    let torrent = folder.path().join("film.torrent");
    std::fs::write(&torrent, engine.seed(&path).unwrap()).unwrap();
    Seeder {
        video,
        torrent: torrent.to_str().unwrap().to_owned(),
        engine,
        _folder: folder,
    }
}

fn film(seeder: &Seeder, cache: &Path) -> TorrentFilm {
    let peers = [seeder.engine.listen_addr().unwrap()];
    let limits = Limits::default();
    TorrentFilm::open(&seeder.torrent, &peers, cache, 0, limits, &Cancel::new()).unwrap()
}

/// The ticket as the viewer would paste it.
fn pasted(server: &Server) -> Ticket {
    server.ticket().to_string().parse().unwrap()
}

/// The beginning, the end, back near the beginning, a little ahead of it.
fn check(film: &dyn Film, video: &[u8]) {
    assert_eq!(film.name(), "film.mkv");
    assert_eq!(film.size(), SIZE as u64);
    let mut cursor = film.open(true).unwrap();
    let mut side = film.open(false).unwrap();
    for (at, len) in [
        (0, 3 << 20),
        (SIZE - 1000, 1000),
        (5 << 20, 100_000),
        ((5 << 20) + 400_000, 100_000),
        ((5 << 20) + 100_000, 100_000),
    ] {
        let mut read = vec![0; len];
        cursor.seek(SeekFrom::Start(at as u64)).unwrap();
        cursor.read_exact(&mut read).unwrap();
        assert!(read == video[at..at + len], "wrong bytes at {at}");
        assert_eq!(cursor.stream_position().unwrap(), (at + len) as u64);
    }
    // A second reader has a place of its own.
    let mut head = [0; 64];
    side.read_exact(&mut head).unwrap();
    assert_eq!(head, video[..64]);
    cursor.seek(SeekFrom::End(0)).unwrap();
    assert_eq!(cursor.read(&mut head).unwrap(), 0);
}

#[test]
fn a_film_reads_the_same_here_and_through_the_computer() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let film = Arc::new(film(&seeder, cache.path()));
    check(&*film, &seeder.video);

    let server = serve(film, Reach::Nearby).unwrap();
    let remote = RemoteFilm::open(pasted(&server), &Cancel::new()).unwrap();
    check(&remote, &seeder.video);
    let figures = remote.figures(false);
    // The computer's own figures: at least what was read here has come.
    assert!(figures.verified > 3 << 20, "{figures:?}");
    assert_eq!(figures.size, SIZE as u64);
    assert!(figures.link.unwrap().starts_with("Direct"));

    // Every reader above is closed, and the computer notices.
    let until = Instant::now() + Duration::from_secs(5);
    while server.readers() > 0 {
        assert!(Instant::now() < until, "a closed reader still reads");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_wrong_code_reads_nothing() {
    let seeder = seeder();
    let caches = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [one, two] = caches
        .each_ref()
        .map(|cache| serve(Arc::new(film(&seeder, cache.path())), Reach::Nearby).unwrap());
    // One server's address with the other's secret.
    let mixed = one.ticket().with_secret_of(two.ticket());
    let error = RemoteFilm::open(mixed, &Cancel::new()).err().unwrap();
    assert!(error.to_string().contains("refused"), "{error:#}");
}

/// A read that waits for a piece nobody has ends when it is nudged, and
/// the reader still works. A stop ends every read after it too.
#[test]
fn a_read_from_the_computer_can_be_ended() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let film = Arc::new(film(&seeder, cache.path()));
    let mut head = vec![0; 1 << 20];
    film.open(true).unwrap().read_exact(&mut head).unwrap();
    // The seeder goes, with the film's end.
    let Seeder { engine, video, .. } = seeder;
    drop(engine);
    std::thread::sleep(Duration::from_millis(300));
    let server = serve(film, Reach::Nearby).unwrap();
    let remote = RemoteFilm::open(pasted(&server), &Cancel::new()).unwrap();
    let mut cursor = remote.open(true).unwrap();
    let halt = cursor.halt();
    let end = |by: fn(&torflix_companion::Halt), mut cursor: Box<dyn torflix_companion::Cursor>| {
        let halt = cursor.halt();
        let waiting = std::thread::spawn(move || {
            // The end has not come: the seeder left first.
            let read = cursor
                .seek(SeekFrom::End(-10))
                .and_then(|_| cursor.read(&mut [0; 10]));
            (read.is_err(), cursor)
        });
        std::thread::sleep(Duration::from_millis(500));
        assert!(!waiting.is_finished(), "it did not wait");
        by(&halt);
        let (failed, cursor) = waiting.join().unwrap();
        assert!(failed);
        cursor
    };
    cursor = end(torflix_companion::Halt::nudge, cursor);
    cursor.seek(SeekFrom::Start(0)).unwrap();
    let mut read = vec![0; head.len()];
    cursor.read_exact(&mut read).unwrap();
    assert!(read == video[..head.len()]);
    cursor = end(torflix_companion::Halt::stop, cursor);
    cursor.seek(SeekFrom::Start(0)).unwrap();
    assert!(cursor.read(&mut read).is_err());
    drop(halt);
}

/// The phone slept, or changed networks: the read goes on by itself.
#[test]
fn a_lost_connection_is_made_again() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let server = serve(Arc::new(film(&seeder, cache.path())), Reach::Nearby).unwrap();
    let remote = RemoteFilm::open(pasted(&server), &Cancel::new()).unwrap();
    let mut cursor = remote.open(true).unwrap();
    let mut read = vec![0; 1 << 20];
    cursor.read_exact(&mut read).unwrap();
    remote.lose_connection();
    cursor.read_exact(&mut read).unwrap();
    assert!(read == seeder.video[1 << 20..2 << 20]);
}

/// The computer is gone for good: the read fails in a bearable time and
/// says why, although the figures are asked for all the while.
#[test]
fn a_computer_that_is_gone_ends_the_read() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let server = serve(Arc::new(film(&seeder, cache.path())), Reach::Nearby).unwrap();
    let remote = Arc::new(RemoteFilm::open(pasted(&server), &Cancel::new()).unwrap());
    let mut cursor = remote.open(true).unwrap();
    let mut read = vec![0; 1 << 20];
    cursor.read_exact(&mut read).unwrap();
    drop(server);
    let asking = Arc::downgrade(&remote);
    std::thread::spawn(move || {
        while let Some(remote) = asking.upgrade() {
            remote.figures(true);
            drop(remote);
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    let started = Instant::now();
    let error = loop {
        // What had arrived before may still be read.
        if let Err(error) = cursor.read(&mut read) {
            break error;
        }
    };
    let took = started.elapsed();
    assert!(error.to_string().contains("cannot be reached"), "{error}");
    assert!(took < Duration::from_secs(25), "{took:?}");
    // A player that asks again does not wait as long each time.
    let started = Instant::now();
    assert!(cursor.read(&mut read).is_err());
    let took = started.elapsed();
    assert!(took < Duration::from_secs(12), "{took:?}");
}
