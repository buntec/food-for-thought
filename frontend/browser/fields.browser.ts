import { expect, test, type Page } from '@playwright/test'
import { serve } from './fixture'
import type { EntryPage, FieldPredicate, FieldSort, MarkRead } from '../src/api.generated'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const controls = (page: Page) => button(page, 'Sort and filter')
const list = (page: Page) => page.getByRole('region', { name: 'Entries' })
const row = (page: Page, index: number) => list(page).locator(`[data-index="${index}"] a`)

async function choose(page: Page, label: string, name: string) {
  await page.getByRole('combobox', { name: new RegExp(label) }).click()
  await page.getByRole('option', { name, exact: true }).click()
}

async function add(page: Page, field: string, value: string) {
  await controls(page).press('Enter')
  await choose(page, 'Filter by', field)
  if (field === 'Verified') await choose(page, 'Value', value)
  else await page.getByRole('textbox', { name: 'Value' }).fill(value)
  await button(page, 'Add filter').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
}

const thresholds = [{ key: 'hn.points', test: { at_least: 100 } }, { key: 'hn.comments', test: { at_least: 20 } }]

async function library(page: Page) {
  const { entries } = await serve(page, { fields: true, entries: 114 })
  const definitions: EntryPage['field_definitions'] = {
    'hn.points': { label: 'Points', type: 'number' }, 'hn.comments': { label: 'Comments', type: 'number' },
    'test.note': { label: 'Note', type: 'text' }, 'test.flag': { label: 'Verified', type: 'boolean' },
    'test.time': { label: 'Deadline', type: 'timestamp' },
  }
  for (const entry of entries) {
    entry.title = 'Story ' + entry.id
    entry.fields = { 'hn.points': entry.id === 114 ? 99 : 100, 'hn.comments': 18 + (114 - entry.id) / 2,
      'test.note': 'a/b+c', 'test.flag': false, 'test.time': 0 }
  }
  const marks: MarkRead[] = []
  const requests: URLSearchParams[] = []
  const matches = (id: number, predicates: FieldPredicate[]) => predicates.every(({ key, test }) => {
    const value = entries.find(e => e.id === id)!.fields![key]
    if ('at_least' in test) return Number(value) >= test.at_least
    if ('contains' in test) return String(value).includes(test.contains)
    if ('boolean_eq' in test) return value === test.boolean_eq
    if ('after' in test) return Number(value) > test.after
    throw Error(JSON.stringify(test))
  })
  await page.route('**/api/entries?*', route => {
    const params = new URL(route.request().url()).searchParams
    requests.push(params)
    const sort: FieldSort | null = JSON.parse(params.get('sort') ?? 'null')
    const predicates: FieldPredicate[] = JSON.parse(params.get('predicates') ?? '[]')
    if ((sort && definitions[sort.key]?.type !== sort.type) || predicates.some(p => !definitions[p.key])) {
      return route.fulfill({ status: 400, json: { code: 'invalid_request' } })
    }
    const snapshot = Number(params.get('snapshot') ?? entries[0].id)
    const limit = Number(params.get('limit') ?? 50)
    const start = Number(params.get('cursor')?.split('/')[1] ?? 0)
    const found = entries.filter(e => e.id <= snapshot && e.feed_id === Number(params.get('feed_id'))
      && !(params.has('unread') && e.read) && !(params.has('starred') && !e.starred) && matches(e.id, predicates))
    if (sort) found.sort((a, b) => (Number(a.fields![sort.key]) - Number(b.fields![sort.key])) * (sort.descending ? -1 : 1))
    return route.fulfill({ json: {
      entries: found.slice(start, start + limit), snapshot, next_before: null, field_definitions: definitions,
      next_cursor: (sort || predicates.length) && found.length > start + limit ? 'opaque+/' + (start + limit) : undefined,
    } satisfies EntryPage })
  })
  await page.route('**/api/entries/mark-read', route => {
    const body: MarkRead = route.request().postDataJSON()
    marks.push(body)
    const matching = entries.filter(e => e.feed_id === body.feed_id && e.id <= body.snapshot
      && (!body.starred || e.starred) && matches(e.id, body.predicates ?? []))
    matching.forEach(e => { e.read = true })
    return route.fulfill({ json: { updated: matching.length } })
  })
  return { entries, marks, requests, definitions }
}

