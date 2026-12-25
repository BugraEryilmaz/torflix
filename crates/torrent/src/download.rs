//! Offline downloads. One file of a torrent is fetched whole into a folder
//! that belongs to that download alone, outside the disposable media cache.
//! The torrent's files are laid out there as librqbit lays them out in a
//! cache entry, so pieces that already verify in the cache can be copied
//! over first, and a download stopped by its [`Cancel`] or by a restart
//! resumes from what verifies. Completion means every byte of the file was
//! read through the same verified stream that playback uses. Swarm torrents
//! select the file so librqbit fetches all of it; web seeded torrents fetch
//! ahead of the sequential read and store whole pieces. [`verify_file`]
//! checks a finished file against the metainfo without a session.
use std::collections::VecDeque;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use librqbit::AddTorrent;
use librqbit::api::TorrentIdOrHash;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::webseed::{Layout, Tree};
use crate::{Cancel, Cancelled, Engine, Opened, Source, Transfer, file_of, parse, sustained};

/// How often a download reports its progress.
const PROGRESS: Duration = Duration::from_millis(500);

/// Progress of a download, reported about twice a second.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Downloaded {
    /// Contiguous verified bytes of the file from its start (what a
    /// sequential read has passed). It starts at the `resume_from` offset.
    pub verified: u64,
    pub size: u64,
    /// Bytes per second received over the last ~10 s.
    pub rate: f64,
    /// Connected peers for a swarm torrent, None for a web seed.
    pub peers: Option<usize>,
    /// One line for the downloads page: source, progress, rate, peers or
    /// web seed host, and why it waits or stalls.
    pub status: String,
}

/// The result of checking a completed file against the metainfo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verification {
    /// Pieces that hold bytes of the file.
    pub pieces: u32,
    /// Pieces that failed their hash, in order.
    pub failed: Vec<u32>,
}

impl Verification {
    pub fn ok(&self) -> bool {
        self.failed.is_empty()
    }
}

impl Engine {
    /// Download file `index` of `metainfo` into `partial`, a folder owned by
    /// this one download. Data that is already there and verifies against
    /// the piece hashes is reused, so calling this again after a cancel or a
    /// restart resumes. `resume_from` is a byte offset known to be verified
    /// from an earlier run (0 if unknown); reading starts there. Returns the
    /// path of the completed file inside `partial`, as [`file_path_in`]
    /// gives it, once every byte of the file has been read through the
    /// verified stream. Cancelling `cancel` returns [`Cancelled`] within
    /// about a second, also while a read waits for peers.
    ///
    /// The torrent's files keep their paths below `partial`. A swarm
    /// torrent creates every file of the torrent there, empty apart from
    /// the parts of boundary pieces, and a web seed writes those parts too.
    /// As with [`Engine::open_file`], a torrent with web seeds is read from
    /// them when no peer is named. The torrent leaves the session when this
    /// returns, so do not stream the same torrent from this engine meanwhile.
    #[allow(clippy::too_many_arguments)]
    pub fn download_file(
        &self,
        metainfo: &[u8],
        index: usize,
        peers: Vec<SocketAddr>,
        partial: &Path,
        resume_from: u64,
        cancel: &Cancel,
        mut progress: impl FnMut(&Downloaded),
    ) -> anyhow::Result<PathBuf> {
        let path = file_path_in(partial, metainfo, index)?;
        self.runtime().block_on(async {
            let listing = self
                .list(AddTorrent::from_bytes(metainfo.to_vec()), &[], cancel)
                .await?;
            let file = file_of(&listing, index)?;
            std::fs::create_dir_all(partial)
                .with_context(|| format!("cannot create {}", partial.display()))?;
            let opened = self
                .open_in(&listing, index, peers, partial, true, None, cancel)
                .await;
            let web = matches!(&opened, Ok(o) if matches!(o.source, Source::Web { .. }));
            let result = match opened {
                Ok(opened) => fetch(opened, file.size, resume_from, cancel, &mut progress).await,
                Err(e) => Err(e),
            };
            if !web {
                // Close its files, and let a later call add it afresh. It may
                // not have been added if the open failed or was cancelled.
                let _ = self
                    .session
                    .delete(TorrentIdOrHash::Hash(listing.info_hash), false)
                    .await;
            }
            result
        })?;
        Ok(path)
    }
}

