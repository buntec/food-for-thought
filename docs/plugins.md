# Follow a site without a feed

This tutorial starts with a page that needs no code and ends with your own plugin. It uses a small made-up site
that you run yourself, so every step gives the results shown here. You need fft [installed](installation.md), its
repository, Python 3 to serve the site, and a text editor.

- [Install or update a plugin](#install-or-update-a-plugin)
- [Manage installed plugins](#manage-installed-plugins)
- [Turn plugins on or off for a feed](#turn-plugins-on-or-off-for-a-feed)
- [Run plugins on every feed](#run-plugins-on-every-feed)
- [Set up](#set-up)
- [When selectors are enough](#when-selectors-are-enough)
- [Write a plugin](#write-a-plugin)
- [Set up your editor](#set-up-your-editor)

## Install or update a plugin

If you already have a plugin, you can install it in the reader without the tutorial setup.

1. Choose **Install plugin** in **Settings**, or open **…** next to a feed and choose **Plugins…** →
   **Install a plugin…**. Pick a UTF-8 `.lua` file up to 256 KiB on the device
   you're using, or paste a file address. The [examples on GitHub](https://github.com/buntec/food-for-thought/tree/main/examples/plugins)
   open separately. You can paste the GitHub address of an individual file. For other sites use the raw file's
   HTTPS address. HTTP works on [trusted local hosts](configuration.md#feeds-on-your-own-network).
2. Choose **Review**. The computer running fft downloads the plugin if you entered an address.
   Check its name, origin, options and article fields. Expand **Source code** to read the file.
   **Only install plugins you trust.** A plugin can read or drop articles and send data to the listed hosts.
   With no approved hosts it cannot make network requests. Adding hosts requires another review.
3. Check the existing uses, including **All feeds**, individual feeds and feeds provided by the plugin.
   Installing creates no assignments and leaves stored articles alone. Restoring a missing or broken plugin
   can restart processing on the next refresh, including for source subscriptions imported through OPML.
   A plugin that changes articles runs on new articles and those the publisher changes.
4. Choose **Install**, or **Update** for an existing file with the same plugin name. Choose **Done** to return.

If the plugin only provides feeds, [subscribe from the command line](#4-subscribe) with
`fft add URL --plugin NAME`. A plugin that changes articles can be [turned on for an existing feed](#turn-plugins-on-or-off-for-a-feed).

fft saves exactly what you reviewed. It never checks the address for updates on its own.
To check a saved address, open **Settings** → **Manage plugins…** and choose **Check for update**.
Confirm the check to download the current version for review. You can also repeat the installation
steps with a new file or address. An update must keep the plugin name.
Check the new hosts and any incompatible uses. When fft next updates the field definitions, removing a
field or changing its type deletes its stored values. The review lists the affected feeds and counts.

If the file was edited or installed by hand, confirm replacement separately. Manage symbolic links where
you created them, for example in Home Manager. fft cannot install into a read-only directory. If a review
expires because a file, permission or affected feed changed, choose **Review again** and check the new
details before confirming. For an address this downloads a fresh copy.

On the command line, use `fft plugin install FILE` or `fft plugin install URL`. Follow the
[CLI guide](cli.md#install-update-or-remove-a-plugin) to check for updates or remove a plugin.
For everything a plugin can use, see the [API reference](plugin-api.md).

## Manage installed plugins

Open **Settings** → **Manage plugins…** to see where each plugin came from, which hosts it may contact,
which article fields it provides and where it runs. For a plugin installed by fft, only hosts in both
the current declaration and the approved list are allowed. **Approved if declared** shows other hosts
you already approved that the plugin could declare on a later run.

Choose a feed name to open its **Plugins** dialog, or **Every feed** to edit the shared list.
A missing file can still have uses, including imported feeds.

Check **Problems** for broken files, missing functions, invalid options and errors from the last refresh.
Fix article options in the list that uses the plugin. For a source subscription,
[change options from the command line](cli.md#change-selectors-or-options).
Edit code in a text editor and install the corrected file. If you changed a file on the server,
reopen **Manage plugins…** to read it again.

For an unused file, choose **Remove…** and confirm. If the file or its uses changed, check the refreshed
list before trying again. To free a plugin that's still in use, remove it from each list and save.
If it provides a feed, it stays in use until you unsubscribe. **Removing a feed deletes its articles,
including starred ones.** Manage linked files in their original location, such as Home Manager.

An unused install record can remain if the file went missing or became a symbolic link.
**Forget install record…** leaves the link and its target alone. This also removes the limits set
by your review. Linked code can then contact any host it declares, even after future changes.

## Turn plugins on or off for a feed

1. In the sidebar, choose **…** beside the feed, then **Plugins…**. Plugins for every feed run first.
   The numbered list below them belongs to this feed. Each plugin receives the previous one's edits.
2. Choose **Turn on** under an available plugin. You can [install one](#install-or-update-a-plugin) here too.
   After an update or restoration, check the existing options. There's no need to add it again.
   If the new version rejects an old option, choose **Remove option** and fill in any new required values.
3. Fill in the options. For an optional value, check **Set** to supply it. An empty string, zero and an
   unchecked boolean each pass a value. Clear **Set** to leave the option out. Options may contain secrets.
   Anyone with access to the reader can see them.
4. Use **Add again** for another set of options. For example, add [topics](../examples/plugins/topics.lua)
   twice, once with `tag` set to `travel` and `words` to `ferry, train`, then with `software` and `release, beta`.
   Move a plugin with the up and down arrows, or choose **Remove** to take it off this list.
5. Choose **Save**. If the list or a plugin changed while you were editing, choose **Reload and compare**.
   Check the saved order and options against your draft. Include any changes you want to keep before choosing
   **Replace saved list**, or choose **Discard my edits** to keep the saved list.

Plugins run automatically on new articles and ones the publisher changes. To
[fill in values for existing articles](getting-started.md#fill-in-values-for-existing-articles),
choose **Preview values…** after saving. This requires a single use of that plugin across both lists.

During a feed refresh a plugin can drop an article permanently,
as [mute](../examples/plugins/mute.lua) does. Removing the plugin won't bring the article back.
fft protects existing starred articles from being dropped.

Removing the last use of a plugin on a feed immediately deletes its stored field values, even on starred
articles. A plugin that still runs for every feed or provides this feed remains in use. Changing a field's
type or removing it from a plugin also deletes its values when fft updates the fields. A missing plugin
can retain values. Reinstall it to resume processing, or remove its use and confirm the loss.

## Run plugins on every feed

Choose **Settings** → **Manage plugins…** → **Plugins for every feed…**. Use the same controls as for
[one feed](#turn-plugins-on-or-off-for-a-feed) to set options, change the order and save. This list runs
first on all feeds, including future subscriptions. A plugin can permanently drop articles from any of them.

Saving checks field definitions across the library. Removing the last use on a feed deletes its stored
values there. Even plugins you keep can lose values if a field disappeared or changed type. The shared
editor gives a general warning without listing individual feeds or fields.

## Set up

In one terminal, serve the site from fft's repository and leave it running:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory examples/site
```

In a second terminal, give the tutorial a new directory for its config and library, so that your real ones stay
as they are:

```sh
export TUTORIAL="$(mktemp -d)"
export FFT_CONFIG_DIR="$TUTORIAL/config"
export FFT_DATA_DIR="$TUTORIAL/data"
```

Use this terminal for all commands below, as the settings last until you close it. With a real site, first try `fft add URL`. Many sites have a feed that
they don't mention, and fft looks for it.

## When selectors are enough

Open http://localhost:8000/news/ and view the page source. Each article looks like this:

```html
<article>
  <h2><a href="lighthouse.html">Lighthouse opens to visitors</a></h2>
  <time datetime="2026-12-17">Thursday</time>
  <p class="summary">Climb the <em>142 steps</em> every weekend until March.</p>
</article>
```

Every article has the same structure, with each part in its own element. Tell fft where to find them and look at
the result:

```sh
fft add http://localhost:8000/news/ --item article --link 'h2 a' \
  --date time --content .summary --preview
```

```text
Found 2 entries
Lighthouse opens to visitors  http://localhost:8000/news/lighthouse.html
  Published: 1797465600
  Climb the <em>142 steps</em> every weekend until March.
Fish market moves indoors  http://localhost:8000/news/market.html
  Published: 1797292800
  Stalls are in the old net loft over the winter.
```

That is all there is to get, so subscribe by leaving out `--preview`:

```sh
fft add http://localhost:8000/news/ --item article --link 'h2 a' \
  --date time --content .summary
```

You're done without a plugin. The reader can do the same under “Add feed”, “Follow a page without a feed”. The [command line guide](cli.md#follow-an-html-page-with-css-selectors) explains the options.

Now try the same with http://localhost:8000/notices/:

```sh
fft add http://localhost:8000/notices/ --item '#notices > li' --link a \
  --date .meta --content .text --preview
```

```text
Warning: could not parse 3 dates; expected an HTML date or datetime, RFC 3339 or RFC 2822
Found 3 entries
```

The titles and links are fine, but the dates are missing. The page has them in words, together with the author:

```html
<p class="meta">18 December 2026, Ferry Office</p>
```

If you can live without dates and authors, selectors are still enough. Write a plugin when you need to

- take text apart or put it together, as here
- read several pages, or the full text behind each link
- read a JSON API
- skip some of the items

Neither selectors nor plugins run a page's JavaScript. If the articles aren't in the page source, look in the
network tab of your browser's developer tools for a JSON API that the page loads.

## Write a plugin

### 1. Create it

```sh
fft plugin new notices
```

This creates `notices.lua` and prints its full path. Next to it are type definitions for
[your editor](#set-up-your-editor). The new plugin collects all links of a page. Try it:

```sh
fft plugin test "$TUTORIAL/config/plugins/notices.lua" --url http://localhost:8000/notices/
```

It fails with `undeclared host: localhost. Add it to hosts in the plugin`. A plugin can only reach the hosts it
lists, without the port. Open the file and change that line:

```luau
    hosts = {"localhost"},
```

Run the test again:

```text
Log: Found 4 links
Feed: {"site_url":"http://localhost:8000/notices/","title":null}
Entries: 4 (0 dropped)
```

`fft plugin test` runs the plugin and prints what it returns, but stores nothing. Run it after every change.

### 2. Pick the right elements

One of the four links isn't a notice. Replace the whole file with this version, which reads the list items:

```luau
--!strict
return {
    api_version = 1,
    name = "notices",
    description = "Read dated notices from the example site.",
    hosts = {"localhost"},

    fetch = function(ctx: Context): Feed
        local page = ctx.http.get(ctx.config.url)
        local entries: {Entry} = {}
        for _, item in ipairs(page:html():select("#notices > li")) do
            local link = item:select_one("a[href]")
            if link then
                local entry: Entry = {url = link:link("href"), title = link:text()}
                table.insert(entries, entry)
            end
        end
        return {title = "Harbour Notices", site_url = page:url(), entries = entries}
    end,
}
```

- `fetch` runs on every refresh. `ctx` is how it talks to fft, and `ctx.config.url` is the address you subscribe to.
- `select` finds all elements for a CSS selector and `select_one` the first, or nil if there is none.
- `link:link("href")` returns the full address, where `link:attr("href")` would return `ferry.html`.
- `: Context` and the other types are optional. They help your editor find mistakes.

Return all articles on the page every time. fft knows which ones are new. The test now prints three entries.

### 3. Add the date, author and text

`ctx.date` understands dates such as `2026-12-18`, so the plugin has to rewrite `18 December 2026`. The text goes into
`content`, which is HTML, so characters such as `&` need escaping. This is the finished plugin:

```luau
--!strict
local MONTHS: {[string]: number} = {
    January = 1, February = 2, March = 3, April = 4, May = 5, June = 6, July = 7,
    August = 8, September = 9, October = 10, November = 11, December = 12,
}

-- Content is HTML, so escape text before putting it there.
local function escape(text: string): string
    return (text:gsub("[&<>]", {["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;"}))
end

-- Reads dates such as "18 December 2026". Returns nil for any other text.
local function parse_date(ctx: Context, text: string): number?
    local day, month, year = text:match("^(%d+) (%a+) (%d+)$")
    if not (day and month and year and MONTHS[month]) then
        return nil
    end
    -- ctx.date raises an error for impossible dates such as 31 February.
    local iso = string.format("%s-%02d-%02d", year, MONTHS[month], tonumber(day) or 0)
    local ok, date = pcall(ctx.date, iso)
    return if ok then date else nil
end

return {
    api_version = 1,
    name = "notices",
    description = "Read dated notices from the example site.",
    hosts = {"localhost"},

    fetch = function(ctx: Context): Feed
        local page = ctx.http.get(ctx.config.url)
        local entries: {Entry} = {}
        for _, item in ipairs(page:html():select("#notices > li")) do
            local link = item:select_one("a[href]")
            if link then
                local entry: Entry = {url = link:link("href"), title = link:text()}

                -- For example "18 December 2026, Ferry Office"
                local meta = item:select_one(".meta")
                if meta then
                    local when, author = meta:text():match("^(.-), (.+)$")
                    entry.author = author
                    entry.published_at = parse_date(ctx, when or "")
                    if not entry.published_at then
                        ctx.log("No date for " .. link:text())
                    end
                end

                local text = item:select_one(".text")
                if text then
                    entry.content = "<p>" .. escape(text:text()) .. "</p>"
                end
                table.insert(entries, entry)
            end
        end
        -- A redesign should show up as an error, not as a feed that went quiet.
        assert(#entries > 0, "no notices found, has the page changed?")
        return {title = "Harbour Notices", site_url = page:url(), entries = entries}
    end,
}
```

Test it again:

```text
Log: No date for Mooring fees
Feed: {"site_url":"http://localhost:8000/notices/","title":"Harbour Notices"}
Entries: 3 (0 dropped)
  1. {"author":"Ferry Office","content":"<p>The last boat leaves at 18:30 &amp; runs on weekdays only.</p>","published_at":1797552000,"source_id":null,"title":"Winter ferry times","updated_at":null,"url":"http://localhost:8000/notices/ferry.html"}
```

followed by the other two. The last notice says "Until further notice" instead of a date. The plugin logs that and
keeps the notice, as one odd item shouldn't stop the feed. The `assert` is for the opposite case: if nothing
matches any more, the page has changed, and an error tells you so.

### 4. Subscribe

```sh
fft add http://localhost:8000/notices/ --plugin notices
fft entries
```

Your feed works. `fft serve` refreshes it every hour like any other, and you can read it at http://127.0.0.1:8003.

If the site changes one day, `fft list` shows the error and your articles stay. Fix the plugin, test it, and run
`fft refresh`. There is nothing to restart.

### 5. Keep a saved response

With a saved response you can work on the plugin offline and without bothering the site:

```sh
fft plugin test "$TUTORIAL/config/plugins/notices.lua" --url http://localhost:8000/notices/ \
  --save "$TUTORIAL/notices.jsonl"
fft plugin test "$TUTORIAL/config/plugins/notices.lua" --url http://localhost:8000/notices/ \
  --replay "$TUTORIAL/notices.jsonl"
```

Add `--json` to check the result in a script or in CI. The [command line guide](cli.md#develop-a-plugin) covers
the output and exit codes.

### 6. Change entries with a transform

A transform edits, tags or drops entries from any feed, including ordinary ones. Create one that tags entries
with its own name, and try it on the stored notices. `fft list` shows the feed's number, here 2:

```sh
fft plugin new harbour --transform
fft plugin test "$TUTORIAL/config/plugins/harbour.lua" --feed 2
fft transforms 2 --set '[{"name":"harbour"}]'
```

`--set` replaces the feed's whole list of transforms. From now on new and changed notices get the tag. Existing ones
stay as they are.

Transforms can also add [typed article fields](plugin-api.md#articlefield) to an ordinary RSS feed.
The [Hacker News example](../examples/README.md#hacker-news) shows how to test, install and assign
a transform to your existing front page subscription. It reads Points and Comments from the HTML
in `entry.content` without fetching the linked pages. [Fill in existing stories in the reader](hackernews.md#fill-in-the-stories-you-have).
Refreshes cover new and publisher-changed stories. Counts stop updating when a story leaves the feed.

### 7. Clean up

Stop the site with Ctrl-C. To keep a plugin, install it in your usual library from a separate
terminal, using the full path shown by `fft plugin new`. For example, run `fft plugin install /path/to/notices.lua`.
Then delete the tutorial's directory:

```sh
rm -r "$TUTORIAL"
unset TUTORIAL FFT_CONFIG_DIR FFT_DATA_DIR
```

### Where to go from here

- The [examples](../examples/README.md) read several pages and a JSON API, and filter and tag entries
- The [API reference](plugin-api.md) has every function, the limits and what stays compatible
- Be a good guest: check the site's terms, request only the pages you need, and leave the refresh interval alone

## Set up your editor

`fft plugin new` puts two files for editors next to your plugins and leaves them out of `fft plugin list`:

- `fft.d.luau` describes the API for completion, documentation and type checks. fft replaces it, so don't edit it
- `.vscode/settings.json` has settings for VS Code. fft creates it only if there is none

Run `fft plugin types` after updating fft, or to add them to plugins you already have. Type checks come from
[luau-lsp](https://github.com/JohnnyMorganz/luau-lsp). They help while writing. fft itself ignores the types. To check
all plugins from a terminal, run this in the `plugins` folder:

```sh
luau-lsp analyze --platform=standard --definitions:@fft=fft.d.luau *.lua
```

**VS Code:** install the [Luau Language Server](https://marketplace.visualstudio.com/items?itemName=JohnnyMorganz.luau-lsp)
extension and open the `plugins` folder itself, not a file or a parent folder.

**Neovim** 0.11 or later: install `luau-lsp` and add this to your `init.lua`. It applies to `.lua` files next to an
`fft.d.luau`, wherever they are.

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "lua",
  callback = function(event)
    local dir = vim.fs.dirname(vim.api.nvim_buf_get_name(event.buf))
    if not vim.uv.fs_stat(dir .. "/fft.d.luau") then
      return
    end
    vim.bo[event.buf].filetype = "luau"
    vim.lsp.start({
      name = "fft",
      cmd = { "luau-lsp", "lsp", "--definitions:@fft=" .. dir .. "/fft.d.luau" },
      root_dir = dir,
      settings = {
        ["luau-lsp"] = {
          platform = { type = "standard" },
          -- Not available to plugins
          types = { disabledGlobals = { "coroutine", "debug", "os", "print", "require" } },
        },
      },
    })
  end,
})
```

**Other editors** with support for language servers: treat the plugins as Luau rather than Lua, and start the server
with the full path of the definitions:

```sh
luau-lsp lsp --definitions:@fft=/path/to/plugins/fft.d.luau
```

Set `luau-lsp.platform.type` to `standard`, as the default is Roblox. The VS Code settings file shows the other
useful setting, `disabledGlobals`.
