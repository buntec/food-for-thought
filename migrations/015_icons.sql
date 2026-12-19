-- The images a feed names for itself, as a JSON array, best first. Forget the validators of existing feeds
-- once, as a 304 would never tell.
ALTER TABLE feeds ADD COLUMN icon_urls TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(icon_urls));
UPDATE feeds SET etag=NULL, last_modified=NULL
    WHERE source='feed' AND (etag IS NOT NULL OR last_modified IS NOT NULL);

-- Small checked copies, shared by all feeds with the same icon.
CREATE TABLE icons (
    hash TEXT PRIMARY KEY,
    mime TEXT NOT NULL,
    -- Pixels of the original's longer side, very large for an SVG.
    size INTEGER NOT NULL,
    data BLOB NOT NULL
) STRICT;

-- Apart from feeds, so that looking for an icon never touches a feed's state.
-- A row without a hash is a feed without a usable icon.
CREATE TABLE feed_icons (
    feed_id INTEGER PRIMARY KEY REFERENCES feeds ON DELETE CASCADE,
    hash TEXT REFERENCES icons,
    checked_at INTEGER NOT NULL,
    next_check_at INTEGER NOT NULL
) STRICT;
CREATE INDEX feeds_by_icon ON feed_icons(hash);

CREATE TRIGGER icon_removed AFTER DELETE ON feed_icons WHEN OLD.hash IS NOT NULL
BEGIN
    DELETE FROM icons WHERE hash=OLD.hash
        AND NOT EXISTS (SELECT 1 FROM feed_icons WHERE hash=OLD.hash);
END;
CREATE TRIGGER icon_changed AFTER UPDATE OF hash ON feed_icons WHEN OLD.hash IS NOT NEW.hash
BEGIN
    DELETE FROM icons WHERE hash=OLD.hash
        AND NOT EXISTS (SELECT 1 FROM feed_icons WHERE hash=OLD.hash);
    UPDATE library_changes SET feeds=feeds+1;
END;

-- A feed can change these on every fetch. Check at most once a day.
CREATE TRIGGER icon_source_changed AFTER UPDATE OF url, site_url, icon_urls ON feeds
WHEN OLD.url<>NEW.url OR OLD.site_url IS NOT NEW.site_url OR OLD.icon_urls<>NEW.icon_urls
BEGIN
    UPDATE feed_icons SET next_check_at=min(next_check_at, checked_at+86400)
    WHERE feed_id=NEW.id;
END;
