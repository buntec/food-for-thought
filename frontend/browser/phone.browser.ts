import { expect, test, type Locator, type Page } from '@playwright/test'
import { serve } from './fixture'
import { openFeeds, title } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const entries = (page: Page) => page.getByRole('region', { name: 'Entries' })
const row = (page: Page, id: number) => entries(page).locator(`a[href$="/${id}"]`)
const pane = (page: Page) => page.getByRole('region', { name: 'Reading pane' })
const article = (page: Page) => page.getByRole('group', { name: 'Article' })
const scrollTop = (page: Page) => entries(page).evaluate(el => el.parentElement!.scrollTop)

test('Back leads from the article to its row and from the list to the previous one', async ({ page }) => {
  await serve(page)
  await page.goto('/')
  await openFeeds(page)
  await page.getByRole('link', { name: /^Feed 1 / }).tap()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(title(page)).toHaveText('Feed 1')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await row(page, 94).scrollIntoViewIfNeeded()
  const position = await scrollTop(page)
  expect(position).toBeGreaterThan(0)
  await row(page, 94).tap()
  await expect(pane(page).getByText('The end')).toBeAttached()
  await expect(entries(page)).toHaveCount(0)
  await expect(article(page)).toBeFocused()
  // Reading on adds no history, so that Back needs only one step.
  await button(page, 'Next article').tap()
  await expect(page).toHaveURL(/\/92$/)
  await button(page, 'Next article').tap()
  await expect(page).toHaveURL(/\/90$/)
  await button(page, 'Previous article').tap()
  await expect(page).toHaveURL(/\/92$/)
  await button(page, 'Back to list').tap()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(row(page, 92)).toBeFocused()
  await expect(row(page, 92)).toBeInViewport()
  // The row was in view or just below, so the list has hardly moved.
  expect(Math.abs(await scrollTop(page) - position)).toBeLessThan(400)
  await page.goBack()
  await expect(page).toHaveURL('/')
  await page.goForward()
  await page.goForward()
  await expect(page).toHaveURL(/\/92$/)
  await page.goBack()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(entries(page)).toBeVisible()
  // The list was loaded again in between, so the row may have gone. The focus
  // is then at its neighbor or the tab.
  await expect(page.locator(':focus')).toHaveCount(1)
})

test('tapping Back twice goes no further than the list', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/starred')
  await page.evaluate(() => { location.hash = 'library/all' })
  // The second time checks that the way back still works after the first.
  for (const id of [120, 119]) {
    await row(page, id).tap()
    await button(page, 'Back to list').evaluate((el: HTMLElement) => { el.click(); el.click() })
    await expect(row(page, id)).toBeFocused()
    await expect(page).toHaveURL(/#library\/all$/)
  }
  // Safari focuses the region around a tapped link instead of the link.
  await row(page, 118).tap()
  await expect(article(page)).toBeFocused()
  await page.getByRole('main').focus()
  await page.goBack()
  await expect(row(page, 118)).toBeFocused()
})

test('an article opened from a link leads to its list without leaving the app', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/all/120')
  await expect(button(page, 'Previous article')).toBeDisabled()
  await button(page, 'Back to list').tap()
  await expect(page).toHaveURL(/#library\/all$/)
  await expect(row(page, 120)).toBeVisible()
  // Reloading the article keeps the way back.
  await row(page, 119).tap()
  // Let the reader handle the hash change and record the return address.
  await expect(article(page)).toBeVisible()
  await page.reload()
  await button(page, 'Back to list').tap()
  await expect(row(page, 119)).toBeVisible()
  await page.goForward()
  await expect(page).toHaveURL(/\/119$/)
})

test('reads through several pages of entries up to the last one', async ({ page }) => {
  await serve(page, { entries: 55 })
  await page.goto('/#library/all/6')
  for (const id of [5, 4, 3, 2, 1]) {
    await button(page, 'Next article').tap()
    await expect(page).toHaveURL(new RegExp('/' + id + '$'))
  }
  await expect(button(page, 'Next article')).toBeDisabled()
})

test('a slow article can be left, and flags work by touch', async ({ page }) => {
  await serve(page)
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/entries/120', async route => { await gate; await route.fallback() })
  await page.goto('/')
  await row(page, 120).tap()
  await expect(pane(page).getByRole('heading', { name: 'Loading article…' })).toBeVisible()
  await expect(pane(page)).toBeFocused()
  await button(page, 'Back to list').tap()
  await row(page, 120).tap()
  release()
  await button(page, 'Star').tap()
  await button(page, 'Mark unread').tap()
  await expect(button(page, 'Unstar')).toBeVisible()
  await button(page, 'Back to list').tap()
  await expect(row(page, 120)).toHaveAccessibleName(/^Starred Story 120 Unread/)
})

