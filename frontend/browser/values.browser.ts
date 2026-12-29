import { expect, test, type Page } from '@playwright/test'
import type { ExtractionRequest } from '../src/api.generated'
import { button, row } from './fields'
import { serve } from './fixture'
import { closeFeeds, openFeedPlugins } from './layout'
import { pluginLists } from './pluginLists'
import { endpoint, hn, token, valuePage } from './values'

const assignment = { name: 'hn' }
const preview = { plugin: 'hn' }
const apply = { ...preview, token, apply: true }
const dialog = (page: Page) => page.getByRole('dialog', { name: 'Fill in values' })
const open = async (page: Page) => {
  await page.goto('/#feed-1/all')
  await openFeedPlugins(page)
}

test.beforeEach(async ({ page }) => { await serve(page, { fields: true }) })

test('save offers a preview, counts three pages by code and only changes chosen columns', async ({ page }) => {
  await pluginLists(page, [hn])
  const requests: ExtractionRequest[] = []
  const pages = [
    valuePage(true, ['updated', 'updated', 'no_values'], 20, true),
    valuePage(false, ['updated', 'updated', 'no_values'], 20, true),
    valuePage(false, ['plugin_error', 'drop_ignored', 'updated'], 17, true),
    valuePage(false, ['unchanged', 'unchanged'], 14),
  ]
  await page.route(endpoint, route => {
    requests.push(route.request().postDataJSON())
    return route.fulfill({ json: pages.shift() })
  })
  await page.goto('/#feed-1/all')
  await button(page, 'Columns').click()
  await page.getByRole('checkbox', { name: 'Comments' }).check()
  await page.keyboard.press('Escape')
  await openFeedPlugins(page)
  await button(page, 'Turn on').click()
  await expect(button(page, 'Preview values…')).toHaveCount(0)
  await button(page, 'Save').click()
  await expect(page.getByText('Plugins saved')).toBeVisible()
  await expect(button(page, 'Preview values…')).toBeEnabled()
  expect(requests).toEqual([])
  await button(page, 'Preview values…').press('Enter')
  await expect(dialog(page)).toContainText('2 of the 3 newest articles would get new values')
  for (const text of ['Untitled', 'Snapshot 19', 'Points · 42', 'Comments · 0', 'last fetch', 'Missing values are normal']) {
    await expect(dialog(page)).toContainText(text)
  }
  expect(requests).toEqual([preview])
  await button(page, 'Fill in values').press('Enter')
  await expect(dialog(page)).toContainText('Finished · 8 articles checked')
  await expect(dialog(page)).toContainText('3 updated · 2 unchanged · 1 failed')
  await expect(dialog(page)).toContainText('No values found for 1 article')
  await expect(dialog(page)).toContainText('Ignored requests to drop 1 article')
  expect(requests).toEqual([preview, apply, { ...apply, before: 18 }, { ...apply, before: 15 }])
  await button(page, 'Choose columns…').click()
  const points = page.getByRole('checkbox', { name: 'Points', exact: true })
  await expect(points).not.toBeChecked()
  await expect(page.getByRole('checkbox', { name: 'Comments' })).toBeChecked()
  expect(await page.evaluate(() => localStorage.getItem('columns:1'))).toBe('["hn.comments"]')
  await points.check()
  await page.keyboard.press('Escape')
  await expect(button(page, 'Choose columns…')).toBeFocused()
  await dialog(page).getByRole('button', { name: 'Done' }).click()
  await expect(button(page, 'Preview values…')).toBeFocused()
  await button(page, 'Done').click()
  await closeFeeds(page)
  await expect(row(page, 0)).toHaveAccessibleName(/Points 0.*Comments 27/)
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage, location.href]))).not.toContain(token)
})

