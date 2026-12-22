"""Write the small made-up model the app's tests use.

    python fixture.py ../../crates/recommend/tests/tiny

It is random numbers for sixty invented titles, packed by export.py and
scored by model.py. The tests hold the app to the same scores, so the two
implementations cannot drift apart. Run it again after changing either.
"""

import json
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pandas as pd
import torch
from safetensors.numpy import save_file

import export
import model

FILMS, SERIES, WIDTH, WORDS = 40, 20, 24, 16
PARTS = "a man woman city space ship detective murder love war robot school ##s ##ing , . the of in".split()
GENRES = ["crime", "drama", "comedy", "science fiction", "fantasy", "action", "adventure"]


def invented(rng):
    names = [f"genre:{g}" for g in GENRES]
    names += ["kind:m", "kind:s", "era:2010", "era:2015", "era:2020", "era:unknown", "language:en", "language:tr"]
    names += [f"made:maker{i}" for i in range(6)] + [f"cast:player{i}" for i in range(12)]
    order = ["genre", "kind", "era", "language", "made", "cast"]
    rows = []
    for i in range(FILMS + SERIES):
        year = 2010 + int(rng.integers(0, 17))
        row = [f"genre:{g}" for g in rng.choice(GENRES, 2, replace=False)]
        row += ["kind:m" if i < FILMS else "kind:s", f"era:{min(year // 5 * 5, 2020)}", "language:en"]
        row += [f"made:maker{rng.integers(6)}"]
        row += [f"cast:player{n}" for n in rng.choice(12, 4, replace=False)]
        rows.append((year, [names.index(n) for n in row]))
    story = rng.normal(size=(FILMS + SERIES, WORDS)).astype(np.float32)
    story /= np.linalg.norm(story, axis=1, keepdims=True)
    films = np.arange(FILMS + SERIES) < FILMS
    vocab = pd.DataFrame(
        dict(
            kind=np.where(films, "m", "s"),
            tmdb=np.where(films, 100, 500) + np.arange(FILMS + SERIES),
            imdb=[f"tt{7000 + i:07}" if i % 3 else None for i in range(FILMS + SERIES)],
            title=[f"Film {i}" if i < FILMS else f"Série {i}" for i in range(FILMS + SERIES)],
            year=[year for year, _ in rows],
            people=np.linspace(1000, 10, FILMS + SERIES),
        )
    )
    return SimpleNamespace(
        vocab=vocab,
        films=FILMS,
        count=FILMS + SERIES,
        slices={"films": slice(0, FILMS), "series": slice(FILMS, FILMS + SERIES)},
        story=story,
        brief=story,
        at=np.concatenate([[0], np.cumsum([len(r) for _, r in rows])]),
        feature=np.concatenate([r for _, r in rows]),
        group=np.array([order.index(n.split(":")[0]) for n in names]),
        names=names,
    )


def rounded(x):
    """A table as the app has it, after its 8 bits."""
    value, scale = export.eight(x)
    return torch.as_tensor(value * scale[:, None])


