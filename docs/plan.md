# Torflix product plan

[Architecture and folder layout](architecture.md) · [Implementation checklist](roadmap.md)

Torflix should let you open the app, pick up a movie where you stopped or play the next episode of a followed show. It should explain when an episode will air, when sources appear and how much is ready to watch.

## Agreed scope

- A native desktop application for Windows and macOS. Linux is out of scope for now. Use GPUI for the interface and Rust for application code. Linked native libraries are allowed. No Tauri, webview or separate player installation. Every desktop feature works without a Torflix server except cross-device sync.
- Automatic desktop updates from signed GitHub Releases published by GitHub Actions. Updates work independently of profile sync.
- Personal use with a few friends. Allow multiple local profiles on each installation. Each profile can optionally link its watch state to the same viewer's other devices. Friends get separate private sync spaces.
- Built-in search and comparison across multiple torrent providers, plus magnets, torrent files and feeds. Compare multiple online subtitle sources when a suitable track is missing.
- Support 4K sources, HDR10 output on capable systems, automatic capability detection, manual crop and zoom. Allow a short buffer when switching compatible releases at the same playback time.
- A configurable cache can temporarily grow for the active title. Deliberate offline downloads live separately and survive cache cleanup.
- Check releases and prepare upcoming viewing while open or in the tray. Quit stops playback, polling and transfers. A short-lived installer may finish applying an already verified update. Use direct integrations that can operate on free access for personal use.

## A typical evening

1. **Home** opens on your profile with Continue Watching, Up Next, Newly Available, Coming Soon and recommendations. Each card shows one movie or episode even when many providers list it.
2. **Discover** searches movies and shows. A title page shows artwork, year, synopsis, runtime, release information, episode list, watch status, Follow, Play, Download and Sources. A manual import can be matched or played immediately without waiting for metadata.
3. **Play** first checks for a matching offline copy, then a prepared source. Otherwise it ranks compatible releases across providers. The source picker explains quality, HDR, codec, audio, size, provider, estimated availability and any uncertainty. Open a file picker for ambiguous season packs.
4. **During playback** use the timeline, quality and source menu, audio and subtitle menus, sync adjustment, framing controls and playback information. Changing quality preserves the latest position for matching cuts. A different edition requires confirmation. A failed switch restores the original source when available.
5. **Next episode** offers a cancellable countdown when enabled. Closing playback saves progress. Mark watched, undo, rewatch and mark a season watched are explicit actions. The next regular episode can cross a season boundary. Specials stay separate unless selected.
6. **Downloads and activity** separates permanent downloads, prepared starts and current transfers. Show progress, reason for waiting, disk usage, pause, retry, cancel and delete. Completed downloads work with networking disabled, including saved captions and metadata.

## How a followed series behaves

A schedule entry, a search result and a playable start are distinct. A series can show “Airs Friday” before any release exists. After the first strong match, show “Source found”. Only show “3 min ready” when the exact selected file has enough verified, usable data, and call an episode whole only when all of it is. A cached start cannot guarantee the rest of an episode will stream.

