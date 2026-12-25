"""Write crates/recommend/src/kinds.json from kinds.txt, which says what it is.

    python kinds.py
"""

import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
LINE = re.compile(r"((?:tv)?\d+) .* \(\d{4}\): (.+)")


def main():
    kinds, known, wrong = {}, set(), []
    for line in (HERE / "kinds.txt").read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        if line[:2] in ("= ", "~ "):
            one = line[2:]
            kinds[one] = {"name": one, "vague": line[0] == "~", "first": [], "second": [], "more": []}
            continue
        match = LINE.fullmatch(line)
        of = match[2].split("; ") if match else []
        if not of or match[1] in known or any(k not in kinds for k in of):
            wrong.append(line)
            continue
        known.add(match[1])
        # As in the other files: a number is a film's.
        key = match[1] if match[1].startswith("tv") else int(match[1])
        for place, kind in enumerate(of):
            kinds[kind][("first", "second", "more")[min(place, 2)]].append(key)
    if wrong:
        sys.exit("not understood:\n" + "\n".join(wrong))
    out = HERE.parents[1] / "crates/recommend/src/kinds.json"
    lines = [json.dumps(kind, ensure_ascii=False) for kind in kinds.values()]
    out.write_text("[\n" + ",\n".join(lines) + "\n]\n", encoding="utf-8", newline="\n")
    print(f"{len(known)} titles of {len(kinds)} kinds")


if __name__ == "__main__":
    main()
