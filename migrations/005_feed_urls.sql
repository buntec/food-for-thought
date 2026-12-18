-- Historical URLs inherit the subscription's source and config.
CREATE TABLE feed_urls (
    feed_id INTEGER NOT NULL REFERENCES feeds ON DELETE CASCADE,
    url TEXT NOT NULL,
    PRIMARY KEY (url, feed_id)
) STRICT;
CREATE INDEX feed_urls_by_feed ON feed_urls(feed_id);

CREATE TRIGGER remember_feed_url AFTER UPDATE OF url ON feeds
WHEN OLD.url <> NEW.url
BEGIN
    INSERT OR IGNORE INTO feed_urls(url, feed_id) VALUES(OLD.url, OLD.id);
    DELETE FROM feed_urls WHERE url = NEW.url AND feed_id = NEW.id;
END;
