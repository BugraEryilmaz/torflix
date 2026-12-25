# Stage 3 catalog, sources and quality switching

This is stage 3 of the [roadmap](roadmap.md#3-catalog-source-comparison-and-quality-switching). Torflix can now look up a movie or series, show its details and episodes, compare sources from every provider the viewer has enabled, check one by reading it, add it to the library and switch a playing title to another source without losing its place. It builds on the [provider probe](provider-probe.md) and [stage 2 torrent playback](torrent-playback.md).

## Discover

**Discover** (D) on Home searches TMDB for movies and series. It needs a TMDB API read access token, which Settings keeps in the system credential store. Choosing a result looks it up and opens its page:

- **Details.** Kind, year, runtime, genres, network and status, the synopsis, the director and writers, and up to eight cast members. The page credits TMDB as its terms require, and says that episode schedules come from TVmaze.
- **Artwork.** The poster is fetched once at 342 pixels wide into `artwork` in the [cache directory](desktop.md#where-data-lives) and read from there afterwards.
- **Release dates.** The earliest date of each kind (premiere, limited, theatrical, digital, physical, TV) in the region chosen in Settings, or in every region when that region has none or no region is set. One within 30 days is said in days.
- **Seasons and episodes.** Season chips, regular seasons first and specials last, and each episode's number, name and date. An episode with a known broadcast instant shows it in this computer's time zone, and one that airs within 30 days shows [how many days are left](following-preparation.md#days-to-an-episode). When TMDB and TVmaze disagree on a date or name the row says how. TVmaze's numbering leads unless the two split the series into seasons differently, such as one counting a spring run as a season of its own. That is told by the air dates: most of a TVmaze season aired as a TMDB season with another number. Then the page shows TMDB's seasons and TVmaze only adds broadcast instants, matched by date. An air date only says when an episode was broadcast, not that a source exists.

Each lookup is saved (migration 3, below). If TMDB cannot be reached, the last saved copy opens with a notice. Escape goes back to the results and then Home.

## Seasons numbered differently

Matched by number, two listings that split a series differently mix up episodes years apart, and a new season hides behind last year's of the same number. `policy/numbering.rs` in `crates/core` matches them by date instead.

- **Searching.** Release names, season packs, subtitle services and IntroDB follow the broadcaster's seasons, as TVmaze does. Each episode therefore keeps TVmaze's number beside its own (migration 13, `release_season` and `release_number`), and is looked for by that one. An episode TVmaze does not have yet is taken to be as many seasons ahead as the one before it, which is a guess: its own number would find an earlier episode. An episode in the middle of a season that TVmaze leaves out has no number that is not another episode's: it is looked for as episode 0, which finds nothing rather than the wrong episode. The numbers are kept while TVmaze does not answer.
- **Missing dates.** An episode without a date is shown with the one of the next dated episode in its season, whichever way the seasons are matched. The database keeps only the dates the sites gave, which are what the matching uses. Without it, a season whose first episode has no date at TMDB would count as not announced.
- **Moving.** When a refresh changes a saved series' numbering, watched marks, ratings, library titles, wanted downloads, found sources and notifications move with their episodes, in the transaction that saves the list. An episode the old list hid counts as watched when the ones before and after it are. What belongs to an episode that is no longer listed is dropped, and its library title stays, unmatched.
- **Sync.** The device that moves them shares the result as ordinary changes. A second linked device that still has the old numbering when it receives them moves its marks once more when it updates, so its marks for that series can end up a season off. Update every linked device before opening the series.

## Finding sources

**Find sources** on a movie, or on a chosen episode, asks every enabled provider at once. Each one's line shows how many it found and how long it took, or why it failed. Answers appear as they arrive. Each request may take 30 seconds, or 60 for a Torznab endpoint or feed, because a local Jackett or Prowlarr answers only once its slowest indexer has. A request that runs out of time says "No answer within N s". The search stops waiting after 75 seconds and counts a silent provider as failed. An indexer that is often slow is better added as its own endpoint than through an aggregate such as Jackett's `all`, so it delays only itself.

| Provider | Setting | What it searches |
| --- | --- | --- |
| Internet Archive | On by default | Film items whose title matches, through their torrents and web seeds |
| PeerTube | `video.blender.org`, `vod.newellijay.tv` and `fedi.video` by default, up to 8 | Each instance's videos, through their torrents and web seeds |
| Torznab | None by default | Each endpoint the viewer adds, by IMDb ID or title, as a movie or TV search. An episode's season is searched at the same time, for its packs |
| Feeds | None by default | The items of each RSS or Atom feed the viewer adds |
| Your own source | Always | A magnet link or `http(s)` `.torrent` address pasted on the page |

Torznab addresses, their keys and feed addresses can contain secrets, so Settings stores them as one entry in the system credential store and shows only each one's name and host. They never reach the database or the logs. An indexer is asked for an answer when it is added: one that does not answer is not added, with why under the form, unless the viewer presses **Add anyway**.

The same torrent from more than one provider becomes one row, keyed by info hash or by its whole address, that names every provider that listed it. Different files of one torrent, each PeerTube resolution and listings that state different info hashes stay separate rows. Saved provenance holds no address, page or reply of a private Torznab endpoint or feed: their listings are named by the label given in Settings. The addresses themselves stay in the system credential store.

**Provider health.** Each answer is recorded per provider. After a failure a provider is skipped for 30 seconds, doubling with each further failure up to 30 minutes, for as long as a rate limit asks, or for 30 minutes after a refused key. Skipped providers say so and when they will be tried again. Settings lists each provider's last success and failure.

## Ranking

Rows are ranked best first, and each row lists its reasons: quality, seeders, providers, bitrate and doubts. Under a row stands only what tells it apart or warns about it; the rest, such as the indexer's place in the order of trust, is shown with **Show details**. A site's decorations in a release name (a star, a flag) are dropped when the release is listed.

- **Match.** Each provider rates how surely the release is the title: a name that contains the title and year, or the matching IMDb ID from Torznab, is a confident match. An episode must also carry its number. Archive items without a year in their name are uncertain, and PeerTube videos usually are too.
- **Season packs.** A Torznab or feed release of the episode's whole season, or of several seasons that include it, as in `Show S04`, `Show Season 4` or `Show S01-S07`, is a confident match too. Old series are often seeded only this way. Its name must end the show's name right before the season, so a spin-off such as `Show Legacy S04` is not one, and one dated before the series began is doubtful. Only the episode's file is fetched, and it must be named with the episode's number and pass the checks a release name does: a pack without such a file is passed over. A pack ranks a little below a release of the episode alone, by as much as the seeders of a small swarm, and its size is not read as the episode's bitrate.
- **Quality.** Settings sets Automatic, 720p, 1080p or 2160p. Automatic prefers the tallest release this display shows. With **Only this quality** other resolutions are refused instead of ranked lower.
- **HDR.** Automatic accepts HDR and notes when it would be tone mapped. Prefer ranks it higher. Avoid ranks it far below SDR.
- **Language.** A release in the spoken language the profile prefers, or in the film's original language when it prefers Original, ranks higher, and so does one with several audio languages. One in another language says so.
- **Availability.** Web-seeded releases (the Archive and PeerTube) serve without a swarm and rank higher. Otherwise the reported seeders count, and none counts against it.
- **Refused.** A sample, trailer or other extra, a cinema recording or screener, a file far too small for the runtime or shorter than half of it, a file shorter than eight minutes when the runtime is unknown, a file whose name gives another episode, a resolution other than the one insisted on, or a release whose check failed is listed as not offered, with the reason.

**Play best** plays the top row only when it is recommended: a confident match that nothing refused. Otherwise it explains why and leaves the choice to the viewer. On a title that is in the library the page's own Play uses the saved source, and the list says so: there **Play best match** starts the starred row instead and does not lead the page. Nor does it after a failed start, where the banner's **Try again** leads.

Play does not wait for the whole search. It starts choosing once every indexer it waits for has answered, or 4 seconds after the click when a confident source is known. An indexer whose answers lately took longer than that is not waited for, and one that was never timed is waited for 2 seconds. That holds while a confident source that is well shared is known: one a site serves itself, or one listed with 5 seeders or more. While only barely shared ones are known, Play waits for every indexer, the slow ones too, for up to 10 seconds. Choosing among releases hardly anybody shares takes longer than that, and can end on one that sends slower than its file plays: the least slow one plays then, marked as slow. One that sends less than 35% of what its file needs is not played. When every start that arrived was that slow and nothing else is left to read, the closest is read once more by itself, and after it the next closest: a lone seeder often trickles for its first seconds and sends well after them. The page says “Trying … once more” meanwhile. One that keeps up then plays. When they are no faster, nothing plays, and the page says how far off the best one was.

It then asks the eight best releases for their torrents at once (`sources::choose_to_play`, `policy::availability`). The best one that answers has its start read, and it plays if the start arrives at least as fast as the file plays. A better-ranked release that has not answered is waited for 3.5 seconds. During that wait the best release that did answer is read already, so it plays the moment the wait is over instead of starting its read then. A start that arrives at three times the file's bitrate or more is taken half a second after its first byte, and a slower one is measured for 1.5 seconds or longer. If a read has had nothing after 2 seconds, or has data but not yet the start of the file after 2.5, the next release that answered is read beside it. A read that has sent nothing for 3 seconds no longer keeps the next one from starting. If nothing has sent a byte 2.5 seconds after the first eight were asked, the next eight are asked then. A release that answered and then sent nothing says so apart from one that never answered, and when none of the best ones sent any video the page says how many answered. Each row then says what the check found, once: the sites' seeder claim stands in its health column only until the release was checked.

## Adding a source

**Play** or **Add to library** on a row, or Play best, then:

1. **Resolves** the torrent from its `.torrent` address or magnet link, which needs torrent transfers allowed as in [stage 2](torrent-playback.md#peers-and-limits). A torrent whose info hash differs from the one listed is refused.
2. **Chooses the file.** The video the provider named, if exactly one matches. Otherwise the largest video that is not a sample, trailer or extra, or for an episode the file whose name carries its number. If none stands out, the page lists the videos to choose from.
3. **Checks the stream** by reading the first 2 MiB through the engine and confirming it starts like the `.mkv` or `.mp4` it claims to be. The rate it read at is kept. A source with no data within 45 seconds, or that is not the file it claims, is marked failed and drops to the bottom.
4. **Saves it** as the movie's or episode's library title. A title already in the library gains another source. Its quality, HDR, edition, providers and check result are saved with it. Playing it makes it the title's source, unless the title has a saved position and the new source may be another cut, or its runtime has not been measured yet: then it is saved but not played, and the notice points to Sources, where the player checks its runtime while switching and asks before starting another cut from the beginning.

## Switching sources

**Sources** (O) in the player lists the playing title's saved sources, the playing one marked. Choosing another switches to it:

1. The target opens through the session's own torrent engine, so the source playing, the target and a reopened source share one engine and cache. Torflix reads its header, its end (where an MP4 index or Matroska cues live) and about 12 MiB around the current position, for at most 12 seconds. A read that brings no data for 20 seconds past that is abandoned, and the switch does not start.
2. **Compatibility.** The runtimes the player measured are compared. Within 2 seconds or 0.5% the cut is the same. When a runtime is not known yet but the edition is the same, the switch goes ahead and the player checks it as soon as the new file opens. If it then finds another runtime, the old source keeps playing and Torflix asks whether to play the target from the beginning. Runtimes up to 4% apart may be another cut, and another edition or episode, or runtimes further apart, are one: Torflix says why and asks before playing it from the beginning, and never moves to it at the same time.
3. **The player's transaction.** libmpv loads the target at the last confirmed position while the old file's state is kept: position, pause, speed, the audio language and the subtitle choice by language and forced flag. Once the target shows its first frame the player checks its runtime and that it resumed within 2 seconds. Then it chooses the matching audio and subtitle tracks, restores speed, keeps the crop only if the frame size is unchanged and resumes only if it was playing.
4. **Rollback.** If the target cannot be read, shows no picture within 30 seconds, is another cut or resumes elsewhere, the old source reopens at the saved position, still paused if it was, and the notice says why.

Until the player is handed the target, **Cancel** beside the switch's status calls it off and the current source plays on. Only a switch the player confirms changes the title's saved source. No position is reported while a switch is in progress, so a switch can never complete or mark a title watched. The player tags each switch with its own label, so the status of an earlier switch is never taken for the current one.

The measured runtime of each source is saved for later compatibility checks.

## Database

Migration 3 adds the catalog: `catalog_titles` with their `catalog_ids` (TMDB, IMDb, TVDB and TVmaze), `catalog_releases`, `catalog_credits` and `catalog_episodes`. TMDB IDs are stored as `tmdb-movie` or `tmdb-tv`, because a movie and a series can share a number. An ID that already belongs to another saved title is refused rather than merged. `works` gains `catalog_id`, `season` and `episode`, with one library title per movie or episode. `work_sources` lists every source of a title with its quality, edition, provenance, check result and measured runtime. Existing torrent titles get their current source copied in. `provider_health` and `feed_cursors` hold provider state. A test upgrades a version 2 database with history.

## Cache safety

Every cache opened in one process now shares one record of the folders in use. Checking a source, warming a switch target or reopening after a rollback opens the cache again, and before this change its trim could have deleted the folder of the torrent playing.

## Evidence and limits

- The pass criterion is checked headless through the desktop's own code in `crates/desktop/src/sources.rs` (`seeded_encodes_switch_through_the_shared_engine`). Two encodes of a 30 second pattern (320×180 and 640×360, `crates/player/tests/fixtures`) are seeded from a local engine. The first plays from the torrent, the second opens and is warmed through the shared engine, and the player switches at 3.292 s to 3.292 s. Paused, it switches back and stays paused at the same time. A file of random bytes rolls back to the original encode, paused, within 2.5 seconds of the saved time.
- `crates/player/tests/switch.rs` runs the transaction on local files: a playing switch done 32 ms after the request at the same time, a paused switch, an unreadable target and a shorter cut refused at the same time but played from the start once confirmed.
- `crates/desktop/src/ui/home/tests.rs` drives the pages on GPUI's test platform: a title's details and regional dates, seasons and episodes, merged and ranked sources, provider failures and health, a pasted magnet, Play best refusing an uncertain match, only the requested switch saving a new source, a rollback keeping the old one, a different cut asking first, and Torznab keys staying out of the accessibility tree.
- Live, opt-in tests: `cargo test -p torflix-providers --test live_search -- --ignored` searches the Internet Archive and `video.blender.org` for an open film, and `cargo test -p torflix-desktop live_archive -- --ignored` resolves its best Archive release, chooses the film among 4 files and reads its start at 3 to 9 Mbit/s through the web seed.
- Not yet checked: the new pages on a real display and on macOS, a TMDB search from the running app, a switch between two real releases from the public swarm, HDR to SDR switches on an HDR display, feed cursors (saved, not yet used for conditional fetches), and a region list longer than twelve.
