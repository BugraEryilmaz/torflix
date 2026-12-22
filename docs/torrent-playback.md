# Stage 2 first torrent playback

This is stage 2 of the [roadmap](roadmap.md#2-first-torrent-playback). A magnet link or `.torrent` file can now be added to the library and played like a local file, with saved history, resume, sidecar subtitles and a clear account of what the swarm is doing. It builds on the [streaming probe](streaming-probe.md) and the [stage 1 desktop](desktop.md).

## Importing

**Add torrent** (I) on Home opens the import page. Paste a magnet link and press Enter, or choose a `.torrent` file. Torflix fetches the file list, which can take up to a minute for a magnet link. **Stop looking** cancels, and so does leaving the page. The page lists the `.mkv` and `.mp4` files, largest first, with the largest chosen. Click another file to choose it. **Add to library**, or Enter in the title field, adds it.

- **Title.** The page suggests a title from the release name: the extension, bracketed text and release tags go, dots and underscores become spaces, a year becomes "(1968)" and an `S01E02` tag is kept. When the torrent has more than one video, the chosen file's name is used instead. An untouched suggestion is saved as provisional, and Library says so. A title typed on the page is not.
- **Duplicates.** The same file of the same torrent is never added twice. Adding it again selects the saved title and says so.
- **Sidecars.** Subtitle files (`.srt`, `.ass`, `.ssa`, `.vtt`, at most 4 MiB, at most 16) load beside the video when their name starts with the video's name, when they sit in a folder named after it, or when the torrent has only one video. A language code or English language name in the file name tags the track. The page lists them before adding. Until stage 4 these files were passed to libmpv but never loaded. They now load once the video is open.
- **Saved metainfo.** The complete `.torrent`, including trackers from a magnet link, goes to the database with the title, so later plays never resolve the magnet again and clearing the cache keeps history and the source.
- Files named on the command line are imported the same way. With `--play` the imported title plays at once.

## Correcting a title

E on Home opens the selected title for correction. **Save title** renames it for every profile and clears the provisional mark. A new magnet link or `.torrent` file replaces its source: choose the file, then **Use this source**. History, progress and the watched flag stay. A source that another title already uses is refused, and so is replacing the source of the title that is playing.

**Film or series** on the same page matches the title to the TMDB catalog, which files and magnet links added by hand are not. A card that is not matched also has **Match to a film or series…** in its ⋯ menu, which opens the page and searches at once.

- The name searched for and the episode come from the file's path, such as `Coastline.S01E02.mkv` or `Coastline/Season 1/S01E02.mkv`. Both can be edited before choosing a result.
- The title gets its catalog page, poster and episode name, and keeps its history. The other files of the same show, told by the name before their numbers, are matched with it. They then share one card on Home, and the series' page lists them.
- A file whose episode TMDB does not list, or that another title already is, stays as it was, and the notice says how many did. A name without a number needs one typed in.
- A wrong match is put right the same way: matching again moves the title and the files matched with it.
- Nothing is matched, or looked up from a file's name, unless the viewer asks. The search needs the TMDB token from Settings.

## Peers and limits

Nothing connects to the public swarm until **Allow torrent transfers** is checked, on the import page or in Settings. Both say what it means: peers and trackers see this computer's address and what it plays, and it uploads pieces while a title plays. Transfers run only while a title is opening or playing, and stop when playback stops or Torflix quits. Withdrawing the allowance stops a torrent that is playing.

Allowed transfers use the torrent's trackers and the DHT, without UPnP, local discovery or a listening port, and without saving DHT state. With no peers named, BEP 19 web seeds are used too. `--peer ADDR` connects to the named addresses without trackers or the DHT, and is allowed without the setting, for probes and tests. librqbit cannot turn off peer exchange, so a named peer can still pass on other peers' addresses.

Settings sets download and upload limits (unlimited, or 5 to 100 Mbit/s; uploads default to 10) and a floor of free space on the cache drive (1 to 20 GB, 5 by default; every size the app shows is decimal, a GB being a thousand MB). A title will not start below the floor. While one plays, free space is checked every 5 seconds, and playback stops with a notice when it falls below, saving the position. The download limit applies to peers in the public swarm. Named peers and web seeds are not limited yet.

## Playing

Each play opens its own session for the chosen file, except right after a source was chosen, by Play itself or by the viewer in the list: the session that read that source's start goes on with it (`sources::take_over`), with its peers connected and what a player reads before its first frame (the end of the file, the subtitle files beside it) fetched while the choice was made. A session of its own trims the cache, checks free space, adds the torrent with no file selected and opens a stream, so only the pieces near the read position are fetched. Pieces already in the cache are reused. libmpv reads through the same private stream callbacks as before, now with a 64 MiB read-ahead, and resumes at the saved position, which is a seek into data not yet fetched. The video does not wait for its sidecars: those that are saved or arrive within a second and a half go to the player with it, and the others are read on while it plays (`torrents::LateSubtitles`) and listed as each comes.

A saved torrent can have gone silent since it was saved. Its start is watched (`sources::watch_start`): one that has sent nothing 7 seconds after the player first waited for it is given up, one with not a single peer connected after 4 seconds (a swarm that lives connects its first peer within a second), and so is one that sends too slowly to play, judged 20 seconds after its first byte. One that sends less than 35% of what the file needs is given up 10 seconds after its first byte, once the player has waited 2 seconds for data. The title page then says why, sets that release aside and plays the best of the others. A title that is continued usually plays from what was saved at first, and its source is not judged while it does. Its engine is watched on until it sends a first byte (`sources::watch_saved`): when the saved part runs out and playback stands still for 25 seconds with nothing received, the source is given up in the same way, and the other one goes on from that moment. That waits while the viewer has paused, has the Sources panel open or is switching. The search for the others begins when Play is pressed, from Home, the title page or the next-episode countdown (`Shell::search_early`), so a source that is given up is replaced by a search that is already seconds old. Nothing shows that search while the saved source plays, and a page that already lists the others asks nobody again.

The controls show, beside the player diagnostics:

- verified bytes of the file, the transfer rate averaged over 10 seconds, the peer count and cache use,
- the seconds of video buffered ahead, and **Buffering** while playback waits for data,
- why it waits: looking for peers, waiting N s for data, and after 20 seconds without data a stall with its cause (no peers, peers not sending or the web seed not answering) and what to do.

If the file cannot be played, for example an unrecognized format, the notice says so and offers Enter to retry and E to replace the source.

Stopping or switching profile cancels an open that is still resolving or waiting for peers, at once. Events from a session that has stopped are ignored, so a late reply cannot change the next title. When playback ends the session's transfers stop, its engine is dropped and the cache is trimmed back to its target. Each play trims the cache before opening, which also recovers space left by a crash.

## Database

Migration 2 adds `torrents` (the info hash, name and metainfo) and `torrent_files` (the chosen file of each torrent title), and lets `works` hold torrent titles and a provisional mark. Existing local titles are marked provisional, because their titles came from file names. The migration rebuilds `works` with foreign keys off and checks them before committing, so history is kept; a test upgrades a version 1 database with history to prove it. A torrent's metainfo is deleted when no title uses it.

## Evidence and limits

- The pass criterion is checked headless in `crates/desktop/src/torrents.rs` (`an_imported_torrent_resumes_after_restart_with_the_cache_cleared`). It seeds a file from a local engine, imports the torrent into a database file, refuses a duplicate, reads and seeks before the download is complete, checkpoints, closes the store, deletes the cache folder, reopens the database, resumes from the saved position and reads again from the saved metainfo.
- `crates/desktop/src/ui/home/tests.rs` drives the window on GPUI's test platform: importing and choosing a file, a provisional title, correcting a title and replacing its source, ignoring events from a stopped session, stopping once on low disk space and cancelling an open by stopping, and stopping when the allowance is withdrawn. The torrent crate tests cover cancelled resolves and opens, stall wording, the rate window, saved metainfo and sidecars over a web seed. The core tests cover file choice, sidecar matching and title cleanup.
- A live Windows run played a 150 s 1080p H.264 MKV from a local seeder limited to 8 Mbit/s. The first frame came after 2.6 s with 2.1 of 58.8 MB verified. The only TCP connection was to the seeder. Closing the window exited with status 0 and no process left. A second run, after deleting the cache folder, resumed from the saved position at 6 to 11 Mbit/s. A third reused the cached pieces and showed up to 25 s buffered with no wait or stall text. A file of random bytes failed with "unrecognized file format" and exit status 1. The library held one title per torrent.
- Not yet checked: the public swarm from the app, the new pages on a real display and on macOS, season packs and many-file torrents, and a long run under disk pressure. The piece a stream waits for is taken over from a slow peer within seconds, a seek is noticed at once, and the piece a reader is stopped at (the end of the file before the first frame, the place a seek landed) comes from up to four peers at once, and a slow peer does not keep it while a fast one has nothing to do (an idle peer looks again within a quarter of a second, helps with a piece of any size that comes slowly, and takes it over by the rate it has sent lately): all three are changes to librqbit, kept in `vendor/librqbit` (see `vendor/README.md`). A fourth lets a cache entry that was closed cleanly open without being hashed again: librqbit hashed every byte of a saved title on each Play and each Resume, 4 to 25 seconds before the first read for files of 2 to 10 GB, and with the record of its pieces (`.torflix-have` in the entry, written when an engine stops and removed while the entry is open) the same six titles resumed in 0.6 to 2.5 seconds.
