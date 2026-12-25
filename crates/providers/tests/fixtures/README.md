# Provider fixtures

Small response samples for the parser tests in `crates/providers`. They are trimmed to the fields the adapters read.

- `tvmaze-episodes.json`: Sherlock episodes and specials from the [TVmaze API](https://www.tvmaze.com/api), licensed [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). Recorded 2026-12-12.
- `archive-search.json` and `archive-metadata.json`: Internet Archive search results and item metadata for [Night of the Living Dead](https://archive.org/details/Night.Of.The.Living.Dead_1080p), a public domain film. Recorded 2026-12-12.
- `peertube-search.json` and `peertube-video.json`: a search and video record from [video.blender.org](https://video.blender.org), for the Blender Foundation's open movie Sintel. Recorded 2026-12-12.
- `torznab-search.xml`: two results for Night of the Living Dead from a local [Jackett](https://github.com/Jackett/Jackett) running its public Internet Archive indexer, with the Jackett key and download path redacted. Recorded 2026-12-12.
- `jackett-indexers.xml` and `prowlarr-indexers.json`: the lists of indexers that local copies of Jackett 0.25.273 and Prowlarr 3.2.1 gave, with categories and most settings left out. Jackett's has one renamed and one that is not set up; Prowlarr's has one turned off and one for Usenet with an invented address. Recorded 2026-12-25.
- `tmdb-*.json` (including `tmdb-trending.json`), `opensubtitles-search.json` `subdl-search.json`, `torznab-error.xml` and `feed.xml` are synthetic. They copy each response's structure with invented values, because TMDB grants a non-transferable licence and neither subtitle provider allows redistribution of its data.
