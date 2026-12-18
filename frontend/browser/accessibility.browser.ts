import { AxeBuilder } from '@axe-core/playwright'
import { expect, test, type Page } from '@playwright/test'
import { serve } from './fixture'
import { closeFeeds, isPhone, openFeeds, settle, title } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })

const screens: Record<string, { hash?: string, library?: Parameters<typeof serve>[1], open?: (page: Page) => Promise<void> }> = {
  'the list': {},
  'an article': { hash: 'library/unread/119', open: page => expect(page.getByText('The end')).toBeAttached() },
  'a missing article': { hash: 'library/unread/999', async open(page) {
    await page.route('**/entries/999', route => route.fulfill({ status: 404 }))
    await page.reload()
    await expect(page.getByRole('alert').filter({ hasText: 'no longer exists' })).toBeVisible()
  } },
  'an empty list': { hash: 'feed-5/unread', open: page => expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible() },
  'feeds with problems': { hash: 'problems' },
  'the first run': { library: { feeds: 0 } },
  'sign-in': { library: { isSignedIn: false } },
  'the feeds': { open: openFeeds },
  'a feed menu': { async open(page) {
    await openFeeds(page)
    await button(page, 'Actions for Feed 1').click()
    await expect(page.getByRole('menuitem', { name: 'Edit…' })).toBeInViewport({ ratio: 1 })
  } },
  'adding a feed': { async open(page) {
    await openFeeds(page)
    await button(page, 'Add feed').click()
    await expect(page.getByLabel('Website or feed address')).toBeFocused()
  } },
  'editing a feed': { async open(page) {
    await openFeeds(page)
    await button(page, 'Actions for Feed 1').click()
    await page.getByRole('menuitem', { name: 'Edit…' }).click()
    await expect(page.getByRole('dialog').getByLabel('Title')).toBeFocused()
  } },
  'removing a feed': { async open(page) {
    await openFeeds(page)
    await button(page, 'Actions for Feed 1').click()
    await page.getByRole('menuitem', { name: 'Remove…' }).click()
    await expect(page.getByRole('alertdialog')).toBeVisible()
  } },
  'a failing feed': { hash: 'feed-2/unread', async open(page) {
    await button(page, 'There’s nothing at this address').click()
    await expect(page.getByRole('dialog')).toBeVisible()
  } },
  'the shortcuts': { async open(page) {
    await openFeeds(page)
    await button(page, 'Keyboard shortcuts').click()
    await expect(page.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible()
  } },
}

const overflow = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)

for (const [name, { hash = 'library/unread', library, open }] of Object.entries(screens)) {
  test(name + ' is accessible in both color schemes', async ({ page }) => {
    await serve(page, library)
    await page.goto('/#' + hash)
    // A phone has one pane, so a missing article's message is its main heading.
    await expect(title(page).first()).toBeVisible()
    await open?.(page)
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      await settle(page)
      const { violations } = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa', 'best-practice'])
        // Takes links to lists for links within the page.
        .disableRules('skip-link')
        .analyze()
      expect(violations.map(({ id, nodes }) => [id, nodes.map(node => node.failureSummary + '\n' + node.html)]), colorScheme).toEqual([])
    }
    expect(await overflow(page)).toBe(0)
  })
}

test('every screen fits at 400 percent zoom', async ({ page }) => {
  // 1280 by 1024 pixels at 400 percent.
  await page.setViewportSize({ width: 320, height: 256 })
  await serve(page)
  for (const hash of ['library/unread', 'feed-2/unread', 'library/unread/119', 'problems']) {
    await page.goto('/#' + hash)
    await expect(title(page)).toBeVisible()
    expect(await overflow(page), hash).toBe(0)
    const cut = await page.locator('button').evaluateAll(buttons => buttons.filter(node => node.checkVisibility())
      .filter(node => node.getBoundingClientRect().right > window.innerWidth || node.scrollWidth > node.clientWidth + 1)
      .map(node => node.textContent))
    expect(cut, hash).toEqual([])
  }
})

