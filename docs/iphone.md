# The iPhone app

A bare app in `ios/` that plays one film from a link. It proves the two ways a phone can use Torflix, and has no catalogue, library or sync yet.

- **Standalone.** A magnet link is torrented by the phone itself, with the desktop's torrent engine (`crates/torrent`).
- **Companion.** The code that `torflix-serve` prints on a computer streams the film that computer torrents: the original file's bytes, never converted.

The player asks for bytes and does not know which of the two it plays.

```
SwiftUI app (ios/Torflix)
  AetherEngine              FFmpeg and Apple's decoders, through its IOReader
  crates/mobile             what Swift calls, written out by UniFFI
  crates/companion          Film: TorrentFilm here, or RemoteFilm over iroh
  crates/torrent            librqbit, the cache, web seeds
```

## Building

Xcode 27 and the pinned Rust toolchain.

```sh
ios/build-rust.sh           # or `sim` or `device` for one of them
open ios/Torflix.xcodeproj
```

`build-rust.sh` writes `ios/build/`, which git ignores: the static library as an XCFramework and the Swift that calls it. Run it again after a change to the Rust side. Without a signing account the app builds for the Simulator, and with `CODE_SIGNING_ALLOWED=NO` for an iPhone, where it then cannot be installed.

The app is for sideloading with a free Apple account. That allows no paid entitlements, and an app extension would use up one of the ten identifiers a week, so there are none. Who signs it goes into `ios/Signing.local.xcconfig`, which git ignores; `ios/Torflix.xcconfig` says what to put there. The repository is public: keep Apple IDs, team and device identifiers, certificates and profiles out of it.

AetherEngine is under the LGPL 3 with an App Store exception and brings FFmpeg (LGPL 2.1) as frameworks. They stay separate frameworks inside the app and are not linked into it.

## On the iPhone

Sign in to a free Apple account in Xcode › Settings › Accounts, connect the iPhone by cable and turn on its Developer Mode. Write `ios/Signing.local.xcconfig`; the team's ten characters appear as `DEVELOPMENT_TEAM` in the project when you choose the team in Xcode, and must not be committed there.

```sh
ios/build-rust.sh device
ios/phone.sh install        # build, sign and install this checkout
ios/phone.sh schedule       # and let the Mac keep it signed
ios/phone.sh status         # hours left
ios/phone.sh unschedule
```

A free account signs for seven days. The scheduled job (launchd) looks once an hour while the Mac is awake and signs again when less than three days are left. It does so with Apple's own tools, `xcodebuild` with the account Xcode is signed in to, and `devicectl` to install. It signs the app that `install` built last and never builds anything, so work in this checkout does not reach the phone by itself. When the phone is not in reach it tries again the next hour, and with less than a day left the Mac shows a notification. All it keeps, with its log, is in `~/Library/Application Support/torflix-phone`.

An export that has to fetch a new profile fails with a free account, on a certificate type Apple's server does not take, but the profile has come by then. The script exports a second time, which works.

## The computer's side

`torflix-serve` stands in for the desktop app, which does not serve films yet.

```sh
cargo run --release -p torflix-companion --bin torflix-serve -- "magnet:?..."
```

It prints a code to paste into the app. The code holds the computer's addresses and a secret made for this run. Whoever has it can read this one film until the program ends, and nobody else can.

[iroh](https://www.iroh.computer) connects the two devices, encrypted from end to end. It goes directly where it can and through a relay of its makers, number 0, where it cannot. The relays and their address lookup see that two devices talk, their addresses and when, not what they say. `--local` leaves both out and works on the local network only.

What they say is in `crates/companion/src/wire.rs`. The phone opens a QUIC stream at an offset and the computer sends from there on. The stream's window of 16 MiB is the read-ahead: the computer reads the torrent only as far as the phone takes it. A seek drops the stream and opens another. A connection that was lost is made again and the read goes on; after 12 seconds without the computer the read fails and the app says why.

## What a phone does differently

- The cache is in the app's Caches folder. Films that are not playing are deleted beyond 2 GB when the next one opens. The film that plays is kept whole, whatever its size. iOS may empty the folder while the app does not run.
- Uploads to peers are limited to 1 MB a second. The app does not tell mobile data from Wi-Fi yet.
- `Reader::nudge` in `crates/torrent` ends the read that waits and keeps the reader good. AetherEngine reuses a reader after it cancels one.

## Testing without a phone

The Simulator plays both ways. Use a freely licensed film and a local seeder, and a copy without sound: the Simulator plays through the Mac's speakers.

```sh
ffmpeg -i film.mkv -c:v copy -c:a ac3 -af volume=0 silent.mkv
cargo run --release -p torflix-torrent --bin torflix-seed -- silent.mkv --rate 20
cargo run --release -p torflix-companion --bin torflix-serve -- silent.mkv.torrent --peer 127.0.0.1:6881 --local
```

A magnet link that names its peer (`&x.pe=127.0.0.1:6881`) is torrented from that peer alone: no trackers, no DHT.

On 30 December 2026 this played Big Buck Bunny (1080p H.264, AC-3 5.1, MKV) in the iPhone 18 Pro Simulator from a 20 Mbit/s seeder, both ways, with seeks into parts that had not arrived, a refused link and a computer that vanished. The Simulator decodes in software.

The same day it played Sintel (H.264, MP4) on an iPhone 15 Pro, both ways, with hardware decoding: torrented from its public swarm on Wi-Fi and on mobile data, and from a computer over a direct link. Sound went on with the screen off. Renewing the signature worked over Wi-Fi with the phone unlocked. Still to be seen there: HDR and Dolby Vision, the lock screen's controls, picture in picture, the relay route, a renewal while the phone is locked, heat and battery.
