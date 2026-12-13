-- Home: a profile's favorites and dismissed suggestions, and the titles
-- TMDB suggests, kept so Home works offline.

-- A profile's feedback on a movie or series, by its TMDB identity, so a
-- suggestion can be liked or dismissed before it is in the catalog. The
-- name, year, poster and genres are kept to show and score it offline.
CREATE TABLE title_feedback (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    favorite INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1)),
    dismissed INTEGER NOT NULL DEFAULT 0 CHECK (dismissed IN (0, 1)),
    name TEXT NOT NULL,
    year INTEGER,
    poster TEXT,
    -- JSON array of genre names.
    genres TEXT NOT NULL DEFAULT '[]',
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, kind, tmdb_id)
) WITHOUT ROWID;

-- Titles TMDB lists as related to a seed title, or as popular, shared by
-- every profile like the rest of the catalog. The seed is "popular" or a
-- kind and TMDB number such as "movie:603". No viewing history is stored
-- here: which seeds a profile has stays in its own history.
CREATE TABLE suggestions (
    seed TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    name TEXT NOT NULL,
    year INTEGER,
    overview TEXT NOT NULL DEFAULT '',
    poster TEXT,
    genres TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (seed, kind, tmdb_id)
) WITHOUT ROWID;

-- When each seed's list was last fetched.
CREATE TABLE suggestion_seeds (
    seed TEXT PRIMARY KEY,
    fetched_ms INTEGER NOT NULL
) WITHOUT ROWID;