/// Read the stream from `resume_from` to its end, reporting progress. A
/// swarm torrent then waits until librqbit has verified the whole file, in
/// case data before `resume_from` is missing.
async fn fetch(
    opened: Opened,
    size: u64,
    resume_from: u64,
    cancel: &Cancel,
    progress: &mut impl FnMut(&Downloaded),
) -> anyhow::Result<()> {
    let Opened { source, reader, .. } = opened;
    let mut stream = reader.stream;
    let mut position = resume_from.min(size);
    stream.seek(SeekFrom::Start(position)).await?;
    let mut buf = vec![0; 1 << 20];
    let mut ticks = tokio::time::interval(PROGRESS);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut history = VecDeque::new();
    let mut last_data = Instant::now();
    let mut report = |position: u64, done: bool, last_data: Instant| {
        let (name, host, received, peers) = match &source {
            Source::Swarm { handle, .. } => {
                let (peers, fetched) = handle.stats().live.as_ref().map_or((0, 0), |live| {
                    (live.snapshot.peer_stats.live, live.snapshot.fetched_bytes)
                });
                ("Torrent", None, fetched, Some(peers as usize))
            }
            Source::Web { seed, .. } => ("Web seed", Some(seed.host()), seed.received(), None),
        };
        let now = Instant::now();
        let mbit = sustained(&mut history, now, received);
        let transfer = Transfer {
            source: name,
            host,
            verified: position,
            size,
            rate: mbit,
            received,
            peers,
            waiting: (!done).then(|| now - last_data),
            cache: String::new(),
            starving: true,
        };
        progress(&Downloaded {
            verified: position,
            size,
            rate: mbit * 1e6 / 8.,
            peers,
            status: transfer.describe(),
        });
    };
    loop {
        tokio::select! {
            biased;
            _ = cancel.0.cancelled() => return Err(Cancelled.into()),
            _ = ticks.tick() => report(position, false, last_data),
            read = stream.read(&mut buf), if position < size => {
                let read = read?;
                if read == 0 {
                    bail!("the file ended after {position} of {size} bytes");
                }
                position += read as u64;
                last_data = Instant::now();
            }
            completed = completed(&source), if position >= size => {
                completed?;
                break;
            }
        }
    }
    report(size, true, last_data);
    Ok(())
}

/// Resolves once every piece of the file is verified. A web seed's pieces
/// were all verified as they were read.
async fn completed(source: &Source) -> anyhow::Result<()> {
    match source {
        Source::Swarm { handle, .. } => handle.wait_until_completed().await,
        Source::Web { .. } => Ok(()),
    }
}

/// Where [`Engine::download_file`] and [`promote`] put file `index` inside
/// `folder`: the file's path in the torrent, below the torrent's name only
/// for a single-file torrent, as librqbit does.
pub fn file_path_in(folder: &Path, metainfo: &[u8], index: usize) -> anyhow::Result<PathBuf> {
    Ok(parse(metainfo)?.path_in(folder, index)?)
}

/// Copy pieces of file `index` that already verify in a cache entry folder
/// (`cache_entry`, the `<cache>/<info hash>` folder librqbit or a web seed
/// wrote) into `partial`, at the layout [`Engine::download_file`] uses, so
/// the download need not fetch them. Only whole pieces that pass their hash
/// are copied, including the parts of neighbouring files that a boundary
/// piece spans. A playback cache holds those parts for swarm torrents but
/// not for web seeded ones, so boundary pieces of the latter stay behind.
/// Never modifies the cache. Returns bytes of the file promoted. Needs no
/// engine and no network.
pub fn promote(
    cache_entry: &Path,
    partial: &Path,
    metainfo: &[u8],
    index: usize,
) -> anyhow::Result<u64> {
    let layout = parse(metainfo)?;
    layout.path_in(partial, index)?;
    let mut cache = Tree::new(cache_entry, false);
    let mut out = Tree::new(partial, true);
    let mut promoted = 0;
    for piece in layout.file_pieces(index) {
        let Some(data) = cache.read_piece(&layout, piece)? else {
            continue;
        };
        if !matches_hash(&layout, piece, &data) {
            continue;
        }
        out.write_piece(&layout, piece, &data, None)
            .with_context(|| format!("cannot write into {}", partial.display()))?;
        promoted += overlap(&layout, piece, index);
    }
    Ok(promoted)
}

