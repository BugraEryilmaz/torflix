# Vendored crates

## gpui_renderer_d3d11 0.3.0

GPUI's Direct3D 11 renderer for Windows, copied unchanged from crates.io except for one line in `src/directx_renderer.rs`: `DirectComposition::new` creates its target with `CreateTargetForHwnd(hwnd, true)` instead of `false`. That puts GPUI's visual tree above the window's child windows. libmpv presents video into a child window, so with the upstream setting nothing GPUI draws can cover the video; with this change the player's controls and panels are drawn over it, and the video shows through wherever GPUI leaves the window transparent.

The workspace's `[patch.crates-io]` points at this copy. When GPUI is upgraded, copy the new release here and reapply the change, or drop the copy if GPUI gains an option for it.

## librqbit 9.1.0

The torrent engine, copied from crates.io without its web UI and test resources (only its own optional `webui` feature and its tests use them), with six changes for streams, one for opening what is already on disk and one for reading it beside a stream. Every changed place is marked `Torflix:`.

**A piece a stream waits for changes hands sooner.**

A piece belongs to one peer until it has arrived. Upstream lets another peer take it over only once it has been under way for ten times that peer's own average piece time. For a download that costs nothing. For a stream it is what a viewer waits for: when a slow or silent peer happens to be handed the one piece the player reads next (the start of the file, its end, or the piece playback has reached), the first frame or the picture waits 10 to 20 seconds while the rest of the swarm sends many times faster.

With the change, the piece each stream is waiting for is taken over by another peer once its peer has had it for two seconds and, at the pace its chunks have arrived, still needs more than twice what the other peer would take for the chunks that are missing. A peer that is nearly done keeps its piece. What has arrived is kept: the new peer is asked for the missing chunks only, where upstream asks for the whole piece again, so a piece that changes hands never starts over. Everything else, upstream's own rule included, is as it was.

- `src/piece_tracker.rs`: `PieceTracker::try_steal_waited`, tried first in `acquire_piece`, and the `waited_pieces` field of `AcquireRequest`.
- `src/torrent_state/streaming.rs`: `TorrentStreams::waited_pieces`, the first piece of each stream's window that is not there yet.
- `src/torrent_state/live/mod.rs`: `acquire_next_piece` passes them on, and `task_peer_chunk_requester` skips the chunks of a piece that have arrived.
- `src/chunk_tracker.rs`: `ChunkTracker::piece_chunks_arrived` and `is_chunk_arrived`.

**A stream that is opened, or seeks, is noticed at once.** A peer that finds nothing to ask for waits up to five seconds before it looks again, and upstream wakes it early only when a piece comes back from a peer that died or sent bad data. A stream that is opened or that seeks wants pieces nobody asked for before, and its first read waited for a peer's next turn: up to five seconds for the end of the file a player reads before its first frame, and for every seek while the swarm had caught up. With the change, opening a stream, seeking, and reading on into the next piece wake those peers. A peer that was told the torrent wants nothing, because no stream was open, waits the same way instead of sleeping.

- `src/torrent_state/live/mod.rs`: `TorrentStateLive::notify_new_pieces`, and the wait in `task_peer_chunk_requester` when nothing is wanted.
- `src/torrent_state/streaming.rs`: `FileStream::wake_peers`, called when a stream is made, in `start_seek` and in `advance`.

**The piece a reader is stopped at comes from several peers, at once.** Upstream takes a piece from one peer, and a peer looks for its next piece only once it has asked for all of the one it has. With pieces of 4 to 16 MiB that is seconds: the end of a file, which a player reads before its first frame, or the piece a seek landed in, waited for a peer to come round and then arrived at that one peer's pace, however fast the swarm was as a whole.

