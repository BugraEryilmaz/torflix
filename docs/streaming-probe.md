# Phase 0B torrent streaming probe

This is the first slice of the second experiment in the [roadmap](roadmap.md#0b-seekable-streaming-and-cache-control). The [playback probe](playback-probe.md) now plays a `.torrent` file or magnet link as well as a local file. A linked librqbit 9.1.0 session downloads only the largest MKV or MP4 in the torrent. libmpv reads it through the same private `torflix://` stream callbacks, with no HTTP endpoint and no external player.

## How reads work

- The `torflix-torrent` crate wraps one librqbit session. It enables no DHT, trackers, local service discovery, UPnP, persistence or HTTP API, and it does not listen for peers. It connects only to the `--peer` addresses it is given.
- A synchronous reader turns libmpv's read and seek callbacks into librqbit stream calls. librqbit returns only bytes from hash-verified pieces. A read waits for a missing piece, and the read position sets the piece priorities. A seek moves that window, including to an index at the end of a file.
- libmpv's cancel callback sets a flag and cancels a token. That releases a read blocked on a missing piece and fails every later read and seek. Stopping or quitting therefore cannot hang on a stalled swarm. Reads have no timeout yet. A missing piece waits until peers return or the viewer quits.
- The controls show verified bytes, transfer rate, peer count and mpv's buffering state.

## Run a controlled swarm

Build as in the [playback probe](playback-probe.md#build-and-run) and generate the patterns. The seeder writes `<file>.torrent` beside the media file, verifies it and seeds it on 127.0.0.1:6881. `--rate` throttles its upload in Mbit/s.

```powershell
./target/debug/torflix-seed.exe target/hdr-bars.mkv --rate 8
./target/debug/torflix-desktop.exe target/hdr-bars.mkv.torrent --peer 127.0.0.1:6881
```

Pieces go to `torflix-0b` in the system temporary folder unless `--cache DIR` is given. A later run reuses the verified pieces already there. Delete the folder to start cold. The probe does not yet limit or evict this folder.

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

Findings for the engine decision:

- With only the selected file chosen, librqbit keeps fetching that whole file in the background. A 256 MiB cache limit, eviction, halting prefetch and bounding bytes beyond the desired range are not implemented and remain open.
- The stream priority window is 32 MiB ahead of the read position. When a whole file fits inside it, pieces arrive in order, so a seek to the end waits behind earlier requests. With one 1 Mbit/s peer and 21 MB, the index piece had not arrived 16 s after the seek. At 8 Mbit/s it took 4 s.
- Reconnecting a returning peer took about 33 s, which comes from librqbit's retry backoff.
- In one 1 Mbit/s run the only peer dropped after 23 s and playback never started. A repeat at the same rate kept the connection. librqbit gives each peer message a 10 s read timeout.

Closing the window while the torrent is still opening does nothing until metadata resolves, which can take up to 60 s, and until the cached pieces are checked. Quit is only cancellable once playback has started.

Still open for 0B: a season pack with shared boundary pieces, a corrupt piece, measurements beyond one peer, peak allocated disk, the cache limit and recovery after a crash mid-write, prefetch that halts, a read timeout that reports a recoverable error, and macOS and Linux runs. The player changes type-check for macOS, but nothing in this slice was built or run on a Mac.
