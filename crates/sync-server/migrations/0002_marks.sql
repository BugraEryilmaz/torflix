-- What viewers say of titles: ratings, titles watched elsewhere and titles
-- they stopped. The newest of each kind on a title stands. They count their
-- own revisions, so that devices from before them see no change.
ALTER TABLE spaces ADD COLUMN marks_revision INTEGER NOT NULL DEFAULT 0;

CREATE TABLE marks (
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    what TEXT NOT NULL,
    -- 0 when it was taken back.
    value INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (space_id, key, what)
) WITHOUT ROWID;

CREATE INDEX marks_by_revision ON marks (space_id, revision);
