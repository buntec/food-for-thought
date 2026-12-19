CREATE VIRTUAL TABLE entries_fts USING fts5(title, author, body,
    tokenize='unicode61 remove_diacritics 2');

INSERT INTO entries_fts(rowid,title,author,body)
SELECT id,fft_text(title,0),fft_text(author,0),fft_text(content,1) FROM entries;

CREATE TRIGGER search_insert AFTER INSERT ON entries BEGIN
    INSERT INTO entries_fts(rowid,title,author,body)
    VALUES (new.id,fft_text(new.title,0),fft_text(new.author,0),fft_text(new.content,1));
END;

CREATE TRIGGER search_update AFTER UPDATE OF title,author,content ON entries
WHEN old.title IS NOT new.title OR old.author IS NOT new.author OR old.content IS NOT new.content BEGIN
    UPDATE entries_fts SET title=fft_text(new.title,0),author=fft_text(new.author,0),
        body=fft_text(new.content,1) WHERE rowid=new.id;
END;

CREATE TRIGGER search_delete AFTER DELETE ON entries BEGIN
    DELETE FROM entries_fts WHERE rowid=old.id;
END;
