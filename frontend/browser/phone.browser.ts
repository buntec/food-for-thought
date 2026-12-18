import { expect, test, type Page } from '@playwright/test'
import { serve } from './fixture'
import { openFeeds, title } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const entries = (page: Page) => page.getByRole('region', { name: 'Entries' })
const row = (page: Page, id: number) => entries(page).locator(`a[href$="/${id}"]`)
const pane = (page: Page) => page.getByRole('region', { name: 'Reading pane' })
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
  await expect(page.getByRole('group', { name: 'Article' })).toBeFocused()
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
  await expect(page).toHaveURL(/4173\/$/)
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

test('an article opened from a link leads to its list without leaving the app', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/all/120')
  await expect(button(page, 'Previous article')).toBeDisabled()
  await button(page, 'Back to list').tap()
  await expect(page).toHaveURL(/#library\/all$/)
  await expect(row(page, 120)).toBeVisible()
  // Reloading the article keeps the way back.
  await row(page, 119).tap()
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
  await page.goto('/')
  await row(page, 120).waitFor()
  for (const list of ['folder-1', 'feed-1']) {
    await page.keyboard.press('Shift+N')
    await expect(page).toHaveURL(new RegExp(list + '/unread$'))
  }
  await page.keyboard.press('Shift+P')
  await expect(page).toHaveURL(/#folder-1\/unread$/)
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

// Links within the text are exempt from target sizes.
const small = (page: Page) => page.locator('button, a, [role="combobox"], [role="menuitem"], [role="switch"]')
  .evaluateAll(controls => controls.filter(control => control.checkVisibility() && !control.closest('article'))
    .map(control => [control.getAttribute('aria-label') ?? control.textContent, control.getBoundingClientRect()] as const)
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
})
