"""What each title is: its story, genres, people, language and age.

    python content.py WORK

Writes content.npz. Only things the app can also read from TMDB are used, so
a title the model never saw can be described to it the same way: the words of
its description, its genres, director or creator, cast, language and year.
"""

import json
import re
import sys
import unicodedata
from pathlib import Path

import numpy as np
import pandas as pd
import pyarrow as pa
import pyarrow.csv as pacsv
from safetensors.numpy import load_file

WORDS = 256
# A person counts once they are in this many of the titles.
PERSON_TITLES = 3
CAST = 8

# Every source names genres its own way. These are TMDB's words, lower case,
# with its joint names for series taken apart.
GENRES = {
    "action": ["action"],
    "adventure": ["adventure"],
    "action & adventure": ["action", "adventure"],
    "animation": ["animation"],
    "comedy": ["comedy"],
    "crime": ["crime"],
    "film-noir": ["crime"],
    "documentary": ["documentary"],
    "drama": ["drama"],
    "family": ["family"],
    "kids": ["family"],
    "fantasy": ["fantasy"],
    "history": ["history"],
    "horror": ["horror"],
    "music": ["music"],
    "musical": ["music"],
    "mystery": ["mystery"],
    "romance": ["romance"],
    "science fiction": ["science fiction"],
    "sci-fi": ["science fiction"],
    "sci-fi & fantasy": ["science fiction", "fantasy"],
    "thriller": ["thriller"],
    "war": ["war"],
    "war & politics": ["war"],
    "western": ["western"],
    "reality": ["reality"],
    "reality-tv": ["reality"],
    "game-show": ["reality"],
    "talk": ["talk"],
    "talk-show": ["talk"],
    "news": ["talk"],
    "soap": ["soap"],
}


def person(name):
    """A name as both TMDB and IMDb would write it."""
    name = unicodedata.normalize("NFKD", name).lower()
    return "".join(c for c in name if c.isalnum())


def era(year):
    """Five years at a time, from 1960 on."""
    return f"era:{max(min(year, 2026), 1955) // 5 * 5}" if year else "era:unknown"


def genres(names):
    found = {g for name in names for g in GENRES.get(name.casefold(), [])}
    return [f"genre:{g}" for g in sorted(found)]


class Words:
    """Mean of static word vectors (model2vec, MIT licence). Text is cut
    into words and word parts the way BERT's uncased models do it; the app
    does the same in crates/recommend/src/words.rs."""

    def __init__(self, work):
        self.table = load_file(work / "words.safetensors")["embeddings"].astype(np.float32)
        saved = json.loads((work / "words.json").read_text(encoding="utf-8"))
        self.places = saved["model"]["vocab"]

    def ids(self, text):
        text = unicodedata.normalize("NFD", text.lower())
        text = "".join(" " if c.isspace() else c for c in text if unicodedata.category(c) != "Mn")
        found = []
        for word in re.findall(r"\w+|[^\w\s]", text.replace("_", " _ ")):
            at, parts = 0, []
            while at < len(word) and len(word) <= 100:
                end = len(word)
                while end > at:
                    part = self.places.get(("##" if at else "") + word[at:end])
                    if part is not None:
                        break
                    end -= 1
                if end == at:
                    parts = []
                    break
                parts.append(part)
                at = end
            found += parts
        return found[:512]

    def vector(self, text):
        ids = self.ids(text)
        if not ids:
            return np.zeros(WORDS, np.float32)
        mean = self.table[ids].mean(0)
        return mean / max(np.linalg.norm(mean), 1e-6)


# Sentences that say what happens in a title, and those about how it was made
# and received, which no description in the app has.
TELLS = re.compile(
    r"\b(follow(s|ing)|tell(s|ing)|cent(er|re)s|revolv\w+|set (in|on|during|against)|depict\w*|focus\w*"
    r"|chronicl\w+|explor\w+|portray\w*|concerns|in which|(is|are|story) about|story of|premise)\b",
    re.I,
)
AROUND = re.compile(
    r"\b(award\w*|nominat\w+|gross\w*|box office|premiered|critic\w*|theatrical\w*|budget|sequel|prequel"
    r"|remake|soundtrack|ratings|renewed|cancell?ed|streaming|network|filming|photography|media)\b",
    re.I,
)


def sentences(text):
    return [s for s in re.split(r"(?<=[a-z0-9)\"”][.!?])\s+(?=[\"“A-Z])", text) if s]


def brief(intro, plot):
    """What a title is about in a sentence or two, as the app will have it."""
    told = []
    for s in sentences(intro):
        if not TELLS.search(s) or AROUND.search(s):
            continue
        # "X is a 2019 American drama film directed by Y that follows Z"
        if re.match(r".{0,80}?\b(is|was|are) (an?|the)\b", s):
            tail = re.search(r"\b(about|follow\w*|set|that|which|in which)\b.*", s)
            s = tail[0] if tail else ""
        told.append(s)
    text = ""
    for s in filter(None, told + sentences(plot)):
        if text and len(text) + len(s) > 300:
            break
        text = f"{text} {s}".strip()
    return text[:600]


