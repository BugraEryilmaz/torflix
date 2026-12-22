"""Write the model file that Torflix reads.

    python export.py WORK FILE [--measured]

It holds the models trained on everyone (`train.py … --everyone`) with the
weights `evaluate.py … blend` chose; `--measured` takes the ones the tests
were made with instead. Every table is in 8 bits with a scale for each row.
crates/recommend/src/model.rs reads it: change both together.
"""

import argparse
import datetime
import json
from pathlib import Path

import numpy as np
import torch
from safetensors.numpy import load_file, save_file

from model import Net, Titles

FORMAT = "torflix-recommender-1"


def eight(x):
    """A table in 8 bits and its scales."""
    x = np.asarray(x, np.float32)
    scale = np.maximum(np.abs(x).max(1), 1e-12) / 127
    return np.round(x / scale[:, None]).astype(np.int8), scale.astype(np.float32)


def network(net):
    """A network's tables, and the few long rows of numbers kept whole."""
    net = net.cpu().eval()
    with torch.no_grad():
        read, out, bias = (x.numpy() for x in net.tables())
    whole = {k: v.detach().numpy() for k, v in net.named_parameters()}
    tables = {
        **{f"read{c}": read[c] for c in range(3)},
        "score": out,
        **{f"{part}_{way}": whole[f"{part}_{way}"] for part in ("story", "feature") for way in ("in", "out")},
        "turn0": whole["turn"][0],
        "turn1": whole["turn"][1],
        "up": whole["up.weight"],
        "down": whole["down.weight"],
    }
    rows = {
        "bias": bias,
        "bias_content": whole["bias_content.weight"][0],
        "bias_kind": whole["bias_kind"],
        "up_bias": whole["up.bias"],
        "norm": whole["norm.weight"],
        "down_bias": whole["down.bias"],
    }
    for b in range(len(net.blocks)):
        rows[f"block{b}.norm"] = whole[f"blocks.{b}.0.weight"]
        for name, layer in (("wide", 1), ("back", 4)):
            tables[f"block{b}.{name}"] = whole[f"blocks.{b}.{layer}.weight"]
            rows[f"block{b}.{name}_bias"] = whole[f"blocks.{b}.{layer}.bias"]
    return tables, rows


def pack(titles, nets, linear, weights, known, vectors, trained):
    """Everything in the file: tensors by name, and what it says of itself."""
    vocab, count = titles.vocab, titles.count
    text = lambda lines: np.frombuffer("\n".join(lines).encode(), np.uint8)
    name = [" ".join(str(n).split()) for n in vocab.title]
    source = linear["source"].numpy()
    tensors = {
        "title.tmdb": vocab.tmdb.to_numpy(np.uint32),
        "title.name": text(name),
        "title.year": vocab.year.fillna(0).to_numpy(np.uint32),
        "title.imdb": np.array([int(i[2:]) if isinstance(i, str) else 0 for i in vocab.imdb], np.uint32),
        "title.people": vocab.people.to_numpy(np.float32),
        "linear.at": np.concatenate([[0], np.bincount(source, minlength=2 * count).cumsum()]).astype(np.uint32),
        "linear.target": linear["target"].numpy().astype(np.uint16),
        "linear.value": linear["value"].numpy().astype(np.int8),
        "linear.scale": linear["scale"].numpy().astype(np.float32),
        "words.known": text(known),
        "feature.name": text(titles.names),
    }

    def add(name, table):
        tensors[name], tensors[f"{name}.scale"] = eight(table)

    add("words.vector", vectors)
    for n, net in enumerate(nets):
        tables, rows = network(net)
        for name, table in tables.items():
            add(f"net{n}.{name}", table)
        for name, row in rows.items():
            tensors[f"net{n}.{name}"] = np.asarray(row, np.float32)
    facts = dict(
        format=FORMAT,
        trained=trained,
        width=nets[0].free_out.shape[1],
        hidden=nets[0].up.weight.shape[0],
        blocks=len(nets[0].blocks),
        words=vectors.shape[1],
        films=titles.films,
        series=count - titles.films,
        features=len(titles.names),
        vectors=len(known),
        nets=len(nets),
        weights=json.dumps(weights),
    )
    return {k: np.ascontiguousarray(v) for k, v in tensors.items()}, {k: str(v) for k, v in facts.items()}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("work", type=Path)
    p.add_argument("file", type=Path)
    p.add_argument("--measured", action="store_true")
    args = p.parse_args()
    tag = "" if args.measured else "-everyone"
    titles = Titles(args.work)
    chosen = json.loads((args.work / "blend.json").read_text())
    nets = []
    for seed in chosen["seeds"]:
        net = Net(titles)
        net.load_state_dict(torch.load(args.work / f"net{seed}{tag}.pt", map_location="cpu"))
        nets.append(net)
    places = json.loads((args.work / "words.json").read_text(encoding="utf-8"))["model"]["vocab"]
    known = sorted(places, key=places.get)
    assert [places[k] for k in known] == list(range(len(known)))
    vectors = load_file(args.work / "words.safetensors")["embeddings"]
    linear = torch.load(args.work / f"linear{tag}.pt")
    tensors, facts = pack(
        titles, nets, linear, chosen["weights"], known, vectors, datetime.date.today().isoformat()
    )
    save_file(tensors, args.file, facts)
    print(f"{args.file}: {args.file.stat().st_size / 1e6:.0f} MB, {titles.films} films, "
          f"{titles.count - titles.films} series")


if __name__ == "__main__":
    main()
