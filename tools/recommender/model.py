"""The recommender: histories as numbers, the two models and their blend.

A history is, for each title, whether it was watched, how far its rating is
from the person's usual one, and how recently it was watched. Every model
here reads the whole history at once and scores every title from it.
"""

import json
import math
from pathlib import Path

import numpy as np
import pandas as pd
import torch
from torch import nn
from torch.nn import functional as F

GPU = "cuda"
KINDS = ("films", "series")
# A title rated this far below a person's usual counts only against others
# like it, never as something they watched and so may want more of.
DISLIKED = -0.75
# Watching fades from the "lately" channel by a third in about 50 days.
LATELY_DAYS = 120.0
WIDTH = 512


class Titles:
    """The vocabulary, with the content features of every title."""

    def __init__(self, work):
        self.work = Path(work)
        self.vocab = pd.read_parquet(self.work / "vocab.parquet")
        self.films = int((self.vocab.kind == "m").sum())
        self.count = len(self.vocab)
        self.slices = {"films": slice(0, self.films), "series": slice(self.films, self.count)}
        with np.load(self.work / "content.npz") as z:
            self.story, self.intro = z["story"], z["intro"]
            self.at, self.feature, self.group = z["at"], z["feature"], z["group"]
        self.names = json.loads((self.work / "features.json").read_text(encoding="utf-8"))


def deviation(rating, mask):
    """How far each rating is from the person's usual, in steps of 2 of 10,
    between -2 and 2. Someone with few ratings is taken to usually give 7."""
    rated = (rating > 0) & mask
    usual = ((rating * rated).sum(1) + 35) / (rated.sum(1) + 5)
    return ((rating - usual[:, None]) / 2).clamp(-2, 2) * rated


def channels(titles, item, rating, age, mask):
    """[people x titles] of watched, rating deviation and lately."""
    shape = (len(item), titles.count)
    dev = deviation(rating.float(), mask)
    kept = (mask & (dev > DISLIKED)).float()
    lately = torch.where(age >= 0, torch.exp(-age.clamp(min=0) / LATELY_DAYS), 0.0) * kept
    empty = lambda: torch.zeros(shape, device=item.device)
    return (
        empty().scatter_add_(1, item, kept).clamp(max=1),
        empty().scatter_add_(1, item, dev.float()),
        empty().scatter_add_(1, item, lately.float()),
    )


