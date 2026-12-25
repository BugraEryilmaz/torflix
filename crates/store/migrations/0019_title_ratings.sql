-- What TMDB's visitors think of titles on its lists, for weighing the lists.
-- Kept no longer than TMDB lets its details be kept.
CREATE TABLE title_ratings (
    kind       TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id    INTEGER NOT NULL CHECK (tmdb_id > 0),
    -- From 1 to 10, by so many votes.
    rating     REAL NOT NULL,
    votes      INTEGER NOT NULL CHECK (votes > 0),
    fetched_ms INTEGER NOT NULL,
    PRIMARY KEY (kind, tmdb_id)
) WITHOUT ROWID;
