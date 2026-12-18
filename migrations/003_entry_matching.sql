-- Keep enough evidence to distinguish articles even after retention.
ALTER TABLE entry_identities ADD COLUMN title_date BLOB;
ALTER TABLE entry_identities ADD COLUMN body BLOB;
ALTER TABLE entry_keys ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;
