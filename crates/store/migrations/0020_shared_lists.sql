-- What a profile follows, its watchlist and its favorites go to its other
-- devices as marks. Which kinds of mark there are is no longer checked here,
-- so that the next one needs no new table.
CREATE TABLE title_marks_new (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    season INTEGER NOT NULL DEFAULT -1 CHECK (season >= -1),
    episode INTEGER NOT NULL DEFAULT -1 CHECK (episode >= -1),
    what TEXT NOT NULL,
    value INTEGER NOT NULL CHECK (value >= 0),
    at_ms INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL,
    sent INTEGER NOT NULL DEFAULT 0 CHECK (sent IN (0, 1)),
    name TEXT,
    year INTEGER,
    PRIMARY KEY (profile_id, kind, tmdb_id, season, episode, what)
) WITHOUT ROWID;
INSERT INTO title_marks_new
    SELECT profile_id, kind, tmdb_id, season, episode, what, value, at_ms, changed_ms, sent, name,
           year
    FROM title_marks;
DROP TABLE title_marks;
ALTER TABLE title_marks_new RENAME TO title_marks;

-- What there is of them so far. A follow is 1, or 2 without notifications.
INSERT OR IGNORE INTO title_marks (profile_id, kind, tmdb_id, what, value, at_ms, changed_ms)
    SELECT f.profile_id, 'series', CAST(i.value AS INTEGER), 'follow', 2 - f.notify, f.added_ms,
           f.added_ms
    FROM follows f JOIN catalog_ids i ON i.title_id = f.catalog_id AND i.provider = 'tmdb-tv'
    WHERE CAST(i.value AS INTEGER) > 0;
INSERT INTO title_marks (profile_id, kind, tmdb_id, what, value, at_ms, changed_ms)
    SELECT profile_id, kind, tmdb_id, 'watchlist', 1, watchlist_ms, watchlist_ms
    FROM title_feedback WHERE watchlist_ms IS NOT NULL;
INSERT INTO title_marks (profile_id, kind, tmdb_id, what, value, at_ms, changed_ms)
    SELECT profile_id, kind, tmdb_id, 'favorite', 1, updated_ms, updated_ms
    FROM title_feedback WHERE favorite = 1;

-- Marks of these kinds that a newer device shared were passed over so far:
-- read what the space has once more, which changes nothing else.
UPDATE sync_links SET marks_revision = 0;

-- When a profile's shared settings were changed, which decides between
-- devices. The values are in profile_settings. One changed before this was
-- kept has no row, and counts as older than any that has.
CREATE TABLE shared_settings (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    changed_ms INTEGER NOT NULL,
    -- The sync space has it.
    sent INTEGER NOT NULL DEFAULT 0 CHECK (sent IN (0, 1)),
    PRIMARY KEY (profile_id, name)
) WITHOUT ROWID;