test('retry first and later article conflicts, busy and a lost response at the original cursor', async ({ page }) => {
  await pluginLists(page, [hn], [], [assignment])
  const requests: ExtractionRequest[] = []
  await page.route(endpoint, route => {
    requests.push(route.request().postDataJSON())
    switch (requests.length) {
      case 1: return route.fulfill({ json: valuePage(true, ['no_values'], 20, true) })
      case 2: return route.fulfill({ json: valuePage(false, ['page_conflict', 'unchanged', 'plugin_error'], 20, true) })
      case 3: return route.fulfill({ json: valuePage(false, ['updated', 'no_values'], 20, true) })
      case 4: return route.fulfill({ json: valuePage(false, ['page_conflict', 'no_values'], 18, true) })
      case 5: return route.fulfill({ status: 409, json: { code: 'busy' } })
      case 6: return route.abort()
      case 7: return route.fulfill({ status: 502, body: 'Bad gateway' })
      default: return route.fulfill({ json: valuePage(false, ['unchanged', 'plugin_error'], 18) })
    }
  })
  await open(page)
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('No values found for 1 article')
  await button(page, 'Fill in values').click()
  await expect(dialog(page)).toContainText('An article changed')
  await expect(dialog(page)).toContainText('0 articles checked')
  await button(page, 'Retry page').click()
  await expect(dialog(page)).toContainText('2 articles checked')
  for (const message of ['An article changed', 'fft is busy', 'Lost the connection', 'Lost the connection']) {
    await expect(dialog(page)).toContainText(message)
    if (message === 'Lost the connection') await expect(dialog(page)).toContainText('The last page may also have been saved')
    await expect(dialog(page)).toContainText('1 updated · 0 unchanged · 0 failed')
    await button(page, 'Retry page').click()
  }
  await expect(dialog(page)).toContainText('Finished · 4 articles checked')
  await expect(dialog(page)).toContainText('1 updated · 1 unchanged · 1 failed')
  expect(requests).toEqual([preview, apply, apply, ...Array(5).fill({ ...apply, before: 19 })])
})

test('busy and disconnected previews retry without writing or reusing a token', async ({ page }) => {
  await pluginLists(page, [hn], [assignment])
  const requests: ExtractionRequest[] = []
  await page.route(endpoint, route => {
    requests.push(route.request().postDataJSON())
    if (requests.length === 1) return route.fulfill({ status: 409, json: { code: 'busy', message: 'Retry this page.' } })
    if (requests.length === 2) return route.abort()
    return route.fulfill({ json: valuePage(true, ['updated']) })
  })
  await open(page)
  await button(page, 'Preview values…').click()
  for (const reason of ['fft is busy.', 'Lost the connection to fft.']) {
    await expect(dialog(page)).toContainText(reason + ' Nothing was saved.')
    await expect(button(page, 'Fill in values')).toHaveCount(0)
    await button(page, 'Try again').press('Enter')
  }
  await expect(button(page, 'Fill in values')).toBeEnabled()
  expect(requests).toEqual([preview, preview, preview])
})

test('apply distinguishes uncertain replies from definite rejections and keeps the server diagnostic', async ({ page }) => {
  const state = await pluginLists(page, [hn], [assignment])
  await open(page)
  for (const [status, json, message] of [
    [500, { code: 'internal', message: 'Database error' }, 'Database error'],
    [200, {}, 'expected article results'],
    [404, { code: 'not_found' }, 'You no longer follow this feed'],
    [400, { code: 'invalid_request', message: 'Check the plugin' }, 'Check the plugin'],
  ] as const) {
    await page.route(endpoint, route => route.fulfill({ json: valuePage(true, ['updated']) }), { times: 1 })
    await button(page, 'Preview values…').click()
    await page.route(endpoint, route => {
      if (status === 400) {
        state.steps = []
        state.revision++
      }
      return route.fulfill({ status, json })
    }, { times: 1 })
    await button(page, 'Fill in values').click()
    if (status === 400) await expect(dialog(page)).toContainText('turned off for this feed')
    await expect(dialog(page)).toContainText(message)
    const warning = dialog(page).getByText(/last page may also have been saved/)
    if (status === 500 || status === 200) await expect(warning).toBeVisible()
    else await expect(warning).toHaveCount(0)
    await page.keyboard.press('Escape')
  }
  await expect(page.getByRole('region', { name: 'Plugins', exact: true })).toBeFocused()
})

