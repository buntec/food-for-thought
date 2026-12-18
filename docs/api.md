# Reader API

All routes below are relative to `/api`. The [listener rules](architecture.md#access) apply.
Use JSON for requests with bodies. Timestamps are Unix seconds. Render metadata as text
and validate link schemes before navigation. No route serves article bodies yet.

The wire types live in [api.generated.ts](../frontend/src/api.generated.ts).
After changing the Rust structs, run `just api-types` and commit the result.
The Rust test suite checks the file byte for byte.

## Subscriptions

| Request | Body | Result |
| --- | --- | --- |
| GET /feeds | | Feed[] including unread counts and refresh status |
| GET /folders | | Folder[] including unread counts and empty folders |
| POST /folders | FolderName | FolderId, reusing an existing trimmed name |
| PUT /folders/{id} | FolderName | 204 after rename |
| DELETE /folders/{id} | | 204, moves feeds out of the folder |
| POST /feeds | AddFeed | Subscription |
| PUT /feeds/{id} | FeedSettings | 204, supply both custom_title and folder_id. Null clears a field |
| DELETE /feeds/{id} | | 204, also deletes articles and their state |
| POST /feeds/{id}/refresh | | RefreshResult |
| POST /folders/{id}/refresh | | RefreshResult[] |
| POST /feeds/refresh | | RefreshResult[] |

Use `custom_title ?? title ?? url` for display. Publisher updates preserve custom titles.
A subscription URL identifies its source. Subscribe separately to change sources.

Submit a feed or site URL. Bare hosts default to HTTPS. A single match subscribes
immediately with the first articles. An existing subscription returns its ID with
`created: false` and keeps its current settings. For `kind: "choices"`, show the
candidates in order, including any errors. No subscription has been created yet.
POST the chosen URL and desired folder ID to /feeds.

Refresh waits for the scheduler's manual attempt. Inspect each result's error even on
HTTP 200. A skipped rate-limited feed includes its persisted retry_at deadline.
Batch refreshes process feeds sequentially and skip gone feeds.

## Reading

GET /entries takes EntryQuery parameters. Combine feed_id, folder_id, unread and
starred by intersection. Omit either boolean to accept both states, or send true
or false. Limit defaults to 50 and ranges from 1 to 200.

Entries are sorted by descending arrival ID. Keep the first EntryPage's snapshot.
For subsequent pages send that snapshot, the same filters and the previous
next_before as before. Stop at null. The snapshot bounds arrivals across the
whole library, including backdated items. State, deletions and folder membership
remain live. Start a fresh list to include later arrivals.

PATCH /entries/state takes StateChange with 1–1000 IDs and at least one of read
or starred. Send a single ID in the array for one article. Omitted flags are
preserved. A missing ID rolls back the whole request. Updated counts distinct
matched IDs, including those already in the requested state.

POST /entries/mark-read takes MarkRead. Pass the original snapshot and repeat
any feed_id, folder_id and starred constraints. Omitting those filters marks the
whole library through that snapshot. The result counts newly read entries.

## Errors

Library errors return ApiError with a stable code. Use invalid_request for input
errors, invalid_url or not_feed to correct a subscription, not_found to reload
stale data and conflict for duplicate names. Handle listener errors by HTTP
status before decoding JSON, including 401 for sign-in and 403 for policy denials.

## Query check

Run `cargo test --release --lib reader_plans -- --ignored --nocapture` after
building the frontend. This generates 300,000 entries in 300 feeds and 30 folders
and prints SQLite plans and timings. Page timings average 20 SQL executions and
exclude HTTP and JSON. Folder filters can use a temporary sort across feed IDs.
The inner limit bounds article lookups to the requested page plus one.
