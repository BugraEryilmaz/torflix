"""Write the people kept out of training as dated events, for the evaluator.

    python histories.py WORK

Writes three files that `torflix-evaluate` reads:

people.jsonl   one person a line: what they played and rated, with when. They
               are numbered; no name is read or written.
titles.jsonl   the titles the model knows, with their genres.
lists.jsonl    what stands in for TMDB's lists of related and popular titles,
               which may not be used here: the 20 titles most watched by the
               same people. It flatters whatever is made from them.

Run it after prepare.py and content.py.
"""

import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

import baselines
from model import Titles
from prepare import trakt_part



def ms(times):
    known = times.notna()
    values = times.dt.tz_localize(None).values.astype("datetime64[ms]").astype("int64")
    return np.where(known, values, 0)


def people(work):
    rows = pd.read_parquet(work / "trakt.parquet", columns=["u", "split"])
    split = rows[rows.split > 0].groupby("u").split.first()
    events = {int(u): dict(u=int(u), split=["", "val", "test"][s], plays=[], ratings=[]) for u, s in split.items()}
    for part in (0, 1):
        seen, rated = trakt_part(work, part)
        seen, rated = (x[x.u.isin(split.index)].copy() for x in (seen, rated))
        seen["at_ms"], rated["at_ms"] = ms(seen["at"]), ms(rated["at"])
        for r in seen.itertuples():
            events[r.u]["plays"].append([r.kind, int(r.tmdb), int(r.episode), int(r.at_ms)])
        rated = rated[rated.what.isin(["movie", "show", "episode"])].dropna(subset=["rating"])
        for r in rated.itertuples():
            episode = int(r.episode) if r.what == "episode" else -1
            events[r.u]["ratings"].append([r.kind, int(r.tmdb), episode, int(r.rating), int(r.at_ms)])
    with open(work / "people.jsonl", "w", encoding="utf-8") as out:
        for person in events.values():
            out.write(json.dumps(person, separators=(",", ":")) + "\n")
    print(f"{len(events)} people")


def titles(work, all_titles):
    vocab = all_titles.vocab
    with open(work / "titles.jsonl", "w", encoding="utf-8") as out:
        for i, t in enumerate(vocab.itertuples()):
            names = [all_titles.names[f] for f in all_titles.feature[all_titles.at[i] : all_titles.at[i + 1]]]
            genres = [n[6:].title() for n in names if n.startswith("genre:")]
            row = dict(kind=t.kind, tmdb=int(t.tmdb), name=t.title, year=int(t.year), genres=genres, people=float(t.people))
            out.write(json.dumps(row, ensure_ascii=False) + "\n")


def lists(work, all_titles):
    place, count = baselines.lists(all_titles)
    place, count = place.cpu().numpy(), count.cpu().numpy()
    vocab = all_titles.vocab
    number = [[k, int(t)] for k, t in zip(vocab.kind, vocab.tmdb)]
    popular = []
    for s in all_titles.slices.values():
        popular += [number[i + s.start] for i in np.argsort(-count[s])[:20]]
    with open(work / "lists.jsonl", "w", encoding="utf-8") as out:
        out.write(json.dumps(dict(of=None, listed=popular)) + "\n")
        for i, row in enumerate(place):
            out.write(json.dumps(dict(of=number[i], listed=[number[j] for j in row])) + "\n")


def main():
    work = Path(sys.argv[1])
    people(work)
    all_titles = Titles(work)
    titles(work, all_titles)
    lists(work, all_titles)


if __name__ == "__main__":
    main()
