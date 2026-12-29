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

To [install an example](../docs/getting-started.md#install-a-plugin), choose **Settings** → **Install plugin**
in the reader. Choose a file or paste its GitHub address. Review the source and network access before installing.
If you adapt an example, give your version a new filename and matching `name` and test it before installation.

## Hacker News

[Rank Hacker News stories in the reader](../docs/hackernews.md) using your existing
<https://hnrss.org/frontpage> subscription. In the feed's **Plugins…** dialog, choose **Install a plugin…**
and review <https://github.com/buntec/food-for-thought/blob/main/examples/plugins/hackernews.lua>.
After installation, choose **Turn on** and **Save**. Under **Existing articles**, preview and
fill in the values, then choose the **Points** and **Comments** columns.

The transform reads the `Points:` and `# Comments:` paragraphs in the RSS description HTML
(`entry.content`). The RSS `<comments>` element holds a discussion URL. The transform makes no
requests. It keeps the article even when a count is missing or malformed. Zero is a value.

To test the file without installing or saving anything, use the feed ID from `fft list` in place of
`12`. Look for `hackernews.points` and `hackernews.comments` under `fields`.

```sh
fft plugin test examples/plugins/hackernews.lua --feed 12 --json
```

See the [command-line alternative](../docs/hackernews.md#command-line-alternative) for installation,
assignment and filling in stored values.

### Offline RSS example

[Try 60 sample stories](../docs/hackernews.md#try-the-offline-sample) in a temporary library.
Run `just test-browser hackernews.browser.ts` for both reader installation methods and the CLI setup.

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