test('the skip link, landmarks and page title tell where you are', async ({ page }) => {
  await serve(page)
  await page.goto('/#feed-1/all')
  await expect(page).toHaveTitle('Feed 1 · food-for-thought')
  await page.keyboard.press('Tab')
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('main')).toBeFocused()
  await expect(page).toHaveURL(/#feed-1\/all$/)
  await expect(page.getByRole('navigation', { name: 'Show' })).toBeVisible()
  const entries = page.getByRole('region', { name: 'Entries' })
  await expect(entries.getByRole('list')).toHaveCount(1)
  await expect(entries.getByRole('listitem').first()).toHaveAttribute('aria-posinset', '1')
  await entries.getByRole('link').first().click()
  await expect(page).toHaveTitle('Story 120 · food-for-thought')
  await expect(page.getByRole('region', { name: 'Reading pane' })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveTitle('Feed 1 · food-for-thought')
  await page.goto('/#problems')
  await expect(page).toHaveTitle('Feeds with problems · food-for-thought')
})

test('closing an article returns the focus to its row', async ({ page }) => {
  await serve(page)
  await page.goto('/')
  const row = page.locator('a[href$="/unread/120"]')
  await row.click()
  // Click into the text, so that the focused element goes with the article.
  await page.getByText('Another paragraph').first().click()
  await page.goBack()
  await expect(row).toBeFocused()
})

test('wide code and tables scroll by keyboard, and fitting ones are no stop', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/unread/120')
  const article = page.getByRole('article')
  const table = article.getByRole('region', { name: 'Table' })
  await expect(table.getByRole('rowheader', { name: 'Head' })).toBeVisible()
  await table.focus()
  await page.keyboard.press('ArrowRight')
  await expect.poll(() => table.evaluate(el => el.scrollLeft)).toBeGreaterThan(0)
  await expect(article.getByRole('region', { name: 'Code' })).toHaveCount(1)
  await expect(article.locator('pre')).toHaveCount(2)
})

test('nothing moves with reduced motion', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await serve(page)
  await page.goto('/')
  await expect(page.getByText('Story 120')).toBeVisible()
  await page.evaluate(() => {
    const moving = new Set<string>()
    Object.assign(window, { moving })
    document.addEventListener('transitionrun', event => {
      const { target, propertyName } = event as TransitionEvent
      const [longest] = (target as Element).getAnimations().map(animation => Number(animation.effect?.getComputedTiming().duration)).sort((a, b) => b - a)
      if (/transform|translate|scale|inset|top|left|height|width/.test(propertyName) && longest > 20) moving.add(propertyName)
    }, true)
  })
  await openFeeds(page)
  await button(page, 'Keyboard shortcuts').click()
  await page.keyboard.press('Escape')
  await closeFeeds(page)
  await page.getByText('Story 120').click()
  await expect(page.getByText('The end')).toBeAttached()
  expect(await page.evaluate(() => [...(window as unknown as { moving: Set<string> }).moving])).toEqual([])
})

test('a slow connection shows what is loading, and long lists stay usable', async ({ page }) => {
  await serve(page, { feeds: 300, delay: 600 })
  await page.goto('/')
  await expect(page.getByText('Opening reader…')).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Loading entries…' })).toBeVisible()
  await page.getByText('Story 120').click()
  await expect(page.getByRole('heading', { name: 'Loading article…' })).toBeVisible()
  await expect(page.getByText('The end')).toBeAttached()
  if (isPhone(page)) await button(page, 'Back to list').click()
  await openFeeds(page)
  const last = page.getByRole('link', { name: /^Feed 300 / })
  await last.scrollIntoViewIfNeeded()
  await last.click()
  await expect(title(page).first()).toHaveText('Feed 300')
})

test('can be installed on the home screen', async ({ page, request }) => {
  await serve(page)
  await page.goto('/')
  const client = await page.context().newCDPSession(page)
  const { errors, data } = await client.send('Page.getAppManifest')
  expect(errors).toEqual([])
  const manifest = JSON.parse(data!)
  expect(manifest).toMatchObject({ name: 'food-for-thought', display: 'standalone', start_url: '/' })
  for (const { src, sizes } of [...manifest.icons, { src: '/apple-touch-icon.png', sizes: '180x180' }]) {
    const png = await (await request.get(src)).body()
    // The size is at a fixed place in a PNG's header.
    expect(`${png.readUInt32BE(16)}x${png.readUInt32BE(20)}`).toBe(sizes)
  }
  const shown = () => page.locator('meta[name="theme-color"]').evaluateAll(metas =>
    metas.filter(meta => matchMedia((meta as HTMLMetaElement).media).matches).map(meta => meta.getAttribute('data-scheme')))
  await page.emulateMedia({ colorScheme: 'dark' })
  expect(await shown()).toEqual(['dark'])
  await openFeeds(page)
  await button(page, 'Appearance · system').click()
  await expect.poll(shown).toEqual(['light'])
})
