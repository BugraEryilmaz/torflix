<img src="assets/torflix.svg" width="96" height="96" alt="Torflix app icon">

# Torflix

Created in [T3 Code](https://t3.codes).

Torflix is a planned native Rust and GPUI desktop app for watching movies and series from torrents. It works independently on each device. Profiles can optionally sync watched status, resume positions, follows, lists and preferences through a self-hosted Rust service. Desktop updates come directly from GitHub Releases.

## Project plan

1. [Product plan](docs/plan.md) covers the viewing experience, settings and scope.
2. [Architecture](docs/architecture.md) describes the proposed Rust workspace, data model, playback and background jobs.
3. [Optional watch sync](docs/sync.md) describes device pairing, offline changes and a proposed deployment alongside Thiscord.
4. [Releases and automatic updates](docs/updates.md) covers GitHub Actions, signed packages and recovery.
5. [Implementation checklist](docs/roadmap.md) gives the build order, technical experiments and acceptance tests.
6. [Stage 1 desktop foundation](docs/desktop.md) describes profiles, saved history, settings, data locations and logging in the current app.
7. [Stage 2 torrent playback](docs/torrent-playback.md) covers importing and playing magnets and `.torrent` files.
8. [Stage 3 catalog, sources and quality switching](docs/catalog-sources.md) covers Discover, comparing and checking sources, and switching a playing title to another source.
9. [Stage 4 languages, subtitles and offline downloads](docs/languages-downloads.md) covers language preferences, series choices, subtitle delays, files and online search, and downloads shared by profiles.
10. [Stage 5 following, notifications and preparation](docs/following-preparation.md) covers following series, notifications, preparing the next episode in the background and the Activity page.
11. [Recommendations](docs/recommendations.md) covers what suggestions are made from, ratings, histories from other services, the shelves, the optional model file and how well it does. The [training guide](tools/recommender/README.md) makes that file, and [the series catalog](docs/catalog.md) covers the list of some 50,000 series they are chosen from and its monthly upkeep.
12. [Stage 8 desktop updates](docs/desktop-updates.md) covers installing Torflix, the release workflow, signed update manifests, Settings › Updates, installing at the viewer's choice and recovery from a failed upgrade.
13. [Stage 9 release checks](docs/release-checks.md) covers CI determinism, hardening tests for bad input, log redaction, and the licences and redistribution requirements of the packages.
14. [Performance](docs/performance.md) covers how fast Torflix starts, draws and plays, how to measure it again, and what keeps it so.
15. [iPhone app](docs/iphone.md) covers Torflix on a phone, by itself or through Torflix on your computer, and pairing the two.

[Logo assets](assets/README.md) · [SVG](assets/torflix.svg) · [PNG](assets/torflix.png)

## Try the playback experiment

The [Phase 0A probe](docs/playback-probe.md) plays a local MKV or MP4 with GPUI controls and linked libmpv. The guide covers the Windows and macOS development builds, generated HDR and SDR patterns, and the checks still needed before accepting the playback stack.

The [Phase 0B streaming probe](docs/streaming-probe.md) plays a `.torrent` or magnet link from a controlled local swarm through linked librqbit, using the same player.

The [Phase 0C provider probe](docs/provider-probe.md) runs a catalog of titles through the proposed metadata, torrent search and subtitle providers, and through a Torznab endpoint or RSS feed, and reports coverage, false matches, quotas and failures. The streaming engine also reads torrents from their HTTP web seeds, which the Internet Archive and PeerTube depend on.

The [Phase 0D GPUI probe](docs/gpui-probe.md) opens a Home view with virtualized poster shelves and plays a card's file or torrent inside the same window, with GPUI controls over the video. Its headless tests check keyboard focus, resizing and the accessibility tree without opening a window.

## Licence

Torflix is free software under the [GNU General Public License, version 3 or later](LICENSE). Its packages bundle libmpv and FFmpeg, which are built with their GPL options. See [Stage 9 release checks](docs/release-checks.md#licences-and-redistribution).
