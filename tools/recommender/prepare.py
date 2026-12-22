"""Choose the titles the model knows and turn the downloads into histories.

    python prepare.py WORK

Writes vocab.parquet (the titles, films first), trakt.parquet (one row per
person and title, in the order watched) and letterboxd.npz (each person's
films and ratings). The user names in the Trakt download are never read:
people are numbered by their place in the file.
"""

import concurrent.futures as cf
import sys
import time
from pathlib import Path

import numpy as np
import pandas as pd
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

FILMS = 12_000
# A series needs this many people before its row says anything.
SERIES_PEOPLE = 5
# One Trakt person counts for this many on Letterboxd, which has 25 times
# the people but only films, and older ones.
TRAKT_WEIGHT = 60
TEST, VALIDATION = 1_500, 500
LB_TEST, LB_VALIDATION = 3_000, 1_000


def flat(batch, name):
    column = batch.column(name)
    if isinstance(column, pa.ChunkedArray):
        column = column.combine_chunks()
    return pc.list_parent_indices(column).to_numpy(), pc.list_flatten(column)


def identity(items, kind):
    entry = items.field(kind)
    numbers = entry.field("ids")
    return {
        "tmdb": numbers.field("tmdb").to_pandas(),
        "imdb": numbers.field("imdb").to_pandas(),
        "title": entry.field("title").to_pandas(),
        "year": entry.field("year").to_pandas(),
    }


KEY = ["u", "kind", "tmdb"]


def trakt_part(work, part):
    """One file of the Trakt download: what was watched and what was rated."""
    file = pq.ParquetFile(work / f"trakt_{part}.parquet")
    first, seen, rated = part * 1_000_000, [], []
    for group in range(file.num_row_groups):
        batch = file.read_row_group(group, columns=["history_json", "ratings_json"])
        for name, when, rows in (
            ("history_json", "watched_at", seen),
            ("ratings_json", "rated_at", rated),
        ):
            person, items = flat(batch, name)
            what = items.field("type").to_pandas()
            movie, show = identity(items, "movie"), identity(items, "show")
            film = (what == "movie").to_numpy()
            row = {k: movie[k].where(film, show[k]) for k in movie}
            episode = items.field("episode")
            row |= {
                "u": person + first,
                "what": what,
                "kind": np.where(film, "m", "s"),
                "episode": episode.field("season").to_pandas().fillna(0) * 10_000
                + episode.field("number").to_pandas().fillna(0),
                "at": pd.to_datetime(items.field(when).to_pandas(), utc=True, errors="coerce"),
            }
            if name == "ratings_json":
                row["rating"] = items.field("rating").to_pandas()
            rows.append(pd.DataFrame(row))
        first += batch.num_rows
    seen, rated = pd.concat(seen), pd.concat(rated)
    seen = seen[seen.what.isin(["movie", "episode"])]
    return seen.dropna(subset=["tmdb"]), rated.dropna(subset=["tmdb"])


def by_title(seen, rated):
    """The same as rows of (person, title)."""
    history = seen.groupby(KEY).agg(
        first=("at", "min"),
        last=("at", "max"),
        episodes=("episode", "nunique"),
        title=("title", "first"),
        year=("year", "first"),
        imdb=("imdb", "first"),
    )
    whole = rated[rated.what.isin(["movie", "show"])]
    whole = whole.groupby(KEY).agg(rating=("rating", "last"), rated=("at", "max"))
    parts = rated[rated.what.isin(["episode", "season"])].groupby(KEY).agg(parts=("rating", "mean"))
    rows = history.join(whole, how="outer").join(parts, how="left").reset_index()
    rows["r"] = rows.rating.fillna(rows.parts).fillna(0).clip(0, 10).round().astype(int)
    rows["last"] = rows["last"].fillna(rows.rated)
    return rows


def trakt(work):
    with cf.ProcessPoolExecutor(2) as pool:
        parts = list(pool.map(trakt_part, [work, work], [0, 1]))
    seen, rated = (pd.concat(some, ignore_index=True) for some in zip(*parts))
    rows = by_title(seen, rated)
    # Several accounts hold the very same history. One of each is kept, so
    # that no answer in the test is also in the training data.
    rows = rows.sort_values(["u", "kind", "tmdb"])
    print_of = pd.util.hash_pandas_object(rows[["kind", "tmdb"]], index=False)
    print_of = print_of.groupby(rows.u).apply(lambda h: hash(tuple(h)))
    size = rows.groupby("u").size()
    copies = print_of.index[print_of.duplicated() & (size >= 5)]
    rows = rows[~rows.u.isin(copies)]
    print(f"Trakt: {rows.u.nunique()} people, {len(rows)} rows, {len(copies)} copies left out")
    return rows, seen, rated


def vocabulary(work, rows):
    films = pq.read_table(
        work / "lb_films.parquet",
        columns=["film_slug", "tmdb_id", "imdb_id", "title", "year", "num_ratings"],
    ).to_pandas()
    films = films.sort_values("num_ratings", ascending=False).drop_duplicates("tmdb_id")
    films["title"] = films.title.str.replace(r" \(\d{4}\)$", "", regex=True)
    people = rows.groupby(["kind", "tmdb"]).agg(
        n=("u", "nunique"), title=("title", "first"), year=("year", "first"), imdb=("imdb", "first")
    )
    watched = people.loc["m"]
    films = films.rename(columns={"tmdb_id": "tmdb", "imdb_id": "imdb"}).set_index("tmdb")
    films = films.join(watched.add_suffix("_trakt"), how="outer")
    for column in ("title", "year", "imdb"):
        films[column] = films[column].fillna(films[f"{column}_trakt"])
    films["people"] = films.num_ratings.fillna(0) + TRAKT_WEIGHT * films.n_trakt.fillna(0)
    films = films.sort_values("people", ascending=False).head(FILMS).reset_index()
    series = people.loc["s"].reset_index()
    series = series[series.n >= SERIES_PEOPLE].sort_values("n", ascending=False)
    series["people"] = series.n
    vocab = pd.concat([films.assign(kind="m"), series.assign(kind="s")], ignore_index=True)
    vocab = vocab[["kind", "tmdb", "imdb", "title", "year", "people", "film_slug"]]
    vocab["title"] = vocab.title.fillna("")
    vocab["year"] = vocab.year.fillna(0).astype(int)
    vocab["tmdb"] = vocab.tmdb.astype("int64")
    vocab.to_parquet(work / "vocab.parquet")
    print(f"titles: {len(films)} films and {len(series)} series")
    return vocab


