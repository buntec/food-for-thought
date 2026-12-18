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
      case '/api/folders': json = [{ id: 2, name: 'Science', unread }]; break
      case '/api/entries': {
        const before = Number(params.get('before') ?? Infinity)
        const items = entries.filter(e => e.id < before && !(params.has('unread') && e.read)
          && (!params.has('starred') || e.starred)).slice(0, 50)
        json = { entries: items, snapshot: 80, next_before: items.length === 50 ? items.at(-1)?.id : null }
        break
      }
      case '/api/entries/state': {
        const { ids, ...patch } = req.postDataJSON()
        Object.assign(entries.find(e => e.id === ids[0])!, patch)
        json = { updated: 1 }
        break
      }
      case '/api/entries/mark-read':
        entries.forEach(e => { e.read = true })
        json = { updated: unread }
        break
      case '/api/feeds/refresh':
      case '/api/folders/2/refresh':
        entries.unshift({ ...entries[0], id: 81, title: 'Story 81', read: false })
        json = [{ feed_id: 1, added: 1, error: null }, { feed_id: 3, added: 0, error: { code: 'fetch_failed' } }]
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
  await expect(row(page, 79)).toContainText('★')
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/79$/)
  await page.keyboard.press('p')
  await expect(row(page, 80)).toBeFocused()
  await expect(page).toHaveURL(/\/79$/)
  await page.keyboard.press('o')
  await expect(page).toHaveURL(/\/80$/)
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

test('r refreshes the list in scope and reports failed feeds', async ({ page }) => {
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#folder-2\/unread$/)
  await row(page, 80).waitFor()
  const request = page.waitForRequest('**/api/folders/2/refresh')
  await page.keyboard.press('r')
  expect((await request).method()).toBe('POST')
  await expect(row(page, 81)).toBeVisible()
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t refresh 1 feed.' })).toBeVisible()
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