class Net(nn.Module):
    """An autoencoder: the history in, a score for every title out.

    Each title is the sum of what its content says and what only its
    audience shows. The second part is left out at random while training, so
    the first learns to stand alone, as it must for a new release. That is
    the idea of "Let It Go? Not Quite" (arXiv 2507.19473).
    """

    def __init__(self, titles, hidden=1024, width=WIDTH):
        super().__init__()
        m, f, words = titles.count, len(titles.names), titles.story.shape[1]
        self.free_in = nn.Parameter(torch.randn(3, m, width) * 0.02)
        self.free_out = nn.Parameter(torch.randn(m, width) * 0.02)
        self.story_in = nn.Parameter(torch.randn(words, width) * 0.02)
        self.story_out = nn.Parameter(torch.randn(words, width) * 0.02)
        self.feature_in = nn.Parameter(torch.randn(f, width) * 0.02)
        self.feature_out = nn.Parameter(torch.randn(f, width) * 0.02)
        # How the rating and lately channels turn a title's content.
        self.turn = nn.Parameter(torch.zeros(2, width, width))
        self.up = nn.Linear(width + 1, hidden)
        self.blocks = nn.ModuleList(
            nn.Sequential(
                nn.RMSNorm(hidden),
                nn.Linear(hidden, 2 * hidden),
                nn.SiLU(),
                nn.Dropout(0.2),
                nn.Linear(2 * hidden, hidden),
            )
            for _ in range(2)
        )
        self.norm = nn.RMSNorm(hidden)
        self.down = nn.Linear(hidden, width)
        self.bias = nn.Parameter(torch.zeros(m))
        self.bias_content = nn.Linear(width, 1, bias=False)
        self.bias_kind = nn.Parameter(torch.zeros(2))
        story = torch.as_tensor(titles.story)
        self.register_buffer("story", story, persistent=False)
        self.register_buffer("intro", torch.as_tensor(titles.intro), persistent=False)
        rows = np.repeat(np.arange(m), np.diff(titles.at))
        self.register_buffer("row", torch.as_tensor(rows), persistent=False)
        self.register_buffer("col", torch.as_tensor(titles.feature.astype(np.int64)), persistent=False)
        self.register_buffer("group", torch.as_tensor(titles.group.astype(np.int64)), persistent=False)
        self.films = titles.films

    def content(self, which, drop=False):
        """What each title's content alone says, [titles x WIDTH]."""
        story, table = (
            (self.story_in, self.feature_in) if which == "in" else (self.story_out, self.feature_out)
        )
        m = len(self.story)
        words = self.story
        weight = torch.ones(len(self.row), device=words.device)
        if drop:
            # The app will describe a title in a few lines, not by its plot:
            # half the time an article's introduction stands in for them.
            words = torch.where(torch.rand(m, 1, device=words.device) < 0.5, words, self.intro)
            words = words * (torch.rand(m, 1, device=words.device) > 0.1)
            weight = weight * (torch.rand(len(self.row), device=words.device) > 0.15)
        # Six cast names must not outweigh one genre: each group of features
        # shares one vote's worth, by the root of its size.
        slot = self.row * 6 + self.group[self.col]
        size = torch.zeros(m * 6, device=words.device).index_add_(0, slot, weight)
        weight = weight / size[slot].clamp(min=1).sqrt()
        with torch.autocast(words.device.type, enabled=False):
            told = table[self.col] * weight[:, None]
            return (words @ story).index_add(0, self.row, told)

    def tables(self, drop=0.0):
        """Every title as it is read (three channels) and as it is scored."""
        told = self.content("in", drop > 0)
        read = torch.stack([told, told @ self.turn[0], told @ self.turn[1]])
        out = self.content("out", drop > 0)
        first = torch.arange(len(out), device=out.device) < self.films
        bias = self.bias_content(out)[:, 0] + torch.where(first, self.bias_kind[0], self.bias_kind[1])
        kept = 1.0
        if drop:
            kept = (torch.rand(len(out), 1, device=out.device) > drop).float()
        return read + self.free_in * kept, out + self.free_out * kept, bias + self.bias * (
            kept[:, 0] if drop else 1.0
        )

    def person(self, read, channel):
        """One history as a point among the titles, [people x WIDTH]."""
        size = sum(c.ne(0).float() for c in channel[:2]).clamp(max=1).sum(1, keepdim=True).clamp(min=1)
        x = sum(c @ t for c, t in zip(channel, read)) / size.sqrt()
        x = F.dropout(x, 0.3, self.training)
        h = self.up(torch.cat([x, size.log() / 5], 1))
        for block in self.blocks:
            h = h + block(h)
        return self.down(self.norm(h))

    def forward(self, channel, drop=0.0):
        read, out, bias = self.tables(drop)
        return self.person(read, channel) @ out.T + bias


def by_kind(titles, score):
    """Log-probabilities among the films, and among the series."""
    return torch.cat([torch.log_softmax(score[:, s].float(), 1) for s in titles.slices.values()], 1)


def standard(titles, score):
    parts = []
    for s in titles.slices.values():
        v = score[:, s]
        parts.append((v - v.mean(1, keepdim=True)) / v.std(1, keepdim=True).clamp(min=1e-4))
    return torch.cat(parts, 1)


def linear_weight(weights, size):
    """The say of the linear model: it grows with the length of the history."""
    scale, power = weights
    return scale * (size.clamp(min=1).log() / math.log(256)).clamp(max=1) ** power


