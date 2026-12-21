-- Transform lists are settings of the library, apart from feeds and entries.
ALTER TABLE library_changes ADD COLUMN transforms INTEGER NOT NULL DEFAULT 0;

CREATE TRIGGER transform_added AFTER INSERT ON transforms
BEGIN UPDATE library_changes SET transforms=transforms+1; END;
CREATE TRIGGER transform_changed AFTER UPDATE ON transforms
BEGIN UPDATE library_changes SET transforms=transforms+1; END;
CREATE TRIGGER transform_removed AFTER DELETE ON transforms
BEGIN UPDATE library_changes SET transforms=transforms+1; END;
