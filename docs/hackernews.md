# Rank Hacker News stories in the reader

Find the busiest discussions among stories with at least 100 points and 20 comments.
You can do the whole setup in the [reader](getting-started.md), including on a phone.

## Add the plugin to your feed

1. If you already follow <https://hnrss.org/frontpage>, keep that subscription. Otherwise,
   choose **Add feed**, enter that address and choose **Find feed**. In an empty library,
   enter the address directly on the first screen. Wait for the stories to appear.
2. In the sidebar, open **…** beside the feed and choose **Plugins…**. If `hackernews` is
   already installed, go to step 5. Otherwise choose **Install a plugin…**.
3. Paste this GitHub link into **Plugin address**, or choose a downloaded `hackernews.lua`
   under **Plugin file**. Choose **Review**.

   <https://github.com/buntec/food-for-thought/blob/main/examples/plugins/hackernews.lua>

4. Check that the name is `hackernews`, the fields are **Points** and **Comments** (both numbers)
   and the plugin cannot make network requests. Expand **Source code** to read it.
   Only install code you trust. A plugin can read or drop articles. Check **Already in use** if
   shown, since restoring a missing plugin can resume processing on those feeds.
   Choose **Install**, then **Done**.
5. In **Plugins**, choose **Turn on** beside `hackernews`, then **Save**. Use it once, before
   any plugin that rewrites the description. If it already runs on this feed or every feed,
   skip this step.

## Fill in the stories you have

Turning the plugin on covers new stories and stories the publisher changes. To get counts
for the stories already in your library, stay in the feed's **Plugins** dialog.

1. Under **Existing articles**, choose **Preview values…**. Check the sample titles and counts.
   The preview saves nothing.
2. Choose **Fill in values**. fft works through the articles in batches. If the dialog shows
   **Paused**, choose **Retry page**. If the plugin changes, close the dialog and preview again.
   Completed batches stay saved. See [how to resume after an interruption](getting-started.md#fill-in-values-for-existing-articles).
3. When fft finishes, select **Choose columns…**, check **Points** and **Comments**, close the picker and choose
   **Done** in each dialog. You can also change these choices from **Columns** above the feed.
   On a phone the counts appear under each headline.

The [plugin](../examples/README.md#hacker-news) reads the RSS description from the last fetch.
A dash means a count was missing or unreadable. Zero is a count. Filling in stored stories
keeps any previous value when it finds no replacement. It can't recover newer scores.

## Rank the discussions

1. Open the feed and choose **Unread** or **All**. Open **Sort and filter** beside **Columns**.
   Set **Filter by** to **Points**, choose **At least**, enter `100` and choose **Add filter**.
2. Repeat for **Comments** with `20`. Both counts must be present and meet their thresholds.
3. Open **Sort and filter** again. Set **Sort by** to **Comments** for the highest counts first.

On the next scheduled refresh, or when you choose **…** → **Refresh** beside the feed,
fft fills in new and changed stories automatically. Once a story leaves the feed, its counts
stay at the last values fft saw. Choose **Update results** to reorder the list or **Show new
entries** to include new arrivals. See [sorting and filtering](getting-started.md#sort-and-filter-a-feed).

## Update or turn off the plugin

- Open **Settings** → **Manage plugins…**. For a URL install, choose **Check for update** and
  confirm the check. Review the changes before choosing **Update**. fft never polls the URL.
  For a file install, use **Install plugin** with the new file.
- To turn it off under **This feed**, open **…** → **Plugins…** beside the feed. If it runs
  under **Every feed**, you can only turn that use off for the whole library, in **Settings**
  → **Manage plugins…** → **Plugins for every feed…**.
- In the appropriate list, choose **Remove** next to `hackernews`, then **Save**. Confirm
  **Turn off and save** if prompted. Each feed that loses its last use of the plugin loses
  both columns and their values. Articles, stars and read states stay. Choose **Reset sort
  and filters** if the list still refers to those fields.
- Once no feed uses it, choose **Remove…** in **Settings** → **Manage plugins…** to delete
  the file. Manage [Home Manager links](nix.md#files-you-cant-edit) in Nix.

## Command-line alternative

Keep the same subscription. Find its ID with `fft list` and replace `12` below with that ID.
Review the file and its uses before confirming installation. In a checkout you can substitute
`examples/plugins/hackernews.lua` for the URL.

```sh
fft plugin install https://github.com/buntec/food-for-thought/blob/main/examples/plugins/hackernews.lua
fft transforms --all --json
fft transforms 12 --json
```

The next example assumes both lists are empty. **`--set` replaces the entire per-feed list.**
Keep any existing entries and options, and avoid adding the plugin twice.

```sh
fft transforms 12 --set '[{"name":"hackernews"}]'
fft extract-fields 12 hackernews --limit 100
```

Check the preview before saving that page.

```sh
fft extract-fields 12 hackernews --limit 100 --apply
```

If the report gives a [continuation](cli.md#extract-fields-from-stored-articles), add the
same `--before` value to the preview and apply commands for the next page.

Open the feed in the reader. Choose **Columns**, check **Points** and **Comments**, then
close the picker and [rank the discussions](#rank-the-discussions). Each browser remembers
its own column choices.

## Try the offline sample

For a repeatable example, run `just test-browser hackernews.browser.ts` from a
[development checkout](development.md), or start a temporary library yourself.
For the manual sample, you need Python 3 and free ports 8000 and 3001. In a fresh terminal
at the repository root, [build fft from this checkout](development.md#standalone-release).
An installed release may lack **Install a plugin…** even if it shows the same version number.

```sh
just build
export PATH="$PWD/target/release:$PATH"
```

In the same terminal, start the temporary library. The sample serves the feed locally and
keeps the site icon check on loopback.

```sh
demo=$(mktemp -d)
export FFT_CONFIG_DIR="$demo/config" FFT_DATA_DIR="$demo/data"
export NO_PROXY=127.0.0.1
mkdir -p "$demo/rss"
publish_sample() {
  sed 's|<link>https://news.example.org/</link>|<link>http://127.0.0.1:8000/</link>|' \
    "examples/hackernews/$1" > "$demo/rss/feed.xml"
}
publish_sample frontpage.xml
python3 -m http.server 8000 --bind 127.0.0.1 --directory "$demo/rss" &
rss_pid=$!
fft serve --port 3001 &
reader_pid=$!
```

Open <http://127.0.0.1:3001> in a private window. Follow the reader steps above using
`http://127.0.0.1:8000/feed.xml` for the feed. Choose `examples/plugins/hackernews.lua` under
**Plugin file** and select **Unread** when ranking the stories.

Of 60 stories, 58 get values. Both counts appear on 55 stories, one on three and neither on two.
The filters match 52 stories. “A mill powered by tides” leads
with 135 comments. “A pocket planetarium” just qualifies with 100 points and 20 comments.

Wait at least a second after the first fetch so the file timestamp changes. Run
`publish_sample later-with-arrival.xml` in the same terminal. Choose
**Refresh** beside the feed, then **Show new entries**. The clock story rises from 99 points
and 27 comments to 186 points and 150 comments. It now leads “A mechanical tide gauge”, a
new story with 140 comments.

Stop both servers, then close the terminal. You can discard the printed temporary directory.

```sh
kill "$reader_pid" "$rss_pid"
echo "$demo"
```
