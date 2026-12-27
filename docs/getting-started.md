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
