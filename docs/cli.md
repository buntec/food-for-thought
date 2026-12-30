# Command line

| Command | What it does |
| --- | --- |
| `fft serve` | Run the [reader](getting-started.md) and refresh feeds. `--port` overrides the [port](configuration.md#server), `--tailscale` adds [your other devices](remote-access.md#tailscale) |
| `fft service install`, `fft service remove` | Run it [in the background](deployment.md#native-service), from login, or stop that. `--tailscale` as above |
| `fft skill install`, `fft skill show`, `fft skill remove` | [Set up an agent](#agent-skill), print its guide or remove the shortcut |
| `fft add` | Follow [a feed, site or page](#add-a-feed) |
| `fft url` | [Correct a feed's address](#change-a-feeds-address), keeping its articles |
| `fft source` | Show or change a page's [CSS selectors or a plugin's options](#change-selectors-or-options), keeping its articles |
| `fft list` | Show feeds with their IDs, unread counts and errors |
| `fft rename`, `fft interval` | Name a feed and choose how often it is refreshed: [feed settings](#feed-settings) |
| `fft refresh` | Fetch [now](#refresh), all feeds, a folder or some |
| `fft remove` | [Unsubscribe](#remove-a-feed) and delete the articles |
| `fft entries`, `fft search` | Show the [latest](#list-articles) articles, or [find](#search-articles) some |
| `fft show` | Print [an article](#show-an-article) as text or HTML, without marking it read |
| `fft read`, `fft unread`, `fft star`, `fft unstar` | Mark articles [read or starred](#read-and-star-articles), by ID or all in a feed, folder or tag |
| `fft backup DIR` | [Save the whole library](#back-up-the-library) while the server runs |
| `fft import`, `fft export` | Read and write feeds and folders as [OPML](#import-opml) |
| `fft folder` | Manage [folders](#folders): `list`, `create`, `rename`, `move` and `delete` |
| `fft tags`, `fft tag` | List and edit [tags](#tags) |
| `fft retention` | Delete old articles [automatically](#entry-retention) |
| `fft transforms` | Choose plugins that [edit or drop](#transforms) articles |
| `fft extract-fields` | [Preview or save fields](#extract-fields-from-stored-articles) from one feed's stored articles |
| `fft plugin` | [Install, update or remove](#install-update-or-remove-a-plugin), [develop](#develop-a-plugin) and inspect plugins |
| `fft config` | Check the [configuration](configuration.md) and show where it is |
| `fft set-password` | Set the password for [remote access](remote-access.md#password) |

Every command accepts these options:

| Option | What it does |
| --- | --- |
| `--json` | Print [JSON](#output-and-exit-codes), except for some commands |
| `--config-dir`, `--data-dir` | Use [other directories](configuration.md#config-file-and-directories) |
| `--help` | Explain a command and its options. `fft --version` prints the version |

Run these commands with or without `fft serve`. Library commands use the same local database.
While running, `fft serve` automatically refreshes due feeds and streams
[live updates](api.md#live-updates) for changes made through the API or CLI.

```sh
fft add https://example.org/
fft add https://example.org/ --select https://example.org/atom.xml
fft url 1 https://example.org/new-feed.xml
fft source 2 --item article --link 'h2 a' --title h2
fft import subscriptions.opml
fft export > subscriptions.opml
fft folder create News
fft folder move 1 3 --to 1
fft rename 3 'City news'
fft interval 3 30m
fft list
fft entries --limit 10
fft entries --folder 2 --unread
fft show 41
fft search "public transport" --unread
fft read 41 42
fft read --feed 1
fft refresh 1 3
fft refresh --json
fft remove 1
```

## Agent skill

Choose either the managed shortcut or a standalone copy for each agent.
Both need fft on the agent's PATH.

### Managed shortcut

For [Codex](https://developers.openai.com/codex/skills/) and other agents
that read `~/.agents/skills`, run `fft skill install` once as the agent's user.
[Claude Code](https://code.claude.com/docs/en/skills) reads `~/.claude/skills`.
To use the same shortcut there, run these commands after installation if
`~/.claude/skills/fft` doesn't already exist.

```sh
mkdir -p ~/.claude/skills
ln -s ../../.agents/skills/fft ~/.claude/skills/fft
```

Reload the agent's skills and try “Summarize five unread articles with links
and leave them unread.”

The shortcut at `~/.agents/skills/fft/SKILL.md` tells the agent to run
`fft skill show`. This prints the complete guide and both plugin references
offline, even without a checkout. Upgrading the executable updates the guidance
automatically. If the agent can't run that command, check `fft --version` in
its shell, install or upgrade fft and check its PATH.

Repeat `fft skill install` to refresh the shortcut itself. If you created the
Claude Code link above, remove it with `unlink ~/.claude/skills/fft` before
running `fft skill remove`. The latter removes the unedited shortcut and
its directory if empty. Both fft operations are safe to repeat and preserve
other files. Move a manual installation or edited shortcut aside before
installing. Skill commands need no configuration, database or running server.

### Standalone copy

Run `npx skills add buntec/food-for-thought --skill fft` and select the agent
and scope. Global installation uses `~/.agents/skills/fft`, the same location
as the shortcut. Remove the shortcut first with `fft skill remove` or choose
project scope to keep the copy under the project directory.

You can also copy [skills/fft](../skills/fft/SKILL.md) with its entire
`references/` directory from a source archive matching your executable.
Update a standalone copy separately when upgrading fft and remove it with
the installer you used or by hand.

## Add a feed

`add` accepts RSS, Atom, JSON Feed or a site URL. URLs without a scheme use
HTTPS. Use an explicit `http://` for plain HTTP. Embedded credentials are unsupported.
Discovery checks page links, then common paths under the page directory, then
the site root. Identical feeds at guessed paths count as one choice.
Discovery keeps existing subscriptions in the choices without fetching
their current or former URLs again. Other feeds at the same site remain
selectable.

If several candidates remain, choose one at the prompt or pass `--select` with
its URL or one-based number. A temporarily unavailable advertised feed stays
in the choices with its error so another feed is never selected by accident.
The first articles are available immediately. The next scheduled fetch is
due one hour later. Adding the same subscription again leaves it unchanged.
Both outcomes show the stored URL and title.

`--folder ID` puts a new subscription in a [folder](#folders), in every way of adding a feed.
An unknown folder fails before fft looks for feeds. A feed you already follow stays in
its folder. Use `fft folder move` for that.

### Follow an HTML page with CSS selectors

Choose a repeating element in the page's original HTML. Preview the matches first.

```sh
fft add https://example.org/news --item 'article' --link 'h2 a' \
  --title h2 --date time --content '.summary' --preview
```

Remove `--preview` to fetch again and subscribe. Only `--item` and `--link` are
required. This skips discovery and works on pages that serve the items without
JavaScript. Quote selectors containing spaces or shell punctuation.

For each item, fft takes the first descendant matching each field. Use `:scope`
for the item itself, for example `--item 'ul.news a' --link :scope --title :scope`.

- `--link` reads the element's href, resolving relative links against the page base.
  Items without a usable HTTP(S) link are skipped.
- `--title` reads plain text. Omit it to use the selected link's text.
- `--content` keeps inner HTML and resolves links and images against the listing page.
- `--date` tries the datetime attribute, then text if the attribute is absent,
  blank or invalid. Use HTML dates and datetimes such as `2026-12-18`,
  `2026-12-18T10:00` or `2026-12-18T10:00:00+0100`, RFC 3339 or RFC 2822.
  Dates start at midnight and missing zones mean UTC. Preview shows Unix seconds.

Preview reports missing fields and invalid dates. With `--json` it returns
`entries` and `warnings`. When subscribing, the JSON result also includes
`warnings` if the initial fetch produced any. If no items or no usable links remain, setup fails.
On refresh, check `fft list` for the error. Existing articles stay available.

The reader has the same under “Add feed”, “Follow a page without a feed”.

### Use a source plugin

For sites without feeds, install a trusted [Luau](https://luau.org/) plugin in the
`plugins` folder under your [config directory](configuration.md#config-file-and-directories).
For example, if `plugins/news.lua` declares a `topic` option, run

```sh
fft add https://example.org/ --plugin news --config '{"topic":"arts"}'
```

`--plugin` skips discovery. Omit `--config` when the plugin has no required options.
`fft list` shows the source as `plugin:news`. If the plugin breaks or goes missing,
your articles stay available. Restore the file and run `fft refresh` to try again.
The [tutorial](plugins.md) shows how to write one. The reader API subscribes [the same way](api.md#source-plugins).

## Change a feed's address

When a feed has moved without a redirect, give it its new feed or site URL with
`fft url ID URL`. Discovery works as for [`add`](#add-a-feed), including the prompt,
`--select` and exit 2 with `choices`. The address changes only together with a
successful fetch of the new one, so a failure leaves the feed as it was. Articles,
their read, starred and tag state, the folder, interval and a name you gave the feed
stay. The publisher's title comes from the new address, as on any refresh. Articles
the publisher still has are matched as on any refresh, so they don't come back unread.

```sh
fft url 3 https://example.org/
fft url 3 https://example.org/ --select 2
```

The old address is forgotten, so another subscription can use it. Another feed's
address fails. So do feeds made with CSS selectors or a plugin, whose address is part
of their settings. If discovery leads to the feed's current address, this refreshes it,
including the publisher's retry deadline, and says so. If the feed's address changes
while you choose, for example from another `fft url`, nothing changes and you can run
it again. The JSON output is that of `add`, with `created` always false. In the reader, use “Change address” next to a feed with an error.

## Change selectors or options

```sh
fft source 2
fft source 2 --item article --link 'h2 a' --title h2 --preview
fft source 2 --item article --link 'h2 a' --title h2
fft source 4 --config '{"topic":"science"}'
```

Without other options, `source` shows a feed's source, address and its CSS selectors or plugin options. Give a page
new selectors with the options of [`add`](#follow-an-html-page-with-css-selectors), or a plugin feed new options
with `--config`. They replace all the current ones, so repeat those you keep. `--preview` shows what the selectors
find on the feed's page, as with `add`, and changes nothing.

The change takes effect only together with a successful fetch with the new selectors or options, so a failure,
such as a selector that finds nothing, leaves the feed as it was. Articles they still find keep their read, starred
and tag state, the others stay, and articles they find anew arrive unread. The feed keeps its ID, name, folder,
interval and transforms. Another feed with the same settings and the same address, current or former, fails, as do built-in feeds, whose
address is [changed with `url`](#change-a-feeds-address). Options are checked as with `add --plugin`. A publisher's
retry deadline still applies, and the current settings again refresh the feed.

With `--json`, `source` returns `id`, `source`, `url`, the publisher's nullable `title` and `config`: the selectors,
with null for those not given, the options, or null. A change prints the same with the new settings. The text
output says "Changed the selectors of feed 2" or "Changed the options of feed 4". The reader API has
[the same change](api.md#changing-and-refreshing-feeds).

## Transforms

Run `fft transforms --all` to view the global list or `fft transforms 12` to view
only feed 12’s list. Both show the plugins in order with their options, which
may include sensitive values. Use `--json` to get an array suitable for `--set`.

Replace a feed's ordered list with `fft transforms 12 --set '[{"name":"clean"},{"name":"label","config":{"topic":"news"}}]'`.
Replace the global list with `fft transforms --all --set '[{"name":"clean"}]'`.
Global transforms run first, including on the first fetch of future subscriptions.
Use `--set '[]'` to clear the selected list. fft checks the files and options before replacing
the list. Assignments leave subscription identity and existing articles intact.
See the [examples](../examples/README.md) and the [API reference](plugin-api.md#transform).
The reader API has [the same lists](api.md#transforms-and-plugins), and `fft plugin list` as GET /api/plugins.

## Extract fields from stored articles

To fill in or recompute fields after assigning a transform, preview the changes first.
These commands assume the [Hacker News transform](../examples/README.md#hacker-news) on feed 12.

```sh
fft extract-fields 12 hackernews --limit 25
fft extract-fields 12 hackernews --limit 25 --apply
```

Use a plugin assigned exactly once across the global and feed transform lists.
Its field declarations must match the feed's catalog. If they differ, check the
file and assignments. A full refresh or reassignment updates the catalog and
can remove values for deleted or retyped keys.

Each run reads one page, newest arrivals first. The default is 50 articles.
`--limit` accepts 1–100. Large articles can shorten a page. If the report gives
`--before 123`, use `fft extract-fields 12 hackernews --limit 25 --before 123` to
preview the next page. Add `--apply` to save that page. Apply reads current
data and runs the plugin again. New arrivals can change the first page.

Only the selected transform runs, with its assigned options. HTTP, plugin
storage and logging are unavailable. Returned article edits and tags have no
effect. A drop, no values or unchanged values count as a skip. Only explicit,
changed values are saved. Missing keys keep any previous values, even when
the plugin also serves as the source. Stored HTML may already have been
rewritten or shortened. Extraction cannot recover missing text or fresher counts.

With `--json`, the report includes `feed_id`, `plugin`, `preview`, counts of `updated`,
`skipped` and `failed` entries, and `next_before` (null at the end). Each item in
`entries` has an `id`, a `status` and the changed `fields`, skip `reason` or `error`.
In a preview, updated means would update. Treat plugin output as private.
A failed entry gives exit 1 even when other entries succeeded. Successful
changes on one page commit together. If a concurrent change invalidates the
page, fft reports the proposed writes as failures and saves none. Retry the
same page after a conflict or interruption. Repeating unchanged observations
makes no writes.

## Install, update or remove a plugin

```sh
fft plugin install examples/plugins/hackernews.lua
fft plugin install https://github.com/buntec/food-for-thought/blob/main/examples/plugins/hackernews.lua
fft plugin list
fft plugin update hackernews --check
fft plugin update hackernews
fft plugin remove hackernews
```

Choose a file or a URL. A GitHub file page works as well as a raw URL. Use HTTPS.
HTTP is allowed only where fft permits [local addresses](configuration.md#feeds-on-your-own-network).
Redirects cannot add trusted hosts. The limit is 256 KiB of UTF-8 Luau. fft uses the name
in the declaration and writes `plugins/NAME.lua` in the config directory.

**Only install code you trust.** It can send article text to approved hosts or drop articles.
Check the source, hosts, existing uses and any warnings before answering yes. fft installs those
exact bytes without downloading again. A stale review fails, even with `--overwrite`.
Installing adds no assignments. A restored source resumes on refresh and a restored transform
runs on new or publisher-changed articles. Missing hooks or incompatible options need attention.
Removing or changing the type of a field can delete its values on the next catalog update.

A URL is stored for explicit updates only. Nothing polls it. A file install can be updated by
installing a new file. Check new hosts even when content matches. An edit or a changing declaration
cannot expand the approved list. Install again to approve new hosts. An empty approval blocks all
requests. A file you place by hand without an install record keeps its declared access.

Add `--overwrite` to replace a file you edited or installed by hand. fft leaves symbolic links
alone. Manage those in the tool that created them. First installation needs a filesystem supporting
atomic no-replace rename or hard links. Removal checks the current file version and refuses plugins
still assigned globally, to a feed or as a subscription source, including OPML imports.

If you deleted the file yourself or replaced it with a symbolic link, the approval record still
limits that name. Use `fft plugin remove NAME --forget` to clear just the record of an unused
plugin. This leaves any link and its target intact. **Only forget a record if you trust the linked
file and future changes to it.** The plugin can then access every host it declares.
A regular file always keeps its approval until you remove or reinstall it. An interrupted install
or malformed record blocks network access. Restore the record from backup or review the source
and install again with `--overwrite`.

Use `--check` on install or update to review without writing the plugin. Each new invocation starts
a fresh review unless you pass a saved JSON review to `fft plugin install --review FILE`.
This accepts either an install or update review and makes no new download. A changed destination,
declaration or impact requires a new review. Use `fft plugin remove NAME --hash VERSION` to require
the version you saw in the inventory. For `--forget`, include the full `record:` prefix.

Without a terminal or with `--json`, changes require `--yes`. This approves the current review,
including hosts. With JSON, install and update return `saved` and
`review`. Review includes `candidate` (source, name, hash, origin, update and token), `manifest`,
`installed`, `changed`, `new_hosts`, `uses` and `losses`. Removal returns `removed`, `version` and
`forgotten` (true for record-only removal).
Keep output private as URLs, source and errors may contain secrets.

## Develop a plugin

New to plugins? Follow the [tutorial](plugins.md). The [API reference](plugin-api.md) lists everything
a plugin can use. This section covers the commands.

Create a scraper and record its first run. This example puts the config in
the current directory so the generated paths match the commands below.

```sh
export FFT_CONFIG_DIR="$PWD"
fft plugin new links
fft plugin test plugins/links.lua --url https://example.com/ --save links.jsonl
fft plugin test plugins/links.lua --url https://example.com/ --replay links.jsonl --json
fft plugin new label --transform
fft plugin test plugins/label.lua
fft plugin list
```

`new` creates a commented file under the config directory's `plugins` folder
and refuses to overwrite it. Use 1–64 ASCII letters, digits, underscores or
hyphens and start with a letter or digit. Keep the manifest name equal to
the filename stem. It also writes type definitions, `fft.d.luau`, and VS Code
settings for [your editor](plugins.md#set-up-your-editor). Run `fft plugin types` to write just those,
for example after updating fft. It replaces the definitions and keeps existing settings.
To scrape another site, change the hosts and selector in
the file, then pass its URL with `--url`. Supply options with `--config` as
for [a subscription](#use-a-source-plugin).

`test` accepts any local `.lua` path. It calls just the selected hook.
If both hooks exist, use `--transform` to choose the transform. The default
URL is `https://example.com/` and the sample entry has the title “Example”.
Use `fft plugin test plugins/label.lua --feed 12` to transform feed 12's
stored entries in ID order using its subscription URL. These articles may
already have been transformed. The test reads the library without migrating
it. KV starts empty, persists across entries and disappears when the test ends.
A failing transform stops the test at the first error.

`--save` creates a new JSON Lines file with each requested URL and either
the final URL and decoded body or the HTTP service error. Only your user can
read the file, as it can contain tokens in URLs and private pages. Check it
before sharing. `--replay` makes no network requests.
Use the same URLs in the same order and consume every record. Missing,
mismatched, malformed and unused records fail the command, even when the
plugin catches an HTTP call error. Diagnostics include the recording path
and record number. A failed live run can leave a partial recording. Choose
a new path to record again.

With `--json`, `new` prints `name`, `file` and `types`, the path
of the definitions. `types` prints only the latter. `list` returns an array with
`name`, `description`, `api_version`, `hooks`, `hosts`, `config`, `fields`, `feeds` and `problems`.
It includes `origin` (file, URL object or null), `state`, `version` (file SHA-256 or `record:…` for record-only removal),
`installed_hash`, `approved_hosts`, `overwrite_required` and reasons for `install_blocked` and `remove_blocked` (null when eligible). `config` has the declared
options and their types. `fields` maps qualified keys such as `scores.points` to
[article field declarations](plugin-api.md#articlefield) with `type` and `label`. Global transforms
have `global: true` and a null feed ID. Broken files and missing assignments
appear alongside healthy files and the listing still succeeds. Problems
marked “last refresh” come from the library. A successful refresh without
plugin errors clears them. Editing the file or running a test leaves them
in place.

If the library cannot be read, `plugin list` still prints discovered files
but exits 1 because assignment information is unavailable. For an older
library, run `fft list` to upgrade it. A newer library requires a newer fft.

For CI, check the exit status of `test --json`. A run prints `details`,
`entries`, a `dropped` count, `truncated` and `logs` on stdout. `truncated` is true
if the plugin returned more entries than fft uses. `entries` then has those it uses. Look for `source_id` for the
publisher ID and `tags` for transform contributions. When either hook emits article fields,
the entry's `fields` maps qualified keys to scalar values. Timestamps are whole Unix seconds. On failure, stderr
contains a JSON object with `error`. Logs and partial results may still appear
on stdout. Exit 1 means a failed run or setup error and exit 2 means invalid
command syntax. A valid empty result succeeds, so assert the expected entries
in your tests.

## Feed settings

```sh
fft rename 3 'City news'
fft rename 3 --clear
fft interval 3 30m
fft interval 3
fft interval 3 --default
```

`rename` gives a feed a name of your own, which the reader and `fft list` show instead
of the publisher's title. Names are trimmed and can't be blank. `--clear` goes back to
the publisher's title, also when it changes later.

`interval` sets how often `fft serve` refreshes a feed. Give seconds, or a whole number
of minutes, hours or days: `90`, `30m`, `2h` or `1d`. `--default` goes back to the
default of one hour. Without either, it shows the current interval. A new interval
applies at once, counted from the last successful fetch. Feeds with errors keep their
retry time, and a publisher's Retry-After still applies.

The reader has both under **Edit…** in a feed's menu. Open readers show changes from
the CLI at once.

With `--json`, `rename` returns `id`, `custom_title` (null after `--clear`) and the
publisher's nullable `title`. `interval` returns `id` and `fetch_interval_seconds`,
which is null for the default. An unknown feed or a blank name fails with exit 1,
an invalid interval with exit 2.

## Folders

`fft folder list` shows each folder's ID, name, feed count and unread count.
`fft list` shows the folder of each feed.

```sh
fft folder create News
fft folder rename 2 'Local news'
fft folder move 3 4 --to 2
fft folder move 3 --none
fft folder delete 2
```

A feed is in one folder at most, so `move` takes it out of its previous one. `--none`
leaves it without a folder. If a feed or the folder is unknown, nothing moves. `delete`
keeps the folder's feeds and their articles. Folders have one level and unique names.
Creating one that exists returns it unchanged, and renaming to another folder's name fails.

With `--json`, `list` returns an array with `id`, `name`, `feeds` and `unread`. `create`
returns `id`, `created` and `name`, `rename` returns `id` and `name`, `delete` returns the ID in
`deleted`, and `move` returns the moved `feeds` and the `folder_id` (null for `--none`).

## Back up the library

```sh
fft backup "$HOME/fft-backup"
```

Creates or replaces a [local backup](backup.md) including the database, settings, password hash,
plugins, approvals and a separate OPML export. Use a new or empty directory or a previous
snapshot made by this command, outside the live directories. Allow space for both copies.
The snapshot is private but unencrypted. Use another tool to store it elsewhere.

The command prints the destination, or `{"path":"…"}` with `--json`. It exits with 1 on failure,
including a missing library. It doesn't load settings, initialize a library or run upgrades.
If it skips malformed Tailscale state it succeeds and prints a warning on stderr
(`{"warning":"…"}` with `--json`).

## Export OPML

`fft export > subscriptions.opml` writes all feeds and folders to stdout, also with `--json`.
Other readers can import the file. `fft import` also restores the names you gave to feeds,
empty folders, and feeds made with CSS selectors or plugins.

Those feeds have no address that other readers could use. They are in the file's head,
where other readers ignore them, instead of among the outlines. The options of plugins are
included, so **check the file for private keys before sharing it**. The plugin files are not.
Use `fft plugin install FILE` before or after the import.

Articles, read and starred state, refresh intervals and transforms are not exported. To
move a whole library, copy [the database](storage.md) instead.

## Import OPML

`fft import subscriptions.opml` reads OPML locally. A byte order mark takes
precedence over the XML encoding declaration. UTF-8 is the default. Import
also handles UTF-16 and declared legacy encodings such as ISO-8859-1.
Attribute names are case-insensitive. The first repeated attribute wins.
Bare ampersands and unknown entities stay literal.

Use absolute HTTP(S) `xmlUrl` values without credentials. Legacy
`feed://` links use HTTP. For `feed:http://` and `feed:https://`, import
drops the `feed:` prefix. Import makes no network requests. It queues the
first new feed immediately and each subsequent one a second later. Use
`fft refresh` to fetch immediately without a running scheduler.

Folders have one level. Nested folders become a single name such as
`News / Local`. An outline with children and a missing or blank URL is a
folder even if marked as RSS. Blank folder names are ignored. Only folders
receiving new feeds are created, and empty ones in files that fft exported. The first occurrence of a URL wins,
ignoring fragments. Existing subscriptions keep their folder, title and
schedule. A feed's initial title comes from `title`, then `text`, and may
be absent until refresh.

The report lists added and skipped URLs. Each invalid feed has a line number,
a one-based outline number (including folders, or null for
a feed made with CSS selectors or a plugin), a title when available and
a reason. With `--json`, the object contains `added` and `skipped` URL arrays
and an `invalid` array of objects with `line`, nullable `outline`, nullable `title` and
`reason`. Invalid feeds do not prevent a successful import. An unreadable
file or broken XML structure fails the command without importing subscriptions.

## Moved feeds

After a permanent redirect, both `add` and `import` recognize the former URL
until you unsubscribe. URLs discarded by older versions cannot be recovered.
HTTP and HTTPS URLs remain distinct unless a permanent move connects them.

## Refresh

Use the IDs from `list` to refresh specific feeds, `--folder ID` for the feeds in a
folder, or omit both for all feeds. All modes bypass the normal schedule and local error backoff. They respect
the publisher's Retry-After deadline and skip feeds already being fetched.
HTTP 410 marks a feed gone. Name its ID to try again and restore scheduling
on success. Refresh runs up to eight jobs at once and reports each distinct
ID in order, even when another feed fails.

Each JSON row has `id`, `added` (new article count or null) and `error`
(message or null). Skipped rows also have `skipped`, with these possible values.

- `busy` (another fetch holds the lock), `retry_at` (publisher deadline),
  `disabled` and `gone` are normal skips when refreshing all feeds or a folder. So are
  `missing` (removed before fetching) and `changed` (changed or removed
  during the fetch). Both `added` and `error` are null for normal skips.
- `unsupported` (source unavailable) and `cancelled` (scheduler shutdown)
  count as failures. So does any skip for an explicitly named ID.
  Failures include an `error` message and cause exit 3.

For `retry_at`, text output and error messages show the deadline in UTC.
The JSON row also includes `retry_at` in Unix seconds.

## Search articles

`fft search 'railway café'` searches the whole library by relevance. Use
`--date` for newest first and `--limit N` to change the default 20 hits.
Combine `--feed ID`, `--folder ID`, `--tag ID`, `--unread` and `--starred`.
Use `fft search -- '-term'` for a leading dash. Matches appear in brackets.
With `--json` each array item has id, title, url, score and excerpt. Odd
indices of the excerpt array hold matched text. See [search](search.md)
for tokenization and language limits.

## List articles

`entries` shows the latest 20 by default, ordered by publication time with
update and fetch time as fallbacks. Use `--limit N` for more or fewer.
Text output shows UTC dates, feed names
(or URLs), read status and stars. JSON includes `feed_title`, `feed_url` and
`date` in Unix seconds.

Combine `--feed ID`, `--folder ID`, `--tag ID`, `--unread` and `--starred`
to narrow the list, as in the reader and `fft search`. An unknown feed, folder
or tag fails with exit 1, also for `fft search`.

```sh
fft entries --feed 3 --unread
fft entries --tag 2 --starred --limit 100
```

## Show an article

`fft show 41` prints the article's title, feed, date, link, author, read and
starred state and tags, then its text. It shows what the reader shows: the
article is cleaned up the same way, with scripts, styling and hidden parts
removed. Headings start with `#`, list items with `-` or their number, quotes
with `>`, and table cells are separated by `|`. Links and images get a number
in brackets, and their addresses are listed at the end. A link without visible
text shows its address instead. Lines aren't wrapped, so pipe the text to
`fold -s` or `less` for long paragraphs. After 16 MiB of text, a note says that
the rest is missing.

```sh
fft show 41
fft show 41 --html > article.html
fft show 41 --json
```

`--html` prints the cleaned-up HTML that the reader shows, never what the
publisher sent. As there, control characters other than line breaks and tabs
have become spaces, so they can't reach the terminal. `--json` returns an object with
the reader's entry fields (`id`, `feed_id`, `title`, `url`, `author`,
`published_at`, `updated_at`, `fetched_at`, `read`, `starred`, `tag_ids`), those of
`fft entries` (`feed_title`, `feed_url`, `date`, `tags`) and `content_html`, the
same HTML as `--html`, or null for an article without text. `--html` and
`--json` can't be combined.

Showing an article doesn't change whether it is read or starred. Mark it read with `fft read 41`.
An unknown ID fails with exit 1.

## Read and star articles

Use the IDs from `fft entries` or `fft search`. Each command takes 1–1000 IDs
and changes them in one transaction. IDs of deleted articles are skipped.

```sh
fft read 41 42
fft unread 42
fft star 41
fft unstar 41
```

To mark every unread article read, choose `--feed ID`, `--folder ID`, `--tag ID`
or `--starred`. Combined, they narrow each other, as in the reader. The whole
library needs `--all`. Articles that arrive while the command runs stay unread.

```sh
fft read --folder 2
fft read --tag 3 --starred
fft read --all
```

The reader shows the changes at once, also while `fft serve` runs. Reading an
article starts the 24 hours that [retention](#entry-retention) waits before it
may delete it. Marking it read again keeps the first time.

Text output counts the articles. By ID, that includes those that already had the
state, and skipped IDs are counted separately. In bulk, only newly read articles
count. With `--json` each command returns an object with the count in `updated`.
An unknown feed, folder or tag fails with exit 1.

## Remove a feed

`remove` unsubscribes from a feed and deletes all its articles, including starred ones. Use `--yes` to confirm in scripts.

## Output and exit codes

With `--json`, commands for feeds, articles and plugins, `fft backup` and `fft config` print JSON and don't ask anything. Results go to stdout and errors to stderr,
as an object with `error`. These commands differ:

- `fft export` still prints OPML.
- `fft service` and `fft skill` print text, and `fft serve` prints its log as JSON lines on stderr anyway.
- `fft set-password` prints nothing, and still asks for the password in a terminal. In scripts, pipe it in as one line, for example
  `fft set-password < password.txt`.

`list`, `entries` and `refresh` return arrays. Each `list` row has the same fields as
[`GET /feeds`](api.md) except for the reader's `icon`. It also includes `folder`, the folder name.

- `id`, `url`, `source`, `unread`, and the nullable `site_url`, `folder_id` and `folder`.
- `title` from the publisher and your `custom_title`, both nullable.
- `config` holds CSS selectors or plugin options and is null for built-in feeds.
- `fetch_interval_seconds` is null for the default interval.
- `last_error` is the error message and `problem` its code, such as `rate_limited` or `gone`. Both are null without an error.
- `last_success_at` (last successful refresh), `retry_after_until` (publisher's retry deadline)
  and `gone_at` (when the feed was marked gone) are Unix seconds or null. A stored deadline can be in the past.

Text output shows your name for a feed, else the publisher's title, else its address.
It shows `gone` and any future retry deadline in UTC alongside the error.
`folder list` returns `id`, `name`, `feeds` and `unread` for each folder.

`add` and `url` return an object with `id`,
`created`, `url` and the nullable `title`. `remove` returns the deleted ID in `removed`.
`read`, `unread`, `star` and `unstar` return the count of changed articles in `updated`.
`show` returns [one article](#show-an-article) as an object.

| Exit | Meaning |
| --- | --- |
| 0 | Success, including an existing subscription |
| 1 | Operational failure or unconfirmed deletion |
| 2 | Invalid arguments or selection needed. For ambiguous feeds, stderr includes `choices` |
| 3 | Some or all refreshes failed. stdout still includes each ID with its new article count, skip reason or error |

## Tags

`fft tags` lists each tag's ID, entry count and name. `fft entries` includes
tag names. Use entry IDs to assign tags and tag IDs to manage or filter them.

```sh
fft tag add "City news" 41 42
fft tag remove "City news" 42
fft tags
fft entries --tag 3
fft tag rename 3 Local
fft tag merge 3 7
fft tag delete 7
```

Merge moves the first tag into the second. Delete removes a tag everywhere.
Add and remove take 1–1000 entries in one transaction. Names are trimmed and
case sensitive. Removing a tag blocks future plugin assignments on those
entries until you add it again. See [tag rules](ingestion.md#tag-edits).

In the reader, use **Tags** above a list to choose from loaded entries, or
**Edit tags** in an article. Press **t** for the selected or open entry.
The sidebar lists tags with total counts and a **Manage tags** button.

## Entry retention

Use `fft retention` to inspect the library default or `fft retention --feed 7`
to inspect one subscription. New and upgraded libraries keep everything.
In the reader use **Settings** in the sidebar or **Retention…** in
a feed’s menu.

```sh
fft retention days:90
fft retention days:90 --confirm TOKEN
fft retention --feed 7 count:500
fft retention --feed 7 forever
fft retention --feed 7 inherit
```

Each change first previews how many entries would disappear and up to five
examples. Repeat the command with the printed token to save. Get a fresh
preview if the selection or settings change. The default applies only to
feeds without an override. Days start at first fetch. Counts keep the newest
arrivals in each feed, including protected entries in that number. Unread,
starred and tagged entries stay even outside the limit. Preview and cleanup
exclude entries marked read in the last 24 hours. Removing a star or the
last tag does not restart the clock. An older read entry can then expire
on the next sweep.

Cleanup runs automatically during `fft serve`. Deletion is permanent. An
entry may expire later when it ages, loses protection or falls outside the
newest arrivals. Disk space returns gradually as SQLite frees pages.

On older libraries `fft serve` may need a one-time rebuild to release disk
space. Allow about twice the database size in free space in addition to the
migration backup. If the rebuild fails, the server logs a warning and retries
on its next start. Reading and cleanup still work, and SQLite can reuse
freed pages in the meantime.
