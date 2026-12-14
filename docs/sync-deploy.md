# Watch sync deployment checklist

For running the [watch sync service](watch-sync.md) at `https://torflix.thiscord.com.tr` next to Thiscord, as the [proposal](sync.md#proposed-deployment-alongside-thiscord) describes. Thiscord's configuration has not been inspected, so the steps name what to do rather than exact commands. Keep Thiscord's routes, credentials and database untouched throughout.

## Before

- [ ] Record what Thiscord serves now: its hostnames, a request to each that should succeed, and its reverse proxy and TLS setup. Keep the proxy configuration as it is.
- [ ] Check free memory, disk and the backup policy on the server. The service needs a few MiB of memory and grows by about 200 bytes per record.
- [ ] Build `torflix-sync` with `cargo build --release --locked -p torflix-sync-server` for the server's platform, from a tagged commit.
- [ ] Create a dedicated service account with no login, and a private data directory only it can read and write.

## Deploy

- [ ] Point the `torflix` DNS record at the server.
- [ ] Add a virtual host for `torflix.thiscord.com.tr` only. Terminate TLS with a certificate for that name. Forward to `127.0.0.1:8650` and nothing else. Do not log request bodies or `Authorization` headers.
- [ ] Run `torflix-sync serve --data DIR` as the service account under the system's service manager. Restart it on failure, give it a memory limit, and send its standard error to the system log.
- [ ] `torflix-sync create-space --data DIR NAME` for each viewer. Pass on the invitation privately. It is valid for 24 hours and works once.
- [ ] Schedule `torflix-sync backup --data DIR FILE` daily to a new file name. Keep encrypted copies off the server and delete them after 30 days. A deleted space survives in backups until they age out.

## Verify

- [ ] `https://torflix.thiscord.com.tr/v1/state` answers 400 without the version header and 401 with it but without a credential, over a certificate valid for that name. Plain HTTP redirects or is refused.
- [ ] Every Thiscord check recorded before still passes.
- [ ] Link a profile on two computers, pause an episode on one and resume it on the other.
- [ ] Stop the service: Thiscord still passes its checks, and both computers keep playing, with Settings showing that sync is waiting. Start it again and they catch up.
- [ ] Restore the latest backup to a scratch directory and run `torflix-sync spaces --data SCRATCH` on it.
- [ ] Log lines show only method, route, status and duration.

## Restore a backup

1. Stop the service.
2. Move `sync.db` and its `-wal` and `-shm` files aside, then copy the backup in as `sync.db`.
3. Start the service.

Devices that synced after the backup was taken send changes based on revisions the service no longer has. Those come back stale, and each device adopts the restored record or lists a conflict. Devices paired after the backup must pair again. Revoked devices' credentials are valid again, so revoke them again.

## Roll back

1. Remove the `torflix.thiscord.com.tr` virtual host and reload the proxy. Leave everything else as it was.
2. Stop and disable the service. Keep its data directory and backups until viewers are told.
3. Check Thiscord again.

Desktop apps keep their history and queue changes until the service returns, or until each viewer unlinks.
