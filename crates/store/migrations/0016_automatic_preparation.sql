-- How much of an episode is prepared follows how the viewer watches the
-- series, unless they choose a number of minutes. The numbers saved until now
-- were chosen without that choice: every profile starts from it. This runs
-- once, so a number chosen afterwards stays.
UPDATE profile_settings
    SET json = json_remove(json, '$.prepare_minutes')
    WHERE json_valid(json);

-- When the profile last opened the series' page. A series left alone for
-- months gets less prepared. Not kept before, so NULL until it is opened.
ALTER TABLE follows ADD COLUMN opened_ms INTEGER;

-- What gives way first when the cache is short of room, lowest first
-- (`Rank` in torflix-core). NULL while there is no room for the plan at all.
ALTER TABLE prefetch_plans ADD COLUMN rank INTEGER DEFAULT 2;
