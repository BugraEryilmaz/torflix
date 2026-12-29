# Optional watch sync

[Product plan](plan.md) · [Desktop architecture](architecture.md) · [Implementation checklist](roadmap.md)

The [stage 7 guide](watch-sync.md) describes what was built from this proposal, which since lets a device make its own space instead of asking the operator for one and also shares follows, the watchlist, favorites, ratings and the viewer's own settings, and the [deployment checklist](sync-deploy.md) how to run it.

**Proposal.** Run a small Rust service at `https://torflix.thiscord.com.tr` on the existing Thiscord VPS. Each viewer can pair devices with a private sync space. A fresh installation makes no requests to that host until the viewer enables sync. The desktop remains usable if the service disappears permanently.

```text
Windows profile  -> local SQLite + pending changes -> HTTPS -+
macOS profile    -> local SQLite + pending changes -> HTTPS -+-> reverse proxy -> Rust API -> sync SQLite
```

The arrows show who initiates requests. Clients send and receive state. There are no inbound desktop connections for sync. The VPS never joins swarms, serves video or resolves sources.

## Pairing and privacy

1. The operator creates a separate space per viewer profile using an administration command on the VPS. Issue a random, short-lived, single-use invitation. No public registration or dependency on Thiscord accounts.
2. The viewer selects a local profile, reviews the server address and shared fields, and redeems the invitation. Issue a revocable credential scoped to that device and space. Store it in the OS keyring and store only a token digest on the server. A paired device can request a fresh invitation for the same space.
3. Preview the initial merge before uploading existing history. Combine non-overlapping items and ask about conflicting entries. An empty new installation never clears a populated space. A local profile can belong to only one space at a time.
4. Unlink stops sync, removes that link's pending work and credential, and preserves local history. Revoke a lost device from another paired device. If unlinking offline, explain how to revoke the outstanding credential later. Deleting a space requires separate confirmation, invalidates its credentials and leaves local copies intact.

Sync the current state of each matched movie or episode. Use a stable key such as `tmdb:movie:<id>` or `tmdb:episode:<id>`. Cross-reference other catalogs locally. Keep unmatched imports local until identity is confirmed. Preserve incoming records even when their metadata has yet to load.

Share the work key, watched status, playback position and duration in milliseconds, last activity time, and revision information. Keep detailed play events, filenames, magnets, hashes, peers, provider credentials, searches, artwork, follows, settings and downloads on the device. The service operator can infer viewing history from the IDs. This initial design uses HTTPS and trusts the operator with stored records. It does not provide end-to-end encryption.

## Offline behavior and conflicts

- Save progress and a pending operation in one local transaction. Coalesce unsent checkpoints per work. Keep an in-flight operation immutable until acknowledged. Preserve explicit marks, restarts and clears in order.
- Sync at launch, after pairing, on wake or reconnect, periodically during playback and promptly after pause, stop or a manual change. Retry with backoff. Quitting leaves unsent changes on disk. Show last success, pending count and retry in Settings.
- For a few viewers, fetch a profile snapshot with a revision tag. Skip unchanged snapshots. Merge into SQLite without queuing received changes again. Refresh Continue Watching, Up Next and prefetch eligibility. Never seek or interrupt a running session remotely.
- Send each mutation with a unique operation ID and the item's last known server revision. Apply once in a transaction. A repeated request after a lost response cannot double-apply an action. A stale revision returns the current record for reconciliation. Device wall clocks are for display only.

| Situation | Result |
| --- | --- |
| Pause at 37 minutes, then open the laptop | Offer the saved position on a compatible edition. Check duration and edition locally before resuming. Ask if uncertain. |
| A viewer intentionally seeks backward | Accept the confirmed position when based on the current revision. The largest timestamp does not always win. |
| One device finishes while another is offline | Completion wins over ordinary checkpoints from the same viewing attempt. |
| Mark unwatched, clear progress or start a rewatch | Advance the item's generation and retain a reset record. Ignore checkpoints from older generations, including late events from an open player. |
| Both devices make incompatible changes offline | Preserve the pending local choice and current remote version. Offer both positions or actions for that item. Apply the chosen result against the latest revision and continue syncing other titles. |

## Service and operating plan

Use a single Axum and Tokio process with its own SQLite database and migrations. Store spaces, devices, expiring invitations, current watch records and operation receipts. Keep a per-space snapshot revision and per-work revision and generation. Bound request sizes and receipt retention. Require a current revision even after a receipt expires.

| API operation | Purpose |
| --- | --- |
| `POST /v1/pair` | Redeem an invitation once, inside a transaction. |
| `GET /v1/state` | Read the credential's space, using an ETag for unchanged responses. |
| `POST /v1/changes` | Accept a bounded batch and return a result per operation. |
| `POST /v1/invitations`, `GET /v1/devices`, `DELETE /v1/devices/{id}` | Pair another device, list linked devices and revoke access within the same space. |
| `DELETE /v1/space` | Delete the caller's space after explicit confirmation. |

### Proposed deployment alongside Thiscord

- First confirm the existing DNS, TLS and reverse proxy arrangement, available resources and backup policy. The current VPS configuration has not been inspected.
- Point the `torflix` DNS record at the VPS ingress. Route only `torflix.thiscord.com.tr` through a dedicated HTTPS virtual host to a loopback listener or private container network. Leave Thiscord's host routing, credentials and database independent.
- Run under a separate service identity with a private data directory, resource limits and restart policy. Derive the space from the authenticated credential on every request. Rate-limit pairing and writes. Exclude authorization headers, request bodies and watch identifiers from logs. Follow the [OWASP REST security guidance](https://cheatsheetseries.owasp.org/cheatsheets/REST_Security_Cheat_Sheet.html).
- Keep encrypted, access-controlled backups using the [SQLite backup API](https://www.sqlite.org/backup.html). Define retention and explain when deleted data ages out. Test restoring a backup, invalidating old credentials and reconciling clients after a rollback.
- Check both hostnames before and after deployment. Roll back by removing only the Torflix route and stopping its service. Clients retain local history and queued changes.
