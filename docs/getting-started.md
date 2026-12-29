# First steps

You need fft [installed](installation.md). With Docker, open the reader as described [there](deployment.md#docker-compose) and continue with
[your feeds](#bring-your-feeds).

## Start the reader

```sh
fft serve
```

Open http://localhost:8003. fft refreshes your feeds while it runs. Stop it with Ctrl-C.
If it says `cannot bind 127.0.0.1:8003`, another program uses that port, so [choose another](configuration.md#server).

To keep it running in the background and start it at login, stop it and run this instead:

```sh
fft service install
```

See [running in the background](deployment.md#native-service) for logs and how to remove it. Only this computer can open the
reader until you [set up remote access](remote-access.md).

## Bring your feeds

Most readers can export your subscriptions as an OPML file, usually in their settings under "Export" or "OPML".

1. Choose **Import feeds** on the first page. Later it is **Import and export…** in the **…** menu at the top of the sidebar.
2. Choose the file and **Import**. fft keeps your folders. Nested ones become one, such as `News / Local`.
3. fft fetches one feed per second, so a long list takes a while. A button above the list, such as **14 new
   entries**, shows what has arrived.

On the command line, this does the same, also while the reader runs:

```sh
fft import subscriptions.opml
```

`fft refresh` then fetches all of them right away. In Docker, the [command](deployment.md#docker-compose) is a little longer.

The import lists feeds it couldn't read. Feeds that you already follow stay as they are, so importing a file twice is harmless.
Read and starred articles aren't part of OPML.

No file at hand? The repository has [sample feeds](../examples/README.md#sample-feeds) to try fft with.

## Add a feed

Choose **Add feed** and enter the address of a site. fft looks for its feed and asks if there are several. Or:

```sh
fft add https://example.org/
```

If a site has no feed, [follow the page itself](plugins.md) with CSS selectors or a plugin.

## Install a plugin

In the sidebar, open **…** next to a feed and choose **Plugins…** → **Install a plugin…**.
You can also start in **Settings** → **Install plugin**. Choose a `.lua` file on your phone or computer,
or paste the address of a plugin, then choose **Review**. The [example plugins](../examples/plugins/) include
one that adds points and comment counts to Hacker News articles. Follow the [Hacker News walkthrough](hackernews.md)
for the plugin address and the steps from a plain subscription to a ranked list.

Only install plugins you trust. A plugin can read articles and send data to the hosts listed in the review.
Check where it's already in use before choosing **Install** or **Update**, then choose **Done**.
Restoring a missing plugin can restart processing on the next refresh, even for a feed imported through OPML.
If the plugin provides feeds, [subscribe from the command line](plugins.md#4-subscribe).

In the feed's **Plugins…** dialog, choose **Turn on** beside the plugin, fill in its options and choose **Save**.
Plugins run in order on new articles and articles the publisher changes. A plugin can permanently drop articles.
To turn one off, choose **Remove** and **Save**. This can delete its stored field values.
See [plugins for a feed](plugins.md#turn-plugins-on-or-off-for-a-feed) for ordering, repeated uses and saving changes.

Open **Settings** → **Manage plugins…** to [check for updates, find problems or remove unused plugins](plugins.md#manage-installed-plugins).
Choose **Plugins for every feed…** there to run plugins before each feed's own list. This includes future
subscriptions. A plugin on this list can permanently drop articles from any feed.

### Fill in values for existing articles

Turning on a plugin leaves existing articles alone. If it adds fields, you can fill them in right after
**Save** or come back to the feed's **Plugins…** dialog later. For a plugin that runs on every feed,
open each feed's **Plugins…** dialog to fill in its articles separately.

1. Under **Existing articles**, choose **Preview values…** for the plugin. It must appear just once
   across **Every feed** and **This feed**. The preview checks up to five of the newest articles and
   shows examples without saving. Points and comment counts come from the stored text, so they're only
   as recent as the last fetch of that article. Missing values are normal.
2. Choose **Fill in values** to check all stored articles, starting again with the newest. Older articles
   may have values even if the preview found none. fft saves changes a page at a time. It keeps existing
   values where the plugin found nothing and ignores requests to drop articles.
3. When it finishes, open **Choose columns…** and check the fields you want to see, such as **Points**
   and **Comments**. You can also do this later with **Columns** beside search.

If fft is busy or loses the connection during preview, **Try again** starts a fresh preview.
While filling in values, you can **Stop** or close the dialog. Completed pages stay saved even if
the connection drops. The last page may have been saved too. **Retry page** checks that page again.
If the plugin or its assignment changes during the run, close the dialog and start with a new preview.
It's safe to run again. Values that already match count as unchanged, and a failure on one article
leaves its values alone.

## Read

- Opening an article marks it as read. Star what you want to keep. **Unread**, **All** and **Starred** filter every list.
- Folders, feeds and tags are in the sidebar. The **…** button next to a feed or folder has its actions.
- Press <kbd>?</kbd> for the keyboard shortcuts, such as <kbd>j</kbd> and <kbd>k</kbd> for the next and previous article.
- [Search](search.md) covers titles, authors and the text of all articles.
- For a feed with [plugin fields](plugins.md#6-change-entries-with-a-transform), choose **Columns** beside search. Check the
  fields you want, such as Points and Comments, then close the dialog. This browser remembers each feed's choices.
  Narrow lists show the labeled values below the title. A dash means the value is missing.
- fft keeps every article. To delete old ones that you have read, set a limit in **Settings** under
  [Entry retention](cli.md#entry-retention).

### Sort and filter a feed

Open one feed with plugin fields. Choose **Sort and filter** (the up and down arrows beside **Columns**).
You can use any field, including one you haven't chosen to display.

For example, to find busy [Hacker News discussions](hackernews.md#rank-the-discussions) you haven't read yet:

1. Choose **Unread**. Open **Sort and filter**, set **Filter by** to **Points**, choose **At least**,
   enter `100` and choose **Add filter**.
2. Repeat for **Comments** with `20`. Both conditions must match.
3. Open **Sort and filter** again and set **Sort by** to **Comments**. The most discussed story comes first.
   Reopen the dialog for **Sort ascending**. On wide lists you can also press a field heading to sort,
   then press it again to reverse the arrow.

Select a filter above the list to remove it, even if there are no matches. Scroll that row sideways on a
phone or open **Sort and filter** to see all choices. Remove the sort in the same way to restore **Arrival order**.
This browser remembers the order for each feed. The address includes the active filters so opening an article,
using Back and switching tabs keep the same criteria. Full-text search has its own ordering and filters.

You can combine up to 16 conditions. Text comparisons are literal and case-sensitive. Choose **Yes** or
**No** for a boolean. Enter local dates like `2026-06-30`, with an optional time like `15:45:00`.
A date alone means midnight. Ranges include both ends. Missing values sort last in either direction
and never match a filter. Filtering leaves the library intact.

Values update in place while you read. An article can stay in its old position or stop matching.
Choose **Update results** to refresh the order and membership, or **Show new entries** to include later
arrivals too. The period key does the same. **Mark all read** (Shift+A) applies every active filter to
current values, including articles beyond the loaded pages, through the arrival cutoff of the open list.
If an active field becomes unavailable, fft disables **Mark all read**. Choose **Reset sort and filters** to start over.
If the same field and type return while the warning is open, fft reloads the original view from its first page.

## Read on your phone

With **Docker**, follow [its own steps for Tailscale](deployment.md#docker-over-tailscale). The button in the reader doesn't work there.

Otherwise the easiest way is [Tailscale](https://tailscale.com/), a free private network between your devices. Install it on this
computer and your phone, and sign in to the same account on both. Then choose the phone button next to **Settings**,
**Turn on Tailscale access**, and scan the code with your phone.

[Remote access](remote-access.md) explains this in detail, and the other way with a password and HTTPS.

## Next

- [Back up](backup.md) your library
- [Change settings](configuration.md)
- [Use the command line](cli.md), also in scripts
- [Fix problems](troubleshooting.md)
