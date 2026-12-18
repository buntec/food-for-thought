ALTER TABLE feeds ADD COLUMN fetch_interval_seconds INTEGER
    CHECK (fetch_interval_seconds BETWEEN 1 AND 4294967295);
ALTER TABLE feeds ADD COLUMN gone_at INTEGER;
ALTER TABLE feeds ADD COLUMN retry_after_until INTEGER;
