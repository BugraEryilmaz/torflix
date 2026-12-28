# Watch sync deployment checklist

## Your own server

Anyone can run a sync server for themselves and friends. It needs an x86_64 Linux computer that is always on, a host name and an HTTPS proxy such as Caddy or nginx.

1. [Install](#install) the service.
2. Have the proxy serve HTTPS for your host name and forward it to `127.0.0.1:8650`. It must name the caller in `X-Forwarded-For`: Caddy does by itself, nginx with `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`. With Caddy that is all of its configuration:

   ```text
   sync.example.org {
       reverse_proxy 127.0.0.1:8650
   }
   ```

3. In Torflix, open Settings › Sync › Advanced, enter `https://sync.example.org` as the server and press Turn on sync. Enter the same address on each other device before its code.

The rest of this page is for the server of Torflix's own builds.

## The server at torflix.thiscord.com.tr

For running the [watch sync service](watch-sync.md) at `https://torflix.thiscord.com.tr` next to Thiscord, as the [proposal](sync.md#proposed-deployment-alongside-thiscord) describes. The service's own steps are exact. The proxy steps name what to do, because they depend on the server. Keep Thiscord's routes, credentials and database untouched throughout.

## Before

- [ ] Record what Thiscord serves now: its hostnames, a request to each that should succeed, and how it terminates TLS. Keep its configuration as it is.
- [ ] Check free memory, disk and the backup policy on the server. The service is limited to 256 MiB of memory. A watched title takes about 50 bytes on disk and a rating about 100. With the default limits of 50 spaces and 200,000 records each, the database stays near 500 MB of watched titles, or about 1 GB if all of them were ratings, and receipts add at most about 90 MB. Backups hold everything but the receipts, seven times over.

## Install

Every release carries `torflix-sync-<version>-linux-x86_64.tar.gz`, a static x86_64 Linux build made by the [release workflow](desktop-updates.md#releasing), with its SHA-256. Nothing is built on the server. As root, from a checkout of [`tools/sync-server`](../tools/sync-server):

```sh
useradd --system --no-create-home --shell /usr/sbin/nologin torflix-sync
install -m 0755 torflix-sync-update /usr/local/sbin/
install -m 0644 torflix-sync*.service torflix-sync*.timer /etc/systemd/system/
systemctl daemon-reload
torflix-sync-update            # installs the latest release and starts the service
systemctl enable torflix-sync.service torflix-sync-update.timer torflix-sync-backup.timer
systemctl start torflix-sync-update.timer torflix-sync-backup.timer
```

The service runs `torflix-sync serve` as `torflix-sync` on `127.0.0.1:8650`, with its data in `/var/lib/torflix-sync`, a 256 MiB memory limit, a read-only view of the rest of the system, restarts on failure and its log in the journal.

### Who can use it

Anyone who can reach the service can turn sync on with it, up to its limits:

| Limit | Value |
| --- | --- |
| Spaces in all | 50, or `serve --max-spaces N`. With 0 nobody new can turn sync on, and those who have go on. |
| Spaces from one network address | 10, and 5 attempts an hour |
| Records and ratings in a space | 200,000 |

`torflix-sync spaces` lists each space with its devices, records and when it was last used, and `torflix-sync delete-space --data DIR SPACE` removes one that nobody uses, to make room. A space goes by itself when its last device turns sync off.

The address is the last one in `X-Forwarded-For` that is not this computer's, or else `CF-Connecting-IP`, and only a proxy on this computer is believed. If the proxy sends neither, everybody counts as one address.

### Updates

`torflix-sync-update.timer` runs `torflix-sync-update` daily. It finds the latest published release, downloads the server package over HTTPS and checks its SHA-256, and checks that the binary runs. It then installs it to `/opt/torflix-sync/releases/<version>`, stops the service, copies the database with the running version, points `/opt/torflix-sync/current` at the new version and starts the service. If the service does not answer within about 30 seconds, it marks that version failed, puts the copied database back (an older version refuses a database a newer one changed) and keeps the one it replaced in `/var/lib/torflix-sync-backups`, goes back to the previous version and exits with an error. A failed version is not tried again. It keeps the newest three versions. To update now, run `torflix-sync-update`. To pin a version, `systemctl disable --now torflix-sync-update.timer`.

It replaces the program only. When a file in `tools/sync-server` changes, install it again as above and run `systemctl daemon-reload`.

The updater trusts this repository's GitHub releases. The SHA-256 catches a damaged download, not a forged release, because both come from the same place.

## Deploy

- [ ] Point the `torflix` DNS record at the server.
- [ ] Add a virtual host for `torflix.thiscord.com.tr` only. Terminate TLS with a certificate for that name. Forward to `127.0.0.1:8650` and nothing else. Allow bodies up to 256 KiB. Do not log request bodies or `Authorization` headers. Pass the caller on in `X-Forwarded-For`.
- [ ] If Thiscord terminates TLS on port 443 itself, put a TLS passthrough in front of both: route by SNI, sending `torflix.thiscord.com.tr` to the virtual host above and everything else to Thiscord unchanged. Move Thiscord to a loopback port, and keep the client address it sees correct, for example by letting only its CDN's ranges through and trusting the loopback proxy.
- [ ] Install and start the service as above.
- [ ] Viewers turn sync on in Torflix by themselves. To make a space for someone with sign-ups closed, run `torflix-sync create-space --data /var/lib/torflix-sync NAME` as `torflix-sync` (`runuser -u torflix-sync -- /opt/torflix-sync/current/torflix-sync ...`) and pass on the code privately. It is valid for 24 hours and works once.
- [ ] `torflix-sync-backup.timer` copies the database daily to `/var/lib/torflix-sync-backups`, without receipts, and deletes copies after a week. Keep encrypted copies off the server, deleted after a week too. A deleted space survives in backups until they age out.

## Verify

- [ ] `https://torflix.thiscord.com.tr/v1/state` answers 400 without the version header and 401 with it but without a credential, over a certificate valid for that name. Plain HTTP redirects or is refused.
- [ ] Every Thiscord check recorded before still passes.
- [ ] Turn sync on for a profile, add a second computer with the code, pause an episode on one and resume it on the other.
- [ ] Stop the service: Thiscord still passes its checks, and both computers keep playing, with Settings showing that sync is waiting. Start it again and they catch up.
- [ ] Restore the latest backup to a scratch directory and run `torflix-sync spaces --data SCRATCH` on it.
- [ ] Log lines show only method, route, status and duration.

## Restore a backup

1. Stop the service.
2. Move `sync.db` and its `-wal` and `-shm` files aside in `/var/lib/torflix-sync`, then copy the backup in as `sync.db`, owned by `torflix-sync` with mode 0600.
3. Start the service.

The updater puts its copy from before an update, `before-<version>-*.db`, back by itself when the new version fails to start.

Devices that synced after the backup was taken send changes based on revisions the service no longer has. Those come back stale, and each device adopts the restored record or lists a conflict. Devices paired after the backup must pair again. Revoked devices' credentials are valid again, so revoke them again.

## Roll back

1. Remove the `torflix.thiscord.com.tr` virtual host and reload the proxy. Leave everything else as it was.
2. Stop and disable the service and both timers. Keep its data directory and backups until viewers are told.
3. Check Thiscord again.

Desktop apps keep their history and queue changes until the service returns, or until each viewer unlinks.
