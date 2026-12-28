-- Devices make spaces themselves. The network address one was made from
-- limits how many come from there; an operator's space has none.
ALTER TABLE spaces ADD COLUMN created_from TEXT;

-- Receipts are cleared one space at a time, oldest first.
DROP INDEX receipts_by_age;
CREATE INDEX receipts_by_age ON receipts (space_id, at_ms);
