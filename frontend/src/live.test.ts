import { expect, test } from 'vitest'
import { merge, mergeRanked } from './live'
import type { Entry } from './api.generated'

const entry = (id: number, read = false) => ({ id, read }) as Entry

test('merge keeps read rows, drops deleted ones and adds older matches', () => {
  const data = {
    pages: [
      { entries: [entry(9), entry(7)], snapshot: 9, next_before: 7 },
      { entries: [entry(5), entry(3)], snapshot: 9, next_before: 3 },
    ],
    pageParams: [{}, { before: 7, snapshot: 9 }],
  }
  // 9 was read, 7 deleted, 8 and 4 marked unread. 6 is only the open article.
  const current = new Map([9, 8, 6, 5, 4, 3].map(id => [id, entry(id, id === 9)]))
  expect(merge(data, current, new Set([8, 5, 4, 3]), 3)).toEqual({
    pages: [{ entries: [entry(9, true), entry(8), entry(5), entry(4), entry(3)], snapshot: 9, next_before: 3 }],
    pageParams: [{}],
  })
})

test('merge splits into pages, continues at the cursor and keeps rows below it', () => {
  const data = { pages: [{ entries: [entry(1)], snapshot: 200, next_before: null }], pageParams: [{}] }
  const matches = Array.from({ length: 60 }, (_, i) => 200 - i)
  const merged = merge(data, new Map([1, ...matches].map(id => [id, entry(id)])), new Set(matches), 141)
  expect(merged.pages.map(page => [page.entries.length, page.next_before])).toEqual([[50, 151], [11, 141]])
  expect(merged.pages[1].entries.at(-1)?.id).toBe(1)
  expect(merged.pageParams).toEqual([{}, { before: 151, snapshot: 200 }])
})

test('merge keeps one empty page when every row is gone', () => {
  const data = { pages: [{ entries: [entry(1)], snapshot: 1, next_before: null }], pageParams: [{}] }
  expect(merge(data, new Map(), new Set(), null).pages).toEqual([{ entries: [], snapshot: 1, next_before: null }])
})

test('ranked refresh keeps surviving rows, drops deletions and uses the new order and cursor', () => {
  const old = { ...entry(7), excerpt: ['', 'old', ''] }
  const updated = { ...entry(2), excerpt: ['', 'new', ''] }
  const previous = {
    pages: [{ entries: [entry(2), old, entry(4), entry(8)], snapshot: 9, next_before: 8, next_score: -1 }],
    pageParams: [{}],
  }
  const fresh = {
    pages: [{ entries: [entry(8), updated], snapshot: 9, next_before: 2, next_score: -0.5 }],
    pageParams: [{}],
  }
  const current = new Map([2, 7, 8].map(id => [id, entry(id, id === 7)]))
  expect(mergeRanked(previous, fresh, current, new Set([2, 8])).pages).toEqual([{
    entries: [entry(8), { ...old, read: true }, updated], snapshot: 9, next_before: 2, next_score: -0.5,
  }])
})
