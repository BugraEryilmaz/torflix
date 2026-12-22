"""Download the public data the recommender is trained on into the work folder.

    python fetch.py WORK                  the datasets, before prepare.py
    python fetch.py WORK --descriptions   what each title is about, after it

Nothing here belongs in the repository: see README.md for each source's
terms. Files already there are kept, so an interrupted run goes on.
"""

import concurrent.futures as cf
import gzip
import io
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pandas as pd

HF = "https://huggingface.co"
IMDB = "https://datasets.imdbws.com"
FILES = {
    "lb_ratings.parquet": f"{HF}/datasets/titouann/letterboxd-140M-movies-ratings-2026/resolve/main/data/ratings.parquet",
    "lb_films.parquet": f"{HF}/datasets/titouann/letterboxd-140M-movies-ratings-2026/resolve/main/data/films.parquet",
    "trakt_0.parquet": f"{HF}/datasets/jahb57/trakt_users_12k/resolve/main/data/train-00000-of-00002.parquet",
    "trakt_1.parquet": f"{HF}/datasets/jahb57/trakt_users_12k/resolve/main/data/train-00001-of-00002.parquet",
    "title.basics.tsv.gz": f"{IMDB}/title.basics.tsv.gz",
    "title.principals.tsv.gz": f"{IMDB}/title.principals.tsv.gz",
    "name.basics.tsv.gz": f"{IMDB}/name.basics.tsv.gz",
    "words.safetensors": f"{HF}/minishlab/potion-base-8M/resolve/main/model.safetensors",
    "words.json": f"{HF}/minishlab/potion-base-8M/resolve/main/tokenizer.json",
}
AGENT = {"User-Agent": "recommender-training-script/1.0"}


def download(work, name, url):
    path = work / name
    if path.exists():
        return f"{name}: already here"
    part = path.with_suffix(path.suffix + ".part")
    request = urllib.request.Request(url, headers=AGENT)
    with urllib.request.urlopen(request, timeout=120) as reply, open(part, "wb") as out:
        expected = int(reply.headers.get("Content-Length") or 0)
        while block := reply.read(1 << 20):
            out.write(block)
    if expected and part.stat().st_size != expected:
        raise OSError(f"{name}: got {part.stat().st_size} of {expected} bytes")
    part.rename(path)
    return f"{name}: {path.stat().st_size >> 20} MB"


def ask(url, data=None, accept="application/json", tries=8):
    """One request, sent again when the service is busy, and no sooner than
    it says."""
    for attempt in range(tries):
        wait = 5 * 2**attempt
        try:
            request = urllib.request.Request(
                url, data=data, headers={**AGENT, "Accept": accept, "Accept-Encoding": "gzip"}
            )
            with urllib.request.urlopen(request, timeout=90) as reply:
                body = reply.read()
                packed = reply.headers.get("Content-Encoding") == "gzip"
                return (gzip.decompress(body) if packed else body).decode()
        except urllib.error.HTTPError as error:
            if error.code not in (429, 500, 502, 503, 504) or attempt == tries - 1:
                raise
            after = error.headers.get("Retry-After") or ""
            wait = max(wait, int(after)) if after.isdigit() else wait
        except OSError:
            if attempt == tries - 1:
                raise
        print(f"  waiting {wait} s", flush=True)
        time.sleep(wait)


def articles(prop, ids):
    """The English Wikipedia article and original language of each TMDB
    number, from Wikidata."""
    values = " ".join(f'"{i}"' for i in ids)
    query = (
        f"SELECT ?tmdb ?article ?code WHERE {{ VALUES ?tmdb {{ {values} }} ?item wdt:{prop} ?tmdb . "
        "OPTIONAL { ?item wdt:P364/wdt:P218 ?code } "
        "OPTIONAL { ?article schema:about ?item ; schema:isPartOf <https://en.wikipedia.org/> } }"
    )
    data = urllib.parse.urlencode({"query": query}).encode()
    text = ask("https://query.wikidata.org/sparql", data, "text/csv")
    return pd.read_csv(io.StringIO(text), dtype=str)


HEADING = re.compile(r"^==+\s*(.*?)\s*==+\s*$", re.M)
ABOUT = re.compile(r"^(plot|premise|synopsis|overview|summary|story|series overview|setting)", re.I)


