# Stage 1 desktop foundation and local playback

This is stage 1 of the [roadmap](roadmap.md). The desktop app now keeps history and settings in SQLite, separates profiles, and resumes local files where each profile stopped. It builds on the [GPUI probe](gpui-probe.md), whose window, player page and native video handoff are unchanged.

## Workspace

| Crate | Holds |
| --- | --- |
| `torflix-core` | Profiles, works, progress, validated settings, the checkpoint and completion policy and track selection. No UI, database or native dependencies. |
| `torflix-store` | Versioned SQLite migrations and typed repositories, served by one worker thread. SQLite is bundled. |
| `torflix-player` | The libmpv adapter. It now takes the profile's volume, framing, subtitle position, audio languages and hardware decoding, reports tracks and says whether a session ended naturally or was stopped. |
| `torflix-media` | A video as something to read, with the formats Torflix plays. What the player and the logic below share without linking libmpv. |
| `torflix-app` | What Torflix does without a window: finding, choosing and checking sources, torrents, downloads, following and preparation, what Home shows, suggestions, credentials and sync. The [iPhone app](iphone.md) uses it too. |
| `torflix-desktop` | The binary. `platform/` holds the single-instance lock, logging, starting with Windows and the tray. `ui/` holds the GPUI views. |
| `torflix-torrent`, `torflix-providers` | Unchanged from phases 0B and 0C. |

## Build, run and test

