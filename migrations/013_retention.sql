CREATE TABLE retention (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    policy TEXT NOT NULL,
    revision INTEGER NOT NULL
) STRICT;
INSERT INTO retention VALUES(1,'forever',0);
ALTER TABLE feeds ADD COLUMN retention_policy TEXT;
ALTER TABLE feeds ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;

-- Only tombstones need a clock. Count complete responses, never 304s.
ALTER TABLE entry_identities ADD COLUMN last_seen INTEGER;
UPDATE entry_identities SET last_seen=0 WHERE NOT EXISTS
    (SELECT 1 FROM entries WHERE id=entry_identities.id);
CREATE INDEX tombstones ON entry_identities(feed_id,last_seen) WHERE last_seen IS NOT NULL;
CREATE TRIGGER expired AFTER DELETE ON entries
BEGIN
    UPDATE entry_identities SET last_seen=(SELECT generation FROM feeds WHERE id=OLD.feed_id)
    WHERE id=OLD.id;
END;
CREATE INDEX expirable ON entry_state(feed_id,entry_id)
    WHERE read_at IS NOT NULL AND starred_at IS NULL;
