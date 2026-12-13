# Phase 0B torrent streaming probe

This is the first slice of the second experiment in the [roadmap](roadmap.md#0b-seekable-streaming-and-cache-control). The [playback probe](playback-probe.md) now plays a `.torrent` file or magnet link as well as a local file. A linked librqbit 9.1.0 session streams the largest MKV or MP4 in the torrent and fetches only the pieces the player is about to read. libmpv reads it through the same private `torflix://` stream callbacks, with no HTTP endpoint and no external player.

## How reads work

- The `torflix-torrent` crate wraps one librqbit session. It enables no DHT, trackers, local service discovery, UPnP, persistence or HTTP API, and it does not listen for peers. It connects only to the `--peer` addresses it is given. Since [stage 2](torrent-playback.md#peers-and-limits) the desktop app also has a public session with trackers and the DHT, used only after the viewer allows transfers.
- A synchronous reader turns libmpv's read and seek callbacks into librqbit stream calls. librqbit returns only bytes from hash-verified pieces. A read waits for a missing piece.
- No file is selected for download. librqbit still fetches the pieces in each open stream's read-ahead window, which runs 32 MiB from the read position. Nothing else is acquired, so a paused or idle stream stops transferring once its window is full. A seek moves the window, including to an index at the end of a file.
- librqbit drops a peer after 10 s without a message but sends keep-alives only every 120 s, and ignores a shorter keep-alive setting for torrents. A stream with a full window is idle, so the probe waits 150 s before dropping a silent peer.
- libmpv's cancel callback sets a flag and cancels a token. That releases a read blocked on a missing piece and fails every later read and seek. Stopping or quitting therefore cannot hang on a stalled swarm. Reads have no timeout yet. A missing piece waits until peers return or the viewer quits.
- The controls show verified bytes of the file, transfer rate, peer count, cache use against its target and mpv's buffering state.

## Cache limit

Each torrent gets its own cache folder named after its info hash. The playing torrent's folder may grow past the target until playback stops. The controls show that as active overage. When the cache opens and after the engine stops, inactive folders are trimmed: the most recently used ones that fit the target stay and the rest are deleted whole. The playing folder is never deleted or counted. Only one Torflix process is expected to use a cache at a time. Only folders with a Torflix entry marker are managed, so other files in the cache folder are never counted or deleted. A folder that cannot be measured or deleted, for example because another program holds a file open, is reported and skipped. Its marker is deleted last, so a later trim tries again.

Usage is the disk space allocated to the sparse cache files, not their length. NTFS counts written data only once it reaches the disk. While a file is open that can be far less than it holds, and seconds after it closes it can still be short. The controls therefore count the playing torrent by its verified bytes, and a trim flushes each inactive file before measuring it. After a crash librqbit re-verifies the pieces it finds when the torrent opens again. Partly written pieces fail that check and are fetched again.

## Run a controlled swarm

Build as in the [playback probe](playback-probe.md#build-and-run) and generate the patterns. The seeder writes `<file>.torrent` beside the media file, verifies it and seeds it on 127.0.0.1:6881. `--rate` throttles its upload in Mbit/s.

```powershell
./target/debug/torflix-seed.exe target/hdr-bars.mkv --rate 8
./target/debug/torflix-desktop.exe target/hdr-bars.mkv.torrent --peer 127.0.0.1:6881 --play --profile Probe --data-dir target/probe-data
```

Pieces go to the `media` folder of the [cache directory](desktop.md#where-data-lives), or `cache/media` under `--data-dir`, unless `--cache DIR` is given. `--cache-limit` overrides the target in MiB for one run. Otherwise it comes from Settings, 2 GiB by default. A later run reuses the verified pieces still there. Delete the folder to start cold, and once after upgrading from a build without the cache limit, whose torrent folders have no marker and are never cleaned up.

`torflix-read` opens a torrent through the same engine and cache without a window. It seeks to each `--at` fraction of the file and reads `--read` MiB there, then waits `--hold` seconds and trims the cache as the player does on exit. Cache and seek tests use it so they do not take over the desktop. Without `--peer` it reads from the torrent's HTTP web seeds, and `--trackers` tests the public swarm instead. The [provider probe](provider-probe.md#web-seed-support) has those runs.

```powershell
./target/debug/torflix-read.exe target/big.mkv.torrent --peer 127.0.0.1:6881 --cache-limit 256 --at 0 --at 0.5 --at 0.9 --read 8
```

For a tail index, remux without moving the index to the front:

```sh
ffmpeg -i target/hdr-bars.mkv -t 300 -map 0:v -map 0:a -c:v copy -c:a aac target/tail-index.mp4
```

## Evidence and limits

Tested on the Windows 11 reference system from the playback probe, with the 2 MiB pieces librqbit chooses for every torrent it creates. Times are from the player's half-second samples.

- **Startup.** With one peer throttled to 8 Mbit/s, the 155.6 MB HDR pattern showed its first frame 2.2 s after launch with one piece verified. HDR output stayed `DXGI PQ / BT.2020` throughout.
- **Tail index.** The 20.9 MB MP4 with its index in the last 246 KiB started after 6.3 s at 8 Mbit/s with 6.2 MB verified. Stream logs show piece 0, then the read seeking to the index and waiting for piece 9, before the rest of the file.
- **Seeking.** A 200 s jump past the downloaded data resumed playback in about 6 s at 8 Mbit/s. A 100 s jump back into missing data resumed in about 8 s. Pausing, seeking back 20 s while paused and quitting while paused worked on the MKV and the tail-index MP4. Both stayed paused and exited with code 0 in about 1 s.
- **Loss of peers and reconnect.** After the seeder was killed, playback continued for 8 s from mpv's buffer, then showed Buffering at 0 peers without errors. A new seeder on the same address was reconnected after about 33 s and playback resumed. The two dropped frames in that run were both at this resume.
- **Quit while blocked.** After a 300 s jump past the download with the seeder gone, Q exited with code 0 in 1.2 s. Two unit tests release a blocked read through the cancel callback and the torrent reader. Removing either cancellation makes its test fail.
- **Magnet.** A magnet link with only the info hash fetched its metadata from the named peer and played the tail-index MP4 after 1.2 s at full local rate.
- **Restart.** A second run with the same cache found 31.9 MB already verified and showed the first frame after 1.3 s instead of 2.2 s.
- **No server.** While streaming, the player process had no listening TCP socket and one established connection, to the seeder. librqbit always binds one UDP socket for tracker replies. Trackers are disabled, so nothing is sent from it. axum is compiled in as a fixed librqbit dependency, but nothing serves HTTP.
- Peak working set was 446 MB with 4K HDR decoding.
- **Cache limit.** `torflix-read` ran four steps against a 256 MiB target from unthrottled local peers. The 21 MB tail-index MP4 left a 10.4 MB entry after two reads. The 2 GB MKV, read at 21 points spread across the file, reached 331.4 MB verified and 69 MiB of active overage. Stopping took 1.1 s and trimmed the cache back to 9 MiB. The MKV's entry was deleted because it alone exceeded the target, and the MP4's entry was kept.
- **Crash mid-write.** The reader was killed 0.4 s after a read at 60% of the MKV, while pieces were still arriving at about 680 Mbit/s and 62.9 MB were verified. On restart, checking the existing pieces took 2.6 s and found 77.6 MB verified. Reads at 0, 30% and 60% returned at once from the cache. Further reads pushed the entry to 107 MiB of overage, and stopping trimmed back to 9 MiB again.

Findings for the engine decision:

- Selecting the file made librqbit fetch all of it in the background. With nothing selected it fetches only the read-ahead windows of open streams. From an unthrottled local peer, a 48 MiB fixture stopped at 24 of its 75 pieces: pieces 0 to 22 and the last one. A unit test checks that a stream fetches between 2 and 34 MiB of it and fails when the file is selected.
- The stream priority window is 32 MiB ahead of the read position. When a whole file fits inside it, pieces arrive in order, so a seek to the end waits behind earlier requests. With one 1 Mbit/s peer and 21 MB, the index piece had not arrived 16 s after the seek. At 8 Mbit/s it took 4 s.
- Reconnecting a returning peer took about 33 s, which comes from librqbit's retry backoff.
- In one 1 Mbit/s run the only peer dropped after 23 s and playback never started. With nothing selected the drop became routine: once the window was full, the peer went silent and was dropped after 10 s, and the next seek waited for the reconnect. The 150 s peer timeout fixes that, and a unit test checks that an idle peer is still connected after 12 s.
- A wider request window per peer, which librqbit limits to 128 chunks, may shorten seeks. It is not measured yet.

Closing the window while the torrent is still opening does nothing until metadata resolves, which can take up to 60 s, and until the cached pieces are checked. Quit is only cancellable once playback has started.

Still open for 0B: a season pack with shared boundary pieces, a corrupt piece, measurements beyond one peer, a cache limit test with the player and a throttled peer, prefetch that halts, a configurable read-ahead window, a read timeout that reports a recoverable error, and macOS runs. The player changes type-check for macOS, but nothing in this slice was built or run on a Mac.
