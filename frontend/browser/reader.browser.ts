import { expect, test } from '@playwright/test'
import { closeFeeds, isPhone, openFeeds, showList, title } from './layout'

test.beforeEach(async ({ page }) => {
  const entries = Array.from({ length: 150 }, (_, i) => ({
    id: 150 - i, title: 'Story ' + (150 - i), feed_id: 1, read: false, starred: false,
    fetched_at: 1700000000, url: 'https://example.org/article',
  }))
  await page.route('**/api/**', async route => {
    const req = route.request()
    const { pathname, searchParams: params } = new URL(req.url())
    const unread = entries.filter(e => !e.read).length
    let json: unknown
    switch (pathname) {
      case '/api/health': json = {}; break
      case '/api/feeds': json = [{ id: 1, title: 'Journal', folder_id: 2, unread }]; break
      case '/api/tags': json = []; break
      case '/api/folders': json = [{ id: 2, name: 'Science', unread }]; break
      case '/api/entries': {
        if (params.has('q')) {
          const ids = params.get('date') === 'true' ? [140, 23] : [23, 140]
          json = { entries: ids.map(id => ({ ...entries[150 - id], excerpt: ['A ', params.get('q'), ' story'] })),
            snapshot: 150, next_before: null }
          break
        }
        const before = Number(params.get('before') ?? 151)
        if (before < 151) expect(params.get('snapshot')).toBe('150')
        const items = entries.filter(e => e.id < before && !(params.has('unread') && e.read)
          && (!params.has('starred') || e.starred)).slice(0, 50)
        json = { entries: items, snapshot: 150, next_before: items.length === 50 ? items.at(-1)?.id : null }
        break
      }
      case '/api/entries/state': {
        const { ids, ...patch } = req.postDataJSON()
        Object.assign(entries[150 - ids[0]], patch)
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
      default:
        json = { entry: entries[150 - Number(pathname.split('/').pop())],
          content_html: '<p>Article text</p><pre>' + 'code'.repeat(100) + '</pre>' }
    }
    await route.fulfill({ json })
  })
  await page.goto('/')
})

test('open, flag, reload, mark unread and read the feed', async ({ page }) => {
  await openFeeds(page)
  await page.getByRole('link', { name: /^Journal/ }).click()
  await page.getByText('Story 150', { exact: true }).click()
  await expect(page).toHaveURL(/#feed-1\/unread\/150$/)
  await expect(page.getByText('Article text')).toBeVisible()
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  await expect(button('Mark unread')).toBeVisible()
  await Promise.all([page.waitForResponse(r => r.request().method() === 'PATCH' && r.request().postDataJSON().starred === true), button('Star').click()])
  await page.reload()
  await expect(button('Unstar')).toBeVisible()
  await button('Mark unread').click()
  await expect(button('Mark read')).toBeVisible()
  await showList(page)
  await button('Starred').click()
  await page.getByRole('link', { name: 'Starred Story 150' }).click()
  await showList(page)
  await button('All').click()
  const request = page.waitForRequest('**/entries/mark-read')
  await button('Mark all read').click()
  expect((await request).postDataJSON()).toEqual({ feed_id: 1, snapshot: 150 })
  await button('Unread').click()
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
})

test('reverts a refused change', async ({ page }) => {
  let refuse!: () => void
  const refusal = new Promise<void>(resolve => { refuse = resolve })
  await page.route('**/entries/state', async route => {
    await refusal
    await route.fulfill({ status: 409 })
  })
  await page.getByText('Story 150', { exact: true }).click()
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeVisible()
  if (!isPhone(page)) await expect(page.getByRole('link', { name: 'Science 149' })).toBeVisible()
  refuse()
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t save' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Mark read', exact: true })).toBeVisible()
  await showList(page)
  await openFeeds(page)
  await expect(page.getByRole('link', { name: 'Science 150' })).toBeVisible()
})

test('pages through a bounded list and preserves scroll on Back', async ({ page }) => {
  const list = page.getByRole('region', { name: 'Entries' })
  await list.getByText('Story 150').waitFor()
  await list.evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(list.getByText('Story 100')).toBeVisible()
  await list.getByText('Story 100').evaluate(el => el.scrollIntoView({ block: 'center' }))
  await expect(list.getByText('Story 100')).toBeInViewport({ ratio: 1 })
  const top = () => list.evaluate(el => el.parentElement!.scrollTop)
  const position = await top()
  await list.getByText('Story 100').click()
  await expect(page.getByText('Article text')).toBeVisible()
  await page.goBack()
  await expect(page.getByText('Article text')).toHaveCount(0)
  await expect.poll(top).toBe(position)
  expect(await list.getByRole('link').count()).toBeLessThan(50)
})

test('follows system appearance and remembers an override', async ({ page }) => {
  await openFeeds(page)
  const heading = title(page)
  const color = () => heading.evaluate(el => getComputedStyle(el).color)
  await page.emulateMedia({ colorScheme: 'light' })
  const light = await color()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(color).not.toBe(light)
  await page.getByRole('button', { name: 'Appearance · system' }).click()
  await page.reload()
  await openFeeds(page)
  await expect(page.getByRole('button', { name: 'Appearance · light' })).toBeVisible()
  await expect.poll(color).toBe(light)
})

