-- What a profile says of titles: its ratings, what it saw elsewhere and what
-- it stopped watching. A title needs no catalog entry, so a whole history
-- from another service can be kept. `season` and `episode` are -1 for the
-- title itself.
CREATE TABLE title_marks (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    season INTEGER NOT NULL DEFAULT -1 CHECK (season >= -1),
    episode INTEGER NOT NULL DEFAULT -1 CHECK (episode >= -1),
    what TEXT NOT NULL CHECK (what IN ('rating', 'seen', 'stopped')),
    -- A rating from 1 to 10, how many episodes were seen (1 for a movie), or
    -- 1. 0 takes the mark back, and stays so that other devices hear of it.
    value INTEGER NOT NULL CHECK (value >= 0),
    -- When it was rated, last seen or stopped.
    at_ms INTEGER NOT NULL,
    -- When this was written: between devices the newest wins.
    changed_ms INTEGER NOT NULL,
    -- The sync space has it.
    sent INTEGER NOT NULL DEFAULT 0 CHECK (sent IN (0, 1)),
    -- What the title is called, where that is known.
    name TEXT,
    year INTEGER,
    PRIMARY KEY (profile_id, kind, tmdb_id, season, episode, what)
) WITHOUT ROWID;

-- The space's last change to these marks that this device has read.
ALTER TABLE sync_links ADD COLUMN marks_revision INTEGER NOT NULL DEFAULT 0;

-- What TMDB says of a title that was suggested, or that the recommendation
-- model does not know, shared by every profile like the rest of the catalog.
CREATE TABLE title_cards (
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    name TEXT NOT NULL,
    year INTEGER,
    overview TEXT NOT NULL,
    poster TEXT,
    -- JSON arrays: genre names, who made it, who is in it.
    genres TEXT NOT NULL,
    makers TEXT NOT NULL,
    cast_names TEXT NOT NULL,
    language TEXT NOT NULL,
    -- When it could first be watched at home, "2026-11-20".
    released TEXT,
    fetched_ms INTEGER NOT NULL,
    PRIMARY KEY (kind, tmdb_id)
) WITHOUT ROWID;

-- A title is looked up among the suggestions by its number, whichever title
-- it was suggested for.
CREATE INDEX suggestions_by_title ON suggestions (kind, tmdb_id);

-- What was last suggested to a profile on each of Home's shelves, best first.
CREATE TABLE picks (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    shelf TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    name TEXT NOT NULL,
    year INTEGER,
    -- JSON: titles of the history that speak for it, and how many do.
    because TEXT NOT NULL,
    PRIMARY KEY (profile_id, shelf, position)
) WITHOUT ROWID;
