import { expect, test } from '@playwright/test'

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
      case '/api/folders': json = [{ id: 2, name: 'Science', unread }]; break
      case '/api/entries': {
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
  await page.getByText('Journal', { exact: true }).first().click()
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
  await button('Starred').click()
  await page.getByText('★ Story 150').click()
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
  await expect(page.getByRole('link', { name: 'Science 149' })).toBeVisible()
  refuse()
  await expect(page.getByRole('link', { name: 'Science 150' })).toBeVisible()
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t save' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Mark read', exact: true })).toBeVisible()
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
  await expect(page.getByRole('heading', { name: 'Select an entry' })).toBeVisible()
  expect(await top()).toBe(position)
  expect(await list.getByRole('link').count()).toBeLessThan(50)
})

test('follows system appearance and remembers an override', async ({ page }) => {
  const heading = page.getByRole('heading', { name: 'food-for-thought' })
  const color = () => heading.evaluate(el => getComputedStyle(el).color)
  await page.emulateMedia({ colorScheme: 'light' })
  const light = await color()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(color).not.toBe(light)
  await page.getByRole('button', { name: 'Appearance · system' }).click()
  await page.reload()
  await expect(page.getByRole('button', { name: 'Appearance · light' })).toBeVisible()
  await expect.poll(color).toBe(light)
})

test('folder bulk action rolls back counts and rows on failure', async ({ page }) => {
  await page.getByRole('link', { name: 'Science 150' }).click()
  await page.route('**/entries/mark-read', route => route.fulfill({ status: 503 }))
  const request = page.waitForRequest('**/entries/mark-read')
  await page.getByRole('button', { name: 'Mark all read' }).click()
  expect((await request).postDataJSON()).toEqual({ folder_id: 2, snapshot: 150 })
  await expect(page.getByText('Couldn’t save the change.')).toBeVisible()
  await expect(page.getByRole('link', { name: 'Science 150' })).toBeVisible()
  await expect(page.getByRole('link', { name: /Story 150 Unread/ })).toBeVisible()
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
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeInViewport()
})

test('marking the unread queue read includes entries beyond page one', async ({ page }) => {
  await page.getByRole('button', { name: 'Mark all read' }).click()
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'All feeds 0' })).toBeVisible()
})
