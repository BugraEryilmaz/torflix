-- Episodes a profile asked to download that no source is known for yet. The
-- background searches for each of them, and its download starts once a
-- source is found.
CREATE TABLE wanted_downloads (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    season INTEGER NOT NULL CHECK (season >= 0),
    episode INTEGER NOT NULL CHECK (episode >= 0),
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, catalog_id, season, episode)
) WITHOUT ROWID;