test('the browser’s Back closes the drawer', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/all')
  await page.evaluate(() => { location.hash = 'library/starred' })
  await openFeeds(page)
  await page.goBack()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page).toHaveURL(/#library\/all$/)
  await openFeeds(page)
})

test('shortcuts step through feeds whose drawer was never opened', async ({ page }) => {
  await serve(page)
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/api/folders', async route => { await gate; await route.fallback() })
  await page.goto('/#folder-1/unread')
  await row(page, 120).waitFor()
  // Until the folders are known, a step could only go to the wrong feed.
  await page.keyboard.press('Shift+N')
  await expect(page).toHaveURL(/#folder-1\/unread$/)
  release()
  await expect(title(page)).toHaveText('Science')
  for (const [key, list] of [['Shift+N', 'feed-1'], ['Shift+P', 'folder-1'], ['Shift+P', 'library'], ['Shift+N', 'folder-1']]) {
    await page.keyboard.press(key)
    await expect(page).toHaveURL(new RegExp(`#${list}/unread$`))
  }
})

test('a phone held sideways shows one pane', async ({ page }) => {
  await page.setViewportSize({ width: 915, height: 412 })
  await serve(page)
  await page.goto('/')
  await row(page, 120).tap()
  await expect(pane(page).getByRole('heading', { name: 'Story 120' })).toBeVisible()
  await expect(entries(page)).toHaveCount(0)
  await button(page, 'Back to list').tap()
  await expect(row(page, 120)).toBeVisible()
})

test('content stays clear of cutouts and system bars', async ({ page }) => {
  const client = await page.context().newCDPSession(page)
  await client.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 50, bottom: 34, left: 20, right: 20 } })
  await serve(page)
  await page.goto('/#feed-1/unread')
  await row(page, 120).waitFor()
  const { width, height } = page.viewportSize()!
  const box = async (name: string) => (await button(page, name).boundingBox())!
  expect((await box('Open feeds')).y).toBeGreaterThanOrEqual(50)
  expect((await box('Open feeds')).x).toBeGreaterThanOrEqual(20)
  const markAll = await box('Mark all read')
  expect(markAll.x + markAll.width).toBeLessThanOrEqual(width - 20)
  const list = await entries(page).evaluate(el => el.parentElement!.getBoundingClientRect().bottom)
  expect(Math.round(list)).toBe(height - 34)
  await openFeeds(page)
  expect((await box('Close navigation')).y).toBeGreaterThanOrEqual(50)
  expect((await box('Add feed')).x).toBeGreaterThanOrEqual(20)
  const last = button(page, 'Appearance · system')
  await last.scrollIntoViewIfNeeded()
  const appearance = (await last.boundingBox())!
  expect(appearance.y + appearance.height).toBeLessThanOrEqual(height - 34)
})

for (const [name, width, height] of [
  ['upright', 412, 839], ['held sideways', 839, 412], ['as wide as a desktop', 1280, 800],
] as const) {
  test(`a screen with cutouts ${name} insets banners and content once`, async ({ page }) => {
    const insets = { top: 50, bottom: 34, left: 20, right: 20 }
    const client = await page.context().newCDPSession(page)
    await page.setViewportSize({ width, height })
    await serve(page)
    await page.route('**/entries/state', route => route.fulfill({ status: 503 }))
    const box = async (locator: Locator) => (await locator.boundingBox())!
    const hasSidebar = width >= 1024
    /** Where the outermost content starts and ends. */
    async function edges(hasBanner: boolean) {
      const alert = page.getByText('Couldn’t save the change.')
      await expect(alert).toHaveCount(hasBanner ? 1 : 0)
      const first = await box(button(page, hasSidebar ? 'Add feed' : 'Open feeds'))
      const list = await entries(page).evaluate(el => {
        const { left, right, bottom } = el.parentElement!.getBoundingClientRect()
        return { left, right, bottom }
      })
      const end = hasSidebar ? await box(pane(page)) : { x: list.left, width: list.right - list.left }
      return { banner: hasBanner ? (await box(alert)).x : 0, top: hasBanner ? (await box(alert)).y : first.y,
        first: first.x, right: end.x + end.width, bottom: list.bottom,
        // From the sidebar to the list.
        gap: hasSidebar ? list.left - (await box(page.getByRole('navigation', { name: 'Side navigation' }))).width : 0 }
    }
    async function check(hasBanner: boolean) {
      await client.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 0, bottom: 0, left: 0, right: 0 } })
      const plain = await edges(hasBanner)
      await client.send('Emulation.setSafeAreaInsetsOverride', { insets })
      await expect.poll(async () => {
        const inset = await edges(hasBanner)
        return Object.fromEntries(Object.entries(inset).map(([key, value]) => [key, Math.round(value - plain[key as keyof typeof plain])]))
      }).toEqual({ banner: hasBanner ? insets.left : 0, top: insets.top, first: insets.left, right: -insets.right, bottom: -insets.bottom, gap: 0 })
    }
    await page.goto('/#library/all')
    await row(page, 120).waitFor()
    await check(false)
    await row(page, 120).tap()
    await expect(button(page, 'Dismiss')).toBeVisible()
    if (!hasSidebar) await button(page, 'Back to list').tap()
    await expect(entries(page)).toBeVisible()
    await check(true)
  })
}

