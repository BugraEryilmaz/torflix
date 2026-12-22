//! Streams that used to wait forever: a peer that chokes, a torrent that
//! fails, and a swarm whose peers were put off while nothing was asked of
//! them. Each peer here is a socket that speaks just enough of the protocol
//! to do what a well-behaved seeder on this machine never does.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::tests::fixture;
use super::*;

const PIECE: u32 = 1 << 20;

/// What a peer does with a connection, apart from sending what it is asked.
#[derive(Clone, Copy)]
enum Manner {
    /// Answers a few of the requests of its first connection, chokes, and
    /// unchokes half a second later. What it was asked for before that is
    /// dropped, as BEP 3 has it.
    ChokesOnce,
    /// Hangs up on this many connections before it stays.
    HangsUp(usize),
}

/// A seeder of `bytes` on the loopback interface.
struct Peer {
    addr: SocketAddr,
    /// Connections it has had.
    seen: Arc<AtomicUsize>,
    over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Peer {
    fn start(bytes: Vec<u8>, manner: Manner) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen, over) = (Arc::<AtomicUsize>::default(), Arc::<AtomicBool>::default());
        let thread = {
            let (seen, over) = (seen.clone(), over.clone());
            std::thread::spawn(move || {
                while !over.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let nth = seen.fetch_add(1, Ordering::AcqRel);
                            stream.set_nonblocking(false).unwrap();
                            // Ends when the other side hangs up.
                            let _ = serve(stream, &bytes, manner, nth, &over);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            })
        };
        Self {
            addr,
            seen,
            over,
            thread: Some(thread),
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
        let _ = self.thread.take().unwrap().join();
    }
}

fn message(id: u8, body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32 + 1).to_be_bytes().to_vec();
    out.push(id);
    out.extend_from_slice(body);
    out
}

/// The requests in the messages that have arrived, taken from `pending`.
fn requests(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    wait: Duration,
) -> std::io::Result<Vec<[u32; 3]>> {
    stream.set_read_timeout(Some(wait))?;
    let mut buf = [0; 16 << 10];
    match stream.read(&mut buf) {
        Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
        Ok(n) => pending.extend_from_slice(&buf[..n]),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
        Err(e) => return Err(e),
    }
    let mut asked = Vec::new();
    while let Some(len) = pending
        .first_chunk()
        .map(|l| u32::from_be_bytes(*l) as usize)
    {
        let Some(body) = pending.get(4..4 + len) else {
            break;
        };
        if let [6, request @ ..] = body {
            let field = |i: usize| u32::from_be_bytes(request[i * 4..][..4].try_into().unwrap());
            asked.push([field(0), field(1), field(2)]);
        }
        pending.drain(..4 + len);
    }
    Ok(asked)
}

fn serve(
    mut stream: TcpStream,
    bytes: &[u8],
    manner: Manner,
    nth: usize,
    over: &AtomicBool,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    // The protocol's name, eight reserved bytes, the torrent's hash and the
    // peer's own name.
    let mut hello = [0u8; 68];
    stream.read_exact(&mut hello)?;
    hello[20..28].fill(0);
    hello[48..].copy_from_slice(b"-TF0001-000000000000");
    stream.write_all(&hello)?;
    let pieces = bytes.len().div_ceil(PIECE as usize);
    let mut have = vec![0u8; pieces.div_ceil(8)];
    (0..pieces).for_each(|i| have[i / 8] |= 0x80 >> (i % 8));
    stream.write_all(&message(5, &have))?;
    if matches!(manner, Manner::HangsUp(times) if nth < times) {
        return Ok(());
    }
    stream.write_all(&message(1, &[]))?;
    let mut pending = Vec::new();
    let mut answered = 0;
    let mut choke = matches!(manner, Manner::ChokesOnce) && nth == 0;
    while !over.load(Ordering::Acquire) {
        for [piece, begin, len] in requests(&mut stream, &mut pending, Duration::from_millis(20))? {
            if choke && answered == 8 {
                break;
            }
            let from = piece as usize * PIECE as usize + begin as usize;
            let mut body = piece.to_be_bytes().to_vec();
            body.extend_from_slice(&begin.to_be_bytes());
            body.extend_from_slice(&bytes[from..from + len as usize]);
            stream.write_all(&message(7, &body))?;
            answered += 1;
        }
        if choke && answered == 8 {
            choke = false;
            stream.write_all(&message(0, &[]))?;
            let until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < until {
                requests(&mut stream, &mut pending, Duration::from_millis(20))?;
            }
            stream.write_all(&message(1, &[]))?;
        }
    }
    Ok(())
}

