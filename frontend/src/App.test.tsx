import { expect, test } from 'vitest'
import { apply, refreshProblem } from './reading'
import type { Entry, Feed, RefreshResult } from './api.generated'

test('bulk read respects folder, star and arrival cutoff', () => {
  const entry = { id: 9, feed_id: 1, starred: true, read: false } as Entry
  const change = {
    list: { snapshot: 9, folder_id: 2, starred: true },
    feeds: [{ id: 1, folder_id: 2 }, { id: 2, folder_id: null }] as Feed[],
    entries: [entry],
  }
  expect(apply(entry, change).read).toBe(true)
  for (const patch of [{ id: 10 }, { feed_id: 2 }, { starred: false }]) {
    expect(apply({ ...entry, ...patch }, change).read).toBe(false)
  }
})

test('refresh problems leave out skipped feeds, except for a named one', () => {
  const result = (code: string | null, retry_at: number | null = null) =>
    ({ feed_id: 1, added: 0, error: code && { code }, retry_at }) as RefreshResult
  const skipped = [...['gone', 'busy', 'changed', 'disabled'].map(code => result(code)), result('rate_limited', 1900000000)]
  expect(refreshProblem([result(null), ...skipped], false)).toBeNull()
  expect(refreshProblem([...skipped, result('fetch_failed')], false)).toBe('Couldn’t refresh 1 feed.')
  // A site that just asked to slow down did fail. Skipped ones have a deadline.
  expect(refreshProblem([...skipped, result('rate_limited'), result('internal')], false)).toBe('Couldn’t refresh 2 feeds.')
  expect(refreshProblem([result(null)], true)).toBeNull()
  for (const one of skipped) expect(refreshProblem([one], true)).not.toBe('Couldn’t refresh this feed.')
  expect(refreshProblem([result('fetch_failed')], true)).toBe('Couldn’t refresh this feed.')
})
