import { afterEach, expect, test, vi } from 'vitest'
import type { Entry, FieldSort } from './api.generated'
import { available, comparison, fieldParams, readCriteria } from './fields'
import { refreshFields } from './live'
import { arrivalProbe, listPage, nextPage, queueKey } from './reading'

afterEach(() => vi.unstubAllGlobals())

const sort: FieldSort = { key: 'hn.comments', type: 'number', descending: true }
const predicates = [{ key: 'hn.points', test: { at_least: 100 } }, { key: sort.key, test: { at_least: 20 } }]
const filter = { feed_id: 1, unread: true, ...fieldParams({ sort, predicates }) }

test('typed operands keep literal text, local seconds, finite numbers, zero and false', () => {
  expect(comparison('number', 'between', '-1e2', '0')).toEqual({ between: [-100, 0] })
  expect(comparison('number', 'not_equal', '.25', '')).toEqual({ not_equal: 0.25 })
  expect(comparison('text', 'prefix', ' a%_', '')).toEqual({ prefix: ' a%_' })
  expect(comparison('boolean', 'boolean_eq', 'no', '')).toEqual({ boolean_eq: false })
  expect(comparison('timestamp', 'during', '2024-02-29', '2024-02-29 13:14:15')).toEqual({
    during: [new Date(2024, 1, 29), new Date(2024, 1, 29, 13, 14, 15)].map(date => date.getTime() / 1000),
  })
  for (const bad of ['', ' ', '1e309', '0x10', 'NaN']) expect(() => comparison('number', 'number_eq', bad, '')).toThrow()
  for (const bad of [' ', 'a\0b', 'é'.repeat(513)]) expect(() => comparison('text', 'contains', bad, '')).toThrow()
  for (const bad of ['2023-02-29', '2024-01-01 24:00', 'yesterday']) {
    expect(() => comparison('timestamp', 'before', bad, '')).toThrow()
  }
  expect(() => comparison('number', 'between', '10', '1')).toThrow()
  expect(() => comparison('number', 'after', '12', '')).toThrow()
})

test('unreadable, missing and retyped choices cannot silently broaden a query', () => {
  const view = { sort, predicates }
  const number = { label: 'New label', type: 'number' } as const
  expect(readCriteria(undefined, JSON.stringify(sort))).toEqual({ sort, predicates: [] })
  expect(readCriteria(undefined, '{"key":"hn.points"}')).toBeNull()
  expect(readCriteria('%', null)).toBeNull()
  expect(readCriteria('{"predicates":null}', null)).toBeNull()
  expect(available(view, { 'hn.points': number, [sort.key]: number })).toBe(true)
  expect(available(view, { [sort.key]: number })).toBe(false)
  expect(available(view, { 'hn.points': { ...number, type: 'timestamp' }, [sort.key]: number })).toBe(false)
})

test('field pages and later arrival probes keep every filter and never mix cursor types', () => {
  const page = { snapshot: 64, next_before: null, entries: [], next_cursor: '["x+/%"]' }
  expect(nextPage(page)).toEqual({ snapshot: 64, cursor: page.next_cursor })
  expect(nextPage({ ...page, next_cursor: undefined })).toBeUndefined()
  expect(!!filter.sort).toBe(true)
  expect(arrivalProbe(filter, 64)).toEqual({ feed_id: 1, unread: true, predicates: JSON.stringify(predicates), limit: 1 })
  expect(arrivalProbe({ feed_id: 2, sort: filter.sort }, 64)).toEqual({ feed_id: 2, limit: 1 })
  expect(fieldParams({ predicates: [] })).toEqual({})
  const keys = [filter, { ...filter, sort: undefined }, { ...filter, predicates: undefined },
    { ...filter, sort: JSON.stringify({ ...sort, descending: false }) }]
  expect(new Set(keys.map(query => queueKey(query, 64))).size).toBe(keys.length)
})

