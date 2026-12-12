# Desktop releases and automatic updates

[Product plan](plan.md) · [Architecture](architecture.md) · [Implementation checklist](roadmap.md)

Ship the complete desktop app through GitHub Releases. GitHub Actions builds the packages. Torflix checks GitHub directly and verifies what it downloads. The optional watch-sync server has its own deployment lifecycle and receives no update traffic.

## Distribution decision before the first release

The source repository is [BugraEryilmaz/torflix](https://github.com/BugraEryilmaz/torflix) and is private. Set the release repository's owner and name at build time. Use a dedicated desktop release feed so a sync-server release can never replace the latest desktop release.

The simplest setup for friends is a GitHub repository with publicly readable releases. This makes the binaries public, even if the source lives elsewhere. If distribution must stay private, use a separate read-only credential per authorized viewer stored in the OS keyring. Never embed a shared GitHub token in the app. Decide visibility before publishing anything. See [GitHub's Releases API](https://docs.github.com/en/rest/releases/releases#get-the-latest-release).

[Windows signing](https://azure.microsoft.com/en-us/pricing/details/artifact-signing/) and [Apple Developer membership](https://developer.apple.com/programs/whats-included/) may cost the publisher money. Viewers need no paid signing account. Where required platform credentials are unavailable, keep Ed25519 verification mandatory and offer manual installation only if the platform permits it.

## GitHub Actions pipeline

1. **Check changes.** On pull requests and branch pushes, run formatting, clippy, locked workspace tests and desktop builds on Windows, macOS and Linux. Use read-only permissions and keep release credentials out of these jobs.
2. **Prepare a version.** A protected desktop tag such as `v1.2.3` triggers the release workflow. Validate that the tag, package version and approved source commit agree. Serialize stable publication so an older build cannot supersede a newer one. Keep prereleases outside the stable feed.
3. **Package each target.** Bundle the matching Rust application, libmpv and other native dependencies, icons and notices. Use pinned build inputs. Sign platform packages as appropriate, finish notarization where required and smoke-test the final packages on clean systems.
4. **Sign an inventory.** After every required target succeeds, compute SHA-256 and size for the final files. Produce a versioned `torflix-update.json` and a detached Ed25519 signature over its exact bytes. Include app ID, release version, channel, source commit, signing key ID and one entry per OS, architecture and package type with minimum supported OS, asset name, size and hash.
5. **Publish together.** Create a draft GitHub Release, upload packages, manifest, signature and notes, and verify that all expected assets are present. Publish as latest stable only after the checks pass. A failed build leaves the previous stable release available. Enable [immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases) where available. Ship corrections as newer versions.

Keep the signing key in a [protected release environment](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments). Pin third-party actions to reviewed revisions. Restrict release-writing permissions to the publication job and intended repository. If the publishing repository is separate, use a credential scoped to that destination. Bundle trusted verification keys with the desktop app and introduce replacement keys in a release signed by an existing trusted key.

## Desktop behavior

- **Check.** On startup if due, then every 24 hours while open or in the tray, request `GET /repos/{owner}/{repo}/releases/latest` over HTTPS. Use a cached ETag, respect [GitHub retry guidance](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api) and back off on network errors. A manual check skips the local interval. Respect offline mode. A failed check has its own status, distinct from “Up to date”.
- **Select.** Accept only a stable semantic version newer than the running build. Reject drafts, prereleases and mismatched tags. Fetch the signed manifest and verify it with a bundled public key using [strict Ed25519 verification](https://docs.rs/ed25519-dalek/latest/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict). Check app identity, version, schema, channel, platform, architecture and package type. Require exactly one compatible asset from that release.
- **Stage.** In automatic mode download in the background, yielding to playback. In notify-only mode wait for approval. Manual mode skips scheduled checks. Use a private staging directory outside media storage, reserve free space, enforce size limits and verify the final digest. Discard damaged files. Never run arbitrary commands or follow installer instructions from release notes.
- **Install.** Show the pending version in GPUI. On normal quit or an explicit restart, checkpoint playback, persist download and sync queues, and close the database. Recheck the staged package before installation. A tray minimize, crash or interrupted shutdown never triggers installation. A normal quit leaves the app closed. A requested restart reopens it.
- **Recover.** Retain the prior application until the new build opens the database and renders its first window. Use transactional migrations and take a pre-migration backup. If startup fails, restore the previous compatible application and database state before accepting new writes. Flag the failed version to prevent a retry loop. Keep profiles, offline downloads and credentials outside the install directory.

## Target packages

| Platform | Proposed installation path | Verification and fallback |
| --- | --- | --- |
| Windows | Per-user installation with a short-lived helper that waits for process exit and switches versioned directories | Check the expected publisher for [Authenticode-signed packages](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool). Keep the previous version on locked files or permission failure. |
| macOS | Replace the complete app bundle using a separate installer helper after quit | Check bundle identity, signing team and [notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution). If authorization is needed, offer an interactive installation. |
| Linux | Stage a replacement AppImage beside the current user-owned AppImage and switch by same-filesystem rename | Preserve executable permissions. For package-manager installations, expose available versions and use the owning package manager for installation. |

The manifest signature is mandatory on all targets. Confirm signing identities, supported CPU targets and installer permissions during packaging. Show a manual installation option when the installation method cannot safely update itself. Never bypass verification.
