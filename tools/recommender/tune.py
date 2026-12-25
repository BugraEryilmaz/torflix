"""Choose the weights the shelves are ranked with, on people kept for that.

    python tune.py WORK --index FILE [--model FILE] --method hybrid|listed|content
                   [--people N] [--rounds N] [--start JSON] [--out FILE]

Changes one weight at a time and keeps what does better on the `val` people.
What is made better is NDCG@20, plus the share of little-known series found,
plus how much more often than by chance a wanted series is worth more than one
as well known, plus the share of wanted series among the first cards of all
shelves, over the replayed, the hidden and the simulated short histories
alike: the first alone would settle on whatever is popular. The `test` people
are never looked at here.
"""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

EXE = Path(__file__).parents[2] / "target/release/torflix-evaluate"
STEPS = {
    "model": [0.5, 1, 2, 3, 5],
    "about": [0, 0.1, 0.3, 0.6, 1],
    "lately": [0, 0.1, 0.3, 0.6],
    "facts": [0, 0.1, 0.3, 0.6, 1],
    "listed": [3, 6, 12, 24],
    "liked": [0, 0.1, 0.3, 0.6, 1],
    "fame": [0, 0.1, 0.3, 0.7, 1.5, 3],
    "poor": [0, 1, 1.5, 2.5],
    "habit": [0, 0.05, 0.1, 0.2],
    "against": [0, 0.1, 0.2, 0.5],
    "dislike": [0, 0.1, 0.2, 0.4],
    "guess": [0.5, 0.8, 1],
    "alike": [0, 0.2, 0.5, 1],
    "worthy": [0.25, 0.5, 1],
    "usual": [0.25, 0.5, 1],
    "close": [0, 0.2, 0.4, 0.8],
}


def main():
    ask = argparse.ArgumentParser(description=__doc__)
    ask.add_argument("work", type=Path)
    ask.add_argument("--index", required=True)
    ask.add_argument("--model")
    ask.add_argument("--method", required=True)
    ask.add_argument("--people", type=int, default=150)
    ask.add_argument("--rounds", type=int, default=2)
    ask.add_argument("--threads", type=int, default=8)
    ask.add_argument("--start", default="{}")
    ask.add_argument("--exe", type=Path, default=EXE)
    ask.add_argument("--out", type=Path)
    args = ask.parse_args()

    def measure(weights):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / "report.json"
            command = [args.exe, args.work, "--index", args.index, "--split", "val"]
            command += ["--people", args.people, "--threads", args.threads]
            command += ["--methods", args.method, "--out", out]
            command += ["--weights", json.dumps(weights)]
            if args.model:
                command += ["--model", args.model]
            subprocess.run(list(map(str, command)), check=True, stdout=subprocess.DEVNULL)
            rows = json.loads(out.read_text(encoding="utf-8"))
        # Without any history there is nothing a weight could do.
        rows = [r for r in rows if not r["task"].startswith("short 00")]
        kinds = {}
        for row in rows:
            value = row["ndcg20"]["mean"] + row["little_known"]["mean"]
            value += 0.5 * (row["fair"]["mean"] - 0.5) + row["found"]["mean"]
            kinds.setdefault(row["task"].split()[0], []).append(value)
        return sum(sum(v) / len(v) for v in kinds.values()) / len(kinds)

    skip = {"content": {"model", "guess", "listed"}, "listed": {"model", "guess"}}
    skip = skip.get(args.method, {"model", "listed"})
    best = json.loads(args.start)
    value = measure(best)
    print(f"start {value:.4f} {json.dumps(best)}", flush=True)
    for turn in range(args.rounds):
        before = value
        for name, steps in STEPS.items():
            if name in skip:
                continue
            for step in steps:
                if best.get(name) == step:
                    continue
                other = {**best, name: step}
                got = measure(other)
                # A gain this small is chance.
                if got > value + 0.0005:
                    value, best = got, other
                    print(f"  {value:.4f} {name} {step}", flush=True)
        print(f"round {turn + 1} {value:.4f} {json.dumps(best)}", flush=True)
        if value - before < 0.001:
            break
    if args.out:
        args.out.write_text(json.dumps(best), encoding="utf-8")


if __name__ == "__main__":
    main()
