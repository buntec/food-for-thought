-- One row per library. Triggers roll back with the change and cover CLI writes.
CREATE TABLE library_changes (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    feeds INTEGER NOT NULL,
    added INTEGER NOT NULL,
    edited INTEGER NOT NULL,
    flags INTEGER NOT NULL,
    refreshed INTEGER NOT NULL,
    failed INTEGER NOT NULL
) STRICT;
INSERT INTO library_changes VALUES (1,0,0,0,0,0,0);

CREATE TRIGGER feed_added AFTER INSERT ON feeds
BEGIN UPDATE library_changes SET feeds=feeds+1; END;
CREATE TRIGGER feed_changed AFTER UPDATE ON feeds
BEGIN UPDATE library_changes SET feeds=feeds+1; END;
CREATE TRIGGER feed_removed AFTER DELETE ON feeds
BEGIN UPDATE library_changes SET feeds=feeds+1; END;
CREATE TRIGGER folder_added AFTER INSERT ON folders
BEGIN UPDATE library_changes SET feeds=feeds+1; END;
CREATE TRIGGER folder_changed AFTER UPDATE ON folders
BEGIN UPDATE library_changes SET feeds=feeds+1; END;
CREATE TRIGGER folder_removed AFTER DELETE ON folders
BEGIN UPDATE library_changes SET feeds=feeds+1; END;

CREATE TRIGGER entry_added AFTER INSERT ON entries
BEGIN UPDATE library_changes SET added=added+1; END;
CREATE TRIGGER entry_changed AFTER UPDATE ON entries
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER entry_removed AFTER DELETE ON entries
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER flags_changed AFTER UPDATE ON entry_state
WHEN OLD.read_at IS NOT NEW.read_at OR OLD.starred_at IS NOT NEW.starred_at
BEGIN UPDATE library_changes SET flags=flags+1; END;

-- Both success (including 304) and failure explicitly set error_count.
CREATE TRIGGER refresh_result AFTER UPDATE OF error_count ON feeds
BEGIN UPDATE library_changes SET refreshed=refreshed+1, failed=failed+(NEW.error_count>0); END;