/// A file of four pieces, its metainfo, and a stream of it that has no peer
/// yet.
struct Leech {
    bytes: Vec<u8>,
    stream: Stream,
    /// Before the folders it writes to.
    _engine: Engine,
    _dirs: [tempfile::TempDir; 2],
}

fn leech(peers: impl FnOnce(&[u8]) -> Vec<SocketAddr>) -> Leech {
    let source = tempfile::tempdir().unwrap();
    let (path, bytes) = fixture(source.path(), 4 * PIECE as usize);
    let metainfo = Engine::new(source.path(), None, None)
        .unwrap()
        .seed_pieces(&path, Some(PIECE))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path(), u64::MAX).unwrap();
    let engine = Engine::new(dir.path(), None, None).unwrap();
    let stream = engine
        .open_file(&metainfo, 0, peers(&bytes), &cache, &Cancel::new())
        .unwrap();
    Leech {
        bytes,
        stream,
        _engine: engine,
        _dirs: [source, dir],
    }
}

/// Read the whole stream, giving up after `limit`. How long it took.
fn read_whole(stream: Stream, bytes: &[u8], limit: Duration) -> Duration {
    let interrupt = stream.interrupt();
    let mut reader = stream.into_reader();
    let (done, ended) = std::sync::mpsc::channel::<()>();
    let guard = std::thread::spawn(move || {
        if ended.recv_timeout(limit).is_err() {
            interrupt();
        }
    });
    let started = Instant::now();
    let mut all = vec![0; bytes.len()];
    let read = reader.read_exact(&mut all);
    let took = started.elapsed();
    let _ = done.send(());
    guard.join().unwrap();
    read.unwrap_or_else(|e| panic!("the file was still not read after {took:?}: {e}"));
    assert!(all == bytes);
    took
}

/// A peer that chokes drops what it was asked for. Once it unchokes, that is
/// asked for again: upstream librqbit asked for each chunk once, so the
/// piece stayed with the peer for good and its reader waited forever.
#[test]
fn a_peer_that_chokes_is_asked_again() {
    let mut peer = None;
    let leech = leech(|bytes| {
        let started = Peer::start(bytes.to_vec(), Manner::ChokesOnce);
        let addr = started.addr;
        peer = Some(started);
        vec![addr]
    });
    let took = read_whole(leech.stream, &leech.bytes, Duration::from_secs(20));
    assert!(took < Duration::from_secs(8), "it took {took:?}");
    assert_eq!(
        peer.unwrap().seen.load(Ordering::Acquire),
        1,
        "over the connection that choked"
    );
}

/// Peers that hung up are tried again soon while a reader waits. Upstream
/// puts each off for ten seconds, then for one to two minutes, then for six
/// and more. While a saved title plays from the disk its peers have nothing
/// to do and leave, so when the saved part ran out nobody was left.
#[test]
fn peers_that_left_are_tried_again_while_a_reader_waits() {
    let mut peer = None;
    let leech = leech(|bytes| {
        let started = Peer::start(bytes.to_vec(), Manner::HangsUp(2));
        let addr = started.addr;
        peer = Some(started);
        vec![addr]
    });
    let took = read_whole(leech.stream, &leech.bytes, Duration::from_secs(45));
    assert!(took < Duration::from_secs(40), "it took {took:?}");
    assert_eq!(peer.unwrap().seen.load(Ordering::Acquire), 3);
}

/// A torrent that cannot write what arrives stops, and its reader is told.
/// Upstream wakes a reader only when its piece arrives, so it waited forever
/// for a torrent that had ended.
#[cfg(windows)]
#[test]
fn a_reader_is_told_when_its_torrent_fails() {
    let leech = leech(|_| Vec::new());
    // Another program has the file locked: every write to it fails.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(leech.stream.folder().join("clip.mkv"))
        .unwrap();
    file.lock().unwrap();
    let Source::Swarm { handle, .. } = &leech.stream.source else {
        unreachable!()
    };
    let handle = handle.clone();
    let peer = Peer::start(leech.bytes.clone(), Manner::HangsUp(0));
    let interrupt = leech.stream.interrupt();
    let mut reader = leech.stream.into_reader();
    let read = std::thread::spawn(move || {
        let mut byte = [0];
        let read = reader.read(&mut byte);
        // Its engine is still there until the test ends.
        (read.map_err(|e| e.to_string()), reader)
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(handle.add_peer(peer.addr));
    let started = Instant::now();
    while !read.is_finished() && started.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(20));
    }
    interrupt();
    let (read, _reader) = read.join().unwrap();
    let why = read.expect_err("nothing could be written");
    assert!(why.contains("the torrent stopped"), "{why}");
    drop(file);
}
