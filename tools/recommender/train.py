"""Train the recommender.

    python train.py WORK linear          the linear model
    python train.py WORK net 1           the network, from seed 1
    python train.py WORK net 1 --new     without a tenth of the titles, to
                                         measure how it does on new releases

evaluate.py then weighs them against each other and tests them.

`--everyone` trains on the people kept for testing too: the model to use, for
the number of steps the measured one was best at.
"""

import argparse
import sys
import time

import numpy as np
import pandas as pd
import scipy.linalg
import torch

import model
from model import GPU, Net, Sets, Titles

torch.backends.cuda.matmul.allow_tf32 = True
START = time.time()


def say(*words):
    print(*words, f"[{time.time() - START:.0f} s]", flush=True)


def held_out(titles):
    """One title in ten, to stand for the new releases."""
    return np.random.default_rng(11).random(titles.count) < 0.1


# The linear model


def dense(titles, person, item, rating, liked, people, width):
    """Scaled [watched | rating deviation] and liked matrices."""
    at = lambda x, t: torch.as_tensor(x.astype(t), device=GPU)
    person, item = at(person, np.int64), at(item, np.int64)
    rating, liked = at(rating, np.float32), at(liked, np.float32)
    rated = (rating > 0).float()
    total = torch.zeros(people, device=GPU).index_add_(0, person, rating)
    count = torch.zeros(people, device=GPU).index_add_(0, person, rated)
    usual = (total + 35) / (count + 5)
    dev = ((rating - usual[person]) / 2).clamp(-2, 2) * rated
    # People with long histories must not decide everything.
    scale = torch.bincount(person, minlength=people).clamp(min=1).float() ** -0.25
    watched, away, target = (torch.zeros(people, width, device=GPU) for _ in range(3))
    watched[person, item] = (dev > model.DISLIKED).float() * scale[person]
    away[person, item] = dev * scale[person]
    target[person, item] = liked * scale[person]
    return torch.cat([watched, away], 1), target


def products(batches, width):
    a = torch.zeros(2 * width, 2 * width, device=GPU)
    b = torch.zeros(2 * width, width, device=GPU)
    for z, y in batches:
        a.addmm_(z.T, z)
        b.addmm_(z.T, y)
    return a.cpu().numpy(), b.cpu().numpy()


def linear(titles, args):
    """EASE (a ridge regression of every title on all the others) with a
    second column per title for its rating. Neither of a title's own columns
    may speak for it, which the closed form of Lagrange multipliers gives."""
    work, m, nf = titles.work, titles.count, titles.films
    rows = pd.read_parquet(work / "trakt.parquet")
    rows = rows if args.everyone else rows[rows.split == 0]
    code = pd.factorize(rows.u)[0]
    with np.load(work / "letterboxd.npz") as z:
        ptr, film, rating = z["ptr"], z["i"], z["r"]
        people = np.arange(len(ptr) - 1) if args.everyone else np.sort(z["train"])

    def of_trakt():
        for a in range(0, code.max() + 1, 2000):
            s = (code >= a) & (code < a + 2000)
            part = rows[s]
            yield dense(titles, code[s] - a, part.i.values, part.r.values, part.like.values, 2000, m)

    def of_letterboxd():
        for a in range(0, len(people), 3000):
            some = people[a : a + 3000]
            at = np.concatenate([np.arange(ptr[u], ptr[u + 1]) for u in some])
            who = np.repeat(np.arange(len(some)), ptr[some + 1] - ptr[some])
            yield dense(titles, who, film[at], rating[at], rating[at] >= 7, len(some), nf)

    # Each matrix is up to 5 GB: those not in use wait on the disk.
    for name, x in zip(("box-a", "box-b"), products(of_letterboxd(), nf)):
        np.save(work / f"{name}.npy", x)
    say("Letterboxd products")
    a, b = products(of_trakt(), m)
    torch.cuda.empty_cache()
    say("Trakt products")

    def solve(a, b, ridge, columns):
        """Overwrites `a`."""
        a[np.diag_indices(len(a))] += ridge
        a, info = scipy.linalg.lapack.spotrf(a.T, lower=1, overwrite_a=1, clean=0)
        a, info = scipy.linalg.lapack.spotri(a, lower=1, overwrite_c=1)
        p = torch.as_tensor(a.T)
        size = len(p)
        for i in range(0, size, 4096):
            end = min(i + 4096, size)
            # Only one triangle was filled in: mirror it.
            block = torch.triu(p[i:end, i:end])
            p[i:end, i:end] = block + torch.triu(block, 1).T
            p[end:, i:end] = p[i:end, end:].T
        x = p @ torch.as_tensor(b[:, columns])
        j = torch.arange(m)[columns]
        k = torch.arange(len(j))
        one, both, two = p[j, j], p[j, m + j], p[m + j, m + j]
        u, v = x[j, k], x[m + j, k]
        det = one * two - both * both
        x -= p[:, columns] * ((two * u - both * v) / det)
        x -= p[:, slice(m + columns.start, m + columns.stop)] * ((one * v - both * u) / det)
        return x

    # Series are known only from Trakt; films from both.
    np.save(work / "a.npy", a)
    series = solve(a, b, 160.0, titles.slices["series"])
    say("series solved")
    a = np.load(work / "a.npy")
    box_a, box_b = (np.load(work / f"{name}.npy", mmap_mode="r") for name in ("box-a", "box-b"))
    a *= 3
    b *= 3
    for x in (0, 1):
        for y in (0, 1):
            a[x * m : x * m + nf, y * m : y * m + nf] += box_a[x * nf : (x + 1) * nf, y * nf : (y + 1) * nf]
        b[x * m : x * m + nf, :nf] += box_b[x * nf : (x + 1) * nf]
    del box_a, box_b
    films = solve(a, b, 1000.0, titles.slices["films"])
    say("films solved")
    for name in ("a", "box-a", "box-b"):
        (work / f"{name}.npy").unlink()
    save_sparse(work / f"linear{tag(args)}.pt", torch.cat([films, series], 1))


