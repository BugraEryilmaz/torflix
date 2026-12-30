//! A film goes from a seeder through this computer to the phone's side,
//! on the loopback interface and without a relay.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use torflix_companion::{
    FileFilm, Film, Host, Invite, Link, Options, Phone, Reach, RemoteFilm, Reply, Server,
    TorrentFilm, new_key,
};
use torflix_torrent::{Cache, Cancel, Cancelled, Engine};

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
    let peers = vec![seeder.engine.listen_addr().unwrap()];
    let engine = Arc::new(Engine::new(cache, None, None).unwrap());
    let cache = Cache::open(cache, 0).unwrap();
    let torrent = std::fs::read(&seeder.torrent).unwrap();
    TorrentFilm::open(engine, cache, torrent, 0, peers, &Cancel::new()).unwrap()
}

/// A computer with one film.
struct Home {
    film: Arc<dyn Film>,
    opened: AtomicUsize,
    phones: Mutex<Vec<Phone>>,
}

impl Host for Home {
    fn paired(&self, phone: Phone) {
        self.phones.lock().unwrap().push(phone);
    }

    /// Counts up to the number it is asked about, and does not end for zero.
    fn talk(&self, question: Vec<u8>, reply: Reply, cancel: &Cancel) -> Result<(), String> {
        match question[..] {
            [0] => {
                while !cancel.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                reply(vec![]);
                self.opened.store(1000, Ordering::Release);
                Ok(())
            }
            [to] => {
                for n in 1..=to {
                    assert!(reply(vec![n; 100_000]));
                }
                Ok(())
            }
            _ => Err("What is that?".into()),
        }
    }

    fn open(&self, what: Vec<u8>, _: &Cancel) -> Result<Arc<dyn Film>, String> {
        if what != b"the film" {
            return Err("No such film".into());
        }
        self.opened.fetch_add(1, Ordering::AcqRel);
        Ok(self.film.clone())
    }
}

fn home(film: impl Film + 'static) -> Arc<Home> {
    Arc::new(Home {
        film: Arc::new(film),
        opened: AtomicUsize::new(0),
        phones: Mutex::default(),
    })
}

fn options() -> Options {
    Options {
        key: new_key(),
        name: "The study".into(),
        reach: Reach::Nearby,
        port: 0,
        phones: Vec::new(),
    }
}

fn serve(home: &Arc<Home>) -> Server {
    Server::start(options(), home.clone()).unwrap()
}

/// The invitation as the viewer would paste it.
fn pair(server: &Server) -> Link {
    let invite: Invite = server.invite().to_string().parse().unwrap();
    Link::pair(&invite, &new_key(), " My phone ", &Cancel::new()).unwrap()
}

