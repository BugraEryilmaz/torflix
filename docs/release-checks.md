# Stage 9 release checks

This is stage 9 of the [roadmap](roadmap.md#9-release-checks). It records what is checked before Torflix binaries are shared, fixes what the checks found, and lists what still needs a person, a clean machine or a decision.

## Continuous integration

[CI](ci.md) runs Clippy with warnings as errors, every test that is not ignored, and a build on both self-hosted runners for each pull request, and `cargo fmt --check` on the Windows one. The tests use local fixtures: loopback HTTP servers, seeders on `127.0.0.1`, temporary folders and in-memory databases. Tests that need a real service are `#[ignore]`d with the reason and run by hand:

- `providers/tests/live_search.rs` searches the validated public providers;
- `desktop/src/sources.rs` `live_archive_release_resolves_and_verifies` plays a public Internet Archive torrent;
- `desktop/src/torrents.rs` `public_transfers_start_once_allowed` joins the public DHT. It used to run in CI, so every test run contacted the DHT bootstrap servers.

A few tests still depend on timing: some compare durations against generous limits (cancellation within a second, timeouts of a few hundred milliseconds), and `requests_the_pieces_being_read_before_the_window` checks the order of concurrent web-seed requests. That one failed once in a full local run under load and passed on every rerun. Make them independent of timing if they fail in CI.

## Hardening

Each kind of bad input the roadmap names has tests. These checks found five bugs, now fixed, each with a test that fails without its fix:

| Input | Covered by | Fixed here |
| --- | --- | --- |
| Malformed torrent paths | librqbit's own checks, web-seed layout checks, safe download names (`policy/download.rs`) | A multi-file torrent with a file named like `C:x` made librqbit create files outside the cache on Windows, because it creates every file of a torrent and a drive-relative part replaces the folder. Torflix now refuses a torrent if any file has a part that is not a plain name (`torrents_naming_files_outside_their_folder_are_refused`). |
| Huge metadata | 16 MiB caps on local `.torrent` files and provider downloads; librqbit's 32 MiB cap on metadata from peers; 4 MiB sidecars | Nothing new. Feeds and catalog replies are still read whole within their timeouts. |
| Invalid subtitle archives | Size, entry count, total size, compression ratio, CRC, ZIP64, encryption, unsafe names and executables (`providers/src/subtitles.rs` tests) | A provider's language string went into the subtitle's file name as is, so `../../x` wrote outside the subtitle folder. Only letters, digits and `-` are kept now. A name containing the Kelvin sign (which lowercases to `k` in three bytes) panicked the subtitle thread; marks are now compared in ASCII. |
| Unsafe URLs | http(s)-only sources, bare PeerTube hosts, HTTPS-only sync servers, no redirects for sync | A Torznab or feed `magneturl` was used even when it was not a magnet, and anything that is not a magnet is read as a `.torrent` file. A feed could make Torflix read a local file or open a network share (`\\host\share`), which on Windows sends the user's NTLM credentials. Only `magnet:` links are kept now. |
| Partial migrations | A backup before each upgrade, one transaction per migration, foreign-key checks, refusal of newer schemas | Nothing new. Stage 8 rolls a failed upgrade back to that backup. |
| Locked credentials | Session-only storage when the store is missing or refuses a write | A store that locked after Torflix started (the macOS keychain after sleep) read as empty. Settings then showed no saved sources, and adding one replaced every saved endpoint, key and feed. Settings now says the store cannot be read and changes nothing until it can. |
| Interrupted updates | [Stage 8](desktop-updates.md)'s update tests: resumed downloads, tampered packages, rollback with the database | — |

### Logs

Every log line passes through the redactor (`platform/redact.rs`), which removes magnets, URL paths and queries, secret parameters, file paths, IP addresses and long hashes. It now also removes secrets written as JSON fields (`"token":"…"`, `"password" : "…"`), with spaces around `=`, and `Bearer` tokens. Provider errors include a short excerpt of the reply, so a login reply that failed to parse could otherwise have logged part of a token.

## Packaging

Stage 8 builds the [Windows and macOS packages](desktop-updates.md) on the runners and smoke-tests each one before publishing: it is unpacked into an empty folder and started with `--version` with no development libraries reachable. On macOS the test also verifies the ad-hoc signature, checks with `otool` that every non-system library is referenced through `@executable_path/`, and checks that MoltenVK is bundled. On both it starts the bundled yt-dlp through the unpacked copy. yt-dlp's libraries are exempt from the check of where macOS loads them from, since they find each other inside its folder, and from the check for the Visual C++ redistributable, since it brings `VCRUNTIME140.dll` along.

## Licences and redistribution

### Native libraries

Both packages include libmpv and the libraries it links, which include FFmpeg.

- **Windows** uses the `mpv-dev-x86_64` build from [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake), pinned by URL and SHA-256 in the workflows (release 20261210, mpv git `afd386480c`). Its `libmpv-2.dll` links FFmpeg and its codec libraries statically.
- **macOS** builds mpv 0.42.0 with [`tools/mpv-macos/build.sh`](../tools/mpv-macos/build.sh) (`-Dlibmpv=true -Dcplayer=false -Dvulkan=enabled -Dcocoa=enabled -Dswift-build=enabled -Dvideotoolbox-pl=enabled`, with a patch that embeds video in Torflix's window and one that keeps a failed start of the sound from ending the app). FFmpeg, libplacebo, MoltenVK and the other libraries come from Homebrew, and the bundler copies them into `Contents/Frameworks`.

mpv is built with its default `gpl` option. Both FFmpeg builds are configured with `--enable-gpl --enable-version3` (the pinned Windows recipe and Homebrew's formula). The combined binaries are therefore distributed under the GPL, version 3 or later. Sharing them means:

- licensing Torflix's own code under GPL-compatible terms;
- offering the complete corresponding source: Torflix at the released tag, the mpv patches, and the exact source and build configuration of libmpv and every bundled library. On macOS that means recording the Homebrew version of each bundled library for every release (`brew list --versions` on the runner);
- including the licence texts and copyright notices of mpv, FFmpeg and the other bundled libraries.

Torflix's own code is licensed under the GNU General Public License, version 3 or later ([`LICENSE`](../LICENSE)), which matches the combined binaries. Every crate's manifest says `GPL-3.0-or-later`, and `torflix-release bundle` puts the licence text in each package: `LICENSE.txt` beside `torflix-desktop.exe` on Windows and in `Torflix.app/Contents/Resources` on macOS. The notices and source offer for the bundled libraries are still to do.

### yt-dlp

Both packages carry [yt-dlp](https://github.com/yt-dlp/yt-dlp) as its project publishes it for each platform (`yt-dlp_win.zip` and `yt-dlp_macos.zip`), pinned by version and SHA-256 in [`tools/yt-dlp/pin.json`](../tools/yt-dlp/pin.json) (2026.12.12 now). Torflix starts it as a program of its own and links nothing of it.

- yt-dlp's own code is in the public domain under the Unlicense.
- The published programs also hold Python 3 (PSF-2.0), OpenSSL (Apache-2.0), SQLite (public domain), curl_cffi and websockets (MIT and BSD), and others, some under the LGPL and GPL. Its project therefore distributes them under the GPL, version 3 or later, which fits Torflix's own licence.
- All their licence texts are in `_internal/THIRD_PARTY_LICENSES.txt`, which stays in the packages. It says where the source of each is.
- The source to offer with a release is yt-dlp's at the pinned version, beside that of the native libraries above.

It adds about 24 MB to the Windows package. It has no part that runs YouTube's scripts: the formats Torflix asks for are found without one.

### Rust crates

The application links 459 third-party crates (the union of Windows and macOS; build scripts, procedural macros and test-only crates excluded). Their exact versions are in `Cargo.lock`. Their licences:

- Most are MIT and/or Apache-2.0.
- A few are BSD-2-Clause, BSD-3-Clause, ISC, Zlib or Unicode-3.0. These are permissive but require their copyright notices in the distribution.
- `option-ext` is MPL-2.0, which applies per file and is met by pointing to its unmodified source.
- `aws-lc-sys` carries OpenSSL-derived ISC terms.

None of them is GPL. To list them with their licences:

```sh
for target in x86_64-pc-windows-msvc aarch64-apple-darwin; do
  cargo tree --locked -e normal,no-proc-macro --target "$target" -p torflix-desktop --prefix none --format "{p} {l}"
done | grep -v '^torflix-' | sed 's/ (\*)$//' | sort -u
```

A release should carry a notices file built from that list, together with the native libraries' licences. Producing one automatically (for example with `cargo about`) is still to do.

### Build flags

Release packages are built with `cargo build --release --locked` on the pinned toolchain (`rust-toolchain.toml`), with `TORFLIX_UPDATE_KEYS` and `TORFLIX_RELEASE_REPO` set by the release workflow. The workspace sets no custom release profile.

## Still to do

These need a person, a machine or a decision, and are not covered by CI:

- **Clean machines.** Start each package on a Windows and a macOS account that has never had mpv, Homebrew or developer tools, and play the core journey. The smoke test hides development libraries but runs on the build machines. A first run in Windows Sandbox found that Torflix needed `VCRUNTIME140.dll`, which a clean Windows lacks. Windows binaries now link the C runtime statically (`.cargo/config.toml`), and the smoke test fails if a packaged binary imports the Visual C++ redistributable ([`check-imports.ps1`](../tools/windows/check-imports.ps1)). A `CARGO_ENCODED_RUSTFLAGS` or `RUSTFLAGS` variable overrides that setting, so do not set either when building releases.
- **Signing.** Authenticode for Windows and Developer ID with notarization for macOS. Without them, SmartScreen warns and Gatekeeper blocks a downloaded app until the viewer allows it in System Settings.
- **Notices.** Ship the bundled libraries' notices and the source offer above. Torflix itself is GPL-3.0-or-later.
- **Packaged-build reruns.** Repeat the HDR, zoom, long-playback, switching, cache, offline and profile checks on packaged builds. HDR needs a capable display with its brightness up, so this is a live session with the owner.
