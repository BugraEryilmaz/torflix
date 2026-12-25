# Recommendations

Torflix suggests movies and series from a profile's whole history: everything it watched, here or elsewhere, how it rated each title, what it gave up on, and how lately. Every suggestion answers to all of it at once. None is "because you watched one title".

It runs on the viewer's computer, from up to three sources. Each can be missing, and **Settings › Recommendations** says which are in use and how fresh they are:

- The **[series catalog](catalog.md)**: some 50,000 series with what each is about and what it feels like. Any of them can be suggested, including those hardly anyone knows.
- A **recommendation model**: a file trained on what more than 250,000 people watched and rated. The file is not part of Torflix: the [training guide](../tools/recommender/README.md) says how to make one, and why it cannot be passed on.
- **TMDB's lists** of related and popular titles, weighed by the whole history, wherever there is no model.

## What counts

| What | How it counts |
| --- | --- |
| A movie watched to its end, an episode watched | The title was watched. |
| A rating from 1 to 10 | By how far it is from what this viewer usually gives. An 8 says little from someone who gives many of them. |
| A rating clearly below their usual | Against titles like it. It is never given as a reason for one. |
| A favorite without a rating | As a 9. |
| A movie left part way for 30 days, or a series left before its third episode for 60 days | It was given up on, and counts against titles like it. A series that is followed, or with nothing left to watch, was not. |
| "I stopped watching it" | The same, at once, unless it is rated or a favorite: those come first. Watching it again takes it back. |
| Loved, liked, neutral or disliked, in the questions | As about a 9.5, 8, 6 or 3. It never changes a rating given before, which counts instead. |
| A series left after its pilot | Against titles like it, but far less than a dislike does. |
| A suggestion disliked with **X** | Against titles like it, unless it was watched. |
| A suggestion hidden, put off, or passed over | Nothing. See [turning a suggestion down](#turning-a-suggestion-down). |
| How long ago | What was watched lately counts more. That fades by a third in about 50 days, and what was watched earlier still counts. |

A series without a rating of its own takes the mean of its episodes' ratings. A movie part way through says nothing until it is finished or left. The watchlist says nothing: it is what the viewer means to try, not what they like.

`policy::taste` in the core crate holds these rules. The model and the scorer without one both use them.

Failed starts, buffering and seeking say nothing. Nor do episodes that played on by themselves: a series counts by the episodes that were watched, and a long-running one by no more than any other.

## The first five minutes

**Rate some series…**, on the welcome card and in Settings, asks about one series at a time: loved, liked, neutral, disliked, or not seen. It can be left at any moment, and each answer is kept as it is given. After about 25 it says that this is enough.

The questions come from 110 well-known series of many genres, languages and decades. The next one is the one whose answer would say most, given the answers so far and how likely the viewer is to have seen it: after *Dark* was loved, series follow that have its time travel without its gloom, or its gloom without its time travel, to find out which it was. Not having seen one says nothing about it. A favorite, or a series one could not stand, can be added by name.

A history from another service says more than questions do, so it is offered first.

## Movies, series or both

**Suggest** in Settings chooses for the profile. **Series only** keeps movies off every shelf that suggests, and leaves no gap where they were: they are left out before anything is chosen. **Something different** sets how many suggestions stray from the history: none, one in ten, or one in five. They say that they do.

## Turning a suggestion down

**X** on a suggestion asks what is meant, because four different things can be:

| | Is it suggested again? | What it says of the taste |
| --- | --- | --- |
| **Not now** | After 30 days | Nothing |
| **Already seen** | No | That it was watched. It can be rated then. |
| **Hide this title** | Not until **U**, or its page, brings it back | Nothing |
| **Dislike** | No | It counts against titles like it |

What was turned down before these were told apart is kept as a dislike, as it counted until then. A suggestion that stands on Home day after day without being opened moves back a little each day to make room. That is not held against it.

## Rating titles

**Y** opens the rating menu on any card, on a title page, and on search results from their menu. **1** to **9** choose a rating and **0** a 10. The same menu says **I have seen it**, for titles watched elsewhere, and **I stopped watching it**, which also stops following a series and takes it off Home until it is watched again. An episode is rated from its menu on the series' page.

### When a title was finished

Home asks how a movie was once it was played to its end, and how a series is at the end of a season: **How was “Coastline”?**, or **How is “Coastline” after season 2?**. One click on a number from 1 to 10 rates it, and so does one key: **1** to **9**, or **0** for a 10. It is the same rating as the menu's, and that of a series is always of the whole series: none is kept of a season.

The question is in the place where Home [offers to follow a series](following-preparation.md#the-offer-to-follow), with the same manners: above the large title, scrolling with the page, never over the picture, and one at a time. The next episode's offer goes first and alone. Then comes the title finished last, and an offer to follow after that. Nothing waits for the answer: the next season plays on, and the question is there when the viewer is back on Home. It stays, also after a restart, for 30 days from when the title was finished.

A key answers only for the title it was pressed for. While the question is scrolled away the first press brings it back into view, and for a second after a rating the digits do nothing, so that a typed "10" does not rate the next title.

- **A title with a rating** is not asked about, wherever the rating came from, nor is one with an answer in [the questions](#the-first-five-minutes). A rating that was taken back counts as an answer.
- **Not now** is kept. The same movie is not asked about again. A series is, once, when a later season ends: by then the viewer may know better. **Y** rates either at any time.
- **Only playing to the end counts**, from the `completed` entries of `watch_events`, and only while the title is still marked watched. What was marked watched, brought in, seen elsewhere or played on another device does not, and neither does a title that is not matched to the catalog, or one the viewer said they stopped.
- A season ends with the last episode listed of it. Where a schedule lists episodes only as they come, the question goes again when the next is listed.

Playback that ends on another page, such as the title's own, has no such row. A notice there asks the same and says that **Y** rates it.

Migration 15 adds `rating_declines`, the titles each profile would not rate and the season it was asked after.

Ratings and the other marks are kept per profile in `title_marks`, and a linked profile [syncs them](watch-sync.md#ratings-and-other-marks).

## Bringing in a history

**Settings › Recommendations › From other services** reads files that other services let their users download:

- **Trakt**: the ZIP of an account's data, or its JSON files. Watched titles, plays and ratings of movies, series and episodes.
- **Letterboxd**: the ZIP, or `ratings.csv`, `watched.csv` and `diary.csv` in it.
- **IMDb**: the CSV of ratings.
- **Netflix**: the CSV of a profile's viewing activity (Account › the profile › Viewing activity › Download all), or `ViewingActivity.csv` from a full copy of the account's data. Titles in many languages are understood, dates in either order, and the episodes of a series count together. Trailers and plays under five minutes in the full copy are left out.

Titles are found by the TMDB number in the file, else in the model or the catalog by IMDb number or by name and year, else by asking TMDB. Netflix gives only names. Where one could mean several titles nothing is guessed: **Say which titles these are…** shows them with the likeliest first, and each can be chosen, changed or left out. The page says what was brought in and names what was not found. Bringing in the same file again changes nothing, and a rating given in Torflix after the one in the file stays. An import only tells what the viewer likes: it does not mark episodes watched in Up Next.

No account is linked, and nothing is sent to those services.

## The model file

**Settings › Recommendations › Choose a model file** checks the file, then keeps a copy as `recommender.safetensors` in Torflix's data folder, so the chosen file can be moved or be on a drive that is not always there. **Stop using it** removes only the copy. A file that is damaged or is not a model is refused, and the one in use stays. The format is safetensors, which holds numbers and text and cannot run anything.

## The shelves

Home has up to six shelves of suggestions, and no title is on two of them. One with too few titles is left out.

- **Recommended**: the best for the whole history.
- **New for You**: series that began in the last 400 days and movies that came out for home viewing in the last 150.
- Two shelves for **interests**, named after its series ("More Like Dark and 1899"), where the history has more than one and the catalog has enough for each.
- **Lesser Known**: the best that few people know.
- **Something Different**: well-liked series unlike what the viewer watches.

How they are filled depends on what there is. The next two sections tell of the catalog, the one after them of a model without it, and [the last](#without-a-model-or-a-catalog) of having neither.

### With the series catalog

Candidates come from each source by itself: the model's best, the nearest to each interest by what they are about, those that share makers, themes, language or time with the history, TMDB's lists where there is no model, and what is new, well known or little known. They are put together, and what was watched, hidden or put off is taken out.

An interest is a group of series the viewer liked that are about the same. A history of a few series has as many interests as series; a long one has at most eight. A series only has to suit one of them, so someone who loves two very different things is not given what lies between the two.

Each candidate's worth is a sum: what the model says, how near it is to an interest and to what was watched lately, what facts it shares, its place in TMDB's lists, how well it is liked, how well it is known, and less how near it is to what was disliked. A series the model does not know is given the opinion the model would likely have, judged by how it rates others with the same signs, so that being unknown to it costs nothing. The weights are in `Weights` in `crates/recommend/src/blend.rs`, and were [chosen by measuring](#how-well-it-does).

The best then go on the shelf one by one, and each makes those much like it count for less.

### What a card says

Which titles of the history speak most for it, and what it shares with them where that is certain: "The time travel of Dark and the uneasy office humor of Severance". Shared subjects that a synopsis states plainly are said; everything about tone and feel is said only between series that were researched. A card never says that other people watched both.

**Why these…** in Settings lists each suggestion with where it was found, what each part of the sum was, and what is not known about it. It also says how many titles were left out, and why.

### Comparing two ways

**Compare two lists…** shows two short lists for the same viewer, each made in another way: with and without the model, or the catalog. Their sides are drawn by chance, and what both suggest is left out. After the vote (the first, the second, both, neither, or skip) it says how each was made. Below stands how often each way won, and how many of the titles it put forward were later tried, went on with, and liked. Votes stay on the computer and never change what is suggested.

### With a model and no catalog

There are three shelves:

- **Recommended**: the best of everything the model knows.
- **New for You**: movies that came out for home viewing in the last 150 days and series that began in the last 400, by what they are about. TMDB's list of them, the first 100 of each kind, is read once a day.
- **Lesser Known**: the best outside the 1,500 most watched movies and 400 most watched series, where being better known counts against a title.

Movies and series take turns by how much of the history is of each, and neither falls below three in ten. Titles much like one already on the shelf move down, so that one corner of someone's taste does not fill it.

A card names the titles of the history that say most for the suggestion: those that add most to its score in the linear model, or, where none does, those most like it in the network, by what sets each apart from other titles.

A title of the history the model does not know, such as a series that began since it was trained, counts by what it is about, from TMDB's description of it.

### How it works

Two models read the same history and are added together, each knowing the other's weak side:

- A **linear model** (EASE, a ridge regression of every title on all others, solved exactly) with two columns for each title: that it was watched, and how far its rating is from the viewer's usual. A title's own columns may not speak for it. It is at its best for long histories.
- **Neural networks** that read the history as watched, rating and lately, and score every title. Each title is what its content says (the words of its description, its genres, makers, cast, language and age) plus what only its audience shows. In training that second part is left out at random, so the first learns to stand alone. That is how a new release, which nobody has watched yet, is placed among the rest. The idea is from [Let It Go? Not Quite](https://arxiv.org/abs/2507.19473) (2025).

The say of the linear model grows with the length of the history. How much each says was chosen on people kept out of training.

The app does the arithmetic itself, in the `torflix-recommend` crate, with no machine-learning library. It holds the same made-up test model to the same scores as the training code.

### How well the model does

This scores the model alone, as it was trained. [The next section](#how-well-it-does) scores what stands on Home, for which people's histories were cut in another way, so the two cannot be compared.

People were kept out of training, and suggestions made for each from the first part of what they watched. The numbers say how well the first 20 suggestions agree with what they went on to like (NDCG@20), out of 12,000 movies or 4,984 series. 1 would be as well as can be.

| Whose history | Before | Without a model | With the model |
| --- | --- | --- | --- |
| 1,500 from Trakt: movies | 0.056 | 0.072 | **0.140** |
| The same: series | 0.102 | 0.110 | **0.157** |
| 2,000 from Letterboxd, by 3 ratings | 0.066 | 0.070 | **0.098** |
| by 10 ratings | 0.081 | 0.087 | **0.116** |
| by 30 ratings | 0.094 | 0.111 | **0.138** |
| by 100 ratings | 0.109 | 0.149 | **0.187** |
| by up to 256 ratings | 0.136 | 0.206 | **0.282** |

"Before" is Torflix 0.6.0, which went by six titles of the history. Neither it nor Torflix without a model could be tested with TMDB's own lists, which may not be used here. Lists made from what the same people watch stand in for them, and make those two look better than they are.

New releases were tested by keeping one title in ten out of training altogether, and telling the network only what each is about in a sentence or two. Ranking just those titles, it comes to 0.067 for movies and 0.078 for series. Titles of the same genres come to 0.017 and 0.034, and chance to 0.004 and 0.014.

What the data cannot show:

- The Trakt histories hold at most the latest 100 plays and 100 ratings of each person, and end in August 2025. A series that began later is known only by what it is about.
- Letterboxd has movies only, without dates, up to August 2026.
- People who keep such lists watch more than most, and other things.

## How well it does

`torflix-evaluate` runs the code that fills Home for 1,500 people from Trakt who were kept out of training and out of every choice made here. It was run on them once, on 23 December 2026, for series, with the catalog of the day before. [The training guide](../tools/recommender/README.md#measuring-what-home-shows) says how to repeat it.

NDCG@20, with the range that holds the true value 95 times in 100:

| What is looked for | Cases | TMDB-like lists | Lists and catalog | Model | Model and catalog |
| --- | --- | --- | --- | --- | --- |
| Liked in the next 120 days | 2,262 | 0.089 (0.081–0.097) | 0.089 (0.081–0.098) | 0.128 (0.118–0.138) | **0.130** (0.120–0.140) |
| Favorites taken out of the history | 3,948 | 0.126 (0.119–0.134) | **0.129** (0.120–0.136) | 0.122 (0.115–0.129) | **0.129** (0.121–0.136) |
| The rest, from 1 title | 1,368 | **0.117** (0.111–0.123) | **0.117** (0.110–0.123) | 0.112 (0.106–0.119) | 0.114 (0.108–0.121) |
| from 3 titles | 1,284 | 0.125 (0.118–0.132) | 0.124 (0.116–0.132) | 0.127 (0.120–0.134) | **0.133** (0.126–0.140) |
| from 10 titles | 868 | 0.132 (0.124–0.141) | 0.136 (0.127–0.145) | 0.140 (0.130–0.149) | **0.146** (0.137–0.155) |
| from 30 titles | 271 | 0.140 (0.124–0.156) | 0.142 (0.127–0.158) | 0.140 (0.123–0.154) | **0.144** (0.128–0.158) |

The first two rows are histories as they were. The others imitate a new viewer by keeping a few titles of a longer history, which is not quite the same.

What people watched is mostly what is popular, and that number rewards guessing it. So a second one asks for taste alone: how often a wanted series is worth more than one that about as many people watched. 0.5 is chance.

| What is looked for | TMDB-like lists | Lists and catalog | Model | Model and catalog |
| --- | --- | --- | --- | --- |
| Liked in the next 120 days | 0.589 | 0.597 | 0.702 | **0.712** |
| Favorites taken out of the history | 0.653 | 0.661 | 0.742 | **0.764** |
| The rest, from 3 titles | 0.572 | 0.604 | 0.654 | **0.668** |
| from 10 titles | 0.612 | 0.648 | 0.715 | **0.731** |
| from 30 titles | 0.626 | 0.685 | 0.760 | **0.775** |

What to make of it:

- **The model does most of the work.** With the catalog it is a little better: by 0.007 (0.005–0.009) for hidden favorites, and surely so from 3 and 10 titles. On dated histories the difference is within chance, and nowhere is it worse.
- **The catalog is there for reach.** The lists hold 39% of the series that were wanted, the model 93%, and the catalog 94%, with 48,000 series besides that this test cannot count: it only knows what somebody in the data watched. A series nobody knows counts as a miss here, however good.
- **Descriptions alone are no substitute for either.** Ranked by the catalog alone, without lists or a model, NDCG@20 is 0.009 on dated histories: it does not know what is popular. It does tell taste from chance (0.597).
- **No single part of the sum matters much beside the model.** Leaving out the facts, the ratings, fame or what was disliked changes nothing that can be measured. Nearness to interests adds 0.003 for hidden favorites and costs 0.003 on dated histories. It stays, since for the series no data covers it is most of what there is to go by.
- **Weights for each person were tried and left out.** Fitted to each history with the fixed ones as a start, they came to 0.126 on dated histories against 0.130. The simpler way stays.
- **Another text encoder was tried.** On 171 people kept for choosing, bge-small-en-v1.5 told taste a little better than all-MiniLM-L6-v2 (0.687 against 0.677, within chance) and takes twice as long. Plain averages of words came to 0.674. The smaller encoder stays; `torflix-catalog setup --encoder bge-small-en-v1.5` changes it.

What limits this test: the lists that stand in for TMDB's were made from what the same people watch, which flatters the first two columns. How well known and how well liked a series is, is known as of today and not as of the day a history was cut. On a day a history is cut at, only series that had begun are suggested or looked for. The model learned from other people of the same months. Whether suggestions please one viewer can only be seen by using them: **Compare two lists…** in Settings keeps that count.

Making the shelves takes about a tenth of a second for the catalog and the model, on one thread. The catalog takes about 140 MB of memory beside the model and 54 MB of disk for each version kept; what it is made from takes 370 MB more.

## Without a model or a catalog

Every title of the history speaks for the 20 titles TMDB lists as related to it, more for the first of them, by how it counts in the table above. A title given up on speaks against them. Overlap with the genres watched and being popular add a little. Titles whose strongest reason or main genre is already on the shelf move down. Related lists are read again after 30 days, and popular titles once a day.

## What leaves the computer

TMDB is asked for the related titles and the details of single titles, as it is for any title page, so it can see which titles those are. With a model it is asked for far fewer: details of what is on Home, of titles the model does not know, and of new releases. The history as a whole, ratings and what is suggested are sent nowhere, apart from the viewer's own [sync space](watch-sync.md) if they linked one. Nothing is asked without a TMDB token.

TMDB lets its details be kept for six months at most: they are dropped after 170 days.

The catalog is read from TVmaze and Wikidata as a whole, the same for everyone. The research agent of the [monthly run](catalog.md#the-monthly-run) is given names of series from the catalog and never anything of a profile.

## What is kept, and taking it along

**What you said** in Settings saves everything kept of the profile's taste to a JSON file, or forgets it. Forgetting takes back ratings, answers, favorites and what was hidden, here and on linked devices; what was played, the watchlist and what is followed stay. Which suggestions stood on Home and how lists were compared never leave the device.

## Migration 18

Adds `pick_rounds`: for each profile, what the shelves in `picks` were last made from. A start that finds nothing changed leaves them as they are and reads neither the model nor the catalog. It stays on the device.

## Migration 12

Adds opinions, hidden titles and titles put off to `title_marks`, which older versions of Torflix on linked devices pass over. Adds `exposures` for the days a suggestion stood on Home unopened, `comparisons` for votes, `pick_shelves` for the names of the shelves, and `imdb_links` for TMDB's numbers of series the catalog knows only by their IMDb number. Those are kept for as long as the details below.

## Migration 11

Adds `title_marks` for ratings and the other marks, `title_cards` for what TMDB says of titles that are suggested or that the model does not know, and `picks` for what was last suggested on each shelf. Home reads `picks`, so it shows the same offline.
