CREATE TABLE folders (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0)
) STRICT;

CREATE TABLE feeds (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL,
    source TEXT NOT NULL,
    config TEXT NOT NULL CHECK (json_valid(config)),
    folder_id INTEGER REFERENCES folders ON DELETE SET NULL,
    title TEXT,
    site_url TEXT,
    etag TEXT,
    last_modified TEXT,
    source_state TEXT NOT NULL DEFAULT 'null' CHECK (json_valid(source_state)),
    next_fetch_at INTEGER DEFAULT 0,
    last_success_at INTEGER,
    error_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    UNIQUE (source, url, config)
) STRICT;
CREATE INDEX feeds_due ON feeds(next_fetch_at);

-- An identity without a corresponding entry is a tombstone.
CREATE TABLE entry_identities (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    feed_id INTEGER NOT NULL REFERENCES feeds ON DELETE CASCADE,
    UNIQUE (feed_id, id)
) STRICT;

CREATE TABLE entry_keys (
    feed_id INTEGER NOT NULL,
    key TEXT NOT NULL,
    entry_id INTEGER NOT NULL,
    PRIMARY KEY (feed_id, key, entry_id),
    FOREIGN KEY (feed_id, entry_id) REFERENCES entry_identities(feed_id, id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX keys_by_entry ON entry_keys(entry_id);

CREATE TABLE entries (
    id INTEGER PRIMARY KEY,
    feed_id INTEGER NOT NULL,
    url TEXT,
    title TEXT,
    author TEXT,
    published_at INTEGER,
    updated_at INTEGER,
    content TEXT,
    fetched_at INTEGER NOT NULL DEFAULT (unixepoch()),
    FOREIGN KEY (feed_id, id) REFERENCES entry_identities(feed_id, id) ON DELETE CASCADE
) STRICT;
CREATE INDEX entries_by_feed ON entries(feed_id, id);

CREATE TABLE entry_state (
    entry_id INTEGER PRIMARY KEY REFERENCES entries ON DELETE CASCADE,
    read_at INTEGER,
    starred_at INTEGER
) STRICT;