// Links within the text are exempt from target sizes.
const small = (page: Page) => page.locator('button, a, [role="combobox"], [role="menuitem"], [role="option"], [role="switch"]')
  .evaluateAll(controls => controls.filter(control => control.checkVisibility() && !control.closest('article'))
    // A selector's whole box opens it, not only the text within.
    .map(control => [control.getAttribute('aria-label') ?? control.textContent,
      (control.closest('.astryx-selector') ?? control).getBoundingClientRect()] as const)
    .filter(([name, box]) => name !== 'Skip to content' && (box.width < 43.5 || box.height < 43.5))
    .map(([name, box]) => `${name}: ${box.width}×${box.height}`))

test('controls are large enough for a fingertip', async ({ page }) => {
  await serve(page)
  for (const hash of ['library/unread', 'feed-2/unread', 'library/unread/120', 'problems']) {
    await page.goto('/#' + hash)
    await expect(title(page)).toBeVisible()
    await expect.poll(() => small(page), hash).toEqual([])
  }
  await openFeeds(page)
  expect(await small(page)).toEqual([])
  await button(page, 'Actions for Feed 1').tap()
  await expect(page.getByRole('menuitem', { name: 'Remove…' })).toBeVisible()
  await expect.poll(() => small(page)).toEqual([])
  await page.getByRole('menuitem', { name: 'Edit…' }).tap()
  for (const name of ['Folder', 'Check for new articles']) {
    await page.getByRole('combobox', { name }).tap()
    await expect(page.getByRole('option').first()).toBeVisible()
    await expect.poll(() => small(page), name).toEqual([])
    await page.getByRole('option').first().tap()
    await expect(page.getByRole('option')).toHaveCount(0)
  }
})

/** The state changes that the page sends. */
function changes(page: Page) {
  const sent: unknown[] = []
  page.on('request', request => {
    if (request.url().endsWith('/entries/state')) sent.push(request.postDataJSON())
  })
  return sent
}

test('resizing keeps the article as it was', async ({ page }) => {
  const library = await serve(page)
  // A long text takes far fewer lines on a wide screen.
  const words = 'Some words in a long paragraph. '.repeat(20)
  const content_html = Array.from({ length: 40 }, (_, i) => `<p>${i}: ${words}</p>`).join('')
  const entry = library.entries.find(entry => entry.id === 118)
  await page.route('**/entries/118', route => route.fulfill({ json: { entry, content_html } }))
  await page.goto('/#library/all/118')
  await button(page, 'Mark unread').tap()
  await expect(button(page, 'Mark read')).toBeVisible()
  const sent = changes(page)
  const paragraph = article(page).getByText('30: Some words')
  // The page hears of the scrolling with the next frame.
  await paragraph.evaluate(el => {
    el.scrollIntoView()
    return new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  })
  for (const width of [800, 1280, 412, 915, 412]) {
    await page.setViewportSize({ width, height: 1000 })
    await expect(entries(page)).toHaveCount(width < 768 ? 0 : 1)
    await expect(button(page, 'Back to list')).toHaveCount(width < 768 ? 1 : 0)
    await expect.poll(async () => Math.abs((await paragraph.boundingBox())!.y - (await article(page).boundingBox())!.y)).toBeLessThan(10)
    await expect(button(page, 'Mark read')).toBeVisible()
    // The focused button or row may have gone.
    await expect(page.locator(':focus')).toHaveCount(1)
  }
  expect(sent).toEqual([])
})

test('shortcuts act on the visible article only', async ({ page }) => {
  await serve(page)
  const sent = changes(page)
  await page.goto('/#library/all/120')
  await button(page, 'Mark unread').waitFor()
  await page.keyboard.press('n')
  await page.keyboard.press('s')
  await button(page, 'Unstar').waitFor()
  await expect.poll(() => sent.at(-1)).toEqual({ ids: [120], starred: true })
  // Nobody could see what these do to the list.
  const requests: string[] = []
  page.on('request', request => requests.push(request.method() + new URL(request.url()).pathname))
  await page.keyboard.press('Shift+A')
  await button(page, 'Next article').tap()
  await expect(page).toHaveURL(/\/119$/)
  await button(page, 'Mark unread').waitFor()
  expect(requests).not.toContain('POST/api/entries/mark-read')

  // A row selected beside the article doesn't count once the article covers it.
  await page.setViewportSize({ width: 800, height: 1000 })
  await row(page, 119).focus()
  await page.keyboard.press('n')
  await page.keyboard.press('n')
  await expect(row(page, 117)).toBeFocused()
  await page.setViewportSize({ width: 412, height: 839 })
  await expect(entries(page)).toHaveCount(0)
  await page.keyboard.press('s')
  await expect.poll(() => sent.at(-1)).toEqual({ ids: [119], starred: true })
  await button(page, 'Next article').tap()
  await expect(page).toHaveURL(/\/118$/)
})