for (const action of ['Stop', 'Escape']) {
  test(action + ' during apply ignores a late response and reopening requires a preview', async ({ page }) => {
    await pluginLists(page, [hn], [assignment])
    let resume!: () => void
    const hold = new Promise<void>(resolve => { resume = resolve })
    const requests: ExtractionRequest[] = []
    await page.route(endpoint, async route => {
      const body = route.request().postDataJSON()
      requests.push(body)
      if (body.before) await hold
      await route.fulfill({ json: valuePage(!body.apply, ['updated'], body.before ? 19 : 20, true) }).catch(() => {})
    })
    await open(page)
    await button(page, 'Preview values…').click()
    await button(page, 'Fill in values').click()
    await expect(dialog(page)).toContainText('1 updated')
    await expect.poll(() => requests.length).toBe(3)
    if (action === 'Stop') {
      await button(page, 'Stop').click()
      await expect(dialog(page)).toContainText('Stopped · 1 article checked')
      await expect(dialog(page)).toContainText('Completed pages stay saved')
      await dialog(page).getByRole('button', { name: 'Done' }).click()
    } else await page.keyboard.press('Escape')
    await expect(button(page, 'Preview values…')).toBeFocused()
    resume()
    await button(page, 'Preview values…').click()
    await expect(button(page, 'Fill in values')).toBeVisible()
    expect(requests).toEqual([preview, apply, { ...apply, before: 20 }, preview])
  })
}

test('duplicate assignments explain both scopes and repeated uses without offering a preview', async ({ page }) => {
  const doubled = { name: 'double' }
  await pluginLists(page, [hn, { ...hn, ...doubled }, { ...hn, name: 'tags', fields: {} }],
    [assignment, doubled, doubled, { name: 'tags' }], [assignment])
  await open(page)
  await expect(page.getByText(/both for every feed and for this feed/)).toBeVisible()
  await expect(page.getByText(/more than once on this feed/)).toBeVisible()
  await expect(button(page, 'Preview values…')).toHaveCount(0)
})

