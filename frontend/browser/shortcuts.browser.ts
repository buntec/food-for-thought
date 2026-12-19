import { expect, test, type Page } from '@playwright/test'

const row = (page: Page, id: number) =>
  page.getByRole('region', { name: 'Entries' }).getByRole('link', { name: new RegExp(`Story ${id} `) })
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const help = (page: Page) => page.getByRole('dialog', { name: 'Keyboard shortcuts' })

test.beforeEach(async ({ page }) => {
  const entries = Array.from({ length: 80 }, (_, i) => ({
    id: 80 - i, title: 'Story ' + (80 - i), feed_id: 1, read: false, starred: false,
    fetched_at: 1700000000, url: 'https://example.org/' + (80 - i),
  }))
  await page.context().route('https://example.org/**', route => route.fulfill({ body: 'Original' }))
  await page.route('**/api/**', async route => {
    const req = route.request()
    const { pathname, searchParams: params } = new URL(req.url())
    const unread = entries.filter(e => !e.read).length
    let json: unknown
    switch (pathname) {
      case '/api/health': json = {}; break
      case '/api/feeds': json = [
        { id: 1, title: 'Journal', folder_id: 2, unread }, { id: 3, title: 'Notes', folder_id: null, unread: 0 },
      ]; break
      case '/api/tags': json = []; break
      case '/api/folders': json = [{ id: 2, name: 'Science', unread }]; break
      case '/api/entries': {
        const snapshot = Number(params.get('snapshot') ?? entries[0].id)
        const before = Number(params.get('before') ?? Infinity)
        const limit = Number(params.get('limit') ?? 50)
        const found = entries.filter(e => e.id <= snapshot && e.id < before && !(params.has('unread') && e.read)
          && (!params.has('starred') || e.starred))
        const items = found.slice(0, limit)
        json = { entries: items, snapshot, next_before: found.length > limit ? items.at(-1)?.id : null }
        break
      }
      case '/api/entries/state': {
        const { ids, ...patch } = req.postDataJSON()
        Object.assign(entries.find(e => e.id === ids[0])!, patch)
        json = { updated: 1 }
        break
      }
      case '/api/entries/lookup': {
        const { ids } = req.postDataJSON()
        json = entries.filter(e => ids.includes(e.id))
        break
      }
      // One stream, with no reconnect during the test.
      case '/api/events':
        await route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\ndata: {"type":"reload"}\n\n' })
        return
      case '/api/entries/mark-read':
        entries.forEach(e => { e.read = true })
        json = { updated: unread }
        break
      case '/api/feeds/1/refresh':
        entries.unshift({ ...entries[0], id: 81, title: 'Story 81', read: false })
        json = { feed_id: 1, added: 1, error: null, retry_at: null }
        break
      case '/api/feeds/3/refresh':
        json = { feed_id: 3, added: 0, error: { code: 'fetch_failed', problem: 'unreachable' }, retry_at: null }
        break
      default: json = {
        entry: entries.find(e => e.id === Number(pathname.split('/').pop())),
        content_html: '<p>Paragraph</p>'.repeat(40) + '<p>End</p>',
      }
    }
    await route.fulfill({ json })
  })
  await page.goto('/')
  await row(page, 80).waitFor()
  await page.getByRole('link', { name: /^Journal/ }).waitFor()
})