def imdb(work, wanted):
    """Genres, creators and cast of the wanted IMDb numbers."""
    options = dict(
        parse_options=pacsv.ParseOptions(delimiter="\t", quote_char=False),
        read_options=pacsv.ReadOptions(block_size=1 << 26),
    )

    def rows(name, columns, keep):
        reader = pacsv.open_csv(
            pa.input_stream(work / name),
            convert_options=pacsv.ConvertOptions(
                include_columns=columns,
                column_types={c: pa.string() for c in columns},
                null_values=["\\N"],
                strings_can_be_null=True,
            ),
            **options,
        )
        kept = []
        for batch in reader:
            kept.append(batch.filter(pa.compute.is_in(batch.column(0), pa.array(keep))))
        return pa.Table.from_batches(kept).to_pandas()

    basics = rows("title.basics.tsv.gz", ["tconst", "genres"], sorted(wanted))
    cast = rows(
        "title.principals.tsv.gz", ["tconst", "ordering", "nconst", "category", "job"], sorted(wanted)
    )
    names = rows("name.basics.tsv.gz", ["nconst", "primaryName"], sorted(set(cast.nconst)))
    cast["name"] = cast.nconst.map(dict(zip(names.nconst, names.primaryName)))
    cast["ordering"] = cast.ordering.astype(int)
    cast = cast.dropna(subset=["name"]).sort_values(["tconst", "ordering"])
    return basics.set_index("tconst").genres.fillna("").to_dict(), cast


def people(vocab, films, cast):
    """Two lists for each title: who made it, and who is in it."""
    made, seen = [[] for _ in range(len(vocab))], [[] for _ in range(len(vocab))]
    by_slug = films.set_index("film_slug")
    acting = cast[cast.category.isin(["actor", "actress", "self"])]
    creator = cast.job.fillna("").str.contains("creat", case=False)
    making = cast[(cast.category == "director") | creator]
    acting = acting.groupby("tconst").name.apply(list).to_dict()
    making = {
        "m": making[making.category == "director"].groupby("tconst").name.apply(list).to_dict(),
        "s": making[creator.loc[making.index]].groupby("tconst").name.apply(list).to_dict(),
    }
    for i, title in enumerate(vocab.itertuples()):
        if title.film_slug in by_slug.index:
            film = by_slug.loc[title.film_slug]
            made[i] = [p["name"] for p in film.directors] if film.directors is not None else []
            seen[i] = [p["name"] for p in film.actors] if film.actors is not None else []
        made[i] = made[i] or making[title.kind].get(title.imdb, [])
        seen[i] = (seen[i] or acting.get(title.imdb, []))[:CAST]
    return made, seen


def main():
    work = Path(sys.argv[1])
    vocab = pd.read_parquet(work / "vocab.parquet")
    films = pd.read_parquet(
        work / "lb_films.parquet",
        columns=["film_slug", "genres", "directors", "actors"],
        filters=[("film_slug", "in", set(vocab.film_slug.dropna()))],
    )
    told = pd.read_parquet(work / "descriptions.parquet").set_index(["kind", "tmdb"])
    genre, cast = imdb(work, set(vocab.imdb.dropna()))
    made, seen = people(vocab, films, cast)
    film_genres = dict(zip(films.film_slug, films.genres))

    known = pd.Series([person(n) for some in made + seen for n in set(some)]).value_counts()
    known = set(known.index[known >= PERSON_TITLES]) - {""}
    rows, place, groups = [], {}, []
    for i, title in enumerate(vocab.itertuples()):
        names = film_genres.get(title.film_slug)
        names = list(names) if names is not None and len(names) else genre.get(title.imdb, "").split(",")
        spoken = told.language.get((title.kind, title.tmdb), "")
        row = genres(names) + [f"kind:{title.kind}", era(title.year)]
        row += [f"language:{spoken}"] if spoken else []
        row += [f"made:{person(n)}" for n in made[i] if person(n) in known]
        row += [f"cast:{person(n)}" for n in seen[i] if person(n) in known]
        rows.append([place.setdefault(name, len(place)) for name in dict.fromkeys(row)])
    kinds = ["genre", "kind", "era", "language", "made", "cast"]
    groups = [kinds.index(name.split(":")[0]) for name in place]

    words = Words(work)
    story = np.zeros((len(vocab), WORDS), np.float32)
    short = np.zeros((len(vocab), WORDS), np.float32)
    for i, title in enumerate(vocab.itertuples()):
        key = (title.kind, title.tmdb)
        if key in told.index:
            text = told.loc[key]
            # "X is a 2019 American drama film directed by" says nothing a
            # description in the app would.
            lead = re.sub(r"^.*?\b(?:is|was|are)\b (?:an?|the) .*?[.] ", "", text["intro"], count=1)
            few = brief(text["intro"], text["plot"]) or lead
            short[i] = words.vector(few)
            story[i] = words.vector(text["plot"] or few)
    np.savez(
        work / "content.npz",
        story=story,
        brief=short,
        at=np.concatenate([[0], np.cumsum([len(r) for r in rows])]),
        feature=np.concatenate(rows).astype(np.int32),
        group=np.array(groups, np.int8),
    )
    (work / "features.json").write_text(json.dumps(list(place)), encoding="utf-8")
    counts = np.bincount(np.array(groups)[np.concatenate(rows).astype(int)], minlength=6)
    print(f"{len(place)} features;", dict(zip(kinds, (counts / len(vocab)).round(2))))
    print(f"with a story: {(np.abs(story).sum(1) > 0).mean():.1%}")
    for name in ("Breaking Bad", "Arrival", "Severance"):
        i = vocab.index[vocab.title == name][0]
        near = np.argsort(-(story @ story[i]))[1:6]
        print(name, "| story like", ", ".join(vocab.title[near]))


if __name__ == "__main__":
    main()
