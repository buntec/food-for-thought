# Extract notices with Luau

Suppose each notice has a single link like `<li><a href="/winter">Port | Winter ferry</a></li>` inside `#notices`. Selectors cannot split the publisher from the title. Adapt this example to verified markup and a user-approved site.

Check `fft plugin test --help` and `fft --json plugin list` for existing files and assignments. With permission to create files, run `fft --json plugin new notices`. It writes a scaffold and editor support in the config directory. Set `plugin` to its returned `file` path, for example `plugin="/path/to/config/plugins/notices.lua"`. Choose a fresh name if already taken. Edits to assigned plugins affect the next refresh.

Replace only the new scaffold. Match the filename stem and allow only the exact required hostname, without scheme, port, path or wildcard. Review redirects before adding any further host. Fetch just the requested page.

```luau
return {
    api_version = 1,
    name = "notices",
    hosts = {"example.org"},
    fetch = function(ctx)
        local root = ctx.http.get(ctx.config.url):html()
        local entries = {}
        for _, link in ipairs(root:select("#notices > li > a[href]")) do
            local author, title = link:text():match("^(.+) | (.+)$")
            assert(author and title, "unexpected notice format")
            table.insert(entries, {
                url = assert(link:link("href"), "missing URL"),
                author = author,
                title = title,
            })
        end
        assert(#entries > 0, "no notices found")
        return {title = "Notices", entries = entries}
    end,
}
```

Return all items on each fetch. Prefer stable article URLs and only set `id` when the publisher supplies one. For JSON, decode the approved endpoint's response with `ctx.json.decode(page:text())` and validate its shape before mapping fields.

## Record, replay, then subscribe

Use a private temporary directory outside the project. Recordings contain request and final URLs, bodies or errors, potentially including tokens and private pages. Avoid recording sensitive sources without permission. Never share raw recordings. Remove temporary copies securely when done.

```sh
site='https://example.org/notices/'
private=$(mktemp -d) || exit 1
record="$private/notices.jsonl"
fft --json plugin test "$plugin" --url "$site" --save "$record"
fft --json plugin test "$plugin" --url "$site" --replay "$record"
```

Check each exit separately. Compare `details`, `entries`, `dropped` and `truncated` across both runs. Check the expected count even on exit 0, since empty results can succeed. Expect “Winter ferry”, author “Port” and the absolute winter link. Check other samples and duplicates too. Tests store no articles. Replay uses no network and must consume every request in order. After extraction edits replay again. For changed requests or partial recordings, record to a fresh path. Keep URL and any declared nonsecret `--config` options identical across tests and subscription.

Only after both tests pass and the user wants this subscription, run `fft --json add "$site" --plugin notices`. This fetches live again. Verify `plugin:notices` and stored entries as in the main walkthrough.
