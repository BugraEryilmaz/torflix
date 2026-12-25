# Stage 6 Home, recommendations and usability

This is stage 6 of the [roadmap](roadmap.md#6-home-recommendations-and-usability). Home now shows what each profile should watch next, what just became available, what airs soon and what it might like, with the reason for each suggestion. A new profile is asked which genres it likes. The next episode starts after a countdown that can be cancelled. Everything is reachable from the keyboard and labelled for screen readers, and text and subtitles can be made larger. It builds on [following](following-preparation.md) from stage 5 and [Discover](catalog-sources.md) from stage 3.

Home reads only the database, so it works offline. It reloads when background work finds or schedules an episode and when the viewer returns to it. Only a title that is suggested but not saved on this computer needs TMDB to open.

## Home

Shelves appear in this order, and only when they have cards. Library is always shown.

While Home is in front of the viewer, news changes what cards say but not where they are: nothing scrolls, a new card goes in beside its neighbour, and cards take their own order the next time Home comes up. A card that leaves its shelf hands the selection to the next one there.

- **Continue Watching**: titles started and not finished, as before. An episode's card also says [how many are left](following-preparation.md#episodes-left) of its series.
- **Up Next**: the next episode of each series the profile has started or follows, once it has aired. An episode in the library plays from its card. Otherwise Enter opens its page at that episode, and the card shows its readiness from stage 5 or **Find sources**. A card of a series that is not followed says **Not followed**: nothing prepares its episodes but [the one after an episode that plays](following-preparation.md#the-next-episode-while-one-plays), and Play looks for a source when it is pressed. Once two episodes of one were watched, Home [offers to follow it](following-preparation.md#the-offer-to-follow). Episodes that play at once come first, then the ones being made ready, then the ones of series that are not followed, then the ones whose source gave out or was never found. An episode already in Continue Watching is not repeated. The last line of each card says [how many episodes are left](following-preparation.md#episodes-left), such as **8 left in season 2**, and so does the title Home leads with.
- **Newly Available**: episodes of followed series that aired in the last 14 days and have a source found, apart from the next one and those already watched. The card names the quality found.
- **Watchlist**: titles kept for later with **V**, the ones added last first. A film leaves it once it is watched, and a series once an episode of it is, when Up Next takes over. One put back after that stays until it is watched again.
- **Coming Soon**: next episodes that have not aired yet, soonest first, with the [day they air](following-preparation.md#days-to-an-episode): **Tomorrow**, **In 4 days**, or the date.
- **Recommended**, **New for You**, up to two shelves for single interests, **Lesser Known** and **Something Different**: suggestions, each with its reason.
- **Favorites**: titles marked with **F**.
- **Library**: every saved title, a series once. Episodes added from files share a card once one of them is [matched to its series](torrent-playback.md#correcting-a-title).

Cards for a catalog title use its cached TMDB poster. A cached poster that no longer decodes is deleted and fetched again once, if TMDB is set up. Without TMDB the card falls back to its generated art.

Keys on Home:

- **Enter** or **Space** plays a card that has a source and opens the title page of one that does not.
- **T** opens the selected card's title page, at its episode.
- **F** adds the card's title to Favorites or removes it.
- **V** puts the card's title on the watchlist or takes it off.
- **Y** opens the rating menu: a rating from 1 to 10 with **1** to **9** and **0** for 10, or that the title was seen elsewhere or stopped.
- **1** to **9**, and **0** for 10, rate the title Home [asks about](recommendations.md#when-a-title-was-finished), while it asks.
- **X** turns a suggestion down: not now, already seen, hide or dislike. **U** brings back the last one in this session.
- **F1** or **?** lists every shortcut.

## Recommendations

Suggestions are made on this computer from the profile's whole history: every movie and series it watched here or elsewhere, how it rated them, and what it gave up on. [Recommendations](recommendations.md) describes what counts, how the shelves are filled from the [series catalog](catalog.md) and the model that can be chosen, and what they are made from without either.

There are up to six shelves. **Recommended** is always there, and the others where there is enough to put on them. No title is on two of them. Each card says which titles of the history speak for it, such as **Like Dark, Severance and 2 more** or **Watched by fans of Dark**, and the title's own page says so too.

They are saved when they are made, so Home shows the same ones offline. Favorites, titles on the watchlist, titles turned down and everything watched are left out. Favorites, the watchlist and dismissals are kept per profile in `title_feedback` by TMDB identity, so they apply whether or not the title is saved. Discover's results page shows the same suggestions under **Suggested for you** before anything is searched.

## A new profile

A profile that has never played anything and has not seen it yet gets a welcome panel at the top of Home. It lists 18 genres to choose from with the arrows and **Space**. **Done** saves them, and **Skip** or **Escape** continues without. Two buttons beside them bring in a history from another service or [ask about some series](recommendations.md#the-first-five-minutes). Either way it is not shown again. Until the profile has a history, Recommended shows popular titles in the chosen genres. **Settings › Home and reading › Genres I like** changes the choice later.

## Title pages

- **L** adds the title to Favorites, as does its **Favorite** button.
- **V** puts it on the watchlist, as does its **Watchlist** button.
- **Y** rates it, as does its **Rate** button. The menu of an episode rates that episode, and its row shows the rating.
- A series' episode list marks the next episode with ▶ and watched ones with ✓, and names each episode's state: **Watched**, **Next · 40% watched**, **In the library** or **Source found**. Beside the list's heading is [how many episodes are left](following-preparation.md#episodes-left).
- **Up** and **Down** choose an episode, **[** and **]** change season, **F** finds sources, **B** plays the best one, and **Enter** plays the selected episode from the library or finds sources for it.
- On the results page, **Down** from the search field moves into the results, **Up** and **Down** choose one and **Enter** opens it.

A search that answers after a newer search started, or after a title was opened, is dropped. A failed search says what failed, that Enter tries again and that saved titles still open from Home.

## Intros and credits

While an episode's intro plays, the player offers **Skip intro**, which **Enter** or a click takes to where the intro ends. The button stands for the first 10 seconds of the intro and then comes and goes with the bar. Nothing is skipped on its own, and a film's opening credits are left alone. Over the end credits the player offers the next episode.

Where the intro and the credits are comes from, best first (`policy::marks`, `ui/marks.rs`):

1. **The file's chapters**, when one is named for the intro (Intro, Opening, OP, Main titles) or for the credits.
2. **[IntroDB](https://introdb.app)**, a free database that viewers fill in. It is asked once per episode played, without a key, by the series' IMDb ID, the season and the episode number, and nothing else is sent. A series that is not matched to the catalog has no IMDb ID and is not asked about, and nothing is asked when an episode plays from a download. **Settings › Home and reading › Intros and credits** turns it off.
3. For the credits alone, **the last 40 seconds**, or a short episode's last quarter. An intro nothing is known about is not guessed at.

Times that cannot be this file's are passed over for the next best: an intro must be 5 seconds to 4 minutes long and end in the first half, and credits must start in the second half with more than 5 seconds left. IntroDB's times belong to one cut of an episode, so in another cut they can be off by a little.

The picture and sound are not analysed to find the credits: while a torrent plays, the end of the file is not on the disk yet, and decoding it would take bandwidth and time from what is being watched.

## The next episode

While an episode plays, Torflix [makes the next one ready](following-preparation.md#the-next-episode-while-one-plays), so that it usually has a source, and often its first minutes, when this one ends.

When an episode plays to its end, the page it was played from (Home, a title page, Discover, Activity or Downloads) offers the next one in a line under the bar. If it is in the library and **Settings › Home and reading › Next episode** is on, it starts after a countdown of 10 seconds, or 5, 20 or 30. **Enter** starts it at once and **Escape** or **Cancel** stops the countdown, leaving the episode in Up Next. Without a source, the offer waits, and Enter opens the episode's page to find one. Stopping before the end offers nothing, and the offer lapses when the viewer leaves the page or asks for something else. On Discover, Enter opens the chosen result, so the offer is taken with its button.

## Reading and scaling

- **Settings › Playback › Subtitle size** scales subtitles to 75, 100, 125, 150 or 200%, through libmpv's `sub-scale`.
- **Settings › Home and reading › Text size** scales text and spacing to 100, 125, 150 or 175%, on top of the system's display scaling. The window must have room: the smallest window, 420 by 480, holds 100%, and larger windows hold more, so the controls never run off the window.
- The shortcuts page lists every key by page. **F1** opens it from anywhere and **Escape** returns.
- New controls have screen-reader roles and labels: the welcome chips are checkboxes, the countdown is an alert that names its keys, and cards that open a page say so.

## Framing

A cut (the shape buttons, the bars found with B, or edges cut by hand) belongs to the frame size it was made for. It is removed when the decoded frame size changes, for example when a broadcast switches between 4:3 and 16:9. The player says "The picture changed to W × H, so the crop was removed". A cut that would leave nothing to show is ignored rather than applied. Fit or Fill, zoom and pan stay.

Framing lasts as long as the title plays:

- Switching to another source keeps the cut when its frame has the same size, and removes it otherwise. A search for bars that was still going ends.
- The next episode, and the same title played again, start from the profile's Fit or Fill and subtitle position, without a cut, zoom or pan. Press B again there.

## Migration 6

Migration 6 adds `title_feedback` for favorites and dismissals, and `suggestions` with `suggestion_seeds` for the fetched lists. Profile settings gain `genres`, `started`, `autoplay`, `autoplay_seconds`, `subtitle_size` and `text_size`, with defaults for existing profiles. An existing profile with a history does not see the welcome.

Migration 9 adds `watchlist_ms` to `title_feedback`: when a title was put on the watchlist, apart from when it was liked.

## Evidence and limits

Window tests on GPUI's test platform, with no network:

- A viewer goes from a suggestion to the next episode without a torrent URL: a fresh profile skips the welcome, opens a suggested series from Recommended, picks the first episode, compares two releases and plays the better one, switches to Fill and another audio track, stops at 100 s, resumes from Continue Watching, plays to the end and opens the next episode from the offer, which has no source yet, finds and plays it.
- Up Next, Newly Available and Coming Soon for two followed series. Enter opens the title page at the episode with its statuses, and T opens a Coming Soon card.
- Reasons, a suggestion that needs TMDB to open, a saved one that opens offline, dismiss and undo, and a favorite moving to Favorites.
- The countdown, playing on its own after 10 s, Escape cancelling it, stopping early, and autoplay off waiting for Enter.
- The player's controls stay inside the window at 175% text in a narrow, 4:3, 21:9 and portrait window. This test failed before text size was limited by the window.
- A three-hour session keeps its place within one checkpoint, and a slow search answer does not replace a newer one.
- A rating from a card, a title page, an episode, and [the question](recommendations.md#when-a-title-was-finished) after a film or a season, which waits while the next season plays, is kept through a restart and fits at every text size; a stopped series leaving Home and coming back; the recommendation settings.
- Unit tests cover the scoring and reasons, atypical season numbering such as year-numbered seasons, gaps and specials, a crop removed when the picture changes shape, stale artwork, the TMDB trending and recommendations parsers, and the store's feedback and suggestion lists.

The real binary was also run on Windows with a seeded data folder. It showed Up Next and Newly Available for a followed series, and the welcome with Recommended for a new profile.

Still open: suggestions fetched live from TMDB in the running app, a screen reader on a real display, and macOS.
