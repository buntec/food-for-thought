# Example plugins

| Plugin | Shows |
| --- | --- |
| [notices.lua](notices.lua) | A simple scraper. The [tutorial](../docs/plugins.md) builds it step by step |
| [stories.lua](stories.lua) | Several pages: a listing with "Older" links, and the full text of each story |
| [releases.lua](releases.lua) | A JSON API, with an option |
| [mute.lua](mute.lua) | A transform that drops entries by words in the title |
| [topics.lua](topics.lua) | A transform that tags entries by words in the title |

The sources read a made-up site in [site](site). To try one, serve the site from the repository's root and leave
it running:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory examples/site
```

Then, in another terminal:

```sh
fft plugin test examples/stories.lua --url http://localhost:8000/stories/
```

The `.jsonl` files are saved responses, so this also works without the site:

```sh
fft plugin test examples/stories.lua --url http://localhost:8000/stories/ --replay examples/stories.jsonl
```

To use an example as a start for your own plugin, copy it to the `plugins` folder under your
[config directory](../docs/configuration.md#config-file-and-directories). Change its `name` along with the filename.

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

CI runs every example against its saved responses. After changing the site or a plugin's requests, delete the
recording and save a new one:

```sh
rm examples/stories.jsonl
fft plugin test examples/stories.lua --url http://localhost:8000/stories/ --save examples/stories.jsonl
```

The addresses are `/notices/`, `/stories/` and `/api/releases.json`.