test('resizing keeps the focus while an article loads', async ({ page }) => {
  await serve(page)
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/entries/120', async route => { await gate; await route.fallback() })
  await page.goto('/#library/all')
  await row(page, 120).tap()
  await expect(pane(page)).toBeFocused()
  await page.setViewportSize({ width: 800, height: 1000 })
  await expect(entries(page)).toBeVisible()
  release()
  await expect(article(page)).toBeFocused()
})

for (const [name, id, query] of [['the next page', 71, 'before=71'], ['the list', 100, 'entries?']] as const) {
  test(`an article says when ${name} fails to load, and retries the step`, async ({ page }) => {
    await serve(page)
    let isDown = true
    await page.route('**/api/entries?**', route =>
      isDown && route.request().url().includes(query) ? route.fulfill({ status: 503 }) : route.fallback())
    await page.goto('/#library/all/' + id)
    const text = article(page).getByText('Another paragraph').nth(3)
    await text.evaluate(el => el.scrollIntoView())
    const position = await text.boundingBox()
    await button(page, 'Next article').tap()
    await expect(page.getByText('Couldn’t load more entries.')).toBeInViewport()
    await expect(page.locator('[data-astryx-live-region="assertive"]')).toHaveText('Couldn’t load more entries')
    expect(await text.boundingBox()).toEqual(position)
    await button(page, 'Retry').tap()
    await expect(button(page, 'Retry')).toBeEnabled()
    await expect(page).toHaveURL(new RegExp(`/${id}$`))
    isDown = false
    await button(page, 'Retry').tap()
    await expect(page).toHaveURL(new RegExp(`/${id - 1}$`))
    await expect(button(page, 'Retry')).toHaveCount(0)
  })
}

test('dismissing a failed save leaves the focus in the article or on the page', async ({ page }) => {
  await serve(page)
  await page.route('**/entries/state', route => route.fulfill({ status: 503 }))
  await page.goto('/#library/all/120')
  await button(page, 'Dismiss').tap()
  await expect(article(page)).toBeFocused()
  await button(page, 'Star').tap()
  await page.evaluate(() => { location.hash = 'problems' })
  await expect(title(page)).toHaveText('Feeds with problems')
  await button(page, 'Dismiss').tap()
  await expect(button(page, 'Open feeds')).toBeFocused()
})

test('a folder and the failing feeds can be refreshed by touch', async ({ page }) => {
  await serve(page)
  const sent: string[] = []
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/refresh?batch=true', async route => {
    sent.push(new URL(route.request().url()).pathname.split('/')[3])
    await gate
    await route.fallback()
  })
  await page.goto('/#folder-1/unread')
  await button(page, 'Refresh').tap()
  await expect(button(page, 'Refresh')).toHaveAttribute('aria-busy', 'true')
  release()
  await expect(page.locator('[data-astryx-live-region="polite"]')).toContainText('No new articles.')
  await expect(button(page, 'Refresh')).not.toHaveAttribute('aria-busy', 'true')
  expect(sent.sort()).toEqual(['1', '2', '3', '4'])
  sent.length = 0
  await page.goto('/#problems')
  await button(page, 'Refresh').tap()
  await expect.poll(() => sent.sort()).toEqual(['2', '8'])
})

test('a touch screen as wide as a desktop keeps the sidebar’s buttons in one line, and narrowing it offers the drawer', async ({ page }) => {
  await serve(page)
  await page.setViewportSize({ width: 1024, height: 768 })
  await page.goto('/')
  const boxes = await Promise.all(['Add feed', 'Refresh all', 'More actions'].map(async name => {
    await expect(button(page, name)).toBeVisible()
    return (await button(page, name).boundingBox())!
  }))
  expect(new Set(boxes.map(box => box.y)).size).toBe(1)
  expect(boxes.map(box => box.height)).toEqual([44, 44, 44])
  await page.setViewportSize({ width: 900, height: 768 })
  await button(page, 'Open feeds').hover()
  await expect(page.getByRole('tooltip').filter({ visible: true })).toHaveText('Open feeds')
})