test('invalid cursors rediscover the catalog without returning unfiltered rows', async () => {
  const definitions = { 'hn.points': { label: 'Points', type: 'number' } }
  const fetch = vi.fn().mockResolvedValueOnce(Response.json({ code: 'invalid_request' }, { status: 400 }))
    .mockResolvedValueOnce(Response.json({ entries: [{ id: 9 }], field_definitions: definitions, snapshot: 9, next_before: 9 }))
  vi.stubGlobal('fetch', fetch)
  const rejected = await listPage({ ...filter, cursor: 'obsolete', snapshot: 8 }, new AbortController().signal)
  expect(fetch.mock.calls[1][0]).toBe('/api/entries?feed_id=1&limit=1')
  expect(rejected).toMatchObject({ invalid: true, entries: [], field_definitions: definitions })
  expect(nextPage(rejected)).toBeUndefined()
})

test('a live replay stops before an unseen ID on the second page, preserving order and the cutoff', async () => {
  const entries = Array.from({ length: 205 }, (_, i) => ({ id: i + 1 }) as Entry)
  const data = {
    pages: [{ entries, snapshot: 220, next_before: null, next_cursor: 'stale' }],
    pageParams: [{}],
  }
  const current = new Map(entries.map(entry => [entry.id, entry]))
  current.set(2, { ...entries[1], read: true })
  current.delete(3)
  const prefix = entries.filter(e => e.id !== 2 && e.id !== 3).slice(0, 200)
  const fetch = vi.fn().mockResolvedValueOnce(Response.json({ entries: prefix, snapshot: 220, next_before: null, next_cursor: 'fresh' }))
    .mockResolvedValueOnce(Response.json({ entries: [{ id: 208 }], snapshot: 220, next_before: null }))
  vi.stubGlobal('fetch', fetch)
  const [result] = (await refreshFields(data, filter, current, new AbortController().signal)).pages
  expect(result.entries).toEqual([...current.values()])
  expect(result.changed).toBe(true)
  expect(result.snapshot).toBe(220)
  expect(nextPage(result)).toEqual({ cursor: 'fresh', snapshot: 220 })
  expect(fetch.mock.calls[1][0]).toContain('cursor=fresh')
})

test('a rejected page recovers from the first page when the field returns', async () => {
  const invalid = { entries: [], snapshot: 8, next_before: null, invalid: true }
  const restored = { entries: [{ id: 12 }], snapshot: 12, next_before: null, next_cursor: 'fresh' }
  const fetch = vi.fn().mockImplementation(() => Response.json(restored))
  vi.stubGlobal('fetch', fetch)
  for (const pages of [[invalid], [{ ...invalid, invalid: false, next_cursor: 'old' }, invalid]]) {
    const data = { pages, pageParams: pages.map(() => ({})) }
    const result = await refreshFields(data, filter, new Map(), new AbortController().signal)
    expect(result).toEqual({ pages: [restored], pageParams: [{}] })
    const params = new URL(fetch.mock.calls.at(-1)![0], 'http://localhost').searchParams
    expect(Object.fromEntries(params)).toEqual({ ...filter, feed_id: '1', unread: 'true' })
  }
})

test.each([true, false])('an empty loaded prefix distinguishes more pages from new matches (incomplete %s)', async incomplete => {
  const old = { id: 5, starred: true, read: false } as Entry
  const current = new Map([[5, { ...old, starred: false, read: true }]])
  const first = { entries: [old], snapshot: 8, next_before: null, next_cursor: incomplete ? 'old' : undefined }
  const definitions = { 'hn.points': { label: 'Updated', type: 'number' } }
  for (const entries of [[{ id: 4 }], []]) {
    const fetch = vi.fn().mockImplementation(() => Response.json({ entries, snapshot: 8, next_before: null, field_definitions: definitions }))
    vi.stubGlobal('fetch', fetch)
    for (const view of [filter, { feed_id: 1, starred: true, sort: filter.sort }]) {
      const data = { pages: [first], pageParams: [{}] }
      const [result] = (await refreshFields(data, view, current, new AbortController().signal)).pages
      expect(result.field_definitions).toEqual(definitions)
      expect(!!result.changed).toBe(!incomplete && !!entries.length)
      expect(nextPage(result)).toEqual(incomplete && entries.length ? { snapshot: 8 } : undefined)
      expect(fetch.mock.calls.at(-1)![0]).toContain('limit=1')
    }
  }
})
