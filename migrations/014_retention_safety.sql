-- Seek directly to expired arrivals without reading article bodies.
CREATE INDEX entries_by_age ON entries(feed_id,fetched_at);

-- Start a full grace period for any pre-existing tombstones.
ALTER TABLE entry_identities ADD COLUMN last_seen_at INTEGER;
UPDATE entry_identities SET last_seen_at=unixepoch() WHERE last_seen IS NOT NULL;
DROP INDEX tombstones;
CREATE INDEX tombstones ON entry_identities(feed_id,last_seen_at,last_seen)
    WHERE last_seen IS NOT NULL;
DROP TRIGGER expired;
CREATE TRIGGER expired AFTER DELETE ON entries
BEGIN
    UPDATE entry_identities SET last_seen=(SELECT generation FROM feeds WHERE id=OLD.feed_id),
        last_seen_at=unixepoch()
    WHERE id=OLD.id;
END;
