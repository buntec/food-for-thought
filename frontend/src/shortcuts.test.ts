import { expect, test } from 'vitest'
import { shortcuts } from './shortcuts'

test('no shortcut shares its keys with another or hides a longer sequence', () => {
  const all = shortcuts.flatMap(item => [...item.keys] as string[])
  for (const [i, keys] of all.entries()) {
    expect(all.filter((other, j) => i !== j && (other + ' ').startsWith(keys + ' '))).toEqual([])
  }
})
