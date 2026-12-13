-- Profiles, local works, per-profile progress and settings.

CREATE TABLE profiles (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
        CHECK (length(trim(name)) BETWEEN 1 AND 40),
    created_ms INTEGER NOT NULL,
    last_used_ms INTEGER
);

-- One movie or episode, shared by every profile.
CREATE TABLE works (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('local')),
    title TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);

-- A work played from a file on a local volume.
CREATE TABLE local_files (
    work_id INTEGER PRIMARY KEY REFERENCES works (id) ON DELETE CASCADE,
    path TEXT NOT NULL UNIQUE,
    size INTEGER NOT NULL CHECK (size >= 0)
);

CREATE TABLE progress (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    work_id INTEGER NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    position_ms INTEGER NOT NULL DEFAULT 0 CHECK (position_ms >= 0),
    duration_ms INTEGER CHECK (duration_ms > 0),
    watched INTEGER NOT NULL DEFAULT 0 CHECK (watched IN (0, 1)),
    watched_ms INTEGER,
    last_played_ms INTEGER,
    -- Bumped by explicit marks, so checkpoints from older playback are ignored.
    revision INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_id, work_id)
) WITHOUT ROWID;

CREATE INDEX progress_recent ON progress (profile_id, last_played_ms DESC);

CREATE TABLE watch_events (
    id INTEGER PRIMARY KEY,
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    work_id INTEGER NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    kind TEXT NOT NULL
        CHECK (kind IN ('started', 'stopped', 'completed', 'marked_watched', 'marked_unwatched')),
    position_ms INTEGER,
    at_ms INTEGER NOT NULL
);

CREATE INDEX watch_events_by_work ON watch_events (profile_id, work_id, at_ms);

-- Validated JSON. Unknown fields are ignored and missing ones take defaults.
CREATE TABLE profile_settings (
    profile_id INTEGER PRIMARY KEY REFERENCES profiles (id) ON DELETE CASCADE,
    json TEXT NOT NULL
);

CREATE TABLE device_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL
);
