-- The catalog: movies and series normalized from TMDB and TVmaze, with a
-- stable local ID and their external IDs mapped separately. Works link to a
-- catalog movie or episode. A work can have several torrent sources;
-- torrent_files stays the pointer to the one it plays now. Provider health
-- and feed cursors are kept between launches.

CREATE TABLE catalog_titles (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    name TEXT NOT NULL,
    original_name TEXT,
    year INTEGER,
    original_language TEXT,
    overview TEXT NOT NULL DEFAULT '',
    -- Minutes, for a film or a typical episode.
    runtime INTEGER,
    status TEXT NOT NULL DEFAULT '',
    -- JSON array of names.
    genres TEXT NOT NULL DEFAULT '[]',
    -- TMDB image path. The image itself lives in the artwork cache.
    poster TEXT,
    network TEXT,
    timezone TEXT,
    -- JSON array of season numbers, 0 for specials.
    seasons TEXT NOT NULL DEFAULT '[]',
    refreshed_ms INTEGER NOT NULL
);

CREATE TABLE catalog_ids (
    title_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (provider, value)
) WITHOUT ROWID;

CREATE INDEX catalog_ids_by_title ON catalog_ids (title_id);

CREATE TABLE catalog_releases (
    title_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    country TEXT NOT NULL,
    -- TMDB's release type numbering.
    kind INTEGER NOT NULL,
    -- YYYY-MM-DD.
    date TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT ''
);

CREATE INDEX catalog_releases_by_title ON catalog_releases (title_id);

CREATE TABLE catalog_credits (
    title_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT '',
    is_cast INTEGER NOT NULL CHECK (is_cast IN (0, 1))
);

CREATE INDEX catalog_credits_by_title ON catalog_credits (title_id, position);

CREATE TABLE catalog_episodes (
    id INTEGER PRIMARY KEY,
    title_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    season INTEGER NOT NULL,
    -- NULL for unnumbered specials.
    number INTEGER,
    name TEXT NOT NULL DEFAULT '',
    -- YYYY-MM-DD, a date without a time.
    date TEXT,
    -- The broadcast instant, in Unix milliseconds.
    stamp_ms INTEGER,
    special INTEGER NOT NULL CHECK (special IN (0, 1)),
    -- JSON array of the providers that list it.
    providers TEXT NOT NULL DEFAULT '[]',
    conflict TEXT
);

CREATE UNIQUE INDEX catalog_episodes_number ON catalog_episodes (title_id, season, number);

ALTER TABLE works ADD COLUMN catalog_id INTEGER REFERENCES catalog_titles (id) ON DELETE SET NULL;
ALTER TABLE works ADD COLUMN season INTEGER;
ALTER TABLE works ADD COLUMN episode INTEGER;

-- One work per catalog movie or episode.
CREATE UNIQUE INDEX works_catalog ON works (catalog_id, ifnull(season, -1), ifnull(episode, -1))
    WHERE catalog_id IS NOT NULL;

-- Every torrent file a work can play. Each file belongs to one work.
CREATE TABLE work_sources (
    info_hash TEXT NOT NULL REFERENCES torrents (info_hash),
    file_index INTEGER NOT NULL CHECK (file_index >= 0),
    work_id INTEGER NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    -- A short label such as "2160p · HDR10 · HEVC".
    quality TEXT NOT NULL DEFAULT '',
    height INTEGER,
    hdr TEXT,
    edition TEXT,
    -- Measured by the player.
    duration_ms INTEGER,
    -- JSON: where the release was listed. Never a URL with a key.
    provenance TEXT NOT NULL DEFAULT '[]',
    verified_ms INTEGER,
    rate_bps INTEGER,
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (info_hash, file_index)
);

CREATE INDEX work_sources_by_work ON work_sources (work_id);

INSERT INTO work_sources (info_hash, file_index, work_id, path, size, added_ms)
    SELECT t.info_hash, t.file_index, t.work_id, t.path, t.size, w.created_ms
    FROM torrent_files t JOIN works w ON w.id = t.work_id;

CREATE TABLE provider_health (
    provider TEXT PRIMARY KEY,
    ok_ms INTEGER,
    failure TEXT,
    failure_ms INTEGER,
    failures INTEGER NOT NULL DEFAULT 0,
    cooldown_until_ms INTEGER
) WITHOUT ROWID;

-- Conditional request state per feed. The feed URL itself is in the OS
-- credential store under this name.
CREATE TABLE feed_cursors (
    credential TEXT PRIMARY KEY,
    etag TEXT,
    last_modified TEXT,
    checked_ms INTEGER
) WITHOUT ROWID;
