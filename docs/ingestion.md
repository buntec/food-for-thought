# Feed ingestion contract

How sources, scheduling, entry identity and retention work, and what code that builds on them must respect.
See also the [architecture](architecture.md). Update this file when the behavior changes.

Tasks and epics are named by their oodi numbers: E28 is the server API, E30 and E31 are plugins and scraping,
and E32 is library management with retention. Tasks 193 to 197 built ingestion.

## Calling a source

Use `fft_core::feeds` and the methods on `Storage`. All timestamps are integer Unix seconds. `ensure_folder` trims Unicode whitespace and rejects blank names. Use `folders()` for IDs and names, and `entries(feed_id)` for live articles in integer ID order with read/starred timestamps. Pass an optional folder ID to `add_feed`. The subscription is unique by source, URL and serialized JSON config. Use the same source name and config for built-in subscriptions across import and CLI (use `"feed"` and JSON null). `feeds`, `feed` and `remove_feed` use stable integer IDs. Unsubscribing drops the feed's entries, state and identities.

1. The scheduler coordinates refreshes of existing subscriptions. Inside the scheduler, load the feed. Select the adapter by `FeedConfig.source`. Pass `&feed.config` (URL, source and JSON config) and `&feed.state` (ETag, Last-Modified and opaque JSON) to `Source::fetch`. Await it outside the database. The boxed Send future supports dynamic dispatch with a common associated error type. The built-in adapter returns `FetchError` as described below.
2. The adapter owns host services. PluginSource uses the sandboxed Luau runtime and translates hook results to feed data. No SQL handles cross this boundary. JSON source state starts at null and can carry a cursor.
3. On success the scheduler commits the result with `store_success` and returns the number inserted. Send a complete replacement fetch state, including validators to keep. For 304 send no entries and no details. Supplied details replace title and site URL. Set permanent_url only for a permanent move. If another subscription has the target URL with the same source and config, both subscriptions keep their URLs and the fetch still commits. Reload the feed to see the effective URL. Entries contain original unsanitized content. Missing items in a response remain stored.
4. Success clears errors and records last_success_at atomically with metadata, state and articles. The same transaction advances next_fetch_at. Use the scheduler below for existing subscriptions.

## Scheduling and manual refresh (task 196)

Construct `fft_core::feeds::Scheduler::new(storage.clone(), FeedSource::new(http.clone()))`. Call `scheduler.refresh(feed_id).await?` only for an explicitly named subscription. Use `scheduler.refresh_in_batch(feed_id).await?` for each subscription in refresh-all. Both bypass the normal interval and local exponential backoff but respect the separately persisted retry_after_until deadline. Match `Refresh::Added(count)`, `Refresh::Failed(error)` (already recorded), or `Refresh::Skipped(reason)`. The public `feeds::Skip` reasons are Busy, Missing, Unsupported(source), Disabled, Gone, RetryAt(unix_seconds), Changed (during the fetch) and Cancelled (scheduler shutdown). The scheduler checks named IDs before creating a lock file and rechecks eligibility under the lock. Callers can report Missing without another lookup.

Direct `Source::fetch` does not take the lock. Reserve direct calls for discovery. `add_feed` leaves next_fetch_at at 0 for immediate pickup. `subscribe` stores the initial successful fetch and schedules the next one after the default interval. Import assigns staggered deadlines instead.

