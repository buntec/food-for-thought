# Extract notices with Luau

Suppose each notice has a single link like `<li><a href="/winter">Port | Winter ferry</a></li>` inside `#notices`. Selectors cannot split the publisher from the title. Adapt this example to verified markup and a user-approved site.

## Stage a new plugin

Check `fft plugin test --help`. For either hook, use a temporary config directory for scaffolding. This keeps generated editor files and untested code out of the active config. Set `plugin` to the returned `file` path. Run subsequent tests against that path with the usual library.

```sh
private=$(mktemp -d) || exit 1
fft --json --config-dir "$private" plugin new notices
```

Before installing a tested plugin, inspect the active inventory with `fft --json plugin list | jq 'map(.name)'` (or extract names with Python). Stop if the command fails. A name can be assigned even when its file is missing. Recreating that file can activate code on the next refresh. If the name is taken, choose a fresh one and update the filename, manifest, tests and subscription or assignment together.

Save a review with `fft --json plugin install --check -- "$plugin" > "$private/review.json"`. Check the source, hosts, uses and field losses privately. With authorization for this code and its hosts, run `fft --json plugin install --review --yes -- "$private/review.json"`. Verify the hash and installed hook and check for problems in the inventory before use. For test-only requests, skip installation. In a repository checkout, examples live in `examples/plugins/`.

## Extract the notices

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

Use the private temporary directory from scaffolding outside the project. Recordings contain request and final URLs, bodies or errors, potentially including tokens and private pages. Avoid recording sensitive sources without permission. Never share raw recordings. Remove temporary copies securely when done.

```sh
site='https://example.org/notices/'
record="$private/notices.jsonl"
fft --json plugin test "$plugin" --url "$site" --save "$record"
fft --json plugin test "$plugin" --url "$site" --replay "$record"
```

Check each exit separately. Compare `details`, `entries`, `dropped` and `truncated` across both runs. Check the expected count even on exit 0, since empty results can succeed. Expect “Winter ferry”, author “Port” and the absolute winter link. Check other samples and duplicates too. Tests store no articles. Replay uses no network and must consume every request in order. After extraction edits replay again. For changed requests or partial recordings, record to a fresh path. Keep URL and any declared nonsecret `--config` options identical across tests and subscription.

Only after both tests pass and the user wants this subscription, install the tested file as above and run `fft --json add "$site" --plugin notices`. This fetches live again. Verify `plugin:notices` and stored entries as in the main walkthrough.
