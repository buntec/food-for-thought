import { expect, test } from 'vitest'
import { apply } from './reading'
import type { Entry, Feed } from './api.generated'

test('bulk read respects tag, folder, star and arrival cutoff', () => {
  const entry = { id: 9, tag_ids: [3], feed_id: 1, starred: true, read: false } as Entry
  const change = {
    list: { snapshot: 9, tag_id: 3, folder_id: 2, starred: true },
    feeds: [{ id: 1, folder_id: 2 }, { id: 2, folder_id: null }] as Feed[],
    entries: [entry],
  }
  expect(apply(entry, change).read).toBe(true)
  for (const patch of [{ id: 10 }, { tag_ids: [4] }, { feed_id: 2 }, { starred: false }]) {
    expect(apply({ ...entry, ...patch }, change).read).toBe(false)
  }
})