With the change, a peer that has a piece to ask for looks ten times a second whether a reader is stopped at another piece, and asks for that one first: it reserves it when nobody has it, takes it over by the rule above, or helps with it. Up to three peers help with a piece beside its owner, one for every 4 MiB of it, once its owner has had it for 0.3 seconds and at least 96 chunks are missing. Each helper starts at a place of its own and goes round the whole piece, and everyone asks only for chunks that have not arrived, so the piece completes as long as one of them sends. A piece has one writer at a time and a chunk that another peer brought already is not written again, so nothing is written to a piece once its last chunk is in and it is being checked. When the piece completes, the others are told to forget what they were asked for. A piece that fails its checksum while several peers brought it comes from one peer from then on, so a peer that sends bad data is still found out. A peer is also no longer asked for the rest of a piece that another peer took over.

**A slow peer does not keep such a piece to itself while a fast one has nothing to do.** Three things in the rules above left the end of a film waiting 7 to 12 seconds on a swarm that sent 70 Mbit/s, on about one start in seven. The end of that file is the torrent's last, shorter piece of 3.3 MiB, too small for a helper by the 4 MiB rule, and a peer that sent a quarter of a megabyte a second had been handed it. The one fast peer of the swarm, which had just sent 8 MiB/s, was refused the piece: a piece that several peers brought is credited to none of them, so it had no average piece time yet, and without one a piece is taken over only from a peer that is silent. And having found nothing to ask for, it slept upstream's five seconds, twice. Now a piece that comes slowly (more than a second and a half left at the pace its chunks have come since its peer took it, or nothing in a second) gets two helpers whatever its size, from peers that are not known to be slower than the piece comes. A takeover goes by the chunks a second the asking peer has sent lately, when that is known, before its average piece time. And a peer that finds nothing to ask for looks again after a quarter of a second while a reader is stopped at a piece.

- `src/piece_tracker.rs`: `PieceTracker::try_help`, the helpers of an `InflightPiece`, `AcquireResult::Helping`, and the `blocked_pieces`, `urgent` and `peer_rate` fields of `AcquireRequest`.
- `src/torrent_state/streaming.rs`: `TorrentStreams::blocked_pieces` and `any_blocked`, the pieces whose readers wait to be woken.
- `src/torrent_state/live/mod.rs`: `task_peer_chunk_requester` keeps two pieces in hand, its own and one a reader is stopped at, asks chunk by chunk, keeps the peer's `Pace` and waits `URGENT_NAP` when it found nothing while a reader is stopped; `write_to_disk` takes the piece's lock for writing, before the state's, and drops a chunk that has arrived.
- `src/torrent_state/mod.rs`: `ManagedTorrent::add_peer`, which the test below uses to bring a peer in late.

**A stream does not wait for what will never come.** Three things could leave a reader waiting for good, most easily where a saved title is resumed and plays from the disk for a while before the swarm is needed.

*A peer that chokes is asked again.* A peer drops the requests it has when it chokes (BEP 3), and upstream only noted the choke. Each chunk of a piece is asked for once, so the piece stayed with that peer for good, with chunks that never came, and the lost requests went on filling the peer's window after it unchoked. With one peer sending, nobody could take the piece over. Now a choke forgets the peer's requests and lets go of its pieces: to a peer that helps with the piece, or to whoever asks next, with the chunks that have arrived.

*A torrent that fails tells its readers.* A chunk that cannot be written stops the torrent. Readers were only woken when their piece arrived, so they waited for a torrent that had ended. Now they are woken and read its error.

*Peers that left are tried again while a reader is stopped.* A peer that hangs up is tried again after ten seconds, then after one to two minutes, then six and more, until it brings a whole piece. While a stream plays from the disk its peers have nothing to do and leave one by one, so when the saved part ran out everybody known had been put off for minutes. Now, once a reader has been stopped at one piece for three seconds, a peer that was reached before is tried again ten seconds after it was lost.

- `src/torrent_state/live/mod.rs`: `on_i_am_choked`, the `chokes` of a peer's flow control, which `task_peer_chunk_requester` starts over on, and `PeerHandler::wait_to_reconnect`.
- `src/torrent_state/live/peer/mod.rs`: `LivePeerState::forget_inflight_requests`.
- `src/piece_tracker.rs`: `PieceTracker::let_go_by`, and `ChunkTracker::requeue_piece` in `src/chunk_tracker.rs`.
- `src/torrent_state/streaming.rs`: `TorrentStreams::wake_all` and `any_blocked_for`.
- `src/torrent_state/mod.rs`: `stop_with_error` wakes the readers, and `with_chunk_tracker` gives them the error.