test('sort headings announce direction and remember the order separately per feed', async ({ page }) => {
  await page.setViewportSize({ width: 1680, height: 900 })
  await library(page)
  await page.addInitScript(() => localStorage.setItem('columns:1', '["hn.comments"]'))
  await page.goto('/#feed-1/all')
  await button(page, 'Comments. Sort descending').press('Enter')
  await expect(row(page, 0)).toHaveAccessibleName(/Story 2 .*Comments 74/)
  await button(page, 'Comments, sorted descending. Sort ascending').press('Space')
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 .*Comments 18/)
  await page.goto('/#feed-2/all')
  await expect(row(page, 0)).toHaveAccessibleName(/Story 113 /)
  await page.goto('/#feed-1/unread')
  await expect(button(page, 'Comments, sorted ascending. Sort descending')).toBeVisible()
  await page.reload()
  await expect(button(page, 'Comments, sorted ascending. Sort descending')).toBeVisible()
  await button(page, 'Comments ascending. Return to arrival order').click()
  await expect(button(page, 'Comments. Sort descending')).toBeVisible()
  await page.goBack()
  await expect(button(page, 'Comments, sorted ascending. Sort descending')).toBeVisible()
})

test('compact controls combine typed filters, including false, and recover from empty results', async ({ page }) => {
  const { requests } = await library(page)
  await page.goto('/#feed-1/all')
  await add(page, 'Note', '/b+')
  await add(page, 'Verified', 'No')
  await add(page, 'Deadline', '2026-01-01')
  await expect(page.getByRole('heading', { name: 'No matching entries' })).toBeVisible()
  expect(JSON.parse(requests.at(-1)!.get('predicates')!)).toEqual([
    { key: 'test.note', test: { contains: '/b+' } }, { key: 'test.flag', test: { boolean_eq: false } },
    { key: 'test.time', test: { after: await page.evaluate(() => new Date('2026-01-01T00:00').getTime() / 1000) } },
  ])
  await expect(controls(page)).toBeEnabled()
  await page.getByRole('button', { name: /Remove Deadline after/ }).click()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
  await button(page, 'Starred').click()
  await expect(button(page, 'Remove Verified equals No')).toBeVisible()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 110 /)
})

