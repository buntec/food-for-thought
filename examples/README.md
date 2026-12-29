# Example plugins

| Plugin | Shows |
| --- | --- |
| [notices.lua](plugins/notices.lua) | A simple scraper. The [tutorial](../docs/plugins.md) builds it step by step |
| [stories.lua](plugins/stories.lua) | Several pages: a listing with "Older" links, and the full text of each story |
| [releases.lua](plugins/releases.lua) | A JSON API, with an option |
| [mute.lua](plugins/mute.lua) | A transform that drops entries by words in the title |
| [topics.lua](plugins/topics.lua) | A transform that tags entries by words in the title |
| [hackernews.lua](plugins/hackernews.lua) | A [Hacker News transform](#hacker-news) that adds numeric Points and Comments columns |

The sources read a made-up site in [site](site). To try one, serve the site from the repository's root and leave
it running:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory examples/site
```

Then, in another terminal:

```sh
fft plugin test examples/plugins/stories.lua --url http://localhost:8000/stories/
```

The `.jsonl` files are saved responses, so this also works without the site:

```sh
fft plugin test examples/plugins/stories.lua --url http://localhost:8000/stories/ --replay examples/plugins/stories.jsonl
```

To use an example as a start for your own plugin, copy it to the `plugins` folder under your
[config directory](../docs/configuration.md#config-file-and-directories). Change its `name` along with the filename.

## Hacker News

Keep your existing https://hnrss.org/frontpage subscription. The optional transform reads the
`Points:` and `# Comments:` paragraphs in the RSS description HTML (`entry.content`).
The RSS `<comments>` element holds a discussion URL. The transform makes no requests and
needs no access to the XML. It keeps the article even when a count is missing or malformed.
Zero is a value.

From the repository root, find the feed ID with `fft list` and try the plugin on stored articles.
Replace `12` below with that ID. The test shows `hackernews.points` and `hackernews.comments`
under `fields` where available and saves nothing.

```sh
fft list
fft plugin test examples/plugins/hackernews.lua --feed 12 --json
fft config
```

To opt in, replace `$HOME/.config/fft` with the directory of the `config.toml` file shown by
`fft config`. Copy the file under its original name and check the feed's current transforms.

```sh
config="$HOME/.config/fft"
mkdir -p "$config/plugins"
cp -i examples/plugins/hackernews.lua "$config/plugins/"
fft transforms 12 --json
```

`--set` replaces the **whole per-feed list**. The command below assumes it was empty.
If you already use transforms, include them too, placing `hackernews` before any that rewrite the description.

```sh
fft transforms 12 --set '[{"name":"hackernews"}]'
fft refresh 12
```

On manual and scheduled refreshes, fft runs the transform for new stories and for existing
ones **only when the publisher changes them**. Assignment alone leaves existing values missing.
Once a story leaves the feed, its counts stay at the last values fft saw.

Open the feed in the reader, choose **Columns** beside search and check **Points** and **Comments**.
On smaller screens the counts appear under each headline. A dash means no count is available.
Use [Sort and filter](../docs/getting-started.md#sort-and-filter-a-feed) to combine **Points at least 100**
with **Comments at least 20**, then sort by Comments to put the busiest discussions first.

To populate or recompute the existing stories without fetching, preview one page.
Check the proposed values before saving. Repeat the preview to see unchanged stories skipped.

```sh
fft extract-fields 12 hackernews --limit 100
fft extract-fields 12 hackernews --limit 100 --apply
fft extract-fields 12 hackernews --limit 100 --json
```

Use [the continuation](../docs/cli.md#extract-fields-from-stored-articles) for older stories.
Stored HTML may differ from the original description, especially if a transform edited it.
A missing count leaves its previous value alone. This cannot recover fresher counts.

### Offline RSS example

Follow the [reader walkthrough](../docs/hackernews.md) to try the filters, change the ranking
and mark matching stories read in a temporary library, or run `just test-browser hackernews.browser.ts`.

With the Rust dependencies cached, run `just test-rust --offline --lib hackernews` from the
repository root. It reads [60 synthetic stories](hackernews/frontpage.xml) and a
[later response](hackernews/later.xml) in a temporary library. The clock story goes from
99 points and 27 comments to 186 points and 150 comments with the same GUID and no new arrival.
The extraction test starts with those 60 stories already stored, assigns the transform,
then fills in at least one count for 58 stories. Two have no usable counts. A repeat
skips all 60.
A [third response](hackernews/later-with-arrival.xml) includes the same update and one new story.

## Sample feeds

[feeds](feeds) has five made-up sites with feeds, to try fft or take screenshots. Serve them from the repository's
root, with the other site stopped as both use port 8000:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory examples/feeds
```

Then, in another terminal, import them into a library of their own:

```sh
export FFT_CONFIG_DIR="$(mktemp -d)" FFT_DATA_DIR="$(mktemp -d)"
fft import examples/feeds/subscriptions.opml
fft serve --port 3001
```

Open http://localhost:3001.

## Record again

CI runs the source examples against their saved responses. After changing the site or a plugin's requests, delete the
recording and save a new one:

```sh
rm examples/plugins/stories.jsonl
fft plugin test examples/plugins/stories.lua --url http://localhost:8000/stories/ --save examples/plugins/stories.jsonl
```

The addresses are `/notices/`, `/stories/` and `/api/releases.json`.
