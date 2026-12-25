-- The trailers and teasers TMDB lists for a title, as a JSON array, and when
-- it was asked. NULL for a title saved before they were asked for: its page
-- asks when it is opened.
ALTER TABLE catalog_titles ADD COLUMN videos TEXT;
ALTER TABLE catalog_titles ADD COLUMN videos_ms INTEGER;