test('folder bulk action rolls back counts and rows on failure', async ({ page }) => {
  await openFeeds(page)
  await page.getByRole('link', { name: 'Science 150' }).click()
  await closeFeeds(page)
  await page.route('**/entries/mark-read', route => route.fulfill({ status: 503 }))
  const request = page.waitForRequest('**/entries/mark-read')
  await page.getByRole('button', { name: 'Mark all read' }).click()
  expect((await request).postDataJSON()).toEqual({ folder_id: 2, snapshot: 150 })
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t save the change.' })).toBeVisible()
  await expect(page.getByRole('link', { name: /Story 150 Unread/ })).toBeVisible()
  // The focus moves on to the list, not back to the button used before.
  await page.getByRole('button', { name: 'Mark all read' }).focus()
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click()
  await expect(page.getByText('Couldn’t save the change.')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Unread', exact: true })).toBeFocused()
  await openFeeds(page)
  await expect(page.getByRole('link', { name: 'Science 150' })).toBeVisible()
})

test('loads a long article without expanding the reading pane', async ({ page }) => {
  await page.route('**/entries/150', route => route.fulfill({ json: {
    entry: { id: 150, title: 'Long article', read: true, fetched_at: 1700000000 },
    content_html: '<img width="3000" height="1200" alt="Wide photo"><table><tr><td>'
      + 'long'.repeat(300) + '</td></tr></table>' + '<p>Paragraph</p>'.repeat(60) + '<p>End</p>',
  } }))
  await page.getByText('Story 150', { exact: true }).click()
  const article = page.getByRole('article')
  await expect(article).toBeVisible()
  expect(await article.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await article.getByText('End').scrollIntoViewIfNeeded()
  // The mocked article and the list disagree about the read flag.
  await expect(page.getByRole('button', { name: /^Mark (un)?read$/ })).toBeInViewport()
})

test('marking the unread queue read includes entries beyond page one', async ({ page }) => {
  await page.getByRole('button', { name: 'Mark all read' }).click()
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await openFeeds(page)
  await expect(page.getByRole('link', { name: 'All feeds 0' })).toBeVisible()
})

test('article paragraphs follow body typography and headings have a hierarchy', async ({ page }) => {
  await page.route('**/entries/150', route => route.fulfill({ json: {
    entry: { id: 150, title: 'Typography', read: true, fetched_at: 1700000000 },
    content_html: '<h2>Section</h2><p>Body</p><h3>Detail</h3><blockquote><p>Quote</p></blockquote>',
  } }))
  await page.getByText('Story 150').click()
  const sizes = await page.getByRole('article').evaluate(article => {
    function metrics(el: Element) {
      const { fontSize, lineHeight } = getComputedStyle(el)
      return { fontSize: parseFloat(fontSize), lineHeight: parseFloat(lineHeight) }
    }
    return {
      body: metrics(article), paragraphs: [...article.querySelectorAll('p')].map(metrics),
      headings: [...article.querySelectorAll('h2,h3')].map(el => metrics(el).fontSize),
    }
  })
  expect(sizes.paragraphs).toEqual([sizes.body, sizes.body])
  expect(sizes.headings[0]).toBeGreaterThan(sizes.headings[1])
})

test('a delayed page keeps the panes steady and cannot undo a committed read', async ({ page }) => {
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route(url => url.searchParams.has('before'), async route => {
    await gate
    await route.fallback()
  })
  const list = page.getByRole('region', { name: 'Entries' })
  await list.getByText('Story 150').waitFor()
  const top = () => list.evaluate(el => el.parentElement!.getBoundingClientRect().top)
  const before = await top()
  await list.evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(page.getByRole('heading', { name: 'Loading entries…' })).toBeVisible()
  expect(await top()).toBe(before)
  const committed = page.waitForResponse('**/api/feeds')
  await list.getByText('Story 103').click()
  await committed
  await showList(page)
  release()
  await expect(list.getByText('Story 100')).toBeAttached()
  await expect(list.getByRole('link', { name: /Story 103 Read/ })).toBeVisible()
  expect(await top()).toBe(before)
})

test('offline notification still allows local requests and mutations', async ({ page }) => {
  await page.getByText('Story 150').waitFor()
  await page.evaluate(() => window.dispatchEvent(new Event('offline')))
  const saved = page.waitForResponse('**/api/entries/state')
  await page.getByText('Story 150').click()
  await expect(page.getByText('Article text')).toBeVisible()
  expect((await saved).ok()).toBe(true)
  await showList(page)
  await page.getByRole('button', { name: 'Starred' }).click()
  await expect(page.getByRole('heading', { name: 'No starred entries' })).toBeVisible()
})

for (const path of ['150', 'state']) {
  test('expired session on ' + path + ' returns to sign-in with the article URL', async ({ page }) => {
    await page.route('**/entries/' + path, route => route.fulfill({ status: 401 }))
    await page.getByText('Story 150').click()
    await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
    await expect(page).toHaveURL(/#library\/unread\/150$/)
  })
}

test('retry list and article errors, with no retry for a missing article', async ({ page }) => {
  await page.getByText('Story 150').waitFor()
  await page.route('**/api/entries?*', route => route.fulfill({ status: 503 }))
  await page.getByRole('button', { name: 'All', exact: true }).click()
  const retry = page.getByRole('button', { name: 'Retry', exact: true })
  await expect(page.getByRole('heading', { name: 'Couldn’t load entries' })).toBeVisible()
  await page.unroute('**/api/entries?*')
  await retry.click()
  await page.route('**/entries/150', route => route.fulfill({ status: 503 }))
  await page.getByText('Story 150').click()
  await expect(page.getByRole('heading', { name: 'Couldn’t load article' })).toBeVisible()
  await page.unroute('**/entries/150')
  await retry.click()
  await expect(page.getByText('Article text')).toBeVisible()
  await showList(page)
  await page.route('**/entries/149', route => route.fulfill({ status: 404 }))
  await page.getByText('Story 149').click()
  await expect(page.getByRole('heading', { name: 'This article no longer exists' })).toBeVisible()
  await expect(retry).toHaveCount(0)
})

test('Back restores list position across filters and feeds', async ({ page }) => {
  const list = page.getByRole('region', { name: 'Entries' })
  await list.getByText('Story 150').waitFor()
  const top = () => list.evaluate(el => el.parentElement!.scrollTop)
  await list.evaluate(el => el.parentElement!.scrollTop = 1500)
  await list.getByText('Story 120').waitFor()
  const position = await top()
  await page.getByRole('button', { name: 'All', exact: true }).click()
  await expect(list.getByText('Story 150')).toBeVisible()
  await page.goBack()
  await expect.poll(top).toBe(position)
  await list.getByText('Story 120').click()
  await expect(page.getByText('Article text')).toBeVisible()
  if (isPhone(page)) {
    await page.goBack()
    await expect.poll(top).toBe(position)
    return
  }
  await page.getByRole('link', { name: /Journal 149/ }).click()
  await expect(list.getByText('Story 150')).toBeVisible()
  await page.goBack()
  await expect(page.getByText('Article text')).toBeVisible()
  await expect.poll(top).toBe(position)
})

test('appearance stays usable when the browser blocks storage', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, 'localStorage', {
      get() { throw new DOMException('Storage blocked', 'SecurityError') },
    })
  })
  await page.reload()
  await openFeeds(page)
  await page.getByRole('button', { name: 'Appearance · system' }).click()
  await expect(page.getByRole('button', { name: 'Appearance · light' })).toBeVisible()
  await closeFeeds(page)
  await expect(page.getByText('Story 150')).toBeVisible()
})

