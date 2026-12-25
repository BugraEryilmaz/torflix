# Training the recommendation model

These scripts make the model file that Torflix can take under **Settings › Recommendations**. [Recommendations](../../docs/recommendations.md) describes what the app does with it, how the model works and how well it does.

Neither the data nor a model file belongs in this repository. The sources below allow personal use but not passing on what is made from them, so everyone trains their own. `.gitignore` here leaves out the file types the scripts write; keep the work folder elsewhere anyway.

## What is needed

- An NVIDIA card with 12 GB. The largest step also takes about 14 GB of memory. The work folder grows to about 12 GB.
- Python 3.13, with `pip install -r requirements.txt`. That installs PyTorch for CUDA 12.6.
- About two hours, most of it spent waiting for Wikipedia.

## Steps

`WORK` is any folder outside the repository. Each step keeps what is already there, so one that was cut short can be run again.

```text
python fetch.py WORK                     2 GB of histories, titles and word vectors
python prepare.py WORK                   the titles, and each person's history
python fetch.py WORK --descriptions      what each title is about
python content.py WORK                   the titles' stories, genres and people as numbers

python train.py WORK linear              measure: train without the people kept for testing
python train.py WORK net 1
python train.py WORK net 2
python train.py WORK net 3
python evaluate.py WORK blend 1 2 3      weigh the models against each other, and test them

python train.py WORK net 1 --new         measure: new releases, which nobody was seen watching
python evaluate.py WORK new 1
python baselines.py WORK                 measure: Torflix without a model

python train.py WORK linear --everyone   the models to use, trained on everyone
python train.py WORK net 1 --everyone --steps 700
python train.py WORK net 2 --everyone --steps 700
python train.py WORK net 3 --everyone --steps 700
python export.py WORK recommender.safetensors
```

`--steps` is about where the measured networks, taken together, were at their best: `train.py` prints how each does along the way. Choose the exported file in Torflix, which keeps its own copy.

`fixture.py` writes the small made-up model that the app's tests use, with the scores the Rust code must give for it. Run it again after changing `model.py` or `export.py`.

## Measuring what Home shows

The steps above score the model alone. `torflix-evaluate` runs the code that fills Home, with or without a model and the [series catalog](../../docs/catalog.md), on the same people kept for testing. Movies and series are scored apart.

```text
python histories.py WORK                 the people kept out, their titles with stand-in ratings, and stand-in lists

cargo build --release --locked -p torflix-recommend --bin torflix-evaluate
target/release/torflix-evaluate WORK --model HELDOUT --index CATALOG.index --split test
    --methods lists,listed,model,content,hybrid --out report.json

python tune.py WORK --index CATALOG.index --model HELDOUT --method hybrid
```

`HELDOUT` is a model trained without `--everyone`: `python train.py WORK linear`, `net 1` to `net 3`, then `python export.py WORK heldout.safetensors --measured`. One trained on everyone has seen the answers. `CATALOG.index` is in the catalog's `versions` folder; keep a copy, as the monthly run removes old ones. Work out weights and compare ideas on `--split val`, which is the default and all `tune.py` looks at. Look at `test` once, at the end.

| Method | What it is |
| --- | --- |
| `lists` | Torflix with neither model nor catalog |
| `listed` | The same with the catalog |
| `model` | The model alone |
| `content` | The catalog alone, without lists |
| `hybrid` | The model with the catalog |

`hybrid-about`, `-model`, `-lately`, `-facts`, `-liked`, `-fame` and `-against` leave one part out, to see what it adds. `hybrid-own` fits the weights to each person. `content@FILE` and `model@FILE` compare another index or model. The same `--seed`, files and people give the same numbers; the report names them all. Shelves are made with the settings of a new profile, so one suggestion in ten strays from what is usual; `--explore never` measures without those.

Each person is asked about in four ways. *Dated* replays the history up to a day and looks for what was begun and liked in the 120 days after. *Short* keeps 0 to 30 titles, which only imitates a new viewer. *Hidden* takes out some favorites and looks for them. Those look for series; *films* asks the same of films, dated and hidden. All of them can only reward what somebody watched already, so a good series nobody knows counts as a miss. `fair` corrects for a part of that: how often a wanted series is put above others that about as many people watched. 0.5 is chance.

Titles that go on from one that is not in the history are left out of the test for every method, as neither hit nor miss: of each person only the last 100 plays are known, so nobody can tell whether they had seen what came before.

A second table looks at Home as one who only glances at it: the first 12 cards of every shelf. `found` is how many of the wanted series are among them, and the columns by shelf how much of each is wanted. `doubtful` is the share of series there that are rated under 6.5, or not rated and hardly looked at; `foreign` of those in a language that is not in the history; and `named` the share of cards that name the title of the history named most often. `balance` is how much of the history's genres the cards have as well.

To read what a number cannot say, `--show viewers.json` prints every shelf for the made-up viewers of that file, with the reason on each card, instead of measuring anything:

```text
target/release/torflix-evaluate WORK --model MODEL --index CATALOG.index
    --methods hybrid,listed --show viewers.json
```

`--pairs pairs.json` counts how often two titles of that file are said to be alike where somebody judged that they are, or are not. Add to it when a reason on Home reads wrong. Series are judged both with the catalog and without it.

`--faults yes` counts what must not be on Home, per shelf and way of running, over whole Homes of `--people N`, and names the titles: later parts of stories, two parts of one, poor titles, series unlike what their shelf is named after, titles of a genre or subject of which the viewer thought two or more bad and none good, programmes that were watched and are listed twice, and cards of the first dozen that nothing in particular speaks for. It also says how long making a Home took; for that use `--threads 1`, and take the middle of three runs.

`kinds.py` makes the finer kinds of well-known titles from `kinds.txt`, which is written and corrected by hand, for each title what it is known for first; see [finer kinds](../../docs/recommendations.md#finer-kinds).

`starter.py CATALOG.index` writes the series a new viewer is asked about first and which ones are most looked at, `stories.py WORK` the films and series that tell one story, in their order, and `subjects.py WORK` what films and well-known series are about and of what genres those series are, both from Wikidata. Run those two again now and then for what came out since, and read what changed.

## Sources and their terms

| Source | Used for | Terms |
| --- | --- | --- |
| [Trakt users 12k](https://huggingface.co/datasets/jahb57/trakt_users_12k) | What people watched and rated, with dates; films and series | No licence is given. It has user names: `prepare.py` never reads that column, and nothing written from it has names. |
| [Letterboxd ratings](https://huggingface.co/datasets/titouann/letterboxd-140M-movies-ratings-2026) | What people rated; films | CC BY-NC 4.0: not for commercial use |
| [IMDb datasets](https://developer.imdb.com/non-commercial-datasets/) | Genres, directors, creators, cast, years | Personal and non-commercial use |
| [Wikipedia](https://www.wikipedia.org) and [Wikidata](https://www.wikidata.org) | What a title is about, and its language; which titles tell one story, the subjects of films, and the subjects and genres of series | CC BY-SA 4.0 and CC0 |
| [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M) | Word vectors, which are part of the model file | MIT |

TMDB is not a source: its terms do not allow its data to be used for machine learning. Only its numbers for titles appear here, as they do in the histories above.
