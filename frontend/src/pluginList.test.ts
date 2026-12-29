import { expect, test } from 'vitest'
import { score } from '../browser/pluginLists'
import { assignment, changedFields, changeOption, move, newRow, pluginProblems, rejectedRow, removedPlugins, rowsFor, validNumber } from './pluginList'
import type { TransformList } from './reading'

const original: TransformList = {
  feed: 1, revision: '1', steps: [{ name: 'score', config: { tag: '', enabled: false } },
    { name: 'missing', config: { opaque: ['untouched'] } }, { name: 'score', config: { tag: 'again' } }],
}

test('new assignments start with only required options and retain false, zero and empty strings', () => {
  const row = newRow(0, { ...score, config: { ...score.config, switch: 'boolean', unknown: 'future' } })
  expect(assignment(row)).toEqual({ name: 'score', config: { tag: '', switch: false } })
  const enabled = changeOption(row, 'enabled', 'boolean', false)
  const zero = changeOption(enabled, 'scale', 'number', '0')
  const blank = changeOption(zero, 'token', 'string', '')
  expect(assignment(blank).config).toEqual({ tag: '', switch: false, enabled: false, token: '', scale: 0 })
  expect(assignment(changeOption(blank, 'scale', 'number', undefined)).config).not.toHaveProperty('scale')
  expect(assignment(changeOption(blank, 'token', 'string', undefined))).toEqual(assignment(zero))
  expect(assignment(changeOption(blank, '__proto__', 'string', 'key')).config?.['__proto__']).toBe('key')
})

test('incomplete numeric input survives editing and cannot serialize as null or zero', () => {
  const row = newRow(1, { ...score, config: { size: 'number' } })
  for (const text of ['', '  ', 'Infinity', '0xb', '1e-', '1e999']) {
    const invalid = changeOption(row, 'size', 'number', text)
    expect(invalid.numbers.size).toBe(text)
    expect(() => assignment(invalid)).toThrow()
  }
  expect(validNumber('-.5e+2')).toBe(true)
})

test('a rejected assignment uses the submitted order and preserves opaque data', () => {
  const before = rowsFor(original)
  const after = move(before, 2, -1)
  expect(rejectedRow('transform 2: invalid tag', after)).toBe(before[2])
  expect(rejectedRow('invalid transform 3: broken', after)).toBe(before[1])
  expect(rejectedRow('invalid transform list', after)).toBeUndefined()
  expect(after.map(assignment)[2]).toEqual(original.steps[1])
  expect(before.map(assignment)).toEqual(original.steps)
})

test('even an unavailable plugin can own stored values until its last use is removed', () => {
  const rows = rowsFor(original)
  const field = { label: 'Old', type: 'number' } as const
  const catalog = { 'score.points': field, 'missing.old': field }
  expect(removedPlugins(original, rows.slice(1), [], catalog)).toEqual([])
  expect(removedPlugins(original, [], [{ name: 'score' }], catalog)).toEqual(['missing'])
  expect(removedPlugins(original, [], [], catalog, 'plugin:missing')).toEqual(['score'])
  expect(removedPlugins(original, [], [], catalog)).toEqual(['score', 'missing'])
  expect(removedPlugins(original, [], [], { 'scoreboard.points': field })).toEqual([])
  expect(removedPlugins({ ...original, feed: null }, [], [], {})).toEqual(['score', 'missing'])
})

test('only removed or retyped fields of plugins being saved lose stored values', () => {
  const catalog = {
    'score.points': { label: 'Old label', type: 'text' },
    'score.gone': { label: 'Gone', type: 'boolean' },
    'global.other': { label: 'Other', type: 'number' },
  } as const
  expect(changedFields(catalog, [score], rowsFor(original))).toEqual(['score.gone'])
  expect(changedFields(catalog, [{ ...score, fields: {} }], rowsFor(original))).toEqual(['score.points', 'score.gone'])
})

test('inventory problems are scoped to the open feed and include file and global problems once', () => {
  const problems = [
    'unapproved host', 'feed 17, last refresh: other', '/plugins/news.lua:1: feed 17 transform: wrong',
    '/plugins/news.lua:1: feed 1 transform: invalid', '/plugins/news.lua:1: feed 1 transform: invalid',
    'feed 1, last refresh: missing', '/plugins/news.lua:1: feed 1 source: bad source',
    '/plugins/news.lua:1: global transform: missing option',
  ]
  const plugin = { ...score, problems }
  expect(pluginProblems(plugin, 1)).toEqual([
    'unapproved host', 'This feed · invalid', 'Last refresh · missing', 'Feed source · bad source', 'Every feed · missing option',
  ])
  expect(pluginProblems(plugin, null)).toEqual(['unapproved host', 'Every feed · missing option'])
  expect(pluginProblems(plugin, id => id === 1 ? 'News' : 'Feed ' + id)).toEqual([
    'unapproved host', 'Feed 17 · Last refresh · other', 'Feed 17 · Articles · wrong',
    'News · Articles · invalid', 'News · Last refresh · missing', 'News · Source · bad source',
    'Every feed · missing option',
  ])
})

test('only the inventory folds file problems into blocked actions and keeps matching refresh errors', () => {
  const reason = 'expected a regular plugin file'
  const file = '/plugins/news.lua:1: ' + reason
  const plugin = { ...score, install_blocked: reason, problems: [file, 'feed 1, last refresh: ' + file] }
  expect(pluginProblems(plugin, () => 'News')).toEqual(['News · Last refresh · ' + file])
  expect(pluginProblems(plugin, 1)).toEqual([file, 'Last refresh · ' + file])
})
