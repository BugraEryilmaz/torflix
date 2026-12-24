-- The season and number an episode's releases carry, when the catalog
-- numbers it otherwise: the broadcast schedule and TMDB may split a series
-- into seasons differently. NULL when they are its own.
ALTER TABLE catalog_episodes ADD COLUMN release_season INTEGER;
ALTER TABLE catalog_episodes ADD COLUMN release_number INTEGER;
