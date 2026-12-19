# Search

In a list, press `/` or tap **Search entries**, type your terms and submit.
Search keeps the current feed, folder or tag and the Unread, All or Starred tab.
Choose **All feeds** and **All** for the whole library. Switch tabs, feeds or tags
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

## Upgrade and storage

The first start after upgrading can take a while. fft backs up the database,
extracts plain text and builds the index for all existing entries. FTS5 keeps
its own copy of that text alongside the token index, so the database can more
than double in size. Allow additional space for the backup and temporary
write-ahead log.

## Measurement

After building the frontend, run
`cargo test --release --lib search_benchmark -- --ignored --nocapture`.
The test upgrades 300,000 synthetic HTML articles across 300 feeds. Each
body has eight paragraphs of 50 words drawn from a skewed 30,000-word
vocabulary. Every tenth article uses 400 unspaced Han characters instead.
All articles have a common heading and one in 100 has an extra keyword.

On the development machine the upgrade including backup took 51.8 seconds.
The closed database grew from 1,264,070,656 to 3,048,701,952 bytes
(1.18 to 2.84 GiB, about 2.4 times the original size), excluding the backup.

| Query | Matches | Relevance | Date |
| --- | ---: | ---: | ---: |
| alpine | 3,000 | 34.4 ms | 93.6 ms |
| railway | 300,000 | 149.0 ms | 412.7 ms |

Times average five first-page searches for 50 hits including excerpts on
the same connection. They exclude HTTP, rendering and CLI startup. Longer
articles and more varied vocabulary can cost considerably more space.