/// Hash every piece that intersects file `index`, reading the file inside
/// `folder` and, for boundary pieces, the neighbouring files' bytes from
/// `folder` too, at the layout [`Engine::download_file`] writes. A boundary
/// piece whose neighbour data is missing counts as failed, and so does the
/// last piece of a file of the wrong length. Fails if the file itself is
/// missing. Needs no engine and no network.
pub fn verify_file(folder: &Path, metainfo: &[u8], index: usize) -> anyhow::Result<Verification> {
    let layout = parse(metainfo)?;
    let path = layout.path_in(folder, index)?;
    let len = std::fs::metadata(&path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    let mut tree = Tree::new(folder, false);
    let pieces = layout.file_pieces(index);
    let mut failed = Vec::new();
    for piece in pieces.clone() {
        let intact = tree
            .read_piece(&layout, piece)?
            .is_some_and(|data| matches_hash(&layout, piece, &data));
        let overlong = piece + 1 == pieces.end && len != layout.files[index].len;
        if !intact || overlong {
            failed.push(piece);
        }
    }
    Ok(Verification {
        pieces: pieces.len() as u32,
        failed,
    })
}

/// The torrent's piece length in bytes.
pub fn piece_length(metainfo: &[u8]) -> anyhow::Result<u64> {
    Ok(parse(metainfo)?.piece_length)
}

/// For each of `ranges` of file `index` (byte offsets in the file), how
/// many of its bytes a cache entry folder holds in pieces that passed their
/// hash. This is what a prepared episode can rely on: pieces the cache lost,
/// never finished or holds corrupt do not count, and neither does a
/// boundary piece whose neighbouring file's part is missing.
///
/// The engine that had the entry open last left a record of the pieces it
/// checked, which is taken at its word, as the next engine takes it: hashing
/// a whole episode again takes many seconds. Without a record every piece is
/// hashed. Never modifies the cache. Needs no engine and no network.
pub fn cached_bytes(
    cache_entry: &Path,
    metainfo: &[u8],
    index: usize,
    ranges: &[(u64, u64)],
) -> anyhow::Result<Vec<u64>> {
    let layout = parse(metainfo)?;
    let path = layout.path_in(cache_entry, index)?;
    if !path.is_file() {
        return Ok(vec![0; ranges.len()]);
    }
    if let Some(have) = crate::recorded(cache_entry) {
        return bytes_in(&layout, index, ranges, |piece| {
            Ok(crate::has_bit(&have, piece))
        });
    }
    let mut tree = Tree::new(cache_entry, false);
    let mut checked: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    bytes_in(&layout, index, ranges, |piece| {
        if let Some(intact) = checked.get(&piece) {
            return Ok(*intact);
        }
        let intact = tree
            .read_piece(&layout, piece)?
            .is_some_and(|data| matches_hash(&layout, piece, &data));
        checked.insert(piece, intact);
        Ok(intact)
    })
}

/// How many bytes of each of `ranges` of file `index` are in the pieces that
/// `has` says are here.
pub(crate) fn bytes_in(
    layout: &Layout,
    index: usize,
    ranges: &[(u64, u64)],
    mut has: impl FnMut(u32) -> anyhow::Result<bool>,
) -> anyhow::Result<Vec<u64>> {
    let file = &layout.files[index];
    let mut counts = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        let (start, end) = (start.min(file.len), end.min(file.len));
        let mut count = 0;
        if start < end {
            let (a, b) = (file.offset + start, file.offset + end);
            for piece in layout.pieces_of(index, start, end) {
                if has(piece)? {
                    let (p, q) = layout.piece_range(piece);
                    count += q.min(b).saturating_sub(p.max(a));
                }
            }
        }
        counts.push(count);
    }
    Ok(counts)
}

pub(crate) fn matches_hash(layout: &Layout, piece: u32, data: &[u8]) -> bool {
    sha1_smol::Sha1::from(data).digest().bytes() == layout.hashes[piece as usize]
}