def save_sparse(path, x, keep=400):
    """The strongest `keep` influences on each title, in 8 bits."""
    level = x.abs().topk(keep, 0).values[-1]
    scale = x.abs().amax(0).clamp(min=1e-9) / 127
    x = torch.where(x.abs() >= level, (x / scale).round(), 0.0)
    source, target = x.nonzero(as_tuple=True)
    torch.save(
        dict(source=source.int(), target=target.int(), value=x[source, target].to(torch.int8), scale=scale),
        path,
    )


def load_linear(titles, args):
    z = torch.load(titles.work / f"linear{tag(args)}.pt")
    x = torch.zeros(2 * titles.count, titles.count, device=GPU)
    source, target = z["source"].long().to(GPU), z["target"].long().to(GPU)
    x[source, target] = z["value"].float().to(GPU) * z["scale"].to(GPU)[target]
    return x


# The network


class Histories:
    """Random histories cut in two: what is known, and what came after."""

    def __init__(self, titles, everyone, hidden):
        at = lambda x: torch.as_tensor(x, device=GPU)
        with np.load(titles.work / "letterboxd.npz") as z:
            self.box = [at(z["ptr"]), at(z["i"]), at(z["r"])]
            self.box_people = torch.arange(len(z["ptr"]) - 1, device=GPU) if everyone else at(z["train"])
        rows = pd.read_parquet(titles.work / "trakt.parquet")
        rows = rows if everyone else rows[rows.split == 0]
        rows = rows.sort_values(["u", "t", "i"])
        count = np.bincount(pd.factorize(rows.u)[0])
        self.at = at(np.concatenate([[0], np.cumsum(count)]))
        self.rows = {k: at(rows[k].values.astype(np.int64)) for k in ("i", "r", "like", "t")}
        self.people = at(np.where(count >= 6)[0])
        self.hidden = None if hidden is None else at(hidden)

    def pick(self, ptr, people, n, longest):
        u = people[torch.randint(len(people), (n,), device=GPU)]
        first, size = ptr[u], ptr[u + 1] - ptr[u]
        first = first + (torch.rand(n, device=GPU) * (size - longest).clamp(min=0)).long()
        return first, size.clamp(max=longest), torch.arange(longest, device=GPU)[None]

    def split(self, item, rating, liked, age, known, after):
        if self.hidden is not None:
            known, after = known & ~self.hidden[item], after & ~self.hidden[item]
        return dict(item=item, rating=rating, age=age, known=known, after=after & liked)

    def letterboxd(self, n, longest=400):
        first, size, place = self.pick(self.box[0], self.box_people, n, longest)
        order = torch.rand(n, longest, device=GPU).masked_fill(place >= size[:, None], 9).argsort(1)
        at = (first[:, None] + order).clamp(max=len(self.box[1]) - 1)
        # Four in ten are short, as a new viewer's is.
        some = torch.rand(n, device=GPU)
        short = torch.exp(some * 4.6)
        cut = torch.where(torch.rand(n, device=GPU) < 0.4, short, size * (0.3 + 0.6 * some)).long()
        cut = torch.minimum(cut.clamp(min=1), (size * 0.9).long().clamp(min=1))[:, None]
        item, rating = self.box[1][at].long(), self.box[2][at].long()
        age = torch.full(item.shape, -1.0, device=GPU)
        return self.split(item, rating, rating >= 8, age, place < cut, (place >= cut) & (place < size[:, None]))

    def trakt(self, n, longest=400):
        first, size, place = self.pick(self.at, self.people, n, longest)
        in_time = torch.rand(n, 1, device=GPU) < 0.6
        order = torch.where(in_time, place / longest, torch.rand(n, longest, device=GPU))
        order = order.masked_fill(place >= size[:, None], 9).argsort(1)
        at = (first[:, None] + order).clamp(max=len(self.rows["i"]) - 1)
        some = torch.rand(n, 1, device=GPU)
        cut = (size[:, None] * torch.where(in_time, 0.4 + 0.5 * some, 0.85 * some)).long().clamp(min=1)
        item, rating, liked, t = (self.rows[k][at] for k in ("i", "r", "like", "t"))
        known = place < cut
        now = (t * known).max(1, keepdim=True).values
        age = torch.where((t > 0) & in_time, (now - t).float() / 86_400, -1.0)
        return self.split(item, rating, liked > 0, age, known, (place >= cut) & (place < size[:, None]))


