-- How long a provider's answers take, the slowest lately: Play does not
-- wait for one that is slower than its wait.
ALTER TABLE provider_health ADD COLUMN answer_ms INTEGER;