test('j and k open entries while focus follows, across pages and Back', async ({ page }) => {
  await page.keyboard.press('j')
  await expect(page).toHaveURL(/#library\/unread\/80$/)
  await expect(row(page, 80)).toBeFocused()
  for (let id = 79; id >= 25; id--) {
    await row(page, id).waitFor()
    await page.keyboard.press('j')
    await expect(row(page, id)).toBeFocused()
  }
  await expect(page).toHaveURL(/\/25$/)
  await expect(row(page, 25)).toBeInViewport({ ratio: 1 })
  await page.keyboard.press('k')
  await expect(row(page, 26)).toBeFocused()
  await page.goBack()
  await expect(row(page, 25)).toBeFocused()
  // The focused row stays mounted when the pointer scrolls it away.
  await page.getByRole('region', { name: 'Entries' }).evaluate(el => { el.parentElement!.scrollTop = 0 })
  await expect(row(page, 80)).toBeInViewport()
  await page.keyboard.press('k')
  await expect(row(page, 26)).toBeFocused()
  await expect(row(page, 26)).toBeInViewport({ ratio: 1 })
})

test('n and p select with a visible focus ring, and Enter or o opens', async ({ page }) => {
  await page.keyboard.press('n')
  await page.keyboard.press('n')
  await expect(row(page, 79)).toBeFocused()
  await expect(page.getByRole('heading', { name: 'Select an entry' })).toBeVisible()
  expect(await row(page, 79).evaluate(el => el.matches(':focus-visible'))).toBe(true)
  await page.keyboard.press('s')
  await expect(row(page, 79)).toHaveAccessibleName(/^Starred Story/)
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/79$/)
  await page.keyboard.press('p')
  await expect(row(page, 80)).toBeFocused()
  await expect(page).toHaveURL(/\/79$/)
  await page.keyboard.press('o')
  await expect(page).toHaveURL(/\/80$/)
})

test('the article only offers shortcuts that act on it', async ({ page }) => {
  async function tooltip(name: string) {
    await page.mouse.move(0, 0)
    await page.getByRole('region', { name: 'Reading pane' }).getByLabel(name, { exact: true }).hover()
    return page.getByRole('tooltip').filter({ visible: true, hasText: name }).innerText()
  }
  await page.keyboard.press('j')
  await expect(button(page, 'Mark unread')).toBeVisible()
  expect(await tooltip('Star')).toBe('Star (S)')
  // The shortcuts now act on the next row, while the article stays open.
  await page.keyboard.press('n')
  await expect(row(page, 79)).toBeFocused()
  for (const name of ['Mark unread', 'Star', 'Open original']) expect(await tooltip(name)).toBe(name)
  await page.keyboard.press('p')
  await expect(row(page, 80)).toBeFocused()
  expect(await tooltip('Mark unread')).toBe('Mark unread (M)')
  expect(await tooltip('Star')).toBe('Star (S)')
  expect(await tooltip('Open original')).toBe('Open original (V)')
})

test('m, s and v act on the open entry', async ({ page }) => {
  await page.keyboard.press('j')
  await expect(button(page, 'Mark unread')).toBeVisible()
  await page.keyboard.press('m')
  await expect(button(page, 'Mark read')).toBeVisible()
  await page.keyboard.press('s')
  await expect(button(page, 'Unstar')).toBeVisible()
  const opened = page.waitForEvent('popup')
  await page.keyboard.press('v')
  await expect(await opened).toHaveURL('https://example.org/80')
})

test('Space scrolls to the end, then opens the next entry', async ({ page }) => {
  await page.keyboard.press('Space')
  await expect(page).toHaveURL(/\/80$/)
  const end = page.getByRole('article').getByText('End')
  await expect(end).toBeAttached()
  await expect(end).not.toBeInViewport()
  await expect(async () => {
    await page.keyboard.press('Space')
    await expect(end).toBeInViewport({ timeout: 100 })
  }).toPass()
  await expect(page).toHaveURL(/\/80$/)
  // The padding below the text may take one more press.
  await expect(async () => {
    await page.keyboard.press('Space')
    await expect(page).toHaveURL(/\/79$/, { timeout: 100 })
  }).toPass()
  await expect(page.getByRole('heading', { name: 'Story 79', level: 1 })).toBeInViewport()
  await page.keyboard.press('Shift+Space')
  await expect(page).toHaveURL(/\/80$/)
})

