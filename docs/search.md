# Search

In a list, press `/` or tap **Search entries**, type your terms and submit.
Search keeps the current feed or folder and the Unread, All or Starred tab.
Choose **All feeds** and **All** for the whole library. Switch tabs or feeds
to narrow results. Use **Sort by date** for newest first and **Clear** to
return to the list. The search and order are in the address, so Back works.
Mark all read is unavailable during search.

```sh
fft search 'railway café'
fft search '北京' --folder 3 --unread --date
fft search 'author name' --starred --limit 5 --json
```

The [CLI](cli.md#search-articles) and [API](api.md#reading) use the same
SQLite FTS5 index. Each term must occur somewhere in the title, author or
plain article text. A highlighted excerpt shows one matching passage.
Relevance uses BM25 with weights of 8 for title, 3 for author and 1 for body.
Date means publication, falling back to update then fetch time. Newer arrival
IDs break ties in either order.

## Matching limits

- Whitespace separates terms. Each is a literal token sequence. Quotes,
  operators and wildcards have no query syntax. Punctuation generally acts
  as a separator, so `C++` can match `C` and `ice-cream` matches adjacent
  tokens. Empty, punctuation-only and over-64-term queries return no rows.
- SQLite unicode61 folds case and removes many Latin accents, so `cafe`
  finds `café`. There is no general Unicode normalization, transliteration,
  stemming, spelling correction or prefix matching.
- fft separates Han characters, kana, Hangul syllables and Thai characters
  before indexing and querying. This lets `北京` match inside `北京市`.
  Consecutive tokens can also match across spaces and punctuation. There
  is no dictionary segmentation. Combining marks, script variants and
  scripts outside these ranges can need different or longer search terms.
- The index uses stored, transformed content. The bounded article parser
  decodes entities and skips scripts, styles and hidden subtrees. Extremely
  deep, large or slow fragments can be cut short. Attributes and remote
  linked pages are outside the body index.

## Measurement

After building the frontend, run
`cargo test --release --lib search_benchmark -- --ignored --nocapture`.
The test upgrades a database with 300,000 short synthetic HTML articles
across 300 feeds. On the development machine the upgrade including backup
took 1.74 seconds. The closed database grew from 88,674,304 to 173,834,240
bytes (84.6 to 165.8 MiB), excluding the separate backup.

| Query | Matches | Relevance | Date |
| --- | ---: | ---: | ---: |
| alpine | 3,000 | 4.4 ms | 5.1 ms |
| railway | 300,000 | 100.8 ms | 52.8 ms |

Times average five first-page searches for 50 hits including excerpts on
the same connection. They exclude HTTP, rendering and CLI startup. Longer
articles and more varied vocabulary can cost considerably more space.