class Sets:
    """Histories kept out of training, with what each person went on to like."""

    LONGEST = 1024

    def __init__(self, titles, hidden=None):
        self.titles, self.hidden = titles, hidden
        self.box = None

    def pad(self, rows, liked, disliked):
        size = max(len(r[0]) for r in rows)
        item = torch.zeros(len(rows), size, dtype=torch.long)
        rating, age = torch.zeros(len(rows), size), torch.full((len(rows), size), -1.0)
        mask, few = torch.zeros(len(rows), size, dtype=torch.bool), torch.zeros(len(rows), size)
        for b, (i, r, a, e) in enumerate(rows):
            n = len(i)
            item[b, :n] = torch.as_tensor(np.asarray(i).astype(np.int64))
            rating[b, :n] = torch.as_tensor(np.asarray(r).astype(np.float32))
            age[b, :n] = torch.as_tensor(np.asarray(a).astype(np.float32))
            few[b, :n] = torch.as_tensor(np.asarray(e).astype(np.float32))
            mask[b, :n] = True
        return dict(item=item, rating=rating, age=age, mask=mask, episodes=few, liked=liked, disliked=disliked)

    def known(self, items):
        return np.ones(len(items), bool) if self.hidden is None else ~self.hidden[items]

    def trakt(self, split):
        rows = pd.read_parquet(self.titles.work / "trakt.parquet")
        rows, liked, disliked = rows[rows.split == split], [], []
        histories = []
        for _, person in rows.groupby("u"):
            seen, after = person[~person.target], person[person.target]
            seen = seen[self.known(seen.i.values)].tail(self.LONGEST)
            if len(seen) == 0:
                continue
            now = seen["last"].max()
            age = np.where(seen["last"] > 0, (now - seen["last"].values) / 86_400, -1)
            histories.append((seen.i.values, seen.r.values, age, seen.episodes.values))
            liked.append(after.i.values[after.like.values])
            disliked.append(after.i.values[(after.r.values > 0) & (after.r.values <= 5)])
        return self.pad(histories, liked, disliked)

    def letterboxd(self, which, most, people):
        if self.box is None:
            with np.load(self.titles.work / "letterboxd.npz") as z:
                self.box = {k: z[k] for k in z.files}
        box, histories, liked, disliked = self.box, [], [], []
        for u in box[which]:
            a, b = box["ptr"][u], box["ptr"][u + 1]
            if b - a < 125:
                continue
            mixed = np.random.default_rng(int(u)).permutation(b - a)
            cut = int((b - a) * 0.8)
            film, rating = box["i"][a:b], box["r"][a:b]
            seen = mixed[:cut]
            seen = seen[self.known(film[seen])][: most or 256]
            after = mixed[cut:]
            histories.append((film[seen], rating[seen], np.full(len(seen), -1.0), np.ones(len(seen))))
            liked.append(film[after][rating[after] >= 8])
            disliked.append(film[after][rating[after] <= 5])
            if len(histories) == people:
                break
        return self.pad(histories, liked, disliked)

    def all(self, split):
        test = split == "test"
        sets = {"trakt": self.trakt(2 if test else 1)}
        for most in (3, 10, 30, 100, 0) if test else (10, 0):
            sets[f"letterboxd {most or 'long'}"] = self.letterboxd(split, most, 2000 if test else 600)
        return sets


def in_parts(people, f, size=250):
    """`f` of the history channels of `people`, some at a time on the GPU."""
    titles, data = people
    out = []
    for a in range(0, len(data["item"]), size):
        part = [data[k][a : a + size].to(GPU) for k in ("item", "rating", "age", "mask")]
        out.append(f(channels(titles, *part)).float())
    return torch.cat(out)


DISCOUNT = 1 / np.log2(np.arange(2, 22))
HITS = {"films": 200, "series": 50}


def measure(titles, score, data, name, among=None):
    """Each person's result: NDCG@20 of what they went on to like, with and
    without the most watched titles, and how often something they liked
    scores above something they disliked. `among` limits the choice."""
    score = score.clone()
    raw = score.cpu().numpy() if len(score) else None
    seen = torch.zeros(len(score), titles.count + 1, dtype=torch.bool)
    seen.scatter_(1, torch.where(data["mask"], data["item"], titles.count), True)
    score[seen[:, :-1].to(score.device)] = -1e9
    if among is not None:
        score[:, ~torch.as_tensor(among, device=score.device)] = -1e9
    result = {}
    for kind, s in titles.slices.items():
        if kind == "series" and name != "trakt":
            continue
        for cut in (0, HITS[kind]) if among is None else (0,):
            part = score[:, s].clone()
            part[:, :cut] = -1e9
            top = part.topk(20, 1).indices.cpu().numpy() + s.start
            values = np.full(len(score), np.nan)
            for j, liked in enumerate(data["liked"]):
                liked = liked[(liked >= s.start + cut) & (liked < s.stop)]
                if among is not None:
                    liked = liked[among[liked]]
                if len(liked):
                    hit = np.isin(top[j], liked)
                    values[j] = (hit * DISCOUNT).sum() / DISCOUNT[: len(liked)].sum()
            result[kind + (" beyond hits" if cut else "")] = values
    values = np.full(len(score), np.nan)
    for j, (liked, disliked) in enumerate(zip(data["liked"], data["disliked"])):
        if among is not None:
            liked, disliked = liked[among[liked]], disliked[among[disliked]]
        if len(liked) and len(disliked):
            a, b = raw[j, liked][:, None], raw[j, disliked][None]
            values[j] = ((a > b) + 0.5 * (a == b)).mean()
    result["liked over disliked"] = values
    return result


def line(result):
    return "  ".join(f"{k} {np.nanmean(v):.4f}" for k, v in result.items())
