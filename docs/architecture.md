# Torflix architecture

[Product plan](plan.md) · [Implementation checklist](roadmap.md)

## One desktop process

One executable owns the windows, player, torrent sessions, local database and scheduled jobs. All application and UI code is Rust. Link libmpv for playback and SQLite for persistence. Ship no browser runtime, Tauri shell, standalone player, local HTTP bridge or desktop daemon. Outbound provider calls and BitTorrent traffic still use the network. A peer listening socket is a separate setting from any application server.

An [optional Rust service](sync.md) on the VPS syncs watch state for paired profiles. The desktop reads and writes local SQLite first. A background worker exchanges changes over HTTPS. Playback, search, prefetch and recommendations never wait for the VPS.

The [desktop updater](updates.md) checks GitHub Releases directly, independent of the VPS. A short-lived installer can finish replacing application files after the desktop process exits. There is no resident update service.

```text
       Native window and tray                 OS notifications
           commands | ^ snapshots                    ^
                    v |                              |
               Application coordinator --------------+
                  |          |          |
          SQLite worker   Job runner   Playback session
                           |   |          |          |
                  Providers    |       libmpv    Track policy
                               |          |
                      Prefetch planner    | read / seek / cancel
                               v          v
                         Media byte source
                             |       |
                   Torrent engine    Verified piece cache
                             |
                       Trackers and peers
```

The coordinator owns decisions. A playback session owns one logical viewing attempt, even when its torrent changes. The engine owns peer state and which pieces it advertises. The cache owns allocation and retention. One interface between the engine and cache must keep those last two views consistent.

## Technology choices to validate

