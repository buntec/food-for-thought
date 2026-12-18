ALTER TABLE feeds ADD COLUMN custom_title TEXT;
CREATE INDEX feeds_by_folder ON feeds(folder_id);

-- Keep the immutable feed key on the small state rows so filtered pages
-- and sidebar counts can skip article payloads entirely.
CREATE UNIQUE INDEX entry_feed_key ON entries(feed_id,id);
DROP INDEX entries_by_feed;
CREATE TABLE reader_state (
    entry_id INTEGER PRIMARY KEY,
    feed_id INTEGER NOT NULL,
    read_at INTEGER,
    starred_at INTEGER,
    FOREIGN KEY (feed_id,entry_id) REFERENCES entries(feed_id,id) ON DELETE CASCADE
) STRICT;
INSERT INTO reader_state
SELECT e.id,e.feed_id,s.read_at,s.starred_at
FROM entry_state s JOIN entries e ON e.id=s.entry_id;
DROP TABLE entry_state;
ALTER TABLE reader_state RENAME TO entry_state;
CREATE INDEX state_by_feed ON entry_state(feed_id,entry_id);
CREATE INDEX unread ON entry_state(entry_id) WHERE read_at IS NULL;
CREATE INDEX unread_by_feed ON entry_state(feed_id,entry_id) WHERE read_at IS NULL;
CREATE INDEX starred ON entry_state(entry_id) WHERE starred_at IS NOT NULL;
CREATE INDEX starred_by_feed ON entry_state(feed_id,entry_id) WHERE starred_at IS NOT NULL;
