-- Find one article among thousands that share an ID or link.
CREATE INDEX identities_by_evidence ON entry_identities(feed_id,title_date,body);
