# Diagnose a failed subscription

Use the actual feed ID in place of 12. Start with the [filtered subscription list](../SKILL.md#check-subscriptions-safely). For the affected ID only, inspect `last_error` and `problem` locally, redacting URLs and secrets before output. To inspect the source without exposing its settings, use `fft --json source 12 | jq '{id, source}'`. Only show individually selected, redacted config fields when needed for diagnosis.

- For a native feed, check the publisher's URL and HTTP error. If the address changed, an authorized `fft --json url 12 "$new_url"` keeps the feed ID and history. Resolve discovery choices with the user as for add.
- For CSS, compare the current HTML with the saved selectors. Try `fft --json source 12 --item article --link 'h2 a' --content '.summary' --preview`. Include every selector to retain. After approval, omit the preview flag to apply the full replacement.
- For plugins, inspect `fft --json plugin list` for missing files, hooks, assignments and `problems` even on success. Compare declared and approved hosts and check option types. Only check a recorded URL on request with `fft --json plugin update NAME --check`. Review changed hosts, uses and field losses before asking for approval. Keep source and URLs private. Reproduce with [plugin test](source.md). A change with `fft --json source 12 --config '{"topic":"news"}'` replaces **all** plugin options, so preserve required and existing values. Only apply authorized corrections.

After a fix, if a live retry is wanted, use `fft --json refresh 12`. Omitting the ID refreshes everything. Check `added`, `error`, skips and `retry_at` even on partial failure. Respect Retry-After. Recheck the filtered list and entries, including transform errors that can leave articles unmodified. A test alone won't clear a stored refresh error. Avoid deleting and recreating a subscription, which loses articles and state.

## Test a tagging transform

List names in order with `fft --json transforms --all | jq 'map(.name)'` and `fft --json transforms 12 | jq 'map(.name)'`. Without jq, pipe each into `python3 -c 'import json, sys; print([t["name"] for t in json.load(sys.stdin)])'`. Global transforms run first. [Stage the plugin outside the active config](source.md#stage-a-new-plugin). Set `plugin` to the returned `file` path and replace only this fresh scaffold.

```sh
private=$(mktemp -d) || exit 1
fft --json --config-dir "$private" plugin new ferry_tag --transform
```

```luau
return {
    api_version = 1,
    name = "ferry_tag",
    hosts = {},
    transform = function(ctx, entry)
        if string.find(string.lower(entry.title or ""), "ferry", 1, true) then
            entry.tags = {"Ferries"}
        end
        return entry
    end,
}
```

Always return the entry. Returning nil can permanently drop articles. fft combines tags across transforms and respects reader edits.

```sh
fft --json plugin test "$plugin" --feed 12
```

Check exit 0, `truncated` (if true, only a subset is shown), matching and nonmatching titles, unchanged fields and zero drops. This runs the hook alone on stored articles, which may already reflect earlier transforms. It changes no articles or assignments. Stop here for test requests.

## Assign only when requested

Install the tested file using the inventory and name checks above. `--set` replaces an entire ordered list. Re-read the selected scope immediately before writing. Keep the full JSON in local process memory for comparison and editing, outside the transcript. Stop on errors or concurrent changes. Preserve every existing name, config and position, appending the new assignment once. Leave the other scope untouched and check for duplicates across scopes. If settings contain secrets, avoid passing them through shell arguments and arrange a private edit with the user.

For example, **only** if the feed currently has exactly `[{"name":"label","config":{"topic":"news"}}]` and the user approves this change, run

```sh
fft --json transforms 12 --set '[{"name":"label","config":{"topic":"news"}},{"name":"ferry_tag"}]'
fft --json transforms 12 | jq 'map(.name)'
```

Compare the complete result with the intended array (fft returns omitted options as `"config": {}`) and verify the global list is unchanged. Assignments affect new or changed articles on ingestion. They do not backfill stored articles.

For Hacker News, the reader can install <https://github.com/buntec/food-for-thought/blob/main/examples/plugins/hackernews.lua> from **Plugins…** → **Install a plugin…**. Review the source and existing uses. Expect two numeric fields and no network hosts. Choose **Turn on** and **Save** only if it isn't already assigned. For stored articles, **Preview values…** and **Fill in values** are separate actions. Use **Choose columns…** for Points and Comments.

For an explicit request to populate stored fields, preview one assigned transform with `fft --json extract-fields 12 hackernews --limit 50`. Check the proposed fields, skips and failures. Stored HTML may already have changed and cannot supply fresher counts. HTTP, KV and logging are unavailable. Add `--apply` to save only changed observations. Continue with `--before` and the last report's `next_before` until null. On exit 1 check both streams, since successful entries can still have been saved.
