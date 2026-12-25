# Recommendations

Torflix suggests movies and series from a profile's whole history: everything it watched, here or elsewhere, how it rated each title, what it gave up on, and how lately. Every suggestion answers to all of it at once. None is "because you watched one title".

It runs on the viewer's computer, from up to three sources. Each can be missing, and **Settings › Recommendations** says which are in use and how fresh they are:

- The **[series catalog](catalog.md)**: some 50,000 series with what each is about and what it feels like. Any of them that somebody has rated can be suggested, including those hardly anyone knows.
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

**Suggest** in Settings chooses for the profile. **Series only** keeps movies off every shelf that suggests, and leaves no gap where they were: they are left out before anything is chosen. **Something different** sets how many suggestions stray from the history: none, one in ten, or one in five. They say that they do, and unless they are wanted often none is among the first dozen.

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
- Two shelves for **interests**, named after titles that were liked ("More Like Dark and 1899"), once there are three of those and enough that is like them. The catalog fills them with series, and where it cannot fill both the model does with films ("More Like Heat").
- **Lesser Known**: the best that few people know.
- **Something Different**: well-liked series unlike what the viewer watches.

How they are filled depends on what there is. The next two sections tell of the catalog, the one after them of a model without it, and [the last](#without-a-model-or-a-catalog) of having neither.

### With the series catalog

Candidates come from each source by itself: the model's best, the nearest to each interest by what they are about, those that share makers, themes, language or time with the history, TMDB's lists where there is no model, and what is new, well known or little known. They are put together, and what was watched, hidden or put off is taken out.

Each candidate's worth is a sum: what the model says, how near it is to what the viewer liked and to what they watched lately, what facts it shares, its place in TMDB's lists, how well it is liked and known, whether it is in a language, of a form and from a time the viewer watches, and less how near it is to what was disliked. A series the model does not know is given the opinion the model would likely have, judged by how it rates others with the same signs, so that being unknown to it costs nothing. One that most people think poor steps back. The weights are in `Weights` in `crates/recommend/src/blend/weights.rs`, and were [chosen by measuring](#how-well-it-does).

The candidates are then compared with each title of the history: by their descriptions, by their facts, and by who watches them where a model knows both. Some titles are a little like everything, so likeness is counted in steps from what is usual for that title. Where it is known of what [finer kinds](#finer-kinds) both are, those have the last word. This tells three things:

- **What belongs together.** Liked series that are clearly like each other make up an interest. A series that is like nothing else stays by itself. What was disliked of an interest is taken from it, so whoever liked crime for years and gives the last two of it a 3 sees less of it.
- **What speaks against a title.** One that is more like something disliked than like anything liked moves down, and a series like that never stands on **Something Different**. A dislike does not rule out what is also like something loved. What is erotic, and series made for children, are suggested only to whoever watches such.

  Whole kinds count as well. A genre, a subject or a finer kind, such as superheroes, of which two titles or more were disliked and none was liked keeps films and series of it off all shelves, but for a series that is like something they liked all the same. One bad film says little about its kind. Genres do not tell superheroes from other action, so subjects come from elsewhere: from the catalog, and for some 8,000 films and series from `crates/recommend/src/subjects.json`. The model does not name genres. Those of a film are known once TMDB was asked about it, and those of some 7,600 well-known series are in `crates/recommend/src/genres.json`, so that this holds without the catalog too. `tools/recommender/subjects.py` makes both files from Wikidata.
- **What to give as a reason.** See [what a card says](#what-a-card-says).

The best go on the shelf one by one. Each makes those much like it count for less, as well as those by the same people, and those of the same line, such as another *Planet Earth*, for much less. Titles of one world, such as two of *Stargate* or the many *Drag Race*, stand at least a dozen cards apart. How much of the history a title is fades with time and never wholly: what was watched a year ago counts about two thirds, five years ago a third. On **New for You** and **Lesser Known** a genre or a finer kind steps back that has more than a quarter of the shelf and more than its share of the history. Whatever they are made from, no shelf has two parts of one story or two of one line: *Naruto* and *Naruto Shippūden* are not two suggestions.

The first shelf goes by worth, less for a title of no genre the viewer watches. A title that shares a finer kind with what was liked comes forward, and so does the next part of a story they liked. What no title of the history speaks for, and is only popular or fits as a whole, has every sixth place at most.

The next part of a story they liked is third at the latest, and another one tenth. No title of the history comes first on more than about every fourth card so far, where others speak for something: eleven films that fans of one film watched are their taste and not this viewer's. Of several names on one of the first cards those that stand on many others are left out. **New for You** and **Lesser Known** end there rather than go on.

Whoever liked nothing yet gets what most people like, by the model or else by TMDB's lists. It leaves out what is rated under 6 by many, and old series nobody has said anything of: not rated, unknown to the model and on none of TMDB's lists. On every shelf but **New for You** no more than about every fourth series is one that nobody rated. The others reach further out, where less is known of what there is, so on them it counts more whether anyone likes a series and whether the viewer watches its language, its genres and its kind:

- **New for You** leaves out what nobody vouches for: rated under 6.3, or not rated, unless the model knows it, TMDB lists it, or it is much looked at, in a language the viewer watches and like something they liked. What a new film is about is read from its description, so that whoever is tired of superheroes is spared the next one. What a title of the history speaks for comes first, and the rest only fills the first six cards. Once five titles were liked that rest is of a finer kind the viewer watches, or of a genre that says what it is, such as Western or horror: that something is an adventure or a thriller is no reason. A short shelf is better than the hits everybody is told of, and fewer than four titles are none. New parts of a world of stories, such as *Star Wars*, of which the viewer saw nothing are left out here, on **Lesser Known** and on **Something Different**; the same programme listed twice, such as the two of *The Great British Bake Off*, is one, whatever the shelves are made from.
- **More Like…** holds series of the finer kind that the one it is named after is known for first. What shares two others with it, or is before all else what that is known for next, needs to be more like it than those. Where the first kind says little, as "Thoughtful science fiction" does of *Inception*, a title belongs there that is that before all else as well, or shares both. All are more [like](#what-a-card-says) it than a card asks for. Every card there says what the two share, without naming the title above it once more, and one that could not is left out. Where the finer kinds of either are not known they are of all its genres that tell most: a comedy about murders brings neither other comedies nor other murders, and what is drawn or was filmed as it is brings only its own kind. Those that suit the viewer best come first. Of each franchise there is one, however it is spelled: eight times *Scooby-Doo* is one suggestion. Of the franchise of the title above there are up to three. It is named after two where those are like each other and at least twelve series are like both; else after one. Interests that several series make come first, and after the strongest what was watched in the last months. The second shelf is not named after anything like the first, so whoever has only one interest gets two sides of it. These shelves are filled before all of the first one but its first 20 titles, or only what nobody wanted there would be left for them. One with fewer than eight titles is left out. A shelf of films is made the same way, by the model, and is named after a film whose finer kinds are known.
- **Lesser Known** holds series that few look at and those who do like: rated 7 or more, or known to the model. A film is little known if fewer than 1,500 people rated it at TMDB and it is not among the 5,000 most watched. Without the catalog it is not known how much a series is looked at, so the 5,700 most looked at are listed in `crates/recommend/src/famous.json`, and none of those is little known. That few people know a title is no reason to suggest it, so what something of the history speaks for comes first here too, and of the rest only what **New for You** asks for, up to six cards.
- **Something Different** holds widely known and well-rated series of genres that are next to absent in the history, and the card says of what kind: "Mob story, for a change". None is of a world of stories they watched. If it surely has something of a title that was liked, the card says that too. Of those, the ones that are more like what this viewer goes for than like what everybody looks at come first. No genre has more than about a quarter of it at any point, nor have documentaries and reality shows together. Where only one genre is left there is no such shelf. It waits for five liked titles whose genres are known.

What TMDB's visitors rate a film counts once TMDB was asked about it: one that many think poor steps back, one rated under 6 by many is on no shelf, and **New for You** and **Lesser Known** ask for more, with a model or without.

### Stories

Nobody is sent into the middle of a story. A film that goes on from others is suggested once the part before it was watched; until then the first part they have not seen takes its place. Which titles tell one story is in `crates/recommend/src/stories.json`, made from Wikidata by `tools/recommender/stories.py`: some 1,600 stories of films and series, about three hundred of them added by hand where Wikidata does not say so, such as *Better Call Saul* after *Breaking Bad*, or *WandaVision* after *Avengers: Endgame*. It also names some fifty titles that stand by themselves though their names look like those of later parts, such as *Juror #2* and *The Fantastic 4: First Steps*. The same tool writes `worlds.json`, 52 worlds of stories that go on side by side. Most series with the name of an older one tell it anew, so the name alone says nothing. It holds with and without the catalog. A film can go on from a series: *Serenity* waits until *Firefly* was watched, and nothing takes its place, as the series stands on the shelves by itself. Films of series whose episodes stand by themselves, such as *The Simpsons*, wait for nothing. A film the file does not know goes by its name: *Dune: Part Three* needs another *Dune*, and *Peaky Blinders: The Immortal Man* the series called *Peaky Blinders*, if that ran in the seven years before. A name of five words or more needs no colon after it, as in *Demon Slayer: Kimetsu no Yaiba Infinity Castle*. Without the catalog the series the model or the lists know are asked for that name. Extended and other cuts are not suggested beside the film itself.

A series goes on from an earlier one if the file says so, as *The Testaments* does from *The Handmaid's Tale*, or if, by the catalog, it has its name, began after that one ended, and some of the same people made it or are in it. Others that only share a world, such as the series of *Star Wars* or the many *Law & Order*, can be watched by themselves. A few minutes told beside a series, such as *The Expanse: One Ship*, are none to begin and are not suggested. The catalog often lists only guests as the cast, so a return under the same name is not always recognised.

Films that are the episodes of a series and are listed by themselves as well, such as the ten of *Dekalog*, are not suggested to whoever watched that.

Whoever liked a part is offered the next one, and the card says so: "Next after The Godfather".

### Finer kinds

"The Sopranos" and "CSI" are both crime dramas, and nobody means the one by the other. So some 13,500 of the best-known films and series are sorted into 381 finer kinds, the same ones for both: "Mob story", "Crime procedural", "Workplace comedy", "Slow-burning horror", "Telenovela". They are in `tools/recommender/kinds.txt`, a title to a line, to be read and corrected; `kinds.py` makes `crates/recommend/src/kinds.json` of it.

This is judgement and not data. A model of Anthropic's, Claude, sorted them from what is generally known of each title. The first 5,000 were read twice by others, who each time corrected a good part, and what 2,800 of the best known are said to be known for next was read once more. No rating, no list of TMDB's and nobody's history went into it. A title that is not there is told by its genres, its subjects and its description, as before. Some kinds, such as "Quiet drama", are marked as saying little by themselves.

The kinds of a title stand in the order of what it is known for, and only the first of them is ever said on a card, or the second where the first says little by itself, and only if it is that of both titles. There is a detective in *The Batman*, and nobody who asks for more like *Knives Out* means that. *Suits* is about lawyers and hardly ever in court: of cards that said the second kind of one of the two titles, judges found every fifth misleading, and of the others every twelfth. On a shelf that is named after a title the second kind may be said too, as it stands there for being like that one. Kinds that brought unlike titles together were split: *Band of Brothers* is a war story and *The Last Kingdom* a sword-and-shield epic, and *Veep* is a political comedy among those of the workplace. "Heist story" became six kinds, as *Heat* is nothing like *Bottle Rocket*, "Family animation" eight, and so did "Romantic comedy", "Detective mystery", "Crime procedural" and most kinds of anime. A title keeps the wide kind after the narrow one, where it says a little, and no card says it.

Two titles that are both known for a telling kind are taken to be alike unless much speaks against it, and two that are sorted and share none are not.

### What a card says

Up to three titles of the history, and what ties the suggestion to them. A card claims no more than is known:

- **"Mob story, like The Sopranos"**: they are alike by what they are, and what they share is said. It is the [finer kind](#finer-kinds) both are known for before all else, or that the same person made both, "From a maker of Fleabag". Where the finer kinds are not known it is what both are surely about, "The time travel of Dark", or else their genres and, if it is not the United States, where they are from: "British crime comedy", "Korean drama". A genre alone, such as "Fantasy", says too little. Where none of that can be said they are not said to be alike.
- **"Next after The Godfather"**: it is the next part of a [story](#stories) they liked.
- **"Watched by fans of Dark"**: they are not that alike, but the model learned that people who like the one watch the other. Nobody would call *Barbie* like *Chernobyl*. Without a model nothing is said of what other people watch.
- **"TMDB relates it to Dark"**: TMDB has it on its list for that title, and does not say why.
- **"Conspiracy thriller, which you watch a lot"**: no title in particular speaks for it, but it is of a finer kind of the history, or of a genre: "Crime, which you watch". Where not even that holds, the card says that it is well liked, popular, or a guess.

How many more titles are tied to it in the same way is said too, and a likeness is said before all else. The one that says most is always named first. Of the others that say about as much, those not yet named on other cards are, and in a history of ten titles or more none is named on more than about a fifth of the cards, or a fourth where nothing else speaks for a title. On a shelf that is named after a title the cards say what they share with it, "Spy story", and not once more with whom. Another take on a title is not said to be like it by its own name.

When two titles are alike was settled on pairs judged by hand, in `tools/recommender/pairs.json`: *Breaking Bad* and *Ozark* are, *Planet Earth* and *Game of Thrones* are not. Many of them are near misses, and many are what cards once said. It goes by finer kinds before all else. For series it goes by how alike their descriptions are as well, less how much either is like what everybody looks at; by subjects, more so where both are surely about them; by makers and by time. It counts against them if only one is a comedy, for children, or made up, or if they share no genre that tells anything. For films it goes by genres, subjects, time and who watches them. That both are dramas, comedies, romances or thrillers is not enough, as *Conclave* and *Parasite* are, and one with superheroes is hardly ever like one without. A film and a series must share more than genres: a finer kind, a subject, a maker, a lead, or how their names begin. Parts of one story are always alike. It would rather miss a likeness than make one up:

| Pairs | Alike, and said to be | Unlike, and said to be alike |
| --- | --- | --- |
| Series | 173 of 206 | 19 of 208 |
| Films it was fitted to | 50 of 57 | 0 of 59 |
| Films kept apart | 15 of 18 | 0 of 17 |
| A film and a series, fitted to | 21 of 25 | 0 of 29 |
| A film and a series, kept apart | 11 of 12 | 0 of 12 |

The numbers for series were fitted to all of their pairs, and whoever sorted the [finer kinds](#finer-kinds) knew what the pairs asked for. So what cards really say was judged by itself, four times, by judges who had no part in any of it: each looked at 200 reasons drawn by chance from made-up Homes. They called 86 to 90 of 100 right that they could judge. What is still wrong is mostly a title that is of the kind and nothing like the other in tone.

Two things are never enough: that the same people watch both, and one broad genre. Without the catalog a series is only like another title if the two share a finer kind, a subject by Wikidata, a story, or how their names begin; else the card says who watches it or that TMDB relates the two.

A shared subject is only said if both series are about it and both or neither are comedies. For a series nobody researched that is guessed: its synopsis must have the word, its genres must go with it, and its description must be near to those of other such series. So a documentary on octopuses is not said to have aliens. Everything about tone and feel is said only between series that were researched.

**Why these…** in Settings lists each suggestion with where it was found, what each part of the sum was, and what is not known about it. It also says how many titles were left out, and why.

### Comparing two ways

**Compare two lists…** shows two short lists for the same viewer, each made in another way: with and without the model, or the catalog. Their sides are drawn by chance, and what both suggest is left out. After the vote (the first, the second, both, neither, or skip) it says how each was made. Below stands how often each way won, and how many of the titles it put forward were later tried, went on with, and liked. Votes stay on the computer and never change what is suggested.

### With a model and no catalog

There are up to five shelves, as two can be named after films that were liked:

- **Recommended**: the best of everything the model knows.
- **New for You**: movies that came out for home viewing in the last 150 days and series that began in the last 400, by what they are about. TMDB's list of them, the first 100 of each kind, is read once a day.
- **Lesser Known**: the best outside the 5,000 most watched movies and 400 most watched series, where being better known counts against a title, and one rated below the usual is left out. Series are only rated in the catalog, so without it this holds for films alone.

Movies and series take turns by how much of the history is of each, on every shelf that has both, and neither falls below one in ten. Titles much like one already on the shelf move down, so that one corner of someone's taste does not fill it.

A card names titles of the history that are [like the suggestion](#what-a-card-says), or that the linear model has speak for it most and whose audience the network finds near to its own. [Stories](#stories) are told from their beginning here too, and what is more like a disliked title than like any liked one moves down.

Whoever has no history gets what most people watch, of the genres they chose if they chose any: titles most of whose genres are among them, and no horror unless that was chosen. The model does not name genres, so which films are of one is told from the network.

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

`torflix-evaluate` runs the code that fills Home for 1,500 people from Trakt who were kept out of training and out of every choice made here. It was run on them once, on 23 December 2026, for series, with the catalog of the day before and the engine of that day; [what changed since](#what-changed-since) is told below. [The training guide](../tools/recommender/README.md#measuring-what-home-shows) says how to repeat it.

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

### What changed since

Those numbers are of the first shelf before what was added on 25 December 2026: comparing candidates title by title, telling stories from their beginning, finer kinds, and saying of a reason only what is known. What there is now was measured on 300 of the people kept for choosing, as they were used for choosing it. So these numbers are not to be compared with those above. NDCG@20 for whoever changes no setting, so with one suggestion in ten that strays:

| What is looked for | TMDB-like lists | Lists and catalog | Model | Model and catalog |
| --- | --- | --- | --- | --- |
| Series liked in the next 120 days | 0.070 (0.055–0.086) | 0.068 (0.054–0.083) | **0.104** (0.086–0.121) | 0.099 (0.080–0.117) |
| Favorite series taken out of the history | 0.119 (0.101–0.136) | 0.117 (0.101–0.134) | 0.118 (0.102–0.133) | **0.122** (0.105–0.138) |
| Series, from no title at all | 0.117 (0.104–0.132) | 0.119 (0.105–0.133) | 0.123 (0.109–0.138) | **0.125** (0.111–0.139) |
| from 1 title | 0.107 (0.091–0.123) | 0.112 (0.096–0.128) | 0.122 (0.106–0.140) | **0.126** (0.110–0.144) |
| from 3 titles | 0.127 (0.111–0.144) | 0.121 (0.106–0.137) | 0.133 (0.115–0.151) | **0.137** (0.121–0.156) |
| from 5 titles | 0.131 (0.116–0.148) | 0.124 (0.108–0.140) | 0.126 (0.110–0.142) | **0.140** (0.123–0.157) |
| from 10 titles | **0.130** (0.109–0.152) | 0.123 (0.104–0.144) | 0.119 (0.100–0.141) | 0.129 (0.109–0.151) |
| from 30 titles | 0.124 (0.091–0.160) | 0.120 (0.090–0.153) | **0.138** (0.107–0.172) | **0.138** (0.105–0.173) |
| Films liked in the next 120 days | 0.038 (0.028–0.050) | 0.038 (0.028–0.050) | **0.080** (0.063–0.100) | **0.080** (0.063–0.100) |
| Favorite films taken out of the history | 0.094 (0.079–0.110) | 0.094 (0.079–0.111) | **0.143** (0.124–0.164) | **0.143** (0.124–0.164) |

Compared person by person, the catalog is nowhere surely worse than doing without it: not beside the model, and not beside the lists. With the model it is surely better from 5 titles, by 0.014 (0.004–0.022). Titles that go on from one that is not in the history are left out of this test: of each person only the last 100 plays are known, so nobody can tell whether they had seen what came before.

Rules that gave each genre or interest of a history its share of the first shelf were tried and left out. They cost up to 0.008, and Home was neither more varied for them nor nearer to the genres of the history: that each title makes those like it count for less is enough.

Some things must not be on Home however well it does otherwise. `torflix-evaluate --faults yes` counts them on whole Homes, films and new releases included. On those of 106 people, of the first 12 cards of each shelf, none is a later part of a story they have yet to begin, a second part of one, or twice on Home, and no series is unlike one its shelf is named after. With the model and the catalog 0.9 of 100 on the first shelf are rated under 6, mostly by few people, and none on the others; without the model it is 0.1. Up to 0.6 of 100 are of a genre or a subject of which the viewer thought two titles or more bad and none good, a plainer rule than the shelves go by: they weigh how bad.

What limits these tests: the lists that stand in for TMDB's were made from what the same people watch, which flatters the first two columns. How well known and how well liked a series is, is known as of today and not as of the day a history was cut. On a day a history is cut at, only series that had begun are suggested or looked for. The model learned from other people of the same months. Whether suggestions please one viewer can only be seen by using them: **Compare two lists…** in Settings keeps that count.

Making all shelves, films and series, takes about 0.06 seconds with the catalog, with the model or without, and up to 0.08 for 95 of 100 histories, on the fast cores of a fast desktop computer with one Home made at a time. On its slow cores it takes about half as long again. Films and series are made at the same time, and four threads share comparing the descriptions. The catalog takes about 140 MB of memory beside the model and 54 MB of disk for each version kept; what it is made from takes 370 MB more.

## Without a model or a catalog

Every title of the history speaks for the 20 titles TMDB lists as related to it, more for the first of them, by how it counts in the table above. A title given up on speaks against them. What TMDB's visitors rate a title makes that count for more or less, if enough of them did, and it counts for up to half as much for one of no genre the viewer watches. Overlap with the genres watched and being popular add a little, and less once there are three titles to go by: what one of them speaks for comes first. What shares a [finer kind](#finer-kinds) with what was liked counts for more, as does the next part of a story, and what is known to share none for less. Dislikes and [what a card says](#what-a-card-says) are as with the catalog. Titles whose strongest reason or main genre is already on the shelf move down. [Stories](#stories) are told from their beginning.

**New for You** is TMDB's list of what came out lately, by the genres watched and without what is thought poor, and as short as with the catalog where little of it suits. **Lesser Known** is what is rated 7 or more by few people, of the titles on the lists: under 1,500. It needs a title of the history, a finer kind that is watched or a genre that was chosen to speak for it, and at least four titles.

Related lists are read again after 30 days, and popular and new titles once a day.

## What leaves the computer

TMDB is asked for the related titles and the details of single titles, as it is for any title page, so it can see which titles those are. With a model it is asked for far fewer: details of what is on Home, of titles the model does not know, and of new releases. The history as a whole, ratings and what is suggested are sent nowhere, apart from the viewer's own [sync space](watch-sync.md) if they linked one. Nothing is asked without a TMDB token.

TMDB lets its details be kept for six months at most: they and its ratings are dropped after 170 days.

The catalog is read from TVmaze and Wikidata as a whole, the same for everyone. The research agent of the [monthly run](catalog.md#the-monthly-run) is given names of series from the catalog and never anything of a profile.

## What is kept, and taking it along

**What you said** in Settings saves everything kept of the profile's taste to a JSON file, or forgets it. Forgetting takes back ratings, answers, favorites and what was hidden, here and on linked devices; what was played, the watchlist and what is followed stay. Which suggestions stood on Home and how lists were compared never leave the device.

## Migration 19

Adds `title_ratings` for what TMDB's visitors rate the titles on its lists.

## Migration 18

Adds `pick_rounds`: for each profile, what the shelves in `picks` were last made from. A start that finds nothing changed leaves them as they are and reads neither the model nor the catalog. It stays on the device.

## Migration 12

Adds opinions, hidden titles and titles put off to `title_marks`, which older versions of Torflix on linked devices pass over. Adds `exposures` for the days a suggestion stood on Home unopened, `comparisons` for votes, `pick_shelves` for the names of the shelves, and `imdb_links` for TMDB's numbers of series the catalog knows only by their IMDb number. Those are kept for as long as the details below.

## Migration 11

Adds `title_marks` for ratings and the other marks, `title_cards` for what TMDB says of titles that are suggested or that the model does not know, and `picks` for what was last suggested on each shelf. Home reads `picks`, so it shows the same offline.
