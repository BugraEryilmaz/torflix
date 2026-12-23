# The series catalog

Suggestions of series can only be as good as the list they are chosen from. The recommendation model knows 4,984 series, and TMDB's lists name what is popular. The catalog adds a list of some 50,000: old and new, niche and international, with what each is about. Any of them can reach Home, with or without a model, and none needs an audience first. [Recommendations](recommendations.md) describes how they are chosen; this page is about how the catalog is made and kept.

## In the app

**Settings › Recommendations** shows what suggestions are made with, how fresh the catalog is, and **Get the series catalog…**. The first build takes about a quarter of an hour and 450 MB of disk; later ones some minutes. It works in the background, on half of the processor's threads, and nothing else waits for it. Everything keeps working without a catalog, and with it when there is no network.

That button keeps the list, the identities and the vectors up to date. Descriptions written by a research agent need the monthly run below.

## Quick guide for whoever runs it

```text
cargo build --release --locked -p torflix-catalog

target/release/torflix-catalog status              what there is, and what waits
target/release/torflix-catalog encoder             once: the text encoder, 90 MB, no key
target/release/torflix-catalog run --dry-run       look at a few pages on a copy, keep nothing
target/release/torflix-catalog run                 read what changed, build, check, put to use
target/release/torflix-catalog rollback            back to the index before

pwsh tools/catalog/monthly.ps1                     the whole monthly run by hand, research included
pwsh tools/catalog/schedule.ps1                    is it scheduled, and how did the last one go
pwsh tools/catalog/schedule.ps1 -Install           schedule it: day 1, 04:00 in Zurich
pwsh tools/catalog/schedule.ps1 -Remove
```

