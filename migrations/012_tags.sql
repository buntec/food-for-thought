-- Remember explicit removals even while a transform stops emitting the tag.
CREATE TABLE removed_tags (
    entry_id INTEGER NOT NULL REFERENCES entries ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags ON DELETE CASCADE,
    PRIMARY KEY (entry_id, tag_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX removals_by_tag ON removed_tags(tag_id);

-- A null destination means the user deleted the tag.
CREATE TABLE transform_tag_names (
    name TEXT PRIMARY KEY,
    tag_id INTEGER REFERENCES tags ON DELETE SET NULL
) STRICT;
INSERT INTO transform_tag_names SELECT name,id FROM tags;

CREATE TRIGGER tag_added AFTER INSERT ON tags
BEGIN
    INSERT INTO transform_tag_names VALUES(new.name,new.id)
        ON CONFLICT(name) DO UPDATE SET tag_id=new.id;
    UPDATE library_changes SET edited=edited+1;
END;
CREATE TRIGGER tag_renamed AFTER UPDATE OF name ON tags
BEGIN
    INSERT INTO transform_tag_names VALUES(new.name,new.id)
        ON CONFLICT(name) DO UPDATE SET tag_id=new.id;
    UPDATE library_changes SET edited=edited+1;
END;
CREATE TRIGGER tag_deleted AFTER DELETE ON tags
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER tagged AFTER INSERT ON entry_tags
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER untagged AFTER DELETE ON entry_tags
BEGIN UPDATE library_changes SET edited=edited+1; END;
