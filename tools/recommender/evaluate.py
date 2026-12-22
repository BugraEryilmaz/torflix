"""Weigh the models against each other, and test them on people kept out.

    python evaluate.py WORK blend 1 2 3  how much each says, then the test
    python evaluate.py WORK new 1        titles kept out of training, as new
                                         releases would be

The first writes blend.json, which export.py puts in the model file.
"""

import argparse
import json
import time
from types import SimpleNamespace

import numpy as np
import torch

import model
import train
from model import GPU, Sets, Titles


def linear_scores(titles, x, data):
    return model.in_parts((titles, data), lambda c: torch.cat(c[:2], 1) @ x)


def parts(titles, nets, x, data):
    """What the networks say together, what the linear model says, and how
    long each history is."""
    neural = sum(train.scores(titles, net, data) for net in nets) / len(nets)
    return neural, model.standard(titles, linear_scores(titles, x, data)), data["mask"].sum(1)


def blended(titles, part, weights):
    neural, linear, size = part
    size = size.float().to(neural.device)[:, None]
    out = neural.clone()
    for kind, s in titles.slices.items():
        out[:, s] += model.linear_weight(weights[kind], size) * linear[:, s]
    return out


def stands_out(a, b, seed=0):
    """The mean difference between two results and its 95% range, over the
    same people drawn again and again."""
    both = ~np.isnan(a) & ~np.isnan(b)
    gap = (a - b)[both]
    draws = np.random.default_rng(seed).integers(0, len(gap), (2000, len(gap)))
    return gap.mean(), *np.percentile(gap[draws].mean(1), [2.5, 97.5])


def blend(titles, args):
    options = SimpleNamespace(new=False, everyone=False)
    nets = [train.load_net(titles, options, seed) for seed in args.seeds]
    x = train.load_linear(titles, options)
    sets = Sets(titles)
    saved = {k: (parts(titles, nets, x, d), d) for k, d in sets.all("val").items()}
    tried = [(0.0, 0)] + [(c, p) for c in (0.1, 0.2, 0.4, 0.8, 1.6) for p in (0, 1, 3, 6)]
    value = {"films": [], "series": []}
    for w in tried:
        weights = dict.fromkeys(value, w)
        results = {
            k: model.measure(titles, blended(titles, part, weights), d, k)
            for k, (part, d) in saved.items()
        }
        for kind in value:
            each = [np.nanmean(r[q]) for r in results.values() for q in r if q.startswith(kind)]
            value[kind].append(np.mean(each))
    weights = {kind: tried[int(np.argmax(v))] for kind, v in value.items()}
    (titles.work / "blend.json").write_text(json.dumps(dict(seeds=args.seeds, weights=weights)))
    print("the linear model's say:", weights, flush=True)
    for name, data in sets.all("test").items():
        part = parts(titles, nets, x, data)
        print(name, flush=True)
        alone = dict.fromkeys(titles.slices, (0.0, 0))
        both = model.measure(titles, blended(titles, part, weights), data, name)
        print("  networks", model.line(model.measure(titles, blended(titles, part, alone), data, name)))
        print("  linear  ", model.line(model.measure(titles, part[1], data, name)))
        print("  together", model.line(both), flush=True)
        np.savez(titles.work / f"result-{name.replace(' ', '-')}.npz", **both)


def new(titles, args):
    """How well titles that nobody was seen watching are placed among each
    other, from what they are alone."""
    hidden = train.held_out(titles)
    # The app has a sentence or two about a new title, not its whole plot.
    titles.story[hidden] = titles.brief[hidden]
    net = train.load_net(titles, SimpleNamespace(new=True, everyone=False), args.seeds[0])
    with torch.no_grad():
        read, _, _ = net.tables()
        told = net.content("out")
        first = torch.arange(titles.count, device=GPU) < titles.films
        prior = net.bias_content(told)[:, 0] + torch.where(first, *net.bias_kind)
    sets = Sets(titles, hidden)
    vocab = titles.vocab
    genre = np.zeros((titles.count, len(titles.names)), np.float32)
    rows = np.repeat(np.arange(titles.count), np.diff(titles.at))
    genre[rows, titles.feature] = 1
    genre = genre[:, [n.startswith("genre:") for n in titles.names]]
    genre /= np.linalg.norm(genre, axis=1, keepdims=True).clip(1e-6)
    story = titles.story
    for name, data in (("trakt", sets.trakt(2)), ("letterboxd long", sets.letterboxd("test", 0, 2000))):
        channel = lambda c: c[0] + c[1]
        compare = {
            "by chance": lambda c: torch.rand_like(c[0]),
            "same genres": lambda c: channel(c) @ torch.as_tensor(genre @ genre.T, device=GPU),
            "like story": lambda c: channel(c) @ torch.as_tensor(story @ story.T, device=GPU),
            "how many watched it (not known of a new title)": lambda c: torch.as_tensor(
                vocab.people.to_numpy(np.float32), device=GPU
            ).expand(len(c[0]), -1),
            "the network, from what it is": lambda c: net.person(read, c) @ told.T + prior,
        }
        print(name, f"{hidden[: titles.films].sum()} films, {hidden[titles.films :].sum()} series")
        for what, f in compare.items():
            with torch.no_grad():
                score = model.in_parts((titles, data), f)
                # Equal scores must not fall back on the order of the
                # vocabulary, which is the most watched first.
                score += torch.rand_like(score) * 1e-5
            print(f"  {what:48}", model.line(model.measure(titles, score, data, name, hidden)), flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("work")
    p.add_argument("what", choices=["blend", "new"])
    p.add_argument("seeds", nargs="+", type=int)
    args = p.parse_args()
    start = time.time()
    {"blend": blend, "new": new}[args.what](Titles(args.work), args)
    print(f"{time.time() - start:.0f} s")


if __name__ == "__main__":
    main()
