// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { ColumnPreferences, columnsFor, formatField, useColumns } from './Columns'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const definitions = {
  'one.score': { label: 'Score', type: 'number' },
  'two.score': { label: 'Score', type: 'number' },
} as const

test('column names stay distinct after whitespace collapses and duplicate labels get keys', () => {
  const columns = columnsFor({
    ...definitions,
    'third.score': { label: 'Score (one.score)', type: 'number' },
    'one.title': { label: 'Article', type: 'text' },
    'one.date': { label: 'Last updated', type: 'timestamp' },
    'two.date': { label: 'Last  updated', type: 'timestamp' },
  })
  const labels = columns.map(column => column.label.replace(/ +/g, ' '))
  expect(new Set(['Article', ...labels]).size).toBe(columns.length + 1)
})

test('use only current keys in catalog order, even with duplicate labels or stale preferences', () => {
  const stored = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => stored.get(key),
    setItem: (key: string, value: string) => stored.set(key, value),
  })
  localStorage.setItem('columns:1', JSON.stringify(['two.score', 'retired.key', 42, 'one.score', 'one.score']))
  localStorage.setItem('columns:2', '{')
  const { result, rerender } = renderHook((feed: number | undefined) => useColumns(feed, definitions), { initialProps: 1, wrapper: ColumnPreferences })
  expect(result.current.visible.map(column => column.label)).toEqual(['Score (one.score)', 'Score (two.score)'])
  act(() => result.current.change(['two.score']))
  expect(localStorage.getItem('columns:1')).toBe('["two.score"]')
  rerender(2)
  expect(result.current.visible).toEqual([])
  rerender(1)
  expect(result.current.visible.map(column => column.key)).toEqual(['two.score'])
  expect(columnsFor(undefined)).toEqual([])
})

test('choices survive feed switches within the tab when storage is blocked', () => {
  vi.stubGlobal('localStorage', { getItem() { throw new Error() }, setItem() { throw new Error() } })
  const { result, rerender } = renderHook((feed: number) => ({
    list: useColumns(feed, definitions), picker: useColumns(1, definitions),
  }), { initialProps: 1, wrapper: ColumnPreferences })
  act(() => result.current.picker.change(['one.score']))
  expect(result.current.list.visible.map(column => column.key)).toEqual(['one.score'])
  rerender(2)
  expect(result.current.list.visible).toEqual([])
  rerender(1)
  expect(result.current.list.visible.map(column => column.key)).toEqual(['one.score'])
})

test('format scalars without conflating missing, false, zero, or the Unix epoch', () => {
  expect(formatField('number', 0)).toBe('0')
  expect(formatField('number', 0.00001)).toBe((0.00001).toLocaleString(undefined, { maximumSignificantDigits: 17 }))
  for (const value of [Number.MIN_VALUE, Number.MAX_VALUE]) {
    expect(formatField('number', value)).toBe(value.toLocaleString(undefined, { notation: 'scientific', maximumSignificantDigits: 17 }))
  }
  expect(formatField('boolean', false)).toBe('No')
  expect(formatField('boolean', true)).toBe('Yes')
  expect(formatField('timestamp', 0)).toBe(new Date(0).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'medium' }))
  expect(formatField('text', '<b>hello</b>')).toBe('<b>hello</b>')
  expect(formatField('boolean', undefined)).toBeUndefined()
  expect(formatField('number', '0')).toBeUndefined()
  expect(formatField('timestamp', 1e30)).toBeUndefined()
})