The catalog is in `catalog` in [Torflix's data folder](desktop.md#where-data-lives); `--folder DIR` or `TORFLIX_CATALOG` names another. `torflix-catalog` without a command lists all of them.

| In the folder | |
| --- | --- |
| `catalog.db` | What the sources said, the vectors, the queue, researched records, checkpoints |
| `versions/N.index` | What the app reads. Written beside the one in use and never changed |
| `active.json` | Which version is in use and which was before. Replacing this small file is the whole switch |
| `encoder/` | The text encoder |
| `config.json` | The budget and the machine that runs by schedule: `torflix-catalog setup` |
| `reports/`, `research/` | One report for each run; what the agent handed in |

Running it again after a crash, a power cut or a lost connection is always right: it goes on where it stopped. A run that finds nothing new makes no vectors and no new index. A run whose program was ended is no longer in the way of the next; a monthly run, which is several programs, is taken over four hours after its last step.

**Another computer.** Each one has a catalog of its own and can fill it with the button in Settings. To spare it the research, copy the `*.json` files under `research/` over and give them to `torflix-catalog ingest DIR`, then `build`. Run the schedule on one computer only; `config.json` names it, and the scheduled run does nothing on any other.

## The monthly run

`tools/catalog/monthly.ps1` takes the lock, runs `torflix-catalog run`, then hands the queue to Claude Code (`claude`), which reads about each series and writes a record in the layout below. It checks the records, gives the agent one more turn to correct those with something wrong, takes them in, and at last builds, checks and activates an index. [`monthly.md`](../tools/catalog/monthly.md) is what the agent is told. It is a prompt of its own, with a version, and can be given to any agent that can search, read pages and run commands, by hand or from another scheduler.

`schedule.ps1 -Install` copies the command, the script and the prompt to `%LOCALAPPDATA%\Torflix\catalog-tools`, names this computer in `config.json` and adds a task to Windows' Task Scheduler. It looks for the task first and changes it rather than adding another. A run missed while the computer was off is made up for once, and none starts beside another. It needs PowerShell 7 and a signed-in user. Install it again after updating Torflix's source.

The agent uses the signed-in Claude subscription. Unless `paid` in `config.json` is above 0, the script takes API keys out of its environment, so nothing can be billed to one. A subscription with extra usage turned on can still charge for it; turn that off in the account if it must not. The sign-in runs out after a while: `claude setup-token` makes one for unattended work. Without `claude`, or when it fails, the rest of the run is done all the same, the queue waits, and the script ends with code 2 or says why there was no research.

The agent may use only web search, reading of pages, and files in its own working folder. It can run no command, since a page it reads may try to have one run: the script gives it the queue as a file and takes its records in. It never sees a profile, a history or a rating: the queue holds only series.

Budget (`torflix-catalog setup --research 40 --minutes 120 --requests 1500`): series researched each month, minutes and requests of a run. The agent has two hours (`-AgentMinutes`).

**On a Mac** the command is the same, and there is no script for the schedule. Make a LaunchAgent with `StartCalendarInterval` (`Day` 1, `Hour` 4) that starts `pwsh monthly.ps1`; launchd makes up for a run missed in sleep, but not while the Mac was off. This was not tried.

## Where it comes from

| Source | Used for | Terms, read on 22 December 2026 |
| --- | --- | --- |
| [TVmaze](https://www.tvmaze.com/api) | The list of series: names, dates, genres, language, network, status, synopsis, how much each is looked at | CC BY-SA 4.0: credit with a link, and share alike. Settings and title pages name it |
| [Wikidata](https://www.wikidata.org) | Links between services' numbers, makers, cast, country, names in other languages | CC0 |
| Pages read by the agent | Facts and tone, written anew in its own words, with the addresses | Only what may be read by a machine; no text is copied |
| [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) | Text to vectors, on this computer | Apache 2.0 |

Not used, and why:

- **TMDB**: its terms forbid using its data with machine learning, and keeping it for more than six months. It opens and pictures the titles that are suggested, as it does everywhere in the app, and gives the number of a series known only by its IMDb number. Nothing of it is in the catalog or in a vector.
- **IMDb**: its datasets are for personal use and may not be passed on, and its pages may not be read by a machine. Its numbers appear where Wikidata and TVmaze give them.
- **Letterboxd, JustWatch, Trakt**: their terms do not allow building a list from them. Wikipedia's articles (CC BY-SA 4.0) are read by the agent as any other page.

The index mixes TVmaze's text with the rest, so who passes one on must do so under CC BY-SA 4.0. Torflix does not ship one.

Requests go out one at a time, name a neutral client and nobody's address, wait as long as a service asks, and give up after a few tries. Wikimedia allows a client without contact details about ten requests a minute, so the first reading of makers, cast and names takes three to four hours. It is spread over as many runs as its minutes allow, and an index is made of what is there. Whoever wants it faster can put a client name with contact details in `agent` in `config.json`.

## One series, one identity

TVmaze's number is the catalog's own. The numbers of TMDB, IMDb and TVDB come from TVmaze and from Wikidata's links, and count only where they agree: when two services point to different series, the one that two of the three numbers support stands, and otherwise the series is left out of the index and counted in the report. One TMDB number never opens two series. Names alone are never enough. A series without a TMDB number is asked for by its IMDb number when it is about to be suggested, and left out if TMDB does not know it, since nothing could open it.

Names in other languages, original titles and spellings come from Wikidata and serve to find the titles of an imported history.

## What a series feels like

A record holds what is so and how it feels apart from each other. `torflix-catalog guide` prints the vocabulary.

- **Facts**, each with its sources, and the commitment: shape, seasons, minutes.
- **Description** and **signature**: original, free of spoilers.
- **Traits**: 3 to 14 of 91 terms for pace, structure, tone, themes, atmosphere and style, each with a confidence and its sources. High confidence takes two independent publications.
- **Scales** from 1 to 5 for pace, serialization, character, intensity, action, humor and realism. Each of 1, 3 and 5 is anchored in words, and unknown is an answer.
- **Distinctive** details no term covers, and what was looked for and not found.

`ingest` refuses a record that names another series or year, lacks sources, uses a service that forbids it, repeats eight words in a row of the synopsis, or has words that give a story away or that were meant for the reader of a page rather than for a description. A refused one goes back to the queue with the reasons. This cannot catch every spoiler; the prompt asks the agent to read its records once more for that.

A series without a record is told by its synopsis, with a few terms recognised in it. Those are used to rank, and only the ones about its subject are ever said aloud.

The queue starts with what is most looked at, what is new, well-liked series few know, and series in other languages. A series that ended since its record was written goes back in it, and one that has not begun yet waits until it has.

## Vectors

Each text becomes 384 numbers with a small transformer that Torflix runs itself, on the processor, about 100 texts a second. A vector is kept with the name and version of its encoder and a hash of its text, so only what changed is made again. Vectors of two encoders are never in one index, and another encoder makes all of them anew. An index is searched by comparing with every series, which takes a few milliseconds for 50,000: nothing more elaborate is needed.

## Before a version is used

`check` and every build look for: an index that opens and has one encoder; no number twice; a name and a source for every series; terms of the vocabulary only; a vector for at least 95% of the descriptions; at least 97% as many series and TMDB numbers as before, and no fewer researched descriptions; and sensible suggestions for four made-up viewers who each love five well-known series of one genre. One that fails is not put to use, and the one before stays. If the index in use ever fails to open, the app goes on without it and says so in Settings.

Models have a gate of their own: `torflix-catalog model promote NEW MODEL REPORT METHOD` reads a report of `torflix-evaluate` on the test people and refuses a model that is not surely better on dated histories (the whole 95% range of the gain above zero) or surely worse at anything else. The old file is kept for `model rollback`.
