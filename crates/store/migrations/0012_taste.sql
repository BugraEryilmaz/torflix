-- More that a profile can say of a title: an opinion in a word (1 disliked,
-- 2 neutral, 3 liked, 4 loved) that no precise rating is made from; that it
-- is not to be suggested again; and that it is not to be suggested for so
-- many days. What was said before stays as it was. SQLite cannot change a
-- CHECK, so the table is made anew.
CREATE TABLE title_marks_new (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL CHECK (tmdb_id > 0),
    season INTEGER NOT NULL DEFAULT -1 CHECK (season >= -1),
    episode INTEGER NOT NULL DEFAULT -1 CHECK (episode >= -1),
    what TEXT NOT NULL
        CHECK (what IN ('rating', 'seen', 'stopped', 'opinion', 'hidden', 'later')),
    value INTEGER NOT NULL CHECK (value >= 0),
    at_ms INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL,
    sent INTEGER NOT NULL DEFAULT 0 CHECK (sent IN (0, 1)),
    name TEXT,
    year INTEGER,
    PRIMARY KEY (profile_id, kind, tmdb_id, season, episode, what)
) WITHOUT ROWID;
INSERT INTO title_marks_new
    SELECT profile_id, kind, tmdb_id, season, episode, what, value, at_ms, changed_ms, sent, name,
           year
    FROM title_marks;
DROP TABLE title_marks;
ALTER TABLE title_marks_new RENAME TO title_marks;
-- Marks of these kinds that a newer device shared were passed over so far:
-- read what the space has once more, which changes nothing else.
UPDATE sync_links SET marks_revision = 0;

-- What Home's shelves are called, where their place does not say it.
CREATE TABLE pick_shelves (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    shelf TEXT NOT NULL,
    title TEXT NOT NULL,
    PRIMARY KEY (profile_id, shelf)
) WITHOUT ROWID;

-- Days on which a suggestion stood on Home and was not opened. It makes room
-- for others; it says nothing against the title. This stays on the device.
CREATE TABLE exposures (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb_id INTEGER NOT NULL,
    day INTEGER NOT NULL,
    PRIMARY KEY (profile_id, kind, tmdb_id, day)
) WITHOUT ROWID;

-- Answers to blind comparisons of two ways to suggest. They are not taste:
-- nothing is suggested from them. This stays on the device.
CREATE TABLE comparisons (
    id INTEGER PRIMARY KEY,
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL,
    left_method TEXT NOT NULL,
    right_method TEXT NOT NULL,
    -- JSON: [{"kind", "id", "name"}] of each side.
    left_titles TEXT NOT NULL,
    right_titles TEXT NOT NULL,
    vote TEXT NOT NULL CHECK (vote IN ('left', 'right', 'both', 'neither', 'skip'))
);
CREATE INDEX comparisons_by_profile ON comparisons (profile_id, at_ms);

-- TMDB's numbers of series the catalog knows only by their IMDb number, as
-- TMDB gave them. 0 is one it does not have.
CREATE TABLE imdb_links (
    imdb INTEGER PRIMARY KEY,
    tmdb_id INTEGER NOT NULL,
    fetched_ms INTEGER NOT NULL
);
