# The iPhone app

Torflix on an iPhone (`ios/`): Home, the search, title pages, the player, downloads, followed series, ratings, suggestions, watch sync and settings, as on the desktop. The screens are SwiftUI. Everything behind them is the same Rust code the desktop app runs.

It finds and opens films in one of two ways, and the screens show no difference:

- **Through your computer.** A phone that is paired with Torflix on a computer has the computer ask the indexers, torrent and send the original file, never converted. That spares the phone's battery and address, and the computer's finished downloads play too.
- **By itself.** The phone asks the indexers and torrents with the desktop's engine (`crates/torrent`), once its viewer allowed that.

A paired computer is used while it answers. When it does not, the phone goes on by itself, or asks whether it may. Settings › Computer › Use this phone only leaves the computer out. A phone that may not torrent also has the computer look for what waits in Downloads for a source.

```
SwiftUI app (ios/Torflix)
  AetherEngine              FFmpeg and Apple's decoders, through its IOReader
  crates/mobile             Torflix without a window, for Swift, written out by UniFFI
  crates/app                what the desktop app does too: sources, downloads, following, ...
    films.rs                Here, this device, and There, the paired computer
    phones.rs               the computer's side
  crates/companion          the connection between the two, over iroh
  crates/torrent            librqbit, the cache, web seeds
```

## Pairing

On the computer open Settings › Phones, turn it on and press Add a phone. The phone scans the picture there, or takes the code as text. A code works once and for a quarter of an hour. The phone then takes over the TMDB token, the sources and the subtitle keys of the computer, and offers its profiles. A profile of the same name on the phone becomes that one, and its history joins the shared one. Watching as one of them joins its [watch sync](watch-sync.md), which the computer turns on if it was off, so history, lists and ratings are the same on both.

Each device has a key of its own, kept in the system's credential store, and the computer answers only the phones it is paired with. Settings › Phones lists them and forgets them. Torflix has to run on the computer, in the tray or menu bar at least, and the computer has to be awake: it stays so while a phone plays.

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

A free account signs for seven days. The scheduled job (launchd) looks once an hour while the Mac is awake and signs again when less than three days are left. It does so with Apple's own tools, `xcodebuild` with the account Xcode is signed in to, and `devicectl` to install. It signs the app that `install` built last and never builds this checkout, so work in this checkout does not reach the phone by itself. When the phone is not in reach it tries again the next hour, and with less than a day left the Mac shows a notification. All it keeps, with its log, is in `~/Library/Application Support/torflix-phone`.

With a free account an export cannot fetch the new profile: it asks for a certificate type Apple's server does not take. A build can, so the script first builds an empty app with the same identifier, which is never installed, and then exports with the profile that brought.

## The connection