def loss(titles, net, batch, kinds, hidden, drop):
    score = net(model.channels(titles, batch["item"], batch["rating"], batch["age"], batch["known"]), drop)
    score = score.float()
    score = score.scatter(1, torch.where(batch["known"], batch["item"], batch["item"][:, :1]), -1e4)
    if hidden is not None:
        score = score.masked_fill(hidden, -1e4)
    total = 0
    for kind in kinds:
        s = titles.slices[kind]
        weight = (batch["after"] & (batch["item"] >= s.start) & (batch["item"] < s.stop)).float()
        chance = torch.log_softmax(score[:, s], 1)
        chance = chance.gather(1, (batch["item"] - s.start).clamp(0, s.stop - s.start - 1))
        count = weight.sum(1)
        each = (chance * weight).sum(1) / count.clamp(min=1)
        total = total - each.sum() / (count > 0).sum().clamp(min=1)
    return total


@torch.no_grad()
def scores(titles, net, data):
    net.eval()
    read, out, bias = net.tables()
    f = lambda channel: model.by_kind(titles, net.person(read, channel) @ out.T + bias)
    with torch.autocast(GPU, torch.bfloat16):
        return model.in_parts((titles, data), f)


def goal(results):
    return float(np.mean([np.nanmean(v) for r in results.values() for k, v in r.items() if "beyond" in k]))


def tag(args):
    return ("-new" if args.new else "") + ("-everyone" if args.everyone else "")


def network(titles, args):
    seed = args.seeds[0]
    torch.manual_seed(seed)
    hidden = held_out(titles) if args.new else None
    hide = None if hidden is None else torch.as_tensor(hidden, device=GPU)
    data = Histories(titles, args.everyone, hidden)
    net, mean = Net(titles).to(GPU), Net(titles).to(GPU)
    mean.load_state_dict(net.state_dict())
    optimizer = torch.optim.AdamW(net.parameters(), lr=1e-3, weight_decay=args.decay, betas=(0.9, 0.98))
    # The rate falls over far more steps than are taken: it is stopped where
    # the validation people are served best.
    rate = lambda i: min((i + 1) / 100, 0.02 + 0.49 * (1 + np.cos(np.pi * min(1, i / 2600))))
    schedule = torch.optim.lr_scheduler.LambdaLR(optimizer, rate)
    validation = {} if args.everyone else Sets(titles, hidden).all("val")
    best = (0, 0)
    say(f"{sum(p.numel() for p in net.parameters()) / 1e6:.0f} M numbers")
    path = titles.work / f"net{seed}{tag(args)}.pt"
    for step in range(1, args.steps + 1):
        net.train()
        with torch.autocast(GPU, torch.bfloat16):
            total = loss(titles, net, data.letterboxd(512), ["films"], hide, args.drop)
            total = total + 0.7 * loss(titles, net, data.trakt(192), model.KINDS, hide, args.drop)
        optimizer.zero_grad(set_to_none=True)
        total.backward()
        torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
        optimizer.step()
        schedule.step()
        with torch.no_grad():
            pairs = list(mean.parameters()), list(net.parameters())
            torch._foreach_lerp_(*pairs, 1 - min(0.997, step / (step + 9)))
        if args.everyone or step % 150 or step < 450:
            continue
        results = {k: model.measure(titles, scores(titles, mean, d), d, k) for k, d in validation.items()}
        value = goal(results)
        say(f"step {step} loss {total.item():.3f} value {value:.4f} |", model.line(results["trakt"]))
        if value > best[0]:
            best = (value, step)
            torch.save(mean.state_dict(), path)
    if args.everyone:
        torch.save(mean.state_dict(), path)
    say("saved", path.name, best)


def load_net(titles, args, seed):
    net = Net(titles).to(GPU)
    net.load_state_dict(torch.load(titles.work / f"net{seed}{tag(args)}.pt"))
    return net.eval()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("work")
    p.add_argument("what", choices=["linear", "net"])
    p.add_argument("seeds", nargs="*", type=int)
    p.add_argument("--new", action="store_true")
    p.add_argument("--everyone", action="store_true")
    p.add_argument("--steps", type=int, default=1500)
    p.add_argument("--drop", type=float, default=0.15)
    p.add_argument("--decay", type=float, default=0.02)
    args = p.parse_args()
    titles = Titles(args.work)
    {"linear": linear, "net": network}[args.what](titles, args)


if __name__ == "__main__":
    sys.exit(main())
