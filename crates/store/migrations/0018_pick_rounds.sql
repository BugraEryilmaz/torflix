-- What a profile's shelves were last made from, so that they are not made
-- again at each start: a round reads the model and the catalog of series,
-- which are large. As JSON, for whoever makes them. This stays on the device.
CREATE TABLE pick_rounds (
    profile_id INTEGER PRIMARY KEY REFERENCES profiles (id) ON DELETE CASCADE,
    round TEXT NOT NULL
);