test('empty feed and a rejected preview never allow applying', async ({ page }) => {
  await pluginLists(page, [hn], [assignment])
  await page.route(endpoint, route => route.fulfill({ json: valuePage(true, []) }))
  await open(page)
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('no stored articles')
  await expect(button(page, 'Fill in values')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await page.route(endpoint, route => route.fulfill({ status: 400, json: { code: 'invalid_request', message: 'Check the fields' } }))
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('Check the fields')
  await expect(button(page, 'Fill in values')).toHaveCount(0)
})

test('a stale response after a conflict keeps the saved total and forces a new preview', async ({ page }) => {
  const state = await pluginLists(page, [hn], [assignment])
  const requests: ExtractionRequest[] = []
  await page.route(endpoint, route => {
    const body = route.request().postDataJSON()
    requests.push(body)
    if (!body.apply) return route.fulfill({ json: valuePage(true, ['updated'], 20, true) })
    if (!body.before) return route.fulfill({ json: valuePage(false, ['updated'], 20, true) })
    if (requests.length === 3) return route.fulfill({ json: valuePage(false, ['page_conflict'], 19, true) })
    // Another editor removed and re-added this plugin. Our event stream missed it.
    state.revision++
    return route.fulfill({ status: 409, json: { code: 'conflict' } })
  })
  await open(page)
  await button(page, 'Preview values…').click()
  await button(page, 'Fill in values').click()
  await button(page, 'Retry page').click()
  await expect(dialog(page)).toContainText('This preview is out of date')
  await expect(dialog(page)).toContainText('assignment changed')
  await expect(dialog(page)).toContainText('1 updated · 0 unchanged · 0 failed')
  await expect(button(page, 'Retry page')).toHaveCount(0)
  await expect(button(page, 'Fill in values')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await button(page, 'Preview values…').click()
  await expect(button(page, 'Fill in values')).toBeVisible()
  expect(requests).toEqual([preview, apply, { ...apply, before: 20 }, { ...apply, before: 20 }, preview])
})

test('inconsistent article status cannot break the preview or authorize applying', async ({ page }) => {
  await pluginLists(page, [hn], [assignment])
  const bad = valuePage(true, ['unchanged'])
  const entries = [{ ...bad.entries[0], status: 'updated' }]
  await page.route(endpoint, route => route.fulfill({ json: { ...bad, entries } }))
  await open(page)
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('expected article results')
  await expect(button(page, 'Fill in values')).toHaveCount(0)
})

test('a repeated last page cannot count articles twice', async ({ page }) => {
  await pluginLists(page, [hn], [assignment])
  await page.route(endpoint, route => {
    const body = route.request().postDataJSON()
    return route.fulfill({ json: valuePage(!body.apply, ['updated'], 20, !body.before) })
  })
  await open(page)
  await button(page, 'Preview values…').click()
  await button(page, 'Fill in values').click()
  await expect(dialog(page)).toContainText('expected article results')
  await expect(dialog(page)).toContainText('1 updated')
  await expect(dialog(page)).toContainText('The last page may also have been saved.')
})

test('a missed change before preview cannot label new values with an older declaration', async ({ page }) => {
  const state = await pluginLists(page, [hn], [assignment])
  await page.route('**/api/events', route => route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\n\n' }))
  await page.route(endpoint, route => route.fulfill({ json: valuePage(true, ['updated']) }))
  await open(page)
  await expect(button(page, 'Preview values…')).toBeEnabled()
  state.plugins = [{ ...hn, version: 'new', fields: { ...hn.fields, 'hn.points': { type: 'timestamp', label: 'Posted' } } }]
  // Manual edits do not advance the assignment revision.
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('This preview is out of date')
  await expect(button(page, 'Fill in values')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('Posted · ')
  await expect(button(page, 'Fill in values')).toBeEnabled()
})

test('a missed reassignment before preview requires another preview even with the same fields', async ({ page }) => {
  const globals: typeof assignment[] = []
  const state = await pluginLists(page, [hn], [assignment], globals)
  await page.route('**/api/events', route => route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\n\n' }))
  await page.route(endpoint, route => route.fulfill({ json: valuePage(true, ['updated']) }))
  await open(page)
  await expect(button(page, 'Preview values…')).toBeEnabled()
  state.steps = []
  globals.push(assignment)
  state.revision++
  await button(page, 'Preview values…').click()
  await expect(dialog(page)).toContainText('assignment changed')
  await expect(button(page, 'Fill in values')).toHaveCount(0)
})

test('a reopened column picker does not offer old choices when loading fails', async ({ page }) => {
  await pluginLists(page, [hn], [assignment])
  await page.route(endpoint, route => route.fulfill({ json: valuePage(!route.request().postDataJSON().apply, ['updated']) }))
  await open(page)
  await button(page, 'Preview values…').click()
  await button(page, 'Fill in values').click()
  await button(page, 'Choose columns…').click()
  await expect(page.getByRole('checkbox', { name: 'Points', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.route('**/api/entries?feed_id=1&limit=1', route => route.fulfill({ status: 502 }), { times: 1 })
  await button(page, 'Choose columns…').click()
  await expect(dialog(page)).toContainText('Request failed (502)')
  await expect(page.getByRole('dialog', { name: 'Article columns' })).toHaveCount(0)
  await button(page, 'Choose columns…').click()
  await expect(page.getByRole('checkbox', { name: 'Points', exact: true })).toBeVisible()
})
