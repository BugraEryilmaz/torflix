# Stage 7 Optional watch sync

This is stage 7 of the [roadmap](roadmap.md#7-optional-watch-sync), built from the [sync proposal](sync.md). A profile can link to a sync space and continue on another computer where it left off. Linking is optional, and a profile that is not linked makes no requests. A profile that is linked keeps working with the service unreachable or gone.

The work is in three new crates and the desktop:

- `torflix-sync-protocol`: the messages, the work keys and the rule that decides whether a change applies. Both sides use it, so they cannot disagree about a merge.
- `torflix-sync-server`: the service, a single Axum and Tokio process with its own SQLite database, and its operator commands.
- `torflix-sync-client`: the HTTPS client and one sync pass for a profile.
- The desktop: migration 7, the sync thread and Settings › Watch sync.

## What is shared

Only movies and episodes matched to TMDB are shared, by key: `tmdb:movie:<id>`, or `tmdb:tv:<series>:<season>:<number>` for an episode. The proposal suggested TMDB episode IDs. Series, season and number are used instead because every saved episode already has them, and an episode marked from a series page may have no library title or episode ID here.

Each record holds the key, the position and length in milliseconds, the watched state, when it last changed by the device's clock (for display only), a revision and a generation.

What a viewer says of titles is shared too, by the same keys, with `tmdb:tv:<series>` for a series as a whole: their ratings, titles they saw elsewhere (with how many episodes) and titles they stopped, each with its date. That includes a history brought in from another service. It is what [recommendations](recommendations.md) are made from, so they are the same on every linked device that has the same model file.

Files, sources, magnets, hashes, searches, follows, favorites, the watchlist, dismissed suggestions, settings, keys, model files and play events stay on the device. A test reads the service's database file after a sync and finds no file name, title or credential in it. The service's operator can still see which titles a space has watched.

## Revisions, generations and conflicts

- Every applied change gets the space's next **revision**. A change names the revision it was based on.
- An explicit mark, watched or unwatched, starts a new **generation**. A change from an older generation never applies, so a player still open on another device cannot undo a mark. Locally, applying a newer generation bumps the progress revision from stage 1, so that player's next checkpoint is ignored here too.
- A checkpoint applies when it was based on the current revision, so seeking backward sticks. A completion applies within the same generation even if it was not, so finishing on one device wins over ordinary checkpoints from another.
- A change that does not apply comes back as **stale** with the current record. The device adopts it if it is a newer generation, a completion, or within 30 seconds of its own position. Otherwise the work becomes a **conflict**: both sides are kept, the work is held at this device's state and sends nothing, and Settings asks which to keep against the space's latest record. Other works keep syncing. A mark made while an earlier checkpoint was waiting for its answer is still sent. A record for an episode not yet in the library sets its series-page mark, and its position once the episode is added. A file played before it was matched keeps its own progress; if that differs from the space's record, the work becomes a conflict. Keeping this device's side drops checkpoints held during the conflict, since the kept state already includes them. An episode marked watched from its series page counts as watched even when its library title has no progress.

Progress and its queued change are written in one transaction. Unsent checkpoints of a work collapse into the latest. A change once sent keeps its operation ID and base until answered. The service keeps a receipt of each operation for 30 days, so a request repeated after a lost answer gets the same answer and applies nothing twice. Records received from the space are applied without being queued again.

## Ratings and other marks

A rating, a title seen elsewhere and a stopped title are each one value, so they need no generations and never conflict: the one set last stands, on every device. A mark taken back is kept as 0, so that the others hear of it. If two devices set the same mark, the later change wins by their clocks. A device writes over what it has seen with a later time than that, so what a viewer does last on one device counts whichever clock is ahead. A mark brought in from another service is as old as it is there, so an old rating does not replace one given in Torflix since. A series stopped on one device is no longer followed on the others, unless it was watched there later.

They have their own endpoint, `/v1/marks`, and their own revision in the space. `GET /v1/marks?after=<revision>` answers what changed since the device last read, and `POST /v1/marks` takes up to 200 at a time. A service from before them answers 404: watch state syncs as it did, and the marks wait on the device until the service is updated. A device from before them never asks.

## Linking and the first merge

In Settings › Watch sync, enter the server address, the invitation and a name for this device. The address must use HTTPS, except to this computer for testing. Redirects are refused, so the credential cannot be sent elsewhere. The credential goes to the system credential store, named after the space and device so profiles in other data folders cannot share it. If that store refuses it, the link lasts until Torflix quits and Settings says so.

Nothing is uploaded until the first merge is reviewed. Episodes marked watched from a series page count as this device's history. Settings shows how many titles each side will add to the other, and for each title both sides have differently, its position on this device and in the space. The space's side is chosen unless the viewer picks this device's. An empty profile never clears a populated space. A profile can belong to one space at a time.

Once linked, Settings shows the last sync, changes waiting, the last error and any conflicts, with:

- **Sync now**, which ignores the retry backoff.
- **Sync this profile**, to pause and resume sync without losing the queue.
- **Invite a device**, for a single-use invitation valid one hour.
- **Devices**, to list the space's devices and remove another one.
- **Unlink**. This removes the link, its queue and its credential, keeps local history, and asks the service to remove this device. If the service cannot be reached, Settings says to remove the device from another linked device's list.
- **Delete space**, which needs a second press. It deletes every record and every device's access. Each device keeps its own history.

A device that was removed, or whose space was deleted, gets an answer that pauses its link with a message saying so.

## When it syncs

One thread syncs every enabled link:

- at launch;
- every minute;
- about two seconds after a pause, stop, end, mark or series-page mark;
- at once after linking, finishing the review, settling a conflict or pressing Sync now.

After failures it waits 1, 2, 4 and up to 15 minutes. Quitting does not wait for a request in flight. Anything unanswered stays queued and is sent again at the next launch. A sync that changed the active profile's progress reloads Home. It never seeks or interrupts playback here.

## The service

```text
torflix-sync serve --data DIR [--listen 127.0.0.1:8650]
torflix-sync create-space --data DIR NAME   a space and its first invitation, valid 24 hours
torflix-sync invite --data DIR SPACE        another invitation
torflix-sync spaces --data DIR              spaces with their device and record counts
torflix-sync backup --data DIR FILE         a consistent copy, taken while it runs
```

There is no public registration. The operator makes a space per viewer and passes on its invitation. Credentials are random 256-bit tokens. Only their SHA-256 digests are stored, and every request's space comes from its credential. Every request must name protocol version 1 in the `torflix-sync` header. `GET /v1/state` answers 304 when the space's ETag is unchanged. Bodies are limited to 256 KiB and 200 changes. Pairing is limited to 20 attempts a minute, and each device to 120 requests a minute. The log line of a request has only its method, route template, status and duration: no credential, body, key or address. The [deployment checklist](sync-deploy.md) covers running it next to Thiscord.

## Migration 7

Adds `sync_links` (one per profile: server, space, device, enabled, reviewing, ETag, last success, last error and failures), `sync_versions` (the space's last record of each work and what was applied here), `sync_outbox` (queued changes) and `sync_conflicts`. Unlinking or deleting the profile removes them all.

Migration 11 adds the marks, in `title_marks`, and to `sync_links` the space's last revision of them that was read.

## Evidence and limits

- `torflix-sync-protocol` tests the merge rule: resets, stale checkpoints, seeks backward, completion and keys.
- `torflix-sync-server` tests run the service over HTTP on a loopback port:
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
  - a lost answer resent and applied once;
  - ratings and other marks reaching every device, the last one standing whatever the clocks say, and a service that does not keep them yet;
  - disabled and unlinked profiles that make no connection at all;
  - revocation and deletion;
  - the service storing no source details or credentials.
- A desktop window test links through Settings against the real service:
  - it reviews the first merge, keeping one title from this device;
  - it uploads the rest and shows the status;
  - after Sync now, Home shows another device's position;
  - unlinking removes this device from the space's list and keeps the history.
- Another test runs the sync thread itself: on request, and two seconds after a mark.

Still open:

- the deployment at `torflix.thiscord.com.tr`, with its TLS, and a check that Thiscord still works with the service stopped;
- the Settings section on a real display;
- macOS beyond CI;
- waking or reconnecting has no immediate pass of its own and waits for the next minute.
