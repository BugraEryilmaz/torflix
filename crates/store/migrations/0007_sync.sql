-- Optional watch sync. A profile links to at most one space. Its
-- credential lives in the OS keyring, never here.
CREATE TABLE sync_links (
    profile_id INTEGER PRIMARY KEY REFERENCES profiles (id) ON DELETE CASCADE,
    server TEXT NOT NULL,
    space TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    -- Paused links keep their queue and send nothing.
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- Until the viewer reviews the first merge, nothing is uploaded.
    reviewing INTEGER NOT NULL DEFAULT 1 CHECK (reviewing IN (0, 1)),
    -- The space revision last read, for a conditional request.
    etag TEXT,
    linked_ms INTEGER NOT NULL,
    last_success_ms INTEGER,
    last_error TEXT,
    failures INTEGER NOT NULL DEFAULT 0
);

-- The last record the space returned for each work, applied or waiting
-- for its title to be saved here.
CREATE TABLE sync_versions (
    profile_id INTEGER NOT NULL REFERENCES sync_links (profile_id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    revision INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    position_ms INTEGER NOT NULL,
    duration_ms INTEGER,
    watched INTEGER NOT NULL CHECK (watched IN (0, 1)),
    activity_ms INTEGER NOT NULL,
    -- The revision and generation local progress last matched. NULL until
    -- the record is applied, which waits while a change or conflict holds
    -- the work or its title is not saved here.
    applied_revision INTEGER,
    applied_generation INTEGER,
    PRIMARY KEY (profile_id, key)
) WITHOUT ROWID;

-- Changes not yet acknowledged, oldest first. A sent change keeps its
-- operation ID and base until the space answers it.
CREATE TABLE sync_outbox (
    id INTEGER PRIMARY KEY,
    profile_id INTEGER NOT NULL REFERENCES sync_links (profile_id) ON DELETE CASCADE,
    op TEXT NOT NULL UNIQUE,
    key TEXT NOT NULL,
    generation INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('progress', 'reset')),
    position_ms INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER,
    completed INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
    watched INTEGER NOT NULL DEFAULT 0 CHECK (watched IN (0, 1)),
    activity_ms INTEGER NOT NULL,
    -- The revision it was sent from, once sent.
    base INTEGER
);

CREATE INDEX sync_outbox_by_key ON sync_outbox (profile_id, key, id);

-- Works where this device and the space disagree, waiting for the viewer.
-- This device's side is its current progress.
CREATE TABLE sync_conflicts (
    profile_id INTEGER NOT NULL REFERENCES sync_links (profile_id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    revision INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    position_ms INTEGER NOT NULL,
    duration_ms INTEGER,
    watched INTEGER NOT NULL CHECK (watched IN (0, 1)),
    activity_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, key)
) WITHOUT ROWID;
