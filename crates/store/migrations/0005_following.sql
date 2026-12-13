-- Following series, manual episode marks, found sources, the durable job
-- queue, notifications and prepared starts.

-- A profile following a series, with its own choices for it.
CREATE TABLE follows (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    -- Prepare its next episode: NULL follows the profile's setting.
    prepare INTEGER CHECK (prepare IN (0, 1)),
    notify INTEGER NOT NULL DEFAULT 1 CHECK (notify IN (0, 1)),
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, catalog_id)
) WITHOUT ROWID;

CREATE INDEX follows_by_title ON follows (catalog_id);

-- Episodes a profile marked watched or unwatched, which may have no library
-- title yet. An episode counts as watched when its library title is watched
-- or it is marked watched here. Marks write both.
CREATE TABLE episode_marks (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    watched INTEGER NOT NULL CHECK (watched IN (0, 1)),
    marked_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, catalog_id, season, number)
) WITHOUT ROWID;

-- The date an episode was listed with before its date changed.
ALTER TABLE catalog_episodes ADD COLUMN revised_from TEXT;

-- The best confident source found for an episode. Never an address: the
-- listing may come from a private endpoint.
CREATE TABLE episode_finds (
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    release TEXT NOT NULL,
    quality TEXT NOT NULL DEFAULT '',
    -- JSON array of provider labels.
    providers TEXT NOT NULL DEFAULT '[]',
    info_hash TEXT,
    found_ms INTEGER NOT NULL,
    PRIMARY KEY (catalog_id, season, number)
) WITHOUT ROWID;

-- One job per key. A lease marks a job claimed by a worker; one left by a
-- crash expires at the next start.
CREATE TABLE jobs (
    key TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('schedule', 'lookup', 'prepare', 'feed')),
    next_ms INTEGER NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    lease_until_ms INTEGER,
    -- Asked for again while it ran.
    again INTEGER NOT NULL DEFAULT 0 CHECK (again IN (0, 1)),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    last_run_ms INTEGER,
    created_ms INTEGER NOT NULL
) WITHOUT ROWID;

CREATE INDEX jobs_due ON jobs (next_ms);

-- One notification per profile and key, however often it is reported.
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY,
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('release', 'ready', 'download')),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    read INTEGER NOT NULL DEFAULT 0 CHECK (read IN (0, 1)),
    UNIQUE (profile_id, key)
);

-- The start of one torrent file, prepared once for every profile that
-- wants it. Readiness is rechecked against the cache's actual pieces.
CREATE TABLE prefetch_plans (
    info_hash TEXT NOT NULL REFERENCES torrents (info_hash),
    file_index INTEGER NOT NULL CHECK (file_index >= 0),
    work_id INTEGER NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    -- JSON array of [start, end] byte ranges of the file.
    ranges TEXT NOT NULL,
    -- Bytes reserved in the media cache.
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    seconds INTEGER NOT NULL CHECK (seconds >= 0),
    state TEXT NOT NULL CHECK (state IN
        ('waiting', 'running', 'ready', 'partial', 'stale', 'failed')),
    -- Verified bytes of the ranges at the last check.
    done INTEGER NOT NULL DEFAULT 0 CHECK (done >= 0),
    -- Seconds of start verified, for a partial plan.
    ready_seconds INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (info_hash, file_index)
) WITHOUT ROWID;

CREATE TABLE prefetch_owners (
    info_hash TEXT NOT NULL,
    file_index INTEGER NOT NULL,
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    PRIMARY KEY (info_hash, file_index, profile_id),
    FOREIGN KEY (info_hash, file_index)
        REFERENCES prefetch_plans (info_hash, file_index) ON DELETE CASCADE
) WITHOUT ROWID;
