# Plugin API reference

Everything a plugin can use in API version 1. New to plugins? Start with the [tutorial](plugins.md).

A plugin is one [Luau](https://luau.org/) file that returns a table. Its functions, called hooks, return data
and fft does the rest: fetching, caching, scheduling, recognizing known articles and storing them. fft reads
the file on every run, so edits apply from the next refresh without a restart.

```luau
return {
    api_version = 1,
    name = "example",
    description = "Read articles on a topic.",
    hosts = {"example.org"},
    config = {topic = "string", pages = "number?"},
    fetch = function(ctx: Context): Feed
        return {entries = {}}
    end,
}
```

## Plugin

| Field | Type | Meaning |
| --- | --- | --- |
| `api_version` | `number` | Always `1`. See [versioning](#versioning) |
| `name` | `string` | The filename without `.lua`: 1–64 ASCII letters, digits, `-` or `_`, starting with a letter or digit |
| `description` | `string?` | One line of plain text. fft trims it. Blank strings and control characters are errors |
| `hosts` | `{string}` | Every host the plugin fetches from, including those it is redirected to. `{}` if there are none. See below |
| `config` | `{[string]: string}?` | Options by name. See below |
| `fields` | `{[string]: ArticleField}?` | [Article fields](#articlefield) by local key, shared by both hooks |
| `fetch` | `((ctx: Context) -> Feed)?` | Makes the plugin a source for `fft add URL --plugin NAME` |
| `transform` | `((ctx: Context, entry: Entry) -> Entry?)?` | Makes the plugin a transform for `fft transforms` |

Types are written as in Luau: `{string}` is an array of strings, and a final `?` marks what you can leave out. Define
`fetch`, `transform` or both. Any other field is an error.

For [managed installs](cli.md#install-update-or-remove-a-plugin), fft also checks the hosts approved at installation.
This covers redirects and site icons. A new declaration or an edit cannot grant another host access.
Review and install the file again to approve a change.

Hosts are exact ASCII names or IPv4 addresses, without a scheme, port, path or wildcard. Upper and lower case are the
same, and listing a host twice is an error. Each part between dots has 1–63 letters, digits or hyphens, with no hyphen at
either end. Write international names in their `xn--` form. IPv6 addresses aren't supported.

Option types are `"string"`, `"number"` and `"boolean"`. Add `?` for an optional one, such as `"number?"`.
Option names follow the same rules as plugin names, and `url` is reserved. Missing, mistyped and undeclared
options are errors, and the hook isn't called.

### fetch

`fetch(ctx)` returns a [feed](#feed) with the articles it found. Return them all each time: fft recognizes
the ones it has. An article missing from the result stays in the library.

fft recognizes an article by its `id` and `url`, or without those by its title, date and content. Don't make up
an `id`. Set it only if the site has one. The [ingestion contract](ingestion.md#entry-identity) has the details.

Lists show the newest of several new articles first, by date. If any of them has no date, the first in `entries` counts as the newest.

If the hook raises an error or returns something invalid, nothing is stored. The feed keeps its articles, `fft list`
shows the error, and fft tries again later, waiting longer after each failure. So raise an error when a page doesn't
look as expected, for example with `assert(#entries > 0, "no articles found")`.

### transform

`transform(ctx, entry)` gets one new or changed [entry](#entry) at a time, from any kind of feed. Change it and
return it, or return nil to drop it. Return the entry you were given rather than a new table, so that fields
you don't use survive. Absent fields are nil, and both `tags` and `fields` are always absent at first. fft keeps the original `id`
whatever you return, but still rejects one that isn't valid, such as `""`.

**Dropping is permanent.** When the hook returns nil,

- later transforms don't run for that entry
- a new entry is never stored
- an article already in the library is deleted, unless it is starred. A starred one stays as it was, without the
  publisher's change
- fft remembers the entry, so it doesn't come back, even if you remove the transform or the publisher edits the
  entry again. It can only return if it changes so much that fft takes it for another article, or if you
  unsubscribe, which deletes all the feed's articles, and subscribe again

So try a filter with `fft plugin test FILE --feed ID` before using it. That command changes nothing.

Tags from all transforms add up. A transform doesn't see the tags of earlier ones or of the reader, and can't remove
them. When the publisher changes an entry, fft replaces the tags from transforms and keeps those set by the reader.
fft respects [reader edits](ingestion.md#tag-edits). It skips tags removed from an entry, redirects renamed
or merged names to the surviving tag and ignores deleted names until the reader reuses them.

Transforms run in order, the global list first, and each sees the changes of the one before. After an error the
entry is stored as published, without edits, tags or article fields from any transform, and `fft list` shows the error.
If a site asked the failed transform to wait, fft skips that transform for the rest of the refresh. Entries that reach it
are also stored as published. Existing articles aren't transformed until their publisher changes them.

## Feed

| Field | Type | Meaning |
| --- | --- | --- |
| `title` | `string?` | The feed's name |
| `site_url` | `string?` | The site's address, as an absolute HTTP(S) URL |
| `entries` | `{Entry}` | The [entries](#entry). `{}` if there are none |

As in entries, blank strings and unknown fields are errors, and JSON null counts as absent except for `entries`.

## Entry

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | `string?` | The site's own ID. Convert numbers with `tostring` |
| `url` | `string?` | An absolute HTTP(S) URL without credentials, backslashes or control characters. Use [`el:link`](#ellinkname-string-string) for relative links |
| `title` | `string?` | Plain text. fft trims it and collapses whitespace |
| `author` | `string?` | Plain text, treated like the title |
| `published_at` | `number?` | Whole Unix seconds [in range](#limits), as from [`ctx.date`](#ctxdatetext-string-number) |
| `updated_at` | `number?` | Like `published_at` |
| `content` | `string?` | HTML, so escape plain text. Use absolute URLs. fft sanitizes it for display |
| `fields` | `{[string]: number \| string \| boolean}?` | Values for this plugin’s [article fields](#articlefield). Output only |
| `tags` | `{string}?` | Tags to add. Only for transforms, and an error in `fetch` |

Set at least one of `url`, `title` and `content`. Leave out what you don't have: blank strings and unknown fields
are errors. JSON null counts as absent, except for `tags`. Custom text values in `fields` have their own blank rule below.

Leave `tags` out or use a list without gaps, which may be empty. Tags are case-sensitive and can't be blank or contain
NUL characters. fft trims spaces around them.

A transform may return any field of a feed's entry unchanged, even if it breaks these rules.

## ArticleField

| Field | Type | Meaning |
| --- | --- | --- |
| `type` | `"number" \| "text" \| "boolean" \| "timestamp"` | The kind of value the hook can supply |
| `label` | `string` | Plain text for display. fft trims it. Blank labels and control characters are errors |

Declare fields once in the plugin table. Each key follows the same rules as a plugin name, including case.
Keep a key stable when changing its label. fft prefixes it with the plugin name, so the key below becomes
`scores.points`. Use only the local key inside the plugin.

```luau
return {
    api_version = 1,
    name = "scores",
    hosts = {},
    fields = { points = { type = "number", label = "Points" } },
    transform = function(ctx, entry)
        entry.fields = { points = 42 }
        return entry
    end,
}
```

A source can return the same `fields` table on each entry in `fetch`. All values are optional.

- `number` accepts a finite Luau number, including fractions and zero.
- `text` accepts a UTF-8 string without NUL. fft trims surrounding whitespace. Empty or whitespace-only text counts as omitted.
- `boolean` accepts `true` or `false`, including an explicit `false` when the answer is known.
- `timestamp` accepts whole Unix seconds in the [same range](#limits) as `published_at`. Use `ctx.date` for dates in strings.

Omit a value with nil or `ctx.json.null`. Undeclared keys are errors even with JSON null. fft checks sizes before
trimming and never converts between types. For example, use `tonumber` on a score taken from page text.
The usual fetch and transform error rules apply.

See [hackernews.lua](../examples/plugins/hackernews.lua) for a transform that reads two numbers from
RSS description HTML, and [the example instructions](../examples/README.md#hacker-news) to try it offline
or assign it to one subscription.

fft collects contributions in order, starting with the source, then global and per-feed transforms.
Each hook supplies only its own values. Returning a new entry table leaves earlier contributions intact.
If a plugin runs more than once, including as both source and transform, its last explicit value for each key
wins. Omitting a key leaves any earlier value from this run alone. A failed chain keeps only the publisher's
values. A drop follows the [usual rules](#transform). Try `fft plugin test FILE --json` to see qualified keys.

fft reloads the plugin for every call. During one fetch, keep each field's type stable and stay within the
[limit](#limits) on distinct keys per plugin across all calls. A transform that returns an entry with a
conflicting declaration fails even if it omitted the value. A label change keeps the key and type.

For [explicit extraction from stored articles](cli.md#extract-fields-from-stored-articles),
fft invokes just the assigned transform. HTTP, KV and log calls raise errors.
Only returned `fields` can update the library. Return nil to skip the article.
An omitted field keeps its previous observation. The input may already reflect
edits made by this or another transform.

## Context

Both hooks get a fresh `ctx`. Its functions take a dot, as in `ctx.log("hi")`. The methods of pages and elements
take a colon, as in `page:html()`. Failures raise errors that you can catch with `pcall`. Strings
you pass to fft must be valid UTF-8.

Headings show the same types as the [editor support](plugins.md#set-up-your-editor). A `?` marks a value that can be nil.

### `ctx.config: Config`

The options of the subscription or transform, plus the subscription URL in `ctx.config.url`. Options left out are nil.

### `ctx.http.get(url: string): Page`

Fetches an HTTP(S) URL without credentials, using GET. The host must be in `hosts`, and so must every host it redirects to. Anything but a
successful response raises an error such as `HTTP 404 Not Found`. A declared host that leads to a private network despite a
public name must also be in [`local_hosts`](configuration.md#feeds-on-your-own-network). There are no other methods, request headers,
cookies or credentials.

fft remembers recent pages and asks the server whether they changed, so repeated fetches are cheap for sites that
support it. It respects Retry-After: if a run fails after the site asked to wait, the next one waits that long.

### `ctx.kv.get(key: string): string?`

Reads a stored value, or nil. Values belong to the plugin, so all its subscriptions share them. Include
`ctx.config.url` in the key to keep them apart.

### `ctx.kv.set(key: string, value: string?): nil`

Stores a string for later runs and returns nil. The key can't be empty. Pass nil to delete the key. Use `ctx.json` for anything else. The value is stored
at once and stays even if the run fails later. It starts empty in `fft plugin test` and is gone afterwards.

### `ctx.log(message: string): nil`

Returns nil. Writes to the log of `fft serve`. `fft plugin test` prints it. Don't log secrets, such as tokens from
options. fft keeps them out of its own messages, but writes yours as they are.

### `ctx.date(text: string): number`

Converts a date to Unix seconds. It accepts RFC 3339, RFC 2822 and HTML dates such as `2026-12-18`,
`2026-12-18T10:00` and `2026-12-18T10:00:00+0100`. A date alone means midnight, and a missing offset means UTC.
Anything else raises an error, so rewrite other formats first as in [notices.lua](../examples/plugins/notices.lua).

### `ctx.json.null: any`

JSON null. `ctx.json.decode` returns it for nulls, as tables can't hold nil. It counts as true in conditions,
so compare with `value == ctx.json.null`.

### `ctx.json.decode(text: string): any`

Parses JSON. Numbers lose precision above 2^53, so prefer string IDs where an API has both.

### `ctx.json.encode(value: any): string`

Writes JSON. Tables need either only string keys or a list without gaps. An empty table becomes `{}`. For an empty
list, use `ctx.json.decode("[]")`. Pages, elements, functions, NaN and infinity raise errors.

## Page

### `page:url(): string`

The final URL after redirects.

### `page:text(): string`

The body as UTF-8, for example to decode as JSON. fft converts it from the encoding the server or page declares.

### `page:html(): Element`

Parses the body as HTML and returns the root element. Every call parses again, so keep the result. fft doesn't run
JavaScript. If an article isn't in the page source, look for a JSON API that the page loads it from.

## Element

### `el:select(css: string): {Element}`

All matching descendants in document order, or `{}`. An invalid selector raises an error. The element itself
is never in the result, but `:scope` stands for it in a selector, as in `:scope > li` for its direct children. Only the
root from `page:html()` can match too, with `html`.

### `el:select_one(css: string): Element?`

The first match, or nil.

### `el:text(): string`

The text of the element and everything in it, with entities decoded and whitespace as in the source.
This includes the contents of `<script>` and `<style>`.

### `el:attr(name: string): string?`

An attribute as written in the source, or nil. Use lowercase names.

### `el:link(name: string): string?`

A link attribute, such as `href` or `src`, as an absolute URL. It respects the page's `<base>`. Returns nil if the
attribute is missing or isn't an HTTP(S) link. A blank attribute gives the address of the page or its `<base>`, as in
a browser.

## Sandbox

Install only plugins you trust. The sandbox limits what a mistake or a bad plugin can do: it can't read files,
run programs, see your library beyond the entries it transforms, or reach undeclared hosts. It can still send
what it sees to the hosts it declares, so check `hosts` in `fft plugin list`.

fft looks for a feed's icon on its `site_url`, also only on the declared hosts. Declare the site's host, and that of its
icon if it differs, to get one. fft notices a newly declared host within a week.

Every run starts from scratch in its own process. Globals don't survive. Use `ctx.kv` for that.

| Available | |
| --- | --- |
| Functions | `assert`, `error`, `gcinfo`, `getmetatable`, `ipairs`, `newproxy`, `next`, `pairs`, `pcall`, `rawequal`, `rawget`, `rawlen`, `rawset`, `select`, `setmetatable`, `tonumber`, `tostring`, `type`, `typeof`, `unpack`, `xpcall` |
| Libraries | `bit32`, `math`, `string`, `table`, `utf8` |
| Variables | `_G`, `_VERSION` |

These work as in the [Luau library](https://luau.org/library/). Notably there is no `print` (use `ctx.log`),
`os` (use `ctx.date`), `require`, `coroutine`, `io`, `debug` or `loadstring`.

## Limits

Per run, meaning one call of a hook:

| Limit | Value |
| --- | --- |
| Running time, without waiting for fft's services | 500 ms |
| Time waiting for HTTP, storage and logging | 35 s |
| Calls to HTTP, storage and logging together | 128 |
| Memory for Luau values | 16 MiB |
| Memory including pages and parsed HTML | 64 MiB |
| Result as JSON, also for `ctx.json.encode` | 1 MiB |
| Nesting of a result | 64 levels |
| Values in a result | 65536 |
| Options and entry passed to a hook, as JSON | 2 MiB |

Running out of time, calls or total memory ends the run, even inside `pcall`.

| Limit | Value |
| --- | --- |
| Plugin file | 256 KiB |
| Plugin description | 256 bytes |
| Plugin name | 64 bytes |
| Hosts, and options, per plugin | 128 |
| Article fields per plugin | 16 |
| Article field key | 64 bytes |
| Article field label | 128 bytes |
| Article field text value | 1 KiB |
| Host name | 253 bytes |
| Part of a host name between dots | 63 bytes |
| Dates, as Unix seconds, inclusive | -210866760000 to 253402300799 |
| Entries used from one fetch, in order | 5000 |
| Page, decompressed | 8 MiB |
| URL | 8 KiB |
| Time for a page, with redirects | 30 s |
| Redirects for a page | 10 |
| Requests to a host at once, across all of fft | 4 |
| Pages remembered for revalidation, across all plugins | 32 |
| Size of those pages together | 16 MiB |
| CSS selector | 1 KiB |
| Log message | 4 KiB |
| Storage key | 1 to 256 bytes |
| Storage per plugin, keys and values together | 64 KiB |
| Plugin processes at once | 8 |

## Versioning

`api_version` names the contract on this page, separately from fft's own version. For version 1:

- A plugin that keeps to this page also works with later fft releases that support version 1. What is documented
  here keeps its name, type and meaning, and limits don't get stricter.
- fft may add to it: functions, optional plugin, feed and entry fields, globals, accepted date formats and higher
  limits. So don't rely on something being absent or failing.
- Anything that would break such a plugin gets a new version number. fft never runs a plugin under another version
  than it declares. It refuses versions it doesn't support with an error that names the version, and keeps the
  feed's articles.

A change may still be needed to fix a security problem. The promise doesn't cover the wording of errors and logs,
how long pages stay cached, anything this page doesn't mention, or the type definitions, whose format depends on the
Luau tools.
