-- Imported torrents. A work is one file of one torrent. The metainfo lives
-- here, outside the disposable cache, so clearing the cache never loses a
-- source or its history, and a magnet resolves only once.

-- Rebuild works to allow torrent works and mark provisional titles. The
-- runner turns foreign keys off around migrations, so dropping the old table
-- leaves the rows that refer to it alone.
CREATE TABLE works_v2 (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('local', 'torrent')),
    title TEXT NOT NULL,
    -- Derived from a file or release name and not yet confirmed.
    provisional INTEGER NOT NULL DEFAULT 1 CHECK (provisional IN (0, 1)),
    created_ms INTEGER NOT NULL
);
INSERT INTO works_v2 (id, kind, title, provisional, created_ms)
    SELECT id, kind, title, 1, created_ms FROM works;
DROP TABLE works;
ALTER TABLE works_v2 RENAME TO works;

CREATE TABLE torrents (
    info_hash TEXT PRIMARY KEY CHECK (length(info_hash) = 40),
    name TEXT NOT NULL,
    -- The complete .torrent, with any trackers from the magnet link.
    metainfo BLOB NOT NULL,
    added_ms INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE torrent_files (
    work_id INTEGER PRIMARY KEY REFERENCES works (id) ON DELETE CASCADE,
    info_hash TEXT NOT NULL REFERENCES torrents (info_hash),
    file_index INTEGER NOT NULL CHECK (file_index >= 0),
    path TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    UNIQUE (info_hash, file_index)
);