def described(titles, vectors, told):
    """A title no model knows, as one more row of content."""
    places = {part: i for i, part in enumerate(PARTS)}
    mean = vectors[[places[w] for w in told["words"]]].sum(0)
    return SimpleNamespace(
        story=(mean / np.linalg.norm(mean))[None],
        feature=np.array([titles.names.index(n) for n in told["features"]]),
    )


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    rng = np.random.default_rng(5)
    torch.manual_seed(5)
    titles = invented(rng)
    nets = [model.Net(titles, hidden=32, width=WIDTH).eval() for _ in range(2)]
    with torch.no_grad():
        for net in nets:
            for p in net.parameters():
                p += torch.randn_like(p) * 0.15
    vectors = rng.normal(size=(len(PARTS), WORDS)).astype(np.float32)
    influence = torch.randn(2 * titles.count, titles.count) * (torch.rand(2 * titles.count, titles.count) < 0.3)
    scale = influence.abs().amax(0) / 127
    influence = (influence / scale).round()
    source, target = influence.nonzero(as_tuple=True)
    linear = dict(source=source, target=target, value=influence[source, target], scale=scale)
    weights = dict(films=[0.4, 1], series=[0.8, 0])
    tensors, facts = export.pack(titles, nets, linear, weights, PARTS, vectors, "2026-01-02")
    save_file(tensors, folder / "model.safetensors", facts)

    # The app's numbers are the rounded ones: so must these be.
    vectors = rounded(vectors).numpy()
    tables = []
    with torch.no_grad():
        for net in nets:
            read, out, bias = net.tables()
            tables.append((torch.stack([rounded(t) for t in read]), rounded(out), bias))
            for name, p in net.named_parameters():
                if name == "turn":
                    p.copy_(torch.stack([rounded(t) for t in p]))
                elif p.dim() == 2 and "bias" not in name:
                    p.copy_(rounded(p))

    told = {
        "overview": "Robots of the city, in love.",
        "words": ["robot", "##s", "of", "the", "city", ",", "in", "love", "."],
        "genres": ["Sci-Fi & Fantasy", "Drama"],
        "makers": ["Maker 2", "Nobody Known"],
        "cast": ["Player 1", "PLAYER 7", "Somebody Else"],
        "language": "tr",
        "year": 2023,
        "features": ["genre:science fiction", "genre:fantasy", "genre:drama", "kind:s", "era:2020",
                     "language:tr", "made:maker2", "cast:player1", "cast:player7"],
    }  # fmt: skip
    one = described(titles, vectors, told)
    group = titles.group[one.feature]
    share = torch.as_tensor(1 / np.sqrt(np.bincount(group, minlength=6)[group]), dtype=torch.float32)
    tell = lambda net, way: (
        torch.as_tensor(one.story, dtype=torch.float32) @ getattr(net, f"story_{way}")
        + share @ getattr(net, f"feature_{way}")[one.feature]
    )[0]

    cases = [
        dict(items=[3, 8, 41, 55], ratings=[9, 0, 3, 0], ages=[2, -1, 30, 400], unknown=None),
        dict(items=[0], ratings=[0], ages=[-1], unknown=None),
        dict(items=[12, 44, 45], ratings=[10, 10, 0], ages=[1, 1, 1], unknown=dict(rating=9, age=10)),
    ]
    for case in cases:
        size = len(case["items"])
        item = torch.tensor([case["items"]])
        rating = torch.tensor([case["ratings"]]).float()
        age = torch.tensor([case["ages"]]).float()
        mask = torch.ones(1, size, dtype=torch.bool)
        # The unknown title takes part as an extra column.
        extra = case["unknown"]
        wide = SimpleNamespace(count=titles.count + 1, slices=titles.slices)
        if extra:
            item = torch.cat([item, torch.tensor([[titles.count]])], 1)
            rating = torch.cat([rating, torch.tensor([[float(extra["rating"])]])], 1)
            age = torch.cat([age, torch.tensor([[float(extra["age"])]])], 1)
            mask = torch.ones(1, size + 1, dtype=torch.bool)
        channel = model.channels(wide, item, rating, age, mask)
        neural, fresh = 0, 0
        with torch.no_grad():
            for net, (read, out, bias) in zip(nets, tables):
                in_ = tell(net, "in")
                row = torch.stack([in_, in_ @ net.turn[0], in_ @ net.turn[1]])[:, None]
                point = net.person(torch.cat([read, row], 1), channel)
                neural = neural + model.by_kind(titles, point @ out.T + bias) / len(nets)
                out_ = tell(net, "out")
                fresh += float((point[0] + net.bias_content.weight[0]) @ out_ + net.bias_kind[1]) / len(nets)
            known = torch.cat([c[:, : titles.count] for c in channel[:2]], 1)
            line = model.standard(titles, known @ (influence * scale))
            total = neural.clone()
            for kind, s in titles.slices.items():
                total[:, s] += model.linear_weight(weights[kind], torch.tensor([[float(size)]])) * line[:, s]
        case["scores"] = [round(float(v), 5) for v in total[0]]
        case["new"] = round(fresh, 5)
    del told["words"], told["features"]
    (folder / "scores.json").write_text(json.dumps(dict(told=told, cases=cases), indent=1), encoding="utf-8")
    print(folder, (folder / "model.safetensors").stat().st_size)


if __name__ == "__main__":
    main()