| Area | Proposed choice | Reason and first check |
| --- | --- | --- |
| Window and widgets | [GPUI](https://gpui.rs/) | Chosen desktop framework. Validate catalog layout, keyboard navigation and native player integration. |
| Playback | Linked libmpv, behind a small Rust wrapper | Use [stream callbacks](https://github.com/mpv-player/mpv/blob/master/include/mpv/stream_cb.h) for seekable input and a native presentation surface for video. Check bindings cover cancellation, output diagnostics and shutdown. |
| Torrents | [librqbit](https://docs.rs/librqbit/latest/librqbit/) as the first candidate | Its [file stream](https://docs.rs/librqbit/latest/librqbit/struct.ManagedTorrent.html) and [storage interface](https://docs.rs/librqbit/latest/librqbit/storage/trait.TorrentStorage.html) are promising. Prove piece scheduling and eviction before committing to it. Use the library alone. |
| Async work | Tokio, bounded channels, cancellation tokens, reqwest, serde | Network work has timeouts and independent cancellation. Slow providers cannot stall the player. |
| Local state | rusqlite with bundled SQLite and versioned SQL migrations | One writer, transactional history and a durable job queue. No database service. |
| Optional sync | Rust, Axum, Tokio and a separate SQLite database on the VPS | Small service with limited sign-up. No media infrastructure or shared Thiscord database. |
| Desktop updates | GitHub Actions, GitHub Releases and a Rust updater | Verify a signed manifest and target-specific package before replacing the complete application. |
| Desktop integration | [tray-icon](https://docs.rs/tray-icon/latest/tray_icon/), native notifications, platform directories and [keyring](https://docs.rs/keyring/latest/keyring/v1/) | Handle the macOS main loop and the Windows tray explicitly. Test the no-tray and locked-keyring cases. |

GPUI is selected. Validate the remaining candidates and pin tested versions and native binaries during the [first experiments](roadmap.md). In particular, a stream with read-ahead does not establish a disk limit.

## GPUI desktop interface

Keep GPUI types in the desktop crate. A root view owns navigation, the selected profile and modal state. Child views render Home, Discover, details, playback controls, downloads and settings. Use reusable poster cards and episode rows with stable work IDs. Virtualize large lists and decode artwork outside the UI thread.

Use [GPUI views and actions](https://gpui.rs/) to bind cards, menus and keyboard shortcuts to the same commands. Apply background events on the UI thread and notify affected views. Keep frequent playback updates out of the catalog. Preserve shelf scroll position and restore keyboard focus when returning from fullscreen.

GPUI owns the interface and libmpv owns native HDR presentation, in the same window. libmpv presents into a native surface that GPUI lays out: a disabled child `HWND` on Windows. On macOS it is an `NSView` in GPUI's `NativeView`. Upstream mpv ignores `wid` on macOS, so Torflix builds libmpv with [a small patch](../tools/mpv-macos/wid-embedding.patch) that adds mpv's Metal view to the host view, and the macOS app must ship that build. On Windows Torflix vendors GPUI's Direct3D renderer with one change, so GPUI composites above child windows. The player's controls and panels float over the video, which never resizes for them. See [vendor/README.md](../vendor/README.md). Fullscreen belongs to the app window. The [GPUI probe](gpui-probe.md#native-window-handoff) records the handoff for each platform. Validate focus, display changes and tray restoration together on each OS. GPUI is pinned to `=0.3.0` because [its pre-1.0 API can change](https://docs.rs/gpui/latest/gpui/). Generate platform icons from the [Torflix SVG](../assets/torflix.svg).

## Proposed repository layout

The desktop, core, store, player, torrent and providers crates exist since [stage 1](desktop.md). The store keeps its migrations in `crates/store/migrations`. Create the rest of the layout as features land.

```text
torflix/
  Cargo.toml                   workspace dependencies, profiles and lints
  Cargo.lock                   reproducible application build
  assets/                      icons, fonts and bundled artwork
  docs/                        plan, architecture, roadmap, sync, updates and decision records
  crates/
    desktop/src/               binary, dependency wiring, app lifecycle
      main.rs
      platform/                tray, notifications, keyring, paths, single instance
      ui/                      GPUI views, reusable components, actions and keymaps
    core/src/                  domain types, deterministic policies and use cases
      model/                   profile, title, episode, release, track, progress, settings
      policy/                  matching, ranking, languages, completion, prefetch
      app/                     commands, events, sessions, scheduler, cancellation
      ports/                   provider, player, byte source, repository, clock, sync
    player/src/                safe libmpv adapter
      ffi.rs                   narrow unsafe boundary and lifetime rules
      output/                  HDR surfaces, display detection and per-OS adapters
      framing.rs               crop, zoom, pan and subtitle-safe bounds
      stream.rs                synchronous player callbacks to async byte source
      events.rs                session-tagged player state and track observations
    torrent/src/               engine adapter, metadata, file selection, priorities
      cache/                   reservations, piece store, verification, recovery
      downloads/               permanent files, verification, pause and resume
    providers/src/             catalog, release search, feeds, subtitles, HTTP policy
    store/                     SQLite worker, repositories and migrations/
    sync-protocol/src/         versioned watch-state messages shared by client and server
    sync-client/src/           pairing, queued changes, retries and reconciliation
    sync-server/               optional VPS binary, API, device access and migrations
    recommend/                 chooses suggestions from the series index, the model file
                               and TMDB's lists, measures them, and reads histories
                               exported by other services
    catalog/                   makes and keeps the series index: sources, identities,
                               researched descriptions, text encoder, maintenance
    updater/                   release discovery, verification, staging and install helpers
  deploy/sync/                 service, reverse proxy and backup examples
  tests/fixtures/              small licensed media, torrent manifests, API responses
  crates/desktop/tests/        end-to-end scenarios using fake providers and peers
  tools/recommender/           trains the model file, which is not in the repository
  tools/catalog/               the monthly run, its schedule and the agent's prompt
  packaging/                   windows/, macos/, third-party notices
  .github/workflows/           CI checks and tagged desktop release pipeline
```

Name the packages `torflix-*`. The core defines the contracts and never imports the UI, database, provider clients, engine or native player. Adapters depend on the core. The desktop binary constructs them. The player accepts any seekable byte source, so tests can substitute a local file or a deliberately slow reader. Keep matching, history and prefetch as modules until they need a separate dependency boundary.

## Threading and playback

1. The main thread owns the app window, tray and native surface lifecycle. The UI sends typed commands and reads immutable snapshots. Playback can occupy its own in-process native window. Keep the same shortcuts, controls and navigation in fullscreen and windowed modes.
2. A player control worker sends asynchronous libmpv commands and drains events. Tag each load with a generation and profile. Ignore position, EOF and error events belonging to a retired load. Respect each output backend's thread requirements.
3. A Tokio runtime handles provider requests, torrent work, deadlines and jobs. A dedicated SQLite worker handles transactions. Coalesce progress and bandwidth samples. Never discard stop, error or completion events.
4. Register a private, read-only libmpv protocol with an opaque session token. The open callback resolves only live tokens. Size comes from the selected file. Reads at a file offset wait on the media worker for verified bytes. A missing piece means waiting, a timeout means a recoverable error, and only the true end returns EOF. Seek changes the cursor and priorities, including requests for indexes at the end of a file.
5. Cancellation wakes blocked reads. Never call libmpv from a stream callback or hold a shared lock while waiting on I/O. Retain callback state until close. On quit, checkpoint progress, cancel jobs and reads, release presentation resources on their owner thread, destroy the player, then drain engine and database workers.

### Session contract

```text
Idle -> Resolving -> Buffering -> Playing <-> Paused
                         ^           |
                         +-- Seeking-+
Playing or Paused -> Switching -> Playing or Paused
Any active state -> Recoverable error -> Retry / Choose source / Stop
Any active state -> Stopping -> Idle
```

The command layer handles play, pause, seek, change release, select tracks, follow, mark watched, retry and quit. The UI observes the resolved title, actual tracks, playback time, verified buffer, job state and actionable errors. A requested position is provisional until the player confirms it.

## 4K, HDR and ultrawide playback

Detect the active display, actual viewport, HDR capability and current mode, available hardware decoders and presentation backend at play time. Probe the file for resolution, bit depth, codec, transfer function, primaries and HDR metadata. Reevaluate on monitor changes, fullscreen, wake and source switch. Save preferences, never a hardcoded monitor model. Leave OS-wide display settings alone.

Start with libmpv managing a native video surface in the same process. Use a dedicated playback window when embedding cannot preserve HDR. Keep interaction in Rust through player commands, input events and an on-screen display for controls. Validate pointer input, focus, keyboard shortcuts, subtitle composition and HDR together. [Native embedding differs across systems](https://github.com/mpv-player/mpv-examples/blob/master/libmpv/README.md). An ordinary SDR GUI texture is insufficient evidence of HDR output.

| Target | First path to test | What must be verified |
| --- | --- | --- |
| Windows | D3D11 hardware decode and gpu-next with D3D11 output | Active display in HDR mode, correct swapchain color space, highlights and black levels on the 3440×1440 HDR10 desktop with RTX 4070 Ti. |
| macOS | VideoToolbox decode and an EDR-capable native surface | Verify the actual linked build supports the presentation path on Apple silicon. If the standalone Cocoa path is unavailable to libmpv, test an app-owned [Metal EDR layer](https://developer.apple.com/documentation/metal/displaying-hdr-content-in-a-metal-layer) with an appropriate high-precision frame path. |

The [mpv output options](https://mpv.io/manual/master/#options-target-colorspace-hint) describe platform-dependent color signaling. Prove the complete path on hardware. If a linked player cannot deliver HDR reliably, evaluate a Rust-controlled FFmpeg and libplacebo presentation adapter for that platform before freezing the player contract. This is a substantial contingency, including audio sync, subtitle composition and frame pacing.

In Auto, prefer hardware decoding and preserve HDR on verified capable outputs. Otherwise tone-map to SDR and show the reason. Distinguish HDR source, verified HDR output, SDR tone mapping and unknown output in playback info. Check source and output independently when ranking releases. A 2160p source remains selectable on a lower-resolution screen. Show Dolby Vision through its HDR10 version where it has one. A release without one plays through its metadata, [as measured](playback-probe.md#dolby-vision-only), and a file that lacks it is given up rather than shown in the wrong colours.

### Removing double letterboxing

Provide Fit, Fill, a cut for encoded bars, adjustable zoom, pan and one-step Reset. Preserve aspect ratio. Fit shows the entire frame. Fill can trim real image content, so make it explicit. For manual crop, expose four edges and a centered preview. Use the video output's [crop and zoom controls](https://mpv.io/manual/master/#options-video-crop) to retain hardware decoding. Apply crop in source pixels before fitting to the viewport. Apply user zoom relative to that fit.

For example, a 3840×2160 file with 276 black rows above and below has a 3840×1608 picture. Fitting the whole file on 3440×1440 shows only 2560×1072 of picture. Cropping those rows first fits the picture at about 3439×1440 with no distortion. A roughly 1.34× manual zoom gives a similar result for this specific encode.

The Details panel (I) holds this under Fit, Fill and Reset. **Cut black bars** opens buttons for the shapes films and series come in (4:3, 16:9, 1.85:1, 2:1, 2.20:1, 2.35:1 and 2.39:1), each cut from the middle of the whole frame, and **Find and cut black bars**, which is also the B key. The panel says what is cut, for example "Cut to 2.39:1: 276 px off the top and bottom". Reset (R) undoes any of them. **Crop, zoom and move** has the four edges for a cut by hand, and stays the way out when the search cannot tell.

#### Finding the bars

The search (`crates/player/src/bars.rs`) looks at decoded pictures, never at the file's stated size. They come from a second libmpv without a window, the one behind the [seek bar's pictures](desktop.md), at the frame's full size, so the player that plays is not touched: its decoder, colours and HDR output stay as they are, and the cut is the video output's own crop.

- **Where it looks.** At what plays now and at 30 places from 3% to 93% of the film, which leaves out the first logos and the end credits. In a stream most of these may not have arrived. Reads of a missing part fail at once and nothing is fetched. With fewer than 12 pictures it looks at 12 more places, 15 seconds apart, around the place that plays. It stops as soon as something shows at every edge, and after 20 seconds answers from what it has seen. For a 4K HDR film on the Windows desktop that takes 4 to 8 seconds, and longer where Windows keeps the app on the efficiency cores.
- **What it cuts.** The least black any of the pictures has at each edge, so the largest picture seen stays whole. A film with a few taller sequences keeps room for them, unless the search met none of them.
- **When it cuts.** Only an edge at which at least four pictures, and a quarter of them, end at the same line, no further in than a quarter of the frame. One edge in doubt leaves all four uncut: a film's pictures reach the edges that have no bar, a title on black does not. Night scenes, fades and logos are black to the edge too, but end anywhere. A picture that is all black says nothing. Bars thinner than 1% of the frame are left alone. Files in Dolby Vision only are looked at in the wrong colours, in which black is still black.
- **What sits inside the bars**, such as burned-in subtitles or a channel's logo, counts as picture where the search meets it and stays in view. The panel then says so, and a shape button cuts it off.
- **What it says.** No bars, too little has arrived, or too dark to tell. It cuts nothing then.

libmpv lays subtitles out in what is left after a cut. Text subtitles, styled ones and Blu-ray's pictures, those placed in the lower bar included, stay in view with Fit and with Fill, in a wide and in a narrow window. Shift+Up and Shift+Down still move them.

Nothing remembers a cut: see [Framing](home-recommendations.md#framing).

## Catalog, discovery and identity

Keep three questions independent. What is the episode? Which releases claim to contain it? Which bytes can the player read now?

| Contract | Input | Output |
| --- | --- | --- |
| Catalog | Text, provider ID or followed series | Normalized movies, series, seasons, episodes, dates, artwork and external IDs |
| Release provider | Title aliases, year, episode coordinates or external IDs | Paginated candidates with source, magnet or metainfo, claimed quality, language and availability hints |
| Feed importer | Feed URL, prior ETag and modification time | Changed candidates through the same normalization path |
| Resolver | Candidate and intended movie or episode | Torrent identity, file index, confidence, edition, estimated bitrate and matching sidecars |
| Subtitle provider | External IDs, episode, languages, release name and optional file hash | Ranked subtitle descriptors, then a separately requested download |

Compile provider adapters into the app. Each declares search, feed, ID lookup and credential capabilities. Use per-host concurrency limits, timeouts, conditional requests, backoff and provider cooldowns. Surface partial results as they arrive. Cache negative results briefly and keep the last successful catalog visible offline.

1. Give each title and episode a stable local ID. Map external IDs separately. Allow unmatched manual imports to keep progress under a provisional ID and merge it transactionally after confirmation.
2. Normalize title aliases, year, season and episode, edition, language and quality. Keep unknown values unknown. Dates stored without a time remain dates. Distinguish specials, season packs, multi-episode files and ambiguous remakes.
3. Deduplicate identical torrents by info hash within compatible privacy scopes. Retain source provenance and isolate private credentials. Resolve metadata for a few top candidates, then match the file index to the intended work. Skip samples, extras, executables and unrelated episodes. Save user corrections. Do not automatically queue low-confidence matches.
4. Query all enabled search providers concurrently under a deadline. Filter for a supported file and edition. Score resolution and HDR separately, then usable audio, credible availability, sufficient throughput and cached bytes. Treat tracker counts and filenames as hints. Re-rank using observed tracks, color metadata, dimensions and download rate. Always offer manual source choice and show why a fallback was selected.
5. Store progress against the work. Store byte ranges, measured tracks, subtitle offsets and probe results against the release file. Multi-episode files require known boundaries or explicit user mapping before automatic completion can advance individual episodes.

## Durable state

Use platform application-data, cache and log directories. Keep the database outside disposable storage. Enable foreign keys, versioned migrations and transactional writes. Back up the database before destructive migrations. A single-instance lock prevents two schedulers writing the same cache.

| Tables | Keys and purpose |
| --- | --- |
| `works`, `external_ids`, `episodes` | Local ID, kind, parent series, season, episode, title, original language, date or UTC instant, metadata revision. Unique provider, type and external ID. |
| `profiles`, `follows`, `progress`, `watch_events` | Local profile ID and display name. Key history and follows by profile and work. Store position and duration in milliseconds, completion, last release, last played time and explicit user actions. |
| `sync_links`, `sync_versions`, `sync_outbox` | Optional profile pairing, keyring reference, last accepted revision per work and pending operations. Write local progress and its queued update atomically. |
| `providers`, `feeds`, `releases`, `release_files`, `matches` | Provider state and keyring references, feed cursor, torrent identity, file index and size, probe data, work mapping, confidence and manual override. |
| `preferences`, `track_rules`, `subtitle_matches`, `framing` | Device settings and profile defaults, ordered language lists, series rules, per-release sync offsets, subtitle references and crop by profile, release and display shape. |
| `downloads`, `download_owners` | Stable download ID, selected files, location, verified ranges, total size, state and profiles retaining a copy. Detect moved or missing files. |
| `jobs`, `notifications` | Unique job key, next attempt, lease expiry, retry count, last error and notification deduplication key. Index due jobs by time. |
| `cache_entries`, `prefetch_plans` | Torrent and piece index, byte count, last access, verification state, target release, required ranges and expiry. Rebuildable from actual cache contents. |

Each installation works independently. Switching profile flushes the previous session and stops its playback. Scope watch state, recommendations, overrides and notifications to that profile. Share catalog metadata, device limits and identical media bytes across the installation. Deduplicate transfer jobs by release and range, keeping a set of interested profiles. Cancel the transfer only when none still needs it. Profiles separate preferences, without providing access control for users sharing an OS account.

Persist on an interval during playback and immediately after a confirmed seek, pause, switch, stop or quit. Update completion and enqueue the next-episode evaluation in one transaction. An explicit mark-unwatched operation invalidates stale player checkpoints. On restart expire abandoned leases, reconcile the cache, then run overdue jobs once with jitter.

## Background work

One durable queue runs while the app is active, including the tray. Schedule catalog refresh, feed refresh, source lookup, availability check, prefetch, eviction and notification separately. Deduplicate by task type, target, release where applicable and policy revision. A changed follow, language preference, quality or budget cancels obsolete work. Reuse valid pieces when a pending job becomes foreground playback.

- At startup, on wake and after reconnection, check due work. Respect retry deadlines, rate limits and offline settings. A date change reschedules future checks. A passed air date alone never marks an episode playable.
- Keep the next unwatched regular episode of each followed show eligible. Rank the currently watched series first, then recent activity and new releases. A newly released later episode can trigger a notification without displacing an earlier unwatched one.
- Distinguish scheduled, source found, verified playable start, partial prefetch, target cached, stale and unavailable. Recompute readiness after eviction and on restart. A notification is unique per episode and event type, regardless of how many sources report it.
- Tray actions restore the window, pause background transfers or quit. If a tray icon cannot be reached, keep the window accessible in the taskbar or dock. Quit disables all polling and peer activity. There is no startup agent or OS-scheduled job.

## Streaming, offline storage and prefetch

### Byte ownership

Use three retention classes. The configured media cache target covers reusable pieces and prefetched starts. The current movie or episode can borrow additional disk until playback ends. Explicit offline downloads have their own location and never count against the cache, including while incomplete. Keep artwork, downloaded subtitle cache and player RAM under separate disclosed limits. Disable any redundant player disk cache and engine output copies. Reserve disk before accepting writes and account for temporary files. Maintain a free-space floor on each volume.

For a selected file, translate its offset into the torrent address space, then request every intersecting piece. A [BitTorrent v1 piece can span two files](https://www.bittorrent.org/beps/bep_0003.html). Verify the entire piece, expose only the selected slice and charge the piece once. Use opaque cache keys independent of torrent paths. Advertise only formats and torrent versions validated by the engine tests.

1. Prioritize blocked player reads and seeks, required headers or indexes, forward buffer, requested quality switch, explicit downloads, then speculative episode starts. A seek redirects urgent requests. Limit speculative work to one transfer, and to the episodes and the share of the cache that [preparation](following-preparation.md#how-much-is-prepared) allows.
2. Reserve space before dispatch. Keep idle and speculative allocations plus reservations within the target. Pin active data and count each physical piece once. Show any active overage separately. Permit only the selected file, associated tracks, necessary boundary pieces and short-lived switch data to exceed the target. Never expand a whole season pack on that basis.
3. Prefer a per-session working directory and whole inactive entry eviction. On stop, episode advance, completed switch or crash recovery, detach the retired torrent, wait for readers and uploads, invalidate its resume claims, then retain only what fits. Evict expired entries and least recently used inactive entries first. Never unlink pieces behind a live engine. If a season pack is still active, rebuild its selection or close and reopen it before reclaiming files.
4. If space is tight, stop prefetch, pause downloads, shrink read-ahead and reclaim inactive data. If the free-space floor would be crossed, pause safely and offer a smaller release, another location or storage cleanup. Report pending shrinkage until active pins drain.
5. After a crash, discard unverified writes and stale reservations. Recheck retained pieces against metainfo. Clearing disposable data removes readiness, never downloads, history, follows or settings.

**Engine decision.** Active overage removes the need for live rolling eviction. The remaining challenge is stopping background acquisition exactly enough to respect the cache. [Upstream streaming code](https://github.com/ikatson/rqbit/blob/main/crates/librqbit/src/torrent_state/streaming.rs) prioritizes reads. Test whether it can confine requests to a window and quiesce with bounded in-flight writes. If necessary evaluate [configurable read-ahead](https://docs.rs/streamforge-librqbit/latest/librqbit/struct.ManagedTorrent.html) and [restricted acquisition](https://docs.rs/streamforge-librqbit/latest/librqbit/struct.AddTorrentOptions.html) in the streaming fork or make a narrow upstream change. Keep storage reservations authoritative. Do not ship unbounded automatic transfers.

### Explicit offline downloads

Choose the release, files, audio and subtitle assets before starting. Estimate the remaining space, validate the chosen volume and reserve space separately. Reuse verified cache data by copying or promoting it, charging temporary duplicate bytes to actual free space. One torrent owner coordinates playback, prefetch and downloads of the same release. Never mutate or delete a completed download during cache cleanup.

Write to a partial destination and resume after restart. Verify all selected data, save local metadata and subtitle assets, then commit the final name on the destination volume. Offline playback uses the same player with a local byte source and no peer or provider calls. Prefer an existing matching download at play time. A missing drive produces a reconnect or locate action. Removing the last profile's retained copy requires an explicit delete. Removing a profile alone must preserve files.

### Preparing the next episode

Resolve the exact file at the preferred quality. Fetch container initialization data and indexes, including tail reads if needed. Use time-to-byte mappings from a demux probe when available. For a first estimate use average bitrate times target seconds divided by eight, rounded to entire pieces. At 8 Mbit/s, three minutes is about 180 MB before indexes and rounding. Variable bitrate makes this estimate unreliable on its own.

Record the ranges needed for startup and the contiguous playable time established by the probe. Include selected audio and subtitle dependencies. Label an estimate as partial until verified. If a probe cannot establish coverage within its byte and time budget, retain a useful prefix and report unknown duration. Never allow a probe to scan the whole movie just to prepare an intro. Stop at the first of the target, quota, timeout or cancellation. Recheck that the ranges are present before showing readiness.

### Quality changes

A resolution choice selects another encode of the same work. Never apply a byte offset or numeric track ID from one file to another.

1. Keep the current source active while resolving the target. Prefer the same edition and episode boundaries. Compare runtime, chapter markers and edition tags. Duration alone cannot establish alignment. Ask before switching an uncertain cut and offer to start from the beginning.
2. Probe the new file and warm the region around the current presentation time, including the preceding keyframe. The two sources can temporarily share the active exception. If disk headroom is insufficient, offer a pause-and-reload switch or let the viewer cancel.
3. At handoff, snapshot the latest confirmed media time, pause state, speed and semantic track choices. Suppress completion from the old load, reopen, seek to the timestamp, reselect tracks and reapply release-specific subtitle timing. Resume only after the new frame is confirmed.
4. Retain the previous source and enough rollback data until success when space allows. On failure restore it at the saved position, show the reason and offer retry. When paused, stay paused. A one-time switch never rewrites the global preference.

## Audio and subtitles

Normalize language tags and aliases. Match per-session overrides first, then saved series rules, then the global ordered lists. Within a language prefer the desired region, main dialogue and the default track over commentary or descriptions unless requested. Resolve “original” using known metadata. Unknown language stays selectable.

Evaluate subtitle visibility **after** audio selection and again on audio changes. Respect a manual Off choice. In automatic mode, prefer full subtitles when the spoken language is outside the viewer's understood list and a matching forced track otherwise. Forced-only mode never silently substitutes full dialogue. Missing or untagged audio can prompt once. Rank forced, full and accessibility captions separately.

Inspect embedded tracks and matching torrent sidecars first. If the desired track is missing and online lookup is enabled, try cached matches, then search all enabled subtitle providers concurrently by external ID, episode, release and requested languages. Use a supported file hash only when required ranges are already available or cheap to fetch. Deduplicate and compare language, episode, forced or accessibility flags, edition, release group, frame rate and ratings. Download one strong match, offer alternatives for uncertain results, and remember manual delay per file and subtitle. A provider outage or exhausted quota never blocks playback.

## Privacy and failure boundaries

- Explain peer IP visibility, uploads and the network effects of automatic prefetch before enabling transfers. Provide upload and download limits, background pause and a clear exit action. Stop participation when work finishes by default. Treat private torrent handling as an explicit engine capability subject to [BEP 27](https://www.bittorrent.org/beps/bep_0027.html).
- Provider queries can reveal a title, release name or file hash. Keep detailed viewing events local. Only paired profiles exchange the limited [watch-state record](sync.md). Store credentials and sensitive feed or tracker URLs in the OS credential store. If unavailable, offer session-only entry. Redact tokens, magnets, sensitive paths, peer addresses and titles from default logs.
- Constrain URI schemes, redirects, response sizes, archive expansion and XML parsing. Reject path traversal and executable payloads. Disable automatic player config, scripts, playlists and unrelated external resource loading. Supply only approved media and subtitle inputs.
- Surface separate errors for unavailable peers, mismatched files, codec failure, invalid credentials, rate limits, disk pressure and database recovery. Give each a retry, fallback or settings action. Keep a local diagnostic view of transfer speed, stalls, cache use, failed jobs and provider health.
