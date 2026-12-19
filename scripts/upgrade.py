"""Create an offline pre-release library just before migration 016."""
from pathlib import Path
import sqlite3
import sys

path = Path(sys.argv[1])
path.touch(mode=0o600, exist_ok=False)
with sqlite3.connect(path) as db:
    # Ubuntu 22.04 ships SQLite 3.37, before unixepoch() was built in.
    if sqlite3.sqlite_version_info < (3, 38):
        db.create_function("unixepoch", 0, lambda: 0)
    db.create_function("fft_text", 2, lambda text, html: text or "")
    for number in range(1, 16):
        db.executescript(next(Path("migrations").glob(f"{number:03}_*.sql")).read_text())
    db.execute("PRAGMA user_version=15")
    db.execute("INSERT INTO folders(name) VALUES ('Before upgrade')")
    db.execute("""INSERT INTO feeds(url,source,config,folder_id,next_fetch_at)
                  VALUES ('https://example.invalid/rss','feed','null',1,NULL)""")
