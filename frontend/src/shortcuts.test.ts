import { expect, test } from 'vitest'
import { hint, shortcuts } from './shortcuts'

test('no shortcut shares its keys with another or hides a longer sequence', () => {
  const all = shortcuts.flatMap(item => [...item.keys] as string[])
  for (const [i, keys] of all.entries()) {
    expect(all.filter((other, j) => i !== j && (other + ' ').startsWith(keys + ' '))).toEqual([])
  }
})

test('a tooltip names the shortcut unless shortcuts are off', () => {
  expect(hint('Star', 'star', true)).toBe('Star (S)')
  expect(hint('Mark all read', 'markAll', true)).toBe('Mark all read (Shift+A)')
  expect(hint('Shortcuts', 'help', true)).toBe('Shortcuts (?)')
  expect(hint('Star', 'star', false)).toBe('Star')
})