/// Bytes of file `index` in `piece`.
fn overlap(layout: &Layout, piece: u32, index: usize) -> u64 {
    let (start, end) = layout.piece_range(piece);
    let f = &layout.files[index];
    end.min(f.offset + f.len)
        .saturating_sub(start.max(f.offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{fixture, web_server, web_torrent};
    use crate::{Cache, Stream};
    use std::io::Read;
    use std::net::Ipv4Addr;
    use std::num::NonZeroU32;

    /// A local seeder for a 6 MiB file, which librqbit cuts into 2 MiB
    /// pieces. `upload_bps` throttles it.
    fn seeder(upload_bps: Option<u32>) -> (tempfile::TempDir, Engine, Vec<u8>, Vec<u8>) {
        let source = tempfile::tempdir().unwrap();
        let (path, bytes) = fixture(source.path(), 6 << 20);
        let seeder = Engine::new(
            source.path(),
            Some((Ipv4Addr::LOCALHOST, 0).into()),
            upload_bps.and_then(NonZeroU32::new),
        )
        .unwrap();
        let metainfo = seeder.seed(&path).unwrap();
        (source, seeder, metainfo, bytes)
    }

    #[test]
    fn downloads_a_whole_file_from_a_local_peer() {
        let (_source, seeder, metainfo, bytes) = seeder(None);
        let peer = seeder.listen_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let partial = dir.path().join(".torflix-partial").join("1");
        let mut last = Downloaded::default();
        let path = leecher
            .download_file(&metainfo, 0, vec![peer], &partial, 0, &Cancel::new(), |d| {
                last = d.clone()
            })
            .unwrap();
        assert_eq!(path, partial.join("clip.mkv"));
        assert_eq!(path, file_path_in(&partial, &metainfo, 0).unwrap());
        assert!(std::fs::read(&path).unwrap() == bytes);
        assert_eq!(
            (last.verified, last.size),
            (bytes.len() as u64, bytes.len() as u64)
        );
        // librqbit drops a seeder once both sides are complete.
        assert!(last.peers.is_some());
        assert!(
            last.status.starts_with("Torrent   6.3 of 6.3 MB verified"),
            "{}",
            last.status
        );
        let verification = verify_file(&partial, &metainfo, 0).unwrap();
        assert_eq!(
            verification,
            Verification {
                pieces: 3,
                failed: vec![]
            }
        );
        assert!(verification.ok());

        // One flipped byte in the middle piece.
        let mut corrupt = bytes.clone();
        corrupt[3 << 20] ^= 1;
        std::fs::write(&path, &corrupt).unwrap();
        assert_eq!(verify_file(&partial, &metainfo, 0).unwrap().failed, [1]);
        // A missing file is an error, not a failed piece.
        std::fs::remove_file(&path).unwrap();
        assert!(verify_file(&partial, &metainfo, 0).is_err());
    }

    #[test]
    fn a_cancelled_download_resumes_from_its_verified_offset() {
        // About 3 s for the whole file.
        let (_source, seeder, metainfo, bytes) = seeder(Some(2_000_000));
        let peer = seeder.listen_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let partial = dir.path().join("partial");
        let cancel = Cancel::new();
        let mut reached = 0;
        let started = Instant::now();
        let error = leecher
            .download_file(&metainfo, 0, vec![peer], &partial, 0, &cancel, |d| {
                if d.verified > 0 && d.verified < d.size && !cancel.is_cancelled() {
                    reached = d.verified;
                    cancel.cancel();
                }
            })
            .unwrap_err();
        assert!(error.is::<Cancelled>(), "{error}");
        assert!(reached > 0 && reached < bytes.len() as u64, "{reached}");
        assert!(started.elapsed() < Duration::from_secs(10));

        // The same engine, as after a pause. Reading starts where it stopped.
        let mut first = None;
        let path = leecher
            .download_file(
                &metainfo,
                0,
                vec![peer],
                &partial,
                reached,
                &Cancel::new(),
                |d| {
                    first.get_or_insert(d.verified);
                },
            )
            .unwrap();
        assert_eq!(first, Some(reached));
        assert!(std::fs::read(&path).unwrap() == bytes);
        assert!(verify_file(&partial, &metainfo, 0).unwrap().ok());

        // After a restart, an offset beyond the data still completes: the
        // swarm fetches what is missing before it reports completion.
        drop(leecher);
        std::fs::write(&path, vec![0; 1 << 20]).unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let size = bytes.len() as u64;
        let path = leecher
            .download_file(
                &metainfo,
                0,
                vec![peer],
                &partial,
                size,
                &Cancel::new(),
                |_| {},
            )
            .unwrap();
        assert!(std::fs::read(&path).unwrap() == bytes);
    }

    #[test]
    fn cancel_releases_a_download_waiting_for_peers() {
        let (_source, seeder, metainfo, _) = seeder(None);
        drop(seeder);
        let dir = tempfile::tempdir().unwrap();
        let leecher = Engine::new(dir.path(), None, None).unwrap();
        let partial = dir.path().join("partial");
        let cancel = Cancel::new();
        let later = cancel.clone();
        let cancelled = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            later.cancel();
            Instant::now()
        });
        let mut status = String::new();
        let error = leecher
            .download_file(&metainfo, 0, vec![], &partial, 0, &cancel, |d| {
                status = d.status.clone()
            })
            .unwrap_err();
        let elapsed = cancelled.join().unwrap().elapsed();
        assert!(error.is::<Cancelled>(), "{error}");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
        assert!(status.ends_with("Looking for peers"), "{status}");
    }

    /// A web seeded pack whose video's first piece also holds the end of a
    /// subtitle and a padding file. Returns the seed's request log, the
    /// metainfo and the video.
    fn web_pack(dir: &Path) -> (crate::tests::Requests, Vec<u8>, Vec<u8>) {
        let piece = 256 << 10;
        let subtitle: Vec<u8> = (0..100_000).map(|i| (i % 97) as u8).collect();
        let video: Vec<u8> = (0..(3 << 20) + 123).map(|i| (i * 13 % 251) as u8).collect();
        let (seed, requests) = web_server(
            vec![
                ("pack/a.srt".into(), subtitle.clone()),
                ("pack/Season%201/clip.mkv".into(), video.clone()),
            ],
            false,
        );
        let torrent = web_torrent(
            dir,
            &seed,
            &[
                ("a.srt", subtitle.len(), Some(&subtitle)),
                (".pad/1000", 1000, None),
                ("Season 1/clip.mkv", video.len(), Some(&video)),
            ],
            piece,
        );
        (requests, std::fs::read(torrent).unwrap(), video)
    }

    #[test]
    fn downloads_a_whole_file_from_a_web_seed_with_its_boundary_pieces() {
        let source = tempfile::tempdir().unwrap();
        let (requests, metainfo, video) = web_pack(source.path());
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let partial = dir.path().join("partial");
        let mut last = Downloaded::default();
        let path = engine
            .download_file(&metainfo, 2, vec![], &partial, 0, &Cancel::new(), |d| {
                last = d.clone()
            })
            .unwrap();
        assert_eq!(path, partial.join("Season 1").join("clip.mkv"));
        assert!(std::fs::read(&path).unwrap() == video);
        assert_eq!(last.peers, None);
        assert!(last.status.contains("127.0.0.1"), "{}", last.status);
        // The first piece's subtitle part is kept, so the piece verifies.
        assert!(partial.join("a.srt").is_file());
        assert_eq!(
            verify_file(&partial, &metainfo, 2).unwrap(),
            Verification {
                pieces: 13,
                failed: vec![]
            }
        );
        // Downloading again finds every piece, boundary included, on disk.
        let before = requests.lock().unwrap().len();
        engine
            .download_file(&metainfo, 2, vec![], &partial, 0, &Cancel::new(), |_| {})
            .unwrap();
        assert_eq!(requests.lock().unwrap().len(), before);
    }

    #[test]
    fn promotes_only_verified_pieces_from_the_cache() {
        let source = tempfile::tempdir().unwrap();
        let (requests, metainfo, video) = web_pack(source.path());
        let piece = 256 << 10;
        // Play the whole video into the cache.
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(&dir.path().join("cache"), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let stream: Stream = engine
            .open_file(&metainfo, 2, vec![], &cache, &Cancel::new())
            .unwrap();
        let entry = stream.folder().to_owned();
        let mut all = Vec::new();
        stream.into_reader().read_to_end(&mut all).unwrap();
        assert!(all == video);
        drop(engine);
        let cached = entry.join("Season 1").join("clip.mkv");
        let snapshot = std::fs::read(&cached).unwrap();

        // Playback kept only the video's part of the first piece, so that
        // piece cannot verify and stays behind.
        let first_part = piece - 101_000;
        let partial = dir.path().join("partial");
        let promoted = promote(&entry, &partial, &metainfo, 2).unwrap();
        assert_eq!(promoted, video.len() as u64 - first_part);
        assert_eq!(verify_file(&partial, &metainfo, 2).unwrap().failed, [0]);
        assert!(
            std::fs::read(&cached).unwrap() == snapshot,
            "the cache is untouched"
        );

        // A corrupt piece in the cache is not promoted.
        let mut corrupt = snapshot.clone();
        corrupt[5 * piece as usize - 101_000 + 7] ^= 1;
        std::fs::write(&cached, &corrupt).unwrap();
        let other = dir.path().join("other");
        let promoted = promote(&entry, &other, &metainfo, 2).unwrap();
        assert_eq!(promoted, video.len() as u64 - first_part - piece);
        assert_eq!(verify_file(&other, &metainfo, 2).unwrap().failed, [0, 5]);

        // The download fetches only the first piece: the subtitle's end and
        // the video's start.
        let before = requests.lock().unwrap().len();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        engine
            .download_file(&metainfo, 2, vec![], &partial, 0, &Cancel::new(), |_| {})
            .unwrap();
        assert_eq!(requests.lock().unwrap().len(), before + 2);
        assert!(verify_file(&partial, &metainfo, 2).unwrap().ok());
    }

    #[test]
    fn counts_verified_cached_bytes_of_ranges() {
        let source = tempfile::tempdir().unwrap();
        let (_requests, metainfo, video) = web_pack(source.path());
        let piece: u64 = 256 << 10;
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(&dir.path().join("cache"), u64::MAX).unwrap();
        let engine = Engine::new(dir.path(), None, None).unwrap();
        let stream: Stream = engine
            .open_file(&metainfo, 2, vec![], &cache, &Cancel::new())
            .unwrap();
        let entry = stream.folder().to_owned();
        let mut all = Vec::new();
        stream.into_reader().read_to_end(&mut all).unwrap();
        drop(engine);
        assert_eq!(piece_length(&metainfo).unwrap(), piece);

        let len = video.len() as u64;
        let ranges = [(0, 1 << 20), (len - 300_000, len), (len, len + 5)];
        // The first piece holds the subtitle's end, which playback did not
        // keep, so it cannot verify.
        let first_part = piece - 101_000;
        let counts = cached_bytes(&entry, &metainfo, 2, &ranges).unwrap();
        assert_eq!(counts, [(1 << 20) - first_part, 300_000, 0]);

        let cached = entry.join("Season 1").join("clip.mkv");
        let mut corrupt = std::fs::read(&cached).unwrap();
        corrupt[2 * piece as usize - 101_000 + 7] ^= 1;
        std::fs::write(&cached, &corrupt).unwrap();
        let counts = cached_bytes(&entry, &metainfo, 2, &ranges[..1]).unwrap();
        assert_eq!(counts, [(1 << 20) - first_part - piece]);

        std::fs::remove_file(&cached).unwrap();
        assert_eq!(
            cached_bytes(&entry, &metainfo, 2, &ranges).unwrap(),
            [0, 0, 0],
            "an evicted entry holds nothing"
        );
    }

    #[test]
    fn verification_needs_the_neighbouring_bytes_of_boundary_pieces() {
        let a: Vec<u8> = (0..1000).map(|i| (i % 13) as u8).collect();
        let b: Vec<u8> = (0..5000).map(|i| (i % 17) as u8).collect();
        let dir = tempfile::tempdir().unwrap();
        let torrent = web_torrent(
            dir.path(),
            "http://127.0.0.1:9/",
            &[("a.bin", a.len(), Some(&a)), ("b.bin", b.len(), Some(&b))],
            1024,
        );
        let metainfo = std::fs::read(torrent).unwrap();
        let folder = dir.path().join("data");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(
            file_path_in(&folder, &metainfo, 1).unwrap(),
            folder.join("b.bin")
        );
        assert!(file_path_in(&folder, &metainfo, 2).is_err());
        std::fs::write(folder.join("a.bin"), &a).unwrap();
        std::fs::write(folder.join("b.bin"), &b).unwrap();
        // b.bin spans bytes 1000 to 6000, pieces 0 to 5.
        let verify = || verify_file(&folder, &metainfo, 1).unwrap();
        assert_eq!(
            verify(),
            Verification {
                pieces: 6,
                failed: vec![]
            }
        );
        let mut corrupt = b.clone();
        corrupt[3000] ^= 1;
        std::fs::write(folder.join("b.bin"), &corrupt).unwrap();
        assert_eq!(verify().failed, [3]);
        std::fs::write(folder.join("b.bin"), &b).unwrap();
        std::fs::remove_file(folder.join("a.bin")).unwrap();
        assert_eq!(verify().failed, [0]);
        std::fs::write(folder.join("a.bin"), &a).unwrap();
        std::fs::write(folder.join("b.bin"), &b[..4000]).unwrap();
        assert_eq!(verify().failed, [4, 5]);
        let mut long = b.clone();
        long.push(0);
        std::fs::write(folder.join("b.bin"), &long).unwrap();
        assert_eq!(verify().failed, [5]);
    }
}