fn open(link: &Link) -> RemoteFilm {
    link.open(b"the film".to_vec(), &Cancel::new()).unwrap()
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
    let home = home(film(&seeder, cache.path()));
    check(&*home.film, &seeder.video);
    check(
        &FileFilm::open(&seeder._folder.path().join("film.mkv"), Vec::new()).unwrap(),
        &seeder.video,
    );

    let server = serve(&home);
    let link = pair(&server);
    let remote = open(&link);
    check(&remote, &seeder.video);
    let figures = remote.figures(false);
    // The computer's own figures: at least what was read here has come.
    assert!(figures.verified > 3 << 20, "{figures:?}");
    assert_eq!(figures.size, SIZE as u64);
    assert!(figures.link.unwrap().starts_with("Direct"));

    assert!(link.describe().unwrap().starts_with("Direct"));
    assert_eq!(server.films(), ["film.mkv"]);

    // Every reader above is closed, and nobody holds the film any more.
    drop(remote);
    let until = Instant::now() + Duration::from_secs(10);
    while !server.films().is_empty() {
        assert!(Instant::now() < until, "a film that ended is still open");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(Arc::strong_count(&home.film), 1);
}

struct Empty;

impl Film for Empty {
    fn name(&self) -> &str {
        "empty.mkv"
    }
    fn size(&self) -> u64 {
        0
    }
    fn open(&self, _: bool) -> anyhow::Result<Box<dyn torflix_companion::Cursor>> {
        anyhow::bail!("There is nothing in it")
    }
    fn figures(&self, _: bool) -> torflix_companion::Figures {
        torflix_companion::Figures::default()
    }
}

/// An invitation lets one phone in, once, and that phone stays welcome
/// until it is forgotten, whatever happens to the server.
#[test]
fn a_phone_pairs_once_and_stays_known() {
    let home = home(Empty);
    let mut again = options();
    let server = Server::start(
        Options {
            key: again.key,
            ..options()
        },
        home.clone(),
    )
    .unwrap();
    let (invite, key) = (server.invite(), new_key());
    let link = Link::pair(&invite, &key, " My phone ", &Cancel::new()).unwrap();
    let phone = home.phones.lock().unwrap()[0].clone();
    assert_eq!(phone.name, "My phone");
    assert_eq!(server.connected(), std::slice::from_ref(&phone.id));
    let computer = link.computer();
    assert_eq!(computer.name, "The study");

    // The code is used up, and a phone that never paired is not heard.
    let refused = |error: anyhow::Error| assert!(error.to_string().contains("pair again"));
    refused(
        Link::pair(&invite, &new_key(), "Another", &Cancel::new())
            .err()
            .unwrap(),
    );
    let stranger = Link::new(computer.clone(), &new_key()).unwrap();
    refused(stranger.hello(&Cancel::new()).unwrap_err());
    refused(
        stranger
            .open(b"the film".to_vec(), &Cancel::new())
            .err()
            .unwrap(),
    );
    // Neither is one whose code was taken back.
    let unused = server.invite();
    server.stop_inviting();
    refused(
        Link::pair(&unused, &new_key(), "Another", &Cancel::new())
            .err()
            .unwrap(),
    );
    assert_eq!(home.phones.lock().unwrap().len(), 1);

    // The computer was restarted, on the port it had.
    again.port = server.port();
    again.phones = vec![phone.id.clone()];
    assert_ne!(again.port, 0);
    drop((link, server));
    let server = Server::start(again, home.clone()).unwrap();
    let link = Link::new(computer, &key).unwrap();
    assert_eq!(link.hello(&Cancel::new()).unwrap().name, "The study");

    server.forget(&phone.id);
    refused(link.hello(&Cancel::new()).unwrap_err());
}

#[test]
fn the_app_says_what_it_likes() {
    let home = home(Empty);
    let server = serve(&home);
    let link = pair(&server);
    let mut heard = Vec::new();
    link.talk(vec![200], &Cancel::new(), &mut |part| {
        heard.push((part[0], part.len()))
    })
    .unwrap();
    let all: Vec<_> = (1..=200).map(|n| (n, 100_000)).collect();
    assert_eq!(heard, all);
    let error = link.talk(vec![], &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(error.to_string(), "What is that?");
    let error = link.open(vec![1], &Cancel::new()).err().unwrap();
    assert_eq!(error.to_string(), "No such film");

    // A question given up ends on the computer too.
    let cancel = Cancel::new();
    let giving_up = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        giving_up.cancel();
    });
    let error = link.talk(vec![0], &cancel, &mut |_| {}).unwrap_err();
    assert!(error.is::<Cancelled>());
    let until = Instant::now() + Duration::from_secs(5);
    while home.opened.load(Ordering::Acquire) != 1000 {
        assert!(Instant::now() < until, "nobody told the computer");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A read that waits for a piece nobody has ends when it is nudged, and
/// the reader still works. A stop ends every read after it too.
#[test]
fn a_read_from_the_computer_can_be_ended() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let home = home(film(&seeder, cache.path()));
    let mut head = vec![0; 1 << 20];
    home.film.open(true).unwrap().read_exact(&mut head).unwrap();
    // The seeder goes, with the film's end.
    let Seeder { engine, video, .. } = seeder;
    drop(engine);
    std::thread::sleep(Duration::from_millis(300));
    let server = serve(&home);
    let remote = open(&pair(&server));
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
    let server = serve(&home(film(&seeder, cache.path())));
    let link = pair(&server);
    let remote = open(&link);
    let mut cursor = remote.open(true).unwrap();
    let mut read = vec![0; 1 << 20];
    cursor.read_exact(&mut read).unwrap();
    link.lose_connection();
    cursor.read_exact(&mut read).unwrap();
    assert!(read == seeder.video[1 << 20..2 << 20]);
}

/// The computer was started anew while the phone played: it has the film
/// open under another number, and the read finds that out by itself.
#[test]
fn a_restarted_computer_opens_the_film_again() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let home = home(film(&seeder, cache.path()));
    let key = new_key();
    let first = Options { key, ..options() };
    let server = Server::start(first, home.clone()).unwrap();
    let remote = open(&pair(&server));
    let mut cursor = remote.open(true).unwrap();
    let mut read = vec![0; 1 << 20];
    cursor.read_exact(&mut read).unwrap();
    let port = server.port();
    drop(server);
    let phones = vec![home.phones.lock().unwrap()[0].id.clone()];
    let second = Options {
        key,
        port,
        phones,
        ..options()
    };
    let _server = Server::start(second, home.clone()).unwrap();
    cursor.seek(SeekFrom::Start(9 << 20)).unwrap();
    cursor.read_exact(&mut read).unwrap();
    assert!(read == seeder.video[9 << 20..10 << 20]);
    assert_eq!(home.opened.load(Ordering::Acquire), 2);
}

/// The computer is gone for good: the read fails in a bearable time and
/// says why, although the figures are asked for all the while.
#[test]
fn a_computer_that_is_gone_ends_the_read() {
    let seeder = seeder();
    let cache = tempfile::tempdir().unwrap();
    let server = serve(&home(film(&seeder, cache.path())));
    let remote = Arc::new(open(&pair(&server)));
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