[iroh](https://www.iroh.computer) connects the two devices, encrypted from end to end. Settings › Phones on the computer chooses how far:

- **Anywhere** connects directly where it can and through a public relay of iroh's makers, number 0, where it cannot. The relays and their address lookup see that two devices talk, their addresses and when, not what they say. They limit each connection far below what a film needs, so a phone on mobile data often cannot watch through them.
- **Anywhere, my own relay** uses that one and nobody else's relay or lookup.
- **This network only** leaves both out.

A phone keeps what was chosen when it paired: pair again after a change.

### Your own relay

Any computer with a public address will do. Its address goes into Settings › Phones as `https://relay.example.org:7843`, with its token. The token becomes part of the code, so a paired phone can use the relay until the token is changed.

The relay is iroh's own program, `iroh-relay`, in the version of the `iroh` crate in `crates/companion/Cargo.toml`, from [its releases](https://github.com/n0-computer/iroh/releases). This is its configuration:

```toml
http_bind_addr = "127.0.0.1:7844"
enable_quic_addr_discovery = true
enable_metrics = false
access.shared_token = ["32 random characters"]
relay_urls = ["https://relay.example.org:7843/"]

[tls]
hostname = "relay.example.org"
https_bind_addr = "[::]:7843"
quic_bind_addr = "[::]:7842"
cert_mode = "Reloading"
manual_cert_path = "/etc/torflix-relay/tls/fullchain.pem"
manual_key_path = "/etc/torflix-relay/tls/privkey.pem"
```

- Open TCP 7843, which carries the film, and UDP 7842, which tells a device its public address and so helps the two connect directly. Any TCP port works in place of 7843; 443 gets through the most networks.
- The name must lead to the computer itself, not to a CDN such as Cloudflare's proxy.
- The certificate must be one that is publicly trusted. The relay reads it again by itself after a renewal.
- Without the token anybody can use the relay. Everything a phone plays through it passes the computer twice, in and out.

### What the two say

It is in `crates/companion/src/wire.rs`, and the questions beside films' bytes are in `crates/app/src/films.rs`. The phone opens a QUIC stream at an offset and the computer sends from there on. The stream's window of 16 MiB is the read-ahead: the computer reads the torrent only as far as the phone takes it. A seek drops the stream and opens another. A connection that was lost is made again and the read goes on; after 12 seconds without the computer the read fails and the app says why. The computer keeps a film open for five minutes after its last use and torrents into a cache folder of its own for phones.

Both sides have to know the same questions: update Torflix on the computer and on the phone together.

## What a phone does differently

- iOS lets the app work only while it is open or plays. New episodes are looked for, prepared and announced only then, and downloads wait too. The computer goes on by itself.
- Downloads go into the app's own folder, which backups leave out. They come from the computer when it answers. Films put into the app's folder in Files can be added to the library.
- The cache is in the app's Caches folder, which iOS may empty while the app does not run. The film that plays is kept whole, whatever its size.
- Trailers open in YouTube: yt-dlp cannot run on iOS.
- Another cut of a film goes on at the saved place, where the desktop asks first. Comparing recommenders, the first-run questions about titles seen, preview pictures of the whole seek bar and searching for black bars are on the desktop only.
- `Reader::nudge` in `crates/torrent` ends the read that waits and keeps the reader good. AetherEngine reuses a reader after it cancels one.

## Testing without a phone

`cargo test -p torflix-mobile` plays, downloads and resumes a film by itself and through a computer, with a seeder and both devices in one program.

The Simulator plays both ways as well. Use a freely licensed film and a local seeder, and a copy without sound: the Simulator plays through the Mac's speakers.

```sh
ffmpeg -i film.mkv -c:v copy -c:a ac3 -af volume=0 silent.mkv
cargo run --release -p torflix-torrent --bin torflix-seed -- silent.mkv --rate 20
TORFLIX_PEERS=127.0.0.1:6881 cargo run -p torflix-app --example serve_phones -- <folder> <videos>
```

`serve_phones` is the computer's side without a window. It prints the code to pair with, keeps its library in the folder and offers the videos as files of its own. With `TORFLIX_PEERS` a torrent comes from that peer alone: no trackers, no DHT. The app takes the same variable when it is to torrent by itself.

On 30 December 2026 the iPhone 18 Pro Simulator (iOS 27.3, decoding in software) paired with `serve_phones`, searched the Internet Archive and PeerTube through it, played Big Buck Bunny (1080p H.264, AC-3 5.1, MKV) from a seeder behind it with its subtitle file, resumed it, and downloaded it at 31 MB/s.

The same day an earlier, bare app played Sintel (H.264, MP4) on an iPhone 15 Pro with hardware decoding: torrented by the phone on Wi-Fi and on mobile data, and from a computer over a direct link. Sound went on with the screen off. Renewing the signature worked over Wi-Fi with the phone unlocked and locked. Through a public relay a film came at 0.1 to 0.5 Mbit/s with 6 seconds of delay, which cannot be watched. Through a relay of the owner's, forced between two ends on one Mac, it came at 73 Mbit/s with 0.1 seconds. Still to be seen on an iPhone: this whole app, HDR and Dolby Vision, the lock screen's controls, picture in picture, the owner's relay from mobile data, heat and battery.