Refresh at launch and on wake, then periodically while running. Check nearer the release window more often. If you are caught up, prepare the newly available episode. If you are behind, prepare your next unwatched episode first. [How much of it](following-preparation.md#how-much-is-prepared) follows how you watch the series: whole episodes where you keep up with it or watch several in a row, a start otherwise, and less for a series you have left alone. Skip automatic downloads for ambiguous matches. Deduplicate notifications across duplicate sources and refreshes. Show a revised date if an episode moves.

A profile owns its follows, progress, recommendation feedback, preferred languages and playback defaults. Allow each profile to opt into background preparation. On a shared computer, use generic tray messages for inactive profiles. Friends on other computers configure their own providers. Local profiles are a convenience for separate histories, without account-level isolation.

## Optional watch sync

Pair a profile on the desktop with the corresponding profile on the MacBook. Pause an episode on one, then open the other to see the same episode in Continue Watching. Finishing it updates Up Next on both devices. Each device chooses its own playable source, language, quality and framing.

The proposed [sync service](sync.md) at `https://torflix.thiscord.com.tr` exchanges watched and unwatched status plus resume positions for matched movies and episodes. Explain exactly what is shared before pairing. It also shares [follows, the watchlist, favorites, ratings and the viewer's own settings](watch-sync.md#what-is-shared). Keep detailed viewing events, suggestions, the device's settings, torrents and downloads local. The VPS operator can see the synced identifiers and progress.

Playback and local checkpoints continue during an outage. Show the last successful sync, pending changes, retry and unlink actions. Never jump an active player to a position received from another device.

## Desktop updates

Check for a new stable desktop version in the background. Download and verify it automatically, then install at the next normal quit. Closing to the tray keeps the current version running. Display the version, release notes, **Restart and update** and **Later**. Never interrupt playback, discard unsaved progress or silently restart an active session.

Settings shows the installed version, last check, pending download and **Check now**. A failed update leaves the current app usable. See [releases and automatic updates](updates.md) for the publication and recovery process.

## Settings and starting defaults

The numbers below are proposals for testing. Every default affecting bandwidth or storage should be visible in Settings.

| Setting | Suggested starting behavior |
| --- | --- |
| Video quality | Auto, with 720p, 1080p and 2160p preferences. Rank by measured capability, source health and throughput. Allow the viewer to insist on a quality or accept fallback. |
| HDR and decoding | Auto detect per display. Prefer HDR10 when supported, offer SDR tone mapping and show actual output status. Hardware decode by default when supported. |
| Framing | Fit initially. Offer Crop encoded bars, Fill, fine zoom, pan, Reset and optional remembered framing per release and display shape. |
| Audio | Ordered language list with Original as an option. Prefer main dialogue unless commentary or description is requested. |
| Subtitles | Ordered languages and understood audio languages. Off, forced only, automatic or always. Auto uses full captions for unfamiliar audio and forced captions when available for familiar audio. Online fallback, accessibility preference, size, position and delay are configurable. |
| History | Checkpoint every 10 seconds plus pause, seek and exit. Mark complete on natural end or after watching into the final 5%. A seek alone never completes an item. Offer manual correction. |
| Watch sync | Off by default for each profile. One press turns it on, and a code from there adds another device. Turning it off keeps local history. Deleting the remote copy is a separate action. |
| Preparation | Opt in. Automatic amount: a new episode of a series you keep up with whole, the next 3 of one you watch in a row whole, 5 minutes of one left alone for 2 months, 10 minutes of any other, or a fixed number of minutes for all. At most three quarters of the media cache. One background transfer, yield to playback. While an episode plays, prepare only the one after it, with bandwidth the player does not need. Prefer unmetered connections and pause on battery when detectable. On Windows, optionally wait while a game or other app is fullscreen, off by default. Allow per-show overrides. |
| Storage | Start with a 2 GiB reusable media target. Show active overage, artwork and subtitle cache, and permanent downloads separately. Keep a proposed 5 GiB disk safety reserve, adjustable per device. |
| Episode and movie checks | Refresh followed schedules every 6 hours, feeds every 30 minutes, and near-release searches every 30 minutes with backoff. Respect provider limits. |
| App updates | Automatic by default, with notify-only and manual modes. Check at startup when due and every 24 hours while running. Defer background downloads on metered connections. |
| Network and notifications | Enable providers independently, set transfer limits and pause background work. Choose release, ready and download notifications. Make the close-to-tray behavior explicit. |

### Suggestions

Build recommendations locally. Continue Watching uses incomplete progress sorted by recent activity. Up Next follows episode order, skipping completed entries. For discovery, read the whole history at once: everything watched, how it was rated, what was given up on and how lately. Every suggestion answers to all of it, never to one title, and says which titles speak for it. A [recommendation model](recommendations.md) that the viewer chooses does this best; without one, the related titles of the whole history are weighed together. Exclude dismissed and completed works and diversify. New profiles can choose genres or browse popular titles. Keep raw viewing history on the device. Individual searches can reveal a title to its provider.

## Provider plan

Provider choices are proposals. Verify free access, usage terms, real coverage and rate limits during integration. The app should never require a paid subscription. Free accounts and personal keys may be needed. Manual imports and saved downloads should remain available if no keys are configured.

| Need | Initial adapters and fallback |
| --- | --- |
| Movie and series metadata | [TMDB search](https://developer.themoviedb.org/reference/search-multi), [season details](https://developer.themoviedb.org/reference/tv-season-details) and [movie release dates](https://developer.themoviedb.org/reference/movie-release-dates). TMDB documents [free noncommercial use with attribution](https://developer.themoviedb.org/docs/faq). Include required credits and let each installation supply its own key. |
| Episode schedules | Cross-check TMDB against [TVmaze episode lists and schedules](https://www.tvmaze.com/api) using shared external IDs. Credit sources. Preserve region, timezone, date precision and provenance. Prefer a matched broadcaster timestamp over a date alone. Show conflicts and recheck instead of guessing. |
| Torrent search | Ship direct adapters for [Internet Archive](https://help.archive.org/help/archive-bittorrents/) using its [metadata API](https://archive.org/developers/metadata.html) and [PeerTube](https://docs.joinpeertube.org/api-rest-reference/api/video.html) instances with compatible torrent-backed files. Validate at least two working endpoints. Both rely on HTTP web seeds, which the engine reads itself. They cover public domain and openly licensed works, not current releases. Also support direct [Torznab](https://torznab.github.io/spec-1.3-draft/torznab/Specification-v1.3.html) endpoints, RSS or Atom feeds, magnets and local torrent files. No required intermediary service. See the [provider probe](provider-probe.md). |
| Missing subtitles | Query [OpenSubtitles](https://opensubtitles.tawk.help/article/about-the-api) and [SubDL](https://subdl.com/api-doc/) together under their respective free limits. OpenSubtitles takes one Torflix application key, with each viewer logging in with a free account for 20 downloads a day. SubDL takes each viewer's own key. Compare results before downloading and allow local subtitle files. |

Metadata coverage is broader than the proposed torrent catalogs. Check a representative list of movies and series you want to watch before treating the provider selection as settled. Support additional direct providers through the same adapter contract. A listed release date never implies a torrent exists. For movies, distinguish festival, theatrical, digital and physical dates by region.

## Hardware acceptance targets

- The 3440×1440 HDR10 desktop with RTX 4070 Ti should play a 2160p HDR10 source, downscale it and remove bars baked into a 16:9 encode without stretching the image.
- The [15-inch M2 MacBook Air](https://support.apple.com/en-ie/111346) has a 2880×1864 built-in display. Apple lists HDR10, HLG and Dolby Vision playback. Verify what Torflix actually outputs on that screen and an external display. Dolby Vision is optional and must be detected per source and playback path.
- Include an SDR-only display. Recheck on display changes. A missing HDR path must leave the viewer with a usable picture and an accurate status.

These are test configurations. No monitor, GPU, screen resolution or paid account is a prerequisite for launching Torflix.
