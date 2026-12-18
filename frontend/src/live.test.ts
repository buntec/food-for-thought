import { expect, test } from 'vitest'
import { merge } from './live'
import type { Entry } from './api.generated'

test('merge keeps read rows, drops deleted ones and files older matches into their page', () => {
  const entry = (id: number, read = false) => ({ id, read }) as Entry
  const data = {
    pages: [
      { entries: [entry(9), entry(7)], snapshot: 9, next_before: 7 },
      { entries: [entry(5), entry(3)], snapshot: 9, next_before: 3 },
    ],
    pageParams: [{}, { before: 7, snapshot: 9 }],
  }
  // 9 was read, 7 deleted, 8 and 4 marked unread. 6 is only the open article.
  const current = new Map([9, 8, 6, 5, 4, 3].map(id => [id, entry(id, id === 9)]))
  const merged = merge(data, current, new Set([8, 5, 4, 3]))
  expect(merged.pages.map(page => page.entries.map(e => e.id))).toEqual([[9, 8], [5, 4, 3]])
  expect(merged.pages[0].entries[0].read).toBe(true)
  expect(merged.pages.map(page => page.next_before)).toEqual([7, 3])
  expect(merged.pageParams).toBe(data.pageParams)
})
