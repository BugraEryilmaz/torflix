# Stage 5 following, notifications and preparation

This is stage 5 of the [roadmap](roadmap.md#5-following-notifications-and-preparation). A profile can now follow a series. While Torflix runs, with its window open, minimized or hidden in the tray, it keeps followed schedules fresh, looks for each next episode once it airs, says when one has a source, and can save its first minutes, or [all of it](#how-much-is-prepared), in the media cache so it starts at once. The Activity page shows where each series stands and where the disk space goes. It builds on the [stage 3 catalog and sources](catalog-sources.md) and the [stage 4 downloads](languages-downloads.md#downloads).

Nothing runs while Torflix is closed. There is no service, launch agent or scheduled task. On Windows, Torflix can [start in the tray at sign-in](desktop.md#starting-with-windows).

## Following a series

A series' page in Discover has a **Following** section:

- **Follow** adds the series to the profile's follows. Pressing it again stops following. The profile's watched marks and history stay.
- **Prepare the next episode**: Profile default, On or Off. The default comes from Settings › Following › Preparation, which is off for a new profile.
- **Notify me** turns this series' notifications on or off.
- The next episode and its readiness, and the date it was listed with before, if a provider moved it.
- **Watched** corrects history for the selected episode: **Mark watched** or **Mark unwatched**, **Watched up to here**, which marks every regular episode up to it, and **Mark season watched**. Watched episodes show ✓ in the list.

Once a profile has watched two episodes of a series it does not follow, Torflix [offers to follow it](#the-offer-to-follow).

Marks are kept in `episode_marks` by catalog title and episode, so an episode can be marked before Torflix has any source for it. An episode with a library title is also marked like **M** on Home, so its resume position clears. An episode counts as watched if either its history or its mark says so.

The next episode is the first regular episode after the last one watched, crossing into the next season. Specials and unnumbered episodes are never next. A profile that has watched nothing starts at the first episode. Each profile has its own next episode.

## The offer to follow

A profile that has played two episodes of a series to their end is asked once whether to follow it: **Follow “Coastline”?**, with **Follow** and **No thanks**. The question is part of Home, above the large title, and scrolls with the page. It is never over the picture, and nothing waits for the answer. It is about one series at a time, the one played last first, and comes after the next episode while that is offered there, and after [how a finished title was](recommendations.md#when-a-title-was-finished). The series' own page does not ask: Follow is beside Play there, with what it is for.

The question stays, also after a restart, until it is answered. **Follow** does what Follow on the series' page does, with the profile's own choices for preparing and notifying. **No thanks** is kept for that profile and series, and so is stopping to follow one: neither is asked about again, and Follow stays on the series' page. Tab reaches both buttons from the bar at the top of the page, and Enter or Space presses them.

Only episodes finished by playing them in Torflix count, from the `completed` entries of `watch_events`, and only while they are still marked watched. Episodes marked watched, an imported history, what was seen elsewhere and what another device played do not. A title that is not matched to the catalog, or a series the viewer said they stopped, is not asked about.

Migration 14 adds `follow_declines`, the series each profile said no to. It takes in the series that had an episode announced to a profile that no longer follows them: those were stopped before stopping was kept.

## Schedules, feeds and searches

Background work runs as jobs in the `jobs` table, one per key, so the same check never runs twice at once and a restart picks up where the last run stopped.

- **Schedule.** Each followed series is looked up again from TMDB every 6 hours, and every hour within 2 days of an episode's air time. It needs the TMDB token from Settings. When a provider moves an episode, the date it was first listed with is kept and shown as "moved from" until the date moves back.
- **Search.** Once an episode airs, by its broadcast instant or, with only a date, from midnight UTC, the enabled source providers are searched for it, as **Find sources** does. Nothing is searched before. A confident match is recorded in `episode_finds` with its release name, quality and the providers that listed it, but no address, since a feed or endpoint address can carry a key. Without a confident match the search tries again after 30 minutes, then less often, up to every 6 hours. The newest aired episode is searched too, for profiles further behind.
- **Feeds.** Each feed from Settings › Source providers is checked every 30 minutes with its ETag and Last-Modified cursor, so an unchanged feed is not fetched again. A new item naming a followed series brings its waiting searches forward.
- **Backoff.** A failed check retries after 1 minute, then twice as long each time, up to 6 hours, and the Activity page shows the last error. Providers that are cooling down after failures are skipped, as in stage 3.
- **Startup and waking.** At start, jobs left running by a quit or crash are released, and overdue ones start within 5 seconds, spread so they do not all start at once. A gap of more than 3 minutes between the coordinator's ticks means the computer slept. Then every followed schedule is refreshed and prepared starts are checked again.

## Notifications

A confident match notifies each profile that follows the series and wants new-episode notifications, once per profile and episode, however many providers list it and however often it is found again. A prepared start notifies its owners once it is ready, and a finished download notifies the profiles that keep it. Each profile chooses which of the three it wants in Settings › Following, and each series can be silenced with **Notify me**.

Notifications are recorded in `notifications` with a key per profile, which is what keeps them from repeating. The OS shows them through `notify-rust`: a toast on Windows and the notification center on macOS. A profile that is not on screen gets a generic "There is something new for another profile", since others may be looking at the screen. The Activity page lists the profile's own, newest first, and opening it marks them read.

## Preparation

When a profile that prepares a series has an aired next episode, Torflix fetches it before it is played, as a start or whole:

1. **The torrent.** The search asks the confident matches for their torrents at once and reads the start of the best that answer, the way Play does. A release nobody seeds any more, one that holds no file that is the episode, and one whose swarm sends the start slower than the file plays are passed over; the first that plays is saved as the episode's library title with its source, as adding it from Find sources would. The reading takes the transfers, as playback does: it waits up to a minute for an episode whose first minute is on its way, then up to 40 seconds for the preparation it stopped to leave, and no preparation runs meanwhile. Only when that preparation has still not left is the torrent merely asked for. While playback or a download has the transfers, the torrent is only asked for and nothing is read. A season pack counts as one, prepared from its file for the episode alone. A torrent of several videos with none named for the episode is never prepared on a guess. This needs torrent transfers to be allowed, as playback does.
2. **The plan.** [How much is prepared](#how-much-is-prepared) and [the room there is](#room) decide between a start and the whole file. A start's first minutes are worked out from the file's size and runtime, or 8 Mbit/s when the runtime is unknown, plus 4 MiB for the header and the last 4 MiB, where Matroska and MP4 keep their index. One that would reach the end of the file is the whole file. Plans are stored in `prefetch_plans` by torrent and file, with the profiles that want it in `prefetch_owners`. When a plan grows or shrinks, an episode that played at once still does, and only what is missing is fetched.
3. **The transfer.** One preparation runs at a time, through its own engine into the same cache entry playback uses, so playback reuses every piece. It first reads what makes the episode play at once: the header, which must be the container the name promises, the first minute and the end of the file. That part is read at full speed, as a search reads it, so its swarm is judged against the file and not against a limit. The rest follows at the background limit, once no other episode waits for its own first minute. A preparation stops after 90 seconds without data, when free space falls to the floor in Settings, or after 30 minutes. An episode that plays at once by then goes on a minute later with what it has.
4. **Turns.** The series watched most recently goes first. A swarm that has not answered 15 seconds after it was asked gives the transfers to an episode that waits, goes behind every start that has not had a turn, however long ago its series was watched or aired, and is given up after 40 seconds of silence in all. One that sends the first minute slower than the file plays is given up after 30 seconds. A source that was given up is replaced by a new search, and its episode queues behind the ones still on their first source. A preparation that has run 2 minutes, or whose swarm has gone quiet for 20 seconds, gives the transfers to one that waits and goes on later with what it has. Episodes that play at once already are filled in turns, the one that waited longest first, so a whole episode does not hold up the rest of the others.
5. **Readiness.** Only pieces that verify against the torrent's hashes in the cache count. A start is **ready to play** once its header, its first minute and the end of the file are there, and says how many minutes it holds as the rest arrives. An episode is called whole only once every piece of the file is there; its page then says that the whole episode is saved, and it plays from any position. It is **partly prepared** when the header and less than that are there, and otherwise not prepared.

Identical bytes are fetched once. Two profiles whose next episode is the same file of the same torrent share one plan and one transfer, for the most either of them wants of it, and both are told when it is ready, once: when it plays at once, not again when the rest is in. An episode after the next one is not announced. The ranking uses the first preparing profile's quality preferences, so they agree on one release.

Preparation gives way:

- **Room.** What is prepared takes at most three quarters of the media cache, and gives way in [a fixed order](#room).
- **Foreground.** Playback and downloads hold a guard. Taking it stops a running preparation, which keeps what arrived, within 10 seconds, and no new one starts until they finish. The one exception is [the next episode](#the-next-episode-while-one-plays) while an episode plays.
- **Bandwidth.** Settings › Following › Background transfers limits preparations to 5, 10, 20 or 50 Mbit/s, 20 by default, and never above the download limit. It holds for everything after the part that makes an episode play at once, which is read like a search: about a minute of video for each episode. It holds for peers in the swarm and for HTTP web seeds.
- **Battery.** By default nothing is prepared on battery, and a preparation running when the charger is unplugged stops within 30 seconds. Schedule, feed and source checks still run.
- **Fullscreen apps.** With Settings › Following › **Not while a game or other app is fullscreen**, off by default and on Windows only, preparations wait while [another app fills a screen](#fullscreen-apps).
- **Pause.** **Pause background work**, in the tray menu, on the Activity page or in Settings, stops all of it until resumed: a running preparation stops at once, and a running check stops before it announces anything or fetches a torrent. Withdrawing torrent permission does the same.

Prepared starts are checked again against the cache when playback or a download ends, at start, on waking and after **Clear media cache**. One whose pieces were evicted becomes **cleared from the cache** and is prepared again at the next schedule check, about 6 hours later, unless its series was [left alone](#how-much-is-prepared). A plan nobody wants any more, because its profiles watched the episode, stopped following, turned preparation off or the episode was downloaded, is dropped, and its pieces become ordinary cache entries. Quitting stops the running preparation, and the next start continues it. Quitting does not wait for a running search, which the next start runs again.

## Fullscreen apps

The setting is for whoever plays games on the computer that Torflix runs on. While a game or any other app but Torflix is fullscreen, a video in a browser too, no episode is fetched ahead:

- **Held.** A running preparation, and a search that is reading the starts of sources, stop within about 2 seconds and keep what arrived. No new one starts, also not for [the next episode](#the-next-episode-while-one-plays) while one plays in Torflix.
- **Not held.** Schedule, feed and source checks, which cost little: a source that is found is saved without reading any of it, as on battery. Playback, downloads the viewer asked for and updates of Torflix go on.
- **Afterwards.** The work goes on by itself within 30 seconds, from what is there already. Until then the episode's status says that it waits for the fullscreen app.
- **What counts.** An app that covers a whole screen, on any of them, in exclusive or borderless fullscreen, while it is in view. A small window over it changes nothing. A minimized game, or one under a maximized window or the desktop, does not count, and neither does a maximized window, a screen saver, the lock screen, an overlay that lets clicks through, or Torflix itself.

`platform/fullscreen.rs` goes through the windows from the top and takes the first on each screen that fills it. `SHQueryUserNotificationState` was tried and not used: it did not report a borderless window during Windows' quiet time after setup, and does not say whose window it means. A look takes about 10 µs on a plain desktop. Torflix looks every 2 seconds while a check or a preparation runs, and otherwise when it looks at the queue, at least every 30 seconds. With the setting off, while background work is paused or without leave for torrent transfers it never looks. macOS does not have the setting.

## How much is prepared

Settings › Following › **How much of it** is **Automatic**, or a number of minutes from 1 to 20. Automatic follows how each profile watches each series (`policy::habit`):

| How the series is watched | What is prepared |
| --- | --- |
| **In a row.** Two episodes were played to their end within two days of each other, the last of them in the past 7 days. | The next 3 episodes that are out, whole |
| **Kept up with.** The profile has watched up to an episode that came out in the last 30 days. | That episode, whole |
| **Left alone.** There has been an episode to watch for 60 days, and the profile has not touched the series since. | The first 5 minutes of the next episode |
| Any other way. | The first 10 minutes of the next episode |

- The first row that fits counts. An episode that plays counts as finished for the one after it, so the amount does not change as it ends.
- Watching in a row is about episodes played in Torflix, on this device or a synced one. Marking a season watched is not watching it.
- Keeping up needs one watched episode at least. A profile that follows a series from its first episode gets the usual start.
- Playing or marking an episode, following the series and opening its page touch it. When a page was opened is kept in `follows.opened_ms` from this version on. While no episode is out there is nothing to touch: the 60 days begin when one comes out.
- Of episodes watched in a row, the second is begun once the first is here whole, and the third once the second is. Its source comes from the torrent of the one before when that is a season pack, else from a search. No more than those 3 are ever fetched ahead, and none that has not aired.
- With a number of minutes the next episode gets that many, however the series is watched. What gives way first, and that a series left alone is not fetched again, stay the same.

Migration 16 moved every profile to Automatic, whatever number it had. Whether a profile or a series prepares at all did not change.

## Room

What is prepared shares three quarters of the media cache target, and never more than the disk has above the free space to keep (`prefetch::allot`):

1. Every series gets 3 minutes of its next episode, so whole episodes never cost another series its start.
2. Then each gets what it wants: the next episode of a series watched in a row first, then a new episode, then the later ones of a series watched in a row, in their order, then the usual starts. A whole episode that does not fit gets the usual 10 minutes, and a later one is not begun. So a small cache holds starts. When a later episode for one profile is the next one of another, that one's start does not depend on it.
3. Series left alone get their 5 minutes from what is left.
4. What is here already and is not wanted any more, such as a new episode a month later, stays while there is room.

An episode with no room at all says so and is not fetched. The sharing is worked out again with every plan, so a new episode can shorten the starts of others.

When the cache is over its target, or about to be, things go in this order:

1. the starts of series left alone,
2. what was played and is not prepared, the least recently used first,
3. starts of other series,
4. later episodes of a series watched in a row, then new episodes, then the next episode of a series watched in a row.

What plays, and what is being prepared, is never taken. The next episode's start is also kept for 2 minutes after an episode. Before anything is taken whole, files that hold more than their plan are cut down to it, and so are season packs to the episodes that are planned. A series left alone is cut down to its 5 minutes even while there is room, and once its start had to go it is not fetched again until the viewer touches the series.

Room is made before a preparation begins, so preparing never takes the cache over its target. The order is kept with the cache entries, so it holds from the first trim after a restart. An episode that was watched to its end loses its place as it stops.

## The next episode while one plays

While an episode plays, Torflix finds a source for the episode after it and, when the line has room, fetches its start, so that the [Up next card](home-recommendations.md#the-next-episode) and the countdown go on to it without a wait. It does this for the one episode the card names, also across a season's end, for any series matched to the catalog, followed or not. An episode that has not aired, or that does not exist, is left alone.

**When.** It begins once half of the episode is behind the viewer and they have watched 3 minutes in this sitting, or half of what was left when they began, if that is less. So opening an episode for a look, resuming it for a minute or skipping through it starts nothing, and a 22 minute episode leaves about 10 minutes for work that takes one or two on a usual line (`policy::ahead::Sitting`).

**The source.** What is at hand comes first:

1. The next episode's library title, when it has one: found or prepared before, or added by the viewer. One that could not be prepared gives way to another, as always.
2. The torrent that plays, when it is a season pack that names a file for the next episode. Nothing is searched.
3. A search, as for a followed series: the confident matches are asked for their torrents, and the first that answers becomes the episode's library title. Nothing of it is read, since playback has the transfers.

A search that found nothing a while ago is tried once more now.

**The start.** It is prepared like any other: [as much of it](#how-much-is-prepared), whole or a start, with the same room and checks. It is fetched only while the player is comfortably ahead of the picture: with 45 seconds buffered, a full buffer (a heavy file fills it with less), or the whole rest of the episode. It stops within a second when the buffer falls below 20 seconds, or below half of what it was, when playback waits for data, and when a download, a switch of source or a search for sources needs the line. It goes on from there once the player is ahead again (`policy::ahead::Spare`). An episode that plays from a file or a download needs no line, so there it always may run.

- **Order.** The header and the end of the file, which a player reads before its first picture, come before the rest of the first minute. So a start that is only partly there when the episode ends still helps.
- **Limits.** All of it is held to the background limit, its first minute too, and it goes through the engine that plays, so the download limit holds for both together. For a season pack and a web seed, whose rate the engine cannot limit apart, the reading waits until the average is within the limit.
- **Judgement.** A swarm that sends nothing is given up and replaced, as always. A slow one is not: beside an episode that plays, its rate says as much of the line as of the swarm.
- **Settings.** The start is fetched when the profile prepares episodes, or when the series says so itself: **Prepare the next episode** goes before the profile's default. With preparation off only the source is found. On battery that is so too, while preparation is held there. While background work is paused, or without leave for torrent transfers, nothing happens.
- **Room.** It counts towards the three quarters of the cache that prepared episodes may use, but the episode that plays does not. When there is no room for it, only the source is ready.
- **Telling.** The viewer is not notified of the source or the start in the middle of the episode before it. Others who follow the series are, as always.

**Afterwards.** When the episode ends or the viewer leaves, the transfer and a search still running for it stop. What arrived stays in the cache for at least 2 minutes, whatever the cache trims, so the next episode begins from it. When the cache is over its target with the season pack that played, only the next episode and others that are planned are kept, and the watched episode goes. After that it is a prepared start like any other if the profile follows and prepares the series and this is its next episode, and otherwise an ordinary cache entry. The source stays the episode's library title.

## Activity

**A** on Home, or **Activity** in the header, opens the Activity page:

- **Following**: each followed series, its next episode and its readiness: caught up, no date announced, [airs](#days-to-an-episode) tomorrow, in some days or on a date, aired and looking for a source with when it last looked, source found, waiting and why, preparing with its percentage, ready with how many minutes or whole, partly prepared, cleared from the cache, unavailable and why, or downloaded. A ready, partly prepared or downloaded episode has **Play**. A series the profile is behind on says [how many episodes are left](#episodes-left).
- **Preparing**: the running preparation with its bytes and rate, or why none runs, and every prepared start with its state and size.
- **Pause background work** and **Clear media cache**. Clearing deletes every cache entry not in use, prepared starts included, and never touches downloads.
- **Disk space**: the media cache against its target with what prepared episodes hold, how far a playing or preparing title is over the target, which it shrinks back from when it stops, and the downloads, counted apart.
- **Queue**: every background job, when it runs next and its last error.
- **Notifications**.

## Days to an episode

Wherever Torflix says when an episode airs, it counts the days up to 30 days ahead: **today**, **tomorrow**, **in 4 days**. A day further away is a date, and so is one that has passed. The hour stays beside it where the broadcast instant is known: **Airs tomorrow at 21:00**. A film's release date is said the same way.

These are calendar days in this computer's time zone: at 23:00, an episode at 01:00 airs tomorrow. An episode known only by its date airs on that date in every time zone. The open pages are read again when midnight passes, also while Torflix is hidden in the tray.

## Episodes left

Where a series' next episode is offered, Torflix says how many episodes are left to watch: on its card in Up Next and Continue Watching, on the title Home leads with, beside **Episodes** on the series' page and on its row in Activity. It reads **8 left in season 2**, or **23 episodes left** when they span seasons.

It counts the regular episodes that have aired, from the [next one](#following-a-series) on, by the same watched episodes. So specials, episodes that air later and a gap before the last one watched are not counted, and nothing is said when nothing is left. An episode part way through is still left. Each profile has its own count. When an episode of a series on Home, or of the open page, airs while Torflix is open, the pages are read again within a minute.

## Tray and closing

The tray menu has **Show Torflix**, **Pause background work**, which shows a check while paused, and **Quit Torflix**. Closing the window hides it to the tray when Settings › This device asks for that, and background work continues. Without a tray, or with hiding turned off, closing quits and background work stops with it, as before. Minimizing never stops it.

## Settings

Settings › Following holds, for the profile: preparation on or off, [how much of an episode](#how-much-is-prepared), and notifications for new episodes, prepared starts and finished downloads. For the device: pause background work, not on battery, on Windows not while a game or other app is [fullscreen](#fullscreen-apps), and the background transfer limit.

## Evidence and limits

- The stage's pass criterion runs headless: `crates/desktop/src/background/tests.rs` starts the background runner with no window on a database file. A series has an episode announced 3 seconds ahead, two profiles follow it with preparation on, and two fake providers list the same release as a `.torrent` seeded by a local engine. Nothing is searched before it airs. It is then found by one search, saved as one library title and prepared by one transfer into one cache entry, owned by both profiles, and both read "Whole episode ready", since the file is small. Each profile gets one new-episode and one ready notification, the one not on screen in generic words. Unfollowing removes a profile from the plan, deleting the cache entry turns it stale, turning preparation off drops it, turning it on prepares it again without new notifications, and quitting leaves nothing marked running. A restart prepares it again from the queue.
- Window tests watch episodes in a row and find [the offer to follow](#the-offer-to-follow) once the next episode is no longer offered, answer it from the keyboard, restart, and check that it fits at every text size. Store tests cover what counts and what is a no.
- Window tests follow a series from its page, mark episodes and see the next one move, set per-series preparation and notifications, read the Activity page and pause background work.
- `crates/desktop/src/background/tests/ahead.rs` plays an episode through a real engine and says what the player would: nothing happens in the first half, the source is found by one search, the start comes only while the player is ahead, gives way within a second to a short buffer, a wait and a download, keeps to the background limit, comes from a season pack through the engine that plays it, and plays from the cache with every seeder gone.
- The app played two made-up episodes in a row from local seeders, with an indexer that takes 10 seconds. From the end of the first to the first picture of the second took 10.9 s before the next episode was made ready while one plays and 0.4 s after, and 11.0 s and 0.6 s from a season pack. On a line of 4.6 Mbit/s for episodes of 4 Mbit/s it took 19.8 s and 0.4 s, and the first episode never stalled, before or after.
- `crates/desktop/src/background/tests/automatic.rs` prepares four made-up series from real engines into a cache of 170 MiB: a new episode comes whole, three of a series watched in a row come whole from one season pack and no fourth, a series left alone keeps 5 minutes and any other gets 10. In a smaller cache the series left alone goes, alone, and is not fetched again until its page is opened. A cache of 36 MiB gets starts, and a disk at its floor nothing. An episode that came whole is cut down to 5 minutes after two months without the viewer, and those still verify with nobody sharing it.
- The app prepared the same four cases from local seeders at the default 20 Mbit/s: made-up episodes of 24 minutes in a cache of 700 MB. All of it was there after 90 seconds, each series was announced once, and the whole files were identical to the seeded ones. With a cache of 640 MB only the series left alone went. With nobody sharing it, a whole episode played on 18 minutes in.
- `crates/desktop/src/background/tests/ahead.rs` also holds a followed episode while a made-up app is fullscreen: its source is found, nothing is fetched and its status says why. Once the app is gone it is fetched, stops when one comes back and then goes on with what it had. The other background tests have the setting off and fail if anything looks for a fullscreen app.
- The detection was tried with real windows on GitHub's Windows Server 2025 and Windows 11 machines: exclusive (Server only) and borderless fullscreen, a fullscreen and a maximized browser, with the taskbar shown and hiding, minimized and covered games, the desktop, the task switcher, a screen saver, the lock screen and a window of the same process. Two screens were only tried as a list of windows in a test.
- Core tests cover how a series is watched, how the room is shared out, the next-episode order, readiness labels, plans, the readiness slack, job keys and backoff. Store tests cover follows, marks, finds, job claiming, leases, recovery, notification de-duplication and plans. The test of the pass criterion found that a file smaller than two pieces counted as prepared with nothing cached. That is fixed.
- Not yet checked: the new pages and real notifications on a display, macOS at all, including battery detection and notification center permissions, a public swarm, and a real sleep and wake.
- Windows shows toasts from an unpackaged build under a generic application identity, and metered connections are not detected. Home's Up Next, Newly Available and Coming Soon shelves are in the [stage 6 guide](home-recommendations.md).