**A torrent that was closed cleanly is not hashed again.** Upstream hashes every byte of a torrent's files each time it is added, the holes of a sparse file included, unless the session keeps its own list of torrents on disk, which Torflix does not use: it opens one torrent per title and keeps the files in its cache. For a saved title that was twenty seconds for a file of ten gigabytes before the first byte was read, on every Play and every Resume. With the change, the caller can hand the session the pieces a torrent holds, and ask a paused torrent which ones it has. librqbit treats what it is handed like its own record: it checks a sample of the pieces against their checksums and hashes everything when one is wrong. Torflix writes the record when an engine stops and takes it away while the entry is open (`Engine::resume` in `crates/torrent`), so an engine that did not stop cleanly leaves none.

- `src/bitv_factory.rs`: `OfferedBitVFactory`, which holds the pieces offered for a torrent until it is added.
- `src/session.rs`: `SessionOptions::have`, the factory a session uses in place of its own.
- `src/torrent_state/mod.rs`: `ManagedTorrent::paused_have` and `is_initializing`.

**Which pieces are here can be asked while the torrent runs.** The pictures over the seek bar come from the parts of a stream that have arrived. A second stream would show them too, but it would also have the swarm fetch what it lacks, ahead of what the player waits for. So Torflix reads the files itself, up to the first piece that is not there (`Engine::held` in `crates/torrent`).

- `src/torrent_state/mod.rs`: `ManagedTorrent::has_piece`.

**A torrent's own download limit can be changed.** Upstream takes it when the torrent is added and keeps it. The episode after the one that plays is read through the same session under the background limit, and the viewer can then switch to that very torrent: it must run without the limit from there (`Engine::open_beside` in `crates/torrent`).

- `src/torrent_state/mod.rs`: `ManagedTorrent::set_download_limit`.

`crates/torrent` has a test for each stream change against seeders on the loopback interface (`a_piece_the_stream_waits_for_leaves_a_slow_peer`, `a_seek_is_noticed_at_once`, `a_piece_a_reader_waits_for_comes_from_several_peers`, `a_piece_from_several_peers_survives_one_of_them_leaving` for a peer that leaves half way, and `a_slow_peers_piece_is_shared_with_a_peer_that_has_nothing_to_do`: a 2 MiB piece that a peer sending an eighth of a megabyte a second holds arrives a second after a fast peer turns up, where it took 15 seconds without the helpers and 5 with upstream's sleep). With upstream's behaviour the first takes 15 seconds for the start of a file where it now takes 6, and the second 4.5 seconds for a seek where it now takes a few hundredths. In the third, three seeders send a megabyte a second each and are busy with the start of the file: its last 8 MiB piece took 14 seconds, takes 10 when the peers turn to it at once, and 5 with their help. `src/stalls.rs` there covers the three waits that never ended, against peers that choke and hang up. `a_cache_entry_closed_cleanly_is_opened_from_its_record` covers the record: an entry closed cleanly opens without being hashed, and one whose record is missing is hashed in full. When librqbit is upgraded, copy the new release here and reapply the changes, or drop the copy if librqbit gains deadlines for the pieces a stream waits for and wakes its peers for a stream.

## librqbit-dualstack-sockets 0.7.0

The sockets librqbit opens, copied from crates.io, with one change so that it compiles for the iPhone app. `src/bind_device.rs` binds a socket to a network interface by its index on macOS and by nothing at all elsewhere, but the callers take every system except Windows to have the function. iOS has the same call as macOS, so it now uses the macOS code. Nothing changes on Windows and macOS. When librqbit moves to a newer release of it, drop the copy if that release builds for `aarch64-apple-ios`, or reapply the change.
