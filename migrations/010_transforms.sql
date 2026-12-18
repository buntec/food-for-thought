ALTER TABLE entry_identities ADD COLUMN publisher_hash BLOB;

CREATE TABLE tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0)
) STRICT;

CREATE TABLE entry_tags (
    entry_id INTEGER NOT NULL REFERENCES entries ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags ON DELETE CASCADE,
    origin TEXT NOT NULL DEFAULT 'manual' CHECK (origin='manual' OR origin GLOB 'transform:?*'),
    PRIMARY KEY (entry_id, tag_id, origin)
) STRICT, WITHOUT ROWID;
CREATE INDEX entries_by_tag ON entry_tags(tag_id, entry_id);

CREATE TABLE transforms (
    feed_id INTEGER REFERENCES feeds ON DELETE CASCADE,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    config TEXT NOT NULL CHECK(json_valid(config) AND json_type(config)='object'),
    UNIQUE(feed_id,position)
) STRICT;
CREATE UNIQUE INDEX global_positions ON transforms(position) WHERE feed_id IS NULL;
