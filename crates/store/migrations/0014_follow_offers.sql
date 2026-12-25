-- Series a profile said no to following: it turned down the offer, or
-- stopped following. The offer itself is not kept: it is made from the
-- episodes finished here, for as long as it is not answered.
CREATE TABLE follow_declines (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, catalog_id)
) WITHOUT ROWID;

-- Stopping left no trace until now, but a series was followed when an
-- episode of it was announced ("release:<catalog>:<season>:<number>", and
-- "ready:" alike). One that is not followed any more was stopped on purpose.
INSERT INTO follow_declines (profile_id, catalog_id, at_ms)
    SELECT n.profile_id, c.id, max(n.created_ms)
    FROM notifications n JOIN catalog_titles c ON n.key LIKE n.kind || ':' || c.id || ':%'
    WHERE n.kind IN ('release', 'ready') AND NOT EXISTS (
        SELECT 1 FROM follows f WHERE f.profile_id = n.profile_id AND f.catalog_id = c.id)
    GROUP BY n.profile_id, c.id;
