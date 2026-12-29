-- The viewer's own settings, such as their languages, as JSON. The one
-- changed last stands.
CREATE TABLE settings (
    space_id INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    changed_ms INTEGER NOT NULL,
    PRIMARY KEY (space_id, name)
) WITHOUT ROWID;
