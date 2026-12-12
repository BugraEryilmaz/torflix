# Phase 0C provider probe

This is the third experiment in the [roadmap](roadmap.md#0c-provider-coverage-and-free-access). The `torflix-providers` crate calls each proposed provider directly and normalizes its answers. Its `torflix-coverage` tool runs a catalog of titles through all of them and prints a Markdown report. Nothing here is wired into the player yet.

- **Metadata and schedules:** [TMDB](https://developer.themoviedb.org/docs/getting-started) gives identity, regional movie release dates and season lists. [TVmaze](https://www.tvmaze.com/api) gives broadcast timestamps and specials.
- **Torrent search:** the [Internet Archive](https://archive.org/developers/) and [PeerTube](https://docs.joinpeertube.org/api-rest-reference/api.html) instances, queried directly. The tool also measures the [PeerTube search index](https://search.joinpeertube.org) for comparison, though Torflix should not require it.
- **Subtitles:** [OpenSubtitles](https://opensubtitles.stoplight.io/docs/opensubtitles-api) and [SubDL](https://subdl.com/api-doc).
- **User-supplied search:** a [Torznab](https://torznab.github.io/spec-1.3-draft/torznab/Specification-v1.3.html) endpoint or an RSS feed that the viewer runs or belongs to. Torflix ships neither.

## Run it

Keys come from the environment. A provider without a key is skipped and reported as skipped. The [catalog](../crates/providers/catalog.toml) has 27 titles, each with a note on what it exercises.

```powershell
$env:TORFLIX_TMDB_KEY = "..."            # v3 key or read access token
$env:TORFLIX_OPENSUBTITLES_KEY = "..."   # the application's API consumer key
$env:TORFLIX_SUBDL_KEY = "..."
cargo run -p torflix-providers --bin torflix-coverage -- --index search.joinpeertube.org > coverage.md
```

- `--only NAME` limits the run to the named titles.
- `--peertube HOST` replaces the default instances: video.blender.org, vod.newellijay.tv and fedi.video.
- `--torznab URL` also searches a Torznab endpoint, with its key from `TORFLIX_TORZNAB_KEY`. Films are asked for by IMDb ID, then by title. Episodes are asked for by season and episode, then as `Show SxxEyy`.
- `--feed URL` fetches an RSS feed once and matches every title against it. Items with a `.torrent` enclosure or link, a Torznab magnet or a PeerTube `media:peerLink` are read. Atom feeds are not read yet.
- `--save DIR` keeps every response body, for picking fixtures. Login responses are never saved. Torznab and feed bodies are saved as received, and their download links can contain the endpoint's key or a feed passkey.
- `--download-test` spends one OpenSubtitles download and fetches one SubDL archive. With `TORFLIX_OPENSUBTITLES_USER` and `TORFLIX_OPENSUBTITLES_PASSWORD` set, it logs in first.

For each source, the tool records the time from search to a usable source. Here a usable source is a torrent that was fetched and parsed and contains the matched video file. It also scrapes the torrent's HTTP trackers. A source found this way has not played. The [swarm test](#sources-depend-on-web-seeds) below asks whether the engine can fetch one.

## Access, quotas and failures

All runs below used fresh free accounts on 2026-12-12. Documented limits come from each provider's terms and API docs. Observed behaviour comes from five full runs of about 500 calls each.

| Provider | Credentials | Limits | Failure responses seen | Attribution |
| --- | --- | --- | --- | --- |
| TMDB | Free account, then Settings → API. Either a v3 key as `api_key` or a read access token as a bearer header. Each installation supplies its own. | About 40 requests/s documented, no quota headers. Not reached. Median call 15–125 ms. | Bad key: 401 `status_code` 7. Missing ID: 404 code 34. An unknown IMDb ID returns 200 with empty lists. | TMDB logo, less prominent than Torflix's own, plus “This application uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.” Noncommercial use only. No caching beyond 6 months. |
| TVmaze | None. | At least 20 calls per 10 s per IP. No quota headers. Not reached. Median 70 ms. | Unknown IMDb ID: 404 from `/lookup/shows`. | Credit and link to TVmaze. Data is CC BY-SA. |
| Internet Archive | None for search, metadata and torrents. | None published. Honour 429 and `Retry-After`. A descriptive User-Agent is required. Median call 0.8 s, up to 30 s on a slow day, with one 500 and one timeout. | A missing item returns 200 `{}`. One item's torrent returned 403. | None for the API. Items carry their own rights. |
| PeerTube | None, per instance. | 50 calls per 10 s per instance by default, with `x-ratelimit-*` headers. Median 250 ms. | Missing video: 404 `application/problem+json`. A non-v4 UUID: 400. One instance returned 502. | Instance and uploader terms vary. Licence per video. |
| OpenSubtitles | One API consumer key for the application. Users must not be asked to create keys, or the key is banned. Each viewer logs in with their own free account for downloads. A `User-Agent` of `Torflix v0.0.0` is required. | 5 requests/s, shown in `ratelimit-*` headers. Downloads: 5 per IP per day without login, 20 per day for a free account, reset at 00:00 UTC. The login returned `allowed_downloads` 20, and one download left 19. | Bad key on an uncached search: 403 “You cannot consume this service”. **A popular search is answered from the CDN cache with 200 even with a bad key**, so a successful search does not validate a key. | “Subtitles provided by OpenSubtitles.com” with a link, wherever subtitles are searched or picked. |
| SubDL | Free account, then a key from the API panel, sent as `api_key`. The terms allow each user to bring their own key. | 2,000 searches and 50 downloads per day on the free tier. No quota headers seen. Median 45–65 ms. | Bad key: 403 `{"status":false,"error":"not_authorized"}`. Unknown IMDb ID: 200 `{"status":false,"error":"can't find movie or tv"}`. | Not documented. |

The adapters classify these into unauthorized, rate limited with an optional retry time, not found, other HTTP status, network and parse failures. A 429 is retried twice after the advertised wait, capped at 10 s. Errors never include a request URL, since TMDB and SubDL accept keys in the query string.

## Coverage

The final run with the PeerTube index, rounded from the [summary the tool prints](#run-it). Later runs with Torznab found the same Archive and PeerTube coverage. “Licensed” means a source whose provider records a licence, or a film in the public domain.

| Group | Titles | Internet Archive | PeerTube instances | PeerTube index | Subtitles found (OpenSubtitles / SubDL) |
| --- | --- | --- | --- | --- | --- |
| Public domain and open films | 9 | 9 | 6 | 8 | 9 / 7 |
| Recent films | 4 | 0 licensed, 2 apparent rips | 0 | 0 licensed, 3 rips or mismatches | 4 / 4 |
| Currently airing series, latest episode | 4 | 0 | 0 | 0 | 2 / 2 |
| Ended series, recent decades | 6 | 0 licensed, 1 apparent rip | 0 | 0 | 6 / 6 |
| 1950s and 1960s series, S01E01 | 4 | 3 | 1 | 1 | 3 / 3 |

- **Old films and open movies are covered.** The Archive found all nine, usually within 2–5 s and once in 18 s. Of the PeerTube instances, vod.newellijay.tv and fedi.video host public domain classics, and video.blender.org has the Blender open movies. The index found two more that no chosen instance had, Metropolis and Nosferatu, in under a second.
- **Nothing current is legitimately available.** No licensed source exists for any recent film or for any series aired since the 1970s. This includes the four airing series and Severance, Stranger Things, Doctor Who, Sherlock, Dark and Squid Game. The initial sources cannot cover the target library.
- **Search hits for recent titles are mostly rips.** The Archive returned a Blu-ray rip of Oppenheimer, a 4K YTS rip of Parasite and a Netflix web rip of La Casa de Papel. The PeerTube index returned dubbed uploads of Dune: Part Two and Oppenheimer, both marked as a public domain dedication. Licences are self-declared, so the field cannot tell a public domain film from a mislabelled rip. Torflix cannot treat either catalog as licensed by default. These items are not linked here.
- **Old series are partial.** Only some episodes are public domain. The Bonanza pilot is not among the 93 files of the public domain collections. Beverly Hillbillies and Dragnet season packs carry the episode, and so does a colorized Alfred Hitchcock Presents season 1.
- **4K and HDR.** The only 2160p source was the Parasite rip, which the Archive reports as 1606 pixels high after cropping. The Blender instance and the Archive serve 720p to 1080p versions of the open movies, not their 4K masters. No source named HDR. A real 4K HDR library needs a different provider.
- **Languages.** Metropolis was found as an English version and with Italian subtitles. Nosferatu was found under its full German title and a French title. Battleship Potemkin was found only under its English title, with no Russian subtitles from either provider. Anatomy of a Fall was searched under its French title.

Subtitles reach much further than sources. Both providers had English subtitles for every recent film and for most older series. Both had none for the newest SNL episode, the newest One Piece episode or Dragnet S01E01. OpenSubtitles had no Russian for Potemkin or Korean for Parasite. SubDL had no German for Nosferatu, and nothing at all for Big Buck Bunny or Tears of Steel. SubDL flagged 6 of Sintel's 7 subtitles as hearing impaired, which looks unreliable.

## Sources depend on web seeds

Every Archive and PeerTube torrent lists HTTP web seeds in `url-list` ([BEP 19](https://www.bittorrent.org/beps/bep_0019.html)). The Archive's torrent comment says retrieval “usually requires a client that supports webseeding”. PeerTube torrents list only the instance's WebSocket and HTTPS trackers, which mostly serve browser peers. **librqbit 9.1 ignores `url-list`.** Neither metainfo parser reads it and no code fetches from it.

Scrapes confirmed this. Most Archive torrents had 0 or 1 seeders on bt1 and bt2.archive.org, or were unknown to the tracker. No PeerTube tracker knew any of the torrents. Big Buck Bunny was the exception, with 10 and 5 seeders.

`torflix-read --trackers` opens a torrent through the Phase 0B engine with tracker announces enabled. It requests 1 MiB at the start and prints progress every 10 s. Each case ran for up to 125 s.

| Torrent | Scrape | Swarm only |
| --- | --- | --- |
| Big Buck Bunny, Archive | 10 seeders | First MiB after 8.7 s from 4 peers, 34.9 MB verified at 10 s |
| Sintel, Archive | unknown to tracker | 0 peers, nothing verified |
| Sintel 818p, video.blender.org | unknown to tracker | 0 peers, nothing verified |
| Night of the Living Dead 1080p, Archive | 0 seeders | 0 peers, nothing verified |

### Web seed support

The engine now reads web seeds itself ([`webseed.rs`](../crates/torrent/src/webseed.rs)). When the session has no named peers and no tracker announces, and the `.torrent` file lists web seeds, the stream reads from them instead of the swarm. A magnet cannot use them: without peers its metadata cannot be fetched.

- Each piece is fetched with HTTP range requests. A piece that spans several files gets one request per file, and BEP 47 padding is filled with zeros. URLs follow BEP 19: the seed, then the torrent name and the escaped path for multi-file torrents.
- Every piece is checked against its SHA-1 hash before the player sees a byte. A failed piece is retried twice, 2 s apart and from the next seed after a hash failure, then the read fails. A torrent whose hash list does not cover its files, or whose file path is not a list of plain names, is refused.
- Four requests run at once. The pieces being read go first, then the rest of the 32 MiB read-ahead window. Pieces left behind by a seek are dropped from the queue.
- Verified pieces go into the cache entry at the path librqbit uses, as a sparse file, so a later session reuses them and the cache trims them like any other entry. Interrupting the stream cancels pending requests and releases a blocked read.
- `torflix-read` uses web seeds unless `--peer` or `--trackers` is given. With `--trackers` it tests the swarm alone, as above. Mixing swarm and web seed pieces in one stream is left for stage 2.

Tests serve a multi-file torrent with a padding file from a local HTTP server. They check reading across file boundaries, reuse from the cache without requests, rejection of corrupt data, request order and interrupting a stalled read.

The same four torrents, with no peers, reading 4 MiB at the start, the middle and 90%:

| Torrent | Start | 50% | 90% | Web seed host |
| --- | --- | --- | --- | --- |
| Big Buck Bunny, Archive | 3.1 s | 2.0 s | 1.9 s | archive.org |
| Sintel, Archive | 3.4 s | 2.8 s | 2.3 s | archive.org |
| Sintel 818p, video.blender.org | 0.7 s | 0.6 s | 0.3 s | the instance's object storage |
| Night of the Living Dead 1080p, Archive, 11.5 GB file | 3.1 s | 2.0 s | 3.1 s | archive.org |

All four now play from their web seeds. Later reruns after review fixes read the Archive's first 4 MiB in 4.1–6.0 s, at 8–12 Mbit/s, so its speed varies from run to run. Each Archive range request takes about 2 s, mostly for the redirect to a storage node, so four parallel requests give 12–30 Mbit/s at the start and up to 120 Mbit/s once the window is busy. That is enough for these files, but a high-bitrate 4K file would need more parallel requests. The cache stayed at 17–48 MiB after each run because the 11.5 GB file is stored sparse.

The first version gave request slots to queued pieces in whatever order the runtime started them, so the read-ahead window often went ahead of the piece being read. The Archive's first read took 10.8 s for Big Buck Bunny and 18.2 s for Sintel. A test now checks that the pieces being read are requested first.

## Torznab and feeds

The Torznab adapter ([`torznab.rs`](../crates/providers/src/torznab.rs)) reads RSS with `torznab:attr` elements for seeders, peers, info hash, IMDb ID and magnet, and maps the Newznab error codes: 100–199 to unauthorized, 200–203 to an unsupported query, which falls back to a text search, 300 to not found and 500–501 to rate limited. Errors arrive with HTTP 200 and an `<error>` body. The same parser reads plain RSS feeds, including PeerTube's `media:peerLink` torrents, where it picks the highest resolution.

Results go through the same matching as the Archive. The torrent is fetched, and the chosen file must be the episode in a pack, or for a film the largest video that is not an extra. Without a known length, a file below 200 kbit/s for the TMDB runtime is rejected as a trailer or promo. Results that offer only a magnet are counted but not checked.

No public Torznab endpoint is legitimate to test against, and none of a viewer's own was available. The catalog therefore ran through a local [Jackett](https://github.com/Jackett/Jackett) 0.25.143 with only its public Internet Archive indexer, set to search titles and rank by downloads. That is a real Torznab server over a source Torflix may use, so it tests the protocol, the errors and the matching, but not the coverage of a private indexer. Jackett accepted only `q` for movie and TV searches, so IMDb and season searches answered error 201 and fell back to text. A wrong key answered error 100. The feed was video.blender.org's `/feeds/videos.xml`, which returns 20 items.

| Group | Titles | Torznab through Jackett | Blender feed |
| --- | --- | --- | --- |
| Public domain and open films | 9 | 9 | 1, Big Buck Bunny 1080p |
| Recent films | 4 | 0 licensed, 2 apparent rips; trailers and promos rejected for the other 2 | 0 |
| Currently airing series | 4 | 0 | 0 |
| Ended series, recent decades | 6 | 0 licensed, 1 apparent rip in 2160p HDR | 0 |
| 1950s and 1960s series | 4 | 1 DVD rip of uncertain status | 0 |

- **It finds what the Archive has, and the same rips.** It found each public domain film in 1–2 s, with Jackett's result cache warm from the first run, against the direct adapter's 2–3 s. One slow Archive response took 25 s through both. Every hit is an Archive item. A private indexer would cover current titles. Torflix cannot test one on the user's behalf, and the results here do not predict its coverage.
- **Its seeder counts are invented.** Jackett reported 1 seeder and 2 peers for every Archive result. Only a scrape or the web seed says whether a source is reachable.
- **The first run had four false matches.** It took a 43 MiB “Feature Flix” promo for Dune: Part Two, a 76 MiB clip for Anatomy of a Fall, a Sintel documentary file inside the Sintel item and “Dark Hole S01E01” for Dark. The file, size and show-name checks above rejected all four on the rerun, and no false match remained.
- **Download links carry the key.** Jackett's links include its API key in the query string, and private feeds often include a passkey. The adapter never shows a download link as a page and leaves response bodies out of parse errors.

## Matching and false matches

Each examined result is listed in the report with the reason it was accepted or rejected. The heuristics live in [`matching.rs`](../crates/providers/src/matching.rs), with tests for the cases below.

- **Extras.** These were rejected: an Archive trailer item ranked above the film for Night of the Living Dead, trailers and IMAX promos for Dune, a 58-minute “Making of Sintel”, and a Sintel documentary file inside the item named “Sintel”. The documentary was caught only after file names were checked as well as item titles.
- **Same title, different work.** Charade 1963 items tagged with another year were rejected. For series, the classic 1963 Doctor Who item contains its own `S04E01 - The Smugglers` file. Numbers alone matched it to the 2005 series. The fix checks the episode title from TVmaze. Dark matched a 1991 Dark Shadows file named “Episode 1” until names with a year before the series began were rejected. “Episode 1” also used to match “Episode 12”.
- **Episodes named like films.** A 165-minute video titled “S04-E01 - Anatomie d'une chute” on skeptikon.fr, from a series of programmes, was accepted as the film. Film searches now reject names with an episode number, including the `S04-E01` form, and a rerun rejects it.
- **Other shows with the same words.** Through Torznab, “Dark Hole S01E01” matched Dark S01E01, because every word of the show's name appears in it. The words right before the episode number must now end with the show's name, so Dark Hole and “Doctor Who Confidential” are rejected and a `[Group] Dark (2017) S01E01` release is not.
- **Episode titles in release names.** Words after the release tags, such as a group name, used to count as another episode title. Only the words between the number and the first tag count now.
- **Timing is mostly matching.** PeerTube answers in 0.2–0.9 s. The Archive's time to a usable source ranged from 1.6 to 31.5 s across the full runs, and reached 66 s in a trial run. Nearly all of it went to item metadata calls for rejected candidates and to slow responses.

## Schedules and release dates

TMDB and TVmaze were compared season by season for the target season, the latest season and the specials.

- **Regular episodes usually agree.** Their dates matched exactly for Doctor Who seasons 4 and 13, Sherlock, Stranger Things season 5, Squid Game, Bonanza, Dragnet, Alfred Hitchcock Presents and SNL season 52.
- **Streaming dates are off by a day.** All 10 Severance season 2 dates differ by one day: TMDB has each date one day before TVmaze, for example 2025-01-16 against 2025-01-17 for the premiere. A release near midnight lands on different days depending on the timezone. Only TVmaze's `airstamp` gives the instant, for example 2026-12-14 01:00 UTC for the next Simpsons episode, whose TMDB date is 2026-12-13.
- **Announced episodes appear on TMDB first.** TMDB already listed Simpsons S38E14 and S38E15, which TVmaze did not have yet.
- **Specials disagree heavily.** TMDB season 0 holds 82 Simpsons specials against TVmaze's 3, 199 Doctor Who specials against 101, and 221 SNL specials against 89. TVmaze files specials inside the season they aired in, such as The Abominable Bride in Sherlock season 4. Only some match by date: 94 of 199 for Doctor Who, 5 of 9 for Sherlock.
- **Numbering can differ entirely.** TVmaze numbers One Piece seasons by year, so the latest episode was S2026E25. TMDB has no season 2026. Long-running anime needs absolute numbers or dates to map between providers.
- **Identity can differ.** Both providers mark Doctor Who (2005) as ended, with 13 seasons on TVmaze. The current run is a separate show to follow.
- **Movie dates are regional and typed.** TMDB lists release types in up to 122 countries for one film. Anatomy of a Fall premiered at Cannes on 2023-05-21 and opened in French cinemas on 2023-08-23. In Switzerland it opened region by region from August to November. It had a US limited release on 2023-10-13 and US digital on 2023-12-22. Release notes name festivals, re-releases and editions.

The calendar can therefore keep three separate facts: TVmaze's broadcast instant, or TMDB's typed regional date, for when a title aired; the source's `published` date for when a source appeared; and verified bytes for readiness. The report shows all three for each source, for example a 2009 Archive upload of a 1968 film.

## Fixtures

[`crates/providers/tests/fixtures`](../crates/providers/tests/fixtures/README.md) keeps trimmed real samples from TVmaze, which is CC BY-SA, and from the Archive and PeerTube, for a public domain film and a Blender open movie. A Jackett Torznab answer is kept with its key and download path redacted. The TMDB, OpenSubtitles and SubDL fixtures, the Torznab error and the RSS feed are synthetic copies of each response's structure, because their terms do not allow redistributing their data. `cargo test -p torflix-providers` parses all of them, along with the bencode reader, the matching rules and the bundled catalog.

## Verdict

0C passes, with the coverage gaps below. Against the pass criteria:

- **Two usable torrent search sources: met for public domain and open works.** The Archive and PeerTube both search reliably, return valid torrents and now stream from their web seeds, with the first 4 MiB verified in 0.7–6 s. These reads used the engine's stream reader, the one the player's libmpv callbacks read from. The desktop player was not run on these torrents. A Torznab endpoint or RSS feed is the third route and works against a real Torznab server.
- **Two subtitle sources: met.** Both work on free access. OpenSubtitles needs one Torflix application key and a free login per viewer for downloads. SubDL needs each viewer's own key.
- **A release calendar that separates broadcast dates from source availability: met.** The data supports it, with the caveats above on specials, numbering and day boundaries. Building it belongs to stage 5.

Gaps:

1. **No licensed source for current titles.** The Archive, PeerTube and Jackett's Archive indexer have no licensed copy of any recent film or of any series aired since the 1970s. Their hits for those titles are rips. Current titles depend entirely on an endpoint or feed the viewer brings, and its coverage is untested.
2. **Licences are uploader claims.** The source picker should flag likely rips and should not rank a declared licence as proof.
3. **Numbering.** One Piece-style numbering by year needs mapping by air date or absolute number.
4. **Still to build.** Reading Atom feeds. Mixing swarm and web seed pieces in one stream. More parallel requests for high-bitrate 4K files on the Archive.