`fft refresh` shares one scheduler across up to eight concurrent jobs. It reports each distinct ID once. Busy, RetryAt, Gone, Disabled, Missing and Changed are normal skips in refresh-all. A subscription can change or disappear after enumeration. Every other skip, including any skip for a named ID, counts as a failure. See the [CLI guide](cli.md#refresh) for JSON fields and exit codes.

`fft serve` runs `scheduler.run(shutdown_future)` once after binding all listeners. The server reports active fetches for the lifetime of the claimed feed lock once a fetch begins. Migration 009 counts committed results via updates of error_count, including a reset to zero on every success. Preserve that write even on 304. Shutdown cancels pending scheduled and manual HTTP requests, skips queued batch attempts and drains writes. Standalone CLI refreshes run independently. Job failures are logged and polling continues. A storage failure or panic during a scheduled attempt gives that feed a one-minute in-memory cooldown. Each instance polls SQLite every second, paging past locked or deferred feeds in deadline and ID order. Each tick can start one fetch, even if the result is discarded or its write fails. Up to 16 jobs can be active. Missed ticks do not accumulate. The server schedules `feed`, `css` and sources prefixed with `plugin:`. All use the same scheduler, HTTP client, progress events and shutdown handling. All processes must share the data directory. Keep fetch-ID.lock files in place even after removal. The OS releases locks on exit. No writer transaction spans the network request.

The default success interval is one hour. Use `with_interval(NonZeroU32)` for a different default in seconds across callers. `set_interval(id, Option<NonZeroU32>)` persists an override or clears it and recomputes healthy deadlines from the last success. Errors use exponential backoff with uniform jitter in the upper half of a window starting at two minutes and capped at a day. Retry-After is a minimum even beyond that cap, rounded conservatively for integer timestamps and limited to seven days to avoid indefinite lockouts. Success or an error without a valid Retry-After clears retry_after_until. HTTP 410 sets gone_at, retains the subscription and entries and clears next_fetch_at to NULL. Only explicit refresh can probe a gone feed. Failure keeps it gone. Success including 304 revives it, resets errors and schedules the next fetch.

## The local network (task 222)

A site must not be able to send fft to a service that trusts this machine or its network. `HttpClient` refuses every
address that isn't public, at every hop, unless the host is trusted. `src/network.rs` has the rules, and the
[configuration guide](configuration.md#feeds-on-your-own-network) explains them to users.

- Hosts in `[network] local_hosts` are always trusted. Build clients with `NetworkConfig::client`, not `HttpClient::new`.
- `trusting` and `trusting_url` add hosts that the **user** chose, and only count if the name is local by its spelling. The
  owner of any other name could point it at a local address later. Pass the subscription URL or a plugin's declared hosts.
  Never pass anything from a response, such as a site URL, link, icon or redirect.
- Names are checked when connecting, in the DNS resolver of the client. A check before that could get another answer.
- A refused feed fails with `HttpError::LocalHost`, which clients see as the problem `local_host`. Discovery leaves out links that
  lead to refused hosts, or one click would subscribe to them. Icons skip them.

## Limits on hostile feeds (task 222)

Anything that multiplies or takes the square of its input needs a limit. Besides the 8 MiB for a response:

| What | Limit |
| --- | --- |
| Entries used from one response, in its order | 5000, cut before feed-rs parses them |
| Fields of a JSON Feed | Only those that fft uses. The rest is skipped, as parsed values take up to a hundred times their size |
| Title, before parsing its HTML | 16 KiB |
| Feed authors repeated for entries, as one text | 1 KiB |
| Authors of a JSON Feed item | 64 |
| URL of a feed, entry or candidate, also after resolving it or taken from a GUID | 8 KiB |
| Entry links of one feed | 16 MiB in total, or the feed is rejected |
| Copies of `xml:base` while parsing a feed | 128 MiB in total, or the feed is rejected |
| Nodes of a web page | 500,000 |
| Attributes of a web page, with the copies that HTML repairs make | 64 MiB, counting 64 bytes for each and its text |
| Stored entries compared for one shared ID or link | 500. With more, only an unchanged title, date and content identify an entry |
| Folder path in OPML | 1 KiB. Feeds in deeper folders go to the last one that fits |

In a feed without IDs where more than 500 entries share one link, an edited article counts as a new one. Comparing with only
some of them could overwrite another article and pass on its star.

`FetchResult.truncated` says that a source left out entries. Set it in every source that applies the limit. Such a response
says nothing about the entries it leaves out, so it never counts as a miss for [retention](#state-and-retention).

## Built-in feeds (task 194)

Create one `HttpClient` per process and pass a clone to `fft_core::feeds::FeedSource::new(http.clone())`. Clones share connections and four in-flight GETs per host, including across redirects. Each fetch has a 30-second network budget shared across redirect hops, a 10-second connect timeout, at most ten redirects and an 8 MiB limit on the decompressed response. Waiting for a host permit at any hop does not consume the budget. Use HTTP(S) URLs without embedded credentials.

The built-in source tries feed parsing regardless of MIME type. Discovery reuses the first successful response and resolves links against the final response URL, respecting the HTML base element. The public Source interface still returns `NotFeed` for unrecognized documents. Malformed JSON and recognized XML feed roots stop discovery so a broken feed cannot silently subscribe to an unrelated root feed. Generic XML and JSON MIME types on links with unrelated relations such as API metadata are insufficient to advertise a feed. The plugin host checks declared hosts at **every hop** before sending. Built-in and plugin requests share rate-limit parsing. On a failed hook, `FetchError::Plugin` carries `PluginError.rate_limit`. It preserves the longest Retry-After seen during that invocation, even if the plugin caught the HTTP error. A successful hook remains successful.

Pass the entire stored state back on refresh. The opaque JSON records the URL that issued the validators so a redirect to a different resource cannot receive them. A 200 replaces validators and a 304 keeps any omitted validators. Only the initial uninterrupted sequence of 301/308 moves changes the subscription URL. Dates use feed-rs semantics, including RSS publication time as the default update time. For RSS 0.9x and 2.0 items without a usable link, an absolute HTTP(S) GUID serves as the article URL. This is a heuristic because feed-rs discards the isPermaLink flag, even when explicitly false.

For both site and article links, the adapter prefers untyped, HTML or XHTML alternates over explicitly typed alternatives such as PDF or JSON. A PDF alone is still a usable article link. JSON Feed attachments do not count as article links. Numeric JSON Feed IDs are converted to strings before parsing with feed-rs, preserving integers beyond the 64-bit range.

E28 should render titles as plain text. Ingestion keeps publisher HTML and converts Atom and JSON Feed plain-text bodies and summaries to escaped HTML with line breaks. **Sanitize article HTML when serving.** `Storage::article` and `Article::content_html` in `src/article.rs` do it for both `GET /entries/{id}` and `fft show`. Resolve relative URLs in attributes such as href and src against the first available absolute HTTP(S) URL from the entry URL, then the site URL, then the stored feed URL. Validate resolved URLs as part of sanitization. The stored body has no separate base URL. In particular, xml:base and the final URL of a temporary redirect are unavailable at serving time, so some relative links may resolve differently from the publisher's intent.

The scheduler matches `feeds::FetchError` directly.

- `Temporary(TemporaryError)` covers transport failures, parser worker failures and other statuses, including 404. Apply backoff.
- `RateLimited { status, retry_after }` covers 429 and 503 with Retry-After. The optional Duration is relative to receipt for either seconds or HTTP dates. Use backoff when missing or invalid. Use checked arithmetic when scheduling as the delay comes from the publisher.
- `Gone(status)` requires HTTP 410. A missing page can recover.
- `NotFeed` covers malformed or unrecognized documents. XML with no entries, title, links or feed ID is treated as unrecognized so unrelated RDF will not replace stored metadata. A fetch error never supplies new validators.

## CSS selector subscriptions (task 211)

[CLI setup](cli.md#follow-an-html-page-with-css-selectors) stores source `css`
and a JSON object containing item, link, title, date and content selector strings.
Use `FeedConfig::css` with a normalized URL. It trims selectors before duplicate
checks and stores null for omitted fields. Preview stores nothing. The CLI has it as
a flag and the [API](api.md#pages-without-a-feed) as a route of its own.
Call `FeedSource::fetch_css` with default state for setup to obtain a fetch result
and warnings. Preview displays the selector output without running transforms. Global transforms run on subscription. Subscribe with the usual
duplicate check and atomic initial insert. Scheduled fetches go through `Source`.

The built-in HTTP path handles validators, redirects and status codes. The shared
`scrape` module supplies page decoding, document order, HTML base resolution,
selectors (1024 bytes each) and the Luau date parser. After BOM and HTTP charset,
check the first 1024 bytes for meta charset and http-equiv Content-Type.
CSS parsing checks for excessive nesting every 512 bytes (256 active parser
handles including open elements and formatting). Parsing and extraction share
a five-second cooperative deadline checked between chunks and items. HTML repairs
copy open formatting elements with their attributes, so chunks get smaller while
those hold much text (`fragment::Usage`, shared with the article sanitizer).

Use link text when no title selector was supplied. Try the datetime attribute,
then element text if missing, blank or invalid. Serialize content after selection,
resolving href, src, poster, srcset, data-src and data-srcset against the listing's
final URL and HTML base. Preserve empty placeholders for lazy loading. The reader
still sanitizes this HTML. Limit combined extracted
URL, title and content bytes to 16 MiB because nested items can repeat subtrees.
Leave source IDs unset so resolved links drive standard entry matching.
`TemporaryError::Selector` names the selector to correct, if one is at fault. It triggers normal retry and preserves the previous
validators when the page yields no usable entries.

## Plugin sources (task 209)

The [API reference](plugin-api.md) is the contract for plugin authors. This section covers the host side.

Use `fft add URL --plugin NAME [--config JSON]` or [POST /api/feeds](api.md#source-plugins) with `plugin`,
which share `feeds::subscribe_plugin`. This skips discovery. The normalized
URL, source `plugin:NAME` and serialized options object (default `{}`) identify the
subscription. fft supplies the URL as `ctx.config.url`. Both check for duplicates, then
the options against the plugin's declaration, before calling the hook, and use the same atomic first fetch and insert as built-in
feeds. A failed initial fetch creates no subscription.

Declare options in the plugin table, for example
`config = { topic = "string", limit = "number?", enabled = "boolean?" }`.
Fields are required unless the type ends in `?`. Optional fields can be omitted.
Use JSON strings, finite numbers and booleans. The CLI normalizes numeric options
to Luau precision before checking for duplicates, so `3`, `3.0` and `3e0` identify
the same subscription. Use strings for exact identifiers. Duplicate option names,
null, unknown options and overrides of `url` are errors. Declare up to 128 keys using the plugin name syntax.
Omitting the declaration accepts only the implicit URL. Each subscription fetch
checks the options against the executing file before calling the hook.

Return `{title = "News", site_url = ctx.config.url, entries = {...}}` from `fetch(ctx)`.
Only entries is required. Use a dense array, including `{}` for an empty feed.
Each successful fetch replaces the feed metadata. Each entry can have these fields.

- `id` is the explicit publisher ID as a string. It becomes `Entry.source_id`.
- `url` and the feed's `site_url` must start with `http://` or `https://` followed by a host.
  Omit credentials, backslashes and control characters. Use `el:link("href")` to resolve relative links.
- `title` and `author` are plain text. fft trims feed titles, entry titles and author names
  and collapses runs of whitespace to a single space. The source adapter leaves `id`
  and the original HTML in `content` unchanged.
- `published_at` and `updated_at` are integer Unix seconds in SQLite's displayable
  range (−210866760000 through 253402300799). `ctx.date(string)` accepts RFC 3339,
  RFC 2822 and HTML dates or datetimes. Dates alone mean midnight. Missing
  offsets mean UTC. Seconds are optional for HTML datetimes and numeric offsets
  can use either `+01:00` or `+0100`. Invalid input raises an error.

Include at least one of url, title or content. Omit absent fields or use JSON null.
Blank strings, unknown fields and invalid values fail the whole fetch. Diagnostics
for invalid fields include the one-based entry index. Schema errors point to the
fetch function's definition. JSON conversion errors include the value path, for
example `fetch.entries[2].title`, and the last observed Luau line.
A missing, broken or incompatible plugin records a retryable error. Existing metadata,
articles and reader state survive. Restore the plugin and refresh to recover.

Use `Scheduler::with_plugins(PluginSource::new(plugins, http.clone(), db.clone()))`
on the scheduler built with the same HTTP client. The host handles HTTP validators.
Plugin errors retain their diagnostic and any publisher retry deadline, including
when the hook caught an HTTP error and then returned invalid entries.

## Entry identity

Adapters should pass only explicit publisher IDs in `Entry.source_id`. Watch for IDs synthesized by a parser. Resolve relative links before storage. All keys are feed-local, case-sensitive and trimmed. Blank values count as absent. ID, link and digest occupy separate namespaces.

- The fallback is the exact article URL. Without a link use SHA-256 of the compact JSON array of title, publication second and content, with null for absent fields. Include content only when title is absent. Edits to author and update time never affect this key.
- For every article save two additional SHA-256 digests on the identity, one for the trimmed title and publication second together and one for trimmed content. Missing values are distinct from present ones. This separates items sharing a homepage, a title or even both publisher ID and link. When all four keys agree within a response, keep the last payload.
- Match the whole response against the previous database snapshot. Prefer both publisher ID and fallback, then a unique publisher ID, then fallback alone. Ignore an ID alone if repeated in the response or already shared across stored identities. Within each rank prefer matching title/date and then matching content, including on partial responses. Ties among stored candidates favor the newest integer ID, except that a tied fallback with a supplied ID is deferred.
- Reserve the strongest matches first. Break ties by the incoming key tuple in ascending order, independent of response order. Each saved identity can serve only one distinct incoming item. After reserving all first choices, retry collisions and deferred ties against the remaining identities. This allows an unchanged article to disambiguate an edited neighbor sharing its link. Allocate a new ID if no match remains or a supplied ID still has only a tied fallback. If a previously aliased publisher ID splits off and occurs only once, remove its stale binding so later link moves can follow that ID.
- Integer IDs stand for arrival, and lists show the highest first. Store several new articles of one response from oldest to newest, so that the newest comes first after an import too. This goes by publication (or else update) time if every new article has one, and otherwise by the response in reverse, as publishers list the newest first.
- Each identity keeps the four most recently seen keys **per kind** (publisher ID, URL, linkless digest) and the latest title/date and content digests. This bounds storage even for feeds that regenerate IDs. An evicted alias cannot identify an item on its own.
- Matching is a heuristic. A changed ID with a unique shared link across separate responses looks like an edit to a live article. A unique ID reused in isolation also looks like an edit. If both ID and fallback change, the item can appear as new. When multiple items previously collapsed into one, only one can inherit the old state.

## State and retention

`entry_state` has one row per live entry. NULL read_at or starred_at means false. Change flags with `change_entry_state` and `mark_read` in `src/feeds/state.rs`, which the API and CLI share. `EntryFilter` there narrows lists, searches and bulk marking by feed, folder, tag, unread and starred. None leaves a flag alone. Fetches create state once and never rewrite it.

Retention starts off on new and upgraded libraries. A feed can inherit the
default, keep everything, keep entries for N days since first fetch, or keep
the newest N arrivals by entry ID. The count includes protected entries.
Unread, starred and tagged entries (including plugin tags) are always exempt
from retention. Both the preview and cleanup require at least 24 hours since
the entry was marked read. This gives time to finish an old article or undo
a bulk read. Removing a star or the last tag does not restart that period.
If the entry was read more than a day ago it may expire on the next sweep.
See [the CLI guide](cli.md#entry-retention) for preview and confirmation.

While serving, fft checks once a minute when idle. It selects candidates on
a reader, then checks the policy revision and entry edit and flag counters
under the writer lock. A change skips the batch. Each transaction deletes at
most 32 entries. State, search rows and assignments disappear with the payload.
Age selection starts with a covering range scan of `entries_by_age` on
feed ID and fetch time. This avoids walking article bodies on idle sweeps.
After a full batch, resume by fetch time and ID for age rules or by ID for
count rules. Recheck the effective policy and protections for each batch.
Entries behind the cursor that lose protection wait for the next pass.
Completed feeds stay out of the fast loop while other feeds or the vacuum
still have work.

Keep `entry_identities` and `entry_keys`. An identity with no payload is a tombstone. Refresh can learn more aliases for it but cannot insert another payload for that identity.

Prune a tombstone only after **both** 30 days since deletion or its latest
match and two consecutive misses on nonempty successful responses with
details. Each match resets both conditions. Empty responses, errors, 304s and
responses with more entries than fft uses never count as misses. Migration 014 gives existing tombstones a fresh
30 days. Each successful fetch may prune up to 64 eligible identities and
their keys under the feed lock. A source that republishes a removed item
after pruning may deliver it as a new arrival.

A matching publisher ID can still suppress a deleted item. With an unknown publisher ID, a fallback match to a tombstone additionally requires a matching nonempty title/date fingerprint or matching nonempty content. This lets a new ID at a recycled URL through. With no ID, identical missing metadata also counts, so a bare link stays deleted. If both the ID and supporting evidence change, an expired article can reappear. No article text is retained in these fingerprints.

## Site icons (task 232)

`src/icons.rs` finds the icons that the reader shows beside feed names. It runs only in `fft serve`, so a feed added
with the CLI gets its icon once a server runs. Nothing waits for it: up to four feeds are checked at once through
`HttpClient::background()`, which has its own budget of one request per host and a 10-second timeout. Results and
failures go only to `feed_icons`, never to `feeds`.

**When.** A feed is due once it has been fetched successfully. Claiming it moves its next check to a day later, so
other processes skip it and a crash doesn't repeat at once. The next check is 30 days after an answer, with or without
an icon, and 7 days after the site was out of reach. A changed feed URL, site URL or `icon_urls` brings it forward, but
to no less than a day after the last check, as a feed can change them on every fetch. Correcting a feed's address by
hand drops its icon and checks right away.

**Where.** Read the feed's `site_url`. Without one, read the subscribed page for `css` and plugin feeds. If that page
declares no icon, read the front page of the host. Candidates in order, at most six of them from the page:

1. SVG icons the page declares
2. Declared icons of at least 48 pixels, smallest first. That is sharp for 16 pixels on a phone
3. Declared icons without a size
4. The feed's own (`FeedDetails.icon_urls`, up to two): Atom `icon`, then `logo`, RSS `image`, JSON Feed `favicon`, then `icon`
5. `apple-touch-icon`
6. Declared smaller icons
7. `/favicon.ico`
8. Icons only for dark mode, if nothing else was found

The first one that is actually sharp wins, otherwise the largest. Declared icons may be `data:` URLs. Addresses
and bases over 8 KiB and everything after the first 1024 icon links of a page are ignored, and the same address counts once.

A plugin chooses its feed's `site_url`, so for its feeds the pages, icons and all redirects are limited to the `hosts`
it declares. Other requests are skipped without an error, and tried again after 7 days in case the plugin then declares the host. A plugin whose site keeps its icon on another host needs to
declare that host too.

**Checks.** `src/icons/image.rs` goes by content, not by the declared type. Files are limited to 1 MiB, embedded ones
included. PNG, ICO, GIF, JPEG, WebP and BMP images of 8 to 2048 pixels are decoded with a memory limit and stored as a
new PNG of at most 64 pixels. Empty and very wide images don't count. An SVG is stored as it is if it's well-formed
UTF-8 of up to 128 KiB without entities, deep nesting or many copying elements such as `use`, and has something to
see: a shape, text or embedded image outside of `defs` and the like, or a copy of one. This reads its structure and
doesn't render it, so an SVG that is invisible for another reason, such as its colors, still counts. Its scripts and
links stay in the file. **The headers of `GET /icons/{hash}` make it inert**, also when opened directly: a content
security policy with `sandbox` that allows only inline styles and `data:` images. Never serve or inline these files
any other way.

**Replacing.** A final answer replaces the stored icon, or removes it if the site has none any more. Timeouts, server
errors and refused requests are not final and keep it, unless the icon found is at least as large. Triggers delete an icon that no feed uses and count a changed
icon as a change of feeds, which tells open readers. Migration 015 clears the validators of existing feeds once, as
a 304 would never reveal the icon the feed names.

## CLI subscriptions (task 195)

Use `FeedConfig::builtin(url)` for source `feed` and JSON null. The CLI and API share `FeedConfig::parse_url` to normalize HTTP(S) URLs and remove fragments. Discovery checks `Storage::subscription_id` before each request, including redirect hops. Both add and import recognize current URLs and former URLs recorded in `feed_urls` after permanent redirects, until unsubscribe. The CLI and API call `subscribe_discovered` with a selected result and an optional folder ID. For newly fetched feeds the subscription transaction checks both requested and permanent URLs under the writer lock before inserting the first response and entries atomically. An existing subscription keeps its folder, metadata and schedule. The API stores custom titles separately from publisher metadata. Before recording a permanent redirect to a known subscription, recheck the requested URL under the writer lock. An intervening subscription to that URL takes precedence.

`feeds::discover` checks advertised and guessed URLs against current and former subscription URLs before fetching. An existing subscription remains selectable as `Discovery::Existing { id, permanent }` without a network request to that URL. New feeds return `Discovery::Fetched`. Discovery returns Candidate values with config and result in document order, checking at most 16 candidate links. Preserve advertised failures in the choice list except NotFeed, 404 and 410. Never auto-select a working feed when another candidate failed temporarily. With no candidates, try common paths under the page directory before the origin root. Check all guesses in a directory even if one is already subscribed. Only guessed paths collapse identical details and entries. For feeds added through guessing, the built-in adapter keeps a SHA-256 digest of the parsed details and entries in `source_state.discovery_digest`. A 200 updates it and a 304 preserves it. This allows comparison without fetching existing subscriptions. When no digest is available, keep distinct URLs as choices. The CLI defaults bare hostnames to HTTPS and strips fragments from both input and selection URLs. CLI scripts should prefer `--select URL` over a position because availability can change. The [CLI guide](cli.md) documents the commands and exit statuses.

## Changing a feed's address (task 203)

`fft url` and `PUT /api/feeds/{id}/url` share `feeds::find_address` and `Scheduler::replace_address` in `src/feeds/address.rs`. `find_address` rejects CSS and plugin subscriptions as `Unsupported` (their settings change as [below](#changing-a-subscriptions-selectors-or-options-t271)), then runs `discover_replacement`: discovery that treats the subscription's former URLs as new, so they are fetched. Its current URL comes back as `Existing`. Each client lets the user choose among several candidates and passes one to `replace_address`, with the subscription's URL at discovery (`Addresses::from`), as the CLI's prompt can wait for a long time. A stale choice is a `Conflict`: `replace_url` checks `from` in its transaction, and for the current URL the scheduler checks it under the feed's lock (`refresh_at`, skipping as `Changed`). Otherwise a choice could commit an older fetch over a newer address, or clear a retry deadline. It hands the current URL to `scheduler.refresh_at`, which holds the lock, respects Retry-After and keeps former URLs, and returns that `Refresh` for the client to report. Another subscription's feed is `Taken`. A fetched feed is committed with `Storage::replace_url`, which the server's shutdown may cancel; the refresh handles shutdown itself and is never dropped while it holds the lock. Run global and per-feed transforms with the replacement URL. Recheck publisher matches at commit and report a conflict if a concurrent refresh invalidated the plan. One transaction changes the URL and stores the fetch as a success, which clears errors, a gone mark and any retry deadline. Entries match as on any refresh, so existing articles and their state stay. A fetch of the old URL still in flight is discarded as Changed. Unlike a permanent redirect, this forgets former URLs in `feed_urls`, because the user said the address was wrong.

## Changing a subscription's selectors or options (T271)

A `css` or `plugin:NAME` subscription is identified by its source, URL and serialized config, so its selectors and
options can't be edited like a name. `fft source ID` and `PUT /api/feeds/{id}/config` change them in place and keep
the subscription's ID, articles and their state, folder, name, interval and transforms. They share
`feeds::find_config` and `Scheduler::replace_config` in `src/feeds/source_config.rs`, following the address change above.

- **Input.** The new config replaces the whole stored one, in its stored shape: for `css` the object of `item`, `link`
  and the optional `title`, `date` and `content`, for a plugin the options object. `find_config` loads the feed and
  normalizes the input as `fft add` does (`FeedConfig::css` trims selectors, `PluginSource::parse_config` rounds numbers),
  so that the duplicate check compares the same text. A plugin's options are checked against its declaration first,
  with the same function and messages as subscribing. Source `feed` has nothing to change, `Unsupported`.
- **Identity.** The source and URL stay. The subscription keeps its former URLs in `feed_urls`, as its address didn't
  change, and they identify it with the new config too. So if any of its URLs, current or former, is a current or former
  URL of another subscription with the same source and the new config, the change fails with `Taken(id)`, before
  fetching and again at commit, as two subscriptions may not share a key.
- **Same config.** If the normalized config equals the current one, this is a named refresh (`refresh_at`), as when
  `fft url` leads to the current address. A failed refresh is recorded on the feed as any refresh, and returned as an error.
- **Commit.** `replace_config(id, &from, to)` claims the feed's lock as an explicit refresh does, expecting the config
  `from` that `find_config` read. So a concurrent change is a `Conflict` (`refresh_at` also compares the whole config now), a publisher's Retry-After still applies
  (`Skipped(RetryAt)`), and no scheduled refresh with the old config runs at the same time. It fetches with the new
  config and an empty fetch state, so no validators from the old config can turn the check into a 304. Global and
  per-feed transforms run as on any refresh. One transaction then rechecks the feed and the duplicate, stores the new
  config and the fetch as a success (clearing errors, a gone mark and the retry deadline). A permanent redirect is
  followed for the fetch but doesn't change the address: the change only checks the new config, and a later refresh
  may follow the move. A failed fetch changes nothing and isn't recorded on the feed. Both outcomes return
  `SourceSettings` (ID, source, URL, publisher title, config) read in the transaction that stored them, for clients to
  report instead of reading the feed again.
- **Stored config.** Read configs with `feeds::decode`, which keeps object keys literal. Under serde_json's
  `arbitrary_precision`, a plain `Value` would read an option named `$serde_json::private::Number`, which OPML import
  accepts without a manifest, as a number and fail.
- **Articles.** Entries match as on any refresh. Articles the new config still finds keep their ID and state, and
  those it doesn't find stay, as missing items always do, until retention removes them. Articles it finds anew
  arrive unread.
- **Preview.** CSS selectors can be tried first: `fft source ID … --preview` and `POST /api/feeds/preview` with the
  feed's URL, which call `FeedSource::fetch_css` like `fft add --preview`. They store nothing and don't look at the feed's
  retry deadline.

`feeds::Problem` classifies the stored `last_error` text for clients. When changing the wording of a `FetchError`, update its prefixes too. A test covers them.

## OPML import (task 197)

Call `Storage::import_opml(&[u8])` and serialize the returned `feeds::opml::Report`. Decoding honors a byte order mark first, then an XML encoding declaration, defaulting to UTF-8. The `added` and `skipped` arrays contain normalized URLs. Each `invalid` item includes a one-based `outline` in body order (including folders, null for a feed in the head), `line`, nullable `title` and `reason`. Invalid feeds are recoverable. Structural errors abort before writes.

Import checks duplicates, creates folders and assigns deadlines in one immediate transaction. Only new subscriptions take slots, starting at the current Unix second and advancing one second per feed. E28's scheduler consumes those deadlines normally. Import never fetches or follows redirects.

Element and attribute names are case-insensitive. The first repeated attribute wins. Bare ampersands and unknown entities stay literal. Use absolute HTTP(S) xmlUrl without credentials, strip fragments and use `FeedConfig::builtin`. Legacy feed:// means HTTP. A feed: prefix before HTTP or HTTPS preserves the transport.

Use title then text for names. An outline with children and a missing or blank URL is a folder even when typed as a feed. A typed feed leaf without a URL is invalid. Ignore blank folder names, join nested names with ` / ` and create folders only for inserted subscriptions. The first valid occurrence owns the single folder slot, including when unfiled. Existing subscriptions stay untouched. A normal refresh may replace imported titles.

## OPML export (task 214)

`Storage::export_opml` writes what `import_opml` restores. Feeds with source `feed` are ordinary `type="rss"` outlines inside their folder's outline. Folder names are written literally because they can contain the separator.

All other sources go into the head as `<fft:feed source url config folder text title/>`, in the namespace `https://github.com/buntec/food-for-thought`. They have no feed URL, and readers handle an outline without `xmlUrl` differently: some show an empty folder, and some try the page as a feed. Readers ignore unknown elements in the head. `url` is the page, `config` the stored JSON and `folder` the folder's name. A folder with only such feeds has no outline.

Two attributes in the same namespace mark what OPML can't express. `fft:folder="true"` is on empty folders, as import otherwise skips outlines without children. Import only accepts it at the top level, where export writes it. `fft:renamed="true"` says that the name is the user's, so import stores it as `custom_title` and refreshes keep it.

Import matches the literal `fft:` prefix. It normalizes CSS selectors and plugin options as `fft add` does, because duplicates are found by the serialized config. It doesn't check that a plugin is installed. Until it is, the feed shows the plugin's error. A new source needs a branch in `scraped_config`. Characters that XML 1.0 forbids become U+FFFD in names and JSON escapes in `config`.

## Entry transforms (task 210)

Use `fft transforms --all --set '[{"name":"clean"}]'` for the global list and
`fft transforms 12 --set '[{"name":"label","config":{"topic":"news"}}]'` for
feed 12. Omit `--set` and its argument to inspect just the selected list.
Add `--json` to reuse the result with `--set`. The [reader API](api.md#transforms-and-plugins) reads and
replaces the same lists with the same checks. Supply an array of objects with
a required `name` and optional `config` object. Repeated fields in an assignment
or its options are errors. Each command with `--set` replaces one list. Both
default to empty. Global transforms run first, including on initial subscription. A drop leaves a tombstone unless
the item is starred at commit time. In that case keep its payload, tags and
reader state and remember the publisher fingerprint to skip repeat processing.

A transform receives `transform(ctx, entry)` with the same fields as a source entry.
Missing fields are nil. The host supplies the subscription URL in `ctx.config.url`
and validates the assignment's own options against the executing declaration.
Return a complete entry, optionally with `tags = {"news", "local"}`, or return nil
to stop processing and drop it. Each hook sees the previous hook's edited fields
with the original publisher ID. Tags are separate contributions from each hook.
Use dense arrays of nonblank strings. Names are trimmed and case sensitive.
Unchanged fields pass through verbatim, including built-in feed values outside
the source plugin schema. Edits follow the source field rules. Keep at least
one of url, title or content if the incoming entry had any of them.

The scheduler holds the feed lock during processing. A short read transaction
matches the whole publisher response and snapshots assignments. The worker runs
outside database transactions. The final write stores the original identity keys,
SHA-256 of the publisher fields, edited payload and tag assignments together.
Unchanged entries and tombstones skip the chain. Editing a file, changing options
or removing a transform leaves existing titles, bodies and tags alone until the publisher
changes the entry. The [field catalog](#article-fields-t515) can change sooner.
Migration 010 compares existing payloads directly on first observation.

If a hook fails or returns invalid data, discard the chain's edits and tags for
that item and store the publisher version. Other items continue. The feed keeps
the first diagnostic in last_error until the next successful refresh (the server log
only gets the feed, plugin, entry and line, as the text can hold secrets) and honors
the longest failed hook Retry-After. The source fetch still succeeds.

After a failed invocation reports a rate limit, fft skips that plugin by name
for the rest of this fetch. Earlier hooks may still drop entries. For items
that reach the skipped plugin, fft discards partial edits and tags just as it
does for the failed item. Both failed and skipped items stay as published until
the publisher changes them. The retry deadline delays future fetches and
does not trigger a backfill.

## Article fields (T515)

The host validates [article fields](plugin-api.md#articlefield) against the declaration returned by the same
worker invocation. `Manifest.fields` and `FetchResult.field_definitions` map qualified keys to type and label,
including declarations without values. The latter collects declarations from the source and transforms
that return entries. It cannot describe a transform that never ran. Each transform must keep the types
already declared in that batch and respect the per-plugin limit across calls. A conflict follows the
transform failure path and leaves the previous declarations intact. `Entry.fields` carries typed values.
Only source values enter the publisher fingerprint, before transforms. Empty maps serialize as absent to
keep existing fingerprints stable. Both signs of numeric zero produce the same fingerprint. For a legacy
entry without a publisher hash, any source values count as a change on first observation.
Identity matching uses none of these fields.

Each transform starts without `fields`. Its explicit values replace earlier ones for the same qualified
key, including when a source also runs as a transform. Other keys survive fresh entry tables.
Only a complete chain replaces the publisher entry in the batch. A failed or skipped chain keeps the
source values, and a drop discards the edited payload as usual.

### Stored fields (T516)

Migration 018 starts with an empty catalog and no observations. It leaves validators, publisher
fingerprints and existing articles alone. Assigning a transform or editing a file never runs
the hook on stored articles. New and publisher-changed items go through the normal chain.

- **Catalog.** The CLI and reader API save the validated declarations when replacing a
  transform list. A global assignment affects every feed. On subscription and each successful
  full response, collect declarations even if the feed is empty or every value is missing.
  For a transform that returned no entries, inspect its manifest once outside the transaction,
  subject to the same type and key limits. A 304 leaves the catalog and observations alone.
  Snapshot the catalog with the assignments before running transforms. If a concurrent
  assignment changes a plugin's declarations before commit, keep its newer catalog and
  accept only batch values whose keys and types still match.
- **Ownership.** Removing the last use of a plugin on a feed immediately deletes its declarations
  and values. Check the source, global list and per-feed list together, including at fetch commit.
  If the plugin still serves another role, keep the last combined observations. Reassignment
  alone cannot restore deleted values.
- **Manifest changes.** Renaming a label preserves the observations. Removing a key deletes
  them. Changing its type deletes all its values on that feed before installing the new type,
  including values on absent and starred articles. Switching back cannot recover them.
  An unavailable transform keeps its last catalog until a valid declaration or removal.
  A source failure leaves the entire catalog and all values intact.
- **Payload.** Commit the catalog and the winning payload together, including on the first
  subscription. For each new or changed live entry replace the complete set of values.
  Omitted keys disappear, including transform contributions after a failed or skipped chain.
  A field-only publisher edit keeps the arrival ID, read and starred timestamps and manual
  tags. It sends an entries change with zero arrivals when nothing else arrives.
  Unchanged and absent items and protected starred drops keep their last observations
  within the current catalog. Drops and retention delete values with the payload.
  Tombstones hold no values. Unsubscribing removes the catalog as well.

Use `Storage::field_definitions(feed)` for the catalog and `Storage::entry_fields(ids)` for
a batch of entries. `Storage::entries` includes each article's fields. For a consistent page,
use `feeds::fields::definitions` and `feeds::fields::values` inside the same read transaction.
Storage is bounded by live articles and current plugin declarations, with at most 16 fields
per plugin per feed, 1 KiB per text value and no history.

### Stored article extraction (T523)

`feeds::ExtractFields::run` backs [`fft extract-fields`](cli.md#extract-fields-from-stored-articles).
The [reader API](api.md#fill-in-fields-from-stored-articles) shares its page evaluation and commit,
with a smaller page and a required preview token for apply and continuation.
The default CLI action previews proposed values. Apply is a separate invocation.
Require one transform assignment by name across both scopes, so there is one
unambiguous set of options. A source alone cannot extract fields from a stored
article. Never call fetch, discover declarations for other plugins or replay
the editing chain.

Read the feed config, assignment, transform change counter, selected catalog,
article inputs, publisher hashes and selected observations in a short transaction.
Use descending arrival IDs with an exclusive continuation. Stop at the page
limit (at most 100) or after reaching 8 MiB of input text, including the article
that crossed the threshold. A worker size failure still advances the cursor.
Use the latest remembered publisher ID as in plugin tests. Stored HTML may
already include edits and omissions.

Release the reader before loading or running the plugin. Read its source once per page. Use the assigned
transform sandbox with no host services. Check the executing manifest on
every call and validate `fields` with the ingestion validator. Keep only explicit
changes by qualified key. Omission preserves a value, as the stored data may
be incomplete. Ignore edits and tags. A nil return skips the article. An error
leaves its observations intact and does not affect the feed's diagnostics.

Apply checks the snapshot again under BEGIN IMMEDIATE, anchored at the first
ID to allow newer arrivals. A change to any transform list in the library
invalidates the page, even removal followed by identical reassignment.
So do a changed subscription config, declaration, input, fingerprint or selected
observation, or a missing feed or article. Read state, stars and tags are
independent. Check the source bytes again just before commit. Upsert only changed observations in one transaction, with the
usual edited events. A crash cannot commit half a page. No scheduling,
identity, payload or catalog writes.

### Querying fields (T517)

Use `feeds::query::FieldQuery` for one feed with a field sort or at least one field predicate.
Keep ordinary lists and full-text search on their existing paths. Call `page` inside the read
transaction that loads article metadata. The result contains ordered IDs, the feed catalog,
all observations for those IDs in one batch, the arrival snapshot and an optional next cursor.
For a separate batch by ID use `Storage::entry_fields`.

All predicates must match, including repeated tests on the same key and the existing feed,
folder, tag, unread and starred filters. A missing observation fails every comparison.
Validate the qualified key and type against the current feed catalog on each request.
Reject invalid input, including more than 16 predicates, reversed ranges and stale types.

- Numbers are finite f64 values. Use `=`, `!=`, `<`, `<=`, `>`, `>=` or an inclusive range.
- Timestamps are whole Unix seconds from −210866760000 through 253402300799.
  Before and after are strict. Equality matches one second. Ranges include both ends.
- Booleans compare by equality and sort false before true in ascending order.
- Text uses case-sensitive binary ordering, equality, prefix and substring matching.
  No normalization or pattern syntax applies. Bind the literal input, including spaces,
  percent signs, underscores and backslashes. Reject blank strings, NUL and more than
  1024 UTF-8 bytes.

Request 1 to 200 rows. With a field sort, ties use arrival ID in the same direction
as the value. Missing observations follow all present ones, newest ID first in both
directions. Without a field sort, use descending ID throughout. SQLite scans the ordered
observations first and only looks for missing rows to fill the remaining page and lookahead.
Both scans apply all filters and the inclusive arrival cutoff before their limits.

Repeat the original snapshot, filters and sort with the returned cursor. It records the feed,
sort, typed value or missing status, and ID. Resume strictly beyond that tuple even when
the boundary article changes or disappears. Later arrivals stay out. Existing articles use
their current values and state, so moving across the boundary can repeat or skip an ID.
Readers should deduplicate open lists by ID and restart paging to show the current order.

Pass the same query and original snapshot to `Storage::mark_fields_read`. It requires at
least one field predicate and checks the catalog again under the writer lock. Only currently
matching unread articles through the cutoff change. Never retry an invalid scope with fewer
constraints. A deliberate action without field predicates uses `Storage::mark_read`.

## Tag edits

Each visible assignment has one or more origins in `entry_tags`. Count distinct
entry IDs per tag. A publisher change replaces only `transform:NAME` origins.
Adding a tag sets a manual origin even if already visible. Removing it clears
all origins and records the pair in `removed_tags`. Check this table at commit,
so even an in-flight fetch respects edits. A manual add clears the removal.

Each plugin name for a tag maps to its current ID through `transform_tag_names`.
Rename keeps the ID and maps both names to it. Merge redirects all source
names and combines origins and removals on the destination. A manual addition
wins over a removal, which wins over plugin contributions. Deletion leaves
null destinations to ignore those plugin names globally. Explicitly creating
or renaming a tag to a former name reclaims that name. Empty tags stay
available until deleted. Deleting an entry cascades its assignments and removals.
