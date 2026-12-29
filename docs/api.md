# Reader API

All routes below are relative to `/api`. The [listener rules](architecture.md#access) apply.
Use JSON for requests with bodies, except for POST /opml. Timestamps are Unix seconds. Render metadata as text
and validate link schemes before navigation.

The wire types live in [api.generated.ts](../frontend/src/api.generated.ts).
After changing the Rust structs, run `just api-types` and commit the result.
The Rust test suite checks the file byte for byte.

## Signing in and out

| Request | Body | Result |
| --- | --- | --- |
| GET /health | | Health. `password` says whether this listener uses one. Offer sign-out only then |
| POST /login | The password as text, up to 1 KiB | 204 and the session cookie, 401 for a wrong password, 408 if the password takes over 10 seconds to arrive, or 429 after [too many attempts](configuration.md#listeners) |
| POST /logout | | 204. Ends the session on the server and removes the cookie |

Without a valid session, all other requests to a `password` listener return 401, including GET /health. POST /logout
returns 204 even then, so it can be repeated. Other sessions stay signed in. The session's
[live updates](#live-updates) end within a second.
The reader also tells the browser's other tabs directly, so that they drop the library even if they are offline.
Other listeners have neither /login nor /logout and return 404.

## Subscriptions

| Request | Body | Result |
| --- | --- | --- |
| GET /feeds | | Feed[] including unread counts and refresh status |
| GET /icons/{icon} | | The image named by a feed's `icon`. Its address changes with its content, so browsers keep it |
| GET /folders | | Folder[] including unread counts and empty folders |
| POST /folders | FolderName | FolderId, reusing an existing trimmed name |
| PUT /folders/{id} | FolderName | 204 after rename, `conflict` for another folder's name |
| DELETE /folders/{id} | | 204, moves feeds out of the folder |
| GET /opml | | The library as an OPML file, as from [`fft export`](cli.md#export-opml) |
| POST /opml | The file's bytes, up to 16 MiB | ImportReport, as from [`fft import`](cli.md#import-opml) |
| POST /feeds | AddFeed | Subscription. With `selectors`, follows the page itself. With `plugin`, uses a source plugin |
| POST /feeds/preview | CssPage | CssPreview of what CSS selectors find on a page. Stores nothing |
| PUT /feeds/{id} | FeedSettings | 204, supply custom_title, folder_id and fetch_interval_seconds. Null clears a field |
| PUT /feeds/{id}/url | FeedUrl | Subscription, after finding a working feed there |
| PUT /feeds/{id}/config | CssSelectors, or a plugin's options | 204, after a successful fetch with them |
| DELETE /feeds/{id} | | 204, also deletes articles and their state |
| POST /feeds/{id}/refresh | | RefreshResult. Takes RefreshQuery parameters |
| POST /folders/{id}/feeds | FolderFeeds | 204, adds and removes feeds in one transaction. Leaves unknown feeds alone, and feeds to remove that are no longer in this folder |
| POST /folders/{id}/refresh | | RefreshResult[] |
| POST /feeds/refresh | | RefreshResult[] |

Use `custom_title ?? title ?? url` for display. Publisher updates preserve custom titles.
The CLI uses the same preference for list and entry summaries.
A null `icon` means that no usable [site icon](ingestion.md#site-icons-task-232) is known. Show a placeholder of the same size.
The `source` field is `feed` for built-in feeds, `css` for pages followed through CSS selectors or `plugin:NAME` for Luau feeds.
The same URL can have several subscriptions with different sources or options.
`config` has a `css` feed's CssSelectors with null for those not used, a plugin feed's options, or null for
built-in feeds. Options can hold secrets, such as tokens.

Import reports invalid feeds in the result. A file that isn't well-formed OPML returns `invalid_opml`
with the line in its message, and imports nothing. New feeds have no articles until the scheduler
fetches them, starting right away.

Submit a feed or site URL. A missing folder returns 404 before discovery.
Both the CLI and API default bare hosts to HTTPS and remove fragments. A single match subscribes
immediately with the first articles. An existing subscription returns its ID with
`created: false` and keeps its current settings. Discovery checks current and former
subscription URLs before fetching, including on redirects. Existing subscriptions
remain selectable and use the stored display title. For `kind: "choices"`, show the
candidates in order, including any errors. No subscription has been created yet.
POST the chosen URL and desired folder ID to /feeds.

### Pages without a feed

Send `selectors` to /feeds/preview to see what they find, then the same `url` and `selectors` to
POST /feeds to subscribe, which fetches the page again. The [CLI guide](cli.md#follow-an-html-page-with-css-selectors)
explains each selector. Leave out `title`, `date` or `content`, or use null, if they aren't needed. An empty
string is an invalid selector. This skips discovery and never returns `choices`.

A preview has the total `count`, the first ten `matches` in page order, and `warnings` about skipped items and
missing details. `excerpt` is the start of the content as plain text, at most 300 characters like the title. It's null if
nothing was found and empty for content without text, such as an image. Show all of it as text.

Both requests return `bad_selector` with HTTP 422 if a selector is invalid, matches no items or
finds no usable link. The error's `selector` names the one to correct and is missing if none is at fault, such as
for a page that is nested too deeply. `message` has the details. Refreshing such a feed returns the same code.
The same page with other selectors is another subscription.

### Source plugins

Send `plugin` with the name of an installed [source plugin](plugins.md) and its options in `config`, which
defaults to `{}`, to POST /feeds, as `fft add URL --plugin NAME --config JSON` does. This skips discovery and never
returns `choices`. The same URL and options, compared after rounding numbers as the CLI does, return the
existing subscription with `created: false`. Otherwise the options are checked against the plugin's declaration before
its `fetch` hook runs, and a mistake returns `invalid_request` with the CLI's message: a missing file or `fetch` hook,
repeated, undeclared or missing options, wrong types and `config.url`, which fft supplies. A failed first fetch
returns the error codes of any fetch and subscribes to nothing. `selectors` together with `plugin`, or `config`
without it, is `invalid_request`. GET /plugins lists the plugins and their options.

### Changing and refreshing feeds

To correct a feed's address, PUT a feed or site URL to /feeds/{id}/url. Discovery works as
for a new subscription, including `choices` to pick from and PUT again. The address changes
only together with a successful fetch, so a failed attempt leaves the subscription as it was.
Articles, their state and the feed's settings stay. Another subscription's URL returns
`conflict`, as does a change of the feed's address by another client during the request.
Plugin and CSS feeds return `unsupported`. If discovery leads to the feed's current
address, this acts as a refresh of that feed, including its publisher's retry deadline. The old address can be followed again.

To change a `css` feed's selectors or a plugin feed's options, PUT the whole new `config` to /feeds/{id}/config:
CssSelectors, or the options object. It is checked as when subscribing, with the same messages. Try selectors with
POST /feeds/preview and the feed's `url` first. The change takes effect only together with a successful fetch with
the new config, so a failure leaves the feed as it was and isn't recorded as its error. Articles that the new
config still finds keep their state, the others stay, and the feed's name, folder, interval and transforms stay.
Another subscription with the same source, URL and config returns `conflict`, as does a change of the feed by
another client during the request. A built-in feed returns `unsupported`. The publisher's retry deadline still
applies (`rate_limited`), and the current config again acts as a refresh. `fft source` does the same.

A null fetch_interval_seconds uses the default of one hour. Changing it reschedules healthy feeds.

Refresh waits for the scheduler's manual attempt. Inspect each result's error even on
HTTP 200. A skipped rate-limited feed includes its persisted retry_at deadline.
Batch refreshes run up to eight jobs at once, subject to the shared four-request
limit per host. They skip gone feeds and return results in ascending feed ID order.
A storage failure for one feed produces an internal error for that item and the
other attempts continue. The request stays open until the batch finishes.
To show progress, refresh feeds one by one with `batch=true`, which skips gone feeds as a batch does.
Without it the request is a named retry and probes them. A result's `error.problem` is set only
if a fetch failed, and null if the feed was skipped. A `gone` code can mean either.
Disconnecting may cancel outstanding attempts. On shutdown the server stops
starting batch jobs and cancels pending manual fetches. Cancelled attempts
return a result with error code `busy`. Interrupted subscription discovery
returns HTTP 409 with the same code. Writes already in progress drain normally.

## Reading

GET /entries/{id} returns EntryDetail with `entry` metadata and `content_html`.
Only insert that field as an HTML fragment in a normal HTML article container.
Keep metadata in text nodes. A missing body is null and a fully stripped body
can be empty. Missing or deleted entries return 404. Reading leaves state unchanged.
[`fft show`](cli.md#show-an-article) prints the same metadata and fragment, through
`Storage::article` and `Article::content_html` in `src/article.rs`.

The server rebuilds the stored original on every detail request. It preserves
article structure, direction, list numbering and code. MathML becomes escaped
alternative text or formula text. Forms lose their controls and wrapper.
Scripts, publisher styling and hidden subtrees are removed. Control characters
other than line breaks and tabs become spaces, so that `fft show` can print
the same fragment to a terminal.

Relative URLs resolve against the first usable entry, site or feed URL.
Article and entry URLs use HTTP(S) without credentials. Only explicit anchor
links also accept mailto. Links open with `target="_blank"` and
`rel="noopener noreferrer"`. Frames, video and audio become links to a
validated source when available. Inside an existing link, media becomes a
text label and the surrounding link keeps its destination. No players or
objects embed.

Only images embed. The browser loads them directly with lazy loading and no
referrer. After an unusable or missing src, the server tries srcset, data-src
and data-srcset in order, emitting one validated URL. It checks up to 32
candidates per list and skips URL inputs over 16 KiB. Positive integer image
dimensions up to 4096 are retained. Hidden and tiny images are filtered
heuristically. Other images can still track readers.

Two article jobs can run at once. To bound malformed HTML expansion the parser
checks every 64 input bytes or less. It stops at 192 parser handles (including
open elements and active formatting), 40,000 nodes, an 8 MiB attribute budget
or one second of parsing. Serialization stops at a token boundary after reaching
16 MiB. These thresholds can be exceeded by the last chunk or token. The reader
may receive a partial article. Keep a link to the original available.

GET /entries takes EntryQuery parameters. Combine feed_id, folder_id, tag_id, unread and
starred by intersection. Omit either boolean to accept both states, or send true
or false. Limit defaults to 50 and ranges from 1 to 200. [`fft entries`](cli.md#list-articles)
and `fft search` take the same filters, built by `EntryFilter` in `src/feeds/state.rs`.

Pass `q` for [full-text search](search.md), optionally with `date=true`.
Search pages use relevance or date order. Render each entry's `excerpt` as
plain text, highlighting odd array indices. On subsequent pages also pass
`next_score` as `score` together with `before`. For new matches only, pass
`after` with the previous arrival snapshot as an exclusive lower ID bound.
The server recomputes the cursor entry’s relevance using current index statistics
and falls back to the saved score if that entry disappears or stops matching.
Edits and changes in corpus statistics can still reorder results between requests.

By default, entries are sorted by descending arrival ID. Keep the first EntryPage's snapshot.
For subsequent pages send that snapshot, the same filters and the previous
next_before as before. Stop at null. The snapshot bounds arrivals across the
whole library, including backdated items. State, deletions and folder membership
remain live. Start a fresh list to include later arrivals.

PATCH /entries/state takes StateChange with 1–1000 IDs and at least one of read
or starred. Send a single ID in the array for one article. Omitted flags are
preserved. One transaction updates the surviving entries and skips missing IDs.
The updated count includes each distinct existing ID once, even if it already
had the requested state. An entirely stale selection returns zero.

POST /entries/lookup takes EntryLookup with 1–1000 IDs and returns their current
Entry metadata by descending ID. It omits missing IDs. Use it to refresh rows
that may no longer match the list's filter.

POST /entries/mark-read takes MarkRead. Pass the original snapshot and repeat
any feed_id, folder_id, tag_id, starred and [field predicates](#article-fields) in the JSON body. Query parameters
and explicit null filters are rejected. Omitting those filters marks the
whole library through that snapshot. The result counts newly read entries.

`fft read`, `unread`, `star` and `unstar` [do the same](cli.md#read-and-star-articles)
from the command line, through the same core functions in `src/feeds/state.rs`.

### Article fields

`GET /entries?feed_id=12&limit=1` returns the feed's stored `field_definitions` on
the page, even when no articles match. A feed with no declarations returns
`{}`. Without `feed_id` the catalog is omitted. For example, a page might include

```json
{
  "field_definitions": {
    "hackernews.points": {"label":"Points","type":"number"},
    "hackernews.comments": {"label":"Comments","type":"number"}
  }
}
```

In lists (including search), detail and lookup, each Entry can include
`"fields":{"hackernews.points":125,"hackernews.comments":0}`. Missing keys
are absent. If all are missing, the entire property is absent. Values are JSON
numbers, strings, booleans or integer Unix seconds. Use the declaration to
distinguish numbers and timestamps. Keep zero and false. A page reads values,
catalog and metadata together, without loading plugin files.

For a single feed, supply `predicates`, `sort` or both. Encode each as one JSON
query parameter. This example gets unread stories with at least 100 points
and 20 comments, most discussed first.

```js
const predicates = [
  { key: "hackernews.points", test: { at_least: 100 } },
  { key: "hackernews.comments", test: { at_least: 20 } }
]
const sort = { key: "hackernews.comments", type: "number", descending: true }
const filters = { feed_id: "12", unread: "true", predicates: JSON.stringify(predicates) }
const ranked = { ...filters, sort: JSON.stringify(sort) }
const page = async params => {
  const response = await fetch("/api/entries?" + new URLSearchParams(params))
  if (!response.ok) throw await response.json()
  return response.json()
}
const first = await page(ranked)
if (first.next_cursor) {
  const next = await page({ ...ranked, snapshot: first.snapshot, cursor: first.next_cursor })
}
```

Use 1–16 predicates. Each has a qualified key and exactly one test. All tests
and ordinary filters intersect before paging. Missing values fail every test,
including `not_equal`. See [comparison rules](ingestion.md#querying-fields-t517).

| Type | Test names | Example test |
|---|---|---|
| number | `number_eq`, `not_equal`, `less`, `at_most`, `greater`, `at_least`, `between` | `{"between":[0,2.5]}` |
| timestamp | `timestamp_eq`, `before`, `after`, `during` | `{"during":[1704067200,1735689599]}` |
| boolean | `boolean_eq` | `{"boolean_eq":false}` |
| text | `text_eq`, `contains`, `prefix` | `{"prefix":"Ask HN:"}` |

Ranges include both ends. Text matches are literal and case-sensitive.
Sort by one key, breaking ties by arrival ID in the same direction. Missing
values follow, newest first in either direction. Predicates alone use newest
arrival first. Both modes return `next_before: null`. Pass the opaque
`next_cursor` unchanged with the first snapshot and the same filters and sort.
Stop when it is absent. Combining these modes with `q`, `date`, `score`, `after`
or `before` returns 400 `invalid_request`, as do malformed or mismatched
cursors, unknown keys, wrong types and invalid tests.

To detect **later matching arrivals** regardless of rank, repeat the filters
without sort, cursor or snapshot. This also works for a sort without predicates.

```js
const latest = await page({ ...filters, limit: 1 })
const hasArrivals = latest.entries.some(entry => entry.id > first.snapshot)
```

Values stay live. A cursor retains its boundary even if that article changes
or disappears. Edits can move IDs across it in either direction. Deduplicate
by ID and offer a fresh ranking on an `entries` event even with zero arrivals.
Refresh visible values with lookup and recheck the feed catalog.

For **POST /entries/mark-read**, repeat the predicates as an array in the JSON
body with the original feed, other scope constraints and first snapshot.
Here the snapshot was 60. Leave out sorting and paging parameters.

```json
{
  "feed_id": 12, "snapshot": 60,
  "predicates": [
    {"key":"hackernews.points","test":{"at_least":100}},
    {"key":"hackernews.comments","test":{"at_least":20}}
  ]
}
```

Only currently matching unread articles through that cutoff change. The
writer validates keys and types again. Empty, null, malformed or stale
predicates fail with `invalid_request` (400 or 422) and change nothing.
Never retry with constraints removed. Omit `predicates` only for an action
without field filters.

## Tags

GET /tags returns Tag objects in name order. Each has id, name and count
(distinct entries, including read entries). Entry metadata includes tag_ids.
Tag changes send an `entries` event. Refresh the catalog as well as the list
and open article on these events.

PATCH /tags accepts one TagChange. These are separate request bodies.

```jsonl
{"action":"add","name":"Local","ids":[41,42]}
{"action":"remove","name":"Local","ids":[42]}
{"action":"rename","id":3,"name":"City"}
{"action":"merge","id":3,"into":7}
{"action":"delete","id":7}
```

Success returns 204. Add creates missing names. Add and remove take 1–1000
IDs and fail atomically on missing entries. Missing IDs or removal of an
unknown tag return 404. Duplicate names on rename return 409. See the
[plugin interaction rules](ingestion.md#tag-edits).

## Transforms and plugins

| Request | Body | Result |
| --- | --- | --- |
| GET /transforms | | Transform[], the global list in order |
| PUT /transforms | Transform[] | 204 after replacing the global list |
| GET /feeds/{id}/transforms | | Transform[], the feed's own list in order |
| PUT /feeds/{id}/transforms | Transform[] | 204 after replacing the feed's list |
| GET /plugins | | PluginInfo[], the installed plugins and their assignments, in name order |

These do what [`fft transforms`](cli.md#transforms) and [`fft plugin list`](cli.md#develop-a-plugin) do,
through the same code. [Entry transforms](ingestion.md#entry-transforms-task-210) explains how the lists run:
global transforms first, then the feed's own, on new and changed articles only.

Both list GETs return an `X-Transform-Revision` header from the same transaction as the array.
Keep it as a string with the list that opened the editor. Send it unchanged in the same header
on PUT, including when clearing the list. A background reload must never replace the revision of
an unsaved edit. A malformed or repeated header returns 400 `invalid_request`. Older clients
can omit it and retain whole-list replacement with checks only from the start of validation.

One library-wide revision covers both scopes, including CLI writes, identical replacements of
nonempty lists and managed plugin file changes. A stale revision returns 409 `conflict`.
Keep the draft, load the current list and let the reader resolve the changes before saving again.
The server checks again in the write transaction before changing assignments or stored values.

A PUT replaces the whole list. Send `[]` to clear it. Each Transform has the plugin's `name` and its options in
`config`, which defaults to `{}`. The body goes through the same checks as `fft transforms --set`: it must be a JSON
array of objects without repeated fields, and each plugin file must load, have a transform hook and declare the
options given. `config.url` is supplied by fft. A rejected list returns `invalid_request` and leaves the stored
list as it was. The message is the CLI's. It names `transform N` if the Nth assignment is at fault, and has
spaces for control characters. A missing feed returns 404 before the plugins are checked. Saving never
backfills articles. Removing the last use or changing field types can immediately delete
[stored values](ingestion.md#stored-fields-t516). Options can hold secrets, such as tokens.

To read a plugin's declaration, fft runs the top level of its file in the [plugin sandbox](architecture.md#plugins),
as the CLI does. These routes never call a `fetch` or `transform` hook. GET /plugins loads every `.lua` file in
the config directory's `plugins` folder. The [CLI inventory](cli.md#develop-a-plugin) describes
`description`, `origin`, file state, version, host approvals and reasons blocking installation or removal.
Treat origin URLs as private. `hooks` has `fetch` for a
source and `transform` for a transform, or both. `config` declares the options by name, with type `string`,
`number` or `boolean`, ending in `?` if optional. `fields` maps qualified article keys such as
`scores.points` to their [declarations](plugin-api.md#articlefield) with `type` and `label`. It is empty if no
fields are declared or the plugin cannot load. `feeds` lists where it is assigned: a source subscription has
the hook `fetch`, a transform the hook `transform`, and the global list has `global: true` and a null `id`.
`problems` has broken files, assignments to missing files or hooks, options that no longer match and the
last refresh errors of the feeds that use the plugin. A broken file has a null `api_version`. Show problems as
text. A missing file still has an inventory row if assigned, used as a source or recorded by fft.

Changes to either list send a `transforms` [live update](#live-updates), from the CLI too. Assignments and
problems also change with `feeds` and `refresh` events. Managed installs, updates and removals also send `transforms`. Manual file edits can occur without an event.

### Plugin files

| Request | JSON body | Result |
| --- | --- | --- |
| POST /plugins/inspect | InspectRequest with either `{"source":"…"}` or `{"url":"…"}` | Inspection |
| POST /plugins/check-update | CheckUpdateRequest with `name` | Inspection for that name from its recorded URL |
| POST /plugins/install | InstallRequest with `candidate` and optional `overwrite` | 204 after install or update |
| POST /plugins/remove | RemoveRequest with `name` and `version` | 204 after removal |

The normal Host, Origin and authentication checks apply. Inspect and install accept up to 2 MiB of JSON
to allow for escaping. The other two accept 2 KiB. Larger bodies return 413 `invalid_request`.
Source is limited to 256 KiB of valid UTF-8 after decoding. For a browser file, decode the bytes
strictly and preserve any byte order mark and line endings. No route takes a server path, edits code
or tests arbitrary hooks. The server downloads only on explicit inspection or update check,
using the [CLI's URL rules](cli.md#install-update-or-remove-a-plugin). An update must keep the installed name.

Review the Inspection before confirming. Treat source, origins and feed URLs as private and render them
as text. Only install trusted plugins. They can drop articles or send their contents to approved hosts.

- `candidate` holds the exact source, SHA-256 `hash`, name, origin, update flag and opaque token.
  `manifest` has the description, hooks, options, fields and normalized hosts to approve.
- `installed` is the current PluginInfo even when `state` is `missing`. Compare the declaration with
  the installed one. `changed` compares file bytes. Highlight `new_hosts` even if the bytes match.
  A null `approved_hosts` means unmanaged and an empty array denies all requests.
- `uses` lists every global assignment, feed assignment and source subscription, including imports.
  Each has a `usage` and a nullable compatibility `problem`. Stored option values stay private.
  `losses` lists each affected feed and key, previous type, replacement type (null for removal)
  and count of stored values at risk on reconciliation. Installing alone never assigns or reconciles.
  Compatible source subscriptions can resume on refresh. Transforms run on new or changed articles.

For both install and update, send only the original `candidate` and the overwrite choice.
The server rechecks the bytes and declaration without another download. A changed candidate,
approval, destination, use or loss requires a new review. Respect `install_blocked`. For
`overwrite_required`, send `overwrite: true` only after explicit replacement confirmation.
It cannot override a stale review or a blocked destination.

For removal, require a null `remove_blocked` and confirm the exact opaque `version` displayed by GET /plugins.
A `record:` prefix means **forget the install record only** for a missing or linked plugin.
Confirm that separately. Any link and target stay intact, and the linked code can then use all
its declared hosts. fft never replaces or unlinks a symbolic link.

Stale, blocked, unconfirmed replacement and in-use operations return 409 `conflict`. For a plugin
currently in use, `ApiError.uses` lists the blocking uses found in the removal transaction.
Reload inventory and review again before retrying, including after a server error that may have
occurred late in publication. Invalid source and changed update names return `invalid_request`.
Bad URLs return `invalid_url`. Transport failures and unsuccessful HTTP responses from the
plugin host return 502 `fetch_failed`. Check `problem` for the reason, such as `not_found`,
`server_error` or `rate_limited`, and respect `retry_after_seconds` when present.
File and install record I/O failures return 500 `internal` with the filesystem diagnostic in
`message`. The server logs that diagnostic too. A file that changes while fft reads it
requires another review and returns 409 `conflict`.

### Fill in fields from stored articles

POST /feeds/{id}/extract-fields accepts an `ExtractionRequest` JSON object and returns an `ExtractionPage`.
Only a named `"apply": true` can save changes. Positional arrays are rejected.
It runs one assigned transform on the articles already in the library, with the
[same rules as the CLI](ingestion.md#stored-article-extraction-t523). No fetching, network,
plugin storage, edits to article text or tags, or article removal. Omitted values leave existing fields alone.

1. Preview with `{"plugin":"scores","limit":5}`. Omitting `apply` or sending `false` saves nothing.
   Show the examples and keep the opaque `token`. Previewing more pages is optional.
2. To save, start again at the first page with `{"plugin":"scores","limit":5,"apply":true,"token":"…"}`.
   Each request evaluates current articles. A token covers the plugin and assignment across pages,
   without freezing the articles or the example values.
3. Send the token on every apply, continuation and retry. For the next page add `before` equal to
   the last response's `next_before` (exclusive arrival ID, newest first). Stop on null.
   If `retryable` is true, **retry the original request**, including its original `before` or absence.
   Discard the failed attempt's counts. Earlier pages remain saved.

The limit defaults to 5 and must be 1 to 10. The CLI's 8 MiB input budget can end a page sooner.
The manifest and each article run sequentially with up to two seconds each. Allow 30 seconds
per request (pass `limited()` to the reader's `send`). A 25-second deadline covers the queue and
evaluation. If the deadline expires, the server starts shutting down during this work, or a
worker fails to load the declaration after the token matches, fft returns `busy` (409) without
saving. Retry the same page when the server is available. A restart invalidates the token.

Disconnecting or shutting down cancels queued and running evaluations. A write already
dispatched can still commit the whole page. After a lost response repeat the same request
to check the current values.

The report keeps `feed_id`, `plugin`, `preview`, `updated`, `skipped`, `failed`, `entries` and
`next_before` from the CLI. Each article counts once. In preview, updated means it would change.
Each entry has `id`, the stored `title` (or “Untitled”), `status` and a stable `code`.

| Status | Code | Details |
| --- | --- | --- |
| updated | `updated` | `fields` maps changed qualified keys to values |
| skipped | `unchanged`, `no_values`, `drop_ignored` | `reason` explains why |
| failed | `plugin_error` | `error` explains field validation failures and worker limits. Plugin-raised errors show only a generic message and the line when available. Undeclared keys are hidden to protect option values. Other articles can succeed |
| failed | `page_conflict` | An article changed during apply. Nothing on this page was saved. Proposed updates become failures with an `error` and the page has `retryable: true` |

A missing feed returns `not_found`. A missing required token or invalid limit or cursor returns
`invalid_request`. An initial preview also returns `invalid_request` if the plugin isn't assigned
exactly once across the two lists or its fields are missing or differ from the catalog.
A mismatched token, changed plugin file, transform list change anywhere in the library or server
restart requires a **fresh preview** (`conflict`, 409). Managed plugin installs, updates and
removals also invalidate previews, even when the source bytes stay the same. This takes precedence over revalidating
a changed assignment. Only saved changes send an [entries event](#live-updates), with zero arrivals.

## Tailscale

GET /tailscale returns TailscaleStatus, which says whether the reader is available
[on the tailnet](remote-access.md#tailscale). PUT TailscaleSwitch to turn it on or off. The choice survives restarts.
The answer comes right away, with `starting` while Tailscale is set up, so poll GET about once a second until that changes.

| `state` | Meaning |
| --- | --- |
| `off` | Turned off |
| `starting` | Being set up, usually for a second or two |
| `on` | Available at `url` for the users in `logins`. `qr` is a QR code of `url` |
| `problem` | Not available. Show `problem.message` as text, and `problem.link` if it isn't null |

While there is a `problem`, fft tries again by itself with pauses of up to a minute. Keep polling, as it may go away.
PUT `{"enabled":true}` again to try right now. After `https_disabled`, setup usually continues within seconds of
enabling HTTPS on the linked page.

| `problem.code` | Cause |
| --- | --- |
| `missing`, `outdated` | No usable `tailscale` command |
| `stopped`, `signed_out`, `needs_approval` | Tailscale isn't connected |
| `https_disabled` | The tailnet has no HTTPS certificates |
| `permission` | fft's user may not change the Tailscale setup |
| `no_owner` | The machine is tagged and the config allows nobody |
| `no_port` | All ports fft would use are taken |
| `failed` | Anything else, with Tailscale's own words in the message |

`qr` has the code's rows from top to bottom, with `1` for dark and `0` for light. It holds only the URL. Show it dark
on light in every color scheme, with a light margin of four modules, or many phones can't read it.

Turning it off from a device on the tailnet works, and ends that device's connection after the answer.
There are no live updates about this state.

## Errors

Library errors return ApiError. Choice.error and RefreshResult.error use the
same object on failure and null on success. Branch on the stable code. Display
message only as plain text. Its wording can change. For failed fetches, `problem` says what
went wrong in a form to base advice on. Feed.problem does the same for last_error.
`local_host` means that fft refused to connect to [a private network](configuration.md#feeds-on-your-own-network).
Plugin failures other than rate limits are `other`. For rate_limited, a known
Retry-After delay appears in retry_after_seconds, rounded up to whole seconds
and capped at seven days like the scheduler.
For a refresh skipped because the deadline is still active, use the result's
retry_at Unix timestamp instead. Storage diagnostics stay in the server log.

Use invalid_request for input
errors, invalid_url, not_feed or bad_selector to correct a subscription, not_found to reload
stale data and conflict for duplicate names. Handle listener errors by HTTP
status before decoding JSON, including 401 for sign-in and 403 for policy denials.

## Query check

Run `cargo test --release --lib reader_plans -- --ignored --nocapture` after
building the frontend. This generates 300,000 entries in 300 feeds and 30 folders
and prints SQLite plans and timings. Page timings average 20 SQL executions and
exclude HTTP and JSON. Folder filters can use a temporary sort across feed IDs.
The inner limit bounds article lookups to the requested page plus one.

## Live updates

Open one same-origin `new EventSource("/api/events")` per visible reader.
Other clients must send `Accept: text/event-stream`, or get status 406.
With HTTP/1.1, browsers typically allow about six connections per origin across
all tabs. Each stream holds one connection and enough tabs can stall API calls.
Close the stream and cancel pending retries when a tab becomes hidden or the
reader unmounts. Reopen on visibility and use the initial reload to catch up.
Sharing one stream across tabs also works.

Parse `message.data` as JSON using `LibraryEvent` from `frontend/src/api.generated.ts`.
Use `onmessage` for all types. The stream carries hints. Fetch current details
through the reader API and coalesce invalidations arriving together.

| JSON example | Reader action |
|---|---|
| `{"type":"reload"}` | Clear transient fetch indicators and reload library queries, including the first page with a fresh snapshot. |
| `{"type":"feeds"}` | Refresh feeds, folders and counts. Invalidate lists affected by a move, rename or removal. Invalidate cached article details if the feed’s `url` or `site_url` changes. |
| `{"type":"entries","added":3}` | Refresh lists, article details and counts. Offer a fresh first page for arrivals. Zero added can mean field catalog or value changes, other edits or deletions. |
| `{"type":"state"}` | Refresh read and starred flags in lists and article details. Recheck filtered lists and unread counts. Covers bulk writes. |
| `{"type":"transforms"}` | Refresh the global and feed transform lists and the plugin inventory. Field declarations and values can disappear immediately on removal. |
| `{"type":"fetch","feed_id":42,"active":true}` | Show activity for this feed. False ends it, including on cancellation. Applies to scheduled and manual HTTP attempts in this server. |
| `{"type":"refresh","completed":4,"failed":1}` | Four committed results include one failure. Check feeds for error details. Includes CLI refreshes and the first scheduled fetch after import. |

Relative links in articles without a usable entry URL can depend on the
site or feed URL. A change to that base can produce a `feeds` event without
an `entries` event because the stored article is unchanged.

Adding a new subscription through `fft add` or `POST /api/feeds` sends
`feeds` and, if articles were inserted, `entries`. Do not wait for a `refresh`
event after adding a feed.

Every connection starts with reload, including automatic reconnects.
A slow consumer that overruns the shared buffer also gets reload and resumes
with new events. There is no replay or Last-Event-ID requirement. Progress
is advisory and can start or finish while disconnected. Counts cover changes
across the library between samples. They can include work unrelated to the
current request. Use the HTTP response for a particular batch.

An idle stream carries a named `ping` event every 15 seconds. It does not reach
`onmessage`. Replace the stream after about 40 seconds without any event, since
a connection lost to sleep or a network change may never report an error.

The usual listener rules and [connection limits](configuration.md#connection-limits) apply. The pings keep
an idle stream open. Password streams recheck the session before
sending updates and every second while idle. Disable response buffering on
any reverse proxy.

In the error handler, check the source's `readyState`.

- For `EventSource.CONNECTING`, let the browser retry.
- For `EventSource.CLOSED`, the browser has stopped retrying. Probe
  `GET /api/health`. On 401 return to sign-in. On 403 stop and check listener
  policy. Otherwise, even if the probe fails, create a new EventSource after
  a delay with exponential backoff. Reset the delay on success. Only retry
  while the reader is visible and mounted.

## Entry retention

POST `/retention` with optional `feed` (ID, omitted for library default),
`policy` and `confirm`. Omit policy to inspect. Send `forever`, `days:N`,
`count:N` (positive integer), or `inherit` (feeds only) for a preview.
The result includes `current` and `default_policy` before the change,
`count`, up to five `examples`, `token` and `saved`. Repeat with the same
feed and policy and the token as `confirm` to save. A stale token returns
409. See [retention rules](ingestion.md#state-and-retention).
