-- Titles a profile was asked to rate and would not. The question itself is
-- not kept: it is made from what was finished here lately. `season` is the
-- last one of a series that it was asked after, so that the end of a later
-- one may ask again. It is -1 for a movie, which is asked about once.
CREATE TABLE rating_declines (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    season INTEGER NOT NULL CHECK (season >= -1),
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, catalog_id)
) WITHOUT ROWID;