def seconds(times):
    return np.maximum(times.dt.tz_localize(None).values.astype("datetime64[s]").astype("int64"), 0)


def histories(work, rows, seen, rated, vocab):
    place = {key: i for i, key in enumerate(zip(vocab.kind, vocab.tmdb))}
    rows["i"] = [place.get(key, -1) for key in zip(rows.kind, rows.tmdb)]
    for kind, name in (("m", "film"), ("s", "series")):
        print(f"Trakt {name} rows known: {(rows[rows.kind == kind].i >= 0).mean():.1%}")
    rows = rows[rows.i >= 0].copy()
    rows["episodes"] = rows.episodes.fillna(0).astype(int)
    rows["began"] = rows[["first", "rated"]].min(axis=1)
    rows["t"], rows["last"] = seconds(rows.began), seconds(rows["last"])
    # Liked: rated 7 or more, or without a rating a film that was watched
    # and a series that was still watched at its third episode.
    unrated = np.where(rows.kind == "m", True, rows.episodes >= 3)
    rows["like"] = np.where(rows.r > 0, rows.r >= 7, unrated)
    rows = rows.sort_values(["u", "t", "i"])
    sizes = rows.groupby("u").size()
    enough = np.array(sorted(sizes[sizes >= 20].index))
    np.random.default_rng(3).shuffle(enough)
    test, validation = enough[:TEST], enough[TEST : TEST + VALIDATION]
    rows["split"] = np.where(rows.u.isin(test), 2, np.where(rows.u.isin(validation), 1, 0))
    place_of, size = rows.groupby("u").cumcount(), rows.groupby("u").i.transform("size")
    rows["target"] = (rows.split > 0) & (place_of >= np.ceil(size * 0.8))
    # The people kept for testing are asked about at the moment they came to
    # the first title to be guessed. What they had watched before may have a
    # rating or another episode from after it: those are not known yet.
    cut = rows[rows.target].groupby("u").began.min()
    before = lambda x: x[x.u.isin(cut.index) & ~(x["at"] > x.u.map(cut))]
    then = by_title(before(seen), before(rated)).set_index(KEY)
    then = then[["r", "last"]].assign(last=seconds(then["last"]))
    rows = rows.join(then.add_suffix("_then"), on=KEY)
    late = rows.r_then.notna() & ~rows.target & ((rows.r != rows.r_then) | (rows["last"] != rows.last_then))
    print(f"known otherwise at the time of the test: {late.sum()} of {(rows.split > 0).sum()} rows")
    for column in ("r", "last"):
        rows[f"{column}_then"] = rows[f"{column}_then"].fillna(rows[column]).astype("int64")
    columns = ["u", "i", "kind", "r", "episodes", "like", "t", "last", "split", "target"]
    columns += ["r_then", "last_then"]
    rows[columns].to_parquet(work / "trakt.parquet")


def letterboxd(work, vocab):
    known = vocab[vocab.film_slug.notna()]
    slugs, places = pa.array(known.film_slug), known.index.to_numpy()
    file = pq.ParquetFile(work / "lb_ratings.parquet", read_dictionary=["film_slug"])
    person, film, rating = [], [], []
    columns = ["user_id", "film_slug", "rating"]
    for batch in file.iter_batches(batch_size=4_000_000, columns=columns):
        coded = batch.column(1)
        at = pc.index_in(coded.dictionary, slugs).to_pandas().fillna(-1).to_numpy(np.int32)
        at = np.where(at >= 0, places[at], -1)[coded.indices.to_numpy()]
        keep = at >= 0
        person.append(batch.column(0).to_numpy()[keep].astype(np.int32))
        film.append(at[keep].astype(np.int16))
        rating.append((batch.column(2).to_numpy()[keep] * 2).round().astype(np.uint8))
    person, film, rating = map(np.concatenate, (person, film, rating))
    order = np.argsort(person, kind="stable")
    _, person = np.unique(person[order], return_inverse=True)
    ends = np.concatenate([[0], np.cumsum(np.bincount(person))]).astype(np.int64)
    mixed = np.random.default_rng(5).permutation(len(ends) - 1)
    np.savez(
        work / "letterboxd.npz",
        ptr=ends,
        i=film[order],
        r=rating[order],
        test=mixed[:LB_TEST],
        val=mixed[LB_TEST : LB_TEST + LB_VALIDATION],
        train=mixed[LB_TEST + LB_VALIDATION :],
    )
    print(f"Letterboxd: {len(ends) - 1} people, {len(film)} ratings")


def main():
    work, start = Path(sys.argv[1]), time.time()
    rows, seen, rated = trakt(work)
    vocab = vocabulary(work, rows)
    histories(work, rows, seen, rated, vocab)
    letterboxd(work, vocab)
    print(f"{time.time() - start:.0f} s")


if __name__ == "__main__":
    main()