def plain(text):
    """Wikitext without its templates, tables, notes and markup."""
    text = re.sub(r"<!--.*?-->|<ref[^>/]*/>|<ref.*?</ref>", " ", text, flags=re.S)
    for _ in range(8):
        shorter = re.sub(r"\{\{[^{}]*\}\}|\{\|[^{}]*?\|\}", " ", text, flags=re.S)
        if shorter == text:
            break
        text = shorter
    text = re.sub(r"\[\[(?:File|Image|Category):[^\[\]]*(?:\[\[[^\]]*\]\][^\[\]]*)*\]\]", " ", text)
    text = re.sub(r"\[\[(?:[^|\]]*\|)?([^\]]*)\]\]", r"\1", text)
    text = re.sub(r"\[https?:\S*\s?([^\]]*)\]|<[^>]*>|'{2,}|^[*#:;|!].*$", r"\1", text, flags=re.M)
    return re.sub(r"\s+", " ", text).strip()


def about(wikitext):
    """An article's introduction, and how it starts to tell the story."""
    parts = HEADING.split(wikitext)
    intro, plot = plain(parts[0])[:1200], ""
    for heading, body in zip(parts[1::2], parts[2::2]):
        if ABOUT.match(heading) and len(text := plain(body)) > 80:
            plot = text[:1200]
            break
    return intro, plot


def pages(titles):
    """What up to 25 Wikipedia articles say of their title."""
    query = {
        "action": "query",
        "prop": "revisions",
        "rvprop": "content",
        "rvslots": "main",
        "redirects": 1,
        "format": "json",
        "formatversion": 2,
        "titles": "|".join(titles),
    }
    data = urllib.parse.urlencode(query).encode()
    reply = json.loads(ask("https://en.wikipedia.org/w/api.php", data))["query"]
    now = {}
    for step in ("normalized", "redirects"):
        for change in reply.get(step, []):
            now[change["from"]] = change["to"]
    text = {
        page["title"]: about(page["revisions"][0]["slots"]["main"]["content"])
        for page in reply.get("pages", [])
        if page.get("revisions")
    }
    found = {}
    for title in titles:
        at = title
        for _ in range(3):
            at = now.get(at, at)
        if at in text:
            found[title] = text[at]
    return found


def kept(folder, name, get):
    """What `get` answers, kept in a file so that a later run goes on."""
    path = folder / f"{name}.json"
    if not path.exists():
        path.write_text(json.dumps(get()), encoding="utf-8")
        # One request at a time, with a pause: these are shared services.
        time.sleep(1)
    return json.loads(path.read_text(encoding="utf-8"))


def descriptions(work):
    """What each title prepare.py chose is about."""
    out, folder = work / "descriptions.parquet", work / "descriptions"
    if out.exists():
        return "descriptions: already here"
    folder.mkdir(exist_ok=True)
    wanted = pd.read_parquet(work / "vocab.parquet")
    parts = []
    for kind, prop in (("m", "P4947"), ("s", "P4983")):
        ids = wanted[wanted.kind == kind].tmdb.astype(str).tolist()
        for i in range(0, len(ids), 700):
            get = lambda: articles(prop, ids[i : i + 700]).fillna("").to_dict("records")
            parts += [{**row, "kind": kind} for row in kept(folder, f"links-{kind}-{i}", get)]
    known = pd.DataFrame(parts).groupby(["kind", "tmdb"], as_index=False).first()
    known["page"] = [
        urllib.parse.unquote(a.split("/wiki/", 1)[1]).replace("_", " ") if a else ""
        for a in known.article
    ]
    names, texts = sorted(set(known.page) - {""}), {}
    print(f"{len(names)} articles", flush=True)
    for i in range(0, len(names), 25):
        texts.update(kept(folder, f"pages-{i}", lambda: pages(names[i : i + 25])))
    known["intro"] = [texts.get(p, ("", ""))[0] for p in known.page]
    known["plot"] = [texts.get(p, ("", ""))[1] for p in known.page]
    known["language"] = known.code
    known = known[["kind", "tmdb", "language", "intro", "plot"]].astype({"tmdb": "int64"})
    known.to_parquet(out)
    return (
        f"descriptions: {(known["intro"] != "").sum()} of {len(wanted)} titles, "
        f"{(known["plot"] != "").sum()} with a story, {(known["language"] != "").sum()} with a language"
    )


def main():
    work = Path(sys.argv[1])
    work.mkdir(parents=True, exist_ok=True)
    if "--descriptions" in sys.argv:
        print(descriptions(work))
        return
    with cf.ThreadPoolExecutor(4) as pool:
        for line in pool.map(lambda f: download(work, *f), FILES.items()):
            print(line, flush=True)


if __name__ == "__main__":
    main()