test('switches lists and filters, and skips collapsed feeds', async ({ page }) => {
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#folder-2\/unread$/)
  await expect(page.getByRole('link', { name: /^Science/ })).toBeFocused()
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await page.keyboard.press('Shift+P')
  await expect(page).toHaveURL(/#folder-2\/unread$/)
  await button(page, 'Collapse Science').click()
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  await page.keyboard.press('g')
  await page.keyboard.press('a')
  await expect(page).toHaveURL(/#feed-3\/all$/)
  await expect(button(page, 'All')).toBeFocused()
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await expect(page).toHaveURL(/#feed-3\/starred$/)
  await page.keyboard.press('g')
  await page.keyboard.press('u')
  await row(page, 80).waitFor()
  // The selected tab has no use for Space, so reading can start from it.
  await page.keyboard.press('Space')
  await expect(page).toHaveURL(/#feed-3\/unread\/80$/)
})

const refreshes = (page: Page) => {
  const paths: string[] = []
  page.on('request', r => {
    if (r.method() === 'POST' && r.url().includes('/refresh')) paths.push(r.url().split('/api/')[1])
  })
  return paths
}

test('r refreshes the feeds in this list, and . shows what is new', async ({ page }) => {
  const paths = refreshes(page)
  await page.keyboard.press('r')
  await expect(page.getByText('1 new article. 1 feed couldn’t be refreshed.')).toBeVisible()
  expect(paths.sort()).toEqual(['feeds/1/refresh?batch=true', 'feeds/3/refresh?batch=true'])
  await expect(button(page, '1 new entry')).toBeVisible()
  await expect(row(page, 81)).toHaveCount(0)
  await page.keyboard.press('n')
  await page.keyboard.press('.')
  await expect(row(page, 81)).toBeVisible()
  await expect(button(page, 'Unread')).toBeFocused()
  await page.keyboard.press('Space')
  await expect(page).toHaveURL(/#library\/unread\/81$/)
})

test('. opens the list that has what is new', async ({ page }) => {
  await page.keyboard.press('r')
  await expect(page.getByText('1 new article. 1 feed couldn’t be refreshed.')).toBeVisible()
  await page.getByRole('link', { name: /^Notes/ }).click()
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await expect(page.getByRole('heading', { name: 'No starred entries' })).toBeVisible()
  await expect(button(page, 'Show')).toBeVisible()
  await page.keyboard.press('.')
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(row(page, 81)).toBeVisible()
  await expect(button(page, 'Unread')).toBeFocused()
})

test('r in a folder or feed leaves out the others', async ({ page }) => {
  const paths = refreshes(page)
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#folder-2\/unread$/)
  await page.keyboard.press('r')
  await expect(page.getByText('1 new article.', { exact: true })).toBeVisible()
  expect(paths).toEqual(['feeds/1/refresh?batch=true'])
  await page.getByRole('link', { name: /^Notes/ }).click()
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  await page.keyboard.press('r')
  await expect(page.getByText('Couldn’t refresh Notes.')).toBeVisible()
  expect(paths).toEqual(['feeds/1/refresh?batch=true', 'feeds/3/refresh'])
})

test('entry shortcuts do nothing on a page without a list', async ({ page }) => {
  const writes: string[] = []
  page.on('request', r => { if (r.method() !== 'GET') writes.push(r.url()) })
  await page.evaluate(() => { location.hash = 'problems' })
  await expect(page.getByRole('heading', { name: 'All feeds are working' })).toBeVisible()
  for (const key of ['n', 's', 'm', 'j', 'Space', 'Shift+A']) await page.keyboard.press(key)
  await expect(page).toHaveURL(/#problems$/)
  expect(writes).toEqual([])
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#library\/unread$/)
  await page.keyboard.press('j')
  await expect(row(page, 80)).toBeFocused()
})

test('shortcuts leave feed menus and dialogs alone', async ({ page }) => {
  await page.getByRole('button', { name: /Notes/ }).click()
  await expect(page.getByRole('menu')).toBeVisible()
  await page.keyboard.press('j')
  await page.keyboard.press('Escape')
  await button(page, 'Add feed').click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.type('jr?')
  await expect(page.getByRole('dialog').getByRole('textbox').first()).toHaveValue('jr?')
  await page.keyboard.press('Escape')
  await expect(page).not.toHaveURL(/\/\d+$/)
  await expect(help(page)).toBeHidden()
})

test('Shift+A marks all read, plain a does not', async ({ page }) => {
  await page.keyboard.press('a')
  await expect(page.getByRole('link', { name: 'All feeds 80' })).toBeVisible()
  await page.keyboard.press('Shift+A')
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
})

test('the help overlay lists shortcuts, blocks them and can turn them off', async ({ page }) => {
  await page.keyboard.press('n')
  await page.keyboard.press('?')
  await expect(help(page)).toBeVisible()
  await expect(help(page).getByText('Open next entry', { exact: true })).toBeVisible()
  await page.keyboard.press('j')
  await page.keyboard.press('Escape')
  await expect(help(page)).toBeHidden()
  await expect(row(page, 80)).toBeFocused()
  await expect(page).not.toHaveURL(/\/80$/)
  await page.keyboard.press('?')
  await help(page).getByRole('switch', { name: 'Use keyboard shortcuts' }).click()
  await page.keyboard.press('Escape')
  await page.reload()
  await row(page, 80).waitFor()
  await page.keyboard.press('j')
  await page.keyboard.press('?')
  await expect(help(page)).toBeHidden()
  await expect(page).not.toHaveURL(/\/80$/)
  await button(page, 'Keyboard shortcuts').click()
  await expect(help(page).getByRole('switch')).not.toBeChecked()
})

test('leaves typing, browser shortcuts and focused buttons alone', async ({ page }) => {
  await page.evaluate(() => document.body.append(document.createElement('input')))
  const input = page.locator('body > input')
  await input.focus()
  await page.keyboard.type('jn? ')
  await expect(input).toHaveValue('jn? ')
  await input.evaluate(el => el.remove())
  const prevented = await page.evaluate(() => ['ctrlKey', 'metaKey', 'altKey'].map(modifier => {
    const event = new KeyboardEvent('keydown', { key: 'r', [modifier]: true, bubbles: true, cancelable: true })
    document.body.dispatchEvent(event)
    return event.defaultPrevented
  }))
  expect(prevented).toEqual([false, false, false])
  await expect(page).not.toHaveURL(/\/\d+$/)
  await button(page, 'Appearance · system').focus()
  await page.keyboard.press('Space')
  await expect(button(page, 'Appearance · light')).toBeVisible()
  await expect(page).not.toHaveURL(/\/80$/)
})

const saved = (page: Page) => page.waitForRequest(r => r.method() === 'PATCH')

test('Back forgets a selection, so actions hit the open article', async ({ page }) => {
  await page.keyboard.press('g')
  await page.keyboard.press('a')
  await row(page, 80).waitFor()
  const read = saved(page)
  await page.keyboard.press('j')
  expect((await read).postDataJSON()).toEqual({ ids: [80], read: true })
  await page.keyboard.press('n')
  await expect(row(page, 79)).toBeFocused()
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await expect(page).toHaveURL(/#library\/starred$/)
  await page.goBack()
  await expect(page).toHaveURL(/\/all\/80$/)
  await expect(button(page, 'Star')).toBeVisible()
  const star = saved(page)
  await page.keyboard.press('s')
  expect((await star).postDataJSON()).toEqual({ ids: [80], starred: true })
})

test('Back to the list keeps the focused row current', async ({ page }) => {
  await page.keyboard.press('n')
  await page.keyboard.press('n')
  await page.keyboard.press('o')
  await expect(button(page, 'Mark unread')).toBeVisible()
  await page.goBack()
  await expect(page.getByRole('heading', { name: 'Select an entry' })).toBeVisible()
  await expect(row(page, 79)).toBeFocused()
  const star = saved(page)
  await page.keyboard.press('s')
  expect((await star).postDataJSON()).toEqual({ ids: [79], starred: true })
})

for (const [key, target] of [['j', 9], ['k', 11]] as const) {
  test(key + ' finds the neighbor of a deep-linked entry on a later page', async ({ page }) => {
    await page.goto('/#library/all/10')
    await page.reload()
    await row(page, 80).waitFor()
    await page.keyboard.press(key)
    await expect(page).toHaveURL(new RegExp('/' + target + '$'))
    await expect(row(page, target)).toBeFocused()
    await expect(row(page, target)).toBeInViewport({ ratio: 1 })
  })
}

test('a step waiting for a page ends on navigation or failure', async ({ page }) => {
  const gates: ((status: number) => void)[] = []
  async function answer(status: number) {
    await expect.poll(() => gates.length).toBeGreaterThan(0)
    gates.splice(0).forEach(gate => gate(status))
  }
  await page.route(url => url.searchParams.has('before'), async route => {
    const status = await new Promise<number>(resolve => { gates.push(resolve) })
    if (status === 200) await route.fallback()
    else await route.fulfill({ status })
  })
  // Marking the article read restarts page loads, so let it finish.
  const read = page.waitForResponse('**/api/entries/state')
  await page.goto('/#library/all/10')
  await read
  await page.reload()
  // The live updates on connecting would clear the error of a failed page.
  await page.waitForLoadState('networkidle')
  await row(page, 80).waitFor()
  await expect(button(page, 'Mark unread')).toBeVisible()
  await page.keyboard.press('k')
  await answer(503)
  const list = page.getByRole('region', { name: 'Entries' })
  await list.evaluate(el => { el.parentElement!.scrollTop = el.scrollHeight })
  await expect(page.getByRole('heading', { name: 'Couldn’t load entries' })).toBeVisible()
  await expect(page).toHaveURL(/\/10$/)
  // Pressing again retries. Opening another entry meanwhile wins.
  await page.keyboard.press('k')
  await expect.poll(() => gates.length).toBe(1)
  await row(page, 35).click()
  await expect(page).toHaveURL(/\/35$/)
  await expect(button(page, 'Mark unread')).toBeVisible()
  // Opening it restarts the load as well.
  await expect.poll(() => gates.length).toBeGreaterThan(1)
  await answer(200)
  await expect(row(page, 30)).toBeAttached()
  await expect(page).toHaveURL(/\/35$/)
})

test('unstarring the selected row moves on, and the last one leaves focus on the tab', async ({ page }) => {
  for (const id of [80, 79, 78]) {
    await page.keyboard.press('n')
    await expect(row(page, id)).toBeFocused()
    const response = page.waitForResponse('**/api/entries/state')
    await page.keyboard.press('s')
    await response
  }
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await row(page, 78).waitFor()
  await page.keyboard.press('n')
  await page.keyboard.press('n')
  await expect(row(page, 79)).toBeFocused()
  await page.keyboard.press('s')
  await expect(row(page, 79)).toHaveCount(0)
  await expect(row(page, 78)).toBeFocused()
  const read = saved(page)
  await page.keyboard.press('m')
  expect((await read).postDataJSON()).toEqual({ ids: [78], read: true })
  await page.keyboard.press('s')
  await expect(row(page, 80)).toBeFocused()
  await page.keyboard.press('s')
  await expect(page.getByRole('heading', { name: 'No starred entries' })).toBeVisible()
  await expect(button(page, 'Starred')).toBeFocused()
  await page.keyboard.press('o')
  await expect(page).toHaveURL(/#library\/starred$/)
})

test('unstarring the open article focuses it and keeps acting on it', async ({ page }) => {
  for (const id of [80, 79]) {
    await page.keyboard.press('n')
    await expect(row(page, id)).toBeFocused()
    const response = page.waitForResponse('**/api/entries/state')
    await page.keyboard.press('s')
    await response
  }
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await row(page, 80).waitFor()
  await page.keyboard.press('j')
  await expect(button(page, 'Mark unread')).toBeVisible()
  await page.keyboard.press('s')
  await expect(row(page, 80)).toHaveCount(0)
  await expect(button(page, 'Star')).toBeVisible()
  expect(await page.evaluate(() => !!document.activeElement?.querySelector('article'))).toBe(true)
  const star = saved(page)
  await page.keyboard.press('s')
  expect((await star).postDataJSON()).toEqual({ ids: [80], starred: true })
  await expect(row(page, 80)).toBeVisible()
  await page.keyboard.press('j')
  await expect(page).toHaveURL(/\/79$/)
})

test('a refresh replaces a first load that began before it', async ({ page }) => {
  let release = () => {}
  const gate = new Promise<void>(resolve => { release = resolve })
  let isRefreshed = false
  page.on('request', r => { isRefreshed ||= r.method() === 'POST' })
  await page.route('**/api/entries?*', async route => {
    if (isRefreshed) return route.fallback()
    // This answer was read before the refresh and arrives after it.
    await gate
    await route.fulfill({ json: { entries: [], snapshot: 80, next_before: null } }).catch(() => {})
  })
  await page.reload()
  await page.getByRole('heading', { name: 'Loading entries…' }).waitFor()
  await page.getByRole('link', { name: /^Journal/ }).waitFor()
  await page.keyboard.press('r')
  await expect(row(page, 81)).toBeVisible()
  release()
  await expect(row(page, 81)).toBeVisible()
})

test('Tab reaches an article without links, so that arrow keys can scroll it', async ({ page }) => {
  await page.route('**/entries/80', route => route.fulfill({ json: {
    entry: { id: 80, title: 'Story 80', feed_id: 1, read: true, starred: false, fetched_at: 1700000000, url: null },
    content_html: '<p>Paragraph</p>'.repeat(60),
  } }))
  await page.keyboard.press('j')
  await button(page, 'Star').focus()
  await page.keyboard.press('Tab')
  expect(await page.evaluate(() => !!document.activeElement?.querySelector('article'))).toBe(true)
})

test('m waits for the article, as opening it marks it read', async ({ page }) => {
  await page.keyboard.press('g')
  await page.keyboard.press('a')
  await expect(page).toHaveURL(/\/all$/)
  await row(page, 80).waitFor()
  await page.keyboard.press('j')
  await expect(button(page, 'Mark unread')).toBeVisible()
  await page.keyboard.press('j')
  await expect(button(page, 'Mark unread')).toBeVisible()
  let release = () => {}
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/entries/80', async route => {
    await gate
    await route.fallback()
  })
  const patches: unknown[] = []
  page.on('request', r => { if (r.method() === 'PATCH') patches.push(r.postDataJSON()) })
  await page.keyboard.press('k')
  await expect(page.getByRole('heading', { name: 'Loading article…' })).toBeVisible()
  await page.keyboard.press('m')
  release()
  await expect(button(page, 'Mark unread')).toBeVisible()
  expect(patches).toEqual([])
  await page.keyboard.press('m')
  await expect(button(page, 'Mark read')).toBeVisible()
})

test('a short article takes the focus too when its row goes', async ({ page }) => {
  await page.route('**/entries/80', route => route.fulfill({ json: {
    entry: { id: 80, title: 'Story 80', feed_id: 1, read: true, starred: true, fetched_at: 1700000000, url: null },
    content_html: '<p>Short</p>',
  } }))
  await page.keyboard.press('n')
  const response = page.waitForResponse('**/api/entries/state')
  await page.keyboard.press('s')
  await response
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await row(page, 80).waitFor()
  await page.keyboard.press('j')
  await expect(button(page, 'Unstar')).toBeVisible()
  await page.keyboard.press('s')
  await expect(row(page, 80)).toHaveCount(0)
  expect(await page.evaluate(() => !!document.activeElement?.querySelector('article'))).toBe(true)
})

test('ignores key events without a key, as autofill sends them', async ({ page }) => {
  const errors: Error[] = []
  page.on('pageerror', error => errors.push(error))
  await page.evaluate(() => document.body.dispatchEvent(new Event('keydown', { bubbles: true })))
  expect(errors).toEqual([])
})
