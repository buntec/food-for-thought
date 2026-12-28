// @vitest-environment jsdom
import { expect, test } from 'vitest'
import { fieldSuffix, readCriteria } from './fields'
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

test('field addresses isolate literal operands and pin arrival order independently of the saved default', () => {
  const view = { predicates: [{ key: 'test.text', test: { contains: 'a/b%+?# ü' } }] }
  const url = '#feed-1/unread' + fieldSuffix(view)
  const route = parse(url + '/42')
  expect(route).toMatchObject({ id: '42', q: '', suffix: '', url })
  expect(readCriteria(route.fields, 'obsolete')).toEqual(view)
})