test('a bulk read does not resurrect a deleted article', async ({ page }) => {
  const saved = page.waitForResponse('**/api/entries/state')
  await page.getByText('Story 150').click()
  await saved
  await page.goBack()
  await expect(page.getByRole('region', { name: 'Reading pane' }).getByRole('heading', { name: 'Story 150' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Mark all read' })).toBeVisible()
  await page.route('**/entries/150', route => route.fulfill({ status: 404 }))
  await page.getByText('Story 150').click()
  const missing = page.getByRole('heading', { name: 'This article no longer exists' })
  await expect(missing).toBeVisible()
  await showList(page)
  await page.getByRole('button', { name: 'Mark all read' }).click()
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await expect(missing).toHaveCount(isPhone(page) ? 0 : 1)
})

test('reopening an article marked unread elsewhere marks it read again', async ({ page }) => {
  const first = page.waitForResponse('**/api/entries/state')
  await page.getByText('Story 150').click()
  await first
  await page.goBack()
  await expect(page.getByRole('region', { name: 'Reading pane' }).getByRole('heading', { name: 'Story 150' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Mark all read' })).toBeVisible()
  await page.route('**/entries/150', route => route.fulfill({ json: {
    entry: { id: 150, title: 'Story 150', feed_id: 1, read: false, starred: false, fetched_at: 1700000000 },
    content_html: '<p>Fresh copy</p>',
  } }))
  const [saved] = await Promise.all([
    page.waitForRequest('**/api/entries/state'),
    page.getByText('Story 150').click(),
  ])
  expect(saved.postDataJSON()).toEqual({ ids: [150], read: true })
  await expect(page.getByText('Fresh copy')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeVisible()
})

test('search shortcut, literal highlight, sort and clear', async ({ page }) => {
  const search = page.getByLabel('Search entries', { exact: true })
  await expect(search).toBeVisible()
  await page.keyboard.press('/')
  await expect(search).toBeFocused()
  await search.fill('Café "<b>"/')
  await search.press('Enter')
  await expect(page.locator('mark').first()).toHaveText('Café "<b>"/')
  const first = page.locator('[data-index="0"]')
  await expect(first).toContainText('Story 23')
  await page.getByRole('button', { name: 'Sort by date' }).click()
  await expect(first).toContainText('Story 140')
  await page.reload()
  await expect(search).toHaveValue('Café "<b>"/')
  await page.getByRole('button', { name: 'Clear', exact: true }).click()
  await expect(first).toContainText('Story 150')
})
