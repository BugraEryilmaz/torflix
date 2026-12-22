-- A profile's watchlist: movies and series kept to watch later, with when
-- each was put there. It has its own time, because `updated_ms` says when a
-- title was liked, which suggestions weigh.
ALTER TABLE title_feedback ADD COLUMN watchlist_ms INTEGER;
