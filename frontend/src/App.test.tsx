import { renderToStaticMarkup } from 'react-dom/server'
import { expect, test } from 'vitest'
import { App } from './App'

test('identifies the reader and shows its startup message', () => {
  const html = renderToStaticMarkup(<App />)
  expect(html).toMatch(/<h1[^>]*>food-for-thought<\/h1>/)
  expect(html).toContain('Your feed reader is running.')
})
