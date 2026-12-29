# Try Hacker News in the reader

Use the [example transform](../examples/README.md#hacker-news) and 60 synthetic stories to find
busy discussions and see what happens when scores change. All feed traffic stays on your computer.
You need fft with article fields, Python 3 and free ports 8000 and 3001.
Run the commands from the repository root in one fresh terminal. If your installed version
predates article fields, [build the current checkout](development.md#standalone-release) first.

```sh
just build
export PATH="$PWD/target/release:$PATH"
```

## Make a temporary library

Keep the files separate from your own library. Serve just the RSS directory. Skip any HTTP proxy
for the local server and point the channel's site link there so even the icon check stays local.

```sh
demo=$(mktemp -d)
export FFT_CONFIG_DIR="$demo/config" FFT_DATA_DIR="$demo/data"
export NO_PROXY=127.0.0.1
mkdir -p "$FFT_CONFIG_DIR/plugins" "$demo/rss"
cp examples/plugins/hackernews.lua "$FFT_CONFIG_DIR/plugins/"
publish_sample() {
  sed 's|<link>https://news.example.org/</link>|<link>http://127.0.0.1:8000/</link>|' \
    "examples/hackernews/$1" > "$demo/rss/feed.xml"
}
publish_sample frontpage.xml
python3 -m http.server 8000 --bind 127.0.0.1 --directory "$demo/rss" &
rss_pid=$!
```

Once Python is listening, import the subscription before starting the reader. Import creates
feed 1 without fetching it. This lets you assign the transform before the first refresh.
Assigning it later would leave [unchanged stories without values](cli.md#extract-fields-from-stored-articles).

```sh
printf '%s\n' '<opml version="2.0"><body><outline type="rss" xmlUrl="http://127.0.0.1:8000/feed.xml"/></body></opml>' > "$demo/feed.opml"
fft import "$demo/feed.opml"
fft transforms 1 --set '[{"name":"hackernews"}]'
fft refresh 1
fft serve --port 3001 &
reader_pid=$!
```

## Rank unread stories

1. Open http://127.0.0.1:3001 in a private window for fresh column and sort preferences.
   Select **Hacker News (sample front page)** and **Unread**.
2. Choose **Columns**, check **Points** and **Comments**, then close the dialog.
   “Ask HN: How do you test a clock?” has 99 points and 27 comments. Press `n` to focus
   the first story and `s` to star it while keeping it unread.
3. Open **Sort and filter** beside **Columns**. Set **Filter by** to **Points**, choose
   **At least**, enter `100` and choose **Add filter**. Repeat for **Comments** with `20`.
   Open the dialog again and set **Sort by** to **Comments** for descending order.
4. “A mill powered by tides” leads with 135 comments. It was last in arrival order, beyond
   the first 50 stories. Narrow the window to phone width to see labeled counts under each title.
5. Scroll to the end of the 52 matches. Open “A pocket planetarium” (100 points, 20 comments)
   and use the browser's Back button. Leave the list there with the story marked read.

## Refresh and mark the original list

In the same terminal, replace the response at the original URL and refresh.

```sh
publish_sample later-with-arrival.xml
fft refresh 1
```

One new story arrives. The list stays at the planetarium. **Leave Show new entries untouched**
so this tab keeps its original arrival cutoff. Copy the list address into another tab in the same
window. The starred clock story now qualifies with 186 points and 150 comments. It leads the
new tide gauge (140 comments) and the mill (135).

Return to the original tab and choose **Mark all read**. This marks 52 stories, including the
clock, which now matches. Choose **Show new entries**. Only “A mechanical tide gauge” matches
and is still unread. Remove both filters to see all eight unread stories, including the seven
that failed at least one condition.

Stop both servers and close this terminal to leave the temporary settings behind.

```sh
kill "$reader_pid" "$rss_pid"
echo "$demo"
```

You can discard the printed temporary directory when finished.
