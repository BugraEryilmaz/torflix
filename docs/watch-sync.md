# Stage 7 Optional watch sync

This is stage 7 of the [roadmap](roadmap.md#7-optional-watch-sync), built from the [sync proposal](sync.md). One press turns sync on for a profile, and a code from there lets the same profile go on, on another computer, where it left off. It is optional, and a profile without it makes no requests. What the service calls a space, the app calls sync. A profile that is linked keeps working with the service unreachable or gone.

The work is in three new crates and the desktop:

- `torflix-sync-protocol`: the messages, the work keys and the rule that decides whether a change applies. Both sides use it, so they cannot disagree about a merge.
- `torflix-sync-server`: the service, a single Axum and Tokio process with its own SQLite database, and its operator commands.
- `torflix-sync-client`: the HTTPS client and one sync pass for a profile.
- The desktop: migration 7, the sync thread and Settings › Watch sync.

## What is shared

Only movies and episodes matched to TMDB are shared, by key: `tmdb:movie:<id>`, or `tmdb:tv:<series>:<season>:<number>` for an episode. The proposal suggested TMDB episode IDs. Series, season and number are used instead because every saved episode already has them, and an episode marked from a series page may have no library title or episode ID here.

Each record holds the key, the position and length in milliseconds, the watched state, when it last changed by the device's clock (for display only), a revision and a generation.

What a viewer says of titles is shared too, by the same keys, with `tmdb:tv:<series>` for a series as a whole: their ratings and opinions, titles they saw elsewhere (with how many episodes), titles they stopped and titles they do not want suggested, each with its date. That includes a history brought in from another service. It is what [recommendations](recommendations.md) are made from, so they are the same on every linked device that has the same model file.

So are the lists a profile keeps: the series it follows (with whether it wants notifications of each), its watchlist and its favorites.

The viewer's own settings are shared as well: languages, subtitles, region, genres, what to suggest, autoplay and skipping. What suits one device stays on it: quality, HDR, volume, framing, subtitle and text size, notifications, and what to prepare, also for a single series. The list is `SHARED` in `torflix-core`'s settings.

Files, sources, magnets, hashes, searches, the device's settings, keys, model files and play events stay on the device. Keys do too: each device needs its own TMDB token and indexers, because the service's operator could read what is shared. A test reads the service's database file after a sync and finds no file name, title or credential in it. The service's operator can still see which titles a space has watched.

## Revisions, generations and conflicts

- Every applied change gets the space's next **revision**. A change names the revision it was based on.
- An explicit mark, watched or unwatched, starts a new **generation**. A change from an older generation never applies, so a player still open on another device cannot undo a mark. Locally, applying a newer generation bumps the progress revision from stage 1, so that player's next checkpoint is ignored here too.
- A checkpoint applies when it was based on the current revision, so seeking backward sticks. A completion applies within the same generation even if it was not, so finishing on one device wins over ordinary checkpoints from another.
- A change that does not apply comes back as **stale** with the current record. The device adopts it if it is a newer generation, a completion, or within 30 seconds of its own position. Otherwise the work becomes a **conflict**: both sides are kept, the work is held at this device's state and sends nothing, and Settings asks which to keep against the space's latest record. Other works keep syncing. A mark made while an earlier checkpoint was waiting for its answer is still sent. A record for an episode not yet in the library sets its series-page mark, and its position once the episode is added. A file played before it was matched keeps its own progress; if that differs from the space's record, the work becomes a conflict. Keeping this device's side drops checkpoints held during the conflict, since the kept state already includes them. An episode marked watched from its series page counts as watched even when its library title has no progress.

Progress and its queued change are written in one transaction. Unsent checkpoints of a work collapse into the latest. A change once sent keeps its operation ID and base until answered. The service keeps a receipt of each operation for 30 days, up to the latest 5,000 of a space, so a request repeated after a lost answer gets the same answer and applies nothing twice. Records received from the space are applied without being queued again.

## Ratings and other marks

A rating, a title seen elsewhere and a stopped title are each one value, so they need no generations and never conflict: the one set last stands, on every device. A mark taken back is kept as 0, so that the others hear of it. If two devices set the same mark, the later change wins by their clocks. A device writes over what it has seen with a later time than that, so what a viewer does last on one device counts whichever clock is ahead. A mark brought in from another service is as old as it is there, so an old rating does not replace one given in Torflix since. A series stopped on one device is no longer followed on the others, unless it was watched there or followed again later.

Follows, the watchlist and favorites are marks like these. `follows` and `title_feedback` are what Torflix reads, and every change to them writes the mark in the same transaction. A sync brings the tables in line with the marks (`crates/store/src/elsewhere.rs`). A series that TMDB does not have is followed on its own device alone.

They have their own endpoint, `/v1/marks`, and their own revision in the space. `GET /v1/marks?after=<revision>` answers what changed since the device last read, and `POST /v1/marks` takes up to 200 at a time. A service from before them answers 404: watch state syncs as it did, and the marks wait on the device until the service is updated. A device from before them never asks.

## Settings

`POST /v1/settings` sends the settings changed on this device and answers with all the space has, up to 64. Each stands or goes whole, and the one changed last stands. One chosen before Torflix noted when has no time and gives way to any that has; of two such, the space's stands. A value that only a newer version offers is left to the devices that know it. A service from before settings answers 404, and they wait on the device.

## Titles this device has not saved

Devices share numbers, not titles, so a new computer starts with a list of numbers. After a sync the sync thread looks up the ones it lacks on TMDB, one at a time, and shows them a few at a time: first what is followed, on the watchlist or a favorite, then every series watched and every film left part way, latest first. Finished films are not looked up, since Home shows nothing for them. A title that cannot be found is tried again an hour later, and after any failure the others wait a minute.

Then Home there is as it is on the first computer. Continue Watching also holds what was left part way on another device and has no source here: playing it looks for one and resumes at the place. The device needs a TMDB token for this. Without one, Settings › Sync says how many titles wait for it.

## Turning sync on and the first merge

In Settings › Sync, **Turn on sync** makes a space with this device in it and uploads the profile's history. There is nothing to set up on the server. On another computer, **I have a code** takes the code that **Add a device** shows here. The form for a new profile offers it too.

The server address and this device's name are under Advanced, filled in. The address must use HTTPS, except to this computer for testing. Redirects are refused, so the credential cannot be sent elsewhere. The credential goes to the system credential store, named after the space and device so profiles in other data folders cannot share it. If that store refuses it, the link lasts until Torflix quits and Settings says so.

If the space or this device has no history yet, the first sync merges them at once. If both have one, nothing is uploaded until the merge is reviewed, even where the two agree: a code from another viewer's profile would mix the two for good. Episodes marked watched from a series page count as this device's history, and so do ratings and other marks. Settings shows how many titles each side will add to the other, and for each title both sides have differently, its position on this device and in the space. The space's side is chosen unless the viewer picks this device's. An empty profile never clears a populated space. A profile can belong to one space at a time.

If the service has no room for another space, Settings says so and points to [running a server of one's own](sync-deploy.md#your-own-server).

Once it is on, Settings shows the last sync, changes waiting, the last error and any conflicts, with:

- **Sync now**, which ignores the retry backoff.
- **Add a device**, for a single-use code valid one hour.
- **Devices**, to list the space's devices and remove another one.
- **Turn off**. This removes the link, its queue and its credential, keeps local history, and asks the service to remove this device. The last device takes the space with it. If the service cannot be reached, Settings says to remove the device from another device's list.
- Under Advanced, **Sync this profile**, to pause and resume sync without losing the queue.
- Under Advanced, **Delete from the server**, which needs a second press. It deletes every record and every device's access. Each device keeps its own history.

A device that was removed, or whose space was deleted, gets an answer that pauses its link with a message saying so.

## When it syncs

One thread syncs every enabled link:

- at launch;
- every minute;
- when the viewer comes back to Torflix's window, unless it synced within 15 seconds, also after failures;
- about two seconds after a pause, stop, end, mark, follow, change to a list or change to a setting;
- at once after linking, finishing the review, settling a conflict or pressing Sync now.

After failures it waits 1, 2, 4 and up to 15 minutes. Quitting does not wait for a request in flight. Anything unanswered stays queued and is sent again at the next launch. A sync that changed the active profile's progress reloads Home. It never seeks or interrupts playback here.

## The service

```text
torflix-sync serve --data DIR [--listen 127.0.0.1:8650] [--max-spaces 50]
torflix-sync create-space --data DIR NAME   a space and its first invitation, valid 24 hours
torflix-sync invite --data DIR SPACE        another invitation
torflix-sync spaces --data DIR              spaces with their devices, records and last use
torflix-sync delete-space --data DIR SPACE  delete a space nobody uses
torflix-sync backup --data DIR FILE         a consistent copy without receipts, taken while it runs
```

`POST /v1/spaces` makes a space with the calling device in it. There can be 50 spaces, 10 of them from one network address, which can try 5 times an hour, and each holds 200,000 records and marks. A space keeps the address it was made from while it exists, for that limit, with an IPv6 network as its first 64 bits. A space goes with its last device. One the operator made goes if its invitation expires unused. In a full space, what is there is still updated. A new title stays on its device, and Settings says so. The operator can still make a space and pass on its invitation. Credentials are random 256-bit tokens. Only their SHA-256 digests are stored, and every request's space comes from its credential. Every request must name protocol version 1 in the `torflix-sync` header. `GET /v1/state` answers 304 when the space's ETag is unchanged. Bodies are limited to 256 KiB and 200 changes. Pairing is limited to 20 attempts a minute, and each device to 120 requests a minute. The log line of a request has only its method, route template, status and duration: no credential, body, key or address. The [deployment checklist](sync-deploy.md) covers running it next to Thiscord.

## Migration 7

Adds `sync_links` (one per profile: server, space, device, enabled, reviewing, ETag, last success, last error and failures), `sync_versions` (the space's last record of each work and what was applied here), `sync_outbox` (queued changes) and `sync_conflicts`. Unlinking or deleting the profile removes them all.

Migration 11 adds the marks, in `title_marks`, and to `sync_links` the space's last revision of them that was read.

Migration 20 makes marks of what was followed, on the watchlist and a favorite until then, each as old as it is, and adds `shared_settings`: when each shared setting was changed and whether the space has it.

## Evidence and limits

- `torflix-sync-protocol` tests the merge rule: resets, stale checkpoints, seeks backward, completion and keys.
- `torflix-sync-server` tests run the service over HTTP on a loopback port:
  - spaces made by a device, their limits in all and per address, and the end of one with its last device;
  - full spaces, and bounded receipts that backups leave out;
  - single-use and expiring invitations, and stored digests;
  - the version header and credentials, required on every request;
  - private spaces;
  - idempotent receipts and stale and invalid answers;
  - size and rate limits, and ETags;
  - invitations, device lists, revocation and space deletion;
  - restoring a backup.
- The store's tests sync two databases through an in-memory space:
  - collapsing and resending changes;
  - progress moving between devices;
  - a reset beating older playback;
  - conflicts and their resolution;
  - the reviewed first merge;
  - marks on episodes outside the library;
  - unlinking.
- `torflix-sync-client` runs the pass criterion end to end against the real service with two devices for one viewer and one for another:
  - an episode paused at 37 minutes resumes there on the other device;
  - a stale checkpoint from an open player cannot undo a mark;
  - the other viewer sees no record and no device;
  - both devices keep playing and marking while the service is stopped, then converge when it returns.
- Further client tests cover:
  - turning sync on, a new device that joins without a review, and one with a history that waits for it;
  - a lost answer resent and applied once;
  - a new device with nothing saved that ends up with the first one's follows, watchlist and settings, and changes going back;
  - ratings and other marks reaching every device, the last one standing whatever the clocks say, and a service that does not keep them yet;
  - disabled and unlinked profiles that make no connection at all;
  - revocation and deletion;
  - the service storing no source details or credentials.
- Desktop window tests turn sync on with one press, start a new profile from its code, and show what a full server says.
- Another links through Settings against the real service:
  - it reviews the first merge, keeping one title from this device;
  - it uploads the rest and shows the status;
  - after Sync now, Home shows another device's position;
  - unlinking removes this device from the space's list and keeps the history.
- A third runs the sync thread itself: on request, and two seconds after a mark.

Still open:

- the Settings section on a real display;
- macOS beyond CI;
- waking or reconnecting has no immediate pass of its own: it waits for the next minute, or for the viewer to come to the window.
