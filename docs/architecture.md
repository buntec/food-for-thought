# Architecture decisions shared by all food-for-thought epics

Every food-for-thought epic holds a copy of this file. Epic E26 commits it to the repository as `docs/architecture.md`; from then on the repository's copy is the one to follow and update.

## Product
- food-for-thought is a feed reader; its CLI and only binary is `fft`.
- The [portable agent skill](../skills/fft/SKILL.md) documents the installed CLI for shell-capable agents. Rust embeds the same Markdown and references at compile time for `fft skill show`. The [installed shortcut](cli.md#agent-skill) uses the guide’s discovery metadata and calls the binary for current instructions. A checksum distinguishes unchanged shortcuts from user edits. Skill commands run before configuration or database access.
- Single user, running locally or self-hosted. No accounts and no per-user tables.
- Rust backend; React/Vite frontend in TypeScript, fully embedded in the binary.
- [Release archives](releases.md#supported-systems) contain one native executable and notices. Test the extracted binary on each supported platform before preparing a draft. Publishing is manual.
- The [Nix flake](nix.md) builds the same sources, with the bundled SQLite and AWS-LC and hashes from the lock files. Its Home Manager module keeps its service in line with `src/service.rs`, under the same name, so that only one of the two can be installed.
- [Background services](deployment.md) run the installed executable as the current user with explicit paths. Docker packages the tested Linux archive as UID 65532. Host Tailscale Serve forwards to the published loopback port with password authentication, independent of native identity-based access.

## Frontend
- [Astryx](https://github.com/meta/astryx) for components, layout and theming, with a theme of our own that extends its neutral one. No other component library, Tailwind or hand-written stylesheets. `frontend/AGENTS.md` has the working rules.
- All `@astryxdesign/*` packages stay on the same exact version.
- One layout for all sizes: sidebar, list and article from 1024 pixels, with the sidebar in a drawer below that, and one pane at a time below 768 pixels or on a phone held sideways. The address decides what is shown, so that the browser's Back always works.
- Every feature must work by touch, by keyboard and with a screen reader, in both color schemes and at 400% zoom. The theme makes controls 44 pixels high on touch screens. Browser tests check all screens with axe.
- A web app manifest lets the reader be added to a home screen. There is no service worker, as reading needs the server.
- TanStack Query for server state, with [Reader API](api.md) types generated from Rust using ts-rs and checked by the test suite.
- A single-feed list takes its [article fields](api.md#article-fields) from the page catalog. Column visibility is a browser preference keyed by feed ID and qualified field key. The measured list width and viewport height determine whether labels appear above columns or beside values inside each article link. Short viewports use inline labels to leave room for the focused headline. Both layouts share the same virtual list, row IDs and scroll positions.
- The [single-feed reader](getting-started.md#sort-and-filter-a-feed) remembers a typed field sort per feed. Its hash pins the order and predicates for article links and Back. Search keeps its own routes. Field lists use the API order and opaque cursor. Live updates refresh loaded rows by ID and check the matching prefix at the original cutoff before continuing. Only a reader action replaces the open ranking. The server evaluates filtered bulk writes against current values.
- Keyboard shortcuts are defined once in `frontend/src/shortcuts.ts`, which also generates the `?` overlay. They use plain keys without Ctrl, Alt or Cmd, and users can turn them off. Every action is also available without them.
- Icons come from [Lucide](https://lucide.dev), as the theme's own do, through `frontend/src/icons.tsx`, so that only those in use are in the bundle. Names built into Astryx come first. A button with only an icon has an accessible name and a tooltip that names its shortcut.
- Settings for the whole library are in one Settings dialog, opened from the sidebar.
- fft makes the QR code of the Tailscale address itself, in `src/qr.rs`, for both the browser and the terminal. Both always draw it dark on light.
- The app's own files, fonts and icons included, never load from other servers. Only feed content may, such as images in articles. Site icons come from fft's own copies.

## Backend
- `tokio` and `axum`; `feed-rs` for parsing RSS, Atom and JSON Feed; `rust-embed` for the frontend. The build also stores a gzipped copy of scripts and styles for the server to send, as phones may be on slow connections.
- The CLI and server share one core library. CLI commands work on the database directly, with or without a server running.
- Each `fft serve` process runs one scheduler across listeners. Manual HTTP refreshes share it and the HTTP transport. Stop scheduling and close live streams when draining listeners.
- `fft serve` looks for [site icons](ingestion.md#site-icons-task-232) in a task of its own, with a separate budget of requests, so that feeds never wait for them.
- SQLite triggers update a single row of library change counters in the transaction that owns each change. One server task samples that row twice a second for all clients, including changes from CLI processes. A bounded broadcast channel carries [live updates](api.md#live-updates). Reload on every connection or overflow.
- The reader applies live updates in place and never adds new arrivals to an open list. Each visible tab holds one event stream, hidden tabs hold none.
- Built-in feeds and plugins implement the same internal `Source` interface. [Feed ingestion](ingestion.md) has the details.
- OPML export keeps everything that import can restore. Feeds that only fft can read are in the document's head, out of sight of other readers. [Feed ingestion](ingestion.md#opml-export-task-214) has the format.

- fft [refuses to connect to the local network](ingestion.md#the-local-network-task-222) by default. Only the host of a feed the user follows or a plugin declares may be local, and only if its name shows that. Users list others in `[network] local_hosts`. This keeps feeds at home working without setup, while no site can lead fft to another local service.
- Both `just audit` and a weekly workflow check dependencies for known problems. [SECURITY.md](../SECURITY.md) has the threat model and accepted risks.

## Persistence
- SQLite through `rusqlite` with bundled SQLite (includes FTS5). No database abstraction layer.
- One dedicated writer and a small pool of readers behind an async wrapper.
- WAL mode and a busy timeout, so the CLI and server can share the file. It must be on a local disk.
- Scheduled and manual refreshes use the same per-feed OS file lock in the data directory. Hold it from the final eligibility check through commit. A process exit releases ownership even after a crash. Leave lock files in place so all processes lock the same file.
- Embedded migrations run at startup, after an automatic backup.
- Rough schema:
  - `feeds`: URL, source type, plugin config (JSON), folder, ETag/Last-Modified, `next_fetch_at`, error state
  - `feed_urls`: former URLs after permanent redirects, scoped to the subscription and removed on unsubscribe
  - `entry_identities` and `entry_keys` map publisher IDs and fallback keys to stable integers within a feed
  - `entries`: identity, feed, URL, title, author, dates, original content
  - `feed_fields` holds the [article field catalog](ingestion.md#article-fields-t515) by feed and qualified key. `entry_fields` holds one observation per live entry and key. Composite foreign keys tie it to the same feed, entry and declared type. Deleting either parent cascades.
  - `entry_state`: immutable feed ID for filtered indexes, read and starred timestamps. Separate, so that feed updates never touch it
  - `folders` use non-reusable IDs so stale requests cannot target a replacement folder
  - `tags` and `entry_tags` track visible assignments by origin. `removed_tags` and `transform_tag_names` preserve [user edits](ingestion.md#tag-edits) across refreshes.
  - `plugin_kv`, `entries_fts`
- Migration 018 uses a checked `ANY` column in a STRICT table so values retain their SQLite types. Bind numbers as REAL, text as TEXT, booleans as integer 0 or 1 and timestamps as integer Unix seconds. A missing value has no row. The primary key supports page lookups by entry ID and `fields_by_value(feed_id,key,value,entry_id)` covers comparisons and ordered scans in either direction. Read a page's fields together in its read transaction. Write them in bounded batches in the payload transaction. Changes to either table increment `library_changes.edited`. Only an entry insert increments `added`.
- [Full-text search](search.md) uses a stored-content FTS5 table keyed by entry ID. SQLite triggers maintain it on payload changes and deletion, including cascades. Storage registers the same fft_text function for migration and ingestion. Rebuild the index in a migration when changing text extraction or token boundaries.
- Entries have stable integer IDs, which keeps a Google Reader-compatible API possible later. Reader pages and mark-read operations use the maximum arrival ID from the initial list as an inclusive cutoff.
- [Single-feed field queries](ingestion.md#querying-fields-t517) validate keys and types against the current catalog in the same transaction as the page or bulk update. SQLite applies all predicates before paging. Seek present observations by value and arrival ID, then missing ones by descending arrival ID. The cursor preserves the saved boundary across deletions. The cutoff excludes later arrivals. Values and reader state can change between transactions. The [reader API](api.md#article-fields) returns the stored catalog on single-feed pages and reads observations with entry metadata without executing plugins. Field cursors bind the saved tuple to the query and arrival cutoff. Check for later matching arrivals in arrival order independently of rank.
- Store original HTML and sanitize it when serving, so sanitizer fixes apply to old entries. The [entry detail route](api.md#reading) and `fft show` rebuild an allowlisted fragment with HTTP(S) images as the only embeds. The CLI's plain text is made from that fragment, never from the original. Keep the shell CSP as a second layer.
- Deleting an entry keeps its identity and keys as a tombstone so refresh cannot bring it back as unread. [Retention](ingestion.md#state-and-retention) is opt-in. Starred, unread and tagged entries never expire. The server deletes small batches and runs incremental vacuum in steps of up to 128 pages. After incremental vacuum finishes, request a truncating WAL checkpoint without waiting for readers. Retry a busy checkpoint on a later sweep. For files without pointer maps, only `fft serve` attempts a one-time VACUUM at startup after migration and backup. Failure leaves the library usable and disk reclamation pending until a later server start. Request a truncating WAL checkpoint after the attempt. On reset writers limit the retained WAL to 16 MiB. Allow temporary disk space for the rebuild, backup and WAL.
- Images in articles are not stored. The only images in the database are the [feeds' site icons](ingestion.md#site-icons-task-232): checked copies of at most 64 pixels, or SVGs up to 128 KiB, shared between feeds by content hash. In SQLite they follow their feeds without further work: triggers remove an icon with its last feed, backups include them, and the CLI and server see the same ones. `icons` holds the files and `feed_icons` each feed's result and next check, apart from `feeds`, so that a missing icon can't affect a feed's state.

## Plugins
- Luau through `mlua`. Read `plugins/<name>.lua` under the config directory on each invocation. Only config and state live in the database.
- [Installation](cli.md#install-update-or-remove-a-plugin) reads a file or makes one bounded download through the shared client. Require HTTPS on every hop except for hosts allowed local addresses. Only the user-selected URL adds local trust. Inspect the sandboxed declaration without services and use its validated name. Confirm the exact source, SHA-256, origin, normalized declaration, destination version or absence, assignments, options and field losses. Re-evaluate without downloading again. An update must keep the recorded name and URL.
- Take the data directory's `fft.lock` exclusively before BEGIN IMMEDIATE for file mutations. Recheck the review and uses in that transaction. Increment `library_changes.transforms` after the checks and before changing files. On a file error, roll back the increment only when the previous file and record are confirmed intact. A late failure can leave new code with a pending record, or a record without code. Assignment saves that validated files outside SQLite check that counter under the writer lock. Installing never assigns or changes a catalog. Normal catalog reconciliation can later delete values for removed or retyped fields.
- Publish private files by atomic rename relative to the open plugins directory. For first installs, fall back to a hard link when no-replace rename is unsupported. Fail if neither operation is available. Require exact filename case, refuse symbolic links, require explicit overwrite for unmanaged or edited files, and remove only unused regular files matching the reviewed hash.
- Sync a pending record in `plugin-installs/<name>.json` under the data directory before publishing the code. Activate it only after syncing the plugin directory. Pending and malformed records deny all network requests. Unlink the code before deleting its record. An unused record left behind by a missing file or a symbolic link can be forgotten explicitly. Bind this action to the record bytes, name and absence or link target. Never forget the record of a regular file. Snapshot source and permissions together under a shared lock, releasing it before execution.
- Every plugin request, including redirects and site icons, needs the executing declaration and, for managed files, the approved hosts both at load and at the hop. An empty approval allows no requests. Editing code or obtaining a different declaration from identical bytes cannot expand approval. A fresh review is required. Files without a record retain declaration-only checks. A separate development file passed to `fft plugin test` has no approval record even when its name matches an installed plugin.
- API v1 returns a table with numeric `api_version = 1`, filename stem `name`, exact `hosts` and one or both of `fetch(ctx)` and `transform(ctx, entry)`. Returning nil from a transform drops the item.
- Plugins may declare [typed article fields](plugin-api.md#articlefield). Validate each hook's output against its own executing manifest. The host owns plugin-qualified keys and merges values outside Luau in hook order. Labels are for display only.
- Source plugins use `plugin:NAME` and a JSON options object in the existing subscription key. Validate options against the executing manifest before subscribing and on every fetch, and validate the full result before committing. See [plugin sources](ingestion.md#plugin-sources-task-209). The CLI and the API subscribe and [change selectors or options in place](ingestion.md#changing-a-subscriptions-selectors-or-options-t271) through the same core functions. A change keeps the source and address, and takes effect only with a successful fetch.
- The CLI and the [reader API](api.md#transforms-and-plugins) read and replace transform lists and list plugins through the same core functions, which check each assignment against its file. Like the CLI, they evaluate installed files in the sandbox only to read declarations, never calling a hook. There are no routes to create, edit or test plugin files.
- Keep ordered global and per-feed transforms separate from subscription identity. Run the global list first, including on initial subscription. Ignore dropped updates to starred articles. Apply them to new and publisher-changed entries without backfill. Track tag assignment origin so plugin updates preserve manual tags.
- [Explicit field extraction](ingestion.md#stored-article-extraction-t523) uses one assigned transform on a bounded page of stored articles, with no parent services. Validate only its field contributions and commit changed values after rechecking the snapshot. Keep assignment and normal refresh independent of this operation.
- Run each evaluation in a fresh sandbox in a child of the same fft binary. Allow up to eight live workers per process, with four executing at once. Workers release their execution slot while waiting on parent services. Limit source to 256 KiB and VM heap to 16 MiB. Check a 500 ms deadline at VM interrupts and on return, including protected calls. The worker independently stops execution after 1.5 seconds even inside native code. The parent enforces a two-second timeout including startup and compilation.
- The parent checks the invocation’s validated hosts before each HTTP hop, shares the ingestion client and revalidates up to 32 cached plugin responses (16 MiB total body bytes). SQLite stores up to 64 KiB of keys and values per plugin name. Writes commit independently of feed refresh.
- Bound the worker protocol to 128 service calls and 35 seconds total parent service time per invocation. Pause execution timers during service waits. Waiting to resume execution counts against neither budget. Parse HTML, CSS, JSON and dates inside the worker under execution deadlines and a 64 MiB limit on live Rust allocations, including the VM heap.
- [The plugin API reference](plugin-api.md) holds the contract, the limits and the versioning promise. Tests in `src/plugins/reference.rs` compare it and the type definitions with the host. Additions stay in API version 1. Anything that breaks a plugin relying on the reference needs a new version.
- `fft plugin new` writes `fft.d.luau` and VS Code settings next to the plugins. Types are for editors only, and fft never needs these files.
- [Plugin tests](cli.md#develop-a-plugin) use the same workers and result validation. Keep KV and logs in memory per test. Open SQLite read-only for inventory and transform samples, bypassing startup migrations. Record and replay the parent HTTP service replies in request order. Replay never falls back to live requests.
- Users are expected to install only plugins they trust. The sandbox, declared hosts, and time and memory limits are enforced anyway.

## Access
- The server listens on localhost only by default, where no password is needed. Listening on any other address requires a password.
- Native Tailscale traffic arrives through `tailscale serve`, which proxies from localhost, so it would look local. It gets its own local listener, where a Tailscale identity is always required.
- [Tailscale access](remote-access.md#tailscale) runs `tailscale serve` in the foreground, never with `--bg`. Tailscale ties that setup to the process: it can't replace another setup, and disappears with the process. A hidden `fft tailscale-guard` process holds it and ends it when its input closes, so also when fft is killed. Never run `tailscale serve reset`, `off` or `funnel`.
- Each Tailscale session binds a new loopback port with a policy for the machine's name and allowed logins. Take the owner from `tailscale status`, and set everything up again when the name or owner changes. Tagged machines have no owner. If Tailscale doesn't name the owner of an untagged machine, report a problem instead of leaving the owner out. Refuse any request marked as Funnel traffic, whatever else it claims.
- The tailnet address has the port of the first listener, so 8003 by default, next to the author's other apps on 8001, 8004 and 8005. If it is taken, use 8443 to 8452, not the next ports, which those apps need. The port used last wins over both, so that bookmarks stay valid.
- Serve requests only after Tailscale confirms the owner once the address is up, as enabling HTTPS can take days. Check again every 30 seconds, and stop serving when no check has succeeded for a minute.
- `tailscale.json` records each running session. Change it only through `Saved::change`, which locks it, as several servers can share a data directory. Remove a record only once its processes are gone, and keep the session's local port taken until then, as a leftover `tailscale serve` would publish whatever listens there next.
- The passwordless listener refuses requests with forwarding headers. Checking Host isn't enough, as `tailscale serve` picks the route by TLS name and passes on any Host the client chose.
- Tests run a fake command through `FFT_TAILSCALE`. No test may reach the real one, as that would change the developer's tailnet setup.
- Each configured listener owns its policy. Check Host and Origin before routing, including for embedded files. Require Origin on all methods except GET and HEAD. Allow top-level links to the shell from other sites. Keep private endpoints under `/api`, including live events, where cross-site navigations are denied. Live events also need `Accept: text/event-stream`, or images in an article could use up the browser's connections.
- Limit failed and pending password checks independently per listener and socket peer IP. Ignore forwarded addresses. Proxied clients share the proxy's limit.
- Serve listeners through `src/server/connections.rs`, never with `axum::serve`, which has no limits. It bounds the time for request headers and idle connections, stalls in bodies and responses, and the [number of connections](configuration.md#connection-limits). These apply before authentication. Never limit the duration of a whole transfer or response, as OPML uploads can be slow and live updates don't end. Peers with a loopback address have no limit of their own, as all clients of `tailscale serve` or a proxy that connects there share it. Listeners count separately but share the process's open files. Only HTTP/1.0 and HTTP/1.1 are served. When shutting down, drop connections that never sent a complete request.
- `fft set-password` atomically replaces a salted Argon2id hash in the data directory. In-memory sessions belong to one listener and password hash. Check the current hash on every authenticated request. [Signing out](api.md#signing-in-and-out) removes only the browser's own session. The reader first waits up to five seconds for changes still being saved, then tells the browser's other tabs through `localStorage`, as hidden or offline ones hear nothing from the server. TLS terminates at an external proxy, with the public origin configured explicitly.

## Not in v1
Multi-user support, a Google Reader-compatible API, JavaScript-rendered pages, an embedded Tailscale node, and alternative databases.

## Epics
| Epic | Needs |
|---|---|
| E26 Foundation | – |
| E27 Feed ingestion | E26 |
| E28 Server API | E27 |
| E29 Reader UI | E28 |
| E30 Luau plugins | E27 |
| E31 Scraping and plugin tooling | E30 |
| E32 Library management | E29, E30 |
| E33 Tailscale access | E29 |
| E34 Release | E31, E32, E33 |

Epics E26 to E29 make the first usable version. The API and UI epics can run in parallel with the plugin epics once ingestion is done.
