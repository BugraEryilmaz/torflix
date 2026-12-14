-- One private space per viewer profile.
CREATE TABLE spaces (
    id INTEGER PRIMARY KEY,
    -- The ID devices see.
    public_id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    -- Grows with every applied change.
    revision INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL
);

-- A paired device. Only the SHA-256 digest of its credential is kept.
CREATE TABLE devices (
    id INTEGER PRIMARY KEY,
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash BLOB NOT NULL UNIQUE,
    paired_ms INTEGER NOT NULL,
    last_seen_ms INTEGER
);

CREATE INDEX devices_by_space ON devices (space_id);

-- Single-use invitation codes, by digest.
CREATE TABLE invitations (
    code_hash BLOB PRIMARY KEY,
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    expires_ms INTEGER NOT NULL,
    used_ms INTEGER
) WITHOUT ROWID;

-- The current watch state of each work in a space.
CREATE TABLE records (
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    revision INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    position_ms INTEGER NOT NULL,
    duration_ms INTEGER,
    watched INTEGER NOT NULL CHECK (watched IN (0, 1)),
    activity_ms INTEGER NOT NULL,
    PRIMARY KEY (space_id, key)
) WITHOUT ROWID;

-- The result of each applied operation, so a retried request returns it
-- again instead of applying twice. Kept for 30 days.
CREATE TABLE receipts (
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    op TEXT NOT NULL,
    result TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (space_id, op)
) WITHOUT ROWID;

CREATE INDEX receipts_by_age ON receipts (at_ms);
