"""What the model is measured against: suggestions made without one.

    python baselines.py WORK

Torflix can only ask TMDB which 20 titles go with one title. TMDB's own lists
are not in the training data, so the 20 titles most often watched by the same
people stand in for them, which flatters these numbers.

"six titles" is what Torflix did before it had a model: the six latest or
best liked titles speak, each for its own list. "whole history" is what it
does now without a model file (crates/core/src/policy/suggest.rs).
"""

import sys

import numpy as np
import pandas as pd
import torch

import model
from model import GPU, Sets, Titles

LISTED = 20


def lists(titles):
    """The 20 titles of the same kind that go best with each title."""
    m, nf = titles.count, titles.films
    rows = pd.read_parquet(titles.work / "trakt.parquet")
    rows = rows[rows.split == 0]
    code = pd.factorize(rows.u)[0]
    both = torch.zeros(m, m, device=GPU)
    seen = torch.zeros(code.max() + 1, m, device=GPU)
    seen[torch.as_tensor(code, device=GPU), torch.as_tensor(rows.i.to_numpy(copy=True), device=GPU)] = 1
    both.addmm_(seen.T, seen)
    del seen
    with np.load(titles.work / "letterboxd.npz") as z:
        ptr, film, people = z["ptr"], z["i"], np.sort(z["train"])
    # A fifth of Letterboxd's people are plenty for lists of 20.
    people = people[::5]
    for a in range(0, len(people), 4000):
        some = people[a : a + 4000]
        at = np.concatenate([np.arange(ptr[u], ptr[u + 1]) for u in some])
        who = np.repeat(np.arange(len(some)), ptr[some + 1] - ptr[some])
        seen = torch.zeros(len(some), nf, device=GPU)
        seen[torch.as_tensor(who, device=GPU), torch.as_tensor(film[at].astype(np.int64), device=GPU)] = 1
        both[:nf, :nf].addmm_(seen.T, seen)
    count = both.diagonal().clone()
    alike = both / ((count[:, None] * count[None]).sqrt() + 20)
    alike.fill_diagonal_(-1)
    place = torch.zeros(m, LISTED, dtype=torch.long, device=GPU)
    for s in titles.slices.values():
        place[s] = alike[s, s].topk(LISTED, 1).indices + s.start
    return place, count


def spoken(titles, place):
    """[titles x titles]: how much each title says for those on its list."""
    says = torch.zeros(titles.count, titles.count, device=GPU)
    worth = 1 / (1 + torch.arange(LISTED, device=GPU) / 5)
    return says.scatter_(1, place, worth.expand(titles.count, -1))


def six_titles(titles, data, says, popular):
    out = torch.zeros(len(data["item"]), titles.count, device=GPU)
    for u in range(len(out)):
        known = data["mask"][u]
        item, rating, age = (data[k][u][known] for k in ("item", "rating", "age"))
        loved = [j for j in reversed(range(len(item))) if rating[j] >= 9]
        seeds = loved + [j for j in reversed(range(len(item))) if rating[j] < 9]
        for j in seeds[:6]:
            weight = 1.5 if rating[j] >= 9 else 1.0
            out[u] += weight * max(0.5 ** (max(float(age[j]), 0) / 60), 0.2) * says[item[j]]
    return out + 0.3 * popular


def whole_history(titles, data, says, popular):
    def score(channel):
        watched, away, lately = channel
        # A usual rating speaks once, one two points higher twice as much,
        # and one two points lower not at all or against. What was watched
        # lately speaks up to three times as much.
        return ((watched + away) * (1 + 2 * lately)) @ says

    return model.in_parts((titles, data), score) + 0.3 * popular


def main():
    titles = Titles(sys.argv[1])
    place, count = lists(titles)
    popular = torch.zeros(titles.count, device=GPU)
    for s in titles.slices.values():
        top = count[s].topk(20).indices + s.start
        popular[top] = 1 / (1 + torch.arange(20, device=GPU) / 10)
    # Equal scores go to the better known title.
    popular += 1e-4 * count / count.max()
    says = spoken(titles, place)
    for name, data in Sets(titles).all("test").items():
        print(name)
        results = {
            "six titles": model.measure(titles, six_titles(titles, data, says, popular), data, name),
            "whole history": model.measure(titles, whole_history(titles, data, says, popular), data, name),
        }
        for what, result in results.items():
            print(f"  {what:14}", model.line(result), flush=True)


if __name__ == "__main__":
    main()