Build libmpv as in the [playback probe](playback-probe.md#build-and-run), then:

```powershell
cargo build --release --locked
Copy-Item target/libmpv/libmpv-2.dll target/release/
./target/release/torflix-desktop.exe
```

Files named on the command line join the library. **Add files** (O) on Home does the same with the system file picker. Only `.mkv` and `.mp4` files are accepted. Torrents and magnets named on the command line, and **Add torrent** (I), import them as described in the [stage 2 guide](torrent-playback.md).

| Option | Effect |
| --- | --- |
| `--profile NAME` | Open with this profile, creating it if needed. `--play` requires it. |
| `--data-dir DIR` | Keep the database, cache and logs under one folder instead of the platform directories. Useful for probes and side-by-side checks. |
| `--hidden` | Windows only. Start in the tray with no window, as [Start with Windows](#starting-with-windows) does. |

The other options are listed in the [GPUI probe](gpui-probe.md#build-and-run).

`cargo test --workspace --locked` runs everything headless. On Windows the test binaries load `libmpv-2.dll`, so put `target/libmpv` on `PATH` first. [CI](../.github/workflows/ci.yml) runs formatting, Clippy with warnings denied, the tests and a build on self-hosted Windows and macOS runners. It uses the same Windows libmpv archive, checked by SHA-256, and Homebrew's libmpv on macOS. [CI builds and caches](ci.md) describes the runners and the shared build directory.

## Where data lives

| | History and settings | Disposable cache | Logs |
| --- | --- | --- | --- |
| Windows | `%APPDATA%\Torflix\data` | `%LOCALAPPDATA%\Torflix\cache` | `%LOCALAPPDATA%\Torflix\logs` |
| macOS | `~/Library/Application Support/Torflix` | `~/Library/Caches/Torflix` | `~/Library/Logs/Torflix` |

The database is `torflix.db` in the first folder, outside the cache, so clearing disposable data never removes history or settings. Torrent pieces go to `media` in the cache folder, and the shaders libmpv compiled for the video to `shaders`. The [series catalog](catalog.md) and the recommendation model, both optional, are `catalog` and `recommender.safetensors` beside the database. Settings lists these folders.

The database uses WAL and foreign keys. Migrations are numbered SQL files in `crates/store/migrations`, applied in order, each in its own transaction, with the version in SQLite's `user_version`. Before upgrading a database that already has data, Torflix copies it to `torflix.db.vN.bak` with `VACUUM INTO`. A database from a newer Torflix is refused with a message to update.

One worker thread owns the connection. Each request runs in a transaction, and an error rolls it back. The interface sends requests and applies replies, so it never waits on disk.

## One instance

At startup Torflix locks `torflix.lock` in the data folder. The operating system releases the lock when the process ends, including after a crash.

A second launch with the same data folder makes the running Torflix show its window, as **Show Torflix** in the tray menu does: out of the tray, restored if minimized, in front and focused. It logs that Torflix is already running and exits with status 0. With `--background` or `--hidden` it leaves the window as it is. It does not hand over files or torrents named on its command line: the window still comes forward, but the second launch logs that they were not opened and exits with status 3. It also exits with status 3 if it could not ask the running Torflix.

On Windows the request is a named event, called after the lock file's identity on its volume, so it reaches only the process that holds that data folder. The second launch passes on its right to take the foreground first. On macOS it is a connection to `torflix.sock` in the data folder. Opening the app bundle again does not get that far, because macOS activates the running app itself.

A Torflix that is quitting hides its window at once and may take a moment to end a film or stop a transfer. It waits ten seconds at most for them, and ends itself after thirty whatever holds it: how far the film came is saved, and what a transfer had written is checked again when it is used next. It leaves `torflix.quitting` beside the lock meanwhile, and a launch that finds it waits up to a minute for the lock and opens, instead of asking for a window that is on its way out. Not while it restarts to update: then it comes back by itself. On macOS that is for a launch of the program itself: opening the bundle again activates the one that is quitting, and it has to be opened once more when that is gone, as a rule within half a second.

## Starting with Windows

Settings › This device › **Start with Windows, in the tray** starts Torflix when the viewer signs in to Windows, with `--hidden`: no window opens and nothing takes the focus, while [background work](following-preparation.md) and update checks run as usual. A click on the tray icon opens the window, and so does starting Torflix again. If the tray icon cannot be made, or with `--no-tray`, a hidden start shows its window instead, behind the focused one, because nothing on screen could open it. If Windows itself does not show the icon, starting Torflix again opens the window.

The setting is off by default. Only a copy installed from a package offers it, and only without `--data-dir`, so a development build, a test or a probe never registers itself. macOS does not have the setting.

The only record is Windows' own, the value `Torflix` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which needs no administrator rights. Windows keeps a switch-off in Task Manager or Windows' Settings beside it, in `Explorer\StartupApproved\Run`. The setting is read from both whenever it is drawn, so it shows off when Windows will not start Torflix. Turning it on in Torflix undoes a switch-off in Windows. Turning it off removes the entry.

An update replaces the application folder in place, so the entry stays right. If its folder was moved, the next start from the new place registers that. The uninstaller removes the entry. An uninstaller from 0.7.1 or earlier does not, because updates leave the uninstaller as it was installed: the entry then names a program that is gone, and Windows skips it. Turn the setting off first, or run the newest installer once.

A hidden start of a version still [on trial](desktop-updates.md#how-it-works) draws nothing, so it neither confirms the version nor counts as a failed start.

## Logs

Logs go to `torflix.log`, which rolls over to `torflix.1.log` at 5 MiB. Warnings and errors also go to stderr. `TORFLIX_LOG` sets the level (`error`, `warn`, `info`, `debug` or `trace`, `info` by default). Other crates log only warnings and errors.

Titles are wrapped as sensitive where they are logged and appear as `<redacted>`. Every line also passes through a filter that replaces magnet links, URL paths and queries, credentials in URLs, secret parameters such as `api_key=` or `token=`, file paths, IPv4 and bracketed IPv6 addresses and hex strings of 32 or more characters. `TORFLIX_LOG_SENSITIVE=1` turns both off for a local debugging session. The filter is a safety net. It cannot recognize a title that was not wrapped.

## Profiles and settings

The profile picker opens at launch when there is more than one profile, and asks for a name when there are none. P on Home returns to it. Arrows choose and Enter opens. Names are 1 to 40 characters and unique regardless of case. Switching profile stops playback, saves its position and then loads the other profile's Home and settings. Delete a profile, on the picker or with the Delete key there, asks first and then removes the profile with its history, lists, ratings, settings and the downloads no other profile keeps. It also leaves [watch sync](watch-sync.md), where its other devices keep theirs. Profiles keep histories and preferences apart. They are not access control.

Each profile has its own playback settings: ordered spoken languages, languages it understands, subtitle mode and ordered subtitle languages, accessibility and online subtitle preferences ([stage 4](languages-downloads.md#language-preferences)), subtitle position, Fit or Fill and volume. The device has a media cache target, a download folder, closing to the tray, [starting with Windows](#starting-with-windows) and hardware decoding. [Stage 5](following-preparation.md#settings) adds preparation and notification choices for the profile, and pausing and limiting background work for the device. Every change is validated and saved at once. An invalid value is refused with a notice. A field that is unreadable or out of range in the database falls back to its default alone, and the rest are kept. Changes apply from the next title played, except the subtitles' position and size, which what plays now follows at once.

## The bar and the pointer

The bar shows while the pointer is at the bottom of the page and goes as the pointer leaves, also after a press on it: a control pressed with the mouse gives the keys back to the picture, so Space pauses. One reached with Tab keeps the keys and the bar. After a key the bar shows for three seconds.

In fullscreen the pointer hides after three seconds without a movement or a press, and the bar it rested on with it. Windows asks a window for its pointer whenever something changes beneath it, with the mouse at rest too, and GPUI then shows it. [`cursor.rs`](../crates/desktop/src/platform/cursor.rs) answers first until the mouse has moved.

Subtitles stand above the bar while it is there. Shift+Up and Shift+Down, and Raise and Lower in the Subtitles panel, move them for good: the position is the profile's.

## The seek bar

The time over the seek bar comes with a small picture of the film there, while the pointer is on the bar and while it is dragged. A second libmpv without a window, sound or subtitles takes it (`torflix_player::Pictures`): it decodes one picture at a time in software, always the place asked for last, and at the last key frame before it, so the picture can be a few seconds early in a film with few of them. That takes about a tenth of a second for a 4K film. HDR is brought into SDR's colours, near enough to tell scenes apart. Files in Dolby Vision only (profile 5) have no pictures: this second player has no renderer, and cannot read their colours.

Pictures come only from what is on this computer. A download has them everywhere. A stream has them where its pieces have arrived (`Engine::held` reads those beside the player's own stream), and elsewhere the bar shows the time alone. A picture never has anything fetched, since that would take from what the player waits for. The last 64 are kept while the title plays, and the file is closed ten seconds after the pointer left the bar.

## Playback history

A session reads the profile's history before opening the file and resumes at the saved position. While it plays, progress is saved every 10 seconds of playback, and at once after a pause, a confirmed seek, completion, stop, end of file, profile switch or quit. A crash therefore loses at most one checkpoint interval.

A title is complete when at least 5 seconds of uninterrupted playback carry it into its final 5% or to its natural end. A run counts only the time that really passed, so a short jump to the end adds nothing. A jump of more than 1.5 seconds beyond the elapsed time counts as a seek and starts a new run. Seeking into the credits alone never completes a title. Completion sets the watched flag and resets the resume position, so the next play starts over. Watching it again keeps the flag.

Continue Watching lists partly watched titles, most recent first. Library lists every saved title with this profile's progress. M marks the selected title watched or unwatched. A mark clears its resume position and raises the history's revision. Checkpoints carry the revision read at the start of playback, and the store ignores any that are older, so playback that began before a mark cannot undo it. A title cannot be marked while it plays.

Every start, stop, completion and mark is recorded in `watch_events`.

## Tracks

When the player first lists the tracks, the profile's preferences choose them. Audio prefers the first spoken language the file has, then main dialogue over commentary or description, then the default track. In Auto, audio the profile understands gets only forced subtitles, and other audio gets full subtitles in the first subtitle language the file has. Untagged audio counts as understood. Forced only never falls back to full dialogue. Always prefers full subtitles. L and V open the audio and subtitle panels over the video. Changing the audio there moves Auto subtitles with it, and a subtitle choice, Off included, holds for the rest of the session. A subtitle file of the release that arrives after the video has started is listed when it comes, and shown if Auto wants it and nothing is shown yet. [Stage 4](languages-downloads.md#while-a-title-plays) adds series choices, delays, subtitle files and online subtitles.

## Credentials

Provider keys go to the system credential store: Credential Manager on Windows and the login Keychain on macOS. Torflix checks the store at startup. If it is missing or locked, or refuses a write, the key is kept in memory until Torflix quits, and Settings says so. Keys never go to the database or the logs, and the field never exposes its value to screen readers. Settings accepts a TMDB read access token, which [Discover](catalog-sources.md#discover) uses, and a SubDL key and OpenSubtitles login for [online subtitles](languages-downloads.md#online-subtitles).

## Keys

On Home, in addition to the [GPUI probe keys](gpui-probe.md#keys):

| Key | Action |
| --- | --- |
| O | Add files to the library |
| P | Switch profile |
| S | Settings. Escape returns to Home. |
| M | Mark the selected title watched or unwatched |
| I | Add a torrent or magnet link |
| E | Correct the selected title, match it to a film or series, or replace its torrent |
| D | Discover movies and series, and their sources ([stage 3](catalog-sources.md)) |
| W | Download the selected torrent title for offline viewing ([stage 4](languages-downloads.md#downloads)) |
| G | Downloads |
| A | Activity: followed series, background work and disk space ([stage 5](following-preparation.md#activity)) |

On the player page L and V open the audio and subtitle menus, O the title's other sources, and Z and X move the subtitle delay.

## Shutdown

Quitting from the tray, or closing the window when it does not hide to the tray, stops [background work](following-preparation.md), stops playback, waits for libmpv to leave the native surface, saves the final position, finishes queued database writes, checkpoints the WAL and closes the database, then exits.

## Evidence and limits

- The stage's pass criterion is checked without a display. `crates/store/tests/two_profiles.rs` plays one file as two profiles with different settings, kills the first session without a final checkpoint, restarts from the database file and checks that each resumes within one checkpoint interval with its own settings. A seek into the credits leaves the title incomplete, and later playing through the final 5% completes it for that profile alone.
- `crates/desktop/src/ui/home/tests.rs` drives the same flow through the window on GPUI's test platform: naming the first profile, choosing with arrows, separate progress and settings after a switch, checkpoints reaching the store while playing, the credits seek, marks, a mark winning over older playback, the track policy, refusing an invalid setting, a pasted key staying out of the accessibility tree and quitting that saves before closing the database. They use a store that answers on the calling thread, so the tests are deterministic.
- Not yet checked on a real display: the new pages on Windows and macOS, the file picker, keyring access on macOS, and a ten-minute run that resumes after a restart with libmpv.
- The text field has no selection, cursor movement or IME composition. Settings rows are mouse and screen reader controls without their own keyboard focus yet.
