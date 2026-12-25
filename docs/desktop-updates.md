# Stage 8 CI/CD and automatic desktop updates

This is stage 8 of the [roadmap](roadmap.md#8-cicd-and-automatic-desktop-updates). It follows the [release and update design](updates.md). A version tag builds both desktop packages on the self-hosted runners, signs an update manifest and publishes a stable GitHub Release. An installed Torflix finds the new version, downloads it in the background and offers to install it the next time Torflix starts. A version that fails to start after it has begun counting its starts is rolled back with its database (see Recover below).

## Decisions

- **Release repository.** Packages are published to this repository's public GitHub Releases, [BugraEryilmaz/torflix](https://github.com/BugraEryilmaz/torflix/releases). The binaries are public. A build can name another repository with `TORFLIX_RELEASE_REPO`, for example a dedicated release repository or a test one.
- **Targets.** Windows x86_64 as a zip of the `Torflix` folder, and macOS Apple silicon (aarch64) as a gzipped tar of `Torflix.app`. Those are the two runner machines. Intel Macs and Windows on ARM are not built.
- **Signing identities.** None yet. Authenticode certificates and Apple Developer membership cost money and are left to the owner. Without them, Windows SmartScreen may warn on first launch. On macOS the app is ad-hoc signed and not notarized, so a downloaded copy has to be opened with Control-click › Open the first time. Updates that Torflix downloads itself are not quarantined. Ed25519 verification of the update manifest is mandatory either way.
- **Version.** The released version is `crates/desktop/Cargo.toml`'s. A tag `v1.2.3` must match it.
- **Icons.** `torflix-release icons` renders [torflix.svg](../assets/torflix.svg) into `assets/torflix.ico` (16 to 256 px) and `assets/torflix.icns` (16 to 1024 px). Both are committed. The Windows executable embeds the `.ico`. The macOS bundle carries the `.icns`.

## What the viewer sees

Settings › Updates shows the running version and how new versions arrive:

- **Download automatically** (the default): check once a day and download in the background.
- **Ask before downloading**: check once a day, then wait for **Download**.
- **Only when I check**: no scheduled checks.

**Check now** checks at once. The status line says whether Torflix is up to date (and when it last checked), checking, downloading (with a percentage), ready, or why the last attempt failed and that it will try again. Release notes are shown as plain text and never acted on. **Restart to update** quits, installs and starts a downloaded version. A plain quit installs nothing: when Torflix next starts with a checked download waiting, Home shows "Torflix <version> is ready to install" with **Install and restart** and **Skip**. Skip hides the offer until the next start; Settings still offers Restart to update. Installing only on the viewer's choice also covers quits that skip Torflix's own close, such as Quit from the macOS Dock.

Hiding to the tray, a crash or an interrupted shutdown never installs anything. Development builds, and builds made without an update key, say why they cannot update themselves.

## How it works

The [`torflix-update`](../crates/update) crate does the work:

- **Check.** `GET /repos/{owner}/{repo}/releases/latest` with the last ETag. Drafts, prereleases, versions not newer than the running one and versions that failed here before are ignored. The release must carry `torflix-update.json` and its detached signature `torflix-update.json.sig`. The signature must verify with a key built into the app (`TORFLIX_UPDATE_KEYS` at build time, `id:hex` pairs) using strict Ed25519 over the manifest's exact bytes. The app, channel, schema and version are checked, and exactly one package must fit this computer's OS, architecture and package type. Its published size must match the manifest's. GitHub's `Retry-After` and rate-limit headers are respected. Network errors back off from 15 minutes to a day.
- **Stage.** The package downloads to `<data>/updates/staged/<version>/` as a `.partial` file that resumes with a `Range` request after an interruption. It needs its size plus 64 MiB free, may not grow past the manifest's size, and must match its SHA-256, or it is deleted. While a video plays the download pauses briefly after every 64 KiB, leaving the bandwidth to playback.
- **Install.** When the viewer chooses Install and restart or Restart to update, Torflix quits and, after the database is closed, Torflix copies `torflix-update-helper` to `<data>/updates/helper/` and starts it with a plan. The helper waits for Torflix to exit and checks the package's digest again. It unpacks the package beside the application folder (refusing absolute paths, `..`, links and devices) and checks the package's `torflix-package.json` marker. Then it renames the folder to `<name>.previous` and the new one into place, and renames back if that fails. Only copies installed from a package carry a marker, so a development build is never replaced. Profiles, history, downloads and credentials live outside the application folder.
- **Recover.** The new version is on trial until it has opened its database and drawn its first frame. That confirms it and deletes the previous version. If it starts twice without confirming, not counting starts [hidden in the tray](desktop.md#starting-with-windows), or cannot open its database, the helper puts the previous version back. It also restores the database copy that the new version's migrations took (`torflix.db.v<N>.bak`, the oldest made since the install). The version is then never offered again. The helper logs to `<data>/logs/update.log`. Only the new version can count its own starts, so one that cannot start at all (a library missing on this computer) is not rolled back by itself. The previous version stays in `<name>.previous` until the new one is confirmed: rename it back by hand, or reinstall from the release page. The packaging smoke test exists to keep such a version from being published.

## Installing

Download the installer for your computer from the [latest release](https://github.com/BugraEryilmaz/torflix/releases/latest). Releases are not code-signed yet, so the system warns the first time.

- **Windows.** Run `torflix-<version>-windows-x86_64-setup.exe`. If SmartScreen says it protected your PC, choose **More info**, then **Run anyway**. The installer needs no administrator rights: it installs for your account in `%LOCALAPPDATA%\Programs\Torflix`, adds Torflix to the Start menu, and lists it under Settings › Apps for uninstalling. Uninstalling keeps your profiles and history.
- **macOS.** Open `torflix-<version>-macos-aarch64.dmg` and drag Torflix to Applications. Torflix updates itself by replacing its app, so it needs to be able to write where it is: a standard (non-administrator) account should drag it to the Applications folder in its home folder (`~/Applications`) instead. On first start macOS says it cannot verify Torflix: choose **Done**, then open System Settings › Privacy & Security and choose **Open Anyway** next to the Torflix message, and confirm.

The `.zip` and `.tar.gz` packages are the same app without an installer; Torflix updates itself from them.

## Releasing

[`.github/workflows/release.yml`](../.github/workflows/release.yml):

1. **Package.** On both runners: check that the tag matches the desktop version. Build in release mode with the trusted keys, and bundle with `torflix-release bundle`. On macOS that builds the [patched libmpv](../tools/mpv-macos/build.sh) once per runner, retrying with the Swift module-map workaround from [the GPUI probe](gpui-probe.md) if the Command Line Tools need it. The bundler copies every non-system library into `Contents/Frameworks`, together with MoltenVK, the Vulkan driver libmpv opens at run time, and its manifest. It rewrites install names and ad-hoc signs the bundle. A packaged app points the Vulkan loader at its own MoltenVK only. Then the package is smoke-tested: it is unpacked into an empty folder and started with `--version`, with no development libraries reachable. On macOS the test also runs `codesign --verify`, checks with `otool` that nothing loads from outside the bundle, and checks that MoltenVK and its manifest are there.
2. **Installers.** Each package is also wrapped for a first install: on Windows a per-user installer built with [Inno Setup](../tools/windows/torflix.iss) (`torflix-<version>-windows-x86_64-setup.exe`), on macOS a disk image with an Applications link (`torflix-<version>-macos-aarch64.dmg`), which is mounted and checked like the package. Installers are published beside the packages but are not in the update manifest; updates keep using the packages.
3. **Sync server.** On the [self-hosted Linux runner](ci.md): build `torflix-sync` statically for `x86_64-unknown-linux-musl`, check that it is static and opens an empty data folder, and package `torflix-sync-<version>-linux-x86_64.tar.gz` with a `.sha256` file. It is published beside the desktop packages but is not in the update manifest. A server [installs it itself](sync-deploy.md#updates).
4. **Dry run.** On pull requests that touch packaging: sign a manifest over the two real packages with a throwaway key and verify it. Nothing is published.
5. **Publish.** On a tag, in the protected `release` environment:
   - Check that the tagged commit is on master and that the version is newer than the latest release.
   - Write and sign `torflix-update.json`, then verify it and every package.
   - Create a draft release, upload everything, including the installers and the sync server, and check that every file arrived.
   - Only then publish it as the latest stable release. A failed run leaves the previous release in place.

### yt-dlp

[Trailers](catalog-sources.md#trailers) need yt-dlp, and YouTube breaks an old one within weeks or months. [`tools/yt-dlp/pin.json`](../tools/yt-dlp/pin.json) names the version both packages carry, with the SHA-256 of each platform's archive. The Package step downloads it, checks it and puts its folder beside the program on Windows, and in `Contents/Resources` on macOS, where only the arm64 half of its libraries is kept. The smoke test starts it through the installed copy (`torflix-desktop --trailer-program`).

`tools/yt-dlp/renew.ps1` pins the newest release, with the checksums that release publishes. A tagged build refuses to go on while the pin is not the newest. Torflix never fetches a yt-dlp by itself: the only way in is a signed Torflix update. When trailers stop working for everyone, a release with a new pin brings them back.

### One-time setup

1. Generate the signing key on a trusted computer: `cargo run -p torflix-release -- keygen --id torflix-1 --secret-out torflix-1.key`. It prints the public key as `torflix-1:<hex>`.
2. In the repository settings, create the environment `release` with required reviewers. Add the secret `TORFLIX_UPDATE_SIGNING_KEY` with the content of `torflix-1.key`, then delete the file. Keep an offline backup: without the key, installed copies cannot verify new releases.
3. Add the repository variable `TORFLIX_UPDATE_KEYS` with the public key. To rotate, publish a release that trusts both keys (`old:hex,new:hex`) before signing with the new one.

### Cutting a release

Run `pwsh tools/yt-dlp/renew.ps1` and play a trailer. Bump `version` in `crates/desktop/Cargo.toml`, merge, then tag the merge commit `vX.Y.Z` and push the tag.

## Tests

`cargo test -p torflix-update` runs the update flow against a fake GitHub server:

- a signed upgrade installs, is confirmed, and the previous version is removed;
- a version that keeps failing is rolled back, with the database backup taken after the install and not an older one;
- a forged signature, a missing key, a package for another computer, a size mismatch, a version that is not newer and a prerelease are refused or ignored;
- a tampered download is discarded, and a staged package changed before installation is refused;
- an interrupted download resumes with `Range`;
- too little free space is reported before downloading;
- rate limits wait as asked, and an unchanged ETag is a cheap no-op;
- packages cannot write outside their folder, and a development build is not replaced.

## Still to do

- A real upgrade between two CI-published versions in an isolated test repository, then the first real release. Both need the signing key from the setup above.
- Authenticode signing on Windows, and Developer ID signing and notarization on macOS.
- Tagged releases build on the same self-hosted runners and Cargo cache as pull requests. The `release` environment gates the signing key, not the machine, so leftovers from an earlier job could reach a release build. A runner kept only for releases, or a clean checkout and cache for tag builds, would close that.
