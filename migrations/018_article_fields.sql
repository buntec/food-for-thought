-- Definitions outlive individual observations, including an entirely empty feed.
CREATE TABLE feed_fields (
    feed_id INTEGER NOT NULL REFERENCES feeds ON DELETE CASCADE,
    key TEXT NOT NULL CHECK (octet_length(key) BETWEEN 3 AND 129),
    kind TEXT NOT NULL CHECK (kind IN ('number','text','boolean','timestamp')),
    label TEXT NOT NULL CHECK (octet_length(label) BETWEEN 1 AND 128),
    PRIMARY KEY (feed_id,key),
    UNIQUE (feed_id,key,kind)
) STRICT, WITHOUT ROWID;

-- STRICT ANY preserves the SQLite storage class (including numeric-looking text).
-- The composite reference forbids reading a previous type under a new declaration.
CREATE TABLE entry_fields (
    entry_id INTEGER NOT NULL,
    feed_id INTEGER NOT NULL,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    value ANY NOT NULL,
    CHECK (CASE kind
        WHEN 'number' THEN typeof(value)='real' AND abs(value)<=1.7976931348623157e308
        WHEN 'text' THEN typeof(value)='text' AND octet_length(value) BETWEEN 1 AND 1024
        WHEN 'boolean' THEN typeof(value)='integer' AND value IN (0,1)
        WHEN 'timestamp' THEN typeof(value)='integer' AND value BETWEEN -210866760000 AND 253402300799
        ELSE 0 END),
    PRIMARY KEY (entry_id,key),
    FOREIGN KEY (feed_id,entry_id) REFERENCES entries(feed_id,id) ON DELETE CASCADE,
    FOREIGN KEY (feed_id,key,kind) REFERENCES feed_fields(feed_id,key,kind) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX fields_by_value ON entry_fields(feed_id,key,value,entry_id);

CREATE TRIGGER field_declared AFTER INSERT ON feed_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER field_changed AFTER UPDATE ON feed_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER field_removed AFTER DELETE ON feed_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER value_added AFTER INSERT ON entry_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER value_changed AFTER UPDATE ON entry_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
CREATE TRIGGER value_removed AFTER DELETE ON entry_fields
BEGIN UPDATE library_changes SET edited=edited+1; END;
