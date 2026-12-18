-- A deleted folder may still be referenced by an open tab or pending discovery.
-- Preserve all current assignments and never reuse a deleted ID.
CREATE TABLE reader_folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0)
) STRICT;
INSERT INTO reader_folders(id, name) SELECT id, name FROM folders;
DROP TABLE folders;
ALTER TABLE reader_folders RENAME TO folders;