for (const shortcut of [true, false]) {
  test(`two thresholds survive paging, Back and marking via ${shortcut ? 'Shift+A' : 'button'}`, async ({ page }) => {
    const { requests, marks, entries } = await library(page)
    await page.goto('/#feed-1/unread')
    await add(page, 'Points', '100')
    await add(page, 'Comments', '20')
    await controls(page).click()
    await choose(page, 'Sort by', 'Comments')
    await expect(row(page, 0)).toHaveAccessibleName(/Story 2 /)
    await list(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
    await expect(row(page, 50)).toHaveAccessibleName(/Story 102 /)
    const continuation = requests.find(p => p.get('cursor') === 'opaque+/50')!
    expect(continuation.get('snapshot')).toBe('114')
    expect(JSON.parse(continuation.get('predicates')!)).toEqual(thresholds)
    expect(JSON.parse(continuation.get('sort')!)).toEqual({ key: 'hn.comments', type: 'number', descending: true })
    await row(page, 49).click()
    await expect(page.getByText('The end')).toBeAttached()
    await page.keyboard.press('j')
    await expect(page).toHaveURL(/\/102$/)
    await page.goBack()
    if (page.url().endsWith('/100')) await page.goBack()
    await expect(row(page, 50)).toBeInViewport()
    await expect(button(page, 'Remove Points at least 100')).toBeVisible()
    entries.unshift({ ...entries[0], id: 116, read: false, fields: { 'hn.points': 200, 'hn.comments': 30 } })
    if (shortcut) await page.keyboard.press('Shift+A')
    else await button(page, 'Mark all read').click()
    await expect.poll(() => marks).toEqual([{ feed_id: 1, snapshot: 114, predicates: thresholds }])
    expect(entries.filter(e => !e.read && e.feed_id === 1).map(e => e.id)).toEqual([116, 114, 112])
    await expect(button(page, 'Mark all read')).toBeDisabled()
    await expect(button(page, 'Show new entries')).toBeVisible()
  })
}

test('a removed sort or malformed preference blocks marking until reset', async ({ page }) => {
  const { marks } = await library(page)
  for (const order of ['{', JSON.stringify({ key: 'gone.field', type: 'number', descending: false })]) {
    await page.goto('/')
    await page.evaluate(order => localStorage.setItem('sort:1', order), order)
    await page.goto('/#feed-1/all')
    await expect(page.getByRole('alert').filter({ hasText: 'Sort or filters unavailable' })).toBeVisible()
    await page.keyboard.press('Shift+A')
    await expect(button(page, 'Mark all read')).toBeDisabled()
    await button(page, 'Reset sort and filters').click()
    await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
    expect(await page.evaluate(() => localStorage.getItem('sort:1'))).toBeNull()
  }
  expect(marks).toHaveLength(0)
})

test('switching criteria starts at the top and Back restores the prior scroll position and cursor', async ({ page }) => {
  await library(page)
  await page.goto('/#feed-1/all')
  await add(page, 'Points', '100')
  const view = page.url()
  await list(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(row(page, 50)).toHaveAccessibleName(/Story 12 /)
  await row(page, 50).evaluate(el => el.scrollIntoView({ block: 'center' }))
  await controls(page).click()
  await choose(page, 'Sort by', 'Comments')
  await expect(row(page, 0)).toBeInViewport()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 2 /)
  await page.goBack()
  await expect(page).toHaveURL(view)
  await expect(row(page, 50)).toBeInViewport()
  await expect(row(page, 50)).toHaveAccessibleName(/Story 12 /)
  await expect(button(page, 'Remove Points at least 100')).toBeVisible()
})

test('a rejected filtered write never retries broadly and a removed field blocks the shortcut', async ({ page }) => {
  const { definitions } = await library(page)
  await page.goto('/#feed-1/starred')
  await add(page, 'Points', '100')
  const marks: MarkRead[] = []
  await page.route('**/api/entries/mark-read', route => {
    marks.push(route.request().postDataJSON())
    delete definitions['hn.points']
    return route.fulfill({ status: 400, json: { code: 'invalid_request' } })
  })
  await button(page, 'Mark all read').click()
  await expect(button(page, 'Reset sort and filters')).toBeVisible()
  await expect(button(page, 'Mark all read')).toBeDisabled()
  await page.keyboard.press('Shift+A')
  await button(page, 'Reset sort and filters').click()
  await expect(row(page, 0)).toBeInViewport()
  expect(marks).toEqual([{ feed_id: 1, starred: true, snapshot: 114, predicates: thresholds.slice(0, 1) }])
})

test('a stale saved sort stays out of history and Back works after reset', async ({ page }) => {
  await library(page)
  await page.addInitScript(() => localStorage.setItem('sort:1', JSON.stringify({ key: 'gone.field', type: 'number', descending: true })))
  await page.goto('/#feed-1/all')
  const reset = button(page, 'Reset sort and filters')
  await expect(reset).toBeVisible()
  await expect(button(page, 'Columns')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#feed-1/all')
  await reset.click()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
  await page.goBack()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
  await expect(reset).toHaveCount(0)
})

test('malformed criteria do not load an unrestricted list until reset', async ({ page }) => {
  const { requests } = await library(page)
  await page.addInitScript(() => localStorage.setItem('sort:1', '{'))
  await page.goto('/#feed-1/all')
  const reset = button(page, 'Reset sort and filters')
  await expect(reset).toBeVisible()
  await page.goto('/#feed-1/all/fields/broken')
  await expect(reset).toBeVisible()
  expect(requests).toHaveLength(0)
  await reset.click()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
  expect(requests.some(params => params.get('feed_id') === '1' && !params.has('cursor'))).toBe(true)
})

test('a rejected continuation immediately replaces the column catalog', async ({ page }) => {
  const { definitions, requests } = await library(page)
  // No live event to repair a stale picker after page two.
  await page.route('**/api/events', route => route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\n\n' }))
  await page.goto('/#feed-1/all')
  await add(page, 'Points', '100')
  await expect(row(page, 0)).toHaveAccessibleName(/Story 112 /)
  delete definitions['hn.points']
  await list(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(button(page, 'Reset sort and filters')).toBeVisible()
  expect(requests.some(params => params.has('cursor'))).toBe(true)
  await button(page, 'Columns').click()
  await expect(page.getByRole('checkbox', { name: 'Comments' })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: 'Points' })).toHaveCount(0)
})

test('a truncated field link cannot turn into a library-wide action', async ({ page }) => {
  const { requests, marks } = await library(page)
  await page.goto('/#feed-1/all/fields/')
  await expect(button(page, 'Reset sort and filters')).toBeVisible()
  await expect(button(page, 'Mark all read')).toBeDisabled()
  await page.keyboard.press('Shift+A')
  expect(requests).toHaveLength(0)
  await button(page, 'Reset sort and filters').click()
  await expect(row(page, 0)).toHaveAccessibleName(/Story 114 /)
  await expect(page).toHaveURL(/#feed-1\/all\/fields\//)
  expect(marks).toHaveLength(0)
})

test('an empty search keeps the active filter for Shift+A', async ({ page }) => {
  const { marks } = await library(page)
  await page.goto('/#feed-1/all')
  await add(page, 'Points', '100')
  await expect(row(page, 0)).toHaveAccessibleName(/Story 112 /)
  const search = page.getByLabel('Search entries', { exact: true })
  await search.fill('   ')
  await search.press('Enter')
  await expect(button(page, 'All')).toBeFocused()
  await page.keyboard.press('Shift+A')
  await expect.poll(() => marks).toEqual([{ feed_id: 1, snapshot: 114, predicates: thresholds.slice(0, 1) }])
})

test('Escape returns focus to Sort and filter and discards the draft', async ({ page }) => {
  await library(page)
  await page.goto('/#feed-1/all')
  await controls(page).press('Enter')
  const input = page.getByRole('textbox', { name: 'Value' })
  await input.fill('42')
  await input.press('Escape')
  await expect(controls(page)).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(input).toHaveValue('')
})

for (const width of [320, 700]) {
  test(`sorted rows keep the focused headline in view at high zoom (width ${width})`, async ({ page }) => {
    await page.setViewportSize({ width, height: 256 })
    await library(page)
    await page.addInitScript(() => {
      localStorage.setItem('columns:1', '["hn.comments"]')
      localStorage.setItem('sort:1', JSON.stringify({ key: 'hn.comments', type: 'number', descending: true }))
    })
    await page.goto('/#feed-1/all')
    await expect(row(page, 0)).toHaveAccessibleName(/Story 2 /)
    await page.keyboard.press('n')
    await expect(row(page, 0)).toBeFocused()
    for (const [next, previous] of [['n', 'p'], ['Tab', 'Shift+Tab']]) {
      await page.keyboard.press(next)
      await expect(row(page, 1)).toBeFocused()
      await expect(row(page, 1).getByText('Story 4')).toBeInViewport({ ratio: 1 })
      await page.keyboard.press(previous)
      await expect(row(page, 0)).toBeFocused()
      await expect(row(page, 0).getByText('Story 2')).toBeInViewport({ ratio: 1 })
    }
  })
}
