# Recommendations

Torflix suggests movies and series from a profile's whole history: everything it watched, here or elsewhere, how it rated each title, what it gave up on, and how lately. Every suggestion answers to all of it at once. None is "because you watched one title".

It runs on the viewer's computer. A profile can choose a **recommendation model** for it, a file trained on what more than 250,000 people watched and rated. The file is not part of Torflix: the [training guide](../tools/recommender/README.md) says how to make one, and why it cannot be passed on. Without one, Torflix weighs TMDB's lists of related titles by the whole history.

## What counts

| What | How it counts |
| --- | --- |
| A movie watched to its end, an episode watched | The title was watched. |
| A rating from 1 to 10 | By how far it is from what this viewer usually gives. An 8 says little from someone who gives many of them. |
| A rating clearly below their usual | Against titles like it. It is never given as a reason for one. |
| A favorite without a rating | As a 9. |
| A movie left part way for 30 days, or a series left before its third episode for 60 days | It was given up on, and counts against titles like it. A series that is followed, or with nothing left to watch, was not. |
| "I stopped watching it" | The same, at once, unless it is rated or a favorite: those come first. Watching it again takes it back. |
| A suggestion dismissed with **X** | Against titles like it, unless it was watched. |
| How long ago | What was watched lately counts more. That fades by a third in about 50 days, and what was watched earlier still counts. |

A series without a rating of its own takes the mean of its episodes' ratings. A movie part way through says nothing until it is finished or left. The watchlist says nothing: it is what the viewer means to try, not what they like.

`policy::taste` in the core crate holds these rules. The model and the scorer without one both use them.

## Rating titles

**Y** opens the rating menu on any card, on a title page, and on search results from their menu. **1** to **9** choose a rating and **0** a 10. The same menu says **I have seen it**, for titles watched elsewhere, and **I stopped watching it**, which also stops following a series and takes it off Home until it is watched again. An episode is rated from its menu on the series' page.

When a movie or a last episode ends and nothing follows it, a notice says that **Y** rates it. Nothing pops up.

Ratings and the other marks are kept per profile in `title_marks`, and a linked profile [syncs them](watch-sync.md#ratings-and-other-marks).

## Bringing in a history

**Settings › Recommendations › From other services** reads files that other services let their users download:

- **Trakt**: the ZIP of an account's data, or its JSON files. Watched titles, plays and ratings of movies, series and episodes.
- **Letterboxd**: the ZIP, or `ratings.csv`, `watched.csv` and `diary.csv` in it.
- **IMDb**: the CSV of ratings.

Titles are found by the TMDB number in the file, else in the model by IMDb number or by name and year, else by asking TMDB. The page says what was brought in and names what was not found. Bringing in the same file again changes nothing, and a rating given in Torflix after the one in the file stays. An import only tells what the viewer likes: it does not mark episodes watched in Up Next.

No account is linked, and nothing is sent to those services.

## The model file

**Settings › Recommendations › Choose a model file** checks the file, then keeps a copy as `recommender.safetensors` in Torflix's data folder, so the chosen file can be moved or be on a drive that is not always there. **Stop using it** removes only the copy. A file that is damaged or is not a model is refused, and the one in use stays. The format is safetensors, which holds numbers and text and cannot run anything.

With a model, Home has three shelves, and no title is on two of them:

- **Recommended**: the best of everything the model knows.
- **New for You**: movies that came out for home viewing in the last 150 days and series that began in the last 400, by what they are about. TMDB's list of them is read once a day.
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

### How well it does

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

## Without a model

Every title of the history speaks for the 20 titles TMDB lists as related to it, more for the first of them, by how it counts in the table above. A title given up on speaks against them. Overlap with the genres watched and being popular add a little. Titles whose strongest reason or main genre is already on the shelf move down. Related lists are read again after 30 days, and popular titles once a day.

## What leaves the computer

TMDB is asked for the related titles and the details of single titles, as it is for any title page, so it can see which titles those are. With a model it is asked for far fewer: details of what is on Home, of titles the model does not know, and of new releases. The history as a whole, ratings and what is suggested are sent nowhere, apart from the viewer's own [sync space](watch-sync.md) if they linked one. Nothing is asked without a TMDB token.

TMDB lets its details be kept for six months at most: they are dropped after 170 days.

## Migration 11

Adds `title_marks` for ratings and the other marks, `title_cards` for what TMDB says of titles that are suggested or that the model does not know, and `picks` for what was last suggested on each shelf. Home reads `picks`, so it shows the same offline.
