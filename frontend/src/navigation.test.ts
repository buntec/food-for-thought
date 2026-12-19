// @vitest-environment jsdom
import { expect, test } from 'vitest'
import { parse } from './navigation'

test('a numeric query stays separate from an optional article ID', () => {
  const url = '#library/all/best/2024'
  expect(parse(url)).toMatchObject({ url, q: '2024', id: undefined })
  expect(parse(url + '/7')).toMatchObject({ url, q: '2024', id: '7' })
})

test('search addresses decode separators, percent and plus exactly once', () => {
  const url = '#library/all/date/a%2Fb%25%2Bc'
  expect(parse(url + '/7')).toMatchObject({ url, q: 'a/b%+c', byDate: true, id: '7' })
})
