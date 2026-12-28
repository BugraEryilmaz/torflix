# Torflix implementation checklist

[Product plan](plan.md) · [Architecture and folder layout](architecture.md)

The [Phase 0A local playback probe](playback-probe.md) meets the 0A pass criteria on the Windows and macOS reference systems. The display-change checks remain open. The first milestone is a playable local file on Windows and macOS. The first end-to-end torrent milestone is one manually imported movie that resumes after restart. The full first release includes all stages.

## 0. Prove the risky integrations

### 0A. 4K HDR playback and framing

- [ ] Build a minimal GPUI window and linked libmpv host for Windows and macOS. Record native build flags, runtime dependencies and packaging paths.
- [ ] Play a licensed 3840×2160 HEVC Main 10 HDR10 test clip from local storage. Check hardware decode, output color signaling, dropped frames, black levels, highlights, audio sync and readable subtitles. Repeat with an SDR reference.
- [ ] Compare native presentation options on each OS. Test fullscreen, controls, moving between SDR and HDR displays, monitor disconnect and sleep. Document exactly which OS, GPU, driver, compositor and display configurations pass.
- [x] Implement manual crop, Fit, Fill, zoom, pan and Reset in the experiment. Verify the [double-letterboxing example](architecture.md#removing-double-letterboxing) and a genuine 16:9 scene. Ensure subtitles can be moved into view.
- [ ] Exercise the RTX 4070 Ti ultrawide and M2 Air reference cases. Test one SDR fallback. Never infer output from a filename, decoder flag or screenshot alone.

**Pass when** a ten-minute local 4K test plays at source cadence without sustained drops or growing audio drift on each reference system. Verify actual HDR output on at least one supported configuration per OS using display or OS diagnostics and a known HDR pattern. If a platform fails, investigate its native output adapter before accepting the stack. SDR fallback alone cannot pass this milestone.

**Status:** Passed on the RTX 4070 Ti ultrawide with Windows 11 and on the M2 Air with macOS 27.3. Both ran ten-minute 4K HDR and SDR patterns at source cadence with stable A/V offset. HDR output was confirmed by DXGI PQ output with FP16 compositor captures on Windows, and by a PQ `CAMetalLayer` with EDR at 2.00× headroom on macOS. The [probe guide](playback-probe.md#evidence-and-limits) has the evidence. Still open: moving between displays, disconnect, sleep and wake, an SDR-only display and measured panel luminance.

### 0B. Seekable streaming and cache control

- [ ] Use a controlled local swarm, licensed fixtures and a throttled peer. Include a single-file movie, MP4 with an end index, MKV, a season pack with shared boundary pieces and a corrupt piece.
- [x] Connect a Rust byte reader to libmpv callbacks. Test startup, end-index reads, forward and backward seeks, interrupted reads, loss of peers, reconnect and quit. Confirm no HTTP playback endpoint or external player.
- [ ] Prove that one selected episode can play without downloading its entire season. Measure startup, time to first frame after seeking, peak RAM, peak allocated disk and bytes fetched beyond the desired range.
- [x] Use a 256 MiB test cache and a multi-gigabyte video. Allow active overage, then stop and verify idle usage returns to target. Crash mid-write and repeat after restart.
- [ ] Prefetch a short start, halt the job, wait with fast peers connected and verify no continued acquisition. Restart, reuse verified pieces and measure how much intro time actually plays with peers disconnected.
- [ ] Compare stock librqbit with a restricted scheduling implementation only if needed. Record the engine decision, maintenance cost and any remaining limitations.

**Pass when** the player receives only verified bytes, seeks do not wait for the intervening file, cancellation releases blocked readers and inactive cache use recovers. No speculative job may expand into a full unattended download. Since then [whole episodes are prepared](following-preparation.md#how-much-is-prepared) on purpose, within bounds: a new episode of a series the viewer keeps up with, or the next 3 of one watched in a row, in at most three quarters of the media cache.

**Status:** The [streaming probe](streaming-probe.md) plays a torrent through librqbit and the libmpv stream callbacks on the Windows reference system. It reads only verified pieces, seeks without waiting for the intervening file, survives losing its only peer and quits promptly while a read is blocked. librqbit fetches only the read-ahead window of the open stream. The cache keeps one folder per torrent, lets the playing one exceed its target and trims inactive ones back to it, including after a crash mid-write. Still open: halting a prefetch job, season packs, corrupt pieces, multiple peers and macOS.

### 0C. Provider coverage and free access

- [x] Verify access with clean free accounts where needed. Record attribution requirements, credential setup, quotas and failure responses for each proposed integration.
- [x] Run a small representative catalog through two independent torrent searches. Include movies, currently airing series, older shows, season packs, 4K HDR releases and more than one language. Record actual coverage, false matches and time to a usable source.
- [x] Cross-check known episode dates, delayed episodes, regional film releases and specials across metadata providers. Repeat missing-track searches against both subtitle providers.
- [x] Keep successful samples as sanitized test fixtures where permitted. Identify additional provider adapters if the initial sources cannot cover the target library.
- [x] Add BEP 19 web seeds to the engine and repeat the swarm test. Run the catalog through a user-configured Torznab endpoint or feed.

**Pass when** the plan has two usable torrent search sources, two subtitle search sources and a release calendar that distinguishes broadcast dates from source availability. Report coverage gaps explicitly. A catalog lookup alone never counts as playback success.

**Status:** Passed, with coverage gaps. The [provider probe](provider-probe.md) ran 27 titles through TMDB, TVmaze, the Internet Archive, PeerTube, OpenSubtitles, SubDL, a Torznab endpoint and an RSS feed on fresh free accounts. Both subtitle sources work, and the metadata separates broadcast instants, regional release dates and source publication dates. The engine now streams verified pieces from BEP 19 web seeds, which the Archive and PeerTube depend on, reading the first 4 MiB in 0.7–6 s from torrents whose swarm had no peers. The Torznab adapter was tested against a local Jackett running its public Internet Archive indexer. The gap: these sources cover public domain films, open movies and some 1950s and 1960s episodes, and have no licensed source for any recent film or modern series. Current titles depend on an endpoint or feed the viewer brings. OpenSubtitles allows only one application key, with each viewer logging in for downloads.

### 0D. Validate GPUI and the player together

- [x] Build a GPUI Home view with reusable cards, virtualized poster shelves, delayed artwork, long titles, keyboard actions and live progress.
- [ ] Test resize behavior, accessibility, focus after fullscreen, tray restoration, scroll smoothness, idle CPU and memory on Windows and macOS.
- [ ] Connect the GPUI controls to the HDR experiment. Pin the tested GPUI revision and document the native window handoff for each platform.

**Pass when** GPUI supports the catalog and player flow on Windows and macOS without losing input focus, accessibility or HDR output.

**Status:** In progress. The [GPUI probe](gpui-probe.md) has a Home view on GPUI 0.3.0 with virtualized shelves of 2000 cards, delayed artwork, AccessKit labels and live progress, and plays titles in the same window with GPUI controls over the video. Headless GPUI tests cover keyboard navigation, resizing, the accessibility tree, fullscreen and focus return. On Windows, scrolling holds 120 Hz, idle Home uses about 1.4% of one core, and HDR from the embedded surface reaches the compositor at up to 975 cd/m², as it did from a separate window. Hand checks of mouse input over the video, fullscreen, focus and tray restoration passed. On macOS, libmpv built with Torflix's `wid` patch plays HDR inside the app window with zero drops, and scrolling holds 60 Hz at the median. macOS hand checks remain.

## 1. Desktop foundation and local playback

- [x] Establish the [Cargo workspace](architecture.md#proposed-repository-layout), platform directories, single-instance behavior, logging redaction and CI builds on Windows and macOS.
- [x] Add SQLite migrations, transactional repositories, settings validation, a profile picker and OS credential storage with session-only fallback.
- [x] Wire the native UI, async coordinator, playback controls, output diagnostics, track menus, framing and tested HDR adapters.
- [x] Implement local file playback, progress checkpoints, explicit watched state, Continue Watching, profile switching and clean shutdown.

**Pass when** two profiles play the same file independently, restart, resume within one checkpoint interval and retain different settings. A seek to the credits alone never marks the title complete.

**Status:** Passes headless on Windows. The [stage 1 guide](desktop.md) describes the new `torflix-core` and `torflix-store` crates, platform directories, the single-instance lock, redacted logs, the profile picker, validated per-profile settings, credential storage, track menus, checkpoints and clean shutdown. A store test plays one file as two profiles, restarts from the database file and resumes each within one checkpoint interval with its own settings, and window tests drive the same flow through GPUI's test platform. A seek into the credits never completes a title. A live Windows run of the real binary resumed two profiles on one data folder where each had stopped, completed a full playthrough for one of them, and refused a second launch. Still open: a hand check of the new pages, and keyring access on macOS.

## 2. First torrent playback

- [x] Import magnets and torrent files, resolve metadata, select one file, map sidecars and support provisional titles. Add a manual correction flow.
- [x] Connect the validated engine, disk accounting, free-space checks, seek priorities, cancellation and startup recovery.
- [x] Display initial buffering, sustained transfer rate, playable buffer, peer stalls, retry and source replacement. Offer explicit transfer limits and peer-activity disclosure.
- [x] Test fast seeks, disk pressure, partial files, unsupported codecs, missing peers, duplicates and stale events after stopping.

**Pass when** a manually imported torrent starts before full download, seeks, stops and resumes after app restart. History survives cache clearing. The app exits with no remaining transfers.

**Status:** Passes headless on Windows, with a live Windows run. The [stage 2 guide](torrent-playback.md) describes importing magnets and `.torrent` files, file choice, sidecar subtitles, provisional titles and the E correction flow, the peer disclosure and transfer limits, the free-space floor, buffering and stall reporting, cancellation and migration 2. A test seeds a file locally, imports it into a database file, reads and seeks before the download completes, deletes the cache, reopens the database and resumes from the saved position using the saved metainfo. In a live run the real binary showed its first frame after 2.1 of 58.8 MB, resumed after a restart with the cache deleted, rejected a corrupt file with a notice and exited with no process or transfer left. Still open: the public swarm from the app, macOS and a hand check of the new pages, season packs, and seek priorities beyond librqbit's read-ahead.

## 3. Catalog, source comparison and quality switching

- [x] Implement TMDB and TVmaze normalization, stable identity, artwork caching, regional release dates, season navigation, credits and provider health.
- [x] Integrate the two validated torrent search providers, feed import, direct Torznab support and manual sources. Merge duplicates while preserving provenance.
- [x] Add release ranking, quality and HDR preferences, language hints, confidence thresholds, file selection and actual stream verification.
- [x] Implement the switch transaction for compatible cuts, including a warm target, confirmed position, pause state, language choices, framing revalidation and rollback.

**Pass when** two compatible encodes switch within two seconds of the last confirmed presentation timestamp on controlled fixtures after buffering. Switching while paused stays paused. A failed or incompatible switch cannot mark the movie watched or silently move to another cut.

**Status:** Passes headless on Windows, with live provider checks. The [stage 3 guide](catalog-sources.md) describes Discover, saved catalog titles with regional release dates, credits, seasons and cached posters, the source search across the Internet Archive, PeerTube, Torznab endpoints, feeds and pasted links with merged provenance and provider health, the ranking and its reasons, file choice and stream checks, the player's Sources panel and switch transaction, and migration 3. A test seeds two encodes of one pattern from a local engine, plays one through the desktop's torrent path and switches at 3.292 s to 3.292 s through the session's shared engine. Paused, it switches back and stays paused, and an unreadable target rolls back to the original encode, still paused, at the saved time. Window tests check that only a switch the player confirms changes the saved source and that another cut asks first. Live, the search found the open film on the Archive, and its best release resolved and read at 3 to 9 Mbit/s through its web seed. Still open: the new pages on a real display and on macOS, a TMDB search from the running app, and a switch between two public-swarm releases.

## 4. Languages, subtitles and offline downloads

- [x] Implement ordered audio, understood language and subtitle preferences, forced and accessibility flags, series overrides, local subtitle loading and manual sync.
- [x] Compare OpenSubtitles and SubDL results, deduplicate, cache, honor quotas and try another match on failure. Test embedded, sidecar, missing and incorrectly tagged tracks.
- [x] Add download location selection, size estimate, pause, resume, verification, promotion from cache, removal and missing-volume recovery. Save selected subtitles and metadata with the download.
- [x] Verify shared downloads across profiles and safe deletion of the final retained copy. Keep explicit download usage outside the media cache target.

**Pass when** a complete movie or episode with selected captions plays after a cold restart with networking disabled and the disposable cache cleared. Switching spoken language updates Auto subtitles and preserves explicit Off.

**Status:** Passes headless on Windows. The [stage 4 guide](languages-downloads.md) describes the ordered spoken and subtitle language lists with Original, audio description and SDH preferences, tracks read by meaning when badly tagged, Auto subtitles that follow the audio, series choices, per-subtitle delays, local subtitle files, the merged and ranked OpenSubtitles and SubDL search with quota handling and fallback to the next match, and downloads with their folder, space check, queue, pause and resume, promotion from the cache, verification, saved subtitles and details, missing-drive recovery, shared ownership and migration 4. A test streams a seeded fixture into the media cache, downloads it with the seeder gone from the promoted pieces alone, deletes the cache, reopens the database with torrents disallowed and no peers, and plays the download headless with the profile's Japanese audio and saved French subtitle selected. Window tests check that switching spoken language updates Auto subtitles and keeps an explicit Off. The player test also fixed sidecar subtitle files that never loaded since stage 2. Still open: the new pages on a real display and on macOS, live subtitle searches from the running app and a public-swarm download.

## 5. Following, notifications and preparation

- [x] Implement Follow, next episode ordering, per-show settings, manual watch corrections, schedule refresh and feed cursors.
- [x] Add persistent jobs, backoff, deduplication, tray actions, notifications, no-tray behavior and startup or wake recovery.
- [x] Add time-based prefetch with header and index fetches, quota reservations, foreground priority, per-profile policies and bandwidth controls.
- [x] Build the activity view with readiness, stale states, active overage, separate download usage and clear-cache controls.

**Pass when** a simulated episode moves from announced to matched to prepared while minimized. Two providers reporting it cause one notification per interested profile and one shared transfer for identical bytes. Changing preferences, unfollowing, eviction and quit all update readiness correctly.

**Status:** Passes headless on Windows. The [stage 5 guide](following-preparation.md) describes Follow on a series' page with per-series preparation and notifications, the next episode across seasons, watched corrections for episodes with or without a library title, moved air dates, schedule refreshes, feed checks with ETag and Last-Modified cursors, searches from the air time with backoff, a durable job queue with one job per key, leases and recovery after a quit, crash or sleep, notifications recorded once per profile, prepared starts of the head, the first minutes and the index with readiness counted only from verified cached pieces, a quota of the cache, one shared transfer per file, giving way to playback and downloads, a background rate limit, pausing on battery or from the tray, the Activity page and migration 5. A test runs the background work with no window: an episode announced 3 seconds ahead is found once it airs from two providers listing the same seeded torrent, saved once and prepared by one transfer that both following profiles own, and each profile is notified once of the release and once that it is ready. Unfollowing, eviction, turning preparation off and on, quitting and restarting then each leave the right readiness. Window tests follow a series, correct its history and read the Activity page. The test also fixed a small file counting as prepared with nothing cached. The app was also run on Windows with background work on, showing the Activity page and closing cleanly. Still open: real notifications on a display, macOS, a public swarm and a real sleep and wake.

## 6. Home, recommendations and usability

- [x] Add profile-specific Home, Discover, show details, episode statuses, recommendations with reasons, dismissals, favorites and a new-profile starting experience.
- [x] Add cancellable autoplay, keyboard shortcuts, focus navigation, screen-reader labels, readable subtitles, display scaling and accessible error recovery.
- [x] Test long sessions, changing aspect ratios, atypical season numbering, stale artwork, slow search and fully offline navigation.

**Pass when** a viewer can discover a title, compare releases, watch, adjust framing and language, stop, resume and start the next episode without entering a torrent URL manually.

**Status:** Passes headless on Windows. The [stage 6 guide](home-recommendations.md) describes Home's Up Next, Newly Available, Coming Soon, Recommended and Favorites shelves read from the database, title pages from any card, favorites and dismissals per profile, local recommendations with a reason on every card, since then made from the [whole history](recommendations.md), the welcome for a new profile, episode statuses, the cancellable next-episode countdown, the shortcuts page, keyboard navigation in Discover, subtitle and text sizes with text limited by the window's room, crops removed when the picture changes shape, stale poster recovery and migration 6. A window test runs the pass criterion with no network: a new profile opens a suggested series, compares two releases, plays the better one, changes framing and audio, stops, resumes, plays to the end and finds and plays the next episode from the offer. Window tests also cover the new shelves offline, feedback, the countdown, a three-hour session, a stale search answer and the player's controls at 175% text in narrow, 4:3, 21:9 and portrait windows, which failed until text size was limited by the window. The real binary was run on Windows with a seeded data folder and showed the new shelves and the welcome. Still open: a screen reader on a real display, and macOS.

## 7. Optional watch sync

Plan the local data boundary in stage 1 and the stable catalog IDs in stage 3. The [sync service](sync.md) can ship independently of desktop playback.

- [x] Define the versioned protocol, sync link, per-work generation and revision, transactional outbox and profile-specific pairing settings.
- [x] Build the separate Rust service with invitations, revocable credentials, isolated spaces, conditional snapshots and idempotent updates.
- [x] Add initial merge review, retries, conflict selection, unlinking and deletion. Test offline seeks, rewatch, mark unwatched, lost responses, active playback and two devices editing the same title.
- [x] Verify a disabled profile sends no sync requests. Test cross-profile authorization, revocation, server downtime and recovery without uploading source details or credentials.
- [ ] Prepare a deployment and rollback checklist for `torflix.thiscord.com.tr`. Verify TLS, backup restoration and that Thiscord still works when the sync service is stopped.

**Pass when** a paused episode resumes on another linked device, a stale checkpoint cannot undo a reset, another viewer cannot see the record and both devices remain usable through an outage.

**Status:** Passes headless on Windows; not deployed. The [stage 7 guide](watch-sync.md) describes:

- the version 1 protocol, with TMDB keys and per-work revisions and generations, shared by both sides;
- the `torflix-sync` service: spaces made by a device or the operator, within limits, single-use invitations, revocable credentials stored as digests, private spaces, ETags, idempotent receipts, size and rate limits, logs without bodies or credentials, and consistent backups;
- migration 7: links, received records, a transactional outbox that collapses checkpoints, and conflicts;
- turning sync on with one press, the reviewed merge of two histories, conflict choices, retries with backoff, pausing, codes for more devices, device removal, turning off and two-step deletion in Settings › Watch sync.

A test runs the pass criterion against the real service on a loopback port. An episode paused at 37 minutes resumes there on a second device. A checkpoint from a player left open there cannot undo a mark from the first. Another viewer's device sees no record. Both devices keep playing and marking through an outage and converge after it. Tests also cover:

- a lost answer applied once;
- disabled profiles that open no connection;
- revocation and deletion;
- a service database holding no file names or credentials;
- restoring a backup.

A window test links through Settings, reviews the first merge, syncs and unlinks. The [deployment checklist](sync-deploy.md) covers DNS, TLS, backups, restoring and rolling back next to Thiscord. Still open: the deployment itself with TLS and the Thiscord check, the Settings section on a real display, and macOS.

## 8. CI/CD and automatic desktop updates

Follow the [release and update design](updates.md). This stage is independent of the optional sync service.

- [x] Decide the release repository, visibility, supported architectures and signing identities. Generate Windows and macOS icons from the [SVG master](../assets/torflix.svg).
- [ ] Add the protected tag workflow, native build matrix, clean package smoke tests, platform signing, signed manifest and draft-to-stable GitHub Release publication.
- [x] Implement the Rust updater and GPUI Settings controls for scheduled checks, manual checks, release notes, download status, restart, deferral and error recovery.
- [x] Implement platform installers, shutdown coordination, staging cleanup, database backup and recovery from a failed first launch.
- [ ] Exercise a real version upgrade in an isolated test repository for each supported package. Test offline startup, rate limits, wrong targets, downgrades, invalid signatures, changed bytes, interrupted downloads, insufficient space and failed migrations.

Status: see the [stage 8 guide](desktop-updates.md). The release workflow builds, smoke-tests and signs both packages, and publishes on a tag. It has no platform signing, because no paid identities were chosen. The update tests cover rate limits, wrong targets, downgrades, invalid signatures, changed bytes, interrupted downloads, insufficient space and failed migrations against a fake GitHub server. The real upgrade in an isolated test repository waits for the release signing key.

**Pass when** an installed build discovers a CI-published stable version with sync disabled, stages it during playback without interruption and installs on quit. The next launch retains history and downloads. A tampered package is rejected and a broken upgrade can recover.

## 9. Release checks

- [x] Run formatting, lints, unit and integration tests in CI. Keep CI deterministic with local fixtures, a fake clock and controlled peers. Keep real service and hardware checks separate.
- [x] Exercise malformed torrent paths, huge metadata, invalid subtitle archives, unsafe URLs, partial migrations, locked credentials and interrupted updates. Verify sensitive data stays out of logs.
- [ ] Package a Windows application and macOS app bundle with tested native libraries. Confirm launch on clean machines with no preinstalled player. Check signing and distribution requirements for the intended sharing method.
- [ ] Record dependency versions, build flags, credits and redistribution requirements before sharing binaries. Review the [mpv build license details](https://github.com/mpv-player/mpv/blob/master/Copyright) and included codec libraries.
- [ ] Rerun the HDR, zoom, long-playback, switching, cache, offline and profile tests on packaged builds. Document supported output configurations and recovery instructions.

Status: see the [stage 9 guide](release-checks.md). CI is deterministic: the one test that reached the public DHT is now run by hand. The hardening checks found and fixed five bugs: torrent files created outside the cache, a subtitle path from a provider's language, a subtitle-name panic, local files read through a feed's magnet link, and saved sources replaced while the credential store was locked. Log redaction now covers JSON-style secrets and bearer tokens. The guide records the licences of the shipped libraries and crates. Bundling libmpv with FFmpeg makes the packages GPL, and Torflix is licensed GPL-3.0-or-later to match. The bundled libraries' notices and source offer are still to do. Clean-machine launches, platform signing and the packaged-build reruns need the owner.

## 10. First-run setup

Torflix expects each viewer to bring their own keys and indexers. A guided setup page should make that easy.

- [ ] Add a setup page that opens on first start and from Settings. It explains which keys Torflix uses and why: a TMDB read access token for the catalog, SubDL and an OpenSubtitles login for subtitles. It links to each sign-up page and checks each key as it is entered.
- [ ] Guide the viewer through installing Jackett and FlareSolverr on Windows and macOS, adding common indexers such as The Pirate Bay, 1337x and RuTracker, and pasting Jackett's Torznab address and API key into Torflix. Check the endpoint before saving it.
- [ ] Show what is still missing on Home until setup is complete, and let the viewer skip any step.

**Release criterion** Each supported OS passes the core viewing journey, a signed upgrade and a recovery test, with genuine HDR on a documented capable system, honest SDR fallback elsewhere, and no required Torflix server or paid provider. Record any unsupported formats, hardware combinations and provider gaps.
